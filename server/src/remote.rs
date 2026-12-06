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

use enigo::{Axis, Button, Coordinate, Direction, Enigo, Key, Keyboard, Mouse, Settings};
use std::time::Instant;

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
