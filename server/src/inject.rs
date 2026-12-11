//! Turns pad state into OS input.
//! Windows: a real virtual Xbox 360 pad through the ViGEmBus driver.
//! Linux: a virtual Xbox 360 pad through uinput (/dev/uinput), with rumble.
//! macOS: no virtual gamepad without a signed driver, so keyboard + mouse instead.

use crate::Pad;

#[cfg(windows)]
pub use windows_impl::*;
#[cfg(target_os = "linux")]
pub use linux_impl::*;
#[cfg(not(any(windows, target_os = "linux")))]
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

#[cfg(not(any(windows, target_os = "linux")))]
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

/// Linux: an Xbox 360 pad (the id SDL, Steam and Proton already know) made with uinput. Needs write access to /dev/uinput
/// (see docs/TECHNICAL.md, "Linux host"). Rumble comes back through the device's force-feedback queue.
#[cfg(target_os = "linux")]
mod linux_impl {
    use super::Pad;
    use evdev::{
        uinput::VirtualDevice, AbsInfo, AbsoluteAxisCode, AttributeSet, BusType, EventSummary, FFEffectCode, FFEffectKind,
        FFStatusCode, InputEvent, InputId, KeyCode, UInputCode, UinputAbsSetup,
    };
    use std::collections::HashMap;
    use std::os::fd::AsRawFd;
    use std::sync::{atomic::{AtomicU16, Ordering}, Arc, Mutex};
    use std::time::{Duration, Instant};

    pub const BACKEND: &str = "uinput virtual Xbox 360 pad";

    /// XInput bit -> evdev button (the layout the xpad driver uses).
    const BUTTONS: [(u16, KeyCode); 11] = [
        (0x1000, KeyCode::BTN_SOUTH), // A
        (0x2000, KeyCode::BTN_EAST),  // B
        (0x4000, KeyCode::BTN_NORTH), // X
        (0x8000, KeyCode::BTN_WEST),  // Y
        (0x0100, KeyCode::BTN_TL),
        (0x0200, KeyCode::BTN_TR),
        (0x0020, KeyCode::BTN_SELECT),
        (0x0010, KeyCode::BTN_START),
        (0x0400, KeyCode::BTN_MODE),
        (0x0040, KeyCode::BTN_THUMBL),
        (0x0080, KeyCode::BTN_THUMBR),
    ];

    pub struct Injector {
        dev: Arc<Mutex<VirtualDevice>>,
        last: Option<Pad>,
        rumble: Arc<AtomicU16>, // (large motor << 8) | small motor
    }

    impl Injector {
        pub fn new() -> Result<Self, String> {
            let mut keys = AttributeSet::<KeyCode>::new();
            for (_, k) in BUTTONS { keys.insert(k) }
            let stick = |a| UinputAbsSetup::new(a, AbsInfo::new(0, -32768, 32767, 16, 128, 0));
            let trig = |a| UinputAbsSetup::new(a, AbsInfo::new(0, 0, 255, 0, 0, 0));
            let hat = |a| UinputAbsSetup::new(a, AbsInfo::new(0, -1, 1, 0, 0, 0));
            let dev = (|| {
                VirtualDevice::builder()?
                    .name("Microsoft X-Box 360 pad")
                    .input_id(InputId::new(BusType::BUS_USB, 0x045e, 0x028e, 0x0114))
                    .with_keys(&keys)?
                    .with_absolute_axis(&stick(AbsoluteAxisCode::ABS_X))?
                    .with_absolute_axis(&stick(AbsoluteAxisCode::ABS_Y))?
                    .with_absolute_axis(&stick(AbsoluteAxisCode::ABS_RX))?
                    .with_absolute_axis(&stick(AbsoluteAxisCode::ABS_RY))?
                    .with_absolute_axis(&trig(AbsoluteAxisCode::ABS_Z))?
                    .with_absolute_axis(&trig(AbsoluteAxisCode::ABS_RZ))?
                    .with_absolute_axis(&hat(AbsoluteAxisCode::ABS_HAT0X))?
                    .with_absolute_axis(&hat(AbsoluteAxisCode::ABS_HAT0Y))?
                    .with_ff(&AttributeSet::from_iter([FFEffectCode::FF_RUMBLE]))?
                    .with_ff_effects_max(16)
                    .build()
            })()
            .map_err(|e| format!("cannot create the virtual pad: {e} (is /dev/uinput writable? see docs/TECHNICAL.md)"))?;
            let dev = Arc::new(Mutex::new(dev));
            let rumble = Arc::new(AtomicU16::new(0));
            let (d, r) = (dev.clone(), rumble.clone());
            std::thread::spawn(move || rumble_loop(d, r));
            Ok(Self { dev, last: None, rumble })
        }

        pub fn rumble(&self) -> u16 {
            self.rumble.load(Ordering::Relaxed)
        }

        /// The kernel does not tell a uinput pad its player number.
        pub fn led(&self) -> u8 {
            255
        }

        pub fn idle(&mut self) {}

        pub fn apply(&mut self, pad: &Pad, _dt: f32) {
            if self.last == Some(*pad) {
                return;
            }
            let old = self.last.unwrap_or_default();
            let first = self.last.is_none();
            let mut ev: Vec<InputEvent> = Vec::new();
            for (bit, k) in BUTTONS {
                if first || (pad.buttons ^ old.buttons) & bit != 0 {
                    ev.push(*evdev::KeyEvent::new(k, (pad.buttons & bit != 0) as i32));
                }
            }
            let mut axis = |a: AbsoluteAxisCode, v: i32, o: i32| if first || v != o { ev.push(*evdev::AbsoluteAxisEvent::new(a, v)) };
            let y = |v: i16| (-(v as i32)).clamp(-32768, 32767); // evdev: stick up is negative
            axis(AbsoluteAxisCode::ABS_X, pad.lx as i32, old.lx as i32);
            axis(AbsoluteAxisCode::ABS_Y, y(pad.ly), y(old.ly));
            axis(AbsoluteAxisCode::ABS_RX, pad.rx as i32, old.rx as i32);
            axis(AbsoluteAxisCode::ABS_RY, y(pad.ry), y(old.ry));
            axis(AbsoluteAxisCode::ABS_Z, pad.lt as i32, old.lt as i32);
            axis(AbsoluteAxisCode::ABS_RZ, pad.rt as i32, old.rt as i32);
            let hx = |b: u16| (b & 8 != 0) as i32 - (b & 4 != 0) as i32; // right - left
            let hy = |b: u16| (b & 2 != 0) as i32 - (b & 1 != 0) as i32; // down - up
            axis(AbsoluteAxisCode::ABS_HAT0X, hx(pad.buttons), hx(old.buttons));
            axis(AbsoluteAxisCode::ABS_HAT0Y, hy(pad.buttons), hy(old.buttons));
            if !ev.is_empty() {
                let _ = self.dev.lock().unwrap().emit(&ev);
            }
            self.last = Some(*pad);
        }
    }

    /// Games upload rumble effects and then play or stop them by id; keep the strongest one playing as the two motor levels.
    fn rumble_loop(dev: Arc<Mutex<VirtualDevice>>, out: Arc<AtomicU16>) {
        const STOPPED: i32 = FFStatusCode::FF_STATUS_STOPPED.0 as i32;
        let fd = dev.lock().unwrap().as_raw_fd();
        let mut effects: HashMap<i16, (u16, u16, u16)> = HashMap::new(); // id -> (strong, weak, length ms; 0 = until stopped)
        let mut playing: HashMap<i16, Option<Instant>> = HashMap::new(); // id -> when it ends
        let mut next_id = 0i16;
        loop {
            let mut p = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
            let ready = unsafe { libc::poll(&mut p, 1, 20) } > 0;
            if ready {
                let mut d = dev.lock().unwrap();
                let events: Vec<InputEvent> = match d.fetch_events() { Ok(e) => e.collect(), Err(_) => continue };
                for e in events {
                    match e.destructure() {
                        EventSummary::UInput(ev, UInputCode::UI_FF_UPLOAD, ..) => {
                            let Ok(mut up) = d.process_ff_upload(ev) else { continue };
                            let id = if effects.contains_key(&(up.effect_id())) { up.effect_id() } else { next_id += 1; next_id };
                            if let FFEffectKind::Rumble { strong_magnitude, weak_magnitude } = up.effect().kind {
                                effects.insert(id, (strong_magnitude, weak_magnitude, up.effect().replay.length));
                                up.set_effect_id(id);
                                up.set_retval(0);
                            } else {
                                up.set_retval(-1);
                            }
                        }
                        EventSummary::UInput(ev, UInputCode::UI_FF_ERASE, ..) => {
                            if let Ok(er) = d.process_ff_erase(ev) {
                                effects.remove(&(er.effect_id() as i16));
                                playing.remove(&(er.effect_id() as i16));
                            }
                        }
                        EventSummary::ForceFeedback(.., code, value) => {
                            let id = code.0 as i16;
                            if value == STOPPED || value == 0 {
                                playing.remove(&id);
                            } else if let Some(&(_, _, len)) = effects.get(&id) {
                                playing.insert(id, (len > 0).then(|| Instant::now() + Duration::from_millis(len as u64)));
                            }
                        }
                        _ => {}
                    }
                }
            }
            let now = Instant::now();
            playing.retain(|_, end| end.is_none_or(|t| t > now));
            let (mut big, mut small) = (0u16, 0u16);
            for id in playing.keys() {
                if let Some(&(s, w, _)) = effects.get(id) {
                    big = big.max(s >> 8);
                    small = small.max(w >> 8);
                }
            }
            out.store((big << 8) | small, Ordering::Relaxed);
        }
    }
}
