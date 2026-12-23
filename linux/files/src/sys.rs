// SPDX-License-Identifier: GPL-3.0-only
//! The few operating-system calls of the engine, one implementation per OS family.

use std::fs::File;
use std::io;
use std::path::Path;

/// Read at an absolute offset without moving a cursor.
#[cfg(unix)]
pub fn read_at(f: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(f, buf, offset)
}

#[cfg(windows)]
pub fn read_at(f: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(f, buf, offset)
}

#[cfg(not(any(unix, windows)))]
pub fn read_at(_f: &File, _buf: &mut [u8], _offset: u64) -> io::Result<usize> { Err(io::Error::other("unsupported platform")) }

/// Available bytes on the filesystem holding `root`; `None` when unknown.
#[cfg(unix)]
pub fn free_bytes(root: &Path) -> Option<u64> {
    use std::ffi::CString;
    let c = CString::new(root.as_os_str().as_encoded_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 { return None; }
    Some(st.f_bavail as u64 * st.f_frsize as u64)
}

#[cfg(windows)]
pub fn free_bytes(root: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDiskFreeSpaceExW(dir: *const u16, avail: *mut u64, total: *mut u64, free: *mut u64) -> i32;
    }
    let w: Vec<u16> = root.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut avail = 0u64;
    let (mut total, mut free) = (0u64, 0u64);
    if unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut avail, &mut total, &mut free) } == 0 { return None; }
    Some(avail)
}

#[cfg(not(any(unix, windows)))]
pub fn free_bytes(_root: &Path) -> Option<u64> { None }

/// Index of a named interface for a link-local scope id (unix only: a host on
/// another OS passes addresses that already carry their scope).
#[cfg(unix)]
pub fn if_index(name: &str) -> Option<u32> {
    let idx = unsafe { libc::if_nametoindex(std::ffi::CString::new(name).ok()?.as_ptr()) };
    if idx == 0 { None } else { Some(idx) }
}

#[cfg(not(unix))]
pub fn if_index(_name: &str) -> Option<u32> { None }

/// Pin a socket to a named interface where the OS supports it (Linux); a no-op elsewhere,
/// where the host's address already carries the scope.
pub fn bind_iface(sock: &socket2::Socket, iface: &str) -> io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    { sock.bind_device(Some(iface.as_bytes())) }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    { let _ = (sock, iface); Ok(()) }
}
