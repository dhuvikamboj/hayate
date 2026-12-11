//! Remote keyboard and mouse (wire type 21), so the phone can also drive the PC like a remote-access tool.
//! Off unless the host sets GR_REMOTE=1: a paired phone must not get the desktop by default.
//!
//! Phone -> host, sealed, `[21, 1, kind, ...]` (little-endian):
//!   0 MOVE    i16 dx, i16 dy, u8 mask   pixels; mask = held buttons (bit0 left, bit1 right, bit2 middle), full state every time
//!   1 SCROLL  i8 dx, i8 dy              notches, +dy = scroll down
//!   2 KEY     u8 key, u8 mods           one tap (1 enter, 2 backspace, 3 tab, 4 esc, 5-8 arrows, 9 del, 10-13 home/end/pgup/pgdn, 14 space, 20-31 F1-F12, 40-65 a-z, 66-75 0-9); mods bit0 shift, bit1 ctrl, bit2 alt, bit3 win
//!   3 TEXT    utf8 (<= 64 bytes)        typed as text
//!   254 QUERY                           the phone asks whether remote input is allowed
//! Host -> phone: `[21, 1, 255, on]`, in answer to QUERY or to any command that was refused.

pub const TYPE_REMOTE: u8 = 21;
const MAX_TEXT: usize = 64;

#[derive(Debug, PartialEq)]
pub enum Cmd {
    Move { dx: i16, dy: i16, mask: u8 },
    Scroll { dx: i8, dy: i8 },
    Key { key: u8, mods: u8 },
    Text(String),
    Query,
}

pub fn parse(b: &[u8]) -> Option<Cmd> {
    if b.len() < 3 || b[0] != TYPE_REMOTE || b[1] != 1 {
        return None;
    }
    let p = &b[3..];
    match (b[2], p.len()) {
        (0, 5) => Some(Cmd::Move { dx: i16::from_le_bytes([p[0], p[1]]), dy: i16::from_le_bytes([p[2], p[3]]), mask: p[4] & 7 }),
        (1, 2) => Some(Cmd::Scroll { dx: p[0] as i8, dy: p[1] as i8 }),
        (2, 2) => Some(Cmd::Key { key: p[0], mods: p[1] & 15 }),
        (3, n) if n > 0 && n <= MAX_TEXT => std::str::from_utf8(p).ok().map(|s| Cmd::Text(s.to_string())),
        (254, 0) => Some(Cmd::Query),
        _ => None,
    }
}

pub fn allowed() -> bool {
    std::env::var("GR_REMOTE").is_ok_and(|v| v == "1")
}

#[cfg(not(target_os = "linux"))]
pub use enigo_impl::Remote;
#[cfg(target_os = "linux")]
pub use uinput_impl::Remote;

#[cfg(not(target_os = "linux"))]
mod enigo_impl {
    use super::Cmd;
    use enigo::{Axis, Button, Coordinate, Direction, Enigo, Key, Keyboard, Mouse, Settings};
    use std::time::Instant;

    fn key_of(code: u8) -> Option<Key> {
        Some(match code {
            1 => Key::Return,
            2 => Key::Backspace,
            3 => Key::Tab,
            4 => Key::Escape,
            5 => Key::LeftArrow,
            6 => Key::UpArrow,
            7 => Key::RightArrow,
            8 => Key::DownArrow,
            9 => Key::Delete,
            10 => Key::Home,
            11 => Key::End,
            12 => Key::PageUp,
            13 => Key::PageDown,
            14 => Key::Space,
            20 => Key::F1, 21 => Key::F2, 22 => Key::F3, 23 => Key::F4, 24 => Key::F5, 25 => Key::F6,
            26 => Key::F7, 27 => Key::F8, 28 => Key::F9, 29 => Key::F10, 30 => Key::F11, 31 => Key::F12,
            40..=65 => Key::Unicode((b'a' + (code - 40)) as char), // letters, for shortcuts like Ctrl+C
            66..=75 => Key::Unicode((b'0' + (code - 66)) as char),
            _ => return None,
        })
    }

    const MODS: [(u8, Key); 4] = [(1, Key::Shift), (2, Key::Control), (4, Key::Alt), (8, Key::Meta)];
    const BUTTONS: [(u8, Button); 3] = [(1, Button::Left), (2, Button::Right), (4, Button::Middle)];

    pub struct Remote {
        enigo: Enigo,
        held: u8,
        last: Instant,
    }

    impl Remote {
        pub fn new() -> Result<Self, String> {
            Ok(Self { enigo: Enigo::new(&Settings::default()).map_err(|e| format!("{e:?}"))?, held: 0, last: Instant::now() })
        }

        pub fn apply(&mut self, c: Cmd) {
            self.last = Instant::now();
            match c {
                Cmd::Move { dx, dy, mask } => {
                    if dx != 0 || dy != 0 {
                        let _ = self.enigo.move_mouse(dx as i32, dy as i32, Coordinate::Rel);
                    }
                    self.set_buttons(mask);
                }
                Cmd::Scroll { dx, dy } => {
                    if dy != 0 { let _ = self.enigo.scroll(dy as i32, Axis::Vertical); }
                    if dx != 0 { let _ = self.enigo.scroll(dx as i32, Axis::Horizontal); }
                }
                Cmd::Key { key, mods } => {
                    let Some(k) = key_of(key) else { return };
                    for (bit, m) in MODS { if mods & bit != 0 { let _ = self.enigo.key(m, Direction::Press); } }
                    let _ = self.enigo.key(k, Direction::Click);
                    for (bit, m) in MODS { if mods & bit != 0 { let _ = self.enigo.key(m, Direction::Release); } }
                }
                Cmd::Text(s) => { let _ = self.enigo.text(&s); }
                Cmd::Query => {}
            }
        }

        fn set_buttons(&mut self, mask: u8) {
            let changed = mask ^ self.held;
            for (bit, b) in BUTTONS {
                if changed & bit != 0 {
                    let _ = self.enigo.button(b, if mask & bit != 0 { Direction::Press } else { Direction::Release });
                }
            }
            self.held = mask;
        }

        /// Once a second: if the phone went quiet with a button down (lost packet, app killed), let go of it.
        pub fn idle(&mut self) {
            if self.held != 0 && self.last.elapsed().as_millis() > 1500 {
                self.set_buttons(0);
            }
        }
    }
}

/// Linux: two uinput devices (a mouse and a keyboard), which work the same under X11 and Wayland. Text is typed with a
/// US layout; characters outside ASCII are skipped.
#[cfg(target_os = "linux")]
mod uinput_impl {
    use super::Cmd;
    use evdev::{uinput::VirtualDevice, AttributeSet, InputEvent, KeyCode, KeyEvent, RelativeAxisCode, RelativeAxisEvent};
    use std::time::Instant;

    const MODS: [(u8, KeyCode); 4] = [(1, KeyCode::KEY_LEFTSHIFT), (2, KeyCode::KEY_LEFTCTRL), (4, KeyCode::KEY_LEFTALT), (8, KeyCode::KEY_LEFTMETA)];
    const BUTTONS: [(u8, KeyCode); 3] = [(1, KeyCode::BTN_LEFT), (2, KeyCode::BTN_RIGHT), (4, KeyCode::BTN_MIDDLE)];
    const LETTERS: [KeyCode; 26] = [
        KeyCode::KEY_A, KeyCode::KEY_B, KeyCode::KEY_C, KeyCode::KEY_D, KeyCode::KEY_E, KeyCode::KEY_F, KeyCode::KEY_G,
        KeyCode::KEY_H, KeyCode::KEY_I, KeyCode::KEY_J, KeyCode::KEY_K, KeyCode::KEY_L, KeyCode::KEY_M, KeyCode::KEY_N,
        KeyCode::KEY_O, KeyCode::KEY_P, KeyCode::KEY_Q, KeyCode::KEY_R, KeyCode::KEY_S, KeyCode::KEY_T, KeyCode::KEY_U,
        KeyCode::KEY_V, KeyCode::KEY_W, KeyCode::KEY_X, KeyCode::KEY_Y, KeyCode::KEY_Z,
    ];
    const DIGITS: [KeyCode; 10] = [
        KeyCode::KEY_0, KeyCode::KEY_1, KeyCode::KEY_2, KeyCode::KEY_3, KeyCode::KEY_4, KeyCode::KEY_5, KeyCode::KEY_6,
        KeyCode::KEY_7, KeyCode::KEY_8, KeyCode::KEY_9,
    ];
    /// US layout punctuation: (unshifted, shifted, key).
    const PUNCT: [(char, char, KeyCode); 11] = [
        ('`', '~', KeyCode::KEY_GRAVE), ('-', '_', KeyCode::KEY_MINUS), ('=', '+', KeyCode::KEY_EQUAL),
        ('[', '{', KeyCode::KEY_LEFTBRACE), (']', '}', KeyCode::KEY_RIGHTBRACE), ('\\', '|', KeyCode::KEY_BACKSLASH),
        (';', ':', KeyCode::KEY_SEMICOLON), ('\'', '"', KeyCode::KEY_APOSTROPHE), (',', '<', KeyCode::KEY_COMMA),
        ('.', '>', KeyCode::KEY_DOT), ('/', '?', KeyCode::KEY_SLASH),
    ];
    const SHIFTED_DIGITS: &str = ")!@#$%^&*(";

    fn key_of(code: u8) -> Option<KeyCode> {
        Some(match code {
            1 => KeyCode::KEY_ENTER,
            2 => KeyCode::KEY_BACKSPACE,
            3 => KeyCode::KEY_TAB,
            4 => KeyCode::KEY_ESC,
            5 => KeyCode::KEY_LEFT,
            6 => KeyCode::KEY_UP,
            7 => KeyCode::KEY_RIGHT,
            8 => KeyCode::KEY_DOWN,
            9 => KeyCode::KEY_DELETE,
            10 => KeyCode::KEY_HOME,
            11 => KeyCode::KEY_END,
            12 => KeyCode::KEY_PAGEUP,
            13 => KeyCode::KEY_PAGEDOWN,
            14 => KeyCode::KEY_SPACE,
            20..=29 => KeyCode(KeyCode::KEY_F1.0 + (code - 20) as u16), // F1-F10 are consecutive
            30 => KeyCode::KEY_F11,
            31 => KeyCode::KEY_F12,
            40..=65 => LETTERS[(code - 40) as usize],
            66..=75 => DIGITS[(code - 66) as usize],
            _ => return None,
        })
    }

    /// (key, needs shift) for one character.
    fn char_key(c: char) -> Option<(KeyCode, bool)> {
        match c {
            'a'..='z' => Some((LETTERS[c as usize - 'a' as usize], false)),
            'A'..='Z' => Some((LETTERS[c as usize - 'A' as usize], true)),
            '0'..='9' => Some((DIGITS[c as usize - '0' as usize], false)),
            ' ' => Some((KeyCode::KEY_SPACE, false)),
            '\n' => Some((KeyCode::KEY_ENTER, false)),
            '\t' => Some((KeyCode::KEY_TAB, false)),
            _ => {
                if let Some(i) = SHIFTED_DIGITS.find(c) { return Some((DIGITS[i], true)) }
                PUNCT.iter().find_map(|&(u, s, k)| if c == u { Some((k, false)) } else if c == s { Some((k, true)) } else { None })
            }
        }
    }

    pub struct Remote {
        mouse: VirtualDevice,
        kbd: VirtualDevice,
        held: u8,
        last: Instant,
    }

    impl Remote {
        pub fn new() -> Result<Self, String> {
            let build = || -> std::io::Result<Self> {
                let mut mk = AttributeSet::<KeyCode>::new();
                for (_, k) in BUTTONS { mk.insert(k) }
                let rel = AttributeSet::from_iter([RelativeAxisCode::REL_X, RelativeAxisCode::REL_Y, RelativeAxisCode::REL_WHEEL, RelativeAxisCode::REL_HWHEEL]);
                let mouse = VirtualDevice::builder()?.name("Hayate remote mouse").with_keys(&mk)?.with_relative_axes(&rel)?.build()?;
                let mut kk = AttributeSet::<KeyCode>::new();
                for c in 0..=255 { if let Some(k) = key_of(c) { kk.insert(k) } }
                for (_, k) in MODS { kk.insert(k) }
                for (_, _, k) in PUNCT { kk.insert(k) }
                kk.insert(KeyCode::KEY_SPACE);
                let kbd = VirtualDevice::builder()?.name("Hayate remote keyboard").with_keys(&kk)?.build()?;
                Ok(Self { mouse, kbd, held: 0, last: Instant::now() })
            };
            build().map_err(|e| format!("{e} (is /dev/uinput writable? see docs/TECHNICAL.md)"))
        }

        pub fn apply(&mut self, c: Cmd) {
            self.last = Instant::now();
            match c {
                Cmd::Move { dx, dy, mask } => {
                    let mut ev: Vec<InputEvent> = Vec::new();
                    if dx != 0 { ev.push(*RelativeAxisEvent::new(RelativeAxisCode::REL_X, dx as i32)) }
                    if dy != 0 { ev.push(*RelativeAxisEvent::new(RelativeAxisCode::REL_Y, dy as i32)) }
                    for (bit, k) in BUTTONS {
                        if (mask ^ self.held) & bit != 0 { ev.push(*KeyEvent::new(k, (mask & bit != 0) as i32)) }
                    }
                    self.held = mask;
                    if !ev.is_empty() { let _ = self.mouse.emit(&ev); }
                }
                Cmd::Scroll { dx, dy } => {
                    let mut ev: Vec<InputEvent> = Vec::new();
                    if dy != 0 { ev.push(*RelativeAxisEvent::new(RelativeAxisCode::REL_WHEEL, -(dy as i32))) } // +dy = scroll down = wheel back
                    if dx != 0 { ev.push(*RelativeAxisEvent::new(RelativeAxisCode::REL_HWHEEL, dx as i32)) }
                    if !ev.is_empty() { let _ = self.mouse.emit(&ev); }
                }
                Cmd::Key { key, mods } => {
                    if let Some(k) = key_of(key) { self.tap(k, mods) }
                }
                Cmd::Text(s) => {
                    for ch in s.chars() {
                        if let Some((k, shift)) = char_key(ch) { self.tap(k, shift as u8) }
                    }
                }
                Cmd::Query => {}
            }
        }

        /// Hold the modifiers, press and release the key, let the modifiers go.
        fn tap(&mut self, k: KeyCode, mods: u8) {
            let mut ev: Vec<InputEvent> = MODS.iter().filter(|(b, _)| mods & b != 0).map(|&(_, m)| *KeyEvent::new(m, 1)).collect();
            ev.push(*KeyEvent::new(k, 1));
            ev.push(*KeyEvent::new(k, 0));
            ev.extend(MODS.iter().rev().filter(|(b, _)| mods & b != 0).map(|&(_, m)| *KeyEvent::new(m, 0)));
            let _ = self.kbd.emit(&ev);
        }

        /// Once a second: a button left down because the phone went quiet is let go.
        pub fn idle(&mut self) {
            if self.held != 0 && self.last.elapsed().as_millis() > 1500 {
                let ev: Vec<InputEvent> = BUTTONS.iter().filter(|(b, _)| self.held & b != 0).map(|&(_, k)| *KeyEvent::new(k, 0)).collect();
                let _ = self.mouse.emit(&ev);
                self.held = 0;
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn typing_table() {
            assert_eq!(char_key('a'), Some((KeyCode::KEY_A, false)));
            assert_eq!(char_key('Q'), Some((KeyCode::KEY_Q, true)));
            assert_eq!(char_key('@'), Some((KeyCode::KEY_2, true)));
            assert_eq!(char_key('?'), Some((KeyCode::KEY_SLASH, true)));
            assert_eq!(char_key('\\'), Some((KeyCode::KEY_BACKSLASH, false)));
            assert_eq!(char_key('é'), None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_each_kind() {
        assert_eq!(parse(&[21, 1, 0, 0xfe, 0xff, 5, 0, 1]), Some(Cmd::Move { dx: -2, dy: 5, mask: 1 }));
        assert_eq!(parse(&[21, 1, 1, 0, 0xff]), Some(Cmd::Scroll { dx: 0, dy: -1 }));
        assert_eq!(parse(&[21, 1, 2, 1, 2]), Some(Cmd::Key { key: 1, mods: 2 }));
        assert_eq!(parse(&[21, 1, 3, b'h', b'i']), Some(Cmd::Text("hi".into())));
        assert_eq!(parse(&[21, 1, 254]), Some(Cmd::Query));
    }

    #[test]
    fn rejects_bad_packets() {
        assert_eq!(parse(&[21, 1, 0, 1, 2]), None); // short move
        assert_eq!(parse(&[21, 2, 254]), None); // version
        assert_eq!(parse(&[21, 1, 3]), None); // empty text
        assert_eq!(parse(&[21, 1, 3, 0xff, 0xfe]), None); // not utf-8
        assert_eq!(parse(&[21, 1, 3].iter().chain(&[b'a'; 65]).copied().collect::<Vec<_>>()), None); // too long
        assert_eq!(parse(&[21, 1, 9]), None);
    }
}
