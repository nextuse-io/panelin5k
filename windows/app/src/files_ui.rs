// SPDX-License-Identifier: GPL-3.0-only
//! The app's side of file exchange: the folder picker (IFileOpenDialog, folders only), "Open folder", and the glue that turns
//! the engine's `files` events into notifications.
use crate::notify::Notifier;
use crate::win;
use panelin5k_windows::applog;
use panelin5k_windows::engine::Engine;
use serde_json::{json, Value};
use std::sync::Arc;

/// Opens the drop folder in Explorer (created first when it does not exist yet).
pub fn open_folder(engine: &Engine) {
    let r = engine.command_str("files folder");
    match r["root"].as_str() {
        Some(root) => {
            let _ = std::fs::create_dir_all(root);
            win::open_url(root);
        }
        None => applog::warn(&format!("files: no drop folder to open ({r})")),
    }
}

/// Shows the folder picker on its own thread (the event loop must not block) and applies the choice with `files folder PATH`.
/// A refused folder or a failure goes back to the page as an `error` event.
pub fn pick_folder(engine: Arc<Engine>, owner: isize, report: impl Fn(Value) + Send + 'static) {
    let _ = std::thread::Builder::new().name("folder-picker".into()).spawn(move || {
        match pick(owner) {
            Ok(Some(path)) => {
                let r = engine.command_str(&format!("files folder {path}"));
                applog::info(&format!("files: folder picked {path} -> {}", r.to_string().chars().take(200).collect::<String>()));
                if r["ok"] == false { report(json!({ "event": "error", "code": "files", "message": r["error"] })); }
            }
            Ok(None) => {}
            Err(e) => { applog::error(&format!("files: folder picker: {e}")); report(json!({ "event": "error", "code": "files", "message": format!("The folder dialog could not open: {e}") })); }
        }
    });
}

fn pick(owner: isize) -> Result<Option<String>, String> {
    use windows::core::w;
    use windows::Win32::Foundation::{ERROR_CANCELLED, HWND};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::{FileOpenDialog, IFileOpenDialog, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, SIGDN_FILESYSPATH};
    let e = |x: windows::core::Error| x.to_string();
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let r = (|| {
            let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).map_err(e)?;
            let opts = dlg.GetOptions().map_err(e)?;
            dlg.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).map_err(e)?;
            dlg.SetTitle(w!("Choose the Panelin5K drop folder")).map_err(e)?;
            match dlg.Show(Some(HWND(owner as *mut _))) {
                Ok(()) => {}
                Err(x) if x.code() == ERROR_CANCELLED.to_hresult() => return Ok(None),
                Err(x) => return Err(e(x)),
            }
            let item = dlg.GetResult().map_err(e)?;
            let name = item.GetDisplayName(SIGDN_FILESYSPATH).map_err(e)?;
            let s = name.to_string().map_err(|x| x.to_string());
            CoTaskMemFree(Some(name.0 as *const _));
            s.map(Some)
        })();
        if init.is_ok() { CoUninitialize(); }
        r
    }
}

/// An engine event: a file arrived, so tell the user.
pub fn on_engine_event(notifier: &Notifier, v: &Value) {
    if v["event"] == "files" && v["kind"] == "received" {
        notifier.arrived(v["peer"].as_str().unwrap_or(""), v["name"].as_str().unwrap_or("a file"));
    }
}
