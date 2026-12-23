// SPDX-License-Identifier: GPL-3.0-only
//! The pipe protocol between the app and the display service (`Panelin5KService.exe`), and the client side of it.
//!
//! The service is the only part of Panelin5K that runs with elevated rights; it can create and remove the one virtual
//! display, nothing else. The pipe carries one JSON object per line in each direction (UTF-8, `\n`), request then
//! answer. A connection owns at most one display: the display lives as long as the connection, so a crashed app
//! cannot leave a ghost monitor behind.
//!
//! Requests (`cmd`):
//! | cmd | fields | answer |
//! |---|---|---|
//! | `hello` | | `{"ok":true,"proto":1,"version":"..."}` |
//! | `create` | `instance`, `width`, `height`, `hz`, `ppi`, `modes` [[w,h,hz],..] (max 16), `preferred` [w,h,hz] | `{"ok":true,"display":{...}}` or `{"ok":false,"code":"busy|bad_request|driver|failed","error":"..."}` |
//! | `remove` | | `{"ok":true}` (also when there is no display) |
//! | `status` | | `{"ok":true}` with `"display":{"instance","width","height","hz","age_ms"}` when this connection holds one |
//!
//! Nothing in a request is a path, a command line or a device id: the service builds the device from the validated
//! numbers and an instance name that matches `Panelin5K-[A-Za-z0-9-]{1,40}`. Every field is range-checked.
use crate::vdisplay::{DisplaySpec, MAX_MODES};
use serde::{Deserialize, Serialize};

pub const PROTO_VERSION: u32 = 1;
/// The service's pipe.
pub const PIPE_NAME: &str = r"\\.\pipe\Panelin5KService";
/// A request or an answer is one line of at most this many bytes.
pub const MAX_LINE: usize = 16 * 1024;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "cmd", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Hello,
    Create(CreateArgs),
    Remove,
    Status,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CreateArgs {
    pub instance: String,
    pub width: u32,
    pub height: u32,
    pub hz: u32,
    pub ppi: u32,
    #[serde(default)]
    pub modes: Vec<[u32; 3]>,
    /// The mode Windows should pick first: `[width, height, hz]`. When absent: width, height, hz.
    #[serde(default)]
    pub preferred: Option<[u32; 3]>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct DisplayInfo {
    pub instance: String,
    pub width: u32,
    pub height: u32,
    pub hz: u32,
    #[serde(default)]
    pub age_ms: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Response {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// `busy` (another session holds the display), `bad_request`, `driver` (device could not start), `failed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proto: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<DisplayInfo>,
}

impl Response {
    pub fn ok() -> Self { Response { ok: true, ..Default::default() } }
    pub fn fail(code: &str, msg: impl Into<String>) -> Self { Response { ok: false, code: Some(code.into()), error: Some(msg.into()), ..Default::default() } }
}

pub fn valid_instance(s: &str) -> bool {
    s.strip_prefix("Panelin5K-").is_some_and(|r| (1..=40).contains(&r.len()) && r.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
}

fn sane_mode(m: [u32; 3]) -> bool {
    (640..=16384).contains(&m[0]) && (480..=16384).contains(&m[1]) && (1..=240).contains(&m[2])
}

impl CreateArgs {
    /// Checks every field and turns the request into what the driver needs. Anything odd is refused.
    pub fn validate(&self) -> Result<DisplaySpec, String> {
        if !valid_instance(&self.instance) { return Err("bad instance name".into()); }
        let pref = self.preferred.unwrap_or([self.width, self.height, self.hz]);
        if !sane_mode(pref) || !sane_mode([self.width, self.height, self.hz]) { return Err("display size or refresh rate out of range".into()); }
        if !(50..=1000).contains(&self.ppi) { return Err("ppi out of range".into()); }
        if self.modes.len() > MAX_MODES { return Err(format!("at most {MAX_MODES} modes")); }
        if !self.modes.iter().all(|m| sane_mode(*m)) { return Err("a mode is out of range".into()); }
        let extra: Vec<(u32, u32, u32)> = self.modes.iter().map(|m| (m[0], m[1], m[2])).filter(|m| *m != (pref[0], pref[1], pref[2])).collect();
        Ok(DisplaySpec { width: pref[0], height: pref[1], hz: pref[2], ppi: self.ppi, extra_modes: extra })
    }

    pub fn from_spec(spec: &DisplaySpec, instance: &str) -> Self {
        CreateArgs { instance: instance.to_string(), width: spec.width, height: spec.height, hz: spec.hz, ppi: spec.ppi,
            modes: spec.extra_modes.iter().map(|m| [m.0, m.1, m.2]).collect(), preferred: Some([spec.width, spec.height, spec.hz]) }
    }
}

/// Parses one request line.
pub fn parse_request(line: &str) -> Result<Request, String> {
    if line.len() > MAX_LINE { return Err("request too long".into()); }
    serde_json::from_str::<Request>(line.trim()).map_err(|e| format!("bad request: {e}"))
}

pub fn to_line<T: Serialize>(v: &T) -> String {
    let mut s = serde_json::to_string(v).unwrap_or_else(|_| "{\"ok\":false}".into());
    s.push('\n');
    s
}

// ---------------------------------------------------------------- client

#[cfg(windows)]
pub use client::*;

#[cfg(windows)]
mod client {
    use super::*;
    use std::fs::{File, OpenOptions};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::os::windows::io::AsRawHandle;
    use std::time::Duration;

    /// Why the service could not be reached.
    #[derive(Debug)]
    pub enum Unreachable {
        /// No pipe: the service is not installed or not running.
        NotRunning,
        /// The pipe exists but access was refused, or it is busy.
        Refused(String),
    }

    /// One connection to the service. It owns the display it created: dropping it (or the process dying) removes the display.
    pub struct ServiceClient {
        reader: BufReader<File>,
        writer: File,
    }

    impl ServiceClient {
        pub fn connect() -> Result<Self, Unreachable> { Self::connect_to(PIPE_NAME) }

        pub fn connect_to(name: &str) -> Result<Self, Unreachable> {
            let mut last = None;
            for _ in 0..40 {
                match OpenOptions::new().read(true).write(true).open(name) {
                    Ok(f) => {
                        let writer = f.try_clone().map_err(|e| Unreachable::Refused(e.to_string()))?;
                        return Ok(ServiceClient { reader: BufReader::new(f), writer });
                    }
                    Err(e) if e.raw_os_error() == Some(2) || e.raw_os_error() == Some(3) => return Err(Unreachable::NotRunning), // file / path not found
                    Err(e) if e.raw_os_error() == Some(231) => { last = Some(e); std::thread::sleep(Duration::from_millis(50)); } // ERROR_PIPE_BUSY
                    Err(e) if e.raw_os_error() == Some(5) => return Err(Unreachable::Refused("access to the Panelin5K display service was denied".into())),
                    Err(e) => return Err(Unreachable::Refused(e.to_string())),
                }
            }
            Err(Unreachable::Refused(format!("the display service is busy: {}", last.map(|e| e.to_string()).unwrap_or_default())))
        }

        /// The pipe's server runs in session 0 (a service), not in a process that took the pipe name in a user session.
        pub fn server_is_a_service(&self) -> bool {
            use windows_sys::Win32::System::Pipes::GetNamedPipeServerSessionId;
            let mut id = u32::MAX;
            unsafe { GetNamedPipeServerSessionId(self.writer.as_raw_handle() as _, &mut id) != 0 && id == 0 }
        }

        /// Sends a request and waits for the answer (`wait` at most: a stuck service is reported, not waited for forever).
        pub fn call(&mut self, req: &Request, wait: Duration) -> Result<Response, String> {
            self.writer.write_all(to_line(req).as_bytes()).map_err(|e| format!("the display service went away: {e}"))?;
            let (tx, rx) = std::sync::mpsc::channel();
            let mut line = String::new();
            let reader = &mut self.reader;
            let handle = self.writer.as_raw_handle() as usize;
            let waited: Result<(), String> = std::thread::scope(|s| {
                s.spawn(|| {
                    let r = reader.by_ref().take(MAX_LINE as u64).read_line(&mut line);
                    let _ = tx.send(r.map(|_| ()).map_err(|e| e.to_string()));
                });
                match rx.recv_timeout(wait) {
                    Ok(Ok(())) => Ok(()),
                    Ok(Err(e)) => Err(format!("the display service went away: {e}")),
                    Err(_) => {
                        // Cancel the blocked read so the scope can end.
                        unsafe { windows_sys::Win32::System::IO::CancelIoEx(handle as _, std::ptr::null()) };
                        Err("the display service did not answer".to_string())
                    }
                }
            });
            waited?;
            if line.is_empty() { return Err("the display service closed the connection".into()); }
            serde_json::from_str(line.trim()).map_err(|e| format!("bad answer from the display service: {e}"))
        }

        pub fn hello(&mut self) -> Result<Response, String> { self.call(&Request::Hello, Duration::from_secs(5)) }

        pub fn create(&mut self, spec: &DisplaySpec, instance: &str, wait: Duration) -> Result<Response, String> {
            self.call(&Request::Create(CreateArgs::from_spec(spec, instance)), wait)
        }

        pub fn remove(&mut self) -> Result<Response, String> { self.call(&Request::Remove, Duration::from_secs(20)) }
        pub fn status(&mut self) -> Result<Response, String> { self.call(&Request::Status, Duration::from_secs(5)) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args() -> CreateArgs {
        CreateArgs { instance: "Panelin5K-abc-1".into(), width: 5120, height: 2880, hz: 60, ppi: 218, modes: vec![[2560, 1440, 60]], preferred: None }
    }

    #[test]
    fn requests_round_trip_through_json() {
        for r in [Request::Hello, Request::Remove, Request::Status, Request::Create(args())] {
            let line = to_line(&r);
            assert!(line.ends_with('\n') && !line[..line.len() - 1].contains('\n'));
            assert_eq!(parse_request(&line).unwrap(), r);
        }
        assert_eq!(parse_request(r#"{"cmd":"hello"}"#).unwrap(), Request::Hello);
    }

    #[test]
    fn unknown_commands_and_fields_are_refused() {
        assert!(parse_request(r#"{"cmd":"run","path":"C:\\x.exe"}"#).is_err());
        assert!(parse_request(r#"{"cmd":"create","instance":"Panelin5K-x","width":5120,"height":2880,"hz":60,"ppi":218,"path":"C:\\x"}"#).is_err());
        assert!(parse_request("not json").is_err());
        assert!(parse_request("{}").is_err());
        assert!(parse_request(&format!("{{\"cmd\":\"hello\",\"x\":\"{}\"}}", "a".repeat(MAX_LINE))).is_err());
    }

    #[test]
    fn instance_names_are_restricted() {
        assert!(valid_instance("Panelin5K-abc-DEF-123"));
        for bad in ["", "Panelin5K-", "abc", "Panelin5K-a b", "Panelin5K-../x", "Panelin5K-a\\b", "Panelin5K-\u{e9}", &format!("Panelin5K-{}", "a".repeat(41))] {
            assert!(!valid_instance(bad), "{bad:?}");
        }
    }

    #[test]
    fn validate_checks_ranges_and_builds_the_spec() {
        let s = args().validate().unwrap();
        assert_eq!((s.width, s.height, s.hz, s.ppi), (5120, 2880, 60, 218));
        assert_eq!(s.extra_modes, vec![(2560, 1440, 60)]);
        let mut a = args();
        a.preferred = Some([2560, 1440, 60]);
        let s = a.validate().unwrap();
        assert_eq!((s.width, s.height), (2560, 1440));
        assert!(s.extra_modes.is_empty(), "the preferred mode is not listed twice");
        let bad = |f: &dyn Fn(&mut CreateArgs)| { let mut a = args(); f(&mut a); a.validate().is_err() };
        assert!(bad(&|a| a.width = 100));
        assert!(bad(&|a| a.height = 99999));
        assert!(bad(&|a| a.hz = 0));
        assert!(bad(&|a| a.hz = 1000));
        assert!(bad(&|a| a.ppi = 5));
        assert!(bad(&|a| a.instance = "evil".into()));
        assert!(bad(&|a| a.modes = vec![[1, 1, 1]]));
        assert!(bad(&|a| a.modes = vec![[2560, 1440, 60]; MAX_MODES + 1]));
        assert!(bad(&|a| a.preferred = Some([0, 0, 0])));
    }

    #[test]
    fn responses_skip_empty_fields() {
        assert_eq!(to_line(&Response::ok()), "{\"ok\":true}\n");
        let f = Response::fail("busy", "taken");
        let back: Response = serde_json::from_str(to_line(&f).trim()).unwrap();
        assert_eq!(back, f);
    }
}
