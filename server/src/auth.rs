//! Pairing code + encrypted UDP. Every packet after the handshake is ChaCha20-Poly1305 sealed under per-session keys, so
//! video, audio and input can't be read, forged or replayed by others on the network.
//!
//! The secret is a 16-character pairing code (80 bits, shown by the server, typed once into the app). 80 bits can't be
//! guessed offline from a captured handshake, unlike a short PIN. Handshake (plaintext; the addresses are ip:port of each
//! phone socket, and the input and video sockets each run it):
//!   HELLO     phone -> host 36 bytes: type 13, version 2, 2 reserved, A = phone's ephemeral X25519 public key (32)
//!   CHALLENGE host -> phone 52 bytes: type 14, version 2, 2 reserved, B = host's ephemeral public (32), proof_h (16)
//!   AUTH      phone -> host 20 bytes: type 15, version 2, 2 reserved, proof_c (16)
//!   DENIED    host -> phone  4 bytes: type 17, version 2, code (1 = no session, 2 = wrong code)
//!   psk = HKDF(salt "gameremote-v2", code bytes); proof_h = HMAC(psk, "host" A B)[..16]; proof_c = HMAC(psk, "phone" A B)[..16]
//!   keys = HKDF(salt psk, ikm X25519(a, B)).expand("keys" A B) -> 32 bytes phone->host, 32 bytes host->phone
//! Sealed packet: 0x80, u64 counter (LE), ciphertext, 16-byte tag. Nonce = 4 zero bytes + counter, AAD = 0x80. Each side
//! rejects a counter it has seen or that is more than 128 behind the newest. A session ends 15 s after its last good packet.
//! Fresh keys per handshake (forward secrecy). Wrong proofs: 5 per IP, then silence for 30 s. GR_CODE=off disables all this.

use chacha20poly1305::aead::{AeadInPlace, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use rand_core::{OsRng, RngCore};
use sha2::Sha256;
use std::borrow::Cow;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use x25519_dalek::{EphemeralSecret, PublicKey};

pub const TYPE_HELLO: u8 = 13;
pub const TYPE_CHALLENGE: u8 = 14;
pub const TYPE_AUTH: u8 = 15;
pub const TYPE_DENIED: u8 = 17;
const SEALED: u8 = 0x80;
const WIRE_VERSION: u8 = 2;
const SESSION: Duration = Duration::from_secs(15);
const DENY_EVERY: Duration = Duration::from_millis(200);
const MAX_FAILS: u32 = 5;
const LOCKOUT: Duration = Duration::from_secs(30);
const ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789"; // no I, O, 0, 1
pub const OVERHEAD: usize = 1 + 8 + 16;

pub static SECURE: OnceLock<Secure> = OnceLock::new();

/// Send [plain] to [to], sealed if auth is on. A destination with no session gets nothing (video before the phone logs in).
static SEAL_US: AtomicU64 = AtomicU64::new(0);
static SEAL_N: AtomicU64 = AtomicU64::new(0);
static SEAL_MAX: AtomicU64 = AtomicU64::new(0);

/// Prints seal cost every 5 s while packets are being sealed (so the cost of encryption is visible, not guessed).
fn report_seal_cost() {
    std::thread::spawn(|| loop {
        std::thread::sleep(std::time::Duration::from_secs(5));
        let (n, us, mx) = (SEAL_N.swap(0, Ordering::Relaxed), SEAL_US.swap(0, Ordering::Relaxed), SEAL_MAX.swap(0, Ordering::Relaxed));
        if n > 0 {
            println!("auth: sealed {} pkt/s, avg {:.1} us, max {} us", n / 5, us as f64 / n as f64, mx);
        }
    });
}

pub fn send_to(sock: &UdpSocket, plain: &[u8], to: SocketAddr) -> std::io::Result<usize> {
    match SECURE.get().map_or(Some(Cow::Borrowed(plain)), |s| s.seal(plain, to)) {
        Some(p) => sock.send_to(&p, to),
        None => Ok(plain.len()),
    }
}

pub enum Open {
    /// Not sealed and auth is off: use the received bytes as they are.
    Same,
    /// Decrypted payload.
    Msg(Vec<u8>),
    /// Send this to the source (handshake step or DENIED), nothing else.
    Reply(Vec<u8>),
    Drop,
}

struct Window {
    top: u64,
    bits: u128, // bit i: counter top - i seen
    any: bool,
}

impl Window {
    fn accept(&mut self, c: u64) -> bool {
        if !self.any {
            *self = Window { top: c, bits: 1, any: true };
            return true;
        }
        if c > self.top {
            let sh = c - self.top;
            self.bits = if sh >= 128 { 0 } else { self.bits << sh };
            self.bits |= 1;
            self.top = c;
            true
        } else {
            let d = self.top - c;
            if d >= 128 || self.bits >> d & 1 == 1 {
                return false;
            }
            self.bits |= 1 << d;
            true
        }
    }
}

struct Session {
    tx: ChaCha20Poly1305,
    rx: ChaCha20Poly1305,
    ctr: AtomicU64,
    win: Mutex<Window>,
    last: Mutex<Instant>,
}

struct State {
    sessions: HashMap<SocketAddr, Arc<Session>>,
    pending: HashMap<SocketAddr, (EphemeralSecret, [u8; 32], [u8; 32], Instant)>, // our secret, A, B, when
    fails: HashMap<IpAddr, (u32, Instant)>,
    denied_at: HashMap<SocketAddr, Instant>,
}

pub struct Secure {
    psk: Option<[u8; 32]>,
    st: Mutex<State>,
}

pub fn parse_code(s: &str) -> Option<Vec<u8>> {
    let cleaned: Vec<u8> = s.bytes().filter(|b| b.is_ascii_alphanumeric()).map(|b| b.to_ascii_uppercase()).collect();
    (cleaned.len() == 16 && cleaned.iter().all(|c| ALPHABET.contains(c))).then_some(cleaned)
}

fn new_code() -> String {
    let mut r = [0u8; 16];
    OsRng.fill_bytes(&mut r);
    let c: String = r.iter().map(|b| ALPHABET[(*b & 31) as usize] as char).collect();
    format!("{}-{}-{}-{}", &c[0..4], &c[4..8], &c[8..12], &c[12..16])
}

fn derive_psk(code: &[u8]) -> [u8; 32] {
    let mut psk = [0u8; 32];
    Hkdf::<Sha256>::new(Some(b"gameremote-v2"), code).expand(b"psk", &mut psk).unwrap();
    psk
}

fn proof(psk: &[u8; 32], who: &[u8], a: &[u8; 32], b: &[u8; 32]) -> [u8; 16] {
    let mut m = <Hmac<Sha256> as Mac>::new_from_slice(psk).unwrap();
    m.update(who);
    m.update(a);
    m.update(b);
    m.finalize().into_bytes()[..16].try_into().unwrap()
}

fn nonce(c: u64) -> Nonce {
    let mut n = [0u8; 12];
    n[4..].copy_from_slice(&c.to_le_bytes());
    n.into()
}

impl Secure {
    /// GR_CODE=<16 chars> | off; else ./gameremote.key; else a new random code, saved there.
    pub fn from_env() -> Secure {
        let psk = match std::env::var("GR_CODE").ok().map(|v| v.trim().to_string()) {
            Some(v) if v.eq_ignore_ascii_case("off") => None,
            env => {
                let from_env = env.filter(|v| !v.is_empty());
                let code = from_env
                    .clone()
                    .or_else(|| std::fs::read_to_string("gameremote.key").ok().map(|s| s.trim().to_string()))
                    .filter(|c| parse_code(c).is_some())
                    .unwrap_or_else(|| {
                        let c = new_code();
                        write_key(&c);
                        c
                    });
                match parse_code(&code) {
                    Some(bytes) => {
                        println!("auth: pairing code {code} (type it into the app once; saved in gameremote.key, delete it to make a new one; GR_CODE=off disables auth and encryption)");
                        Some(derive_psk(&bytes))
                    }
                    None => {
                        eprintln!("GR_CODE must be 16 letters/digits from A-Z (no I, O) and 2-9; got {code:?}");
                        std::process::exit(2);
                    }
                }
            }
        };
        if psk.is_none() {
            println!("auth: OFF (GR_CODE=off): anyone on the network can control this PC and watch the stream");
        } else {
            report_seal_cost();
        }
        Secure::new(psk)
    }

    pub fn new(psk: Option<[u8; 32]>) -> Secure {
        Secure { psk, st: Mutex::new(State { sessions: HashMap::new(), pending: HashMap::new(), fails: HashMap::new(), denied_at: HashMap::new() }) }
    }

    pub fn open(&self, buf: &[u8], from: SocketAddr, now: Instant) -> Open {
        let Some(psk) = &self.psk else { return Open::Same };
        let Some(&ty) = buf.first() else { return Open::Drop };
        let mut st = self.st.lock().unwrap();
        // The lockout stops handshakes only: a spoofed source address must not be able to cut a live, already authenticated session.
        if matches!(ty, TYPE_HELLO | TYPE_AUTH) && st.fails.get(&from.ip()).is_some_and(|(n, t)| *n >= MAX_FAILS && now.duration_since(*t) < LOCKOUT) {
            return Open::Drop;
        }
        match ty {
            TYPE_HELLO if buf.len() == 36 => {
                let a: [u8; 32] = buf[4..36].try_into().unwrap();
                let secret = EphemeralSecret::random_from_rng(OsRng);
                let b = PublicKey::from(&secret).to_bytes();
                if st.pending.len() > 64 {
                    // full: drop the oldest half-open handshake only, so a flood of fake HELLOs can't wipe a real one in progress
                    if let Some(old) = st.pending.iter().min_by_key(|(_, v)| v.3).map(|(k, _)| *k) {
                        st.pending.remove(&old);
                    }
                }
                st.pending.insert(from, (secret, a, b, now));
                let mut r = vec![TYPE_CHALLENGE, WIRE_VERSION, 0, 0];
                r.extend_from_slice(&b);
                r.extend_from_slice(&proof(psk, b"host", &a, &b));
                Open::Reply(r)
            }
            TYPE_AUTH if buf.len() == 20 => {
                let Some((secret, a, b, _)) = st.pending.remove(&from) else { return Open::Drop };
                let want = proof(psk, b"phone", &a, &b);
                if !constant_time_eq(&want, &buf[4..20]) {
                    let f = st.fails.entry(from.ip()).or_insert((0, now));
                    if now.duration_since(f.1) > LOCKOUT {
                        *f = (0, now);
                    }
                    f.0 += 1;
                    f.1 = now;
                    return Open::Reply(vec![TYPE_DENIED, WIRE_VERSION, 2, 0]);
                }
                st.fails.remove(&from.ip());
                let shared = secret.diffie_hellman(&PublicKey::from(a));
                let mut info = b"keys".to_vec();
                info.extend_from_slice(&a);
                info.extend_from_slice(&b);
                let mut okm = [0u8; 64];
                Hkdf::<Sha256>::new(Some(psk), shared.as_bytes()).expand(&info, &mut okm).unwrap();
                // phone->host first, host->phone second: we receive the first and send the second
                let s = Session {
                    rx: ChaCha20Poly1305::new((&okm[..32]).into()),
                    tx: ChaCha20Poly1305::new((&okm[32..]).into()),
                    ctr: AtomicU64::new(0),
                    win: Mutex::new(Window { top: 0, bits: 0, any: false }),
                    last: Mutex::new(now),
                };
                st.sessions.insert(from, Arc::new(s));
                Open::Drop
            }
            SEALED if buf.len() > OVERHEAD => {
                let s = st.sessions.get(&from).cloned();
                drop(st);
                if let Some(s) = s {
                    if now.duration_since(*s.last.lock().unwrap()) < SESSION {
                        let c = u64::from_le_bytes(buf[1..9].try_into().unwrap());
                        let mut v = buf[9..buf.len() - 16].to_vec();
                        let ok = s.rx.decrypt_in_place_detached(&nonce(c), &[SEALED], &mut v, (&buf[buf.len() - 16..]).into()).is_ok();
                        if ok && s.win.lock().unwrap().accept(c) {
                            *s.last.lock().unwrap() = now;
                            return Open::Msg(v);
                        }
                        return Open::Drop;
                    }
                }
                self.denied(from, now)
            }
            _ => {
                drop(st);
                self.denied(from, now)
            }
        }
    }

    fn denied(&self, from: SocketAddr, now: Instant) -> Open {
        let mut st = self.st.lock().unwrap();
        if st.denied_at.get(&from).is_some_and(|t| now.duration_since(*t) < DENY_EVERY) {
            return Open::Drop;
        }
        if st.denied_at.len() > 256 {
            st.denied_at.retain(|_, t| now.duration_since(*t) < DENY_EVERY);
            st.sessions.retain(|_, s| now.duration_since(*s.last.lock().unwrap()) < SESSION);
        }
        st.denied_at.insert(from, now);
        Open::Reply(vec![TYPE_DENIED, WIRE_VERSION, 1, 0])
    }

    /// Sealed copy of [plain] for [to]; None when auth is on and [to] has no live session.
    pub fn seal<'a>(&self, plain: &'a [u8], to: SocketAddr) -> Option<Cow<'a, [u8]>> {
        if self.psk.is_none() {
            return Some(Cow::Borrowed(plain));
        }
        let s = self.st.lock().unwrap().sessions.get(&to).cloned()?;
        if Instant::now().duration_since(*s.last.lock().unwrap()) >= SESSION {
            return None;
        }
        let t0 = Instant::now();
        let c = s.ctr.fetch_add(1, Ordering::Relaxed);
        let mut out = Vec::with_capacity(plain.len() + OVERHEAD);
        out.push(SEALED);
        out.extend_from_slice(&c.to_le_bytes());
        out.extend_from_slice(plain);
        let tag = s.tx.encrypt_in_place_detached(&nonce(c), &[SEALED], &mut out[9..]).ok()?;
        out.extend_from_slice(&tag);
        let us = t0.elapsed().as_nanos() as u64 / 1000;
        SEAL_US.fetch_add(us, Ordering::Relaxed);
        SEAL_N.fetch_add(1, Ordering::Relaxed);
        SEAL_MAX.fetch_max(us, Ordering::Relaxed);
        Some(Cow::Owned(out))
    }
}

/// The pairing code is a password: owner-only on Unix (Windows: the folder's permissions apply).
fn write_key(code: &str) {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let _ = std::fs::remove_file("gameremote.key");
        if let Ok(mut f) = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open("gameremote.key") {
            let _ = f.write_all(code.as_bytes());
        }
    }
    #[cfg(not(unix))]
    let _ = std::fs::write("gameremote.key", code);
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A phone, written against the same wire description, to run the handshake against the host.
    struct Phone {
        tx: ChaCha20Poly1305,
        rx: ChaCha20Poly1305,
        ctr: u64,
    }

    fn login(host: &Secure, code: &str, me: SocketAddr, now: Instant) -> Result<Phone, u8> {
        let psk = derive_psk(&parse_code(code).unwrap());
        let secret = EphemeralSecret::random_from_rng(OsRng);
        let a = PublicKey::from(&secret).to_bytes();
        let mut hello = vec![TYPE_HELLO, 2, 0, 0];
        hello.extend_from_slice(&a);
        let Open::Reply(ch) = host.open(&hello, me, now) else { panic!("no challenge") };
        let b: [u8; 32] = ch[4..36].try_into().unwrap();
        if ch[36..52] != proof(&psk, b"host", &a, &b) {
            return Err(0); // phone rejects an impostor host
        }
        let mut auth = vec![TYPE_AUTH, 2, 0, 0];
        auth.extend_from_slice(&proof(&psk, b"phone", &a, &b));
        if let Open::Reply(r) = host.open(&auth, me, now) {
            return Err(r[2]);
        }
        let shared = secret.diffie_hellman(&PublicKey::from(b));
        let mut info = b"keys".to_vec();
        info.extend_from_slice(&a);
        info.extend_from_slice(&b);
        let mut okm = [0u8; 64];
        Hkdf::<Sha256>::new(Some(&psk), shared.as_bytes()).expand(&info, &mut okm).unwrap();
        Ok(Phone { tx: ChaCha20Poly1305::new((&okm[..32]).into()), rx: ChaCha20Poly1305::new((&okm[32..]).into()), ctr: 0 })
    }

    impl Phone {
        fn seal(&mut self, plain: &[u8]) -> Vec<u8> {
            let c = self.ctr;
            self.ctr += 1;
            let mut out = vec![SEALED];
            out.extend_from_slice(&c.to_le_bytes());
            out.extend_from_slice(plain);
            let tag = self.tx.encrypt_in_place_detached(&nonce(c), &[SEALED], &mut out[9..]).unwrap();
            out.extend_from_slice(&tag);
            out
        }
        fn open(&self, buf: &[u8]) -> Vec<u8> {
            let c = u64::from_le_bytes(buf[1..9].try_into().unwrap());
            let mut v = buf[9..buf.len() - 16].to_vec();
            self.rx.decrypt_in_place_detached(&nonce(c), &[SEALED], &mut v, (&buf[buf.len() - 16..]).into()).unwrap();
            v
        }
    }

    const CODE: &str = "ABCD-EFGH-JKLM-NPQR";

    fn host() -> Secure {
        Secure::new(Some(derive_psk(&parse_code(CODE).unwrap())))
    }

    #[test]
    fn code_parsing() {
        assert!(parse_code("abcd efgh jklm npqr").is_some());
        assert!(parse_code("ABCD-EFGH-JKLM-NPQ0").is_none()); // 0 is not in the alphabet
        assert!(parse_code("ABCD").is_none());
        assert!(parse_code(&new_code()).is_some());
    }

    #[test]
    fn handshake_and_both_directions() {
        let (h, me, now) = (host(), "10.0.0.5:4000".parse().unwrap(), Instant::now());
        let mut p = login(&h, CODE, me, now).unwrap();
        let Open::Msg(m) = h.open(&p.seal(b"input state"), me, now) else { panic!() };
        assert_eq!(m, b"input state");
        let sealed = h.seal(b"video bytes", me).unwrap();
        assert_ne!(&sealed[9..20], b"video bytes");
        assert_eq!(p.open(&sealed), b"video bytes");
    }

    #[test]
    fn rejects_replay_tamper_stranger_and_expiry() {
        let (h, me, now) = (host(), "10.0.0.5:4000".parse().unwrap(), Instant::now());
        let mut p = login(&h, CODE, me, now).unwrap();
        let pkt = p.seal(b"x");
        assert!(matches!(h.open(&pkt, me, now), Open::Msg(_)));
        assert!(matches!(h.open(&pkt, me, now), Open::Drop)); // replay
        let mut bad = p.seal(b"y");
        bad[10] ^= 1;
        assert!(matches!(h.open(&bad, me, now), Open::Drop)); // tampered
        let other: SocketAddr = "10.0.0.6:4000".parse().unwrap();
        assert!(matches!(h.open(&p.seal(b"z"), other, now), Open::Reply(r) if r[2] == 1)); // another address has no session
        assert!(h.seal(b"v", other).is_none());
        assert!(matches!(h.open(&p.seal(b"w"), me, now + SESSION * 2), Open::Reply(_))); // expired
        assert!(matches!(h.open(&[crate::TYPE_INPUT, 1], "10.0.0.7:1".parse().unwrap(), now), Open::Reply(r) if r[2] == 1)); // plaintext
    }

    #[test]
    fn wrong_code_is_denied_then_locked_out() {
        let (h, me, now) = (host(), "10.0.0.5:4000".parse().unwrap(), Instant::now());
        for _ in 0..MAX_FAILS {
            assert!(matches!(login(&h, "ZZZZ-ZZZZ-ZZZZ-ZZZZ", me, now), Err(0))); // the phone sees the host's proof is wrong first
        }
        // a phone that skipped the host check and sent a bad proof
        let mut hello = vec![TYPE_HELLO, 2, 0, 0];
        hello.extend_from_slice(&[7u8; 32]);
        let _ = h.open(&hello, me, now);
        let mut auth = vec![TYPE_AUTH, 2, 0, 0];
        auth.extend_from_slice(&[0u8; 16]);
        assert!(matches!(h.open(&auth, me, now), Open::Reply(r) if r[2] == 2));
    }

    #[test]
    fn lockout_does_not_cut_a_live_session() {
        let (h, me, now) = (host(), "10.0.0.5:4000".parse().unwrap(), Instant::now());
        let mut p = login(&h, CODE, me, now).unwrap();
        for _ in 0..MAX_FAILS {
            let mut hello = vec![TYPE_HELLO, 2, 0, 0];
            hello.extend_from_slice(&[7u8; 32]);
            let _ = h.open(&hello, me, now);
            let mut auth = vec![TYPE_AUTH, 2, 0, 0];
            auth.extend_from_slice(&[0u8; 16]);
            let _ = h.open(&auth, me, now);
        }
        let mut hello = vec![TYPE_HELLO, 2, 0, 0];
        hello.extend_from_slice(&[7u8; 32]);
        assert!(matches!(h.open(&hello, me, now), Open::Drop)); // locked out for new handshakes
        assert!(matches!(h.open(&p.seal(b"still here"), me, now), Open::Msg(_))); // the live session keeps working
    }

    #[test]
    fn replay_window() {
        let mut w = Window { top: 0, bits: 0, any: false };
        assert!(w.accept(5) && w.accept(3) && !w.accept(3) && w.accept(200) && !w.accept(5) && w.accept(100));
    }

    #[test]
    fn disabled_is_plain() {
        let h = Secure::new(None);
        assert!(matches!(h.open(&[1, 2, 3], "1.2.3.4:5".parse().unwrap(), Instant::now()), Open::Same));
        assert!(matches!(h.seal(b"abc", "1.2.3.4:5".parse().unwrap()), Some(Cow::Borrowed(_))));
    }
}
