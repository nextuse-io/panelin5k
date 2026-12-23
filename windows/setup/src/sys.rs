// SPDX-License-Identifier: GPL-3.0-only
//! The small Win32 helpers the steps use: paths, running programs, services, processes, the registry, the user's SID.
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::Services::*;

/// The child gets a console that is not shown, and its own children inherit it. Never add `DETACHED_PROCESS`: Windows then
/// ignores this flag, the child has no console, and every console program it starts opens a visible one.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() }
pub fn wide_path(p: &Path) -> Vec<u16> { p.as_os_str().encode_wide().chain(std::iter::once(0)).collect() }

fn env_path(var: &str, fallback: &str) -> PathBuf { std::env::var_os(var).map(PathBuf::from).unwrap_or_else(|| PathBuf::from(fallback)) }
pub fn program_files() -> PathBuf {
    std::env::var_os("ProgramW6432").or_else(|| std::env::var_os("ProgramFiles")).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\Program Files"))
}
pub fn program_data() -> PathBuf { env_path("ProgramData", "C:\\ProgramData") }
pub fn system_root() -> PathBuf { env_path("SystemRoot", "C:\\Windows") }

/// Runs a program without a window and returns (exit code, stdout and stderr together).
pub fn run(program: impl AsRef<std::ffi::OsStr>, args: &[&str]) -> Result<(i32, String), String> {
    let o = Command::new(program.as_ref()).args(args).creation_flags(CREATE_NO_WINDOW).output().map_err(|e| format!("cannot run {}: {e}", program.as_ref().to_string_lossy()))?;
    let mut text = String::from_utf8_lossy(&o.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&o.stderr));
    Ok((o.status.code().unwrap_or(-1), text))
}

/// Starts a program that keeps running after this one (no window, not waited for).
pub fn spawn_detached(program: &str, args: &[&str]) -> std::io::Result<()> {
    Command::new(program).args(args).creation_flags(CREATE_NO_WINDOW).spawn().map(|_| ())
}

// ---------- elevation, user ----------

pub fn is_elevated() -> bool {
    use windows_sys::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut tok: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) == 0 { return false; }
        let mut e = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut n = 0u32;
        let ok = GetTokenInformation(tok, TokenElevation, &mut e as *mut _ as *mut c_void, std::mem::size_of::<TOKEN_ELEVATION>() as u32, &mut n);
        CloseHandle(tok);
        ok != 0 && e.TokenIsElevated != 0
    }
}

/// The SID (as text) of the user this process runs as.
pub fn user_sid() -> Option<String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut tok: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) == 0 { return None; }
        let mut need = 0u32;
        GetTokenInformation(tok, TokenUser, std::ptr::null_mut(), 0, &mut need);
        let mut buf = vec![0u64; (need as usize).div_ceil(8).max(1)];
        let ok = GetTokenInformation(tok, TokenUser, buf.as_mut_ptr() as *mut c_void, need, &mut need);
        CloseHandle(tok);
        if ok == 0 { return None; }
        let tu = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut s: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(tu.User.Sid, &mut s) == 0 { return None; }
        let mut n = 0;
        while *s.add(n) != 0 { n += 1; }
        let r = String::from_utf16_lossy(std::slice::from_raw_parts(s, n));
        LocalFree(s as *mut c_void);
        Some(r)
    }
}

// ---------- services ----------

pub fn service_exists(name: &str) -> bool { service_state(name).is_some() }

/// `SERVICE_STATUS.dwCurrentState` (1 stopped, 4 running, ...), or None when the service is not installed.
pub fn service_state(name: &str) -> Option<u32> {
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if scm.is_null() { return None; }
        let svc = OpenServiceW(scm, wide(name).as_ptr(), SERVICE_QUERY_STATUS);
        let r = if svc.is_null() { None } else {
            let mut st: SERVICE_STATUS = std::mem::zeroed();
            let ok = QueryServiceStatus(svc, &mut st);
            CloseServiceHandle(svc);
            (ok != 0).then_some(st.dwCurrentState)
        };
        CloseServiceHandle(scm);
        r
    }
}

/// Stops a service and waits until it has stopped. Not installed or already stopped is fine.
pub fn stop_service(name: &str, timeout: Duration) -> Result<(), String> {
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if scm.is_null() { return Err("cannot open the service manager".into()); }
        let svc = OpenServiceW(scm, wide(name).as_ptr(), SERVICE_STOP | SERVICE_QUERY_STATUS);
        if svc.is_null() { CloseServiceHandle(scm); return Ok(()); }
        let mut st: SERVICE_STATUS = std::mem::zeroed();
        if QueryServiceStatus(svc, &mut st) != 0 && st.dwCurrentState != SERVICE_STOPPED { ControlService(svc, SERVICE_CONTROL_STOP, &mut st); }
        let t0 = Instant::now();
        let r = loop {
            if QueryServiceStatus(svc, &mut st) == 0 { break Err("cannot query the service".to_string()); }
            if st.dwCurrentState == SERVICE_STOPPED { break Ok(()); }
            if t0.elapsed() > timeout { break Err(format!("{name} did not stop within {} s", timeout.as_secs())); }
            std::thread::sleep(Duration::from_millis(250));
        };
        CloseServiceHandle(svc);
        CloseServiceHandle(scm);
        r
    }
}

// ---------- processes ----------

/// Processes whose exe lies inside `dir`: (pid, full path).
pub fn processes_in(dir: &Path) -> Vec<(u32, PathBuf)> {
    let dir = format!("{}\\", dir.to_string_lossy().trim_end_matches('\\').to_ascii_lowercase());
    processes(&|p| p.to_string_lossy().to_ascii_lowercase().starts_with(&dir))
}

/// Processes of one of these programs, wherever they run from: (pid, full path).
pub fn processes_named(names: &[&str]) -> Vec<(u32, PathBuf)> {
    processes(&|p| p.file_name().is_some_and(|f| names.iter().any(|n| f.eq_ignore_ascii_case(n))))
}

/// All processes but this one whose path `wanted` accepts.
fn processes(wanted: &dyn Fn(&Path) -> bool) -> Vec<(u32, PathBuf)> {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
    use windows_sys::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION};
    let mut out = Vec::new();
    let me = std::process::id();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap as isize == -1 { return out; }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut e);
        while ok != 0 {
            if e.th32ProcessID != me {
                let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, e.th32ProcessID);
                if !h.is_null() {
                    let mut buf = vec![0u16; 1024];
                    let mut n = buf.len() as u32;
                    if QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut n) != 0 {
                        let p = PathBuf::from(String::from_utf16_lossy(&buf[..n as usize]));
                        if wanted(&p) { out.push((e.th32ProcessID, p)); }
                    }
                    CloseHandle(h);
                }
            }
            ok = Process32NextW(snap, &mut e);
        }
        CloseHandle(snap);
    }
    out
}

pub fn terminate(pid: u32) -> bool {
    use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE};
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid);
        if h.is_null() { return false; }
        let ok = TerminateProcess(h, 1) != 0;
        WaitForSingleObject(h, 5000);
        CloseHandle(h);
        ok
    }
}

// ---------- registry ----------

pub struct Key(pub HKEY);
impl Drop for Key { fn drop(&mut self) { unsafe { RegCloseKey(self.0) }; } }

pub fn reg_create(root: HKEY, path: &str) -> Result<Key, String> {
    let mut k: HKEY = std::ptr::null_mut();
    let r = unsafe { RegCreateKeyExW(root, wide(path).as_ptr(), 0, std::ptr::null(), REG_OPTION_NON_VOLATILE, KEY_WRITE | KEY_READ, std::ptr::null(), &mut k, std::ptr::null_mut()) };
    if r == 0 { Ok(Key(k)) } else { Err(format!("cannot create registry key {path} (error {r})")) }
}

pub fn reg_open(root: HKEY, path: &str, write: bool) -> Option<Key> {
    let mut k: HKEY = std::ptr::null_mut();
    let r = unsafe { RegOpenKeyExW(root, wide(path).as_ptr(), 0, if write { KEY_WRITE | KEY_READ } else { KEY_READ }, &mut k) };
    (r == 0).then_some(Key(k))
}

pub fn reg_set_sz(k: &Key, name: &str, v: &str) -> Result<(), String> {
    let d = wide(v);
    let r = unsafe { RegSetValueExW(k.0, wide(name).as_ptr(), 0, REG_SZ, d.as_ptr() as *const u8, (d.len() * 2) as u32) };
    if r == 0 { Ok(()) } else { Err(format!("cannot set registry value {name} (error {r})")) }
}

pub fn reg_set_dword(k: &Key, name: &str, v: u32) -> Result<(), String> {
    let r = unsafe { RegSetValueExW(k.0, wide(name).as_ptr(), 0, REG_DWORD, &v as *const u32 as *const u8, 4) };
    if r == 0 { Ok(()) } else { Err(format!("cannot set registry value {name} (error {r})")) }
}

pub fn reg_get_sz(k: &Key, name: &str) -> Option<String> {
    let mut size = 0u32;
    let mut ty = 0u32;
    unsafe {
        if RegQueryValueExW(k.0, wide(name).as_ptr(), std::ptr::null(), &mut ty, std::ptr::null_mut(), &mut size) != 0 || ty != REG_SZ { return None; }
        let mut buf = vec![0u16; (size as usize).div_ceil(2) + 1];
        let mut sz = (buf.len() * 2) as u32;
        if RegQueryValueExW(k.0, wide(name).as_ptr(), std::ptr::null(), &mut ty, buf.as_mut_ptr() as *mut u8, &mut sz) != 0 { return None; }
        Some(String::from_utf16_lossy(&buf[..(sz as usize / 2).min(buf.len())]).trim_end_matches('\0').to_string())
    }
}

pub fn reg_delete_value(k: &Key, name: &str) -> bool {
    let r = unsafe { RegDeleteValueW(k.0, wide(name).as_ptr()) };
    r == 0 || r == 2
}

/// Deletes a key with everything below it; a missing key is fine.
pub fn reg_delete_tree(root: HKEY, path: &str) -> Result<(), String> {
    let r = unsafe { RegDeleteTreeW(root, wide(path).as_ptr()) };
    if r == 0 || r == 2 { Ok(()) } else { Err(format!("cannot delete registry key {path} (error {r})")) }
}

/// The names of the keys directly below `path`.
pub fn reg_subkeys(root: HKEY, path: &str) -> Vec<String> {
    let Some(k) = reg_open(root, path, false) else { return vec![] };
    let mut out = Vec::new();
    loop {
        let mut name = [0u16; 256];
        let mut n = name.len() as u32;
        let r = unsafe { RegEnumKeyExW(k.0, out.len() as u32, name.as_mut_ptr(), &mut n, std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) };
        if r != 0 { return out; }
        out.push(String::from_utf16_lossy(&name[..n as usize]));
    }
}

/// Deletes a key that has neither keys nor values; any other is left.
pub fn reg_delete_if_empty(root: HKEY, path: &str) {
    let Some(k) = reg_open(root, path, false) else { return };
    let (mut keys, mut values) = (1u32, 1u32);
    let r = unsafe { RegQueryInfoKeyW(k.0, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null(), &mut keys, std::ptr::null_mut(), std::ptr::null_mut(), &mut values, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) };
    drop(k);
    if r == 0 && keys == 0 && values == 0 { unsafe { RegDeleteKeyW(root, wide(path).as_ptr()) }; }
}

pub fn hklm() -> HKEY { HKEY_LOCAL_MACHINE }
pub fn hkcu() -> HKEY { HKEY_CURRENT_USER }
pub fn hku() -> HKEY { HKEY_USERS }

// ---------- certificates ----------

/// Calls `each` for every certificate of a system store whose subject's name is exactly `subject`; returns the count.
fn certs(machine: bool, store: &str, subject: &str, delete: bool) -> Result<usize, String> {
    use windows_sys::Win32::Security::Cryptography::*;
    let location = if machine { CERT_SYSTEM_STORE_LOCAL_MACHINE } else { CERT_SYSTEM_STORE_CURRENT_USER };
    let access = if delete { CERT_STORE_OPEN_EXISTING_FLAG } else { CERT_STORE_OPEN_EXISTING_FLAG | CERT_STORE_READONLY_FLAG };
    let name = wide(store);
    let h = unsafe { CertOpenStore(CERT_STORE_PROV_SYSTEM_W, 0, 0, location | access, name.as_ptr() as *const _) };
    if h.is_null() { return Ok(0); } // no such store
    let (mut n, mut failed) = (0, 0);
    unsafe {
        let mut c = CertEnumCertificatesInStore(h, std::ptr::null());
        while !c.is_null() {
            let mut buf = [0u16; 256];
            let len = CertGetNameStringW(c, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, std::ptr::null(), buf.as_mut_ptr(), buf.len() as u32) as usize;
            if String::from_utf16_lossy(&buf[..len.saturating_sub(1).min(buf.len())]) == subject {
                n += 1;
                // deleting frees the context it is given, so it gets a copy and the walk goes on
                if delete && CertDeleteCertificateFromStore(CertDuplicateCertificateContext(c)) == 0 { failed += 1; }
            }
            c = CertEnumCertificatesInStore(h, c);
        }
        CertCloseStore(h, 0);
    }
    if failed > 0 { Err(format!("cannot delete {failed} certificate(s) from {store}")) } else { Ok(n) }
}

pub fn count_certs(machine: bool, store: &str, subject: &str) -> usize { certs(machine, store, subject, false).unwrap_or(0) }
pub fn delete_certs(machine: bool, store: &str, subject: &str) -> Result<(), String> { certs(machine, store, subject, true).map(|_| ()) }

// ---------- files ----------

/// Writes a file, trying again for a few seconds when it is in use (a program that was just stopped may still hold it).
pub fn write_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(d) = path.parent() { std::fs::create_dir_all(d).map_err(|e| format!("cannot create {}: {e}", d.display()))?; }
    let mut last = None;
    for _ in 0..25 {
        match std::fs::write(path, bytes) { Ok(()) => return Ok(()), Err(e) => { last = Some(e); std::thread::sleep(Duration::from_millis(200)); } }
    }
    Err(format!("cannot write {}: {}", path.display(), last.unwrap()))
}

/// Deletes a file, trying again for a few seconds; a missing file is fine.
pub fn remove_file(path: &Path) -> Result<(), String> {
    let mut last = None;
    for _ in 0..15 {
        match std::fs::remove_file(path) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => { last = Some(e); std::thread::sleep(Duration::from_millis(200)); }
        }
    }
    Err(format!("cannot delete {}: {}", path.display(), last.unwrap()))
}
