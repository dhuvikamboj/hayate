//! Windows screen capture + hardware H.264 encode (Linux: linux.rs). Same contract as mac/capture.swift, which the server
//! spawns the same way (it looks for capture.exe next to server.exe):
//!
//! Usage: capture [maxWidth=1280] [fps=60] [bitrateMbps=20]
//! stdout, one record per encoded frame (little-endian):
//!   u32 len (bytes after this field) | u8 flags (bit0 keyframe) | u16 width | u16 height
//!   | u64 t_capture_ns | u64 t_delivered_ns | u64 t_encoded_ns | Annex-B access unit
//!   Times are QueryPerformanceCounter in ns, the clock the server's now_us() uses on Windows.
//! stdin: 'k' = encode a keyframe next (resends the last frame at once if the screen is idle);
//!   'b' + u32 LE kbps = new target bitrate.
//!
//! Pipeline, all on the GPU: DXGI Desktop Duplication (BGRA, full size) -> D3D11 video processor
//! (scale + BGRA->NV12) -> whichever hardware H.264 encoder Media Foundation finds on the same GPU
//! (NVENC, AMD AMF, Intel Quick Sync), driven asynchronously in low-latency mode.

#[cfg(windows)]
mod win;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod au;
#[cfg(target_os = "linux")]
mod linux;

/// Does this Annex-B access unit carry an SPS (NAL type 7) before its first slice?
#[cfg_attr(not(windows), allow(dead_code))]
fn has_sps(au: &[u8]) -> bool {
    let mut i = 0;
    while i + 3 < au.len() {
        if au[i..i + 3] == [0, 0, 1] {
            match au[i + 3] & 0x1f {
                7 => return true,
                1 | 5 => return false, // a slice: no SPS in front of it
                _ => {}
            }
            i += 3;
        }
        i += 1;
    }
    false
}

#[test]
fn finds_sps_before_slice() {
    assert!(has_sps(&[0, 0, 0, 1, 0x09, 0xf0, 0, 0, 0, 1, 0x67, 1, 0, 0, 1, 0x68, 0, 0, 1, 0x65]));
    assert!(!has_sps(&[0, 0, 0, 1, 0x65, 0x88, 0, 0, 1, 0x67]));
    assert!(!has_sps(&[0, 0, 1, 0x41, 1, 2]));
}

fn main() {
    #[cfg(windows)]
    if let Err(e) = win::run() {
        eprintln!("capture: {e:?}");
        std::process::exit(1);
    }
    #[cfg(target_os = "linux")]
    if let Err(e) = linux::run() {
        eprintln!("capture: {e}");
        std::process::exit(1);
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        eprintln!("capture: this helper is for Windows and Linux (macOS uses mac/capture.swift)");
        std::process::exit(1);
    }
}
