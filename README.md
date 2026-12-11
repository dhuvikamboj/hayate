# Hayate (疾風)

**Your Android phone as a gamepad and a screen for your PC.** Play PC games on your phone: touch controls (or tilt) act as an Xbox controller, the game's picture and sound stream to the phone, and the game's rumble shakes your hand. It is private: everything is encrypted and paired with a code.

*Hayate* is Japanese for a swift gale. The whole project is about one question: how little delay can a phone and Wi-Fi get away with?

<p align="center">
  <img src="docs/img/connect.png" width="48%" alt="Connect screen: host list, pairing code, Scan QR">
  <img src="docs/img/settings.png" width="48%" alt="Settings: quality presets and sliders">
</p>

## What you get

- A full Xbox-style pad: two sticks you can also click, D-pad, A/B/X/Y, bumpers, analog triggers, Back, Start and Guide
- **Your own layout:** move, resize or hide any control
- Optional tilt-to-aim
- **Keyboard and mouse mode:** use the phone as a touchpad and keyboard for your PC, like a simple remote-access tool over Wi-Fi (off until you allow it on the PC)
- Fast, smooth video and sound from your PC
- Game rumble on your phone, and a player light showing which player you are
- Pairing by QR code or a short code

## Get started

You need an Android phone (Android 13 or newer) and a Windows PC on the same Wi-Fi (5 GHz works best).

1. Download from the [latest release](https://github.com/dhuvikamboj/hayate/releases/latest):
   - **`Hayate-Setup-1.0.3.exe`** for your PC. It installs everything it needs, including the controller driver.
   - **`Hayate-v1.0.3.apk`** for your phone.
2. On the PC, open **Hayate host** and press **Start**. It shows a QR code and a pairing code.
3. On the phone, open Hayate and tap **Scan QR code**, or pick your PC and type the code. You only do this once.
4. Start a game on the PC and play.

Updating from an older version: uninstall the old app first (this release uses a new signing key), then run the new installer over the old one.

Windows may warn about the installer because it is not code-signed: click **More info**, then **Run anyway**.

## Using the app

- The **sliders icon** at the top of the pad opens the in-game menu: sound and video, quality, vibration, tilt to aim, and **Edit controls layout**.
- To change a layout, tap a control, drag it, then use the bar at the bottom to resize, hide or reset it.
- The **gear** on the connect screen opens full Settings: quality presets, glitch fixes, controls, rumble strength, and an optional frame-rate readout.

## Keyboard and mouse mode

Besides being a gamepad, the phone can control the PC like a remote desktop.

1. On the PC, tick **Allow keyboard and mouse** in the host window. It is off by default, so a paired phone cannot control your PC unless you say so.
2. On the phone, open the in-game menu (sliders icon) and tap **Keyboard & mouse mode**.
3. Use the screen as a touchpad: drag to move, tap to click, two fingers to right-click or scroll. The bar at the bottom has Left and Right buttons, Shift/Ctrl/Alt/Win, arrows, function keys and the keyboard.

The gamepad icon in the bar takes you back to the controller.

## Good to know

- Android phones only, one phone at a time.
- Linux can host too (experimental, input and video via uinput and ffmpeg; see [docs/TECHNICAL.md](docs/TECHNICAL.md#linux-host-experimental)).
- A Mac can host too, but it types keys and moves the mouse instead of acting as a controller, and has no rumble.
- If the picture glitches on weak Wi-Fi, try the **Weak Wi-Fi** quality preset.
- Keep it on your home network; do not expose it to the internet.
- On a PC with several network adapters, enter the right adapter's IP in the host window, or the phone will connect but show no response time.

## For developers

Building from source, host settings, how the security works, measurements, the wire format and tests are in **[docs/TECHNICAL.md](docs/TECHNICAL.md)**. The engineering log is in [docs/NOTES.md](docs/NOTES.md).

## License

MIT. See [LICENSE](LICENSE).
