// SPDX-License-Identifier: GPL-3.0-only
//! Wayland side of the renderer: globals, the fullscreen xdg-shell toplevel, frame callbacks,
//! `wp_presentation` feedback, keyboard (overlay / control strip keys) and the pointer: hidden, except
//! while the control strip is shown (`wp_cursor_shape_v1`), with motion and clicks for the strip.
use wayland_client::protocol::{wl_callback, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_region, wl_registry, wl_seat, wl_surface};
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::cursor_shape::v1::client::{wp_cursor_shape_device_v1, wp_cursor_shape_manager_v1};
use wayland_protocols::wp::idle_inhibit::zv1::client::{zwp_idle_inhibit_manager_v1, zwp_idle_inhibitor_v1};
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::{zwp_keyboard_shortcuts_inhibit_manager_v1, zwp_keyboard_shortcuts_inhibitor_v1};
use wayland_protocols::wp::pointer_constraints::zv1::client::{zwp_locked_pointer_v1, zwp_pointer_constraints_v1};
use wayland_protocols::wp::relative_pointer::zv1::client::{zwp_relative_pointer_manager_v1, zwp_relative_pointer_v1};
use wayland_protocols::wp::presentation_time::client::{wp_presentation, wp_presentation_feedback};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

/// What a presentation feedback refers to.
#[derive(Debug, Clone, Copy)]
pub struct FbData {
    /// Session generation the drawn canvas belongs to (0 = no session).
    pub gen: u64,
    pub seq: u64,
    pub rx_ns: u64,
    /// When the commit carrying this frame was made (CLOCK_MONOTONIC).
    pub commit_ns: u64,
}

pub enum PresentEv {
    /// `t_ns` is in the compositor's presentation clock (`State::pclock`).
    Presented { d: FbData, t_ns: u64, refresh_ns: u32, flags: u32 },
    Discarded,
}

#[derive(Default)]
pub struct State {
    pub compositor: Option<wl_compositor::WlCompositor>,
    pub wm: Option<xdg_wm_base::XdgWmBase>,
    pub pres: Option<wp_presentation::WpPresentation>,
    pub seat: Option<wl_seat::WlSeat>,
    pub outputs: Vec<wl_output::WlOutput>,
    pub keyboard: Option<wl_keyboard::WlKeyboard>,
    pub pointer: Option<wl_pointer::WlPointer>,
    pub scale: i32,
    pub configured: bool,
    /// Logical size from the last toplevel configure (0 = compositor lets us choose).
    pub size: (i32, i32),
    pub fullscreen: bool,
    pub closed: bool,
    pub frame_done: bool,
    /// clockid_t of the wp_presentation timestamps.
    pub pclock: u32,
    pub events: Vec<PresentEv>,
    pub keys: Vec<u32>,
    pub cursor_shape: Option<wp_cursor_shape_manager_v1::WpCursorShapeManagerV1>,
    pub idle: Option<zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1>,
    cursor_dev: Option<wp_cursor_shape_device_v1::WpCursorShapeDeviceV1>,
    pub constraints: Option<zwp_pointer_constraints_v1::ZwpPointerConstraintsV1>,
    pub rel_mgr: Option<zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1>,
    /// Relative pointer motion (logical px, accelerated) since the renderer last looked.
    pub rel: Vec<(f64, f64)>,
    pub shortcuts: Option<zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1>,
    /// Every key / button event (Linux codes, pressed), for forwarding the keyboard and mouse to the sender.
    pub raw_keys: Vec<(u32, bool)>,
    pub raw_buttons: Vec<(u32, bool)>,
    /// Scroll since the renderer last looked, as (horizontal, vertical, from a wheel).
    pub axes: Vec<(f64, f64, bool)>,
    axis_wheel: bool,
    /// The pointer moved since the renderer last looked.
    pub moved: bool,
    /// The keyboard focus left the window (held keys must be released on the sender).
    pub focus_lost: bool,
    /// Pointer position on our surface (logical px), None while it is elsewhere.
    pub pointer_at: Option<(f64, f64)>,
    /// Left clicks (logical px) since the renderer last looked.
    pub clicks: Vec<(f64, f64)>,
    enter_serial: Option<u32>,
    /// Show an arrow cursor (control strip visible) or none.
    cursor_wanted: bool,
}

const BTN_LEFT: u32 = 0x110;

impl State {
    fn apply_cursor(&self) {
        let (Some(p), Some(serial)) = (&self.pointer, self.enter_serial) else { return };
        match (&self.cursor_dev, self.cursor_wanted) {
            (Some(d), true) => d.set_shape(serial, wp_cursor_shape_device_v1::Shape::Default),
            _ => p.set_cursor(serial, None, 0, 0),
        }
    }
    /// Arrow cursor while the control strip is shown; hidden otherwise.
    pub fn set_cursor_visible(&mut self, on: bool) {
        if self.cursor_wanted != on { self.cursor_wanted = on; self.apply_cursor(); }
    }
}

pub struct Window {
    pub conn: Connection,
    pub queue: EventQueue<State>,
    pub qh: QueueHandle<State>,
    pub st: State,
    pub surface: wl_surface::WlSurface,
    pub _xdg: xdg_surface::XdgSurface,
    pub top: xdg_toplevel::XdgToplevel,
    inhibitor: Option<zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1>,
    lock: Option<(zwp_locked_pointer_v1::ZwpLockedPointerV1, zwp_relative_pointer_v1::ZwpRelativePointerV1)>,
    kb_inhibitor: Option<zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1>,
}

impl Window {
    pub fn open(title: &str) -> Result<Self, String> {
        let conn = Connection::connect_to_env().map_err(|e| format!("wayland connect: {e}"))?;
        let mut queue = conn.new_event_queue::<State>();
        let qh = queue.handle();
        conn.display().get_registry(&qh, ());
        let mut st = State { scale: 1, frame_done: true, pclock: libc::CLOCK_MONOTONIC as u32, ..Default::default() };
        queue.roundtrip(&mut st).map_err(|e| e.to_string())?;
        queue.roundtrip(&mut st).map_err(|e| e.to_string())?; // output scale, seat capabilities, clock id
        let comp = st.compositor.clone().ok_or("compositor has no wl_compositor")?;
        let wm = st.wm.clone().ok_or("compositor has no xdg_wm_base")?;
        if st.pres.is_none() { return Err("compositor has no wp_presentation".into()); }
        let surface = comp.create_surface(&qh, ());
        let xdg = wm.get_xdg_surface(&surface, &qh, ());
        let top = xdg.get_toplevel(&qh, ());
        top.set_title(title.into());
        top.set_app_id(crate::hypr::APP_ID.into()); // Hyprland window rules match class `panelin5k`
        top.set_fullscreen(None);
        let region = comp.create_region(&qh, ());
        region.add(0, 0, 1 << 15, 1 << 15);
        surface.set_opaque_region(Some(&region));
        region.destroy();
        surface.commit();
        while !st.configured { queue.blocking_dispatch(&mut st).map_err(|e| e.to_string())?; }
        // Hyprland applies the fullscreen state a few configures later; give it a moment.
        for _ in 0..20 {
            if st.fullscreen { break; }
            queue.roundtrip(&mut st).map_err(|e| e.to_string())?;
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        surface.set_buffer_scale(st.scale.max(1));
        if let (Some(m), Some(p)) = (&st.cursor_shape, &st.pointer) { st.cursor_dev = Some(m.get_pointer(p, &qh, ())); }
        Ok(Self { conn, queue, qh, st, surface, _xdg: xdg, top, inhibitor: None, kb_inhibitor: None, lock: None })
    }

    /// Keep the iMac from idling (screensaver, lock, DPMS) while a Mac is connected: nobody touches the
    /// iMac's own keyboard then. Without a session the desktop idles as usual.
    pub fn set_idle_inhibit(&mut self, on: bool) {
        match (on, self.inhibitor.is_some(), &self.st.idle) {
            (true, false, Some(m)) => self.inhibitor = Some(m.create_inhibitor(&self.surface, &self.qh, ())),
            (false, true, _) => { if let Some(i) = self.inhibitor.take() { i.destroy(); } }
            _ => {}
        }
    }

    /// Lock the pointer to the window and report relative motion, so the mouse can move across every screen of
    /// the sender. False when the compositor lacks the protocols (the absolute mapping is used then).
    pub fn set_pointer_lock(&mut self, on: bool) -> bool {
        if !on {
            if let Some((l, r)) = self.lock.take() { r.destroy(); l.destroy(); }
            self.st.rel.clear();
            return true;
        }
        if self.lock.is_some() { return true; }
        let (Some(c), Some(m), Some(p)) = (&self.st.constraints, &self.st.rel_mgr, &self.st.pointer) else { return false };
        let l = c.lock_pointer(&self.surface, p, None, zwp_pointer_constraints_v1::Lifetime::Persistent, &self.qh, ());
        let r = m.get_relative_pointer(p, &self.qh, ());
        self.lock = Some((l, r));
        true
    }

    /// While the keyboard drives the sender, ask the compositor not to eat its shortcuts (Super+..., Alt+Tab).
    /// The compositor may refuse; Ctrl+Alt+Shift+Esc still ends control.
    pub fn set_shortcuts_inhibit(&mut self, on: bool) {
        match (on, self.kb_inhibitor.is_some(), &self.st.shortcuts, &self.st.seat) {
            (true, false, Some(m), Some(seat)) => self.kb_inhibitor = Some(m.inhibit_shortcuts(&self.surface, seat, &self.qh, ())),
            (false, true, ..) => { if let Some(i) = self.kb_inhibitor.take() { i.destroy(); } }
            _ => {}
        }
    }

    /// Buffer size in pixels for the current configure.
    pub fn buffer_size(&self, default: (i32, i32)) -> (i32, i32) {
        let s = self.st.scale.max(1);
        if self.st.size.0 > 0 && self.st.size.1 > 0 { (self.st.size.0 * s, self.st.size.1 * s) } else { default }
    }

    pub fn display_ptr(&self) -> *mut std::ffi::c_void { self.conn.backend().display_ptr() as *mut _ }
    pub fn surface_ptr(&self) -> *mut std::ffi::c_void { self.surface.id().as_ptr() as *mut _ }

    /// Ask for the next frame callback and a presentation feedback for the commit that follows.
    pub fn request_frame(&mut self, d: FbData) {
        self.surface.frame(&self.qh, ());
        if let Some(p) = &self.st.pres { p.feedback(&self.surface, &self.qh, d); }
        self.st.frame_done = false;
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(st: &mut Self, r: &wl_registry::WlRegistry, ev: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_registry::Event::Global { name, interface, version } = ev {
            match interface.as_str() {
                "wl_compositor" => st.compositor = Some(r.bind(name, version.min(4), qh, ())),
                "xdg_wm_base" => st.wm = Some(r.bind(name, 1, qh, ())),
                "wp_presentation" => st.pres = Some(r.bind(name, 1, qh, ())),
                "wl_seat" => st.seat = Some(r.bind(name, version.min(5), qh, ())),
                "wl_output" => st.outputs.push(r.bind(name, version.min(2), qh, ())),
                "wp_cursor_shape_manager_v1" => st.cursor_shape = Some(r.bind(name, 1, qh, ())),
                "zwp_keyboard_shortcuts_inhibit_manager_v1" => st.shortcuts = Some(r.bind(name, 1, qh, ())),
                "zwp_pointer_constraints_v1" => st.constraints = Some(r.bind(name, 1, qh, ())),
                "zwp_relative_pointer_manager_v1" => st.rel_mgr = Some(r.bind(name, 1, qh, ())),
                "zwp_idle_inhibit_manager_v1" => st.idle = Some(r.bind(name, 1, qh, ())),
                _ => {}
            }
        }
    }
}

delegate_noop!(State: ignore wl_compositor::WlCompositor);
delegate_noop!(State: ignore wl_region::WlRegion);
delegate_noop!(State: ignore wl_surface::WlSurface);
delegate_noop!(State: ignore wp_cursor_shape_manager_v1::WpCursorShapeManagerV1);
delegate_noop!(State: ignore wp_cursor_shape_device_v1::WpCursorShapeDeviceV1);
delegate_noop!(State: ignore zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1);
delegate_noop!(State: ignore zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1);
delegate_noop!(State: ignore zwp_pointer_constraints_v1::ZwpPointerConstraintsV1);
delegate_noop!(State: ignore zwp_locked_pointer_v1::ZwpLockedPointerV1);
delegate_noop!(State: ignore zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1);
delegate_noop!(State: ignore zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1);
delegate_noop!(State: ignore zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1);

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for State {
    fn event(_: &mut Self, wm: &xdg_wm_base::XdgWmBase, ev: xdg_wm_base::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_wm_base::Event::Ping { serial } = ev { wm.pong(serial); }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for State {
    fn event(st: &mut Self, s: &xdg_surface::XdgSurface, ev: xdg_surface::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_surface::Event::Configure { serial } = ev { s.ack_configure(serial); st.configured = true; }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for State {
    fn event(st: &mut Self, _: &xdg_toplevel::XdgToplevel, ev: xdg_toplevel::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match ev {
            xdg_toplevel::Event::Configure { width, height, states } => {
                st.fullscreen = states.chunks_exact(4).any(|c| u32::from_le_bytes(c.try_into().unwrap()) == xdg_toplevel::State::Fullscreen as u32);
                if width > 0 && height > 0 { st.size = (width, height); }
            }
            xdg_toplevel::Event::Close => st.closed = true,
            _ => {}
        }
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for State {
    fn event(st: &mut Self, _: &wl_callback::WlCallback, ev: wl_callback::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_callback::Event::Done { .. } = ev { st.frame_done = true; }
    }
}

impl Dispatch<wp_presentation::WpPresentation, ()> for State {
    fn event(st: &mut Self, _: &wp_presentation::WpPresentation, ev: wp_presentation::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wp_presentation::Event::ClockId { clk_id } = ev { st.pclock = clk_id; }
    }
}

impl Dispatch<wp_presentation_feedback::WpPresentationFeedback, FbData> for State {
    fn event(st: &mut Self, _: &wp_presentation_feedback::WpPresentationFeedback, ev: wp_presentation_feedback::Event, d: &FbData, _: &Connection, _: &QueueHandle<Self>) {
        match ev {
            wp_presentation_feedback::Event::Presented { tv_sec_hi, tv_sec_lo, tv_nsec, refresh, flags, .. } => {
                let t_ns = (((tv_sec_hi as u64) << 32) | tv_sec_lo as u64) * 1_000_000_000 + tv_nsec as u64;
                let flags = match flags { WEnum::Value(k) => k.bits(), WEnum::Unknown(u) => u };
                st.events.push(PresentEv::Presented { d: *d, t_ns, refresh_ns: refresh, flags });
            }
            wp_presentation_feedback::Event::Discarded => st.events.push(PresentEv::Discarded),
            _ => {}
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(st: &mut Self, seat: &wl_seat::WlSeat, ev: wl_seat::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_seat::Event::Capabilities { capabilities: WEnum::Value(c) } = ev {
            if c.contains(wl_seat::Capability::Keyboard) && st.keyboard.is_none() { st.keyboard = Some(seat.get_keyboard(qh, ())); }
            if c.contains(wl_seat::Capability::Pointer) && st.pointer.is_none() { st.pointer = Some(seat.get_pointer(qh, ())); }
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for State {
    fn event(st: &mut Self, _: &wl_keyboard::WlKeyboard, ev: wl_keyboard::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match ev {
            wl_keyboard::Event::Key { key, state: WEnum::Value(k), .. } => {
                let down = k == wl_keyboard::KeyState::Pressed;
                st.raw_keys.push((key, down));
                if down { st.keys.push(key); }
            }
            wl_keyboard::Event::Leave { .. } => st.focus_lost = true,
            _ => {}
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for State {
    fn event(st: &mut Self, _: &wl_pointer::WlPointer, ev: wl_pointer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match ev {
            wl_pointer::Event::Enter { serial, surface_x, surface_y, .. } => {
                st.enter_serial = Some(serial);
                st.moved = true;
                st.pointer_at = Some((surface_x, surface_y));
                st.apply_cursor(); // hidden on the display unless the control strip is shown
            }
            wl_pointer::Event::Leave { .. } => st.pointer_at = None,
            wl_pointer::Event::Motion { surface_x, surface_y, .. } => { st.pointer_at = Some((surface_x, surface_y)); st.moved = true; }
            wl_pointer::Event::Button { button, state: WEnum::Value(b), .. } => {
                let down = b == wl_pointer::ButtonState::Pressed;
                st.raw_buttons.push((button, down));
                if button == BTN_LEFT && down { if let Some(at) = st.pointer_at { st.clicks.push(at); } }
            }
            wl_pointer::Event::AxisSource { axis_source } => st.axis_wheel = matches!(axis_source, WEnum::Value(wl_pointer::AxisSource::Wheel)),
            wl_pointer::Event::Axis { axis, value, .. } => match axis {
                WEnum::Value(wl_pointer::Axis::VerticalScroll) => st.axes.push((0.0, value, st.axis_wheel)),
                WEnum::Value(wl_pointer::Axis::HorizontalScroll) => st.axes.push((value, 0.0, st.axis_wheel)),
                _ => {}
            },
            _ => {}
        }
    }
}

impl Dispatch<zwp_relative_pointer_v1::ZwpRelativePointerV1, ()> for State {
    fn event(st: &mut Self, _: &zwp_relative_pointer_v1::ZwpRelativePointerV1, ev: zwp_relative_pointer_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let zwp_relative_pointer_v1::Event::RelativeMotion { dx, dy, .. } = ev { st.rel.push((dx, dy)); }
    }
}

impl Dispatch<wl_output::WlOutput, ()> for State {
    fn event(st: &mut Self, _: &wl_output::WlOutput, ev: wl_output::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_output::Event::Scale { factor } = ev { st.scale = st.scale.max(factor); }
    }
}
