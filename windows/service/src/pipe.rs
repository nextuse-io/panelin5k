// SPDX-License-Identifier: GPL-3.0-only
//! The service's named pipe.
//!
//! Who may talk to the service:
//! * the pipe's access list (`DEFAULT_SDDL`) gives SYSTEM and administrators full control and *interactive users* (the
//!   `IU` well-known SID: whoever is logged on at the console or over Remote Desktop) read and write. Services, batch
//!   jobs and network logons are not in that group; remote clients are refused by `PIPE_REJECT_REMOTE_CLIENTS`;
//! * each connection is also checked by session id: the client must be in the active console session (`client_ok`),
//!   never session 0, so a process of another logged-in user (fast user switching) or a service cannot use it;
//! * the first pipe instance is created with `FILE_FLAG_FIRST_PIPE_INSTANCE`, so the name cannot be taken over by a process
//!   that started earlier.
use crate::{serve_connection, Shared};
use panelin5k_windows::vdproto::{self, Response};
use std::ffi::c_void;
use std::fs::File;
use std::io::Write;
use std::os::windows::io::FromRawHandle;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use windows_sys::Win32::Foundation::{GetLastError, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientSessionId, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows_sys::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId;

/// SYSTEM and administrators: all access. Interactive users: generic read and write.
pub const DEFAULT_SDDL: &str = "D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;IU)";
const MAX_CLIENTS: usize = 8;

/// Whether a client in this session may use the service: the active console session, never session 0.
pub fn console_session_only(session: u32) -> bool {
    session != 0 && session == unsafe { WTSGetActiveConsoleSessionId() }
}

pub struct Config {
    pub name: String,
    pub sddl: String,
    pub client_ok: Arc<dyn Fn(u32) -> bool + Send + Sync>,
}

impl Config {
    /// The service's own: its pipe, its access list, the console-session rule.
    pub fn system() -> Self {
        Config { name: vdproto::PIPE_NAME.into(), sddl: DEFAULT_SDDL.into(), client_ok: Arc::new(console_session_only) }
    }
}

fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() }

/// The running accept loop.
pub struct Listener {
    stop: Arc<AtomicBool>,
    name: String,
    join: Option<JoinHandle<()>>,
}

impl Listener {
    pub fn start(cfg: Config, shared: Arc<Shared>) -> std::io::Result<Listener> {
        let name = wide(&cfg.name);
        let mut sd: *mut c_void = std::ptr::null_mut();
        if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(wide(&cfg.sddl).as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut()) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        // The descriptor lives as long as the process (every pipe instance uses it).
        let sa = Box::leak(Box::new(SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd, bInheritHandle: 0 })) as *const SECURITY_ATTRIBUTES as usize;
        let first = create(&name, sa, true)? as usize;
        let stop = Arc::new(AtomicBool::new(false));
        let active = Arc::new(AtomicUsize::new(0));
        let (stop2, client_ok, pipe_name) = (stop.clone(), cfg.client_ok.clone(), cfg.name.clone());
        let join = std::thread::Builder::new().name("pipe-accept".into()).spawn(move || {
            let mut next: Option<HANDLE> = Some(first as HANDLE);
            while !stop2.load(Ordering::SeqCst) {
                let h = match next.take() {
                    Some(h) => h,
                    None => match create(&name, sa, false) { Ok(h) => h, Err(_) => { std::thread::sleep(std::time::Duration::from_secs(1)); continue; } },
                };
                let connected = unsafe { ConnectNamedPipe(h, std::ptr::null_mut()) } != 0 || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
                if !connected || stop2.load(Ordering::SeqCst) {
                    unsafe { windows_sys::Win32::Foundation::CloseHandle(h) };
                    continue;
                }
                let mut session = u32::MAX;
                let known = unsafe { GetNamedPipeClientSessionId(h, &mut session) } != 0;
                let mut f = unsafe { File::from_raw_handle(h as _) };
                if !known || !client_ok(session) {
                    panelin5k_windows::applog::warn(&format!("service: refused a client in session {session}"));
                    let _ = f.write_all(vdproto::to_line(&Response::fail("denied", "the display service only serves the user at the console")).as_bytes());
                    continue; // dropping f closes the instance
                }
                if active.load(Ordering::SeqCst) >= MAX_CLIENTS {
                    let _ = f.write_all(vdproto::to_line(&Response::fail("busy", "too many connections")).as_bytes());
                    continue;
                }
                active.fetch_add(1, Ordering::SeqCst);
                let (shared, active) = (shared.clone(), active.clone());
                let conn = shared.new_connection();
                let spawned = std::thread::Builder::new().name(format!("pipe-client-{conn}")).spawn(move || {
                    let w = f.try_clone().expect("duplicate the pipe handle");
                    serve_connection(&shared, conn, f, w);
                    active.fetch_sub(1, Ordering::SeqCst);
                });
                if spawned.is_err() { panelin5k_windows::applog::error("service: cannot start a client thread"); }
            }
            let _ = pipe_name;
        })?;
        Ok(Listener { stop, name: cfg.name, join: Some(join) })
    }

    /// Stops accepting (a client thread already serving ends when its client does, or with the process).
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake the accept loop, which sits in ConnectNamedPipe.
        let _ = std::fs::OpenOptions::new().read(true).write(true).open(&self.name);
        if let Some(j) = self.join.take() { let _ = j.join(); }
    }
}

impl Drop for Listener {
    fn drop(&mut self) { if self.join.is_some() { self.stop(); } }
}

fn create(name: &[u16], sa: usize, first: bool) -> std::io::Result<HANDLE> {
    let mode = PIPE_ACCESS_DUPLEX | if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 };
    let h = unsafe {
        CreateNamedPipeW(name.as_ptr(), mode, PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            16, 65536, 65536, 0, sa as *const SECURITY_ATTRIBUTES)
    };
    if h == INVALID_HANDLE_VALUE { Err(std::io::Error::last_os_error()) } else { Ok(h) }
}
