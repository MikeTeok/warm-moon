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
use gtk::gdk_pixbuf::Pixbuf;
use gtk::prelude::*;

use crate::anim;
use crate::calendar::CalendarContent;
use crate::config::Config;
use crate::fluid::{self, FluidReveal, RevealGeometry, RevealStyle};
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
/// Extra window height reserved below the tallest bar for the embedded
/// calendar panel. The panel is measured from the content when it opens and
/// lives inside the same tall bar window, whose shape masks the transparent
/// canvas while it is closed.
const CALENDAR_RESERVED_HEIGHT: f64 = 420.0;
/// Extra canvas below the settled panel for the height spring's overshoot and
/// the liquid bottom sag, like the reference prototype's padded viewport.
const CALENDAR_BOUNCE_ROOM: f64 = 64.0;
/// Fallback calendar content box, used only when GTK reports no meaningful
/// preferred size (for example while a widget is still hidden). A visible
/// calendar's measured natural size is used verbatim so the panel ends exactly
/// below the grid with no dead space.
const CALENDAR_FALLBACK_WIDTH: f64 = 250.0;
const CALENDAR_FALLBACK_HEIGHT: f64 = 240.0;

// Native music bar and its expanding panel, laid out from the eww `music`
// and `music_c` widgets: a row of previous/play/stop/next buttons followed by
// the scrolling track label, which opens a panel with cover art, title,
// controls and a seekable progress scale.
/// Gap between the last workspace dot and the music bar in a single bar.
const MUSIC_DOT_GAP: f64 = 8.0;
/// Gap between the workspace pill and the music pill in split mode. The music
/// bar gets its own feather-edged pill, matching eww's separate `musicbar`
/// dock beside `workspacebar`.
const MUSIC_PILL_GAP: f64 = 10.0;
/// Horizontal padding of the eww `.music_box` (1rem each side).
const MUSIC_BOX_PAD_X: f64 = 16.0;
/// Horizontal padding of each child inside `.music_box` (`0px 3px`).
const MUSIC_ITEM_PAD: f64 = 3.0;
/// Widest slice of the track label shown at once before it scrolls.
const MUSIC_LABEL_MAX: f64 = 180.0;
/// Eww font sizes: `.previous`/`.next` 20px, the other two inherit the bar text.
const MUSIC_BAR_SIDE_PX: f64 = 20.0;
const MUSIC_BAR_PLAY_PX: f64 = 14.0;
const MUSIC_GLYPH_PREVIOUS: &str = "\u{f04ae}";
const MUSIC_GLYPH_NEXT: &str = "\u{f04ad}";
const MUSIC_GLYPH_PLAY: &str = "\u{f04b}";
const MUSIC_GLYPH_PAUSE: &str = "\u{f04c}";
const MUSIC_GLYPH_STOP: &str = "\u{f04d}";
const MUSIC_GLYPH_NOTE: &str = "\u{f001}";
/// Panel geometry, mirroring `.music_vbox`, `.music_hbox` and the scale.
const MUSIC_PANEL_PAD_X: f64 = 16.0;
const MUSIC_PANEL_PAD_BOTTOM: f64 = 14.0;
const MUSIC_PANEL_GAP: f64 = 8.0;
const MUSIC_PANEL_COL_GAP: f64 = 16.0;
const MUSIC_ART_SIZE: f64 = 100.0;
const MUSIC_VBOX_W: f64 = 270.0;
const MUSIC_PANEL_CONTENT_H: f64 = 100.0;
const MUSIC_PANEL_LABEL_Y: f64 = 4.0;
const MUSIC_PANEL_LABEL_H: f64 = 18.0;
const MUSIC_PANEL_CONTROLS_Y: f64 = 26.0;
const MUSIC_PANEL_CONTROLS_H: f64 = 48.0;
const MUSIC_PANEL_PROGRESS_Y: f64 = 80.0;
const MUSIC_PANEL_PROGRESS_H: f64 = 8.0;
const MUSIC_PANEL_ART_RADIUS: f64 = 8.0;
/// `.music_hbox button`: 2rem text with 1rem side padding; prev/next 3rem.
const MUSIC_PANEL_PLAY_PX: f64 = 32.0;
const MUSIC_PANEL_SIDE_PX: f64 = 48.0;
const MUSIC_PANEL_BUTTON_PAD_X: f64 = 16.0;
/// Scale trough from eww: `#6e6e6e`.
const MUSIC_TROUGH: Rgba = Rgba::rgb(110.0 / 255.0, 110.0 / 255.0, 110.0 / 255.0);

/// The bar settings saved by the layout presets: split/full-width mode,
/// height, corner radius, shadow, edge gaps and reserved screen space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BarLayout {
    pub split: bool,
    pub height: f64,
    pub radius: f64,
    pub shadow: bool,
    pub vertical_gap: f64,
    pub horizontal_gap: f64,
    pub reserve: bool,
    pub reserve_gap: f64,
}

impl BarLayout {
    pub fn from_config(config: &Config) -> Self {
        Self {
            split: config.bar_split.unwrap_or(false),
            height: config
                .bar_height
                .unwrap_or(f64::from(DEFAULT_HEIGHT))
                .round()
                .clamp(f64::from(MIN_HEIGHT), f64::from(MAX_HEIGHT)),
            radius: config
                .bar_radius
                .unwrap_or(DEFAULT_RADIUS)
                .round()
                .clamp(0.0, MAX_RADIUS),
            shadow: config.bar_shadow.unwrap_or(true),
            vertical_gap: config.bar_vertical_gap.unwrap_or(0.0).round().max(0.0),
            horizontal_gap: config.bar_horizontal_gap.unwrap_or(0.0).round().max(0.0),
            reserve: config.bar_reserve.unwrap_or(true),
            reserve_gap: config.bar_reserve_gap.unwrap_or(0.0).round().max(0.0),
        }
    }

    pub fn apply_to(self, config: &mut Config) {
        config.bar_split = Some(self.split);
        config.bar_height = Some(self.height);
        config.bar_radius = Some(self.radius);
        config.bar_shadow = Some(self.shadow);
        config.bar_vertical_gap = Some(self.vertical_gap);
        config.bar_horizontal_gap = Some(self.horizontal_gap);
        config.bar_reserve = Some(self.reserve);
        config.bar_reserve_gap = Some(self.reserve_gap);
    }
}

/// Built-in bar layouts offered on the Bar settings page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarLayoutPreset {
    Separated,
    SingleFloating,
    Single,
}

impl BarLayoutPreset {
    pub const ALL: [BarLayoutPreset; 3] = [
        BarLayoutPreset::Separated,
        BarLayoutPreset::SingleFloating,
        BarLayoutPreset::Single,
    ];

    pub fn label(self) -> &'static str {
        match self {
            BarLayoutPreset::Separated => "Separated floating bar",
            BarLayoutPreset::SingleFloating => "Single floating bar",
            BarLayoutPreset::Single => "Single bar",
        }
    }

    pub fn layout(self) -> BarLayout {
        // Matches the shipped current bar configuration: height 33, 12 px
        // corners, 6 px edge gaps, shadow and reserved space with a 5 px gap.
        let separated = BarLayout {
            split: true,
            height: 33.0,
            radius: 12.0,
            shadow: true,
            vertical_gap: 6.0,
            horizontal_gap: 6.0,
            reserve: true,
            reserve_gap: 5.0,
        };
        match self {
            BarLayoutPreset::Separated => separated,
            BarLayoutPreset::SingleFloating => BarLayout {
                split: false,
                ..separated
            },
            BarLayoutPreset::Single => BarLayout {
                split: false,
                radius: 0.0,
                vertical_gap: 0.0,
                horizontal_gap: 0.0,
                ..separated
            },
        }
    }

    pub fn matching(layout: BarLayout) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|preset| preset.layout() == layout)
    }
}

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
/// Visible gap between the bluetooth and shutdown glyphs.
const GAP_BLUETOOTH_POWER: f64 = 8.0;
/// Visible gap between the volume and bluetooth glyphs.
const GAP_VOLUME_BLUETOOTH: f64 = 9.0;
/// Visible gap between the wifi and volume glyphs.
const GAP_WIFI_VOLUME: f64 = 8.0;
/// Visible gap between the logout and reboot glyphs. Eww packs the two actions
/// together in its revealer, so this is tighter than the gap to the shutdown
/// glyph.
const GAP_POWER_ACTIONS: f64 = 8.0;
/// Visible gap between the reboot glyph and the shutdown glyph.
const GAP_ACTIONS_POWER: f64 = 10.0;
/// How long the power actions take to slide out from behind the power glyph.
const REVEAL_MS: f64 = 220.0;

/// Shell actions for the power glyph. The Wi-Fi, volume and Bluetooth glyphs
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
    /// The container holding the bar drawing area and the embedded calendar.
    fixed: gtk::Fixed,
    /// Native calendar content, hidden while the date pill is collapsed.
    calendar: CalendarContent,
    /// Current bar height, shared with the draw closures. The window itself
    /// is taller to leave room for the calendar hanging below the bar.
    height: Rc<Cell<i32>>,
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
    /// Whether the bar is separated into short bars instead of one long one.
    split: Rc<Cell<bool>>,
    /// Live content state, needed to measure the separated bars when shaping
    /// the window.
    shared: Shared,
    /// Live theme palette and geometry, shared with the draw handler.
    theme: Rc<RefCell<DockTheme>>,
}

/// Final rectangle of the expanded date panel, in the bar window's
/// coordinates, plus the closed date pill it grows from.
#[derive(Clone, Copy, Debug)]
struct CalendarPanel {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    radius: f64,
    anchor_x: f64,
    content_x: f64,
    content_y: f64,
    closed_x: f64,
    closed_width: f64,
    bar_height: f64,
}

impl CalendarPanel {
    fn geometry(&self) -> RevealGeometry {
        RevealGeometry {
            x: self.x,
            y: self.y,
            width: self.width,
            height: self.height,
            radius: self.radius,
            anchor_x: self.anchor_x,
        }
    }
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
    /// Whether the pointer is over the date bar's hover background.
    date_hover: Rc<Cell<bool>>,
    /// Whether the date pill is currently expanded into the calendar.
    calendar_open: Rc<Cell<bool>>,
    /// Final calendar panel rectangle while it is open.
    calendar_panel: Rc<Cell<Option<CalendarPanel>>>,
    /// Liquid reveal while the date pill is opening; `None` once settled.
    calendar_reveal: Rc<RefCell<Option<FluidReveal>>>,
    /// Native music detector state shared with the draw and click handlers.
    music: Rc<RefCell<crate::music::Playback>>,
    /// Cover art loaded from the current MPRIS `artUrl`, keyed by that URL.
    music_cover: Rc<RefCell<Option<(String, Pixbuf)>>>,
    /// Interactive rectangles from the last music draw (bar and panel).
    music_hits: Rc<RefCell<Vec<MusicHitRect>>>,
    /// Music button/bar area under the pointer.
    music_hover: Rc<Cell<Option<(MusicArea, MusicHit)>>>,
    /// Rectangle of the music bar in the last draw, used to anchor its panel.
    music_bar: Rc<Cell<Option<MusicBarRect>>>,
    /// Whether the music bar is expanded into its track panel.
    music_open: Rc<Cell<bool>>,
    /// Final music panel rectangle while it is open.
    music_panel: Rc<Cell<Option<CalendarPanel>>>,
    /// Liquid reveal while the music panel opens or closes.
    music_reveal: Rc<RefCell<Option<FluidReveal>>>,
    /// Whether the pointer is dragging the panel's progress scale.
    music_drag: Rc<Cell<bool>>,
    /// Seek preview in seconds while dragging the progress scale.
    music_preview: Rc<Cell<Option<f64>>>,
    /// Set by the last draw when the progress bar or marquee needs redraws.
    music_animating: Rc<Cell<bool>>,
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

/// Which copy of the music UI a hit belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MusicArea {
    Bar,
    Panel,
}

/// Interactive music controls and click targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MusicHit {
    Previous,
    Play,
    Stop,
    Next,
    /// The bar label/background: toggles the expanding music panel.
    Toggle,
    /// The panel's progress scale: seeks on press/drag.
    Seek,
}

/// One clickable music rectangle in window coordinates.
#[derive(Clone, Copy, Debug)]
struct MusicHitRect {
    area: MusicArea,
    hit: MusicHit,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

/// Bounds of the music bar in window coordinates.
#[derive(Clone, Copy, Debug)]
struct MusicBarRect {
    x: f64,
    width: f64,
}

/// One horizontally padded item in the bar's music row.
#[derive(Clone, Copy, Debug, Default)]
struct MusicItemRect {
    x: f64,
    w: f64,
}

/// Measured eww-style music bar for one frame. The cached glyph layouts are
/// painted by the same pass that measured them.
struct MusicBarMetrics {
    width: f64,
    previous: MusicItemRect,
    play: MusicItemRect,
    stop: MusicItemRect,
    next: MusicItemRect,
    label: MusicItemRect,
    label_text: String,
    label_view_w: f64,
    previous_glyph: Glyph,
    play_glyph: Glyph,
    stop_glyph: Glyph,
    next_glyph: Glyph,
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
            date_hover: Rc::new(Cell::new(false)),
            calendar_open: Rc::new(Cell::new(false)),
            calendar_panel: Rc::new(Cell::new(None)),
            calendar_reveal: Rc::new(RefCell::new(None)),
            music: Rc::new(RefCell::new(crate::music::Playback::default())),
            music_cover: Rc::new(RefCell::new(None)),
            music_hits: Rc::new(RefCell::new(Vec::new())),
            music_hover: Rc::new(Cell::new(None)),
            music_bar: Rc::new(Cell::new(None)),
            music_open: Rc::new(Cell::new(false)),
            music_panel: Rc::new(Cell::new(None)),
            music_reveal: Rc::new(RefCell::new(None)),
            music_drag: Rc::new(Cell::new(false)),
            music_preview: Rc::new(Cell::new(None)),
            music_animating: Rc::new(Cell::new(false)),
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
            view.cancel_calendar();
            view.cancel_music();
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

/// Chooses between one full-width bar and separated bars (workspace, optional
/// music, clock and status). A no-op before the bar exists.
pub fn set_split(split: bool) {
    CURRENT_BAR.with(|slot| {
        let view = slot.borrow().as_ref().and_then(Weak::upgrade);
        if let Some(view) = view {
            view.cancel_calendar();
            view.cancel_music();
            view.split.set(split);
            view.apply_shape();
            view.area.queue_draw();
            view.shadow_area.queue_draw();
        }
    });
}

/// Re-applies the bar window's rounded shape, including the open calendar
/// panel, after the shell CSS or corner radius changes.
pub fn refresh_shape() {
    CURRENT_BAR.with(|slot| {
        let view = slot.borrow().as_ref().and_then(Weak::upgrade);
        if let Some(view) = view {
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

/// The X11 region of an expanding panel for the current reveal frame. While
/// the liquid mesh is in flight it uses the mesh; settled open uses the final
/// rounded panel and settled closed the original bar pill.
fn panel_frame_region(
    panel: &CalendarPanel,
    reveal: Option<&FluidReveal>,
    now: Instant,
) -> cairo::Region {
    match reveal {
        Some(reveal) => match reveal.frame_region(panel.geometry(), now) {
            Some(region) => region,
            None if reveal.opens() => {
                pill_shape_region(panel.x, panel.width, panel.height, panel.radius)
            }
            None => pill_shape_region(
                panel.closed_x,
                panel.closed_width,
                panel.bar_height,
                panel.radius,
            ),
        },
        None => pill_shape_region(panel.x, panel.width, panel.height, panel.radius),
    }
}

/// Builds a Pango layout at the bar's scaled text size; the clock and the
/// scrolling music label both use the desktop GTK font so they match eww.
fn scaled_layout(cr: &cairo::Context, font: &str, text: &str, scale: f64) -> pango::Layout {
    let layout = pangocairo::functions::create_layout(cr);
    let mut description = pango::FontDescription::from_string(font);
    if (scale - 1.0).abs() > f64::EPSILON {
        description.set_size((f64::from(description.size()) * scale) as i32);
    }
    layout.set_font_description(Some(&description));
    layout.set_text(text);
    layout
}

/// Width of the workspace dot row, without the pill's side padding.
fn dots_width(count: u32, scale: f64) -> f64 {
    (f64::from(count) * DOT_RADIUS * 2.0
        + f64::from(count.saturating_sub(1)) * DOT_GAP)
        * scale
}

/// Width of the workspace pill: the dots plus equal padding each side.
fn workspace_pill_width(height: f64, count: u32) -> f64 {
    let scale = bar_scale(height);
    2.0 * DOT_PAD * scale + dots_width(count.clamp(1, 16), scale)
}

/// Base (unexpanded) left edge of the music bar in the bar window. In split
/// mode it is a separate pill after the workspace pill, never merged into it;
/// in a single bar it sits after the workspace dots inside the one bar.
fn music_bar_origin(split: bool, height: f64, count: u32) -> f64 {
    let scale = bar_scale(height);
    let count = count.clamp(1, 16);
    if split {
        workspace_pill_width(height, count) + MUSIC_PILL_GAP * scale
    } else {
        let dots_right = DOT_PAD * scale + dots_width(count, scale);
        dots_right + MUSIC_DOT_GAP * scale
    }
}

/// Measures one eww-style music bar item at the bar's current height. All item
/// rectangles are relative to the bar's own left edge; the draw pass shifts
/// them to the pill origin and, while expanded, the recentred offset.
fn music_bar_layout(
    cr: &cairo::Context,
    font: &str,
    height: f64,
    shared: &Shared,
) -> Option<MusicBarMetrics> {
    let playback = shared.music.borrow();
    if !playback.visible() {
        return None;
    }
    let scale = bar_scale(height);

    let previous_glyph = Glyph::new(cr, font, MUSIC_GLYPH_PREVIOUS, MUSIC_BAR_SIDE_PX * scale);
    let play_glyph = Glyph::new(
        cr,
        font,
        if playback.status == crate::music::Status::Playing {
            MUSIC_GLYPH_PAUSE
        } else {
            MUSIC_GLYPH_PLAY
        },
        MUSIC_BAR_PLAY_PX * scale,
    );
    let stop_glyph = Glyph::new(cr, font, MUSIC_GLYPH_STOP, MUSIC_BAR_PLAY_PX * scale);
    let next_glyph = Glyph::new(cr, font, MUSIC_GLYPH_NEXT, MUSIC_BAR_SIDE_PX * scale);

    let label_text = playback.metadata.label();
    let label_full_w = if label_text.is_empty() {
        0.0
    } else {
        f64::from(scaled_layout(cr, font, &label_text, scale).pixel_size().0)
    };
    let label_view_w = label_full_w.min(MUSIC_LABEL_MAX * scale);

    let item_pad = MUSIC_ITEM_PAD * scale;
    let mut cursor = MUSIC_BOX_PAD_X * scale;
    let mut item = |glyph_w: f64| {
        let rect = MusicItemRect {
            x: cursor,
            w: glyph_w + 2.0 * item_pad,
        };
        cursor += rect.w;
        rect
    };
    let previous = item(previous_glyph.width);
    let play = item(play_glyph.width);
    let stop = item(stop_glyph.width);
    let next = item(next_glyph.width);
    let label = item(label_view_w);
    let width = cursor + MUSIC_BOX_PAD_X * scale;

    Some(MusicBarMetrics {
        width,
        previous,
        play,
        stop,
        next,
        label,
        label_text,
        label_view_w,
        previous_glyph,
        play_glyph,
        stop_glyph,
        next_glyph,
    })
}

/// Measures the music bar through a scratch Cairo context, for window shaping
/// and for anchoring the expanding panel before the next draw.
fn music_bar_rect_measured(
    split: bool,
    height: f64,
    font: &str,
    shared: &Shared,
) -> Option<MusicBarRect> {
    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 1, 1).ok()?;
    let cr = cairo::Context::new(&surface).ok()?;
    music_bar_layout(&cr, font, height, shared).map(|metrics| MusicBarRect {
        x: music_bar_origin(split, height, shared.count.get()),
        width: metrics.width,
    })
}

/// Computes the expanded music panel. Like eww's `music_ctrl` under its
/// `musicbar`, the panel's left edge lines up with the music bar (so it never
/// covers the workspace dots beside it), sliding left only when it would run
/// past the right edge of the screen.
fn music_panel_layout(
    width: f64,
    bar_h: f64,
    radius: f64,
    closed_x: f64,
    closed_width: f64,
) -> CalendarPanel {
    let content_w = MUSIC_ART_SIZE + MUSIC_PANEL_COL_GAP + MUSIC_VBOX_W;
    let available = (width - 8.0).max(1.0);
    let panel_w = (content_w + 2.0 * MUSIC_PANEL_PAD_X)
        .max(closed_width + 24.0)
        .min(available);
    let anchor_x = closed_x + closed_width / 2.0;
    let panel_x = closed_x.clamp(0.0, (width - panel_w).max(0.0));
    let content_x = panel_x + (panel_w - content_w) / 2.0;
    let content_y = bar_h + MUSIC_PANEL_GAP;
    let height = content_y + MUSIC_PANEL_CONTENT_H + MUSIC_PANEL_PAD_BOTTOM;
    CalendarPanel {
        x: panel_x,
        y: 0.0,
        width: panel_w,
        height,
        radius,
        anchor_x,
        content_x,
        content_y,
        closed_x,
        closed_width,
        bar_height: bar_h,
    }
}

/// The panel's progress trough in window coordinates.
fn music_panel_progress_rect(panel: &CalendarPanel) -> (f64, f64, f64, f64) {
    (
        panel.content_x + MUSIC_ART_SIZE + MUSIC_PANEL_COL_GAP,
        panel.content_y + MUSIC_PANEL_PROGRESS_Y,
        MUSIC_VBOX_W,
        MUSIC_PANEL_PROGRESS_H,
    )
}

/// Draws a single-line title inside a fixed viewport. Long titles while
/// playing scroll marquee-style (the eww `zscroll` effect, redrawn natively);
/// paused or short titles are ellipsized/centred. Returns whether it scrolls.
#[allow(clippy::too_many_arguments)]
fn draw_music_text(
    cr: &cairo::Context,
    font: &str,
    text: &str,
    scale: f64,
    x: f64,
    y: f64,
    viewport_w: f64,
    viewport_h: f64,
    color: Rgba,
    playing: bool,
    elapsed: f64,
    center_if_fits: bool,
) -> bool {
    if text.is_empty() || viewport_w <= 0.5 {
        return false;
    }
    let layout = scaled_layout(cr, font, text, scale);
    let (text_w, text_h) = layout.pixel_size();
    let text_w = f64::from(text_w);
    let overflow = text_w > viewport_w + 0.5;
    let top = y + (viewport_h - f64::from(text_h)) / 2.0;
    cr.set_source_rgba(color.r, color.g, color.b, color.a);

    if playing && overflow {
        let gap = crate::music::MARQUEE_GAP * scale;
        let offset = crate::music::marquee_offset(elapsed, text_w, viewport_w, gap);
        let cycle = text_w + gap.max(1.0);
        cr.save().ok();
        cr.rectangle(x, y - 1.0, viewport_w, viewport_h + 2.0);
        cr.clip();
        let mut index = 0;
        while index < 64 {
            let start = x - offset + f64::from(index) * cycle;
            if start >= x + viewport_w {
                break;
            }
            if start + text_w > x - 1.0 {
                cr.move_to(start.round(), top.round());
                pangocairo::functions::show_layout(cr, &layout);
            }
            index += 1;
        }
        cr.restore().ok();
        return true;
    }

    if overflow {
        layout.set_width((viewport_w * f64::from(pango::SCALE)).round() as i32);
        layout.set_ellipsize(pango::EllipsizeMode::End);
    }
    let draw_x = if center_if_fits && !overflow {
        x + (viewport_w - text_w) / 2.0
    } else {
        x
    };
    cr.move_to(draw_x.round(), top.round());
    pangocairo::functions::show_layout(cr, &layout);
    false
}

fn mix_color(a: Rgba, b: Rgba, amount: f64) -> Rgba {
    let t = amount.clamp(0.0, 1.0);
    Rgba {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

/// Whether an open panel still owns its expanded surface at `now`. A collapse
/// that has finished settling stops painting the panel even if the ticker has
/// not yet cleared `open`, so the original pill returns without a blank frame.
fn reveal_shows_panel(reveal: Option<&FluidReveal>, now: Instant) -> bool {
    match reveal {
        Some(reveal) => !reveal.is_done(now) || reveal.opens(),
        None => true,
    }
}

/// How far the music bar's controls have to move right so they stay centred in
/// the expanding liquid surface. Zero while closed, smoothly follows the
/// reveal while moving, and equals the final panel's offset from the closed
/// pill once settled open; reversing the reveal glides them back.
fn music_recenter_offset(shared: &Shared, panel: &CalendarPanel, now: Instant) -> f64 {
    if !shared.music_open.get() {
        return 0.0;
    }
    let reveal = shared.music_reveal.borrow();
    let bounds = match reveal.as_ref() {
        Some(reveal) => match reveal.frame_bounds(panel.geometry(), now) {
            Some(bounds) => Some(bounds),
            None if reveal.opens() => None,
            None => return 0.0,
        },
        None => None,
    };
    let center = match bounds {
        Some((x, width)) => x + width / 2.0,
        None => panel.x + panel.width / 2.0,
    };
    center - panel.anchor_x
}

/// Paints the music bar row into the bar/panel header and records its hits.
/// Previous/play/stop/next match the eww `.music_box` layout and colours;
/// hovering a control tints it, and hovering the title shows a soft capsule
/// before clicking expands the panel.
#[allow(clippy::too_many_arguments)]
fn draw_music_bar(
    cr: &cairo::Context,
    height: f64,
    radius: f64,
    font: &str,
    shared: &Shared,
    scale: f64,
    palette: &Palette,
    split: bool,
    now: Instant,
) {
    let Some(metrics) = music_bar_layout(cr, font, height, shared) else {
        shared.music_bar.set(None);
        return;
    };
    let base_x = music_bar_origin(split, height, shared.count.get());
    shared.music_bar.set(Some(MusicBarRect {
        x: base_x,
        width: metrics.width,
    }));
    let offset = shared
        .music_panel
        .get()
        .map(|panel| music_recenter_offset(shared, &panel, now))
        .unwrap_or(0.0);
    let origin = base_x + offset;
    let hover = shared.music_hover.get();

    let (playing, elapsed) = {
        let playback = shared.music.borrow();
        (
            playback.playing(),
            now.saturating_duration_since(playback.changed_at)
                .as_secs_f64(),
        )
    };

    {
        let mut hits = shared.music_hits.borrow_mut();
        let mut add = |hit: MusicHit, x: f64, w: f64| {
            hits.push(MusicHitRect {
                area: MusicArea::Bar,
                hit,
                x,
                y: 0.0,
                w,
                h: height,
            });
        };
        add(
            MusicHit::Previous,
            origin + metrics.previous.x,
            metrics.previous.w,
        );
        add(MusicHit::Play, origin + metrics.play.x, metrics.play.w);
        add(MusicHit::Stop, origin + metrics.stop.x, metrics.stop.w);
        add(MusicHit::Next, origin + metrics.next.x, metrics.next.w);
        add(MusicHit::Toggle, origin, metrics.width);
    }

    if hover == Some((MusicArea::Bar, MusicHit::Toggle)) {
        let inset_y = 3.0 * scale;
        let h = (height - 2.0 * inset_y).max(1.0);
        let corner = bar_corner(metrics.width, h, radius);
        render::rounded_rect(
            cr,
            origin,
            inset_y,
            metrics.width,
            h,
            corner,
            corner,
            corner,
            corner,
        );
        let accent = palette.accent;
        cr.set_source_rgba(accent.r, accent.g, accent.b, 0.18 * accent.a);
        cr.fill().ok();
    }

    let color_for = |hit: MusicHit, base: Rgba| {
        if hover == Some((MusicArea::Bar, hit)) {
            palette.muted
        } else {
            base
        }
    };
    let draw_control = |glyph: &Glyph, item: MusicItemRect, hit: MusicHit, base: Rgba| {
        let right = origin + item.x + (item.w + glyph.width) / 2.0;
        glyph.draw(cr, right, height, color_for(hit, base));
    };
    draw_control(
        &metrics.previous_glyph,
        metrics.previous,
        MusicHit::Previous,
        palette.highlight,
    );
    draw_control(
        &metrics.play_glyph,
        metrics.play,
        MusicHit::Play,
        palette.info,
    );
    draw_control(
        &metrics.stop_glyph,
        metrics.stop,
        MusicHit::Stop,
        palette.danger,
    );
    draw_control(
        &metrics.next_glyph,
        metrics.next,
        MusicHit::Next,
        palette.highlight,
    );

    let view_x = origin + metrics.label.x + MUSIC_ITEM_PAD * scale;
    if metrics.label_view_w > 0.5 && !metrics.label_text.is_empty() {
        let scrolling = draw_music_text(
            cr,
            font,
            &metrics.label_text,
            scale,
            view_x,
            0.0,
            metrics.label_view_w,
            height,
            palette.text,
            playing,
            elapsed,
            false,
        );
        if playing && scrolling {
            shared.music_animating.set(true);
        }
    }
}

/// Paints the expanded music panel's content (cover, title, transport
/// controls and seekable progress scale) beneath the header, and records the
/// panel's click targets. `alpha` fades content in/out with the liquid reveal.
fn draw_music_panel_content(
    cr: &cairo::Context,
    panel: &CalendarPanel,
    theme: &DockTheme,
    font: &str,
    shared: &Shared,
    now: Instant,
    alpha: f64,
) {
    let alpha = alpha.clamp(0.0, 1.0);
    if alpha <= 0.001 {
        return;
    }
    let palette = &theme.palette;
    let fade = |color: Rgba| Rgba {
        a: color.a * alpha,
        ..color
    };
    let playback = shared.music.borrow();

    let content_y = panel.content_y;
    let art_x = panel.content_x;
    let vbox_x = panel.content_x + MUSIC_ART_SIZE + MUSIC_PANEL_COL_GAP;

    cr.save().ok();
    render::rounded_rect(
        cr,
        panel.x,
        panel.y,
        panel.width,
        panel.height,
        panel.radius,
        panel.radius,
        panel.radius,
        panel.radius,
    );
    cr.clip();

    // Album art: drawn as a rounded thumbnail, or a quiet music-note tile when
    // the player supplies no local artwork.
    {
        let cover = shared.music_cover.borrow();
        let current = cover
            .as_ref()
            .filter(|(url, _)| !url.is_empty() && url == &playback.metadata.art_url)
            .map(|(_, pixbuf)| pixbuf);
        let mut drew = false;
        if let Some(pixbuf) = current {
            let pw = f64::from(pixbuf.width());
            let ph = f64::from(pixbuf.height());
            if pw > 0.0 && ph > 0.0 {
                let factor = (MUSIC_ART_SIZE / pw).min(MUSIC_ART_SIZE / ph);
                let dw = pw * factor;
                let dh = ph * factor;
                let dx = art_x + (MUSIC_ART_SIZE - dw) / 2.0;
                let dy = content_y + (MUSIC_ART_SIZE - dh) / 2.0;
                cr.save().ok();
                render::rounded_rect(
                    cr,
                    art_x,
                    content_y,
                    MUSIC_ART_SIZE,
                    MUSIC_ART_SIZE,
                    MUSIC_PANEL_ART_RADIUS,
                    MUSIC_PANEL_ART_RADIUS,
                    MUSIC_PANEL_ART_RADIUS,
                    MUSIC_PANEL_ART_RADIUS,
                );
                cr.clip();
                cr.set_source_pixbuf(pixbuf, dx, dy);
                cr.paint_with_alpha(alpha).ok();
                cr.restore().ok();
                drew = true;
            }
        }
        if !drew {
            let corner = MUSIC_PANEL_ART_RADIUS;
            render::rounded_rect(
                cr,
                art_x,
                content_y,
                MUSIC_ART_SIZE,
                MUSIC_ART_SIZE,
                corner,
                corner,
                corner,
                corner,
            );
            let base = palette.base;
            cr.set_source_rgba(base.r, base.g, base.b, 0.55 * alpha * base.a);
            cr.fill().ok();
            let note = Glyph::new(cr, font, MUSIC_GLYPH_NOTE, 38.0);
            let right = art_x + (MUSIC_ART_SIZE + note.width) / 2.0;
            cr.save().ok();
            cr.translate(0.0, content_y);
            note.draw(cr, right, MUSIC_ART_SIZE, fade(palette.muted));
            cr.restore().ok();
        }
    }

    // Title, centred when it fits or scrolling/ellipsized within the vbox.
    let playing = playback.playing();
    let elapsed = now
        .saturating_duration_since(playback.changed_at)
        .as_secs_f64();
    draw_music_text(
        cr,
        font,
        &playback.metadata.label(),
        1.0,
        vbox_x,
        content_y + MUSIC_PANEL_LABEL_Y,
        MUSIC_VBOX_W,
        MUSIC_PANEL_LABEL_H,
        fade(palette.text),
        playing,
        elapsed,
        true,
    );
    if playing {
        // Keeps the progress bar gliding between the detector's samples and
        // the title marquee moving while the panel is open.
        shared.music_animating.set(true);
    }

    // Transport controls: 2rem glyphs, previous/next at 3rem, each with 1rem
    // side padding, centred as a row inside the vbox.
    let row_y = content_y + MUSIC_PANEL_CONTROLS_Y;
    let previous_glyph = Glyph::new(cr, font, MUSIC_GLYPH_PREVIOUS, MUSIC_PANEL_SIDE_PX);
    let play_glyph = Glyph::new(
        cr,
        font,
        if playing {
            MUSIC_GLYPH_PAUSE
        } else {
            MUSIC_GLYPH_PLAY
        },
        MUSIC_PANEL_PLAY_PX,
    );
    let stop_glyph = Glyph::new(cr, font, MUSIC_GLYPH_STOP, MUSIC_PANEL_PLAY_PX);
    let next_glyph = Glyph::new(cr, font, MUSIC_GLYPH_NEXT, MUSIC_PANEL_SIDE_PX);
    let controls: [(&Glyph, MusicHit, Rgba); 4] = [
        (&previous_glyph, MusicHit::Previous, palette.highlight),
        (&play_glyph, MusicHit::Play, palette.info),
        (&stop_glyph, MusicHit::Stop, palette.danger),
        (&next_glyph, MusicHit::Next, palette.highlight),
    ];
    let pad_x = MUSIC_PANEL_BUTTON_PAD_X;
    let row_w: f64 = controls
        .iter()
        .map(|(glyph, _, _)| glyph.width + 2.0 * pad_x)
        .sum();
    let mut cursor = vbox_x + (MUSIC_VBOX_W - row_w) / 2.0;
    let hover = shared.music_hover.get();
    for (glyph, hit, base) in controls {
        let width = glyph.width + 2.0 * pad_x;
        let hovered = hover == Some((MusicArea::Panel, hit));
        let color = fade(if hovered { palette.muted } else { base });
        let right = cursor + (width + glyph.width) / 2.0;
        cr.save().ok();
        cr.translate(0.0, row_y);
        glyph.draw(cr, right, MUSIC_PANEL_CONTROLS_H, color);
        cr.restore().ok();
        shared.music_hits.borrow_mut().push(MusicHitRect {
            area: MusicArea::Panel,
            hit,
            x: cursor,
            y: row_y,
            w: width,
            h: MUSIC_PANEL_CONTROLS_H,
        });
        cursor += width;
    }

    // Progress scale: #6e6e6e trough filled from the left with the pine
    // secondary accent, matching `.music_vbox scale trough highlight`.
    let (px, py, pw, ph) = music_panel_progress_rect(panel);
    let pr = ph / 2.0;
    render::rounded_rect(cr, px, py, pw, ph, pr, pr, pr, pr);
    let trough = fade(MUSIC_TROUGH);
    cr.set_source_rgba(trough.r, trough.g, trough.b, trough.a);
    cr.fill().ok();

    let duration = playback.duration();
    let ratio = if let Some(preview) = shared.music_preview.get() {
        if duration > 0.0 {
            (preview / duration).clamp(0.0, 1.0)
        } else {
            0.0
        }
    } else {
        playback.progress(now)
    };
    if ratio > 0.0 && pw > 0.5 {
        let fill_w = (pw * ratio).max(1.0);
        let fill_r = pr.min(fill_w / 2.0);
        render::rounded_rect(cr, px, py, fill_w, ph, fill_r, fill_r, fill_r, fill_r);
        let highlight = fade(palette.secondary);
        cr.set_source_rgba(highlight.r, highlight.g, highlight.b, highlight.a);
        cr.fill().ok();
    }
    shared.music_hits.borrow_mut().push(MusicHitRect {
        area: MusicArea::Panel,
        hit: MusicHit::Seek,
        x: px,
        y: py - 6.0,
        w: pw,
        h: ph + 12.0,
    });

    cr.restore().ok();
}

/// The music control or toggle under `(x, y)`. Specific controls win over the
/// bar's full-size toggle background.
fn music_hit_at(shared: &Shared, x: f64, y: f64) -> Option<MusicHitRect> {
    let hits = shared.music_hits.borrow();
    let contains = |rect: &MusicHitRect| {
        x >= rect.x && x <= rect.x + rect.w && y >= rect.y && y <= rect.y + rect.h
    };
    hits.iter()
        .rev()
        .find(|rect| rect.hit != MusicHit::Toggle && contains(rect))
        .copied()
        .or_else(|| {
            hits.iter()
                .rev()
                .find(|rect| rect.hit == MusicHit::Toggle && contains(rect))
                .copied()
        })
}

/// Runs a music control click or begins a seek drag.
fn activate_music_hit(view: &BarView, shared: &Shared, hit: MusicHitRect, x: f64) {
    match hit.hit {
        MusicHit::Previous => crate::music::previous(),
        MusicHit::Play => crate::music::play_pause(),
        MusicHit::Stop => crate::music::stop(),
        MusicHit::Next => crate::music::next(),
        MusicHit::Toggle => view.toggle_music(),
        MusicHit::Seek => {
            let duration = shared.music.borrow().duration();
            if duration > 0.0 && hit.w > 0.0 {
                let seconds = ((x - hit.x) / hit.w).clamp(0.0, 1.0) * duration;
                shared.music_drag.set(true);
                shared.music_preview.set(Some(seconds));
                crate::music::seek(seconds);
                view.area.queue_draw();
            }
        }
    }
}

/// Events the bar DrawingArea must select explicitly. Button release is
/// required for ending a seek drag: without its mask GTK never delivers the
/// release, leaving the preview stuck to the pointer after the first click.
fn bar_input_events() -> gdk::EventMask {
    gdk::EventMask::BUTTON_PRESS_MASK
        | gdk::EventMask::BUTTON_RELEASE_MASK
        | gdk::EventMask::POINTER_MOTION_MASK
        | gdk::EventMask::LEAVE_NOTIFY_MASK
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
        let radius = Rc::new(Cell::new(
            config.bar_radius.unwrap_or(DEFAULT_RADIUS).clamp(0.0, 60.0),
        ));
        let shadow = Rc::new(Cell::new(config.bar_shadow.unwrap_or(true)));
        let split = Rc::new(Cell::new(config.bar_split.unwrap_or(false)));

        let monitor = monitor_rect();
        let height = config
            .bar_height
            .unwrap_or(f64::from(DEFAULT_HEIGHT))
            .round()
            .clamp(f64::from(MIN_HEIGHT), f64::from(MAX_HEIGHT)) as i32;
        let width = (monitor.2 - horizontal_gap * 2).max(1);

        // The calendar lives inside the bar window below the bar, so the
        // window keeps generous room for the tallest possible bar plus the
        // expanded calendar panel. The transparent remainder is shaped away.
        let calendar = crate::calendar::build_content();
        let total_height = extended_height();
        let height_cell = Rc::new(Cell::new(height));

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
        window.set_default_size(width, total_height);
        window.move_(monitor.0 + horizontal_gap, monitor.1 + vertical_gap);

        let area = gtk::DrawingArea::new();
        area.set_size_request(width, total_height);
        area.add_events(bar_input_events());
        let fixed = gtk::Fixed::new();
        fixed.put(&area, 0, 0);
        fixed.put(&calendar.root, 0, 0);
        window.add(&fixed);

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
        shadow_window.set_default_size(width + 2 * SHADOW_PAD, total_height + 2 * SHADOW_PAD);
        shadow_window.move_(
            monitor.0 + horizontal_gap - SHADOW_PAD,
            monitor.1 + vertical_gap - SHADOW_PAD,
        );

        let shadow_area = gtk::DrawingArea::new();
        shadow_area.set_size_request(width + 2 * SHADOW_PAD, total_height + 2 * SHADOW_PAD);
        shadow_window.add(&shadow_area);
        {
            // The shadow window is deliberately full canvas size; once the
            // WM wraps it in a frame, clear the frame's input region so the
            // transparent shadow canvas never swallows clicks.
            let wm = wm.clone();
            shadow_window.connect_map_event(move |_window, _event| {
                if let Some(wm) = wm.as_ref() {
                    wm.clear_frame_input_soon(SHADOW_TITLE);
                }
                glib::Propagation::Proceed
            });
        }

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

        let view = Rc::new(BarView {
            window: window.clone(),
            area: area.clone(),
            shadow_window: shadow_window.clone(),
            shadow_area: shadow_area.clone(),
            wm: wm.clone(),
            monitor,
            fixed,
            calendar,
            height: height_cell.clone(),
            vertical_gap: Cell::new(vertical_gap),
            horizontal_gap: Cell::new(horizontal_gap),
            opacity: opacity.clone(),
            reserve: Cell::new(reserve),
            reserve_gap: Cell::new(reserve_gap),
            radius: radius.clone(),
            shadow: shadow.clone(),
            split: split.clone(),
            shared: shared.clone(),
            theme: theme.clone(),
        });

        {
            let opacity = view.opacity.clone();
            let radius = view.radius.clone();
            let shadow = view.shadow.clone();
            let split = view.split.clone();
            let shared = shared.clone();
            let bar_height = height_cell.clone();
            shadow_area.connect_draw(move |area, cr| {
                let w = f64::from((area.allocated_width() - 2 * SHADOW_PAD).max(1));
                let bar_h = f64::from(bar_height.get().max(1));
                render::clear_bar_shadow(cr);
                if shadow.get() {
                    let pad = f64::from(SHADOW_PAD);
                    let radius = radius.get();
                    let opacity = opacity.get();
                    let now = Instant::now();
                    let calendar_shows = shared.calendar_open.get()
                        && shared.calendar_panel.get().is_some()
                        && {
                            let reveal = shared.calendar_reveal.borrow();
                            reveal_shows_panel(reveal.as_ref(), now)
                        };
                    let music_shows = shared.music_open.get()
                        && shared.music_panel.get().is_some()
                        && {
                            let reveal = shared.music_reveal.borrow();
                            reveal_shows_panel(reveal.as_ref(), now)
                        };
                    if split.get() {
                        let layout = split_layout(cr, w, bar_h, &shared.font, &shared);
                        draw_pill_shadow(cr, pad, &layout.left, bar_h, radius, opacity);
                        draw_pill_shadow(cr, pad, &layout.right, bar_h, radius, opacity);

                        // Calendar: replace the centre pill's shadow with the
                        // panel's as the same body expands and shrinks.
                        if calendar_shows {
                            if let Some(panel) = shared.calendar_panel.get() {
                                let factor = {
                                    let reveal = shared.calendar_reveal.borrow();
                                    reveal
                                        .as_ref()
                                        .map(|reveal| reveal.shadow_factor(now))
                                        .unwrap_or(1.0)
                                };
                                if factor < 0.999 {
                                    let closed = Pill {
                                        x: panel.closed_x,
                                        w: panel.closed_width,
                                    };
                                    draw_pill_shadow(
                                        cr,
                                        pad,
                                        &closed,
                                        bar_h,
                                        radius,
                                        opacity * (1.0 - factor),
                                    );
                                }
                                render::draw_bar_shadow_at(
                                    cr,
                                    pad + panel.x,
                                    pad + panel.y,
                                    panel.width,
                                    panel.height,
                                    panel.radius,
                                    opacity * factor,
                                );
                            }
                        } else {
                            draw_pill_shadow(cr, pad, &layout.center, bar_h, radius, opacity);
                        }

                        // Music: same handover from the separate music pill's
                        // shadow to the expanded panel's shadow.
                        if music_shows {
                            if let Some(panel) = shared.music_panel.get() {
                                let factor = {
                                    let reveal = shared.music_reveal.borrow();
                                    reveal
                                        .as_ref()
                                        .map(|reveal| reveal.shadow_factor(now))
                                        .unwrap_or(1.0)
                                };
                                if factor < 0.999 {
                                    if let Some(music) = layout.music {
                                        draw_pill_shadow(
                                            cr,
                                            pad,
                                            &music,
                                            bar_h,
                                            radius,
                                            opacity * (1.0 - factor),
                                        );
                                    }
                                }
                                render::draw_bar_shadow_at(
                                    cr,
                                    pad + panel.x,
                                    pad + panel.y,
                                    panel.width,
                                    panel.height,
                                    panel.radius,
                                    opacity * factor,
                                );
                            }
                        } else if let Some(music) = layout.music {
                            draw_pill_shadow(cr, pad, &music, bar_h, radius, opacity);
                        }
                    } else {
                        render::draw_bar_shadow_at(cr, pad, pad, w, bar_h, radius, opacity);
                        if calendar_shows {
                            if let Some(panel) = shared.calendar_panel.get() {
                                let factor = {
                                    let reveal = shared.calendar_reveal.borrow();
                                    reveal
                                        .as_ref()
                                        .map(|reveal| reveal.shadow_factor(now))
                                        .unwrap_or(1.0)
                                };
                                render::draw_bar_shadow_at(
                                    cr,
                                    pad + panel.x,
                                    pad + panel.y,
                                    panel.width,
                                    panel.height,
                                    panel.radius,
                                    opacity * factor,
                                );
                            }
                        }
                        if music_shows {
                            if let Some(panel) = shared.music_panel.get() {
                                let factor = {
                                    let reveal = shared.music_reveal.borrow();
                                    reveal
                                        .as_ref()
                                        .map(|reveal| reveal.shadow_factor(now))
                                        .unwrap_or(1.0)
                                };
                                render::draw_bar_shadow_at(
                                    cr,
                                    pad + panel.x,
                                    pad + panel.y,
                                    panel.width,
                                    panel.height,
                                    panel.radius,
                                    opacity * factor,
                                );
                            }
                        }
                    }
                }
                glib::Propagation::Proceed
            });
        }

        {
            let shared = shared.clone();
            let theme = theme.clone();
            let opacity = view.opacity.clone();
            let radius = view.radius.clone();
            let split = view.split.clone();
            let bar_height = height_cell.clone();
            area.connect_draw(move |area, cr| {
                let theme = theme.borrow();
                draw(
                    cr,
                    f64::from(area.allocated_width()),
                    f64::from(bar_height.get().max(1)),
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
            let view = view.clone();
            area.connect_button_press_event(move |area, event| {
                let (x, y) = event.position();
                let bar_h = f64::from(view.height.get().max(1));
                let scale = bar_h / f64::from(DEFAULT_HEIGHT);
                let calendar_open = shared.calendar_open.get();
                let music_open = shared.music_open.get();

                // The expanded panels' bodies below the bar belong to the
                // panels. Clicks there — including padding and background
                // around the widgets — must not dismiss them or trigger bar
                // actions underneath; music controls and the seek scale are
                // handled first.
                if calendar_open && y >= bar_h {
                    return glib::Propagation::Stop;
                }
                if music_open && y >= bar_h {
                    if let Some(panel) = shared.music_panel.get() {
                        if x >= panel.x
                            && x <= panel.x + panel.width
                            && y >= panel.y
                            && y <= panel.y + panel.height
                        {
                            if event.button() == 1 {
                                if let Some(hit) = music_hit_at(&shared, x, y) {
                                    crate::control::close();
                                    activate_music_hit(&view, &shared, hit, x);
                                }
                            }
                            return glib::Propagation::Stop;
                        }
                    }
                }

                if event.button() == 3 {
                    view.close_calendar();
                    view.close_music();
                    if matches!(side_at(&shared, x), Some(Side::Volume)) {
                        let anchor = side_anchor(&shared, Side::Volume, area, bar_h);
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
                // The date bar's hover background (the top header of the
                // expanded panel) is the click target that toggles the
                // calendar open/closed.
                if on_clock {
                    crate::control::close();
                    view.toggle_calendar();
                    return glib::Propagation::Stop;
                }

                if calendar_open {
                    let in_panel_header = shared.calendar_panel.get().is_some_and(|panel| {
                        x >= panel.x && x <= panel.x + panel.width && y >= panel.y && y <= bar_h
                    });
                    // Clicks on the panel header outside the hover target
                    // are swallowed rather than closing the calendar.
                    if in_panel_header {
                        return glib::Propagation::Stop;
                    }
                    // Other bar controls still work and close the calendar.
                    view.close_calendar();
                }

                // Music bar controls (and the panel header's music bar) work
                // whether or not the music panel is expanded. Clicking the
                // bar's toggle area expands or collapses it.
                if let Some(hit) = music_hit_at(&shared, x, y) {
                    crate::control::close();
                    activate_music_hit(&view, &shared, hit, x);
                    return glib::Propagation::Stop;
                }
                if music_open {
                    let in_panel_header = shared.music_panel.get().is_some_and(|panel| {
                        x >= panel.x && x <= panel.x + panel.width && y >= panel.y && y <= bar_h
                    });
                    // Clicking the panel header outside the music bar stays
                    // inside the panel and is swallowed.
                    if in_panel_header {
                        return glib::Propagation::Stop;
                    }
                    // Other bar controls still work and close the music panel.
                    view.close_music();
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

                let Some(item) = side_at(&shared, x) else {
                    crate::control::close();
                    return glib::Propagation::Proceed;
                };
                match item {
                    Side::Bluetooth => {
                        view.close_calendar();
                        let anchor = side_anchor(&shared, Side::Bluetooth, area, bar_h);
                        crate::control::toggle(area, anchor, crate::control::Section::Bluetooth);
                    }
                    Side::Volume => {
                        view.close_calendar();
                        let anchor = side_anchor(&shared, Side::Volume, area, bar_h);
                        crate::control::toggle(area, anchor, crate::control::Section::Sound);
                    }
                    Side::Wifi => {
                        view.close_calendar();
                        let anchor = side_anchor(&shared, Side::Wifi, area, bar_h);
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

        // Releasing a seek drag commits the previewed position; a plain click
        // still seeks once on press and again to the same spot on release.
        {
            let shared = shared.clone();
            let area = area.clone();
            area.connect_button_release_event(move |area, event| {
                if event.button() == 1 && shared.music_drag.get() {
                    shared.music_drag.set(false);
                    if let Some(seconds) = shared.music_preview.take() {
                        crate::music::seek(seconds);
                        let now = Instant::now();
                        shared.music.borrow_mut().seek_preview(seconds, now);
                    }
                    area.queue_draw();
                }
                glib::Propagation::Proceed
            });
        }

        // Safety net for presses delivered to the bar window itself (outside
        // the shaped bar and panel). Outside clicks on other applications are
        // seen by the non-grabbing raw input watcher instead.
        {
            let view = view.clone();
            window.connect_button_press_event(move |_window, event| {
                let calendar_open = view.shared.calendar_open.get();
                let music_open = view.shared.music_open.get();
                if !calendar_open && !music_open {
                    return glib::Propagation::Proceed;
                }
                let (local_x, local_y) = event.position();
                // The calendar widget owns its own GdkWindow, so presses
                // propagated up from it report coordinates local to that
                // child. Convert through root coordinates before testing the
                // panel/bar rectangles; otherwise a calendar click looks
                // like an outside click and dismisses it.
                let (x, y) = match (event.window(), view.window.window()) {
                    (Some(event_window), Some(bar_window)) => {
                        let (_, event_x, event_y) = event_window.origin();
                        let (_, bar_x, bar_y) = bar_window.origin();
                        (
                            local_x + f64::from(event_x - bar_x),
                            local_y + f64::from(event_y - bar_y),
                        )
                    }
                    _ => (local_x, local_y),
                };
                let bar_h = f64::from(view.height.get().max(1));
                let width =
                    f64::from((view.monitor.2 - view.horizontal_gap.get().max(0) * 2).max(1));
                let in_bar = x >= 0.0 && x <= width && y >= 0.0 && y <= bar_h;
                let in_panel = calendar_open
                    && view.shared.calendar_panel.get().is_some_and(|panel| {
                        x >= panel.x
                            && x <= panel.x + panel.width
                            && y >= panel.y
                            && y <= panel.y + panel.height
                    });
                let in_music = music_open
                    && view.shared.music_panel.get().is_some_and(|panel| {
                        x >= panel.x
                            && x <= panel.x + panel.width
                            && y >= panel.y
                            && y <= panel.y + panel.height
                    });
                if in_bar || in_panel || in_music {
                    glib::Propagation::Proceed
                } else {
                    if calendar_open {
                        view.close_calendar();
                    }
                    if music_open {
                        view.close_music();
                    }
                    glib::Propagation::Stop
                }
            });
        }
        {
            let view = view.clone();
            window.connect_key_press_event(move |_window, event| {
                if event.keyval() == gdk::keys::constants::Escape {
                    let calendar_open = view.shared.calendar_open.get();
                    let music_open = view.shared.music_open.get();
                    if calendar_open || music_open {
                        if calendar_open {
                            view.close_calendar();
                        }
                        if music_open {
                            view.close_music();
                        }
                        return glib::Propagation::Stop;
                    }
                }
                glib::Propagation::Proceed
            });
        }

        // Hovering the glyphs tints them, hovering the power button slides
        // logout and reboot out to its left, as eww's revealer does, and
        // hovering a workspace dot adds a halo in the dot's own active colour
        // without recolouring the ring or the filled active blob.
        {
            let hover_shared = shared.clone();
            let redraw = area.clone();
            let hover_view = view.clone();
            area.connect_motion_notify_event(move |_area, event| {
                let (x, y) = event.position();
                let item = side_at(&hover_shared, x);
                let scale = f64::from(hover_view.height.get().max(1)) / f64::from(DEFAULT_HEIGHT);
                let dot = dot_at(x, scale, hover_shared.count.get());
                let over_date = hover_shared
                    .clock_rect
                    .get()
                    .is_some_and(|(cx, cy, cw, ch)| {
                        x >= cx && x <= cx + cw && y >= cy && y <= cy + ch
                    });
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
                if hover_shared.date_hover.get() != over_date {
                    hover_shared.date_hover.set(over_date);
                    changed = true;
                }
                let music_hit = music_hit_at(&hover_shared, x, y);
                let music_area = music_hit.map(|hit| (hit.area, hit.hit));
                if hover_shared.music_hover.get() != music_area {
                    hover_shared.music_hover.set(music_area);
                    changed = true;
                }
                if hover_shared.music_drag.get() {
                    if let Some(panel) = hover_shared.music_panel.get() {
                        let (px, _, pw, _) = music_panel_progress_rect(&panel);
                        let duration = hover_shared.music.borrow().duration();
                        if duration > 0.0 && pw > 0.0 {
                            let ratio = ((x - px) / pw).clamp(0.0, 1.0);
                            hover_shared.music_preview.set(Some(ratio * duration));
                            changed = true;
                        }
                    }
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
                if leave_shared.date_hover.get() {
                    leave_shared.date_hover.set(false);
                    changed = true;
                }
                if leave_shared.music_hover.get().is_some() {
                    leave_shared.music_hover.set(None);
                    changed = true;
                }
                if leave_shared.music_drag.get() {
                    leave_shared.music_drag.set(false);
                    if let Some(seconds) = leave_shared.music_preview.take() {
                        crate::music::seek(seconds);
                        let now = Instant::now();
                        leave_shared.music.borrow_mut().seek_preview(seconds, now);
                    }
                    changed = true;
                }
                if changed {
                    redraw.queue_draw();
                }
                glib::Propagation::Proceed
            });
        }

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

        // Drives the date pill's expansion and collapse. The reveal object is
        // kept even after the open springs settle so a later click can target
        // 0.0 and reverse the same springs from their current position, like
        // the reference `open` flag.
        {
            let shared = shared.clone();
            let view = view.clone();
            let mut settled_open = false;
            glib::timeout_add_local(Duration::from_millis(16), move || {
                if !shared.calendar_open.get() {
                    settled_open = false;
                    return glib::ControlFlow::Continue;
                }
                let now = Instant::now();
                let (t, done, opens) = {
                    let reveal = shared.calendar_reveal.borrow();
                    match reveal.as_ref() {
                        Some(reveal) => (reveal.progress(now), reveal.is_done(now), reveal.opens()),
                        None => (1.0, true, true),
                    }
                };
                if done {
                    if opens {
                        if !settled_open {
                            fluid::set_card_progress(&view.calendar.root, 1.0);
                            view.apply_shape();
                            view.area.queue_draw();
                            view.shadow_area.queue_draw();
                            settled_open = true;
                        }
                    } else {
                        view.finish_close_calendar();
                        settled_open = false;
                    }
                    return glib::ControlFlow::Continue;
                }
                settled_open = false;
                fluid::set_card_progress(&view.calendar.root, t);
                view.apply_shape();
                view.area.queue_draw();
                view.shadow_area.queue_draw();
                glib::ControlFlow::Continue
            });
        }

        // Native music detector: drains status/metadata/position updates from
        // Warm Moon's own playerctl watcher, loads local cover art when the URL
        // changes, and keeps the split pill shaped around the music bar.
        {
            let music_receiver = crate::music::spawn_detector();
            let shared = shared.clone();
            let area = area.clone();
            let view = view.clone();
            let mut last_cover_try: Option<Instant> = None;
            glib::timeout_add_local(Duration::from_millis(100), move || {
                let now = Instant::now();
                let mut changed = false;
                let mut reshape = false;
                while let Ok(update) = music_receiver.try_recv() {
                    let applied = shared.music.borrow_mut().apply(update, now);
                    if applied.changed {
                        changed = true;
                    }
                    if applied.status_changed || applied.label_changed || applied.art_changed {
                        reshape = true;
                    }
                }

                let (art_url, needs_cover) = {
                    let playback = shared.music.borrow();
                    let url = playback.metadata.art_url.clone();
                    if url.is_empty() {
                        (url, false)
                    } else {
                        let cover = shared.music_cover.borrow();
                        let matches = cover.as_ref().is_some_and(|(key, _)| key == &url);
                        (url, !matches)
                    }
                };
                if art_url.is_empty() {
                    if shared.music_cover.borrow_mut().take().is_some() {
                        changed = true;
                        reshape = true;
                    }
                } else if needs_cover
                    && last_cover_try.map_or(true, |tried| {
                        now.saturating_duration_since(tried) >= Duration::from_millis(600)
                    })
                {
                    last_cover_try = Some(now);
                    let loaded = crate::music::art_path(&art_url)
                        .and_then(|path| Pixbuf::from_file_at_scale(&path, 256, 256, true).ok());
                    let mut cover = shared.music_cover.borrow_mut();
                    if let Some(pixbuf) = loaded {
                        *cover = Some((art_url, pixbuf));
                        changed = true;
                        reshape = true;
                    } else {
                        *cover = None;
                    }
                }

                if !shared.music.borrow().visible() && shared.music_open.get() {
                    view.close_music();
                }

                if changed {
                    area.queue_draw();
                    if view.split.get() && reshape {
                        view.apply_shape();
                        view.shadow_area.queue_draw();
                    }
                }
                glib::ControlFlow::Continue
            });
        }

        // Drives the music panel's expansion and collapse on the same
        // reversible springs as the calendar. The reveal object stays around
        // once settled so a second click can reverse from the current frame.
        {
            let shared = shared.clone();
            let view = view.clone();
            let mut settled_open = false;
            glib::timeout_add_local(Duration::from_millis(16), move || {
                if !shared.music_open.get() {
                    settled_open = false;
                    return glib::ControlFlow::Continue;
                }
                let now = Instant::now();
                let (done, opens) = {
                    let reveal = shared.music_reveal.borrow();
                    match reveal.as_ref() {
                        Some(reveal) => (reveal.is_done(now), reveal.opens()),
                        None => (true, true),
                    }
                };
                if done {
                    if opens {
                        if !settled_open {
                            view.apply_shape();
                            view.area.queue_draw();
                            view.shadow_area.queue_draw();
                            settled_open = true;
                        }
                    } else {
                        view.finish_close_music();
                        settled_open = false;
                    }
                    return glib::ControlFlow::Continue;
                }
                settled_open = false;
                view.apply_shape();
                view.area.queue_draw();
                view.shadow_area.queue_draw();
                glib::ControlFlow::Continue
            });
        }

        // Thin 30 fps ticker for the playing progress bar and the scrolling
        // title. The draw pass sets `music_animating` only when something on
        // screen actually moves, so a paused or short-title bar stays idle.
        {
            let shared = shared.clone();
            let area = area.clone();
            glib::timeout_add_local(Duration::from_millis(33), move || {
                if shared.music_animating.get() {
                    area.queue_draw();
                }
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
        view.shadow_window.show_all();
        // Shape both the shadow toplevel and its DrawingArea child: in GTK3
        // the drawing area owns its own X window, so clearing only the
        // toplevel still left the whole padded shadow rectangle intercepting
        // clicks over windows underneath.
        for gdk_window in [view.shadow_window.window(), view.shadow_area.window()]
            .into_iter()
            .flatten()
        {
            let empty = gtk::cairo::Region::create();
            gdk_window.input_shape_combine_region(&empty, 0, 0);
        }
        view.window.show_all();
        if let Some(gdk_window) = view.window.window() {
            gdk_window.raise();
        }
        view.apply_shape();
        CURRENT_BAR.with(|slot| *slot.borrow_mut() = Some(Rc::downgrade(&view)));
        start_global_input_watch();
        Some(Self { _view: view })
    }
}

impl BarView {
    /// Places the bar with the requested gaps and keeps its reserved strip in
    /// step, so the change is visible without restarting the shell.
    fn apply_gaps(&self, vertical: i32, horizontal: i32) {
        self.cancel_calendar();
        self.cancel_music();
        self.vertical_gap.set(vertical.max(0));
        self.horizontal_gap.set(horizontal.max(0));
        self.apply_geometry();
    }

    /// Changes the bar's height. The window, its shadow and the reserved strip
    /// follow at once, and the redraw scales the contents to the new height.
    fn apply_height(&self, height: i32) {
        self.cancel_calendar();
        self.cancel_music();
        self.height.set(height.clamp(MIN_HEIGHT, MAX_HEIGHT));
        self.apply_geometry();
    }

    /// Sizes and moves both windows from the current gaps and height. The
    /// windows stay tall enough for the calendar panel; their shapes mask the
    /// transparent part below the bar while the calendar is closed.
    fn apply_geometry(&self) {
        let (mx, my, mw, _mh) = self.monitor;
        let vertical = self.vertical_gap.get().max(0);
        let horizontal = self.horizontal_gap.get().max(0);
        let width = (mw - horizontal * 2).max(1);
        let total_height = extended_height();

        self.area.set_size_request(width, total_height);
        self.shadow_area
            .set_size_request(width + 2 * SHADOW_PAD, total_height + 2 * SHADOW_PAD);
        self.window.resize(width, total_height);
        self.shadow_window
            .resize(width + 2 * SHADOW_PAD, total_height + 2 * SHADOW_PAD);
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
    /// the drawn form instead of filling the gaps between the separated
    /// bars. While the calendar is open the expanded date panel is part of the
    /// same shape.
    fn apply_shape(&self) {
        let Some(gdk_window) = self.window.window() else {
            return;
        };
        let (_, _, mw, _) = self.monitor;
        let horizontal = self.horizontal_gap.get().max(0);
        let width = f64::from((mw - horizontal * 2).max(1));
        let bar_h = f64::from(self.height.get().max(1));
        let radius = self.radius.get();
        let now = Instant::now();
        let calendar_open = self.shared.calendar_open.get();
        let panel = self.shared.calendar_panel.get();
        let music_open = self.shared.music_open.get();
        let music_panel = self.shared.music_panel.get();
        let calendar_shows = calendar_open
            && panel.is_some()
            && {
                let reveal = self.shared.calendar_reveal.borrow();
                reveal_shows_panel(reveal.as_ref(), now)
            };
        let music_shows = music_open
            && music_panel.is_some()
            && {
                let reveal = self.shared.music_reveal.borrow();
                reveal_shows_panel(reveal.as_ref(), now)
            };
        let split_layout = self
            .split
            .get()
            .then(|| split_layout_measured(width, bar_h, &self.shared.font, &self.shared));

        // The window and the DrawingArea's own X child both follow this
        // region. In split mode a pill is replaced while its panel owns the
        // surface: the calendar replaces the centre pill and the music bar its
        // own separate music pill. The expanded panels then add their current
        // liquid mesh (or settled rounded surface) so only the visible shapes
        // and the shifted music controls take input.
        let region = match &split_layout {
            Some(layout) => split_shape_region(
                layout,
                bar_h,
                radius,
                music_shows,
                calendar_shows,
            ),
            None => bar_shape_region(width, bar_h, radius),
        };

        // A panel still owns input for the last settling frame, and the
        // closing frame uses its live mesh; union that surface whenever the
        // panel is present.
        if calendar_open {
            if let Some(panel) = panel {
                let reveal = self.shared.calendar_reveal.borrow();
                let panel_region = panel_frame_region(&panel, reveal.as_ref(), now);
                drop(reveal);
                let _ = region.union(&panel_region);
            }
        }
        if music_open {
            if let Some(panel) = music_panel {
                let reveal = self.shared.music_reveal.borrow();
                let panel_region = panel_frame_region(&panel, reveal.as_ref(), now);
                drop(reveal);
                let _ = region.union(&panel_region);
            }
        }
        if let Some(area_window) = self.area.window() {
            area_window.input_shape_combine_region(&region, 0, 0);
        }
        gdk_window.shape_combine_region(Some(&region), 0, 0);
        gdk_window.input_shape_combine_region(&region, 0, 0);
    }

    /// Expands the date pill into the calendar panel or collapses it. During
    /// a collapse the widget is still active, so the target comes from the
    /// reveal rather than `calendar_open`.
    fn toggle_calendar(&self) {
        let open_target = self.shared.calendar_open.get()
            && self
                .shared
                .calendar_reveal
                .borrow()
                .as_ref()
                .map_or(true, |reveal| reveal.opens());
        if open_target {
            self.close_calendar();
        } else {
            self.open_calendar();
        }
    }

    fn open_calendar(&self) {
        // Only one expanding panel owns the area below the bar at a time.
        self.cancel_music();
        if self.shared.calendar_open.get() {
            // A click during the collapse reverses the same springs back
            // open from wherever they currently are.
            {
                let reveal = self.shared.calendar_reveal.borrow();
                if let Some(reveal) = reveal.as_ref() {
                    reveal.set_open(true);
                }
            }
            self.area.queue_draw();
            self.shadow_area.queue_draw();
            return;
        }
        let (_, _, mw, _) = self.monitor;
        let horizontal = self.horizontal_gap.get().max(0);
        let width = f64::from((mw - horizontal * 2).max(1));
        let bar_h = f64::from(self.height.get().max(1));
        let radius = self.radius.get();

        self.calendar.reset_today();
        // Show first: a hidden, never-parented widget reports no meaningful
        // natural size, which would collapse the panel to a thin box.
        self.calendar.show();
        let (raw_w, raw_h) = self.calendar.natural_size();
        let content_w = if raw_w >= 80.0 {
            raw_w
        } else {
            CALENDAR_FALLBACK_WIDTH
        };
        let content_h = if raw_h >= 120.0 {
            raw_h.min(CALENDAR_RESERVED_HEIGHT)
        } else {
            CALENDAR_FALLBACK_HEIGHT
        };
        let panel = calendar_panel_layout(
            width,
            bar_h,
            self.split.get(),
            radius,
            &self.shared,
            content_w,
            content_h,
        );

        let (fill, accent, border, border_width) = {
            let theme = self.theme.borrow();
            let surface_alpha = theme.fill_end.a.min(self.opacity.get()).clamp(0.0, 1.0);
            (
                Rgba {
                    a: surface_alpha,
                    ..theme.fill_end
                },
                theme.palette.accent,
                (theme.line_width > 0).then_some(theme.palette.border),
                f64::from(theme.line_width.max(0)),
            )
        };
        let mut reveal = FluidReveal::new(
            panel.anchor_x,
            RevealStyle {
                fill,
                accent,
                border,
                border_width,
                closed_height: bar_h,
                closed_width: panel.closed_width,
                closed_radius: Some(radius),
                closed_alpha: 1.0,
            },
        );
        reveal.restart();

        self.fixed.move_(
            &self.calendar.root,
            panel.content_x.round() as i32,
            panel.content_y.round() as i32,
        );
        fluid::set_card_progress(&self.calendar.root, 0.0);

        self.shared.calendar_panel.set(Some(panel));
        *self.shared.calendar_reveal.borrow_mut() = Some(reveal);
        self.shared.calendar_open.set(true);
        self.apply_shape();
        self.area.queue_draw();
        self.shadow_area.queue_draw();
    }

    /// Starts collapsing the date pill back into the bar. The panel stays
    /// inside the bar window while the same springs reverse, then the widget
    /// is hidden once it has settled into the closed pill shape.
    fn close_calendar(&self) -> bool {
        if !self.shared.calendar_open.get() {
            return false;
        }
        let animating = {
            let reveal = self.shared.calendar_reveal.borrow();
            if let Some(reveal) = reveal.as_ref() {
                reveal.set_open(false);
                true
            } else {
                false
            }
        };
        if animating {
            self.area.queue_draw();
            self.shadow_area.queue_draw();
            return true;
        }
        self.finish_close_calendar();
        true
    }

    /// Removes the calendar immediately, for bar layout changes that would
    /// invalidate its panel geometry mid-animation.
    fn cancel_calendar(&self) {
        self.finish_close_calendar();
    }

    fn finish_close_calendar(&self) {
        if !self.shared.calendar_open.get() {
            return;
        }
        self.shared.calendar_open.set(false);
        self.shared.calendar_panel.set(None);
        self.shared.calendar_reveal.borrow_mut().take();
        self.calendar.hide();
        self.apply_shape();
        self.area.queue_draw();
        self.shadow_area.queue_draw();
    }

    /// Expands or collapses the music panel from the music bar. During a
    /// collapse the target is read from the reveal so a click reverses the
    /// same springs from wherever they currently are.
    fn toggle_music(&self) {
        let open_target = self.shared.music_open.get()
            && self
                .shared
                .music_reveal
                .borrow()
                .as_ref()
                .map_or(true, |reveal| reveal.opens());
        if open_target {
            self.close_music();
        } else {
            self.open_music();
        }
    }

    fn open_music(&self) {
        if !self.shared.music.borrow().visible() {
            return;
        }
        // Only one expanding panel owns the area below the bar at a time.
        self.cancel_calendar();
        if self.shared.music_open.get() {
            // A click during the collapse reverses the same springs back open
            // from wherever they currently are.
            {
                let reveal = self.shared.music_reveal.borrow();
                if let Some(reveal) = reveal.as_ref() {
                    reveal.set_open(true);
                }
            }
            self.area.queue_draw();
            self.shadow_area.queue_draw();
            return;
        }
        let (_, _, mw, _) = self.monitor;
        let horizontal = self.horizontal_gap.get().max(0);
        let width = f64::from((mw - horizontal * 2).max(1));
        let bar_h = f64::from(self.height.get().max(1));
        let radius = self.radius.get();

        let split = self.split.get();
        let bar_rect = self.shared.music_bar.get().or_else(|| {
            music_bar_rect_measured(split, bar_h, &self.shared.font, &self.shared)
        });
        let (closed_x, closed_width) = bar_rect.map_or_else(
            || {
                let scale = bar_scale(bar_h);
                let count = self.shared.count.get().clamp(1, 16);
                (
                    music_bar_origin(split, bar_h, count),
                    220.0 * scale,
                )
            },
            |rect| (rect.x, rect.width.max(1.0)),
        );
        let panel = music_panel_layout(width, bar_h, radius, closed_x, closed_width);

        let (fill, accent, border, border_width) = {
            let theme = self.theme.borrow();
            let surface_alpha = theme.fill_end.a.min(self.opacity.get()).clamp(0.0, 1.0);
            (
                Rgba {
                    a: surface_alpha,
                    ..theme.fill_end
                },
                theme.palette.accent,
                (theme.line_width > 0).then_some(theme.palette.border),
                f64::from(theme.line_width.max(0)),
            )
        };
        let mut reveal = FluidReveal::new(
            panel.anchor_x,
            RevealStyle {
                fill,
                accent,
                border,
                border_width,
                closed_height: bar_h,
                closed_width: panel.closed_width,
                closed_radius: Some(radius),
                closed_alpha: 1.0,
            },
        );
        reveal.restart();

        self.shared.music_preview.set(None);
        self.shared.music_drag.set(false);
        self.shared.music_panel.set(Some(panel));
        *self.shared.music_reveal.borrow_mut() = Some(reveal);
        self.shared.music_open.set(true);
        self.apply_shape();
        self.area.queue_draw();
        self.shadow_area.queue_draw();
    }

    /// Starts collapsing the music panel back into the music bar. The panel
    /// stays inside the bar window while the same springs reverse, then is
    /// removed once it has settled into the closed pill shape.
    fn close_music(&self) -> bool {
        if !self.shared.music_open.get() {
            return false;
        }
        let animating = {
            let reveal = self.shared.music_reveal.borrow();
            if let Some(reveal) = reveal.as_ref() {
                reveal.set_open(false);
                true
            } else {
                false
            }
        };
        if animating {
            self.area.queue_draw();
            self.shadow_area.queue_draw();
            return true;
        }
        self.finish_close_music();
        true
    }

    /// Removes the music panel immediately, for bar layout changes that would
    /// invalidate its panel geometry mid-animation.
    fn cancel_music(&self) {
        self.finish_close_music();
    }

    fn finish_close_music(&self) {
        if !self.shared.music_open.get() {
            return;
        }
        self.shared.music_open.set(false);
        self.shared.music_panel.set(None);
        self.shared.music_reveal.borrow_mut().take();
        self.shared.music_drag.set(false);
        self.shared.music_preview.take();
        self.apply_shape();
        self.area.queue_draw();
        self.shadow_area.queue_draw();
    }

    /// Handles a global raw click/key event. Raw events do not take an input
    /// grab, so clicks on other applications still reach them; a click
    /// outside the bar and any expanded panel only dismisses that panel.
    fn handle_global_input(&self, event: crate::global_input::GlobalInput) {
        let calendar_open = self.shared.calendar_open.get();
        let music_open = self.shared.music_open.get();
        if !calendar_open && !music_open {
            return;
        }
        match event {
            crate::global_input::GlobalInput::Escape => {
                if calendar_open {
                    self.close_calendar();
                }
                if music_open {
                    self.close_music();
                }
            }
            crate::global_input::GlobalInput::ButtonPress { root_x, root_y } => {
                let Some(gdk_window) = self.window.window() else {
                    return;
                };
                let (_, origin_x, origin_y) = gdk_window.origin();
                let x = f64::from(root_x - origin_x);
                let y = f64::from(root_y - origin_y);
                let bar_h = f64::from(self.height.get().max(1));
                let width =
                    f64::from((self.monitor.2 - self.horizontal_gap.get().max(0) * 2).max(1));
                let in_bar = x >= 0.0 && x <= width && y >= 0.0 && y <= bar_h;
                let in_calendar = calendar_open
                    && self.shared.calendar_panel.get().is_some_and(|panel| {
                        x >= panel.x
                            && x <= panel.x + panel.width
                            && y >= panel.y
                            && y <= panel.y + panel.height
                    });
                let in_music = music_open
                    && self.shared.music_panel.get().is_some_and(|panel| {
                        x >= panel.x
                            && x <= panel.x + panel.width
                            && y >= panel.y
                            && y <= panel.y + panel.height
                    });
                if !in_bar && !in_calendar && !in_music {
                    if calendar_open {
                        self.close_calendar();
                    }
                    if music_open {
                        self.close_music();
                    }
                }
            }
        }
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

/// Starts the non-grabbing global input watcher that dismisses the calendar
/// on clicks outside the bar/panel and on Escape, without stealing those
/// events from other applications.
fn start_global_input_watch() {
    crate::global_input::start(|event| {
        let view = CURRENT_BAR.with(|slot| slot.borrow().as_ref().and_then(Weak::upgrade));
        if let Some(view) = view {
            view.handle_global_input(event);
        }
    });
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

/// The separated bars: workspace dots, separate music bar (while a player is
/// active), clock and status glyphs.
#[derive(Clone, Copy, Default)]
struct SplitLayout {
    left: Pill,
    music: Option<Pill>,
    center: Pill,
    right: Pill,
}

/// Measures and places the separated bars. The left bar hugs the workspace dots,
/// the optional music bar is a separate pill just after it, the middle one is
/// centred on the screen and hugs the clock text, and the right bar hugs the
/// status glyphs, with its right edge fixed and its left edge sliding out as
/// logout and reboot are revealed.
fn split_layout(
    cr: &cairo::Context,
    width: f64,
    height: f64,
    font: &str,
    shared: &Shared,
) -> SplitLayout {
    let scale = bar_scale(height);
    let count = shared.count.get().clamp(1, 16);
    let left_w = workspace_pill_width(height, count);
    // The music bar is its own separate short pill after the workspace pill
    // while a player is active, never merged into the workspace pill.
    let music = music_bar_layout(cr, font, height, shared).map(|metrics| Pill {
        x: left_w + MUSIC_PILL_GAP * scale,
        w: metrics.width,
    });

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
        music,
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
fn split_layout_measured(width: f64, height: f64, font: &str, shared: &Shared) -> SplitLayout {
    let fallback = || {
        let third = width / 3.0;
        SplitLayout {
            left: Pill { x: 0.0, w: third },
            music: None,
            center: Pill { x: third, w: third },
            right: Pill {
                x: 2.0 * third,
                w: third,
            },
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
pub(crate) fn pill_shape_region(
    x: f64,
    width: f64,
    height: f64,
    radius: f64,
) -> gtk::cairo::Region {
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
        let inset = (bar_corner_inset(yt, r).max(bar_corner_inset(yb, r)) - CORNER_FRINGE).max(0.0);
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

/// The separated bars as one X11 region, leaving the gaps click-through. An
/// panel replaces its source pill entirely — the calendar the centre pill, the
/// music bar the separate music pill — so its live mesh is the only surface
/// taking input instead of sitting on top of the old pill.
fn split_shape_region(
    layout: &SplitLayout,
    height: f64,
    radius: f64,
    show_music: bool,
    show_calendar: bool,
) -> gtk::cairo::Region {
    let mut pills = vec![(layout.left.x, layout.left.w)];
    if !show_music {
        if let Some(music) = layout.music {
            pills.push((music.x, music.w));
        }
    }
    if !show_calendar {
        pills.push((layout.center.x, layout.center.w));
    }
    pills.push((layout.right.x, layout.right.w));
    pills_shape_region(&pills, height, radius)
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

    // Every draw rebuilds the music hit rectangles and re-evaluates whether
    // the marquee or progress bar needs animation frames.
    shared.music_animating.set(false);
    shared.music_hits.borrow_mut().clear();

    let alpha = opacity.clamp(0.0, 1.0);
    let scale = bar_scale(height);
    let now = Instant::now();
    let calendar_open = shared.calendar_open.get();
    let panel = shared.calendar_panel.get();
    let music_open = shared.music_open.get();
    let music_panel = shared.music_panel.get();
    // A panel owns its source pill's area from the moment it opens until its
    // collapse has fully settled. While active, the pill must not be painted
    // underneath the liquid surface or the overlap shows two translucent
    // layers; once a collapse is done we go straight back to the plain pill.
    let calendar_shows = calendar_open
        && panel.is_some()
        && {
            let reveal = shared.calendar_reveal.borrow();
            reveal_shows_panel(reveal.as_ref(), now)
        };
    let music_shows = music_open
        && music_panel.is_some()
        && {
            let reveal = shared.music_reveal.borrow();
            reveal_shows_panel(reveal.as_ref(), now)
        };
    let layout = if split {
        Some(split_layout(cr, width, height, &shared.font, shared))
    } else {
        None
    };

    if let Some(layout) = layout {
        // Separated bars: each pill gets its own clipped rounded fill and only
        // its own contents, so the gaps show straight through the window.
        begin_pill(
            cr,
            layout.left.x,
            layout.left.w,
            height,
            radius,
            theme,
            alpha,
        );
        draw_workspaces(cr, height, shared, scale, &theme.palette);
        cr.restore().ok();

        // The music bar is its own short pill after the workspace pill. While
        // the music panel is expanded the panel surface replaces this pill
        // completely, so the two never overlap as separate backgrounds.
        if !music_shows {
            if let Some(music) = layout.music {
                begin_pill(cr, music.x, music.w, height, radius, theme, alpha);
                cr.restore().ok();
            }
        }

        // While the calendar is open the date pill itself is replaced by the
        // expanding calendar panel painted below.
        if !calendar_shows {
            begin_pill(
                cr,
                layout.center.x,
                layout.center.w,
                height,
                radius,
                theme,
                alpha,
            );
            cr.restore().ok();
        }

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
            radius,
            &shared.font,
            shared,
            scale,
            &theme.palette,
        );
        cr.restore().ok();
    } else {
        // One long bar: Warm Moon draws its rounded corners itself, matching
        // the rounded window shape and the shadow's arc radius. Everything is
        // clipped to the rounded rectangle so dots, glyphs and the fill never
        // poke past it. When a calendar or music panel is expanded, the bar
        // fill leaves a hole matching the panel's live surface (or settled
        // panel), so the panel paints the only translucent layer there and
        // the two read as one body expanding and shrinking, not two stacked
        // backgrounds.
        let active_panel = if calendar_shows {
            panel.map(|panel| (panel, &shared.calendar_reveal))
        } else if music_shows {
            music_panel.map(|panel| (panel, &shared.music_reveal))
        } else {
            None
        };
        match active_panel {
            Some((hole_panel, reveal_cell)) => {
                let reveal = reveal_cell.borrow();
                let hole = match reveal.as_ref() {
                    Some(liquid) if !liquid.is_done(now) => BarHole::Mesh {
                        reveal: liquid,
                        geometry: hole_panel.geometry(),
                        now,
                    },
                    _ => BarHole::Rounded {
                        x: hole_panel.x,
                        y: hole_panel.y,
                        w: hole_panel.width,
                        h: hole_panel.height,
                        radius: hole_panel.radius,
                    },
                };
                begin_pill_with_hole(
                    cr,
                    0.0,
                    width,
                    height,
                    radius,
                    theme,
                    alpha,
                    Some(hole),
                );
            }
            None => begin_pill(cr, 0.0, width, height, radius, theme, alpha),
        }
        draw_workspaces(cr, height, shared, scale, &theme.palette);
        draw_side(
            cr,
            0.0,
            width,
            height,
            radius,
            &shared.font,
            shared,
            scale,
            &theme.palette,
        );
        cr.restore().ok();
    }

    // The date pill's expanded calendar surface sits under the bar's clock
    // text. While the liquid reveal is in flight it paints the mesh itself;
    // afterwards the settled rounded panel is painted at the same place.
    if calendar_shows {
        if let Some(panel) = panel {
            let geometry = panel.geometry();
            let reveal = shared.calendar_reveal.borrow();
            if let Some(reveal) = reveal.as_ref() {
                reveal.paint_overlay(cr, geometry, now);
            }
            let settled_open = reveal
                .as_ref()
                .map_or(true, |reveal| reveal.is_done(now) && reveal.opens());
            drop(reveal);
            if settled_open {
                draw_calendar_panel(cr, &panel, theme, alpha);
            }
        }
    }

    // The expanded music panel uses the same liquid sheet and settled rounded
    // surface as the calendar, starting from the separate music pill and
    // replacing it while open.
    if music_shows {
        if let Some(panel) = music_panel {
            let geometry = panel.geometry();
            let reveal = shared.music_reveal.borrow();
            if let Some(reveal) = reveal.as_ref() {
                reveal.paint_overlay(cr, geometry, now);
            }
            let settled_open = reveal
                .as_ref()
                .map_or(true, |reveal| reveal.is_done(now) && reveal.opens());
            drop(reveal);
            if settled_open {
                draw_calendar_panel(cr, &panel, theme, alpha);
            }
        }
    }

    // The date bar is a smaller hover background inside the bar/header: its
    // height never grows with the calendar, while its width stretches
    // horizontally with the expanded panel. The same rectangle is the click
    // target that closes the calendar when clicked again.
    let clock_text = shared.clock.borrow();
    let (base_x, base_w) = if let Some(layout) = layout {
        if calendar_open {
            panel
                .map(|panel| (panel.x, panel.width))
                .unwrap_or((layout.center.x, layout.center.w))
        } else {
            (layout.center.x, layout.center.w)
        }
    } else if calendar_open {
        panel
            .map(|panel| (panel.x, panel.width))
            .unwrap_or((0.0, width))
    } else if !clock_text.is_empty() {
        let measure = clock_layout(cr, &shared.font, &clock_text, scale);
        let (text_w, _) = measure.pixel_size();
        let left = ((width - f64::from(text_w)) / 2.0).round();
        (
            (left - 8.0 * scale).max(0.0),
            f64::from(text_w) + 16.0 * scale,
        )
    } else {
        (0.0, width)
    };
    let inset_x = 6.0 * scale;
    let inset_y = 3.0 * scale;
    let hover_rect = (
        base_x + inset_x,
        inset_y,
        (base_w - 2.0 * inset_x).max(1.0),
        (height - 2.0 * inset_y).max(1.0),
    );
    let (hx, hy, hw, hh) = hover_rect;
    shared.clock_rect.set(Some(hover_rect));
    drop(clock_text);

    if shared.date_hover.get() {
        let corner = bar_corner(hw, hh, radius);
        render::rounded_rect(cr, hx, hy, hw, hh, corner, corner, corner, corner);
        let accent = theme.palette.accent;
        cr.set_source_rgba(accent.r, accent.g, accent.b, 0.18 * accent.a);
        cr.fill().ok();
    }

    if let Some(layout) = layout {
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
    } else {
        draw_clock(
            cr,
            0.0,
            width,
            height,
            &shared.font,
            &shared.clock.borrow(),
            scale,
            &theme.palette,
        );
    }

    // Music panel content fades with the reveal progress, then the music bar
    // itself paints over the header (and recentres inside the expanded
    // surface while it is open).
    if music_shows {
        if let Some(panel) = music_panel {
            let progress = {
                let reveal = shared.music_reveal.borrow();
                match reveal.as_ref() {
                    Some(reveal) => reveal.progress(now),
                    None => 1.0,
                }
            };
            draw_music_panel_content(
                cr,
                &panel,
                theme,
                &shared.font,
                shared,
                now,
                fluid::content_alpha(progress),
            );
        }
    }
    draw_music_bar(
        cr,
        height,
        radius,
        &shared.font,
        shared,
        scale,
        &theme.palette,
        split,
        now,
    );
}

/// Total window height kept for the tallest bar plus reserved room for the
/// calendar panel below it.
fn extended_height() -> i32 {
    let calendar_bottom =
        f64::from(MAX_HEIGHT) + crate::calendar::PANEL_GAP + CALENDAR_RESERVED_HEIGHT;
    (calendar_bottom + CALENDAR_BOUNCE_ROOM).ceil() as i32
}

/// Paints the settled calendar panel: the card surface and its outline, so the
/// liquid mesh has an exact surface to hand over to when it finishes.
fn draw_calendar_panel(
    cr: &cairo::Context,
    panel: &CalendarPanel,
    theme: &DockTheme,
    opacity: f64,
) {
    let fill = theme.fill_end;
    let alpha = fill.a.min(opacity.clamp(0.0, 1.0));
    render::rounded_rect(
        cr,
        panel.x,
        panel.y,
        panel.width,
        panel.height,
        panel.radius,
        panel.radius,
        panel.radius,
        panel.radius,
    );
    cr.set_source_rgba(fill.r, fill.g, fill.b, alpha);
    cr.fill().ok();

    let line = f64::from(theme.line_width.max(0));
    if line > 0.0 {
        let inset = line * 0.5;
        let width = (panel.width - line).max(0.0);
        let height = (panel.height - line).max(0.0);
        if width > 0.0 && height > 0.0 {
            let radius = (panel.radius - inset).clamp(0.0, width.min(height) * 0.5);
            render::rounded_rect(
                cr,
                panel.x + inset,
                panel.y + inset,
                width,
                height,
                radius,
                radius,
                radius,
                radius,
            );
            let border = theme.palette.border;
            cr.set_source_rgba(border.r, border.g, border.b, border.a);
            cr.set_line_width(line);
            cr.stroke().ok();
        }
    }
}

/// Computes the expanded calendar panel for the current bar layout. The panel
/// is centred on the date pill and keeps `bar_h` of header space at the top
/// for the bar's clock text.
fn calendar_panel_layout(
    width: f64,
    bar_h: f64,
    split: bool,
    radius: f64,
    shared: &Shared,
    content_w: f64,
    content_h: f64,
) -> CalendarPanel {
    let (closed_x, closed_width) = if split {
        let layout = split_layout_measured(width, bar_h, &shared.font, shared);
        (layout.center.x, layout.center.w.max(1.0))
    } else {
        shared
            .clock_rect
            .get()
            .map(|(x, _, w, _)| (x, w.max(1.0)))
            .unwrap_or_else(|| {
                let w = 150.0_f64.min(width.max(1.0));
                ((width - w) / 2.0, w)
            })
    };
    let anchor_x = closed_x + closed_width / 2.0;
    let available = (width - 8.0).max(1.0);
    let panel_w = (content_w + 16.0)
        .max(280.0_f64.min(available))
        .max(closed_width + 24.0)
        .min(available);
    let panel_x = (anchor_x - panel_w / 2.0).clamp(0.0, (width - panel_w).max(0.0));
    let content_x = panel_x + (panel_w - content_w) / 2.0;
    let content_y = bar_h + crate::calendar::PANEL_GAP;
    CalendarPanel {
        x: panel_x,
        y: 0.0,
        width: panel_w,
        height: content_y + content_h,
        radius,
        anchor_x,
        content_x,
        content_y,
        closed_x,
        closed_width,
        bar_height: bar_h,
    }
}

/// Paints one pill's drop shadow with the bar's horizontal shadow offset.
fn draw_pill_shadow(
    cr: &cairo::Context,
    pad: f64,
    pill: &Pill,
    bar_height: f64,
    radius: f64,
    opacity: f64,
) {
    if pill.w > 1.0 && opacity > 0.001 {
        render::draw_bar_shadow_at(cr, pad + pill.x, pad, pill.w, bar_height, radius, opacity);
    }
}

/// A panel surface that a single long bar leaves transparent so the expanded
/// panel paints the only layer there, instead of compositing its translucent
/// fill over the bar's fill (which otherwise shows as two stacked bodies).
enum BarHole<'a> {
    /// The live liquid mesh, drawn with the same boundary as its overlay.
    Mesh {
        reveal: &'a FluidReveal,
        geometry: RevealGeometry,
        now: Instant,
    },
    /// The settled rounded panel.
    Rounded {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        radius: f64,
    },
}

/// Appends one rounded rectangle to the current Cairo path as a new subpath,
/// matching `render::rounded_rect`'s corner construction so the hole lines up
/// with the panel painted into it.
fn append_rounded_rect_subpath(
    cr: &cairo::Context,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    radius: f64,
) {
    let max = (w.min(h) / 2.0).max(0.0);
    let r = radius.clamp(0.0, max);
    let pi = std::f64::consts::PI;
    let right = x + w;
    let bottom = y + h;
    cr.new_sub_path();
    cr.move_to(x + r, y);
    cr.line_to(right - r, y);
    if r > 0.0 {
        cr.arc(right - r, y + r, r, -pi / 2.0, 0.0);
    }
    cr.line_to(right, bottom - r);
    if r > 0.0 {
        cr.arc(right - r, bottom - r, r, 0.0, pi / 2.0);
    }
    cr.line_to(x + r, bottom);
    if r > 0.0 {
        cr.arc(x + r, bottom - r, r, pi / 2.0, pi);
    }
    cr.line_to(x, y + r);
    if r > 0.0 {
        cr.arc(x + r, y + r, r, pi, 3.0 * pi / 2.0);
    }
    cr.close_path();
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
    begin_pill_with_hole(cr, x, width, height, radius, theme, alpha, None);
}

/// Like `begin_pill`, but optionally leaves a hole shaped like an active
/// panel in the fill. The bar and clip retain their rounded shape; only the
/// painted background skips the hole, so the panel's own surface is the sole
/// translucent layer there. Used by the single long bar, where an expanding
/// calendar or music panel would otherwise overlap the bar fill.
fn begin_pill_with_hole(
    cr: &cairo::Context,
    x: f64,
    width: f64,
    height: f64,
    radius: f64,
    theme: &DockTheme,
    alpha: f64,
    hole: Option<BarHole<'_>>,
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

    let Some(hole) = hole else {
        cr.paint().ok();
        return;
    };
    render::rounded_rect(cr, x, 0.0, width, height, corner, corner, corner, corner);
    match hole {
        BarHole::Mesh {
            reveal,
            geometry,
            now,
        } => {
            if !reveal.add_path(cr, geometry, now) {
                cr.new_path();
                cr.paint().ok();
                return;
            }
        }
        BarHole::Rounded {
            x,
            y,
            w,
            h,
            radius,
        } => append_rounded_rect_subpath(cr, x, y, w, h, radius),
    }
    cr.set_fill_rule(cairo::FillRule::EvenOdd);
    cr.fill().ok();
    cr.set_fill_rule(cairo::FillRule::Winding);
}

/// Outer halo around a hovered workspace dot: clipped to the annulus outside
/// the dot's ring, so the inside stays untouched.
fn draw_dot_glow(cr: &cairo::Context, cx: f64, cy: f64, hole: f64, scale: f64, color: Rgba) {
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
            let overshoot = 0.10 * delta.abs().min(40.0 * scale) * (std::f64::consts::PI * p).sin();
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
            draw_dot_glow(cr, cx, cy, radius + 0.75 * scale, scale, palette.active);
        }
        if radius < 0.6 {
            // Fully swallowed by the liquid; drawing it would only poke out.
            continue;
        }
        cr.new_path();
        cr.arc(cx, cy, radius, 0.0, std::f64::consts::TAU);
        let color = palette.active;
        cr.set_source_rgba(color.r, color.g, color.b, color.a);
        cr.set_line_width(1.5 * scale);
        cr.stroke().ok();
    }

    // The filled blob keeps the same active colour on hover too; only the
    // soft halo around the hovered dot signals the pointer.
    match progress {
        Some(p) => draw_goo(cr, tail_x, head_x, cy, p, scale, palette.active),
        None => {
            cr.new_path();
            cr.arc(head_x, cy, DOT_RADIUS * scale, 0.0, std::f64::consts::TAU);
            cr.set_source_rgba(
                palette.active.r,
                palette.active.g,
                palette.active.b,
                palette.active.a,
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

/// Draws the right-hand glyph row: wifi, volume, bluetooth and the power
/// button, which slides logout and reboot out when hovered. The glyphs and
/// their gaps scale with the bar's height.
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
        self.logout.width + self.reboot.width + (GAP_POWER_ACTIONS + GAP_ACTIONS_POWER) * scale
    }

    /// Width of the glyph row with the power actions hidden, including equal
    /// inset padding on both sides.
    fn base_width(&self, scale: f64) -> f64 {
        2.0 * SIDE_INSET * scale
            + self.bluetooth.width
            + self.volume.width
            + self.wifi.width
            + self.power.width
            + (GAP_WIFI_VOLUME + GAP_VOLUME_BLUETOOTH + GAP_BLUETOOTH_POWER) * scale
    }
}

/// Draws the right-hand glyph row: wifi, volume, bluetooth and the power
/// button, which slides logout and reboot out when hovered. The glyphs and
/// their gaps scale with the bar's height. `origin_x` is the left edge of the
/// pill or bar in window coordinates; the recorded hit rects are translated
/// back into window space.
#[allow(clippy::too_many_arguments)]
fn draw_side(
    cr: &cairo::Context,
    origin_x: f64,
    width: f64,
    height: f64,
    radius: f64,
    font: &str,
    shared: &Shared,
    scale: f64,
    palette: &Palette,
) {
    let hover = shared.hover.get();
    let reveal = shared.reveal();
    let tint = |item: Side, base: Rgba| {
        if hover == Some(item) {
            palette.muted
        } else {
            base
        }
    };

    let glyphs = SideGlyphs::new(cr, font, shared, scale);

    let gap_power_actions = GAP_POWER_ACTIONS * scale;
    let gap_actions_power = GAP_ACTIONS_POWER * scale;
    let gap_bluetooth_power = GAP_BLUETOOTH_POWER * scale;
    let gap_volume_bluetooth = GAP_VOLUME_BLUETOOTH * scale;
    let gap_wifi_volume = GAP_WIFI_VOLUME * scale;

    // Lay the row out from the right edge, the way the right-aligned eww box
    // does. The revealed power actions push everything left of them across.
    // Order left to right: wifi, volume, bluetooth, power.
    let group = glyphs.action_group(scale);
    let revealed = group * reveal;
    let power_right = width - SIDE_INSET * scale;
    let power_left = power_right - glyphs.power.width;
    let bluetooth_right = power_left - gap_bluetooth_power - revealed;
    let bluetooth_left = bluetooth_right - glyphs.bluetooth.width;
    let volume_right = bluetooth_left - gap_volume_bluetooth;
    let volume_left = volume_right - glyphs.volume.width;
    let wifi_right = volume_left - gap_wifi_volume;
    let wifi_left = wifi_right - glyphs.wifi.width;

    let mut rects = Vec::with_capacity(6);
    cr.save().ok();
    cr.translate(origin_x, 0.0);

    // The three status glyphs that open the Control Center share one rounded
    // hover background, like the taskbar's tray group. Hovering any of the
    // three lights the whole capsule at once, sized to the icon group and
    // following it as the power actions slide in or out.
    if matches!(hover, Some(Side::Bluetooth | Side::Volume | Side::Wifi)) {
        let pad_x = 8.0 * scale;
        let inset_y = 3.0 * scale;
        let x = wifi_left - pad_x;
        let w = (bluetooth_right - wifi_left + 2.0 * pad_x).max(1.0);
        let h = (height - 2.0 * inset_y).max(1.0);
        let corner = bar_corner(w, h, radius);
        render::rounded_rect(cr, x, inset_y, w, h, corner, corner, corner, corner);
        let accent = palette.accent;
        cr.set_source_rgba(accent.r, accent.g, accent.b, 0.18 * accent.a);
        cr.fill().ok();
    }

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

    glyphs.volume.draw(
        cr,
        volume_right,
        height,
        tint(Side::Volume, palette.highlight),
    );
    rects.push(SideRect {
        item: Side::Volume,
        x: origin_x + volume_left,
        width: glyphs.volume.width,
    });

    glyphs.bluetooth.draw(
        cr,
        bluetooth_right,
        height,
        tint(Side::Bluetooth, palette.secondary),
    );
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
fn side_anchor(
    shared: &Shared,
    item: Side,
    area: &gtk::DrawingArea,
    bar_height: f64,
) -> gdk::Rectangle {
    let _ = area;
    let height = bar_height.round().max(1.0) as i32;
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
        .and_then(|settings| {
            settings
                .property_value("gtk-font-name")
                .get::<String>()
                .ok()
        })
        .unwrap_or_else(|| "Sans 10".to_string())
}

/// Builds the clock's Pango layout at the bar's scaled size, shared by
/// measuring the clock's short bar and drawing it.
fn clock_layout(cr: &cairo::Context, font: &str, text: &str, scale: f64) -> pango::Layout {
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
    cr.set_source_rgba(
        palette.text.r,
        palette.text.g,
        palette.text.b,
        palette.text.a,
    );
    pangocairo::functions::show_layout(cr, &layout);
    Some((left, top, f64::from(text_w), f64::from(text_h)))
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

pub(crate) fn monitor_rect() -> (i32, i32, i32, i32) {
    if let Some(display) = gdk::Display::default() {
        let monitor = display.primary_monitor().or_else(|| display.monitor(0));
        if let Some(monitor) = monitor {
            let geo = monitor.geometry();
            return (geo.x(), geo.y(), geo.width(), geo.height());
        }
    }
    (0, 0, 1920, 1080)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_layout_presets_are_distinct_and_match() {
        for preset in BarLayoutPreset::ALL {
            assert_eq!(BarLayoutPreset::matching(preset.layout()), Some(preset));
        }
        assert_ne!(
            BarLayoutPreset::Separated.layout(),
            BarLayoutPreset::SingleFloating.layout()
        );
        let single = BarLayoutPreset::Single.layout();
        assert!(!single.split);
        assert_eq!(single.radius, 0.0);
        assert_eq!(single.vertical_gap, 0.0);
        assert_eq!(single.horizontal_gap, 0.0);
    }

    #[test]
    fn bar_layout_round_trips_through_config() {
        for preset in BarLayoutPreset::ALL {
            let mut config = Config::default();
            let layout = preset.layout();
            layout.apply_to(&mut config);
            assert_eq!(BarLayout::from_config(&config), layout);
            assert_eq!(
                BarLayoutPreset::matching(BarLayout::from_config(&config)),
                Some(preset)
            );
        }
    }

    #[test]
    fn single_bar_hole_leaves_no_bar_fill_under_the_panel() {
        let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 300, 60).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        let theme = DockTheme::default();
        begin_pill_with_hole(
            &cr,
            0.0,
            300.0,
            40.0,
            12.0,
            &theme,
            0.5,
            Some(BarHole::Rounded {
                x: 100.0,
                y: 0.0,
                w: 100.0,
                h: 40.0,
                radius: 12.0,
            }),
        );
        cr.restore().ok();
        drop(cr);
        surface.flush();
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap().to_vec();
        let alpha_at = |x: usize, y: usize| data[y * stride + x * 4 + 3];
        // The bar keeps its fill on both sides but leaves the panel's area
        // transparent, so the panel surface is the only layer painted there.
        assert!(alpha_at(50, 20) > 0);
        assert!(alpha_at(250, 20) > 0);
        assert_eq!(alpha_at(150, 20), 0);
    }

    #[test]
    fn music_panel_aligns_with_the_music_bar_and_stays_on_screen() {
        // Wide screen: left edge matches the music bar, content is centred in
        // a panel wide enough for the art column and the vbox.
        let panel = music_panel_layout(1920.0, 34.0, 12.0, 96.0, 306.0);
        let content_w = MUSIC_ART_SIZE + MUSIC_PANEL_COL_GAP + MUSIC_VBOX_W;
        let expected_w = content_w + 2.0 * MUSIC_PANEL_PAD_X;
        assert_eq!(panel.x, 96.0);
        assert_eq!(panel.width, expected_w);
        assert_eq!(panel.y, 0.0);
        assert_eq!(panel.content_x, 96.0 + MUSIC_PANEL_PAD_X);
        assert_eq!(panel.content_y, 34.0 + MUSIC_PANEL_GAP);
        assert_eq!(
            panel.height,
            34.0 + MUSIC_PANEL_GAP + MUSIC_PANEL_CONTENT_H + MUSIC_PANEL_PAD_BOTTOM
        );
        assert_eq!(panel.anchor_x, 96.0 + 153.0);
        assert_eq!(panel.closed_x, 96.0);
        assert_eq!(panel.closed_width, 306.0);
        assert_eq!(panel.bar_height, 34.0);

        // Near the right edge the panel slides left just enough to fit.
        let narrow = music_panel_layout(500.0, 34.0, 12.0, 96.0, 306.0);
        assert_eq!(narrow.width, expected_w);
        assert_eq!(narrow.x + narrow.width, 500.0);
        assert!(narrow.x < 96.0);

        // A bar wider than the content widens the panel around it.
        let wide_bar = music_panel_layout(1920.0, 34.0, 12.0, 40.0, 600.0);
        assert_eq!(wide_bar.width, 624.0);
        assert_eq!(wide_bar.x, 40.0);
        assert_eq!(wide_bar.content_x, 40.0 + (624.0 - content_w) / 2.0);
    }

    #[test]
    fn split_music_bar_gets_its_own_pill_after_the_workspace_pill() {
        let height = 33.0;
        let scale = bar_scale(height);
        let count = 4;
        let workspace = workspace_pill_width(height, count);
        let split = music_bar_origin(true, height, count);
        // The split music bar starts after the workspace pill, separated by a
        // visible gap, so the two never merge or overlap as one pill.
        assert!(split > workspace);
        assert_eq!(split, workspace + MUSIC_PILL_GAP * scale);

        // In the single long bar it still follows the dots along the bar.
        let single = music_bar_origin(false, height, count);
        let dots_right =
            (DOT_PAD + f64::from(count) * DOT_RADIUS * 2.0 + f64::from(count - 1) * DOT_GAP)
                * scale;
        assert_eq!(single, dots_right + MUSIC_DOT_GAP * scale);
        assert!(single < split);
    }

    #[test]
    fn split_shapes_replace_the_pill_owned_by_an_open_panel() {
        let layout = SplitLayout {
            left: Pill { x: 0.0, w: 100.0 },
            music: Some(Pill { x: 110.0, w: 240.0 }),
            center: Pill { x: 800.0, w: 200.0 },
            right: Pill { x: 1700.0, w: 150.0 },
        };
        let closed = split_shape_region(&layout, 33.0, 12.0, false, false);
        assert!(closed.contains_point(10, 16));
        assert!(closed.contains_point(120, 16));
        assert!(closed.contains_point(340, 16));
        assert!(closed.contains_point(810, 16));
        assert!(closed.contains_point(1710, 16));
        // The gaps stay click-through.
        assert!(!closed.contains_point(105, 16));
        assert!(!closed.contains_point(400, 16));

        let music_open = split_shape_region(&layout, 33.0, 12.0, true, false);
        assert!(music_open.contains_point(10, 16));
        assert!(music_open.contains_point(810, 16));
        assert!(music_open.contains_point(1710, 16));
        // The music pill is replaced by the panel, while the calendar pill
        // remains untouched.
        assert!(!music_open.contains_point(120, 16));
        assert!(!music_open.contains_point(340, 16));

        let calendar_open = split_shape_region(&layout, 33.0, 12.0, false, true);
        assert!(calendar_open.contains_point(120, 16));
        assert!(calendar_open.contains_point(340, 16));
        assert!(!calendar_open.contains_point(810, 16));
    }

    #[test]
    fn music_bar_recentres_in_the_expanded_panel_and_returns_home() {
        let panel = music_panel_layout(1920.0, 33.0, 12.0, 113.0, 280.0);
        // The panel expands to the right of the music pill, so when fully
        // open the row shifts right until its centre matches the panel's.
        let settled_offset = panel.x + panel.width / 2.0 - panel.anchor_x;
        assert!(settled_offset > 0.0);
        let row_left = panel.closed_x + settled_offset;
        let row_center = row_left + panel.closed_width / 2.0;
        assert!((row_center - (panel.x + panel.width / 2.0)).abs() < 0.001);
        assert!(row_left >= panel.x);
        assert!(row_left + panel.closed_width <= panel.x + panel.width);
    }

    #[test]
    fn bar_selects_button_release_for_ending_music_seek_drag() {
        let events = bar_input_events();
        assert!(events.contains(gdk::EventMask::BUTTON_PRESS_MASK));
        assert!(events.contains(gdk::EventMask::BUTTON_RELEASE_MASK));
        assert!(events.contains(gdk::EventMask::POINTER_MOTION_MASK));
    }

    #[test]
    fn render_music_panel_progress_while_playing() {
        let shared = Shared::new(0, 4, "Sans 10".to_string());
        let now = Instant::now();
        {
            let mut pb = shared.music.borrow_mut();
            pb.changed_at = now - Duration::from_secs(5);
            pb.apply(
                crate::music::Update::Metadata(crate::music::Metadata {
                    artist: "Artist".into(),
                    title: "Title".into(),
                    art_url: String::new(),
                    length_us: 180_000_000,
                }),
                now,
            );
            pb.apply(crate::music::Update::Status(crate::music::Status::Playing), now);
            pb.apply(crate::music::Update::Position(60.0), now);
        }
        let height = 33.0;
        let radius = 12.0;
        let width = 1908.0;
        let theme = DockTheme::default();
        let mut surface =
            cairo::ImageSurface::create(cairo::Format::ARgb32, width as i32, 300).unwrap();
        let panel = music_panel_layout(width, height, radius, 112.0, 272.0);
        shared.music_panel.set(Some(panel));
        shared.music_open.set(true);
        let (px, py, pw, ph) = music_panel_progress_rect(&panel);
        let cx = (px + pw / 2.0) as usize;
        let cy = (py + ph / 2.0) as usize;
        let stride = surface.stride() as usize;
        {
            let cr = cairo::Context::new(&surface).unwrap();
            // A settled panel has no reveal left; paint it directly.
            draw(&cr, width, height, &theme, 0.496, radius, true, &shared);
        }
        surface.flush();
        let data = surface.data().unwrap();
        let alpha = data[cy * stride + cx * 4 + 3];
        assert!(alpha > 0, "progress trough should be painted while playing");
        let hit = music_hit_at(&shared, cx as f64 + 0.5, cy as f64 + 0.5);
        assert_eq!(hit.map(|hit| hit.hit), Some(MusicHit::Seek));
    }

    #[test]
    fn music_panel_progress_scale_sits_in_the_vbox() {
        let panel = music_panel_layout(1920.0, 34.0, 12.0, 96.0, 306.0);
        let (x, y, w, h) = music_panel_progress_rect(&panel);
        assert_eq!(x, panel.content_x + MUSIC_ART_SIZE + MUSIC_PANEL_COL_GAP);
        assert!(x > panel.content_x + MUSIC_ART_SIZE);
        assert_eq!(
            x + w,
            panel.content_x + MUSIC_ART_SIZE + MUSIC_PANEL_COL_GAP + MUSIC_VBOX_W
        );
        assert_eq!(y, panel.content_y + MUSIC_PANEL_PROGRESS_Y);
        assert_eq!(w, MUSIC_VBOX_W);
        assert_eq!(h, MUSIC_PANEL_PROGRESS_H);
        // The scale stays inside the art/vbox content row.
        assert!(y >= panel.content_y);
        assert!(y + h <= panel.content_y + MUSIC_PANEL_CONTENT_H);
    }
}
