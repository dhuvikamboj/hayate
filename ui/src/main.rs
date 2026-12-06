//! GPUI front end for the host: spawns the `server` binary, parses its one-line-per-second stats from stdout and
//! shows them live. Start/Stop restart the child. Port and adapter come from the same args/env the server reads
//! (`server-ui [port]`, `GR_BIND`, ...), which the child inherits.
use gpui::{FocusHandle, KeyDownEvent, App, Application, Bounds, Context, Window, WindowBounds, WindowOptions, div, prelude::*, px, rgb, size};
use std::io::{BufRead, BufReader};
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
    port: String,
    bind: String,
    focus: [FocusHandle; 2], // port, adapter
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
        let mut c = match Command::new(server_path()).args(Some(&self.port).filter(|p| !p.is_empty())).env("GR_BIND", if self.bind.is_empty() { "0.0.0.0" } else { &self.bind }).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() {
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
                    if line.starts_with("auth:") { s.auth = line.clone() } else if line.starts_with("pkts/s") { s.input = line.clone() } else if line.starts_with("video") { s.video = line.clone() }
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
        .child(div().text_sm().text_color(rgb(0x8a93a6)).child(label))
        .child(div().id(label).track_focus(h).w(px(170.)).px_2().py_1().rounded_md().bg(rgb(0x0b0d12)).border_1()
            .border_color(rgb(if focused { 0x2d7ff9 } else { 0x2a3040 })).text_sm().child(format!("{text}{}", if focused { "|" } else { "" }))
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(move |_, _, w, _| w.focus(&h2)))
            .on_key_down(cx.listener(move |this: &mut Ui, ev: &KeyDownEvent, _, cx| {
                let t = if which == 0 { &mut this.port } else { &mut this.bind };
                let k = &ev.keystroke;
                if k.key == "backspace" { t.pop(); }
                else if let Some(c) = k.key_char.as_deref().filter(|c| !k.modifiers.control && !k.modifiers.platform && !c.contains(char::is_control)) { t.push_str(c) }
                cx.notify();
            })))
}

fn card(title: &str, body: String) -> impl IntoElement {
    div().flex().flex_col().gap_1().p_3().rounded_md().bg(rgb(0x1e2330))
        .child(div().text_xs().text_color(rgb(0x8a93a6)).child(title.to_string()))
        .child(div().text_sm().text_color(rgb(0xe6e9ef)).child(if body.is_empty() { "-".to_string() } else { body }))
}

fn button(label: &'static str, color: u32) -> gpui::Div {
    div().px_4().py_2().rounded_md().bg(rgb(color)).text_color(rgb(0xffffff)).cursor_pointer().child(label)
}

impl Render for Ui {
    fn render(&mut self, win: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.shared.lock().unwrap();
        let (running, input, video, auth) = (s.running, s.input.clone(), s.video.clone(), s.auth.clone());
        let log = s.log.iter().rev().take(14).rev().cloned().collect::<Vec<_>>();
        drop(s);
        let (port, bind) = (self.port.clone(), self.bind.clone());
        let (f0, f1) = (self.focus[0].clone(), self.focus[1].clone());
        div().flex().flex_col().gap_3().p_4().size_full().bg(rgb(0x12151d)).text_color(rgb(0xe6e9ef))
            .child(div().flex().items_center().gap_3()
                .child(div().w(px(12.)).h(px(12.)).rounded_full().bg(rgb(if running { 0x3ecf6e } else { 0x6b7280 })))
                .child(div().text_xl().child(if running { "Host running" } else { "Host stopped" }))
                .child(div().flex_grow())
                .child(button(if running { "Stop" } else { "Start" }, if running { 0xc0392b } else { 0x2d7ff9 })
                    .on_mouse_down(gpui::MouseButton::Left, cx.listener(move |this, _, _, cx| {
                        if running { this.stop() } else { this.start() }
                        cx.notify();
                    }))))
            .child(div().flex().gap_4().child(field("Port", &port, 0, &f0, win, cx)).child(field("Adapter IP", &bind, 1, &f1, win, cx))
                .child(div().text_xs().text_color(rgb(0x8a93a6)).child("blank = default port / all adapters; applies on Start")))
            .child(card("PAIRING CODE", auth.trim_start_matches("auth: ").to_string()))
            .child(card("INPUT (phone → host)", input))
            .child(card("VIDEO", video))
            .child(div().flex().flex_col().p_3().rounded_md().bg(rgb(0x0b0d12)).text_xs().text_color(rgb(0x9aa4b5)).flex_grow()
                .children(log.into_iter().map(|l| div().child(l))))
    }
}

fn main() {
    Application::new().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(820.), px(560.)), cx);
        let port = std::env::args().nth(1).unwrap_or_default();
        let bind = std::env::var("GR_BIND").unwrap_or_default();
        let win = cx.open_window(WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() }, |_, cx| {
            cx.new(|cx| { let mut u = Ui { shared: Default::default(), child: None, port, bind, focus: [cx.focus_handle(), cx.focus_handle()] }; u.start(); u })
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
