//! Warm Moon's top bar.
//!
//! It starts as a single full-width window with one widget: a row of
//! workspace indicators on the left. The rest of the shell will grow from
//! here, so the bar owns its own window and draws itself directly with Cairo,
//! the same way the dock does.

use std::cell::{Cell, RefCell};
use std::process::Command;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use gtk::cairo;
use gtk::gdk;
use gtk::prelude::*;

use crate::anim;
use crate::config::Config;
use crate::prefs::DockPreferences;
use crate::render;
use crate::theme::{DockTheme, Palette, Rgba};
use crate::window::effective_theme;
use crate::x11wm::WindowManager;

/// The bar height its metrics are drawn for. The setting can make the bar
/// taller or shorter, and the dots, glyphs, clock and gaps scale in proportion
/// with it, so the bar keeps the same look at any size.
pub const DEFAULT_HEIGHT: i32 = 34;
/// Bounds for the bar's height setting.
pub const MIN_HEIGHT: i32 = 22;
pub const MAX_HEIGHT: i32 = 80;
/// Default corner radius of the bar, matching the old fixed rounding.
pub const DEFAULT_RADIUS: f64 = 12.0;
/// Largest corner radius the settings slider offers.
pub const MAX_RADIUS: f64 = 40.0;
/// Window title, also used to find the window when reserving screen space.
const BAR_TITLE: &str = "Warm Moon Bar";
/// Title of the bar's shadow window. The dock's shadow window carries the same
/// title so a single `picom.conf` rule excludes both from blur and shadows.
const SHADOW_TITLE: &str = "Warm Moon shadow";
/// Room kept around the bar rectangle for its shadow band.
const SHADOW_PAD: i32 = crate::layout::SHADOW as i32;
/// Radius of a workspace dot.
const DOT_RADIUS: f64 = 5.0;
/// Gap between workspace dots.
const DOT_GAP: f64 = 10.0;
/// Left padding before the first workspace dot.
const DOT_PAD: f64 = 18.0;
/// Left and right padding inside the clock's short bar.
const CLOCK_PAD: f64 = DOT_PAD;
/// How far the pointer may land from a dot's centre and still hit it.
const DOT_HIT_PAD: f64 = 6.0;
/// How long the filled blob takes to slide between workspaces.
const SLIDE_MS: f64 = 360.0;
/// Point in the slide by which the liquid's head reaches the destination.
const GOO_LEAD: f64 = 0.66;
/// Point in the slide after which the liquid's tail starts draining in.
const GOO_TAIL_START: f64 = 0.34;
/// Fallback workspace count when the window manager does not report one.
const DEFAULT_WORKSPACES: u32 = 4;
// Nerd Font glyphs, copied from the eww bar's widgets and its wifi script.
const GLYPH_BLUETOOTH: &str = "\u{f00af}";
const GLYPH_VOLUME: &str = "\u{f057e}";
const GLYPH_VOLUME_MUTED: &str = "\u{f0e08}";
const GLYPH_ETHERNET: &str = "\u{f1483}";
const GLYPH_WIFI_OFF: &str = "\u{f092e}";
const GLYPH_WIFI_WEAK: &str = "\u{f091f}";
const GLYPH_WIFI_FAIR: &str = "\u{f0922}";
const GLYPH_WIFI_GOOD: &str = "\u{f0925}";
const GLYPH_WIFI_GREAT: &str = "\u{f0928}";
const GLYPH_WIFI_UNKNOWN: &str = "\u{f092f}";
const GLYPH_LOGOUT: &str = "\u{f0343}";
const GLYPH_REBOOT: &str = "\u{ead2}";
const GLYPH_SHUTDOWN: &str = "\u{23fb}";

/// Distance from the bar's right edge to the visible right edge of the shutdown
/// glyph. Eww's powerbar floated over the wallpaper, so it could sit closer;
/// on a filled bar the glyph needs to clear the rounded corner or it looks
/// pressed against the border.
const SIDE_INSET: f64 = 14.0;
/// The gaps below are between the glyphs' visible edges, not their layout
/// boxes: Nerd Font glyphs carry wide side bearings, so measuring boxes leaves
/// the icons looking much further apart than eww's do.
/// Visible gap between the wifi and shutdown glyphs.
const GAP_WIFI_POWER: f64 = 8.0;
/// Visible gap between the volume and wifi glyphs.
const GAP_VOLUME_WIFI: f64 = 8.0;
/// Visible gap between the bluetooth and volume glyphs.
const GAP_BLUETOOTH_VOLUME: f64 = 9.0;
/// Visible gap between the logout and reboot glyphs. Eww packs the two actions
/// together in its revealer, so this is tighter than the gap to the shutdown
/// glyph.
const GAP_POWER_ACTIONS: f64 = 8.0;
/// Visible gap between the reboot glyph and the shutdown glyph.
const GAP_ACTIONS_POWER: f64 = 10.0;
/// How long the power actions take to slide out from behind the power glyph.
const REVEAL_MS: f64 = 220.0;

/// Shell actions for the power glyph. The Wi-Fi, Bluetooth and volume glyphs
/// open Warm Moon's native control center instead of running eww scripts.
const CMD_SHUTDOWN: &str = "shutdown now";
const CMD_LOGOUT: &str = "xfce4-session-logout --logout -f";
const CMD_REBOOT: &str = "xfce4-session-logout --reboot -f";

thread_local! {
    /// The running bar, so the settings window can move it live.
    static CURRENT_BAR: RefCell<Option<Weak<BarView>>> = const { RefCell::new(None) };
}

/// Keep the bar's window and drawing area alive for as long as the shell runs.
pub struct Bar {
    _view: Rc<BarView>,
}

struct BarView {
    window: gtk::Window,
    area: gtk::DrawingArea,
    /// Separate window behind the bar that paints its drop shadow, the same way
    /// the dock does: picom would blur the band if it shared the bar's window.
    shadow_window: gtk::Window,
    shadow_area: gtk::DrawingArea,
    wm: Option<Rc<WindowManager>>,
    /// Full monitor rectangle the bar is laid out against.
    monitor: (i32, i32, i32, i32),
    height: Cell<i32>,
    /// Current distance from the top screen edge. Needed when the reserved
    /// strip has to be recomputed.
    vertical_gap: Cell<i32>,
    /// Current distance from the left and right screen edges.
    horizontal_gap: Cell<i32>,
    /// Live background opacity, shared with the settings window.
    opacity: Rc<Cell<f64>>,
    /// Whether the bar reserves screen space for itself.
    reserve: Cell<bool>,
    /// Extra pixels reserved below the bar.
    reserve_gap: Cell<i32>,
    /// Corner radius of the bar background and shadow, shared with the draw
    /// handlers.
    radius: Rc<Cell<f64>>,
    /// Whether the bar's drop shadow is painted.
    shadow: Rc<Cell<bool>>,
    /// Whether the bar is three short bars instead of one long one.
    split: Rc<Cell<bool>>,
    /// Live content state, needed to measure the short bars when shaping the
    /// window.
    shared: Shared,
    /// Live theme palette and geometry, shared with the draw handler.
    theme: Rc<RefCell<DockTheme>>,
}

/// Workspace state shared between the bar, its draw handler and the desktop
/// poller. The cells are separate from `BarView` so the draw closure does not
/// create a reference cycle through the area.
#[derive(Clone)]
struct Shared {
    count: Rc<Cell<u32>>,
    /// The workspace the bar considers active.
    current: Rc<Cell<u32>>,
    /// Start and end of the running blob slide, as floating dot indices.
    from: Rc<Cell<f64>>,
    to: Rc<Cell<f64>>,
    start: Rc<Cell<Option<Instant>>>,
    /// The clock text in the middle of the bar, refreshed once a second.
    clock: Rc<RefCell<String>>,
    /// Clickable rectangle of the clock/date in the last draw, in window
    /// coordinates. It opens the calendar.
    clock_rect: Rc<Cell<Option<(f64, f64, f64, f64)>>>,
    /// Font description for the clock, taken from GTK so it matches the rest
    /// of the desktop (and therefore the eww bar's clock).
    font: Rc<String>,
    /// Clickable glyph rectangles from the last draw, used for hovering and
    /// clicking. The layout needs a Cairo context, so the draw pass records it.
    side: Rc<RefCell<Vec<SideRect>>>,
    /// Glyph under the pointer, if any.
    hover: Rc<Cell<Option<Side>>>,
    /// Workspace dot under the pointer, if any.
    dot_hover: Rc<Cell<Option<u32>>>,
    /// Wifi glyph, polled off the main loop because `nmcli` is slow.
    wifi: Rc<Cell<&'static str>>,
    /// Whether the mixer is muted, which swaps the volume glyph.
    muted: Rc<Cell<bool>>,
    /// Start, from and to of the power actions' slide.
    reveal_from: Rc<Cell<f64>>,
    reveal_to: Rc<Cell<f64>>,
    reveal_start: Rc<Cell<Option<Instant>>>,
}

/// One glyph in the bar's right-hand row.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Bluetooth,
    Volume,
    Wifi,
    Power,
    Logout,
    Reboot,
}

/// Where a glyph was drawn, for hit testing.
#[derive(Clone, Copy)]
struct SideRect {
    item: Side,
    x: f64,
    width: f64,
}

/// A snapshot of the blob for one frame.
enum Blob {
    /// Resting on a dot.
    Idle(f64),
    /// Sliding from a dot to another, with `p` in 0..1.
    Moving { from: f64, to: f64, p: f64 },
}

impl Shared {
    fn new(current: u32, count: u32, font: String) -> Self {
        let index = f64::from(current);
        Self {
            count: Rc::new(Cell::new(count)),
            current: Rc::new(Cell::new(current)),
            from: Rc::new(Cell::new(index)),
            to: Rc::new(Cell::new(index)),
            start: Rc::new(Cell::new(None)),
            clock: Rc::new(RefCell::new(clock_text())),
            clock_rect: Rc::new(Cell::new(None)),
            font: Rc::new(font),
            side: Rc::new(RefCell::new(Vec::new())),
            hover: Rc::new(Cell::new(None)),
            dot_hover: Rc::new(Cell::new(None)),
            wifi: Rc::new(Cell::new(GLYPH_WIFI_UNKNOWN)),
            muted: Rc::new(Cell::new(mixer_muted())),
            reveal_from: Rc::new(Cell::new(0.0)),
            reveal_to: Rc::new(Cell::new(0.0)),
            reveal_start: Rc::new(Cell::new(None)),
        }
    }

    /// Blob position for this frame, eased towards the active workspace.
    fn position(&self) -> f64 {
        match self.frame() {
            Blob::Idle(position) => position,
            Blob::Moving { from, to, p } => from + (to - from) * anim::ease_in_out_cubic(p),
        }
    }

    /// The blob's state right now. Clears the slide once it has finished, so
    /// the bar can go idle.
    fn frame(&self) -> Blob {
        let Some(start) = self.start.get() else {
            return Blob::Idle(self.to.get());
        };
        let progress = anim::progress(Instant::now(), start, SLIDE_MS);
        if progress >= 1.0 {
            self.start.set(None);
            Blob::Idle(self.to.get())
        } else {
            Blob::Moving {
                from: self.from.get(),
                to: self.to.get(),
                p: progress,
            }
        }
    }

    fn animating(&self) -> bool {
        self.start.get().is_some() || self.reveal_start.get().is_some()
    }

    /// True while the power actions are sliding in or out, which changes the
    /// width of the right-hand short bar.
    fn reveal_animating(&self) -> bool {
        self.reveal_start.get().is_some()
    }

    /// How far the power actions are revealed, 0 (hidden) to 1 (fully out),
    /// eased between the two.
    fn reveal(&self) -> f64 {
        match self.reveal_start.get() {
            None => self.reveal_to.get(),
            Some(start) => {
                let progress = anim::progress(Instant::now(), start, REVEAL_MS);
                if progress >= 1.0 {
                    self.reveal_start.set(None);
                    self.reveal_to.get()
                } else {
                    let from = self.reveal_from.get();
                    let to = self.reveal_to.get();
                    from + (to - from) * anim::ease_in_out_cubic(progress)
                }
            }
        }
    }

    /// Starts revealing or hiding the power actions, from wherever the slide
    /// currently is.
    fn set_reveal(&self, open: bool) {
        let target = if open { 1.0 } else { 0.0 };
        if self.reveal_to.get() == target {
            return;
        }
        self.reveal_from.set(self.reveal());
        self.reveal_to.set(target);
        self.reveal_start.set(Some(Instant::now()));
    }

    /// Slides the filled blob to `index` and marks that workspace active.
    fn switch_to(&self, index: u32) {
        let index = index.min(self.count.get().saturating_sub(1));
        let from = self.position();
        self.current.set(index);
        self.from.set(from);
        self.to.set(f64::from(index));
        self.start.set(Some(Instant::now()));
    }

    /// Moves the blob without animating, e.g. when desktops disappear.
    fn jump_to(&self, index: u32) {
        let index = index.min(self.count.get().saturating_sub(1));
        self.current.set(index);
        self.from.set(f64::from(index));
        self.to.set(f64::from(index));
        self.start.set(None);
    }
}

/// Updates the bar's background opacity from the settings window. A no-op
/// before the bar exists.
pub fn set_opacity(opacity: f64) {
    CURRENT_BAR.with(|slot| {
        let view = slot.borrow().as_ref().and_then(Weak::upgrade);
        if let Some(view) = view {
            view.opacity.set(opacity.clamp(0.0, 1.0));
            view.area.queue_draw();
            view.shadow_area.queue_draw();
        }
    });
}

/// Replaces the bar's theme after a palette edit, redrawing the bar with the
/// new colours. A no-op before the bar exists.
pub fn refresh_theme(theme: &DockTheme) {
    CURRENT_BAR.with(|slot| {
        let view = slot.borrow().as_ref().and_then(Weak::upgrade);
        if let Some(view) = view {
            *view.theme.borrow_mut() = theme.clone();
            view.area.queue_draw();
            view.shadow_area.queue_draw();
        }
    });
}

/// Re-reads the default audio sink's mute state after the control center
/// changes the sound output, so the volume glyph stays in step.
pub fn refresh_audio_state() {
    CURRENT_BAR.with(|slot| {
        let view = slot.borrow().as_ref().and_then(Weak::upgrade);
        if let Some(view) = view {
            let muted = mixer_muted();
            if view.shared.muted.get() != muted {
                view.shared.muted.set(muted);
                view.area.queue_draw();
                if view.split.get() {
                    view.apply_shape();
                    view.shadow_area.queue_draw();
                }
            }
        }
    });
}

/// Turns the bar's screen-space reservation on or off from the settings
/// window. A no-op before the bar exists.
pub fn set_reserve(reserve: bool) {
    CURRENT_BAR.with(|slot| {
        let view = slot.borrow().as_ref().and_then(Weak::upgrade);
        if let Some(view) = view {
            view.reserve.set(reserve);
            view.refresh_reserve();
        }
    });
}

/// Sets the extra reserved space below the bar from the settings window. A
/// no-op before the bar exists.
pub fn set_reserve_gap(gap: i32) {
    CURRENT_BAR.with(|slot| {
        let view = slot.borrow().as_ref().and_then(Weak::upgrade);
        if let Some(view) = view {
            view.reserve_gap.set(gap.max(0));
            view.refresh_reserve();
        }
    });
}

/// Moves and resizes the bar from the settings window. A no-op before the bar
/// exists.
pub fn set_gaps(vertical: i32, horizontal: i32) {
    CURRENT_BAR.with(|slot| {
        let view = slot.borrow().as_ref().and_then(Weak::upgrade);
        if let Some(view) = view {
            view.apply_gaps(vertical, horizontal);
        }
    });
}

/// Sets the bar's corner radius from the settings window. A no-op before the
/// bar exists.
pub fn set_radius(radius: f64) {
    CURRENT_BAR.with(|slot| {
        let view = slot.borrow().as_ref().and_then(Weak::upgrade);
        if let Some(view) = view {
            view.radius.set(radius.clamp(0.0, 60.0));
            view.apply_shape();
            view.area.queue_draw();
            view.shadow_area.queue_draw();
        }
    });
}

/// Turns the bar's drop shadow on or off from the settings window. A no-op
/// before the bar exists.
pub fn set_shadow(shadow: bool) {
    CURRENT_BAR.with(|slot| {
        let view = slot.borrow().as_ref().and_then(Weak::upgrade);
        if let Some(view) = view {
            view.shadow.set(shadow);
            view.shadow_area.queue_draw();
        }
    });
}

/// Chooses between one full-width bar and three short bars (workspace, clock,
/// status). A no-op before the bar exists.
pub fn set_split(split: bool) {
    CURRENT_BAR.with(|slot| {
        let view = slot.borrow().as_ref().and_then(Weak::upgrade);
        if let Some(view) = view {
            view.split.set(split);
            view.apply_shape();
            view.area.queue_draw();
            view.shadow_area.queue_draw();
        }
    });
}

/// Re-measures the split bars when their content changes width, so the window
/// shape and shadow follow the pills. No-op for a single long bar.
fn refresh_split_layout() {
    CURRENT_BAR.with(|slot| {
        let view = slot.borrow().as_ref().and_then(Weak::upgrade);
        if let Some(view) = view {
            if view.split.get() {
                view.apply_shape();
                view.shadow_area.queue_draw();
            }
        }
    });
}

/// Sets the bar's height from the settings window. A no-op before the bar
/// exists.
pub fn set_height(height: i32) {
    CURRENT_BAR.with(|slot| {
        let view = slot.borrow().as_ref().and_then(Weak::upgrade);
        if let Some(view) = view {
            view.apply_height(height);
        }
    });
}

impl Bar {
    pub fn new(wm: Option<Rc<WindowManager>>) -> Option<Self> {
        let config = Config::load();
        let theme = Rc::new(RefCell::new(bar_theme()));
        let opacity = Rc::new(Cell::new(config.opacity));
        let reserve = config.bar_reserve.unwrap_or(true);
        let reserve_gap = config.bar_reserve_gap.unwrap_or(0.0).round().max(0.0) as i32;
        let vertical_gap = config.bar_vertical_gap.unwrap_or(0.0).round().max(0.0) as i32;
        let horizontal_gap = config.bar_horizontal_gap.unwrap_or(0.0).round().max(0.0) as i32;
        let radius = Rc::new(Cell::new(config.bar_radius.unwrap_or(DEFAULT_RADIUS).clamp(0.0, 60.0)));
        let shadow = Rc::new(Cell::new(config.bar_shadow.unwrap_or(true)));
        let split = Rc::new(Cell::new(config.bar_split.unwrap_or(false)));

        let monitor = monitor_rect();
        let height = config
            .bar_height
            .unwrap_or(f64::from(DEFAULT_HEIGHT))
            .round()
            .clamp(f64::from(MIN_HEIGHT), f64::from(MAX_HEIGHT)) as i32;
        let width = (monitor.2 - horizontal_gap * 2).max(1);

        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        window.set_decorated(false);
        // The bar is resized programmatically when the horizontal gap changes.
        // A GtkWindow is only allowed to actually resize when it is resizable;
        // with no decorations and a Dock hint the user still cannot drag it.
        window.set_resizable(true);
        window.set_skip_taskbar_hint(true);
        window.set_skip_pager_hint(true);
        // No keep-above: xfwm4 puts a plain Dock window in its dock layer,
        // which is above normal windows but below the fullscreen layer, so a
        // fullscreen video covers the bar the way it covers the eww bar. Asking
        // for keep-above moves it to the above-dock layer, which sits on top of
        // fullscreen windows as well.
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
        window.set_title(BAR_TITLE);
        window.set_default_size(width, height);
        window.move_(monitor.0 + horizontal_gap, monitor.1 + vertical_gap);

        let area = gtk::DrawingArea::new();
        area.set_size_request(width, height);
        area.add_events(
            gdk::EventMask::BUTTON_PRESS_MASK
                | gdk::EventMask::POINTER_MOTION_MASK
                | gdk::EventMask::LEAVE_NOTIFY_MASK,
        );
        window.add(&area);

        // The bar's shadow lives in its own window behind it, with a band of
        // room around the bar for the shadow. It is excluded from picom's blur
        // and shadows by title in `picom.conf`, and the padding keeps picom's
        // rounding of the window's own corners away from the painted band.
        let shadow_window = gtk::Window::new(gtk::WindowType::Toplevel);
        shadow_window.set_decorated(false);
        shadow_window.set_resizable(false);
        shadow_window.set_skip_taskbar_hint(true);
        shadow_window.set_skip_pager_hint(true);
        // Same layer as the bar, mapped just before it, so it stays behind the
        // bar and goes behind a fullscreen video with it.
        shadow_window.set_accept_focus(false);
        shadow_window.set_focus_on_map(false);
        shadow_window.set_type_hint(gdk::WindowTypeHint::Dock);
        shadow_window.set_app_paintable(true);
        shadow_window.stick();
        if let Some(screen) = gtk::prelude::WidgetExt::screen(&shadow_window) {
            if let Some(visual) = screen.rgba_visual() {
                shadow_window.set_visual(Some(&visual));
            }
        }
        shadow_window.set_title(SHADOW_TITLE);
        shadow_window
            .set_default_size(width + 2 * SHADOW_PAD, height + 2 * SHADOW_PAD);
        shadow_window.move_(
            monitor.0 + horizontal_gap - SHADOW_PAD,
            monitor.1 + vertical_gap - SHADOW_PAD,
        );

        let shadow_area = gtk::DrawingArea::new();
        shadow_area.set_size_request(width + 2 * SHADOW_PAD, height + 2 * SHADOW_PAD);
        shadow_window.add(&shadow_area);

        let current = wm
            .as_deref()
            .and_then(|wm| wm.current_desktop())
            .unwrap_or(0);
        let count = wm
            .as_deref()
            .and_then(|wm| wm.desktop_count())
            .unwrap_or(DEFAULT_WORKSPACES)
            .clamp(1, 16);
        let shared = Shared::new(current.min(count - 1), count, gtk_font_name(&window));

        {
            let opacity = opacity.clone();
            let radius = radius.clone();
            let shadow = shadow.clone();
            let split = split.clone();
            let shared = shared.clone();
            shadow_area.connect_draw(move |area, cr| {
                let w = f64::from((area.allocated_width() - 2 * SHADOW_PAD).max(1));
                let h = f64::from((area.allocated_height() - 2 * SHADOW_PAD).max(1));
                render::clear_bar_shadow(cr);
                if shadow.get() {
                    let pad = f64::from(SHADOW_PAD);
                    let radius = radius.get();
                    let opacity = opacity.get();
                    if split.get() {
                        let layout = split_layout(cr, w, h, &shared.font, &shared);
                        for pill in [layout.left, layout.center, layout.right] {
                            if pill.w > 1.0 {
                                render::draw_bar_shadow_at(
                                    cr,
                                    pad + pill.x,
                                    pad,
                                    pill.w,
                                    h,
                                    radius,
                                    opacity,
                                );
                            }
                        }
                    } else {
                        render::draw_bar_shadow_at(cr, pad, pad, w, h, radius, opacity);
                    }
                }
                glib::Propagation::Proceed
            });
        }

        {
            let shared = shared.clone();
            let theme = theme.clone();
            let opacity = opacity.clone();
            let radius = radius.clone();
            let split = split.clone();
            area.connect_draw(move |area, cr| {
                let theme = theme.borrow();
                draw(
                    cr,
                    f64::from(area.allocated_width()),
                    f64::from(area.allocated_height()),
                    &theme,
                    opacity.get(),
                    radius.get(),
                    split.get(),
                    &shared,
                );
                glib::Propagation::Proceed
            });
        }

        // Clicking a dot switches to that workspace. The blob starts sliding at
        // once; the desktop poller then confirms the change and only fixes the
        // state if the window manager refused it. The status glyphs open Warm
        // Moon's native control center on the matching section (Wi-Fi,
        // Bluetooth or sound), while the power glyphs keep their shell actions.
        // Right-clicking the bar opens its settings menu, except on the volume
        // glyph, which opens the control center's sound section.
        {
            let shared = shared.clone();
            let redraw = area.clone();
            let wm = wm.clone();
            area.connect_button_press_event(move |area, event| {
                let (x, y) = event.position();
                let scale =
                    f64::from(area.allocated_height()) / f64::from(DEFAULT_HEIGHT);

                if event.button() == 3 {
                    crate::calendar::close();
                    if matches!(side_at(&shared, x), Some(Side::Volume)) {
                        let anchor = side_anchor(&shared, Side::Volume, area);
                        crate::control::toggle(area, anchor, crate::control::Section::Sound);
                    } else {
                        crate::control::close();
                        crate::settings::show_bar_menu(event);
                    }
                    return glib::Propagation::Stop;
                }

                // Only a left click activates anything. Without this, a
                // middle click or a scroll wheel over a glyph would run its
                // command too (and scrolling over the power glyph would shut
                // the machine down).
                if event.button() != 1 {
                    return glib::Propagation::Proceed;
                }

                let clock_rect = shared.clock_rect.get();
                let on_clock = clock_rect.is_some_and(|(cx, cy, cw, ch)| {
                    x >= cx && x <= cx + cw && y >= cy && y <= cy + ch
                });
                // Clicking anywhere else in the bar while the calendar is
                // open closes it and still performs the bar action.
                if !on_clock {
                    crate::calendar::close();
                }

                if let Some(index) = dot_at(x, scale, shared.count.get()) {
                    crate::control::close();
                    if index != shared.current.get() {
                        if let Some(wm) = wm.as_deref() {
                            wm.set_current_desktop(index);
                        }
                        shared.switch_to(index);
                        redraw.queue_draw();
                    }
                    return glib::Propagation::Stop;
                }

                if on_clock {
                    crate::control::close();
                    if let Some((cx, cy, cw, ch)) = clock_rect {
                        let pointing = gdk::Rectangle::new(
                            cx.round() as i32,
                            cy.round() as i32,
                            cw.round() as i32,
                            ch.round() as i32,
                        );
                        crate::calendar::toggle(area, pointing);
                    }
                    return glib::Propagation::Stop;
                }

                let Some(item) = side_at(&shared, x) else {
                    crate::control::close();
                    return glib::Propagation::Proceed;
                };
                match item {
                    Side::Bluetooth => {
                        crate::calendar::close();
                        let anchor = side_anchor(&shared, Side::Bluetooth, area);
                        crate::control::toggle(area, anchor, crate::control::Section::Bluetooth);
                    }
                    Side::Volume => {
                        crate::calendar::close();
                        let anchor = side_anchor(&shared, Side::Volume, area);
                        crate::control::toggle(area, anchor, crate::control::Section::Sound);
                    }
                    Side::Wifi => {
                        crate::calendar::close();
                        let anchor = side_anchor(&shared, Side::Wifi, area);
                        crate::control::toggle(area, anchor, crate::control::Section::Network);
                    }
                    Side::Power => {
                        crate::control::close();
                        run(CMD_SHUTDOWN);
                    }
                    Side::Logout => {
                        crate::control::close();
                        run(CMD_LOGOUT);
                    }
                    Side::Reboot => {
                        crate::control::close();
                        run(CMD_REBOOT);
                    }
                }
                glib::Propagation::Stop
            });
        }

        // Hovering the glyphs tints them, hovering the power button slides
        // logout and reboot out to its left, as eww's revealer does, and
        // hovering a workspace dot turns that dot the highlight colour.
        {
            let hover_shared = shared.clone();
            let redraw = area.clone();
            area.connect_motion_notify_event(move |area, event| {
                let (x, _y) = event.position();
                let item = side_at(&hover_shared, x);
                let scale =
                    f64::from(area.allocated_height()) / f64::from(DEFAULT_HEIGHT);
                let dot = dot_at(x, scale, hover_shared.count.get());
                let mut changed = false;
                if hover_shared.hover.get() != item {
                    hover_shared.hover.set(item);
                    hover_shared.set_reveal(matches!(
                        item,
                        Some(Side::Power | Side::Logout | Side::Reboot)
                    ));
                    changed = true;
                }
                if hover_shared.dot_hover.get() != dot {
                    hover_shared.dot_hover.set(dot);
                    changed = true;
                }
                if changed {
                    redraw.queue_draw();
                }
                glib::Propagation::Proceed
            });

            let leave_shared = shared.clone();
            let redraw = area.clone();
            area.connect_leave_notify_event(move |_area, _event| {
                let mut changed = false;
                if leave_shared.hover.get().is_some() {
                    leave_shared.hover.set(None);
                    leave_shared.set_reveal(false);
                    changed = true;
                }
                if leave_shared.dot_hover.get().is_some() {
                    leave_shared.dot_hover.set(None);
                    changed = true;
                }
                if changed {
                    redraw.queue_draw();
                }
                glib::Propagation::Proceed
            });
        }

        let view = Rc::new(BarView {
            window,
            area: area.clone(),
            shadow_window,
            shadow_area,
            wm: wm.clone(),
            monitor,
            height: Cell::new(height),
            vertical_gap: Cell::new(vertical_gap),
            horizontal_gap: Cell::new(horizontal_gap),
            opacity,
            reserve: Cell::new(reserve),
            reserve_gap: Cell::new(reserve_gap),
            radius,
            shadow,
            split,
            shared: shared.clone(),
            theme: theme.clone(),
        });

        // The wifi glyph comes from `nmcli`, which is slow enough to stutter a
        // redraw if it ran on the main loop, so a worker thread asks for it
        // once a second and the bar picks the answer up here.
        {
            let (sender, receiver) = std::sync::mpsc::channel::<&'static str>();
            std::thread::spawn(move || loop {
                if sender.send(wifi_glyph()).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_secs(1));
            });

            let shared = shared.clone();
            let area = area.clone();
            let view = view.clone();
            glib::timeout_add_local(Duration::from_millis(250), move || {
                let mut changed = false;
                while let Ok(glyph) = receiver.try_recv() {
                    if shared.wifi.get() != glyph {
                        shared.wifi.set(glyph);
                        changed = true;
                    }
                }
                if changed {
                    area.queue_draw();
                    if view.split.get() {
                        view.apply_shape();
                        view.shadow_area.queue_draw();
                    }
                }
                glib::ControlFlow::Continue
            });
        }

        // One 16 ms ticker drives the blob while it slides and the power
        // actions while they reveal; it costs a cell check when nothing is
        // moving. In split mode the right-hand bar grows leftwards as the
        // actions come out, so its window shape and shadow follow the slide.
        {
            let shared = shared.clone();
            let area = area.clone();
            let view = view.clone();
            let mut was_revealing = false;
            glib::timeout_add_local(Duration::from_millis(16), move || {
                let revealing = shared.reveal_animating();
                if shared.animating() || was_revealing {
                    area.queue_draw();
                }
                if view.split.get() && (revealing || was_revealing) {
                    view.apply_shape();
                    view.shadow_area.queue_draw();
                }
                was_revealing = revealing;
                glib::ControlFlow::Continue
            });
        }

        // The clock only changes once a minute, but checking every second means
        // the minute flips on time rather than up to an interval late, and the
        // bar is only redrawn when the text actually differs.
        {
            let shared = shared.clone();
            let area = area.clone();
            let view = view.clone();
            glib::timeout_add_seconds_local(1, move || {
                let text = clock_text();
                let mut clock = shared.clock.borrow_mut();
                if *clock != text {
                    *clock = text;
                    drop(clock);
                    area.queue_draw();
                    if view.split.get() {
                        view.apply_shape();
                        view.shadow_area.queue_draw();
                    }
                }
                glib::ControlFlow::Continue
            });
        }

        // The bar is so small that polling the desktop property is cheaper and
        // simpler than subscribing to root-window property changes.
        if wm.is_some() {
            let shared = shared.clone();
            let area = area.clone();
            let view = view.clone();
            let mut reserved = false;
            glib::timeout_add_local(Duration::from_millis(150), move || {
                // The window only exists once mapped, so keep trying before the
                // bar's strip of screen is reserved.
                if !reserved {
                    reserved = view.refresh_reserve();
                }
                let (current, count) = view
                    .wm
                    .as_deref()
                    .map(|wm| {
                        (
                            wm.current_desktop().unwrap_or(0),
                            wm.desktop_count().unwrap_or(DEFAULT_WORKSPACES).max(1),
                        )
                    })
                    .unwrap_or((0, DEFAULT_WORKSPACES));
                let count = count.clamp(1, 16);

                let mut redraw = false;
                if shared.count.get() != count {
                    shared.count.set(count);
                    if shared.current.get() >= count {
                        shared.jump_to(count - 1);
                    }
                    redraw = true;
                }
                if shared.current.get() != current.min(count - 1) {
                    shared.switch_to(current);
                    redraw = true;
                }
                if redraw {
                    area.queue_draw();
                    if view.split.get() {
                        view.apply_shape();
                        view.shadow_area.queue_draw();
                    }
                }
                glib::ControlFlow::Continue
            });
        }

        // Map the shadow first and the bar last, so the bar ends up on top of
        // its own shadow in the dock layer.
        view.shadow_window.realize();
        if let Some(gdk_window) = view.shadow_window.window() {
            let empty = gtk::cairo::Region::create();
            gdk_window.input_shape_combine_region(&empty, 0, 0);
        }
        view.shadow_window.show_all();
        view.window.show_all();
        if let Some(gdk_window) = view.window.window() {
            gdk_window.raise();
        }
        view.apply_shape();
        CURRENT_BAR.with(|slot| *slot.borrow_mut() = Some(Rc::downgrade(&view)));
        Some(Self { _view: view })
    }
}

impl BarView {
    /// Places the bar with the requested gaps and keeps its reserved strip in
    /// step, so the change is visible without restarting the shell.
    fn apply_gaps(&self, vertical: i32, horizontal: i32) {
        self.vertical_gap.set(vertical.max(0));
        self.horizontal_gap.set(horizontal.max(0));
        self.apply_geometry();
    }

    /// Changes the bar's height. The window, its shadow and the reserved strip
    /// follow at once, and the redraw scales the contents to the new height.
    fn apply_height(&self, height: i32) {
        self.height
            .set(height.clamp(MIN_HEIGHT, MAX_HEIGHT));
        self.apply_geometry();
    }

    /// Sizes and moves both windows from the current gaps and height.
    fn apply_geometry(&self) {
        let (mx, my, mw, _mh) = self.monitor;
        let vertical = self.vertical_gap.get().max(0);
        let horizontal = self.horizontal_gap.get().max(0);
        let height = self.height.get();
        let width = (mw - horizontal * 2).max(1);

        self.area.set_size_request(width, height);
        self.shadow_area
            .set_size_request(width + 2 * SHADOW_PAD, height + 2 * SHADOW_PAD);
        self.window.resize(width, height);
        self.shadow_window
            .resize(width + 2 * SHADOW_PAD, height + 2 * SHADOW_PAD);
        self.window.move_(mx + horizontal, my + vertical);
        self.shadow_window
            .move_(mx + horizontal - SHADOW_PAD, my + vertical - SHADOW_PAD);
        self.apply_shape();
        self.refresh_reserve();
        self.area.queue_draw();
        self.shadow_area.queue_draw();
    }

    /// Gives the bar window a rounded bounding and input shape matching its
    /// painted corners, so the compositor's background blur and clicks follow
    /// the drawn form instead of filling the gaps between the three short
    /// bars.
    fn apply_shape(&self) {
        let Some(gdk_window) = self.window.window() else {
            return;
        };
        let (_, _, mw, _) = self.monitor;
        let horizontal = self.horizontal_gap.get().max(0);
        let width = f64::from((mw - horizontal * 2).max(1));
        let height = f64::from(self.height.get().max(1));
        let radius = self.radius.get();
        let region = if self.split.get() {
            let layout = split_layout_measured(width, height, &self.shared.font, &self.shared);
            split_shape_region(&layout, height, radius)
        } else {
            bar_shape_region(width, height, radius)
        };
        gdk_window.shape_combine_region(Some(&region), 0, 0);
        gdk_window.input_shape_combine_region(&region, 0, 0);
    }

    /// Reserves the strip from the screen's top edge to the bar's bottom edge,
    /// or releases it when reservation is off.
    fn refresh_reserve(&self) -> bool {
        match &self.wm {
            Some(wm) => {
                let extent = if self.reserve.get() {
                    (self.vertical_gap.get().max(0)
                        + self.height.get()
                        + self.reserve_gap.get().max(0)) as u32
                } else {
                    0
                };
                wm.set_top_strut(BAR_TITLE, extent)
            }
            None => true,
        }
    }
}

/// The bar follows the dock's theme and colour overrides so both read as one
/// shell.
fn bar_theme() -> DockTheme {
    crate::prefs::enabled_docks()
        .first()
        .and_then(|name| DockPreferences::new(name))
        .map(|prefs| effective_theme(&prefs))
        .unwrap_or_default()
}

/// How much bigger or smaller than the reference height the bar is drawn.
fn bar_scale(height: f64) -> f64 {
    (height / f64::from(DEFAULT_HEIGHT)).clamp(0.35, 3.0)
}

/// Effective corner radius of a `width` × `height` bar: a radius larger than
/// half the shorter side becomes a pill, as Cairo and the X shape both clamp.
fn bar_corner(width: f64, height: f64, radius: f64) -> f64 {
    radius.clamp(0.0, width.min(height).max(0.0) / 2.0)
}

/// Horizontal inset of a rounded rect's edge at `distance` from the corner.
fn bar_corner_inset(distance: f64, radius: f64) -> f64 {
    if radius <= 0.0 || distance >= radius {
        0.0
    } else {
        let d = radius - distance;
        radius - (radius * radius - d * d).max(0.0).sqrt()
    }
}

/// One horizontal pill of a split bar, in window coordinates.
#[derive(Clone, Copy, Default)]
struct Pill {
    x: f64,
    w: f64,
}

/// The three short bars: workspace dots, clock and status glyphs.
#[derive(Clone, Copy, Default)]
struct SplitLayout {
    left: Pill,
    center: Pill,
    right: Pill,
}

/// Measures and places the three short bars. The left bar hugs the workspace
/// dots, the middle one is centred on the screen and hugs the clock text, and
/// the right bar hugs the status glyphs, with its right edge fixed and its left
/// edge sliding out as logout and reboot are revealed.
fn split_layout(
    cr: &cairo::Context,
    width: f64,
    height: f64,
    font: &str,
    shared: &Shared,
) -> SplitLayout {
    let scale = bar_scale(height);
    let count = shared.count.get().clamp(1, 16);

    let dot_width = (f64::from(count) * DOT_RADIUS * 2.0
        + f64::from(count.saturating_sub(1)) * DOT_GAP)
        * scale;
    let left_w = 2.0 * DOT_PAD * scale + dot_width;

    let clock = shared.clock.borrow();
    let clock_w = if clock.is_empty() {
        0.0
    } else {
        f64::from(clock_layout(cr, font, &clock, scale).pixel_size().0)
    };
    let center_w = clock_w + 2.0 * CLOCK_PAD * scale;

    let glyphs = SideGlyphs::new(cr, font, shared, scale);
    let reveal = shared.reveal();
    let right_w = glyphs.base_width(scale) + glyphs.action_group(scale) * reveal;

    SplitLayout {
        left: Pill { x: 0.0, w: left_w },
        center: Pill {
            x: ((width - center_w) / 2.0).max(0.0),
            w: center_w,
        },
        right: Pill {
            x: (width - right_w).max(0.0),
            w: right_w,
        },
    }
}

/// Measures the split layout through a scratch Cairo context when no draw
/// context is at hand (window shaping). Falls back to thirds if a surface
/// cannot be created.
fn split_layout_measured(
    width: f64,
    height: f64,
    font: &str,
    shared: &Shared,
) -> SplitLayout {
    let fallback = || {
        let third = width / 3.0;
        SplitLayout {
            left: Pill { x: 0.0, w: third },
            center: Pill { x: third, w: third },
            right: Pill { x: 2.0 * third, w: third },
        }
    };
    match cairo::ImageSurface::create(cairo::Format::ARgb32, 1, 1) {
        Ok(surface) => match cairo::Context::new(&surface) {
            Ok(cr) => split_layout(&cr, width, height, font, shared),
            Err(_) => fallback(),
        },
        Err(_) => fallback(),
    }
}

/// One rounded bar pill as an X11 region, one pixel-high strip per row. A
/// small fringe widens the arcs so the compositor's blur cannot slice through
/// Cairo's antialiasing there.
fn pill_shape_region(x: f64, width: f64, height: f64, radius: f64) -> gtk::cairo::Region {
    use gtk::cairo::{RectangleInt, Region};

    const CORNER_FRINGE: f64 = 1.0;

    let w = width.max(1.0);
    let h = height.max(1.0);
    let r = bar_corner(w, h, radius);
    let rows = h.ceil().max(1.0) as i32;
    let region = Region::create();
    for row in 0..rows {
        let yt = f64::from(row) + 0.5;
        let yb = h - yt;
        let inset = (bar_corner_inset(yt, r).max(bar_corner_inset(yb, r)) - CORNER_FRINGE)
            .max(0.0);
        let x0 = (x + inset).round() as i32;
        let x1 = (x + w - inset).round() as i32;
        if x1 > x0 {
            let _ = region.union_rectangle(&RectangleInt::new(x0, row, x1 - x0, 1));
        }
    }
    region
}

/// The union of the pill regions of one or more bars.
fn pills_shape_region(pills: &[(f64, f64)], height: f64, radius: f64) -> gtk::cairo::Region {
    let region = gtk::cairo::Region::create();
    for &(x, width) in pills {
        if width <= 0.0 {
            continue;
        }
        let pill = pill_shape_region(x, width, height, radius);
        let _ = region.union(&pill);
    }
    region
}

/// The long bar window's rounded rectangle as an X11 region.
fn bar_shape_region(width: f64, height: f64, radius: f64) -> gtk::cairo::Region {
    pills_shape_region(&[(0.0, width)], height, radius)
}

/// The three short bars as one X11 region, leaving the gaps click-through.
fn split_shape_region(
    layout: &SplitLayout,
    height: f64,
    radius: f64,
) -> gtk::cairo::Region {
    pills_shape_region(
        &[
            (layout.left.x, layout.left.w),
            (layout.center.x, layout.center.w),
            (layout.right.x, layout.right.w),
        ],
        height,
        radius,
    )
}

/// Centre of dot `index`, in bar coordinates.
fn dot_center(index: f64, scale: f64) -> f64 {
    (DOT_PAD + DOT_RADIUS + index * (DOT_RADIUS * 2.0 + DOT_GAP)) * scale
}

/// Which dot, if any, contains `x`. Only the real dots (fewer than `count`)
/// are candidates: the spacing grid repeats forever, and without the bound a
/// click anywhere further right would look like it landed on an imaginary dot
/// and never reach the glyphs.
fn dot_at(x: f64, scale: f64, count: u32) -> Option<u32> {
    let stride = (DOT_RADIUS * 2.0 + DOT_GAP) * scale;
    let index = ((x - (DOT_PAD + DOT_RADIUS) * scale) / stride).round();
    if index < 0.0 || index >= f64::from(count) {
        return None;
    }
    if (x - dot_center(index, scale)).abs() > (DOT_RADIUS + DOT_HIT_PAD) * scale {
        return None;
    }
    Some(index as u32)
}

fn draw(
    cr: &cairo::Context,
    width: f64,
    height: f64,
    theme: &DockTheme,
    opacity: f64,
    radius: f64,
    split: bool,
    shared: &Shared,
) {
    cr.set_operator(cairo::Operator::Source);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
    cr.paint().ok();
    cr.set_operator(cairo::Operator::Over);

    let alpha = opacity.clamp(0.0, 1.0);
    let scale = bar_scale(height);

    if split {
        // Three short bars: each pill gets its own clipped rounded fill and
        // only its own contents, so the gaps show straight through the window.
        let layout = split_layout(cr, width, height, &shared.font, shared);

        begin_pill(cr, layout.left.x, layout.left.w, height, radius, theme, alpha);
        draw_workspaces(cr, height, shared, scale, &theme.palette);
        cr.restore().ok();

        begin_pill(
            cr,
            layout.center.x,
            layout.center.w,
            height,
            radius,
            theme,
            alpha,
        );
        draw_clock(
            cr,
            layout.center.x,
            layout.center.w,
            height,
            &shared.font,
            &shared.clock.borrow(),
            scale,
            &theme.palette,
        );
        // The whole middle short bar is the date button.
        shared.clock_rect.set(Some((
            layout.center.x,
            0.0,
            layout.center.w,
            height,
        )));
        cr.restore().ok();

        begin_pill(
            cr,
            layout.right.x,
            layout.right.w,
            height,
            radius,
            theme,
            alpha,
        );
        draw_side(
            cr,
            layout.right.x,
            layout.right.w,
            height,
            &shared.font,
            shared,
            scale,
            &theme.palette,
        );
        cr.restore().ok();
        return;
    }

    // One long bar: Warm Moon draws its rounded corners itself, matching the
    // rounded window shape and the shadow's arc radius. Everything is clipped
    // to the rounded rectangle so dots, glyphs and the fill never poke past it.
    begin_pill(cr, 0.0, width, height, radius, theme, alpha);
    draw_workspaces(cr, height, shared, scale, &theme.palette);
    let clock_rect = draw_clock(
        cr,
        0.0,
        width,
        height,
        &shared.font,
        &shared.clock.borrow(),
        scale,
        &theme.palette,
    );
    // In one long bar only the date itself is a button; a little horizontal
    // padding makes it forgiving to hit.
    shared.clock_rect.set(clock_rect.map(|(x, _y, w, _h)| {
        (
            (x - 8.0 * scale).max(0.0),
            0.0,
            w + 16.0 * scale,
            height,
        )
    }));
    draw_side(cr, 0.0, width, height, &shared.font, shared, scale, &theme.palette);
    cr.restore().ok();
}

/// Clips and fills one rounded bar pill. Leaves the clip in place so the caller
/// draws that pill's contents and then restores the context.
fn begin_pill(
    cr: &cairo::Context,
    x: f64,
    width: f64,
    height: f64,
    radius: f64,
    theme: &DockTheme,
    alpha: f64,
) {
    cr.save().ok();
    let corner = bar_corner(width, height, radius);
    render::rounded_rect(cr, x, 0.0, width, height, corner, corner, corner, corner);
    cr.clip();

    // Same fill as the dock, at the same effective opacity, so picom blurs it
    // identically.
    let start = theme.fill_start;
    let end = theme.fill_end;
    let gradient = cairo::LinearGradient::new(0.0, 0.0, 0.0, height);
    gradient.add_color_stop_rgba(0.0, start.r, start.g, start.b, start.a.min(alpha));
    gradient.add_color_stop_rgba(1.0, end.r, end.g, end.b, end.a.min(alpha));
    cr.set_source(&gradient).ok();
    cr.paint().ok();
}

/// Outer halo around a hovered workspace dot: clipped to the annulus outside
/// the dot's ring, so the inside stays untouched.
fn draw_dot_glow(
    cr: &cairo::Context,
    cx: f64,
    cy: f64,
    hole: f64,
    scale: f64,
    color: Rgba,
) {
    let hole = hole.max(0.5);
    let outer = hole + 6.5 * scale;
    let gradient = cairo::RadialGradient::new(cx, cy, hole, cx, cy, outer);
    gradient.add_color_stop_rgba(0.0, color.r, color.g, color.b, 0.38 * color.a);
    gradient.add_color_stop_rgba(0.45, color.r, color.g, color.b, 0.13 * color.a);
    gradient.add_color_stop_rgba(1.0, color.r, color.g, color.b, 0.0);
    cr.save().ok();
    cr.new_path();
    cr.arc(cx, cy, outer, 0.0, std::f64::consts::TAU);
    cr.new_sub_path();
    cr.arc_negative(cx, cy, hole, std::f64::consts::TAU, 0.0);
    cr.set_fill_rule(cairo::FillRule::EvenOdd);
    cr.set_source(&gradient).ok();
    cr.fill().ok();
    cr.restore().ok();
}

/// Workspace dots: hollow rings for every desktop, with one filled active blob
/// that flows to the active one. Everything scales with the bar's height so a
/// taller bar keeps the same proportions.
fn draw_workspaces(
    cr: &cairo::Context,
    height: f64,
    shared: &Shared,
    scale: f64,
    palette: &Palette,
) {
    let count = shared.count.get().clamp(1, 16) as usize;
    let cy = height / 2.0;

    let blob = shared.frame();
    let (from, to, progress) = match blob {
        Blob::Idle(position) => (position, position, None),
        Blob::Moving { from, to, p } => (from, to, Some(p)),
    };

    // The liquid's head leads and the tail lags behind, so the fill stretches
    // out of the old workspace and drains into the new one instead of moving
    // as a rigid dot.
    let from_x = dot_center(from, scale);
    let to_x = dot_center(to, scale);
    let (head_x, tail_x) = match progress {
        Some(p) => {
            let lead = anim::ease_in_out_cubic((p / GOO_LEAD).min(1.0));
            let trail = if p <= GOO_TAIL_START {
                0.0
            } else {
                anim::ease_in_out_cubic(((p - GOO_TAIL_START) / (1.0 - GOO_TAIL_START)).min(1.0))
            };
            // The head runs a little past the dot before the tail pulls it
            // back, like a drop splashing in.
            let delta = to_x - from_x;
            let direction = if delta < 0.0 { -1.0 } else { 1.0 };
            let overshoot =
                0.10 * delta.abs().min(40.0 * scale) * (std::f64::consts::PI * p).sin();
            (
                from_x + delta * lead + direction * overshoot,
                from_x + delta * trail,
            )
        }
        None => (from_x, from_x),
    };
    let stride = (DOT_RADIUS * 2.0 + DOT_GAP) * scale;
    let head_units = (head_x - (DOT_PAD + DOT_RADIUS) * scale) / stride;
    let active = (shared.current.get() as usize).min(count - 1);
    let hovered = shared
        .dot_hover
        .get()
        .map(|i| i as usize)
        .filter(|&i| i < count);
    let goo = progress.map(|p| Goo {
        tail_x,
        head_x,
        p,
        scale,
    });

    for index in 0..count {
        let radius = DOT_RADIUS
            * scale
            * ring_scale(index, active, head_units, progress, goo.as_ref(), scale);
        let cx = dot_center(index as f64, scale);
        if hovered == Some(index) {
            draw_dot_glow(cr, cx, cy, radius + 0.75 * scale, scale, palette.highlight);
        }
        if radius < 0.6 {
            // Fully swallowed by the liquid; drawing it would only poke out.
            continue;
        }
        cr.new_path();
        cr.arc(cx, cy, radius, 0.0, std::f64::consts::TAU);
        let color = if hovered == Some(index) {
            palette.highlight
        } else {
            palette.active
        };
        cr.set_source_rgba(color.r, color.g, color.b, color.a);
        cr.set_line_width(1.5 * scale);
        cr.stroke().ok();
    }

    let blob_color = if hovered == Some(active) {
        palette.highlight
    } else {
        palette.active
    };
    match progress {
        Some(p) => draw_goo(cr, tail_x, head_x, cy, p, scale, blob_color),
        None => {
            cr.new_path();
            cr.arc(head_x, cy, DOT_RADIUS * scale, 0.0, std::f64::consts::TAU);
            cr.set_source_rgba(
                blob_color.r,
                blob_color.g,
                blob_color.b,
                blob_color.a,
            );
            cr.fill().ok();
            cr.new_path();
        }
    }
}

/// A glyph measured with Pango, ready to be drawn right-aligned.
struct Glyph {
    layout: pango::Layout,
    /// Offset from the pen position to the ink rectangle's left edge.
    ink_x: f64,
    /// Offset from the layout's top to the ink rectangle's top edge.
    ink_y: f64,
    /// Width and height of the ink, not the layout box.
    width: f64,
    height: f64,
}

impl Glyph {
    /// Measures `text` at `px` device pixels, the way eww's `font-size` does.
    /// Only the ink rectangle is kept, so spacing between glyphs is spacing
    /// between what you can actually see.
    fn new(cr: &cairo::Context, font: &str, text: &str, px: f64) -> Self {
        let layout = pangocairo::functions::create_layout(cr);
        let mut description = pango::FontDescription::from_string(font);
        description.set_absolute_size(px * f64::from(pango::SCALE));
        layout.set_font_description(Some(&description));
        layout.set_text(text);
        let (ink, logical) = layout.pixel_extents();
        let (ink_x, ink_y, width, height) = if ink.width() > 0 && ink.height() > 0 {
            (ink.x(), ink.y(), ink.width(), ink.height())
        } else {
            (logical.x(), logical.y(), logical.width(), logical.height())
        };
        Self {
            layout,
            ink_x: f64::from(ink_x),
            ink_y: f64::from(ink_y),
            width: f64::from(width),
            height: f64::from(height),
        }
    }

    fn draw(&self, cr: &cairo::Context, right: f64, bar_height: f64, color: Rgba) {
        cr.move_to(
            (right - self.width - self.ink_x).round(),
            ((bar_height - self.height) / 2.0 - self.ink_y).round(),
        );
        cr.set_source_rgba(color.r, color.g, color.b, color.a);
        pangocairo::functions::show_layout(cr, &self.layout);
    }
}

/// Draws the right-hand glyph row, copying the eww bar's `sidestuff`: bluetooth,
/// volume, wifi and the power button, which slides logout and reboot out when
/// hovered. The glyphs and their gaps scale with the bar's height.
/// The status glyphs of one frame, measured at the bar's current height. Both
/// the draw pass and the split layout use these exact measurements, so the
/// right-hand short bar hugs the row it actually paints.
struct SideGlyphs {
    power: Glyph,
    reboot: Glyph,
    logout: Glyph,
    wifi: Glyph,
    volume: Glyph,
    bluetooth: Glyph,
}

impl SideGlyphs {
    fn new(cr: &cairo::Context, font: &str, shared: &Shared, scale: f64) -> Self {
        Self {
            power: Glyph::new(cr, font, GLYPH_SHUTDOWN, 18.0 * scale),
            reboot: Glyph::new(cr, font, GLYPH_REBOOT, 20.0 * scale),
            logout: Glyph::new(cr, font, GLYPH_LOGOUT, 20.0 * scale),
            wifi: Glyph::new(cr, font, shared.wifi.get(), 20.0 * scale),
            volume: Glyph::new(
                cr,
                font,
                if shared.muted.get() {
                    GLYPH_VOLUME_MUTED
                } else {
                    GLYPH_VOLUME
                },
                22.0 * scale,
            ),
            bluetooth: Glyph::new(cr, font, GLYPH_BLUETOOTH, 20.0 * scale),
        }
    }

    /// Full distance the revealed power actions add to the glyph row.
    fn action_group(&self, scale: f64) -> f64 {
        self.logout.width
            + self.reboot.width
            + (GAP_POWER_ACTIONS + GAP_ACTIONS_POWER) * scale
    }

    /// Width of the glyph row with the power actions hidden, including equal
    /// inset padding on both sides.
    fn base_width(&self, scale: f64) -> f64 {
        2.0 * SIDE_INSET * scale
            + self.bluetooth.width
            + self.volume.width
            + self.wifi.width
            + self.power.width
            + (GAP_BLUETOOTH_VOLUME + GAP_VOLUME_WIFI + GAP_WIFI_POWER) * scale
    }
}

/// Draws the right-hand glyph row, copying the eww bar's `sidestuff`:
/// bluetooth, volume, wifi and the power button, which slides logout and
/// reboot out when hovered. The glyphs and their gaps scale with the bar's
/// height. `origin_x` is the left edge of the pill or bar in window
/// coordinates; the recorded hit rects are translated back into window space.
#[allow(clippy::too_many_arguments)]
fn draw_side(
    cr: &cairo::Context,
    origin_x: f64,
    width: f64,
    height: f64,
    font: &str,
    shared: &Shared,
    scale: f64,
    palette: &Palette,
) {
    let hover = shared.hover.get();
    let reveal = shared.reveal();
    let tint = |item: Side, base: Rgba| if hover == Some(item) { palette.muted } else { base };

    let glyphs = SideGlyphs::new(cr, font, shared, scale);

    let gap_power_actions = GAP_POWER_ACTIONS * scale;
    let gap_actions_power = GAP_ACTIONS_POWER * scale;
    let gap_wifi_power = GAP_WIFI_POWER * scale;
    let gap_volume_wifi = GAP_VOLUME_WIFI * scale;
    let gap_bluetooth_volume = GAP_BLUETOOTH_VOLUME * scale;

    // Lay the row out from the right edge, the way the right-aligned eww box
    // does. The revealed power actions push everything left of them across.
    let group = glyphs.action_group(scale);
    let revealed = group * reveal;
    let power_right = width - SIDE_INSET * scale;
    let power_left = power_right - glyphs.power.width;
    let wifi_right = power_left - gap_wifi_power - revealed;
    let wifi_left = wifi_right - glyphs.wifi.width;
    let volume_right = wifi_left - gap_volume_wifi;
    let volume_left = volume_right - glyphs.volume.width;
    let bluetooth_right = volume_left - gap_bluetooth_volume;
    let bluetooth_left = bluetooth_right - glyphs.bluetooth.width;

    let mut rects = Vec::with_capacity(6);
    cr.save().ok();
    cr.translate(origin_x, 0.0);

    if reveal > 0.001 {
        // Slide the two actions out from under the power glyph, clipping them
        // to the space they are opening up.
        let shift = (1.0 - reveal) * group;
        cr.save().ok();
        cr.rectangle(power_left - revealed - 2.0, 0.0, revealed + 2.0, height);
        cr.clip();

        let reboot_right = power_left - gap_actions_power + shift;
        let reboot_left = reboot_right - glyphs.reboot.width;
        glyphs
            .reboot
            .draw(cr, reboot_right, height, tint(Side::Reboot, palette.accent));
        rects.push(SideRect {
            item: Side::Reboot,
            x: origin_x + reboot_left,
            width: glyphs.reboot.width,
        });

        let logout_right = reboot_left - gap_power_actions;
        let logout_left = logout_right - glyphs.logout.width;
        glyphs
            .logout
            .draw(cr, logout_right, height, tint(Side::Logout, palette.info));
        rects.push(SideRect {
            item: Side::Logout,
            x: origin_x + logout_left,
            width: glyphs.logout.width,
        });

        cr.restore().ok();
    }

    glyphs
        .power
        .draw(cr, power_right, height, tint(Side::Power, palette.danger));
    rects.push(SideRect {
        item: Side::Power,
        x: origin_x + power_left,
        width: glyphs.power.width,
    });

    glyphs
        .wifi
        .draw(cr, wifi_right, height, tint(Side::Wifi, palette.secondary));
    rects.push(SideRect {
        item: Side::Wifi,
        x: origin_x + wifi_left,
        width: glyphs.wifi.width,
    });

    glyphs
        .volume
        .draw(cr, volume_right, height, tint(Side::Volume, palette.highlight));
    rects.push(SideRect {
        item: Side::Volume,
        x: origin_x + volume_left,
        width: glyphs.volume.width,
    });

    glyphs
        .bluetooth
        .draw(cr, bluetooth_right, height, tint(Side::Bluetooth, palette.secondary));
    rects.push(SideRect {
        item: Side::Bluetooth,
        x: origin_x + bluetooth_left,
        width: glyphs.bluetooth.width,
    });

    cr.restore().ok();

    // Widen every glyph's hit area up to the next one so the pointer never
    // lands in a gap; otherwise hover flickers in and out between glyphs.
    rects.sort_by(|a, b| a.x.total_cmp(&b.x));
    for index in 1..rects.len() {
        let next = rects[index].x;
        let left = rects[index - 1].x;
        if next > left {
            rects[index - 1].width = next - left;
        }
    }
    *shared.side.borrow_mut() = rects;
}

/// The glyph under `x`, if any.
fn side_at(shared: &Shared, x: f64) -> Option<Side> {
    shared
        .side
        .borrow()
        .iter()
        .find(|rect| x >= rect.x && x <= rect.x + rect.width)
        .map(|rect| rect.item)
}

/// The whole bar-height column under `item`, used to anchor the control
/// center beneath the glyph that opened it.
fn side_anchor(shared: &Shared, item: Side, area: &gtk::DrawingArea) -> gdk::Rectangle {
    let height = area.allocated_height().max(1);
    let (x, width) = shared
        .side
        .borrow()
        .iter()
        .find(|rect| rect.item == item)
        .map(|rect| (rect.x, rect.width.max(1.0)))
        .unwrap_or((0.0, 1.0));
    gdk::Rectangle::new(x.round() as i32, 0, width.round() as i32, height)
}

/// The wifi glyph, following the same rules as the eww bar's `scripts/wifi`:
/// wired beats wireless, and otherwise the nmcli signal strength picks the
/// number of bars.
fn wifi_glyph() -> &'static str {
    if ethernet_up() {
        return GLYPH_ETHERNET;
    }
    match interface_state('w') {
        Some(state) if state != "up" => return GLYPH_WIFI_OFF,
        Some(_) => {}
        None => return GLYPH_WIFI_UNKNOWN,
    }
    match wifi_signal() {
        Some(signal) if signal <= 30 => GLYPH_WIFI_WEAK,
        Some(signal) if signal <= 59 => GLYPH_WIFI_FAIR,
        Some(signal) if signal <= 80 => GLYPH_WIFI_GOOD,
        Some(_) => GLYPH_WIFI_GREAT,
        None => GLYPH_WIFI_UNKNOWN,
    }
}

/// True when any wired interface is up.
fn ethernet_up() -> bool {
    let Ok(entries) = std::fs::read_dir("/sys/class/net") else {
        return false;
    };
    entries.flatten().any(|entry| {
        entry.file_name().to_string_lossy().starts_with('e')
            && std::fs::read_to_string(entry.path().join("operstate"))
                .map(|state| state.trim() == "up")
                .unwrap_or(false)
    })
}

/// The operstate of the first interface whose name starts with `prefix`.
fn interface_state(prefix: char) -> Option<String> {
    let entries = std::fs::read_dir("/sys/class/net").ok()?;
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().starts_with(prefix) {
            continue;
        }
        if let Ok(state) = std::fs::read_to_string(entry.path().join("operstate")) {
            return Some(state.trim().to_string());
        }
    }
    None
}

/// Signal strength of the connected access point, the way the eww script reads
/// it from `nmcli`.
fn wifi_signal() -> Option<u32> {
    let output = Command::new("nmcli")
        .args(["-t", "-f", "IN-USE,SIGNAL", "device", "wifi", "list"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines()
        .filter(|line| line.starts_with('*'))
        .find_map(|line| line.split(':').nth(1))
        .and_then(|value| value.trim().parse().ok())
}

/// Whether the default audio sink is muted, which picks the volume glyph.
/// PipeWire/PulseAudio is what the control center drives; amixer remains a
/// fallback if pactl is unavailable.
fn mixer_muted() -> bool {
    if let Ok(output) = Command::new("pactl")
        .args(["get-sink-mute", "@DEFAULT_SINK@"])
        .output()
    {
        if output.status.success() {
            return String::from_utf8_lossy(&output.stdout)
                .to_lowercase()
                .contains("mute: yes");
        }
    }
    Command::new("amixer")
        .args(["get", "Master"])
        .output()
        .ok()
        .map(|output| String::from_utf8_lossy(&output.stdout).contains("[off]"))
        .unwrap_or(false)
}

/// Toggles the default sink and reports the new mute state.
fn toggle_mute() -> bool {
    let _ = Command::new("pactl")
        .args(["set-sink-mute", "@DEFAULT_SINK@", "toggle"])
        .status();
    mixer_muted()
}

/// Runs a shell action for the power glyph.
fn run(command: &str) {
    Command::new("sh").arg("-c").arg(command).spawn().ok();
}

/// The clock text, formatted exactly like the eww bar's clock:
/// `date '+%d %b  %I:%M %p'`.
fn clock_text() -> String {
    glib::DateTime::now_local()
        .ok()
        .and_then(|now| now.format("%d %b  %I:%M %p").ok())
        .map(|text| text.to_string())
        .unwrap_or_default()
}

/// The desktop's GTK font, which is what the eww bar inherits for its clock.
fn gtk_font_name(window: &gtk::Window) -> String {
    window
        .settings()
        .and_then(|settings| settings.property_value("gtk-font-name").get::<String>().ok())
        .unwrap_or_else(|| "Sans 10".to_string())
}

/// Builds the clock's Pango layout at the bar's scaled size, shared by
/// measuring the clock's short bar and drawing it.
fn clock_layout(
    cr: &cairo::Context,
    font: &str,
    text: &str,
    scale: f64,
) -> pango::Layout {
    let layout = pangocairo::functions::create_layout(cr);
    let mut description = pango::FontDescription::from_string(font);
    // The clock is the desktop's own font, so at the reference height it is
    // drawn at exactly the size the eww bar used. Larger or smaller bars scale
    // the point size with them, in Pango units.
    if (scale - 1.0).abs() > f64::EPSILON {
        description.set_size((f64::from(description.size()) * scale) as i32);
    }
    layout.set_font_description(Some(&description));
    layout.set_text(text);
    layout
}

/// Draws the clock centred in the bar or in its own short pill, in the bar's
/// text colour. `x` and `width` are the pill's window coordinates.
fn draw_clock(
    cr: &cairo::Context,
    x: f64,
    width: f64,
    height: f64,
    font: &str,
    text: &str,
    scale: f64,
    palette: &Palette,
) -> Option<(f64, f64, f64, f64)> {
    if text.is_empty() {
        return None;
    }
    let layout = clock_layout(cr, font, text, scale);
    let (text_w, text_h) = layout.pixel_size();
    let left = (x + (width - f64::from(text_w)) / 2.0).round();
    let top = ((height - f64::from(text_h)) / 2.0).round();
    cr.move_to(left, top);
    cr.set_source_rgba(palette.text.r, palette.text.g, palette.text.b, palette.text.a);
    pangocairo::functions::show_layout(cr, &layout);
    Some((
        left,
        top,
        f64::from(text_w),
        f64::from(text_h),
    ))
}

/// The liquid's geometry for one frame, shared by the body and by the rings it
/// swallows.
struct Goo {
    tail_x: f64,
    head_x: f64,
    p: f64,
    /// Bar scale, so the liquid's thickness follows the bar's height.
    scale: f64,
}

impl Goo {
    /// Half-width of the liquid where it crosses `x`, if it crosses it.
    fn radius_at(&self, x: f64) -> Option<f64> {
        let dx = self.head_x - self.tail_x;
        if dx.abs() < 0.5 {
            return None;
        }
        let u = (x - self.tail_x) / dx;
        if !(0.0..=1.0).contains(&u) {
            return None;
        }
        Some(goo_radius(u, self.p, self.scale))
    }
}

/// Radius profile along the liquid: fat at the head, tapering to a point at
/// the tail, with a gentle swell while the drop is in flight.
fn goo_radius(u: f64, p: f64, scale: f64) -> f64 {
    let taper = 0.42 + 0.62 * u.powf(1.15);
    let tip = (u / 0.22).clamp(0.0, 1.0).powf(0.6);
    let swell = 1.0 + 0.16 * (std::f64::consts::PI * p).sin() * u.powi(4);
    (DOT_RADIUS * scale * taper * tip * swell).max(0.5)
}

/// Draws the liquid body as a chain of overlapping circles running from the
/// tail to the head. At one-pixel spacing the circles merge into a single
/// straight, tapered drop.
fn draw_goo(
    cr: &cairo::Context,
    tail_x: f64,
    head_x: f64,
    cy: f64,
    p: f64,
    scale: f64,
    color: Rgba,
) {
    let dx = head_x - tail_x;
    let steps = (dx.abs().ceil() as i32).max(1);
    cr.set_source_rgba(color.r, color.g, color.b, color.a);
    for step in 0..=steps {
        let u = f64::from(step) / f64::from(steps);
        let radius = goo_radius(u, p, scale);
        cr.new_path();
        cr.arc(tail_x + dx * u, cy, radius, 0.0, std::f64::consts::TAU);
        cr.fill().ok();
    }
}

/// Radius multiplier for an inactive ring: it gives way while the liquid passes
/// through it, and the destination ring is pressed in until the fill arrives.
fn ring_scale(
    index: usize,
    active: usize,
    head_units: f64,
    progress: Option<f64>,
    goo: Option<&Goo>,
    bar: f64,
) -> f64 {
    let Some(p) = progress else {
        return 1.0;
    };
    let mut ring = 1.0 - 0.20 * (1.0 - (head_units - index as f64).abs() / 0.8).max(0.0);
    // A ring the liquid covers must tuck under it, or its outline pokes
    // through the liquid like a hole.
    if let Some(goo) = goo {
        if let Some(radius) = goo.radius_at(dot_center(index as f64, bar)) {
            ring *= (0.6 * radius / (DOT_RADIUS * bar)).min(1.0);
        }
    }
    if index == active {
        // Press in quickly after the click, stay pressed while the liquid
        // travels, then bloom back to full size as the fill lands.
        const PRESS: f64 = 0.3;
        let dip = if p < PRESS {
            1.0 - 0.52 * anim::ease_out_cubic(p / PRESS)
        } else if p < GOO_LEAD {
            0.48
        } else {
            0.48 + 0.52 * anim::ease_out_cubic((p - GOO_LEAD) / (1.0 - GOO_LEAD))
        };
        ring *= dip;
    }
    ring
}

fn monitor_rect() -> (i32, i32, i32, i32) {
    if let Some(display) = gdk::Display::default() {
        let monitor = display
            .primary_monitor()
            .or_else(|| display.monitor(0));
        if let Some(monitor) = monitor {
            let geo = monitor.geometry();
            return (geo.x(), geo.y(), geo.width(), geo.height());
        }
    }
    (0, 0, 1920, 1080)
}
