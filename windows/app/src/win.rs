// SPDX-License-Identifier: GPL-3.0-only
//! The small Win32 parts of the app: single instance, DWM backdrop, launch at login, foreground check, open a URL.
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, HANDLE};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::System::Registry::{RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ};
use windows_sys::Win32::System::Threading::{CreateMutexW, GetCurrentProcess, GetCurrentProcessId, OpenProcessToken};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId, SystemParametersInfoW, SPI_GETWORKAREA};

pub fn wide(s: &str) -> Vec<u16> { std::ffi::OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect() }

/// Holds the named mutex for the life of the process. `None` when another instance already has it.
pub struct Instance(HANDLE);
unsafe impl Send for Instance {}

pub fn single_instance() -> Option<Instance> {
    let name = wide("Local\\Panelin5K.SingleInstance");
    let h = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    let e = unsafe { GetLastError() };
    if h.is_null() { return if e == ERROR_ACCESS_DENIED { None } else { Some(Instance(std::ptr::null_mut())) }; }
    if e == ERROR_ALREADY_EXISTS { unsafe { CloseHandle(h) }; return None; }
    Some(Instance(h))
}

// ---------- DWM ----------

const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;
const DWMWCP_ROUND: i32 = 2;
const DWMSBT_MAINWINDOW: i32 = 2; // Mica

fn dwm_set(hwnd: isize, attr: u32, v: i32) -> i32 {
    unsafe { DwmSetWindowAttribute(hwnd as *mut c_void, attr as _, &v as *const i32 as *const c_void, 4) }
}

/// Round corners and Mica behind the whole window (Windows 11 22H2 and newer); the HRESULT of the Mica call decides whether
/// the page may be transparent. Returns true when Mica is on.
pub fn apply_backdrop(hwnd: isize, dark: bool) -> bool {
    dwm_set(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND);
    set_dark(hwnd, dark);
    let margins = windows_sys::Win32::UI::Controls::MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
    unsafe { windows_sys::Win32::Graphics::Dwm::DwmExtendFrameIntoClientArea(hwnd as *mut c_void, &margins) };
    dwm_set(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_MAINWINDOW) == 0
}

pub fn set_dark(hwnd: isize, dark: bool) { dwm_set(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, dark as i32); }

// ---------- launch at login ----------

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "Panelin5K";

pub fn login_enabled() -> bool {
    unsafe {
        let mut key: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, wide(RUN_KEY).as_ptr(), 0, KEY_READ, &mut key) != 0 { return false; }
        let mut size = 0u32;
        let r = RegQueryValueExW(key, wide(RUN_VALUE).as_ptr(), std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut(), &mut size);
        RegCloseKey(key);
        r == 0 && size > 2
    }
}

/// Adds or removes `HKCU\...\Run\Panelin5K` (the quoted path of this exe).
pub fn set_login(on: bool) -> Result<(), String> {
    unsafe {
        let mut key: HKEY = std::ptr::null_mut();
        let r = RegOpenKeyExW(HKEY_CURRENT_USER, wide(RUN_KEY).as_ptr(), 0, KEY_SET_VALUE, &mut key);
        if r != 0 { return Err(format!("cannot open the Run key (error {r})")); }
        let name = wide(RUN_VALUE);
        let res = if on {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let v = wide(&format!("\"{}\"", exe.display()));
            RegSetValueExW(key, name.as_ptr(), 0, REG_SZ, v.as_ptr() as *const u8, (v.len() * 2) as u32)
        } else {
            let r = RegDeleteValueW(key, name.as_ptr());
            if r == ERROR_FILE_NOT_FOUND { 0 } else { r }
        };
        RegCloseKey(key);
        if res == 0 { Ok(()) } else { Err(format!("registry error {res}")) }
    }
}

// ---------- theme ----------

/// Whether apps are set to the dark theme (`AppsUseLightTheme` = 0), read from the registry each time: the window's own
/// theme value only follows a change while a message loop sees it.
pub fn apps_dark() -> Option<bool> {
    use windows_sys::Win32::System::Registry::RegGetValueW;
    use windows_sys::Win32::System::Registry::RRF_RT_REG_DWORD;
    unsafe {
        let mut v = 1u32; let mut size = 4u32;
        let r = RegGetValueW(HKEY_CURRENT_USER, wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize").as_ptr(), wide("AppsUseLightTheme").as_ptr(),
            RRF_RT_REG_DWORD, std::ptr::null_mut(), &mut v as *mut u32 as *mut c_void, &mut size);
        (r == 0).then_some(v == 0)
    }
}

// ---------- misc ----------

/// Process id of the window in front, if any.
pub fn foreground_pid() -> Option<u32> {
    unsafe {
        let w = GetForegroundWindow();
        if w.is_null() { return None; }
        let mut pid = 0u32;
        GetWindowThreadProcessId(w, &mut pid);
        (pid != 0).then_some(pid)
    }
}

pub fn own_pid() -> u32 { unsafe { GetCurrentProcessId() } }

/// The desktop minus the taskbar: (left, top, right, bottom) in physical pixels of the primary monitor.
pub fn work_area() -> (i32, i32, i32, i32) {
    let mut r = windows_sys::Win32::Foundation::RECT { left: 0, top: 0, right: 1920, bottom: 1040 };
    unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut r as *mut _ as *mut c_void, 0) };
    (r.left, r.top, r.right, r.bottom)
}

pub fn open_url(url: &str) {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    unsafe { ShellExecuteW(std::ptr::null_mut(), wide("open").as_ptr(), wide(url).as_ptr(), std::ptr::null(), std::ptr::null(), 1) };
}

/// Whether this process runs with an elevated token (the virtual display needs it until the service exists).
pub fn is_elevated() -> bool {
    use windows_sys::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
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

/// The current user's SID as a string (for the pipe's access list).
pub fn user_sid_string() -> Option<String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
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
        let out = String::from_utf16_lossy(std::slice::from_raw_parts(s, n));
        LocalFree(s as *mut c_void);
        Some(out)
    }
}
