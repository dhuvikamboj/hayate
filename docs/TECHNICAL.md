# Hayate: technical details

Everything the [README](../README.md) leaves out: building from source, host settings, how the security works, measurements and how the code is laid out. The engineering log, with how each delay was found and cut, is in [NOTES.md](NOTES.md).

## Architecture

```
 Android phone                                   PC (Windows or macOS)
┌──────────────────────┐   touch + gyro (UDP)   ┌──────────────────────────┐
│ Flutter UI + Kotlin  │ ─────────────────────▶ │ Rust host                │
│  touch pad, settings │                        │  virtual Xbox 360 pad    │
│  MediaCodec decoder  │ ◀───────────────────── │  screen capture + H.264  │
│  AudioTrack          │  video, audio, rumble  │  audio capture           │
└──────────────────────┘   (encrypted, UDP)     └──────────────────────────┘
```

- **Video:** hardware H.264 (NVENC, AMD AMF, Intel Quick Sync or Apple VideoToolbox), 60 fps, 540p to 1440p wide, decoded on the phone straight onto a surface.
- **Audio:** the PC's sound output as uncompressed 48 kHz stereo, so there is no codec delay.
- **Loss recovery for Wi-Fi:** lost packets are re-requested, lost frames are repaired with long-term-reference frames instead of full keyframes, and the bitrate adapts to the link.
- **Rumble:** the Xbox pad's two motors are imitated on the phone's single vibrator: the large motor as a steady rumble, the small motor as fast pulses, both together as a rumble with a boost on every pulse. It stops 1.2 s after the host goes quiet.
- **Player light:** the host sends the virtual pad's slot (0 to 3) and the phone shows four dots.
- **Touch path:** runs in Kotlin (`InputLink.kt`), about 1 ms from touch to packet. The Flutter `Layout` class mirrors its formulas for drawing, so the two must stay in sync.
- **Custom layout:** each control group has `[dx, dy, scale, hidden]`, saved as JSON and applied identically in Dart and Kotlin.

The wire format is documented at the top of [`server/src/main.rs`](../server/src/main.rs) and [`server/src/video.rs`](../server/src/video.rs). Some internal names (the `gameremote://` pairing link, `gameremote.key`, the `com.gameremote` package id) come from the project's earlier name and are kept so existing installs keep working.

## Building from source

| | |
|---|---|
| **To build** | [Rust](https://rustup.rs) (MSVC toolchain on Windows), [Flutter](https://flutter.dev) for the phone app |
| **Windows PC** | A GPU with a hardware H.264 encoder, the Visual C++ Redistributable (x64) and the [ViGEmBus](https://github.com/nefarius/ViGEmBus) driver. "N" editions of Windows need Microsoft's Media Feature Pack |
| **Linux** (experimental) | `ffmpeg` on PATH, write access to `/dev/uinput`, see [Linux host](#linux-host-experimental) |
| **Mac** | Screen Recording and Accessibility permission for your terminal. The Mac host presses keyboard keys and moves the mouse instead of making a controller, and has no rumble |

### Host

Windows: install the ViGEmBus driver (the project is archived, but the v1.22.0 installer is still on its releases page), then:

```bash
cd server
cargo build --release   # builds server.exe and capture.exe
cargo run --release
```

macOS:

```bash
cd server && cargo run --release
```

Allow UDP 7777 (and 7778 for discovery) through Windows Firewall, on the Private profile. The host prints a pairing code:

```
auth: pairing code ABCD-EFGH-JKLM-NPQR
```

It is saved in `gameremote.key` next to where you run the server. Delete that file to get a new code.

### Host window (optional)

```bash
cd server && cargo build --release
cd ../ui && cargo run --release
```

It uses [GPUI](https://www.gpui.rs) and is built and tested on Windows. On a Mac it needs the Metal toolchain.

### Phone app

```bash
cd app
flutter run --release
```

Release APKs are signed with the key in `app/android/key.properties` (kept out of git; see `app/android/app/build.gradle.kts`). Without that file, a fresh clone falls back to the debug key.

### Windows installer

```bash
powershell -ExecutionPolicy Bypass -File installer\build.ps1 -Version 1.0.3
```

Needs Inno Setup 6. It builds the host, downloads the Visual C++ runtime and ViGEmBus (refusing anything without a valid publisher signature) and writes `installer\Output\Hayate-Setup-<version>.exe`.

## Configuration

Host arguments: `server [port] [maxWidth fps maxMbps]`. Defaults are 7777, 1280, 60 and 20.

Environment variables (the host window sets the common ones for you):

| Variable | Effect |
|---|---|
| `GR_BIND=<ip>` | Bind to one network adapter. **Needed on a PC with several adapters**, or replies leave from the wrong address and the phone shows RTT `-` |
| `GR_CODE=<code>` or `off` | Use a fixed pairing code, or turn authentication and encryption off |
| `GR_NO_LTR=1`, `GR_WIN_LTR=0` | Recover from loss with keyframes only |
| `GR_NO_ABR=1` | Ignore the phone's bitrate requests |
| `GR_REMOTE=1` | Allow remote keyboard and mouse (wire type 21, see below). Off by default: a paired phone gets a gamepad, not your desktop. The host window has the same switch ("Allow keyboard and mouse") |
| `GR_PAD_ON_DEMAND=1` | Windows: plug the virtual controller in when the phone sends input and unplug it after 10 s of silence, like a real pad. Default is plugged in from the start, which suits games that only look for controllers at launch |
| `GR_NO_POINTER=1` | Do not draw the mouse pointer into the stream |
| `GR_AUDIO=sck` | macOS: use ScreenCaptureKit audio instead of the Core Audio tap |
| `GR_CAPTURE=<program>` | Use another capture program that writes the same records |

## Security

- The pairing code is 16 characters, 80 bits, so a captured handshake can't be guessed offline.
- Each side proves it knows the code (HMAC-SHA256 over both public keys), so a fake host is rejected by the phone and a wrong code by the host. Keys come from X25519 and HKDF.
- After login every packet in both directions is sealed with ChaCha20-Poly1305, with replay rejection. Sessions end 15 s after the last good packet.
- Five wrong proofs lock an address out of new logins for 30 s; a session that is already logged in is not cut. When too many half-finished logins pile up, only the oldest is dropped.
- The pairing code file is owner-only on macOS and Linux. The app opts out of Android backup so saved codes stay on the phone. Release APKs are signed with a private key.
- Not covered: discovery replies (host name and port) and the handshake messages are plaintext, anyone who knows the code owns the session (one shared code, no per-device revoke), and packet sizes and timing are visible to anyone on the network.
- Encryption cost is small: about 2 µs per packet on the host and 40-60 µs on the phone, with no measurable change in latency.

Details are in [`server/src/auth.rs`](../server/src/auth.rs). Please do not expose the port to the internet; it is meant for your own network.

## Performance

Measured on an M1 Pro Mac and an RTX 4070 PC, with a Samsung phone on 5 GHz Wi-Fi. Your numbers will differ.

| | Result |
|---|---|
| Touch to packet sent | about 1 ms typical |
| Input round trip | about 5-7 ms |
| Capture to decoded, Mac | about 25-35 ms |
| Capture to decoded, Windows (1280×720, 60 fps) | about 30-38 ms, 99% under 48 ms |
| Capture to played, audio | about 24 ms (Windows), 43 ms (Mac, with its default cushion) |
| Loss recovery | 5% packet loss repaired with no freezes and no keyframes |

Tips from testing: turn off AWDL on a Mac (`sudo ifconfig awdl0 down`) to remove 90 ms Wi-Fi spikes, use 5 GHz, and keep the top bitrate at 12 Mbps or below unless your Wi-Fi is clean, since the encoder can overshoot its target in busy scenes.

## Project layout

| Folder | What is in it |
|---|---|
| `app/` | Flutter UI and the Kotlin parts (touch path, video decoder, audio player, vibration, encryption) |
| `server/` | Rust host: UDP protocol, virtual controller, video and audio sending, encryption |
| `server/mac/capture.swift` | macOS screen and audio capture and encoder |
| `server/src/bin/capture/` | Windows capture and encoder (Desktop Duplication, Media Foundation, WASAPI) |
| `ui/` | The optional host window |
| `installer/` | Windows installer script (Inno Setup) |
| `docs/NOTES.md` | The engineering log |

## Testing

The pad's multi-touch logic has an on-device test (`MultiTouchTest`): it feeds real multi-finger `MotionEvent`s through the touch code and checks the pad state (button combos, both sticks with buttons, sliding between buttons, 10 fingers, cancel, custom layouts). It sends to loopback, so no host is needed. With a phone connected over adb:

```bash
cd app && flutter build apk --debug
cd android && ./gradlew :app:assembleDebugAndroidTest
cd .. && adb install -r build/app/outputs/apk/debug/app-debug.apk && adb install -r build/app/outputs/apk/androidTest/debug/app-debug-androidTest.apk
adb shell am instrument -w -r -e class com.gameremote.gameremote.MultiTouchTest com.gameremote.gameremote.test/androidx.test.runner.AndroidJUnitRunner
```

Results are logged under the tag `MTTEST`. Host-side crypto and loss-recovery logic have unit tests in `server/` (`cargo test`).

## Limits

- Android phones only. There is no iOS client (the iOS scaffold was removed).
- The Windows host is the main target. The Linux host is new and has not been run on real hardware by the author. The Mac host sends keyboard and mouse input and has no rumble, player light, L3, R3 or Guide.
- One phone at a time, one virtual controller.
- Rumble has only been checked on one phone.
- Over congested Wi-Fi the audio can underrun; a lower top bitrate and the sound-smoothing setting help.
- The video is not designed for the internet: no NAT traversal, no relay.
- Windows exes and the installer are not code-signed, so SmartScreen may warn.

## Keyboard and mouse mode (remote control)

In the in-game menu, **Keyboard & mouse mode** turns the phone into a touchpad and keyboard for the PC, so Hayate works as a simple remote-access tool on your Wi-Fi. The host must allow it (`GR_REMOTE=1`); otherwise the phone shows a notice and the host ignores the packets.

- Touchpad: drag moves the pointer (with slight acceleration), tap = left click, two-finger tap = right click, three-finger tap = middle click, two-finger drag = scroll, tap then touch-and-hold = drag. The bar has Left/Right buttons you can hold, Shift/Ctrl/Alt/Win (applies to the next key), Esc, Tab, Enter, arrows, F1-F12 and the keyboard.
- Wire (phone to host, sealed like all traffic): `[21, 1, kind, ...]` with MOVE (`i16 dx, i16 dy, u8 button mask`, the full button state every time, so one lost packet cannot leave a button stuck), SCROLL, KEY (one tap with modifier bits), TEXT (utf-8, up to 64 bytes) and QUERY. The host answers QUERY, and any refused command (at most once a second), with `[21, 1, 255, on]`.
- A button left down because the phone went quiet is released after 1.5 s.
- Windows uses the `enigo` crate (SendInput). Windows will not let it control elevated windows (an administrator command prompt, the UAC prompt) unless the host runs as administrator. macOS needs the Accessibility permission.
- Not covered: clipboard, file transfer, a login screen, multiple monitors (the stream shows the primary display).

## Linux host (experimental)

Written and cross-compiled, but not yet run on a real Linux machine. Expect rough edges and please report them.

- **Input:** a virtual Xbox 360 pad through `/dev/uinput` (buttons, sticks, triggers, D-pad, and rumble from games that use force feedback). Keyboard and mouse mode uses uinput too, with a US key layout; non-ASCII text is skipped.
- **Video and sound:** `capture` runs `ffmpeg`. X11 uses `x11grab`; Wayland (and anything else) uses `kmsgrab`. Encoder is probed in this order: NVENC, VAAPI, `libx264`. Sound is the default PulseAudio/PipeWire monitor.
- **Permissions:** install [`linux/99-hayate-uinput.rules`](../linux/99-hayate-uinput.rules), add yourself to the `input` group and log in again. For `kmsgrab` also run `sudo setcap cap_sys_admin+ep $(which ffmpeg)`.
- **Build and run:** `cd server && cargo build --release && cargo run --release` (`capture` must sit next to `server`). Set `GR_REMOTE=1` to allow keyboard and mouse mode.
- **Knobs:** `GR_LINUX_CAPTURE=x11|kms`, `GR_LINUX_ENCODER=h264_nvenc|h264_vaapi|libx264`, `GR_LINUX_SIZE=WxH` (when auto-detect fails), `GR_FFMPEG=/path/to/ffmpeg`.
- **Limits:** the mouse cursor is not drawn with `kmsgrab`. NVIDIA on Wayland is unsupported (no PipeWire capture). The player light is not reported. Frame timestamps are the time the host received each frame, so latency numbers are approximate.
