// SPDX-License-Identifier: GPL-3.0-only
//! Log file for the app and the engine: `%LOCALAPPDATA%\Panelin5K\Logs\panelin5k.log` (rotated at 4 MiB, one
//! old file kept). The windows-subsystem app has no console, so `init` can also point the process's stdout and
//! stderr at the file: everything the shared code prints with `eprintln!` then ends up in the log.
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

static LOG: OnceLock<Mutex<File>> = OnceLock::new();
const MAX_BYTES: u64 = 4 << 20;

pub fn default_dir() -> PathBuf { crate::link::Store::default_dir().join("Logs") }

/// Opens (and rotates) the log file in `dir`. Returns its path. Safe to call once; later calls are ignored.
pub fn init(dir: &Path, redirect_std: bool) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join("panelin5k.log");
    if std::fs::metadata(&path).map(|m| m.len() > MAX_BYTES).unwrap_or(false) {
        let _ = std::fs::rename(&path, dir.join("panelin5k.log.1"));
    }
    let f = OpenOptions::new().create(true).append(true).open(&path)?;
    #[cfg(windows)]
    if redirect_std {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::Console::{SetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE};
        let h = f.as_raw_handle();
        unsafe { SetStdHandle(STD_OUTPUT_HANDLE, h as _); SetStdHandle(STD_ERROR_HANDLE, h as _); }
    }
    #[cfg(not(windows))]
    let _ = redirect_std;
    let _ = LOG.set(Mutex::new(f));
    Ok(path)
}

/// `2026-12-22T09:35:57Z` for a Unix time (UTC), without a date crate.
pub fn iso(secs: u64) -> String {
    let (days, rem) = ((secs / 86400) as i64, secs % 86400);
    // Howard Hinnant's civil_from_days
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

fn write(level: &str, msg: &str) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let line = format!("[{} {level}] {msg}\n", iso(now));
    match LOG.get() {
        Some(f) => { if let Ok(mut f) = f.lock() { let _ = f.write_all(line.as_bytes()); } }
        None => eprint!("{line}"),
    }
}

pub fn info(msg: &str) { write("INFO ", msg) }
pub fn warn(msg: &str) { write("WARN ", msg) }
pub fn error(msg: &str) { write("ERROR", msg) }

#[cfg(test)]
mod tests {
    #[test]
    fn iso_formats_known_dates() {
        assert_eq!(super::iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(super::iso(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(super::iso(1_766_396_157), "2025-12-22T09:35:57Z");
    }
}
