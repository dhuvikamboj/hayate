//! Video: run the capture/encode helper, split each frame into UDP packets, send to the phone.
//!
//! VIDEO packet, host -> phone, 48-byte header + up to MAX_PAYLOAD bytes of Annex-B H.264:
//!   0 u8 type = 3   1 u8 version   2 u8 flags   3 u8 reserved
//!   flags: bit0 keyframe, bit1 send ACK once decoded, bit2 LTR refresh (decodes after loss without a keyframe)
//!   4 u32 frame_id  8 u16 frag_index  10 u16 frag_count  12 u16 width  14 u16 height
//!   16 u64 t_capture_us  24 u64 t_delivered_us  32 u64 t_encoded_us  40 u64 t_sent_us  (host clock)
//!
//! AUDIO packet, host -> phone: 0 u8 type = 10  1 u8 version  2 u8 channels  3 u8 burst_ms (how coarsely the helper delivers: the phone widens its cushion by it)  4 u32 seq
//!   8 u64 t_capture_us (first sample)  16 u64 t_sent_us  24.. PCM s16le interleaved, 48 kHz, AUDIO_FRAMES frames.
//!   Not kept for resend: a late audio packet is useless, the phone just plays on.
//!
//! NACK, phone -> host: 0 u8 type = 7  1 u8 version  2 u16 n  4 u32 frame_id  8 n x u16 frag_index
//!   (n = 0: resend the whole frame). The host keeps the last HISTORY frames' packets and resends them
//!   unchanged, so t_sent_us stays the original send time and a repaired frame shows its real delay.
//! BITRATE, phone -> host: 0 u8 type = 8  1 u8 version  2 u16 reserved  4 u32 kbps (encoder target)
//! RESOLUTION, phone -> host: 0 u8 type = 18  1 u8 version  2 u16 reserved  4 u32 max width in pixels (the helper is restarted when it
//!   differs from the current one: picture pauses ~1-2 s; height follows the screen's aspect ratio)
//! ACK, phone -> host: 0 u8 type = 9  1 u8 version  2 u16 reserved  4 u32 frame_id (fed to the decoder)
//! KEYFRAME request (main.rs) byte 2 bit0 = the decoder still holds acknowledged frames, so an LTR refresh
//! will do (Mac helper; a keyframe if nothing was acknowledged).
//!
//! Test knobs: GR_DROP=<percent> random packet loss; GR_RATE=<Mbps> a bottleneck link whose queue holds
//! GR_QUEUE_MS (default 200) of traffic. GR_PACE=<x>: send each frame's packets at x times the target
//! bitrate (token bucket, 8-packet burst) instead of all at once. GR_NO_LTR=1 (main.rs): recover with keyframes
//! only, never an LTR refresh.

use std::io::{BufReader, Read, Write};
use std::net::{SocketAddr, UdpSocket};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::{TYPE_AUDIO, TYPE_VIDEO, VERSION, now_us};

pub const HEADER: usize = 48;
/// 1400-byte packets stay under every common MTU (WiFi, USB tethering, VPNs): no IP fragmentation.
pub const MAX_PAYLOAD: usize = 1400 - HEADER;
/// Frames kept for retransmission: ~0.5 s at 60 fps, longer than the phone waits before giving up.
const HISTORY: usize = 32;
/// 5 ms at 48 kHz per AUDIO packet (960 B stereo): small enough that one loss is a short dropout.
const AUDIO_FRAMES: usize = 240;
/// How coarsely the helper delivers audio, in ms (AUDIO header byte 3): the phone sizes its jitter cushion from it.
/// WASAPI loopback hands over ~10 ms buffers (two packets back to back); the Mac's Core Audio tap ~2.7 ms.
const AUDIO_BURST_MS: u8 = if cfg!(windows) { 10 } else { 0 };

pub struct Video {
    dest: Mutex<Option<SocketAddr>>,
    helper_stdin: Mutex<ChildStdin>,
    pub stats: Mutex<VideoStats>,
    sock: UdpSocket,
    history: Mutex<VecDeque<(u32, Vec<Vec<u8>>)>>,
    ltr: Mutex<VecDeque<(u32, u32)>>, // (frame_id, helper's LTR token), last HISTORY frames
    loss: Mutex<Loss>,
    pacer: Option<Mutex<Pacer>>,
    link: Option<Mutex<Link>>,
    pub bitrate_kbps: AtomicU32,
    bin: String,
    child: Mutex<Option<Child>>,
    width: AtomicU32,
    helper_gen: AtomicU32, // bumped per helper start: an old sender thread ending is not news
    restarted: Mutex<Instant>,
}

/// GR_DROP=<percent>: throw away that share of video packets (retransmits too) at random, to test recovery.
struct Loss {
    pct: f64,
    rng: u64,
}

impl Loss {
    fn drop_next(&mut self) -> bool {
        if self.pct <= 0.0 {
            return false;
        }
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        ((self.rng % 10_000) as f64) < self.pct * 100.0
    }
}

#[derive(Default)]
pub struct VideoStats {
    pub frames: u32,
    pub keyframes: u32,
    pub bytes: u64,
    pub capture_us: u64, // capture -> delivered to us by the OS
    pub encode_us: u64,  // delivered -> encoded
    pub send_err: u32,
    pub resent: u32,
}

impl Video {
    /// The phone's video socket pings us; its address is where frames go.
    pub fn set_dest(&self, addr: SocketAddr) {
        let mut d = self.dest.lock().unwrap();
        if *d != Some(addr) {
            println!("video -> {addr}");
            *d = Some(addr);
            drop(d);
            self.request_keyframe();
        }
    }

    pub fn request_keyframe(&self) {
        let _ = self.helper_stdin.lock().unwrap().write_all(b"k");
    }

    /// Recover from loss with an LTR refresh instead of a keyframe (helpers without LTR treat 'r' as 'k').
    pub fn request_refresh(&self) {
        let _ = self.helper_stdin.lock().unwrap().write_all(b"r");
    }

    /// ACK from the phone: tell the encoder that frame's reference is safe to predict from.
    pub fn ack(&self, frame_id: u32) {
        let Some(&(_, tok)) = self.ltr.lock().unwrap().iter().find(|(id, _)| *id == frame_id) else { return };
        let mut cmd = [b'a', 0, 0, 0, 0];
        cmd[1..].copy_from_slice(&tok.to_le_bytes());
        let _ = self.helper_stdin.lock().unwrap().write_all(&cmd);
    }

    /// New encoder target from the phone's rate controller.
    pub fn set_bitrate(&self, kbps: u32) {
        let kbps = kbps.clamp(500, 50_000);
        self.bitrate_kbps.store(kbps, Ordering::Relaxed);
        let mut cmd = [b'b', 0, 0, 0, 0];
        cmd[1..].copy_from_slice(&kbps.to_le_bytes());
        let _ = self.helper_stdin.lock().unwrap().write_all(&cmd);
    }

    /// NACK from the phone: resend those packets of `frame_id` (all of them if `frags` is empty).
    pub fn resend(&self, frame_id: u32, frags: &[u16]) {
        let Some(dest) = *self.dest.lock().unwrap() else { return };
        let history = self.history.lock().unwrap();
        let Some((_, pkts)) = history.iter().find(|(id, _)| *id == frame_id) else { return };
        let mut n = 0;
        let mut errors = 0;
        for (i, p) in pkts.iter().enumerate() {
            if frags.is_empty() || frags.contains(&(i as u16)) {
                errors += self.send(p, dest);
                n += 1;
            }
        }
        drop(history);
        let mut s = self.stats.lock().unwrap();
        s.resent += n;
        s.send_err += errors;
    }

    fn send(&self, pkt: &[u8], dest: SocketAddr) -> u32 {
        self.send_with(pkt, dest, true)
    }

    /// Audio shares the pacer and the GR_RATE link with video but not GR_DROP (which is for testing video recovery).
    fn send_audio(&self, pkt: &[u8], dest: SocketAddr) -> u32 {
        self.send_with(pkt, dest, false)
    }

    fn send_with(&self, pkt: &[u8], dest: SocketAddr, lossy: bool) -> u32 {
        if lossy && self.loss.lock().unwrap().drop_next() {
            return 0;
        }
        if let Some(p) = &self.pacer {
            p.lock().unwrap().enqueue(pkt, dest, self.bitrate_kbps.load(Ordering::Relaxed));
            return 0;
        }
        self.out(pkt, dest)
    }

    /// Onto the wire (or the simulated link).
    fn out(&self, pkt: &[u8], dest: SocketAddr) -> u32 {
        if let Some(link) = &self.link {
            link.lock().unwrap().enqueue(pkt, dest);
            return 0;
        }
        send_retry(&self.sock, pkt, dest)
    }
}

/// Parses a NACK packet into (frame_id, frag indices).
pub fn parse_nack(msg: &[u8]) -> Option<(u32, Vec<u16>)> {
    if msg.len() < 8 {
        return None;
    }
    let n = u16::from_le_bytes([msg[2], msg[3]]) as usize;
    let frags = msg.get(8..8 + 2 * n)?.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    Some((u32::from_le_bytes(msg[4..8].try_into().unwrap()), frags))
}

/// Starts the helper (or the program in GR_CAPTURE) and the sender thread.
pub fn start(sock: UdpSocket) -> Option<Arc<Video>> {
    let bin = std::env::var("GR_CAPTURE").ok().or(option_env!("CAPTURE_BIN").map(String::from)).or_else(default_helper);
    let Some(bin) = bin else {
        eprintln!("video: no capture backend on this OS yet; input only");
        return None;
    };
    // `server <port> [maxWidth fps bitrateMbps]`: everything after the port goes to the helper.
    let mut child = Command::new(&bin)
        .args(std::env::args().skip(2))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| eprintln!("video: cannot start {bin}: {e} (Windows: run `cargo build --release` once, `cargo run` skips capture.exe)"))
        .ok()?;
    let video = Arc::new(Video {
        dest: Mutex::new(None),
        helper_stdin: Mutex::new(child.stdin.take().unwrap()),
        stats: Mutex::new(VideoStats::default()),
        history: Mutex::new(VecDeque::with_capacity(HISTORY + 1)),
        ltr: Mutex::new(VecDeque::with_capacity(HISTORY + 1)),
        loss: Mutex::new(Loss {
            pct: std::env::var("GR_DROP").ok().and_then(|s| s.parse().ok()).unwrap_or(0.0),
            rng: 0x9e37_79b9_7f4a_7c15,
        }),
        pacer: None,
        link: std::env::var("GR_RATE").ok().and_then(|s| s.parse().ok()).map(|mbps| Mutex::new(Link::new(sock.try_clone().unwrap(), mbps))),
        bitrate_kbps: AtomicU32::new(std::env::args().nth(4).and_then(|s| s.parse::<u32>().ok()).unwrap_or(20) * 1000),
        bin,
        width: AtomicU32::new(std::env::args().nth(2).and_then(|s| s.parse().ok()).unwrap_or(1280)),
        helper_gen: AtomicU32::new(0),
        restarted: Mutex::new(Instant::now() - Duration::from_secs(60)),
        child: Mutex::new(None),
        sock,
    });
    let video = start_pacer(video);
    let pct = video.loss.lock().unwrap().pct;
    if pct > 0.0 {
        eprintln!("video: dropping {pct}% of video packets (GR_DROP)");
    }
    let stdout = child.stdout.take().unwrap();
    *video.child.lock().unwrap() = Some(child);
    spawn_sender(&video, stdout);
    Some(video)
}

fn spawn_sender(video: &Arc<Video>, stdout: std::process::ChildStdout) {
    let v = video.clone();
    let helper_gen = v.helper_gen.fetch_add(1, Ordering::SeqCst) + 1;
    std::thread::spawn(move || {
        sender(stdout, &v);
        if v.helper_gen.load(Ordering::SeqCst) == helper_gen {
            eprintln!("video: capture helper exited");
        }
    });
}

impl Video {
    /// The phone asked for another stream width: restart the helper with it (once per 3 s, 640..3840, even).
    pub fn set_width(self: &Arc<Self>, w: u32) {
        let w = w.clamp(640, 3840) & !1;
        let mut last = self.restarted.lock().unwrap();
        if w == self.width.load(Ordering::Relaxed) || last.elapsed() < Duration::from_secs(3) {
            return;
        }
        *last = Instant::now();
        eprintln!("video: restarting the capture helper at {w} px wide");
        self.width.store(w, Ordering::Relaxed);
        if let Some(mut old) = self.child.lock().unwrap().take() {
            let _ = old.kill();
            let _ = old.wait();
        }
        let args: Vec<String> = std::env::args().skip(2).collect();
        let fps = args.get(1).cloned().unwrap_or_else(|| "60".into());
        let mbps = (self.bitrate_kbps.load(Ordering::Relaxed) / 1000).max(1);
        let spawned = Command::new(&self.bin)
            .args([w.to_string(), fps, mbps.to_string()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn();
        let Ok(mut child) = spawned else {
            eprintln!("video: cannot restart the capture helper");
            return;
        };
        self.history.lock().unwrap().clear();
        self.ltr.lock().unwrap().clear();
        *self.helper_stdin.lock().unwrap() = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        *self.child.lock().unwrap() = Some(child);
        spawn_sender(self, stdout);
    }
}

/// Windows: capture.exe, built next to server.exe from src/bin/capture.
#[cfg(windows)]
fn default_helper() -> Option<String> {
    Some(std::env::current_exe().ok()?.with_file_name("capture.exe").to_str()?.into())
}
#[cfg(not(windows))]
fn default_helper() -> Option<String> {
    None
}

fn sender(stdout: impl Read, v: &Video) {
    let mut r = BufReader::with_capacity(1 << 20, stdout);
    let mut rec = Vec::with_capacity(1 << 20);
    // Random start: a restarted host never continues near the old ids, so the phone can't mistake new
    // frames for ones it already showed.
    let mut audio_seq: u32 = 0;
    let mut frame_id: u32 = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.subsec_nanos());
    loop {
        let mut len = [0u8; 4];
        if r.read_exact(&mut len).is_err() {
            return;
        }
        rec.resize(u32::from_le_bytes(len) as usize, 0);
        if r.read_exact(&mut rec).is_err() || rec.len() < 29 {
            return;
        }
        let flags = rec[0];
        if flags & 8 != 0 {
            let Some(dest) = *v.dest.lock().unwrap() else { continue };
            let ch = rec[1].max(1) as usize;
            let t_cap = u64::from_le_bytes(rec[5..13].try_into().unwrap()) / 1000;
            for (i, chunk) in rec[29..].chunks(AUDIO_FRAMES * 2 * ch).enumerate() {
                let mut pkt = Vec::with_capacity(24 + chunk.len());
                pkt.extend_from_slice(&[TYPE_AUDIO, VERSION, ch as u8, AUDIO_BURST_MS]);
                pkt.extend_from_slice(&audio_seq.to_le_bytes());
                pkt.extend_from_slice(&(t_cap + (i * AUDIO_FRAMES) as u64 * 1_000_000 / 48_000).to_le_bytes());
                pkt.extend_from_slice(&now_us().to_le_bytes());
                pkt.extend_from_slice(chunk);
                audio_seq = audio_seq.wrapping_add(1);
                let e = v.send_audio(&pkt, dest);
                v.stats.lock().unwrap().send_err += e;
            }
            continue;
        }
        let key = flags & 1 != 0;
        let (w, h) = (&rec[1..3], &rec[3..5]);
        let ns = |i: usize| u64::from_le_bytes(rec[i..i + 8].try_into().unwrap());
        let (t_cap, t_del, t_enc) = (ns(5) / 1000, ns(13) / 1000, ns(21) / 1000);
        let token = (flags & 2 != 0 && rec.len() >= 33).then(|| u32::from_le_bytes(rec[29..33].try_into().unwrap()));
        let payload = &rec[if token.is_some() { 33 } else { 29 }..];

        let Some(dest) = *v.dest.lock().unwrap() else { continue };
        frame_id = frame_id.wrapping_add(1);
        let count = payload.len().div_ceil(MAX_PAYLOAD).max(1);
        if count > u16::MAX as usize {
            continue;
        }
        let mut head = [0u8; HEADER];
        head[0] = TYPE_VIDEO;
        head[1] = VERSION;
        head[2] = flags & 7;
        head[4..8].copy_from_slice(&frame_id.to_le_bytes());
        head[10..12].copy_from_slice(&(count as u16).to_le_bytes());
        head[12..14].copy_from_slice(w);
        head[14..16].copy_from_slice(h);
        head[16..24].copy_from_slice(&t_cap.to_le_bytes());
        head[24..32].copy_from_slice(&t_del.to_le_bytes());
        head[32..40].copy_from_slice(&t_enc.to_le_bytes());
        head[40..48].copy_from_slice(&now_us().to_le_bytes());
        let mut pkts = Vec::with_capacity(count);
        let mut errors = 0;
        for (i, chunk) in payload.chunks(MAX_PAYLOAD).enumerate() {
            head[8..10].copy_from_slice(&(i as u16).to_le_bytes());
            let mut pkt = Vec::with_capacity(HEADER + chunk.len());
            pkt.extend_from_slice(&head);
            pkt.extend_from_slice(chunk);
            errors += v.send(&pkt, dest);
            pkts.push(pkt);
        }
        {
            let mut hist = v.history.lock().unwrap();
            hist.push_back((frame_id, pkts));
            if hist.len() > HISTORY {
                hist.pop_front();
            }
        }
        if let Some(tok) = token {
            let mut ltr = v.ltr.lock().unwrap();
            ltr.push_back((frame_id, tok));
            if ltr.len() > HISTORY {
                ltr.pop_front();
            }
        }

        let mut s = v.stats.lock().unwrap();
        s.frames += 1;
        s.keyframes += key as u32;
        s.bytes += payload.len() as u64;
        s.capture_us += t_del.saturating_sub(t_cap);
        s.encode_us += t_enc.saturating_sub(t_del);
        s.send_err += errors;
    }
}

/// Token bucket on a virtual clock: packets may leave at `mult` x the encoder's target bitrate, with an
/// 8-packet burst allowance. Departure times are set at enqueue and a thread sends on time, so resends from
/// the main thread are paced too without that thread ever sleeping.
struct Pacer {
    tx: Sender<(Vec<u8>, SocketAddr, u64)>,
    mult: f64,
    free_at: f64, // virtual time the bucket is empty again
}

const PACE_BURST: f64 = 8.0 * 1400.0;

impl Pacer {
    fn enqueue(&mut self, pkt: &[u8], dest: SocketAddr, target_kbps: u32) {
        let bytes_per_us = self.mult * target_kbps as f64 / 8000.0;
        let now = now_us() as f64;
        let start = self.free_at.max(now - PACE_BURST / bytes_per_us);
        self.free_at = start + pkt.len() as f64 / bytes_per_us;
        let _ = self.tx.send((pkt.to_vec(), dest, start.max(now) as u64));
    }
}

fn start_pacer(mut video: Arc<Video>) -> Arc<Video> {
    let Some(mult) = std::env::var("GR_PACE").ok().and_then(|s| s.parse::<f64>().ok()) else { return video };
    eprintln!("video: pacing at {mult}x the target bitrate (GR_PACE)");
    let (tx, rx) = channel::<(Vec<u8>, SocketAddr, u64)>();
    Arc::get_mut(&mut video).unwrap().pacer = Some(Mutex::new(Pacer { tx, mult, free_at: 0.0 }));
    let v = video.clone();
    std::thread::spawn(move || {
        for (pkt, dest, leave_us) in rx {
            let now = now_us();
            if leave_us > now {
                std::thread::sleep(Duration::from_micros(leave_us - now));
            }
            v.out(&pkt, dest);
        }
    });
    video
}

/// A simulated slow link: packets leave at `mbps`, queueing behind each other like in a router; a packet that
/// would wait longer than the queue holds is dropped (tail drop), as a real router's full buffer does.
struct Link {
    tx: Sender<(Vec<u8>, SocketAddr, u64)>,
    bytes_per_us: f64,
    queue_us: f64,
    free_at: f64, // when the link finishes everything already queued (now_us scale)
}

impl Link {
    fn new(sock: UdpSocket, mbps: f64) -> Link {
        let queue_ms: f64 = std::env::var("GR_QUEUE_MS").ok().and_then(|s| s.parse().ok()).unwrap_or(200.0);
        eprintln!("video: simulating a {mbps} Mbps link with a {queue_ms} ms queue (GR_RATE, GR_QUEUE_MS)");
        let (tx, rx) = channel::<(Vec<u8>, SocketAddr, u64)>();
        std::thread::spawn(move || {
            for (pkt, dest, leave_us) in rx {
                let now = now_us();
                if leave_us > now {
                    std::thread::sleep(Duration::from_micros(leave_us - now));
                }
                send_retry(&sock, &pkt, dest);
            }
        });
        Link { tx, bytes_per_us: mbps / 8.0, queue_us: queue_ms * 1000.0, free_at: 0.0 }
    }

    /// The departure time is decided here, at enqueue, so the queue length is known and tail drop works.
    fn enqueue(&mut self, pkt: &[u8], dest: SocketAddr) {
        let now = now_us() as f64;
        let start = self.free_at.max(now);
        if start - now > self.queue_us {
            return;
        }
        self.free_at = start + pkt.len() as f64 / self.bytes_per_us;
        let _ = self.tx.send((pkt.to_vec(), dest, self.free_at as u64));
    }
}

/// ENOBUFS (macOS 55, Linux 105, Windows 10055) when a keyframe burst fills the interface queue: back off briefly
/// instead of dropping. ponytail: crude spin, real pacing comes with Phase 4.
fn send_retry(sock: &UdpSocket, buf: &[u8], dest: SocketAddr) -> u32 {
    for _ in 0..20 {
        match crate::auth::send_to(sock, buf, dest) {
            Ok(_) => return 0,
            Err(e) if matches!(e.raw_os_error(), Some(55 | 105 | 10055)) => std::thread::sleep(Duration::from_micros(200)),
            Err(_) => return 1,
        }
    }
    1
}

#[test]
fn parses_nack() {
    let msg = [7, 1, 2, 0, 9, 0, 0, 0, 3, 0, 5, 0];
    assert_eq!(parse_nack(&msg), Some((9, vec![3, 5])));
    assert_eq!(parse_nack(&[7, 1, 0, 0, 9, 0, 0, 0]), Some((9, vec![])));
    assert_eq!(parse_nack(&[7, 1, 2, 0, 9, 0, 0, 0, 3, 0]), None); // truncated
}
