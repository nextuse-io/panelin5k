// SPDX-License-Identifier: GPL-3.0-only
//! Which GPU the Virtual Display Driver should render on.
//!
//! Left alone, VDD takes the GPU with the most dedicated memory. On a laptop with two GPUs that is the discrete one,
//! while Windows renders the desktop and most programs on the integrated one: every frame then crosses from one GPU to
//! the other. So the settings name a GPU, chosen from what Windows says about each (no vendor or model names):
//! the integrated GPU of a hybrid laptop, else the GPU that Windows started on (a desktop PC, or a laptop switched to its
//! discrete GPU), else the only one there is. This works in the display service too, which has no desktop to look at.
//!
//! `HKLM\SOFTWARE\Panelin5K`, value `VddGpu`, overrides it: the GPU's name or a part of it, or `default` for VDD's own choice.

/// The registry value (under `vdd::OUR_KEY`) that overrides the choice.
pub const OVERRIDE_VALUE: &str = "VddGpu";
/// What makes VDD choose by itself.
pub const VDD_DEFAULT: &str = "default";

// D3DKMT_ADAPTERTYPE
const SOFTWARE: u32 = 1 << 2;
const POST: u32 = 1 << 3;
const HYBRID_INTEGRATED: u32 = 1 << 5;
const INDIRECT_DISPLAY: u32 = 1 << 6;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gpu {
    /// The DXGI description, unchanged: VDD compares it as a whole (ignoring case) with the name in its settings.
    pub name: String,
    /// `D3DKMT_ADAPTERTYPE`; 0 when Windows did not tell.
    pub kind: u32,
}

impl Gpu {
    fn real(&self) -> bool { self.kind & (SOFTWARE | INDIRECT_DISPLAY) == 0 }
}

/// The `friendlyname` for VDD's settings, and why.
pub fn choose(gpus: &[Gpu], wanted: Option<&str>) -> (String, String) {
    let real: Vec<&Gpu> = gpus.iter().filter(|g| g.real()).collect();
    let mut note = String::new();
    let mut pick = None;
    if let Some(w) = wanted.map(str::trim).filter(|w| !w.is_empty()) {
        if w.eq_ignore_ascii_case(VDD_DEFAULT) { return (VDD_DEFAULT.into(), format!("{OVERRIDE_VALUE} in the registry")); }
        let l = w.to_lowercase();
        pick = real.iter().find(|g| g.name.trim().to_lowercase() == l).or_else(|| real.iter().find(|g| g.name.to_lowercase().contains(&l)))
            .map(|g| (*g, "set in the registry"));
        if pick.is_none() { note = format!("; no GPU matches {OVERRIDE_VALUE} \"{w}\""); }
    }
    let having = |bit: u32| real.iter().copied().find(|g| g.kind & bit != 0);
    let pick = pick
        .or_else(|| having(HYBRID_INTEGRATED).map(|g| (g, "integrated GPU of a hybrid PC")))
        .or_else(|| having(POST).map(|g| (g, "GPU Windows started on")))
        .or_else(|| match real[..] { [g] => Some((g, "the only GPU")), _ => None });
    match pick {
        // VDD reads "name,number" as a name and a PCI bus, so it would not find this one
        Some((g, _)) if g.name.contains(',') => (VDD_DEFAULT.into(), format!("\"{}\" has a comma in its name, which the driver cannot look up{note}", g.name)),
        Some((g, why)) => (g.name.clone(), format!("{why}{note}")),
        None => (VDD_DEFAULT.into(), format!("Windows does not say which GPU to prefer{note}")),
    }
}

/// The GPUs in DXGI order, the same list VDD searches.
#[cfg(windows)]
pub fn list() -> Vec<Gpu> {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else { return vec![] };
    let mut v = Vec::new();
    while let Ok(a) = unsafe { factory.EnumAdapters1(v.len() as u32) } {
        let Ok(d) = (unsafe { a.GetDesc1() }) else { break };
        let n = d.Description.iter().position(|&c| c == 0).unwrap_or(d.Description.len());
        v.push(Gpu { name: String::from_utf16_lossy(&d.Description[..n]), kind: adapter_type(d.AdapterLuid).unwrap_or(0) });
    }
    v
}

#[cfg(windows)]
fn adapter_type(luid: windows::Win32::Foundation::LUID) -> Option<u32> {
    use windows::Wdk::Graphics::Direct3D::*;
    let mut open = D3DKMT_OPENADAPTERFROMLUID { AdapterLuid: luid, ..Default::default() };
    if unsafe { D3DKMTOpenAdapterFromLuid(&mut open) }.is_err() { return None; }
    let mut kind = 0u32;
    let mut q = D3DKMT_QUERYADAPTERINFO {
        hAdapter: open.hAdapter,
        Type: KMTQAITYPE_ADAPTERTYPE,
        pPrivateDriverData: (&mut kind as *mut u32).cast(),
        PrivateDriverDataSize: std::mem::size_of::<u32>() as u32,
    };
    let r = unsafe { D3DKMTQueryAdapterInfo(&mut q) };
    let _ = unsafe { D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: open.hAdapter }) };
    r.is_ok().then_some(kind)
}

/// The GPU for VDD on this PC.
#[cfg(windows)]
pub fn for_vdd() -> String {
    let gpus = list();
    let wanted = crate::vdd::reg_string(crate::vdd::OUR_KEY, OVERRIDE_VALUE);
    let (name, why) = choose(&gpus, wanted.as_deref());
    let all = gpus.iter().map(|g| format!("{} ({:#x})", g.name, g.kind)).collect::<Vec<_>>().join(", ");
    crate::applog::info(&format!("virtual display GPU: {name} ({why}); present: {all}"));
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    const HYBRID_DISCRETE: u32 = 1 << 4;

    fn g(name: &str, kind: u32) -> Gpu { Gpu { name: name.into(), kind: kind | 3 } }
    fn basic() -> Gpu { g("Microsoft Basic Render Driver", SOFTWARE) }
    fn name(gpus: &[Gpu], wanted: Option<&str>) -> String { choose(gpus, wanted).0 }

    #[test]
    fn hybrid_laptops_use_the_integrated_gpu_in_any_order() {
        for (igpu, dgpu) in [("Intel(R) Iris(R) Xe Graphics", "NVIDIA GeForce RTX 4060 Laptop GPU"), ("AMD Radeon(TM) 780M", "AMD Radeon RX 7700S")] {
            // the discrete GPU being the one Windows started on does not change it
            let (i, d) = (g(igpu, HYBRID_INTEGRATED), g(dgpu, HYBRID_DISCRETE | POST));
            assert_eq!(name(&[i.clone(), d.clone(), basic()], None), igpu);
            assert_eq!(name(&[d, i, basic()], None), igpu);
        }
    }

    #[test]
    fn other_pcs_use_the_gpu_windows_started_on_or_the_only_one() {
        assert_eq!(name(&[g("iGPU", 0), g("Card", POST), basic()], None), "Card");
        assert_eq!(name(&[g("Card", 0), basic()], None), "Card");
        assert_eq!(name(&[g("Card", 0), g("DisplayLink", INDIRECT_DISPLAY)], None), "Card");
    }

    #[test]
    fn without_a_clear_answer_the_driver_decides() {
        assert_eq!(name(&[], None), "default");
        assert_eq!(name(&[g("A", 0), g("B", 0)], None), "default");
        assert_eq!(name(&[g("Odd, GPU", POST)], None), "default");
    }

    #[test]
    fn the_registry_value_wins_when_it_matches() {
        let pc = [g("Intel(R) Graphics", HYBRID_INTEGRATED), g("NVIDIA RTX", HYBRID_DISCRETE), g("NVIDIA RTX 2", HYBRID_DISCRETE), basic()];
        assert_eq!(name(&pc, Some("nvidia")), "NVIDIA RTX");
        assert_eq!(name(&pc, Some(" nvidia rtx 2 ")), "NVIDIA RTX 2");
        assert_eq!(name(&pc, Some("Default")), "default");
        assert_eq!(name(&pc, Some(" ")), "Intel(R) Graphics");
        let (n, why) = choose(&pc, Some("Voodoo"));
        assert_eq!(n, "Intel(R) Graphics");
        assert!(why.contains("Voodoo"), "{why}");
        assert_eq!(name(&pc, Some("Basic Render")), "Intel(R) Graphics");
    }

    /// Prints what this PC has (`--nocapture`); only checks that the choice is one of its GPUs or VDD's own.
    #[test]
    #[cfg(windows)]
    fn this_pc() {
        let gpus = list();
        let (n, why) = choose(&gpus, None);
        println!("{gpus:x?}\nchosen: {n} ({why})");
        assert!(n == VDD_DEFAULT || gpus.iter().any(|g| g.name == n));
    }
}
