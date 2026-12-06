# Hayate (疾風)

Turn your Android phone into a low-latency gamepad and screen for your Windows or macOS PC: touch controls and gyro aim go to the PC as a virtual Xbox 360 pad, the game's picture and sound stream back, and the game's rumble shakes the phone. Encrypted, paired with a code or QR. Learning project: measure, then optimize.

*Hayate* is Japanese for a swift gale. Internal names such as the `gameremote://` pairing link, `gameremote.key` and the `com.gameremote` package id are kept so existing installs and pairings keep working.

License: MIT.

- `server/` — Rust host. UDP :7777 (or `cargo run --release -- <port>`). Windows: virtual Xbox 360 pad (needs the ViGEmBus driver).
  macOS: keyboard + mouse (needs Accessibility permission for the terminal running it; without it the host
  runs in measure-only mode). Mapping lives in `server/src/inject.rs`.
- `server/mac/capture.swift` — macOS screen capture (ScreenCaptureKit) + hardware H.264 (VideoToolbox,
  low-latency rate control, no B-frames, keyframes on request). Built by `cargo build`. Needs Screen Recording
  permission for your terminal. `GR_CAPTURE=/path/to/program` swaps in any program writing the same records.
- `server/src/bin/capture/` — Windows capture.exe, same contract as the Swift helper: DXGI Desktop Duplication
  → D3D11 video processor (scale + NV12) → the GPU's hardware H.264 encoder via Media Foundation (NVENC, AMD
  AMF or Intel Quick Sync, whichever the display GPU has), low-latency mode. Built by `cargo build` on Windows;
  the server starts it from next to server.exe. The pointer is drawn by Windows (DrawIconEx onto a GDI-compatible copy of the desktop; position from Desktop Duplication). The video processor ignores per-pixel alpha, so a second stream drew a black box. Also sends system audio (WASAPI loopback).
- `app/` — Flutter Android app. Sends full pad state over UDP on every touch change plus a 250 Hz
  heartbeat; shows RTT p50/p99/max, loss, host inject time, touch→send.

Video is decoded in Kotlin (`VideoReceiver.kt`, MediaCodec low-latency) onto a SurfaceView behind the
transparent Flutter UI, so frames skip Flutter's compositor. Second/third stats lines: capture→shown p50/p99 and
per-stage times (cap, enc, send, net, dec, show), all on the phone clock via a 10 Hz ping clock sync.

Wire format: top of `server/src/main.rs` and `server/src/video.rs`.

## Run

```bash
cd server && cargo run --release
```

```bash
cd app && flutter run --release
```

Windows: install Rust (rustup, MSVC toolchain) and the ViGEmBus driver (retired and archived Nov 2023, but the v1.22.0 installer is still on its GitHub releases page and
existing installs keep working; nothing else here creates the virtual pad), copy this folder over, then in `server`:
`cargo build --release` (builds server.exe *and* capture.exe; `cargo run` alone builds only the server) and
`cargo run --release`. Allow it through Windows Firewall (UDP 7777) when asked.

Enter the computer's LAN IP (optionally `ip:port`) in the app. A PC with several network adapters needs `GR_BIND=<that adapter's IP>` (PowerShell: `$env:GR_BIND = "192.168.1.50"`) so replies leave from the address the phone connected to; otherwise the phone shows RTT `-` / loss 100% while video still arrives. Lowest latency: 5 GHz WiFi, or USB tethering (use the tether IP).

Auth and encryption (on by default): the server prints `auth: pairing code ABCD-EFGH-JKLM-NPQR` at start and keeps it in `gameremote.key` (delete the file for a new code; `GR_CODE=<code>` sets one, `GR_CODE=off` turns auth and encryption off). Type the code into the app once; it is saved per host. 16 characters = 80 bits, so a captured handshake can't be guessed offline (a 6-digit PIN could). Handshake per phone socket (input and video each log in): ephemeral X25519 keys both ways, each side proves it knows the code (HMAC-SHA256 over both public keys, so a fake host is rejected by the phone and a wrong code by the host), keys from HKDF. After that every packet in both directions is ChaCha20-Poly1305 sealed (+25 bytes: marker, 8-byte counter, 16-byte tag) with replay rejection (128-packet window on the host, 64 on the phone); a session ends 15 s after its last good packet, new keys each login. A host that loses the session (restart) answers DENIED and the phone logs in again by itself. 5 wrong proofs lock an IP out for 30 s. Format and reasoning in `server/src/auth.rs`; crypto comes from RustCrypto crates on the host (x25519-dalek, chacha20poly1305, hkdf, hmac, sha2) and the JDK's X25519 / ChaCha20-Poly1305 on the phone (Android 13+). Not covered: discovery replies (name, port) and the DENIED/handshake messages are plaintext; someone who knows the code owns the session; traffic analysis (packet sizes and timing) is visible. Cost, measured on the Mac with the phone, same scenario (screen changing, ~0.5 Mbps video, so few packets: the video side was barely loaded): encryption on vs `GR_CODE=off`: capture→decoded p50 18.8-24.0 vs 21.3-22.9 ms, decode 6.7-7.8 vs 7.3-8.8 ms, RTT p50 5.3-5.5 vs 4.5-5.8 ms, audio capture→played 43-45 ms in both, 0 lost. No difference beyond run-to-run noise; a full-rate (20 Mbps, ~2000 packets/s) game stream on the PC is not measured yet.

Client features: the connect screen keeps the last 8 hosts (tap to connect, ✕ to remove; type `ip:port` for a non-default port). The sliders icon at the top of the pad opens Settings: show/hide stats, haptics, pad opacity, stick size (thumb travel vs the drawn ring), dead zone (radial, rescaled so full push is still 1.0) and gyro aim (Off / Always / While LT, sensitivity 0.3-3x where 1x = full stick at 120 deg/s). Gyro is added to the right stick, with the sign mapped for landscape rotation (checked on the phone); touches are ignored while the menu is open. Settings are saved on the phone; dead zone, stick size and gyro are applied in Kotlin (InputLink.kt), the same code path as the touches, so they add no latency. Not done: LAN auto-discovery, editable pad layout.

Optional GPUI window (`ui/`, separate crate, `gpui` 0.2.2): `cargo build --release` in `server/`, then `cargo run --release` in `ui/` (`GR_BIND` and the other env knobs pass through; optional port argument). It starts the server binary (next to the UI exe or `server/target/release/`), shows the per-second input and video stats and the log tail, and has Start/Stop. Checked on Windows with the phone connected; on macOS it needs Xcode's Metal Toolchain (`xcodebuild -downloadComponent MetalToolchain`), not built there yet. QR pairing (the host window shows the QR whenever the host is running; a Hide QR button hides it; it holds `gameremote://pair?h=<ip:port>&c=<code>` as a QR; the address is the Adapter IP or the one the OS routes out of; the QR contains the pairing code, so show it only to your own phone) and Scan QR code (connect screen, camera permission, `mobile_scanner`) fill in the host and code and connect in one step. The window shows a plain status line (waiting / phone connected / fps and Mbps), the pairing code, and two buttons: Settings (presets Weak Wi-Fi / Balanced / Best quality, and the options below in plain words) and Show log (controller and video stat lines plus the server log, hidden until asked). Host settings (saved in `gameremote-host.conf` next to the exe, applied on Start): port, adapter IP, stream width, fps and Mbps (blank = default), and switches for authentication (`GR_CODE=off`), fast loss recovery (`GR_NO_LTR`, `GR_WIN_LTR=0`), adaptive bitrate (`GR_NO_ABR`) and the mouse pointer (`GR_NO_POINTER`), plus a New code button that deletes `gameremote.key` and restarts. Port and Adapter IP are text fields (click, type; blank = default port / all adapters; applied on the next Start; prefilled from the port argument and `GR_BIND`).

Settings screen (gear on the connect screen; Video, Audio and Adaptive bitrate are also in the in-game menu): stream resolution (540p-1440p wide, sent as RESOLUTION, type 18; the host restarts its capture helper at that width, picture pauses 1-2 s; heights assume 16:9), adaptive bitrate on/off with maximum and lowest Mbps, video off (controller only, host asked for 0.5 Mbps), audio off (PCM is ~1.6 Mbps, uncompressed; off only skips playing it), haptics (the vibrator, EFFECT_CLICK), pad opacity, stick size, dead zone, gyro, stats, keep screen on, reset. Advanced streaming: fast loss recovery (LTR) on/off (off: the phone never ACKs LTR frames, so every recovery is a keyframe), resend lost packets (NACK) on/off, recovery patience 20-200 ms (default 50), low-latency decoder on/off (applies on connect), extra audio buffer 0-60 ms. Game rumble (Windows host only): the ViGEm virtual Xbox 360 pad reports the game's force-feedback request (large and small motor, 0-255); the host sends RUMBLE (type 19: `[19, 1, large, small]`, sealed, to the phone's input socket) on every change and repeats it every 500 ms while non-zero; the phone vibrates for 900 ms at max(large, small) strength (re-armed only on a change or when 300 ms are left, cancelled on 0), so a lost packet can't leave it buzzing. Settings switch "Game rumble". Not verified on a real game yet; the two motors are merged into one (a phone has one vibrator). Top quality defaults to 12 Mbps (20 Mbps saturated the test Wi-Fi: the encoder overshot to ~40 Mbps in busy scenes and audio underran; at 12 Mbps audio delay fell from 77-87 to 42 ms with no underruns); Stream options apply when you connect; the in-game switches apply at once.

## Roadmap

1. ✅ Input path + RTT measurement
2. ✅ Clock sync + video: capture → hardware encode → UDP → MediaCodec → SurfaceView, per-stage timing
3. 🔶 Latency hunt (M1 Pro + Samsung SM-E146B, findings in code comments):
   - AWDL (`sudo ifconfig awdl0 down`) removed ~90 ms WiFi spikes: RTT p99 93 → 12 ms
   - capture at 1280 wide: encode is ~1.5–3 ms cheaper under ~1 MP
   - encoder "companion" process: encode 12 → 7 ms (driver sizes power by declared stream rate)
   - Exynos decoder low-latency key; this Samsung reports no real render time (→shown n/a)
   - Exynos decode scales with pixels: ~4.5 ms fixed + ~7 ms/MP (640w: 5–7, 960w: 9–10, 1280w: 8–12 ms).
     Resolution is not a lever though: capture→decoded p50 640w 21–24, 960w 28–31 (encode back up to
     ~12 ms: companion seems to stop helping at 960x622), 1280w 22–25 ms. Stay at 1280. Slice/strip encoding dropped: strips encode serially
     (+~2 ms per strip) and best case saves ~2 ms only if the phone decodes two streams in parallel
   - backlog guard: host keeps ≤1 frame in the encoder (newest waiting frame wins); phone renders only the
     newest decoded frame (`late N` = decoded but skipped). Steady state: never fires (late 0)
     Decoder depth (`queued %`, `depth max`): AWDL off 0–27% / max 1; AWDL on 50–62% / max 2–4, but dec only
     rises ~10 → 12 ms, so bursts drain fast. Dropping stale frames for a keyframe (~40 ms) wouldn't pay
   - SPS VUI rewrite: not needed. VideoToolbox already writes bitstream_restriction with max_num_reorder_frames=0
     (max_dec_frame_buffering=8); Exynos outputs at once (dec scales with pixels, no frame held). Revisit only for
     a decoder that buffers by max_dec_frame_buffering (some Qualcomm): patch it to 1 on the phone
   - Windows capture (src/bin/capture), run on a PC (RTX 4070, NVENC H.264 MFT, 1280x720, browser playing video), phone on WiFi:
     first runs enc 50-66 ms, 18-27 fps, capture→decoded p50 63-76 / p99 81-118 ms (Mac ~25-35). Not a held frame (the
     MFT never asked for more input; duplicate-frame flush never fired) but the encoder stalling on GPU work still queued
     behind the browser's video decode: waiting for the copy + NV12 conversion to finish before ProcessInput (D3D11 event
     query, 1.7 ms avg) gives 60 fps, enc 17-22 ms, capture→decoded p50/p99 30-38 / 44-48 ms, 0 loss. Also set:
     AVEncCommonRealTime + QualityVsSpeed 0 (mft in→out 25.5 → 20.8 ms before the wait). GR_NO_GPU_WAIT=1 turns the wait off,
     GR_GPU_TIME=1 logs it. Picture checked on the phone: YouTube's #0f0f0f / #121212 backgrounds arrive as 16 / 19 (no crushed or lifted
     blacks, so the BT.709 limited-range setup is right), text sharp, skin tones, red badges and green cash natural
     (white end only checked on thin text, max 223). GDI on the whole 1080p texture cost 8-14 ms of GPU wait per frame (0.2-6 before), so only a 128x128 patch around the pointer goes through GDI. A/B on the same video, pointer on vs GR_NO_POINTER=1: gpu wait 0.4-4.0 vs 0.6-3.8 ms avg, mft 16.5-17.6 vs 13.8-21.1 ms, so the pointer costs nothing measurable (mft/enc swing run to run with the GPU's other load). Windows LTR (on by default, GR_WIN_LTR=0 turns it off; was opt-in while untested): works on an RTX 4070 NVENC MFT, GR_DROP=25: host `ltr marked 5-11 acked 0-7 refreshes 1-8` per second, phone `ltr 1-2`, freezes 1x ~110/22 ms per sample, picture heals (no smear). Without an ACKed slot (loss ate the ACKed frames) it still falls back to a keyframe (`refresh-without-ack` 0-11/s). Not A/B'd against keyframe-only on Windows. Mechanism: AVEncVideoLTRBufferControl
     2 slots; every 6th frame (and every keyframe) is marked into alternating slots with a token that rides the record (bit1), the phone's ACK
     comes back as 'a'+token, and 'r' becomes a frame that predicts only from the ACKed slot (AVEncVideoUseLTRFrame = 1<<slot | 1<<16: the high word must be 1 for H.264, without it the NVIDIA MFT answers 0x80070057; record bit2). No ACKed slot
     yet, or an encoder that refuses the setting (logs `LTR not available`): keyframe as before. Pointer-only changes redraw the last image, at most one per 16 ms (unthrottled, 90 redraws/s pushed p99 to 116 ms). Second USB WiFi adapter (TP-Link, 5 GHz ch 44) + GR_BIND: RTT p50 3.4-3.6 / p99 14-23 ms, host max gap between phone packets 9-16 ms (36-238 ms on the first adapter, with audio crackle), audio lost 0, capture→played 21-25 ms, video 36-42 fps, capture→decoded p50 40-50 / p99 52-80 ms (the encoder, 30-35 ms, shares the GPU with the video being played). Open on Windows:
     no LTR (loss falls back to keyframes)
4. 🔶 Lossy networks (GR_DROP=<percent> drops video packets on the host to test):
   - keyframe-only recovery at 1% loss: freezes 44–441 ms (big keyframes get hit too, retries pile up)
   - NACK retransmit (host keeps 32 frames, phone asks for missing packets after 2 ms quiet, keyframe only
     after 50 ms): 1% loss → 0 freezes, 0 keyframes, capture→decoded p99 34–47 ms
   - 5% loss: still 0 freezes, 0 keyframes, 1–20 frames repaired per 0.5 s; p50/p99 26–37 / 34–50 ms
     (vs ~25 / ~35 clean). FEC not worth it on a LAN: a resend costs ~1 RTT (5 ms), FEC costs bandwidth always
   - adaptive bitrate (RateControl.kt, phone): first-packet one-way delay over its 5 s minimum = queue;
     >15 ms → 85% of arrival rate (≤ halve), <5 ms for 1 s → +5%/100 ms. GR_RATE=5 (5 Mbps link, 200 ms queue),
     video playing: off (GR_NO_ABR=1) → 0 fps, endless keyframe/NACK loop; on → 48–57 fps, 2–4 Mbps,
     0 freezes, p50/p99 36–52 / 56–94 ms (a 5 Mbps link spends ~10 ms per frame just transmitting)
   - NACK only on evidence of loss (a later packet arrived), not timeouts: a congested link delays, it doesn't lose
   - packet pacing (GR_PACE=<x>: token bucket at x × target bitrate, 8-packet burst, resends paced too).
     Shallow-buffer link GR_RATE=30 GR_QUEUE_MS=5: unpaced → 0 fps, 870–1,795 NACKs/0.5 s, keyframe loop
     (frame bursts overflow 5 ms of buffer, burst resends overflow it again); paced 1.5× → 48–57 fps, 0 NACKs,
     0 keyframes, p50/p99 23–37 / 36–52 ms. Clean LAN paced 1.5×: still and light frames unchanged (17–28 / 26–35),
     heavy motion (10–13 Mbps) net 3 → 9–10 ms, p50/p99 33–35 / 39–46: a frame now takes size/(1.5 × target) to
     leave. Off by default: WiFi has deep buffers. Turn on for links that drop bursts (some routers, cellular)
   - LTR recovery instead of keyframes (VideoToolbox has no intra-refresh; EnableLTR gives every frame a token):
     phone ACKs each frame it feeds (type 9), host passes the token to the helper ('a'), and a give-up asks for
     an LTR refresh ('r', KEYFRAME byte 2 bit0): a P frame predicted only from acknowledged frames.
     Mac bench, frames 57–59 lost: plain P frame 60 decodes corrupt for good (22 dB), refresh frame 60 decodes
     clean (73 dB) at 782 B, P-frame size. Exynos decodes refresh frames fine across the frame_num gap.
     GR_DROP=25 (NACK can't save everything), 8 samples each: freezes per 0.5 s 1–3 either way; LTR avg
     100–193 / max 332 ms vs keyframe-only (GR_NO_LTR=1) avg 75–318 / max 626 ms. LTR halves the worst freezes;
     the typical one is still ~50 ms give-up wait + the refresh frame's own losses. Different video in the two
     runs, so read it as a trend. Windows helper treats 'r' as 'k' when GR_WIN_LTR=0 (see below)
   - early refresh: ask for the LTR refresh with the 2nd NACK (~10–15 ms after loss, not 50 ms), keep repairing,
     jump to the refresh as soon as it is complete. GR_DROP=25, 11 samples: freeze avg 64–234 (mostly 100–150),
     max 317 ms vs 100–193 / 332 before: no clear gain. The wait wasn't the bottleneck: the refresh frame still
     needs an encode slot (~12 ms) and, at 25% loss, NACK rounds of its own. At realistic loss (≤5%) NACK
     already repairs everything, so Phase 4 is at diminishing returns. Kept (costs one extra P frame per loss)
5. 🔶 Audio: system audio from the same ScreenCaptureKit stream, 48 kHz stereo, sent as uncompressed s16 PCM
   (1.5 Mbps, no codec delay) in 5 ms AUDIO packets (type 10, no resend); phone plays it on a low-latency
   AudioTrack (`AudioPlayer.kt`), latency from AudioTrack timestamps on the synced clock. Windows: WASAPI loopback of
   the default output (Windows converts to 48 kHz float stereo), ~10 ms engine-period buffers, QPC timestamps;
   runs on a real PC: capture→played 24 ms p50/p99 24.4/24.5, 0 lost, 0 dropped.
   GR_AUDIO_LOG=1 on the host: WASAPI gives exactly 100 buffers (48,000 frames) per second, max gap 12 ms, stdout wait
   ≤0.3 ms, so delivery is clean. The phone's underrun counter still rises ~6/s (same as the Mac, which sounds clean)
   while its queue stays ~33 ms: treated as a counter artifact, not starvation.
   - SCK hands audio over in 20 ms buffers (960 frames), 20–37 ms after the first sample: that's the floor
   - plain playback, drop above 40 ms queued: capture→played 58–66 ms but ~70 underruns/s (crackle): 20 ms
     bursts arriving up to 17 ms late run the track dry
   - pad silence to 30 ms after an underrun, drop above 70 ms: underruns ~6/s, but queue settles ~45–50 ms
     and capture→played 80–87 ms. The jitter comes from SCK's bursts, so the fix is upstream: a Core Audio
     process tap with small IO buffers (~128 frames) instead of SCK audio
   - Core Audio process tap (default; GR_AUDIO=sck for the old path): 128-frame (2.7 ms) buffers, first sample →
     helper 4.2 ms steady (SCK: 20–37 ms). No extra permission prompt was needed here.
     Phone queue ("queued" is measured to the DAC, so it includes ~16 ms of Android output pipeline):
     pad 10 / drop >30 ms → capture→played p50 33–35 ms, ~16 underruns/s, drops up to 44/s;
     pad 18 / drop >40 ms → 43–46 ms, ~5 underruns/s, drops mostly 0. Kept 18/40
   - AWDL (`sudo ifconfig awdl0 down`) matters for audio too: with it active, ~90 ms WiFi stalls give 25–33 dropped
     packets/s, hundreds of underruns and clacking; off, it is clean. macOS brings it back now and then: re-run it
   - Windows WASAPI delivers ~10 ms buffers (two 5 ms packets at once): with the 18 ms cushion (≈16 ms of it Android's output pipeline) occasional crackle. The host now puts its delivery granularity in AUDIO header byte 3 (Windows 10, Mac 0) and the phone widens target/cap by it (28/50 ms for Windows, Mac unchanged). Measured on the second adapter: crackle gone by ear; phone underruns stay at the 4 from startup (was +4/s), queued p50/p99 43.3/48.8 ms, lost 0, dropped 0, capture→played p50 ~35 ms (≈10 ms more delay than before, the price of the cushion)
   - remaining gaps clicked (waveform jumps); a ~2 ms fade-in on the packet after any gap (underrun, drop, loss)
     made them inaudible: sounds clean at ~44 ms capture→played
6. 🔶 Touch path (Flutter vs Kotlin). Measured split, 8 samples while touching:
   - kernel event time → Activity.dispatchTouchEvent: down p50 1.7–3.4 ms, move 1.2–1.3 ms (p99 2–4.6).
     Moves are not held to vsync: Flutter seems to request unbuffered dispatch already
   - event time → UDP send through Flutter (Dart handler): p50 2.4–3.2 ms, p99 3.4–11.6 ms (event time is whole
     ms, so 0–1 ms high). Flutter's share ~0.5–1 ms typical; the cost is its occasional 5–8 ms tail (Dart thread
     busy). A Kotlin send path could only remove that share
   - Kotlin path (InputLink.kt: hit-test + UDP send on the UI thread from dispatchTouchEvent, before Flutter sees
     the touch; Flutter only draws; `--dart-define=FLUTTER_INPUT=true` for the old path): touch→send p50 0.9–1.6 ms,
     p99 1.6–4.3 ms (event time now in ns) vs 2.4–3.2 / 3.4–11.6 ms. Its layout copies Flutter's Layout formulas:
     keep them in sync (checked: adb-tapped all 14 buttons at their Flutter centres, each gives the right XInput
     mask / trigger; a one-radius drag gives ±32750 on both sticks). Echo/RTT stats work too (a connected UDP socket throws after ICMP errors: don't quit on them)
