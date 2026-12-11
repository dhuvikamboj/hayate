//! Hayate host: receives controller state over UDP, injects it, echoes timing back.
//!
//! Wire format (little-endian). Phone -> host, INPUT, 36 bytes:
//!   0  u8  type = 1        1  u8  version = 1     2  u16 buttons (XInput bit layout)
//!   4  u32 seq             8  u64 t_send_us (phone monotonic clock)
//!   16 u64 t_touch_us (phone monotonic clock, time of the touch that produced this state)
//!   24 i16 lx  26 i16 ly  28 i16 rx  30 i16 ry   (XInput: +y = up)
//!   32 u8 lt   33 u8 rt   34 u16 reserved
//! Host -> phone, ECHO, 28 bytes:
//!   0 u8 type = 2  1 u8 version  2 u16 reserved  4 u32 seq  8 u64 t_send_us (echoed)
//!   16 u64 t_host_us (host monotonic clock at receive)  24 u32 inject_ns
//!
//! Every INPUT packet carries the full state, so a lost packet is simply replaced by the next one.
//!
//! Video (see video.rs for the VIDEO packet). Phone video socket -> host:
//!   PING 16 bytes: 0 u8 type = 5  1 u8 version  2 u16 reserved  4 u32 seq  8 u64 t_phone_us
//!     -> host replies PONG 24 bytes: same first 16 bytes with type = 6, then 16 u64 t_host_us.
//!     The ping source becomes the video destination. Phone derives the clock offset from these.
//!   KEYFRAME request 4 bytes: 0 u8 type = 4  1 u8 version  2 u8 flags (bit0: an LTR refresh will do)
//!     (sent when a frame can't be repaired)
//!   NACK (type 7), BITRATE (type 8), ACK (type 9): formats in video.rs
//!
//! Authentication + encryption (pairing code, on by default): see auth.rs. Everything after the handshake is sealed.
//!
//! Remote keyboard and mouse (type 21, off unless GR_REMOTE=1): see remote.rs.
//!
//! Discovery (UDP port 7778, any interface): phone broadcasts DISCOVER 4 bytes (0 u8 type = 11  1 u8 version), the host
//!   answers unicast HOST: 0 u8 type = 12  1 u8 version  2 u16 port (the input/video port)  4.. utf8 text
//!   "<name>" or "<name>\n<ip>" (the ip only when GR_BIND is set: the phone must then use it, not the reply's source).
//!
//! All host times are now_us(): on macOS CLOCK_UPTIME_RAW, shared with the capture helper.

mod auth;
mod inject;
mod remote;
mod video;

use std::net::UdpSocket;
use std::time::{Duration, Instant};

const DEFAULT_PORT: u16 = 7777;
pub const TYPE_INPUT: u8 = 1;
const TYPE_ECHO: u8 = 2;
pub const TYPE_VIDEO: u8 = 3;
pub const TYPE_KEYFRAME: u8 = 4;
pub const TYPE_PING: u8 = 5;
const TYPE_PONG: u8 = 6;
pub const TYPE_NACK: u8 = 7;
pub const TYPE_BITRATE: u8 = 8;
pub const TYPE_ACK: u8 = 9;
pub const TYPE_RESOLUTION: u8 = 18;
/// host -> phone: [19, 1, large motor, small motor] (0..255 each); sent on change and repeated every 500 ms while on.
pub const TYPE_RUMBLE: u8 = 19;
pub const TYPE_LED: u8 = 20; // host -> phone [20, 1, slot 0..3]: the virtual pad's player number
pub const TYPE_AUDIO: u8 = 10;
const TYPE_DISCOVER: u8 = 11;
const TYPE_HOST: u8 = 12;
const DISCOVERY_PORT: u16 = 7778;
pub const VERSION: u8 = 1;
const INPUT_LEN: usize = 36;
const ECHO_LEN: usize = 28;

/// Microseconds on the host clock that every timestamp uses.
#[cfg(target_os = "macos")]
pub fn now_us() -> u64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_UPTIME_RAW, &mut ts) };
    ts.tv_sec as u64 * 1_000_000 + ts.tv_nsec as u64 / 1000
}
/// QueryPerformanceCounter, shared with the Windows capture helper (a separate process).
#[cfg(windows)]
pub fn now_us() -> u64 {
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    let (mut t, mut f) = (0i64, 0i64);
    unsafe {
        let _ = QueryPerformanceCounter(&mut t);
        let _ = QueryPerformanceFrequency(&mut f);
    }
    (t as u128 * 1_000_000 / f as u128) as u64
}
/// Linux: CLOCK_MONOTONIC, shared with the capture helper (a separate process).
#[cfg(target_os = "linux")]
pub fn now_us() -> u64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as u64 * 1_000_000 + ts.tv_nsec as u64 / 1000
}
#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
pub fn now_us() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_micros() as u64
}

fn pong(ping: &[u8], t_host_us: u64) -> [u8; 24] {
    let mut b = [0u8; 24];
    b[..16].copy_from_slice(&ping[..16]);
    b[0] = TYPE_PONG;
    b[16..24].copy_from_slice(&t_host_us.to_le_bytes());
    b
}

/// Big kernel buffers so a keyframe burst (100+ packets) doesn't overflow them.
#[cfg(unix)]
fn grow_buffers(sock: &UdpSocket) {
    use std::os::fd::AsRawFd;
    let size: libc::c_int = 4 << 20;
    for opt in [libc::SO_SNDBUF, libc::SO_RCVBUF] {
        unsafe {
            libc::setsockopt(sock.as_raw_fd(), libc::SOL_SOCKET, opt, &size as *const _ as *const libc::c_void,
                std::mem::size_of_val(&size) as libc::socklen_t);
        }
    }
}
#[cfg(not(unix))]
fn grow_buffers(_: &UdpSocket) {}

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Pad {
    pub buttons: u16,
    pub lx: i16,
    pub ly: i16,
    pub rx: i16,
    pub ry: i16,
    pub lt: u8,
    pub rt: u8,
}

#[derive(Debug, PartialEq)]
struct Input {
    seq: u32,
    t_send_us: u64,
    pad: Pad,
}

fn parse(b: &[u8]) -> Option<Input> {
    if b.len() != INPUT_LEN || b[0] != TYPE_INPUT || b[1] != VERSION {
        return None;
    }
    let u16_at = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
    let i16_at = |i: usize| i16::from_le_bytes([b[i], b[i + 1]]);
    Some(Input {
        seq: u32::from_le_bytes(b[4..8].try_into().unwrap()),
        t_send_us: u64::from_le_bytes(b[8..16].try_into().unwrap()),
        pad: Pad {
            buttons: u16_at(2),
            lx: i16_at(24),
            ly: i16_at(26),
            rx: i16_at(28),
            ry: i16_at(30),
            lt: b[32],
            rt: b[33],
        },
    })
}

fn echo(seq: u32, t_send_us: u64, t_host_us: u64, inject_ns: u32) -> [u8; ECHO_LEN] {
    let mut b = [0u8; ECHO_LEN];
    b[0] = TYPE_ECHO;
    b[1] = VERSION;
    b[4..8].copy_from_slice(&seq.to_le_bytes());
    b[8..16].copy_from_slice(&t_send_us.to_le_bytes());
    b[16..24].copy_from_slice(&t_host_us.to_le_bytes());
    b[24..28].copy_from_slice(&inject_ns.to_le_bytes());
    b
}

/// Newer than the last applied packet? A big jump backwards means the phone app restarted.
fn is_fresh(seq: u32, last: Option<u32>) -> bool {
    match last {
        None => true,
        Some(l) => seq > l || l.wrapping_sub(seq) > 1000,
    }
}

#[derive(Default)]
struct Stats {
    applied: u32,
    stale: u32,
    lost: u32,
    max_gap: Duration,
    inject_total: Duration,
    inject_max: Duration,
}

fn host_name() -> String {
    std::env::var("COMPUTERNAME")
        .ok()
        .or_else(|| std::process::Command::new("hostname").output().ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "host".into())
}

fn host_reply(port: u16, name: &str, bind: Option<&str>) -> Vec<u8> {
    let mut r = vec![TYPE_HOST, VERSION];
    r.extend_from_slice(&port.to_le_bytes());
    r.extend_from_slice(name.as_bytes());
    if let Some(ip) = bind {
        r.push(b'\n');
        r.extend_from_slice(ip.as_bytes());
    }
    r
}

/// Answers DISCOVER broadcasts so the phone can list hosts. Own thread and socket: the main socket may be bound to one adapter,
/// which (on Windows) would not receive broadcasts. Port busy (a second server on this PC): discovery is skipped, not fatal.
fn discovery(port: u16, bind: Option<String>) {
    let Ok(sock) = UdpSocket::bind(("0.0.0.0", DISCOVERY_PORT)) else {
        eprintln!("discovery port {DISCOVERY_PORT} busy; this host will not be listed in the app");
        return;
    };
    let reply = host_reply(port, &host_name(), bind.as_deref());
    std::thread::spawn(move || {
        let mut buf = [0u8; 16];
        while let Ok((n, from)) = sock.recv_from(&mut buf) {
            if n >= 2 && buf[0] == TYPE_DISCOVER {
                let _ = sock.send_to(&reply, from);
            }
        }
    });
}

fn main() {
    // Without injection we still echo, so network latency can be measured on its own.
    let mut injector = inject::Injector::new()
        .inspect_err(|e| eprintln!("input injection unavailable ({e}); running in measure-only mode"))
        .ok();
    let port = std::env::args().nth(1).and_then(|p| p.parse().ok()).unwrap_or(DEFAULT_PORT);
    // GR_BIND=<this PC's IP>: on a PC with several network adapters, replies leave from whichever address the routing
    // table picks, and the phone's connected socket ignores replies from any other address (RTT "-", loss 100%).
    let bind_ip = std::env::var("GR_BIND").unwrap_or_else(|_| "0.0.0.0".into());
    let sock = UdpSocket::bind((bind_ip.as_str(), port)).expect("bind UDP port (GR_BIND must be one of this PC's addresses)");
    sock.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
    grow_buffers(&sock);
    discovery(port, std::env::var("GR_BIND").ok());
    println!("listening on UDP {port} ({})", if injector.is_some() { inject::BACKEND } else { "measure only" });
    let video = video::start(sock.try_clone().unwrap());
    let no_ltr = std::env::var("GR_NO_LTR").is_ok_and(|v| v == "1"); // recover with keyframes only (A/B)
    let no_abr = std::env::var("GR_NO_ABR").is_ok_and(|v| v == "1"); // ignore the phone's bitrate requests (A/B)

    let secure = auth::SECURE.get_or_init(auth::Secure::from_env);
    let remote_on = remote::allowed();
    let mut remote = if remote_on { remote::Remote::new().inspect_err(|e| eprintln!("remote keyboard/mouse unavailable ({e})")).ok() } else { None };
    if remote.is_some() { println!("remote keyboard and mouse: ON (GR_REMOTE=1)"); }
    let mut remote_told = Instant::now() - Duration::from_secs(5);
    let mut buf = [0u8; 1500];
    let mut last_seq: Option<u32> = None;
    let mut last_arrival: Option<Instant> = None;
    let mut stats = Stats::default();
    let mut stats_since = Instant::now();
    let mut rumble_sent: (u16, Instant) = (0, Instant::now());
    let mut led_sent: (u8, Instant) = (255, Instant::now());

    loop {
        if let Ok((n, from)) = sock.recv_from(&mut buf) {
            let now = Instant::now();
            let t_host_us = now_us();
            let msg = &buf[..n];
            let opened;
            let msg: &[u8] = match secure.open(msg, from, now) {
                auth::Open::Same => msg,
                auth::Open::Msg(v) => {
                    opened = v;
                    &opened
                }
                auth::Open::Reply(r) => {
                    let _ = sock.send_to(&r, from);
                    continue;
                }
                auth::Open::Drop => continue,
            };
            match (msg.first(), &video) {
                (Some(&TYPE_PING), Some(v)) if msg.len() == 16 => {
                    v.set_dest(from);
                    let _ = auth::send_to(&sock, &pong(msg, t_host_us), from);
                    continue;
                }
                (Some(&TYPE_KEYFRAME), Some(v)) => {
                    if !no_ltr && msg.len() >= 3 && msg[2] & 1 != 0 { v.request_refresh() } else { v.request_keyframe() }
                    continue;
                }
                (Some(&TYPE_BITRATE), Some(v)) if msg.len() == 8 => {
                    if !no_abr {
                        v.set_bitrate(u32::from_le_bytes(msg[4..8].try_into().unwrap()));
                    }
                    continue;
                }
                (Some(&TYPE_RESOLUTION), Some(v)) if msg.len() == 8 => {
                    v.set_width(u32::from_le_bytes(msg[4..8].try_into().unwrap()));
                    continue;
                }
                (Some(&TYPE_ACK), Some(v)) if msg.len() == 8 => {
                    v.ack(u32::from_le_bytes(msg[4..8].try_into().unwrap()));
                    continue;
                }
                (Some(&TYPE_NACK), Some(v)) => {
                    if let Some((frame, frags)) = video::parse_nack(msg) {
                        v.resend(frame, &frags);
                    }
                    continue;
                }
                _ => {}
            }
            if msg.first() == Some(&remote::TYPE_REMOTE) {
                if let Some(cmd) = remote::parse(msg) {
                    let on = remote.is_some();
                    match (&mut remote, cmd) {
                        (Some(r), c) if !matches!(c, remote::Cmd::Query) => r.apply(c),
                        _ => {}
                    }
                    // Tell the phone whether this PC allows it: on a QUERY, and (at most once a second) when a command was refused.
                    if on == false && remote_told.elapsed() < Duration::from_secs(1) { continue; }
                    if on == false || msg[2] == 254 {
                        let _ = auth::send_to(&sock, &[remote::TYPE_REMOTE, 1, 255, on as u8], from);
                        remote_told = Instant::now();
                    }
                }
                continue;
            }
            let Some(input) = parse(msg) else { continue };

            let mut inject_ns = 0;
            if is_fresh(input.seq, last_seq) {
                if let Some(l) = last_seq.filter(|&l| input.seq > l) {
                    stats.lost += input.seq - l - 1;
                }
                let dt = last_arrival.map_or(Duration::ZERO, |a| now - a);
                stats.max_gap = stats.max_gap.max(dt);
                // Clamp so a pause in packets doesn't turn into one huge mouse jump.
                if let Some(inj) = injector.as_mut() {
                    inj.apply(&input.pad, dt.min(Duration::from_millis(50)).as_secs_f32());
                }
                let took = now.elapsed();
                inject_ns = took.as_nanos().min(u32::MAX as u128) as u32;
                stats.applied += 1;
                stats.inject_total += took;
                stats.inject_max = stats.inject_max.max(took);
                last_seq = Some(input.seq);
                last_arrival = Some(now);
            } else {
                stats.stale += 1;
            }
            let _ = auth::send_to(&sock, &echo(input.seq, input.t_send_us, t_host_us, inject_ns), from);
            if let Some(inj) = injector.as_ref() {
                let r = inj.rumble();
                if r != rumble_sent.0 || (r != 0 && rumble_sent.1.elapsed() >= Duration::from_millis(500)) {
                    let _ = auth::send_to(&sock, &[TYPE_RUMBLE, 1, (r >> 8) as u8, r as u8], from);
                    rumble_sent = (r, Instant::now());
                }
                let led = inj.led();
                if led != 255 && (led != led_sent.0 || led_sent.1.elapsed() >= Duration::from_secs(1)) {
                    let _ = auth::send_to(&sock, &[TYPE_LED, 1, led], from);
                    led_sent = (led, Instant::now());
                }
            }
        }

        if stats_since.elapsed() >= Duration::from_secs(1) {
            if let Some(inj) = injector.as_mut() {
                inj.idle();
            }
            if let Some(r) = remote.as_mut() {
                r.idle();
            }
            if stats.applied > 0 {
                println!(
                    "pkts/s {:4}  lost {:3}  stale {:3}  max gap {:5.1} ms  inject avg {:5.1} us max {:6.1} us",
                    stats.applied,
                    stats.lost,
                    stats.stale,
                    stats.max_gap.as_secs_f64() * 1e3,
                    stats.inject_total.as_secs_f64() * 1e6 / stats.applied as f64,
                    stats.inject_max.as_secs_f64() * 1e6,
                );
            }
            if let Some(v) = &video {
                let mut s = v.stats.lock().unwrap();
                if s.frames > 0 {
                    let f = s.frames as f64;
                    println!(
                        "video {:3} fps  {:5.1} Mbps (target {:4.1})  key {:2}  capture {:4.1} ms  encode {:4.1} ms  resent {}  send errors {}",
                        s.frames,
                        s.bytes as f64 * 8.0 / 1e6,
                        v.bitrate_kbps.load(std::sync::atomic::Ordering::Relaxed) as f64 / 1e3,
                        s.keyframes,
                        s.capture_us as f64 / f / 1e3,
                        s.encode_us as f64 / f / 1e3,
                        s.resent,
                        s.send_err,
                    );
                }
                *s = video::VideoStats::default();
            }
            stats = Stats::default();
            stats_since = Instant::now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_input_packet() {
        let mut b = [0u8; INPUT_LEN];
        b[0] = TYPE_INPUT;
        b[1] = VERSION;
        b[2..4].copy_from_slice(&0x1001u16.to_le_bytes());
        b[4..8].copy_from_slice(&42u32.to_le_bytes());
        b[8..16].copy_from_slice(&123_456u64.to_le_bytes());
        b[24..26].copy_from_slice(&(-32768i16).to_le_bytes());
        b[30..32].copy_from_slice(&32767i16.to_le_bytes());
        b[33] = 255;
        let i = parse(&b).unwrap();
        assert_eq!((i.seq, i.t_send_us), (42, 123_456));
        assert_eq!(i.pad, Pad { buttons: 0x1001, lx: -32768, ry: 32767, rt: 255, ..Pad::default() });
        assert!(parse(&b[..35]).is_none());
        b[1] = 9;
        assert!(parse(&b).is_none());
    }

    #[test]
    fn host_reply_layout() {
        assert_eq!(host_reply(7777, "PC", None), [12, 1, 0x61, 0x1e, b'P', b'C']);
        assert_eq!(&host_reply(7771, "PC", Some("10.0.0.2"))[4..], b"PC\n10.0.0.2");
    }

    #[test]
    fn freshness() {
        assert!(is_fresh(5, None));
        assert!(is_fresh(6, Some(5)));
        assert!(!is_fresh(5, Some(5)));
        assert!(!is_fresh(4, Some(5)));
        assert!(is_fresh(1, Some(50_000))); // phone restarted
    }
}
