// SPDX-License-Identifier: GPL-3.0-only
//! Panelin5K-Setup: the installer of the Windows sender, written in Rust (no MSI, no WiX).
//!
//! `Panelin5K-Setup.exe` carries its files inside (the app, the display service, the command-line sender and the
//! display driver package; see `build.rs` and `payload`), asks for administrator rights, and installs, upgrades or
//! removes Panelin5K as a list of [`plan::Step`]s. Every step records what it changed in
//! `%ProgramFiles%\Panelin5K\install.json`, a step that fails is undone together with the ones before it, and the
//! uninstall removes exactly what the manifest lists.
//!
//! Another edition uses this crate as a library: [`Setup::builder`] takes its own payload, extra steps (registering
//! a component, for example), licence text and names, and `run()` is the whole program.
//!
//! Command line: `/S` silent, `/uninstall`, `/AUTOSTART` or `/NOAUTOSTART` (start at sign-in; default: on for a new
//! install, unchanged for an upgrade), `/PURGE` (uninstall: also delete the user's settings), `/cleanup` (remove everything any version left,
//! see [`cleanup`]; with `/KEEPSETTINGS` the users' settings stay), `/verify` (print what the
//! app's setup checks find, and what a complete removal would take away). Exit codes: 0 done, 1 failed (rolled back), 2 wrong arguments, 3 a newer version is
//! installed, 4 the setup carries no files, 5 not elevated.
pub mod cleanup;
pub mod driver;
pub mod firewall;
pub mod log;
pub mod manifest;
pub mod payload;
pub mod plan;
pub mod shortcut;
pub mod steps;
pub mod sys;
pub mod vdd;
mod ui;

use log::Log;
use manifest::Manifest;
use panelin5k_windows::version;
use payload::Payload;
use plan::{Ctx, Options, Progress, Step};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub const PRODUCT: &str = "Panelin5K";
pub const SOURCE_URL: &str = "https://github.com/nextuse-io/panelin5k";

// ---------- the command line ----------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Args {
    pub silent: bool,
    pub uninstall: bool,
    pub autostart: Option<bool>,
    pub purge: bool,
    pub cleanup: bool,
    pub keep_settings: bool,
    pub verify: bool,
    /// Set by the setup itself when it starts a copy of itself from the temp folder (to uninstall).
    pub relaunched: bool,
}

pub fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut a = Args::default();
    for raw in args {
        let w = raw.trim_start_matches(['/', '-']).to_ascii_lowercase();
        match w.as_str() {
            "s" | "silent" | "quiet" => a.silent = true,
            "uninstall" => a.uninstall = true,
            "autostart" => a.autostart = Some(true),
            "noautostart" => a.autostart = Some(false),
            "purge" => a.purge = true,
            "cleanup" => a.cleanup = true,
            "keepsettings" => a.keep_settings = true,
            "verify" => a.verify = true,
            "relaunched" => a.relaunched = true,
            _ => return Err(format!("unknown argument {raw}. Use /S, /uninstall, /AUTOSTART, /NOAUTOSTART, /PURGE, /cleanup, /KEEPSETTINGS or /verify")),
        }
    }
    Ok(a)
}

// ---------- what the setup knows ----------

/// Everything an edition sets; see [`Setup::builder`].
pub struct Core {
    pub product: String,
    pub edition: String,
    pub publisher: String,
    pub version: String,
    pub about_url: String,
    pub licence: String,
    pub require_accept: bool,
    /// What the final page of an uninstall says is kept, besides the settings.
    pub kept: Vec<String>,
    pub stop_services: Vec<String>,
    /// Registry keys an edition's steps add, for the complete removal of a PC without a manifest.
    pub leftover_keys: Vec<String>,
    pub payload: Arc<Payload>,
    pub steps: Vec<Box<dyn Step>>,
}

/// What this run will do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    Install,
    Upgrade { from: String },
    Reinstall,
    Uninstall { version: String },
    NotInstalled,
    /// A newer version is installed; this older setup does not replace it.
    Newer { installed: String },
    NoPayload,
    /// The complete removal.
    Cleanup,
}

/// Decides the mode from what is installed. Pure.
pub fn decide_mode(installed: Option<&str>, ours: &str, uninstall: bool, payload_empty: bool) -> Mode {
    use std::cmp::Ordering::*;
    if uninstall {
        return match installed { Some(v) => Mode::Uninstall { version: v.into() }, None => Mode::NotInstalled };
    }
    if payload_empty { return Mode::NoPayload; }
    match installed {
        None => Mode::Install,
        Some(v) => match version::compare(v, ours) {
            Some(Greater) => Mode::Newer { installed: v.into() },
            Some(Equal) => Mode::Reinstall,
            _ => Mode::Upgrade { from: v.into() },
        },
    }
}

/// The result of an install or uninstall, for the final page and the exit code.
#[derive(Clone, Debug, Default)]
pub struct Report {
    pub ok: bool,
    pub title: String,
    pub message: String,
    pub notes: Vec<String>,
    pub warnings: Vec<String>,
    pub kept: Vec<String>,
    pub can_open: bool,
}

impl Report {
    pub fn to_json(&self) -> Value {
        json!({ "t": "done", "ok": self.ok, "title": self.title, "message": self.message, "notes": self.notes, "warnings": self.warnings, "kept": self.kept, "can_open": self.can_open })
    }
}

/// Paths to remove after this process has exited (its own file, the folders it ran from).
static DEFERRED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
/// Folders made by this run (a copy of the setup in %TEMP%, the window's web data) that go with everything in them.
pub(crate) static DEFERRED_TREES: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

impl Core {
    pub fn install_dir(&self) -> PathBuf { sys::program_files().join(&self.product) }
    pub fn data_dir(&self) -> PathBuf { sys::program_data().join(&self.product) }
    pub fn log_path(&self) -> PathBuf { self.data_dir().join("Setup").join("install.log") }

    pub fn installed(&self) -> Result<Option<Manifest>, String> { Manifest::load(&self.install_dir()) }

    pub fn mode(&self, uninstall: bool) -> Mode {
        let installed = self.installed().ok().flatten();
        decide_mode(installed.as_ref().map(|m| m.version.as_str()), &self.version, uninstall, self.payload.is_empty())
    }

    fn ctx(&self, opts: Options, log: Arc<Log>) -> Ctx {
        Ctx { product: self.product.clone(), edition: self.edition.clone(), version: self.version.clone(), install_dir: self.install_dir(), data_dir: self.data_dir(),
            payload: self.payload.clone(), opts, prev: self.installed().ok().flatten(), log, notes: vec![], warnings: vec![], deferred: vec![],
            about_url: self.about_url.clone(), publisher: self.publisher.clone(), stop_services: self.stop_services.clone() }
    }

    /// Installs or upgrades. `emit` gets progress events (`step`, `log`).
    pub fn install(&self, opts: Options, log: Arc<Log>, emit: &mut dyn FnMut(Value)) -> Report {
        let mut cx = self.ctx(opts, log);
        let upgrade = cx.prev.as_ref().map(|m| m.version.clone());
        cx.log(format!("{} {} {} ({}), install folder {}", if upgrade.is_some() { "upgrading" } else { "installing" }, self.product, self.version, self.edition, cx.install_dir.display()));
        if let Some(v) = &upgrade { cx.log(format!("replacing version {v}")); }
        let mut progress = |p: Progress| emit(json!({ "t": "step", "i": p.index, "n": p.total, "title": p.title }));
        match plan::install(&self.steps, &mut cx, &log::now_iso(), &mut progress) {
            Ok(_) => {
                cx.log("done");
                Report { ok: true, can_open: true, notes: cx.notes.clone(), warnings: cx.warnings.clone(),
                    title: if upgrade.is_some() { format!("{} is updated", self.product) } else { format!("{} is installed", self.product) },
                    message: format!("Version {}. Open it from the Start menu or the tray.", self.version), ..Default::default() }
            }
            Err(f) => {
                let mut warnings = cx.warnings.clone();
                warnings.extend(f.rollback_errors.iter().map(|e| format!("Could not undo: {e}")));
                Report { ok: false, title: "The installation did not finish".into(), notes: cx.notes.clone(), warnings,
                    message: format!("Step \"{}\" failed: {}. What had been installed was removed again. The log is {}.", f.step, f.error, self.log_path().display()), ..Default::default() }
            }
        }
    }

    /// Removes everything the manifest lists.
    pub fn uninstall(&self, opts: Options, log: Arc<Log>, emit: &mut dyn FnMut(Value)) -> Report {
        let purge = opts.purge_user_data;
        let mut cx = self.ctx(opts, log.clone());
        let mut kept = vec!["Your settings, pairing keys and received-file bookkeeping in %LOCALAPPDATA%\\Panelin5K".to_string(), "The Panelin5K Drop folder and the files in it".to_string()];
        if purge { kept.remove(0); }
        kept.extend(self.kept.iter().cloned());
        cx.log(format!("uninstalling {} (installed version {})", self.product, cx.prev.as_ref().map(|m| m.version.as_str()).unwrap_or("unknown")));
        if cx.prev.is_none() {
            return Report { ok: true, title: format!("{} is not installed", self.product), message: "There is nothing to remove.".into(), ..Default::default() };
        }
        if let Err(e) = steps::stop_running(&cx) { cx.warn(format!("could not stop Panelin5K: {e}")); }
        let mut progress = |p: Progress| emit(json!({ "t": "step", "i": p.index, "n": p.total, "title": p.title }));
        let errors = plan::uninstall(&self.steps, &mut cx, &mut progress);
        cx.log(if errors.is_empty() { "uninstall done".to_string() } else { format!("uninstall finished with problems: {}", errors.join("; ")) });
        // the setup's own folder: keep a copy of the log in %TEMP%, then delete it (the log is closed first)
        let copy = std::env::temp_dir().join(format!("{}-uninstall.log", self.product));
        let _ = std::fs::copy(self.log_path(), &copy);
        log.close();
        if errors.is_empty() {
            let _ = std::fs::remove_dir_all(self.data_dir().join("Setup"));
            let _ = std::fs::remove_dir(self.data_dir());
        }
        DEFERRED.lock().unwrap().extend(cx.deferred.iter().cloned());
        let mut warnings = cx.warnings.clone();
        warnings.extend(errors.iter().map(|e| format!("Not removed: {e}")));
        Report { ok: errors.is_empty(), kept: if errors.is_empty() { kept } else { vec![] }, notes: cx.notes.clone(), warnings,
            title: if errors.is_empty() { format!("{} is removed", self.product) } else { "The removal is not complete".into() },
            message: if errors.is_empty() { "The log of this removal is in your temp folder (Panelin5K-uninstall.log).".into() } else { format!("Some parts could not be removed. Run the uninstall again, or see {}.", copy.display()) },
            can_open: false }
    }
}

// ---------- the complete removal ----------

impl Core {
    /// What a complete removal would take away, as lines for people.
    pub fn leftovers(&self, keep_settings: bool) -> Vec<String> {
        let cx = self.ctx(Options::default(), Arc::new(Log::memory()));
        cleanup::scan(&cx, &self.leftover_keys, keep_settings).iter().map(cleanup::Item::describe).collect()
    }

    /// What a complete removal leaves.
    pub fn cleanup_keeps(&self, keep_settings: bool) -> Vec<String> {
        let mut kept = vec!["Files in the Panelin5K Drop folder".to_string(), "A Virtual Display Driver that you installed yourself".to_string()];
        if keep_settings { kept.push("Your settings, pairing keys and the start at sign-in".into()); }
        kept.extend(self.kept.iter().cloned());
        kept
    }

    /// Removes everything any version of Panelin5K left ([`cleanup`]).
    pub fn cleanup(&self, keep_settings: bool, log: Arc<Log>, emit: &mut dyn FnMut(Value)) -> Report {
        let mut cx = self.ctx(Options::default(), log);
        cx.log(format!("complete removal of {} (setup {})", self.product, self.version));
        let mut progress = |p: Progress| emit(json!({ "t": "step", "i": p.index, "n": p.total, "title": p.title }));
        let left = cleanup::run(&self.steps, &mut cx, &self.leftover_keys, keep_settings, &mut progress);
        cx.log(if left.is_empty() { "nothing is left".to_string() } else { format!("left: {}", left.join("; ")) });
        DEFERRED.lock().unwrap().extend(cx.deferred.iter().cloned());
        let mut warnings = cx.warnings.clone();
        warnings.extend(left.iter().map(|e| format!("Not removed: {e}")));
        Report { ok: left.is_empty(), notes: cx.notes.clone(), warnings, kept: self.cleanup_keeps(keep_settings), can_open: false,
            title: if left.is_empty() { format!("{} is removed", self.product) } else { "The removal is not complete".into() },
            message: format!("{}The log is {}.", if left.is_empty() { "" } else { "Restart Windows and run the removal again. " }, self.cleanup_log().display()) }
    }

    /// In %TEMP%, because the removal deletes the folder of the setup's own log.
    pub fn cleanup_log(&self) -> PathBuf { std::env::temp_dir().join(format!("{}-cleanup.log", self.product)) }
}

// ---------- after the process has exited ----------

/// The `cmd.exe` line that deletes `paths` (files with `del`, folders with `rmdir`, which only removes an empty one) and
/// `trees` (folders this run made itself in %TEMP%, with everything in them) a few seconds from now, after this
/// process has ended.
pub fn cleanup_command(paths: &[PathBuf], trees: &[PathBuf]) -> String {
    let mut parts = vec!["ping -n 4 127.0.0.1 >nul".to_string()];
    let (dirs, files): (Vec<&PathBuf>, Vec<&PathBuf>) = paths.iter().partition(|p| p.is_dir());
    for f in files { parts.push(format!("del /F /Q \"{}\" 2>nul", f.display())); }
    let mut dirs = dirs;
    dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    for d in dirs { parts.push(format!("rmdir \"{}\" 2>nul", d.display())); }
    for _ in 0..2 {
        for t in trees { parts.push(format!("rd /S /Q \"{}\" 2>nul", t.display())); }
        if !trees.is_empty() { parts.push("ping -n 4 127.0.0.1 >nul".into()); }
    }
    parts.join(" & ")
}

pub(crate) fn spawn_cleanup() {
    use std::os::windows::process::CommandExt;
    let paths: Vec<PathBuf> = DEFERRED.lock().unwrap().drain(..).collect();
    let trees: Vec<PathBuf> = DEFERRED_TREES.lock().unwrap().drain(..).collect();
    if paths.is_empty() && trees.is_empty() { return; }
    let line = cleanup_command(&paths, &trees);
    let _ = std::process::Command::new("cmd.exe").raw_arg(format!("/D /S /C \"{line}\"")).creation_flags(sys::CREATE_NO_WINDOW).spawn();
}

/// True when `exe` lies inside `dir`.
pub fn is_inside(exe: &Path, dir: &Path) -> bool {
    let n = |p: &Path| p.to_string_lossy().to_ascii_lowercase().replace('/', "\\");
    n(exe).starts_with(&format!("{}\\", n(dir).trim_end_matches('\\')))
}

// ---------- the program ----------

/// Builds a setup: the open edition's `main` is `Setup::builder(Payload::from_static(PAYLOAD_FILES)).run()`.
pub struct Setup(Core);

pub struct SetupBuilder(Core);

impl Setup {
    pub fn builder(payload: Payload) -> SetupBuilder {
        SetupBuilder(Core {
            product: PRODUCT.into(), edition: "Open source edition".into(), publisher: PRODUCT.into(),
            version: option_env!("P5K_SETUP_VERSION").unwrap_or(env!("CARGO_PKG_VERSION")).into(), about_url: SOURCE_URL.into(),
            licence: include_str!("../../../LICENSE").into(), require_accept: false, kept: vec![], stop_services: vec![], leftover_keys: vec![], payload: Arc::new(payload), steps: vec![] })
    }
}

impl SetupBuilder {
    /// What the edition is called (shown on the first page and kept in the manifest).
    pub fn edition(mut self, name: impl Into<String>) -> Self { self.0.edition = name.into(); self }
    pub fn publisher(mut self, name: impl Into<String>) -> Self { self.0.publisher = name.into(); self }
    /// The product version this setup installs (default: `P5K_VERSION` when it was built, else the crate version).
    pub fn version(mut self, v: impl Into<String>) -> Self { self.0.version = v.into(); self }
    pub fn about_url(mut self, u: impl Into<String>) -> Self { self.0.about_url = u.into(); self }
    /// The licence text on the first page; with `require_accept` the Install button waits for a tick box.
    pub fn licence(mut self, text: impl Into<String>, require_accept: bool) -> Self { self.0.licence = text.into(); self.0.require_accept = require_accept; self }
    /// More files for the install folder (an edition's own app and libraries replace files of the same name).
    pub fn payload(mut self, extra: Payload) -> Self { let base = (*self.0.payload).clone(); self.0.payload = Arc::new(base.merge(extra)); self }
    /// A step of the edition: it runs after the standard ones and is undone before them. It must record what it adds.
    pub fn extra_step(mut self, s: impl Step + 'static) -> Self { self.0.steps.push(Box::new(s)); self }
    /// A service to stop before files are replaced or removed, for a component of the edition that the service loads.
    pub fn stop_service(mut self, name: impl Into<String>) -> Self { self.0.stop_services.push(name.into()); self }
    /// A registry key (below HKLM, and below a user for a per-user registration) that a step of the edition adds.
    pub fn leftover_key(mut self, path: impl Into<String>) -> Self { self.0.leftover_keys.push(path.into()); self }
    /// A line for the final page of an uninstall: something else that is kept.
    pub fn kept(mut self, line: impl Into<String>) -> Self { self.0.kept.push(line.into()); self }
    pub fn build(self) -> Setup {
        let mut c = self.0;
        c.steps = steps::with_extras(std::mem::take(&mut c.steps));
        Setup(c)
    }

    /// Runs the program and exits the process.
    pub fn run(self) -> ! { self.build().run() }
}

impl Setup {
    pub fn core(&self) -> &Core { &self.0 }

    pub fn run(self) -> ! {
        let code = self.main();
        spawn_cleanup();
        std::process::exit(code)
    }

    fn main(self) -> i32 {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let a = match parse_args(&args) { Ok(a) => a, Err(e) => { console(&e, true); return 2; } };
        if a.silent || a.verify { attach_console(); }
        if a.verify { return verify(&self.0); }
        if !sys::is_elevated() {
            let m = "Panelin5K-Setup must run as administrator.";
            if a.silent { console(m, true); } else { ui::message_box("Panelin5K Setup", m); }
            return 5;
        }
        let core = Arc::new(self.0);
        let mode = if a.cleanup { Mode::Cleanup } else { core.mode(a.uninstall) };
        // An uninstall started from the install folder (Apps & features) runs from a copy in the temp folder, so the
        // folder, and the setup in it, can be deleted.
        if (a.uninstall || a.cleanup) && !a.relaunched {
            if let Ok(me) = std::env::current_exe() {
                if is_inside(&me, &core.install_dir()) {
                    match relaunch_from_temp(&me, &args, a.silent) { Ok(code) => return code, Err(e) => console(&format!("cannot start from the temp folder ({e}); continuing in place"), false) }
                }
            }
        }
        if a.relaunched { if let Ok(me) = std::env::current_exe() { if let Some(d) = me.parent() { DEFERRED_TREES.lock().unwrap().push(d.to_path_buf()); } } }
        let opts = Options { autostart: a.autostart, purge_user_data: a.purge, silent: a.silent };
        if a.silent { silent(&core, mode, opts, a.keep_settings) } else { ui::run(core, mode, a.autostart, opts) }
    }
}

fn attach_console() {
    unsafe { windows_sys::Win32::System::Console::AttachConsole(windows_sys::Win32::System::Console::ATTACH_PARENT_PROCESS); }
}

fn console(msg: &str, err: bool) {
    if err { eprintln!("{msg}"); } else { println!("{msg}"); }
}

/// Copies this exe to a new folder in %TEMP%, runs the copy with the same arguments (plus `/relaunched`) and returns its
/// exit code when the run is silent; a window run returns at once (the copy shows the window).
fn relaunch_from_temp(me: &Path, args: &[String], wait: bool) -> Result<i32, String> {
    let dir = std::env::temp_dir().join(format!("Panelin5K-Setup-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let copy = dir.join(me.file_name().unwrap_or_default());
    std::fs::copy(me, &copy).map_err(|e| e.to_string())?;
    let mut cmd = std::process::Command::new(&copy);
    cmd.args(args).arg("/relaunched");
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    if wait { return child.wait().map(|s| s.code().unwrap_or(1)).map_err(|e| e.to_string()); }
    Ok(0)
}

fn silent(core: &Arc<Core>, mode: Mode, opts: Options, keep_settings: bool) -> i32 {
    let log = Arc::new(Log::open(&if mode == Mode::Cleanup { core.cleanup_log() } else { core.log_path() }));
    log.listen(|l| println!("{l}"));
    let mut emit = |_: Value| {};
    let report = match mode {
        Mode::Install | Mode::Upgrade { .. } | Mode::Reinstall => core.install(opts, log, &mut emit),
        Mode::Uninstall { .. } => core.uninstall(opts, log, &mut emit),
        Mode::Cleanup => core.cleanup(keep_settings, log, &mut emit),
        Mode::NotInstalled => { println!("{} is not installed", core.product); return 0; }
        Mode::Newer { installed } => { eprintln!("version {installed} is installed, which is newer than this setup ({})", core.version); return 3; }
        Mode::NoPayload => { eprintln!("this setup carries no files"); return 4; }
    };
    println!("{}: {}", report.title, report.message);
    for n in report.notes.iter().chain(report.warnings.iter()) { println!("  {n}"); }
    if report.ok { 0 } else { 1 }
}

/// `/verify`: what the app's setup checks find for the installed exe (the installer must make them pass).
fn verify(core: &Core) -> i32 {
    use panelin5k_windows::checks::*;
    let exe = core.install_dir().join(steps::APP_EXE);
    let p = probe_system(&exe, steps::AUMID);
    let text = format!("exe: {} (exists: {})\ndriver in the driver store: {}\nservice: {:?}\nfirewall: {:?}\nshortcut with AppUserModelID: {}\ninstalled: {}\n",
        exe.display(), exe.exists(), p.driver, p.service, p.firewall, p.shortcut,
        core.installed().ok().flatten().map(|m| format!("{} {}", m.product, m.version)).unwrap_or_else(|| "no manifest".into()));
    let found = core.leftovers(false);
    let text = format!("{text}a complete removal (/cleanup) would take away {} item(s):\n{}", found.len(), found.iter().map(|l| format!("  {l}\n")).collect::<String>());
    // a program without a console window of its own also leaves the answer in a file
    print!("{text}");
    let _ = std::fs::write(std::env::temp_dir().join("Panelin5K-verify.txt"), &text);
    if p.firewall == Firewall::Allowed && p.shortcut && p.service == ServiceState::Running { 0 } else { 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(s: &[&str]) -> Vec<String> { s.iter().map(|x| x.to_string()).collect() }

    #[test]
    fn arguments() {
        assert_eq!(parse_args(&a(&[])).unwrap(), Args::default());
        let c = parse_args(&a(&["/cleanup", "/KEEPSETTINGS"])).unwrap();
        assert!(c.cleanup && c.keep_settings && !c.uninstall);
        let x = parse_args(&a(&["/S", "/uninstall", "/PURGE", "/NOAUTOSTART"])).unwrap();
        assert!(x.silent && x.uninstall && x.purge && x.autostart == Some(false));
        assert_eq!(parse_args(&a(&["--silent", "-autostart"])).unwrap().autostart, Some(true));
        assert!(parse_args(&a(&["/nope"])).unwrap_err().contains("/nope"));
    }

    #[test]
    fn mode_follows_the_installed_version() {
        assert_eq!(decide_mode(None, "1.0.0", false, false), Mode::Install);
        assert_eq!(decide_mode(Some("0.9.0"), "1.0.0", false, false), Mode::Upgrade { from: "0.9.0".into() });
        assert_eq!(decide_mode(Some("1.0.0"), "v1.0.0", false, false), Mode::Reinstall);
        assert_eq!(decide_mode(Some("1.1.0"), "1.0.0", false, false), Mode::Newer { installed: "1.1.0".into() });
        assert_eq!(decide_mode(Some("1.0.0-rc1"), "1.0.0", false, false), Mode::Upgrade { from: "1.0.0-rc1".into() });
        assert_eq!(decide_mode(None, "1.0.0", false, true), Mode::NoPayload);
        assert_eq!(decide_mode(Some("1.0.0"), "0.1.0", true, true), Mode::Uninstall { version: "1.0.0".into() }, "an uninstall needs no payload");
        assert_eq!(decide_mode(None, "1.0.0", true, false), Mode::NotInstalled);
    }

    #[test]
    fn inside_the_install_folder() {
        let d = Path::new("C:\\Program Files\\Panelin5K");
        assert!(is_inside(Path::new("c:\\program files\\panelin5k\\Panelin5K-Setup.exe"), d));
        assert!(!is_inside(Path::new("C:\\Program Files\\Panelin5K2\\x.exe"), d));
        assert!(!is_inside(Path::new("C:\\Temp\\Panelin5K-Setup.exe"), d));
    }

    #[test]
    fn the_cleanup_line_deletes_files_then_empty_folders_deepest_first() {
        let t = std::env::temp_dir().join(format!("p5k-cleanup-{}", std::process::id()));
        let inner = t.join("a");
        std::fs::create_dir_all(&inner).unwrap();
        let f = inner.join("x.exe");
        std::fs::write(&f, b"x").unwrap();
        let line = cleanup_command(&[t.clone(), f.clone(), inner.clone()], &[]);
        let (pf, pa, pt) = (line.find("x.exe").unwrap(), line.find(&format!("rmdir \"{}\"", inner.display())).unwrap(), line.find(&format!("rmdir \"{}\"", t.display())).unwrap());
        assert!(line.starts_with("ping") && pf < pa && pa < pt, "{line}");
        assert!(line.contains("del /F /Q") && !line.contains("rd /S"), "no recursive removal unless asked");
        assert!(cleanup_command(&[], &[t.clone()]).contains(&format!("rd /S /Q \"{}\"", t.display())));
        let _ = std::fs::remove_dir_all(&t);
    }

    #[test]
    fn the_report_json() {
        let r = Report { ok: true, title: "t".into(), kept: vec!["k".into()], ..Default::default() };
        let j = r.to_json();
        assert_eq!(j["t"], "done");
        assert_eq!(j["kept"][0], "k");
    }
}
