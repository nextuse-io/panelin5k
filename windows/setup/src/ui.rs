// SPDX-License-Identifier: GPL-3.0-only
//! The setup window: one small Windows 11 style window (tao + WebView2, like the app) with a welcome page (licence,
//! start-at-sign-in tick box, Install), a progress page and a final page. The work runs on a thread of its own; the
//! page only sends choices and shows events.
use crate::log::Log;
use crate::plan::Options;
use crate::{Core, Mode};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::WindowBuilder;
use wry::{WebContext, WebViewBuilder};

const HTML: &str = include_str!("../ui/setup.html");

pub fn message_box(title: &str, text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
    unsafe { MessageBoxW(std::ptr::null_mut(), crate::sys::wide(text).as_ptr(), crate::sys::wide(title).as_ptr(), MB_OK | MB_ICONERROR) };
}

fn mode_word(m: &Mode) -> (&'static str, String) {
    match m {
        Mode::Install => ("install", String::new()),
        Mode::Upgrade { from } => ("upgrade", from.clone()),
        Mode::Reinstall => ("reinstall", String::new()),
        Mode::Uninstall { version } => ("uninstall", version.clone()),
        Mode::NotInstalled => ("notinstalled", String::new()),
        Mode::Newer { installed } => ("newer", installed.clone()),
        Mode::NoPayload => ("nopayload", String::new()),
        Mode::Cleanup => ("cleanup", String::new()),
    }
}

fn autostart_now() -> bool {
    use crate::{steps, sys};
    sys::reg_open(sys::hkcu(), steps::RUN_KEY, false).is_some_and(|k| sys::reg_get_sz(&k, steps::RUN_VALUE).is_some())
}

/// Shows the window and runs until it is closed; returns the exit code.
pub fn run(core: Arc<Core>, mode: Mode, autostart: Option<bool>, _opts: Options) -> i32 {
    let event_loop = EventLoopBuilder::<String>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let title = format!("{} Setup", core.product);
    let window = match WindowBuilder::new().with_title(&title).with_inner_size(LogicalSize::new(560.0, 640.0)).with_resizable(false).with_maximizable(false).build(&event_loop) {
        Ok(w) => w,
        Err(e) => { message_box(&title, &format!("Cannot open the window: {e}")); return 1; }
    };
    let data = std::env::temp_dir().join(format!("{}-Setup-{}", core.product, std::process::id())).join("WebView2");
    crate::DEFERRED_TREES.lock().unwrap().push(data.parent().unwrap().to_path_buf());
    let mut ctx = WebContext::new(Some(data));
    let busy = Arc::new(AtomicBool::new(false));
    let exit_code = Arc::new(std::sync::atomic::AtomicI32::new(0));
    let (c2, p2, b2, e2, m2) = (core.clone(), proxy.clone(), busy.clone(), exit_code.clone(), mode.clone());
    let webview = WebViewBuilder::new_with_web_context(&mut ctx)
        .with_html(HTML)
        .with_ipc_handler(move |req| {
            let m: Value = serde_json::from_str(req.body()).unwrap_or(Value::Null);
            match m["cmd"].as_str() {
                Some("ready") => {
                    let (word, from) = mode_word(&m2);
                    let init = json!({ "t": "init", "mode": word, "from": from, "product": c2.product, "edition": c2.edition, "version": c2.version, "licence": c2.licence,
                        "require_accept": c2.require_accept, "autostart": autostart.unwrap_or_else(|| if matches!(m2, Mode::Install) { true } else { autostart_now() }),
                        "install_dir": c2.install_dir().display().to_string(), "kept": c2.kept });
                    let _ = p2.send_event(init.to_string());
                }
                Some("scan") => {
                    let (core, proxy, keep) = (c2.clone(), p2.clone(), m["keep"].as_bool() == Some(true));
                    // it asks pnputil, which takes a moment: not on the window's thread
                    std::thread::spawn(move || {
                        let v = json!({ "t": "found", "keep": keep, "items": core.leftovers(keep), "kept": core.cleanup_keeps(keep) });
                        let _ = proxy.send_event(v.to_string());
                    });
                }
                Some("go") => {
                    if b2.swap(true, Ordering::SeqCst) { return; }
                    let (core, proxy, mode, busy, code) = (c2.clone(), p2.clone(), m2.clone(), b2.clone(), e2.clone());
                    let autostart = m["autostart"].as_bool();
                    let purge = m["purge"].as_bool().unwrap_or(false);
                    let (cleanup, clean_first, keep) = (m["cleanup"].as_bool() == Some(true), m["clean"].as_bool() == Some(true), m["keep"].as_bool() == Some(true));
                    std::thread::spawn(move || {
                        let open = |path: std::path::PathBuf| {
                            let log = Arc::new(Log::open(&path));
                            let p = proxy.clone();
                            log.listen(move |l| { let _ = p.send_event(json!({ "t": "log", "line": l }).to_string()); });
                            log
                        };
                        let p = proxy.clone();
                        let mut emit = move |v: Value| { let _ = p.send_event(v.to_string()); };
                        let opts = Options { autostart, purge_user_data: purge , silent: false };
                        let report = if cleanup {
                            core.cleanup(keep, open(core.cleanup_log()), &mut emit)
                        } else if matches!(mode, Mode::Uninstall { .. }) {
                            core.uninstall(opts, open(core.log_path()), &mut emit)
                        } else {
                            // leftovers of earlier versions first, keeping the settings; the install log is opened only
                            // afterwards, because the removal deletes its folder
                            let before = clean_first.then(|| core.cleanup(true, open(core.cleanup_log()), &mut emit));
                            let mut r = core.install(opts, open(core.log_path()), &mut emit);
                            if let Some(c) = before { r.warnings.splice(0..0, c.warnings); }
                            r
                        };
                        code.store(if report.ok { 0 } else { 1 }, Ordering::SeqCst);
                        let _ = proxy.send_event(report.to_json().to_string());
                        busy.store(false, Ordering::SeqCst);
                    });
                }
                Some("open") => {
                    // through the shell, so the app starts with the user's normal rights, not this elevated token
                    let exe = c2.install_dir().join(crate::steps::APP_EXE);
                    let _ = std::process::Command::new("explorer.exe").arg(exe).spawn();
                }
                Some("close") => { if !b2.load(Ordering::SeqCst) { let _ = p2.send_event("QUIT".into()); } }
                _ => {}
            }
        })
        .build(&window);
    let webview = match webview {
        Ok(w) => w,
        Err(e) => { message_box(&title, &format!("The window cannot be shown (WebView2 is missing or broken): {e}. Use /S for a silent install.")); return 1; }
    };
    event_loop.run(move |event, _, flow| {
        let _ = (&window, &ctx);
        *flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(text) => {
                if text == "QUIT" { crate::spawn_cleanup(); std::process::exit(exit_code.load(Ordering::SeqCst)); }
                let _ = webview.evaluate_script(&format!("window.S&&S.on({text})"));
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                if !busy.load(Ordering::SeqCst) { crate::spawn_cleanup(); std::process::exit(exit_code.load(Ordering::SeqCst)); }
            }
            _ => {}
        }
    })
}

#[cfg(test)]
mod page_tests {
    /// The program delivers its messages as `window.S&&S.on(..)`: the page must put `S` on `window` (a top-level `const`
    /// is not there, and the window stayed empty).
    #[test]
    fn the_page_receives_messages() {
        assert!(super::HTML.contains("window.S = "));
    }
}
