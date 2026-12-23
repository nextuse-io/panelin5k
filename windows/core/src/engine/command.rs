// SPDX-License-Identifier: GPL-3.0-only
//! The engine's command set . Same names as the Linux sender's control socket
//! (`linux/sender/src/ctl.rs`) where they overlap. A command arrives as a line of words (`connect ID`) or as JSON
//! (`{"cmd":"connect","id":"..."}` / `{"cmd":"connect","args":["..."]}`).
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toggle { On, Off, Toggle, Query }

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Level { Abs(f64), Rel(f64) }

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Status,
    Peers,
    /// Look for receivers again now.
    Rescan,
    /// `connect [ID] [pair] [files]`: no id = the preferred or the first paired receiver; `pair` = pair again;
    /// `files` = a session for file exchange only (no screen).
    Connect { id: Option<String>, pair: bool, files_only: bool },
    Disconnect,
    /// `sending on|off|toggle`: off ends the session and does not reconnect (`connect`/`disconnect` are the short forms).
    Sending(Toggle),
    AutoConnect(Toggle),
    Pair(String),
    PairCancel,
    Forget(String),
    Input(Toggle),
    Files(Toggle),
    /// `sound [on|off|toggle]`: the system audio goes to the receiver (default on).
    Sound(Toggle),
    FilesFolder(Option<String>),
    Brightness(Level),
    Volume { level: Option<Level>, mute: Option<bool> },
    /// `resolution [WxH]`: the "looks like" size of the virtual display (a display scale); no value reports the choices.
    Resolution(Option<String>),
    /// `position [right|left|above|below]`: where the virtual display sits next to the main screen.
    Position(Option<String>),
    /// `power suspend|resume`: what the app sends when the PC goes to sleep or wakes (and a way to test it).
    Power(crate::power::PowerEvent),
    /// Settings of later phases and features (`mic`, `camera`): parsed, answered "not implemented yet" unless an extension handles them.
    Later(String, Vec<String>),
    Settings,
    /// A command word the engine does not know: an [`super::Extension`] may handle it (on the caller's thread, so it may use the network).
    Other { name: String, args: Vec<String> },
    Quit,
}

pub const HELP: &str = "status | peers | rescan | settings | connect [ID] [pair] [files] | disconnect | sending on|off|toggle | autoconnect [on|off|toggle] | pair CODE | pair cancel | forget ID|all | input [on|off|toggle] | files [on|off|toggle] | sound [on|off|toggle] | files folder [PATH|default] | brightness V | volume [V] [mute|unmute] | resolution [WxH] | position [right|left|above|below] | power suspend|resume | quit";

fn toggle(a: Option<&str>) -> Result<Toggle, String> {
    match a.map(|s| s.to_ascii_lowercase()).as_deref() {
        None | Some("") => Ok(Toggle::Query),
        Some("on" | "true" | "1" | "yes") => Ok(Toggle::On),
        Some("off" | "false" | "0" | "no") => Ok(Toggle::Off),
        Some("toggle") => Ok(Toggle::Toggle),
        Some(o) => Err(format!("expected on, off or toggle, got {o}")),
    }
}

/// `0.4`, `40%`, `+5%`, `-0.05`.
pub fn level(s: &str) -> Result<Level, String> {
    let bad = || format!("not a level: {s}");
    let (t, pct) = match s.strip_suffix('%') { Some(t) => (t, true), None => (s, false) };
    let rel = t.starts_with('+') || t.starts_with('-');
    let v: f64 = t.trim_start_matches('+').parse().map_err(|_| bad())?;
    let v = if pct { v / 100.0 } else { v };
    if !v.is_finite() { return Err(bad()); }
    Ok(if rel { Level::Rel(v) } else { Level::Abs(v.clamp(0.0, 1.0)) })
}

/// Turns a line or a JSON object into a command.
pub fn parse(input: &str) -> Result<Command, String> {
    let t = input.trim();
    let (name, args): (String, Vec<String>) = if t.starts_with('{') {
        let v: Value = serde_json::from_str(t).map_err(|e| format!("bad JSON: {e}"))?;
        let name = v.get("cmd").and_then(Value::as_str).ok_or("missing \"cmd\"")?.to_string();
        let as_s = |x: &Value| match x { Value::String(s) => Some(s.clone()), Value::Bool(b) => Some(if *b { "on" } else { "off" }.into()),
            Value::Number(n) => Some(n.to_string()), _ => None };
        let args = match v.get("args").and_then(Value::as_array) {
            Some(a) => a.iter().filter_map(as_s).collect(),
            None => ["id", "code", "value", "path", "mode", "on"].iter().filter_map(|k| v.get(*k).and_then(as_s)).collect(),
        };
        (name, args)
    } else {
        let mut w = t.split_whitespace().map(str::to_string);
        (w.next().unwrap_or_default(), w.collect())
    };
    from_words(&name.to_ascii_lowercase(), &args)
}

fn from_words(name: &str, args: &[String]) -> Result<Command, String> {
    let a0 = args.first().map(String::as_str);
    Ok(match name {
        "" | "status" => Command::Status,
        "peers" => Command::Peers,
        "rescan" | "refresh" => Command::Rescan,
        "settings" => Command::Settings,
        "connect" => Command::Connect { id: args.iter().find(|a| *a != "pair" && *a != "files").cloned(), pair: args.iter().any(|a| a == "pair"), files_only: args.iter().any(|a| a == "files") },
        "disconnect" => Command::Disconnect,
        "sending" => match toggle(a0)? {
            Toggle::On => Command::Connect { id: None, pair: false, files_only: false },
            Toggle::Off => Command::Disconnect,
            t => Command::Sending(t),
        },
        "autoconnect" => Command::AutoConnect(toggle(a0)?),
        "pair" => match a0 {
            Some("cancel") => Command::PairCancel,
            Some(code) => Command::Pair(code.to_string()),
            None => return Err("pair needs the code shown on the receiver".into()),
        },
        "forget" => Command::Forget(a0.ok_or("forget needs an id or all")?.to_string()),
        "input" => Command::Input(toggle(a0)?),
        "files" => match a0 {
            Some("folder") => Command::FilesFolder(match args.get(1).map(String::as_str) { None => None, Some("default") => Some(String::new()), Some(_) => Some(args[1..].join(" ")) }),
            _ => Command::Files(toggle(a0)?),
        },
        "sound" => Command::Sound(toggle(a0)?),
        "brightness" => Command::Brightness(level(a0.ok_or("brightness needs a value")?)?),
        "volume" => {
            let mut c = Command::Volume { level: None, mute: None };
            for a in args {
                if let Command::Volume { level: l, mute } = &mut c {
                    match a.as_str() { "mute" => *mute = Some(true), "unmute" => *mute = Some(false), v => *l = Some(level(v)?) }
                }
            }
            c
        }
        "resolution" => Command::Resolution(a0.map(str::to_string)),
        "position" => Command::Position(a0.map(str::to_string)),
        "power" => match a0 {
            Some("suspend") => Command::Power(crate::power::PowerEvent::Suspend),
            Some("resume") => Command::Power(crate::power::PowerEvent::Resume),
            _ => return Err("power needs suspend or resume".into()),
        },
        "mic" | "camera" | "display" => Command::Later(name.to_string(), args.to_vec()),
        "quit" | "exit" => Command::Quit,
        o => Command::Other { name: o.to_string(), args: args.to_vec() },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_and_json_give_the_same_commands() {
        assert_eq!(parse("status").unwrap(), Command::Status);
        assert_eq!(parse("").unwrap(), Command::Status);
        assert_eq!(parse("connect abc-1").unwrap(), Command::Connect { id: Some("abc-1".into()), pair: false, files_only: false });
        assert_eq!(parse(r#"{"cmd":"connect","id":"abc-1"}"#).unwrap(), Command::Connect { id: Some("abc-1".into()), pair: false, files_only: false });
        assert_eq!(parse(r#"{"cmd":"connect","args":["abc-1","pair"]}"#).unwrap(), Command::Connect { id: Some("abc-1".into()), pair: true, files_only: false });
        assert_eq!(parse("connect").unwrap(), Command::Connect { id: None, pair: false, files_only: false });
        assert_eq!(parse("sending on").unwrap(), Command::Connect { id: None, pair: false, files_only: false });
        assert_eq!(parse("sending off").unwrap(), Command::Disconnect);
        assert_eq!(parse("sending toggle").unwrap(), Command::Sending(Toggle::Toggle));
        assert_eq!(parse("pair 123456").unwrap(), Command::Pair("123456".into()));
        assert_eq!(parse(r#"{"cmd":"pair","code":"123456"}"#).unwrap(), Command::Pair("123456".into()));
        assert_eq!(parse("pair cancel").unwrap(), Command::PairCancel);
        assert_eq!(parse("forget all").unwrap(), Command::Forget("all".into()));
    }

    #[test]
    fn files_only_connect() {
        assert_eq!(parse("connect abc-1 files").unwrap(), Command::Connect { id: Some("abc-1".into()), pair: false, files_only: true });
        assert_eq!(parse("connect files").unwrap(), Command::Connect { id: None, pair: false, files_only: true });
        assert_eq!(parse(r#"{"cmd":"connect","args":["abc-1","files","pair"]}"#).unwrap(), Command::Connect { id: Some("abc-1".into()), pair: true, files_only: true });
    }

    #[test]
    fn toggles() {
        assert_eq!(parse("autoconnect").unwrap(), Command::AutoConnect(Toggle::Query));
        assert_eq!(parse("autoconnect off").unwrap(), Command::AutoConnect(Toggle::Off));
        assert_eq!(parse(r#"{"cmd":"autoconnect","on":true}"#).unwrap(), Command::AutoConnect(Toggle::On));
        assert_eq!(parse("input Toggle").unwrap(), Command::Input(Toggle::Toggle));
        assert!(parse("input maybe").is_err());
    }

    #[test]
    fn levels_and_files() {
        assert_eq!(parse("brightness 40%").unwrap(), Command::Brightness(Level::Abs(0.4)));
        assert_eq!(parse("brightness +5%").unwrap(), Command::Brightness(Level::Rel(0.05)));
        assert_eq!(parse("brightness -0.05").unwrap(), Command::Brightness(Level::Rel(-0.05)));
        assert_eq!(parse("volume 0.5 mute").unwrap(), Command::Volume { level: Some(Level::Abs(0.5)), mute: Some(true) });
        assert_eq!(parse("volume unmute").unwrap(), Command::Volume { level: None, mute: Some(false) });
        assert_eq!(parse("files folder").unwrap(), Command::FilesFolder(None));
        assert_eq!(parse("files folder default").unwrap(), Command::FilesFolder(Some(String::new())));
        assert_eq!(parse("files folder D:\\My Drop").unwrap(), Command::FilesFolder(Some("D:\\My Drop".into())));
        assert_eq!(parse("files on").unwrap(), Command::Files(Toggle::On));
        assert_eq!(parse("sound").unwrap(), Command::Sound(Toggle::Query));
        assert_eq!(parse("sound toggle").unwrap(), Command::Sound(Toggle::Toggle));
        assert_eq!(parse(r#"{"cmd":"sound","on":false}"#).unwrap(), Command::Sound(Toggle::Off));
        assert_eq!(parse(r#"{"cmd":"volume","value":0.5,"mode":"mute"}"#).unwrap(), Command::Volume { level: Some(Level::Abs(0.5)), mute: Some(true) });
    }

    #[test]
    fn display_and_power() {
        assert_eq!(parse("resolution").unwrap(), Command::Resolution(None));
        assert_eq!(parse(r#"{"cmd":"position","value":"left"}"#).unwrap(), Command::Position(Some("left".into())));
        assert_eq!(parse("position mirror").unwrap(), Command::Position(Some("mirror".into())));
        assert_eq!(parse("power suspend").unwrap(), Command::Power(crate::power::PowerEvent::Suspend));
        assert_eq!(parse("power resume").unwrap(), Command::Power(crate::power::PowerEvent::Resume));
        assert!(parse("power nap").is_err());
    }

    #[test]
    fn errors() {
        assert!(parse("pair").is_err());
        assert_eq!(parse("frobnicate").unwrap(), Command::Other { name: "frobnicate".into(), args: vec![] });
        assert!(parse("{\"nocmd\":1}").is_err());
        assert!(parse("{bad").is_err());
        assert!(parse("brightness lots").is_err());
        assert_eq!(parse("resolution 2560x1440").unwrap(), Command::Resolution(Some("2560x1440".into())));
        assert_eq!(parse("mic on").unwrap(), Command::Later("mic".into(), vec!["on".into()]));
        assert_eq!(parse("ext activate K-1").unwrap(), Command::Other { name: "ext".into(), args: vec!["activate".into(), "K-1".into()] });
        assert_eq!(parse(r#"{"cmd":"ext","args":["check"]}"#).unwrap(), Command::Other { name: "ext".into(), args: vec!["check".into()] });
    }
}
