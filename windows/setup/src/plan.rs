// SPDX-License-Identifier: GPL-3.0-only
//! The install plan: an ordered list of [`Step`]s, run in order for an install or an upgrade, undone in reverse order
//! when one fails (rollback) and in reverse order again for an uninstall, driven by what the manifest recorded.
//!
//! A step adds things and reports them as [`Change`]s. It must clean up its own partial work when it fails (it does not
//! return changes then); the runner undoes the steps that finished. An upgrade keeps what an older install already had:
//! a rollback removes only changes that the previous manifest did not hold.
use crate::log::Log;
use crate::manifest::{Change, Manifest, StepRecord};
use crate::payload::Payload;
use std::path::PathBuf;
use std::sync::Arc;

/// The choices of the person running the setup.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Start Panelin5K when the installing user signs in. None: keep what an older install had (a fresh install: on).
    pub autostart: Option<bool>,
    /// Uninstall only: also delete the settings of the installing user.
    pub purge_user_data: bool,
    /// `/S`: nothing may be asked.
    pub silent: bool,
}

/// What every step sees.
pub struct Ctx {
    pub product: String,
    pub edition: String,
    pub version: String,
    pub install_dir: PathBuf,
    /// `%ProgramData%\Panelin5K`: the setup's log, the service's log.
    pub data_dir: PathBuf,
    pub payload: Arc<Payload>,
    pub opts: Options,
    /// The manifest of the install being replaced (an upgrade), or of the one being removed (an uninstall).
    pub prev: Option<Manifest>,
    pub log: Arc<Log>,
    /// Messages for the final page (a skipped driver, for example).
    pub notes: Vec<String>,
    pub warnings: Vec<String>,
    /// Paths to delete after this process exits (a running setup cannot delete its own file).
    pub deferred: Vec<PathBuf>,
    pub about_url: String,
    /// Shown as the publisher in Apps & features.
    pub publisher: String,
    /// More services to stop before files are replaced or removed (an edition's component may be loaded by one).
    pub stop_services: Vec<String>,
}

impl Ctx {
    /// An empty context for tests of a step (no payload, no previous install, no log file).
    pub fn blank(install_dir: PathBuf) -> Ctx {
        Ctx { product: "Panelin5K".into(), edition: "test".into(), version: "0.0.0".into(), data_dir: install_dir.join("data"), install_dir, payload: Arc::new(Payload::default()),
            opts: Options::default(), prev: None, log: Arc::new(Log::memory()), notes: vec![], warnings: vec![], deferred: vec![], about_url: String::new(),
            publisher: "Test".into(), stop_services: vec![] }
    }

    pub fn log(&self, line: impl AsRef<str>) { self.log.line(line.as_ref()); }
    pub fn note(&mut self, line: impl Into<String>) { let l = line.into(); self.log.line(&format!("note: {l}")); self.notes.push(l); }
    pub fn warn(&mut self, line: impl Into<String>) { let l = line.into(); self.log.line(&format!("warning: {l}")); self.warnings.push(l); }
    /// Whether the install being replaced already had this change.
    pub fn had(&self, c: &Change) -> bool { self.prev.as_ref().is_some_and(|m| m.has(c)) }
}

/// What a step did.
#[derive(Default, Debug)]
pub struct Done {
    pub changes: Vec<Change>,
    pub note: Option<String>,
}

pub trait Step: Send + Sync {
    /// Short stable name, kept in the manifest.
    fn id(&self) -> &'static str;
    /// What the progress page says while this step runs ("Copying files").
    fn title(&self) -> String;
    fn install(&self, cx: &mut Ctx) -> Result<Done, String>;
    /// Removes what `changes` lists (and may do more cleanup that belongs to the step). Must tolerate things that are
    /// already gone. Called for an uninstall and for a rollback.
    fn uninstall(&self, cx: &mut Ctx, changes: &[Change]) -> Result<(), String>;
    /// Uninstall with "also remove my settings": delete per-user data this step is responsible for.
    fn purge_user_data(&self, _cx: &mut Ctx) -> Result<(), String> { Ok(()) }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Progress {
    pub index: usize,
    pub total: usize,
    pub title: String,
}

#[derive(Debug)]
pub struct Failure {
    pub step: String,
    pub error: String,
    /// Steps that were undone, in the order they were undone.
    pub rolled_back: Vec<String>,
    pub rollback_errors: Vec<String>,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "{}: {}", self.step, self.error) }
}

/// Changes of `rec` that an older install did not already have.
fn fresh(cx: &Ctx, rec: &StepRecord) -> Vec<Change> { rec.changes.iter().filter(|c| !cx.had(c)).cloned().collect() }

fn new_manifest(cx: &Ctx, at: &str) -> Manifest { Manifest::new(&cx.product, &cx.edition, &cx.version, &cx.install_dir, at) }

/// Runs every step in order, saving the manifest after each. On a failure undoes the finished steps in reverse and
/// returns the failure; the previous manifest (an upgrade) is put back.
pub fn install(steps: &[Box<dyn Step>], cx: &mut Ctx, at: &str, progress: &mut dyn FnMut(Progress)) -> Result<Manifest, Failure> {
    let mut manifest = new_manifest(cx, at);
    for (i, step) in steps.iter().enumerate() {
        progress(Progress { index: i, total: steps.len(), title: step.title() });
        cx.log(format!("step {}/{}: {} ({})", i + 1, steps.len(), step.title(), step.id()));
        match step.install(cx) {
            Ok(done) => {
                if let Some(n) = &done.note { cx.log(format!("  {}: {n}", step.id())); }
                manifest.steps.push(StepRecord { step: step.id().into(), changes: done.changes, note: done.note });
                // the manifest lives in the install folder, which the files step creates (and records): do not make it before
                if !cx.install_dir.exists() { continue; }
                if let Err(e) = manifest.save(&cx.install_dir) { cx.warn(format!("cannot save the install manifest: {e}")); }
            }
            Err(error) => {
                cx.log(format!("step {} FAILED: {error}", step.id()));
                let mut f = Failure { step: step.id().into(), error, rolled_back: vec![], rollback_errors: vec![] };
                rollback(steps, cx, &manifest, &mut f);
                return Err(f);
            }
        }
    }
    Ok(manifest)
}

fn rollback(steps: &[Box<dyn Step>], cx: &mut Ctx, manifest: &Manifest, f: &mut Failure) {
    cx.log("rolling back");
    for rec in manifest.steps.iter().rev() {
        let Some(step) = steps.iter().find(|s| s.id() == rec.step) else { continue };
        let changes = fresh(cx, rec);
        match step.uninstall(cx, &changes) {
            Ok(()) => f.rolled_back.push(rec.step.clone()),
            Err(e) => { cx.log(format!("rollback of {} failed: {e}", rec.step)); f.rollback_errors.push(format!("{}: {e}", rec.step)); f.rolled_back.push(rec.step.clone()); }
        }
    }
    match cx.prev.clone() {
        Some(p) => { let _ = p.save(&cx.install_dir); }
        None => {
            let _ = std::fs::remove_file(Manifest::path(&cx.install_dir));
            let _ = std::fs::remove_dir(&cx.install_dir); // only when empty
        }
    }
}

/// Undoes an install, reading the manifest in `cx.prev`: steps in reverse order, each given what it recorded. A step that
/// fails does not stop the others; its error is returned in the list. The manifest and the install folder go last (when
/// empty).
pub fn uninstall(steps: &[Box<dyn Step>], cx: &mut Ctx, progress: &mut dyn FnMut(Progress)) -> Vec<String> {
    let mut errors = Vec::new();
    let Some(m) = cx.prev.clone() else { cx.warn("nothing is installed (no install manifest)"); return errors };
    let total = m.steps.len();
    for (i, rec) in m.steps.iter().rev().enumerate() {
        match steps.iter().find(|s| s.id() == rec.step) {
            Some(step) => {
                progress(Progress { index: i, total, title: step.title() });
                cx.log(format!("remove {}/{}: {} ({})", i + 1, total, step.title(), step.id()));
                if let Err(e) = step.uninstall(cx, &rec.changes) { cx.log(format!("  {} FAILED: {e}", rec.step)); errors.push(format!("{}: {e}", rec.step)); }
                if cx.opts.purge_user_data { if let Err(e) = step.purge_user_data(cx) { errors.push(format!("{} (settings): {e}", rec.step)); } }
            }
            None => {
                let e = format!("{}: this setup does not know the step, its {} change(s) remain", rec.step, rec.changes.len());
                cx.log(&e);
                errors.push(e);
            }
        }
    }
    if errors.is_empty() {
        let _ = std::fs::remove_file(Manifest::path(&cx.install_dir));
        let _ = std::fs::remove_dir(&cx.install_dir);
    }
    errors
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::path::Path;
    use std::sync::Mutex;

    pub type Calls = Arc<Mutex<Vec<String>>>;

    pub struct Fake { pub id: &'static str, pub calls: Calls, pub fail: bool, pub fail_undo: bool, pub changes: Vec<Change> }

    impl Step for Fake {
        fn id(&self) -> &'static str { self.id }
        fn title(&self) -> String { format!("do {}", self.id) }
        fn install(&self, _cx: &mut Ctx) -> Result<Done, String> {
            self.calls.lock().unwrap().push(format!("install {}", self.id));
            if self.fail { Err("boom".into()) } else { Ok(Done { changes: self.changes.clone(), note: None }) }
        }
        fn uninstall(&self, _cx: &mut Ctx, changes: &[Change]) -> Result<(), String> {
            self.calls.lock().unwrap().push(format!("undo {} [{}]", self.id, changes.iter().map(|c| c.value.as_str()).collect::<Vec<_>>().join(",")));
            if self.fail_undo { Err("cannot undo".into()) } else { Ok(()) }
        }
    }

    pub fn fake(id: &'static str, calls: &Calls) -> Fake { Fake { id, calls: calls.clone(), fail: false, fail_undo: false, changes: vec![Change::new("x", id)] } }

    pub fn cx(name: &str) -> Ctx {
        let d = std::env::temp_dir().join(format!("p5k-setup-plan-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("pf")).unwrap(); // as if the files step had made the install folder
        Ctx { product: "Panelin5K".into(), edition: "test".into(), version: "1.0.0".into(), install_dir: d.join("pf"), data_dir: d.join("pd"),
            payload: Arc::new(Payload::default()), opts: Options::default(), prev: None, log: Arc::new(Log::memory()), notes: vec![], warnings: vec![], deferred: vec![],
            about_url: String::new(), publisher: "Test".into(), stop_services: vec![] }
    }

    fn boxed(v: Vec<Fake>) -> Vec<Box<dyn Step>> { v.into_iter().map(|f| Box::new(f) as Box<dyn Step>).collect() }

    #[test]
    fn steps_run_in_order_and_the_manifest_follows() {
        let calls: Calls = Default::default();
        let steps = boxed(vec![fake("a", &calls), fake("b", &calls), fake("c", &calls)]);
        let mut c = cx("order");
        let mut seen = vec![];
        let m = install(&steps, &mut c, "t", &mut |p| seen.push(p.title)).unwrap();
        assert_eq!(*calls.lock().unwrap(), ["install a", "install b", "install c"]);
        assert_eq!(seen, ["do a", "do b", "do c"]);
        assert_eq!(m.steps.len(), 3);
        assert_eq!(Manifest::load(&c.install_dir).unwrap().unwrap(), m);
    }

    #[test]
    fn a_failure_undoes_the_finished_steps_in_reverse_and_leaves_nothing() {
        let calls: Calls = Default::default();
        let mut c3 = fake("c", &calls);
        c3.fail = true;
        let steps = boxed(vec![fake("a", &calls), fake("b", &calls), c3, fake("d", &calls)]);
        let mut c = cx("rollback");
        let f = install(&steps, &mut c, "t", &mut |_| {}).unwrap_err();
        assert_eq!(f.step, "c");
        assert_eq!(f.error, "boom");
        assert_eq!(*calls.lock().unwrap(), ["install a", "install b", "install c", "undo b [b]", "undo a [a]"]);
        assert_eq!(f.rolled_back, ["b", "a"]);
        assert!(!Manifest::path(&c.install_dir).exists(), "a fresh install that failed leaves no manifest");
    }

    #[test]
    fn a_failed_rollback_step_does_not_stop_the_others() {
        let calls: Calls = Default::default();
        let mut b = fake("b", &calls);
        b.fail_undo = true;
        let mut c3 = fake("c", &calls);
        c3.fail = true;
        let steps = boxed(vec![fake("a", &calls), b, c3]);
        let f = install(&steps, &mut cx("rb-err"), "t", &mut |_| {}).unwrap_err();
        assert_eq!(f.rolled_back, ["b", "a"]);
        assert_eq!(f.rollback_errors, ["b: cannot undo"]);
        assert!(calls.lock().unwrap().contains(&"undo a [a]".to_string()));
    }

    #[test]
    fn a_failed_upgrade_keeps_what_the_old_install_had() {
        let calls: Calls = Default::default();
        let mut old = Manifest::new("Panelin5K", "test", "0.9.0", Path::new("x"), "t");
        old.steps.push(StepRecord { step: "a".into(), changes: vec![Change::new("x", "a")], note: None });
        let mut c = cx("upgrade-fail");
        c.prev = Some(old.clone());
        let mut b = fake("b", &calls);
        b.fail = true;
        let steps = boxed(vec![fake("a", &calls), b]);
        install(&steps, &mut c, "t", &mut |_| {}).unwrap_err();
        // step a's change existed before: nothing is passed to its undo
        assert_eq!(*calls.lock().unwrap(), ["install a", "install b", "undo a []"]);
        assert_eq!(Manifest::load(&c.install_dir).unwrap().unwrap(), old, "the old manifest is back");
    }

    #[test]
    fn uninstall_goes_in_reverse_with_what_was_recorded_and_reports_unknown_steps() {
        let calls: Calls = Default::default();
        let steps = boxed(vec![fake("a", &calls), fake("b", &calls)]);
        let mut c = cx("uninstall");
        let m = install(&steps, &mut c, "t", &mut |_| {}).unwrap();
        calls.lock().unwrap().clear();
        let mut m2 = m.clone();
        m2.steps.push(StepRecord { step: "extra".into(), changes: vec![Change::new("x", "e")], note: None });
        c.prev = Some(m2);
        let errs = uninstall(&steps, &mut c, &mut |_| {});
        assert_eq!(*calls.lock().unwrap(), ["undo b [b]", "undo a [a]"]);
        assert_eq!(errs.len(), 1);
        assert!(errs[0].starts_with("extra:"));
        assert!(Manifest::path(&c.install_dir).exists(), "an incomplete uninstall keeps the manifest so it can be run again");
    }

    #[test]
    fn a_clean_uninstall_removes_the_manifest_and_the_folder() {
        let calls: Calls = Default::default();
        let steps = boxed(vec![fake("a", &calls)]);
        let mut c = cx("uninstall-clean");
        let m = install(&steps, &mut c, "t", &mut |_| {}).unwrap();
        c.prev = Some(m);
        assert!(uninstall(&steps, &mut c, &mut |_| {}).is_empty());
        assert!(!c.install_dir.exists());
    }
}
