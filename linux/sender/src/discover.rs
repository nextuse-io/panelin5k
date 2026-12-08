// SPDX-License-Identifier: GPL-3.0-only
//! Receiver discovery (PROTOCOL.md §2): browse `_panelin5k._tcp` and the old `_omarclink._tcp`,
//! de-duplicate by TXT `id`, and restrict to one interface (Thunderbolt by default).
use crate::Res;
use mdns_sd::{IfKind, ServiceDaemon, ServiceEvent};
use std::collections::HashMap;
use std::net::IpAddr;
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
    pub busy: bool,
}

/// Thunderbolt network interfaces that are up (`thunderbolt0`, ...).
pub fn thunderbolt_ifaces() -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir("/sys/class/net").map(|d| d.flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with("thunderbolt"))
        .filter(|n| std::fs::read_to_string(format!("/sys/class/net/{n}/operstate")).map(|s| s.trim() != "down").unwrap_or(false))
        .collect()).unwrap_or_default();
    v.sort();
    v
}

/// Browses for `timeout`; `iface` None = every interface (development on a LAN).
pub fn browse(iface: Option<&str>, timeout: Duration) -> Res<Vec<Found>> {
    let d = ServiceDaemon::new()?;
    if let Some(i) = iface {
        d.disable_interface(IfKind::All)?;
        d.enable_interface(IfKind::Name(i.to_string()))?;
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
                    w: num("w", 0), h: num("h", 0), busy: info.get_property_val_str("busy") == Some("1"),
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
