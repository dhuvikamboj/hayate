//! See main.rs for the contract. Three threads:
//! - main: Desktop Duplication -> copy -> video processor (scale, BGRA->NV12) into one of 3 NV12 textures
//! - encoder events: feeds the encoder on METransformNeedInput, writes records on METransformHaveOutput
//! - stdin: keyframe requests
//! - audio: WASAPI loopback of the default output device -> audio records (s16 48 kHz stereo)
//! Backlog guard (same as macOS): at most one frame inside the encoder. A frame that arrives while it is
//! busy waits in `pending`, and a newer one replaces it.

use std::io::{Read, Write};
use std::mem::ManuallyDrop;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{E_FAIL, HMODULE};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{Error, GUID, Interface, PWSTR, Result};

fn qpc() -> i64 {
    let mut t = 0;
    unsafe { QueryPerformanceCounter(&mut t).unwrap() };
    t
}

fn qpc_ns(t: i64) -> u64 {
    static FREQ: OnceLock<i64> = OnceLock::new();
    let f = *FREQ.get_or_init(|| {
        let mut f = 0;
        unsafe { QueryPerformanceFrequency(&mut f).unwrap() };
        f
    });
    (t as u128 * 1_000_000_000 / f as u128) as u64
}

#[derive(Clone, Copy)]
struct Frame {
    idx: usize, // which NV12 texture
    t_cap: u64,
    t_del: u64,
}

struct State {
    need: u32,                   // METransformNeedInput events not answered yet
    busy_since: Option<Instant>, // a frame is inside the encoder
    pending: Option<Frame>,
    last: Option<usize>, // texture of the last frame submitted (resent on a keyframe request)
    key: bool,
    times: (u64, u64), // t_cap, t_del of the frame inside the encoder
    dropped: u32,
    warned_hold: bool,
    flushed: bool,
    ltr: Ltr,
    dbg: (u32, u32, f64, f64), // per second: real submits, duplicate submits, sum MFT ms, max MFT ms // the held frame was already pushed out with a duplicate (no newer frame came)
}

/// Long-term-reference bookkeeping. Every few frames one is marked into one of 2 slots and given a token (sent in its
/// record, the phone ACKs it); a refresh predicts only from the slot whose token was ACKed. Entries in `q` line up with
/// frames inside the encoder (outputs come back in input order, no B-frames).
#[derive(Default)]
struct Ltr {
    on: bool,
    since_mark: u32,
    next_token: u32,
    next_slot: usize,
    holds: [Option<u32>; 2], // token currently stored in each slot
    acked: Option<usize>,    // slot holding the newest ACKed frame
    refresh: bool,           // next frame should be a refresh from `acked`
    q: std::collections::VecDeque<(Option<u32>, bool)>, // (token marked on this frame, is a refresh)
    stats: (u32, u32, u32, u32), // per second: marked, ACKed (matched a slot), refreshes made, refresh asked but no ACKed slot
}

/// The NVIDIA encoder (measured: 50-66 ms per frame, 20 fps) holds each frame until the next input arrives, whatever
/// low-latency settings say. After this long without a new frame we feed it one anyway, a duplicate if the screen is idle.
const HOLD_MS: u64 = 6;

struct Pipe {
    mft: IMFTransform,
    api: Option<ICodecAPI>,
    events: IMFMediaEventGenerator,
    provides_samples: bool,
    out_size: u32,
    nv12: Vec<ID3D11Texture2D>,
    w: u16,
    h: u16,
    fps: u32,
    st: Mutex<State>,
}
// Async MFTs are free-threaded, and the D3D11 device is multithread-protected.
unsafe impl Send for Pipe {}
unsafe impl Sync for Pipe {}

struct Cursor {
    pos: (i32, i32), // top-left of the pointer image on the output (Desktop Duplication already applies the hotspot)
    visible: bool,
    have_image: bool, // a desktop image was copied, so a mouse-only update has something to draw on
    dirty: bool,      // pointer changed since the last frame we made
    last_frame: Instant,
    logs: u32,
    stats: (u32, u32, u32), // per second: frames with a mouse update, shape updates, frames made for the pointer alone
    last_log: Instant,
    ok: bool, // false after drawing it failed once
}

/// Desktop Duplication leaves the pointer out of the image. Copy the desktop into `comp`, copy the small region around the
/// pointer into a GDI-compatible `patch` texture, let Windows draw the current cursor there (DrawIconEx handles alpha and
/// invert shapes like the I-beam) and copy it back. Doing GDI on the whole 1080p surface cost 8-14 ms of GPU sync per frame.
/// Ok(false) = no cursor showing.
unsafe fn draw_pointer(ctx: &ID3D11DeviceContext, desktop: &ID3D11Texture2D, comp: &ID3D11Texture2D, patch: &ID3D11Texture2D,
    pos: (i32, i32), (sw, sh): (u32, u32)) -> Result<bool> {
    unsafe {
        let mut ci = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
        GetCursorInfo(&mut ci)?;
        if ci.flags.0 & CURSOR_SHOWING.0 == 0 || ci.hCursor.is_invalid() {
            return Ok(false);
        }
        ctx.CopyResource(comp, desktop);
        let (x0, y0) = (pos.0.clamp(0, sw as i32 - PATCH as i32) as u32, pos.1.clamp(0, sh as i32 - PATCH as i32) as u32);
        let bx = D3D11_BOX { left: x0, top: y0, front: 0, right: x0 + PATCH, bottom: y0 + PATCH, back: 1 };
        ctx.CopySubresourceRegion(patch, 0, 0, 0, 0, desktop, 0, Some(&bx));
        let surf: IDXGISurface1 = patch.cast()?;
        let hdc = surf.GetDC(false)?;
        let r = DrawIconEx(hdc, pos.0 - x0 as i32, pos.1 - y0 as i32, HICON(ci.hCursor.0), 0, 0, 0, None, DI_NORMAL);
        surf.ReleaseDC(None)?;
        r?;
        ctx.CopySubresourceRegion(comp, 0, x0, y0, 0, patch, 0, None);
        Ok(true)
    }
}

const PATCH: u32 = 128; // the pointer's surroundings; cursors are 32-64 px

pub fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let arg = |i: usize, d: u32| args.get(i).and_then(|s| s.parse().ok()).unwrap_or(d);
    let (max_w, fps, bitrate) = (arg(1, 1280), arg(2, 60), arg(3, 20) * 1_000_000);

    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;

        // The GPU that drives the main display: duplication only works on the output's own adapter.
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let (adapter, output) = (0..)
            .map_while(|i| factory.EnumAdapters1(i).ok())
            .find_map(|a| a.EnumOutputs(0).ok().map(|o| (a, o)))
            .ok_or_else(|| Error::new(E_FAIL, "no display found"))?;
        let luid = adapter.GetDesc1()?.AdapterLuid;

        let (mut device, mut ctx) = (None, None);
        D3D11CreateDevice(&adapter, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT, None, D3D11_SDK_VERSION,
            Some(&mut device), None, Some(&mut ctx))?;
        let (device, ctx) = (device.unwrap(), ctx.unwrap());
        let _ = ctx.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true); // MF uses the device too

        let output1: IDXGIOutput1 = output.cast()?;
        let mut dup = output1.DuplicateOutput(&device)?;
        let mut dd = dup.GetDesc();
        let (sw, sh) = (dd.ModeDesc.Width, dd.ModeDesc.Height);
        let w = max_w.min(sw) & !1;
        let h = (w * sh / sw) & !1;

        // Video processor: scale + BGRA -> NV12 (BT.709 limited range, what the decoder assumes).
        let vdev: ID3D11VideoDevice = device.cast()?;
        let vctx: ID3D11VideoContext = ctx.cast()?;
        let rate = DXGI_RATIONAL { Numerator: fps, Denominator: 1 };
        let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: sw,
            InputHeight: sh,
            OutputFrameRate: rate,
            OutputWidth: w,
            OutputHeight: h,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        };
        let vpe = vdev.CreateVideoProcessorEnumerator(&content)?;
        let vp = vdev.CreateVideoProcessor(&vpe, 0)?;
        vctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
        // Bitfield: Usage | RGB_Range<<1 | YCbCr_Matrix<<2 | YCbCr_xvYCC<<3 | Nominal_Range<<4
        vctx.VideoProcessorSetStreamColorSpace(&vp, 0, &D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 }); // RGB 0-255
        vctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 1, false); // stream 1 = the mouse pointer, blended on top
        vctx.VideoProcessorSetStreamColorSpace(&vp, 1, &D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 });
        vctx.VideoProcessorSetOutputColorSpace(&vp, &D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 1 << 2 | 1 << 4 });

        let texture = |w: u32, h: u32, format: DXGI_FORMAT, bind: D3D11_BIND_FLAG| -> Result<ID3D11Texture2D> {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: bind.0 as u32,
                ..Default::default()
            };
            let mut t = None;
            device.CreateTexture2D(&desc, None, Some(&mut t))?;
            Ok(t.unwrap())
        };
        // Our own copy of the desktop image: the duplication surface must be released quickly.
        let bgra = texture(sw, sh, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE)?;
        let ivd = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 } },
        };
        let mut input_view = None;
        vdev.CreateVideoProcessorInputView(&bgra, &vpe, &ivd, Some(&mut input_view))?;
        // 3 NV12 targets: one in the encoder, one pending, one being written.
        let ovd = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 } },
        };
        let mut nv12 = Vec::new();
        let mut out_views = Vec::new();
        for _ in 0..3 {
            let t = texture(w, h, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET)?;
            let mut v = None;
            vdev.CreateVideoProcessorOutputView(&t, &vpe, &ovd, Some(&mut v))?;
            nv12.push(t);
            out_views.push(v.unwrap());
        }

        let (mft, api, name, ltr_on) = encoder(&device, luid, w, h, fps, bitrate)?;
        let info = mft.GetOutputStreamInfo(0)?;
        let provides = MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32;
        let pipe: &'static Pipe = Box::leak(Box::new(Pipe {
            events: mft.cast()?,
            provides_samples: info.dwFlags & provides != 0,
            out_size: info.cbSize.max(w * h),
            mft,
            api,
            nv12,
            w: w as u16,
            h: h as u16,
            fps,
            st: Mutex::new(State {
                need: 0,
                busy_since: None,
                pending: None,
                last: None,
                key: true,
                times: (0, 0),
                dropped: 0,
                warned_hold: false,
                flushed: false,
                ltr: Ltr { on: ltr_on, ..Default::default() },
                dbg: (0, 0, 0.0, 0.0),
            }),
        }));
        eprintln!("capture: {sw}x{sh} -> {w}x{h} {fps} fps {} Mbps, encoder {name}", bitrate / 1_000_000);

        std::thread::spawn(|| {
            if let Err(e) = audio_loop() {
                eprintln!("capture: no audio: {e:?}"); // video goes on without it
            }
        });
        std::thread::spawn(move || {
            if let Err(e) = pipe.event_loop() {
                eprintln!("capture: encoder stopped: {e:?}");
                std::process::exit(1);
            }
        });
        std::thread::spawn(move || {
            let mut b = [0u8; 1];
            let mut stdin = std::io::stdin();
            while matches!(stdin.read(&mut b), Ok(1)) {
                if b[0] == b'b' {
                    let mut kbps = [0u8; 4];
                    if stdin.read_exact(&mut kbps).is_err() {
                        break;
                    }
                    pipe.set_bitrate(u32::from_le_bytes(kbps) * 1000);
                    continue;
                }
                if b[0] == b'a' {
                    let mut tok = [0u8; 4];
                    if stdin.read_exact(&mut tok).is_err() {
                        break;
                    }
                    let tok = u32::from_le_bytes(tok);
                    let mut st = pipe.st.lock().unwrap();
                    if let Some(slot) = st.ltr.holds.iter().position(|h| *h == Some(tok)) {
                        st.ltr.acked = Some(slot);
                        st.ltr.stats.1 += 1;
                    }
                    continue;
                }
                let mut st = pipe.st.lock().unwrap();
                if b[0] == b'r' && st.ltr.on && st.ltr.acked.is_some() {
                    st.ltr.refresh = true;
                } else {
                    if b[0] == b'r' && st.ltr.on { st.ltr.stats.3 += 1; }
                    st.key = true;
                }
                // The screen may be idle (no new frames): resend the last one now.
                if st.pending.is_none()
                    && let Some(idx) = st.last
                {
                    let t = qpc_ns(qpc());
                    st.pending = Some(Frame { idx, t_cap: t, t_del: t });
                }
                pipe.try_submit(&mut st);
            }
            std::process::exit(0); // the server went away
        });

        // Wait for copy + NV12 conversion to finish on the GPU before handing the frame to the encoder. Measured on an
        // RTX 4070 with a browser playing video: without the wait enc 30-55 ms / 36-48 fps, with it 17 ms / 60 fps
        // (the encoder otherwise stalls on work still queued behind the other GPU load). GR_NO_GPU_WAIT=1 turns it off,
        // GR_GPU_TIME=1 also logs how long the wait takes.
        let gpu_time = std::env::var_os("GR_GPU_TIME").is_some();
        let mut query: Option<ID3D11Query> = None;
        if std::env::var_os("GR_NO_GPU_WAIT").is_none() {
            let d = D3D11_QUERY_DESC { Query: D3D11_QUERY_EVENT, MiscFlags: 0 };
            device.CreateQuery(&d, Some(&mut query))?;
        }
        // The pointer is optional: if its texture can't be set up, run without it rather than not at all.
        let gdi = (|| -> Result<_> {
            let t = texture(sw, sh, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE)?;
            let desc = D3D11_TEXTURE2D_DESC {
                Width: PATCH, Height: PATCH, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
                MiscFlags: D3D11_RESOURCE_MISC_GDI_COMPATIBLE.0 as u32,
                ..Default::default()
            };
            let mut patch = None;
            device.CreateTexture2D(&desc, None, Some(&mut patch))?;
            let mut v = None;
            vdev.CreateVideoProcessorInputView(&t, &vpe, &ivd, Some(&mut v))?;
            Ok((t, v.unwrap(), patch.unwrap()))
        })();
        if let Err(e) = &gdi {
            eprintln!("capture: pointer overlay unavailable ({e}); continuing without it");
        }
        let mut cur = Cursor { pos: (0, 0), visible: false, have_image: false, dirty: false, last_frame: Instant::now(), logs: 0, stats: (0, 0, 0), last_log: Instant::now(), ok: gdi.is_ok() && std::env::var_os("GR_NO_POINTER").is_none() }; // GR_NO_POINTER=1: A/B the cost
        let (mut gsum, mut gmax, mut gn, mut glog) = (0.0f64, 0.0f64, 0u32, Instant::now());
        loop {
            let mut fi = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res = None;
            let acquired = match dup.AcquireNextFrame(HOLD_MS as u32 - 1, &mut fi, &mut res) {
                Ok(()) => true,
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                    pipe.try_submit(&mut pipe.st.lock().unwrap()); // lets a stuck "busy" time out
                    false
                }
                Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                    // Mode change, UAC prompt, fullscreen switch: duplicate again once allowed.
                    drop(dup);
                    dup = loop {
                        std::thread::sleep(Duration::from_millis(100));
                        if let Ok(d) = output1.DuplicateOutput(&device) {
                            break d;
                        }
                    };
                    dd = dup.GetDesc();
                    if (dd.ModeDesc.Width, dd.ModeDesc.Height) != (sw, sh) {
                        // ponytail: resolution change needs new textures + encoder; restart the server instead.
                        return Err(Error::new(E_FAIL, "display resolution changed; restart the server"));
                    }
                    continue;
                }
                Err(e) => return Err(e),
            };
            let t_del = qpc_ns(qpc());
            let mut new_image = false;
            if acquired {
                if fi.LastMouseUpdateTime != 0 {
                    cur.stats.0 += 1;
                    let pp = fi.PointerPosition;
                    let (np, nv) = ((pp.Position.x, pp.Position.y), pp.Visible.as_bool());
                    if (np, nv) != (cur.pos, cur.visible) {
                        (cur.pos, cur.visible, cur.dirty) = (np, nv, true);
                    }
                }
                if fi.PointerShapeBufferSize != 0 {
                    cur.stats.1 += 1;
                    cur.dirty = true;
                }
                if fi.LastPresentTime != 0
                    && let Some(res) = &res
                {
                    ctx.CopyResource(&bgra, &res.cast::<ID3D11Texture2D>()?); // (dst, src): the desktop surface is the source
                    (new_image, cur.have_image) = (true, true);
                }
                let _ = dup.ReleaseFrame();
            }
            if cur.last_log.elapsed() > Duration::from_secs(1) {
                if cur.stats != (0, 0, 0) {
                    eprintln!("capture: pointer {} mouse updates, {} shape changes, {} pointer-only frames; at {:?} visible {} ok {}", cur.stats.0, cur.stats.1, cur.stats.2, cur.pos, cur.visible, cur.ok);
                }
                (cur.stats, cur.last_log) = ((0, 0, 0), Instant::now());
            }
            // Pointer-only changes redraw the last desktop image, at most one per 16 ms (a 1000 Hz mouse would flood
            // the encoder); a change that has to wait stays `dirty` and is picked up on a later pass of this loop.
            let pointer_only = !new_image && cur.dirty && cur.have_image && cur.ok && cur.last_frame.elapsed() >= Duration::from_millis(16);
            if new_image || pointer_only {
                cur.dirty = false;
                cur.last_frame = Instant::now();
                if pointer_only { cur.stats.2 += 1; }
                let idx = {
                    let st = pipe.st.lock().unwrap();
                    (0..3).find(|&i| Some(i) != st.last && Some(i) != st.pending.map(|f| f.idx)).unwrap()
                };
                let mut view = input_view.as_ref().unwrap();
                if cur.ok && cur.visible && let Ok((gt, gv, gp)) = &gdi {
                    match draw_pointer(&ctx, &bgra, gt, gp, cur.pos, (sw, sh)) {
                        Ok(true) => view = gv,
                        Ok(false) => {}
                        Err(e) => {
                            eprintln!("capture: drawing the pointer failed ({e}); continuing without it");
                            cur.ok = false;
                        }
                    }
                }
                let stream = D3D11_VIDEO_PROCESSOR_STREAM {
                    Enable: true.into(),
                    pInputSurface: ManuallyDrop::new(Some(view.clone())),
                    ..Default::default()
                };
                let mut streams = [stream];
                let r = vctx.VideoProcessorBlt(&vp, &out_views[idx], 0, &streams);
                ManuallyDrop::drop(&mut streams[0].pInputSurface);
                r?;
                ctx.Flush();
                if let Some(q) = &query {
                    let t0 = Instant::now();
                    ctx.End(q);
                    let mut done = windows::core::BOOL(0);
                    while !done.as_bool() && t0.elapsed() < Duration::from_millis(200) {
                        let _ = ctx.GetData(q, Some(&mut done as *mut _ as *mut _), 4, 0);
                    }
                    let ms = t0.elapsed().as_secs_f64() * 1000.0;
                    gsum += ms; gmax = gmax.max(ms); gn += 1;
                    if gpu_time && glog.elapsed() > Duration::from_secs(1) {
                        eprintln!("capture: gpu copy+convert avg {:.1} max {:.1} ms over {gn} frames", gsum / gn as f64, gmax);
                        (gsum, gmax, gn, glog) = (0.0, 0.0, 0, Instant::now());
                    }
                }
                let mut st = pipe.st.lock().unwrap();
                if st.pending.is_some() {
                    st.dropped += 1;
                }
                let t_cap = if new_image { qpc_ns(fi.LastPresentTime) } else { t_del };
                st.pending = Some(Frame { idx, t_cap, t_del });
                pipe.try_submit(&mut st);
            }
        }
    }
}

/// The first hardware H.264 encoder Media Foundation lists for our GPU, set up for low latency.
unsafe fn encoder(device: &ID3D11Device, luid: windows::Win32::Foundation::LUID, w: u32, h: u32, fps: u32, bitrate: u32)
    -> Result<(IMFTransform, Option<ICodecAPI>, String, bool)> {
    unsafe {
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 1)?;
        let attrs = attrs.unwrap();
        let luid_bytes = std::slice::from_raw_parts(&luid as *const _ as *const u8, size_of_val(&luid));
        attrs.SetBlob(&MFT_ENUM_ADAPTER_LUID, luid_bytes)?;
        let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_NV12 };
        let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_H264 };
        let (mut list, mut n) = (std::ptr::null_mut(), 0u32);
        MFTEnum2(MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG(MFT_ENUM_FLAG_HARDWARE.0 | MFT_ENUM_FLAG_SORTANDFILTER.0),
            Some(&input), Some(&output), &attrs, &mut list, &mut n)?;
        let acts: Vec<IMFActivate> = std::slice::from_raw_parts_mut(list, n as usize).iter_mut().filter_map(Option::take).collect();
        CoTaskMemFree(Some(list as _));
        // ponytail: hardware only. The software encoder is synchronous and system-memory; add it if a PC needs it.
        let act = acts.into_iter().next().ok_or_else(|| Error::new(E_FAIL, "no hardware H.264 encoder on this GPU"))?;
        let mut name = String::from("?");
        let (mut p, mut len) = (PWSTR::null(), 0);
        if act.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut p, &mut len).is_ok() {
            name = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as _));
        }
        let mft: IMFTransform = act.ActivateObject()?;

        let a = mft.GetAttributes()?;
        a.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
        let (mut token, mut mgr) = (0, None);
        MFCreateDXGIDeviceManager(&mut token, &mut mgr)?;
        let mgr = mgr.unwrap();
        mgr.ResetDevice(device, token)?;
        mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, mgr.as_raw() as usize)?;

        // Before the media types: some encoders only read these at configuration time.
        let api: Option<ICodecAPI> = mft.cast().ok();
        let mut ltr = false;
        if let Some(api) = &api {
            let set: [(GUID, VARIANT, &str); 7] = [
                (CODECAPI_AVLowLatencyMode, true.into(), "low latency"),
                (CODECAPI_AVEncCommonRealTime, true.into(), "real time"),
                (CODECAPI_AVEncCommonQualityVsSpeed, 0u32.into(), "fastest preset"),
                (CODECAPI_AVEncCommonRateControlMode, (eAVEncCommonRateControlMode_CBR.0 as u32).into(), "CBR"),
                (CODECAPI_AVEncCommonMeanBitRate, bitrate.into(), "bitrate"),
                (CODECAPI_AVEncMPVDefaultBPictureCount, 0u32.into(), "no B-frames"),
                (CODECAPI_AVEncMPVGOPSize, u32::MAX.into(), "keyframes only on request"),
            ];
            for (k, v, what) in set {
                if let Err(e) = api.SetValue(&k, &v) {
                    eprintln!("capture: encoder setting '{what}' not applied ({e})");
                }
            }
            // Long-term reference frames (loss recovery without a keyframe), on by default; GR_WIN_LTR=0 turns it off. 2 slots, trust mode 1.
            // ponytail: the MF LTR values are written from the docs, untested on hardware; check the log line below.
            if std::env::var("GR_WIN_LTR").map_or(true, |v| v != "0") {
                match api.SetValue(&CODECAPI_AVEncVideoLTRBufferControl, &(2u32 | 1 << 16).into()) {
                    Ok(()) => ltr = true,
                    Err(e) => eprintln!("capture: LTR not available on this encoder ({e}); loss recovery uses keyframes"),
                }
            }
        }

        let ty = |sub: &GUID| -> Result<IMFMediaType> {
            let t = MFCreateMediaType()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            t.SetGUID(&MF_MT_SUBTYPE, sub)?;
            t.SetUINT64(&MF_MT_FRAME_SIZE, (w as u64) << 32 | h as u64)?;
            t.SetUINT64(&MF_MT_FRAME_RATE, (fps as u64) << 32 | 1)?;
            t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, 1 << 32 | 1)?;
            t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
            t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
            Ok(t)
        };
        let out = ty(&MFVideoFormat_H264)?;
        out.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
        out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
        mft.SetOutputType(0, &out, 0)?;
        mft.SetInputType(0, &ty(&MFVideoFormat_NV12)?, 0)?;

        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        Ok((mft, api, name, ltr))
    }
}

impl Pipe {
    fn set_bitrate(&self, bps: u32) {
        if let Some(api) = &self.api
            && let Err(e) = unsafe { api.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &bps.into()) }
        {
            eprintln!("capture: bitrate change not applied ({e})");
        }
    }

    fn try_submit(&self, st: &mut State) {
        if st.need == 0 {
            return;
        }
        if let Some(t) = st.busy_since {
            // An encoder that ignores low-latency mode holds a frame until it gets the next one.
            if t.elapsed() < Duration::from_millis(HOLD_MS) {
                return;
            }
            if !st.warned_hold {
                st.warned_hold = true;
                eprintln!("capture: encoder holds frames (low-latency mode not honored): pushing them out after {HOLD_MS} ms");
            }
        }
        let f = match st.pending.take() {
            Some(f) => {
                st.flushed = false;
                st.dbg.0 += 1;
                f
            }
            // Idle screen: nothing newer will come, so feed the same picture again (once) to release the held one.
            None => match st.last {
                Some(idx) if st.busy_since.is_some() && !st.flushed => {
                    st.flushed = true;
                    st.dbg.1 += 1;
                    Frame { idx, t_cap: st.times.0, t_del: st.times.1 }
                }
                _ => return,
            },
        };
        let r = unsafe {
            (|| -> Result<(Option<u32>, bool)> {
                let forced_key = st.key;
                if st.key {
                    if let Some(api) = &self.api {
                        api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &1u32.into())?;
                    }
                    st.key = false;
                }
                let mut entry = (None, false);
                if st.ltr.on && let Some(api) = &self.api {
                    if forced_key {
                        (st.ltr.holds, st.ltr.acked, st.ltr.refresh) = ([None, None], None, false); // an IDR empties the LTR buffer
                    }
                    let mut mark = forced_key || st.ltr.since_mark >= 6;
                    if st.ltr.refresh {
                        st.ltr.refresh = false;
                        if let Some(slot) = st.ltr.acked {
                            match api.SetValue(&CODECAPI_AVEncVideoUseLTRFrame, &((1u32 << slot) | 1 << 16).into()) {
                                Ok(()) => {
                                    (entry.1, mark, st.ltr.next_slot) = (true, true, slot ^ 1); // keep the slot we predict from
                                    st.ltr.stats.2 += 1;
                                }
                                Err(e) => {
                                    eprintln!("capture: UseLTRFrame failed ({e}); LTR off, keyframes from now on");
                                    st.ltr.on = false;
                                    st.key = true;
                                }
                            }
                        }
                    }
                    if mark {
                        let slot = st.ltr.next_slot;
                        if let Err(e) = api.SetValue(&CODECAPI_AVEncVideoMarkLTRFrame, &(slot as u32).into()) {
                            eprintln!("capture: MarkLTRFrame failed ({e}); LTR off, keyframes from now on");
                            st.ltr.on = false;
                            st.key = true;
                        }
                        st.ltr.stats.0 += 1;
                        st.ltr.next_token += 1;
                        let tok = st.ltr.next_token;
                        st.ltr.holds[slot] = Some(tok);
                        if st.ltr.acked == Some(slot) {
                            st.ltr.acked = None;
                        }
                        (st.ltr.next_slot, st.ltr.since_mark, entry.0) = (slot ^ 1, 0, Some(tok));
                    } else {
                        st.ltr.since_mark += 1;
                    }
                }
                let buf = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, &self.nv12[f.idx], 0, false)?;
                let s = MFCreateSample()?;
                s.AddBuffer(&buf)?;
                s.SetSampleTime((f.t_cap / 100) as i64)?;
                s.SetSampleDuration(10_000_000 / self.fps as i64)?;
                self.mft.ProcessInput(0, &s, 0)?;
                Ok(entry)
            })()
        };
        match r {
            Ok(entry) => {
                if st.ltr.on {
                    st.ltr.q.push_back(entry);
                }
            }
            Err(e) => {
                eprintln!("capture: encode failed: {e}");
                return;
            }
        }
        st.need -= 1;
        st.busy_since = Some(Instant::now());
        st.last = Some(f.idx);
        st.times = (f.t_cap, f.t_del);
    }

    fn event_loop(&self) -> Result<()> {
        let mut last_log = Instant::now();
        loop {
            let ev = unsafe { self.events.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0))? };
            let ty = unsafe { ev.GetType()? };
            if ty == METransformNeedInput.0 as u32 {
                let mut st = self.st.lock().unwrap();
                st.need += 1;
                self.try_submit(&mut st);
            } else if ty == METransformHaveOutput.0 as u32 {
                let Some((data, key)) = self.take_output()? else { continue };
                let t_enc = qpc_ns(qpc());
                static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if n < 12 || n % 300 == 0 { // first-run diagnostics: are the encoder's frames really this small?
                    eprintln!("capture: frame {n}: {} bytes key={key} head={:02x?}", data.len(), &data[..data.len().min(8)]);
                }
                let (t_cap, t_del, ltr) = {
                    let mut st = self.st.lock().unwrap();
                    let ltr = if st.ltr.on { st.ltr.q.pop_front().unwrap_or((None, false)) } else { (None, false) };
                    if let Some(b) = st.busy_since {
                        let ms = b.elapsed().as_secs_f64() * 1000.0;
                        st.dbg.2 += ms;
                        st.dbg.3 = st.dbg.3.max(ms);
                    }
                    st.busy_since = None;
                    let t = st.times;
                    self.try_submit(&mut st);
                    if last_log.elapsed() > Duration::from_secs(1) {
                        let d = st.dbg;
                        if st.ltr.on {
                            let l = st.ltr.stats;
                            eprintln!("capture: ltr marked {} acked {} refreshes {} refresh-without-ack {}", l.0, l.1, l.2, l.3);
                            st.ltr.stats = (0, 0, 0, 0);
                        }
                        eprintln!("capture: mft in->out avg {:.1} max {:.1} ms; submits {} real + {} duplicate; need {}", d.2 / (d.0 + d.1).max(1) as f64, d.3, d.0, d.1, st.need);
                        st.dbg = (0, 0, 0.0, 0.0);
                        last_log = Instant::now();
                    }
                    if st.dropped > 0 {
                        eprintln!("capture: encoder busy: dropped {} stale frame(s)", st.dropped);
                        st.dropped = 0;
                    }
                    (t.0, t.1, ltr)
                };
                let mut rec = Vec::with_capacity(data.len() + 33);
                rec.extend_from_slice(&(29 + data.len() as u32 + 4 * ltr.0.is_some() as u32).to_le_bytes());
                rec.push(key as u8 | (ltr.0.is_some() as u8) << 1 | (ltr.1 as u8) << 2);
                rec.extend_from_slice(&self.w.to_le_bytes());
                rec.extend_from_slice(&self.h.to_le_bytes());
                for t in [t_cap, t_del, t_enc] {
                    rec.extend_from_slice(&t.to_le_bytes());
                }
                if let Some(tok) = ltr.0 {
                    rec.extend_from_slice(&tok.to_le_bytes());
                }
                rec.extend_from_slice(&data);
                let mut out = std::io::stdout().lock();
                if out.write_all(&rec).and_then(|_| out.flush()).is_err() {
                    std::process::exit(0); // the server went away
                }
            }
        }
    }

    /// One encoded frame as Annex-B, SPS/PPS in front of keyframes.
    fn take_output(&self) -> Result<Option<(Vec<u8>, bool)>> {
        unsafe {
            let mut sample = None;
            if !self.provides_samples {
                let s = MFCreateSample()?;
                s.AddBuffer(&MFCreateMemoryBuffer(self.out_size)?)?;
                sample = Some(s);
            }
            let mut db = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: ManuallyDrop::new(sample),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            }];
            let mut status = 0;
            let r = self.mft.ProcessOutput(0, &mut db, &mut status);
            let sample = ManuallyDrop::take(&mut db[0].pSample);
            drop(ManuallyDrop::take(&mut db[0].pEvents));
            match r {
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    let t = self.mft.GetOutputAvailableType(0, 0)?;
                    self.mft.SetOutputType(0, &t, 0)?;
                    return Ok(None);
                }
                r => r?,
            }
            let Some(s) = sample else { return Ok(None) };
            let key = s.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0;
            let buf = s.ConvertToContiguousBuffer()?;
            let (mut p, mut len) = (std::ptr::null_mut(), 0u32);
            buf.Lock(&mut p, None, Some(&mut len))?;
            let mut data = std::slice::from_raw_parts(p, len as usize).to_vec();
            buf.Unlock()?;
            if key && !super::has_sps(&data) {
                // Some encoders only put SPS/PPS in the media type; the phone needs them in-band.
                let t = self.mft.GetOutputCurrentType(0)?;
                if let Ok(n) = t.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER) {
                    let mut hdr = vec![0u8; n as usize];
                    t.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut hdr, None)?;
                    hdr.extend_from_slice(&data);
                    data = hdr;
                }
            }
            Ok(Some((data, key)))
        }
    }
}

/// WASAPI loopback: what the default output device plays, converted by Windows to 48 kHz float stereo (the phone's
/// format), sent as s16 audio records. Loopback follows the render engine's period (10 ms in shared mode), so
/// audio comes in ~10 ms buffers; polled every 2 ms (loopback event callbacks are unreliable on older Windows).
/// Silence produces no buffers at all; the phone just underruns quietly.
unsafe fn audio_loop() -> Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        let fmt = WAVEFORMATEX {
            wFormatTag: 3, // WAVE_FORMAT_IEEE_FLOAT
            nChannels: 2,
            nSamplesPerSec: 48_000,
            nAvgBytesPerSec: 48_000 * 8,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let flags = AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 200_000 /* 20 ms buffer, 100 ns units */, 0, &fmt, None)?;
        let capture: IAudioCaptureClient = client.GetService()?;
        client.Start()?;
        eprintln!("capture: audio: WASAPI loopback, 48000 Hz 2 ch");
        // GR_AUDIO_LOG=1: once a second, how many buffers/frames came, the longest gap between them, and how long
        // writing to stdout took at worst (video records share that pipe).
        let log = std::env::var_os("GR_AUDIO_LOG").is_some();
        let (mut last, mut t0, mut bufs, mut frames_tot, mut gap_max, mut write_max) = (Instant::now(), Instant::now(), 0u32, 0u32, 0.0f64, 0.0f64);
        loop {
            while capture.GetNextPacketSize()? > 0 {
                let (mut data, mut frames, mut bflags, mut qpc_pos) = (std::ptr::null_mut(), 0u32, 0u32, 0u64);
                capture.GetBuffer(&mut data, &mut frames, &mut bflags, None, Some(&mut qpc_pos))?;
                let t_del = qpc_ns(qpc());
                if log {
                    gap_max = gap_max.max(last.elapsed().as_secs_f64() * 1000.0);
                    last = Instant::now();
                    bufs += 1;
                    frames_tot += frames;
                }
                let n = frames as usize;
                let silent = bflags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                let src = std::slice::from_raw_parts(data as *const f32, if silent { 0 } else { n * 2 });
                let mut rec = Vec::with_capacity(33 + n * 4);
                rec.extend_from_slice(&(29 + n as u32 * 4).to_le_bytes());
                rec.push(8); // audio
                rec.extend_from_slice(&2u16.to_le_bytes());
                rec.extend_from_slice(&48_000u16.to_le_bytes());
                // qpc_pos: QPC time of the first frame in 100 ns units, the clock the server uses
                for t in [if qpc_pos > 0 { qpc_pos * 100 } else { t_del }, t_del, t_del] {
                    rec.extend_from_slice(&t.to_le_bytes());
                }
                for i in 0..n * 2 {
                    let v = if silent { 0.0 } else { src[i] };
                    rec.extend_from_slice(&((v.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
                }
                capture.ReleaseBuffer(frames)?;
                let tw = Instant::now();
                let mut out = std::io::stdout().lock();
                if out.write_all(&rec).and_then(|_| out.flush()).is_err() {
                    std::process::exit(0);
                }
                write_max = write_max.max(tw.elapsed().as_secs_f64() * 1000.0);
            }
            if log && t0.elapsed() >= Duration::from_secs(1) {
                eprintln!("capture: audio {bufs} buffers {frames_tot} frames/s, max gap {gap_max:.1} ms, max stdout wait {write_max:.1} ms");
                (t0, bufs, frames_tot, gap_max, write_max) = (Instant::now(), 0, 0, 0.0, 0.0);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}
