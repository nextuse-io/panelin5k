// SPDX-License-Identifier: GPL-3.0-only
//! Receiver discovery (PROTOCOL.md §2) on Windows: browse `_panelin5k._tcp` and the old
//! `_omarclink._tcp`, de-duplicate by TXT `id`, restrict to the link adapter(s).
//! Port of `linux/sender/src/discover.rs`; the interface lookup differs.
//!
//! Hardware agnostic: Thunderbolt 3, Thunderbolt 4 and USB4 laptops from any vendor expose the
//! cable as a different adapter (Intel "Thunderbolt(TM) Networking", Microsoft "USB4 Host-to-Host",
//! OEM and third-party names, "Ethernet 3"...). So the adapter name is only a *hint*:
//!   1. adapters whose name/description says Thunderbolt or USB4 are tried first;
//!   2. if none is up, every other up, non-virtual wired adapter is tried;
//!   3. the receiver's mDNS answer is what confirms the link, not the name.
use crate::Res;
use mdns_sd::{IfKind, ServiceDaemon, ServiceEvent};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct Found {
    pub id: String,
    pub name: String,
    /// `addr%iface` for IPv6 link-local, else a plain address.
    pub host: String,
    pub control_port: u16,
    pub video_port: u16,
    pub audio_port: u16,
    pub w: u32,
    pub h: u32,
    /// The receiver's refresh rate (0 when it does not say).
    pub hz: u32,
    pub busy: bool,
}

/// One network adapter as Windows reports it.
#[derive(Debug, Clone)]
pub struct Adapter {
    pub name: String,
    pub description: String,
    pub up: bool,
    /// IANA ifType: 6 Ethernet, 71 Wi-Fi, 24 loopback, 131 tunnel, 53 virtual.
    pub if_type: u32,
    pub addrs: Vec<IpAddr>,
}

impl Adapter {
    /// Thunderbolt(TM) Networking (Intel), Thunderbolt Bridge/Networking from other vendors, Windows' USB4 host-to-host adapter.
    pub fn is_thunderbolt(&self) -> bool {
        let d = format!("{} {}", self.name, self.description).to_lowercase();
        d.contains("thunderbolt") || d.contains("usb4") || d.contains("usb 4") || d.contains("host-to-host") || d.contains("host to host")
    }

    /// An adapter that could carry the link when no name says so: up, wired Ethernet type, not a VM, VPN or radio.
    pub fn is_plausible_link(&self) -> bool {
        let d = format!("{} {}", self.name, self.description).to_lowercase();
        const NOT: [&str; 12] = ["virtual", "vmware", "vbox", "hyper-v", "vethernet", "wsl", "tap-", "wintun", "vpn", "bluetooth", "wi-fi", "wireless"];
        self.up && self.if_type == 6 && !NOT.iter().any(|n| d.contains(n))
    }
}

#[cfg(windows)]
pub fn adapters() -> Vec<Adapter> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH,
    };
    const ERROR_BUFFER_OVERFLOW: u32 = 111;
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size: u32 = 16 * 1024;
    let mut buf: Vec<u64> = Vec::new(); // u64: the structs need 8-byte alignment
    for _ in 0..4 {
        buf = vec![0u64; (size as usize).div_ceil(8)];
        let r = unsafe { GetAdaptersAddresses(0, flags, std::ptr::null_mut(), buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH, &mut size) };
        if r == 0 { break; }
        if r != ERROR_BUFFER_OVERFLOW { return Vec::new(); }
    }
    let wide = |p: *const u16| -> String {
        if p.is_null() { return String::new(); }
        let mut n = 0;
        unsafe { while *p.add(n) != 0 { n += 1; } String::from_utf16_lossy(std::slice::from_raw_parts(p, n)) }
    };
    let mut out = Vec::new();
    let mut p = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    while !p.is_null() {
        let a = unsafe { &*p };
        let mut addrs = Vec::new();
        let mut u = a.FirstUnicastAddress;
        while !u.is_null() {
            let ua = unsafe { &*u };
            let sa = ua.Address.lpSockaddr as *const u8;
            if !sa.is_null() {
                // SOCKADDR_IN: family(2) port(2) addr(4); SOCKADDR_IN6: family(2) port(2) flowinfo(4) addr(16)
                match unsafe { *(sa as *const u16) } {
                    2 => { let b = unsafe { std::slice::from_raw_parts(sa.add(4), 4) }; addrs.push(IpAddr::V4(Ipv4Addr::new(b[0], b[1], b[2], b[3]))); }
                    23 => { let b: [u8; 16] = unsafe { std::slice::from_raw_parts(sa.add(8), 16) }.try_into().unwrap(); addrs.push(IpAddr::V6(Ipv6Addr::from(b))); }
                    _ => {}
                }
            }
            u = ua.Next;
        }
        out.push(Adapter { name: wide(a.FriendlyName), description: wide(a.Description), up: a.OperStatus == 1 /* IfOperStatusUp */, if_type: a.IfType, addrs });
        p = a.Next;
    }
    out
}

/// Thunderbolt/USB4 adapters that are up (friendly names, e.g. `Ethernet 3`).
pub fn thunderbolt_ifaces() -> Vec<String> {
    let mut v: Vec<String> = adapters().into_iter().filter(|a| a.up && a.is_thunderbolt()).map(|a| a.name).collect();
    v.sort();
    v
}

/// The adapters to browse, best guess first (see the module docs): named Thunderbolt/USB4 adapters, else every plausible wired one.
pub fn link_ifaces() -> Vec<String> {
    let named = thunderbolt_ifaces();
    if !named.is_empty() { return named; }
    let mut v: Vec<String> = adapters().into_iter().filter(|a| a.is_plausible_link()).map(|a| a.name).collect();
    v.sort();
    v
}

/// Browses for `timeout`; `iface` None = every interface (development on a LAN).
pub fn browse(iface: Option<&str>, timeout: Duration) -> Res<Vec<Found>> {
    let d = ServiceDaemon::new()?;
    if let Some(i) = iface {
        d.disable_interface(IfKind::All)?;
        // By address: independent of how the mDNS library names Windows adapters (friendly name, GUID or index).
        let addrs = adapters().into_iter().find(|a| a.name == i || a.name.eq_ignore_ascii_case(i)).map(|a| a.addrs).unwrap_or_default();
        if addrs.is_empty() { d.enable_interface(IfKind::Name(i.to_string()))?; } else { for a in addrs { d.enable_interface(IfKind::Addr(a))?; } }
    }
    let rx1 = d.browse("_panelin5k._tcp.local.")?;
    let rx2 = d.browse("_omarclink._tcp.local.")?;
    let mut found: HashMap<String, Found> = HashMap::new();
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        for rx in [&rx1, &rx2] {
            while let Ok(ev) = rx.try_recv() {
                let ServiceEvent::ServiceResolved(info) = ev else { continue };
                let Some(id) = info.get_property_val_str("id").map(str::to_string) else { continue };
                let addrs: Vec<IpAddr> = info.get_addresses().iter().copied().collect();
                // Prefer IPv6 link-local (the Thunderbolt link has no DHCP), then anything else.
                // Without a known interface a link-local address cannot be scoped: use a routable one.
                let ll = |a: &&IpAddr| matches!(a, IpAddr::V6(v) if crate::link::is_link_local(v));
                let pick = if iface.is_some() {
                    addrs.iter().find(ll).or_else(|| addrs.iter().find(|a| a.is_ipv4())).or(addrs.first())
                } else {
                    addrs.iter().find(|a| a.is_ipv4()).or_else(|| addrs.iter().find(|a| !ll(a)))
                };
                let Some(a) = pick else { continue };
                let host = match a {
                    IpAddr::V6(v) if crate::link::is_link_local(v) => match iface { Some(i) => format!("{v}%{i}"), None => continue },
                    a => a.to_string(),
                };
                let num = |k: &str, d: u32| info.get_property_val_str(k).and_then(|s| s.parse().ok()).unwrap_or(d);
                let f = Found {
                    name: info.get_property_val_str("name").unwrap_or("receiver").to_string(),
                    host, control_port: info.get_port(),
                    video_port: num("vp", 47801) as u16, audio_port: num("ap", 47802) as u16,
                    w: num("w", 0), h: num("h", 0), hz: num("hz", 0), busy: info.get_property_val_str("busy") == Some("1"),
                    id: id.clone(),
                };
                found.entry(id).or_insert(f);
            }
        }
        if !found.is_empty() && Instant::now() + timeout / 2 > end { break; }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = d.shutdown();
    let mut v: Vec<Found> = found.into_values().collect();
    v.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(name: &str, desc: &str, up: bool, if_type: u32) -> Adapter { Adapter { name: name.into(), description: desc.into(), up, if_type, addrs: vec![] } }

    #[test]
    fn thunderbolt_and_usb4_adapters_are_recognised_whatever_the_vendor() {
        assert!(a("Ethernet 3", "Thunderbolt(TM) Networking", true, 6).is_thunderbolt());
        assert!(a("Ethernet 4", "Microsoft USB4 Host-to-Host Network Adapter", true, 6).is_thunderbolt());
        assert!(a("Thunderbolt Bridge", "OEM Dock Link", true, 6).is_thunderbolt());
        assert!(!a("Wi-Fi", "Intel(R) Wi-Fi 6E AX211", true, 71).is_thunderbolt());
    }

    #[test]
    fn unnamed_wired_adapters_are_the_fallback_but_vms_and_radios_are_not() {
        assert!(a("Ethernet 5", "Realtek USB GbE Family Controller", true, 6).is_plausible_link());
        assert!(!a("Ethernet 5", "Realtek USB GbE Family Controller", false, 6).is_plausible_link());
        assert!(!a("vEthernet (WSL)", "Hyper-V Virtual Ethernet Adapter", true, 6).is_plausible_link());
        assert!(!a("Wi-Fi", "Broadcom 802.11ac Network Adapter", true, 71).is_plausible_link());
        assert!(!a("Bluetooth Network Connection", "Bluetooth Device (Personal Area Network)", true, 6).is_plausible_link());
    }
}
