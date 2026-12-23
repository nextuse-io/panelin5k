// SPDX-License-Identifier: GPL-3.0-only
//! The setup's log: `%ProgramData%\Panelin5K\Setup\install.log` (appended, every line time-stamped), and an optional
//! listener that gets each line too (the window's detail view, the console in silent mode).
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

type Listener = Box<dyn Fn(&str) + Send>;

#[derive(Default)]
pub struct Log {
    file: Mutex<Option<File>>,
    listener: Mutex<Option<Listener>>,
}

pub fn now_iso() -> String {
    panelin5k_windows::applog::iso(SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0))
}

impl Log {
    /// A log with no file (tests).
    pub fn memory() -> Log { Log::default() }

    pub fn open(path: &Path) -> Log {
        if let Some(d) = path.parent() { let _ = std::fs::create_dir_all(d); }
        Log { file: Mutex::new(OpenOptions::new().create(true).append(true).open(path).ok()), listener: Mutex::new(None) }
    }

    pub fn listen(&self, f: impl Fn(&str) + Send + 'static) { *self.listener.lock().unwrap() = Some(Box::new(f)); }

    pub fn line(&self, text: &str) {
        let line = format!("[{}] {text}", now_iso());
        if let Some(f) = self.file.lock().unwrap().as_mut() { let _ = writeln!(f, "{line}"); }
        if let Some(l) = self.listener.lock().unwrap().as_ref() { l(&line); }
    }

    /// Closes the file (before the folder holding it is deleted).
    pub fn close(&self) { *self.file.lock().unwrap() = None; }
}
