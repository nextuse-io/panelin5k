// SPDX-License-Identifier: GPL-3.0-only
//! The complete removal (`/cleanup`): finds everything any version of Panelin5K left on this PC and removes it, with or
//! without an install manifest. [`scan`] only looks; [`run`] removes and then looks again, so what it reports as gone
//! is gone.
//!
//! What it never touches: files the user received (the Drop folder goes only when empty), a Virtual Display Driver the
//! user installed, the trust the user gave a driver publisher, and whatever an edition keeps (its builder says so).
//! Everything it removes is found by a name only Panelin5K uses.
use crate::manifest::Change;
use crate::plan::{self, Ctx, Progress, Step};
use crate::steps::{self, APP_EXE, AUMID, DRIVER_ORIGINAL_NAME, RUN_KEY, RUN_VALUE, SERVICE_EXE, UNINSTALL_KEY};
use crate::{driver, firewall, sys, vdd};
use panelin5k_windows::checks::{self, Rule, SERVICE_NAME};
use panelin5k_windows::vdd::{self as core_vdd, OUR_KEY, VDD_KEY, VDD_PATH_VALUE};
use std::path::PathBuf;
use std::time::Duration;

pub const PROGRAMS: [&str; 3] = [APP_EXE, "panelin5k-send.exe", SERVICE_EXE];
/// The subject of the certificate that `windows/driver/install-driver.ps1` makes for self-built drivers.
pub const TEST_CERT: &str = "Panelin5K Test Driver";
const CERT_STORES: [&str; 4] = ["Root", "TrustedPublisher", "CA", "My"];

/// Which half of the registry: the machine's, or one signed-in user's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hive { Machine, User(String) }

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    Installed(String),
    Process(u32, PathBuf),
    Service,
    VirtualDisplay,
    Device(String),
    DriverPackage(String),
    FirewallRule(String),
    Certificate { machine: bool, store: &'static str },
    File(PathBuf),
    Folder(PathBuf),
    /// Removed only when nothing is in it.
    EmptyFolder(PathBuf),
    RegKey(Hive, String),
    RegValue(Hive, String, String),
}

impl Item {
    pub fn describe(&self) -> String {
        let hive = |h: &Hive| match h { Hive::Machine => "HKLM".to_string(), Hive::User(s) => format!("HKU\\{s}") };
        match self {
            Item::Installed(v) => format!("The installed version {v}"),
            Item::Process(_, p) => format!("Running program {}", p.display()),
            Item::Service => "The display service".into(),
            Item::VirtualDisplay => "The virtual display that Panelin5K set up (Virtual Display Driver)".into(),
            Item::Device(id) => format!("Device entry {id}"),
            Item::DriverPackage(n) => format!("Panelin5K display driver package {n}"),
            Item::FirewallRule(n) => format!("Firewall rule \"{n}\""),
            Item::Certificate { machine, store } => format!("Test driver certificate ({}, {store})", if *machine { "this PC" } else { "your account" }),
            Item::File(p) | Item::Folder(p) => p.display().to_string(),
            Item::EmptyFolder(p) => format!("{} (empty)", p.display()),
            Item::RegKey(h, k) => format!("Registry key {}\\{k}", hive(h)),
            Item::RegValue(h, k, v) => format!("Registry value {}\\{k}\\{v}", hive(h)),
        }
    }
}

// ---------- what counts as ours (pure) ----------

/// Whether a device instance is one Panelin5K made. `vdd_gone`: there is no Virtual Display Driver on this PC any more,
/// so the monitor entries it left behind are leftovers of ours too.
pub fn is_our_device(instance: &str, vdd_gone: bool) -> bool {
    let u = instance.to_ascii_uppercase();
    u.starts_with("SWD\\PANELIN5K\\") || u.starts_with("DISPLAY\\PNL5101\\") || (vdd_gone && u.starts_with("DISPLAY\\MTT1337\\"))
}

/// Instance ids in the text of `pnputil /enum-devices` (the value on the first line of each block).
pub fn instance_ids(text: &str) -> Vec<String> {
    text.replace("\r\n", "\n").split("\n\n")
        .filter_map(|b| b.lines().find_map(|l| l.split_once(':').map(|(_, v)| v.trim().to_string())))
        .filter(|v| v.contains('\\'))
        .collect()
}

/// Names of firewall rules that are Panelin5K's: named or grouped so, or for one of its programs. A name that another
/// program's rule also has is left out (removing is by name).
pub fn our_rules<S: AsRef<str>>(rules: &[S]) -> Vec<String> {
    let parsed: Vec<Rule> = rules.iter().map(|r| Rule::parse(r.as_ref())).collect();
    let get = |r: &Rule, k: &str| r.fields.iter().find(|(f, _)| f.eq_ignore_ascii_case(k)).map(|(_, v)| v.clone());
    let ours = |r: &Rule| {
        let exe = get(r, "App").map(|a| a.rsplit(['\\', '/']).next().unwrap_or("").to_ascii_lowercase());
        match exe {
            Some(e) => PROGRAMS.iter().any(|p| p.eq_ignore_ascii_case(&e)),
            None => get(r, "Name").is_some_and(|n| n.starts_with("Panelin5K")) || get(r, "EmbedCtxt").as_deref() == Some(firewall::GROUP),
        }
    };
    let mut out: Vec<String> = Vec::new();
    for r in parsed.iter().filter(|r| ours(r)) {
        let Some(name) = get(r, "Name") else { continue };
        let shared = parsed.iter().any(|o| get(o, "Name").as_deref() == Some(name.as_str()) && !ours(o));
        if !shared && !out.contains(&name) { out.push(name); }
    }
    out
}

// ---------- looking ----------

fn pnputil() -> PathBuf { sys::system_root().join("System32\\pnputil.exe") }

fn packages(original: &str) -> Vec<String> {
    sys::run(pnputil(), &["/enum-drivers"]).map(|(_, t)| driver::published_names(&t, original)).unwrap_or_default()
}

/// Panelin5K set up a Virtual Display Driver here: it marked the device, or the driver reads our folder.
fn vdd_is_ours() -> bool {
    core_vdd::owned_instance().is_some()
        || core_vdd::reg_string(VDD_KEY, VDD_PATH_VALUE).is_some_and(|p| core_vdd::same_folder(&p, &core_vdd::settings_dir().display().to_string()))
}

fn users() -> Vec<String> {
    sys::reg_subkeys(sys::hku(), "").into_iter().filter(|s| s.starts_with("S-1-5-21-") && !s.ends_with("_Classes")).collect()
}

fn profiles() -> Vec<PathBuf> {
    let root = std::env::var_os("SystemDrive").map(|d| PathBuf::from(format!("{}\\Users", d.to_string_lossy()))).unwrap_or_else(|| PathBuf::from("C:\\Users"));
    std::fs::read_dir(root).map(|d| d.flatten().filter(|e| e.path().is_dir()).map(|e| e.path()).collect()).unwrap_or_default()
}

/// Everything there is to remove. `keys`: more machine registry keys of an edition. `keep_settings`: leave each user's
/// settings, pairing keys and start-at-sign-in entry.
pub fn scan(cx: &Ctx, keys: &[String], keep_settings: bool) -> Vec<Item> {
    let mut v = Vec::new();
    if let Some(m) = &cx.prev { v.push(Item::Installed(m.version.clone())); }
    v.extend(sys::processes_named(&PROGRAMS).into_iter().map(|(id, p)| Item::Process(id, p)));
    if sys::service_exists(SERVICE_NAME) { v.push(Item::Service); }

    let our_vdd = vdd_is_ours();
    if our_vdd { v.push(Item::VirtualDisplay); }
    let vdd_gone = our_vdd || (packages(core_vdd::ORIGINAL_INF).is_empty() && sys::reg_open(sys::hklm(), VDD_KEY, false).is_none());
    if let Ok((_, text)) = sys::run(pnputil(), &["/enum-devices"]) {
        v.extend(instance_ids(&text).into_iter().filter(|i| is_our_device(i, vdd_gone)).map(Item::Device));
    }
    v.extend(packages(DRIVER_ORIGINAL_NAME).into_iter().map(Item::DriverPackage));
    v.extend(our_rules(&checks::firewall_rules().unwrap_or_default()).into_iter().map(Item::FirewallRule));
    for machine in [true, false] {
        for store in CERT_STORES {
            if sys::count_certs(machine, store, TEST_CERT) > 0 { v.push(Item::Certificate { machine, store }); }
        }
    }

    let lnk = "Microsoft\\Windows\\Start Menu\\Programs\\Panelin5K.lnk";
    let mut files = vec![sys::program_data().join(lnk)];
    let mut folders = vec![cx.install_dir.clone(), cx.data_dir.clone(), sys::program_data().join("p5k-cam-dev")];
    let mut empty = Vec::new();
    for p in profiles() {
        files.push(p.join("AppData\\Roaming").join(lnk));
        folders.push(p.join("AppData\\Local\\p5k-symcache"));
        if !keep_settings {
            folders.push(p.join("AppData\\Local\\Panelin5K"));
            folders.push(p.join("AppData\\Roaming\\Panelin5K"));
            empty.push(p.join("Desktop\\Panelin5K Drop"));
        }
    }
    v.extend(files.into_iter().filter(|p| p.is_file()).map(Item::File));
    v.extend(folders.into_iter().filter(|p| p.is_dir()).map(Item::Folder));
    v.extend(empty.into_iter().filter(|p| std::fs::read_dir(p).is_ok_and(|mut d| d.next().is_none())).map(Item::EmptyFolder));

    let machine_keys = [UNINSTALL_KEY.to_string(), OUR_KEY.to_string()].into_iter().chain(keys.iter().cloned());
    for k in machine_keys {
        if sys::reg_open(sys::hklm(), &k, false).is_some() { v.push(Item::RegKey(Hive::Machine, k)); }
    }
    for sid in users() {
        let aumid = format!("Software\\Classes\\AppUserModelId\\{AUMID}");
        for k in std::iter::once(&aumid).chain(keys.iter()) {
            if sys::reg_open(sys::hku(), &format!("{sid}\\{k}"), false).is_some() { v.push(Item::RegKey(Hive::User(sid.clone()), k.clone())); }
        }
        if !keep_settings && sys::reg_open(sys::hku(), &format!("{sid}\\{RUN_KEY}"), false).is_some_and(|k| sys::reg_get_sz(&k, RUN_VALUE).is_some()) {
            v.push(Item::RegValue(Hive::User(sid), RUN_KEY.into(), RUN_VALUE.into()));
        }
    }
    v
}

// ---------- removing ----------

fn run_pnputil(cx: &Ctx, args: &[&str]) -> Result<(), String> {
    let (code, out) = sys::run(pnputil(), args)?;
    cx.log(format!("  pnputil {} exited {code}: {}", args.join(" "), out.trim().replace("\r\n", " | ")));
    Ok(())
}

/// The virtual display that the setup made with the Virtual Display Driver, undone the way the uninstall does it (a
/// driver that the user's own virtual display also uses stays).
fn remove_virtual_display(cx: &mut Ctx) -> Result<(), String> {
    let mut changes: Vec<Change> = core_vdd::owned_instance().into_iter().map(|id| Change::new("vdd-device", id)).collect();
    changes.extend(packages(core_vdd::ORIGINAL_INF).into_iter().map(|n| Change::new("vdd-package", n)));
    if changes.is_empty() {
        // only the folder setting is left
        sys::reg_delete_tree(sys::hklm(), VDD_KEY)
    } else {
        vdd::VddStep.uninstall(cx, &changes)
    }
}

/// The folder of the setup's own data, except the virtual display's settings while the driver still reads them.
fn remove_folder(cx: &Ctx, p: &std::path::Path) -> Result<(), String> {
    let vdd_dir = core_vdd::settings_dir();
    let in_use = p == cx.data_dir && core_vdd::reg_string(VDD_KEY, VDD_PATH_VALUE).is_some_and(|x| core_vdd::same_folder(&x, &vdd_dir.display().to_string()));
    if in_use {
        for e in std::fs::read_dir(p).map_err(|e| e.to_string())?.flatten() {
            if e.path() == vdd_dir { continue; }
            let _ = if e.path().is_dir() { std::fs::remove_dir_all(e.path()) } else { std::fs::remove_file(e.path()) };
        }
        return Ok(());
    }
    let mut last = None;
    for _ in 0..15 {
        match std::fs::remove_dir_all(p) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => { last = Some(e); std::thread::sleep(Duration::from_millis(200)); }
        }
    }
    Err(format!("cannot delete {}: {}", p.display(), last.unwrap()))
}

fn remove(cx: &mut Ctx, item: &Item) -> Result<(), String> {
    let root = |h: &Hive, k: &str| match h { Hive::Machine => (sys::hklm(), k.to_string()), Hive::User(s) => (sys::hku(), format!("{s}\\{k}")) };
    match item {
        Item::Installed(_) => Ok(()), // done before the sweep
        Item::Process(pid, _) => { sys::terminate(*pid); Ok(()) }
        Item::Service => {
            let _ = sys::stop_service(SERVICE_NAME, Duration::from_secs(30));
            let (code, out) = sys::run(sys::system_root().join("System32\\sc.exe"), &["delete", SERVICE_NAME])?;
            cx.log(format!("  sc delete exited {code}: {}", out.trim()));
            Ok(())
        }
        Item::VirtualDisplay => remove_virtual_display(cx),
        Item::Device(id) => run_pnputil(cx, &["/remove-device", id]),
        Item::DriverPackage(n) => run_pnputil(cx, &["/delete-driver", n, "/uninstall", "/force"]),
        Item::FirewallRule(n) => { for _ in 0..50 { firewall::remove(n)?; if !firewall::exists(n) { break; } } Ok(()) }
        Item::Certificate { machine, store } => sys::delete_certs(*machine, store, TEST_CERT),
        Item::File(p) => sys::remove_file(p),
        Item::Folder(p) => remove_folder(cx, p),
        Item::EmptyFolder(p) => std::fs::remove_dir(p).map_err(|e| e.to_string()),
        Item::RegKey(h, k) => { let (r, k) = root(h, k); sys::reg_delete_tree(r, &k) }
        Item::RegValue(h, k, name) => {
            let (r, k) = root(h, k);
            if let Some(key) = sys::reg_open(r, &k, true) { sys::reg_delete_value(&key, name); }
            Ok(())
        }
    }
}

/// Removes what [`scan`] finds: first the recorded install (step by step, as the uninstall does), then whatever is left.
/// Returns what could not be removed; empty means nothing of the list is on the PC any more.
pub fn run(steps: &[Box<dyn Step>], cx: &mut Ctx, keys: &[String], keep_settings: bool, progress: &mut dyn FnMut(Progress)) -> Vec<String> {
    let mut problems = Vec::new();
    cx.opts.purge_user_data = !keep_settings;
    if let Err(e) = steps::stop_running(cx) { cx.log(format!("could not stop the installed Panelin5K: {e}")); }
    if cx.prev.is_some() {
        problems.extend(plan::uninstall(steps, cx, progress));
        cx.prev = None;
    }
    let found = scan(cx, keys, keep_settings);
    let total = found.len();
    // running programs first, the registry keys and the folders after what reads them
    for (i, item) in found.iter().enumerate() {
        progress(Progress { index: i, total, title: item.describe() });
        cx.log(format!("remove {}/{total}: {}", i + 1, item.describe()));
        if let Err(e) = remove(cx, item) { cx.log(format!("  FAILED: {e}")); }
    }
    // the parent of the Virtual Display Driver's key, when our setup made both
    if let Some(parent) = VDD_KEY.rsplit_once('\\').map(|(p, _)| p) { sys::reg_delete_if_empty(sys::hklm(), parent); }
    problems.clear();
    problems.extend(scan(cx, keys, keep_settings).iter().map(Item::describe));
    problems
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_devices() {
        assert!(is_our_device("SWD\\Panelin5K\\Panelin5K-test", false));
        assert!(is_our_device("DISPLAY\\PNL5101\\1&392227df&0&UID256", false));
        assert!(!is_our_device("DISPLAY\\MTT1337\\1&28a6823a&0&UID256", false), "a Virtual Display Driver that stays keeps its monitor");
        assert!(is_our_device("DISPLAY\\MTT1337\\1&28a6823a&0&UID256", true));
        assert!(!is_our_device("DISPLAY\\DEL41A8\\5&1", true) && !is_our_device("ROOT\\DISPLAY\\0000", true));
    }

    #[test]
    fn instance_ids_from_pnputil() {
        let t = "Microsoft PnP Utility\r\n\r\nInstance ID:  SWD\\Panelin5K\\a\r\nStatus:  Disconnected\r\n\r\nInstance ID:  DISPLAY\\PNL5101\\1&2\r\n";
        assert_eq!(instance_ids(t), ["SWD\\Panelin5K\\a", "DISPLAY\\PNL5101\\1&2"]);
    }

    #[test]
    fn firewall_rules_of_every_version() {
        let r = |name: &str, app: &str| format!("v2.31|Action=Allow|Active=TRUE|Dir=In|App={app}|Name={name}|");
        let rules = [
            r("panelin5k.exe", "C:\\Users\\a\\p5k\\target\\release\\panelin5k.exe"),
            r("panelin5k-send", "C:\\p5k\\panelin5k-send.exe"),
            r("Panelin5K file exchange", "C:\\Program Files\\Panelin5K\\Panelin5K.exe"),
            "v2.31|Action=Allow|Dir=In|Name=Panelin5K dev (orch)|".to_string(),
            r("Panelin5K helper of someone else", "C:\\other\\tool.exe"),
            r("Remote desktop", "C:\\other\\rd.exe"),
        ];
        assert_eq!(our_rules(&rules), ["panelin5k.exe", "panelin5k-send", "Panelin5K file exchange", "Panelin5K dev (orch)"]);
        let shared = [r("files", "C:\\x\\panelin5k.exe"), r("files", "C:\\other\\tool.exe")];
        assert!(our_rules(&shared).is_empty());
    }
}
