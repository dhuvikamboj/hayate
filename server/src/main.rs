//! Game remote host: receives controller state over UDP, injects it, echoes timing back.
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
//! All host times are now_us(): on macOS CLOCK_UPTIME_RAW, shared with the capture helper.

mod inject;
mod video;

use std::net::UdpSocket;
use std::time::{Duration, Instant};

const DEFAULT_PORT: u16 = 7777;
const TYPE_INPUT: u8 = 1;
const TYPE_ECHO: u8 = 2;
pub const TYPE_VIDEO: u8 = 3;
const TYPE_KEYFRAME: u8 = 4;
const TYPE_PING: u8 = 5;
const TYPE_PONG: u8 = 6;
const TYPE_NACK: u8 = 7;
const TYPE_BITRATE: u8 = 8;
const TYPE_ACK: u8 = 9;
pub const TYPE_AUDIO: u8 = 10;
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
#[cfg(not(any(target_os = "macos", windows)))]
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
    println!("listening on UDP {port} ({})", if injector.is_some() { inject::BACKEND } else { "measure only" });
    let video = video::start(sock.try_clone().unwrap());
    let no_ltr = std::env::var("GR_NO_LTR").is_ok_and(|v| v == "1"); // recover with keyframes only (A/B)
    let no_abr = std::env::var("GR_NO_ABR").is_ok_and(|v| v == "1"); // ignore the phone's bitrate requests (A/B)

    let mut buf = [0u8; 1500];
    let mut last_seq: Option<u32> = None;
    let mut last_arrival: Option<Instant> = None;
    let mut stats = Stats::default();
    let mut stats_since = Instant::now();

    loop {
        if let Ok((n, from)) = sock.recv_from(&mut buf) {
            let now = Instant::now();
            let t_host_us = now_us();
            let msg = &buf[..n];
            match (msg.first(), &video) {
                (Some(&TYPE_PING), Some(v)) if n == 16 => {
                    v.set_dest(from);
                    let _ = sock.send_to(&pong(msg, t_host_us), from);
                    continue;
                }
                (Some(&TYPE_KEYFRAME), Some(v)) => {
                    if !no_ltr && n >= 3 && msg[2] & 1 != 0 { v.request_refresh() } else { v.request_keyframe() }
                    continue;
                }
                (Some(&TYPE_BITRATE), Some(v)) if n == 8 => {
                    if !no_abr {
                        v.set_bitrate(u32::from_le_bytes(msg[4..8].try_into().unwrap()));
                    }
                    continue;
                }
                (Some(&TYPE_ACK), Some(v)) if n == 8 => {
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
            let _ = sock.send_to(&echo(input.seq, input.t_send_us, t_host_us, inject_ns), from);
        }

        if stats_since.elapsed() >= Duration::from_secs(1) {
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
    fn freshness() {
        assert!(is_fresh(5, None));
        assert!(is_fresh(6, Some(5)));
        assert!(!is_fresh(5, Some(5)));
        assert!(!is_fresh(4, Some(5)));
        assert!(is_fresh(1, Some(50_000))); // phone restarted
    }
}
