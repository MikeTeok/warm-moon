//! Warm Moon's native control center.
//!
//! Opened from the Wi-Fi, Bluetooth and volume glyphs in the top bar, this is a
//! small quick-settings panel for the desktop itself: toggle Wi-Fi and
//! Bluetooth, join and leave Wi-Fi networks, pair and connect Bluetooth
//! devices, change the output volume and pick the default audio output and
//! input. It talks straight to `nmcli`, `bluetoothctl` and `pactl`; no eww
//! widgets or scripts are involved.
//!
//! Like the calendar, it is a separate undecorated window rather than a modal
//! popover, so the bar keeps receiving hover and clicks while it is open. It
//! closes on focus-out (once it has had focus), Escape, or when another bar
//! action closes it.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::process::Command;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::anim;
use crate::config::Config;
use crate::fluid::{self, FluidReveal, RevealGeometry, RevealStyle};
use crate::theme::{Palette, Rgba};
use gtk::cairo;
use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;
use pango::EllipsizeMode;

const PANEL_WIDTH: i32 = 440;
const PANEL_HEIGHT: i32 = 552;
/// Small rounded pill the standalone control center collapses into before
/// fading away. Unlike the bar-embedded panels there is no pill underneath it
/// in this window to hand over to, so the closed shape must not be a wide thin
/// bar of empty background.
const CLOSED_WIDTH: f64 = 44.0;
const CLOSED_HEIGHT: f64 = 12.0;
/// Room around the panel for its drop shadow, the same reach as the bar/dock.
const SHADOW_PAD: i32 = crate::layout::SHADOW as i32;
/// Extra transparent room on the shadow window's right and bottom. The shadow
/// is anchored to the panel's live root coordinates when it is drawn, so a
/// slightly stale window-manager placement cannot open a gap; this margin
/// keeps the tail from being clipped while that placement settles and keeps
/// picom's global corner rounding away from the painted shadow.
const SHADOW_SLOP: i32 = 16;

/// Fluid slide timing for the section tabs.
const TAB_SLIDE_MS: f64 = 380.0;

const SECTIONS: [Section; 3] = [Section::Network, Section::Sound, Section::Bluetooth];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Section {
    Network,
    Bluetooth,
    Sound,
}

impl Section {
    fn name(self) -> &'static str {
        match self {
            Section::Network => "network",
            Section::Bluetooth => "bluetooth",
            Section::Sound => "sound",
        }
    }
}

thread_local! {
    /// The control center currently on screen, if any. A fresh view is built
    /// for each opening so it always starts from live system state.
    static CONTROL: RefCell<Option<Rc<ControlView>>> = const { RefCell::new(None) };
}

struct ControlView {
    window: gtk::Window,
    shadow_window: gtk::Window,
    /// The card and shadow canvas, kept so a collapse can redraw them frame
    /// by frame while the same fluid reveal reverses.
    card: gtk::Box,
    shadow_area: gtk::DrawingArea,
    reveal: Rc<RefCell<FluidReveal>>,
    radius: f64,
    /// Whether the closing animation has been requested.
    closing: Cell<bool>,
    /// Whether a reveal frame ticker is currently driving this view.
    animating: Cell<bool>,
    stack: gtk::Stack,
    tabs: Vec<(Section, gtk::Button)>,
    tabs_box: gtk::Box,
    tab_flow: Rc<RefCell<TabFlow>>,
    wifi_tile: gtk::Button,
    bt_tile: gtk::Button,
    sound_tile: gtk::Button,
    wifi_tile_state: gtk::Label,
    bt_tile_state: gtk::Label,
    sound_tile_state: gtk::Label,
    wifi_status: gtk::Label,
    bt_status: gtk::Label,
    sound_status: gtk::Label,
    wifi_content: gtk::Box,
    bt_content: gtk::Box,
    sound_content: gtk::Box,
    section: Cell<Section>,
    expanded_wifi: RefCell<Option<String>>,
    /// Whether the next rebuilt expanded Wi-Fi row should animate open. Set
    /// only when the user opens a password field, not on ordinary refreshes.
    animate_wifi_expand: Cell<bool>,
    /// The last row clicked in each section, kept highlighted at 50% so a
    /// click has a clear, persistent result even while an async command runs
    /// or when the backend state has not changed yet.
    clicked_wifi: RefCell<Option<String>>,
    clicked_bt: RefCell<Option<String>>,
    clicked_audio: RefCell<Option<(AudioKind, String)>>,
    /// One long-running command at a time, so double-clicking Connect does not
    /// start two connection attempts.
    busy: Cell<bool>,
    /// Current overall theme palette used by the custom-drawn tab highlight.
    palette: Rc<RefCell<Palette>>,
}

/// Updates the palette of an open control center after a theme edit.
pub fn refresh_theme(palette: Palette) {
    CONTROL.with(|slot| {
        if let Some(view) = slot.borrow().as_ref() {
            *view.palette.borrow_mut() = palette;
            view.tabs_box.queue_draw();
        }
    });
}

/// Closes the control center if it is open, reversing the same liquid reveal
/// that opened it and hiding the windows once it has settled back into the
/// compact capsule. Returns whether a control center was closing.
pub fn close() -> bool {
    let view = CONTROL.with(|slot| slot.borrow().as_ref().cloned());
    match view {
        Some(view) => request_close(&view),
        None => false,
    }
}

/// Removes the control center immediately, cancelling any in-progress reveal.
/// Used when another section is opened in its place.
fn close_now() -> bool {
    let old = CONTROL.with(|slot| slot.borrow_mut().take());
    if let Some(view) = old {
        view.closing.set(true);
        view.animating.set(false);
        view.shadow_window.hide();
        view.window.hide();
        true
    } else {
        false
    }
}

/// Starts the closing collapse for one specific view if it still owns the
/// control center. Window focus-out and Escape use this instead of `close` so
/// a late signal from an old, replaced window can never close a newer panel.
fn request_close(view: &Rc<ControlView>) -> bool {
    if view.closing.get() {
        return true;
    }
    let current = CONTROL.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|active| Rc::ptr_eq(active, view))
    });
    if !current {
        return false;
    }
    view.closing.set(true);
    // Restore the fluid card class and keep children visible; the collapse
    // ticker fades them with the shrinking reveal frame, just like opening.
    fluid::prepare_card(&view.card);
    view.reveal.borrow_mut().set_open(false);
    view.card.queue_draw();
    view.shadow_area.queue_draw();
    start_reveal_ticker(view);
    true
}

/// Removes a finished collapse from view and forgets the control center.
fn finish_control_close(view: &Rc<ControlView>) {
    CONTROL.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot
            .as_ref()
            .is_some_and(|active| Rc::ptr_eq(active, view))
        {
            slot.take();
        }
    });
    view.shadow_window.hide();
    view.window.hide();
}

/// Opens the control center under the clicked glyph, on `section`, or closes
/// it when the same section is already showing.
pub fn toggle(anchor: &gtk::DrawingArea, pointing: gdk::Rectangle, section: Section) {
    let same = CONTROL.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|view| !view.closing.get() && view.section.get() == section)
            .unwrap_or(false)
    });
    if same {
        close();
        return;
    }
    close_now();
    open(anchor, pointing, section);
}

/// Drives the control center's liquid reveal while it is opening or collapsing.
/// It stops once the panel has settled open (leaving the CSS surface in place)
/// or hidden the panel after a collapse, and is restarted when a new motion
/// begins so the springs reverse from wherever they currently are.
fn start_reveal_ticker(view: &Rc<ControlView>) {
    if view.animating.replace(true) {
        return;
    }
    let weak = Rc::downgrade(view);
    view.card.clone().add_tick_callback(move |_widget, _clock| {
        let Some(view) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        if !view.window.is_visible() {
            view.animating.set(false);
            return glib::ControlFlow::Break;
        }
        let now = Instant::now();
        let (t, done, opens) = {
            let reveal = view.reveal.borrow();
            (
                reveal.progress(now),
                reveal.is_done(now),
                reveal.opens(),
            )
        };
        // A standalone collapse is over as soon as the height spring reaches
        // the closed pill; by then the liquid surface has faded to alpha 0.
        // Waiting for the invisible wobble springs to damp would leave the
        // thin closed shape frozen on screen for another second.
        if !opens && t <= 0.0 {
            view.animating.set(false);
            finish_control_close(&view);
            return glib::ControlFlow::Break;
        }
        if done && !opens {
            view.animating.set(false);
            finish_control_close(&view);
            return glib::ControlFlow::Break;
        }
        fluid::set_card_progress(&view.card, t);
        {
            let reveal = view.reveal.borrow();
            if let Some(panel_gdk) = view.window.window() {
                if let Some(geometry) = fluid::overlay_geometry(
                    &view.window,
                    &view.card,
                    view.radius,
                    reveal.anchor_root_x(),
                ) {
                    reveal.apply_shape(&panel_gdk, geometry, now);
                }
            }
        }
        view.card.queue_draw();
        view.shadow_area.queue_draw();
        if done && opens {
            fluid::settle_card(&view.card);
            view.animating.set(false);
            return glib::ControlFlow::Break;
        }
        glib::ControlFlow::Continue
    });
}

/// Rectangle of one tab in the tab canvas's coordinates.
#[derive(Clone, Copy, Default)]
struct TabRect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl TabRect {
    fn right(self) -> f64 {
        self.x + self.w
    }

    fn bottom(self) -> f64 {
        self.y + self.h
    }

    fn center_x(self) -> f64 {
        self.x + self.w / 2.0
    }

    fn close_to(self, other: Self) -> bool {
        (self.x - other.x).abs() < 0.5
            && (self.y - other.y).abs() < 0.5
            && (self.w - other.w).abs() < 0.5
            && (self.h - other.h).abs() < 0.5
    }
}

/// Slide animation for the control center's active tab highlight. The rounded
/// rectangle keeps its normal shape and glides smoothly between tabs.
struct TabFlow {
    from: TabRect,
    to: TabRect,
    start: Option<Instant>,
    duration_ms: f64,
    initialized: bool,
}

impl Default for TabFlow {
    fn default() -> Self {
        Self {
            from: TabRect::default(),
            to: TabRect::default(),
            start: None,
            duration_ms: TAB_SLIDE_MS,
            initialized: false,
        }
    }
}

impl TabFlow {
    fn snap(&mut self, rect: TabRect) {
        self.from = rect;
        self.to = rect;
        self.start = None;
        self.initialized = true;
    }

    fn move_to(&mut self, rect: TabRect) -> bool {
        if !self.initialized {
            self.snap(rect);
            return true;
        }
        if self.to.close_to(rect) {
            return false;
        }
        let now = Instant::now();
        let (shape, _) = self.current_shape(now);
        let distance = (rect.center_x() - shape.center_x()).abs();
        self.from = shape;
        self.to = rect;
        self.duration_ms =
            (TAB_SLIDE_MS + distance * 0.35).clamp(TAB_SLIDE_MS, TAB_SLIDE_MS + 90.0);
        self.start = Some(now);
        true
    }

    fn sync(&mut self, rect: TabRect) -> bool {
        if !self.initialized {
            self.snap(rect);
            return true;
        }
        if self.to.close_to(rect) {
            return false;
        }
        if self.start.is_none() {
            self.snap(rect);
            return true;
        }
        let now = Instant::now();
        let (shape, _) = self.current_shape(now);
        self.from = shape;
        self.to = rect;
        self.start = Some(now);
        true
    }

    fn redraw_needed(&mut self, now: Instant) -> bool {
        let Some(start) = self.start else {
            return false;
        };
        if anim::progress(now, start, self.duration_ms) >= 1.0 {
            self.from = self.to;
            self.start = None;
        }
        true
    }

    fn current_shape(&self, now: Instant) -> (TabRect, f64) {
        if !self.initialized {
            return (TabRect::default(), 1.0);
        }
        let p = self
            .start
            .map(|start| anim::progress(now, start, self.duration_ms))
            .unwrap_or(1.0);
        if p >= 1.0 {
            return (self.to, 1.0);
        }
        let from = self.from;
        let to = self.to;
        let smooth = 1.0 - (1.0 - p).powi(4);
        (
            TabRect {
                x: from.x + (to.x - from.x) * smooth,
                y: from.y + (to.y - from.y) * smooth,
                w: from.w + (to.w - from.w) * smooth,
                h: from.h + (to.h - from.h) * smooth,
            },
            p,
        )
    }
}

/// Draws the active tab highlight as the same rounded rectangle the selected
/// tab used before; only its motion is fluid.
fn draw_fluid_tab(cr: &cairo::Context, rect: TabRect, palette: &Palette) {
    if rect.w <= 0.5 || rect.h <= 0.5 {
        return;
    }
    let radius = 8.0_f64.min(rect.h / 2.0).min(rect.w / 2.0);
    if radius <= 0.0 {
        return;
    }
    let left = rect.x;
    let right = rect.right();
    let top = rect.y;
    let bottom = rect.bottom();
    let pi = std::f64::consts::PI;

    cr.new_path();
    cr.arc(right - radius, top + radius, radius, -pi / 2.0, 0.0);
    cr.arc(right - radius, bottom - radius, radius, 0.0, pi / 2.0);
    cr.arc(left + radius, bottom - radius, radius, pi / 2.0, pi);
    cr.arc(left + radius, top + radius, radius, pi, 3.0 * pi / 2.0);
    cr.close_path();
    let accent = palette.accent;
    cr.set_source_rgba(accent.r, accent.g, accent.b, 1.0);
    cr.fill().ok();
}

/// Reads a tab's rectangle in the tab box's own coordinate space. GTK reports
/// windowless widget allocations in the enclosing window's coordinates, so
/// translate from the button to the tab box before drawing on it.
fn tab_rect(button: &gtk::Button, tabs_box: &gtk::Box) -> Option<TabRect> {
    let allocation = button.allocation();
    if allocation.width() <= 8 || allocation.height() <= 8 {
        return None;
    }
    let (x, y) = button.translate_coordinates(tabs_box, 0, 0)?;
    Some(TabRect {
        x: f64::from(x),
        y: f64::from(y),
        w: f64::from(allocation.width()),
        h: f64::from(allocation.height()),
    })
}

fn selected_tab_rect(view: &ControlView) -> Option<TabRect> {
    let (_, button) = view
        .tabs
        .iter()
        .find(|(section, _)| *section == view.section.get())?;
    tab_rect(button, &view.tabs_box)
}

/// Darkens a tab's icon and label while the flowing highlight is underneath it.
/// During a slide the pill can cover two tabs at once, and both read clearly on
/// the accent fill instead of flashing dark text on the dark panel.
fn update_tab_colors(view: &ControlView) {
    let flow = view.tab_flow.borrow();
    if !flow.initialized {
        return;
    }
    let (shape, _) = flow.current_shape(Instant::now());
    let left = shape.x;
    let right = shape.right();
    for (_, button) in &view.tabs {
        let covered = tab_rect(button, &view.tabs_box)
            .map(|rect| {
                let cx = rect.center_x();
                cx >= left && cx <= right
            })
            .unwrap_or(false);
        let style = button.style_context();
        if covered && !style.has_class("selected") {
            style.add_class("selected");
        } else if !covered && style.has_class("selected") {
            style.remove_class("selected");
        }
    }
}

fn open(anchor: &gtk::DrawingArea, pointing: gdk::Rectangle, section: Section) {
    let window = gtk::Window::new(gtk::WindowType::Toplevel);
    window.set_decorated(false);
    // Programmatic resizing (and the window manager's final configure) is
    // ignored on a non-resizable GtkWindow; the bar is resizable for the same
    // reason even though its decorations and type hint keep the user from
    // dragging it.
    window.set_resizable(true);
    window.set_skip_taskbar_hint(true);
    window.set_skip_pager_hint(true);
    window.set_accept_focus(true);
    window.set_focus_on_map(true);
    window.set_type_hint(gdk::WindowTypeHint::Utility);
    window.set_app_paintable(true);
    if let Some(screen) = gtk::prelude::WidgetExt::screen(&window) {
        if let Some(visual) = screen.rgba_visual() {
            window.set_visual(Some(&visual));
        }
    }
    if let Some(toplevel) = anchor
        .toplevel()
        .and_then(|widget| widget.downcast::<gtk::Window>().ok())
    {
        window.set_transient_for(Some(&toplevel));
    }
    window.style_context().add_class("warm-moon-control");
    window.set_title("Warm Moon Control Center");

    // Work out where the panel belongs before showing it, so its default size
    // and placement are right on the first frame.
    let (bar_x, bar_y) = anchor
        .toplevel()
        .and_then(|widget| widget.downcast::<gtk::Window>().ok())
        .map(|bar| bar.position())
        .unwrap_or((0, 0));
    let (screen_w, screen_h) = anchor
        .screen()
        .and_then(|screen| screen.root_window())
        .map(|root| (root.width().max(1), root.height().max(1)))
        .unwrap_or((1920, 1080));
    let panel_w = PANEL_WIDTH.min((screen_w - 16).max(320));
    let x = (bar_x + pointing.x() + pointing.width() / 2 - panel_w / 2)
        .clamp(8, (screen_w - panel_w - 8).max(8));
    let y = bar_y + pointing.y() + pointing.height() + 6;
    let panel_h = PANEL_HEIGHT.min((screen_h - y - 12).max(300));
    window.set_default_size(panel_w, panel_h);

    // Match the CSS card's radius and effective surface alpha so the window
    // shape and its shadow follow the same rounded panel.
    let theme = crate::prefs::enabled_docks()
        .first()
        .and_then(|name| crate::prefs::DockPreferences::new(name))
        .map(|prefs| crate::window::effective_theme(&prefs))
        .unwrap_or_default();
    let radius = f64::from(theme.top_roundness.max(0));
    let palette = Rc::new(RefCell::new(theme.palette));
    let shadow_alpha = theme.fill_end.a.min(Config::load().opacity).clamp(0.0, 1.0);
    let anchor_root_x = f64::from(bar_x + pointing.x() + pointing.width() / 2);
    let reveal = Rc::new(RefCell::new(FluidReveal::new(
        anchor_root_x,
        RevealStyle {
            fill: Rgba {
                a: shadow_alpha,
                ..theme.fill_end
            },
            accent: theme.palette.accent,
            border: (theme.line_width > 0).then_some(theme.palette.border),
            border_width: f64::from(theme.line_width.max(0)),
            closed_height: CLOSED_HEIGHT,
            closed_width: CLOSED_WIDTH,
            closed_radius: None,
            closed_alpha: 0.0,
        },
    )));

    // A compositor shadow would be built from the window's rectangular
    // bounds and picom's `Warm-moon` rule disables it anyway, so paint the
    // control center's drop shadow in its own window behind the panel, the
    // same way the bar and dock do. The title matches the existing picom
    // exclusion rule.
    let shadow_window = gtk::Window::new(gtk::WindowType::Toplevel);
    shadow_window.set_decorated(false);
    // The shadow follows the panel's real allocated geometry, which can be
    // larger than the requested panel size when the content needs it. Keep it
    // resizable so GTK does not lock the shadow window to its first size.
    shadow_window.set_resizable(true);
    shadow_window.set_skip_taskbar_hint(true);
    shadow_window.set_skip_pager_hint(true);
    shadow_window.set_accept_focus(false);
    shadow_window.set_focus_on_map(false);
    shadow_window.set_type_hint(gdk::WindowTypeHint::Utility);
    shadow_window.set_app_paintable(true);
    if let Some(screen) = gtk::prelude::WidgetExt::screen(&shadow_window) {
        if let Some(visual) = screen.rgba_visual() {
            shadow_window.set_visual(Some(&visual));
        }
    }
    shadow_window.set_title("Warm Moon shadow");
    shadow_window.set_default_size(
        panel_w + 2 * SHADOW_PAD + SHADOW_SLOP,
        panel_h + 2 * SHADOW_PAD + SHADOW_SLOP,
    );
    shadow_window.move_(x - SHADOW_PAD, y - SHADOW_PAD);

    let shadow_area = gtk::DrawingArea::new();
    shadow_area.set_size_request(
        panel_w + 2 * SHADOW_PAD + SHADOW_SLOP,
        panel_h + 2 * SHADOW_PAD + SHADOW_SLOP,
    );
    shadow_window.add(&shadow_area);

    let card = gtk::Box::new(gtk::Orientation::Vertical, 10);
    card.style_context().add_class("warm-moon-control-card");
    fluid::prepare_card(&card);
    window.add(&card);

    // The shadow is painted from the card's live root rectangle every time it
    // is drawn. If the window manager has not finished placing or sizing the
    // shadow window yet, that only shifts the transparent canvas; it cannot
    // shift where the shadow starts relative to the panel.
    {
        let window = window.clone();
        let card = card.clone();
        let shadow_window = shadow_window.clone();
        let reveal = reveal.clone();
        shadow_area.connect_draw(move |area, cr| {
            let alpha = shadow_alpha * reveal.borrow().shadow_factor(Instant::now());
            draw_control_shadow(area, cr, &window, &card, &shadow_window, radius, alpha);
            glib::Propagation::Proceed
        });
    }

    // The card paints the liquid background before its own content, then
    // settles into its real CSS surface with no handover jump.
    {
        let window = window.clone();
        let reveal = reveal.clone();
        card.connect_draw(move |card, cr| {
            let now = Instant::now();
            let reveal = reveal.borrow();
            if let Some(geometry) =
                fluid::overlay_geometry(&window, card, radius, reveal.anchor_root_x())
            {
                reveal.draw_overlay(cr, geometry, now);
            }
            glib::Propagation::Proceed
        });
    }

    // Follow the card's real allocation, not the outer window bounds, and
    // coalesce geometry changes into one idle update after GTK and the window
    // manager have settled. The control center is sized by its content, so
    // the requested panel size is not always the final card size.
    let shadow_pending = Rc::new(Cell::new(false));
    {
        let pending = shadow_pending.clone();
        let window = window.clone();
        let card_for_sync = card.clone();
        let shadow_window = shadow_window.clone();
        let shadow_area = shadow_area.clone();
        let reveal_for_sync = reveal.clone();
        card.connect_size_allocate(move |_card, _allocation| {
            schedule_control_shadow_sync(
                &pending,
                &window,
                &card_for_sync,
                &shadow_window,
                &shadow_area,
                &reveal_for_sync,
                radius,
            );
            shadow_area.queue_draw();
        });
    }
    {
        let pending = shadow_pending.clone();
        let window = window.clone();
        let card = card.clone();
        let shadow_window = shadow_window.clone();
        let shadow_area = shadow_area.clone();
        let reveal_for_sync = reveal.clone();
        window.connect_configure_event(move |window, _event| {
            schedule_control_shadow_sync(
                &pending,
                window,
                &card,
                &shadow_window,
                &shadow_area,
                &reveal_for_sync,
                radius,
            );
            shadow_area.queue_draw();
            false
        });
    }
    {
        let pending = shadow_pending.clone();
        let window = window.clone();
        let card = card.clone();
        let shadow_window = shadow_window.clone();
        let shadow_area = shadow_area.clone();
        let reveal_for_sync = reveal.clone();
        window.connect_map_event(move |window, _event| {
            schedule_control_shadow_sync(
                &pending,
                window,
                &card,
                &shadow_window,
                &shadow_area,
                &reveal_for_sync,
                radius,
            );
            glib::Propagation::Proceed
        });
    }
    {
        let shadow_area = shadow_area.clone();
        shadow_window.connect_configure_event(move |_, _| {
            shadow_area.queue_draw();
            false
        });
    }
    {
        let area = shadow_area.clone();
        shadow_area.connect_size_allocate(move |_, _| {
            area.queue_draw();
        });
    }

    // --- Header -----------------------------------------------------------
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let titles = gtk::Box::new(gtk::Orientation::Vertical, 1);
    let title = text_label("Control Center", "warm-moon-control-title");
    let subtitle = text_label("Network, sound and devices", "warm-moon-control-subtitle");
    titles.pack_start(&title, false, false, 0);
    titles.pack_start(&subtitle, false, false, 0);
    header.pack_start(&titles, true, true, 0);

    let close_button = gtk::Button::new();
    close_button.set_relief(gtk::ReliefStyle::None);
    close_button.set_focus_on_click(false);
    close_button.set_valign(gtk::Align::Center);
    close_button.set_tooltip_text(Some("Close"));
    let close_icon = icon("window-close-symbolic", 16);
    close_button.set_image(Some(&close_icon));
    close_button
        .style_context()
        .add_class("warm-moon-control-close");
    header.pack_end(&close_button, false, false, 0);
    card.pack_start(&header, false, false, 0);

    // --- Quick toggles ----------------------------------------------------
    let tiles = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    tiles.set_homogeneous(true);
    let (wifi_tile, wifi_tile_state) = quick_tile("network-wireless-symbolic", "Wi-Fi");
    let (bt_tile, bt_tile_state) = quick_tile("bluetooth-symbolic", "Bluetooth");
    let (sound_tile, sound_tile_state) = quick_tile("audio-volume-high-symbolic", "Sound");
    tiles.pack_start(&wifi_tile, true, true, 0);
    tiles.pack_start(&sound_tile, true, true, 0);
    tiles.pack_start(&bt_tile, true, true, 0);
    card.pack_start(&tiles, false, false, 0);

    // --- Section tabs -----------------------------------------------------
    let tabs_frame = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    tabs_frame
        .style_context()
        .add_class("warm-moon-control-tabs");

    // The tab box itself paints the fluid highlight before its child buttons.
    // It has no window of its own, so the highlight lives in the same surface
    // as the panel and cannot be clipped by a separate child window.
    let tabs_box = gtk::Box::new(gtk::Orientation::Horizontal, 3);
    tabs_box.set_homogeneous(true);
    tabs_box.set_hexpand(true);
    tabs_box
        .style_context()
        .add_class("warm-moon-control-tabs-box");
    let tab_specs = [
        (Section::Network, "network-wireless-symbolic", "Wi-Fi"),
        (Section::Sound, "audio-volume-high-symbolic", "Sound"),
        (Section::Bluetooth, "bluetooth-symbolic", "Bluetooth"),
    ];
    let mut tabs = Vec::with_capacity(3);
    for (section, icon_name, label) in tab_specs {
        let button = tab_button(icon_name, label);
        button.set_hexpand(true);
        tabs_box.pack_start(&button, true, true, 0);
        tabs.push((section, button));
    }
    tabs_frame.pack_start(&tabs_box, true, true, 0);
    card.pack_start(&tabs_frame, false, false, 0);

    let tab_flow = Rc::new(RefCell::new(TabFlow::default()));
    {
        let flow = tab_flow.clone();
        let palette = palette.clone();
        tabs_box.connect_draw(move |_area, cr| {
            let now = Instant::now();
            let flow = flow.borrow();
            if flow.initialized {
                let (shape, _) = flow.current_shape(now);
                let palette = palette.borrow();
                draw_fluid_tab(cr, shape, &palette);
            }
            glib::Propagation::Proceed
        });
    }

    // --- Pages ------------------------------------------------------------
    let wifi_status = status_label();
    let bt_status = status_label();
    let sound_status = status_label();
    let wifi_content = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let bt_content = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let sound_content = gtk::Box::new(gtk::Orientation::Vertical, 6);

    let stack = gtk::Stack::new();
    stack.set_transition_type(gtk::StackTransitionType::Crossfade);
    stack.set_transition_duration(120);
    stack.set_hexpand(true);
    stack.set_vexpand(true);
    stack.add_named(&page(&wifi_status, &wifi_content), Section::Network.name());
    stack.add_named(&page(&bt_status, &bt_content), Section::Bluetooth.name());
    stack.add_named(&page(&sound_status, &sound_content), Section::Sound.name());
    card.pack_start(&stack, true, true, 0);

    let view = Rc::new(ControlView {
        window: window.clone(),
        shadow_window: shadow_window.clone(),
        card: card.clone(),
        shadow_area: shadow_area.clone(),
        reveal: reveal.clone(),
        radius,
        closing: Cell::new(false),
        animating: Cell::new(false),
        stack,
        tabs,
        tabs_box: tabs_box.clone(),
        tab_flow: tab_flow.clone(),
        wifi_tile,
        bt_tile,
        sound_tile,
        wifi_tile_state,
        bt_tile_state,
        sound_tile_state,
        wifi_status,
        bt_status,
        sound_status,
        wifi_content,
        bt_content,
        sound_content,
        section: Cell::new(section),
        expanded_wifi: RefCell::new(None),
        animate_wifi_expand: Cell::new(false),
        clicked_wifi: RefCell::new(None),
        clicked_bt: RefCell::new(None),
        clicked_audio: RefCell::new(None),
        busy: Cell::new(false),
        palette,
    });

    // Tile and tab handlers are attached once the view exists. They hold weak
    // references so the window does not keep itself alive through closures.
    {
        let weak = Rc::downgrade(&view);
        close_button.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                request_close(&view);
            }
        });
    }
    {
        let weak = Rc::downgrade(&view);
        view.wifi_tile.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                toggle_wifi_radio(&view);
            }
        });
    }
    {
        let weak = Rc::downgrade(&view);
        view.bt_tile.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                toggle_bluetooth_power(&view);
            }
        });
    }
    {
        let weak = Rc::downgrade(&view);
        view.sound_tile.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                toggle_mute(&view);
            }
        });
    }
    for (tab_section, button) in &view.tabs {
        let weak = Rc::downgrade(&view);
        let tab_section = *tab_section;
        button.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                select_section(&view, tab_section);
            }
        });
    }

    refresh_network(&view);
    refresh_bluetooth(&view);
    refresh_sound(&view);
    // GtkStack ignores a visible-child request for a child that is still
    // hidden, so show the pages before choosing the section the control
    // center was opened on. Otherwise the first page (Wi-Fi) stays selected.
    view.stack.show_all();
    select_section(&view, section);

    {
        let weak = Rc::downgrade(&view);
        view.tabs_box
            .connect_size_allocate(move |_area, _allocation| {
                if let Some(view) = weak.upgrade() {
                    if let Some(rect) = selected_tab_rect(&view) {
                        let changed = view.tab_flow.borrow_mut().sync(rect);
                        if changed {
                            update_tab_colors(&view);
                            view.tabs_box.queue_draw();
                        }
                    }
                }
            });
    }
    {
        let weak = Rc::downgrade(&view);
        view.tabs_box.add_tick_callback(move |_widget, _clock| {
            let Some(view) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let now = Instant::now();
            let mut redraw = false;
            {
                let mut flow = view.tab_flow.borrow_mut();
                if !flow.initialized {
                    if let Some(rect) = selected_tab_rect(&view) {
                        flow.snap(rect);
                        redraw = true;
                    }
                } else if flow.redraw_needed(now) {
                    redraw = true;
                }
            }
            if redraw {
                update_tab_colors(&view);
                view.tabs_box.queue_draw();
            }
            glib::ControlFlow::Continue
        });
    }

    // Closing on focus-out keeps the panel from staying over other windows.
    // The flag ignores the harmless focus-out that can arrive before the
    // first focus-in.
    let has_focus = Rc::new(Cell::new(false));
    {
        let has_focus = has_focus.clone();
        window.connect_focus_in_event(move |_, _| {
            has_focus.set(true);
            glib::Propagation::Proceed
        });
    }
    {
        let has_focus = has_focus.clone();
        let weak = Rc::downgrade(&view);
        window.connect_focus_out_event(move |_, _| {
            if has_focus.get() {
                if let Some(view) = weak.upgrade() {
                    request_close(&view);
                }
            }
            glib::Propagation::Proceed
        });
    }
    {
        let weak = Rc::downgrade(&view);
        window.connect_key_press_event(move |_, event| {
            if event.keyval() == gdk::keys::constants::Escape {
                if let Some(view) = weak.upgrade() {
                    request_close(&view);
                }
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
    }

    CONTROL.with(|slot| *slot.borrow_mut() = Some(view.clone()));

    // Map the shadow first and give it no input area, then map the panel on
    // top. Shape the panel to the rounded card so picom's background blur is
    // clipped to the corners instead of filling a square behind them.
    shadow_window.realize();
    if let Some(gdk_window) = shadow_window.window() {
        let empty = cairo::Region::create();
        gdk_window.input_shape_combine_region(&empty, 0, 0);
    }
    shadow_window.show_all();

    // The center builds its live state with synchronous commands before the
    // first frame; start the reveal clock only now so the full animation is
    // visible once the window actually appears.
    fluid::set_card_progress(&card, 0.0);
    reveal.borrow_mut().restart();
    window.show_all();
    window.resize(panel_w, panel_h);
    window.move_(x, y);
    // Clip the first frame to one water drop below the clicked glyph; the
    // frame ticker spreads it into the full panel.
    {
        let geometry = RevealGeometry {
            x: 0.0,
            y: 0.0,
            width: f64::from(panel_w),
            height: f64::from(panel_h),
            radius,
            anchor_x: anchor_root_x - f64::from(x),
        };
        if let Some(gdk_window) = window.window() {
            reveal
                .borrow()
                .apply_shape(&gdk_window, geometry, Instant::now());
        }
    }
    window.present();

    start_reveal_ticker(&view);

    schedule_control_shadow_sync(
        &shadow_pending,
        &window,
        &card,
        &shadow_window,
        &shadow_area,
        &reveal,
        radius,
    );
}

/// Paints the control center's drop shadow on a transparent shadow window,
/// anchored to the card's current root rectangle rather than to the shadow
/// window's requested position. Window-manager placement and resizing are
/// asynchronous; using the live rectangle means a stale shadow-window position
/// shifts the transparent canvas, never the visible seam with the panel.
fn draw_control_shadow(
    area: &gtk::DrawingArea,
    cr: &cairo::Context,
    window: &gtk::Window,
    card: &gtk::Box,
    shadow_window: &gtk::Window,
    radius: f64,
    alpha: f64,
) {
    let Some(panel_gdk) = window.window() else {
        return;
    };
    let Some(shadow_gdk) = shadow_window.window() else {
        return;
    };
    let (_, panel_x, panel_y) = panel_gdk.origin();
    let (_, shadow_x, shadow_y) = shadow_gdk.origin();

    let card_alloc = card.allocation();
    let area_alloc = area.allocation();
    if card_alloc.width() <= 1 || card_alloc.height() <= 1 {
        return;
    }

    let card_left = f64::from(panel_x + card_alloc.x());
    let card_top = f64::from(panel_y + card_alloc.y());
    let area_left = f64::from(shadow_x + area_alloc.x());
    let area_top = f64::from(shadow_y + area_alloc.y());
    let w = f64::from(card_alloc.width());
    let h = f64::from(card_alloc.height());

    crate::render::clear_bar_shadow(cr);
    if alpha <= 0.001 {
        return;
    }
    crate::render::draw_bar_shadow_at(
        cr,
        card_left - area_left,
        card_top - area_top,
        w,
        h,
        radius,
        alpha,
    );
}

/// Schedules one geometry sync after the current GTK/WM event settles, so
/// allocation, shape and shadow-window requests do not fight an in-progress
/// configure or layout pass.
fn schedule_control_shadow_sync(
    pending: &Rc<Cell<bool>>,
    window: &gtk::Window,
    card: &gtk::Box,
    shadow_window: &gtk::Window,
    shadow_area: &gtk::DrawingArea,
    reveal: &Rc<RefCell<FluidReveal>>,
    radius: f64,
) {
    if pending.replace(true) {
        return;
    }
    let pending = pending.clone();
    let window = window.clone();
    let card = card.clone();
    let shadow_window = shadow_window.clone();
    let shadow_area = shadow_area.clone();
    let reveal = reveal.clone();
    glib::idle_add_local_once(move || {
        pending.set(false);
        if !window.is_visible() {
            return;
        }
        sync_control_shadow(
            &window,
            &card,
            &shadow_window,
            &shadow_area,
            &reveal,
            radius,
        );
    });
}

/// Keeps the control window's shape and the shadow window's request in step
/// with the card's allocated rectangle.
fn sync_control_shadow(
    window: &gtk::Window,
    card: &gtk::Box,
    shadow_window: &gtk::Window,
    shadow_area: &gtk::DrawingArea,
    reveal: &Rc<RefCell<FluidReveal>>,
    radius: f64,
) {
    let Some(panel_gdk) = window.window() else {
        return;
    };
    let allocation = card.allocation();
    let width = allocation.width();
    let height = allocation.height();
    if width <= 1 || height <= 1 {
        return;
    }

    let (_, panel_x, panel_y) = panel_gdk.origin();
    let card_x = panel_x + allocation.x();
    let card_y = panel_y + allocation.y();

    let reveal = reveal.borrow();
    let geometry = RevealGeometry {
        x: f64::from(allocation.x()),
        y: f64::from(allocation.y()),
        width: f64::from(width),
        height: f64::from(height),
        radius,
        anchor_x: reveal.anchor_root_x() - f64::from(panel_x),
    };
    reveal.apply_shape(&panel_gdk, geometry, Instant::now());

    let shadow_width = width + 2 * SHADOW_PAD + SHADOW_SLOP;
    let shadow_height = height + 2 * SHADOW_PAD + SHADOW_SLOP;
    shadow_area.set_size_request(shadow_width, shadow_height);
    shadow_window.resize(shadow_width, shadow_height);
    shadow_window.move_(card_x - SHADOW_PAD, card_y - SHADOW_PAD);
    shadow_area.queue_draw();
}

fn select_section(view: &Rc<ControlView>, section: Section) {
    view.section.set(section);
    view.stack.set_visible_child_name(section.name());
    if let Some(rect) = selected_tab_rect(view) {
        let changed = view.tab_flow.borrow_mut().move_to(rect);
        if changed {
            update_tab_colors(view);
            view.tabs_box.queue_draw();
        }
    }
}

// ---------------------------------------------------------------------------
// Small widget helpers
// ---------------------------------------------------------------------------

fn text_label(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.style_context().add_class(class);
    label
}

fn status_label() -> gtk::Label {
    let label = gtk::Label::new(None);
    label.set_xalign(0.0);
    label.set_line_wrap(true);
    label.set_no_show_all(true);
    label.set_visible(false);
    label.style_context().add_class("warm-moon-control-status");
    label
}

fn set_status(label: &gtk::Label, text: &str, error: bool) {
    let style = label.style_context();
    if error {
        style.add_class("error");
    } else {
        style.remove_class("error");
    }
    if text.is_empty() {
        label.set_text("");
        label.hide();
    } else {
        label.set_text(text);
        label.show();
    }
}

fn set_section_status(view: &ControlView, section: Section, text: &str, error: bool) {
    let label = match section {
        Section::Network => &view.wifi_status,
        Section::Bluetooth => &view.bt_status,
        Section::Sound => &view.sound_status,
    };
    set_status(label, text, error);
}

fn icon(name: &str, px: i32) -> gtk::Image {
    let image = gtk::Image::from_icon_name(Some(name), gtk::IconSize::Button);
    image.set_pixel_size(px);
    image.set_valign(gtk::Align::Center);
    image
}

fn quick_tile(icon_name: &str, title: &str) -> (gtk::Button, gtk::Label) {
    let button = gtk::Button::new();
    button.set_relief(gtk::ReliefStyle::None);
    button.set_focus_on_click(false);
    button.style_context().add_class("warm-moon-control-tile");

    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let image = icon(icon_name, 20);
    image
        .style_context()
        .add_class("warm-moon-control-tile-icon");
    row.pack_start(&image, false, false, 0);

    let texts = gtk::Box::new(gtk::Orientation::Vertical, 1);
    texts.set_hexpand(true);
    let title_label = text_label(title, "warm-moon-control-tile-title");
    let state_label = text_label("Off", "warm-moon-control-tile-state");
    state_label.set_ellipsize(EllipsizeMode::End);
    state_label.set_max_width_chars(12);
    texts.pack_start(&title_label, false, false, 0);
    texts.pack_start(&state_label, false, false, 0);
    row.pack_start(&texts, true, true, 0);
    button.add(&row);
    (button, state_label)
}

fn tab_button(icon_name: &str, label: &str) -> gtk::Button {
    let button = gtk::Button::new();
    button.set_relief(gtk::ReliefStyle::None);
    button.set_focus_on_click(false);
    button.style_context().add_class("warm-moon-control-tab");

    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    row.set_halign(gtk::Align::Center);
    let image = icon(icon_name, 15);
    row.pack_start(&image, false, false, 0);
    let text = gtk::Label::new(Some(label));
    row.pack_start(&text, false, false, 0);
    button.add(&row);
    button
}

fn small_button(label: &str, class: &str) -> gtk::Button {
    let button = gtk::Button::with_label(label);
    button.set_relief(gtk::ReliefStyle::None);
    button.set_focus_on_click(false);
    button.set_valign(gtk::Align::Center);
    button.style_context().add_class(class);
    button
}

fn pill_button(icon_name: &str, label: &str) -> gtk::Button {
    let button = gtk::Button::new();
    button.set_relief(gtk::ReliefStyle::None);
    button.set_focus_on_click(false);
    button.set_valign(gtk::Align::Center);
    button.style_context().add_class("warm-moon-control-pill");

    let row = gtk::Box::new(gtk::Orientation::Horizontal, 5);
    row.pack_start(&icon(icon_name, 14), false, false, 0);
    row.pack_start(&gtk::Label::new(Some(label)), false, false, 0);
    button.add(&row);
    button
}

fn empty_label(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_line_wrap(true);
    label.style_context().add_class("warm-moon-control-empty");
    label
}

/// Rows live in a GtkListBox so the whole row gets hover state even when the
/// pointer is over one of its buttons. Selection is handled by our own
/// `selected` class instead of GtkListBox selection.
fn list_box() -> gtk::ListBox {
    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::None);
    list.set_activate_on_single_click(false);
    list.set_hexpand(true);
    list.style_context().add_class("warm-moon-control-list");
    list
}

/// Keep only one clicked row highlighted in a list, and give the clicked
/// row the same 50% tint as a selected row immediately.
fn mark_clicked_row(row: &gtk::ListBoxRow) {
    if let Some(parent) = row.parent() {
        if let Ok(list) = parent.downcast::<gtk::ListBox>() {
            for child in list.children() {
                if let Ok(other) = child.downcast::<gtk::ListBoxRow>() {
                    other.style_context().remove_class("clicked");
                }
            }
        }
    }
    row.style_context().add_class("clicked");
}

/// Show the 50% pressed tint while the mouse button is held down, before
/// GtkButton emits `clicked` on release.
fn mark_pressed_row(row: &gtk::ListBoxRow) {
    if let Some(parent) = row.parent() {
        if let Ok(list) = parent.downcast::<gtk::ListBox>() {
            for child in list.children() {
                if let Ok(other) = child.downcast::<gtk::ListBoxRow>() {
                    other.style_context().remove_class("pressed");
                }
            }
        }
    }
    row.style_context().add_class("pressed");
}

/// Wire GtkButton's press/release signals so its list row darkens on press
/// down and returns to the persistent clicked state after release.
fn bind_press_feedback(button: &gtk::Button, row: &gtk::ListBoxRow) {
    let press_row = row.clone();
    button.connect_local("pressed", false, move |_| {
        mark_pressed_row(&press_row);
        None
    });
    let release_row = row.clone();
    button.connect_local("released", false, move |_| {
        release_row.style_context().remove_class("pressed");
        None
    });
}

fn page(status: &gtk::Label, content: &gtk::Box) -> gtk::Box {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 8);
    page.pack_start(status, false, false, 0);

    let scroll = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.set_overlay_scrolling(true);
    scroll.set_hexpand(true);
    scroll.set_vexpand(true);
    scroll.style_context().add_class("warm-moon-control-scroll");
    content.set_margin_end(4);
    content.set_margin_bottom(2);
    scroll.add(content);
    page.pack_start(&scroll, true, true, 0);
    page
}

fn clear(container: &gtk::Box) {
    for child in container.children() {
        container.remove(&child);
    }
}

fn heading_row(title: &str) -> (gtk::Box, gtk::Label) {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let heading = text_label(title, "warm-moon-control-heading");
    heading.set_hexpand(true);
    row.pack_start(&heading, true, true, 0);
    (row, heading)
}

/// Rebuilds a section after its current event handler returns, so the clicked
/// widget is not destroyed while it is still emitting its signal.
fn defer(view: &Rc<ControlView>, action: impl FnOnce(&Rc<ControlView>) + 'static) {
    let weak = Rc::downgrade(view);
    let mut action = Some(action);
    glib::timeout_add_local(Duration::from_millis(1), move || {
        if let Some(action) = action.take() {
            if let Some(view) = weak.upgrade() {
                action(&view);
            }
        }
        glib::ControlFlow::Break
    });
}

// ---------------------------------------------------------------------------
// Command helpers
// ---------------------------------------------------------------------------

fn run_read(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    if output.status.success() {
        Some(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        None
    }
}

fn truncate_message(text: &str) -> String {
    let mut text = text.trim().trim_start_matches("Error:").trim().to_string();
    if text.chars().count() > 140 {
        text = text.chars().take(137).collect::<String>() + "…";
    }
    text
}

fn summarize_message(text: &str) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let picked = lines
        .iter()
        .rev()
        .find(|line| line.starts_with("Error:"))
        .or_else(|| lines.last())
        .copied()
        .unwrap_or("command failed");
    truncate_message(picked)
}

fn result_from_output(output: std::process::Output) -> Result<String, String> {
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let message = if !stderr.trim().is_empty() {
            stderr.to_string()
        } else if !stdout.trim().is_empty() {
            stdout.to_string()
        } else {
            format!("command failed ({})", output.status)
        };
        Err(summarize_message(&message))
    }
}

fn run_args(program: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new(program)
        .args(args)
        .output()
        .map_err(|err| format!("could not run {program}: {err}"))?;
    result_from_output(output)
}

/// Runs a blocking action off the GTK main loop and delivers the result back
/// on the main loop. The callback runs even if the process vanished while the
/// action was in flight; the `Weak` check there simply drops the result.
fn spawn_async<F>(task: F, done: impl FnOnce(Result<String, String>) + 'static)
where
    F: FnOnce() -> Result<String, String> + Send + 'static,
{
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(task());
    });
    let mut done = Some(done);
    glib::timeout_add_local(Duration::from_millis(40), move || {
        match receiver.try_recv() {
            Ok(result) => {
                if let Some(done) = done.take() {
                    done(result);
                }
                glib::ControlFlow::Break
            }
            Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
            Err(mpsc::TryRecvError::Disconnected) => {
                if let Some(done) = done.take() {
                    done(Err("the command stopped unexpectedly".to_string()));
                }
                glib::ControlFlow::Break
            }
        }
    });
}

fn split_terse(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut chars = line.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            ':' => {
                fields.push(std::mem::take(&mut current));
            }
            _ => current.push(ch),
        }
    }
    fields.push(current);
    fields
}

// ---------------------------------------------------------------------------
// System state
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct WifiNetwork {
    ssid: String,
    signal: u32,
    security: String,
    active: bool,
    saved: bool,
}

struct WifiState {
    enabled: bool,
    interface: Option<String>,
    active_connection: Option<String>,
    networks: Vec<WifiNetwork>,
}

fn read_wifi_enabled() -> bool {
    run_read("nmcli", &["radio", "wifi"])
        .map(|text| text.trim() == "enabled")
        .unwrap_or(false)
}

fn read_wifi_state() -> WifiState {
    let enabled = read_wifi_enabled();
    let status = run_read(
        "nmcli",
        &[
            "-t",
            "-f",
            "DEVICE,TYPE,STATE,CONNECTION",
            "device",
            "status",
        ],
    )
    .unwrap_or_default();
    let mut interface: Option<String> = None;
    let mut active_connection: Option<String> = None;
    for line in status.lines() {
        let fields = split_terse(line);
        if fields.len() < 4 || fields[1] != "wifi" {
            continue;
        }
        if fields[2].starts_with("connected") && active_connection.is_none() {
            interface = Some(fields[0].clone());
            if !fields[3].trim().is_empty() {
                active_connection = Some(fields[3].clone());
            }
        } else if interface.is_none() {
            interface = Some(fields[0].clone());
        }
    }

    if !enabled {
        return WifiState {
            enabled,
            interface,
            active_connection,
            networks: Vec::new(),
        };
    }

    let mut saved = HashSet::new();
    if let Some(text) = run_read("nmcli", &["-t", "-f", "NAME,TYPE", "connection", "show"]) {
        for line in text.lines() {
            let fields = split_terse(line);
            if fields.len() >= 2 && fields[1] == "802-11-wireless" {
                saved.insert(fields[0].clone());
            }
        }
    }

    let list = run_read(
        "nmcli",
        &[
            "-t",
            "-f",
            "IN-USE,SSID,SIGNAL,SECURITY",
            "device",
            "wifi",
            "list",
            "--rescan",
            "no",
        ],
    )
    .unwrap_or_default();
    let mut networks: Vec<WifiNetwork> = Vec::new();
    for line in list.lines() {
        let fields = split_terse(line);
        if fields.len() < 4 {
            continue;
        }
        let active = fields[0].trim() == "*";
        let ssid = fields[1].trim().to_string();
        if ssid.is_empty() {
            continue;
        }
        let signal = fields[2].trim().parse::<u32>().unwrap_or(0).min(100);
        let raw_security = fields[3].trim();
        let security = if raw_security.is_empty() || raw_security == "--" {
            String::new()
        } else {
            raw_security.to_string()
        };
        if let Some(existing) = networks.iter_mut().find(|net| net.ssid == ssid) {
            existing.active |= active;
            existing.signal = existing.signal.max(signal);
            if existing.security.is_empty() {
                existing.security = security;
            }
            existing.saved |= saved.contains(&existing.ssid);
        } else {
            let is_saved = saved.contains(&ssid);
            networks.push(WifiNetwork {
                ssid,
                signal,
                security,
                active,
                saved: is_saved,
            });
        }
    }
    networks.sort_by(|a, b| {
        b.active
            .cmp(&a.active)
            .then_with(|| b.signal.cmp(&a.signal))
            .then_with(|| a.ssid.to_lowercase().cmp(&b.ssid.to_lowercase()))
    });

    WifiState {
        enabled,
        interface,
        active_connection,
        networks,
    }
}

#[derive(Clone)]
struct BtDevice {
    mac: String,
    name: String,
    paired: bool,
    connected: bool,
}

struct BtState {
    powered: bool,
    devices: Vec<BtDevice>,
}

fn read_bluetooth_powered() -> bool {
    run_read("bluetoothctl", &["show"])
        .map(|text| {
            text.lines()
                .find_map(|line| line.trim().strip_prefix("Powered:"))
                .map(|value| value.trim() == "yes")
                .unwrap_or(false)
        })
        .unwrap_or(false)
}

fn bt_mac_set(args: &[&str]) -> HashSet<String> {
    let mut set = HashSet::new();
    if let Some(text) = run_read("bluetoothctl", args) {
        for line in text.lines() {
            if let Some(rest) = line.trim().strip_prefix("Device ") {
                if let Some((mac, _)) = rest.split_once(' ') {
                    set.insert(mac.to_ascii_uppercase());
                }
            }
        }
    }
    set
}

fn read_bluetooth_state() -> BtState {
    let powered = read_bluetooth_powered();
    if !powered {
        return BtState {
            powered,
            devices: Vec::new(),
        };
    }
    let paired = bt_mac_set(&["devices", "Paired"]);
    let connected = bt_mac_set(&["devices", "Connected"]);
    let text = run_read("bluetoothctl", &["devices"]).unwrap_or_default();
    let mut devices = Vec::new();
    for line in text.lines() {
        let Some(rest) = line.trim().strip_prefix("Device ") else {
            continue;
        };
        let Some((mac, name)) = rest.split_once(' ') else {
            continue;
        };
        let mac = mac.trim().to_ascii_uppercase();
        if mac.len() != 17 || !mac.contains(':') {
            continue;
        }
        let name = name.trim();
        let name = if name.is_empty() {
            mac.clone()
        } else {
            name.to_string()
        };
        devices.push(BtDevice {
            paired: paired.contains(&mac),
            connected: connected.contains(&mac),
            mac,
            name,
        });
    }
    devices.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then_with(|| b.paired.cmp(&a.paired))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    BtState { powered, devices }
}

/// Sends a command to bluetoothctl and treats its "Failed ..." messages as
/// errors too, since bluetoothctl often exits 0 even when the action failed.
fn run_bluetooth(args: &[&str]) -> Result<String, String> {
    let output = Command::new("bluetoothctl")
        .args(args)
        .output()
        .map_err(|err| format!("could not run bluetoothctl: {err}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let text = format!("{stdout}\n{stderr}");
    let lower = text.to_lowercase();
    if !output.status.success() {
        let message = if !stderr.trim().is_empty() {
            stderr.to_string()
        } else {
            stdout.to_string()
        };
        return Err(summarize_bt(&message));
    }
    if lower.contains("org.bluez.error.alreadyexists")
        || lower.contains("already exists")
        || lower.contains("already connected")
    {
        return Ok(text.trim().to_string());
    }
    let bad = text.lines().any(|line| {
        let line = line.to_lowercase();
        line.contains("failed to ")
            || line.contains("not available")
            || line.contains("not found")
            || line.contains("no default controller")
            || line.contains("org.bluez.error")
    });
    if bad {
        return Err(summarize_bt(&text));
    }
    Ok(text.trim().to_string())
}

fn summarize_bt(text: &str) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let picked = lines
        .iter()
        .find(|line| {
            let lower = line.to_lowercase();
            lower.contains("failed")
                || lower.contains("error")
                || lower.contains("not available")
                || lower.contains("not found")
        })
        .or_else(|| lines.last())
        .copied()
        .unwrap_or("Bluetooth command failed");
    truncate_message(picked)
}

#[derive(Clone)]
struct AudioDevice {
    name: String,
    description: String,
    selected: bool,
}

struct AudioState {
    sinks: Vec<AudioDevice>,
    sources: Vec<AudioDevice>,
    volume: i32,
    muted: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AudioKind {
    Output,
    Input,
}

fn parse_volume_percent(text: &str) -> Option<i32> {
    let percent = text.find('%')?;
    let digits: String = text[..percent]
        .chars()
        .rev()
        .skip_while(|ch| ch.is_whitespace())
        .take_while(|ch| ch.is_ascii_digit())
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    digits.parse::<i32>().ok().map(|value| value.clamp(0, 100))
}

fn parse_audio_devices(text: &str, default_name: &str, skip_monitors: bool) -> Vec<AudioDevice> {
    let mut devices = Vec::new();
    let mut name: Option<String> = None;
    let mut description: Option<String> = None;

    let flush = |name: &mut Option<String>,
                 description: &mut Option<String>,
                 devices: &mut Vec<AudioDevice>| {
        let Some(device_name) = name.take() else {
            description.take();
            return;
        };
        let device_description = description
            .take()
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| device_name.clone());
        if skip_monitors
            && (device_name.ends_with(".monitor") || device_description.starts_with("Monitor of"))
        {
            return;
        }
        devices.push(AudioDevice {
            selected: device_name == default_name,
            name: device_name,
            description: device_description,
        });
    };

    for line in text.lines() {
        if line.starts_with("Sink #") || line.starts_with("Source #") {
            flush(&mut name, &mut description, &mut devices);
            continue;
        }
        let trimmed = line.trim();
        if name.is_none() {
            if let Some(value) = trimmed.strip_prefix("Name:") {
                name = Some(value.trim().to_string());
                continue;
            }
        }
        if description.is_none() {
            if let Some(value) = trimmed.strip_prefix("Description:") {
                description = Some(value.trim().to_string());
            }
        }
    }
    flush(&mut name, &mut description, &mut devices);
    devices.sort_by(|a, b| {
        b.selected.cmp(&a.selected).then_with(|| {
            a.description
                .to_lowercase()
                .cmp(&b.description.to_lowercase())
        })
    });
    devices
}

fn read_audio_state() -> AudioState {
    let default_sink = run_read("pactl", &["get-default-sink"])
        .unwrap_or_default()
        .trim()
        .to_string();
    let default_source = run_read("pactl", &["get-default-source"])
        .unwrap_or_default()
        .trim()
        .to_string();
    let sinks_text = run_read("pactl", &["list", "sinks"]).unwrap_or_default();
    let sources_text = run_read("pactl", &["list", "sources"]).unwrap_or_default();
    let sinks = parse_audio_devices(&sinks_text, &default_sink, false);
    let sources = parse_audio_devices(&sources_text, &default_source, true);
    let volume = run_read("pactl", &["get-sink-volume", "@DEFAULT_SINK@"])
        .and_then(|text| parse_volume_percent(&text))
        .unwrap_or(0);
    let muted = run_read("pactl", &["get-sink-mute", "@DEFAULT_SINK@"])
        .map(|text| text.to_lowercase().contains("mute: yes"))
        .unwrap_or(false);
    AudioState {
        sinks,
        sources,
        volume,
        muted,
    }
}

// ---------------------------------------------------------------------------
// Wi-Fi page
// ---------------------------------------------------------------------------

fn wifi_signal_icon(signal: u32) -> &'static str {
    match signal {
        81..=100 => "network-wireless-signal-excellent-symbolic",
        60..=80 => "network-wireless-signal-good-symbolic",
        40..=59 => "network-wireless-signal-ok-symbolic",
        1..=39 => "network-wireless-signal-weak-symbolic",
        _ => "network-wireless-signal-none-symbolic",
    }
}

fn refresh_network(view: &Rc<ControlView>) {
    let state = read_wifi_state();
    let tile_style = view.wifi_tile.style_context();
    if state.enabled {
        tile_style.add_class("on");
    } else {
        tile_style.remove_class("on");
    }
    let tile_state = if !state.enabled {
        "Off".to_string()
    } else if let Some(network) = state.networks.iter().find(|network| network.active) {
        network.ssid.clone()
    } else if let Some(connection) = state.active_connection.as_ref() {
        connection.clone()
    } else {
        "Not connected".to_string()
    };
    view.wifi_tile_state.set_text(&tile_state);

    if let Some(expanded) = view.expanded_wifi.borrow().clone() {
        let still_available = state.networks.iter().any(|network| {
            network.ssid == expanded
                && !network.active
                && !network.saved
                && !network.security.is_empty()
        });
        if !still_available {
            *view.expanded_wifi.borrow_mut() = None;
        }
    }

    clear(&view.wifi_content);
    let (heading, _) = heading_row("NETWORKS");
    let scan = pill_button("view-refresh-symbolic", "Scan");
    scan.set_sensitive(state.enabled);
    {
        let weak = Rc::downgrade(view);
        scan.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                scan_wifi(&view);
            }
        });
    }
    heading.pack_end(&scan, false, false, 0);
    view.wifi_content.pack_start(&heading, false, false, 0);

    if !state.enabled {
        view.wifi_content.pack_start(
            &empty_label("Wi-Fi is off. Turn it on to see nearby networks."),
            false,
            false,
            0,
        );
        view.wifi_content.show_all();
        return;
    }
    if state.networks.is_empty() {
        view.wifi_content.pack_start(
            &empty_label("No Wi-Fi networks found. Try Scan."),
            false,
            false,
            0,
        );
        view.wifi_content.show_all();
        return;
    }

    let active_profile = state.active_connection.clone();
    let interface = state.interface.clone();
    let animate_expand = view.animate_wifi_expand.replace(false);
    let list = list_box();
    for network in state.networks {
        let row = build_network_row(
            view,
            &network,
            interface.as_deref(),
            active_profile.as_deref(),
            animate_expand,
        );
        list.add(&row);
    }
    view.wifi_content.pack_start(&list, false, false, 0);
    view.wifi_content.show_all();
}

fn build_network_row(
    view: &Rc<ControlView>,
    network: &WifiNetwork,
    interface: Option<&str>,
    active_profile: Option<&str>,
    animate_expand: bool,
) -> gtk::ListBoxRow {
    let expanded = !network.active
        && !network.saved
        && !network.security.is_empty()
        && view.expanded_wifi.borrow().as_deref() == Some(network.ssid.as_str());

    let list_row = gtk::ListBoxRow::new();
    list_row.set_activatable(false);
    list_row.style_context().add_class("warm-moon-control-row");
    if view.clicked_wifi.borrow().as_deref() == Some(network.ssid.as_str()) {
        list_row.style_context().add_class("clicked");
    }
    if network.active {
        list_row.style_context().add_class("selected");
    }
    if expanded {
        list_row.style_context().add_class("expanded");
    }

    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);

    let main = gtk::Button::new();
    main.set_relief(gtk::ReliefStyle::None);
    main.set_focus_on_click(false);
    main.set_hexpand(true);
    main.style_context().add_class("warm-moon-control-row-main");

    let content = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    content.set_hexpand(true);
    let signal_icon = icon(wifi_signal_icon(network.signal), 20);
    signal_icon
        .style_context()
        .add_class("warm-moon-control-icon");
    if network.active {
        signal_icon.style_context().add_class("on");
    }
    content.pack_start(&signal_icon, false, false, 0);

    let texts = gtk::Box::new(gtk::Orientation::Vertical, 2);
    texts.set_hexpand(true);
    let title = text_label(&network.ssid, "warm-moon-control-row-title");
    title.set_ellipsize(EllipsizeMode::End);
    title.set_hexpand(true);
    let detail = if network.security.is_empty() {
        "Open".to_string()
    } else {
        format!("{} · {}%", network.security, network.signal)
    };
    let subtitle_text = if network.active {
        format!("Connected · {detail}")
    } else if network.saved {
        format!("Saved · {detail}")
    } else {
        detail
    };
    let subtitle = text_label(&subtitle_text, "warm-moon-control-row-sub");
    subtitle.set_ellipsize(EllipsizeMode::End);
    texts.pack_start(&title, false, false, 0);
    texts.pack_start(&subtitle, false, false, 0);
    content.pack_start(&texts, true, true, 0);
    main.add(&content);
    row.pack_start(&main, true, true, 0);

    bind_press_feedback(&main, &list_row);

    {
        let weak = Rc::downgrade(view);
        let ssid = network.ssid.clone();
        let active = network.active;
        let saved = network.saved;
        let secured = !network.security.is_empty();
        let list_row_widget = list_row.clone();
        main.connect_clicked(move |_| {
            let Some(view) = weak.upgrade() else {
                return;
            };
            *view.clicked_wifi.borrow_mut() = Some(ssid.clone());
            mark_clicked_row(&list_row_widget);
            if active {
                return;
            }
            if saved {
                connect_wifi_saved(&view, &ssid);
            } else if secured {
                toggle_wifi_expand(&view, &ssid);
            } else {
                connect_wifi_open(&view, &ssid);
            }
        });
    }

    // While the password field is open, Connect lives in that bottom row
    // instead of staying in the network's top row.
    if !expanded {
        let action = small_button(
            if network.active {
                "Disconnect"
            } else {
                "Connect"
            },
            "warm-moon-control-action",
        );
        bind_press_feedback(&action, &list_row);
        let action_style = action.style_context();
        if network.active {
            action_style.add_class("danger");
        } else {
            action_style.add_class("accent");
        }

        {
            let weak = Rc::downgrade(view);
            let ssid = network.ssid.clone();
            let active = network.active;
            let saved = network.saved;
            let secured = !network.security.is_empty();
            let interface = interface.map(str::to_string);
            let profile = active_profile.map(str::to_string);
            let list_row_widget = list_row.clone();
            action.connect_clicked(move |_| {
                let Some(view) = weak.upgrade() else {
                    return;
                };
                *view.clicked_wifi.borrow_mut() = Some(ssid.clone());
                mark_clicked_row(&list_row_widget);
                if active {
                    disconnect_wifi(&view, &ssid, interface.as_deref(), profile.as_deref());
                } else if saved {
                    connect_wifi_saved(&view, &ssid);
                } else if secured {
                    toggle_wifi_expand(&view, &ssid);
                } else {
                    connect_wifi_open(&view, &ssid);
                }
            });
        }

        row.pack_end(&action, false, false, 0);
    }

    if expanded {
        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        column.pack_start(&row, false, false, 0);

        let password_row = build_password_row(view, &network.ssid);
        let revealer = gtk::Revealer::new();
        revealer.set_transition_type(gtk::RevealerTransitionType::SlideDown);
        revealer.set_transition_duration(180);
        revealer.add(&password_row);
        if animate_expand {
            revealer.set_reveal_child(false);
            revealer.connect_map(|revealer| {
                let revealer = revealer.clone();
                glib::idle_add_local_once(move || {
                    revealer.set_reveal_child(true);
                });
            });
        } else {
            revealer.set_reveal_child(true);
        }
        column.pack_start(&revealer, false, false, 0);
        list_row.add(&column);
    } else {
        list_row.add(&row);
    }
    list_row
}

fn build_password_row(view: &Rc<ControlView>, ssid: &str) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    row.style_context().add_class("warm-moon-control-password");

    let entry = gtk::Entry::new();
    entry.set_placeholder_text(Some("Password"));
    entry.set_visibility(false);
    entry.set_input_purpose(gtk::InputPurpose::Password);
    entry.set_hexpand(true);
    entry.style_context().add_class("warm-moon-control-entry");
    let connect = small_button("Connect", "warm-moon-control-action");
    connect.style_context().add_class("accent");

    {
        let weak = Rc::downgrade(view);
        let ssid = ssid.to_string();
        let entry = entry.clone();
        connect.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                submit_wifi_password(&view, &ssid, &entry);
            }
        });
    }
    {
        let weak = Rc::downgrade(view);
        let ssid = ssid.to_string();
        let entry_target = entry.clone();
        entry.connect_activate(move |_| {
            if let Some(view) = weak.upgrade() {
                submit_wifi_password(&view, &ssid, &entry_target);
            }
        });
    }

    row.pack_start(&entry, true, true, 0);
    row.pack_end(&connect, false, false, 0);
    row
}

fn toggle_wifi_expand(view: &Rc<ControlView>, ssid: &str) {
    let opening = {
        let mut expanded = view.expanded_wifi.borrow_mut();
        if expanded.as_deref() == Some(ssid) {
            *expanded = None;
            false
        } else {
            *expanded = Some(ssid.to_string());
            true
        }
    };
    if opening {
        view.animate_wifi_expand.set(true);
    }
    defer(view, |view| refresh_network(view));
}

fn submit_wifi_password(view: &Rc<ControlView>, ssid: &str, entry: &gtk::Entry) {
    let password = entry.text().to_string();
    if password.is_empty() {
        set_status(&view.wifi_status, "Enter the Wi-Fi password.", true);
        return;
    }
    connect_wifi_password(view, ssid, &password);
}

fn wifi_action<F>(view: &Rc<ControlView>, message: String, task: F, success_message: String)
where
    F: FnOnce() -> Result<String, String> + Send + 'static,
{
    if view.busy.get() {
        return;
    }
    view.busy.set(true);
    set_status(&view.wifi_status, &message, false);
    let weak = Rc::downgrade(view);
    spawn_async(task, move |result| {
        let Some(view) = weak.upgrade() else {
            return;
        };
        view.busy.set(false);
        match result {
            Ok(_) => {
                *view.expanded_wifi.borrow_mut() = None;
                set_status(&view.wifi_status, &success_message, false);
            }
            Err(error) => {
                set_status(&view.wifi_status, &format!("Wi-Fi: {error}"), true);
            }
        }
        refresh_network(&view);
    });
}

fn connect_wifi_saved(view: &Rc<ControlView>, ssid: &str) {
    let ssid_clone = ssid.to_string();
    let success_ssid = ssid.to_string();
    wifi_action(
        view,
        format!("Connecting to {ssid}…"),
        move || {
            let up = run_args("nmcli", &["connection", "up", "id", &ssid_clone]);
            if up.is_ok() {
                return up;
            }
            run_args("nmcli", &["device", "wifi", "connect", &ssid_clone])
        },
        format!("Connected to {success_ssid}"),
    );
}

fn connect_wifi_open(view: &Rc<ControlView>, ssid: &str) {
    let ssid_clone = ssid.to_string();
    let success_ssid = ssid.to_string();
    wifi_action(
        view,
        format!("Connecting to {ssid}…"),
        move || run_args("nmcli", &["device", "wifi", "connect", &ssid_clone]),
        format!("Connected to {success_ssid}"),
    );
}

fn connect_wifi_password(view: &Rc<ControlView>, ssid: &str, password: &str) {
    let ssid_clone = ssid.to_string();
    let password = password.to_string();
    let success_ssid = ssid.to_string();
    wifi_action(
        view,
        format!("Connecting to {ssid}…"),
        move || {
            run_args(
                "nmcli",
                &[
                    "device",
                    "wifi",
                    "connect",
                    &ssid_clone,
                    "password",
                    &password,
                ],
            )
        },
        format!("Connected to {success_ssid}"),
    );
}

fn disconnect_wifi(
    view: &Rc<ControlView>,
    ssid: &str,
    interface: Option<&str>,
    profile: Option<&str>,
) {
    if view.busy.get() {
        return;
    }
    view.busy.set(true);
    set_status(
        &view.wifi_status,
        &format!("Disconnecting from {ssid}…"),
        false,
    );
    let weak = Rc::downgrade(view);
    let success_ssid = ssid.to_string();
    let interface = interface.map(str::to_string);
    let profile = profile.map(str::to_string);
    spawn_async(
        move || {
            if let Some(profile) = profile.as_deref() {
                let down = run_args("nmcli", &["connection", "down", "id", profile]);
                if down.is_ok() {
                    return down;
                }
                if let Some(interface) = interface.as_deref() {
                    return run_args("nmcli", &["device", "disconnect", interface]);
                }
                return down;
            }
            if let Some(interface) = interface.as_deref() {
                return run_args("nmcli", &["device", "disconnect", interface]);
            }
            Err("No Wi-Fi device found".to_string())
        },
        move |result| {
            let Some(view) = weak.upgrade() else {
                return;
            };
            view.busy.set(false);
            match result {
                Ok(_) => set_status(
                    &view.wifi_status,
                    &format!("Disconnected from {success_ssid}"),
                    false,
                ),
                Err(error) => {
                    set_status(&view.wifi_status, &format!("Wi-Fi: {error}"), true);
                }
            }
            refresh_network(&view);
        },
    );
}

fn toggle_wifi_radio(view: &Rc<ControlView>) {
    if view.busy.get() {
        return;
    }
    let enabled = read_wifi_enabled();
    let target = if enabled { "off" } else { "on" };
    let message = if enabled {
        "Turning Wi-Fi off…"
    } else {
        "Turning Wi-Fi on…"
    };
    view.busy.set(true);
    set_status(&view.wifi_status, message, false);
    let weak = Rc::downgrade(view);
    spawn_async(
        move || run_args("nmcli", &["radio", "wifi", target]),
        move |result| {
            let Some(view) = weak.upgrade() else {
                return;
            };
            view.busy.set(false);
            match result {
                Ok(_) => set_status(&view.wifi_status, "", false),
                Err(error) => {
                    set_status(&view.wifi_status, &format!("Wi-Fi: {error}"), true);
                }
            }
            refresh_network(&view);
        },
    );
}

fn scan_wifi(view: &Rc<ControlView>) {
    if view.busy.get() {
        return;
    }
    view.busy.set(true);
    set_status(&view.wifi_status, "Scanning for networks…", false);
    let weak = Rc::downgrade(view);
    spawn_async(
        || {
            // A rescan can be refused when one just happened; the existing
            // list is still there, so only a missing tool is fatal here.
            Command::new("nmcli")
                .args(["device", "wifi", "rescan"])
                .output()
                .map_err(|err| format!("could not run nmcli: {err}"))?;
            std::thread::sleep(Duration::from_millis(1200));
            Ok(String::new())
        },
        move |result| {
            let Some(view) = weak.upgrade() else {
                return;
            };
            view.busy.set(false);
            match result {
                Ok(_) => set_status(&view.wifi_status, "", false),
                Err(error) => {
                    set_status(&view.wifi_status, &format!("Wi-Fi scan: {error}"), true);
                }
            }
            refresh_network(&view);
        },
    );
}

// ---------------------------------------------------------------------------
// Bluetooth page
// ---------------------------------------------------------------------------

fn refresh_bluetooth(view: &Rc<ControlView>) {
    let state = read_bluetooth_state();
    let tile_style = view.bt_tile.style_context();
    if state.powered {
        tile_style.add_class("on");
    } else {
        tile_style.remove_class("on");
    }
    view.bt_tile_state
        .set_text(if state.powered { "On" } else { "Off" });

    clear(&view.bt_content);
    let (heading, _) = heading_row("DEVICES");
    let scan = pill_button("view-refresh-symbolic", "Scan");
    scan.set_sensitive(state.powered);
    {
        let weak = Rc::downgrade(view);
        scan.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                scan_bluetooth(&view);
            }
        });
    }
    heading.pack_end(&scan, false, false, 0);
    view.bt_content.pack_start(&heading, false, false, 0);

    if !state.powered {
        view.bt_content.pack_start(
            &empty_label("Bluetooth is off. Turn it on to pair devices."),
            false,
            false,
            0,
        );
        view.bt_content.show_all();
        return;
    }
    if state.devices.is_empty() {
        view.bt_content.pack_start(
            &empty_label("No Bluetooth devices found. Try Scan."),
            false,
            false,
            0,
        );
        view.bt_content.show_all();
        return;
    }
    let list = list_box();
    for device in state.devices {
        let row = build_bt_row(view, &device);
        list.add(&row);
    }
    view.bt_content.pack_start(&list, false, false, 0);
    view.bt_content.show_all();
}

fn build_bt_row(view: &Rc<ControlView>, device: &BtDevice) -> gtk::ListBoxRow {
    let list_row = gtk::ListBoxRow::new();
    list_row.set_activatable(false);
    list_row.style_context().add_class("warm-moon-control-row");
    if view.clicked_bt.borrow().as_deref() == Some(device.mac.as_str()) {
        list_row.style_context().add_class("clicked");
    }
    if device.connected {
        list_row.style_context().add_class("selected");
    }

    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);

    let main = gtk::Button::new();
    main.set_relief(gtk::ReliefStyle::None);
    main.set_focus_on_click(false);
    main.set_hexpand(true);
    main.style_context().add_class("warm-moon-control-row-main");

    let content = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    content.set_hexpand(true);
    let device_icon = icon("bluetooth-symbolic", 20);
    device_icon
        .style_context()
        .add_class("warm-moon-control-icon");
    if device.connected {
        device_icon.style_context().add_class("on");
    }
    content.pack_start(&device_icon, false, false, 0);

    let texts = gtk::Box::new(gtk::Orientation::Vertical, 2);
    texts.set_hexpand(true);
    let title = text_label(&device.name, "warm-moon-control-row-title");
    title.set_ellipsize(EllipsizeMode::End);
    title.set_hexpand(true);
    let status = if device.connected {
        "Connected"
    } else if device.paired {
        "Paired"
    } else {
        "Available"
    };
    let subtitle = text_label(
        &format!("{status} · {}", device.mac),
        "warm-moon-control-row-sub",
    );
    subtitle.set_ellipsize(EllipsizeMode::End);
    texts.pack_start(&title, false, false, 0);
    texts.pack_start(&subtitle, false, false, 0);
    content.pack_start(&texts, true, true, 0);
    main.add(&content);
    row.pack_start(&main, true, true, 0);

    let (label, class) = if device.connected {
        ("Disconnect", "danger")
    } else if device.paired {
        ("Connect", "accent")
    } else {
        ("Pair", "accent")
    };
    bind_press_feedback(&main, &list_row);

    let action = small_button(label, "warm-moon-control-action");
    action.style_context().add_class(class);
    bind_press_feedback(&action, &list_row);

    {
        let weak = Rc::downgrade(view);
        let device = device.clone();
        let list_row_widget = list_row.clone();
        main.connect_clicked(move |_| {
            let Some(view) = weak.upgrade() else {
                return;
            };
            *view.clicked_bt.borrow_mut() = Some(device.mac.clone());
            mark_clicked_row(&list_row_widget);
            if device.connected {
                return;
            }
            if device.paired {
                connect_bluetooth(&view, &device);
            } else {
                pair_bluetooth(&view, &device);
            }
        });
    }
    {
        let weak = Rc::downgrade(view);
        let device = device.clone();
        let list_row_widget = list_row.clone();
        action.connect_clicked(move |_| {
            let Some(view) = weak.upgrade() else {
                return;
            };
            *view.clicked_bt.borrow_mut() = Some(device.mac.clone());
            mark_clicked_row(&list_row_widget);
            if device.connected {
                disconnect_bluetooth(&view, &device);
            } else if device.paired {
                connect_bluetooth(&view, &device);
            } else {
                pair_bluetooth(&view, &device);
            }
        });
    }

    row.pack_end(&action, false, false, 0);
    list_row.add(&row);
    list_row
}

fn bt_action<F>(view: &Rc<ControlView>, message: String, task: F, success_message: String)
where
    F: FnOnce() -> Result<String, String> + Send + 'static,
{
    if view.busy.get() {
        return;
    }
    view.busy.set(true);
    set_status(&view.bt_status, &message, false);
    let weak = Rc::downgrade(view);
    spawn_async(task, move |result| {
        let Some(view) = weak.upgrade() else {
            return;
        };
        view.busy.set(false);
        match result {
            Ok(_) => set_status(&view.bt_status, &success_message, false),
            Err(error) => {
                set_status(&view.bt_status, &format!("Bluetooth: {error}"), true);
            }
        }
        refresh_bluetooth(&view);
    });
}

fn connect_bluetooth(view: &Rc<ControlView>, device: &BtDevice) {
    let mac = device.mac.clone();
    let name = device.name.clone();
    bt_action(
        view,
        format!("Connecting to {name}…"),
        move || run_bluetooth(&["connect", &mac]),
        format!("Connected to {name}"),
    );
}

fn disconnect_bluetooth(view: &Rc<ControlView>, device: &BtDevice) {
    let mac = device.mac.clone();
    let name = device.name.clone();
    bt_action(
        view,
        format!("Disconnecting from {name}…"),
        move || run_bluetooth(&["disconnect", &mac]),
        format!("Disconnected from {name}"),
    );
}

fn pair_bluetooth(view: &Rc<ControlView>, device: &BtDevice) {
    let mac = device.mac.clone();
    let name = device.name.clone();
    bt_action(
        view,
        format!("Pairing with {name}…"),
        move || {
            run_bluetooth(&["pair", &mac])?;
            let _ = run_bluetooth(&["trust", &mac]);
            run_bluetooth(&["connect", &mac])
        },
        format!("Connected to {name}"),
    );
}

fn scan_bluetooth(view: &Rc<ControlView>) {
    if view.busy.get() {
        return;
    }
    if !read_bluetooth_powered() {
        set_status(&view.bt_status, "Turn on Bluetooth first.", true);
        return;
    }
    view.busy.set(true);
    set_status(&view.bt_status, "Scanning for devices…", false);
    let weak = Rc::downgrade(view);
    spawn_async(
        || {
            // --timeout makes bluetoothctl exit after the scan instead of
            // staying in its interactive loop.
            let output = Command::new("bluetoothctl")
                .args(["--timeout", "6", "scan", "on"])
                .output()
                .map_err(|err| format!("could not run bluetoothctl: {err}"))?;
            let text = format!(
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            let lower = text.to_lowercase();
            // bluetoothctl can leave a non-zero status when --timeout ends
            // the scan, so only a real error message makes the scan fail.
            if lower.contains("failed to ")
                || lower.contains("not available")
                || lower.contains("no default controller")
                || lower.contains("org.bluez.error")
            {
                return Err(summarize_bt(&text));
            }
            Ok(String::new())
        },
        move |result| {
            let Some(view) = weak.upgrade() else {
                return;
            };
            view.busy.set(false);
            match result {
                Ok(_) => set_status(&view.bt_status, "", false),
                Err(error) => {
                    set_status(&view.bt_status, &format!("Bluetooth scan: {error}"), true);
                }
            }
            refresh_bluetooth(&view);
        },
    );
}

fn toggle_bluetooth_power(view: &Rc<ControlView>) {
    if view.busy.get() {
        return;
    }
    let powered = read_bluetooth_powered();
    let target = if powered { "off" } else { "on" };
    let message = if powered {
        "Turning Bluetooth off…"
    } else {
        "Turning Bluetooth on…"
    };
    view.busy.set(true);
    set_status(&view.bt_status, message, false);
    let weak = Rc::downgrade(view);
    spawn_async(
        move || run_bluetooth(&["power", target]),
        move |result| {
            let Some(view) = weak.upgrade() else {
                return;
            };
            view.busy.set(false);
            match result {
                Ok(_) => set_status(&view.bt_status, "", false),
                Err(error) => {
                    set_status(&view.bt_status, &format!("Bluetooth: {error}"), true);
                }
            }
            refresh_bluetooth(&view);
        },
    );
}

// ---------------------------------------------------------------------------
// Sound page
// ---------------------------------------------------------------------------

fn refresh_sound(view: &Rc<ControlView>) {
    let state = read_audio_state();
    let tile_style = view.sound_tile.style_context();
    if state.muted {
        tile_style.remove_class("on");
    } else {
        tile_style.add_class("on");
    }
    view.sound_tile_state
        .set_text(if state.muted { "Muted" } else { "On" });

    clear(&view.sound_content);

    // --- Output volume ----------------------------------------------------
    let volume_card = gtk::Box::new(gtk::Orientation::Vertical, 8);
    volume_card
        .style_context()
        .add_class("warm-moon-control-volume");

    let volume_top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let volume_title = text_label("Output volume", "warm-moon-control-row-title");
    volume_title.set_hexpand(true);
    let percent_label = text_label(&format!("{}%", state.volume), "warm-moon-control-row-sub");
    percent_label.set_xalign(1.0);
    volume_top.pack_start(&volume_title, true, true, 0);
    volume_top.pack_end(&percent_label, false, false, 0);
    volume_card.pack_start(&volume_top, false, false, 0);

    let volume_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let mute_button = gtk::Button::new();
    mute_button.set_relief(gtk::ReliefStyle::None);
    mute_button.set_focus_on_click(false);
    mute_button.set_valign(gtk::Align::Center);
    mute_button.set_tooltip_text(Some(if state.muted { "Unmute" } else { "Mute" }));
    mute_button
        .style_context()
        .add_class("warm-moon-control-iconbutton");
    let mute_icon = icon(
        if state.muted {
            "audio-volume-muted-symbolic"
        } else {
            "audio-volume-high-symbolic"
        },
        18,
    );
    mute_button.set_image(Some(&mute_icon));
    {
        let weak = Rc::downgrade(view);
        mute_button.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                toggle_mute(&view);
            }
        });
    }
    volume_row.pack_start(&mute_button, false, false, 0);

    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
    scale.set_draw_value(false);
    scale.set_hexpand(true);
    scale.set_valign(gtk::Align::Center);
    scale.set_value(f64::from(state.volume));
    {
        let weak = Rc::downgrade(view);
        let percent_label = percent_label.clone();
        let generation = Rc::new(Cell::new(0u64));
        scale.connect_value_changed(move |scale| {
            let percent = scale.value().round().clamp(0.0, 100.0) as i32;
            percent_label.set_text(&format!("{percent}%"));
            let current = generation.get() + 1;
            generation.set(current);
            let generation = generation.clone();
            let weak = weak.clone();
            glib::timeout_add_local(Duration::from_millis(70), move || {
                if generation.get() == current {
                    if let Err(error) = set_output_volume(percent) {
                        if let Some(view) = weak.upgrade() {
                            set_status(&view.sound_status, &format!("Sound: {error}"), true);
                        }
                    }
                }
                glib::ControlFlow::Break
            });
        });
    }
    volume_row.pack_start(&scale, true, true, 0);
    volume_card.pack_start(&volume_row, false, false, 0);
    view.sound_content.pack_start(&volume_card, false, false, 0);

    // --- Output devices ---------------------------------------------------
    let (output_heading, _) = heading_row("OUTPUT DEVICES");
    view.sound_content
        .pack_start(&output_heading, false, false, 0);
    if state.sinks.is_empty() {
        view.sound_content
            .pack_start(&empty_label("No audio outputs found."), false, false, 0);
    } else {
        let list = list_box();
        for device in &state.sinks {
            let row = build_audio_row(view, device, AudioKind::Output);
            list.add(&row);
        }
        view.sound_content.pack_start(&list, false, false, 0);
    }

    // --- Input devices ----------------------------------------------------
    let (input_heading, _) = heading_row("INPUT DEVICES");
    view.sound_content
        .pack_start(&input_heading, false, false, 0);
    if state.sources.is_empty() {
        view.sound_content
            .pack_start(&empty_label("No audio inputs found."), false, false, 0);
    } else {
        let list = list_box();
        for device in &state.sources {
            let row = build_audio_row(view, device, AudioKind::Input);
            list.add(&row);
        }
        view.sound_content.pack_start(&list, false, false, 0);
    }
    view.sound_content.show_all();
}

fn build_audio_row(
    view: &Rc<ControlView>,
    device: &AudioDevice,
    kind: AudioKind,
) -> gtk::ListBoxRow {
    let list_row = gtk::ListBoxRow::new();
    list_row.set_activatable(false);
    list_row.style_context().add_class("warm-moon-control-row");
    let clicked = view
        .clicked_audio
        .borrow()
        .as_ref()
        .map_or(false, |(clicked_kind, name)| {
            *clicked_kind == kind && name == &device.name
        });
    if clicked {
        list_row.style_context().add_class("clicked");
    }
    if device.selected {
        list_row.style_context().add_class("selected");
    }

    let row = gtk::Button::new();
    row.set_relief(gtk::ReliefStyle::None);
    row.set_focus_on_click(false);
    row.set_hexpand(true);
    row.style_context().add_class("warm-moon-control-row-main");

    let content = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    content.set_hexpand(true);
    let device_icon = icon(
        match kind {
            AudioKind::Output => "audio-speakers-symbolic",
            AudioKind::Input => "audio-input-microphone-symbolic",
        },
        20,
    );
    device_icon
        .style_context()
        .add_class("warm-moon-control-icon");
    if device.selected {
        device_icon.style_context().add_class("on");
    }
    content.pack_start(&device_icon, false, false, 0);

    let texts = gtk::Box::new(gtk::Orientation::Vertical, 2);
    texts.set_hexpand(true);
    let title = text_label(&device.description, "warm-moon-control-row-title");
    title.set_ellipsize(EllipsizeMode::End);
    title.set_hexpand(true);
    let subtitle_text = match (kind, device.selected) {
        (AudioKind::Output, true) => "Default output",
        (AudioKind::Output, false) => "Select output",
        (AudioKind::Input, true) => "Default input",
        (AudioKind::Input, false) => "Select input",
    };
    let subtitle = text_label(subtitle_text, "warm-moon-control-row-sub");
    subtitle.set_ellipsize(EllipsizeMode::End);
    texts.pack_start(&title, false, false, 0);
    texts.pack_start(&subtitle, false, false, 0);
    content.pack_start(&texts, true, true, 0);

    if device.selected {
        let check = icon("object-select-symbolic", 16);
        check.style_context().add_class("warm-moon-control-check");
        content.pack_end(&check, false, false, 0);
    } else {
        let use_label = text_label("Use", "warm-moon-control-row-status");
        content.pack_end(&use_label, false, false, 0);
    }
    row.add(&content);

    bind_press_feedback(&row, &list_row);

    let name = device.name.clone();
    let weak = Rc::downgrade(view);
    let list_row_widget = list_row.clone();
    row.connect_clicked(move |_| {
        let Some(view) = weak.upgrade() else {
            return;
        };
        *view.clicked_audio.borrow_mut() = Some((kind, name.clone()));
        mark_clicked_row(&list_row_widget);
        match kind {
            AudioKind::Output => select_audio_output(&view, &name),
            AudioKind::Input => select_audio_input(&view, &name),
        }
    });
    list_row.add(&row);
    list_row
}

fn toggle_mute(view: &Rc<ControlView>) {
    match run_args("pactl", &["set-sink-mute", "@DEFAULT_SINK@", "toggle"]) {
        Ok(_) => {
            set_status(&view.sound_status, "", false);
            crate::bar::refresh_audio_state();
        }
        Err(error) => {
            set_status(&view.sound_status, &format!("Sound: {error}"), true);
        }
    }
    defer(view, |view| refresh_sound(view));
}

fn set_output_volume(percent: i32) -> Result<(), String> {
    let value = format!("{}%", percent.clamp(0, 100));
    run_args("pactl", &["set-sink-volume", "@DEFAULT_SINK@", &value]).map(|_| ())
}

fn select_audio_output(view: &Rc<ControlView>, name: &str) {
    match run_args("pactl", &["set-default-sink", name]) {
        Ok(_) => {
            set_status(&view.sound_status, "", false);
            if let Some(streams) = run_read("pactl", &["list", "short", "sink-inputs"]) {
                for line in streams.lines() {
                    if let Some(id) = line.split_whitespace().next() {
                        let _ = run_args("pactl", &["move-sink-input", id, name]);
                    }
                }
            }
            crate::bar::refresh_audio_state();
        }
        Err(error) => {
            set_status(&view.sound_status, &format!("Audio output: {error}"), true);
        }
    }
    defer(view, |view| refresh_sound(view));
}

fn select_audio_input(view: &Rc<ControlView>, name: &str) {
    match run_args("pactl", &["set-default-source", name]) {
        Ok(_) => {
            set_status(&view.sound_status, "", false);
            if let Some(streams) = run_read("pactl", &["list", "short", "source-outputs"]) {
                for line in streams.lines() {
                    if let Some(id) = line.split_whitespace().next() {
                        let _ = run_args("pactl", &["move-source-output", id, name]);
                    }
                }
            }
        }
        Err(error) => {
            set_status(&view.sound_status, &format!("Audio input: {error}"), true);
        }
    }
    defer(view, |view| refresh_sound(view));
}
