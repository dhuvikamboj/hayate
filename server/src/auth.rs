//! PIN authentication for the UDP link. Every packet except discovery and the auth messages is dropped unless its source
//! address (ip:port) completed this handshake in the last SESSION seconds; each accepted packet refreshes that.
//!
//!   HELLO     phone -> host  4 bytes: 0 u8 type = 13  1 u8 version
//!   CHALLENGE host -> phone 20 bytes: type = 14, version, 2 reserved, 16 bytes random nonce
//!   AUTH      phone -> host 20 bytes: type = 15, version, 2 reserved, 16 bytes = HMAC-SHA256(pin, "gameremote-auth" ++ nonce)[..16]
//!   OK        host -> phone  4 bytes: type = 16, version
//!   DENIED    host -> phone  4 bytes: type = 17, version, code (1 = not authenticated, 2 = wrong PIN)
//!
//! The PIN never crosses the network. Limits, on purpose: packets are not encrypted or signed (an attacker who can spoof a
//! UDP source address on the LAN after a session starts could inject input, and video/audio can be sniffed); 6 digits can
//! be brute-forced offline from a captured handshake. It keeps other people on the WiFi from using the host.

use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

pub const TYPE_HELLO: u8 = 13;
pub const TYPE_CHALLENGE: u8 = 14;
pub const TYPE_AUTH: u8 = 15;
pub const TYPE_OK: u8 = 16;
pub const TYPE_DENIED: u8 = 17;
const SESSION: Duration = Duration::from_secs(15);
const DENY_EVERY: Duration = Duration::from_millis(200);
const MAX_FAILS: u32 = 5; // per IP, then silence for LOCKOUT
const LOCKOUT: Duration = Duration::from_secs(30);
const TAG: &[u8] = b"gameremote-auth";

pub enum Check {
    Allow,
    Reply(Vec<u8>),
    Drop,
}

pub struct Auth {
    pin: Option<String>,
    sessions: HashMap<SocketAddr, Instant>,
    pending: HashMap<SocketAddr, [u8; 16]>,
    fails: HashMap<IpAddr, (u32, Instant)>,
    denied_at: HashMap<SocketAddr, Instant>,
    counter: u64,
}

impl Auth {
    /// GR_PIN=<digits> | off; else the PIN in ./gameremote.pin; else a new random 6 digits, saved there.
    pub fn from_env() -> Auth {
        let pin = match std::env::var("GR_PIN").ok().map(|v| v.trim().to_string()) {
            Some(v) if v.eq_ignore_ascii_case("off") => None,
            Some(v) if !v.is_empty() => Some(v),
            _ => Some(std::fs::read_to_string("gameremote.pin").ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| {
                let p = format!("{:06}", rand64(0) % 1_000_000);
                let _ = std::fs::write("gameremote.pin", &p);
                p
            })),
        };
        match &pin {
            Some(p) => println!("auth: PIN {p} (saved in gameremote.pin; GR_PIN=<digits> sets it, GR_PIN=off disables auth)"),
            None => println!("auth: OFF (GR_PIN=off): anyone on the network can control this PC"),
        }
        Auth::new(pin)
    }

    pub fn new(pin: Option<String>) -> Auth {
        Auth { pin, sessions: HashMap::new(), pending: HashMap::new(), fails: HashMap::new(), denied_at: HashMap::new(), counter: 0 }
    }

    pub fn check(&mut self, msg: &[u8], from: SocketAddr, now: Instant) -> Check {
        let Some(pin) = &self.pin else { return Check::Allow };
        let Some(&ty) = msg.first() else { return Check::Drop };
        if let Some((n, t)) = self.fails.get(&from.ip()) {
            if *n >= MAX_FAILS && now.duration_since(*t) < LOCKOUT {
                return Check::Drop;
            }
        }
        match ty {
            TYPE_HELLO => {
                self.counter += 1;
                let mut nonce = [0u8; 16];
                nonce[..8].copy_from_slice(&rand64(self.counter).to_le_bytes());
                nonce[8..].copy_from_slice(&rand64(self.counter ^ 0x5555).to_le_bytes());
                self.pending.insert(from, nonce);
                if self.pending.len() > 64 {
                    self.pending.retain(|a, _| *a == from);
                }
                let mut r = vec![TYPE_CHALLENGE, 1, 0, 0];
                r.extend_from_slice(&nonce);
                Check::Reply(r)
            }
            TYPE_AUTH if msg.len() == 20 => {
                let ok = self.pending.remove(&from).is_some_and(|nonce| mac(pin, &nonce)[..] == msg[4..20]);
                if ok {
                    self.fails.remove(&from.ip());
                    self.sessions.insert(from, now);
                    Check::Reply(vec![TYPE_OK, 1, 0, 0])
                } else {
                    let f = self.fails.entry(from.ip()).or_insert((0, now));
                    if now.duration_since(f.1) > LOCKOUT {
                        *f = (0, now);
                    }
                    f.0 += 1;
                    f.1 = now;
                    Check::Reply(vec![TYPE_DENIED, 1, 2, 0])
                }
            }
            crate::TYPE_PING | crate::TYPE_INPUT | crate::TYPE_KEYFRAME | crate::TYPE_NACK | crate::TYPE_BITRATE | crate::TYPE_ACK => {
                if self.sessions.get(&from).is_some_and(|t| now.duration_since(*t) < SESSION) {
                    self.sessions.insert(from, now);
                    return Check::Allow;
                }
                if self.denied_at.get(&from).is_some_and(|t| now.duration_since(*t) < DENY_EVERY) {
                    return Check::Drop;
                }
                self.denied_at.insert(from, now);
                if self.denied_at.len() > 256 {
                    self.denied_at.retain(|_, t| now.duration_since(*t) < DENY_EVERY);
                    self.sessions.retain(|_, t| now.duration_since(*t) < SESSION);
                }
                Check::Reply(vec![TYPE_DENIED, 1, 1, 0])
            }
            _ => Check::Drop,
        }
    }
}

pub fn mac(pin: &str, nonce: &[u8; 16]) -> [u8; 16] {
    let mut m = TAG.to_vec();
    m.extend_from_slice(nonce);
    hmac_sha256(pin.as_bytes(), &m)[..16].try_into().unwrap()
}

/// Random enough for nonces and a PIN: SipHash keyed by the OS-seeded RandomState, over time and a counter. No dependency.
fn rand64(extra: u64) -> u64 {
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(extra);
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
    h.finish()
}

fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3,
        0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
        0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
        0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [t1.wrapping_add(t2), v[0], v[1], v[2], v[3].wrapping_add(t1), v[4], v[5], v[6]];
        }
        for i in 0..8 {
            h[i] = h[i].wrapping_add(v[i]);
        }
    }
    let mut out = [0u8; 32];
    for i in 0..8 {
        out[i * 4..i * 4 + 4].copy_from_slice(&h[i].to_be_bytes());
    }
    out
}

fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..32].copy_from_slice(&sha256(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner: Vec<u8> = k.iter().map(|b| b ^ 0x36).collect();
    inner.extend_from_slice(msg);
    let mut outer: Vec<u8> = k.iter().map(|b| b ^ 0x5c).collect();
    outer.extend_from_slice(&sha256(&inner));
    sha256(&outer)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn sha_and_hmac_vectors() {
        assert_eq!(hex(&sha256(b"abc")), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(
            hex(&hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn handshake() {
        let mut a = Auth::new(Some("123456".into()));
        let (me, now) = ("10.0.0.5:4000".parse().unwrap(), Instant::now());
        let input = [crate::TYPE_INPUT, 1];
        assert!(matches!(a.check(&input, me, now), Check::Reply(r) if r[0] == TYPE_DENIED && r[2] == 1));
        let Check::Reply(ch) = a.check(&[TYPE_HELLO, 1, 0, 0], me, now) else { panic!() };
        assert_eq!(ch[0], TYPE_CHALLENGE);
        let mut auth = vec![TYPE_AUTH, 1, 0, 0];
        auth.extend_from_slice(&mac("123456", ch[4..20].try_into().unwrap()));
        assert!(matches!(a.check(&auth, me, now), Check::Reply(r) if r[0] == TYPE_OK));
        assert!(matches!(a.check(&input, me, now), Check::Allow));
        assert!(matches!(a.check(&input, "10.0.0.6:4000".parse().unwrap(), now), Check::Reply(_))); // another address is not in
        assert!(matches!(a.check(&input, me, now + SESSION * 2), Check::Reply(_))); // expired
    }

    #[test]
    fn wrong_pin_locks_out() {
        let mut a = Auth::new(Some("123456".into()));
        let (me, now) = ("10.0.0.5:4000".parse().unwrap(), Instant::now());
        for _ in 0..MAX_FAILS {
            let Check::Reply(ch) = a.check(&[TYPE_HELLO, 1, 0, 0], me, now) else { panic!() };
            let mut auth = vec![TYPE_AUTH, 1, 0, 0];
            auth.extend_from_slice(&mac("000000", ch[4..20].try_into().unwrap()));
            assert!(matches!(a.check(&auth, me, now), Check::Reply(r) if r[2] == 2));
        }
        assert!(matches!(a.check(&[TYPE_HELLO, 1, 0, 0], me, now), Check::Drop));
    }

    #[test]
    fn disabled_allows_all() {
        assert!(matches!(Auth::new(None).check(&[crate::TYPE_INPUT], "1.2.3.4:5".parse().unwrap(), Instant::now()), Check::Allow));
    }
}
