//! Minimal EWMH window management over X11.
//!
//! This is the Rust stand-in for what Plank does with libwnck/BAMF in
//! `lib/Services/WindowControl.vala`: listing running windows (for the
//! "running" indicator), raising/focusing an existing window instead of
//! starting a second instance, and closing an application's windows.

use gtk::glib;
use std::rc::Rc;
use std::time::Duration;
use x11rb::connection::Connection;
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ClientMessageData, ClientMessageEvent, ClipOrdering, ConfigureWindowAux,
    ConnectionExt, EventMask, PropMode, Rectangle, StackMode, Window, CLIENT_MESSAGE_EVENT,
};
use x11rb::properties::WmClass;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

pub struct WindowInfo {
    pub win: Window,
    pub instance: String,
    pub class: String,
    pub name: Option<String>,
    pub pid: Option<u32>,
    pub active: bool,
    pub transient: bool,
    pub skip_taskbar: bool,
}

impl WindowInfo {
    pub fn matches(&self, candidates: &[String]) -> bool {
        candidates
            .iter()
            .any(|c| class_matches(c, &self.instance, &self.class))
    }
}

pub struct WindowManager {
    conn: RustConnection,
    root: Window,
}

impl WindowManager {
    pub fn new() -> Option<Self> {
        let (conn, screen_num) = x11rb::connect(None).ok()?;
        let root = conn.setup().roots[screen_num].root;
        Some(Self { conn, root })
    }

    /// All client windows with a readable WM_CLASS.
    pub fn windows(&self) -> Vec<WindowInfo> {
        let active = self.active_window();
        let mut out = Vec::new();
        if let Some(list) = self.client_list() {
            for win in list {
                if let Some((instance, class)) = self.wm_class(win) {
                    out.push(WindowInfo {
                        win,
                        instance,
                        class,
                        name: self.window_name(win),
                        pid: self.window_pid(win),
                        active: active == Some(win),
                        transient: self.is_transient(win),
                        skip_taskbar: self.is_skip_taskbar(win),
                    });
                }
            }
        }
        out
    }

    /// Windows that represent applications on the dock: normal taskbar
    /// windows, excluding dialogs/transients, docks and notification popups.
    pub fn taskbar_windows(&self, current_workspace_only: bool) -> Vec<WindowInfo> {
        let current = self.current_desktop();
        self.windows()
            .into_iter()
            .filter(|info| {
                !info.skip_taskbar
                    && !info.transient
                    && !self.is_ignored_window_type(info.win)
                    && (!current_workspace_only
                        || self.on_current_desktop(info.win, current))
            })
            .collect()
    }

    /// Cheap check used by the running-indicator poll: reads only WM_CLASS.
    pub fn has_window(&self, candidates: &[String]) -> bool {
        let Some(list) = self.client_list() else {
            return false;
        };
        list.into_iter().any(|win| {
            self.wm_class(win)
                .map(|(instance, class)| {
                    candidates
                        .iter()
                        .any(|target| class_matches(target, &instance, &class))
                })
                .unwrap_or(false)
        })
    }

    /// Plank `HideManager` intelligent hiding: true when any non-minimized
    /// window of the active application (active window's PID) overlaps the
    /// given screen rectangle (the dock's shown background).
    pub fn active_application_intersects(&self, dock: (i32, i32, i32, i32)) -> bool {
        let Some(active) = self.active_window() else {
            return false;
        };
        let active_pid = self.window_pid(active);
        let current_desktop = self.current_desktop();
        let Some(list) = self.client_list() else {
            return false;
        };

        for win in list {
            // Geometry first: most windows do not touch the dock, so the
            // more expensive property reads are only done for those that do.
            let Some(rect) = self.window_rect(win) else {
                continue;
            };
            if !rect_intersects(rect, dock) {
                continue;
            }
            if self.has_state(win, b"_NET_WM_STATE_HIDDEN") {
                continue;
            }
            if self.is_ignored_window_type(win) {
                continue;
            }
            if self.window_pid(win) == Some(std::process::id()) {
                continue;
            }
            if !self.on_current_desktop(win, current_desktop) {
                continue;
            }
            if active_pid.is_none() && win == active {
                return true;
            }
            match (self.window_pid(win), active_pid) {
                (Some(pid), Some(active)) if pid == active => return true,
                _ => {}
            }
        }
        false
    }

    /// The windows belonging to one dock item, in client-list order.
    pub fn windows_for(&self, candidates: &[String]) -> Vec<WindowInfo> {
        self.windows()
            .into_iter()
            .filter(|info| info.matches(candidates))
            .collect()
    }

    /// True when the window manager's active window belongs to `candidates`.
    pub fn is_active_matching(&self, candidates: &[String]) -> bool {
        let Some(active) = self.active_window() else {
            return false;
        };
        self.windows()
            .into_iter()
            .any(|info| info.win == active && info.matches(candidates))
    }

    /// The focused window's `(instance, class)` and PID. This reads only the
    /// two properties of the active window, so it is cheap enough to poll for
    /// the active-item glow.
    pub fn active_window_identity(&self) -> Option<((String, String), Option<u32>)> {
        let active = self.active_window()?;
        let (instance, class) = self.wm_class(active)?;
        Some(((instance, class), self.window_pid(active)))
    }

    /// Minimizes every non-minimized window matching `candidates` (Plank
    /// minimizes the whole application when its dock item is clicked while
    /// one of its windows is already active).
    pub fn minimize_matching(&self, candidates: &[String]) -> usize {
        let mut count = 0;
        for info in self.windows() {
            if info.matches(candidates) && !info.skip_taskbar {
                self.minimize_xid(info.win);
                count += 1;
            }
        }
        count
    }

    /// Asks the window manager to iconify one window (ICCCM
    /// `WM_CHANGE_STATE` with `IconicState`).
    pub fn minimize_xid(&self, win: Window) {
        self.send_client_message(win, b"WM_CHANGE_STATE", [3, 0, 0, 0, 0]);
    }

    /// Plank `WindowControl.smart_focus`: raises every window matching
    /// `candidates` in bottom-to-top stacking order, so the last one focused
    /// (and left on top) is the app's most recently active window.
    pub fn activate_all_matching(&self, candidates: &[String]) -> bool {
        let list = self
            .stacking_list()
            .or_else(|| self.client_list())
            .unwrap_or_default();
        let windows: Vec<Window> = list
            .into_iter()
            .filter(|win| {
                self.wm_class(*win)
                    .map(|(instance, class)| {
                        candidates
                            .iter()
                            .any(|target| class_matches(target, &instance, &class))
                    })
                    .unwrap_or(false)
            })
            .collect();
        if windows.is_empty() {
            return false;
        }

        // Unminimize first, then activate all bottom-to-top. The stacked
        // order means the app's last active window ends up focused on top.
        for win in &windows {
            if self.has_state(*win, b"_NET_WM_STATE_HIDDEN") {
                let _ = self.conn.map_window(*win);
                let _ = self.conn.flush();
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        for win in &windows {
            self.activate_xid(*win);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        true
    }

    /// Activates the first window matching one of `candidates`.
    pub fn activate(&self, candidates: &[String]) -> bool {
        for info in self.windows() {
            if info.matches(candidates) {
                self.activate_xid(info.win);
                return true;
            }
        }
        false
    }

    /// Raises and focuses one exact window (Plank's `WindowControl.focus_window`).
    pub fn activate_xid(&self, win: Window) {
        self.raise(win);
        self.send_client_message(win, b"_NET_ACTIVE_WINDOW", [2, 0, 0, 0, 0]);
    }

    /// Asks the window manager to close every matching window (Plank skips
    /// windows marked skip-tasklist, `WindowControl.close_all`).
    pub fn close_matching(&self, candidates: &[String]) -> usize {
        let mut count = 0;
        for info in self.windows() {
            if info.matches(candidates) && !info.skip_taskbar {
                self.close_xid(info.win);
                count += 1;
            }
        }
        count
    }

    /// Asks the window manager to close one exact window.
    pub fn close_xid(&self, win: Window) {
        self.send_client_message(win, b"_NET_CLOSE_WINDOW", [0, 0, 0, 0, 0]);
    }

    fn stacking_list(&self) -> Option<Vec<Window>> {
        let atom = self.atom(b"_NET_CLIENT_LIST_STACKING")?;
        let reply = self
            .conn
            .get_property(false, self.root, atom, AtomEnum::WINDOW, 0, u32::MAX)
            .ok()?
            .reply()
            .ok()?;
        let windows: Vec<Window> = reply.value32()?.collect();
        Some(windows)
    }

    fn client_list(&self) -> Option<Vec<Window>> {
        let atom = self
            .conn
            .intern_atom(false, b"_NET_CLIENT_LIST")
            .ok()?
            .reply()
            .ok()?
            .atom;
        let reply = self
            .conn
            .get_property(false, self.root, atom, AtomEnum::WINDOW, 0, u32::MAX)
            .ok()?
            .reply()
            .ok()?;
        let windows: Vec<Window> = reply.value32()?.collect();
        Some(windows)
    }

    fn wm_class(&self, win: Window) -> Option<(String, String)> {
        let class = match WmClass::get(&self.conn, win).ok()?.reply().ok()? {
            Some(class) => class,
            None => return None,
        };
        let instance = String::from_utf8_lossy(class.instance()).to_lowercase();
        let class = String::from_utf8_lossy(class.class()).to_lowercase();
        Some((instance, class))
    }

    fn window_pid(&self, win: Window) -> Option<u32> {
        let atom = self.atom(b"_NET_WM_PID")?;
        let reply = self
            .conn
            .get_property(false, win, atom, AtomEnum::CARDINAL, 0, 1)
            .ok()?
            .reply()
            .ok()?;
        let value = reply.value32()?.next();
        value
    }

    fn atoms_property(&self, win: Window, name: &[u8]) -> Option<Vec<Atom>> {
        let atom = self.atom(name)?;
        let reply = self
            .conn
            .get_property(false, win, atom, AtomEnum::ATOM, 0, u32::MAX)
            .ok()?
            .reply()
            .ok()?;
        let atoms = reply.value32()?.collect();
        Some(atoms)
    }

    fn has_state(&self, win: Window, state: &[u8]) -> bool {
        let Some(wanted) = self.atom(state) else {
            return false;
        };
        self.atoms_property(win, b"_NET_WM_STATE")
            .map(|atoms| atoms.contains(&wanted))
            .unwrap_or(false)
    }

    fn is_ignored_window_type(&self, win: Window) -> bool {
        let Some(types) = self.atoms_property(win, b"_NET_WM_WINDOW_TYPE") else {
            return false;
        };
        for name in [
            &b"_NET_WM_WINDOW_TYPE_DESKTOP"[..],
            &b"_NET_WM_WINDOW_TYPE_DOCK"[..],
            &b"_NET_WM_WINDOW_TYPE_MENU"[..],
            &b"_NET_WM_WINDOW_TYPE_SPLASH"[..],
            &b"_NET_WM_WINDOW_TYPE_NOTIFICATION"[..],
            &b"_NET_WM_WINDOW_TYPE_TOOLTIP"[..],
            &b"_NET_WM_WINDOW_TYPE_DROPDOWN_MENU"[..],
            &b"_NET_WM_WINDOW_TYPE_POPUP_MENU"[..],
            &b"_NET_WM_WINDOW_TYPE_COMBO"[..],
            &b"_NET_WM_WINDOW_TYPE_DND"[..],
        ] {
            if let Some(atom) = self.atom(name) {
                if types.contains(&atom) {
                    return true;
                }
            }
        }
        false
    }

    pub fn current_desktop(&self) -> Option<u32> {
        let atom = self.atom(b"_NET_CURRENT_DESKTOP")?;
        let reply = self
            .conn
            .get_property(false, self.root, atom, AtomEnum::CARDINAL, 0, 1)
            .ok()?
            .reply()
            .ok()?;
        let value = reply.value32()?.next();
        value
    }

    /// Asks the window manager to activate desktop `index`, the same way a
    /// pager would. Returns false when the desktop atom is unavailable.
    pub fn set_current_desktop(&self, index: u32) -> bool {
        if self.atom(b"_NET_CURRENT_DESKTOP").is_none() {
            return false;
        }
        self.send_client_message(self.root, b"_NET_CURRENT_DESKTOP", [index, 0, 0, 0, 0]);
        true
    }

    /// Number of desktops advertised by the window manager.
    pub fn desktop_count(&self) -> Option<u32> {
        let atom = self.atom(b"_NET_NUMBER_OF_DESKTOPS")?;
        let reply = self
            .conn
            .get_property(false, self.root, atom, AtomEnum::CARDINAL, 0, 1)
            .ok()?
            .reply()
            .ok()?;
        let value = reply.value32()?.next();
        value
    }

    /// Finds a managed client window by its title.
    ///
    /// Window managers reparent clients into frame windows, so the client is
    /// not a direct child of the root. `_NET_CLIENT_LIST` keeps the real
    /// client windows, newest last.
    fn find_client_by_title(&self, title: &str) -> Option<Window> {
        if let Some(atom) = self.atom(b"_NET_CLIENT_LIST") {
            if let Some(reply) = self
                .conn
                .get_property(false, self.root, atom, AtomEnum::WINDOW, 0, u32::MAX)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
            {
                let clients: Vec<Window> = reply
                    .value32()
                    .map(|values| values.collect())
                    .unwrap_or_default();
                if let Some(win) = clients
                    .into_iter()
                    .rev()
                    .find(|win| self.window_name(*win).as_deref() == Some(title))
                {
                    return Some(win);
                }
            }
        }
        // Fallback for window managers that do not advertise a client list.
        let tree = self
            .conn
            .query_tree(self.root)
            .ok()
            .and_then(|cookie| cookie.reply().ok())?;
        tree.children
            .into_iter()
            .rev()
            .find(|win| self.window_name(*win).as_deref() == Some(title))
    }

    /// All managed client windows whose title is `title`.
    fn clients_by_title(&self, title: &str) -> Vec<Window> {
        let mut found = Vec::new();
        if let Some(atom) = self.atom(b"_NET_CLIENT_LIST") {
            if let Some(reply) = self
                .conn
                .get_property(false, self.root, atom, AtomEnum::WINDOW, 0, u32::MAX)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
            {
                if let Some(clients) = reply.value32() {
                    for win in clients {
                        if self.window_name(win).as_deref() == Some(title) {
                            found.push(win);
                        }
                    }
                }
            }
        }
        if found.is_empty() {
            // Fallback: walk root children and their reparented clients.
            if let Some(tree) = self
                .conn
                .query_tree(self.root)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
            {
                for win in tree.children {
                    if self.window_name(win).as_deref() == Some(title) {
                        found.push(win);
                        continue;
                    }
                    if let Some(sub) = self
                        .conn
                        .query_tree(win)
                        .ok()
                        .and_then(|cookie| cookie.reply().ok())
                    {
                        for child in sub.children {
                            if self.window_name(child).as_deref() == Some(title) {
                                found.push(child);
                            }
                        }
                    }
                }
            }
        }
        found.sort_unstable();
        found.dedup();
        found
    }

    /// Makes the window manager's reparenting frame around every window
    /// titled `title` ignore all input, without clipping the client itself.
    ///
    /// On xfwm4 every managed client sits inside a separate frame window. The
    /// frame copies the client's bounding shape but keeps its own full input
    /// region, so a large transparent client (the bar shadow) still has a
    /// full-size frame swallowing clicks. Giving the frame an off-screen 1x1
    /// input region makes the whole frame click-through while the client's
    /// own shapes and painted shadow stay intact.
    pub fn clear_frame_input(&self, title: &str) -> bool {
        let mut shaped_any = false;
        for client in self.clients_by_title(title) {
            let parent = self
                .conn
                .query_tree(client)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
                .map(|reply| reply.parent);
            let Some(frame) = parent else {
                continue;
            };
            if frame == 0 || frame == self.root {
                continue;
            }
            let rect = Rectangle {
                x: -100,
                y: -100,
                width: 1,
                height: 1,
            };
            if let Ok(cookie) = self.conn.shape_rectangles(
                shape::SO::SET,
                shape::SK::INPUT,
                ClipOrdering::UNSORTED,
                frame,
                0,
                0,
                &[rect],
            ) {
                if cookie.check().is_ok() {
                    shaped_any = true;
                }
            }
        }
        let _ = self.conn.flush();
        shaped_any
    }

    /// Retries [`clear_frame_input`](Self::clear_frame_input) shortly after a
    /// shadow window maps, giving the window manager time to create its frame.
    pub fn clear_frame_input_soon(self: &Rc<Self>, title: &'static str) {
        let wm = Rc::clone(self);
        let mut tries = 0_u32;
        glib::timeout_add_local(Duration::from_millis(50), move || {
            tries += 1;
            if wm.clear_frame_input(title) || tries >= 30 {
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
    }

    /// Reserves `height` pixels at the top of the screen for the window whose
    /// title is `title`, using EWMH struts so maximised windows stop above the
    /// bar. A height of zero releases the reservation. Returns false until
    /// that window exists, so callers can retry.
    pub fn set_top_strut(&self, title: &str, height: u32) -> bool {
        let Some(target) = self.find_client_by_title(title) else {
            return false;
        };
        let width = match self.conn.get_geometry(self.root).ok().and_then(|r| r.reply().ok()) {
            Some(geometry) => u32::from(geometry.width),
            None => return false,
        };

        // left, right, top, bottom, then the start/end of each strut.
        let partial: [u32; 12] = [
            0,
            0,
            height,
            0,
            0,
            0,
            0,
            0,
            0,
            width.saturating_sub(1),
            0,
            0,
        ];
        let Some(atom) = self.atom(b"_NET_WM_STRUT_PARTIAL") else {
            return false;
        };
        if self
            .conn
            .change_property32(PropMode::REPLACE, target, atom, AtomEnum::CARDINAL, &partial)
            .is_err()
        {
            return false;
        }
        // Older window managers only know the four-value strut property.
        if let Some(atom) = self.atom(b"_NET_WM_STRUT") {
            let _ = self.conn.change_property32(
                PropMode::REPLACE,
                target,
                atom,
                AtomEnum::CARDINAL,
                &partial[..4],
            );
        }
        self.conn.flush().is_ok()
    }

    fn desktop_of(&self, win: Window) -> Option<u32> {
        let atom = self.atom(b"_NET_WM_DESKTOP")?;
        let reply = self
            .conn
            .get_property(false, win, atom, AtomEnum::CARDINAL, 0, 1)
            .ok()?
            .reply()
            .ok()?;
        let value = reply.value32()?.next();
        value
    }

    fn on_current_desktop(&self, win: Window, current: Option<u32>) -> bool {
        if self.has_state(win, b"_NET_WM_STATE_STICKY") {
            return true;
        }
        let Some(current) = current else {
            return true;
        };
        match self.desktop_of(win) {
            Some(desktop) => desktop == current || desktop == u32::MAX,
            None => true,
        }
    }

    fn window_rect(&self, win: Window) -> Option<(i32, i32, i32, i32)> {
        let geometry = self.conn.get_geometry(win).ok()?.reply().ok()?;
        let translated = self
            .conn
            .translate_coordinates(win, self.root, 0, 0)
            .ok()?
            .reply()
            .ok()?;
        Some((
            translated.dst_x as i32,
            translated.dst_y as i32,
            geometry.width as i32,
            geometry.height as i32,
        ))
    }

    fn atom(&self, name: &[u8]) -> Option<Atom> {
        Some(self.conn.intern_atom(false, name).ok()?.reply().ok()?.atom)
    }

    fn active_window(&self) -> Option<Window> {
        let atom = self.atom(b"_NET_ACTIVE_WINDOW")?;
        let reply = self
            .conn
            .get_property(false, self.root, atom, AtomEnum::WINDOW, 0, 1)
            .ok()?
            .reply()
            .ok()?;
        let mut values = reply.value32()?;
        let active = values.next();
        active
    }

    fn window_name(&self, win: Window) -> Option<String> {
        for name in [&b"_NET_WM_NAME"[..], &b"WM_NAME"[..]] {
            if let Some(text) = self.string_property(win, name) {
                let text = text.trim_end_matches('\0').trim().to_string();
                if !text.is_empty() {
                    return Some(text);
                }
            }
        }
        None
    }

    fn string_property(&self, win: Window, name: &[u8]) -> Option<String> {
        let atom = self.atom(name)?;
        let reply = self
            .conn
            .get_property(false, win, atom, AtomEnum::ANY, 0, 1024)
            .ok()?
            .reply()
            .ok()?;
        if reply.value.is_empty() {
            return None;
        }
        Some(String::from_utf8_lossy(&reply.value).to_string())
    }

    fn is_transient(&self, win: Window) -> bool {
        let Some(atom) = self.atom(b"WM_TRANSIENT_FOR") else {
            return false;
        };
        let Ok(cookie) = self
            .conn
            .get_property(false, win, atom, AtomEnum::WINDOW, 0, 1)
        else {
            return false;
        };
        let Ok(reply) = cookie.reply() else {
            return false;
        };
        reply
            .value32()
            .and_then(|mut values| values.next())
            .map(|parent| parent != 0)
            .unwrap_or(false)
    }

    fn is_skip_taskbar(&self, win: Window) -> bool {
        let Some(state) = self.atom(b"_NET_WM_STATE") else {
            return false;
        };
        let Some(skip) = self.atom(b"_NET_WM_STATE_SKIP_TASKBAR") else {
            return false;
        };
        let Ok(cookie) = self
            .conn
            .get_property(false, win, state, AtomEnum::ATOM, 0, u32::MAX)
        else {
            return false;
        };
        let Ok(reply) = cookie.reply() else {
            return false;
        };
        reply
            .value32()
            .map(|values| values.into_iter().any(|value| value == skip))
            .unwrap_or(false)
    }

    fn raise(&self, win: Window) {
        let _ = self
            .conn
            .configure_window(win, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE));
        let _ = self.conn.flush();
    }

    fn send_client_message(&self, win: Window, atom_name: &[u8], data: [u32; 5]) {
        let Ok(cookie) = self.conn.intern_atom(false, atom_name) else {
            return;
        };
        let Ok(reply) = cookie.reply() else {
            return;
        };
        let event = ClientMessageEvent {
            response_type: CLIENT_MESSAGE_EVENT,
            format: 32,
            sequence: 0,
            window: win,
            type_: reply.atom,
            data: ClientMessageData::from(data),
        };
        let _ = self.conn.send_event(
            false,
            self.root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            event,
        );
        let _ = self.conn.flush();
    }
}

fn rect_intersects(a: (i32, i32, i32, i32), b: (i32, i32, i32, i32)) -> bool {
    let (ax, ay, aw, ah) = a;
    let (bx, by, bw, bh) = b;
    ax < bx + bw && ax + aw > bx && ay < by + bh && ay + ah > by
}

pub fn class_matches(target: &str, instance: &str, class: &str) -> bool {
    if target.is_empty() {
        return false;
    }
    instance.eq_ignore_ascii_case(target)
        || class.eq_ignore_ascii_case(target)
        || (!class.is_empty() && class.contains(target))
        || (!instance.is_empty() && instance.contains(target))
}
