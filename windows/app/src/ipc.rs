// SPDX-License-Identifier: GPL-3.0-only
//! The app's command pipe `\\.\pipe\Panelin5K-<user>`: one line in (an engine command, or an app command: `open`, `quit`,
//! `ui`, `login on|off`), one JSON line out. The second start of the app uses it to open the first one's flyout; with
//! `Panelin5K.exe --cmd <command> [--out FILE]` it is also the way to script the running app.
use crate::win;
use std::ffi::c_void;
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::os::windows::io::FromRawHandle;
use windows_sys::Win32::Foundation::{GetLastError, ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{FlushFileBuffers, PIPE_ACCESS_DUPLEX};
use windows_sys::Win32::System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT};

pub fn pipe_name() -> String {
    let user: String = std::env::var("USERNAME").unwrap_or_default().chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    format!("\\\\.\\pipe\\Panelin5K-{user}")
}

/// Sends one line to the running app and returns its answer.
pub fn request(line: &str) -> std::io::Result<String> {
    let name = pipe_name();
    let mut last = None;
    for _ in 0..20 {
        match OpenOptions::new().read(true).write(true).open(&name) {
            Ok(mut f) => {
                f.write_all(line.trim().as_bytes())?;
                f.write_all(b"\n")?;
                let mut out = Vec::new();
                let mut b = [0u8; 4096];
                loop {
                    let n = f.read(&mut b)?;
                    if n == 0 { break; }
                    out.extend_from_slice(&b[..n]);
                    if out.ends_with(b"\n") { break; }
                }
                return Ok(String::from_utf8_lossy(&out).trim().to_string());
            }
            Err(e) if e.raw_os_error() == Some(231) /* ERROR_PIPE_BUSY */ => { last = Some(e); std::thread::sleep(std::time::Duration::from_millis(50)); }
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("pipe busy")))
}

/// Serves requests forever on a thread of its own; `handle` turns a line into the answer line.
pub fn serve(handle: impl Fn(&str) -> String + Send + 'static) -> std::io::Result<()> {
    let name = win::wide(&pipe_name());
    // Access: this user, administrators and SYSTEM (the app may run elevated while a script runs as the same user).
    let sddl = format!("D:(A;;GA;;;SY)(A;;GA;;;BA){}", win::user_sid_string().map(|s| format!("(A;;GA;;;{s})")).unwrap_or_default());
    let mut sd: *mut c_void = std::ptr::null_mut();
    if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(win::wide(&sddl).as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut()) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    // lives as long as the process: every new pipe instance uses it
    let sa: &'static SECURITY_ATTRIBUTES = Box::leak(Box::new(SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd, bInheritHandle: 0 }));
    let sa_ptr = sa as *const SECURITY_ATTRIBUTES as usize;
    let first = create(&name, sa_ptr)? as usize;
    std::thread::Builder::new().name("pipe".into()).spawn(move || {
        let mut next: Option<windows_sys::Win32::Foundation::HANDLE> = Some(first as _);
        loop {
            let h = match next.take() { Some(h) => h, None => match create(&name, sa_ptr) { Ok(h) => h, Err(_) => { std::thread::sleep(std::time::Duration::from_secs(1)); continue; } } };
            let ok = unsafe { ConnectNamedPipe(h, std::ptr::null_mut()) } != 0 || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
            if ok {
                let mut f = unsafe { std::fs::File::from_raw_handle(h) };
                let mut line = Vec::new();
                let mut b = [0u8; 1024];
                while !line.contains(&b'\n') && line.len() < 65536 {
                    match f.read(&mut b) { Ok(0) | Err(_) => break, Ok(n) => line.extend_from_slice(&b[..n]) }
                }
                let reply = handle(String::from_utf8_lossy(&line).trim());
                let _ = f.write_all(reply.as_bytes());
                let _ = f.write_all(b"\n");
                unsafe { FlushFileBuffers(h); DisconnectNamedPipe(h); }
                drop(f); // closes the handle
            } else {
                unsafe { windows_sys::Win32::Foundation::CloseHandle(h) };
            }
        }
    })?;
    Ok(())
}

fn create(name: &[u16], sa: usize) -> std::io::Result<windows_sys::Win32::Foundation::HANDLE> {
    let h = unsafe {
        CreateNamedPipeW(name.as_ptr(), PIPE_ACCESS_DUPLEX, PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            255, 65536, 65536, 0, sa as *const SECURITY_ATTRIBUTES)
    };
    if h == INVALID_HANDLE_VALUE { Err(std::io::Error::last_os_error()) } else { Ok(h) }
}
