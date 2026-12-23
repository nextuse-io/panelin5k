// SPDX-License-Identifier: GPL-3.0-only
//! The Settings window: a normal Windows 11 window (title bar, Mica, light and dark) with its own page
//! (`ui/settings.html`), created the first time it is needed. It holds the settings, the setup guide with its checks, and
//! About. Engine events are pushed to it like to the flyout; its buttons send engine commands or ask the app for
//! something (open a folder, a Settings page, the log folder) through the same message shapes as the flyout.
use crate::app::UserEvent;
use crate::{files_ui, setup, win};
use panelin5k_windows::applog;
use panelin5k_windows::engine::Engine;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tao::dpi::{LogicalSize, PhysicalPosition};
use tao::event_loop::{EventLoopProxy, EventLoopWindowTarget};
use tao::platform::windows::WindowExtWindows;
use tao::window::{Theme, Window, WindowBuilder, WindowId};
use wry::{WebContext, WebView, WebViewBuilder};

/// Which page the window shows when it opens.
#[derive(Clone, Debug, PartialEq)]
pub struct View { pub name: String, pub page: u32 }

impl View {
    /// `general`, `about`, `notices` or `guide [page]` (the words of the `open-settings` pipe command).
    pub fn parse(words: &[&str]) -> View {
        let name = match words.first().copied() { Some(n @ ("general" | "about" | "notices" | "guide")) => n, _ => "general" };
        View { name: name.into(), page: words.get(1).and_then(|p| p.parse().ok()).unwrap_or(0) }
    }
}

pub struct SettingsWindow {
    window: Window,
    webview: WebView,
    _ctx: WebContext,
    mica: bool,
    ready: bool,
    visible: bool,
    pending: Option<View>,
    checking: Arc<AtomicBool>,
}

fn theme_word(dark: bool) -> &'static str { if dark { "dark" } else { "light" } }

impl SettingsWindow {
    pub fn create(target: &EventLoopWindowTarget<UserEvent>, proxy: &EventLoopProxy<UserEvent>) -> Result<SettingsWindow, Box<dyn std::error::Error>> {
        let window = WindowBuilder::new()
            .with_title("Panelin5K Settings")
            .with_inner_size(LogicalSize::new(640.0, 760.0))
            .with_min_inner_size(LogicalSize::new(520.0, 480.0))
            .with_maximizable(false)
            .with_transparent(true)
            .with_visible(false)
            .build(target)?;
        let dark = win::apps_dark().unwrap_or(window.theme() == Theme::Dark);
        let mica = win::apply_backdrop(window.hwnd(), dark);
        let backdrop = if mica { "mica" } else { "solid" };
        let init = format!("window.__P5K_BOOT = {{ backdrop: '{backdrop}', theme: '{0}' }}; document.documentElement.dataset.backdrop = '{backdrop}'; document.documentElement.dataset.theme = '{0}';", theme_word(dark));
        let mut ctx = WebContext::new(Some(panelin5k_windows::link::Store::default_dir().join("WebView2")));
        let p = proxy.clone();
        let webview = WebViewBuilder::new_with_web_context(&mut ctx)
            .with_transparent(true)
            .with_background_color((0, 0, 0, 0))
            .with_initialization_script(&init)
            .with_custom_protocol("p5k".into(), |_id, req| {
                let path = req.uri().path().to_string();
                match crate::ui::asset(&path) {
                    Some((mime, body)) => wry::http::Response::builder().header("Content-Type", mime).header("Cache-Control", "no-store").body(std::borrow::Cow::Owned(body)).unwrap(),
                    None => wry::http::Response::builder().status(404).body(std::borrow::Cow::Borrowed(&b"not found"[..])).unwrap(),
                }
            })
            .with_ipc_handler(move |req| { let _ = p.send_event(UserEvent::SettingsUi(req.body().clone())); })
            .with_url("http://p5k.localhost/settings.html")
            .build(&window)?;
        applog::info(&format!("app: settings window created, backdrop {backdrop}"));
        Ok(SettingsWindow { window, webview, _ctx: ctx, mica, ready: false, visible: false, pending: None, checking: Arc::new(AtomicBool::new(false)) })
    }

    pub fn id(&self) -> WindowId { self.window.id() }
    pub fn visible(&self) -> bool { self.visible }
    pub fn hwnd(&self) -> isize { self.window.hwnd() }

    pub fn push(&self, v: &Value) {
        if self.ready { let _ = self.webview.evaluate_script(&format!("window.P5K&&P5K.onEvent({v})")); }
    }

    pub fn set_theme(&self, dark: bool) {
        win::set_dark(self.window.hwnd(), dark);
        let _ = self.webview.evaluate_script(&format!("document.documentElement.dataset.theme='{}'", theme_word(dark)));
    }

    fn view_event(v: &View) -> Value { json!({ "event": "view", "view": v.name, "page": v.page }) }

    pub fn show(&mut self, view: View) {
        if !self.visible {
            let (wl, wt, wr, wb) = win::work_area();
            let size = self.window.outer_size();
            let (w, h) = (size.width as i32, size.height as i32);
            self.window.set_outer_position(PhysicalPosition::new(wl + ((wr - wl - w) / 2).max(0), wt + ((wb - wt - h) / 2).max(0)));
        }
        self.window.set_title(if view.name == "guide" { "Set Up Panelin5K" } else { "Panelin5K Settings" });
        // the system theme may have changed while the window was hidden
        if let Some(d) = win::apps_dark() { self.set_theme(d); }
        self.window.set_visible(true);
        self.window.set_minimized(false);
        // the app is usually not in front when this opens: raise the window above the others once (no permanent topmost)
        self.window.set_always_on_top(true);
        self.window.set_always_on_top(false);
        self.window.set_focus();
        self.visible = true;
        applog::info(&format!("app: settings window shown ({})", view.name));
        if self.ready { self.push(&Self::view_event(&view)); } else { self.pending = Some(view); }
    }

    pub fn hide(&mut self) {
        if self.visible { self.window.set_visible(false); self.visible = false; applog::info("app: settings window hidden"); }
    }

    /// Reads the PC off the UI thread and sends the result back as an event.
    fn refresh_checks(&self, engine: &Arc<Engine>, proxy: &EventLoopProxy<UserEvent>) {
        if self.checking.swap(true, Ordering::SeqCst) { return; }
        let (engine, proxy, flag) = (engine.clone(), proxy.clone(), self.checking.clone());
        let _ = std::thread::Builder::new().name("checks".into()).spawn(move || {
            let ev = setup::checks_event(&engine);
            flag.store(false, Ordering::SeqCst);
            let _ = proxy.send_event(UserEvent::SettingsPush(ev));
        });
    }

    /// A message from the page.
    pub fn on_message(&mut self, text: &str, engine: &Arc<Engine>, proxy: &EventLoopProxy<UserEvent>) {
        let Ok(m) = serde_json::from_str::<Value>(text) else { return };
        if let Some(cmd) = m["cmd"].as_str() {
            let reply = engine.command_str(text);
            applog::info(&format!("app: settings command {cmd} -> {}", reply.to_string().chars().take(160).collect::<String>()));
            if reply["ok"] == false { self.push(&json!({ "event": "reply", "cmd": cmd, "reply": reply })); }
            return;
        }
        match m["ui"].as_str() {
            Some("ready") => {
                self.ready = true;
                for ev in engine.snapshot() { if ev["event"] != "stats" { self.push(&ev); } }
                self.push(&crate::app::app_info(self.mica, if win::apps_dark().unwrap_or(true) { Theme::Dark } else { Theme::Light }));
                if let Some(v) = self.pending.take() { self.push(&Self::view_event(&v)); }
                self.refresh_checks(engine, proxy);
            }
            Some("checks") => self.refresh_checks(engine, proxy),
            Some("hide") => self.hide(),
            Some("guide_done") => { setup::mark_guide_finished(); self.hide(); }
            Some("login") | Some("update_check") => { let _ = proxy.send_event(UserEvent::Ui(text.to_string())); }
            Some("pick_folder") => { let p = proxy.clone(); files_ui::pick_folder(engine.clone(), self.hwnd(), move |v| { let _ = p.send_event(UserEvent::Engine(v)); }); }
            Some("open_folder") => files_ui::open_folder(engine),
            Some("open") => match m["what"].as_str() {
                Some("display_settings") => win::open_url("ms-settings:display"),
                Some("logs") => win::open_url(&applog::default_dir().display().to_string()),
                Some("source") => win::open_url(setup::SOURCE_URL),
                Some("update") => { if let Some(u) = crate::update::page_url() { win::open_url(&u); } }
                Some("support") => { if crate::app::edition().asks_for_donation { win::open_url(&crate::app::edition().support_url); } }
                // only Windows' own Settings pages may be opened by name from the page
                Some("url") => if let Some(u) = m["url"].as_str().filter(|u| u.starts_with("ms-settings:")) { win::open_url(u); },
                _ => {}
            },
            _ => {}
        }
    }
}
