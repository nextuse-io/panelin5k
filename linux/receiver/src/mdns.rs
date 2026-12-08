// SPDX-License-Identifier: GPL-3.0-only
//! mDNS/DNS-SD advertisement `_panelin5k._tcp` on Thunderbolt interfaces only (PROTOCOL.md §2).
use mdns_sd::{IfKind, ServiceDaemon, ServiceInfo};
use std::collections::HashMap;

pub struct Advertiser {
    daemon: ServiceDaemon,
    txt: HashMap<String, String>,
    instance: String,
    port: u16,
    enabled: Vec<String>,
}

impl Advertiser {
    #[allow(clippy::too_many_arguments)]
    pub fn new(name: &str, id: &str, w: u32, h: u32, hz: u32, ports: (u16, u16, u16)) -> Result<Self, String> {
        let daemon = ServiceDaemon::new().map_err(|e| e.to_string())?;
        // Nothing is advertised anywhere until a Thunderbolt interface is enabled.
        daemon.disable_interface(IfKind::All).map_err(|e| e.to_string())?;
        let mut txt = HashMap::new();
        for (k, v) in [("v", "1".to_string()), ("id", id.to_string()), ("name", name.to_string()), ("w", w.to_string()), ("h", h.to_string()),
                       ("hz", hz.to_string()), ("fmt", "nv12,bgra".to_string()), ("vp", ports.1.to_string()), ("ap", ports.2.to_string()),
                       ("busy", "0".to_string())] {
            txt.insert(k.to_string(), v);
        }
        Ok(Self { daemon, txt, instance: name.to_string(), port: ports.0, enabled: Vec::new() })
    }

    /// Advertised service types: the current one, plus the pre-rename `_omarclink._tcp` for one release
    /// so not-yet-updated senders still find the receiver.
    const SERVICE_TYPES: [&'static str; 2] = ["_panelin5k._tcp.local.", "_omarclink._tcp.local."];

    fn register(&self) -> Result<(), String> {
        let host = format!("{}.local.", self.instance.replace(' ', "-"));
        for ty in Self::SERVICE_TYPES {
            let info = ServiceInfo::new(ty, &self.instance, &host, "", self.port, self.txt.clone())
                .map_err(|e| e.to_string())?.enable_addr_auto();
            self.daemon.register(info).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Follow the set of Thunderbolt interfaces: enable new ones, disable gone ones.
    pub fn set_interfaces(&mut self, ifaces: &[String]) {
        for i in ifaces.iter().filter(|i| !self.enabled.contains(i)) { let _ = self.daemon.enable_interface(IfKind::Name(i.clone())); }
        for i in self.enabled.iter().filter(|i| !ifaces.contains(i)) { let _ = self.daemon.disable_interface(IfKind::Name(i.clone())); }
        let changed = self.enabled != ifaces;
        self.enabled = ifaces.to_vec();
        if changed && !self.enabled.is_empty() { if let Err(e) = self.register() { log::warn!("mdns register: {e}"); } }
    }

    pub fn set_busy(&mut self, busy: bool) {
        self.txt.insert("busy".into(), if busy { "1" } else { "0" }.into());
        if !self.enabled.is_empty() { if let Err(e) = self.register() { log::warn!("mdns update: {e}"); } }
    }

    pub fn shutdown(self) { let _ = self.daemon.shutdown(); }
}
