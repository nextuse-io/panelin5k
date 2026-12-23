// SPDX-License-Identifier: GPL-3.0-only
//! The virtual display: a software device (SwDeviceCreate) bound to the Panelin5K indirect display driver.
//!
//! The device lives as long as the `VirtualDisplay` value: dropping it closes the handle, the device is removed and
//! the monitor disappears from Windows. The receiver's panel (size, refresh, pixels per inch) is handed to the driver
//! as one binary device property, which the driver turns into an EDID with the real physical size. Layout of the blob:
//! `driver/idd/p5k_idd_params.h`.
//!
//! Needs the driver installed (`driver/install-driver.ps1`); without it the device is created but no monitor appears,
//! and `create` returns an error after `timeout`.

use std::ffi::c_void;
use std::ptr::null;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use windows_sys::core::GUID;
use windows_sys::Win32::Devices::Enumeration::Pnp::{
    SwDeviceClose, SwDeviceCreate, HSWDEVICE, SW_DEVICE_CREATE_INFO,
};
use windows_sys::Win32::Devices::Properties::{DEVPROPCOMPKEY, DEVPROPERTY, DEVPROP_STORE_SYSTEM, DEVPROP_TYPE_BINARY};

pub const PARAMS_VERSION: u32 = 1;
pub const MAX_MODES: usize = 16;
const HARDWARE_ID: &str = "Panelin5KIdd";
const PARAMS_KEY: GUID = GUID {
    data1: 0xa1f3e3c2,
    data2: 0x5b1d,
    data3: 0x4c3e,
    data4: [0x9a, 0x55, 0x50, 0x41, 0x4e, 0x45, 0x4c, 0x31],
};
const PARAMS_PID: u32 = 2;
const SW_ENUMERATOR: &str = "Panelin5K";
const CAP_REMOVABLE: u32 = 0x1;
const CAP_SILENT_INSTALL: u32 = 0x2;
const CAP_NO_DISPLAY_IN_UI: u32 = 0x4;

/// What the receiver's panel looks like. `ppi` makes Windows recommend the right scaling.
#[derive(Clone, Debug)]
pub struct DisplaySpec {
    pub width: u32,
    pub height: u32,
    pub hz: u32,
    pub ppi: u32,
    /// Extra modes for a resolution picker; the preferred mode is always offered first.
    pub extra_modes: Vec<(u32, u32, u32)>,
}

impl DisplaySpec {
    /// Packs the blob exactly like `P5kIddParams` (packed, little endian, 6 + 3*16 u32).
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut v = Vec::with_capacity(4 * (6 + 3 * MAX_MODES));
        let n = self.extra_modes.len().min(MAX_MODES) as u32;
        for x in [PARAMS_VERSION, self.width, self.height, self.hz, self.ppi, n] {
            v.extend_from_slice(&x.to_le_bytes());
        }
        for i in 0..MAX_MODES {
            let (w, h, hz) = self.extra_modes.get(i).copied().unwrap_or((0, 0, 0));
            for x in [w, h, hz] {
                v.extend_from_slice(&x.to_le_bytes());
            }
        }
        v
    }
}

struct Created {
    done: Mutex<Option<i32>>, // HRESULT once the callback ran
    cv: Condvar,
}

unsafe extern "system" fn on_created(_dev: HSWDEVICE, result: i32, ctx: *const c_void, _id: *const u16) {
    let c = &*(ctx as *const Created);
    *c.done.lock().unwrap() = Some(result);
    c.cv.notify_all();
}

pub struct VirtualDisplay {
    handle: HSWDEVICE,
    // Keeps the callback context alive until the device is closed.
    _created: Arc<Created>,
}

// The handle is an opaque token used only to close the device.
unsafe impl Send for VirtualDisplay {}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

impl VirtualDisplay {
    /// Creates the device and waits until Windows has installed the driver on it.
    pub fn create(spec: &DisplaySpec, instance: &str, timeout: Duration) -> Result<Self, String> {
        let blob = spec.to_bytes();
        let hw: Vec<u16> = HARDWARE_ID.encode_utf16().chain([0, 0]).collect(); // multi-sz
        let inst = wide(instance);
        let desc = wide("Panelin5K Virtual Display");
        let enumerator = wide(SW_ENUMERATOR);
        let info = SW_DEVICE_CREATE_INFO {
            cbSize: std::mem::size_of::<SW_DEVICE_CREATE_INFO>() as u32,
            pszInstanceId: inst.as_ptr(),
            pszzHardwareIds: hw.as_ptr(),
            pszzCompatibleIds: null(),
            pContainerId: null(),
            CapabilityFlags: CAP_REMOVABLE | CAP_SILENT_INSTALL | CAP_NO_DISPLAY_IN_UI,
            pszDeviceDescription: desc.as_ptr(),
            pszDeviceLocation: null(),
            pSecurityDescriptor: null(),
        };
        let prop = DEVPROPERTY {
            CompKey: DEVPROPCOMPKEY {
                Key: windows_sys::Win32::Devices::Properties::DEVPROPKEY { fmtid: PARAMS_KEY, pid: PARAMS_PID },
                Store: DEVPROP_STORE_SYSTEM,
                LocaleName: null(),
            },
            Type: DEVPROP_TYPE_BINARY,
            BufferSize: blob.len() as u32,
            Buffer: blob.as_ptr() as *mut c_void,
        };
        let created = Arc::new(Created { done: Mutex::new(None), cv: Condvar::new() });
        let mut handle: HSWDEVICE = 0 as HSWDEVICE;
        let hr = unsafe {
            SwDeviceCreate(
                enumerator.as_ptr(),
                wide("HTREE\\ROOT\\0").as_ptr(),
                &info,
                1,
                &prop,
                Some(on_created),
                Arc::as_ptr(&created) as *const c_void,
                &mut handle,
            )
        };
        if hr < 0 {
            return Err(format!("SwDeviceCreate failed: HRESULT {hr:#010x}"));
        }
        let me = VirtualDisplay { handle, _created: created.clone() };
        let guard = created.done.lock().unwrap();
        let (guard, _) = created.cv.wait_timeout_while(guard, timeout, |d| d.is_none()).unwrap();
        match *guard {
            Some(r) if r >= 0 => Ok(me),
            Some(r) => Err(format!("the device could not be started: HRESULT {r:#010x} (is the driver installed?)")),
            None => Err("timed out waiting for the virtual display device (is the driver installed?)".into()),
        }
    }
}

impl Drop for VirtualDisplay {
    fn drop(&mut self) {
        unsafe { SwDeviceClose(self.handle) };
    }
}

/// A virtual display held for one session: made by the display service (preferred) or in this process (needs elevation).
/// Dropping it removes the display; for the service that is the pipe closing, so it also happens when the app dies.
pub enum DisplayLease {
    Local(Device),
    Service(crate::vdproto::ServiceClient),
}

impl DisplayLease {
    pub fn via_service(&self) -> bool { matches!(self, DisplayLease::Service(_)) }
}

impl Drop for DisplayLease {
    fn drop(&mut self) {
        // Ask the service to remove the display and wait for the answer, so the monitor is gone when the session has ended.
        if let DisplayLease::Service(c) = self { let _ = c.remove(); }
    }
}

/// The display of either backend. Dropping it removes the monitor.
pub enum Device {
    Own(VirtualDisplay),
    Vdd(crate::vdd::VddDisplay),
}

/// Makes the display with the backend that fits this PC: our driver when its package is installed, else the Virtual
/// Display Driver that the setup installed (also when our driver does not start). `HKLM\SOFTWARE\Panelin5K`, value
/// `DisplayBackend` = `own` or `vdd`, forces one (for testing).
pub fn create_display(spec: &DisplaySpec, instance: &str, timeout: Duration) -> Result<Device, String> {
    let forced = crate::vdd::reg_string(crate::vdd::OUR_KEY, "DisplayBackend");
    let vdd = crate::vdd::owned_instance().is_some();
    let own = crate::checks::own_driver_installed();
    let use_vdd = match forced.as_deref() { Some("vdd") => true, Some("own") => false, _ => vdd && !own };
    if use_vdd {
        return crate::vdd::VddDisplay::create(spec).map(Device::Vdd);
    }
    match VirtualDisplay::create(spec, instance, timeout) {
        Ok(d) => Ok(Device::Own(d)),
        // the device exists already: that is no reason to add a second monitor with the other driver
        Err(e) if vdd && forced.is_none() && !e.contains("0x800700b7") && !e.contains("0x80070005") => {
            crate::applog::warn(&format!("our display driver failed ({e}); using the Virtual Display Driver"));
            crate::vdd::VddDisplay::create(spec).map(Device::Vdd)
        }
        Err(e) => Err(e),
    }
}

pub const NO_SERVICE_MSG: &str = "The Panelin5K display service is not running, and creating the virtual display needs administrator rights. \
Install the service (run `Panelin5KService.exe install` from an administrator shell, or use the installer), or start Panelin5K as administrator.";

/// Makes the virtual display: through the display service when it runs, else in this process (which needs elevation).
pub fn acquire(spec: &DisplaySpec, instance: &str, timeout: Duration) -> Result<DisplayLease, String> {
    use crate::vdproto::{ServiceClient, Unreachable};
    match ServiceClient::connect() {
        Ok(mut c) => {
            if !c.server_is_a_service() { return Err("the Panelin5K display service pipe is not served by a Windows service; refusing to use it".into()); }
            let r = c.create(spec, instance, timeout + Duration::from_secs(10))?;
            if r.ok { Ok(DisplayLease::Service(c)) } else {
                let m = r.error.unwrap_or_else(|| "the display service refused".into());
                Err(match r.code.as_deref() {
                    Some("busy") => format!("A Panelin5K virtual display already exists ({m})."),
                    _ => format!("The display service could not create the virtual display: {m}"),
                })
            }
        }
        Err(Unreachable::Refused(m)) => Err(format!("Cannot use the Panelin5K display service: {m}")),
        Err(Unreachable::NotRunning) => create_display(spec, instance, timeout).map(DisplayLease::Local).map_err(|e| {
            if e.contains("0x80070005") { NO_SERVICE_MSG.to_string() }
            else if e.contains("0x800700b7") { "A Panelin5K virtual display already exists (another Panelin5K is running, or a previous one has not gone away yet).".to_string() }
            else { e }
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_layout_matches_the_driver() {
        let s = DisplaySpec { width: 5120, height: 2880, hz: 60, ppi: 218, extra_modes: vec![(2560, 1440, 60)] };
        let b = s.to_bytes();
        assert_eq!(b.len(), 4 * (6 + 3 * MAX_MODES)); // sizeof(P5kIddParams)
        let w = |i: usize| u32::from_le_bytes(b[4 * i..4 * i + 4].try_into().unwrap());
        assert_eq!((w(0), w(1), w(2), w(3), w(4), w(5)), (1, 5120, 2880, 60, 218, 1));
        assert_eq!((w(6), w(7), w(8)), (2560, 1440, 60));
        assert_eq!((w(9), w(10), w(11)), (0, 0, 0));
    }
}
