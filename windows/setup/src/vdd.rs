// SPDX-License-Identifier: GPL-3.0-only
//! The step for the Virtual Display Driver (MIT, signed by SignPath Foundation): installed when our own driver was not,
//! so that the PC has a virtual display without test mode. Two rules:
//! * The setup never adds a certificate. Windows asks the user to trust the publisher; a silent install on a PC that
//!   does not trust it yet leaves the driver out.
//! * A Virtual Display Driver of the user is left as it is, and never removed: neither one that was there before, nor one
//!   added later, which then shares the driver package and the registry key with ours (`Keep`).

use crate::driver;
use crate::manifest::Change;
use crate::plan::{Ctx, Done, Step};
use crate::sys;
use panelin5k_windows::{checks, gpu};
use panelin5k_windows::vdd::{self, OUR_KEY, OUR_VALUE, VDD_KEY, VDD_PATH_VALUE};
use panelin5k_windows::vdisplay::DisplaySpec;
use std::path::PathBuf;

const PUBLISHER: &str = "SignPath Foundation";

pub struct VddStep;

fn pnputil() -> PathBuf { sys::system_root().join("System32\\pnputil.exe") }

fn packages() -> Vec<String> {
    sys::run(pnputil(), &["/enum-drivers"]).map(|(_, t)| driver::published_names(&t, vdd::ORIGINAL_INF)).unwrap_or_default()
}

fn publisher_trusted() -> bool {
    sys::run(sys::system_root().join("System32\\certutil.exe"), &["-store", "TrustedPublisher"]).is_ok_and(|(_, t)| t.contains(PUBLISHER))
}

/// Something of a VDD that is not ours.
fn foreign() -> bool {
    !packages().is_empty() || sys::reg_open(sys::hklm(), VDD_KEY, false).is_some() || std::path::Path::new(vdd::VDD_DEFAULT_DIR).exists()
}

/// What the uninstall leaves because a VDD of the user needs it.
#[derive(Debug, PartialEq, Eq)]
struct Keep { package: bool, key: bool, folder: bool }

/// `others`: there is a VDD device that is not ours. `path`: the driver's `VDDPATH` now; `ours`: the folder we set there.
fn keep(others: bool, path: Option<&str>, ours: &str) -> Keep {
    let path_is_ours = path.is_some_and(|p| vdd::same_folder(p, ours));
    let theirs = others || (path.is_some() && !path_is_ours);
    // another device reads the folder that VDDPATH names, also when that is still ours
    Keep { package: theirs, key: theirs, folder: others && path_is_ours }
}

fn skip(cx: &mut Ctx, msg: impl Into<String>) -> Result<Done, String> {
    let msg = msg.into();
    cx.note(msg.clone());
    Ok(Done { changes: vec![], note: Some(msg) })
}

impl Step for VddStep {
    fn id(&self) -> &'static str { "vdd" }
    fn title(&self) -> String { "Setting up the virtual display".into() }

    fn install(&self, cx: &mut Ctx) -> Result<Done, String> {
        // an upgrade keeps the device and what was recorded for it
        if let Some(id) = vdd::owned_instance() {
            let mut changes = vec![Change::new("vdd-device", id)];
            if let Some(prev) = &cx.prev { changes.extend(prev.changes_of("vdd-package").cloned()); }
            return Ok(Done { changes, note: None });
        }
        if !cx.payload.has_vdd() || checks::own_driver_installed() { return Ok(Done::default()); }
        if foreign() {
            return skip(cx, "The Virtual Display Driver is already on this PC. Panelin5K does not change it and did not set up its own virtual display.");
        }
        if cx.opts.silent && !publisher_trusted() {
            return skip(cx, format!("A silent setup does not install the virtual display driver: Windows has to ask you to trust \"{PUBLISHER}\". Run the setup again without /S."));
        }
        let staging = cx.data_dir.join("Setup").join("vdd");
        let _ = std::fs::remove_dir_all(&staging);
        let inf = cx.payload.extract_vdd(&staging)?;
        let (code, out) = sys::run(pnputil(), &["/add-driver", &inf.display().to_string()])?;
        cx.log(format!("pnputil /add-driver exited {code}: {}", out.trim().replace("\r\n", " | ")));
        let Some(package) = packages().into_iter().next() else {
            let _ = std::fs::remove_dir_all(&staging);
            return skip(cx, format!("Windows did not add the virtual display driver (the question about \"{PUBLISHER}\" was declined, or it was refused). Run the setup again to try once more."));
        };
        let mut changes = vec![Change::new("vdd-package", package)];
        let result = (|| -> Result<(), String> {
            let dir = vdd::settings_dir();
            let spec = DisplaySpec { width: 5120, height: 2880, hz: 60, ppi: 218, extra_modes: vec![(2560, 1440, 60)] };
            vdd::write_files(&dir, &spec, &gpu::for_vdd())?;
            sys::reg_set_sz(&sys::reg_create(sys::hklm(), VDD_KEY)?, VDD_PATH_VALUE, &dir.display().to_string())?;
            let id = vdd::create_root_device(&inf)?;
            changes.push(Change::new("vdd-device", id.clone()));
            sys::reg_set_sz(&sys::reg_create(sys::hklm(), OUR_KEY)?, OUR_VALUE, &id)?;
            vdd::disable(&id) // on only while a session runs
        })();
        let _ = std::fs::remove_dir_all(&staging);
        if let Err(e) = result {
            let _ = self.uninstall(cx, &changes);
            return Err(e);
        }
        Ok(Done { changes, note: None })
    }

    fn uninstall(&self, cx: &mut Ctx, changes: &[Change]) -> Result<(), String> {
        if changes.is_empty() { return Ok(()); }
        for c in changes.iter().filter(|c| c.kind == "vdd-device") {
            let (code, out) = sys::run(pnputil(), &["/remove-device", &c.value])?;
            cx.log(format!("  removed device {} (pnputil {code}: {})", c.value, out.trim().lines().last().unwrap_or("")));
        }
        let ours: Vec<&str> = changes.iter().filter(|c| c.kind == "vdd-device").map(|c| c.value.as_str()).collect();
        let others = match vdd::other_devices(&ours) {
            Ok(o) => { if !o.is_empty() { cx.log(format!("  other Virtual Display Driver devices: {}", o.join(", "))); } !o.is_empty() }
            Err(e) => { cx.log(format!("  {e}; assuming that another Virtual Display Driver is there")); true }
        };
        let folder = vdd::settings_dir();
        let keep = keep(others, vdd::reg_string(VDD_KEY, VDD_PATH_VALUE).as_deref(), &folder.display().to_string());
        if keep.package || keep.key { cx.log(format!("  left for the Virtual Display Driver of the user: {keep:?}")); }
        let mut err = None;
        // `/uninstall` takes the package away from every device that uses it: only when no other VDD is in sight
        for c in changes.iter().filter(|c| c.kind == "vdd-package" && !keep.package) {
            let (code, out) = sys::run(pnputil(), &["/delete-driver", &c.value, "/uninstall"])?;
            cx.log(format!("  pnputil /delete-driver {} exited {code}: {}", c.value, out.trim().replace("\r\n", " | ")));
            if code != 0 && code != 3010 && packages().contains(&c.value) { err = Some(format!("the driver package {} could not be removed (pnputil exit code {code})", c.value)); }
        }
        if !keep.folder { let _ = std::fs::remove_dir_all(&folder); }
        if !keep.key { sys::reg_delete_tree(sys::hklm(), VDD_KEY)?; }
        if let Some(k) = sys::reg_open(sys::hklm(), OUR_KEY, true) { sys::reg_delete_value(&k, OUR_VALUE); }
        match err { Some(e) => Err(e), None => Ok(()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OURS: &str = "C:\\ProgramData\\Panelin5K\\vdd";

    #[test]
    fn alone_on_the_pc_everything_goes() {
        let none = Keep { package: false, key: false, folder: false };
        assert_eq!(keep(false, Some("c:\\programdata\\Panelin5K\\vdd\\"), OURS), none);
        assert_eq!(keep(false, None, OURS), none);
    }

    #[test]
    fn a_vdd_the_user_added_later_keeps_working() {
        // its device uses the same package, and reads the folder that VDDPATH names
        assert_eq!(keep(true, Some(OURS), OURS), Keep { package: true, key: true, folder: true });
        assert_eq!(keep(true, Some("D:\\VDD"), OURS), Keep { package: true, key: true, folder: false });
        assert_eq!(keep(true, None, OURS), Keep { package: true, key: true, folder: false });
        // no device now, but the user moved the settings folder
        assert_eq!(keep(false, Some("D:\\VDD"), OURS), Keep { package: true, key: true, folder: false });
    }
}
