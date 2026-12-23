// SPDX-License-Identifier: GPL-3.0-only
//! The setup checks behind the app's setup guide and Settings window (the Windows counterpart of the Mac app's
//! `SetupPlan`): read-only probes of the PC, and the pure logic that turns what they found into steps (done, to do,
//! waiting, optional, not possible) with the text and the Fix button of each.
//!
//! Nothing here changes the system. In particular the firewall is only read: the installer adds the rule, a
//! self-builder is shown the command to run.
use crate::discover::Adapter;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// The display service of the official build (a LocalSystem service that creates the virtual display).
pub const SERVICE_NAME: &str = "Panelin5KService";
/// The TCP port the PC listens on for file exchange.
pub const FILES_PORT: u16 = 47803;
/// What the driver package's folder in the driver store starts with (the INF's original name, lower case).
pub const DRIVER_STORE_PREFIX: &str = "panelin5kidd.inf_";

// ---------- what the probes find ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceState { NotInstalled, Stopped, Starting, Running, Stopping, Paused, Unknown }

impl ServiceState {
    /// From `SERVICE_STATUS.dwCurrentState`.
    pub fn from_code(c: u32) -> Self {
        match c { 1 => Self::Stopped, 2 => Self::Starting, 3 => Self::Stopping, 4 => Self::Running, 5 | 6 | 7 => Self::Paused, _ => Self::Unknown }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Firewall { Allowed, Missing, Blocked, Unknown }

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct LinkState {
    /// Thunderbolt/USB4 adapters that are up.
    pub up: Vec<String>,
    /// Thunderbolt/USB4 adapters that exist but have no link.
    pub down: Vec<String>,
    /// Plausible wired adapters that are up (used when no adapter says Thunderbolt).
    pub other: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Windows { pub build: u32, pub display_version: String }

/// What the system probes found (see [`probe_system`]).
#[derive(Clone, Debug)]
pub struct SystemProbe {
    pub windows: Option<Windows>,
    pub driver: bool,
    pub service: ServiceState,
    pub link: LinkState,
    pub firewall: Firewall,
    /// A Start-menu shortcut with the app's AppUserModelID exists (toasts need it).
    pub shortcut: bool,
    pub exe: PathBuf,
}

/// Everything the steps look at: the system probe plus what the app and the engine know.
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub sys: SystemProbe,
    /// Whether Windows allows notifications for the app (`None`: could not tell).
    pub notifications: Option<bool>,
    pub elevated: bool,
    pub login: bool,
    pub files_enabled: bool,
    /// Receivers seen on the cable right now: (id, name).
    pub receivers: Vec<(String, String)>,
    /// Paired receivers: (id, name).
    pub peers: Vec<(String, String)>,
}

// ---------- pure classification ----------

/// Link adapters in the order the app would use them (`discover.rs`): named Thunderbolt/USB4 ones first.
pub fn classify_link(adapters: &[Adapter]) -> LinkState {
    let mut s = LinkState::default();
    for a in adapters {
        if a.is_thunderbolt() { if a.up { s.up.push(a.name.clone()) } else { s.down.push(a.name.clone()) } }
        else if a.is_plausible_link() { s.other.push(a.name.clone()); }
    }
    s.up.sort(); s.down.sort(); s.other.sort();
    s
}

/// Whether one of the folder names in the driver store is the Panelin5K display driver's package.
pub fn driver_package_present<S: AsRef<str>>(store_dirs: &[S]) -> bool {
    store_dirs.iter().any(|d| d.as_ref().to_ascii_lowercase().starts_with(DRIVER_STORE_PREFIX))
}

/// Our own driver's package is in the driver store.
#[cfg(windows)]
pub fn own_driver_installed() -> bool { driver_package_present(&sys::driver_dirs()) }

/// One rule of the Windows Firewall, as stored in the registry (`v2.31|Action=Allow|Dir=In|...`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rule { pub fields: Vec<(String, String)> }

impl Rule {
    pub fn parse(s: &str) -> Rule {
        Rule { fields: s.split('|').filter_map(|t| t.split_once('=')).map(|(k, v)| (k.to_string(), v.to_string())).collect() }
    }
    fn get(&self, k: &str) -> Option<&str> { self.fields.iter().find(|(n, _)| n.eq_ignore_ascii_case(k)).map(|(_, v)| v.as_str()) }
    fn all<'a>(&'a self, prefix: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.fields.iter().filter(move |(n, _)| n.to_ascii_lowercase().starts_with(prefix)).map(|(_, v)| v.as_str())
    }
    /// An enabled inbound rule for this program that covers TCP and `port`: (is it an Allow rule, is it a Block rule).
    fn applies(&self, exe: &str, port: u16) -> Option<bool> {
        if !self.get("Active").is_some_and(|a| a.eq_ignore_ascii_case("true")) { return None; }
        if !self.get("Dir").is_some_and(|d| d.eq_ignore_ascii_case("in")) { return None; }
        let app = self.get("App")?;
        if !same_path(app, exe) { return None; }
        match self.get("Protocol") { None | Some("6") | Some("256") => {} _ => return None }
        let ports: Vec<&str> = self.all("lport").collect();
        if !ports.is_empty() && !ports.iter().any(|p| p.split(',').any(|r| port_in(r.trim(), port))) { return None; }
        match self.get("Action")? { a if a.eq_ignore_ascii_case("allow") => Some(true), a if a.eq_ignore_ascii_case("block") => Some(false), _ => None }
    }
}

fn same_path(a: &str, b: &str) -> bool {
    let n = |s: &str| s.trim().trim_start_matches("\\\\?\\").replace('/', "\\").to_ascii_lowercase();
    n(a) == n(b)
}

fn port_in(r: &str, port: u16) -> bool {
    match r.split_once('-') {
        Some((a, b)) => matches!((a.trim().parse::<u16>(), b.trim().parse::<u16>()), (Ok(a), Ok(b)) if a <= port && port <= b),
        None => r == "*" || r.parse::<u16>().is_ok_and(|p| p == port),
    }
}

/// An Allow rule for the exe with TCP `port` inbound, and no Block rule for it (a Block wins in the firewall).
pub fn classify_firewall<S: AsRef<str>>(rules: &[S], exe: &Path, port: u16) -> Firewall {
    let exe = exe.to_string_lossy();
    let (mut allow, mut block) = (false, false);
    for r in rules {
        match Rule::parse(r.as_ref()).applies(&exe, port) { Some(true) => allow = true, Some(false) => block = true, None => {} }
    }
    if block { Firewall::Blocked } else if allow { Firewall::Allowed } else { Firewall::Missing }
}

/// Whether the bytes of a shortcut (`.lnk`) carry the AppUserModelID (stored as UTF-16 in its property store).
pub fn lnk_has_aumid(bytes: &[u8], aumid: &str) -> bool {
    let needle: Vec<u8> = aumid.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    !needle.is_empty() && bytes.windows(needle.len()).any(|w| w == needle.as_slice())
}

/// Looks for a Panelin5K shortcut with the AppUserModelID in the Start-menu folders (two levels deep).
pub fn find_aumid_shortcut(dirs: &[PathBuf], aumid: &str) -> bool {
    fn walk(dir: &Path, depth: u32, aumid: &str) -> bool {
        let Ok(rd) = std::fs::read_dir(dir) else { return false };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() { if depth > 0 && walk(&p, depth - 1, aumid) { return true; } continue; }
            let name = p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
            if name.ends_with(".lnk") && name.contains("panelin5k") && std::fs::read(&p).is_ok_and(|b| lnk_has_aumid(&b, aumid)) { return true; }
        }
        false
    }
    dirs.iter().any(|d| walk(d, 2, aumid))
}

// ---------- the steps ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepId { Windows, Driver, Service, Link, Notifications, Receiver, Pairing, FileExchange, Login }

impl StepId {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Windows => "windows", Self::Driver => "driver", Self::Service => "service", Self::Link => "link", Self::Notifications => "notifications",
            Self::Receiver => "receiver", Self::Pairing => "pairing", Self::FileExchange => "files", Self::Login => "login",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Done,
    /// Needs the user (or one click).
    Todo,
    /// Offered but not needed for the picture.
    Optional,
    /// Cannot tell yet, typically until the cable is connected.
    Waiting,
    /// Not possible on this PC; the reason is the step's detail.
    Unavailable,
}

impl State {
    fn as_str(&self) -> &'static str {
        match self { Self::Done => "done", Self::Todo => "todo", Self::Optional => "optional", Self::Waiting => "waiting", Self::Unavailable => "unavailable" }
    }
}

/// The Fix button of a step. What the page does with it is in `kind`: `url` opens an `ms-settings:` page, `cmd` sends an
/// engine command, `login` switches start with Windows, `message` shows `hint` (and `command`, to copy) under the step.
#[derive(Clone, Debug, PartialEq)]
pub struct Action { pub label: String, pub kind: &'static str, pub arg: Value, pub hint: String, pub command: Option<String> }

#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub id: StepId,
    pub state: State,
    /// A required step that is still to do opens the guide at start and shows "Needs attention".
    pub required: bool,
    pub title: String,
    pub detail: String,
    pub action: Option<Action>,
}

impl Step {
    pub fn needs_attention(&self) -> bool { self.required && self.state == State::Todo }

    pub fn to_json(&self) -> Value {
        json!({ "id": self.id.as_str(), "state": self.state.as_str(), "required": self.required, "needs_attention": self.needs_attention(),
            "title": self.title, "detail": self.detail,
            "action": self.action.as_ref().map(|a| json!({ "label": a.label, "kind": a.kind, "arg": a.arg, "hint": a.hint, "command": a.command })) })
    }
}

/// The PowerShell command that adds the file-exchange rule (BUILDING.md, "Run"); the installer does the same.
pub fn firewall_allow_command(exe: &Path) -> String {
    format!("New-NetFirewallRule -DisplayName 'Panelin5K files' -Direction Inbound -Action Allow -Protocol TCP -LocalPort {FILES_PORT} -Program '{}' -Profile Any -RemoteAddress 'fe80::/10','169.254.0.0/16'", exe.display())
}

/// The command that removes the Block rules Windows made when a firewall prompt was dismissed.
pub fn firewall_unblock_command(exe: &Path) -> String {
    format!("Get-NetFirewallRule -Direction Inbound -Action Block | Where-Object {{ ($_ | Get-NetFirewallApplicationFilter).Program -eq '{}' }} | Remove-NetFirewallRule", exe.display())
}

fn act(label: &str, kind: &'static str, arg: Value) -> Option<Action> { Some(Action { label: label.into(), kind, arg, hint: String::new(), command: None }) }

fn explain(label: &str, hint: &str, command: Option<String>) -> Option<Action> {
    Some(Action { label: label.into(), kind: "message", arg: Value::Null, hint: hint.into(), command })
}

fn names(v: &[(String, String)]) -> String {
    let n: Vec<&str> = v.iter().map(|(_, n)| if n.is_empty() { "the iMac" } else { n.as_str() }).collect();
    n.join(", ")
}

/// The guide's steps with their state, in the order of the Mac guide: the system first (Windows, the display driver and
/// service stand in for the Mac's permissions), then the cable, then connecting, pairing and the optional extras.
pub fn evaluate(s: &Snapshot) -> Vec<Step> {
    let exe = &s.sys.exe;
    let mut out = Vec::new();
    let mut add = |id: StepId, state: State, required: bool, title: &str, detail: String, action: Option<Action>| {
        out.push(Step { id, state, required, title: title.into(), detail, action });
    };

    // Windows 11
    match &s.sys.windows {
        Some(w) if w.build >= 22000 => add(StepId::Windows, State::Done, true, "Windows 11",
            format!("Windows 11 {}(build {}).", if w.display_version.is_empty() { String::new() } else { format!("{} ", w.display_version) }, w.build), None),
        Some(w) => add(StepId::Windows, State::Unavailable, true, "Windows 11",
            format!("This is Windows build {}. Panelin5K needs Windows 11: the virtual display driver and the window effects do not work on Windows 10.", w.build), None),
        None => add(StepId::Windows, State::Optional, false, "Windows 11", "Panelin5K could not read the Windows version.".into(), None),
    }

    // the virtual display driver
    if s.sys.driver {
        add(StepId::Driver, State::Done, true, "Virtual display driver", "Installed. Windows gets a 5120×2880 monitor while a session runs.".into(), None);
    } else {
        add(StepId::Driver, State::Todo, true, "Virtual display driver",
            "The driver that creates the iMac's monitor is not installed, so Panelin5K cannot show the PC's desktop on the iMac. The installer adds it.".into(),
            explain("How to install it",
                "The Panelin5K installer adds the driver. If you built Panelin5K yourself, build the driver (windows\\driver\\build-driver.ps1) and install it from an elevated PowerShell in windows\\driver. This turns on Windows test-signing mode (reboot, Secure Boot off): read BUILDING.md and the script first.",
                Some(".\\install-driver.ps1 -TestSigning".into())));
    }

    // the display service
    match s.sys.service {
        ServiceState::Running => add(StepId::Service, State::Done, true, "Display service", "Running: Panelin5K creates the virtual display without running as administrator.".into(), None),
        ServiceState::Starting => add(StepId::Service, State::Waiting, true, "Display service", "The display service is starting.".into(), None),
        ServiceState::Stopped | ServiceState::Stopping | ServiceState::Paused => add(StepId::Service, State::Todo, true, "Display service",
            "The display service is installed but not running, so Panelin5K cannot create the virtual display. Start it in Services, or restart the PC.".into(),
            explain("How to start it", "Open an elevated PowerShell and run:", Some(format!("Start-Service {SERVICE_NAME}")))),
        ServiceState::NotInstalled if s.elevated => add(StepId::Service, State::Optional, false, "Display service",
            "Not installed. It is not needed while Panelin5K runs as administrator, which is how it creates the virtual display without the service.".into(), None),
        ServiceState::NotInstalled => add(StepId::Service, State::Todo, false, "Display service",
            "Not installed. The service creates the virtual display so that Panelin5K does not have to run as administrator. The installer adds it; without it, start Panelin5K as administrator.".into(),
            explain("How to get it", "The Panelin5K installer adds the display service. A self-built Panelin5K works without it when you start it as administrator (right-click, Run as administrator).", None)),
        ServiceState::Unknown => add(StepId::Service, State::Optional, false, "Display service", "Panelin5K could not read the state of the display service.".into(), None),
    }

    // the cable
    let l = &s.sys.link;
    if !l.up.is_empty() {
        add(StepId::Link, State::Done, true, "Thunderbolt or USB4 network", format!("Up: {}. The cable carries the network Panelin5K uses.", l.up.join(", ")), None);
    } else if !l.other.is_empty() {
        add(StepId::Link, State::Done, true, "Thunderbolt or USB4 network",
            format!("A wired network link is up ({}). Windows does not call it Thunderbolt, so Panelin5K tries it anyway; finding the iMac confirms it.", l.other.join(", ")), None);
    } else if !l.down.is_empty() {
        add(StepId::Link, State::Waiting, true, "Thunderbolt or USB4 network",
            format!("{} is set up but has no link yet. Connect the Thunderbolt cable to the iMac and start the receiver there.", l.down.join(", ")),
            act("Network settings", "url", json!("ms-settings:network-advanced")));
    } else {
        add(StepId::Link, State::Waiting, true, "Thunderbolt or USB4 network",
            "No Thunderbolt or USB4 network adapter found. Connect a Thunderbolt 3, 4 or USB4 cable to the iMac. If nothing appears after a minute, Windows is not giving this port a network: check the Thunderbolt driver and replug the cable.".into(),
            act("Network settings", "url", json!("ms-settings:network-advanced")));
    }

    // notifications
    match (s.sys.shortcut, s.notifications) {
        (_, Some(false)) => add(StepId::Notifications, State::Todo, false, "Notifications (optional)",
            "Windows has notifications for Panelin5K turned off, so you will not be told when a file arrives from the iMac.".into(), act("Notification settings", "url", json!("ms-settings:notifications"))),
        (true, _) => add(StepId::Notifications, State::Done, false, "Notifications (optional)", "On. Windows tells you when a file arrives from the iMac.".into(), None),
        (false, _) => add(StepId::Notifications, State::Optional, false, "Notifications (optional)",
            "Windows shows notifications only for an app with a Start menu shortcut, which the installer adds. Without it, Panelin5K shows a note in its panel when a file arrives.".into(), None),
    }

    // connect the iMac
    if !s.receivers.is_empty() {
        add(StepId::Receiver, State::Done, false, "Connect the iMac", format!("Found {} on the cable.", names(&s.receivers)), None);
    } else {
        add(StepId::Receiver, State::Waiting, false, "Connect the iMac",
            "Connect the Thunderbolt cable to the PC and the iMac and start the Panelin5K receiver on the iMac. If nothing shows up after a cold start, replug the cable.".into(),
            act("Search again", "cmd", json!({ "cmd": "rescan" })));
    }

    // pair
    if !s.peers.is_empty() {
        add(StepId::Pairing, State::Done, false, "Pair", format!("Paired with {}. It reconnects by itself.", names(&s.peers)), None);
    } else {
        let to_pair = s.receivers.first();
        add(StepId::Pairing, State::Waiting, false, "Pair",
            "The first time, the iMac shows a 6-digit code: type it in the Panelin5K panel when it asks.".into(),
            to_pair.and_then(|(id, name)| act(&format!("Pair with {}", if name.is_empty() { "the iMac" } else { name }), "cmd", json!({ "cmd": "connect", "args": [id, "pair"] }))));
    }

    // file exchange and its firewall rule
    let title = "File exchange (optional)";
    if !s.files_enabled {
        add(StepId::FileExchange, State::Optional, false, title, "File exchange is off. Turn it on to hand files over to the iMac by dropping them in a folder.".into(),
            act("Turn on", "cmd", json!({ "cmd": "files", "on": true })));
    } else {
        match s.sys.firewall {
            Firewall::Allowed => add(StepId::FileExchange, State::Done, false, title, "On. Files you drop in the Panelin5K Drop folder appear on the iMac, and the other way round. The firewall rule is in place.".into(), None),
            Firewall::Missing => add(StepId::FileExchange, State::Todo, false, title,
                format!("The Windows Firewall has no rule for Panelin5K on TCP {FILES_PORT}, so files only go from this PC to the iMac, not back. The installer adds the rule."),
                explain("How to add the rule",
                    "The Panelin5K installer adds this rule. If you built Panelin5K yourself, run this in an elevated PowerShell (Panelin5K does not change the firewall by itself):",
                    Some(firewall_allow_command(exe)))),
            Firewall::Blocked => add(StepId::FileExchange, State::Todo, false, title,
                "The Windows Firewall has a Block rule for Panelin5K (made when a firewall prompt was closed without answering), so the iMac cannot send files to this PC.".into(),
                explain("How to fix it", "Remove the Block rule, then add the Allow rule. In an elevated PowerShell (Panelin5K does not change the firewall by itself):",
                    Some(format!("{}\n{}", firewall_unblock_command(exe), firewall_allow_command(exe))))),
            Firewall::Unknown => add(StepId::FileExchange, State::Optional, false, title, "On. Panelin5K could not read the firewall rules to check that files can come back from the iMac.".into(), None),
        }
    }

    // start with Windows
    if s.login {
        add(StepId::Login, State::Done, false, "Start with Windows (optional)", "Panelin5K starts when you sign in and reconnects to the iMac by itself.".into(), None);
    } else {
        add(StepId::Login, State::Optional, false, "Start with Windows (optional)", "Starts Panelin5K in the notification area when you sign in.".into(), act("Turn on", "login", json!(true)));
    }
    out
}

/// True when something essential is missing: the app then opens the setup guide by itself.
pub fn needs_attention(steps: &[Step]) -> bool { steps.iter().any(Step::needs_attention) }

/// The guide's forward button: "Skip" only while a required step is still to do, else "Continue".
pub fn forward_title(s: &Step) -> &'static str { if s.required && s.state == State::Todo { "Skip" } else { "Continue" } }

// ---------- the probes (Windows) ----------

#[cfg(windows)]
mod sys {
    use super::*;
    use windows_sys::Win32::System::Registry::*;
    use windows_sys::Win32::System::Services::*;

    fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() }

    fn open(root: HKEY, path: &str) -> Option<HKEY> {
        let mut k: HKEY = std::ptr::null_mut();
        (unsafe { RegOpenKeyExW(root, wide(path).as_ptr(), 0, KEY_READ, &mut k) } == 0).then_some(k)
    }

    fn get_string(root: HKEY, path: &str, name: &str) -> Option<String> {
        let k = open(root, path)?;
        let mut buf = vec![0u16; 256];
        let mut size = (buf.len() * 2) as u32;
        let r = unsafe { RegQueryValueExW(k, wide(name).as_ptr(), std::ptr::null(), std::ptr::null_mut(), buf.as_mut_ptr() as *mut u8, &mut size) };
        unsafe { RegCloseKey(k) };
        if r != 0 { return None; }
        let n = (size as usize / 2).min(buf.len());
        Some(String::from_utf16_lossy(&buf[..n]).trim_end_matches('\0').to_string())
    }

    pub fn windows_version() -> Option<Windows> {
        const K: &str = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion";
        let build = get_string(HKEY_LOCAL_MACHINE, K, "CurrentBuildNumber")?.trim().parse().ok()?;
        Some(Windows { build, display_version: get_string(HKEY_LOCAL_MACHINE, K, "DisplayVersion").unwrap_or_default() })
    }

    pub fn driver_dirs() -> Vec<String> {
        let root = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\Windows"));
        std::fs::read_dir(root.join("System32\\DriverStore\\FileRepository")).map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default()
    }

    pub fn service_state(name: &str) -> ServiceState {
        unsafe {
            let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
            if scm.is_null() { return ServiceState::Unknown; }
            let svc = OpenServiceW(scm, wide(name).as_ptr(), SERVICE_QUERY_STATUS);
            let r = if svc.is_null() {
                const ERROR_SERVICE_DOES_NOT_EXIST: u32 = 1060;
                if windows_sys::Win32::Foundation::GetLastError() == ERROR_SERVICE_DOES_NOT_EXIST { ServiceState::NotInstalled } else { ServiceState::Unknown }
            } else {
                let mut st: SERVICE_STATUS = std::mem::zeroed();
                let ok = QueryServiceStatus(svc, &mut st);
                CloseServiceHandle(svc);
                if ok != 0 { ServiceState::from_code(st.dwCurrentState) } else { ServiceState::Unknown }
            };
            CloseServiceHandle(scm);
            r
        }
    }

    /// Every firewall rule, as the registry stores it. `None` when the key cannot be read.
    pub fn firewall_rules() -> Option<Vec<String>> {
        let k = open(HKEY_LOCAL_MACHINE, "SYSTEM\\CurrentControlSet\\Services\\SharedAccess\\Parameters\\FirewallPolicy\\FirewallRules")?;
        let mut out = Vec::new();
        let mut i = 0u32;
        let (mut name, mut data) = (vec![0u16; 512], vec![0u8; 8192]);
        loop {
            let (mut nl, mut dl, mut ty) = (name.len() as u32, data.len() as u32, 0u32);
            let r = unsafe { RegEnumValueW(k, i, name.as_mut_ptr(), &mut nl, std::ptr::null(), &mut ty, data.as_mut_ptr(), &mut dl) };
            match r {
                0 => {
                    if ty == REG_SZ {
                        let u: Vec<u16> = data[..dl as usize].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                        out.push(String::from_utf16_lossy(&u).trim_end_matches('\0').to_string());
                    }
                    i += 1;
                }
                234 => { data.resize(data.len() * 2, 0); } // ERROR_MORE_DATA: same value again with a bigger buffer
                _ => break, // ERROR_NO_MORE_ITEMS or an error
            }
        }
        unsafe { RegCloseKey(k) };
        Some(out)
    }

    pub fn start_menu_dirs() -> Vec<PathBuf> {
        let rel = "Microsoft\\Windows\\Start Menu\\Programs";
        ["APPDATA", "ProgramData"].iter().filter_map(|v| std::env::var_os(v)).map(|b| PathBuf::from(b).join(rel)).collect()
    }
}

/// Every firewall rule as the registry stores it (the installer uses it to find Block rules).
#[cfg(windows)]
pub fn firewall_rules() -> Option<Vec<String>> { sys::firewall_rules() }

/// Reads the PC: Windows version, driver store, the display service, the link adapters, the firewall rules and the
/// shortcut. Quick (a few milliseconds) but not free: call it from a thread of its own.
#[cfg(windows)]
pub fn probe_system(exe: &Path, aumid: &str) -> SystemProbe {
    SystemProbe {
        windows: sys::windows_version(),
        driver: own_driver_installed() || crate::vdd::owned_instance().is_some(),
        service: sys::service_state(SERVICE_NAME),
        link: classify_link(&crate::discover::adapters()),
        firewall: match sys::firewall_rules() { Some(r) => classify_firewall(&r, exe, FILES_PORT), None => Firewall::Unknown },
        shortcut: find_aumid_shortcut(&sys::start_menu_dirs(), aumid),
        exe: exe.to_path_buf(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::IpAddr;

    fn ad(name: &str, desc: &str, up: bool, t: u32) -> Adapter { Adapter { name: name.into(), description: desc.into(), up, if_type: t, addrs: Vec::<IpAddr>::new() } }
    const EXE: &str = "C:\\Program Files\\Panelin5K\\Panelin5K.exe";

    fn probe() -> SystemProbe {
        SystemProbe { windows: Some(Windows { build: 26100, display_version: "24H2".into() }), driver: true, service: ServiceState::Running,
            link: LinkState { up: vec!["Ethernet 3".into()], ..Default::default() }, firewall: Firewall::Allowed, shortcut: true, exe: PathBuf::from(EXE) }
    }
    fn snap() -> Snapshot {
        Snapshot { sys: probe(), notifications: Some(true), elevated: false, login: true, files_enabled: true,
            receivers: vec![("r1".into(), "iMac".into())], peers: vec![("r1".into(), "iMac".into())] }
    }
    fn step(v: &[Step], id: StepId) -> &Step { v.iter().find(|s| s.id == id).unwrap() }

    #[test]
    fn all_good_is_all_done() {
        let v = evaluate(&snap());
        assert_eq!(v.len(), 9);
        assert!(v.iter().all(|s| s.state == State::Done), "{v:#?}");
        assert!(!needs_attention(&v));
    }

    #[test]
    fn order_follows_the_guide() {
        let ids: Vec<&str> = evaluate(&snap()).iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["windows", "driver", "service", "link", "notifications", "receiver", "pairing", "files", "login"]);
    }

    #[test]
    fn windows_10_is_not_possible() {
        let mut s = snap(); s.sys.windows = Some(Windows { build: 19045, display_version: "22H2".into() });
        let v = evaluate(&s);
        assert_eq!(step(&v, StepId::Windows).state, State::Unavailable);
        s.sys.windows = Some(Windows { build: 22000, display_version: String::new() });
        assert_eq!(step(&evaluate(&s), StepId::Windows).state, State::Done);
        s.sys.windows = None;
        assert_eq!(step(&evaluate(&s), StepId::Windows).state, State::Optional);
    }

    #[test]
    fn missing_driver_needs_attention_with_a_fix() {
        let mut s = snap(); s.sys.driver = false;
        let v = evaluate(&s);
        let d = step(&v, StepId::Driver);
        assert!(d.needs_attention() && needs_attention(&v));
        assert_eq!(d.action.as_ref().unwrap().kind, "message");
        assert_eq!(forward_title(d), "Skip");
        assert_eq!(forward_title(step(&v, StepId::Link)), "Continue");
    }

    #[test]
    fn service_states() {
        let mut s = snap();
        for (st, elevated, state, req) in [
            (ServiceState::Running, false, State::Done, true), (ServiceState::Starting, false, State::Waiting, true),
            (ServiceState::Stopped, false, State::Todo, true), (ServiceState::NotInstalled, false, State::Todo, false),
            (ServiceState::NotInstalled, true, State::Optional, false), (ServiceState::Unknown, false, State::Optional, false),
        ] {
            s.sys.service = st; s.elevated = elevated;
            let v = evaluate(&s);
            let x = step(&v, StepId::Service);
            assert_eq!((x.state.clone(), x.required), (state, req), "{st:?} elevated {elevated}");
        }
        s.sys.service = ServiceState::NotInstalled; s.elevated = false;
        assert!(!needs_attention(&evaluate(&s)), "a missing service alone does not open the guide at every start");
        assert_eq!(ServiceState::from_code(4), ServiceState::Running);
        assert_eq!(ServiceState::from_code(1), ServiceState::Stopped);
    }

    #[test]
    fn driver_store_names() {
        assert!(driver_package_present(&["foo.inf_amd64_1", "panelin5kidd.inf_amd64_0123abcd"]));
        assert!(driver_package_present(&["Panelin5KIdd.inf_arm64_x"]));
        assert!(!driver_package_present(&["panelin5k.inf_amd64", "other.inf_amd64"]));
        assert!(!driver_package_present::<&str>(&[]));
    }

    #[test]
    fn link_classification() {
        let a = [ad("Ethernet 3", "Thunderbolt(TM) Networking", true, 6), ad("Ethernet 4", "USB4 Host-to-Host", false, 6),
            ad("Ethernet", "Intel I225", true, 6), ad("Wi-Fi", "Intel Wi-Fi 7", true, 71), ad("vEthernet", "Hyper-V Virtual Ethernet", true, 6)];
        let l = classify_link(&a);
        assert_eq!((l.up.as_slice(), l.down.as_slice(), l.other.as_slice()), (&["Ethernet 3".to_string()][..], &["Ethernet 4".to_string()][..], &["Ethernet".to_string()][..]));
        let mut s = snap();
        s.sys.link = l; assert_eq!(step(&evaluate(&s), StepId::Link).state, State::Done);
        s.sys.link = classify_link(&a[1..2]); assert_eq!(step(&evaluate(&s), StepId::Link).state, State::Waiting);
        s.sys.link = classify_link(&a[2..3]); assert_eq!(step(&evaluate(&s), StepId::Link).state, State::Done);
        s.sys.link = classify_link(&a[3..]); assert_eq!(step(&evaluate(&s), StepId::Link).state, State::Waiting);
        assert!(step(&evaluate(&s), StepId::Link).action.is_some());
    }

    fn rule(extra: &str) -> String { format!("v2.31|Active=TRUE|Dir=In|{extra}|Name=Panelin5K files|") }

    #[test]
    fn firewall_allow_block_missing() {
        let exe = Path::new(EXE);
        let allow = rule(&format!("Action=Allow|Protocol=6|LPort=47803|RA6=fe80::/10|App={EXE}"));
        assert_eq!(classify_firewall(&[allow.clone()], exe, FILES_PORT), Firewall::Allowed);
        // case, slashes and the extended-length prefix do not matter
        assert_eq!(classify_firewall(&[rule("Action=Allow|Protocol=6|LPort=47803|App=c:/program files/PANELIN5K/panelin5k.exe")], exe, FILES_PORT), Firewall::Allowed);
        assert_eq!(classify_firewall::<String>(&[], exe, FILES_PORT), Firewall::Missing);
        // another program, another port, UDP, outbound, disabled: not a match
        for r in [rule("Action=Allow|Protocol=6|LPort=47803|App=C:\\Other\\Other.exe"), rule(&format!("Action=Allow|Protocol=6|LPort=80|App={EXE}")),
            rule(&format!("Action=Allow|Protocol=17|LPort=47803|App={EXE}")), format!("v2.31|Active=TRUE|Dir=Out|Action=Allow|Protocol=6|LPort=47803|App={EXE}|"),
            format!("v2.31|Active=FALSE|Dir=In|Action=Allow|Protocol=6|LPort=47803|App={EXE}|")] {
            assert_eq!(classify_firewall(&[r.clone()], exe, FILES_PORT), Firewall::Missing, "{r}");
        }
        // any port, any protocol and port ranges count
        assert_eq!(classify_firewall(&[rule(&format!("Action=Allow|App={EXE}"))], exe, FILES_PORT), Firewall::Allowed);
        assert_eq!(classify_firewall(&[rule(&format!("Action=Allow|Protocol=6|LPort2_10=47000-48000|App={EXE}"))], exe, FILES_PORT), Firewall::Allowed);
        // a Block rule wins over an Allow rule
        let block = rule(&format!("Action=Block|Protocol=6|App={EXE}"));
        assert_eq!(classify_firewall(&[allow.clone(), block.clone()], exe, FILES_PORT), Firewall::Blocked);
        assert_eq!(classify_firewall(&[block], exe, FILES_PORT), Firewall::Blocked);
        // Windows' Block rule for UDP only does not stop TCP
        assert_eq!(classify_firewall(&[rule(&format!("Action=Block|Protocol=17|App={EXE}"))], exe, FILES_PORT), Firewall::Missing);
    }

    #[test]
    fn firewall_step_text_and_commands() {
        let mut s = snap();
        s.sys.firewall = Firewall::Missing;
        let v = evaluate(&s);
        let f = step(&v, StepId::FileExchange);
        assert_eq!(f.state, State::Todo);
        assert!(!f.required, "a missing rule never opens the guide by itself");
        let cmd = f.action.as_ref().unwrap().command.clone().unwrap();
        assert!(cmd.starts_with("New-NetFirewallRule") && cmd.contains("47803") && cmd.contains(EXE));
        s.sys.firewall = Firewall::Blocked;
        let cmd = evaluate(&s).iter().find(|x| x.id == StepId::FileExchange).unwrap().action.clone().unwrap().command.unwrap();
        assert!(cmd.contains("Remove-NetFirewallRule") && cmd.contains("New-NetFirewallRule"));
        s.files_enabled = false;
        let v = evaluate(&s);
        assert_eq!(step(&v, StepId::FileExchange).state, State::Optional);
        assert_eq!(step(&v, StepId::FileExchange).action.as_ref().unwrap().kind, "cmd");
    }

    #[test]
    fn shortcut_detection() {
        let aumid = "Panelin5K.Sender";
        let mut b = b"L\0\0\0 some header ".to_vec();
        b.extend(aumid.encode_utf16().flat_map(|u| u.to_le_bytes()));
        assert!(lnk_has_aumid(&b, aumid));
        assert!(!lnk_has_aumid(b"nothing here", aumid));
        assert!(!lnk_has_aumid(&b, ""));
        let d = std::env::temp_dir().join(format!("p5k-lnk-{}", std::process::id()));
        let sub = d.join("Panelin5K"); std::fs::create_dir_all(&sub).unwrap();
        assert!(!find_aumid_shortcut(&[d.clone()], aumid));
        std::fs::write(sub.join("Panelin5K.lnk"), &b).unwrap();
        assert!(find_aumid_shortcut(&[d.clone()], aumid));
        assert!(!find_aumid_shortcut(&[d.join("missing")], aumid));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn notifications_and_connection_steps() {
        let mut s = snap();
        s.notifications = Some(false);
        assert_eq!(step(&evaluate(&s), StepId::Notifications).state, State::Todo);
        s.notifications = None; s.sys.shortcut = false;
        assert_eq!(step(&evaluate(&s), StepId::Notifications).state, State::Optional);
        s.receivers.clear(); s.peers.clear();
        let v = evaluate(&s);
        assert_eq!(step(&v, StepId::Receiver).state, State::Waiting);
        assert_eq!(step(&v, StepId::Pairing).state, State::Waiting);
        assert!(step(&v, StepId::Pairing).action.is_none(), "nothing to pair with yet");
        s.receivers = vec![("abc".into(), "Studio iMac".into())];
        let v = evaluate(&s);
        let a = step(&v, StepId::Pairing).action.clone().unwrap();
        assert_eq!(a.label, "Pair with Studio iMac");
        assert_eq!(a.arg, json!({ "cmd": "connect", "args": ["abc", "pair"] }));
        s.login = false;
        assert_eq!(step(&evaluate(&s), StepId::Login).state, State::Optional);
    }

    #[test]
    fn json_shape() {
        let v = evaluate(&{ let mut s = snap(); s.sys.driver = false; s })[1].to_json();
        assert_eq!(v["id"], "driver");
        assert_eq!(v["state"], "todo");
        assert_eq!(v["needs_attention"], true);
        assert!(v["action"]["command"].is_string());
    }
}
