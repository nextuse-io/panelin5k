// SPDX-License-Identifier: GPL-3.0-only
//! Sleep and wake: `RegisterSuspendResumeNotification` with a callback (no window needed). The callback gets the same
//! `PBT_APM*` values a window gets in `WM_POWERBROADCAST`.
use std::ffi::c_void;
use windows_sys::Win32::System::Power::{
    RegisterSuspendResumeNotification, UnregisterSuspendResumeNotification, DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS,
};

const DEVICE_NOTIFY_CALLBACK: u32 = 2;
const PBT_APMSUSPEND: u32 = 0x4;
const PBT_APMRESUMESUSPEND: u32 = 0x7;
const PBT_APMRESUMEAUTOMATIC: u32 = 0x12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerEvent { Suspend, Resume }

/// Maps a `PBT_APM*` value to what the engine cares about.
pub fn classify(kind: u32) -> Option<PowerEvent> {
    match kind {
        PBT_APMSUSPEND => Some(PowerEvent::Suspend),
        PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND => Some(PowerEvent::Resume),
        _ => None,
    }
}

type Callback = Box<dyn Fn(PowerEvent) + Send + Sync>;

unsafe extern "system" fn on_power(ctx: *const c_void, kind: u32, _setting: *const c_void) -> u32 {
    let f = &*(ctx as *const Callback);
    if let Some(e) = classify(kind) { f(e); }
    0
}

/// Keeps the registration alive; dropping it unregisters.
pub struct Watch { handle: isize, _cb: Box<Callback>, _params: Box<DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS> }
unsafe impl Send for Watch {}

impl Drop for Watch {
    fn drop(&mut self) { unsafe { UnregisterSuspendResumeNotification(self.handle) }; }
}

/// Calls `f` on every suspend and resume of this PC (on a system thread: keep it short).
pub fn watch(f: impl Fn(PowerEvent) + Send + Sync + 'static) -> Result<Watch, String> {
    let cb: Box<Callback> = Box::new(Box::new(f));
    let mut params = Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS { Callback: Some(on_power), Context: &*cb as *const Callback as *mut c_void });
    let h = unsafe { RegisterSuspendResumeNotification(&mut *params as *mut _ as _, DEVICE_NOTIFY_CALLBACK) };
    if h == 0 { return Err(format!("RegisterSuspendResumeNotification failed: {}", std::io::Error::last_os_error())); }
    Ok(Watch { handle: h, _cb: cb, _params: params })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn power_messages_map_to_suspend_and_resume() {
        assert_eq!(classify(4), Some(PowerEvent::Suspend));
        assert_eq!(classify(18), Some(PowerEvent::Resume));
        assert_eq!(classify(7), Some(PowerEvent::Resume));
        assert_eq!(classify(10), None); // PBT_APMPOWERSTATUSCHANGE
    }
    #[test]
    fn registering_works() { let w = watch(|_| {}).unwrap(); drop(w); }
}
