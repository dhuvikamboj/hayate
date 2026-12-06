//! GPUI front end for the host: spawns the `server` binary, parses its one-line-per-second stats from stdout and
//! shows them live. Start/Stop restart the child. Port and adapter come from the same args/env the server reads
//! (`server-ui [port]`, `GR_BIND`, ...), which the child inherits. The settings below the header (width, fps, bitrate,
//! authentication, loss recovery, adaptive bitrate, pointer) are saved in `gameremote-host.conf` next to the exe and
//! turned into the server's arguments and GR_* variables on Start.
use gpui::{FocusHandle, KeyDownEvent, App, Application, Bounds, Context, Window, WindowBounds, WindowOptions, div, prelude::*, px, rgb, size};
use std::io::{BufRead, BufReader};
use qrcode::{Color as QrColor, QrCode};
use std::net::UdpSocket;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Default)]
struct Shared {
    input: String,  // "pkts/s ..." line
    video: String,  // "video ..." line
    auth: String,   // "auth: PIN 123456 ..." line, printed once at start
    log: Vec<String>,
    running: bool,
}

struct Ui {
    shared: Arc<Mutex<Shared>>,
    child: Option<Child>,
    f: [String; 5], // text fields: port, adapter IP, width, fps, Mbps (blank = server default)
    flags: [bool; 5], // authentication, fast loss recovery, adaptive bitrate, pointer, remote keyboard and mouse (off by default)
    focus: Vec<FocusHandle>,
    show_settings: bool,
    show_log: bool,
    show_qr: bool, // on by default: the QR is the easiest way to pair
    qr_cache: (String, String), // (inputs, payload): rebuilt only when the code, port or adapter changes; payload "" = address unknown
}

// Saved under these names; the labels shown are in `LABELS`.
const FIELDS: [&str; 5] = ["Port", "Adapter IP", "Width", "FPS", "Mbps"];
const LABELS: [&str; 5] = ["Port", "Network address", "Picture width", "Frames per second", "Max quality (Mbps)"];
const TOGGLES: [(&str, &str); 5] = [
    ("Require pairing code", "Keeps other people on your Wi-Fi out"),
    ("Fast recovery from lost data", "Smoother picture after a Wi-Fi hiccup"),
    ("Adjust quality automatically", "Lowers quality when the Wi-Fi is busy"),
    ("Show mouse pointer", "Draw the mouse pointer in the stream"),
    ("Allow keyboard and mouse", "Lets a paired phone type and move the mouse on this PC (remote control). Off = gamepad only"),
];

fn conf_path() -> std::path::PathBuf {
    std::env::current_exe().unwrap().with_file_name("gameremote-host.conf")
}

impl Ui {
    fn load(&mut self) {
        let Ok(text) = std::fs::read_to_string(conf_path()) else { return };
        for l in text.lines() {
            let Some((k, v)) = l.split_once('=') else { continue };
            if let Some(i) = FIELDS.iter().position(|f| f.eq_ignore_ascii_case(k)) {
                if self.f[i].is_empty() { self.f[i] = v.to_string() }
            } else if let Some(i) = k.strip_prefix("flag").and_then(|n| n.parse::<usize>().ok()).filter(|i| *i < 5) {
                self.flags[i] = v != "0";
            }
        }
    }

    fn qr_payload(&mut self, auth: &str) -> String {
        let key = format!("{auth}|{}|{}", self.f[0], self.f[1]);
        if self.qr_cache.0 != key {
            let port = if self.f[0].is_empty() { "7777".to_string() } else { self.f[0].clone() };
            let payload = match lan_ip(&self.f[1]) {
                Some(ip) => format!("gameremote://pair?h={ip}:{port}&c={}", if auth.contains("OFF") { String::new() } else { code_summary(auth) }),
                None => String::new(),
            };
            self.qr_cache = (key, payload);
        }
        self.qr_cache.1.clone()
    }

    fn preset(&mut self, w: &str, fps: &str, mbps: &str) {
        self.f[2] = w.into();
        self.f[3] = fps.into();
        self.f[4] = mbps.into();
        self.save();
    }

    fn save(&self) {
        let mut t = String::new();
        for (n, v) in FIELDS.iter().zip(&self.f) { t += &format!("{n}={v}\n") }
        for (i, v) in self.flags.iter().enumerate() { t += &format!("flag{i}={}\n", *v as u8) }
        let _ = std::fs::write(conf_path(), t);
    }
}

fn server_path() -> std::path::PathBuf {
    // next to this exe if shipped together, else the dev build
    let exe = std::env::current_exe().unwrap();
    let name = if cfg!(windows) { "server.exe" } else { "server" };
    let beside = exe.with_file_name(name);
    if beside.exists() { beside } else { format!("{}/../server/target/release/{name}", env!("CARGO_MANIFEST_DIR")).into() }
}

impl Ui {
    fn start(&mut self) {
        if self.child.is_some() { return; }
        // `server <port> [maxWidth fps Mbps]`: the stream arguments need the port in front of them.
        let [port, bind, w, fps, mbps] = &self.f;
        let mut args: Vec<String> = Vec::new();
        if !(w.is_empty() && fps.is_empty() && mbps.is_empty()) {
            let d = |v: &String, def: &str| if v.is_empty() { def.to_string() } else { v.clone() };
            args = vec![d(port, "7777"), d(w, "1280"), d(fps, "60"), d(mbps, "20")];
        } else if !port.is_empty() {
            args.push(port.clone());
        }
        let mut cmd = Command::new(server_path());
        cmd.args(args).env("GR_BIND", if bind.is_empty() { "0.0.0.0" } else { bind.as_str() });
        let [auth, ltr, abr, pointer, remote] = self.flags;
        if !auth { cmd.env("GR_CODE", "off"); }
        if !ltr { cmd.env("GR_NO_LTR", "1").env("GR_WIN_LTR", "0"); }
        if !abr { cmd.env("GR_NO_ABR", "1"); }
        if !pointer { cmd.env("GR_NO_POINTER", "1"); }
        if remote { cmd.env("GR_REMOTE", "1"); }
        let mut c = match cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() {
            Ok(c) => c,
            Err(e) => { self.shared.lock().unwrap().log.push(format!("cannot start server: {e}")); return; }
        };
        self.shared.lock().unwrap().running = true;
        let out = c.stdout.take().unwrap();
        let err = c.stderr.take().unwrap();
        for r in [Box::new(out) as Box<dyn std::io::Read + Send>, Box::new(err)] {
            let sh = self.shared.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(r).lines().map_while(Result::ok) {
                    let mut s = sh.lock().unwrap();
                    if line.starts_with("auth: pairing code") || line.starts_with("auth: OFF") { s.auth = line.clone() } else if line.starts_with("pkts/s") { s.input = line.clone() } else if line.starts_with("video") { s.video = line.clone() }
                    s.log.push(line);
                    let n = s.log.len();
                    if n > 200 { s.log.drain(..n - 200); }
                }
            });
        }
        self.child = Some(c);
    }

    fn stop(&mut self) {
        if let Some(mut c) = self.child.take() { let _ = c.kill(); let _ = c.wait(); }
        let mut s = self.shared.lock().unwrap();
        s.running = false;
        s.input.clear();
        s.auth.clear();
        s.video.clear();
    }
}

/// Click to focus, then type; backspace deletes. Edits apply on the next Start.
fn field(label: &'static str, text: &str, which: usize, h: &FocusHandle, win: &Window, cx: &mut Context<Ui>) -> impl IntoElement {
    let focused = h.is_focused(win);
    let h2 = h.clone();
    div().flex().items_center().gap_2()
        .child(div().text_sm().text_color(rgb(0x8a93a6)).child(LABELS[which]))
        .child(div().id(label).track_focus(h).w(px(170.)).px_2().py_1().rounded_md().bg(rgb(0x0b0d12)).border_1()
            .border_color(rgb(if focused { 0x2d7ff9 } else { 0x2a3040 })).text_sm().child(format!("{text}{}", if focused { "|" } else { "" }))
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(move |_, _, w, _| w.focus(&h2)))
            .on_key_down(cx.listener(move |this: &mut Ui, ev: &KeyDownEvent, _, cx| {
                let t = &mut this.f[which];
                let k = &ev.keystroke;
                if k.key == "backspace" { t.pop(); }
                else if let Some(c) = k.key_char.as_deref().filter(|c| !k.modifiers.control && !k.modifiers.platform && !c.contains(char::is_control)) { t.push_str(c) }
                this.save();
                cx.notify();
            })))
}

fn toggle(i: usize, on: bool, cx: &mut Context<Ui>) -> impl IntoElement {
    let (label, hint) = TOGGLES[i];
    div().id(label).flex().items_center().gap_2().cursor_pointer()
        .on_mouse_down(gpui::MouseButton::Left, cx.listener(move |this, _, _, cx| { this.flags[i] = !this.flags[i]; this.save(); cx.notify(); }))
        .child(div().w(px(34.)).h(px(18.)).rounded_full().bg(rgb(if on { 0x2d7ff9 } else { 0x3a4152 })).flex().items_center()
            .child(div().w(px(14.)).h(px(14.)).rounded_full().bg(rgb(0xffffff)).ml(px(if on { 18. } else { 2. }))))
        .child(div().text_sm().child(label))
        .child(div().text_xs().text_color(rgb(0x8a93a6)).child(hint))
}

fn card(title: &str, body: String) -> impl IntoElement {
    div().flex().flex_col().gap_1().p_3().rounded_md().bg(rgb(0x1e2330))
        .child(div().text_xs().text_color(rgb(0x8a93a6)).child(title.to_string()))
        .child(div().text_sm().text_color(rgb(0xe6e9ef)).child(if body.is_empty() { "-".to_string() } else { body }))
}

fn button(label: &'static str, color: u32) -> gpui::Div {
    div().px_4().py_2().rounded_md().bg(rgb(color)).text_color(rgb(0xffffff)).cursor_pointer().child(label)
}

/// "video 148 fps 47.7 Mbps ..." -> "148 fps, 47.7 Mbps"
fn video_summary(line: &str) -> String {
    let w: Vec<&str> = line.split_whitespace().collect();
    let before = |unit: &str| w.iter().position(|t| *t == unit).and_then(|i| i.checked_sub(1)).map(|i| w[i]);
    match (before("fps"), before("Mbps")) {
        (Some(f), Some(m)) => format!("{f} fps, {m} Mbps"),
        _ => "starting".to_string(),
    }
}

/// "auth: pairing code ABCD-... (type it ...)" -> the code; "auth: OFF ..." -> a plain warning.
fn code_summary(line: &str) -> String {
    if line.contains("OFF") {
        return "Off: anyone on your network can connect".to_string();
    }
    line.split_whitespace().skip_while(|t| *t != "code").nth(1).unwrap_or("").to_string()
}

/// This computer's LAN address: the adapter field if set, else the address the OS would use to reach the internet
/// (a UDP connect sends nothing).
fn lan_ip(adapter: &str) -> Option<String> {
    if !adapter.is_empty() {
        return Some(adapter.to_string());
    }
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("8.8.8.8:80").ok()?;
    Some(sock.local_addr().ok()?.ip().to_string())
}

fn qr_view(payload: &str) -> gpui::Div {
    let Ok(code) = QrCode::new(payload) else { return div().child("QR code too long") };
    let n = code.width();
    let cols = code.to_colors();
    let rows: Vec<gpui::Div> = (0..n)
        .map(|y| {
            let cells: Vec<gpui::Div> = (0..n)
                .map(|x| div().w(px(7.)).h(px(7.)).bg(rgb(if cols[y * n + x] == QrColor::Dark { 0x000000 } else { 0xffffff })))
                .collect();
            div().flex().children(cells)
        })
        .collect();
    div().flex().flex_col().p_3().bg(rgb(0xffffff)).rounded_md().children(rows)
}

fn chip(label: &'static str) -> gpui::Div {
    div().px_3().py_1().rounded_md().bg(rgb(0x2a3040)).text_sm().cursor_pointer().child(label)
}

impl Render for Ui {
    fn render(&mut self, win: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.shared.lock().unwrap();
        let (running, input, video, auth) = (s.running, s.input.clone(), s.video.clone(), s.auth.clone());
        let log = s.log.iter().rev().take(14).rev().cloned().collect::<Vec<_>>();
        drop(s);
        let texts = self.f.clone();
        let handles = self.focus.clone();
        let flags = self.flags;
        let (show_settings, show_log) = (self.show_settings, self.show_log);
        let qr_open = self.show_qr;
        let payload = (self.show_qr && running && !auth.is_empty()).then(|| self.qr_payload(&auth));
        let qr = payload.map(|payload| {
            let body: gpui::AnyElement = if payload.is_empty() {
                div().text_sm().child("Could not find this computer's network address. Type it into Settings > Network address.").into_any_element()
            } else {
                div().flex().items_center().gap_4()
                    .child(qr_view(&payload))
                    .child(div().flex().flex_col().gap_2().w(px(300.))
                        .child(div().child("Open Hayate on your phone, tap Scan QR code and point the camera at this."))
                        .child(div().text_xs().text_color(rgb(0x8a93a6)).child("The code includes your pairing code: only show it to your own phone.")))
                    .into_any_element()
            };
            div().p_3().rounded_md().bg(rgb(0x1e2330)).child(body)
        });

        let status = if !running {
            "Stopped".to_string()
        } else if video.is_empty() && input.is_empty() {
            "Waiting for your phone to connect".to_string()
        } else if video.is_empty() {
            "Phone connected, controller only".to_string()
        } else {
            format!("Phone connected, streaming {}", video_summary(&video))
        };

        let settings = show_settings.then(|| {
            let toggles: Vec<gpui::AnyElement> = (0..5).map(|i| toggle(i, flags[i], cx).into_any_element()).collect();
            let presets = div().flex().items_center().gap_2()
                .child(div().text_sm().text_color(rgb(0x8a93a6)).child("Presets"))
                .child(chip("Weak Wi-Fi").on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _, _, cx| { this.preset("960", "60", "8"); cx.notify(); })))
                .child(chip("Balanced").on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _, _, cx| { this.preset("", "", ""); cx.notify(); })))
                .child(chip("Best quality").on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _, _, cx| { this.preset("1920", "60", "30"); cx.notify(); })));
            div().flex().flex_col().gap_2().p_3().rounded_md().bg(rgb(0x1e2330))
                .child(presets)
                .child(div().flex().flex_wrap().gap_4()
                    .child(field(FIELDS[2], &texts[2], 2, &handles[2], win, cx))
                    .child(field(FIELDS[3], &texts[3], 3, &handles[3], win, cx))
                    .child(field(FIELDS[4], &texts[4], 4, &handles[4], win, cx)))
                .child(div().text_xs().text_color(rgb(0x8a93a6)).child("Blank = automatic. A bigger picture or higher quality needs better Wi-Fi."))
                .children(toggles)
                .child(div().flex().flex_wrap().gap_4()
                    .child(field(FIELDS[0], &texts[0], 0, &handles[0], win, cx))
                    .child(field(FIELDS[1], &texts[1], 1, &handles[1], win, cx)))
                .child(div().text_xs().text_color(rgb(0x8a93a6)).child("Leave the network address blank unless this computer is on several networks (for example Wi-Fi and Ethernet). Changes apply the next time you press Start."))
        });

        let details = show_log.then(|| {
            div().flex().flex_col().gap_2().flex_grow()
                .child(card("Controller", input))
                .child(card("Video", video))
                .child(div().flex().flex_col().p_3().rounded_md().bg(rgb(0x0b0d12)).text_xs().text_color(rgb(0x9aa4b5)).flex_grow()
                    .children(log.into_iter().map(|l| div().child(l))))
        });

        // outer: fixed size, scrolls; inner: grows to its content (a flex column that is itself size_full would squash its children instead)
        div().id("scroll").overflow_y_scroll().size_full().p_4().bg(rgb(0x12151d)).text_color(rgb(0xe6e9ef))
          .child(div().flex().flex_col().gap_3()
            .child(div().flex().items_center().gap_3()
                .child(div().w(px(12.)).h(px(12.)).rounded_full().bg(rgb(if running { 0x3ecf6e } else { 0x6b7280 })))
                .child(div().text_xl().child(if running { "Host running" } else { "Host stopped" }))
                .child(div().flex_grow())
                .child(button(if running { "Stop" } else { "Start" }, if running { 0xc0392b } else { 0x2d7ff9 })
                    .on_mouse_down(gpui::MouseButton::Left, cx.listener(move |this, _, _, cx| {
                        if running { this.stop() } else { this.start() }
                        cx.notify();
                    }))))
            .child(div().text_color(rgb(0xb8c0d0)).child(status))
            .child(div().flex().items_center().gap_3()
                .child(div().flex_grow().child(card("Pairing code (type it into the app once)", code_summary(&auth))))
                .child(button("New code", 0x3a4152).on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _, _, cx| {
                    // the server keeps its code in gameremote.key in its working directory (ours): delete it and restart for a new one
                    let _ = std::fs::remove_file("gameremote.key");
                    if this.child.is_some() { this.stop(); this.start(); }
                    cx.notify();
                }))))
            .child(div().flex().gap_2()
                .child(button(if show_settings { "Hide settings" } else { "Settings" }, 0x3a4152)
                    .on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _, _, cx| { this.show_settings = !this.show_settings; cx.notify(); })))
                .child(button(if qr_open { "Hide QR" } else { "Show QR" }, 0x2d7ff9)
                    .on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _, _, cx| { this.show_qr = !this.show_qr; cx.notify(); })))
                .child(button(if show_log { "Hide log" } else { "Show log" }, 0x3a4152)
                    .on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _, _, cx| { this.show_log = !this.show_log; cx.notify(); }))))
            .children(qr)
            .children(settings)
            .children(details))
    }
}

fn main() {
    Application::new().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(820.), px(600.)), cx);
        let port = std::env::args().nth(1).unwrap_or_default();
        let bind = std::env::var("GR_BIND").unwrap_or_default();
        let win = cx.open_window(WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() }, |_, cx| {
            cx.new(|cx| { let mut u = Ui { shared: Default::default(), child: None, f: [port, bind, String::new(), String::new(), String::new()], flags: [true, true, true, true, false], focus: (0..5).map(|_| cx.focus_handle()).collect(), show_settings: false, show_log: false, show_qr: true, qr_cache: Default::default() }; u.load(); u.start(); u })
        }).unwrap();
        // repaint 4x/s; the reader threads only touch the shared state
        cx.spawn(async move |cx| loop {
            cx.background_executor().timer(Duration::from_millis(250)).await;
            if win.update(cx, |_, _, cx| cx.notify()).is_err() { break; }
        }).detach();
        cx.on_window_closed(|cx| if cx.windows().is_empty() { cx.quit() }).detach();
        cx.activate(true);
    });
}
