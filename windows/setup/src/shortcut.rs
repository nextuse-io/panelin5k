// SPDX-License-Identifier: GPL-3.0-only
//! The Start-menu shortcut. Windows shows toasts only for an app that has a shortcut with an AppUserModelID, so the
//! shortcut carries `System.AppUserModel.ID` (IShellLink plus IPropertyStore), the same id the app sets on itself.
use std::path::Path;

/// `System.AppUserModel.ID`: {9F4C2855-9F79-4B39-A8D0-E1D42DE1D5F3}, 5.
const PKEY_APP_USER_MODEL_ID: windows::Win32::Foundation::PROPERTYKEY =
    windows::Win32::Foundation::PROPERTYKEY { fmtid: windows::core::GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3), pid: 5 };

pub fn create(lnk: &Path, target: &Path, work_dir: &Path, description: &str, aumid: &str) -> Result<(), String> {
    use windows::core::{Interface, HSTRING};
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    if let Some(d) = lnk.parent() { std::fs::create_dir_all(d).map_err(|e| format!("cannot create {}: {e}", d.display()))?; }
    let e = |what: &str| { let what = what.to_string(); move |x: windows::core::Error| format!("shortcut, {what}: {x}") };
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        struct Guard(bool);
        impl Drop for Guard { fn drop(&mut self) { if self.0 { unsafe { CoUninitialize() } } } }
        let _guard = Guard(init.is_ok());
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(e("create"))?;
        link.SetPath(&HSTRING::from(target.as_os_str())).map_err(e("path"))?;
        link.SetWorkingDirectory(&HSTRING::from(work_dir.as_os_str())).map_err(e("working folder"))?;
        link.SetDescription(&HSTRING::from(description)).map_err(e("description"))?;
        link.SetIconLocation(&HSTRING::from(target.as_os_str()), 0).map_err(e("icon"))?;
        let store: IPropertyStore = link.cast().map_err(e("property store"))?;
        let v = PROPVARIANT::from(aumid);
        store.SetValue(&PKEY_APP_USER_MODEL_ID, &v).map_err(e("AppUserModelID"))?;
        store.Commit().map_err(e("commit"))?;
        let file: IPersistFile = link.cast().map_err(e("persist"))?;
        file.Save(&HSTRING::from(lnk.as_os_str()), true).map_err(e("save"))?;
    }
    Ok(())
}
