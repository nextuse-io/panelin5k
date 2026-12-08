// SPDX-License-Identifier: GPL-3.0-only
//! Panelin5K tray icon: a StatusNotifierItem for the receiver, for any desktop whose bar hosts
//! tray icons (Noctalia, KDE, Waybar's tray, GNOME with the AppIndicator extension, ...). It only talks to the
//! daemon through the control socket (`subscribe`, then the same commands as `panelin5k-ctl`), so the receiver
//! itself is unchanged and the tray can start before it or outlive it.
//!
//! Icon: click opens Panelin5K Control, middle click toggles the stats overlay, scrolling changes the brightness.
//! A small coloured dot shows the state: green connected, amber pairing, grey waiting, red receiver not running.
use ksni::menu::{CheckmarkItem, MenuItem, StandardItem};
use ksni::{Category, Icon, Orientation, Status, ToolTip, Tray, TrayMethods};
use panelin5k_receiver::ctlsock::client;
use serde_json::{json, Value};
use std::process::{Command, Stdio};
use std::time::Duration;

/// What the icon and menu show, taken from a `status` answer. `None` in the tray: the receiver is not running.
#[derive(Clone, Debug, PartialEq, Default)]
struct View {
    state: String,
    sender: String,
    pairing_sender: String,
    pairing_code: String,
    receiving: bool,
    overlay: bool,
    /// This keyboard and mouse driving the connected sender: whether the sender accepts it, and whether it is on.
    input_available: bool,
    input_on: bool,
    hz: u32,
    /// File exchange with the connected sender and the drop folder the receiver watches.
    files: bool,
    drop_folder: String,
    folder_locked: bool,
}

fn view(v: &Value) -> View {
    let s = |p: &Value| p.as_str().unwrap_or("").to_string();
    View {
        state: s(&v["state"]),
        sender: s(&v["sender"]["name"]),
        pairing_sender: s(&v["pairing"]["sender"]),
        pairing_code: s(&v["pairing"]["code"]),
        receiving: v["receiving"].as_bool().unwrap_or(true),
        overlay: v["overlay"].as_bool().unwrap_or(false),
        input_available: v["input"]["available"].as_bool().unwrap_or(false),
        input_on: v["input"]["on"].as_bool().unwrap_or(false),
        hz: v["refresh_hz"].as_f64().map(|h| h.round() as u32).unwrap_or(0),
        files: v["files"]["on"].as_bool().unwrap_or(false),
        drop_folder: s(&v["files"]["drop_folder"]),
        folder_locked: v["files"]["folder_locked"].as_bool().unwrap_or(false),
    }
}

/// One line for the menu header and the tooltip.
fn describe(v: Option<&View>) -> String {
    let Some(v) = v else { return "The receiver is not running".into() };
    match v.state.as_str() {
        "connected" => {
            let who = if v.sender.is_empty() { "a sender".to_string() } else { v.sender.clone() };
            if v.hz > 0 { format!("Connected to {who}, {} Hz", v.hz) } else { format!("Connected to {who}") }
        }
        "pairing" => format!("Pairing with {}: code {}", v.pairing_sender, v.pairing_code),
        "off" => "Receiving is off".into(),
        _ => "Waiting for a sender".into(),
    }
}

/// Colour of the state dot (RGB), None: no dot.
fn dot_colour(v: Option<&View>) -> Option<[u8; 3]> {
    match v.map(|v| v.state.as_str()) {
        None => Some([0xe5, 0x48, 0x4d]),                // red: the receiver is not running
        Some("connected") => Some([0x30, 0xc4, 0x6a]),   // green
        Some("pairing") => Some([0xf5, 0xa6, 0x23]),     // amber
        Some("off") => Some([0x6b, 0x72, 0x80]),         // dark grey
        Some(_) => Some([0xa0, 0xa6, 0xb0]),             // light grey: idle
    }
}

/// A 32x32 ARGB32 overlay with a dot in the lower right corner (for hosts that draw overlays).
fn dot_icon(rgb: [u8; 3]) -> Icon {
    const N: i32 = 32;
    let (cx, cy, r) = (23.0f32, 23.0f32, 8.0f32);
    let mut data = Vec::with_capacity((N * N * 4) as usize);
    for y in 0..N {
        for x in 0..N {
            let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
            let px: [u8; 4] = if d <= r - 1.5 { [0xff, rgb[0], rgb[1], rgb[2]] }   // fill
                else if d <= r { [0xff, 0x20, 0x20, 0x20] }                          // dark rim, so it shows on any bar
                else { [0, 0, 0, 0] };
            data.extend_from_slice(&px);
        }
    }
    Icon { width: N, height: N, data }
}

/// A command for the receiver on its own thread (a menu click must not block the tray).
fn ctl(cmd: &'static str) {
    std::thread::spawn(move || { let _ = client::request(None, cmd); });
}

/// `panelin5k-control` next to this binary, else from PATH.
fn open_control() {
    let sibling = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("panelin5k-control"))).filter(|p| p.exists());
    let _ = Command::new(sibling.unwrap_or_else(|| "panelin5k-control".into()))
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
}

/// The drop folder in the file manager (made first if it does not exist yet).
fn open_drop_folder(dir: String) {
    if dir.is_empty() { return; }
    let _ = std::fs::create_dir_all(&dir);
    let _ = Command::new("xdg-open").arg(&dir).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
}

/// Asks for another drop folder with zenity or kdialog (whichever is installed) and tells the receiver; without
/// either, Panelin5K Control has the folder dialog.
fn change_drop_folder(current: String) {
    std::thread::spawn(move || {
        let ask = |prog: &str, args: &[&str]| Command::new(prog).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()
            .filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).filter(|s| !s.is_empty());
        let start = format!("{}/", current.trim_end_matches('/'));
        let picked = if Command::new("zenity").arg("--version").output().is_ok() {
            ask("zenity", &["--file-selection", "--directory", "--title=Panelin5K drop folder", &format!("--filename={start}")])
        } else if Command::new("kdialog").arg("--version").output().is_ok() {
            ask("kdialog", &["--getexistingdirectory", &start, "--title", "Panelin5K drop folder"])
        } else { open_control(); return };
        if let Some(p) = picked {
            let _ = client::request(None, &json!({ "cmd": "files", "args": ["folder", p] }).to_string());
        }
    });
}

fn start_receiver() {
    let _ = Command::new("systemctl").args(["--user", "start", "panelin5k-receiver.service"]).status();
}

struct PanelinTray { view: Option<View> }

impl Tray for PanelinTray {
    fn id(&self) -> String { "panelin5k-tray".into() }
    fn title(&self) -> String { "Panelin5K".into() }
    fn category(&self) -> Category { Category::Hardware }
    fn status(&self) -> Status {
        if self.view.as_ref().is_some_and(|v| v.state == "pairing") { Status::NeedsAttention } else { Status::Active }
    }
    fn icon_name(&self) -> String { "panelin5k".into() }
    fn attention_icon_name(&self) -> String { "panelin5k".into() }
    fn overlay_icon_pixmap(&self) -> Vec<Icon> { dot_colour(self.view.as_ref()).map(|c| vec![dot_icon(c)]).unwrap_or_default() }
    fn tool_tip(&self) -> ToolTip {
        ToolTip { title: "Panelin5K".into(), description: describe(self.view.as_ref()), ..Default::default() }
    }
    fn activate(&mut self, _x: i32, _y: i32) { open_control(); }
    fn secondary_activate(&mut self, _x: i32, _y: i32) { ctl("overlay toggle"); }
    fn scroll(&mut self, delta: i32, _o: Orientation) {
        if delta > 0 { ctl("brightness +5%") } else if delta < 0 { ctl("brightness -5%") }
    }
    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut m: Vec<MenuItem<Self>> = vec![
            StandardItem { label: describe(self.view.as_ref()), enabled: false, ..Default::default() }.into(),
            MenuItem::Separator,
        ];
        match &self.view {
            None => m.push(StandardItem { label: "Start receiver".into(), activate: Box::new(|_| { std::thread::spawn(start_receiver); }), ..Default::default() }.into()),
            Some(v) => {
                m.push(CheckmarkItem { label: "Receiving".into(), checked: v.receiving, activate: Box::new(|t: &mut Self| {
                    if let Some(v) = t.view.as_mut() { v.receiving = !v.receiving }
                    ctl("receiving toggle")
                }), ..Default::default() }.into());
                m.push(CheckmarkItem { label: "Stats overlay".into(), checked: v.overlay, activate: Box::new(|t: &mut Self| {
                    if let Some(v) = t.view.as_mut() { v.overlay = !v.overlay }
                    ctl("overlay toggle")
                }), ..Default::default() }.into());
                m.push(MenuItem::Separator);
                m.push(CheckmarkItem { label: "Keyboard and mouse control the Mac".into(), checked: v.input_on, enabled: v.input_available,
                    activate: Box::new(|t: &mut Self| {
                        if let Some(v) = t.view.as_mut() { v.input_on = !v.input_on }
                        ctl("input toggle")
                    }), ..Default::default() }.into());
                m.push(MenuItem::Separator);
                m.push(CheckmarkItem { label: "Exchange files".into(), checked: v.files, enabled: v.state == "connected",
                    activate: Box::new(|t: &mut Self| {
                        if let Some(v) = t.view.as_mut() { v.files = !v.files }
                        ctl("files toggle")
                    }), ..Default::default() }.into());
                m.push(StandardItem { label: "Open drop folder".into(), enabled: !v.drop_folder.is_empty(),
                    activate: Box::new(|t: &mut Self| { if let Some(v) = &t.view { open_drop_folder(v.drop_folder.clone()) } }),
                    ..Default::default() }.into());
                m.push(StandardItem { label: "Change drop folder…".into(), enabled: !v.drop_folder.is_empty() && !v.folder_locked,
                    activate: Box::new(|t: &mut Self| { if let Some(v) = &t.view { change_drop_folder(v.drop_folder.clone()) } }),
                    ..Default::default() }.into());
                m.push(MenuItem::Separator);
                m.push(StandardItem { label: "Disconnect".into(), enabled: v.state == "connected" || v.state == "pairing",
                    activate: Box::new(|_| ctl("disconnect")), ..Default::default() }.into());
            }
        }
        m.push(MenuItem::Separator);
        m.push(StandardItem { label: "Open Panelin5K Control".into(), activate: Box::new(|_| open_control()), ..Default::default() }.into());
        m.push(StandardItem { label: "Quit tray icon".into(), activate: Box::new(|_| std::process::exit(0)), ..Default::default() }.into());
        m
    }
}

/// Follows the receiver's `subscribe` stream; sends `None` while it is not reachable and retries every 2 s.
fn subscriber(tx: tokio::sync::mpsc::UnboundedSender<Option<Value>>) {
    loop {
        if let Ok(mut c) = client::connect(None) {
            let _ = c.set_timeout(Some(Duration::from_secs(5)));   // the receiver pushes at least once a second
            if let Ok(first) = c.request("subscribe") {
                if first["ok"] == true && tx.send(Some(first)).is_err() { return; }
                while let Ok(v) = c.next() { if tx.send(Some(v)).is_err() { return; } }
            }
        }
        if tx.send(None).is_err() { return; }
        std::thread::sleep(Duration::from_secs(2));
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    std::thread::spawn(move || subscriber(tx));
    // assume_sni_available: start even if the bar's tray is not up yet; the icon appears when it is.
    let handle = match (PanelinTray { view: None }).assume_sni_available(true).spawn().await {
        Ok(h) => h,
        Err(e) => { eprintln!("panelin5k-tray: cannot register on the session bus: {e}"); std::process::exit(1) }
    };
    let mut shown: Option<Option<View>> = None;
    while let Some(msg) = rx.recv().await {
        let next = msg.filter(|v| v["ok"] == true).map(|v| view(&v));
        if shown.as_ref() == Some(&next) { continue; }          // only real changes go to the bar
        shown = Some(next.clone());
        if handle.update(|t| t.view = next).await.is_none() { eprintln!("panelin5k-tray: the tray service stopped"); std::process::exit(1) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn view_reads_the_status_answer() {
        let v = view(&json!({ "ok": true, "state": "connected", "sender": { "id": "x", "name": "Mac mini" }, "receiving": true,
                              "overlay": true, "refresh_hz": 59.98 }));
        assert_eq!((v.state.as_str(), v.sender.as_str(), v.overlay, v.hz), ("connected", "Mac mini", true, 60));
        assert_eq!(describe(Some(&v)), "Connected to Mac mini, 60 Hz");
    }

    #[test]
    fn view_reads_the_keyboard_and_mouse_state() {
        let v = view(&json!({ "ok": true, "state": "connected", "input": { "available": true, "on": true } }));
        assert_eq!((v.input_available, v.input_on), (true, true));
        let v = view(&json!({ "ok": true, "state": "idle" }));
        assert_eq!((v.input_available, v.input_on), (false, false), "an old receiver without the field");
    }

    #[test]
    fn view_reads_the_file_exchange_state() {
        let v = view(&json!({ "ok": true, "state": "connected", "files": { "on": true, "drop_folder": "/home/x/Desktop/Panelin5K Drop" } }));
        assert_eq!((v.files, v.drop_folder.as_str()), (true, "/home/x/Desktop/Panelin5K Drop"));
        let v = view(&json!({ "ok": true, "state": "idle" }));
        assert_eq!((v.files, v.drop_folder.as_str()), (false, ""), "an old receiver without the field");
    }

    #[test]
    fn texts_for_each_state() {
        assert_eq!(describe(None), "The receiver is not running");
        let mut v = View { state: "idle".into(), ..Default::default() };
        assert_eq!(describe(Some(&v)), "Waiting for a sender");
        v.state = "off".into();
        assert_eq!(describe(Some(&v)), "Receiving is off");
        v = View { state: "pairing".into(), pairing_sender: "Mac mini".into(), pairing_code: "123456".into(), ..Default::default() };
        assert_eq!(describe(Some(&v)), "Pairing with Mac mini: code 123456");
    }

    #[test]
    fn the_dot_is_a_32_pixel_argb_image_with_the_state_colour() {
        let i = dot_icon([1, 2, 3]);
        assert_eq!((i.width, i.height, i.data.len()), (32, 32, 32 * 32 * 4));
        let centre = ((23 * 32 + 23) * 4) as usize;
        assert_eq!(&i.data[centre..centre + 4], &[0xff, 1, 2, 3]);
        assert_eq!(&i.data[0..4], &[0, 0, 0, 0], "transparent away from the dot");
        assert_ne!(dot_colour(None), dot_colour(Some(&View { state: "connected".into(), ..Default::default() })));
    }

    #[test]
    fn pairing_asks_for_attention() {
        let t = PanelinTray { view: Some(View { state: "pairing".into(), ..Default::default() }) };
        assert!(matches!(t.status(), Status::NeedsAttention));
        let t = PanelinTray { view: None };
        assert!(matches!(t.status(), Status::Active));
    }
}
