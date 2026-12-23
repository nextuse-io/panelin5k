// SPDX-License-Identifier: GPL-3.0-only
//! The daily update check: asks one URL for the newest release, compares its version with this build's and tells the
//! page ("Update available" in the flyout and Settings, with a link). It never downloads or installs anything, and it
//! can be switched off in Settings.
//!
//! The URL comes from the build (`P5K_UPDATE_URL` when compiling, or `AppBuilder::update_url`); the open build asks the
//! GitHub releases API of the public repository. The answer is GitHub's release JSON (`tag_name`, `html_url`) or the
//! simple form `{"version": "...", "url": "..."}`. HTTP is WinHTTP (system proxy and TLS, no extra crate).
//! State is `%LOCALAPPDATA%\Panelin5K\update.json`: the switch, when it last asked, and what it found.
use panelin5k_windows::{applog, link::Store, version};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Where the open build asks.
pub const DEFAULT_URL: &str = match option_env!("P5K_UPDATE_URL") {
    Some(u) if !u.is_empty() => u,
    _ => "https://api.github.com/repos/nextuse-io/panelin5k/releases/latest",
};
/// The version this build says it is (`P5K_VERSION` when compiling, else the crate version).
pub const CURRENT: &str = match option_env!("P5K_VERSION") {
    Some(v) if !v.is_empty() => v,
    _ => env!("CARGO_PKG_VERSION"),
};
const EVERY: u64 = 24 * 3600;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct State {
    pub enabled: bool,
    /// Unix time of the last successful check.
    pub last_check: u64,
    /// The newest version found and its page (empty when none).
    pub latest: String,
    pub url: String,
}

impl Default for State { fn default() -> Self { State { enabled: true, last_check: 0, latest: String::new(), url: String::new() } } }

impl State {
    /// A check is due when the switch is on and the last one is a day old (or lies in the future: a clock that went back).
    pub fn due(&self, now: u64) -> bool { self.enabled && (self.last_check > now || now - self.last_check >= EVERY) }
    /// Whether the version found is newer than `current`.
    pub fn available(&self, current: &str) -> bool { self.enabled && !self.latest.is_empty() && version::is_newer(&self.latest, current) }
    pub fn to_json(&self, current: &str) -> Value {
        json!({ "enabled": self.enabled, "available": self.available(current), "version": self.latest, "current": current, "url": self.url, "last_check": self.last_check })
    }
}

/// `(version, page)` from a release answer; None when it names no version. A page that is not https is dropped.
pub fn parse_release(body: &str) -> Option<(String, String)> {
    let v: Value = serde_json::from_str(body).ok()?;
    if v["draft"] == true || v["prerelease"] == true { return None; }
    let ver = v["tag_name"].as_str().or_else(|| v["version"].as_str())?.trim().to_string();
    version::parse(&ver)?;
    let url = v["html_url"].as_str().or_else(|| v["url"].as_str()).unwrap_or("").to_string();
    Some((ver, if url.starts_with("https://") { url } else { String::new() }))
}

fn file() -> PathBuf { Store::default_dir().join("update.json") }
static STATE: Mutex<Option<State>> = Mutex::new(None);

pub fn state() -> State {
    let mut g = STATE.lock().unwrap();
    g.get_or_insert_with(|| std::fs::read_to_string(file()).ok().and_then(|t| serde_json::from_str(t.trim_start_matches('\u{feff}')).ok()).unwrap_or_default()).clone()
}

fn store(s: State) {
    let _ = std::fs::create_dir_all(Store::default_dir());
    if let Ok(t) = serde_json::to_string_pretty(&s) { let _ = std::fs::write(file(), t); }
    *STATE.lock().unwrap() = Some(s);
}

pub fn set_enabled(on: bool) { let mut s = state(); s.enabled = on; store(s); }

/// The `update` part of the `app` event and the payload of the `update` event.
pub fn json() -> Value { let mut v = state().to_json(CURRENT); v["event"] = json!("update"); v }

/// The page to open for "Update available" (https only, as found by the last check).
pub fn page_url() -> Option<String> { Some(state().url).filter(|u| u.starts_with("https://")) }

fn now() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) }

/// One check now: fetch, compare, store. Returns the new state.
pub fn check(url: &str) -> Result<State, String> {
    let body = match http_get(url) {
        Ok(b) => b,
        // GitHub answers 404 for a repository that has no release yet: that is an answer ("nothing newer"), not a failure
        Err(e) if e == "HTTP status 404" => {
            let mut s = state();
            s.last_check = now();
            s.latest.clear();
            s.url.clear();
            store(s.clone());
            return Ok(s);
        }
        Err(e) => return Err(e),
    };
    let (latest, page) = parse_release(&body).ok_or("the answer names no release version")?;
    let mut s = state();
    s.last_check = now();
    s.latest = latest;
    s.url = page;
    store(s.clone());
    Ok(s)
}

/// Starts the background thread: a check at start when one is due, then once an hour looks whether a day has passed.
/// `changed` is called with the new `update` event when the result changed.
pub fn start(url: String, changed: impl Fn(Value) + Send + 'static) {
    if url.is_empty() { applog::info("update: no update URL in this build, the check is off"); return; }
    let spawned = std::thread::Builder::new().name("update-check".into()).spawn(move || loop {
        let s = state();
        if s.due(now()) {
            let before = s.to_json(CURRENT);
            match check(&url) {
                Ok(n) => {
                    applog::info(&format!("update: newest release {} (this is {CURRENT}), update available: {}", n.latest, n.available(CURRENT)));
                    if n.to_json(CURRENT)["version"] != before["version"] || n.to_json(CURRENT)["available"] != before["available"] { changed(json()); }
                }
                Err(e) => applog::warn(&format!("update: check failed: {e}")),
            }
        }
        // a failed check is tried again in an hour; a good one is not repeated for a day
        std::thread::sleep(Duration::from_secs(3600));
    });
    if let Err(e) = spawned { applog::warn(&format!("update: cannot start the check: {e}")); }
}

// ---------- WinHTTP ----------

fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() }

/// `(secure, host, port, path)` of an http(s) URL.
pub fn split_url(url: &str) -> Option<(bool, String, u16, String)> {
    let (secure, rest) = if let Some(r) = url.strip_prefix("https://") { (true, r) } else { (false, url.strip_prefix("http://")?) };
    let (hostport, path) = match rest.find('/') { Some(i) => (&rest[..i], &rest[i..]), None => (rest, "/") };
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) => (h, p.parse().ok()?),
        None => (hostport, if secure { 443 } else { 80 }),
    };
    if host.is_empty() { return None; }
    Some((secure, host.to_string(), port, path.to_string()))
}

fn http_get(url: &str) -> Result<String, String> {
    use windows_sys::Win32::Networking::WinHttp::*;
    let (secure, host, port, path) = split_url(url).ok_or("not an http(s) URL")?;
    struct H(*mut std::ffi::c_void);
    impl Drop for H { fn drop(&mut self) { if !self.0.is_null() { unsafe { WinHttpCloseHandle(self.0) }; } } }
    unsafe {
        let agent = wide("Panelin5K-update-check");
        let session = H(WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, std::ptr::null(), std::ptr::null(), 0));
        if session.0.is_null() { return Err("WinHttpOpen failed".into()); }
        WinHttpSetTimeouts(session.0, 5000, 5000, 10000, 15000);
        let conn = H(WinHttpConnect(session.0, wide(&host).as_ptr(), port, 0));
        if conn.0.is_null() { return Err("cannot connect".into()); }
        let req = H(WinHttpOpenRequest(conn.0, wide("GET").as_ptr(), wide(&path).as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null_mut(), if secure { WINHTTP_FLAG_SECURE } else { 0 }));
        if req.0.is_null() { return Err("cannot open the request".into()); }
        let hdr = wide("Accept: application/vnd.github+json, application/json\r\n");
        if WinHttpSendRequest(req.0, hdr.as_ptr(), u32::MAX, std::ptr::null(), 0, 0, 0) == 0 { return Err(format!("send failed (error {})", windows_sys::Win32::Foundation::GetLastError())); }
        if WinHttpReceiveResponse(req.0, std::ptr::null_mut()) == 0 { return Err(format!("no answer (error {})", windows_sys::Win32::Foundation::GetLastError())); }
        let mut status = 0u32;
        let mut len = 4u32;
        WinHttpQueryHeaders(req.0, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, std::ptr::null(), &mut status as *mut u32 as *mut _, &mut len, std::ptr::null_mut());
        if status != 200 { return Err(format!("HTTP status {status}")); }
        let mut out = Vec::new();
        let mut buf = vec![0u8; 16384];
        loop {
            let mut n = 0u32;
            if WinHttpReadData(req.0, buf.as_mut_ptr() as *mut _, buf.len() as u32, &mut n) == 0 { return Err("read failed".into()); }
            if n == 0 { break; }
            out.extend_from_slice(&buf[..n as usize]);
            if out.len() > 1 << 20 { return Err("the answer is too large".into()); }
        }
        String::from_utf8(out).map_err(|_| "the answer is not text".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_release_answers() {
        let b = r#"{"tag_name":"v0.3.0","html_url":"https://github.com/nextuse-io/panelin5k/releases/tag/v0.3.0","draft":false,"prerelease":false,"assets":[]}"#;
        assert_eq!(parse_release(b), Some(("v0.3.0".into(), "https://github.com/nextuse-io/panelin5k/releases/tag/v0.3.0".into())));
        assert_eq!(parse_release(r#"{"version":"1.2.0","url":"https://example.com/d"}"#), Some(("1.2.0".into(), "https://example.com/d".into())));
        // a page that is not https is dropped, not opened
        assert_eq!(parse_release(r#"{"tag_name":"1.0","html_url":"file:///c:/x"}"#), Some(("1.0".into(), String::new())));
        assert_eq!(parse_release(r#"{"tag_name":"v1.0","prerelease":true}"#), None);
        assert_eq!(parse_release(r#"{"tag_name":"nightly"}"#), None);
        assert_eq!(parse_release("<html>"), None);
    }

    #[test]
    fn once_a_day_and_only_when_on() {
        let mut s = State::default();
        assert!(s.due(1_000_000));
        s.last_check = 1_000_000;
        assert!(!s.due(1_000_000 + EVERY - 1));
        assert!(s.due(1_000_000 + EVERY));
        assert!(s.due(999_999), "a clock that went back asks again");
        s.enabled = false;
        assert!(!s.due(10_000_000));
    }

    #[test]
    fn available_only_for_a_newer_version() {
        let mut s = State { latest: "v0.2.0".into(), url: "https://x/y".into(), ..State::default() };
        assert!(s.available("0.1.0"));
        assert!(!s.available("0.2.0"));
        assert!(!s.available("0.3.0"));
        s.enabled = false;
        assert!(!s.available("0.1.0"), "switched off: nothing is announced");
        let j = State { latest: "0.2.0".into(), ..State::default() }.to_json("0.1.0");
        assert_eq!(j["available"], true);
        assert_eq!(j["current"], "0.1.0");
    }

    #[test]
    fn urls_split() {
        assert_eq!(split_url("https://api.github.com/repos/a/b/releases/latest"), Some((true, "api.github.com".into(), 443, "/repos/a/b/releases/latest".into())));
        assert_eq!(split_url("http://localhost:8080"), Some((false, "localhost".into(), 8080, "/".into())));
        assert_eq!(split_url("ftp://x"), None);
        assert_eq!(split_url("https:///x"), None);
    }

    #[test]
    fn the_default_url_is_the_public_repository() {
        if option_env!("P5K_UPDATE_URL").is_none() { assert!(DEFAULT_URL.starts_with("https://api.github.com/repos/nextuse-io/panelin5k/")); }
    }
}
