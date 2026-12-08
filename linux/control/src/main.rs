// SPDX-License-Identifier: GPL-3.0-only
//! Panelin5K Control: the receiver's GTK4 control panel. It works on any desktop and drives the
//! daemon through its control socket (`panelin5k-ctl`'s protocol): live status, receiving and overlay
//! switches, workspace, brightness and volume, paired computers, the log and `verify`. Without a running
//! receiver it offers "Start receiver" (the `panelin5k-receiver.service` user unit, else the binary), and
//! the sliders act on the iMac directly through the same backlight/sink paths the daemon uses.
use gtk::prelude::*;
use gtk::{gdk, glib};
use panelin5k_receiver::controls::{Hw, SystemHw};
use panelin5k_receiver::ctlsock::client;
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

const APP_ID: &str = "org.panelin5k.Control";
const UNIT: &str = "panelin5k-receiver.service";

enum Msg {
    Status(Value),
    Down(String),
    Peers(Value),
    Note(String),
    Verify(String),
}

const CSS: &str = "
.omc-title { font-weight: 700; font-size: 15pt; }
.omc-pill { padding: 2px 10px; border-radius: 4px; font-weight: 700; font-family: monospace; }
.omc-connected { background: alpha(@accent_bg_color, 0.85); color: @accent_fg_color; }
.omc-pairing { background: #b58900; color: #101010; }
.omc-idle { background: alpha(currentColor, 0.12); }
.omc-off, .omc-stopped { background: alpha(currentColor, 0.06); color: alpha(currentColor, 0.55); }
.omc-mono { font-family: monospace; }
.omc-dim { opacity: 0.65; }
.omc-code { font-family: monospace; font-size: 30pt; font-weight: 700; letter-spacing: 6px; }
.omc-section { font-weight: 700; opacity: 0.8; margin-top: 6px; }
";

fn main() -> glib::ExitCode {
    let app = gtk::Application::builder().application_id(APP_ID).build();
    app.connect_activate(build);
    app.run()
}

struct Ui {
    pill: gtk::Label,
    numbers: gtk::Label,
    code: gtk::Label,
    receiving: gtk::Switch,
    overlay: gtk::Switch,
    input: gtk::Switch,
    input_hint: gtk::Label,
    files: gtk::Switch,
    files_path: gtk::Label,
    open_drop: gtk::Button,
    change_drop: gtk::Button,
    ws_entry: gtk::Entry,
    ws_now: gtk::Label,
    bright: gtk::Scale,
    volume: gtk::Scale,
    mute: gtk::CheckButton,
    peers: gtk::ListBox,
    start: gtk::Button,
    disconnect: gtk::Button,
    note: gtk::Label,
    window: gtk::ApplicationWindow,
    /// Programmatic updates in progress: widget signals are ignored.
    updating: Cell<bool>,
    up: Cell<bool>,
    state: RefCell<String>,
    log_file: RefCell<Option<String>>,
    /// The user moved a slider recently: don't snap it back to a status that predates the change.
    touched: Cell<Option<Instant>>,
    tx: Sender<Msg>,
    level_tx: Sender<(&'static str, f64, bool)>,
}

fn label(text: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.set_xalign(0.0);
    l
}

fn section(text: &str) -> gtk::Label { let l = label(text); l.add_css_class("omc-section"); l }

fn row(title: &str, w: &impl IsA<gtk::Widget>) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let l = label(title);
    l.set_hexpand(true);
    b.append(&l);
    b.append(w);
    b
}

fn build(app: &gtk::Application) {
    let css = gtk::CssProvider::new();
    css.load_from_string(CSS);
    if let Some(d) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(&d, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
    gtk::Window::set_default_icon_name("panelin5k");
    let window = gtk::ApplicationWindow::builder().application(app).title("Panelin5K Control").default_width(480).default_height(720).build();

    let vbox = gtk::Box::new(gtk::Orientation::Vertical, 8);
    vbox.set_margin_top(16); vbox.set_margin_bottom(16); vbox.set_margin_start(16); vbox.set_margin_end(16);

    // Header: name + state.
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let title = label("Panelin5K");
    title.add_css_class("omc-title");
    title.set_hexpand(true);
    let pill = gtk::Label::new(Some("…"));
    pill.add_css_class("omc-pill");
    head.append(&title);
    head.append(&pill);
    vbox.append(&head);

    let numbers = label("");
    numbers.add_css_class("omc-mono");
    numbers.set_selectable(true);
    numbers.set_wrap(true);
    vbox.append(&numbers);
    let code = gtk::Label::new(None);
    code.add_css_class("omc-code");
    code.set_visible(false);
    vbox.append(&code);

    vbox.append(&section("Receiver"));
    let receiving = gtk::Switch::new();
    receiving.set_valign(gtk::Align::Center);
    vbox.append(&row("Receiving (accept a Mac)", &receiving));
    let overlay = gtk::Switch::new();
    overlay.set_valign(gtk::Align::Center);
    vbox.append(&row("Stats overlay on the iMac screen", &overlay));
    let ws_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let ws_entry = gtk::Entry::new();
    ws_entry.set_placeholder_text(Some("special, 1-10 or a name"));
    ws_entry.set_width_chars(16);
    let ws_go = gtk::Button::with_label("Move");
    ws_box.append(&ws_entry);
    ws_box.append(&ws_go);
    vbox.append(&row("Workspace", &ws_box));
    let ws_now = label("");
    ws_now.add_css_class("omc-dim");
    vbox.append(&ws_now);

    vbox.append(&section("Keyboard and mouse"));
    let input = gtk::Switch::new();
    input.set_valign(gtk::Align::Center);
    input.set_sensitive(false);
    vbox.append(&row("Control the Mac with this keyboard and mouse", &input));
    let input_hint = label("");
    input_hint.add_css_class("omc-dim");
    input_hint.set_wrap(true);
    vbox.append(&input_hint);

    vbox.append(&section("Files"));
    // File exchange: the drop folder is mirrored with the connected computer; the switch is per computer.
    let files = gtk::Switch::new();
    files.set_valign(gtk::Align::Center);
    files.set_sensitive(false);
    vbox.append(&row("Exchange files with the Mac (drop folder)", &files));
    let files_path = label("");
    files_path.add_css_class("omc-mono");
    files_path.set_selectable(true);
    files_path.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    files_path.set_max_width_chars(34);
    let open_drop = gtk::Button::with_label("Open");
    let change_drop = gtk::Button::with_label("Change…");
    let drop_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    drop_box.append(&files_path);
    drop_box.append(&open_drop);
    drop_box.append(&change_drop);
    vbox.append(&row("Drop folder", &drop_box));

    vbox.append(&section("iMac display and sound"));
    let bright = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
    bright.set_hexpand(true);
    bright.set_size_request(220, -1);
    vbox.append(&row("Brightness", &bright));
    let vol_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let volume = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
    volume.set_hexpand(true);
    volume.set_size_request(160, -1);
    let mute = gtk::CheckButton::with_label("Mute");
    vol_box.append(&volume);
    vol_box.append(&mute);
    vbox.append(&row("Volume", &vol_box));

    vbox.append(&section("Paired computers"));
    let peers = gtk::ListBox::new();
    peers.set_selection_mode(gtk::SelectionMode::None);
    peers.add_css_class("boxed-list");
    vbox.append(&peers);
    let forget_all = gtk::Button::with_label("Forget all");
    forget_all.set_halign(gtk::Align::End);
    vbox.append(&forget_all);

    vbox.append(&section("Actions"));
    let actions = gtk::FlowBox::new();
    actions.set_selection_mode(gtk::SelectionMode::None);
    actions.set_max_children_per_line(4);
    let start = gtk::Button::with_label("Start receiver");
    let disconnect = gtk::Button::with_label("Disconnect");
    let open_log = gtk::Button::with_label("Open log");
    let verify = gtk::Button::with_label("Run verify");
    for b in [&start, &disconnect, &open_log, &verify] { actions.insert(b, -1); }
    vbox.append(&actions);
    let note = label("");
    note.add_css_class("omc-dim");
    note.set_wrap(true);
    vbox.append(&note);

    let scroll = gtk::ScrolledWindow::builder().child(&vbox).hscrollbar_policy(gtk::PolicyType::Never).build();
    window.set_child(Some(&scroll));

    let (tx, rx) = mpsc::channel::<Msg>();
    let (level_tx, level_rx) = mpsc::channel::<(&'static str, f64, bool)>();
    spawn_subscriber(tx.clone());
    spawn_level_writer(level_rx, tx.clone());

    let ui = Rc::new(Ui {
        pill, numbers, code, receiving, overlay, input, input_hint, files, files_path, open_drop, change_drop, ws_entry, ws_now, bright, volume, mute, peers, start, disconnect, note, window: window.clone(),
        updating: Cell::new(false), up: Cell::new(false), state: RefCell::new(String::new()), log_file: RefCell::new(None),
        touched: Cell::new(None), tx, level_tx,
    });

    {
        let u = ui.clone();
        ui.receiving.connect_active_notify(move |s| if !u.updating.get() { command(&u, &format!("receiving {}", if s.is_active() { "on" } else { "off" })); });
        let u = ui.clone();
        ui.overlay.connect_active_notify(move |s| if !u.updating.get() { command(&u, &format!("overlay {}", if s.is_active() { "on" } else { "off" })); });
        let u = ui.clone();
        ui.input.connect_active_notify(move |s| if !u.updating.get() { command(&u, &format!("input {}", if s.is_active() { "on" } else { "off" })); });
        let u = ui.clone();
        ui.files.connect_active_notify(move |s| if !u.updating.get() { command(&u, &format!("files {}", if s.is_active() { "on" } else { "off" })); });
        let u = ui.clone();
        ui.open_drop.connect_clicked(move |_| open_drop_folder(&u));
        let u = ui.clone();
        ui.change_drop.connect_clicked(move |_| choose_drop_folder(&u));
        let u = ui.clone();
        let go = move || { let t = u.ws_entry.text().to_string(); if !t.trim().is_empty() { command(&u, &format!("workspace {}", t.trim())); } };
        let go2 = go.clone();
        ws_go.connect_clicked(move |_| go());
        ui.ws_entry.connect_activate(move |_| go2());
        let u = ui.clone();
        ui.bright.connect_value_changed(move |s| if !u.updating.get() { u.touched.set(Some(Instant::now())); let _ = u.level_tx.send(("brightness", s.value() / 100.0, false)); });
        let u = ui.clone();
        ui.volume.connect_value_changed(move |s| if !u.updating.get() { u.touched.set(Some(Instant::now())); let _ = u.level_tx.send(("volume", s.value() / 100.0, u.mute.is_active())); });
        let u = ui.clone();
        ui.mute.connect_toggled(move |m| if !u.updating.get() { u.touched.set(Some(Instant::now())); let _ = u.level_tx.send(("volume", u.volume.value() / 100.0, m.is_active())); });
        let u = ui.clone();
        forget_all.connect_clicked(move |_| confirm(&u, "Forget every paired computer? Each one has to pair again (a code on this screen).", "forget all"));
        let u = ui.clone();
        ui.disconnect.connect_clicked(move |_| command(&u, "disconnect"));
        let u = ui.clone();
        ui.start.connect_clicked(move |_| start_stop(&u));
        let u = ui.clone();
        open_log.connect_clicked(move |_| open_log_file(&u));
        let u = ui.clone();
        verify.connect_clicked(move |_| run_verify(&u));
    }

    let u = ui.clone();
    let rx: RefCell<Receiver<Msg>> = RefCell::new(rx);
    glib::timeout_add_local(Duration::from_millis(120), move || {
        while let Ok(m) = rx.borrow().try_recv() { apply(&u, m); }
        glib::ControlFlow::Continue
    });
    window.present();
}

/// Keeps a `subscribe` connection open; reports `Down` and retries every second when the daemon is not there.
fn spawn_subscriber(tx: Sender<Msg>) {
    std::thread::spawn(move || loop {
        let r = client::connect(None).and_then(|mut c| {
            c.set_timeout(Some(Duration::from_secs(5)))?;
            let first = c.request("subscribe")?;
            if tx.send(Msg::Status(first)).is_err() { return Ok(()); }
            if let Ok(p) = client::request(None, "peers") { let _ = tx.send(Msg::Peers(p)); }
            loop { let v = c.next()?; if tx.send(Msg::Status(v)).is_err() { return Ok(()); } }
        });
        let why = match r { Ok(()) => return, Err(e) => e.to_string() };
        if tx.send(Msg::Down(why)).is_err() { return; }
        std::thread::sleep(Duration::from_secs(1));
    });
}

/// Applies slider moves, newest first (a drag sends many): through the daemon when it runs, so the Mac's
/// sliders follow, else straight to the backlight (logind) / default sink (wpctl), the daemon's paths.
fn spawn_level_writer(rx: Receiver<(&'static str, f64, bool)>, tx: Sender<Msg>) {
    std::thread::spawn(move || {
        let hw = SystemHw::new(None);
        while let Ok(mut m) = rx.recv() {
            while let Ok(n) = rx.try_recv() { if n.0 == m.0 { m = n } else { apply_level(&hw, m, &tx); m = n } }
            apply_level(&hw, m, &tx);
            std::thread::sleep(Duration::from_millis(40));
        }
    });
}

fn apply_level(hw: &SystemHw, (what, v, muted): (&'static str, f64, bool), tx: &Sender<Msg>) {
    let line = if what == "brightness" { format!("brightness {v:.3}") } else { format!("volume {v:.3} {}", if muted { "mute" } else { "unmute" }) };
    let r = match client::request(None, &line) {
        Ok(v) if v["ok"] == true => Ok(()),
        Ok(v) => Err(v["error"].as_str().unwrap_or("failed").to_string()),
        Err(_) => if what == "brightness" { hw.set_brightness(v) } else { hw.set_volume(v, muted) },
    };
    if let Err(e) = r { let _ = tx.send(Msg::Note(format!("{what}: {e}"))); }
}

/// A socket command in the background; the answer (or error) shows in the note line.
fn command(u: &Rc<Ui>, line: &str) {
    let (tx, line) = (u.tx.clone(), line.to_string());
    std::thread::spawn(move || {
        let note = match client::request(None, &line) {
            Ok(v) if v["ok"] == true => {
                if line.starts_with("forget") { if let Ok(p) = client::request(None, "peers") { let _ = tx.send(Msg::Peers(p)); } }
                match line.split_whitespace().next() {
                    Some("workspace") if v["moved"] == false => format!("Workspace {} saved; not moved now: {}", v["workspace"].as_str().unwrap_or(""), v["note"].as_str().unwrap_or("")),
                    Some("workspace") => format!("Moved to workspace {}", v["workspace"].as_str().unwrap_or("")),
                    Some("forget") => format!("Forgot {} Mac(s)", v["forgotten"]),
                    Some("disconnect") => if v["disconnected"] == true { "Disconnected".into() } else { "No Mac connected".into() },
                    _ => String::new(),
                }
            }
            Ok(v) => format!("{line}: {}", v["error"].as_str().unwrap_or("failed")),
            Err(e) => format!("The receiver is not running ({e})"),
        };
        if !note.is_empty() { let _ = tx.send(Msg::Note(note)); }
    });
}

fn confirm(u: &Rc<Ui>, question: &str, line: &str) {
    let d = gtk::AlertDialog::builder().message(question).buttons(["Cancel", "Forget"]).cancel_button(0).default_button(0).build();
    let (u2, line) = (u.clone(), line.to_string());
    d.choose(Some(&u.window), None::<&gtk::gio::Cancellable>, move |r| if r == Ok(1) { command(&u2, &line); });
}

fn f(v: &Value, k: &str) -> f64 { v.get(k).and_then(Value::as_f64).unwrap_or(0.0) }

fn apply(u: &Rc<Ui>, m: Msg) {
    match m {
        Msg::Status(v) => show_status(u, &v),
        Msg::Down(why) => {
            if u.up.replace(false) || u.state.borrow().is_empty() {
                set_pill(u, "stopped", "NOT RUNNING");
                u.numbers.set_text(&format!("The receiver is not running.\n{why}"));
                u.code.set_visible(false);
                u.start.set_label("Start receiver");
                for w in [u.receiving.upcast_ref::<gtk::Widget>(), u.overlay.upcast_ref(), u.input.upcast_ref(), u.files.upcast_ref(), u.disconnect.upcast_ref()] { w.set_sensitive(false); }
                *u.state.borrow_mut() = "stopped".into();
                // Sliders still work: they act on the iMac directly.
                let hw = SystemHw::new(None);
                u.updating.set(true);
                if let Some(b) = hw.brightness() { u.bright.set_value(b * 100.0); }
                if let Some((v, m)) = hw.volume() { u.volume.set_value(v * 100.0); u.mute.set_active(m); }
                u.updating.set(false);
            }
        }
        Msg::Peers(v) => show_peers(u, &v),
        Msg::Note(s) => u.note.set_text(&s),
        Msg::Verify(out) => show_text_window(u, "Panelin5K verify", &out),
    }
}

/// The drop folder in the file manager (made first if it does not exist yet).
fn open_drop_folder(u: &Rc<Ui>) {
    let dir = u.files_path.text().to_string();
    if dir.is_empty() { return; }
    let _ = std::fs::create_dir_all(&dir);
    if Command::new("xdg-open").arg(&dir).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().is_err() {
        u.note.set_text("Cannot open the drop folder: xdg-open is missing");
    }
}

/// A folder dialog; the receiver watches the chosen folder from then on (kept across restarts).
fn choose_drop_folder(u: &Rc<Ui>) {
    let dlg = gtk::FileDialog::builder().title("Drop folder").accept_label("Use this folder").build();
    let cur = u.files_path.text().to_string();
    if !cur.is_empty() { dlg.set_initial_folder(Some(&gtk::gio::File::for_path(&cur))); }
    let u2 = u.clone();
    dlg.select_folder(Some(&u.window), gtk::gio::Cancellable::NONE, move |r| {
        if let Some(p) = r.ok().and_then(|f| f.path()) {
            command(&u2, &serde_json::json!({ "cmd": "files", "args": ["folder", p.display().to_string()] }).to_string());
        }
    });
}

fn set_pill(u: &Ui, class: &str, text: &str) {
    for c in ["omc-connected", "omc-pairing", "omc-idle", "omc-off", "omc-stopped"] { u.pill.remove_css_class(c); }
    u.pill.add_css_class(&format!("omc-{class}"));
    u.pill.set_text(text);
}

fn show_status(u: &Rc<Ui>, v: &Value) {
    let state = v["state"].as_str().unwrap_or("idle").to_string();
    if !u.up.replace(true) {
        u.start.set_label("Stop receiver");
        for w in [u.receiving.upcast_ref::<gtk::Widget>(), u.overlay.upcast_ref()] { w.set_sensitive(true); }
    }
    let prev = u.state.replace(state.clone());
    if prev != state && (state == "connected" || prev == "pairing") {
        // A new pairing or session: refresh the list (names, last seen).
        let tx = u.tx.clone();
        std::thread::spawn(move || if let Ok(p) = client::request(None, "peers") { let _ = tx.send(Msg::Peers(p)); });
    }
    let name = v["name"].as_str().unwrap_or("receiver");
    let sender = v["sender"]["name"].as_str().unwrap_or("?");
    let (class, text) = match state.as_str() {
        "connected" => ("connected", format!("CONNECTED · {sender}")),
        "pairing" => ("pairing", "PAIRING".to_string()),
        "off" => ("off", "OFF".to_string()),
        _ => ("idle", "WAITING".to_string()),
    };
    set_pill(u, class, &text);
    let mut s = format!("receiver   {name} ({} backend, {})\n", v["backend"].as_str().unwrap_or("?"), v["listen"].as_str().unwrap_or("?"));
    match state.as_str() {
        "connected" => {
            s += &format!("sender     {sender}\n");
            s += &format!("display    {:>6.2} Hz   {:>5.1} updates/s\n", f(v, "refresh_hz"), f(v, "updates_per_s"));
            s += &format!("latency    {:>6.1} / {:.1} ms (recv→present p50/p95)\n", f(v, "recv_to_present_ms_p50"), f(v, "recv_to_present_ms_p95"));
            s += &format!("link       {:>6.2} Gbit/s   session {:.0} s\n", f(v, "gbit_s"), f(v, "session_s"));
            let a = &v["audio"];
            s += &if a["playing"] == true {
                format!("audio      ~{:.0} ms   underruns {}  drops {}  gaps {}", f(a, "delay_ms"), a["underruns"], a["drops"], a["gaps"])
            } else { "audio      off".to_string() };
        }
        "pairing" => s += &format!("pairing    {} wants to connect: compare the code on the Mac", v["pairing"]["sender"].as_str().unwrap_or("?")),
        "off" => s += "receiving is off: Macs are refused and the receiver is not advertised",
        _ => s += "waiting for a Mac (Thunderbolt cable, then pick this iMac on the Mac)",
    }
    if let Some(h) = v["system_hint"].as_str() { s += &format!("\n⚠ {h}"); }
    if let Some(h) = v["link_hint"].as_str() { s += &format!("\n⚠ {h}"); }
    u.numbers.set_text(&s);
    let code = v["pairing"]["code"].as_str().unwrap_or("");
    u.code.set_visible(!code.is_empty());
    if code.len() == 6 { u.code.set_text(&format!("{} {}", &code[..3], &code[3..])); }
    u.disconnect.set_sensitive(state == "connected");
    u.files.set_sensitive(state == "connected");   // the switch is per connected computer
    let input_ok = v["input"]["available"] == true;
    u.input.set_sensitive(input_ok);   // only while the connected computer accepts it
    u.input_hint.set_text(&if input_ok {
        if v["input"]["on"] == true { "On: this keyboard and mouse drive the Mac (Ctrl+Alt+Shift+Esc gives them back).".to_string() }
        else { "Off: switch on, or press Ctrl+Alt+Shift+Esc, to use this keyboard and mouse on the Mac.".to_string() }
    } else if state == "connected" {
        match v["input"]["why"].as_str() {
            Some("disabled") => "The Mac has switched this off (Use the iMac's keyboard and mouse).".to_string(),
            Some(w) if !w.is_empty() => format!("Not available: {w}"),
            _ => "The connected Mac does not offer it.".to_string(),
        }
    } else { "Available while a Mac is connected.".to_string() });
    *u.log_file.borrow_mut() = v["log_file"].as_str().map(str::to_string);

    u.updating.set(true);
    u.receiving.set_active(v["receiving"] == true);
    u.overlay.set_active(v["overlay"] == true);
    u.input.set_active(v["input"]["on"] == true);
    u.files.set_active(v["files"]["on"] == true);
    u.files_path.set_text(v["files"]["drop_folder"].as_str().unwrap_or(""));
    u.open_drop.set_sensitive(v["files"]["drop_folder"].is_string());
    u.change_drop.set_sensitive(v["files"]["drop_folder"].is_string() && v["files"]["folder_locked"] != true);
    let ws_now = v["workspace_now"].as_str();
    u.ws_now.set_text(&match (v["workspace"].as_str(), ws_now) {
        (Some(w), Some(n)) => format!("saved: {w}   window now on: {n}"),
        (Some(w), None) => format!("saved: {w}"),
        (None, Some(n)) => format!("window now on: {n} (no saved choice; the window rule decides)"),
        (None, None) => "no receiver window (sim backend or not Hyprland)".to_string(),
    });
    if u.ws_entry.text().is_empty() && !u.ws_entry.has_focus() {
        if let Some(w) = v["workspace"].as_str() { u.ws_entry.set_text(w); }
    }
    let fresh = u.touched.get().is_none_or(|t| t.elapsed() > Duration::from_millis(1500));
    if fresh {
        if let Some(b) = v["brightness"].as_f64() { u.bright.set_value(b * 100.0); }
        if let Some(x) = v["volume"]["value"].as_f64() { u.volume.set_value(x * 100.0); }
        if let Some(m) = v["volume"]["muted"].as_bool() { u.mute.set_active(m); }
    }
    u.updating.set(false);
}

fn ago(t: u64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let d = now.saturating_sub(t);
    match d { 0..=59 => "just now".into(), 60..=3599 => format!("{} min ago", d / 60), 3600..=86399 => format!("{} h ago", d / 3600), _ => format!("{} days ago", d / 86400) }
}

fn show_peers(u: &Rc<Ui>, v: &Value) {
    while let Some(c) = u.peers.first_child() { u.peers.remove(&c); }
    let list = v["peers"].as_array().cloned().unwrap_or_default();
    if list.is_empty() {
        let l = label("No paired computers yet. A new Mac pairs with a code shown on this screen.");
        l.add_css_class("omc-dim");
        l.set_wrap(true);
        u.peers.append(&l);
        return;
    }
    for p in list {
        let id = p["id"].as_str().unwrap_or("").to_string();
        let b = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        b.set_margin_top(4); b.set_margin_bottom(4);
        let name = p["name"].as_str().unwrap_or("(name not seen yet)");
        let mut text = name.to_string();
        if p["connected"] == true { text += "  · connected"; }
        let sub = format!("{}{}", &id[..id.len().min(8)], p["last_seen"].as_u64().map(|t| format!("  · last seen {}", ago(t))).unwrap_or_default());
        let col = gtk::Box::new(gtk::Orientation::Vertical, 0);
        col.set_hexpand(true);
        col.append(&label(&text));
        let s = label(&sub);
        s.add_css_class("omc-dim");
        s.add_css_class("omc-mono");
        col.append(&s);
        let forget = gtk::Button::with_label("Forget");
        forget.set_valign(gtk::Align::Center);
        let (u2, n) = (u.clone(), name.to_string());
        forget.connect_clicked(move |_| confirm(&u2, &format!("Forget {n}? It has to pair again to connect."), &format!("forget {id}")));
        b.append(&col);
        b.append(&forget);
        u.peers.append(&b);
    }
}

fn exe_dir() -> Option<PathBuf> { std::env::current_exe().ok()?.parent().map(PathBuf::from) }

fn unit_exists() -> bool {
    Command::new("systemctl").args(["--user", "cat", UNIT]).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

fn unit_active() -> bool {
    Command::new("systemctl").args(["--user", "is-active", "--quiet", UNIT]).status().is_ok_and(|s| s.success())
}

/// Start: the user unit if installed, else spawn `panelin5k-receiver` (PANELIN5K_RECEIVER, else next to this
/// binary, else PATH) with PANELIN5K_RECEIVER_ARGS (default: a log file). Stop: the unit, else `quit`.
fn start_stop(u: &Rc<Ui>) {
    let (tx, up) = (u.tx.clone(), u.up.get());
    std::thread::spawn(move || {
        let note = if up {
            if unit_active() { run_note("systemctl", &["--user", "stop", UNIT], "Receiver stopped") }
            else { match client::request(None, "quit") { Ok(_) => "Receiver stopping".into(), Err(e) => format!("Stop failed: {e}") } }
        } else if unit_exists() {
            run_note("systemctl", &["--user", "start", UNIT], "Receiver starting (systemd user service)")
        } else {
            let bin = std::env::var_os("PANELIN5K_RECEIVER").map(PathBuf::from)
                .or_else(|| exe_dir().map(|d| d.join("panelin5k-receiver")).filter(|p| p.exists()))
                .unwrap_or_else(|| "panelin5k-receiver".into());
            let args: Vec<String> = match std::env::var("PANELIN5K_RECEIVER_ARGS") {
                Ok(a) => a.split_whitespace().map(str::to_string).collect(),
                Err(_) => vec!["--log-file".into(), "~/.local/state/panelin5k/receiver.log".into()],
            };
            let mut c = Command::new(&bin);
            c.args(&args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            // Its own session: it keeps running when this window closes.
            unsafe { std::os::unix::process::CommandExt::pre_exec(&mut c, || { libc::setsid(); Ok(()) }); }
            match c.spawn() { Ok(ch) => format!("Started {} (pid {})", bin.display(), ch.id()), Err(e) => format!("Could not start {}: {e}", bin.display()) }
        };
        let _ = tx.send(Msg::Note(note));
    });
}

fn run_note(cmd: &str, args: &[&str], ok: &str) -> String {
    match Command::new(cmd).args(args).output() {
        Ok(o) if o.status.success() => ok.to_string(),
        Ok(o) => format!("{cmd} {}: {}", args.join(" "), String::from_utf8_lossy(&o.stderr).trim()),
        Err(e) => format!("{cmd}: {e}"),
    }
}

fn open_log_file(u: &Rc<Ui>) {
    let home = std::env::var("HOME").unwrap_or_default();
    let path = u.log_file.borrow().clone().map(PathBuf::from).filter(|p| p.exists())
        .or_else(|| Some(PathBuf::from(&home).join(".local/state/panelin5k/receiver.log")).filter(|p| p.exists()));
    let note = match path {
        Some(p) => match Command::new("xdg-open").arg(&p).spawn() { Ok(_) => format!("Opened {}", p.display()), Err(e) => format!("xdg-open: {e}") },
        None => match Command::new("xdg-terminal-exec").args(["journalctl", "--user", "-f", "-u", UNIT]).spawn() {
            Ok(_) => "No log file; showing the service journal".into(),
            Err(_) => "No log file (start the receiver with --log-file), and no terminal to show the journal".into(),
        },
    };
    u.note.set_text(&note);
}

/// `panelin5k-system.sh preflight`: PANELIN5K_SYSTEM_SH, an installed copy, the repo checkout, or PATH.
fn system_script() -> Option<PathBuf> {
    let mut c: Vec<PathBuf> = std::env::var_os("PANELIN5K_SYSTEM_SH").map(PathBuf::from).into_iter().collect();
    if let Some(d) = exe_dir() {
        c.push(d.join("../share/panelin5k/install/panelin5k-system.sh"));
        c.push(d.join("../../../distro/omarchy/panelin5k-system.sh")); // linux/control/target/release
    }
    if let Some(h) = std::env::var_os("HOME") { c.push(PathBuf::from(h).join(".local/share/panelin5k/install/panelin5k-system.sh")); }
    c.into_iter().find(|p| p.is_file()).or_else(|| {
        let o = Command::new("sh").args(["-c", "command -v panelin5k-system.sh"]).output().ok()?;
        let p = String::from_utf8_lossy(&o.stdout).trim().to_string();
        (!p.is_empty()).then(|| PathBuf::from(p))
    })
}

fn run_verify(u: &Rc<Ui>) {
    let Some(script) = system_script() else { u.note.set_text("panelin5k-system.sh not found (set PANELIN5K_SYSTEM_SH or install Panelin5K)"); return };
    u.note.set_text(&format!("Running {} preflight…", script.display()));
    let tx = u.tx.clone();
    std::thread::spawn(move || {
        let out = match Command::new("bash").arg(&script).arg("preflight").stdin(Stdio::null()).output() {
            Ok(o) => format!("$ {} preflight   (exit {})\n\n{}{}", script.display(), o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)),
            Err(e) => format!("{}: {e}", script.display()),
        };
        let _ = tx.send(Msg::Verify(out));
    });
}

fn show_text_window(u: &Rc<Ui>, title: &str, text: &str) {
    let w = gtk::Window::builder().title(title).transient_for(&u.window).default_width(760).default_height(520).build();
    let tv = gtk::TextView::new();
    tv.set_editable(false);
    tv.set_monospace(true);
    tv.set_left_margin(10); tv.set_right_margin(10); tv.set_top_margin(10); tv.set_bottom_margin(10);
    // Drop ANSI colour codes from the script's output.
    let clean: String = { let mut s = String::new(); let mut esc = false; for c in text.chars() { if c == '\u{1b}' { esc = true; } else if esc { if c.is_ascii_alphabetic() { esc = false; } } else { s.push(c); } } s };
    tv.buffer().set_text(&clean);
    w.set_child(Some(&gtk::ScrolledWindow::builder().child(&tv).build()));
    w.present();
    u.note.set_text("");
}
