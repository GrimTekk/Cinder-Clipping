//! Which windows are open, and which one has focus, through standard
//! interfaces only (no compositor-specific IPC):
//!
//! - **X11 / XWayland**: the EWMH root properties (`_NET_ACTIVE_WINDOW`,
//!   `_NET_CLIENT_LIST`) and each window's `WM_CLASS`, `_NET_WM_NAME` and
//!   `_NET_WM_PID`. On Wayland desktops this still sees every XWayland
//!   window, which is where Wine and Proton games run.
//! - **Wayland**: `zwlr_foreign_toplevel_manager_v1` (Sway, Hyprland, niri,
//!   river, Wayfire, labwc and other wlroots-style compositors), which also
//!   says which window is focused, or else `ext_foreign_toplevel_list_v1`
//!   (KWin, COSMIC and newer compositors). Desktops that offer neither
//!   (GNOME keeps this private) simply contribute no Wayland windows;
//!   detection then relies on processes alone.

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WindowInfo {
    /// X11 `WM_CLASS` class or Wayland `app_id`.
    pub class: String,
    pub title: String,
    /// Owning process, when the protocol says (X11 only).
    pub pid: Option<u32>,
    pub focused: bool,
    pub fullscreen: bool,
}

/// Keeps protocol connections open between scans.
#[derive(Default)]
pub struct WindowWatcher {
    x11: Option<x11::Conn>,
    x11_failed: bool,
    #[cfg(target_os = "linux")]
    wayland: Option<wayland::Conn>,
    wayland_failed: bool,
}

impl WindowWatcher {
    /// Every window both protocols know about. Cheap enough to call every
    /// couple of seconds.
    pub fn windows(&mut self) -> Vec<WindowInfo> {
        let mut out = Vec::new();
        if !self.x11_failed && std::env::var_os("DISPLAY").is_some() {
            if self.x11.is_none() {
                match x11::Conn::open() {
                    Some(c) => self.x11 = Some(c),
                    None => self.x11_failed = true,
                }
            }
            if let Some(c) = &self.x11 {
                match c.windows() {
                    Some(w) => out.extend(w),
                    None => self.x11 = None, // reconnect next time
                }
            }
        }
        #[cfg(target_os = "linux")]
        if !self.wayland_failed && std::env::var_os("WAYLAND_DISPLAY").is_some() {
            if self.wayland.is_none() {
                match wayland::Conn::open() {
                    Some(c) => self.wayland = Some(c),
                    None => self.wayland_failed = true,
                }
            }
            if let Some(c) = &mut self.wayland {
                let knows_focus = c.knows_focus();
                match c.windows() {
                    Some(w) => {
                        // XWayland windows show up in both lists; keep the X11
                        // copy, which knows the process id. When the Wayland
                        // list knows focus, it is the authority on it: X11's
                        // active window goes stale while a native Wayland
                        // window has focus.
                        if knows_focus {
                            for x in out.iter_mut() {
                                x.focused = false;
                            }
                        }
                        for win in w {
                            match out.iter_mut().find(|x| x.class.eq_ignore_ascii_case(&win.class) && x.title == win.title) {
                                Some(x) if knows_focus => {
                                    x.focused = win.focused;
                                    x.fullscreen |= win.fullscreen;
                                }
                                Some(_) => {}
                                None => out.push(win),
                            }
                        }
                    }
                    None => self.wayland = None,
                }
            }
        }
        out
    }
}

mod x11 {
    use super::WindowInfo;
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{Atom, AtomEnum, ConnectionExt, Window};
    use x11rb::rust_connection::RustConnection;

    pub struct Conn {
        conn: RustConnection,
        root: Window,
        active: Atom,
        list: Atom,
        pid: Atom,
        name: Atom,
        utf8: Atom,
        state: Atom,
        fullscreen: Atom,
    }

    impl Conn {
        pub fn open() -> Option<Self> {
            let (conn, screen) = x11rb::connect(None).ok()?;
            let root = conn.setup().roots.get(screen)?.root;
            let atom = |n: &str| conn.intern_atom(false, n.as_bytes()).ok()?.reply().ok().map(|r| r.atom);
            Some(Self {
                active: atom("_NET_ACTIVE_WINDOW")?,
                list: atom("_NET_CLIENT_LIST")?,
                pid: atom("_NET_WM_PID")?,
                name: atom("_NET_WM_NAME")?,
                utf8: atom("UTF8_STRING")?,
                state: atom("_NET_WM_STATE")?,
                fullscreen: atom("_NET_WM_STATE_FULLSCREEN")?,
                root,
                conn,
            })
        }

        fn u32s(&self, w: Window, prop: Atom, ty: impl Into<Atom>) -> Option<Vec<u32>> {
            let r = self.conn.get_property(false, w, prop, ty, 0, 4096).ok()?.reply().ok()?;
            Some(r.value32()?.collect())
        }

        fn text(&self, w: Window, prop: impl Into<Atom>, ty: impl Into<Atom>) -> Option<Vec<u8>> {
            let r = self.conn.get_property(false, w, prop, ty, 0, 1024).ok()?.reply().ok()?;
            (!r.value.is_empty()).then_some(r.value)
        }

        /// None when the connection broke.
        pub fn windows(&self) -> Option<Vec<WindowInfo>> {
            self.conn.flush().ok()?;
            let active = self.u32s(self.root, self.active, AtomEnum::WINDOW).and_then(|v| v.first().copied());
            let list = self.u32s(self.root, self.list, AtomEnum::WINDOW).unwrap_or_default();
            let mut out = Vec::new();
            for w in list {
                // WM_CLASS is "instance\0class\0"; the class is the useful half.
                let class = self
                    .text(w, AtomEnum::WM_CLASS, AtomEnum::STRING)
                    .map(|v| {
                        let parts: Vec<&[u8]> = v.split(|b| *b == 0).filter(|p| !p.is_empty()).collect();
                        String::from_utf8_lossy(parts.get(1).or(parts.first()).copied().unwrap_or_default()).into_owned()
                    })
                    .unwrap_or_default();
                let title = self
                    .text(w, self.name, self.utf8)
                    .or_else(|| self.text(w, AtomEnum::WM_NAME, AtomEnum::STRING))
                    .map(|v| String::from_utf8_lossy(&v).into_owned())
                    .unwrap_or_default();
                let pid = self.u32s(w, self.pid, AtomEnum::CARDINAL).and_then(|v| v.first().copied()).filter(|p| *p > 0);
                let fullscreen = self.u32s(w, self.state, AtomEnum::ATOM).is_some_and(|s| s.contains(&self.fullscreen));
                if class.is_empty() && title.is_empty() {
                    continue;
                }
                out.push(WindowInfo { class, title, pid, focused: Some(w) == active, fullscreen });
            }
            // A dead connection errors on the first request above; an empty
            // list from a live one is fine.
            self.conn.get_input_focus().ok()?.reply().ok()?;
            Some(out)
        }
    }
}

#[cfg(target_os = "linux")]
mod wayland {
    use super::WindowInfo;
    use std::collections::HashMap;
    use wayland_client::protocol::wl_registry;
    use wayland_client::{event_created_child, Connection, Dispatch, EventQueue, Proxy, QueueHandle};
    use wayland_protocols::ext::foreign_toplevel_list::v1::client::{ext_foreign_toplevel_handle_v1 as ext_handle, ext_foreign_toplevel_list_v1 as ext_list};
    use wayland_protocols_wlr::foreign_toplevel::v1::client::{zwlr_foreign_toplevel_handle_v1 as wlr_handle, zwlr_foreign_toplevel_manager_v1 as wlr_manager};

    #[derive(Default, Clone)]
    struct Top {
        class: String,
        title: String,
        focused: bool,
        fullscreen: bool,
    }

    #[derive(Default)]
    struct State {
        wlr: Option<wlr_manager::ZwlrForeignToplevelManagerV1>,
        ext: Option<ext_list::ExtForeignToplevelListV1>,
        tops: HashMap<u32, Top>,
    }

    pub struct Conn {
        _conn: Connection,
        queue: EventQueue<State>,
        state: State,
    }

    impl Conn {
        pub fn open() -> Option<Self> {
            let conn = Connection::connect_to_env().ok()?;
            let mut queue = conn.new_event_queue();
            let qh = queue.handle();
            conn.display().get_registry(&qh, ());
            let mut state = State::default();
            // First roundtrip: globals; second: the initial window list.
            queue.roundtrip(&mut state).ok()?;
            if state.wlr.is_none() && state.ext.is_none() {
                tracing::info!("the compositor offers no window list protocol; game detection uses processes only");
                return None;
            }
            queue.roundtrip(&mut state).ok()?;
            Some(Self { _conn: conn, queue, state })
        }

        /// The list says which window is focused (wlr; ext lists don't).
        pub fn knows_focus(&self) -> bool {
            self.state.wlr.is_some()
        }

        pub fn windows(&mut self) -> Option<Vec<WindowInfo>> {
            self.queue.roundtrip(&mut self.state).ok()?;
            Some(
                self.state
                    .tops
                    .values()
                    .filter(|t| !t.class.is_empty() || !t.title.is_empty())
                    .map(|t| WindowInfo { class: t.class.clone(), title: t.title.clone(), pid: None, focused: t.focused, fullscreen: t.fullscreen })
                    .collect(),
            )
        }
    }

    impl Dispatch<wl_registry::WlRegistry, ()> for State {
        fn event(state: &mut Self, reg: &wl_registry::WlRegistry, event: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
            if let wl_registry::Event::Global { name, interface, version } = event {
                if interface == wlr_manager::ZwlrForeignToplevelManagerV1::interface().name && state.wlr.is_none() {
                    state.wlr = Some(reg.bind(name, version.min(3), qh, ()));
                } else if interface == ext_list::ExtForeignToplevelListV1::interface().name && state.ext.is_none() {
                    state.ext = Some(reg.bind(name, 1, qh, ()));
                }
            }
        }
    }

    impl Dispatch<wlr_manager::ZwlrForeignToplevelManagerV1, ()> for State {
        fn event(_: &mut Self, _: &wlr_manager::ZwlrForeignToplevelManagerV1, _: wlr_manager::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
        event_created_child!(State, wlr_manager::ZwlrForeignToplevelManagerV1, [
            wlr_manager::EVT_TOPLEVEL_OPCODE => (wlr_handle::ZwlrForeignToplevelHandleV1, ()),
        ]);
    }

    impl Dispatch<wlr_handle::ZwlrForeignToplevelHandleV1, ()> for State {
        fn event(state: &mut Self, h: &wlr_handle::ZwlrForeignToplevelHandleV1, event: wlr_handle::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
            // With both protocols bound, the wlr one is authoritative (it
            // knows focus); ext handles are ignored then.
            let id = h.id().protocol_id();
            match event {
                wlr_handle::Event::Title { title } => state.tops.entry(id).or_default().title = title,
                wlr_handle::Event::AppId { app_id } => state.tops.entry(id).or_default().class = app_id,
                wlr_handle::Event::State { state: raw } => {
                    let flags: Vec<u32> = raw.chunks_exact(4).map(|b| u32::from_ne_bytes([b[0], b[1], b[2], b[3]])).collect();
                    let t = state.tops.entry(id).or_default();
                    t.focused = flags.contains(&2);
                    t.fullscreen = flags.contains(&3);
                }
                wlr_handle::Event::Closed => {
                    state.tops.remove(&id);
                    h.destroy();
                }
                _ => {}
            }
        }
    }

    impl Dispatch<ext_list::ExtForeignToplevelListV1, ()> for State {
        fn event(_: &mut Self, _: &ext_list::ExtForeignToplevelListV1, _: ext_list::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
        event_created_child!(State, ext_list::ExtForeignToplevelListV1, [
            ext_list::EVT_TOPLEVEL_OPCODE => (ext_handle::ExtForeignToplevelHandleV1, ()),
        ]);
    }

    impl Dispatch<ext_handle::ExtForeignToplevelHandleV1, ()> for State {
        fn event(state: &mut Self, h: &ext_handle::ExtForeignToplevelHandleV1, event: ext_handle::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
            if state.wlr.is_some() {
                return;
            }
            // Ids of the two protocols can't collide with wlr ones here,
            // since only one of them is used.
            let id = h.id().protocol_id();
            match event {
                ext_handle::Event::Title { title } => state.tops.entry(id).or_default().title = title,
                ext_handle::Event::AppId { app_id } => state.tops.entry(id).or_default().class = app_id,
                ext_handle::Event::Closed => {
                    state.tops.remove(&id);
                    h.destroy();
                }
                _ => {}
            }
        }
    }
}
