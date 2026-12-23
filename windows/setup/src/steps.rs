// SPDX-License-Identifier: GPL-3.0-only
//! The setup's own steps, in the order they run: stop, files, driver, service, firewall, shortcut, autostart, then the
//! steps an edition adds, then the Apps & features entry. Uninstall and rollback run the same list backwards.
use crate::driver::{self, Decision};
use crate::firewall::{self, RuleSpec};
use crate::manifest::Change;
use crate::plan::{Ctx, Done, Step};
use crate::{shortcut, sys};
use panelin5k_windows::checks::{self, Firewall, FILES_PORT, SERVICE_NAME};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const APP_EXE: &str = "Panelin5K.exe";
pub const SERVICE_EXE: &str = "Panelin5KService.exe";
pub const SETUP_EXE: &str = "Panelin5K-Setup.exe";
pub const AUMID: &str = "Panelin5K.Sender";
pub const UNINSTALL_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Panelin5K";
pub const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
pub const RUN_VALUE: &str = "Panelin5K";
pub const DRIVER_ORIGINAL_NAME: &str = "panelin5kidd.inf";
pub const DRIVER_HARDWARE_ID: &str = "Panelin5KIdd";
/// An edition's steps are put in front of this one.
pub const LAST_STEP: &str = "uninstall-entry";

/// The standard steps, in order.
pub fn builtin() -> Vec<Box<dyn Step>> {
    vec![Box::new(StopStep), Box::new(FilesStep), Box::new(DriverStep), Box::new(crate::vdd::VddStep), Box::new(ServiceStep), Box::new(FirewallStep),
         Box::new(ShortcutStep), Box::new(AutostartStep), Box::new(UninstallEntryStep)]
}

/// The standard steps with an edition's steps put in front of the Apps & features entry.
pub fn with_extras(extra: Vec<Box<dyn Step>>) -> Vec<Box<dyn Step>> {
    let mut v = builtin();
    let at = v.iter().position(|s| s.id() == LAST_STEP).unwrap_or(v.len());
    v.splice(at..at, extra);
    v
}

pub fn app_exe(cx: &Ctx) -> PathBuf { cx.install_dir.join(APP_EXE) }

// ---------- stop ----------

/// Stops the running app and the display service, so their files can be replaced or removed.
pub struct StopStep;

/// Quits the app of the install folder (politely first), then ends whatever still runs from there.
pub fn stop_running(cx: &Ctx) -> Result<(), String> {
    if sys::service_exists(SERVICE_NAME) {
        cx.log(format!("stopping the service {SERVICE_NAME}"));
        sys::stop_service(SERVICE_NAME, Duration::from_secs(30))?;
    }
    for name in &cx.stop_services {
        if sys::service_state(name).is_some_and(|s| s != 1) {
            cx.log(format!("stopping the service {name}"));
            if let Err(e) = sys::stop_service(name, Duration::from_secs(30)) { cx.log(format!("  {e}")); }
        }
    }
    let mine = |cx: &Ctx| sys::processes_in(&cx.install_dir).into_iter().filter(|(_, p)| !p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(SETUP_EXE))).collect::<Vec<_>>();
    if mine(cx).iter().any(|(_, p)| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(APP_EXE))) {
        cx.log("asking the running Panelin5K to quit");
        let _ = sys::run(app_exe(cx), &["--cmd", "quit"]);
        for _ in 0..25 {
            if mine(cx).is_empty() { break; }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    for (pid, p) in mine(cx) {
        cx.log(format!("ending {} (pid {pid})", p.display()));
        sys::terminate(pid);
    }
    Ok(())
}

impl Step for StopStep {
    fn id(&self) -> &'static str { "stop" }
    fn title(&self) -> String { "Stopping Panelin5K".into() }
    fn install(&self, cx: &mut Ctx) -> Result<Done, String> { stop_running(cx)?; Ok(Done::default()) }
    fn uninstall(&self, cx: &mut Ctx, _changes: &[Change]) -> Result<(), String> { stop_running(cx) }
}

// ---------- files ----------

pub struct FilesStep;

/// Creates `dir` and its missing parents; returns the directories that were created, outermost first.
fn create_dirs(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut missing: Vec<PathBuf> = dir.ancestors().take_while(|a| !a.exists() && a.parent().is_some()).map(Path::to_path_buf).collect();
    missing.reverse();
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    Ok(missing)
}

fn remove_tree_if_empty(dir: &Path) -> bool { std::fs::remove_dir(dir).is_ok() || !dir.exists() }

impl Step for FilesStep {
    fn id(&self) -> &'static str { "files" }
    fn title(&self) -> String { "Copying files".into() }

    fn install(&self, cx: &mut Ctx) -> Result<Done, String> {
        if cx.payload.is_empty() { return Err("this setup carries no files (it was built without a payload)".into()); }
        let mut changes: Vec<Change> = Vec::new();
        let result = (|| -> Result<(), String> {
            for d in create_dirs(&cx.install_dir)? { changes.push(Change::new("dir", d.display().to_string())); }
            let files: Vec<(String, &'static [u8])> = cx.payload.program_files().map(|(n, b)| (n.to_string(), b)).collect();
            for (name, bytes) in files {
                let path = cx.install_dir.join(name.replace('/', "\\"));
                if let Some(parent) = path.parent() { for d in create_dirs(parent)? { changes.push(Change::new("dir", d.display().to_string())); } }
                sys::write_file(&path, bytes)?;
                cx.log(format!("  wrote {} ({} bytes)", path.display(), bytes.len()));
                changes.push(Change::new("file", path.display().to_string()));
            }
            // the setup itself, for Apps & features
            let me = std::env::current_exe().map_err(|e| e.to_string())?;
            let dst = cx.install_dir.join(SETUP_EXE);
            if me != dst {
                let mut last = None;
                for _ in 0..25 { match std::fs::copy(&me, &dst) { Ok(_) => { last = None; break; } Err(e) => { last = Some(e); std::thread::sleep(Duration::from_millis(200)); } } }
                if let Some(e) = last { return Err(format!("cannot copy the setup to {}: {e}", dst.display())); }
                cx.log(format!("  wrote {}", dst.display()));
            }
            changes.push(Change::new("file", dst.display().to_string()));
            Ok(())
        })();
        if let Err(e) = result {
            let fresh: Vec<Change> = changes.iter().filter(|c| !cx.had(c)).cloned().collect();
            let _ = self.uninstall(cx, &fresh);
            return Err(e);
        }
        // an upgrade: files the old version had and this one does not
        if let Some(prev) = cx.prev.clone() {
            for c in prev.changes_of("file") {
                if !changes.contains(c) {
                    cx.log(format!("  removing {} (not in this version)", c.value));
                    let _ = sys::remove_file(Path::new(&c.value));
                }
            }
        }
        // `dir` and `file` entries of the old install stay owned by this install
        if let Some(prev) = &cx.prev { for c in prev.changes_of("dir") { if !changes.contains(c) && Path::new(&c.value).exists() { changes.push(c.clone()); } } }
        Ok(Done { changes, note: None })
    }

    fn uninstall(&self, cx: &mut Ctx, changes: &[Change]) -> Result<(), String> {
        let me = std::env::current_exe().ok();
        for c in changes.iter().filter(|c| c.kind == "file") {
            let p = Path::new(&c.value);
            if sys::remove_file(p).is_err() {
                if me.as_deref() == Some(p) || p.exists() { cx.log(format!("  {} is in use, removing it after this setup has exited", p.display())); cx.deferred.push(p.to_path_buf()); }
            } else { cx.log(format!("  removed {}", p.display())); }
        }
        for c in changes.iter().rev().filter(|c| c.kind == "dir") {
            let p = Path::new(&c.value);
            if !remove_tree_if_empty(p) { cx.log(format!("  {} is not empty yet, removing it after this setup has exited", p.display())); cx.deferred.push(p.to_path_buf()); }
        }
        // The install folder itself, also when an older install left it behind (it existed before this setup made it
        // and so is not in the list): removed when nothing else is in it, or after this setup has exited.
        let dir = cx.install_dir.clone();
        if dir.exists() && !cx.deferred.contains(&dir) && !remove_tree_if_empty(&dir) {
            let others: Vec<String> = std::fs::read_dir(&dir).map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
            if others.iter().all(|n| n.eq_ignore_ascii_case(SETUP_EXE) || n.eq_ignore_ascii_case(crate::manifest::FILE_NAME)) { cx.deferred.push(dir); }
        }
        Ok(())
    }

    fn purge_user_data(&self, cx: &mut Ctx) -> Result<(), String> {
        let d = panelin5k_windows::link::Store::default_dir();
        cx.log(format!("removing the settings folder {}", d.display()));
        match std::fs::remove_dir_all(&d) { Ok(()) => Ok(()), Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()), Err(e) => Err(format!("cannot remove {}: {e}", d.display())) }
    }
}

// ---------- driver ----------

pub struct DriverStep;

fn pnputil() -> PathBuf { sys::system_root().join("System32\\pnputil.exe") }

fn published_names() -> Vec<String> {
    sys::run(pnputil(), &["/enum-drivers"]).map(|(_, t)| driver::published_names(&t, DRIVER_ORIGINAL_NAME)).unwrap_or_default()
}

impl Step for DriverStep {
    fn id(&self) -> &'static str { "driver" }
    fn title(&self) -> String { "Installing the virtual display driver".into() }

    fn install(&self, cx: &mut Ctx) -> Result<Done, String> {
        if !cx.payload.has_driver() {
            // the next step sets up the signed Virtual Display Driver: there is a virtual display, nothing to tell
            if cx.payload.has_vdd() { return Ok(Done::default()); }
            let n = "This setup carries no display driver package, so the virtual display is not installed.".to_string();
            cx.note(n.clone());
            return Ok(Done { changes: vec![], note: Some(n) });
        }
        let staging = cx.data_dir.join("Setup").join("driver");
        let _ = std::fs::remove_dir_all(&staging);
        let inf = cx.payload.extract_driver(&staging)?;
        let cat = staging.join(inf.file_stem().map(|s| format!("{}.cat", s.to_string_lossy())).unwrap_or_default());
        let (sig, detail) = driver::signature_of(&cat);
        cx.log(format!("driver catalog {}: {detail}", cat.display()));
        let ts = driver::test_signing_on();
        cx.log(format!("driver signature: {sig:?}, test signing: {ts:?}"));
        let result = match driver::decide(&sig, ts) {
            // the next step sets up the signed Virtual Display Driver instead: only log why ours is left out
            Decision::Skip(msg) if cx.payload.has_vdd() => { cx.log(msg); Ok(Done::default()) }
            Decision::Skip(msg) => { cx.note(msg.clone()); Ok(Done { changes: vec![], note: Some(msg) }) }
            Decision::Install => {
                let before = published_names();
                let (code, out) = sys::run(pnputil(), &["/add-driver", &inf.display().to_string(), "/install"])?;
                cx.log(format!("pnputil /add-driver exited {code}: {}", out.trim().replace("\r\n", " | ")));
                if code != 0 && code != 3010 { Err(format!("the driver could not be installed (pnputil exit code {code}): {}", out.trim().lines().last().unwrap_or(""))) } else {
                    let after = published_names();
                    let name = driver::first_published(&out).or_else(|| after.iter().find(|n| !before.contains(n)).cloned()).or_else(|| after.first().cloned());
                    if code == 3010 { cx.note("Windows asks for a restart to finish the driver installation."); }
                    Ok(Done { changes: name.into_iter().map(|n| Change::new("driver", n)).collect(), note: None })
                }
            }
        };
        let _ = std::fs::remove_dir_all(&staging);
        result
    }

    fn uninstall(&self, cx: &mut Ctx, changes: &[Change]) -> Result<(), String> {
        let names: Vec<&str> = changes.iter().filter(|c| c.kind == "driver").map(|c| c.value.as_str()).collect();
        if names.is_empty() { return Ok(()); }
        // devices first (the display service is already gone), then the package
        if let Ok((_, text)) = sys::run(pnputil(), &["/enum-devices", "/class", "Display", "/ids"]) {
            for id in driver::device_instances(&text, DRIVER_HARDWARE_ID) {
                let (code, out) = sys::run(pnputil(), &["/remove-device", &id])?;
                cx.log(format!("  removed device {id} (pnputil {code}: {})", out.trim().lines().last().unwrap_or("")));
            }
        }
        let mut err = None;
        for n in names {
            let (code, out) = sys::run(pnputil(), &["/delete-driver", n, "/uninstall", "/force"])?;
            cx.log(format!("  pnputil /delete-driver {n} exited {code}: {}", out.trim().replace("\r\n", " | ")));
            if code == 3010 { cx.note("Windows asks for a restart to finish removing the driver."); }
            else if code != 0 && published_names().iter().any(|p| p == n) { err = Some(format!("the driver package {n} could not be removed (pnputil exit code {code})")); }
        }
        // the driver's own log
        if err.is_none() { let _ = std::fs::remove_file(cx.data_dir.join("idd.log")); }
        match err { Some(e) => Err(e), None => Ok(()) }
    }
}

// ---------- service ----------

pub struct ServiceStep;

impl Step for ServiceStep {
    fn id(&self) -> &'static str { "service" }
    fn title(&self) -> String { "Starting the display service".into() }

    fn install(&self, cx: &mut Ctx) -> Result<Done, String> {
        let exe = cx.install_dir.join(SERVICE_EXE);
        if !exe.exists() {
            let n = "This setup carries no display service.".to_string();
            cx.note(n.clone());
            return Ok(Done { changes: vec![], note: Some(n) });
        }
        // `install` registers the service (own process, automatic start, LocalSystem, restart after 1 s, 5 s, 30 s), updates an old registration and starts it
        let (code, out) = sys::run(&exe, &["install"])?;
        cx.log(format!("{SERVICE_EXE} install exited {code}: {}", out.trim().replace("\r\n", " | ")));
        let mut running = false;
        if code == 0 { for _ in 0..50 { if sys::service_state(SERVICE_NAME) == Some(4) { running = true; break; } std::thread::sleep(Duration::from_millis(200)); } }
        if code != 0 || !running {
            let e = if code != 0 { format!("the display service could not be installed (exit code {code}): {}", out.trim()) } else { "the display service did not start".into() };
            let _ = self.uninstall(cx, &[Change::new("service", SERVICE_NAME)]);
            return Err(e);
        }
        Ok(Done { changes: vec![Change::new("service", SERVICE_NAME), Change::new("data-dir", cx.data_dir.join("Service").display().to_string())], note: None })
    }

    fn uninstall(&self, cx: &mut Ctx, changes: &[Change]) -> Result<(), String> {
        let _ = sys::stop_service(SERVICE_NAME, Duration::from_secs(30));
        if sys::service_exists(SERVICE_NAME) {
            let exe = cx.install_dir.join(SERVICE_EXE);
            let (code, out) = if exe.exists() { sys::run(&exe, &["uninstall"])? } else { sys::run(sys::system_root().join("System32\\sc.exe"), &["delete", SERVICE_NAME])? };
            cx.log(format!("  service removal exited {code}: {}", out.trim().replace("\r\n", " | ")));
            for _ in 0..50 { if !sys::service_exists(SERVICE_NAME) { break; } std::thread::sleep(Duration::from_millis(200)); }
            if sys::service_exists(SERVICE_NAME) { return Err("the display service is still registered (it is marked for deletion; a restart finishes it)".into()); }
        }
        for c in changes.iter().filter(|c| c.kind == "data-dir") {
            let _ = std::fs::remove_dir_all(&c.value);
            cx.log(format!("  removed {}", c.value));
        }
        Ok(())
    }
}

// ---------- firewall ----------

pub struct FirewallStep;

impl Step for FirewallStep {
    fn id(&self) -> &'static str { "firewall" }
    fn title(&self) -> String { "Allowing file exchange in the firewall".into() }

    fn install(&self, cx: &mut Ctx) -> Result<Done, String> {
        let exe = app_exe(cx);
        let spec = RuleSpec::for_exe(&exe);
        let rules = checks::firewall_rules().unwrap_or_default();
        for l in firewall::apply(&spec, &rules)? { cx.log(format!("  {l}")); }
        // the same check the app's setup guide makes
        let mut state = Firewall::Unknown;
        for _ in 0..10 {
            state = checks::firewall_rules().map(|r| checks::classify_firewall(&r, &exe, FILES_PORT)).unwrap_or(Firewall::Unknown);
            if state == Firewall::Allowed { break; }
            std::thread::sleep(Duration::from_millis(300));
        }
        cx.log(format!("  firewall check as the app reads it: {state:?}"));
        if state == Firewall::Blocked { cx.warn("A Block rule for Panelin5K is still in the Windows Firewall, so the iMac cannot send files to this PC. Remove it in Windows Defender Firewall."); }
        Ok(Done { changes: vec![Change::new("firewall-rule", spec.name)], note: None })
    }

    fn uninstall(&self, cx: &mut Ctx, changes: &[Change]) -> Result<(), String> {
        for c in changes.iter().filter(|c| c.kind == "firewall-rule") {
            firewall::remove(&c.value)?;
            cx.log(format!("  removed firewall rule \"{}\"", c.value));
        }
        Ok(())
    }
}

// ---------- shortcut ----------

pub struct ShortcutStep;

fn lnk_path() -> PathBuf { sys::program_data().join("Microsoft\\Windows\\Start Menu\\Programs\\Panelin5K.lnk") }

impl Step for ShortcutStep {
    fn id(&self) -> &'static str { "shortcut" }
    fn title(&self) -> String { "Adding the Start menu entry".into() }

    fn install(&self, cx: &mut Ctx) -> Result<Done, String> {
        let lnk = lnk_path();
        shortcut::create(&lnk, &app_exe(cx), &cx.install_dir, "Panelin5K: use the 5K iMac as a display", AUMID)?;
        cx.log(format!("  wrote {} (AppUserModelID {AUMID})", lnk.display()));
        Ok(Done { changes: vec![Change::new("shortcut", lnk.display().to_string())], note: None })
    }

    fn uninstall(&self, cx: &mut Ctx, changes: &[Change]) -> Result<(), String> {
        for c in changes.iter().filter(|c| c.kind == "shortcut") { sys::remove_file(Path::new(&c.value))?; cx.log(format!("  removed {}", c.value)); }
        Ok(())
    }
}

// ---------- autostart ----------

/// "Start Panelin5K when I sign in": `HKCU\...\Run\Panelin5K` of the user who runs the setup, the very value the app's
/// own Settings switch writes and removes. The setup writes it (rather than the app on its first start) because the
/// choice is made here, in the setup window; the app then owns it: its switch in Settings changes it later, and an
/// upgrade keeps whatever state it finds.
pub struct AutostartStep;

fn run_root(sid: &str) -> Option<(sys::Key, bool)> {
    if sys::user_sid().as_deref() == Some(sid) { return sys::reg_open(sys::hkcu(), RUN_KEY, true).map(|k| (k, true)); }
    sys::reg_open(sys::hku(), &format!("{sid}\\{RUN_KEY}"), true).map(|k| (k, false))
}

impl Step for AutostartStep {
    fn id(&self) -> &'static str { "autostart" }
    fn title(&self) -> String { "Setting up start at sign-in".into() }

    fn install(&self, cx: &mut Ctx) -> Result<Done, String> {
        let sid = sys::user_sid().ok_or("cannot find the current user")?;
        let key = sys::reg_create(sys::hkcu(), RUN_KEY)?;
        let present = sys::reg_get_sz(&key, RUN_VALUE).is_some();
        let want = match (cx.opts.autostart, cx.prev.is_some()) { (Some(w), _) => w, (None, true) => present, (None, false) => true };
        if want {
            sys::reg_set_sz(&key, RUN_VALUE, &format!("\"{}\"", app_exe(cx).display()))?;
            cx.log("  Panelin5K starts when you sign in");
            Ok(Done { changes: vec![Change::new("run-value", format!("{sid}|{RUN_VALUE}"))], note: None })
        } else {
            if present && cx.opts.autostart == Some(false) { sys::reg_delete_value(&key, RUN_VALUE); }
            cx.log("  Panelin5K does not start at sign-in");
            Ok(Done::default())
        }
    }

    fn uninstall(&self, cx: &mut Ctx, changes: &[Change]) -> Result<(), String> {
        for c in changes.iter().filter(|c| c.kind == "run-value") {
            let Some((sid, name)) = c.value.split_once('|') else { continue };
            match run_root(sid) {
                Some((k, _)) => { sys::reg_delete_value(&k, name); cx.log(format!("  removed the sign-in entry of {sid}")); }
                None => cx.warn(format!("could not reach the sign-in entry of {sid} (that user is not signed in); delete HKCU\\{RUN_KEY}\\{name} for that user")),
            }
        }
        Ok(())
    }
}

// ---------- Apps & features ----------

pub struct UninstallEntryStep;

impl Step for UninstallEntryStep {
    fn id(&self) -> &'static str { LAST_STEP }
    fn title(&self) -> String { "Registering with Apps & features".into() }

    fn install(&self, cx: &mut Ctx) -> Result<Done, String> {
        let setup = cx.install_dir.join(SETUP_EXE);
        let k = sys::reg_create(sys::hklm(), UNINSTALL_KEY)?;
        let set = |n: &str, v: &str| sys::reg_set_sz(&k, n, v);
        set("DisplayName", &cx.product)?;
        set("DisplayVersion", &cx.version)?;
        set("Publisher", &cx.publisher)?;
        set("InstallLocation", &cx.install_dir.display().to_string())?;
        set("DisplayIcon", &format!("{},0", app_exe(cx).display()))?;
        set("UninstallString", &format!("\"{}\" /uninstall", setup.display()))?;
        set("QuietUninstallString", &format!("\"{}\" /uninstall /S", setup.display()))?;
        if !cx.about_url.is_empty() { set("URLInfoAbout", &cx.about_url)?; }
        set("InstallDate", &crate::log::now_iso()[..10].replace('-', ""))?;
        sys::reg_set_dword(&k, "EstimatedSize", ((cx.payload.total_bytes() * 2) / 1024) as u32)?;
        sys::reg_set_dword(&k, "NoModify", 1)?;
        sys::reg_set_dword(&k, "NoRepair", 1)?;
        Ok(Done { changes: vec![Change::new("reg-key", format!("HKLM\\{UNINSTALL_KEY}"))], note: None })
    }

    fn uninstall(&self, cx: &mut Ctx, changes: &[Change]) -> Result<(), String> {
        for c in changes.iter().filter(|c| c.kind == "reg-key") {
            if let Some(p) = c.value.strip_prefix("HKLM\\") { sys::reg_delete_tree(sys::hklm(), p)?; cx.log(format!("  removed {}", c.value)); }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::tests::{cx, fake, Calls};

    #[test]
    fn the_standard_order() {
        let ids: Vec<&str> = builtin().iter().map(|s| s.id()).collect();
        assert_eq!(ids, ["stop", "files", "driver", "vdd", "service", "firewall", "shortcut", "autostart", "uninstall-entry"]);
    }

    #[test]
    fn an_editions_steps_go_before_the_apps_and_features_entry() {
        let calls: Calls = Default::default();
        let ids: Vec<&str> = with_extras(vec![Box::new(fake("camera", &calls))]).iter().map(|s| s.id()).collect();
        assert_eq!(&ids[7..], ["autostart", "camera", "uninstall-entry"]);
    }

    #[test]
    fn files_are_written_recorded_and_removed() {
        static P: &[(&str, &[u8])] = &[("Panelin5K.exe", b"app"), ("sub/x.dll", b"dll")];
        let mut c = cx("files");
        c.payload = std::sync::Arc::new(crate::payload::Payload::from_static(P));
        let done = FilesStep.install(&mut c).unwrap();
        assert!(c.install_dir.join("Panelin5K.exe").exists() && c.install_dir.join("sub\\x.dll").exists());
        let files: Vec<&str> = done.changes.iter().filter(|x| x.kind == "file").map(|x| x.value.as_str()).collect();
        assert_eq!(files.len(), 3, "two payload files and the setup copy: {files:?}");
        assert!(done.changes.iter().any(|x| x.kind == "dir"));
        FilesStep.uninstall(&mut c, &done.changes).unwrap();
        assert!(!c.install_dir.exists(), "everything this step made is gone");
    }

    #[test]
    fn an_upgrade_removes_files_the_new_version_lacks() {
        static OLD: &[(&str, &[u8])] = &[("Panelin5K.exe", b"1"), ("gone.dll", b"x")];
        static NEW: &[(&str, &[u8])] = &[("Panelin5K.exe", b"2")];
        let mut c = cx("files-upgrade");
        c.payload = std::sync::Arc::new(crate::payload::Payload::from_static(OLD));
        let first = FilesStep.install(&mut c).unwrap();
        let mut m = crate::manifest::Manifest::new("P", "e", "1", &c.install_dir, "t");
        m.steps.push(crate::manifest::StepRecord { step: "files".into(), changes: first.changes, note: None });
        c.prev = Some(m);
        c.payload = std::sync::Arc::new(crate::payload::Payload::from_static(NEW));
        FilesStep.install(&mut c).unwrap();
        assert_eq!(std::fs::read(c.install_dir.join("Panelin5K.exe")).unwrap(), b"2");
        assert!(!c.install_dir.join("gone.dll").exists());
        let _ = std::fs::remove_dir_all(&c.install_dir);
    }

    #[test]
    fn no_missing_driver_note_when_the_virtual_display_driver_is_carried() {
        static VDD: &[(&str, &[u8])] = &[("vdd/MttVDD.inf", b"inf")];
        let mut c = cx("driver-vdd");
        c.payload = std::sync::Arc::new(crate::payload::Payload::from_static(VDD));
        assert!(DriverStep.install(&mut c).unwrap().note.is_none() && c.notes.is_empty());
        let mut none = cx("driver-none");
        assert!(DriverStep.install(&mut none).unwrap().note.is_some(), "a setup with neither driver says so");
    }

    #[test]
    fn a_setup_without_payload_refuses() {
        assert!(FilesStep.install(&mut cx("files-empty")).unwrap_err().contains("no files"));
    }
}
