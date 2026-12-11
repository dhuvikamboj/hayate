//! Linux screen + audio capture. ffmpeg does the work (screen grab, scale, H.264 encode, system audio); this turns its
//! output into the record stream the server reads (format in win.rs). Backends:
//!   x11  x11grab (X11 and XWayland), the cursor is drawn into the picture. Encoder: NVENC, VAAPI or x264, first that works.
//!   kms  kmsgrab + VAAPI (Intel/AMD GPUs), works under Wayland too; needs `ffmpeg` to have CAP_SYS_ADMIN and draws no cursor.
//! GR_LINUX_CAPTURE=x11|kms picks the backend (default: kms when WAYLAND_DISPLAY is set, else x11); GR_LINUX_ENCODER=
//! h264_nvenc|h264_vaapi|libx264 picks the encoder; GR_LINUX_SIZE=WxH tells it the screen size; GR_FFMPEG=<path>.
//! 'k' on stdin restarts ffmpeg (a new keyframe in ~0.3 s), a new bitrate restarts it too. Timestamps are when the frame
//! arrived here (CLOCK_MONOTONIC, the server's clock): capture and encode time are not separated.

use crate::au;
use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn now_ns() -> u64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

fn ffmpeg() -> String {
    std::env::var("GR_FFMPEG").unwrap_or_else(|_| "ffmpeg".into())
}

fn write_record(out: &Mutex<std::io::Stdout>, flags: u8, a: u16, b: u16, t: u64, payload: &[u8]) -> bool {
    let mut rec = Vec::with_capacity(33 + payload.len());
    rec.extend_from_slice(&((29 + payload.len()) as u32).to_le_bytes());
    rec.push(flags);
    rec.extend_from_slice(&a.to_le_bytes());
    rec.extend_from_slice(&b.to_le_bytes());
    for _ in 0..3 { rec.extend_from_slice(&t.to_le_bytes()) }
    rec.extend_from_slice(payload);
    let mut o = out.lock().unwrap();
    o.write_all(&rec).and_then(|_| o.flush()).is_ok()
}

/// Screen size in pixels.
fn screen_size(kms: bool) -> Result<(u32, u32), String> {
    let parse = |s: &str| -> Option<(u32, u32)> {
        let (w, h) = s.trim().split_once(['x', ' '])?;
        Some((w.trim().parse().ok()?, h.trim().trim_start_matches(['x', ' ']).parse().ok()?))
    };
    if let Some(v) = std::env::var("GR_LINUX_SIZE").ok().and_then(|s| parse(&s)) { return Ok(v) }
    if kms {
        for e in std::fs::read_dir("/sys/class/drm").map_err(|e| e.to_string())?.flatten() {
            let p = e.path();
            if std::fs::read_to_string(p.join("status")).is_ok_and(|s| s.trim() == "connected") {
                if let Some(v) = std::fs::read_to_string(p.join("modes")).ok().and_then(|m| m.lines().next().and_then(parse)) { return Ok(v) }
            }
        }
        return Err("no connected display found in /sys/class/drm (set GR_LINUX_SIZE=WxH)".into());
    }
    let out = Command::new("xrandr").arg("--current").output().map_err(|e| format!("xrandr: {e} (or set GR_LINUX_SIZE=WxH)"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    let cur = text.split("current ").nth(1).and_then(|s| s.split(',').next()).and_then(|s| parse(&s.replace(" x ", "x")));
    cur.ok_or_else(|| "cannot read the screen size from xrandr (set GR_LINUX_SIZE=WxH)".into())
}

const VAAPI_DEV: &str = "/dev/dri/renderD128";

/// Does ffmpeg manage to encode one tiny frame with this encoder?
fn encoder_works(enc: &str) -> bool {
    let mut c = Command::new(ffmpeg());
    c.args(["-v", "error"]);
    if enc == "h264_vaapi" { c.args(["-vaapi_device", VAAPI_DEV]); }
    c.args(["-f", "lavfi", "-i", "testsrc2=s=256x256:d=0.2:r=10", "-vf"]);
    c.arg(if enc == "h264_vaapi" { "format=nv12,hwupload" } else { "format=yuv420p" });
    c.args(["-c:v", enc, "-f", "null", "-"]).stdout(Stdio::null()).stderr(Stdio::null());
    c.status().is_ok_and(|s| s.success())
}

fn video_args(kms: bool, enc: &str, w: u32, h: u32, fps: u32, kbps: u32) -> Vec<String> {
    let mut a: Vec<String> = vec!["-hide_banner".into(), "-loglevel".into(), "error".into(), "-fflags".into(), "nobuffer".into()];
    let mut add = |s: &[&str]| a.extend(s.iter().map(|x| x.to_string()));
    let fps_s = fps.to_string();
    if kms {
        add(&["-device", "/dev/dri/card0", "-framerate", &fps_s, "-f", "kmsgrab", "-i", "-"]);
        add(&["-vf", &format!("hwmap=derive_device=vaapi,scale_vaapi=w={w}:h={h}:format=nv12")]);
    } else {
        if enc == "h264_vaapi" { add(&["-vaapi_device", VAAPI_DEV]); }
        let display = std::env::var("DISPLAY").unwrap_or_else(|_| ":0.0".into());
        add(&["-f", "x11grab", "-framerate", &fps_s, "-draw_mouse", "1", "-i", &display]);
        let tail = if enc == "h264_vaapi" { "format=nv12,hwupload" } else { "format=yuv420p" };
        add(&["-vf", &format!("scale={w}:{h},{tail}")]);
    }
    let (k, buf, gop) = (format!("{kbps}k"), format!("{}k", (kbps * 2 / fps).max(50)), (fps * 2).to_string());
    match enc {
        "h264_nvenc" => add(&["-c:v", enc, "-preset", "p1", "-tune", "ll", "-rc", "cbr", "-zerolatency", "1", "-forced-idr", "1"]),
        "h264_vaapi" => add(&["-c:v", enc, "-rc_mode", "CBR", "-async_depth", "1"]),
        _ => add(&["-c:v", "libx264", "-preset", "ultrafast", "-tune", "zerolatency", "-x264-params", "repeat-headers=1"]),
    }
    add(&["-b:v", &k, "-maxrate", &k, "-bufsize", &buf, "-g", &gop, "-bf", "0"]);
    add(&["-bsf:v", "dump_extra=freq=keyframe,h264_metadata=aud=insert", "-flush_packets", "1", "-f", "h264", "pipe:1"]);
    a
}

pub fn run() -> Result<(), String> {
    let arg = |i: usize, d: u32| std::env::args().nth(i).and_then(|s| s.parse().ok()).unwrap_or(d);
    let (max_w, fps, mbps) = (arg(1, 1280), arg(2, 60), arg(3, 20));
    let kms = match std::env::var("GR_LINUX_CAPTURE").as_deref() {
        Ok("kms") => true,
        Ok("x11") => false,
        _ => std::env::var_os("WAYLAND_DISPLAY").is_some(),
    };
    let enc = match std::env::var("GR_LINUX_ENCODER") {
        Ok(e) => e,
        Err(_) if kms => "h264_vaapi".into(),
        Err(_) => ["h264_nvenc", "h264_vaapi", "libx264"].into_iter().find(|e| encoder_works(e)).unwrap_or("libx264").into(),
    };
    let (sw, sh) = screen_size(kms)?;
    let w = max_w.min(sw) & !1;
    let h = (sh as u64 * w as u64 / sw as u64) as u32 & !1;
    eprintln!("capture: {} {sw}x{sh} -> {w}x{h} @ {fps} fps, {enc}", if kms { "kmsgrab" } else { "x11grab" });

    let out = Arc::new(Mutex::new(std::io::stdout()));
    let pid = Arc::new(AtomicI32::new(0)); // the running video ffmpeg
    let kbps = Arc::new(AtomicU32::new(mbps * 1000));
    let restart = Arc::new(AtomicU32::new(0)); // bumped when stdin asks for a restart

    // stdin: 'k' = keyframe (restart), 'b' + u32 kbps = new bitrate (restart if it moved by more than 15 %)
    {
        let (pid, kbps, restart) = (pid.clone(), kbps.clone(), restart.clone());
        std::thread::spawn(move || {
            let mut last = Instant::now() - Duration::from_secs(10);
            let mut stdin = std::io::stdin();
            let mut c = [0u8; 1];
            let kill = |last: &mut Instant| {
                if last.elapsed() < Duration::from_millis(1500) { return }
                *last = Instant::now();
                restart.fetch_add(1, Relaxed);
                let p = pid.load(Relaxed);
                if p > 0 { unsafe { libc::kill(p, libc::SIGKILL) }; }
            };
            while stdin.read_exact(&mut c).is_ok() {
                match c[0] {
                    b'k' => kill(&mut last),
                    b'b' => {
                        let mut v = [0u8; 4];
                        if stdin.read_exact(&mut v).is_err() { break }
                        let (new, old) = (u32::from_le_bytes(v).max(500), kbps.load(Relaxed));
                        if new.abs_diff(old) * 100 > old * 15 { kbps.store(new, Relaxed); kill(&mut last) }
                    }
                    _ => {}
                }
            }
        });
    }

    // audio: the default output's monitor, 10 ms per record
    {
        let out = out.clone();
        std::thread::spawn(move || loop {
            let child = Command::new(ffmpeg())
                .args(["-hide_banner", "-loglevel", "error", "-f", "pulse", "-fragment_size", "1920", "-i", "@DEFAULT_MONITOR@", "-ac", "2", "-ar", "48000", "-f", "s16le", "pipe:1"])
                .stdout(Stdio::piped()).spawn();
            match child {
                Ok(mut c) => {
                    let mut o = c.stdout.take().unwrap();
                    let mut buf = [0u8; 1920];
                    while o.read_exact(&mut buf).is_ok() {
                        if !write_record(&out, 8, 2, 0, now_ns().saturating_sub(10_000_000), &buf) { return }
                    }
                    let _ = c.wait();
                }
                Err(e) => { eprintln!("capture: no audio: {e}"); return }
            }
            std::thread::sleep(Duration::from_secs(1));
        });
    }

    // video
    loop {
        let before = restart.load(Relaxed);
        let args = video_args(kms, &enc, w, h, fps, kbps.load(Relaxed));
        let mut child: Child = Command::new(ffmpeg()).args(&args).stdout(Stdio::piped()).spawn().map_err(|e| format!("cannot start ffmpeg: {e}"))?;
        pid.store(child.id() as i32, Relaxed);
        let mut o = child.stdout.take().unwrap();
        let (mut buf, mut chunk, mut frames) = (Vec::with_capacity(1 << 20), vec![0u8; 1 << 16], 0u32);
        let started = Instant::now();
        loop {
            let n = match o.read(&mut chunk) { Ok(0) | Err(_) => break, Ok(n) => n };
            buf.extend_from_slice(&chunk[..n]);
            for f in au::take_complete(&mut buf) {
                frames += 1;
                if !write_record(&out, au::is_key(&f) as u8, w as u16, h as u16, now_ns(), &f) { return Ok(()) } // server gone
            }
        }
        let _ = child.wait();
        pid.store(0, Relaxed);
        if restart.load(Relaxed) != before { continue } // we killed it on purpose: start again at once
        if frames == 0 && started.elapsed() < Duration::from_secs(3) {
            return Err("ffmpeg stopped right away: check DISPLAY, the encoder (GR_LINUX_ENCODER) and, for kms, `sudo setcap cap_sys_admin+ep $(which ffmpeg)`".into());
        }
        std::thread::sleep(Duration::from_millis(300)); // it died on its own: do not spin
    }
}
