//! The dock window: a transparent, always-on-top GTK window that draws the
//! dock and handles hovering, launching and auto-hide. A simplified port of
//! `lib/Widgets/DockWindow.vala` + `lib/DockController.vala`.

use crate::anim;
use crate::config::Config;
use crate::layout::{self, Effect, Frame, Layout};
use crate::launcher::{load_icon, AppCatalog, Launcher};
use crate::prefs::{DockPreferences, HideMode, Position};
use crate::render;
use crate::settings;
use crate::theme::{DockTheme, Rgba};
use crate::x11wm::WindowManager;

use gtk::gdk_pixbuf::Pixbuf;
use gtk::gio::prelude::*;
use gtk::glib;
use gtk::prelude::*;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClickAnimation {
    None,
    Bounce,
    Darken,
}

/// Minimum pointer travel before a press on a pinned icon becomes a drag.
/// Scaled with the icon size in `State::start_drag`.
const DRAG_THRESHOLD_PX: f64 = 6.0;

/// A left-button press on an item. Activation is deferred to the release so
/// that moving the pointer can turn the gesture into a reorder instead.
#[derive(Clone, Copy)]
struct PressState {
    index: usize,
    x: f64,
    y: f64,
    control: bool,
}

/// An in-progress item drag. `index` is the item's current slot, which moves
/// as the pointer crosses its neighbours.
#[derive(Clone, Copy)]
struct DragState {
    index: usize,
    /// Pointer position along the dock's long axis, in canvas coordinates.
    along: f64,
}

/// Per-item animation state. The focused-app glow time comes from
/// `DockTheme::glow_time`, so the settings window can change it live.
struct ItemAnimation {
    hovered: bool,
    last_hovered: Instant,
    last_clicked: Instant,
    click: ClickAnimation,
    /// True when one of the application's windows is focused (Plank's
    /// `ItemState.ACTIVE`).
    active: bool,
    last_active: Instant,
    /// Slot position this item is sliding away from after a reorder, and when
    /// that slide began. `move_start` stays in the past once it has settled.
    move_from: f64,
    move_start: Instant,
}

impl ItemAnimation {
    fn new(now: Instant) -> Self {
        Self {
            hovered: false,
            last_hovered: now - Duration::from_secs(1),
            last_clicked: now - Duration::from_secs(1),
            click: ClickAnimation::None,
            active: false,
            last_active: now - Duration::from_secs(1),
            move_from: 0.0,
            move_start: now - Duration::from_secs(1),
        }
    }
}

pub struct DockItem {
    pub launcher: Launcher,
    pub file_name: String,
    /// True for a running application that is not pinned to the dock.
    pub transient: bool,
    anim: ItemAnimation,
}

pub(crate) struct State {
    pub(crate) name: String,
    pub(crate) prefs: DockPreferences,
    pub(crate) theme: DockTheme,
    pub(crate) items: Vec<DockItem>,
    /// Number of leading items that come from `.dockitem` files.
    pub(crate) pinned_len: usize,
    /// All installed desktop entries, used to recognise running windows.
    pub(crate) catalog: AppCatalog,
    /// First-seen order of unpinned running applications.
    transient_order: Vec<String>,
    icons: Vec<Option<Pixbuf>>,
    /// Pixel size the icons were rendered at. Kept so reordering alone does
    /// not need to reload the pixbufs; a real icon-size change still does.
    icon_render: i32,
    running: Vec<bool>,
    pub(crate) bg_opacity: f64,
    /// Gap between the dock and its screen edge, in pixels.
    pub(crate) edge_gap: i32,
    hover: Option<usize>,
    layout: Layout,
    /// Previous layout and start time while items are added or removed.
    layout_anim: Option<(Layout, Instant)>,
    workarea: (i32, i32, i32, i32),
    shown: bool,
    last_hide: Instant,
    hover_target: bool,
    last_hover_changed: Instant,
    left_at: Option<Instant>,
    position: Position,
    hide_mode: HideMode,
    hide_delay: u32,
    offset: i32,
    /// True when a window of the active application overlaps the dock
    /// (Plank's `HideManager.active_application_intersect`).
    intersects: bool,
    /// Set between a left-button press and its release while a click may still
    /// become a drag.
    press: Option<PressState>,
    /// Currently dragged pinned item, if any.
    drag: Option<DragState>,
}

impl State {
    fn hide_duration(&self) -> f64 {
        if self.theme.fade_opacity >= 1.0 {
            self.theme.hide_time as f64
        } else {
            self.theme.fade_time as f64
        }
    }

    fn hide_progress(&self, now: Instant) -> f64 {
        let duration = self.hide_duration();
        if anim::running(now, self.last_hide, duration) {
            let p = anim::progress(now, self.last_hide, duration);
            if self.shown {
                1.0 - anim::ease_out_cubic(p)
            } else {
                anim::ease_in_cubic(p)
            }
        } else if self.shown {
            0.0
        } else {
            1.0
        }
    }

    fn zoom_progress(&self, now: Instant) -> f64 {
        let duration = self.theme.zoom_time.max(1) as f64;
        if anim::running(now, self.last_hover_changed, duration) {
            let p = anim::progress(now, self.last_hover_changed, duration);
            if self.hover_target {
                anim::ease_out_cubic(p)
            } else {
                1.0 - anim::ease_in_cubic(p)
            }
        } else if self.hover_target {
            1.0
        } else {
            0.0
        }
    }

    fn opacity_for(&self, hide_progress: f64) -> f64 {
        if self.theme.fade_opacity < 1.0 {
            1.0 - (1.0 - self.theme.fade_opacity) * hide_progress
        } else {
            1.0
        }
    }

    fn effects(&self, now: Instant) -> Vec<Effect> {
        let icon = self.layout.icon;
        self.items
            .iter()
            .map(|item| {
                let anim_state = &item.anim;
                let mut effect = Effect::default();

                if anim_state.click != ClickAnimation::None {
                    let duration = if anim_state.click == ClickAnimation::Bounce {
                        self.theme.launch_bounce_time as f64
                    } else {
                        self.theme.click_time as f64
                    };
                    if anim::running(now, anim_state.last_clicked, duration) {
                        match anim_state.click {
                            ClickAnimation::Bounce => {
                                effect.bounce += self.theme.launch_bounce_height
                                    * icon
                                    * anim::easing_bounce(
                                        anim::elapsed_ms(now, anim_state.last_clicked),
                                        duration,
                                        2.0,
                                    );
                            }
                            ClickAnimation::Darken => {
                                let p = anim::progress(now, anim_state.last_clicked, duration);
                                effect.darken += (std::f64::consts::PI * p).sin().max(0.0) * 0.5;
                            }
                            ClickAnimation::None => {}
                        }
                    }
                }

                let hover_duration = self.theme.hover_time.max(1) as f64;
                if anim::running(now, anim_state.last_hovered, hover_duration) {
                    let p = anim::progress(now, anim_state.last_hovered, hover_duration);
                    let value = if anim_state.hovered { p } else { 1.0 - p };
                    effect.lighten += value * 0.08;
                } else if anim_state.hovered {
                    effect.lighten += 0.08;
                }

                // Plank's active-window glow: fade in over ActiveTime when the
                // app becomes focused, and fade out again when it loses focus.
                let duration = self.theme.glow_time.max(1) as f64;
                let elapsed = now
                    .saturating_duration_since(anim_state.last_active)
                    .as_secs_f64()
                    * 1000.0;
                let mut glow = if duration <= 0.0 {
                    1.0
                } else {
                    (elapsed / duration).min(1.0)
                };
                if !anim_state.active {
                    glow = 1.0 - glow;
                }
                effect.glow = glow.clamp(0.0, 1.0);

                effect
            })
            .collect()
    }

    fn animating(&self, now: Instant) -> bool {
        // A small grace period makes sure the final, settled frame is drawn.
        let grace = 32.0;
        if anim::running(now, self.last_hide, self.hide_duration() + grace) {
            return true;
        }
        if anim::running(now, self.last_hover_changed, self.theme.zoom_time.max(1) as f64 + grace) {
            return true;
        }
        if let Some((_, start)) = &self.layout_anim {
            if anim::running(now, *start, self.theme.item_move_time as f64 + grace) {
                return true;
            }
        }
        self.items.iter().any(|item| {
            let a = &item.anim;
            if anim::running(now, a.move_start, self.theme.item_move_time.max(1) as f64 + grace) {
                return true;
            }
            if anim::running(now, a.last_hovered, self.theme.hover_time.max(1) as f64 + grace) {
                return true;
            }
            if anim::running(
                now,
                a.last_active,
                self.theme.glow_time.max(1) as f64 + grace,
            ) {
                return true;
            }
            if a.click != ClickAnimation::None {
                let duration = if a.click == ClickAnimation::Bounce {
                    self.theme.launch_bounce_time as f64
                } else {
                    self.theme.click_time as f64
                };
                if anim::running(now, a.last_clicked, duration + grace) {
                    return true;
                }
            }
            false
        })
    }

    fn frame(&self, now: Instant) -> Frame {
        let hide_progress = self.hide_progress(now);
        let zoom_progress = self.zoom_progress(now) * (1.0 - hide_progress);
        let opacity = self.opacity_for(hide_progress);

        let geometry = layout::geometry(
            self.position,
            self.offset,
            &self.layout,
            self.workarea,
            self.edge_gap,
        );
        let origin = (
            geometry.shown_x as f64
                + (geometry.hidden_x - geometry.shown_x) as f64 * hide_progress,
            geometry.shown_y as f64
                + (geometry.hidden_y - geometry.shown_y) as f64 * hide_progress,
        );
        let cursor = pointer_position().map(|(px, py)| {
            (px as f64 - origin.0, py as f64 - origin.1)
        });

        let effects = self.effects(now);
        let (layout_from, layout_progress) = match &self.layout_anim {
            Some((from, start)) => {
                let duration = self.theme.item_move_time.max(1) as f64;
                if anim::running(now, *start, duration) {
                    (
                        Some(from),
                        anim::ease_out_cubic(anim::progress(now, *start, duration)),
                    )
                } else {
                    (None, 1.0)
                }
            }
            None => (None, 1.0),
        };
        let mut frame = self.layout.frame(
            self.prefs.zoom_enabled(),
            self.prefs.zoom_percent() as f64,
            zoom_progress,
            cursor,
            &effects,
            &self.running,
            opacity,
            layout_from,
            layout_progress,
        );

        // After a reorder, slide each icon from its previous slot to the new
        // one instead of swapping the contents in place.
        let move_duration = self.theme.item_move_time.max(1) as f64;
        for item in &mut frame.items {
            let Some(source) = self.items.get(item.index) else {
                continue;
            };
            let anim_state = &source.anim;
            if anim::running(now, anim_state.move_start, move_duration) {
                let p = anim::ease_out_cubic(anim::progress(
                    now,
                    anim_state.move_start,
                    move_duration,
                ));
                let target = if frame.horizontal {
                    item.center_x
                } else {
                    item.center_y
                };
                let along = anim_state.move_from + (target - anim_state.move_from) * p;
                if frame.horizontal {
                    item.center_x = along;
                } else {
                    item.center_y = along;
                }
            }
        }

        // While dragging, the item follows the pointer along the dock and is
        // drawn last so it sits above its neighbours.
        if let Some(drag) = &self.drag {
            if let Some(position) = frame.items.iter().position(|item| item.index == drag.index) {
                let mut item = frame.items.remove(position);
                if frame.horizontal {
                    item.center_x = drag.along;
                } else {
                    item.center_y = drag.along;
                }
                item.draw_size = (item.draw_size * 1.05).min(self.layout.icon * 1.35);
                frame.items.push(item);
            }
        }

        frame
    }

    /// Installs a new layout, animating icon positions when the item count
    /// changed (Plank's item add/remove animation).
    fn update_layout(&mut self, layout: Layout, now: Instant) {
        if layout.items.len() != self.layout.items.len() {
            // The index-based add/remove animation owns the motion here;
            // cancel any per-item reorder slide so the two do not compound.
            for item in &mut self.items {
                item.anim.move_start = now - Duration::from_secs(1);
            }
            self.layout_anim = Some((self.layout.clone(), now));
        }
        self.layout = layout;
    }

    fn update_hover(&mut self, hit: Option<usize>, now: Instant) {
        if self.hover == hit {
            return;
        }
        if let Some(old) = self.hover {
            if let Some(item) = self.items.get_mut(old) {
                item.anim.hovered = false;
                item.anim.last_hovered = now;
            }
        }
        if let Some(new) = hit {
            if let Some(item) = self.items.get_mut(new) {
                item.anim.hovered = true;
                item.anim.last_hovered = now;
            }
        }
        self.hover = hit;
    }

    /// Turns the pending press into a drag when the item is pinned and the
    /// dock is not locked. Transient (running-only) items keep their normal
    /// click behaviour.
    fn start_drag(&mut self, now: Instant) -> bool {
        let Some(press) = self.press else {
            return false;
        };
        if self.prefs.lock_items()
            || self.pinned_len < 2
            || press.index >= self.pinned_len
            || press.index >= self.items.len()
        {
            return false;
        }

        let along = if self.layout.horizontal {
            press.x
        } else {
            press.y
        };
        self.drag = Some(DragState {
            index: press.index,
            along,
        });
        // Zoom winds down while dragging, then back in on release.
        self.hover_target = false;
        self.last_hover_changed = now;
        self.update_hover(Some(press.index), now);
        true
    }

    /// Updates the dragged icon and moves it into the slot nearest the pointer.
    fn update_drag(&mut self, x: f64, y: f64, now: Instant) {
        let Some(mut drag) = self.drag else {
            return;
        };
        let Some((min_along, max_along)) = self.pinned_span() else {
            return;
        };

        let raw = if self.layout.horizontal { x } else { y };
        let along = raw.clamp(min_along, max_along);
        drag.along = along;
        let from = drag.index;

        let target = self
            .layout
            .items
            .iter()
            .take(self.pinned_len)
            .min_by(|a, b| {
                (a.along - along)
                    .abs()
                    .partial_cmp(&(b.along - along).abs())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|item| item.index)
            .unwrap_or(from);

        if target != from {
            self.move_pinned(from, target, now);
            drag.index = target;
            self.hover = Some(target);
        }
        self.drag = Some(drag);
    }

    /// Current on-screen slot position of the item at `index`, including any
    /// in-flight reorder slide.
    fn slide_position(&self, index: usize, now: Instant) -> Option<f64> {
        let target = self.layout.items.get(index)?.along;
        let item = self.items.get(index)?;
        let duration = self.theme.item_move_time.max(1) as f64;
        if anim::running(now, item.anim.move_start, duration) {
            let p = anim::ease_out_cubic(anim::progress(
                now,
                item.anim.move_start,
                duration,
            ));
            Some(item.anim.move_from + (target - item.anim.move_from) * p)
        } else {
            Some(target)
        }
    }

    /// Ends a drag: the dragged item slides from the last pointer position
    /// into its slot instead of snapping.
    fn end_drag(&mut self, now: Instant) -> bool {
        let Some(drag) = self.drag.take() else {
            return false;
        };
        self.press = None;
        if let Some(item) = self.items.get_mut(drag.index) {
            item.anim.move_from = drag.along;
            item.anim.move_start = now;
        }
        true
    }

    /// First and last slot centres covered by the pinned icons.
    fn pinned_span(&self) -> Option<(f64, f64)> {
        let first = self.layout.items.first()?.along;
        let last = self
            .layout
            .items
            .iter()
            .take(self.pinned_len)
            .last()?
            .along;
        Some((first.min(last), first.max(last)))
    }

    /// Reorders one pinned item, keeping the parallel icon and running-flag
    /// vectors in step so each icon follows its launcher. Every icon records
    /// where it currently appears so the new order slides instead of popping.
    fn move_pinned(&mut self, from: usize, to: usize, now: Instant) {
        if from == to
            || from >= self.pinned_len
            || to >= self.pinned_len
            || from >= self.items.len()
            || to >= self.items.len()
        {
            return;
        }

        let pinned_len = self.pinned_len.min(self.items.len());
        let starts: Vec<f64> = (0..pinned_len)
            .map(|index| self.slide_position(index, now).unwrap_or(0.0))
            .collect();
        for (index, start) in starts.into_iter().enumerate() {
            if let Some(item) = self.items.get_mut(index) {
                item.anim.move_from = start;
                item.anim.move_start = now;
            }
        }

        let item = self.items.remove(from);
        self.items.insert(to, item);
        if from < self.icons.len() && to < self.icons.len() {
            let icon = self.icons.remove(from);
            self.icons.insert(to, icon);
        }
        if from < self.running.len() && to < self.running.len() {
            let running = self.running.remove(from);
            self.running.insert(to, running);
        }
        if self.hover == Some(from) {
            self.hover = Some(to);
        }
        // The slots themselves do not change, so the new order needs no
        // index-based slide animation.
        self.layout = Layout::compute(&self.prefs, &self.theme, self.items.len(), self.workarea);
        self.layout_anim = None;
    }
}

/// Creates the window that paints only the dock's drop shadow.
///
/// The shadow cannot share the dock's window: the dock's bounding shape has to
/// include the shadow band (otherwise the band would be clipped), and picom
/// blurs a window's whole bounding shape, which would smear a halo of blurred
/// wallpaper around the dock. This window is excluded from blur and shadows by
/// name in `picom.conf`, so its shadow composites over the untouched backdrop.
fn create_shadow_window(layout: &Layout) -> (gtk::Window, gtk::DrawingArea) {
    let window = gtk::Window::new(gtk::WindowType::Toplevel);
    window.set_decorated(false);
    window.set_resizable(false);
    window.set_skip_taskbar_hint(true);
    window.set_skip_pager_hint(true);
    window.set_accept_focus(false);
    window.set_focus_on_map(false);
    window.set_type_hint(gdk::WindowTypeHint::Dock);
    window.set_app_paintable(true);
    window.stick();
    if let Some(screen) = gtk::prelude::WidgetExt::screen(&window) {
        if let Some(visual) = screen.rgba_visual() {
            window.set_visual(Some(&visual));
        }
    }
    // `picom.conf` matches this title; keep it in sync with the rule there.
    window.set_title("Warm Moon shadow");

    let area = gtk::DrawingArea::new();
    area.set_size_request(
        layout.canvas_w.round() as i32,
        layout.canvas_h.round() as i32,
    );
    window.add(&area);
    (window, area)
}

pub struct Dock {
    state: Rc<RefCell<State>>,
    window: gtk::Window,
    area: gtk::DrawingArea,
    /// Separate window behind the dock that paints only the drop shadow.
    shadow_window: gtk::Window,
    shadow_area: gtk::DrawingArea,
    wm: Option<Rc<WindowManager>>,
}

impl Dock {
    pub fn new(name: &str, wm: Option<Rc<WindowManager>>) -> Option<Dock> {
        let config = Config::load();
        let prefs = DockPreferences::new(name)?;
        let theme = effective_theme(&prefs);
        settings::install_css(&theme, config.opacity);
        let edge_gap = config.edge_gap.unwrap_or(0.0).round().max(0.0) as i32;
        let catalog = AppCatalog::load();
        let mut items = load_items(name, &prefs);
        let pinned_len = items.len();
        let icons = load_icons(&items, icon_render_size(&prefs));
        let running = running_flags(wm.as_deref(), &items);
        let workarea = monitor_workarea();
        let layout = Layout::compute(&prefs, &theme, items.len(), workarea);
        let position = prefs.position();
        let hide_mode = prefs.hide_mode();
        let hide_delay = prefs.hide_delay();
        let offset = prefs.offset();

        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        window.set_decorated(false);
        window.set_resizable(false);
        window.set_skip_taskbar_hint(true);
        window.set_skip_pager_hint(true);
        // No keep-above, like Plank: xfwm4 keeps a plain Dock window in its
        // dock layer, which is above normal windows but below the fullscreen
        // layer. Asking for keep-above would move it to the above-dock layer
        // and leave the dock hovering over fullscreen video.
        window.set_accept_focus(false);
        window.set_focus_on_map(false);
        window.set_type_hint(gdk::WindowTypeHint::Dock);
        window.set_app_paintable(true);
        window.stick();
        if let Some(screen) = gtk::prelude::WidgetExt::screen(&window) {
            if let Some(visual) = screen.rgba_visual() {
                window.set_visual(Some(&visual));
            }
        }
        window.set_title(&format!("Warm Moon: {name}"));

        let area = gtk::DrawingArea::new();
        area.set_size_request(
            layout.canvas_w.round() as i32,
            layout.canvas_h.round() as i32,
        );
        area.add_events(
            gdk::EventMask::POINTER_MOTION_MASK
                | gdk::EventMask::LEAVE_NOTIFY_MASK
                | gdk::EventMask::ENTER_NOTIFY_MASK
                | gdk::EventMask::BUTTON_PRESS_MASK
                | gdk::EventMask::BUTTON_RELEASE_MASK,
        );
        window.add(&area);

        let (shadow_window, shadow_area) = create_shadow_window(&layout);

        let now = Instant::now();
        apply_active(&mut items, wm.as_deref());
        let initial_intersects = if hide_mode == HideMode::Intelligent {
            wm.as_deref()
                .map(|wm| {
                    let geo =
                        layout::geometry(position, offset, &layout, workarea, edge_gap);
                    wm.active_application_intersects((
                        geo.bg_shown_x,
                        geo.bg_shown_y,
                        geo.bg_w,
                        geo.bg_h,
                    ))
                })
                .unwrap_or(false)
        } else {
            false
        };
        let shown = match hide_mode {
            HideMode::Auto => false,
            HideMode::Intelligent => !initial_intersects,
            _ => true,
        };
        let state = Rc::new(RefCell::new(State {
            name: name.to_string(),
            icon_render: icon_render_size(&prefs),
            prefs,
            theme,
            items,
            pinned_len,
            catalog,
            transient_order: Vec::new(),
            icons,
            running,
            bg_opacity: config.opacity,
            edge_gap,
            hover: None,
            layout,
            layout_anim: None,
            workarea,
            shown,
            // Start settled: fully shown when shown, fully hidden otherwise.
            last_hide: now - Duration::from_secs(1),
            hover_target: false,
            last_hover_changed: now - Duration::from_secs(1),
            left_at: None,
            position,
            hide_mode,
            hide_delay,
            offset,
            intersects: initial_intersects,
            press: None,
            drag: None,
        }));

        // Add transient items for applications that are running but not pinned.
        {
            let mut s = state.borrow_mut();
            if sync_transients(&mut s, wm.as_deref(), now) {
                let icon_size = icon_render_size(&s.prefs);
                s.icons = load_icons(&s.items, icon_size);
                s.icon_render = icon_size;
                s.running = running_flags(wm.as_deref(), &s.items);
                apply_active(&mut s.items, wm.as_deref());
                s.layout = Layout::compute(&s.prefs, &s.theme, s.items.len(), s.workarea);
            }
        }

        {
            let st = state.borrow();
            let geo = layout::geometry(st.position, st.offset, &st.layout, st.workarea, st.edge_gap);
            let (w, h) = window.size();
            if (w, h) != (geo.width.max(1), geo.height.max(1)) {
                window.resize(geo.width.max(1), geo.height.max(1));
            }
            let (x, y) = if st.shown {
                (geo.shown_x, geo.shown_y)
            } else {
                (geo.hidden_x, geo.hidden_y)
            };
            window.move_(x, y);
            shadow_window.resize(geo.width.max(1), geo.height.max(1));
            shadow_window.move_(x, y);
        }

        // Realize and shape the window before it is mapped: otherwise the
        // compositor can keep blurring the full rectangular canvas (the
        // animation margins) until the first hover-triggered repaint.
        window.realize();
        {
            let st = state.borrow();
            let init_now = Instant::now();
            let frame = st.frame(init_now);
            if let Some(gdk_window) = window.window() {
                let hide_progress = st.hide_progress(init_now);
                let geo =
                    layout::geometry(st.position, st.offset, &st.layout, st.workarea, st.edge_gap);
                let origin = (
                    (geo.shown_x as f64
                        + (geo.hidden_x - geo.shown_x) as f64 * hide_progress)
                        .round() as i32,
                    (geo.shown_y as f64
                        + (geo.hidden_y - geo.shown_y) as f64 * hide_progress)
                        .round() as i32,
                );
                let cursor = cursor_rect(
                    st.position,
                    (geo.bg_shown_x, geo.bg_shown_y, geo.bg_w, geo.bg_h),
                    hide_progress,
                );
                let (region, _) = input_region(&frame, st.hover, cursor, origin);
                let shape = shape_region(&frame);
                gdk_window.input_shape_combine_region(&region, 0, 0);
                gdk_window.shape_combine_region(Some(&shape), 0, 0);
            }
        }
        // Map the shadow first and the dock last: both are dock windows, so the
        // window manager stacks them in the same layer and the one mapped last
        // ends up on top. That keeps the shadow behind the dock without client
        // restacking requests, which the window manager ignores.
        //
        // The shadow window takes no input at all, so clicks in the shadow band
        // fall through to whatever is underneath (the dock has its own, tight
        // input shape).
        {
            // Also clear the input shape of the window manager's frame
            // around the large transparent shadow canvas so it can never
            // intercept clicks meant for windows underneath the dock.
            let wm = wm.clone();
            shadow_window.connect_map_event(move |_window, _event| {
                if let Some(wm) = wm.as_ref() {
                    wm.clear_frame_input_soon("Warm Moon shadow");
                }
                glib::Propagation::Proceed
            });
        }
        shadow_window.realize();
        shadow_window.show_all();
        for gdk_window in [shadow_window.window(), shadow_area.window()]
            .into_iter()
            .flatten()
        {
            let empty = gtk::cairo::Region::create();
            gdk_window.input_shape_combine_region(&empty, 0, 0);
        }
        window.show_all();
        if let Some(gdk_window) = window.window() {
            gdk_window.raise();
        }

        // The bar opens the same settings window; give it this dock's state so
        // its pages have something to preview. The first dock wins, matching
        // the rest of the shell, which reads the first enabled dock's theme.
        PRIMARY_DOCK.with(|slot| {
            if slot.borrow().is_none() {
                *slot.borrow_mut() = Some((state.clone(), area.clone()));
            }
        });

        let dock = Dock {
            state,
            window: window.clone(),
            area: area.clone(),
            shadow_window,
            shadow_area,
            wm,
        };
        dock.install_handlers();
        dock.install_timer();
        dock.install_watch();
        Some(dock)
    }

    fn install_handlers(&self) {
        {
            let st = self.state.clone();
            self.area.connect_draw(move |_area, cr| {
                let s = st.borrow();
                let frame = s.frame(Instant::now());
                render::draw(
                    cr,
                    &frame,
                    &s.theme,
                    s.position,
                    &s.icons,
                    s.bg_opacity,
                );
                glib::Propagation::Proceed
            });
        }

        {
            let st = self.state.clone();
            self.shadow_area.connect_draw(move |_area, cr| {
                let s = st.borrow();
                let frame = s.frame(Instant::now());
                render::draw_shadow_layer(cr, &frame, &s.theme, s.position, s.bg_opacity);
                glib::Propagation::Proceed
            });
        }

        {
            let st = self.state.clone();
            let area = self.area.clone();
            self.area.connect_motion_notify_event(move |_area, ev| {
                let (x, y) = ev.position();
                let now = Instant::now();
                let held = ev.state().contains(gdk::ModifierType::BUTTON1_MASK);
                let mut ended_drag = false;
                let mut redraw = false;
                let mut tooltip = None;

                {
                    let mut s = st.borrow_mut();

                    // If the release was lost (focus change, etc.), stop the
                    // drag as soon as motion no longer reports button 1.
                    if s.drag.is_some() && !held {
                        s.end_drag(now);
                        ended_drag = true;
                    }

                    // A press becomes a drag only after enough travel, so a
                    // plain click still activates on release.
                    if s.drag.is_none() && held {
                        if let Some(press) = s.press {
                            let threshold = (s.layout.icon * 0.12)
                                .clamp(DRAG_THRESHOLD_PX, DRAG_THRESHOLD_PX * 2.0);
                            let dx = x - press.x;
                            let dy = y - press.y;
                            if dx * dx + dy * dy >= threshold * threshold && s.start_drag(now) {
                                redraw = true;
                            }
                        }
                    }

                    if s.drag.is_some() {
                        s.update_drag(x, y, now);
                        redraw = true;
                    } else {
                        // Plank clears the hovered item while the dock is
                        // hidden and re-detects it once it is showing.
                        let hit = if s.shown {
                            let frame = s.frame(now);
                            frame.hover_hit(x, y, s.hover)
                        } else {
                            None
                        };
                        let changed = hit != s.hover;
                        if changed {
                            s.update_hover(hit, now);
                            tooltip = hit
                                .and_then(|i| s.items.get(i))
                                .filter(|_| s.prefs.tooltips_enabled())
                                .map(|it| it.launcher.name.clone());
                            redraw = true;
                        }
                    }
                }

                if ended_drag {
                    store_item_order(&st);
                }
                if redraw {
                    area.queue_draw();
                    area.set_tooltip_text(tooltip.as_deref());
                }
                glib::Propagation::Proceed
            });
        }

        {
            let st = self.state.clone();
            let area = self.area.clone();
            self.area.connect_leave_notify_event(move |_area, _ev| {
                let now = Instant::now();
                let changed = {
                    let mut s = st.borrow_mut();
                    // The pointer can leave the window while an implicit grab
                    // keeps delivering motion; keep the dragged item hovered.
                    if s.drag.is_some() {
                        false
                    } else {
                        let had_hover = s.hover.is_some();
                        s.update_hover(None, now);
                        had_hover
                    }
                };
                if changed {
                    area.queue_draw();
                    area.set_tooltip_text(None);
                }
                glib::Propagation::Proceed
            });
        }

        {
            let st = self.state.clone();
            let wm = self.wm.clone();
            self.area.connect_button_press_event(move |area, ev| {
                let (x, y) = ev.position();
                let now = Instant::now();
                let hit = {
                    let s = st.borrow();
                    s.frame(now).hit(x, y)
                };
                match ev.button() {
                    1 => {
                        // Activation is deferred to the release so that a
                        // drag can reorder the dock instead.
                        if let Some(i) = hit {
                            let control = ev
                                .state()
                                .contains(gdk::ModifierType::CONTROL_MASK);
                            let mut s = st.borrow_mut();
                            if i < s.items.len() {
                                s.press = Some(PressState {
                                    index: i,
                                    x,
                                    y,
                                    control,
                                });
                            }
                        }
                        glib::Propagation::Stop
                    }
                    2 => {
                        if let Some(i) = hit {
                            {
                                let s = st.borrow();
                                if let Some(item) = s.items.get(i) {
                                    item.launcher.launch();
                                }
                            }
                            start_click(&st, i, ClickAnimation::Bounce, now);
                            area.queue_draw();
                        }
                        glib::Propagation::Stop
                    }
                    3 => {
                        // Only a click on the icon itself is an application
                        // menu; the rest of the dock opens the dock menu.
                        let icon = {
                            let s = st.borrow();
                            s.frame(now).icon_hit(x, y)
                        };
                        if let Some(i) = icon {
                            show_context_menu(st.clone(), wm.clone(), i, ev, area.clone());
                        } else {
                            settings::show_dock_menu(st.clone(), area.clone(), ev);
                        }
                        glib::Propagation::Stop
                    }
                    _ => glib::Propagation::Proceed,
                }
            });
        }

        {
            let st = self.state.clone();
            let wm = self.wm.clone();
            let area = self.area.clone();
            self.area.connect_button_release_event(move |_area, ev| {
                if ev.button() != 1 {
                    return glib::Propagation::Proceed;
                }
                let now = Instant::now();
                let (dragged, press) = {
                    let mut s = st.borrow_mut();
                    if s.drag.is_some() {
                        s.end_drag(now);
                        (true, None)
                    } else {
                        (false, s.press.take())
                    }
                };

                if dragged {
                    // Persist the new order so it survives restarts.
                    store_item_order(&st);
                    area.queue_draw();
                } else if let Some(press) = press {
                    activate_item(&st, wm.as_deref(), press.index, press.control, now);
                    area.queue_draw();
                }
                glib::Propagation::Stop
            });
        }
    }

    fn install_timer(&self) {
        let st = self.state.clone();
        let window = self.window.clone();
        let area = self.area.clone();
        let shadow_window = self.shadow_window.clone();
        let shadow_area = self.shadow_area.clone();
        let wm = self.wm.clone();
        let mut last_scan = Instant::now();
        let mut last_active_scan = Instant::now();
        let mut last_intersect = Instant::now();
        let mut last_position: Option<(i32, i32)> = None;
        let mut last_input: Option<(i32, i32, i32, i32, i32, i32, i32, i32)> = None;
        let mut last_shape: Option<u64> = None;

        glib::timeout_add_local(Duration::from_millis(16), move || {
            let now = Instant::now();

            if last_scan.elapsed() >= Duration::from_millis(400) {
                last_scan = Instant::now();

                let resized = {
                    let mut s = st.borrow_mut();
                    if sync_transients(&mut s, wm.as_deref(), now) {
                        // A new/removed transient changes the item indexes,
                        // which would invalidate an in-progress drag.
                        s.press = None;
                        s.drag = None;
                        let icon_size = icon_render_size(&s.prefs);
                        s.icons = load_icons(&s.items, icon_size);
                        s.running = running_flags(wm.as_deref(), &s.items);
                        apply_active(&mut s.items, wm.as_deref());
                        let layout =
                            Layout::compute(&s.prefs, &s.theme, s.items.len(), s.workarea);
                        s.update_layout(layout, now);
                        if let Some(h) = s.hover {
                            if h >= s.items.len() {
                                s.hover = None;
                            }
                        }
                        true
                    } else {
                        false
                    }
                };

                if resized {
                    let geo = {
                        let s = st.borrow();
                        layout::geometry(s.position, s.offset, &s.layout, s.workarea, s.edge_gap)
                    };
                    area.set_size_request(geo.width.max(1), geo.height.max(1));
                    shadow_area.set_size_request(geo.width.max(1), geo.height.max(1));
                    let (w, h) = window.size();
                    if (w, h) != (geo.width.max(1), geo.height.max(1)) {
                        window.resize(geo.width.max(1), geo.height.max(1));
                        shadow_window.resize(geo.width.max(1), geo.height.max(1));
                    }
                    area.queue_draw();
                    shadow_area.queue_draw();
                }

                let redraw = refresh_running(&st, wm.as_deref());
                if redraw {
                    area.queue_draw();
                }
            }

            // Active-window polling is cheap (one window's properties), so
            // run it often enough for the glow to follow focus quickly.
            if last_active_scan.elapsed() >= Duration::from_millis(100) {
                last_active_scan = Instant::now();
                if refresh_active(&st, wm.as_deref()) {
                    area.queue_draw();
                }
            }

            let inside = pointer_inside(&st);

            // Intelligent hide: poll the active application's windows for
            // overlap with the shown dock rect (Plank uses a 200ms debounce).
            if st.borrow().hide_mode == HideMode::Intelligent
                && last_intersect.elapsed() >= Duration::from_millis(200)
            {
                last_intersect = Instant::now();
                let dock = {
                    let s = st.borrow();
                    let geo = layout::geometry(s.position, s.offset, &s.layout, s.workarea, s.edge_gap);
                    (geo.bg_shown_x, geo.bg_shown_y, geo.bg_w, geo.bg_h)
                };
                let value = wm
                    .as_deref()
                    .map(|wm| wm.active_application_intersects(dock))
                    .unwrap_or(false);
                let changed = {
                    let mut s = st.borrow_mut();
                    let changed = s.intersects != value;
                    s.intersects = value;
                    changed
                };
                if changed {
                    area.queue_draw();
                }
            }

            let (animating, position, region, input_key, shape, shape_key) = {
                let mut s = st.borrow_mut();

                let want_hide = s.hide_mode != HideMode::None
                    && !inside
                    && s.drag.is_none()
                    && match s.hide_mode {
                        // Plank: show unless the active application overlaps.
                        HideMode::Intelligent => s.intersects,
                        _ => true,
                    };
                if !want_hide {
                    s.left_at = None;
                    if !s.shown {
                        s.shown = true;
                        s.last_hide = now;
                    }
                } else if s.shown {
                    let since = *s.left_at.get_or_insert(now);
                    if now.duration_since(since)
                        >= Duration::from_millis(s.hide_delay as u64)
                    {
                        s.shown = false;
                        s.last_hide = now;
                    }
                }

                // Plank drives the zoom animation from the cursor-region
                // hover only (`HideManager.Hovered`), not from which item is
                // hovered. Recomputing it from the item hover made the zoom
                // restart repeatedly while the dock slid in.
                let hover_target = inside && s.drag.is_none();
                if hover_target != s.hover_target {
                    s.hover_target = hover_target;
                    s.last_hover_changed = now;
                }

                let hide_progress = s.hide_progress(now);
                let geometry =
                    layout::geometry(s.position, s.offset, &s.layout, s.workarea, s.edge_gap);
                let x = (geometry.shown_x as f64
                    + (geometry.hidden_x - geometry.shown_x) as f64 * hide_progress)
                    .round() as i32;
                let y = (geometry.shown_y as f64
                    + (geometry.hidden_y - geometry.shown_y) as f64 * hide_progress)
                    .round() as i32;

                let frame = s.frame(now);
                let cursor = cursor_rect(
                    s.position,
                    (
                        geometry.bg_shown_x,
                        geometry.bg_shown_y,
                        geometry.bg_w,
                        geometry.bg_h,
                    ),
                    hide_progress,
                );
                let (region, key) =
                    input_region(&frame, s.hover, cursor, (x, y));
                let shape = shape_region(&frame);
                let shape_key = shape_key(&frame);
                (s.animating(now), (x, y), region, key, shape, shape_key)
            };

            if last_position != Some(position) {
                window.move_(position.0, position.1);
                shadow_window.move_(position.0, position.1);
                last_position = Some(position);
            }
            if last_input != Some(input_key) {
                if let Some(gdk_window) = window.window() {
                    gdk_window.input_shape_combine_region(&region, 0, 0);
                }
                last_input = Some(input_key);
            }
            if last_shape != Some(shape_key) {
                if let Some(gdk_window) = window.window() {
                    gdk_window.shape_combine_region(Some(&shape), 0, 0);
                    shadow_area.queue_draw();
                }
                last_shape = Some(shape_key);
            }

            if animating {
                area.queue_draw();
                shadow_area.queue_draw();
            }

            glib::ControlFlow::Continue
        });
    }

    fn install_watch(&self) {
        let st = self.state.clone();
        let window = self.window.clone();
        let area = self.area.clone();
        let shadow_window = self.shadow_window.clone();
        let shadow_area = self.shadow_area.clone();
        let wm = self.wm.clone();
        let name = self.state.borrow().name.clone();

        let cb = move || {
            let now = Instant::now();
            let (theme, items, same_order, icon_size) = {
                let s = st.borrow();
                let current: Vec<String> = s
                    .items
                    .iter()
                    .take(s.pinned_len)
                    .map(|item| item.file_name.clone())
                    .filter(|file| !file.is_empty())
                    .collect();
                let same_order = current == s.prefs.dock_items();
                (
                    effective_theme(&s.prefs),
                    load_items(&name, &s.prefs),
                    same_order,
                    icon_render_size(&s.prefs),
                )
            };

            {
                let mut s = st.borrow_mut();
                s.theme = theme;

                if !same_order || s.icon_render != icon_size {
                    // A rebuild replaces the live items, so any drag state
                    // referring to their old indexes is no longer valid.
                    s.press = None;
                    s.drag = None;
                    s.items = items;
                    s.pinned_len = s.items.len();
                    sync_transients(&mut s, wm.as_deref(), now);
                    s.icons = load_icons(&s.items, icon_size);
                    s.icon_render = icon_size;
                    s.running = running_flags(wm.as_deref(), &s.items);
                    apply_active(&mut s.items, wm.as_deref());
                    let layout =
                        Layout::compute(&s.prefs, &s.theme, s.items.len(), s.workarea);
                    s.update_layout(layout, now);
                    if let Some(h) = s.hover {
                        if h >= s.items.len() {
                            s.hover = None;
                        } else if let Some(item) = s.items.get_mut(h) {
                            item.anim.hovered = true;
                            item.anim.last_hovered = now;
                        }
                    }
                } else {
                    // Same launchers in the same order (for example after our
                    // own drag reorder): keep the live items so their hover,
                    // glow and click animations are not restarted. Refresh the
                    // pixbufs in case the icon theme changed, and the layout in
                    // case the theme, position or offset changed.
                    s.icons = load_icons(&s.items, icon_size);
                    let layout =
                        Layout::compute(&s.prefs, &s.theme, s.items.len(), s.workarea);
                    s.update_layout(layout, now);
                }

                s.position = s.prefs.position();
                s.hide_mode = s.prefs.hide_mode();
                s.hide_delay = s.prefs.hide_delay();
                s.offset = s.prefs.offset();
            }

            let (geo, shown) = {
                let s = st.borrow();
                (
                    layout::geometry(s.position, s.offset, &s.layout, s.workarea, s.edge_gap),
                    s.shown,
                )
            };

            area.set_size_request(geo.width.max(1), geo.height.max(1));
            shadow_area.set_size_request(geo.width.max(1), geo.height.max(1));
            let (w, h) = window.size();
            if (w, h) != (geo.width.max(1), geo.height.max(1)) {
                window.resize(geo.width.max(1), geo.height.max(1));
                shadow_window.resize(geo.width.max(1), geo.height.max(1));
            }
            let (x, y) = if shown {
                (geo.shown_x, geo.shown_y)
            } else {
                (geo.hidden_x, geo.hidden_y)
            };
            window.move_(x, y);
            shadow_window.move_(x, y);
            area.queue_draw();
            shadow_area.queue_draw();
        };

        let settings = self.state.borrow().prefs.settings.clone();
        settings.connect_changed(None, move |_, _| cb());
    }
}

/// Loads the active theme and applies Warm Moon's own overrides (gap, radius and
/// colour from `~/.config/warm-moon/config`). These are read at startup, so
/// changing them needs a dock restart.
pub(crate) fn effective_theme(prefs: &DockPreferences) -> DockTheme {
    let config = Config::load();
    let mut theme = DockTheme::load(&prefs.theme());

    if let Some(gap) = config.gap {
        let icon = prefs.icon_size() as f64;
        if icon > 0.0 {
            theme.item_padding = (gap * 10.0 / icon).max(0.0);
        }
    }

    if let Some(radius) = config.radius {
        let radius = radius.round() as i32;
        theme.top_roundness = radius;
        theme.bottom_roundness = radius;
    }

    if let Some(v) = config.hover_time {
        theme.hover_time = v.round() as i32;
    }
    if let Some(v) = config.zoom_time {
        theme.zoom_time = v.round() as i32;
    }
    if let Some(v) = config.click_time {
        theme.click_time = v.round() as i32;
    }
    if let Some(v) = config.bounce_time {
        theme.launch_bounce_time = v.round() as i32;
    }
    if let Some(v) = config.move_time {
        theme.item_move_time = v.round() as i32;
    }
    if let Some(v) = config.glow_time {
        theme.glow_time = v.round() as i32;
    }
    if let Some(v) = config.hide_time {
        theme.hide_time = v.round() as i32;
    }
    if let Some(v) = config.fade_time {
        theme.fade_time = v.round() as i32;
    }

    let palette = config.palette;
    theme.palette = palette;
    // The palette's base colour is the dock and bar fill too, so editing the
    // overall theme recolours the whole shell from one place.
    let base = palette.base;
    theme.fill_start = Rgba {
        r: base.r,
        g: base.g,
        b: base.b,
        a: theme.fill_start.a,
    };
    theme.fill_end = Rgba {
        r: base.r,
        g: base.g,
        b: base.b,
        a: theme.fill_end.a,
    };
    theme.inner_stroke = Rgba {
        r: base.r,
        g: base.g,
        b: base.b,
        a: theme.inner_stroke.a,
    };

    theme
}

fn launchers_dir(name: &str) -> PathBuf {
    glib::user_config_dir()
        .join("plank")
        .join(name)
        .join("launchers")
}

fn load_items(name: &str, prefs: &DockPreferences) -> Vec<DockItem> {
    let dir = launchers_dir(name);
    let now = Instant::now();
    prefs
        .dock_items()
        .iter()
        .filter_map(|file| {
            let path = dir.join(file);
            Launcher::from_dockitem(&path).map(|launcher| DockItem {
                launcher,
                file_name: file.clone(),
                transient: false,
                anim: ItemAnimation::new(now),
            })
        })
        .collect()
}

fn running_flags(wm: Option<&WindowManager>, items: &[DockItem]) -> Vec<bool> {
    match wm {
        Some(wm) => items
            .iter()
            .map(|item| item.transient || wm.has_window(&item.launcher.wm_classes))
            .collect(),
        None => items.iter().map(|item| item.transient).collect(),
    }
}

/// Stable identity of a transient item: the desktop-file id when the running
/// window was matched to one, otherwise the window class.
fn item_key(item: &DockItem) -> String {
    if !item.launcher.desktop_id.is_empty() {
        item.launcher.desktop_id.clone()
    } else {
        item.launcher.wm_classes.join("|")
    }
}

/// Mirrors Plank's `DefaultApplicationDockItemProvider`: every running,
/// user-visible application that has no pinned dock item gets a transient
/// item after the pinned ones, kept in first-seen order. Returns true when the
/// item list changed (so icons, running flags and layout must be rebuilt).
fn sync_transients(state: &mut State, wm: Option<&WindowManager>, now: Instant) -> bool {
    let pinned_len = state.pinned_len.min(state.items.len());

    if state.prefs.pinned_only() {
        let changed = state.items.len() != pinned_len;
        state.items.truncate(pinned_len);
        state.transient_order.clear();
        return changed;
    }

    let Some(wm) = wm else {
        return false;
    };

    let windows = wm.taskbar_windows(state.prefs.current_workspace_only());
    let mut found: Vec<(String, Launcher)> = Vec::new();

    for info in &windows {
        if info.instance.trim().is_empty() && info.class.trim().is_empty() {
            continue;
        }
        // Never show Warm Moon itself (e.g. the settings window) in the dock.
        if info.pid == Some(std::process::id()) {
            continue;
        }

        let entry = state.catalog.find(&info.instance, &info.class, info.pid);
        let desktop_id = entry
            .map(|launcher| launcher.desktop_id.clone())
            .unwrap_or_default();

        // An application with a pinned dock item is never shown as transient.
        let pinned = state.items[..pinned_len].iter().any(|item| {
            (!desktop_id.is_empty() && item.launcher.desktop_id == desktop_id)
                || info.matches(&item.launcher.wm_classes)
        });
        if pinned {
            continue;
        }

        let (key, launcher) = match entry {
            Some(launcher) if !launcher.desktop_id.is_empty() => {
                (launcher.desktop_id.clone(), launcher.clone())
            }
            _ => {
                let exec = info.pid.and_then(crate::launcher::process_command);
                let launcher = Launcher::fallback(
                    &info.instance,
                    &info.class,
                    info.name.as_deref(),
                    exec,
                );
                // Keep this key identical to `item_key` (the joined wm_classes)
                // so the live item is reused on the next poll. Using the raw
                // "instance.class" string here meant fallback items were
                // rebuilt every 400 ms, restarting their glow animation and
                // making unmatched apps (e.g. Calculator) blink.
                (launcher.wm_classes.join("|"), launcher)
            }
        };

        if found.iter().any(|(existing, _)| existing == &key) {
            continue;
        }
        found.push((key, launcher));
    }

    // Keep first-seen order, dropping applications that went away.
    state
        .transient_order
        .retain(|key| found.iter().any(|(found_key, _)| found_key == key));
    for (key, _) in &found {
        if !state.transient_order.contains(key) {
            state.transient_order.push(key.clone());
        }
    }

    let mut existing: Vec<DockItem> = state.items.split_off(pinned_len);
    let old_keys: Vec<String> = existing.iter().map(item_key).collect();

    let mut transients: Vec<DockItem> = Vec::new();
    for key in &state.transient_order {
        let Some((_, launcher)) = found.iter().find(|(found_key, _)| found_key == key) else {
            continue;
        };
        match existing.iter().position(|item| &item_key(item) == key) {
            // Keep the live item so its hover/click animation survives polling.
            Some(position) => transients.push(existing.remove(position)),
            None => transients.push(DockItem {
                launcher: launcher.clone(),
                file_name: String::new(),
                transient: true,
                anim: ItemAnimation::new(now),
            }),
        }
    }

    let new_keys: Vec<String> = transients.iter().map(item_key).collect();
    state.items.extend(transients);
    old_keys != new_keys
}

/// Creates (or reuses) a hidden `.desktop` entry for a running application
/// that has none, so `Keep in Dock` can produce a normal `.dockitem`.
fn generated_desktop(launcher: &Launcher) -> Option<PathBuf> {
    let key = launcher
        .wm_class
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| launcher.wm_classes.join("-"));
    let sanitized: String = key
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    if sanitized.is_empty() {
        return None;
    }

    let dir = glib::user_data_dir().join("warm-moon").join("applications");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!("warm-moon-{sanitized}.desktop"));
    if !path.exists() {
        let exec = launcher
            .exec
            .clone()
            .unwrap_or_else(|| "true".to_string());
        let name = launcher.name.replace(['\n', '\r'], " ");
        let mut text = format!(
            "[Desktop Entry]\nType=Application\nName={name}\nExec={exec}\nIcon={}\nNoDisplay=true\nTerminal=false\n",
            launcher.icon_name
        );
        if let Some(wm_class) = launcher.wm_class.as_deref().filter(|s| !s.is_empty()) {
            text.push_str(&format!("StartupWMClass={wm_class}\n"));
        }
        std::fs::write(&path, text).ok()?;
    }
    Some(path)
}

/// Pins a transient item: writes a `.dockitem` for its desktop file and
/// appends it to `dock-items`, exactly like Plank's `add_item_with_uri`.
fn pin_item(st: &Rc<RefCell<State>>, index: usize) {
    let (name, launcher, settings) = {
        let state = st.borrow();
        let Some(item) = state.items.get(index) else {
            return;
        };
        (
            state.name.clone(),
            item.launcher.clone(),
            state.prefs.settings.clone(),
        )
    };

    add_launcher_to_dock(&name, &launcher, &settings);
}

/// Writes a `.dockitem` file for `launcher` and appends it to the dock's
/// `dock-items` list. Returns false when the application is already pinned or
/// the file cannot be written.
pub(crate) fn add_launcher_to_dock(
    name: &str,
    launcher: &Launcher,
    settings: &gio::Settings,
) -> bool {
    let mut launcher = launcher.clone();

    // An application without a desktop file (AppImage, script, …) still gets
    // a generated hidden one, so it can be pinned and relaunched.
    if launcher.desktop_path.as_os_str().is_empty() {
        let Some(path) = generated_desktop(&launcher) else {
            return false;
        };
        launcher.desktop_path = path;
        launcher.desktop_id = launcher
            .desktop_path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
    }

    let dir = launchers_dir(name);
    if let Err(err) = std::fs::create_dir_all(&dir) {
        eprintln!("warm-moon: could not create {}: {}", dir.display(), err);
        return false;
    }

    // Do not add the same desktop entry twice.
    let already_pinned = settings.strv("dock-items").iter().any(|file| {
        Launcher::from_dockitem(&dir.join(file.as_str()))
            .map(|existing| existing.desktop_path == launcher.desktop_path)
            .unwrap_or(false)
    });
    if already_pinned {
        return false;
    }

    let base = if launcher.desktop_id.is_empty() {
        "launcher".to_string()
    } else {
        launcher.desktop_id.clone()
    };
    let mut file_name = format!("{base}.dockitem");
    let mut counter = 1;
    while dir.join(&file_name).exists() {
        file_name = format!("{base}-{counter}.dockitem");
        counter += 1;
    }

    let uri = gio::File::for_path(&launcher.desktop_path).uri().to_string();
    let kf = glib::KeyFile::new();
    kf.set_string("PlankDockItemPreferences", "Launcher", &uri);
    if let Err(err) = kf.save_to_file(dir.join(&file_name)) {
        eprintln!("warm-moon: could not write {file_name}: {err}");
        return false;
    }

    let mut files: Vec<String> = settings
        .strv("dock-items")
        .iter()
        .map(|s| s.to_string())
        .collect();
    if !files.contains(&file_name) {
        files.push(file_name);
    }
    let refs: Vec<&str> = files.iter().map(|s| s.as_str()).collect();
    let _ = settings.set_strv("dock-items", refs);
    true
}

/// Restarts Warm Moon so settings that are only read at startup (the gap and
/// colour overrides, theme changes) take effect.
pub(crate) fn restart_dock() {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(err) => {
            eprintln!("warm-moon: restart failed: {err}");
            return;
        }
    };

    match std::process::Command::new(exe)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        Ok(_) => std::process::exit(0),
        Err(err) => eprintln!("warm-moon: restart failed: {err}"),
    }
}

fn start_click(
    st: &Rc<RefCell<State>>,
    index: usize,
    kind: ClickAnimation,
    now: Instant,
) {
    let mut state = st.borrow_mut();
    if let Some(item) = state.items.get_mut(index) {
        item.anim.click = kind;
        item.anim.last_clicked = now;
    }
}

/// Performs Plank's left-click action: focus/minimise a running application,
/// or launch it when it has no windows. Used by the release handler so that
/// dragging can take over the same press.
fn activate_item(
    st: &Rc<RefCell<State>>,
    wm: Option<&WindowManager>,
    index: usize,
    control: bool,
    now: Instant,
) {
    let classes = {
        let state = st.borrow();
        match state.items.get(index) {
            Some(item) => item.launcher.wm_classes.clone(),
            None => return,
        }
    };

    let already_active = !control
        && wm.map(|wm| wm.is_active_matching(&classes))
            .unwrap_or(false);
    let activated = !control
        && !already_active
        && wm.map(|wm| wm.activate_all_matching(&classes))
            .unwrap_or(false);

    if already_active {
        if let Some(wm) = wm {
            wm.minimize_matching(&classes);
        }
        start_click(st, index, ClickAnimation::Darken, now);
    } else if activated {
        start_click(st, index, ClickAnimation::Darken, now);
    } else {
        {
            let state = st.borrow();
            if let Some(item) = state.items.get(index) {
                item.launcher.launch();
            }
        }
        start_click(st, index, ClickAnimation::Bounce, now);
    }
}

/// Writes the pinned items' current order back to the `dock-items` list. Any
/// entries that failed to load are kept at the end so a reorder never drops
/// them from the user's settings.
fn store_item_order(st: &Rc<RefCell<State>>) {
    let (mut ordered, settings) = {
        let state = st.borrow();
        let ordered: Vec<String> = state
            .items
            .iter()
            .take(state.pinned_len)
            .map(|item| item.file_name.clone())
            .filter(|file| !file.is_empty())
            .collect();
        (ordered, state.prefs.settings.clone())
    };

    let current: Vec<String> = settings
        .strv("dock-items")
        .iter()
        .map(|s| s.to_string())
        .collect();

    // Entries that failed to load stay at the end so a reorder never drops
    // them from the user's settings.
    for file in &current {
        if !ordered.contains(file) {
            ordered.push(file.clone());
        }
    }

    if ordered == current {
        return;
    }

    let refs: Vec<&str> = ordered.iter().map(|s| s.as_str()).collect();
    let _ = settings.set_strv("dock-items", refs);
}

/// Recomputes the running flags in place; returns true if they changed.
fn refresh_running(st: &Rc<RefCell<State>>, wm: Option<&WindowManager>) -> bool {
    let mut state = st.borrow_mut();
    let flags = running_flags(wm, &state.items);
    if flags != state.running {
        state.running = flags;
        true
    } else {
        false
    }
}

/// Removes an item from the dock: deletes its `.dockitem` file and drops it
/// from the `dock-items` GSettings list (which triggers a reload).
pub(crate) fn remove_item(st: &Rc<RefCell<State>>, index: usize) {
    let (name, file, settings) = {
        let state = st.borrow();
        match state.items.get(index) {
            Some(item) => (
                state.name.clone(),
                item.file_name.clone(),
                state.prefs.settings.clone(),
            ),
            None => return,
        }
    };

    let path = launchers_dir(&name).join(&file);
    if let Err(err) = std::fs::remove_file(&path) {
        eprintln!("warm-moon: could not remove {}: {}", path.display(), err);
    }

    let remaining: Vec<String> = settings
        .strv("dock-items")
        .iter()
        .map(|s| s.to_string())
        .filter(|f| f != &file)
        .collect();
    let refs: Vec<&str> = remaining.iter().map(|s| s.as_str()).collect();
    let _ = settings.set_strv("dock-items", refs);
}

thread_local! {
    /// GTK does not take a reference on the menu when it is popped up, so keep
    /// the live menu here for as long as it may still be on screen.
    static LIVE_MENU: RefCell<Option<gtk::Menu>> = const { RefCell::new(None) };

    /// The first dock's state and drawing area. The bar has no dock of its
    /// own, so its right-click menu borrows these to open the settings window
    /// with a live preview.
    static PRIMARY_DOCK: RefCell<Option<(Rc<RefCell<State>>, gtk::DrawingArea)>> =
        const { RefCell::new(None) };
}

/// The dock whose settings the bar opens, if a dock is running.
pub(crate) fn primary_dock() -> Option<(Rc<RefCell<State>>, gtk::DrawingArea)> {
    PRIMARY_DOCK.with(|slot| slot.borrow().clone())
}

/// Builds the context menu for one dock item, following Plank's
/// `ApplicationDockItem.get_menu_items`:
///
/// 1. "Keep in Dock" (unchecking it removes the item, as `pin_item` does)
/// 2. "Close" / "Close All" when the app has windows
/// 3. the launcher's own FDO desktop actions (New Window, Preferences, …)
/// 4. one entry per window when there is more than one
fn show_context_menu(
    st: Rc<RefCell<State>>,
    wm: Option<Rc<WindowManager>>,
    index: usize,
    ev: &gdk::EventButton,
    area: gtk::DrawingArea,
) {
    let (locked, top, classes, action_names, app_name, transient) = {
        let state = st.borrow();
        let Some(item) = state.items.get(index) else {
            return;
        };
        (
            state.prefs.lock_items(),
            state.position == Position::Top,
            item.launcher.wm_classes.clone(),
            item.launcher
                .actions
                .iter()
                .map(|a| a.name.clone())
                .collect::<Vec<_>>(),
            item.launcher.name.clone(),
            item.transient,
        )
    };

    let windows = wm
        .as_deref()
        .map(|wm| wm.windows_for(&classes))
        .unwrap_or_default();

    let menu = gtk::Menu::new();
    let mut entries: Vec<gtk::MenuItem> = Vec::new();

    // 1. Keep in Dock. Pinned items start checked (unchecking removes them,
    //    like Plank's pin_item()); transient items start unchecked and are
    //    pinned when checked.
    if !locked {
        let keep = gtk::CheckMenuItem::with_mnemonic("_Keep in Dock");
        keep.set_active(!transient);
        if transient {
            let st = st.clone();
            keep.connect_toggled(move |item| {
                if item.is_active() {
                    pin_item(&st, index);
                }
            });
        } else {
            let st = st.clone();
            keep.connect_toggled(move |item| {
                if !item.is_active() {
                    remove_item(&st, index);
                }
            });
        }
        entries.push(keep.upcast());
    }

    // 2. Close / Close All.
    if !windows.is_empty() {
        let label = if windows.len() > 1 {
            "_Close All"
        } else {
            "_Close"
        };
        let close = gtk::MenuItem::with_mnemonic(label);
        {
            let st = st.clone();
            let wm = wm.clone();
            close.connect_activate(move |_| {
                let Ok(state) = st.try_borrow() else {
                    return;
                };
                if let Some(item) = state.items.get(index) {
                    if let Some(wm) = wm.as_deref() {
                        wm.close_matching(&item.launcher.wm_classes);
                    }
                }
            });
        }
        entries.push(close.upcast());
    }

    // 3. The launcher's desktop actions, under a separator like Plank's.
    if !action_names.is_empty() {
        if !entries.is_empty() {
            entries.push(gtk::SeparatorMenuItem::new().upcast());
        }
        for (action_index, name) in action_names.iter().enumerate() {
            let action = gtk::MenuItem::with_mnemonic(name);
            let st = st.clone();
            action.connect_activate(move |_| {
                let Ok(state) = st.try_borrow() else {
                    return;
                };
                if let Some(item) = state.items.get(index) {
                    if let Some(action) = item.launcher.actions.get(action_index) {
                        item.launcher.launch_action(action);
                    }
                }
            });
            entries.push(action.upcast());
        }
    }

    // 4. One entry per window, active one insensitive, when there are several.
    if windows.len() > 1 {
        if !entries.is_empty() {
            entries.push(gtk::SeparatorMenuItem::new().upcast());
        }
        let app_name = app_name.as_str();
        for window in windows {
            if window.transient {
                continue;
            }
            let title = shorten_window_name(
                window.name.as_deref().unwrap_or("Window"),
                app_name,
            );
            let entry = gtk::MenuItem::with_label(&title);
            if window.active {
                entry.set_sensitive(false);
            } else {
                let wm = wm.clone();
                let xid = window.win;
                entry.connect_activate(move |_| {
                    if let Some(wm) = wm.as_deref() {
                        wm.activate_xid(xid);
                    }
                });
            }
            entries.push(entry.upcast());
        }
    }

    // Plank reverses the menu for a top-positioned dock.
    if top {
        entries.reverse();
    }

    // Always offer the dock settings from an application menu too, since a
    // busy dock can leave little background to right-click on.
    if !entries.is_empty() {
        entries.push(gtk::SeparatorMenuItem::new().upcast());
    }
    let settings_item = gtk::MenuItem::with_label("Dock Settings…");
    {
        let st = st.clone();
        let area = area.clone();
        settings_item.connect_activate(move |_| {
            settings::open_settings(st.clone(), area.clone());
        });
    }
    entries.push(settings_item.upcast());

    for entry in &entries {
        menu.append(entry);
    }

    crate::settings::theme_menu(&menu);
    menu.show_all();
    LIVE_MENU.with(|slot| {
        if let Some(old) = slot.borrow_mut().replace(menu.clone()) {
            old.popdown();
        }
    });
    menu.popup_at_pointer(Some(&**ev));
}

/// Strips the application name off a window title, as Plank's
/// `shorten_window_name` does ("YouTube — Mozilla Firefox" → "YouTube").
fn shorten_window_name(window: &str, app_name: &str) -> String {
    let separators = [" - ", " — ", " – ", ": "];
    let mut tokens: Vec<&str> = app_name
        .split([' ', '-', '–'])
        .filter(|token| token.chars().count() >= 3)
        .collect();
    tokens.push(app_name);

    for token in tokens {
        let token = token.trim();
        if token.chars().count() < 3 {
            continue;
        }
        for separator in separators {
            let prefix = format!("{token}{separator}");
            if let Some(head) = window.get(..prefix.len()) {
                if head.eq_ignore_ascii_case(&prefix) {
                    return window[prefix.len()..].to_string();
                }
            }
            let suffix = format!("{separator}{token}");
            if window.len() > suffix.len() {
                if let Some(tail) = window.get(window.len() - suffix.len()..) {
                    if tail.eq_ignore_ascii_case(&suffix) {
                        return window[..window.len() - suffix.len()].to_string();
                    }
                }
            }
        }
    }

    window.to_string()
}

/// Icons are loaded at a higher resolution than they are drawn at, so that
/// zooming scales them down instead of up (which is what makes them blurry).
fn icon_render_size(prefs: &DockPreferences) -> i32 {
    let icon = prefs.icon_size();
    if prefs.zoom_enabled() {
        let zoomed = (icon as f64 * prefs.zoom_percent() as f64 / 100.0).ceil() as i32;
        (zoomed * 2).clamp(icon, 256)
    } else {
        icon
    }
}

/// Marks the dock item whose application owns the window manager's active
/// window. Returns true when any item's active state changed.
fn apply_active(items: &mut [DockItem], wm: Option<&WindowManager>) -> bool {
    let Some(wm) = wm else {
        return false;
    };
    let active = wm.active_window_identity();
    let now = Instant::now();
    let mut changed = false;

    for item in items {
        let is_active = active
            .as_ref()
            .map(|((instance, class), _)| {
                item.launcher
                    .wm_classes
                    .iter()
                    .any(|c| crate::x11wm::class_matches(c, instance, class))
            })
            .unwrap_or(false);
        if item.anim.active != is_active {
            item.anim.active = is_active;
            item.anim.last_active = now;
            changed = true;
        }
    }

    changed
}

fn refresh_active(st: &Rc<RefCell<State>>, wm: Option<&WindowManager>) -> bool {
    let mut state = st.borrow_mut();
    apply_active(&mut state.items, wm)
}

fn load_icons(items: &[DockItem], size: i32) -> Vec<Option<Pixbuf>> {
    items
        .iter()
        .map(|item| {
            let icon = load_icon(&item.launcher.icon_name, size);
            if icon.is_none() {
                eprintln!(
                    "warm-moon: no icon for `{}` (Icon={})",
                    item.launcher.name, item.launcher.icon_name
                );
            }
            icon
        })
        .collect()
}

fn monitor_workarea() -> (i32, i32, i32, i32) {
    if let Some(display) = gdk::Display::default() {
        let monitor = display
            .primary_monitor()
            .or_else(|| display.monitor(0));
        if let Some(monitor) = monitor {
            let wa = monitor.workarea();
            return (wa.x(), wa.y(), wa.width(), wa.height());
        }
    }
    (0, 0, 1920, 1080)
}

fn pointer_position() -> Option<(i32, i32)> {
    let display = gdk::Display::default()?;
    let seat = display.default_seat()?;
    let device = seat.pointer()?;
    let (_screen, x, y) = device.position();
    Some((x, y))
}

/// Plank's `PositionManager.get_cursor_region`: the area the pointer can use
/// to reach the dock. While the dock hides, it shrinks towards the screen edge
/// and ends up as a one pixel line flush with that edge, exactly like Plank.
/// Returned in screen coordinates.
fn cursor_rect(
    position: Position,
    bg: (i32, i32, i32, i32),
    hide_progress: f64,
) -> (i32, i32, i32, i32) {
    let (bx, by, bw, bh) = bg;
    let visible = (1.0 - hide_progress).clamp(0.0, 1.0);
    let bw = bw.max(1);
    let bh = bh.max(1);

    match position {
        Position::Bottom => {
            let hh = ((bh as f64 * visible).round() as i32).max(1);
            (bx, by + bh - hh, bw, hh)
        }
        Position::Top => {
            let hh = ((bh as f64 * visible).round() as i32).max(1);
            (bx, by, bw, hh)
        }
        Position::Left => {
            let ww = ((bw as f64 * visible).round() as i32).max(1);
            (bx, by, ww, bh)
        }
        Position::Right => {
            let ww = ((bw as f64 * visible).round() as i32).max(1);
            (bx + bw - ww, by, ww, bh)
        }
    }
}

fn pointer_inside(st: &Rc<RefCell<State>>) -> bool {
    let (px, py) = match pointer_position() {
        Some(p) => p,
        None => return true,
    };
    let now = Instant::now();
    let s = st.borrow();
    let geo = layout::geometry(s.position, s.offset, &s.layout, s.workarea, s.edge_gap);
    let hide_progress = s.hide_progress(now);
    let (mut x, mut y, mut w, mut h) = cursor_rect(
        s.position,
        (geo.bg_shown_x, geo.bg_shown_y, geo.bg_w, geo.bg_h),
        hide_progress,
    );

    // With a screen gap the dock is inset from its edge, but autohide still has
    // to trigger at the edge and must not hide while the cursor is in the gap
    // between the dock and that edge. The pointer is polled globally, so the
    // probe region can reach past the dock window out to the screen edge even
    // though the window's input shape cannot.
    let (wx, wy, ww, wh) = s.workarea;
    match s.position {
        Position::Bottom => {
            let edge = wy + wh;
            if y + h < edge {
                h = edge - y;
            }
        }
        Position::Top => {
            if y > wy {
                h += y - wy;
                y = wy;
            }
        }
        Position::Left => {
            if x > wx {
                w += x - wx;
                x = wx;
            }
        }
        Position::Right => {
            let edge = wx + ww;
            if x + w < edge {
                w = edge - x;
            }
        }
    }

    if px >= x && px < x + w && py >= y && py < y + h {
        return true;
    }

    // Plank also extends the cursor region over the zoomed hovered item, so
    // moving onto the enlarged icon does not start hiding the dock. This only
    // applies while the dock is shown; a stale hover must not keep it out.
    if s.shown && s.prefs.zoom_enabled() {
        if let Some(index) = s.hover {
            let origin = (
                geo.shown_x as f64
                    + (geo.hidden_x - geo.shown_x) as f64 * hide_progress,
                geo.shown_y as f64
                    + (geo.hidden_y - geo.shown_y) as f64 * hide_progress,
            );
            let frame = s.frame(now);
            if let Some(item) = frame.items.iter().find(|item| item.index == index) {
                let half = item.draw_size / 2.0 + frame.item_pad / 2.0 + 2.0;
                let rx = origin.0 + item.center_x - half;
                let ry = origin.1 + item.center_y - half;
                let side = half * 2.0;
                if (px as f64) >= rx
                    && (px as f64) < rx + side
                    && (py as f64) >= ry
                    && (py as f64) < ry + side
                {
                    return true;
                }
            }
        }
    }

    false
}

/// The window's input shape, in window coordinates. It is the same region as
/// `cursor_rect`, translated by the window's current position, so the dock can
/// only be clicked where it is actually reachable.
fn input_region(
    frame: &Frame,
    hover: Option<usize>,
    cursor: (i32, i32, i32, i32),
    origin: (i32, i32),
) -> (gtk::cairo::Region, (i32, i32, i32, i32, i32, i32, i32, i32)) {
    use gtk::cairo::{RectangleInt, Region};

    let x = cursor.0 - origin.0;
    let y = cursor.1 - origin.1;
    let w = cursor.2.max(1);
    let h = cursor.3.max(1);

    let region = Region::create_rectangle(&RectangleInt::new(x, y, w, h));

    let mut hx = 0;
    let mut hy = 0;
    let mut hw = 0;
    let mut hh = 0;
    if let Some(index) = hover {
        if let Some(item) = frame.items.iter().find(|item| item.index == index) {
            let half = item.draw_size / 2.0 + frame.item_pad / 2.0 + 2.0;
            hx = (item.center_x - half).round() as i32;
            hy = (item.center_y - half).round() as i32;
            hw = (half * 2.0).round() as i32;
            hh = hw;
            let _ = region.union_rectangle(&RectangleInt::new(hx, hy, hw, hh));
        }
    }

    (region, (x, y, w, h, hx, hy, hw, hh))
}

/// The window's bounding shape: the dock background plus any icon that is
/// currently outside it (bounce/zoom). Without this, a compositor with
/// background blur blurs the transparent animation margin too, leaving a
/// blurred strip above the dock.
fn shape_region(frame: &Frame) -> gtk::cairo::Region {
    use gtk::cairo::{RectangleInt, Region};

    // The dock's drop shadow is painted by its own window behind this one (see
    // `render::draw_shadow_layer`), so this shape only covers the background
    // and the icons - including the bounce, or a jumping icon would be clipped.
    // The corner arcs are widened slightly because that is where Cairo's soft
    // edge needs the extra room; without it the compositor's background blur
    // slices through the antialiasing and the corners become a staircase.
    const CORNER_FRINGE: f64 = 0.3;

    let x0 = frame.bg_x.floor();
    let y0 = frame.bg_y.floor();
    let x1 = (frame.bg_x + frame.bg_w).ceil();
    let y1 = (frame.bg_y + frame.bg_h).ceil();
    let bx = x0 as i32;
    let by = y0 as i32;
    let bw = (x1 - x0).max(1.0) as i32;
    let bh = (y1 - y0).max(1.0) as i32;
    let max_radius = (bw.min(bh) as f64) / 2.0;
    let tl = frame.top_left.clamp(0.0, max_radius);
    let tr = frame.top_right.clamp(0.0, max_radius);
    let br = frame.bottom_right.clamp(0.0, max_radius);
    let bl = frame.bottom_left.clamp(0.0, max_radius);

    // A rounded rectangle as one-pixel horizontal strips. This is what makes
    // the compositor's background blur follow the dock's rounded corners
    // instead of showing a blurred square behind them.
    let strip = |row: i32| -> (f64, f64) {
        let yt = row as f64 + 0.5;
        let yb = bh as f64 - yt;
        let left_t = corner_inset(yt, tl);
        let right_t = corner_inset(yt, tr);
        let left_b = corner_inset(yb, bl);
        let right_b = corner_inset(yb, br);
        let left = (left_t.max(left_b) - CORNER_FRINGE).max(0.0);
        let right = (right_t.max(right_b) - CORNER_FRINGE).max(0.0);
        (
            bx as f64 + left,
            bx as f64 + bw as f64 - right,
        )
    };

    let (l0, r0) = strip(0);
    let x0 = l0.round() as i32;
    let x1 = r0.round() as i32;
    let region = Region::create_rectangle(&RectangleInt::new(x0, by, (x1 - x0).max(1), 1));
    for row in 1..bh.max(1) {
        let (l, r) = strip(row);
        let x0 = l.round() as i32;
        let x1 = r.round() as i32;
        if x1 > x0 {
            let _ = region.union_rectangle(&RectangleInt::new(x0, by + row, x1 - x0, 1));
        }
    }

    for item in &frame.items {
        let half = item.draw_size / 2.0 + 1.0;
        let rect = RectangleInt::new(
            (item.center_x - half).round() as i32,
            (item.center_y - half).round() as i32,
            (half * 2.0).round() as i32,
            (half * 2.0).round() as i32,
        );
        let _ = region.union_rectangle(&rect);
    }

    region
}

fn corner_inset(distance: f64, radius: f64) -> f64 {
    if radius <= 0.0 || distance >= radius {
        0.0
    } else {
        let d = radius - distance;
        radius - (radius * radius - d * d).max(0.0).sqrt()
    }
}

/// A cheap key describing the bounding shape, so it is only pushed to X when
/// it actually changes.
fn shape_key(frame: &Frame) -> u64 {
    let mut key: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |value: i32| {
        key ^= value as u32 as u64;
        key = key.wrapping_mul(0x0000_0100_0000_01b3);
    };

    mix(frame.bg_x.round() as i32);
    mix(frame.bg_y.round() as i32);
    mix(frame.bg_w.round() as i32);
    mix(frame.bg_h.round() as i32);
    for item in &frame.items {
        mix(item.center_x.round() as i32);
        mix(item.center_y.round() as i32);
        mix(item.draw_size.round() as i32);
    }
    key
}
