// SPDX-License-Identifier: GPL-3.0-only
//! The Windows Firewall rule for the file exchange, through the `INetFwPolicy2` COM API (no `netsh`, no text parsing).
//!
//! The Thunderbolt link is an "Unidentified network" in the Public profile; without an inbound rule the iMac cannot
//! push files to the PC. The rule is per program path, TCP 47803, remote link-local addresses only, all profiles.
//! When nobody answered Windows' own firewall prompt, Windows added a Block rule for the exe, and a Block beats an Allow:
//! those are removed (by name, only when the name is not shared with another program's rule).
//! `panelin5k_windows::checks::classify_firewall` is the check the app runs; the tests make sure this rule passes it.
use panelin5k_windows::checks::{Rule, FILES_PORT};
use std::path::Path;

pub const RULE_NAME: &str = "Panelin5K file exchange";
pub const GROUP: &str = "Panelin5K";
pub const REMOTE_ADDRESSES: &str = "fe80::/10,169.254.0.0/16";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleSpec {
    pub name: String,
    pub description: String,
    pub app: String,
    pub port: u16,
    pub remote: String,
}

impl RuleSpec {
    pub fn for_exe(exe: &Path) -> RuleSpec {
        RuleSpec { name: RULE_NAME.into(), description: "Lets the iMac send files to Panelin5K over the Thunderbolt link (link-local addresses only).".into(),
            app: exe.display().to_string(), port: FILES_PORT, remote: REMOTE_ADDRESSES.into() }
    }

    /// The rule as Windows stores it in the registry (what the app's check reads).
    pub fn registry_string(&self) -> String {
        let (v4, v6): (Vec<&str>, Vec<&str>) = self.remote.split(',').partition(|a| !a.contains(':'));
        format!("v2.31|Action=Allow|Active=TRUE|Dir=In|Protocol=6|LPort={}|RA4={}|RA6={}|App={}|Name={}|Desc={}|EmbedCtxt={GROUP}|", self.port, v4.join(","), v6.join(","), self.app, self.name, self.description)
    }
}

/// From the registry's rule strings: the names of enabled inbound Block rules for `exe`. `removable` names are used by no
/// other program's rule; `shared` ones are (removing by name would delete those too, so they are left and reported).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Blocks {
    pub removable: Vec<String>,
    pub shared: Vec<String>,
}

pub fn find_blocks<S: AsRef<str>>(rules: &[S], exe: &Path) -> Blocks {
    let n = |s: &str| s.trim().trim_start_matches("\\\\?\\").replace('/', "\\").to_ascii_lowercase();
    let exe = n(&exe.to_string_lossy());
    let get = |r: &Rule, k: &str| r.fields.iter().find(|(f, _)| f.eq_ignore_ascii_case(k)).map(|(_, v)| v.clone());
    let parsed: Vec<Rule> = rules.iter().map(|r| Rule::parse(r.as_ref())).collect();
    let mut b = Blocks::default();
    for r in &parsed {
        let is_block = get(r, "Action").is_some_and(|a| a.eq_ignore_ascii_case("block"));
        let inbound = get(r, "Dir").is_some_and(|d| d.eq_ignore_ascii_case("in"));
        let ours = get(r, "App").is_some_and(|a| n(&a) == exe);
        let Some(name) = get(r, "Name") else { continue };
        if !(is_block && inbound && ours) || b.removable.contains(&name) || b.shared.contains(&name) { continue; }
        let shared = parsed.iter().any(|o| get(o, "Name").as_deref() == Some(name.as_str()) && !get(o, "App").is_some_and(|a| n(&a) == exe));
        if shared { b.shared.push(name); } else { b.removable.push(name); }
    }
    b
}

/// Adds (or keeps, when the same rule is already there) the Allow rule and removes the Block rules for the exe. Returns
/// the log lines.
pub fn apply(spec: &RuleSpec, rules_in_registry: &[String]) -> Result<Vec<String>, String> {
    use windows::core::BSTR;
    use windows::Win32::Foundation::VARIANT_BOOL;
    use windows::Win32::NetworkManagement::WindowsFirewall::*;
    use windows::Win32::System::Com::*;
    let mut log = Vec::new();
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let _guard = Guard(init.is_ok());
        let policy: INetFwPolicy2 = CoCreateInstance(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER).map_err(|e| format!("cannot open the firewall policy: {e}"))?;
        let rules = policy.Rules().map_err(|e| format!("cannot read the firewall rules: {e}"))?;
        // Block rules first: they win over any Allow.
        let blocks = find_blocks(rules_in_registry, Path::new(&spec.app));
        for name in &blocks.removable {
            match rules.Remove(&BSTR::from(name.as_str())) { Ok(()) => log.push(format!("removed the Block rule \"{name}\" for {}", spec.app)), Err(e) => log.push(format!("could not remove the Block rule \"{name}\": {e}")) }
        }
        for name in &blocks.shared { log.push(format!("the Block rule \"{name}\" also covers other programs, so it was left in place; remove it in Windows Defender Firewall if files do not arrive")); }
        // The Allow rule: keep an identical one (an upgrade), else replace.
        if let Ok(old) = rules.Item(&BSTR::from(spec.name.as_str())) {
            let same = old.ApplicationName().map(|a| bs(&a).eq_ignore_ascii_case(&spec.app)).unwrap_or(false)
                && old.LocalPorts().map(|p| bs(&p) == spec.port.to_string()).unwrap_or(false)
                && old.RemoteAddresses().map(|a| bs(&a).replace(' ', "").to_ascii_lowercase().contains("fe80::/10")).unwrap_or(false)
                && old.Enabled().map(|e| e.as_bool()).unwrap_or(false)
                && old.Action().map(|a| a == NET_FW_ACTION_ALLOW).unwrap_or(false);
            if same { log.push(format!("firewall rule \"{}\" is already in place, kept", spec.name)); return Ok(log); }
            let _ = rules.Remove(&BSTR::from(spec.name.as_str()));
        }
        let rule: INetFwRule = CoCreateInstance(&NetFwRule, None, CLSCTX_INPROC_SERVER).map_err(|e| format!("cannot create a firewall rule: {e}"))?;
        let e = |what: &str, r: windows::core::Result<()>| r.map_err(|x| format!("firewall rule, {what}: {x}"));
        e("name", rule.SetName(&BSTR::from(spec.name.as_str())))?;
        e("description", rule.SetDescription(&BSTR::from(spec.description.as_str())))?;
        e("program", rule.SetApplicationName(&BSTR::from(spec.app.as_str())))?;
        e("protocol", rule.SetProtocol(6))?;
        e("port", rule.SetLocalPorts(&BSTR::from(spec.port.to_string().as_str())))?;
        e("remote addresses", rule.SetRemoteAddresses(&BSTR::from(spec.remote.as_str())))?;
        e("direction", rule.SetDirection(NET_FW_RULE_DIR_IN))?;
        e("action", rule.SetAction(NET_FW_ACTION_ALLOW))?;
        e("group", rule.SetGrouping(&BSTR::from(GROUP)))?;
        e("profiles", rule.SetProfiles(NET_FW_PROFILE2_ALL.0))?;
        e("enabled", rule.SetEnabled(VARIANT_BOOL(-1)))?;
        rules.Add(&rule).map_err(|x| format!("cannot add the firewall rule: {x}"))?;
        log.push(format!("added firewall rule \"{}\": inbound TCP {} for {}, remote {}, all profiles", spec.name, spec.port, spec.app, spec.remote));
    }
    Ok(log)
}

/// Removes the rule by name; a missing rule is fine.
pub fn remove(name: &str) -> Result<(), String> {
    use windows::core::BSTR;
    use windows::Win32::NetworkManagement::WindowsFirewall::*;
    use windows::Win32::System::Com::*;
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let _guard = Guard(init.is_ok());
        let policy: INetFwPolicy2 = CoCreateInstance(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER).map_err(|e| format!("cannot open the firewall policy: {e}"))?;
        let rules = policy.Rules().map_err(|e| e.to_string())?;
        if rules.Item(&BSTR::from(name)).is_err() { return Ok(()); }
        rules.Remove(&BSTR::from(name)).map_err(|e| format!("cannot remove the firewall rule \"{name}\": {e}"))
    }
}

/// Whether a rule of this name exists.
pub fn exists(name: &str) -> bool {
    use windows::core::BSTR;
    use windows::Win32::NetworkManagement::WindowsFirewall::*;
    use windows::Win32::System::Com::*;
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let _guard = Guard(init.is_ok());
        let Ok(policy) = CoCreateInstance::<_, INetFwPolicy2>(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER) else { return false };
        policy.Rules().ok().is_some_and(|r| r.Item(&BSTR::from(name)).is_ok())
    }
}

fn bs(b: &windows::core::BSTR) -> String { String::from_utf16_lossy(b) }

struct Guard(bool);
impl Drop for Guard { fn drop(&mut self) { if self.0 { unsafe { windows::Win32::System::Com::CoUninitialize() } } } }

#[cfg(test)]
mod tests {
    use super::*;
    use panelin5k_windows::checks::{classify_firewall, Firewall};

    const EXE: &str = "C:\\Program Files\\Panelin5K\\Panelin5K.exe";

    #[test]
    fn the_rule_is_what_the_requirements_say() {
        let s = RuleSpec::for_exe(Path::new(EXE));
        assert_eq!(s.port, 47803);
        assert_eq!(s.remote, "fe80::/10,169.254.0.0/16");
        assert_eq!(s.app, EXE);
        let r = s.registry_string();
        assert!(r.contains("|Action=Allow|") && r.contains("|Dir=In|") && r.contains("|Protocol=6|") && r.contains("|LPort=47803|"));
        assert!(r.contains("|RA6=fe80::/10|") && r.contains("|RA4=169.254.0.0/16|"));
        assert!(!r.contains("Profile="), "no profile restriction: all profiles");
    }

    #[test]
    fn the_apps_check_accepts_the_rule() {
        let rule = RuleSpec::for_exe(Path::new(EXE)).registry_string();
        assert_eq!(classify_firewall(&[rule.clone()], Path::new(EXE), 47803), Firewall::Allowed);
        assert_eq!(classify_firewall(&[rule.clone()], Path::new("C:\\other\\Panelin5K.exe"), 47803), Firewall::Missing, "per program path");
        let block = format!("v2.31|Action=Block|Active=TRUE|Dir=In|Protocol=6|App={EXE}|Name=panelin5k.exe|");
        assert_eq!(classify_firewall(&[rule, block], Path::new(EXE), 47803), Firewall::Blocked);
    }

    #[test]
    fn finds_the_block_rules_to_remove() {
        let b1 = format!("v2.31|Action=Block|Active=TRUE|Dir=In|Protocol=6|App={EXE}|Name=panelin5k.exe|");
        let b2 = format!("v2.31|Action=Block|Active=TRUE|Dir=In|Protocol=17|App={}|Name=Panelin5K udp|", EXE.to_lowercase());
        let allow = RuleSpec::for_exe(Path::new(EXE)).registry_string();
        let outbound = format!("v2.31|Action=Block|Active=TRUE|Dir=Out|App={EXE}|Name=out|");
        let rules = [b1, b2, allow, outbound];
        let b = find_blocks(&rules, Path::new(EXE));
        assert_eq!(b.removable, ["panelin5k.exe", "Panelin5K udp"]);
        assert!(b.shared.is_empty());
    }

    #[test]
    fn a_name_shared_with_another_program_is_not_removed() {
        let ours = format!("v2.31|Action=Block|Active=TRUE|Dir=In|App={EXE}|Name=panelin5k.exe|");
        let theirs = "v2.31|Action=Block|Active=TRUE|Dir=In|App=C:\\Users\\x\\panelin5k.exe|Name=panelin5k.exe|".to_string();
        let b = find_blocks(&[ours, theirs], Path::new(EXE));
        assert!(b.removable.is_empty());
        assert_eq!(b.shared, ["panelin5k.exe"]);
    }
}
