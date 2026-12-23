// SPDX-License-Identifier: GPL-3.0-only
//! The tray icon, its menu and the flyout window; the glue between the engine's events and the WebView.
use crate::icons::{self, TrayState};
use crate::{ipc, win};
use panelin5k_windows::applog;
use panelin5k_windows::engine::Engine;
use serde_json::{json, Value};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tao::dpi::{LogicalSize, PhysicalPosition};
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::platform::windows::{WindowBuilderExtWindows, WindowExtWindows};
use tao::window::{Theme, WindowBuilder};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use wry::{WebContext, WebViewBuilder};

const WIDTH: f64 = 380.0;

/// What differs between editions of the app. The default is the open-source edition: it shows a support link.
#[derive(Clone, Debug)]
pub struct Edition {
    /// Whether the flyout's footer shows the support link.
    pub asks_for_donation: bool,
    /// Where the support link goes.
    pub support_url: String,
    /// What About says this build is.
    pub name: String,
    /// More third-party notices for About (an edition with extra components adds its own).
    pub extra_notices: Option<&'static str>,
    /// Where the daily update check asks (empty: no check).
    pub update_url: String,
}

impl Default for Edition {
    fn default() -> Self {
        Edition { asks_for_donation: true, support_url: "https://ko-fi.com/nextuse".into(), name: "Open source edition".into(), extra_notices: None, update_url: crate::update::DEFAULT_URL.into() }
    }
}

static EDITION: std::sync::OnceLock<Edition> = std::sync::OnceLock::new();

/// Fixes the edition for this process (the first call wins; [`crate::AppBuilder::run`] calls it).
pub fn set_edition(e: Edition) { let _ = EDITION.set(e); }

/// The edition of this process.
pub fn edition() -> &'static Edition { EDITION.get_or_init(Edition::default) }

pub enum UserEvent {
    Engine(Value),
    Tray(TrayIconEvent),
    Menu(MenuEvent),
    /// A message from the page (JSON text).
    Ui(String),
    /// From the pipe: open the flyout / quit / report the UI's state.
    Open,
    Quit,
    UiQuery(mpsc::Sender<String>),
    /// Development only (P5K_DEBUG=1): run a script in the page, e.g. to look at the pairing box.
    Eval(String),
    /// The companion window (an optional second window, see [`Companion`]): a message from its page, the answer of an
    /// extension command, a request to show it.
    CompanionUi(String),
    CompanionReply(Value),
    CompanionShow,
    /// The Settings window: a message from its page, an event to push to it, a request to open it.
    SettingsUi(String),
    SettingsPush(Value),
    OpenSettings(crate::settings_win::View),
}

/// An optional second window next to the flyout (an edition of the app can bring its own, see `AppBuilder::companion`). The app knows nothing
/// about its content: it forwards engine events and page messages and shows it when asked.
pub trait Companion {
    fn id(&self) -> tao::window::WindowId;
    fn visible(&self) -> bool;
    fn show(&mut self, engine: &Arc<Engine>);
    fn hide(&mut self);
    fn push(&self, v: &Value);
    fn set_theme(&self, t: Theme);
    fn on_message(&mut self, text: &str, engine: &Arc<Engine>, proxy: &EventLoopProxy<UserEvent>);
}

pub struct CompanionSpec {
    pub create: fn(&tao::event_loop::EventLoopWindowTarget<UserEvent>, &EventLoopProxy<UserEvent>) -> Result<Box<dyn Companion>, Box<dyn std::error::Error>>,
    /// Whether an engine event should bring the window up.
    pub wants_show: fn(&Value) -> bool,
    /// Whether the window opens at start.
    pub show_at_start: fn(&Arc<Engine>) -> bool,
}

fn tray_icon(state: TrayState) -> Icon { Icon::from_rgba(icons::rgba(state), icons::SIZE, icons::SIZE).expect("tray icon") }

fn theme_word(t: Theme) -> &'static str { if t == Theme::Dark { "dark" } else { "light" } }

/// Everything the app does with the engine's help. Runs on the main thread until Quit.
pub fn run(make_engine: impl FnOnce(tao::event_loop::EventLoopProxy<UserEvent>) -> Arc<Engine>, show_at_start: bool, companion_spec: Option<CompanionSpec>) -> Result<(), Box<dyn std::error::Error>> {
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let engine = make_engine(proxy.clone());
    // A file arrived: a Windows toast; when none can be shown, a notice in the flyout.
    let notifier = crate::notify::Notifier::start({
        let p = proxy.clone();
        move |m| { let _ = p.send_event(UserEvent::Engine(json!({ "event": "files", "kind": "notice", "message": m }))); }
    });

    // Pipe: scripts and the second instance.
    {
        let (engine, proxy) = (engine.clone(), proxy.clone());
        ipc::serve(move |line| pipe_request(&engine, &proxy, line))?;
    }
    { let p = proxy.clone(); TrayIconEvent::set_event_handler(Some(move |e| { let _ = p.send_event(UserEvent::Tray(e)); })); }
    { let p = proxy.clone(); MenuEvent::set_event_handler(Some(move |e| { let _ = p.send_event(UserEvent::Menu(e)); })); }

    // The flyout: borderless, hidden until asked for.
    let window = WindowBuilder::new()
        .with_title("Panelin5K")
        .with_decorations(false)
        .with_resizable(false)
        .with_transparent(true)
        .with_visible(false)
        .with_always_on_top(true)
        .with_skip_taskbar(true)
        .with_undecorated_shadow(true)
        .with_inner_size(LogicalSize::new(WIDTH, 460.0))
        .build(&event_loop)?;
    let hwnd = window.hwnd();
    let mica = win::apply_backdrop(hwnd, window.theme() == Theme::Dark);
    applog::info(&format!("app: flyout window created, backdrop {}", if mica { "mica" } else { "solid (Mica not available)" }));

    let data_dir = panelin5k_windows::link::Store::default_dir().join("WebView2");
    let mut ctx = WebContext::new(Some(data_dir));
    let init = format!("window.__P5K_BOOT = {{ backdrop: '{}', theme: '{}' }}; document.documentElement.dataset.backdrop = '{}'; document.documentElement.dataset.theme = '{}';",
        if mica { "mica" } else { "solid" }, theme_word(window.theme()), if mica { "mica" } else { "solid" }, theme_word(window.theme()));
    { let p = proxy.clone(); crate::update::start(edition().update_url.clone(), move |v| { let _ = p.send_event(UserEvent::Engine(v)); }); }
    let ipc_proxy = proxy.clone();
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
        .with_ipc_handler(move |req| { let _ = ipc_proxy.send_event(UserEvent::Ui(req.body().clone())); })
        .with_url("http://p5k.localhost/index.html")
        .build(&window)?;

    // Tray icon and its right-click menu.
    let m_open = MenuItem::new("Open", true, None);
    let m_toggle = MenuItem::new("Connect", true, None);
    let m_quit = MenuItem::new("Quit", true, None);
    let menu = Menu::new();
    menu.append_items(&[&m_open, &m_toggle, &PredefinedMenuItem::separator(), &m_quit])?;
    let (id_open, id_toggle, id_quit) = (m_open.id().clone(), m_toggle.id().clone(), m_quit.id().clone());
    let mut tray = Some(TrayIconBuilder::new().with_icon(tray_icon(TrayState::Idle)).with_tooltip("Panelin5K").with_menu(Box::new(menu)).with_menu_on_left_click(false).build()?);
    applog::info("app: tray icon created");

    let mut tray_state = TrayState::Idle;
    let mut engine_state = String::from("off");
    let mut ui_ready = false;
    let mut visible = false;
    let (mut shown_at, mut hidden_at) = (Instant::now(), Instant::now() - Duration::from_secs(10));
    let mut last_rect: Option<(PhysicalPosition<f64>, tao::dpi::PhysicalSize<u32>)> = None;
    let mut height_logical = 460.0f64;
    let mut open_pending = show_at_start;
    let mut had_focus = false;
    let mut last_shown = shown_at;
    let mut stats_seen = 0u32;

    let mut settings: Option<crate::settings_win::SettingsWindow> = None;
    // The setup guide opens by itself until it was finished once, and when something essential is missing.
    if std::env::var_os("P5K_NO_GUIDE").is_none() {
        let (engine, proxy) = (engine.clone(), proxy.clone());
        let _ = std::thread::Builder::new().name("first-check".into()).spawn(move || {
            let ev = crate::setup::checks_event(&engine);
            if !crate::setup::guide_finished() || ev["needs_attention"] == true {
                let _ = proxy.send_event(UserEvent::OpenSettings(crate::settings_win::View::parse(&["guide"])));
            }
        });
    }

    let mut companion: Option<Box<dyn Companion>> = None;
    if companion_spec.as_ref().is_some_and(|c| (c.show_at_start)(&engine)) { let _ = proxy.send_event(UserEvent::CompanionShow); }

    event_loop.run(move |event, target, control_flow| {
        *control_flow = if visible { ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(100)) } else { ControlFlow::Wait };
        let proxy: &EventLoopProxy<UserEvent> = &proxy;
        let _ = proxy;
        match event {
            Event::NewEvents(StartCause::ResumeTimeReached { .. }) | Event::MainEventsCleared => {
                if shown_at != last_shown { last_shown = shown_at; had_focus = false; }
                // Hide when something else got the foreground (the flyout lost focus), after a short grace period.
                if visible && shown_at.elapsed() > Duration::from_millis(400) {
                    match win::foreground_pid() {
                        Some(pid) if pid == win::own_pid() => had_focus = true,
                        // only a flyout that had the focus loses it (one opened without user input may never get it)
                        Some(_) if had_focus => hide(&window, &mut visible, &mut hidden_at),
                        _ => {}
                    }
                }
            }
            Event::WindowEvent { window_id, event: WindowEvent::CloseRequested, .. } if companion.as_ref().is_some_and(|l| l.id() == window_id) => {
                if let Some(l) = companion.as_mut() { l.hide(); }
            }
            Event::WindowEvent { window_id, event: WindowEvent::CloseRequested, .. } if settings.as_ref().is_some_and(|s| s.id() == window_id) => {
                if let Some(s) = settings.as_mut() { s.hide(); }
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => hide(&window, &mut visible, &mut hidden_at),
            Event::WindowEvent { event: WindowEvent::ThemeChanged(t), .. } => {
                win::set_dark(hwnd, t == Theme::Dark);
                if let Some(l) = &companion { l.set_theme(t); }
                if let Some(s) = &settings { s.set_theme(t == Theme::Dark); }
                let _ = webview.evaluate_script(&format!("document.documentElement.dataset.theme='{}'", theme_word(t)));
            }
            Event::UserEvent(UserEvent::Engine(v)) => {
                match v["event"].as_str() {
                    Some("quit") => { quit(&engine, &mut tray, control_flow); return; }
                    Some("state") => {
                        let s = v["state"].as_str().unwrap_or("off").to_string();
                        let ts = TrayState::from_engine(&s);
                        if ts != tray_state {
                            tray_state = ts;
                            if let Some(t) = &tray { let _ = t.set_icon(Some(tray_icon(ts))); }
                        }
                        if s != engine_state {
                            applog::info(&format!("app: tray state {} ({})", s, v["detail"].as_str().unwrap_or("")));
                            engine_state = s.clone();
                        }
                        let name = v["receiver"]["name"].as_str().unwrap_or("");
                        let tip = match s.as_str() {
                            "connected" => format!("Panelin5K: connected to {name}"), "connecting" => format!("Panelin5K: connecting to {name}"),
                            "pairing" => "Panelin5K: waiting for the pairing code".into(), "searching" => "Panelin5K: looking for a receiver".into(),
                            "error" => format!("Panelin5K: {}", v["detail"].as_str().unwrap_or("needs attention")), _ => "Panelin5K".into(),
                        };
                        if let Some(t) = &tray { let _ = t.set_tooltip(Some(tip.chars().take(120).collect::<String>())); }
                        m_toggle.set_text(if matches!(s.as_str(), "connected" | "connecting" | "pairing") { "Disconnect" } else { "Connect" });
                    }
                    Some("pairing") if v["state"] == "waiting" && !visible => {
                        // A code is needed: bring the flyout up so the user can type it.
                        show(&window, &webview, last_rect, height_logical, &mut visible, &mut shown_at, &engine);
                    }
                    Some("files") => crate::files_ui::on_engine_event(&notifier, &v),
                    Some("stats") => {
                        stats_seen += 1;
                        if stats_seen % 10 == 1 {
                            applog::info(&format!("app: stats {:.0} fps, {:.2} Gbit/s, e2e p50 {} ms, encode {} ms, stalls {}", v["fps"].as_f64().unwrap_or(0.0), v["gbit_s"].as_f64().unwrap_or(0.0),
                                v["e2e_ms_p50"], v["encode_ms_p50"], v["stalls"]));
                        }
                    }
                    _ => {}
                }
                if ui_ready { push(&webview, &v); }
                if v["event"] != "stats" { if let Some(l) = &companion { l.push(&v); } if let Some(s) = &settings { s.push(&v); } }
                if companion_spec.as_ref().is_some_and(|c| (c.wants_show)(&v)) { let _ = proxy.send_event(UserEvent::CompanionShow); }
            }
            Event::UserEvent(UserEvent::Tray(e)) => match e {
                TrayIconEvent::Click { rect, button: MouseButton::Left, button_state: MouseButtonState::Up, .. } => {
                    last_rect = Some((PhysicalPosition::new(rect.position.x, rect.position.y), rect.size));
                    if visible { hide(&window, &mut visible, &mut hidden_at); }
                    else if hidden_at.elapsed() > Duration::from_millis(400) { show(&window, &webview, last_rect, height_logical, &mut visible, &mut shown_at, &engine); }
                }
                TrayIconEvent::Enter { rect, .. } | TrayIconEvent::Move { rect, .. } | TrayIconEvent::Click { rect, .. } => {
                    last_rect = Some((PhysicalPosition::new(rect.position.x, rect.position.y), rect.size));
                }
                _ => {}
            },
            Event::UserEvent(UserEvent::Menu(e)) => {
                if e.id == id_open { show(&window, &webview, last_rect, height_logical, &mut visible, &mut shown_at, &engine); }
                else if e.id == id_toggle {
                    let on = matches!(engine_state.as_str(), "connected" | "connecting" | "pairing");
                    let r = engine.command_str(if on { "disconnect" } else { "connect" });
                    applog::info(&format!("app: menu {} -> {r}", if on { "disconnect" } else { "connect" }));
                } else if e.id == id_quit { quit(&engine, &mut tray, control_flow); return; }
            }
            Event::UserEvent(UserEvent::CompanionShow) => {
                if companion.is_none() {
                    if let Some(spec) = &companion_spec {
                        match (spec.create)(target, &proxy) { Ok(l) => companion = Some(l), Err(e) => applog::error(&format!("app: second window: {e}")) }
                    }
                }
                if let Some(l) = companion.as_mut() { l.show(&engine); }
            }
            Event::UserEvent(UserEvent::OpenSettings(view)) => {
                if settings.is_none() {
                    match crate::settings_win::SettingsWindow::create(target, &proxy) { Ok(w) => settings = Some(w), Err(e) => applog::error(&format!("app: settings window: {e}")) }
                }
                if let Some(s) = settings.as_mut() { s.show(view); }
            }
            Event::UserEvent(UserEvent::SettingsUi(text)) => { if let Some(s) = settings.as_mut() { s.on_message(&text, &engine, &proxy); } }
            Event::UserEvent(UserEvent::SettingsPush(v)) => { if let Some(s) = &settings { s.push(&v); } }
            Event::UserEvent(UserEvent::CompanionUi(text)) => { if let Some(l) = companion.as_mut() { l.on_message(&text, &engine, &proxy); } }
            Event::UserEvent(UserEvent::CompanionReply(reply)) => {
                if let Some(l) = &companion { l.push(&reply); }
            }
            Event::UserEvent(UserEvent::Eval(js)) => { let _ = webview.evaluate_script(&js); }
            Event::UserEvent(UserEvent::Open) => show(&window, &webview, last_rect, height_logical, &mut visible, &mut shown_at, &engine),
            Event::UserEvent(UserEvent::Quit) => { quit(&engine, &mut tray, control_flow); return; }
            Event::UserEvent(UserEvent::UiQuery(tx)) => {
                let _ = tx.send(json!({ "ok": true, "flyout_visible": visible, "ui_ready": ui_ready, "tray": format!("{tray_state:?}"), "engine_state": engine_state,
                    "settings_visible": settings.as_ref().is_some_and(|s| s.visible()), "second_window_visible": companion.as_ref().is_some_and(|l| l.visible()), "height": height_logical, "backdrop": if mica { "mica" } else { "solid" }, "elevated": win::is_elevated() }).to_string());
            }
            Event::UserEvent(UserEvent::Ui(text)) => {
                let Ok(m) = serde_json::from_str::<Value>(&text) else { return };
                if let Some(cmd) = m["cmd"].as_str() {
                    if matches!(panelin5k_windows::engine::command::parse(&text), Ok(panelin5k_windows::engine::command::Command::Other { .. })) {
                        // extension commands may wait for the network: not on the UI thread; the answer goes back as a `reply` event
                        let (engine, proxy, line, name) = (engine.clone(), proxy.clone(), text.clone(), cmd.to_string());
                        let _ = std::thread::Builder::new().name("ext-cmd".into()).spawn(move || {
                            let reply = engine.command_str(&line);
                            let _ = proxy.send_event(UserEvent::CompanionReply(json!({ "event": "reply", "cmd": name, "reply": reply })));
                        });
                        return;
                    }
                    let reply = engine.command_str(&text);
                    applog::info(&format!("app: ui command {cmd} -> {}", reply.to_string().chars().take(160).collect::<String>()));
                    if reply["ok"] == false { push(&webview, &json!({ "event": "reply", "cmd": cmd, "reply": reply })); }
                    return;
                }
                match m["ui"].as_str() {
                    Some("ready") => {
                        ui_ready = true;
                        for ev in engine.snapshot() { push(&webview, &ev); }
                        push(&webview, &app_info(mica, window.theme()));
                        if open_pending { open_pending = false; show(&window, &webview, last_rect, height_logical, &mut visible, &mut shown_at, &engine); }
                    }
                    Some("resize") => {
                        // the flyout is as tall as its content, but never taller than the work area
                        let (_, wt, _, wb) = win::work_area();
                        let max_h = (((wb - wt) as f64 / window.scale_factor()) - 16.0).max(200.0);
                        let h = m["height"].as_f64().unwrap_or(460.0).clamp(120.0, max_h);
                        if (h - height_logical).abs() >= 1.0 {
                            height_logical = h;
                            let old = window.outer_size();
                            window.set_inner_size(LogicalSize::new(WIDTH, h));
                            if visible {
                                // keep the bottom edge where it was (the flyout sits above the taskbar)
                                let new = window.outer_size();
                                if let Ok(p) = window.outer_position() { window.set_outer_position(PhysicalPosition::new(p.x, p.y + old.height as i32 - new.height as i32)); }
                            }
                        }
                    }
                    Some("hide") => hide(&window, &mut visible, &mut hidden_at),
                    Some("pick_folder") => { let p = proxy.clone(); crate::files_ui::pick_folder(engine.clone(), hwnd, move |v| { let _ = p.send_event(UserEvent::Engine(v)); }); }
                    Some("open_folder") => crate::files_ui::open_folder(&engine),
                    Some("quit") => { quit(&engine, &mut tray, control_flow); return; }
                    Some("open") => match m["what"].as_str() {
                        Some("display_settings") => win::open_url("ms-settings:display"),
                        Some("update") => { if let Some(u) = crate::update::page_url() { win::open_url(&u); } }
                        Some("support") => { if edition().asks_for_donation { win::open_url(&edition().support_url); } }
                        Some("settings") => { let _ = proxy.send_event(UserEvent::OpenSettings(crate::settings_win::View::parse(&["general"]))); hide(&window, &mut visible, &mut hidden_at); }
                        Some("window") => { let _ = proxy.send_event(UserEvent::CompanionShow); }
                        Some(w) => { if let Some(u) = engine.extension_url(w) { win::open_url(&u); } }
                        None => {}
                    },
                    Some("update_check") => {
                        crate::update::set_enabled(m["on"].as_bool().unwrap_or(true));
                        let u = crate::update::json();
                        push(&webview, &u);
                        if let Some(s) = &settings { s.push(&u); }
                    }
                    Some("login") => {
                        let on = m["on"].as_bool().unwrap_or(false);
                        if let Err(e) = win::set_login(on) { applog::error(&format!("app: launch at login: {e}")); }
                        push(&webview, &app_info(mica, window.theme()));
                        if let Some(s) = &settings { s.push(&app_info(mica, window.theme())); }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    });
}

pub(crate) fn app_info(mica: bool, theme: Theme) -> Value {
    json!({ "event": "app", "version": crate::update::CURRENT, "launch_at_login": win::login_enabled(), "backdrop": if mica { "mica" } else { "solid" },
        "theme": theme_word(theme), "elevated": win::is_elevated(), "asks_for_donation": edition().asks_for_donation, "update": crate::update::json(), "about": crate::setup::about_json(),
        "debug": std::env::var_os("P5K_DEBUG").is_some_and(|v| !v.is_empty() && v != "0") })
}

fn push(webview: &wry::WebView, v: &Value) {
    let _ = webview.evaluate_script(&format!("window.P5K&&P5K.onEvent({v})"));
}

fn hide(window: &tao::window::Window, visible: &mut bool, hidden_at: &mut Instant) {
    if *visible { window.set_visible(false); *visible = false; *hidden_at = Instant::now(); applog::info("app: flyout hidden"); }
}

fn show(window: &tao::window::Window, webview: &wry::WebView, rect: Option<(PhysicalPosition<f64>, tao::dpi::PhysicalSize<u32>)>, _h: f64,
        visible: &mut bool, shown_at: &mut Instant, engine: &Engine) {
    let size = window.outer_size();
    let (w, h) = (size.width as i32, size.height as i32);
    let (wl, wt, wr, wb) = win::work_area();
    let gap = (8.0 * window.scale_factor()) as i32;
    let (x, y) = match rect {
        Some((p, s)) => {
            let cx = p.x as i32 + s.width as i32 / 2;
            // the taskbar is at the bottom unless the icon sits in the upper half of the screen
            let y = if (p.y as i32) < (wt + wb) / 2 { p.y as i32 + s.height as i32 + gap } else { p.y as i32 - h - gap };
            (cx - w / 2, y)
        }
        None => (wr - w - gap, wb - h - gap),
    };
    let x = x.clamp(wl + gap, (wr - w - gap).max(wl + gap));
    let y = y.clamp(wt + gap, (wb - h - gap).max(wt + gap));
    window.set_outer_position(PhysicalPosition::new(x, y));
    window.set_visible(true);
    window.set_focus();
    *visible = true;
    *shown_at = Instant::now();
    applog::info(&format!("app: flyout shown at {x},{y} ({w}x{h})"));
    // the system theme may have changed while the flyout was hidden
    let t = match win::apps_dark() { Some(true) => Theme::Dark, Some(false) => Theme::Light, None => window.theme() };
    win::set_dark(window.hwnd(), t == Theme::Dark);
    let _ = webview.evaluate_script(&format!("document.documentElement.dataset.theme='{}'", theme_word(t)));
    // a UI that was closed for a while catches up
    for ev in engine.snapshot() { push(webview, &ev); }
}

fn quit(engine: &Engine, tray: &mut Option<tray_icon::TrayIcon>, control_flow: &mut ControlFlow) {
    applog::info("app: quitting");
    engine.shutdown();
    *tray = None;
    *control_flow = ControlFlow::Exit;
}

/// One line from the pipe: app commands first, the rest is the engine's.
fn pipe_request(engine: &Engine, proxy: &EventLoopProxy<UserEvent>, line: &str) -> String {
    let word = line.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    let reply = match word.as_str() {
        "open" => { let _ = proxy.send_event(UserEvent::Open); json!({ "ok": true }) }
        "quit" | "exit" => { let _ = proxy.send_event(UserEvent::Quit); json!({ "ok": true }) }
        "ui" => {
            let (tx, rx) = mpsc::channel();
            let _ = proxy.send_event(UserEvent::UiQuery(tx));
            rx.recv_timeout(Duration::from_secs(3)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(json!({ "ok": false, "error": "the UI did not answer" }))
        }
        "open-settings" => {
            let words: Vec<&str> = line.split_whitespace().skip(1).collect();
            let _ = proxy.send_event(UserEvent::OpenSettings(crate::settings_win::View::parse(&words))); json!({ "ok": true })
        }
        "window" => { let _ = proxy.send_event(UserEvent::CompanionShow); json!({ "ok": true }) }
        "eval" if std::env::var_os("P5K_DEBUG").is_some() => { let _ = proxy.send_event(UserEvent::Eval(line.trim_start()[4..].trim().to_string())); json!({ "ok": true }) }
        "login" => {
            let on = line.split_whitespace().nth(1).map(|s| s == "on");
            match on { Some(on) => match win::set_login(on) { Ok(()) => json!({ "ok": true, "launch_at_login": win::login_enabled() }), Err(e) => json!({ "ok": false, "error": e }) },
                None => json!({ "ok": true, "launch_at_login": win::login_enabled() }) }
        }
        _ => engine.command_str(line),
    };
    applog::info(&format!("app: pipe {line:?} -> {}", reply.to_string().chars().take(200).collect::<String>()));
    reply.to_string()
}
