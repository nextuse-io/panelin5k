// SPDX-License-Identifier: GPL-3.0-only
//! The second display backend: the signed Virtual Display Driver (VDD, MIT,
//! https://github.com/VirtualDrivers/Virtual-Display-Driver), for PCs where our own driver is not installed.
//!
//! VDD is one permanent root device. The setup creates it and leaves it disabled; a session writes the settings and our
//! EDID into its folder, enables the device, and disables it again afterwards. The driver reads both when it starts.
//! The EDID names the monitor "Panelin5K" and gives the panel's real size, so the rest of the sender treats it like the
//! monitor of our own driver.
//!
//! Only a device that our setup made is ever touched (`HKLM\SOFTWARE\Panelin5K`, value `VddInstance`): a VDD that the
//! user installed keeps its settings.

use crate::vdisplay::DisplaySpec;
use std::path::{Path, PathBuf};

pub const HARDWARE_ID: &str = "Root\\MttVDD";
pub const ORIGINAL_INF: &str = "mttvdd.inf";
/// Our registry key and the value that marks the device as ours (its instance id).
pub const OUR_KEY: &str = "SOFTWARE\\Panelin5K";
pub const OUR_VALUE: &str = "VddInstance";
/// The driver's own key; its value `VDDPATH` moves the settings folder away from `C:\VirtualDisplayDriver`.
pub const VDD_KEY: &str = "SOFTWARE\\MikeTheTech\\VirtualDisplayDriver";
pub const VDD_PATH_VALUE: &str = "VDDPATH";
pub const VDD_DEFAULT_DIR: &str = "C:\\VirtualDisplayDriver";
/// Stable, so Windows remembers where the user put the monitor.
const EDID_SERIAL: u32 = 0x5035_4B01;

/// Where our setup keeps the driver's settings (`%ProgramData%\Panelin5K\vdd`).
pub fn settings_dir() -> PathBuf {
    std::env::var_os("ProgramData").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\ProgramData")).join("Panelin5K").join("vdd")
}

/// Whether two Windows paths name the same folder, as far as the text tells.
pub fn same_folder(a: &str, b: &str) -> bool {
    let norm = |p: &str| p.trim_end_matches('\\').to_lowercase();
    norm(a) == norm(b)
}

/// The folder a session may write to: only `ours`. `path` is the driver's `VDDPATH` now; when it names another folder, the
/// user keeps the settings of a VDD of their own there, and the driver would not read ours.
#[cfg_attr(not(windows), allow(dead_code))]
fn session_dir(path: Option<&str>, ours: PathBuf) -> Result<PathBuf, String> {
    match path {
        Some(p) if !same_folder(p, &ours.display().to_string()) => Err(format!(
            "the Virtual Display Driver reads its settings from {p}, which is not Panelin5K's folder; Panelin5K does not change them. \
To use the driver for Panelin5K, set {VDD_PATH_VALUE} under HKLM\\{VDD_KEY} to {}", ours.display())),
        _ => Ok(ours),
    }
}

fn xml_text(s: &str) -> String { s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;") }

/// `vdd_settings.xml`: one monitor; the first resolution is the one Windows prefers. `gpu`: the exact DXGI name of the
/// GPU to render on (`gpu::for_vdd`), or `default`; the driver takes the one with the most memory if it finds no such GPU.
pub fn settings_xml(spec: &DisplaySpec, gpu: &str) -> String {
    let gpu = xml_text(gpu);
    let mut modes = vec![(spec.width, spec.height, spec.hz)];
    for m in &spec.extra_modes {
        if !modes.contains(m) { modes.push(*m); }
    }
    let res: String = modes.iter().map(|(w, h, hz)| format!("    <resolution><width>{w}</width><height>{h}</height><refresh_rate>{hz}</refresh_rate></resolution>\n")).collect();
    format!("<?xml version='1.0' encoding='utf-8'?>\n<vdd_settings>\n  <monitors><count>1</count></monitors>\n  <gpu><friendlyname>{gpu}</friendlyname></gpu>\n  \
<global></global>\n  <resolutions>\n{res}  </resolutions>\n  <options>\n    <CustomEdid>true</CustomEdid>\n    <PreventSpoof>true</PreventSpoof>\n  </options>\n  \
<logging><SendLogsThroughPipe>false</SendLogsThroughPipe><logging>false</logging><debuglogging>false</debuglogging></logging>\n</vdd_settings>\n")
}

fn mm(px: u32, ppi: u32) -> u32 {
    let ppi = if ppi == 0 { 96 } else { ppi } as u64;
    ((px as u64 * 254 + ppi * 5) / (ppi * 10)).clamp(1, 4095) as u32
}

fn text_descriptor(d: &mut [u8], tag: u8, text: &str) {
    d[..5].copy_from_slice(&[0, 0, 0, tag, 0]);
    let n = text.len().min(13);
    d[5..5 + n].copy_from_slice(&text.as_bytes()[..n]);
    for (i, b) in d[5 + n..18].iter_mut().enumerate() { *b = if i == 0 { 0x0A } else { 0x20 }; }
}

/// The EDID our own driver builds (`driver/idd/Edid.h`), for VDD's `user_edid.bin`: the name "Panelin5K" and the
/// panel's physical size. The timing in it is a placeholder; the modes come from the settings.
pub fn edid(width: u32, height: u32, ppi: u32, serial: u32) -> [u8; 128] {
    let mut e = [0u8; 128];
    e[..8].copy_from_slice(&[0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0]);
    e[8..12].copy_from_slice(&[0x41, 0xCC, 0x01, 0x51]); // "PNL", product 0x5101
    e[12..16].copy_from_slice(&serial.to_le_bytes());
    e[16..21].copy_from_slice(&[1, 36, 1, 4, 0xA5]); // week 1 of 2026, EDID 1.4, digital 8 bit DisplayPort
    let (wmm, hmm) = (mm(width, ppi), mm(height, ppi));
    e[21] = ((wmm + 5) / 10).min(255) as u8;
    e[22] = ((hmm + 5) / 10).min(255) as u8;
    e[23] = 0x78;
    e[24] = 0x06;
    e[25..35].copy_from_slice(&[0xEE, 0x91, 0xA3, 0x54, 0x4C, 0x99, 0x26, 0x0F, 0x50, 0x54]);
    e[38..54].fill(0x01);
    // CEA 1920x1080@60, with the real size in mm
    e[54..66].copy_from_slice(&[0x02, 0x3A, 0x80, 0x18, 0x71, 0x38, 0x2D, 0x40, 0x58, 0x2C, 0x45, 0x00]);
    e[66] = wmm as u8;
    e[67] = hmm as u8;
    e[68] = (((wmm >> 8) << 4) | (hmm >> 8)) as u8;
    e[71] = 0x1E;
    text_descriptor(&mut e[72..90], 0xFC, "Panelin5K");
    e[90..108].copy_from_slice(&[0, 0, 0, 0xFD, 0, 24, 75, 30, 200, 0xFF, 0, 0x0A, 0x20, 0x20, 0x20, 0x20, 0x20, 0x20]);
    text_descriptor(&mut e[108..126], 0xFF, &format!("P5K{serial:08X}"));
    e[127] = 0u8.wrapping_sub(e[..127].iter().fold(0u8, |a, b| a.wrapping_add(*b)));
    e
}

/// Writes the settings (for `spec`, on `gpu`) and the EDID into `dir`.
pub fn write_files(dir: &Path, spec: &DisplaySpec, gpu: &str) -> Result<(), String> {
    let e = |p: &Path, e: std::io::Error| format!("cannot write {}: {e}", p.display());
    std::fs::create_dir_all(dir).map_err(|x| e(dir, x))?;
    let x = dir.join("vdd_settings.xml");
    std::fs::write(&x, settings_xml(spec, gpu)).map_err(|err| e(&x, err))?;
    let b = dir.join("user_edid.bin");
    std::fs::write(&b, edid(spec.width, spec.height, spec.ppi, EDID_SERIAL)).map_err(|err| e(&b, err))
}

/// Whether a device's hardware ids (a REG_MULTI_SZ) contain one that VDD's package is for.
fn lists_vdd(ids: &[u16]) -> bool {
    ids.split(|&c| c == 0).map(String::from_utf16_lossy).any(|i| i.eq_ignore_ascii_case(HARDWARE_ID) || i.eq_ignore_ascii_case("MttVDD"))
}

#[cfg(windows)]
pub use device::*;

#[cfg(windows)]
mod device {
    use super::*;
    use std::ptr::{null, null_mut};
    use windows_sys::core::GUID;
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::*;
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY};

    const DISPLAY_CLASS: GUID = GUID { data1: 0x4d36e968, data2: 0xe325, data3: 0x11ce, data4: [0xbf, 0xc1, 0x08, 0x00, 0x2b, 0xe1, 0x03, 0x18] };

    fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() }

    /// A string value under HKLM (64-bit view).
    pub fn reg_string(key: &str, value: &str) -> Option<String> {
        let (k, v) = (wide(key), wide(value));
        let mut buf = [0u16; 512];
        let mut len = std::mem::size_of_val(&buf) as u32;
        let r = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, k.as_ptr(), v.as_ptr(), RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY, null_mut(), buf.as_mut_ptr().cast(), &mut len) };
        (r == 0).then(|| String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(0)])).filter(|s| !s.is_empty())
    }

    /// The instance id of the VDD device our setup made, if it did.
    pub fn owned_instance() -> Option<String> { reg_string(OUR_KEY, OUR_VALUE) }

    fn devnode(instance: &str) -> Result<u32, String> {
        let id = wide(instance);
        let mut node = 0u32;
        let r = unsafe { CM_Locate_DevNodeW(&mut node, id.as_ptr(), CM_LOCATE_DEVNODE_NORMAL) };
        if r == CR_SUCCESS { Ok(node) } else { Err(format!("the Virtual Display Driver device {instance} is missing (error {r}); run the Panelin5K setup again")) }
    }

    /// Disables the device and keeps it disabled across restarts.
    pub fn disable(instance: &str) -> Result<(), String> {
        let node = devnode(instance)?;
        let r = unsafe { CM_Disable_DevNode(node, CM_DISABLE_UI_NOT_OK | CM_DISABLE_PERSIST) };
        if r == CR_SUCCESS { Ok(()) } else { Err(format!("cannot disable the virtual display device (error {r}); it needs administrator rights")) }
    }

    fn enable(instance: &str) -> Result<(), String> {
        let node = devnode(instance)?;
        let r = unsafe { CM_Enable_DevNode(node, 0) };
        if r != CR_SUCCESS { return Err(format!("cannot enable the virtual display device (error {r}); it needs administrator rights (0x80070005)")); }
        let (mut status, mut problem) = (0u32, 0u32);
        for _ in 0..30 {
            if unsafe { CM_Get_DevNode_Status(&mut status, &mut problem, node, 0) } == CR_SUCCESS && status & DN_STARTED != 0 { return Ok(()); }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        Err(format!("the virtual display device could not be started (problem code {problem})"))
    }

    /// The VDD devices on this PC other than `ours`, also those that are off or not connected.
    pub fn other_devices(ours: &[&str]) -> Result<Vec<String>, String> {
        let mut out = Vec::new();
        unsafe {
            let set = SetupDiGetClassDevsW(&DISPLAY_CLASS, null(), null_mut(), 0);
            if set == -1 { return Err(format!("cannot list the display devices (error {:#x})", GetLastError())); }
            let mut data: SP_DEVINFO_DATA = std::mem::zeroed();
            data.cbSize = std::mem::size_of::<SP_DEVINFO_DATA>() as u32;
            let mut i = 0;
            while SetupDiEnumDeviceInfo(set, i, &mut data) != 0 {
                i += 1;
                let (mut ids, mut id, mut len) = ([0u16; 2048], [0u16; 200], 0u32);
                if SetupDiGetDeviceRegistryPropertyW(set, &data, SPDRP_HARDWAREID, null_mut(), ids.as_mut_ptr().cast(), std::mem::size_of_val(&ids) as u32, &mut len) == 0 { continue; }
                if !lists_vdd(&ids[..(len as usize / 2).min(ids.len())]) { continue; }
                if SetupDiGetDeviceInstanceIdW(set, &data, id.as_mut_ptr(), id.len() as u32, null_mut()) == 0 { continue; }
                let id = String::from_utf16_lossy(&id[..id.iter().position(|&c| c == 0).unwrap_or(0)]);
                if !ours.iter().any(|o| o.eq_ignore_ascii_case(&id)) { out.push(id); }
            }
            SetupDiDestroyDeviceInfoList(set);
        }
        Ok(out)
    }

    /// Creates the root device and installs `inf` on it; returns its instance id. For the setup.
    pub fn create_root_device(inf: &Path) -> Result<String, String> {
        let hw: Vec<u16> = HARDWARE_ID.encode_utf16().chain([0, 0]).collect();
        let (class, path) = (wide("Display"), wide(&inf.display().to_string()));
        let last = |what: &str| format!("{what} failed (error {:#x})", unsafe { GetLastError() });
        unsafe {
            let set = SetupDiCreateDeviceInfoList(&DISPLAY_CLASS, null_mut());
            if set == -1 { return Err(last("SetupDiCreateDeviceInfoList")); }
            let mut data: SP_DEVINFO_DATA = std::mem::zeroed();
            data.cbSize = std::mem::size_of::<SP_DEVINFO_DATA>() as u32;
            let result = (|| {
                if SetupDiCreateDeviceInfoW(set, class.as_ptr(), &DISPLAY_CLASS, null(), null_mut(), DICD_GENERATE_ID, &mut data) == 0 { return Err(last("SetupDiCreateDeviceInfo")); }
                if SetupDiSetDeviceRegistryPropertyW(set, &mut data, SPDRP_HARDWAREID, hw.as_ptr().cast(), (hw.len() * 2) as u32) == 0 { return Err(last("setting the hardware id")); }
                let mut id = [0u16; 200];
                if SetupDiGetDeviceInstanceIdW(set, &data, id.as_mut_ptr(), id.len() as u32, null_mut()) == 0 { return Err(last("SetupDiGetDeviceInstanceId")); }
                if SetupDiCallClassInstaller(DIF_REGISTERDEVICE, set, &data) == 0 { return Err(last("registering the device")); }
                let hwid = wide(HARDWARE_ID);
                let mut reboot = 0;
                if UpdateDriverForPlugAndPlayDevicesW(null_mut(), hwid.as_ptr(), path.as_ptr(), INSTALLFLAG_FORCE, &mut reboot) == 0 {
                    let e = last("installing the driver on the device");
                    SetupDiCallClassInstaller(DIF_REMOVE, set, &data);
                    return Err(e);
                }
                Ok(String::from_utf16_lossy(&id[..id.iter().position(|&c| c == 0).unwrap_or(0)]))
            })();
            SetupDiDestroyDeviceInfoList(set);
            result
        }
    }

    /// The display, held for one session: dropping it disables the device and the monitor goes.
    pub struct VddDisplay {
        instance: String,
    }

    impl VddDisplay {
        pub fn create(spec: &DisplaySpec) -> Result<Self, String> {
            let instance = owned_instance().ok_or("the Virtual Display Driver was not set up by Panelin5K")?;
            let dir = session_dir(reg_string(VDD_KEY, VDD_PATH_VALUE).as_deref(), settings_dir())?;
            let _ = disable(&instance); // a leftover of a crash: the files are read when the device starts
            write_files(&dir, spec, &crate::gpu::for_vdd())?;
            let me = VddDisplay { instance };
            enable(&me.instance)?; // on error, dropping `me` disables it again
            Ok(me)
        }
    }

    impl Drop for VddDisplay {
        fn drop(&mut self) {
            if let Err(e) = disable(&self.instance) { crate::applog::warn(&e); }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> DisplaySpec { DisplaySpec { width: 5120, height: 2880, hz: 60, ppi: 218, extra_modes: vec![(2560, 1440, 60), (5120, 2880, 60)] } }

    #[test]
    fn the_receivers_mode_comes_first_and_once() {
        let x = settings_xml(&spec(), "default");
        assert!(x.find("<width>5120</width>").unwrap() < x.find("<width>2560</width>").unwrap());
        assert_eq!(x.matches("<width>5120</width>").count(), 1);
        assert!(x.contains("<CustomEdid>true</CustomEdid>") && x.contains("<PreventSpoof>true</PreventSpoof>"));
    }

    #[test]
    fn the_gpu_name_is_written_as_it_is() {
        assert!(settings_xml(&spec(), "Intel(R) Arc(TM) Pro Graphics ").contains("<gpu><friendlyname>Intel(R) Arc(TM) Pro Graphics </friendlyname></gpu>"));
        assert!(settings_xml(&spec(), "A&B <1>").contains("<friendlyname>A&amp;B &lt;1&gt;</friendlyname>"));
    }

    #[test]
    fn a_session_writes_only_to_our_folder() {
        let ours = || PathBuf::from("C:\\ProgramData\\Panelin5K\\vdd");
        assert_eq!(session_dir(None, ours()), Ok(ours()));
        assert_eq!(session_dir(Some("c:\\programdata\\panelin5k\\VDD\\"), ours()), Ok(ours()));
        assert!(session_dir(Some("D:\\VDD"), ours()).unwrap_err().contains("D:\\VDD"));
        assert!(session_dir(Some(VDD_DEFAULT_DIR), ours()).is_err());
    }

    #[test]
    fn hardware_id_lists() {
        let l = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        assert!(lists_vdd(&l("ROOT\\MttVDD\0\0")) && lists_vdd(&l("Other\0mttvdd\0\0")));
        assert!(!lists_vdd(&l("Root\\MttVDD2\0PCI\\VEN_8086\0\0")) && !lists_vdd(&[]));
    }

    #[test]
    #[cfg(windows)]
    fn other_devices_leaves_ours_out() {
        let all = other_devices(&[]).unwrap();
        let ours: Vec<&str> = all.iter().map(String::as_str).collect();
        assert!(other_devices(&ours).unwrap().is_empty());
    }

    #[test]
    fn edid_is_valid_and_carries_name_and_size() {
        let e = edid(5120, 2880, 218, 0x1234ABCD);
        assert_eq!(e.iter().fold(0u8, |a, b| a.wrapping_add(*b)), 0);
        assert_eq!((e[21], e[22]), (60, 34));
        assert_eq!((e[66] as u32 | ((e[68] as u32 >> 4) << 8), e[67] as u32 | ((e[68] as u32 & 0xF) << 8)), (597, 336));
        assert_eq!(&e[77..87], b"Panelin5K\n");
        assert_eq!(&e[113..125], b"P5K1234ABCD\n");
    }
}
