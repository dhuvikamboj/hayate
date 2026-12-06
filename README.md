# Hayate (疾風)

**Your Android phone as a gamepad and a screen for your PC.** Touch controls and gyro aim go to the computer as a virtual Xbox 360 controller, the game's picture and sound stream back to the phone, and the game's rumble shakes your hand. Everything is encrypted and paired with a code or a QR scan.

*Hayate* is Japanese for a swift gale. The project is built around one question: how little delay can a phone-and-Wi-Fi setup get away with? Every stage is measured, and the numbers are in [docs/NOTES.md](docs/NOTES.md).

```
 Android phone                                   PC (Windows or macOS)
┌──────────────────────┐   touch + gyro (UDP)   ┌──────────────────────────┐
│ Flutter UI + Kotlin  │ ─────────────────────▶ │ Rust host                │
│  touch pad, settings │                        │  virtual Xbox 360 pad    │
│  MediaCodec decoder  │ ◀───────────────────── │  screen capture + H.264  │
│  AudioTrack          │  video, audio, rumble  │  audio capture           │
└──────────────────────┘   (encrypted, UDP)     └──────────────────────────┘
```

<p align="center">
  <img src="docs/img/connect.png" width="48%" alt="Connect screen: host list, pairing code, Scan QR">
  <img src="docs/img/settings.png" width="48%" alt="Settings: quality presets and sliders">
</p>

## Features

- **Controller:** a full Xbox-style pad: two fixed sticks you can also click (L3/R3), D-pad, A/B/X/Y, bumpers, Back, Start and the Guide button, and analog triggers (slide a finger down the trigger for a partial pull). Every control can be moved, resized or hidden (in-game menu, **Edit controls layout**: drag a control, use the bar at the bottom for size, hide and reset). Optional gyro aim (always, or only while pulling LT). The touch path runs in Kotlin, about 1 ms from touch to packet.
- **Video:** hardware H.264 (NVENC, AMD AMF, Intel Quick Sync or Apple VideoToolbox), 60 fps, 540p to 1440p wide, decoded on the phone straight onto a surface.
- **Audio:** the PC's sound output as uncompressed 48 kHz stereo, so there is no codec delay.
- **Rumble:** force feedback from the game reaches the phone's vibrator (Windows host). The Xbox pad's two motors are imitated: the large motor as a steady rumble, the small motor as fast pulses, both together as a rumble with a boost on every pulse. It stops by itself if the PC goes quiet. The pad's player light (which of four it is, as the PC sees it) shows as four dots at the top right.
- **Loss recovery for Wi-Fi:** lost packets are re-requested, lost frames are repaired with long-term-reference frames instead of full keyframes, and the bitrate adapts to the link.
- **Security:** a pairing code, an X25519 key exchange and ChaCha20-Poly1305 on every packet.
- **Pairing:** scan the QR shown in the host window, type the code, or pick the host from the discovery list.
- **Settings:** a plain-language settings screen on the phone and a settings page in the host window.

## What you need

| | |
|---|---|
| **Phone** | Android 13 or newer, on the same Wi-Fi as the PC (5 GHz recommended) |
| **PC, best case** | Windows 10/11 with a GPU that has a hardware H.264 encoder, plus the Visual C++ Redistributable (x64) and the [ViGEmBus](https://github.com/nefarius/ViGEmBus) driver (for the virtual controller) |
| **PC, Mac** | macOS with Screen Recording and Accessibility permission for your terminal. The Mac host presses keyboard keys and moves the mouse instead of making a controller, and has no rumble |
| **To build** | [Rust](https://rustup.rs) (MSVC toolchain on Windows), [Flutter](https://flutter.dev) for the phone app |

## Quick start

**Just want to try it?** Download the APK and `Hayate-Setup-1.0.2.exe` from the [latest release](https://github.com/dhuvikamboj/hayate/releases/latest). The installer adds the Visual C++ runtime and the ViGEmBus driver if they are missing, then the host. Start **Hayate host**, press Start, and scan its QR from the app. The steps below build everything from source.

### 1. Run the host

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

Allow UDP 7777 through Windows Firewall when asked. The host prints a pairing code:

```
auth: pairing code ABCD-EFGH-JKLM-NPQR
```

It is saved in `gameremote.key` next to where you run the server. Delete that file to get a new code.

### 2. Run the phone app

```bash
cd app
flutter run --release
```

Open Hayate, then pick your PC from the list, or enter its IP address (`ip:port` if you changed the port). Type the pairing code once; the phone remembers it for that PC.

### 3. Or use the host window

An optional window shows the pairing code and a QR, start/stop, the settings and the logs:

```bash
cd server && cargo build --release
cd ../ui && cargo run --release
```

In the app, tap **Scan QR code** and point the camera at the window.

> The window uses [GPUI](https://www.gpui.rs) and is built and tested on Windows. On a Mac it needs the Metal toolchain.

## Using the app

On the pad, the **sliders icon** at the top opens the in-game menu. The gear on the connect screen opens full **Settings**:

| Section | What it changes |
|---|---|
| **Picture and sound** | Quality presets (Weak Wi-Fi, Balanced, Best quality, Steady quality), picture size, video and audio on/off. Top quality defaults to 12 Mbps |
| **If the picture glitches** | Fast recovery, asking for lost data again, how long to wait before a refresh, faster picture decoding, sound smoothing |
| **Controls** | Button vibration (with length, strength and a test button), game rumble (with a strength slider, 10-100%), button visibility, stick reach, ignoring small movements, tilt to aim and its sensitivity |
| **Display** | Speed info overlay, keep the screen on |

The speed info overlay shows round-trip time, loss, frame rate, bitrate, a per-stage latency breakdown and audio health.

## Configuration

Host arguments: `server [port] [maxWidth fps maxMbps]`. Defaults are 7777, 1280, 60 and 20.

Useful environment variables (the host window sets the common ones for you):

| Variable | Effect |
|---|---|
| `GR_BIND=<ip>` | Bind to one network adapter. **Needed on a PC with several adapters**, or replies leave from the wrong address and the phone shows RTT `-` |
| `GR_CODE=<code>` or `off` | Use a fixed pairing code, or turn authentication and encryption off |
| `GR_NO_LTR=1`, `GR_WIN_LTR=0` | Recover from loss with keyframes only |
| `GR_NO_ABR=1` | Ignore the phone's bitrate requests |
| `GR_PAD_ON_DEMAND=1` | Windows: plug the virtual controller in when the phone sends input and unplug it after 10 s of silence, like a real pad. Default is plugged in from the start, which suits games that only look for controllers at launch |
| `GR_NO_POINTER=1` | Do not draw the mouse pointer into the stream |
| `GR_PACE=<x>` | Pace video packets at x times the target bitrate (for links that drop bursts) |
| `GR_AUDIO=sck` | macOS: use ScreenCaptureKit audio instead of the Core Audio tap |
| `GR_DROP=<percent>`, `GR_RATE=<Mbps>`, `GR_QUEUE_MS=<ms>` | Simulate packet loss or a slow link for testing |
| `GR_CAPTURE=<program>` | Use another capture program that writes the same records |

## Security

- The pairing code is 16 characters, 80 bits, so a captured handshake can't be guessed offline.
- Each side proves it knows the code (HMAC-SHA256 over both public keys), so a fake host is rejected by the phone and a wrong code by the host. Keys come from HKDF.
- After login every packet in both directions is sealed with ChaCha20-Poly1305, with replay rejection. Sessions end 15 s after the last good packet.
- Five wrong proofs lock an address out of new logins for 30 s; a session that is already logged in is not cut. The pairing code file is owner-only on macOS, and the app opts out of Android backup so saved codes stay on the phone.
- Not covered: discovery replies (host name and port) and the handshake messages are plaintext, anyone who knows the code owns the session, and packet sizes and timing are visible to anyone on the network.
- Encryption cost is small: about 2 µs per packet on the host and 40-60 µs on the phone, with no measurable change in latency.

Details are in [`server/src/auth.rs`](server/src/auth.rs). Please do not expose the port to the internet; it is meant for your own network.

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

The most useful tips from testing: turn off AWDL on a Mac (`sudo ifconfig awdl0 down`) to remove 90 ms Wi-Fi spikes, use 5 GHz, and keep the top bitrate at 12 Mbps or below unless your Wi-Fi is clean, since the encoder can overshoot its target in busy scenes.

## Project layout

| Folder | What is in it |
|---|---|
| `app/` | Flutter UI and the Kotlin parts (touch path, video decoder, audio player, vibration, encryption) |
| `server/` | Rust host: UDP protocol, virtual controller, video and audio sending, encryption |
| `server/mac/capture.swift` | macOS screen and audio capture and encoder |
| `server/src/bin/capture/` | Windows capture and encoder (Desktop Duplication, Media Foundation, WASAPI) |
| `ui/` | The optional host window |
| `installer/` | Windows installer script (Inno Setup): checks for the Visual C++ runtime and the ViGEmBus driver, installs what is missing, then the host. Build it with `powershell -ExecutionPolicy Bypass -File installer\build.ps1` |
| `docs/NOTES.md` | The engineering log: how each delay was found and cut, with measurements |

The wire format is documented at the top of [`server/src/main.rs`](server/src/main.rs) and [`server/src/video.rs`](server/src/video.rs). Some internal names (the `gameremote://` pairing link, `gameremote.key`, the `com.gameremote` package id) come from the project's earlier name and are kept so existing installs keep working.

## Testing

The pad's multi-touch logic has an on-device test (`MultiTouchTest`): it feeds real multi-finger `MotionEvent`s through the touch code and checks the pad state (button combos, both sticks with buttons, sliding between buttons, 10 fingers, cancel). It sends to loopback, so no host is needed. With a phone connected over adb:

```bash
cd app && flutter build apk --debug
cd android && ./gradlew :app:assembleDebugAndroidTest
cd .. && adb install -r build/app/outputs/apk/debug/app-debug.apk && adb install -r build/app/outputs/apk/androidTest/debug/app-debug-androidTest.apk
adb shell am instrument -w -r -e class com.gameremote.gameremote.MultiTouchTest com.gameremote.gameremote.test/androidx.test.runner.AndroidJUnitRunner
```

Results are logged under the tag `MTTEST`. Host-side crypto and loss-recovery logic have unit tests in `server/` (`cargo test`).

## Status and limits

- Android phones only. There is no iOS client.
- The Windows host is the main target. The Mac host sends keyboard and mouse input instead of a controller.
- One phone at a time, one virtual controller.
- Game rumble merges the two motors into the phone's single vibrator, and has only been checked on one phone so far.
- Over congested Wi-Fi the audio can underrun; a lower top bitrate and the sound-smoothing setting help.
- The video is not designed for the internet: no NAT traversal, no relay.

## License

MIT. See [LICENSE](LICENSE).
