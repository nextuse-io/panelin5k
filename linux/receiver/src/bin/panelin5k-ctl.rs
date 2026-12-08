// SPDX-License-Identifier: GPL-3.0-only
//! `panelin5k-ctl`: the receiver's control socket from the command line, and the status source for the
//! Waybar module and the Omarchy shell. See `ctlsock` for the protocol.
use panelin5k_receiver::controls::{Hw, SystemHw};
use panelin5k_receiver::ctlsock::{client, parse_level};
use serde_json::{json, Value};
use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

const USAGE: &str = "usage: panelin5k-ctl [--socket PATH] [--json] COMMAND [ARGS]
  status                    receiver state, sender, refresh, updates/s, latency, audio, levels (default)
  subscribe                 status as JSON lines, on every change and once a second
  overlay on|off|toggle     the stats overlay on the receiver's screen (off by default)
  receiving on|off|toggle   accept senders, or end the session and refuse new ones (the daemon keeps running)
  files [on|off|toggle]     file exchange with the connected sender (drop folder); no argument: state and folder
  files open|path           open the drop folder in the file manager, or print its path
  files folder [PATH|default|--ask]   show or change the drop folder (kept; --ask prompts, for a terminal)
  mic on|off|toggle         send the iMac's microphone to the sender's virtual microphone (off by default)
  camera on|off|toggle      send the iMac's camera to the sender's virtual webcam (off by default)
  input on|off|toggle       the iMac's keyboard and mouse drive the sender (also Ctrl+Alt+Shift+Esc on the iMac)
  disconnect                end the current session
  workspace [WS]            move the receiver window: 3, special, special:NAME or NAME (saved); none: show
  brightness [V]            V: 0.4, 40%, +5%, -5%; works without the receiver too (same backlight path)
  volume [V] [mute|unmute|toggle-mute]
  peers                     paired senders
  forget ID|all             remove pairings
  quit                      stop the receiver
  waybar [--follow]         Waybar / Omarchy-shell custom module JSON (one line; --follow: a line per change)
  is running|receiving|overlay|files|connected|pairing
                            exit 0 if true, 1 if not (for menu conditions), no output
Socket: --socket, else $PANELIN5K_SOCK, else $XDG_RUNTIME_DIR/panelin5k.sock.
Exit status: 0 ok, 1 command failed, 2 usage, 3 receiver not running.";

/// Font Awesome / Nerd Font "terminal" glyph: the bar icon in every state (CSS colours it by class).
const ICON: &str = "\u{f120}";

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut sock: Option<PathBuf> = None;
    let mut as_json = false;
    while let Some(a) = args.first().cloned() {
        match a.as_str() {
            "--socket" => { args.remove(0); if args.is_empty() { usage() } sock = Some(args.remove(0).into()); }
            "--json" | "-j" => { args.remove(0); as_json = true; }
            "-h" | "--help" | "help" => { println!("{USAGE}"); return; }
            _ => break,
        }
    }
    if args.is_empty() { args.push("status".into()); }
    let cmd = args[0].clone();
    let rest = &args[1..];
    let code = match cmd.as_str() {
        "waybar" => waybar(sock.as_deref(), rest.iter().any(|a| a == "--follow" || a == "-f")),
        "subscribe" => subscribe(sock.as_deref()),
        "is" => is(sock.as_deref(), rest.first().map(String::as_str).unwrap_or_else(|| usage())),
        "files" if matches!(rest.first().map(String::as_str), Some("open" | "path")) => files_folder(sock.as_deref(), rest[0] == "open"),
        "files" if rest.first().map(String::as_str) == Some("folder") && rest.get(1).map(String::as_str) == Some("--ask") => files_folder_ask(sock.as_deref()),
        "status" => status(sock.as_deref(), as_json),
        "brightness" | "volume" => levels(sock.as_deref(), &cmd, rest, as_json),
        "overlay" | "receiving" | "input" | "files" | "mic" | "camera" | "disconnect" | "workspace" | "peers" | "forget" | "quit" | "ping" => simple(sock.as_deref(), &args, as_json),
        _ => usage(),
    };
    std::process::exit(code);
}

fn usage() -> ! { eprintln!("{USAGE}"); std::process::exit(2) }

fn line(args: &[String]) -> String { serde_json::to_string(&json!({ "cmd": args[0], "args": &args[1..] })).unwrap() }

fn not_running(e: &std::io::Error, as_json: bool) -> i32 {
    if as_json { println!("{}", json!({ "ok": false, "state": "stopped", "error": format!("receiver not running: {e}") })); }
    else { eprintln!("panelin5k-ctl: the receiver is not running ({e})"); }
    3
}

fn report(v: &Value, as_json: bool, human: impl FnOnce(&Value) -> String) -> i32 {
    let ok = v["ok"].as_bool().unwrap_or(false);
    if as_json { println!("{v}"); }
    else if ok { let s = human(v); if !s.is_empty() { println!("{s}"); } }
    else { eprintln!("panelin5k-ctl: {}", v["error"].as_str().unwrap_or("failed")); }
    if ok { 0 } else { 1 }
}

fn simple(sock: Option<&std::path::Path>, args: &[String], as_json: bool) -> i32 {
    match client::request(sock, &line(args)) {
        Ok(v) => report(&v, as_json, |v| match args[0].as_str() {
            "overlay" => format!("overlay {}", on(v["overlay"].as_bool())),
            "receiving" => format!("receiving {}", on(v["receiving"].as_bool())),
            "mic" | "camera" => { let k = args[0].as_str(); if v[k] == true { format!("the {k} is now sent to the sender (only while an app there uses it)") } else { format!("the {k} is not sent") } }
            "files" if args.get(1).map(String::as_str) == Some("folder") => format!("drop folder {}", v["drop_folder"].as_str().unwrap_or("?")),
            "files" => format!("file exchange {}, drop folder {}", if v["files"] == true { "on" } else { "off" }, v["drop_folder"].as_str().unwrap_or("?")),
            "input" => if v["input"] == true { "the keyboard and mouse now control the sender (Ctrl+Alt+Shift+Esc gives them back)".into() } else { "the keyboard and mouse are back on this computer".into() },
            "disconnect" => if v["disconnected"] == true { "disconnected".into() } else { "no sender connected".into() },
            "workspace" => match v.get("moved") {
                Some(Value::Bool(true)) => format!("moved to {}", v["workspace"].as_str().unwrap_or("?")),
                Some(_) => format!("saved {} (not moved now: {})", v["workspace"].as_str().unwrap_or("?"), v["note"].as_str().unwrap_or("")),
                None => format!("workspace {} (now {})", v["workspace"].as_str().unwrap_or("default"), v["workspace_now"].as_str().unwrap_or("-")),
            },
            "peers" => peers_text(v),
            "forget" => format!("forgot {} sender(s)", v["forgotten"]),
            "quit" => "receiver stopping".into(),
            _ => String::new(),
        }),
        Err(e) => not_running(&e, as_json),
    }
}

fn on(b: Option<bool>) -> &'static str { if b == Some(true) { "on" } else { "off" } }

fn peers_text(v: &Value) -> String {
    let list = v["peers"].as_array().cloned().unwrap_or_default();
    if list.is_empty() { return "no paired senders".into(); }
    list.iter().map(|p| format!("{}  {}{}{}", p["id"].as_str().unwrap_or("?"), p["name"].as_str().unwrap_or("(name not seen yet)"),
        p["last_seen"].as_u64().map(|t| format!("  last seen {}", ago(t))).unwrap_or_default(),
        if p["connected"] == true { "  [connected]" } else { "" })).collect::<Vec<_>>().join("\n")
}

fn ago(t: u64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let d = now.saturating_sub(t);
    match d { 0..=59 => format!("{d} s ago"), 60..=3599 => format!("{} min ago", d / 60), 3600..=86399 => format!("{} h ago", d / 3600), _ => format!("{} days ago", d / 86400) }
}

fn f(v: &Value, k: &str) -> Option<f64> { v.get(k).and_then(Value::as_f64) }
fn pct(x: Option<f64>) -> String { x.map_or("-".into(), |x| format!("{:.0}%", x * 100.0)) }

pub fn status_text(v: &Value) -> String {
    let name = v["name"].as_str().unwrap_or("receiver");
    let sender = v["sender"]["name"].as_str();
    let mut out = match v["state"].as_str().unwrap_or("?") {
        "off" => format!("Panelin5K \"{name}\": receiving is OFF"),
        "pairing" => format!("Panelin5K \"{name}\": PAIRING with {}, code {}", v["pairing"]["sender"].as_str().unwrap_or("?"), v["pairing"]["code"].as_str().unwrap_or("?")),
        "connected" => format!("Panelin5K \"{name}\": connected to {}", sender.unwrap_or("?")),
        s => format!("Panelin5K \"{name}\": {s}, waiting for a sender"),
    };
    if let Some(h) = v["system_hint"].as_str() { out += &format!("\n  ! {h}"); }
    if let Some(h) = v["link_hint"].as_str() { out += &format!("\n  ! {h}"); }
    if v["state"] == "connected" {
        out += &format!("\n  display {:.2} Hz, {:.1} updates/s, recv->present {:.1} / {:.1} ms (p50/p95), {:.2} Gbit/s",
            f(v, "refresh_hz").unwrap_or(0.0), f(v, "updates_per_s").unwrap_or(0.0), f(v, "recv_to_present_ms_p50").unwrap_or(0.0),
            f(v, "recv_to_present_ms_p95").unwrap_or(0.0), f(v, "gbit_s").unwrap_or(0.0));
        let a = &v["audio"];
        if a.is_object() {
            out += &if a["playing"] == true {
                format!("\n  audio: playing, ~{:.0} ms delay, {} underruns, {} drops, {} gaps", f(a, "delay_ms").unwrap_or(0.0), a["underruns"], a["drops"], a["gaps"])
            } else { format!("\n  audio: off ({} packets)", a["packets"]) };
        }
    }
    out += &format!("\n  overlay {}, receiving {}, workspace {} (now {})", on(v["overlay"].as_bool()), on(v["receiving"].as_bool()),
        v["workspace"].as_str().unwrap_or("default"), v["workspace_now"].as_str().unwrap_or("-"));
    if v["input"]["available"] == true { out += &format!("\n  keyboard and mouse control of the sender: {}", if v["input"]["on"] == true { "ON" } else { "available (input on)" }); }
    for k in ["mic", "camera"] {
        if v[k]["available"] == true { out += &format!("\n  {k}: {}", if v[k]["live"] == true { "LIVE (sending)" } else if v[k]["on"] == true { "on (sends when an app on the sender uses it)" } else { "off" }); }
    }
    let vol = &v["volume"];
    out += &format!("\n  brightness {}, volume {}{}", pct(f(v, "brightness")), pct(f(vol, "value")), if vol["muted"] == true { " (muted)" } else { "" });
    out += &format!("\n  {} paired sender(s); {} backend, listening on {}, pid {}", v["peers"], v["backend"].as_str().unwrap_or("?"), v["listen"].as_str().unwrap_or("?"), v["pid"]);
    out
}

fn status(sock: Option<&std::path::Path>, as_json: bool) -> i32 {
    match client::request(sock, "status") {
        Ok(v) => report(&v, as_json, status_text),
        Err(e) => not_running(&e, as_json),
    }
}

/// Brightness and volume go through the receiver when it runs (so the Mac's sliders follow); without it,
/// straight to the same backlight (logind) and sink (wpctl) paths.
fn levels(sock: Option<&std::path::Path>, cmd: &str, rest: &[String], as_json: bool) -> i32 {
    let mut args = vec![cmd.to_string()];
    args.extend_from_slice(rest);
    match client::request(sock, &line(&args)) {
        Ok(v) => report(&v, as_json, |v| if cmd == "brightness" { format!("brightness {}", pct(f(v, "brightness"))) } else {
            format!("volume {}{}", pct(f(&v["volume"], "value")), if v["volume"]["muted"] == true { " (muted)" } else { "" }) }),
        Err(_) => {
            let hw = SystemHw::new(None);
            let r: Result<Value, String> = if cmd == "brightness" {
                match rest.first() {
                    None => Ok(json!({ "ok": true, "brightness": hw.brightness() })),
                    Some(a) => parse_level(a, hw.brightness()).and_then(|x| hw.set_brightness(x).map(|_| json!({ "ok": true, "brightness": x }))),
                }
            } else {
                let cur = hw.volume();
                let (mut l, mut m) = (cur.map(|c| c.0), cur.is_some_and(|c| c.1));
                let mut res = Ok(());
                for a in rest {
                    match a.as_str() { "mute" => m = true, "unmute" => m = false, "toggle-mute" => m = !m,
                        x => match parse_level(x, cur.map(|c| c.0)) { Ok(v) => l = Some(v), Err(e) => res = Err(e) } }
                }
                res.and_then(|_| match (rest.is_empty(), l) {
                    (true, _) => Ok(json!({ "ok": true, "volume": cur.map(|(v, m)| json!({ "value": v, "muted": m })) })),
                    (false, Some(x)) => hw.set_volume(x, m).map(|_| json!({ "ok": true, "volume": { "value": x, "muted": m } })),
                    (false, None) => Err("current volume unknown".into()),
                })
            };
            let v = r.unwrap_or_else(|e| json!({ "ok": false, "error": e }));
            report(&v, as_json, |v| if cmd == "brightness" { format!("brightness {}", pct(f(v, "brightness"))) } else { format!("volume {}", pct(f(&v["volume"], "value"))) })
        }
    }
}

/// `files folder --ask`: asks for the folder on the terminal (gum when there is one), then sets it. For the panels, which run
/// this in a floating terminal. An empty answer leaves the folder alone.
fn files_folder_ask(sock: Option<&std::path::Path>) -> i32 {
    let v = match client::request(sock, "files folder") { Ok(v) => v, Err(e) => return not_running(&e, false) };
    let cur = v["drop_folder"].as_str().unwrap_or("").to_string();
    if v["folder_locked"] == true { eprintln!("The drop folder is fixed by --files-root: {cur}"); return 1; }
    let typed = if std::process::Command::new("gum").arg("--version").output().is_ok() {
        std::process::Command::new("gum").args(["input", "--value", &cur, "--width", "80", "--header", "Panelin5K: drop folder (a full path, or 'default')"])
            .stdin(std::process::Stdio::inherit()).stderr(std::process::Stdio::inherit()).output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
    } else {
        eprint!("Panelin5K drop folder [{cur}] (a full path, or 'default'): ");
        let mut l = String::new();
        let _ = std::io::stdin().read_line(&mut l);
        l.trim().to_string()
    };
    if typed.is_empty() || typed == cur { println!("Unchanged: {cur}"); return 0; }
    match client::request(sock, &line(&["files".into(), "folder".into(), typed])) {
        Ok(v) => { let ok = v["ok"] == true; if ok { println!("Drop folder: {}", v["drop_folder"].as_str().unwrap_or("?")); } else { eprintln!("{}", v["error"].as_str().unwrap_or("failed")); } if ok { 0 } else { 1 } }
        Err(e) => not_running(&e, false),
    }
}

/// `files open|path`: the drop folder is asked of the receiver, then opened here (the file manager runs in this session).
fn files_folder(sock: Option<&std::path::Path>, open: bool) -> i32 {
    let v = match client::request(sock, "files") { Ok(v) => v, Err(e) => return not_running(&e, false) };
    let Some(folder) = v["drop_folder"].as_str() else { eprintln!("the receiver did not name a drop folder"); return 1 };
    if !open { println!("{folder}"); return 0; }
    let _ = std::fs::create_dir_all(folder);
    match std::process::Command::new("xdg-open").arg(folder).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn() {
        Ok(_) => 0,
        Err(e) => { eprintln!("cannot open {folder}: {e}"); 1 }
    }
}

fn is(sock: Option<&std::path::Path>, what: &str) -> i32 {
    let v = client::request(sock, "status").ok();
    let t = match (what, &v) {
        (_, None) => false,
        ("running", Some(_)) => true,
        ("receiving" | "overlay", Some(v)) => v[what] == true,
        ("files", Some(v)) => v["files"]["on"] == true,
        ("connected" | "pairing", Some(v)) => v["state"] == what,
        _ => usage(),
    };
    if t { 0 } else { 1 }
}

fn subscribe(sock: Option<&std::path::Path>) -> i32 {
    let mut c = match client::connect(sock) { Ok(c) => c, Err(e) => return not_running(&e, true) };
    if let Err(e) = c.set_timeout(None).and_then(|_| c.request("subscribe")).map(|v| println!("{v}")) { eprintln!("panelin5k-ctl: {e}"); return 1; }
    loop {
        match c.next() {
            Ok(v) => { println!("{v}"); if std::io::stdout().flush().is_err() { return 0; } }
            Err(_) => return 0,
        }
    }
}

/// Waybar `custom` module JSON (`return-type: json`); the Omarchy shell's command modules read the same.
pub fn waybar_json(v: Option<&Value>) -> Value {
    let Some(v) = v else {
        return json!({ "text": ICON, "alt": "stopped", "class": "stopped",
            "tooltip": "Panelin5K: the receiver is not running\nRight-click: Panelin5K Control" });
    };
    let state = v["state"].as_str().unwrap_or("idle");
    let name = v["name"].as_str().unwrap_or("receiver");
    let levels = format!("Brightness {}  Volume {}", pct(f(v, "brightness")), pct(f(&v["volume"], "value")));
    let hints = "Click: receiving on/off  Right-click: Panelin5K Control  Scroll: brightness";
    let (text, tooltip) = match state {
        "off" => (ICON.to_string(), format!("Panelin5K \"{name}\": receiving is off\n{levels}\n{hints}")),
        "pairing" => {
            let code = v["pairing"]["code"].as_str().unwrap_or("");
            let spaced = if code.len() == 6 { format!("{} {}", &code[..3], &code[3..]) } else { code.to_string() };
            (format!("{ICON} {spaced}"), format!("Panelin5K: pairing with {}\nCode {spaced}: compare it on the Mac\n{hints}", v["pairing"]["sender"].as_str().unwrap_or("?")))
        }
        "connected" => {
            let a = &v["audio"];
            let audio = if a["playing"] == true { format!("\nAudio ~{:.0} ms", f(a, "delay_ms").unwrap_or(0.0)) } else { String::new() };
            (ICON.to_string(), format!("Panelin5K: {}\n{:.2} Hz, {:.0} updates/s\nLatency {:.1} / {:.1} ms (p50/p95)\n{:.2} Gbit/s{audio}\nOverlay {}\n{levels}\n{hints}",
                v["sender"]["name"].as_str().unwrap_or("?"), f(v, "refresh_hz").unwrap_or(0.0), f(v, "updates_per_s").unwrap_or(0.0),
                f(v, "recv_to_present_ms_p50").unwrap_or(0.0), f(v, "recv_to_present_ms_p95").unwrap_or(0.0), f(v, "gbit_s").unwrap_or(0.0), on(v["overlay"].as_bool())))
        }
        _ => (ICON.to_string(), format!("Panelin5K \"{name}\": waiting for a Mac\n{levels}\n{hints}")),
    };
    json!({ "text": text, "alt": state, "class": state, "tooltip": tooltip })
}

fn waybar(sock: Option<&std::path::Path>, follow: bool) -> i32 {
    if !follow {
        let v = client::request(sock, "status").ok();
        println!("{}", waybar_json(v.as_ref()));
        return 0;
    }
    let mut last = String::new();
    let mut emit = |v: Option<&Value>| -> bool {
        let s = waybar_json(v).to_string();
        if s != last { println!("{s}"); last = s; }
        std::io::stdout().flush().is_ok()
    };
    loop {
        match client::connect(sock).and_then(|mut c| { c.set_timeout(Some(Duration::from_secs(5)))?; let first = c.request("subscribe")?; Ok((c, first)) }) {
            Ok((mut c, first)) => {
                if !emit(Some(&first)) { return 0; }
                while let Ok(v) = c.next() { if !emit(Some(&v)) { return 0; } }
            }
            Err(_) => {}
        }
        if !emit(None) { return 0; }
        std::thread::sleep(Duration::from_secs(2));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn waybar_states() {
        let w = waybar_json(None);
        assert_eq!(w["class"], "stopped");
        let w = waybar_json(Some(&json!({ "state": "pairing", "pairing": { "sender": "HAL", "code": "123456" } })));
        assert_eq!(w["class"], "pairing");
        assert!(w["text"].as_str().unwrap().ends_with("123 456"));
        let w = waybar_json(Some(&json!({ "state": "connected", "sender": { "name": "HAL3000" }, "refresh_hz": 59.98, "updates_per_s": 35.0,
            "recv_to_present_ms_p50": 16.9, "recv_to_present_ms_p95": 29.8, "gbit_s": 3.2, "overlay": false, "brightness": 0.5 })));
        assert_eq!(w["class"], "connected");
        let t = w["tooltip"].as_str().unwrap();
        assert!(t.contains("HAL3000") && t.contains("16.9 / 29.8 ms") && t.contains("59.98 Hz") && t.contains("Brightness 50%"), "{t}");
        assert!(status_text(&json!({ "state": "off", "name": "iMac" })).contains("OFF"));
    }
}
