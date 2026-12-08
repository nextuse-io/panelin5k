// SPDX-License-Identifier: GPL-3.0-only
//! Thunderbolt interface discovery and carrier state (read from sysfs; polled, no netlink needed).
use std::fs;

pub fn tb_interfaces() -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir("/sys/class/net").into_iter().flatten().flatten()
        .filter_map(|e| e.file_name().into_string().ok()).filter(|n| n.starts_with("thunderbolt")).collect();
    v.sort();
    v
}

/// True when the interface exists and has carrier (cable connected and peer up).
pub fn carrier(iface: &str) -> bool {
    fs::read_to_string(format!("/sys/class/net/{iface}/carrier")).map(|s| s.trim() == "1").unwrap_or(false)
}

/// Apple's Mac USB-device ids (`05ac:1905`): what a Mac's Thunderbolt port enumerates as when the link came up as plain USB.
pub const APPLE_MAC_USB: (&str, &str) = ("05ac", "1905");

/// the cable is plugged in, but the Mac came up as a USB device and there is no `thunderbolt*` interface
/// (seen after a cold boot of both machines). Replugging the cable fixes it.
pub fn usb_fallback(tb_ifaces: usize, usb_ids: &[(String, String)]) -> bool {
    tb_ifaces == 0 && usb_ids.iter().any(|(v, p)| v.eq_ignore_ascii_case(APPLE_MAC_USB.0) && p.eq_ignore_ascii_case(APPLE_MAC_USB.1))
}

fn usb_ids() -> Vec<(String, String)> {
    fs::read_dir("/sys/bus/usb/devices").into_iter().flatten().flatten().filter_map(|e| {
        let rd = |n: &str| fs::read_to_string(e.path().join(n)).ok().map(|s| s.trim().to_string());
        Some((rd("idVendor")?, rd("idProduct")?))
    }).collect()
}

/// Hint for the user, or None when the link is fine.
pub fn link_hint() -> Option<&'static str> {
    usb_fallback(tb_interfaces().len(), &usb_ids())
        .then_some("Mac connected via USB, not Thunderbolt. Unplug and replug the cable.")
}

/// system-level notices written by `panelin5k-setup` (hooks, repair), under /var/lib/panelin5k.
pub fn system_hint() -> Option<String> {
    let dir = std::env::var_os("PANELIN5K_STATE_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| "/var/lib/panelin5k".into());
    let read = |n: &str| fs::read_to_string(dir.join(n)).ok().map(|s| s.trim().to_string());
    if let Some(k) = read("rebuild-running") { return Some(format!("5K rebuild for kernel {k} is running: do not reboot yet.")); }
    if let Some(k) = read("kernel-unsupported") { return Some(format!("Kernel {k} is not supported by the 5K patch: boot the previous kernel from the Limine menu, or wait for an Panelin5K update.")); }
    if let Some(k) = read("rebuild-failed") { return Some(format!("The 5K rebuild for kernel {k} failed: run panelin5k-setup repair.")); }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    fn id(v: &str, p: &str) -> (String, String) { (v.into(), p.into()) }
    #[test]
    fn usb_fallback_only_without_thunderbolt() {
        assert!(usb_fallback(0, &[id("1d6b", "0002"), id("05AC", "1905")]));
        assert!(!usb_fallback(1, &[id("05ac", "1905")]));
        assert!(!usb_fallback(0, &[id("05ac", "8600"), id("1d6b", "0003")]));
        assert!(!usb_fallback(0, &[]));
    }
}
