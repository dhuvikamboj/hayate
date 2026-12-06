//! Turns pad state into OS input.
//! Windows: a real virtual Xbox 360 pad through the ViGEmBus driver.
//! macOS/Linux: no virtual gamepad without a signed driver, so keyboard + mouse instead.

use crate::Pad;

#[cfg(windows)]
pub use windows_impl::*;
#[cfg(not(windows))]
pub use keyboard_mouse::*;

#[cfg(windows)]
mod windows_impl {
    use super::Pad;
    use std::sync::{atomic::{AtomicU16, AtomicU8, Ordering}, Arc};
    use std::time::{Duration, Instant};
    use vigem_client::{Client, TargetId, XButtons, XGamepad, Xbox360Wired};

    pub const BACKEND: &str = "ViGEm virtual Xbox 360 pad";

    pub struct Injector {
        target: Xbox360Wired<Client>,
        last: Option<Pad>,
        rumble: Arc<AtomicU16>, // (large motor << 8) | small motor, as the game last asked
        led: Arc<AtomicU8>, // player slot 0..3 the system gave the pad, 255 = not known yet
        plugged: bool,
        on_demand: bool, // GR_PAD_ON_DEMAND=1: the pad appears when the phone sends input and goes away when it stops, like a real pad
        last_input: Instant,
    }

    impl Injector {
        pub fn new() -> Result<Self, String> {
            let client = Client::connect().map_err(|e| format!("ViGEmBus not reachable ({e:?}); install the ViGEmBus driver"))?;
            let target = Xbox360Wired::new(client, TargetId::XBOX360_WIRED);
            let on_demand = std::env::var("GR_PAD_ON_DEMAND").is_ok_and(|v| v == "1");
            let mut me = Self { target, last: None, rumble: Arc::new(AtomicU16::new(0)), led: Arc::new(AtomicU8::new(255)), plugged: false, on_demand, last_input: Instant::now() };
            if !on_demand {
                me.plug()?; // default: the pad is there from the start, so games that only look for controllers at launch find it
            }
            Ok(me)
        }

        fn plug(&mut self) -> Result<(), String> {
            self.target.plugin().map_err(|e| format!("{e:?}"))?;
            self.target.wait_ready().map_err(|e| format!("{e:?}"))?;
            self.rumble.store(0, Ordering::Relaxed);
            self.led.store(255, Ordering::Relaxed);
            let (r, led) = (self.rumble.clone(), self.led.clone());
            if let Ok(n) = self.target.request_notification() {
                n.spawn_thread(move |_, d| {
                    r.store((d.large_motor as u16) << 8 | d.small_motor as u16, Ordering::Relaxed);
                    led.store(d.led_number, Ordering::Relaxed);
                });
            }
            self.plugged = true;
            Ok(())
        }

        /// Called about once a second. With GR_PAD_ON_DEMAND=1 the pad is unplugged after 10 s without input.
        pub fn idle(&mut self) {
            if self.on_demand && self.plugged && self.last_input.elapsed() > Duration::from_secs(10) {
                let _ = self.target.unplug();
                self.plugged = false;
                self.last = None;
                self.rumble.store(0, Ordering::Relaxed);
                self.led.store(255, Ordering::Relaxed);
                println!("virtual pad unplugged (phone idle for 10 s)");
            }
        }

        /// What the game currently asks the pad's motors to do: (large << 8) | small.
        pub fn rumble(&self) -> u16 {
            self.rumble.load(Ordering::Relaxed)
        }

        /// Player slot (0..3) of the virtual pad, 255 if not known (always 255 off Windows).
        pub fn led(&self) -> u8 {
            self.led.load(Ordering::Relaxed)
        }

        pub fn apply(&mut self, pad: &Pad, _dt: f32) {
            self.last_input = Instant::now();
            if !self.plugged {
                match self.plug() {
                    Ok(()) => println!("virtual pad plugged in (phone connected)"),
                    Err(e) => return eprintln!("could not plug in the virtual pad: {e}"),
                }
            }
            if self.last == Some(*pad) {
                return; // the driver call is the expensive part; skip it when nothing changed
            }
            let _ = self.target.update(&XGamepad {
                buttons: XButtons { raw: pad.buttons },
                left_trigger: pad.lt,
                right_trigger: pad.rt,
                thumb_lx: pad.lx,
                thumb_ly: pad.ly,
                thumb_rx: pad.rx,
                thumb_ry: pad.ry,
            });
            self.last = Some(*pad);
        }
    }
}

#[cfg(not(windows))]
mod keyboard_mouse {
    use super::Pad;
    use enigo::{Button, Coordinate, Direction, Enigo, Key, Keyboard, Mouse, Settings};

    pub const BACKEND: &str = "keyboard + mouse (needs Accessibility permission on macOS)";

    /// Right stick full deflection, in pixels per second. Tune to taste.
    const MOUSE_SPEED: f32 = 1800.0;
    const STICK_DEADZONE: f32 = 0.12;
    /// Left stick past half-way presses WASD.
    const STICK_KEY_THRESHOLD: i16 = 16384;

    enum Out {
        K(Key),
        M(Button),
    }

    /// Bits 0..16 are XInput buttons; 16.. are virtual bits derived from sticks/triggers.
    fn mapping() -> [(u32, Out); 20] {
        use Out::*;
        [
            (0x0001, K(Key::UpArrow)),
            (0x0002, K(Key::DownArrow)),
            (0x0004, K(Key::LeftArrow)),
            (0x0008, K(Key::RightArrow)),
            (0x0010, K(Key::Escape)),      // Start
            (0x0020, K(Key::Tab)),         // Back
            (0x0040, K(Key::Shift)),       // L3
            (0x0080, K(Key::Unicode('v'))), // R3
            (0x0100, K(Key::Unicode('q'))), // LB
            (0x0200, K(Key::Unicode('e'))), // RB
            (0x1000, K(Key::Space)),       // A
            (0x2000, K(Key::Unicode('c'))), // B
            (0x4000, K(Key::Unicode('r'))), // X
            (0x8000, K(Key::Unicode('f'))), // Y
            (1 << 16, K(Key::Unicode('w'))),
            (1 << 17, K(Key::Unicode('s'))),
            (1 << 18, K(Key::Unicode('a'))),
            (1 << 19, K(Key::Unicode('d'))),
            (1 << 20, M(Button::Right)), // LT = aim
            (1 << 21, M(Button::Left)),  // RT = fire
        ]
    }

    fn held(p: &Pad) -> u32 {
        let t = STICK_KEY_THRESHOLD;
        let mut m = p.buttons as u32;
        if p.ly > t { m |= 1 << 16 }
        if p.ly < -t { m |= 1 << 17 }
        if p.lx < -t { m |= 1 << 18 }
        if p.lx > t { m |= 1 << 19 }
        if p.lt > 127 { m |= 1 << 20 }
        if p.rt > 127 { m |= 1 << 21 }
        m
    }

    fn axis(v: i16) -> f32 {
        let f = v as f32 / 32767.0;
        if f.abs() < STICK_DEADZONE { 0.0 } else { f }
    }

    pub struct Injector {
        enigo: Enigo,
        held: u32,
        mouse_rem: (f32, f32), // sub-pixel remainder so slow aim still moves
    }

    impl Injector {
        pub fn new() -> Result<Self, String> {
            let enigo = Enigo::new(&Settings::default()).map_err(|e| format!("{e:?}"))?;
            Ok(Self { enigo, held: 0, mouse_rem: (0.0, 0.0) })
        }

        pub fn rumble(&self) -> u16 {
            0
        }

        pub fn led(&self) -> u8 {
            255
        }

        pub fn idle(&mut self) {}

        pub fn apply(&mut self, pad: &Pad, dt: f32) {
            let now = held(pad);
            let changed = now ^ self.held;
            if changed != 0 {
                for (bit, out) in mapping() {
                    if changed & bit == 0 {
                        continue;
                    }
                    let dir = if now & bit != 0 { Direction::Press } else { Direction::Release };
                    let _ = match out {
                        Out::K(k) => self.enigo.key(k, dir),
                        Out::M(b) => self.enigo.button(b, dir),
                    };
                }
                self.held = now;
            }

            let fx = self.mouse_rem.0 + axis(pad.rx) * MOUSE_SPEED * dt;
            let fy = self.mouse_rem.1 - axis(pad.ry) * MOUSE_SPEED * dt; // stick up = screen up
            let (dx, dy) = (fx.trunc(), fy.trunc());
            self.mouse_rem = (fx - dx, fy - dy);
            if dx != 0.0 || dy != 0.0 {
                let _ = self.enigo.move_mouse(dx as i32, dy as i32, Coordinate::Rel);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn sticks_and_triggers_become_keys() {
            let p = Pad { buttons: 0x1000, ly: 30000, lx: -30000, rt: 200, ..Pad::default() };
            assert_eq!(held(&p), 0x1000 | 1 << 16 | 1 << 18 | 1 << 21);
            assert_eq!(held(&Pad { ly: 1000, ..Pad::default() }), 0);
            assert_eq!(axis(1000), 0.0);
        }
    }
}
