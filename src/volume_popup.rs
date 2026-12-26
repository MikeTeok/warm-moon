//! Warm Moon's native volume popup.
//!
//! This recreates the look of the eww `volume_popup`: a narrow filled pill on
//! the right side of the screen with a dark grey trough, a foam-coloured
//! highlight that fills from the bottom up, and the small speaker glyph over
//! it. Unlike eww, it is a normal part of the shell rather than a separate
//! widget process: volume changes come from `pactl subscribe` read directly by
//! a worker thread, the previous reading is kept in memory, and the popup
//! itself is drawn with Cairo in a transparent click-through window.

use std::cell::{Cell, RefCell};
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use gtk::cairo;
use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;

use crate::theme::{Palette, Rgba};
use crate::x11wm::WindowManager;

/// Natural size of the eww popup's scale trough: `min-width: 2rem` and
/// `min-height: 10rem` at the default GTK font size, which GTK measures as a
/// 27 × 134 pill.
const PILL_WIDTH: f64 = 27.0;
const PILL_HEIGHT: f64 = 134.0;
const PILL_RADIUS: f64 = PILL_WIDTH / 2.0;

/// Window position from the eww definition: `:x "98%" :y "43%"`, measured from
/// the primary monitor's origin.
const POPUP_X_FRACTION: f64 = 0.98;
const POPUP_Y_FRACTION: f64 = 0.43;

/// Eww's `scale` runs from 0 to 101, so 100% leaves the same sliver of trough
/// above the highlight that it does there.
const VOLUME_MAX: f64 = 101.0;

/// The speaker glyph and label placement copied from the eww CSS: `font-size:
/// 25px`, offset by the negative top/left margins over the bottom of the pill.
const SPEAKER_GLYPH: &str = "\u{f026}";
const GLYPH_SIZE: f64 = 25.0;
const GLYPH_X: f64 = 3.0;
const GLYPH_Y: f64 = 98.0;

/// Eww's fixed trough and overlay colours (`#6e6e6e` and `#393552`). The
/// highlight itself uses the theme's semantic info colour, which defaults to
/// eww's foam `#9ccfd8`.
const TROUGH_COLOR: Rgba = Rgba::rgb(110.0 / 255.0, 110.0 / 255.0, 110.0 / 255.0);
const GLYPH_COLOR: Rgba = Rgba::rgb(57.0 / 255.0, 53.0 / 255.0, 82.0 / 255.0);

const POPUP_TITLE: &str = "Warm Moon volume popup";
const SHADOW_TITLE: &str = "Warm Moon shadow";
const SHADOW_PAD: i32 = crate::layout::SHADOW as i32;

/// The popup lingers on screen for three seconds after the latest change, as
/// eww's script does.
const SHOW_DURATION: Duration = Duration::from_secs(3);
/// How often the GTK main loop drains changes found by the audio worker.
const DELIVERY_POLL: Duration = Duration::from_millis(40);
/// Backoff before restarting a dead `pactl subscribe` process.
const WATCH_RETRY: Duration = Duration::from_millis(750);

/// Spring used to slide the pill in (stiffness, damping). Slightly
/// underdamped, so it glides past its resting place and bounces back.
const SLIDE_IN_SPRING: (f64, f64) = (380.0, 20.0);
/// A plain constant-speed slide back off the screen after the grace period.
const SLIDE_OUT_DURATION: Duration = Duration::from_millis(260);
/// Extra travel past the monitor edge so neither pill nor shadow peeks back
/// in during the hide slide.
const SLIDE_MARGIN: f64 = 10.0;
/// Spring rest thresholds in pixels and pixels/second.
const SETTLE_POS: f64 = 0.05;
const SETTLE_VEL: f64 = 0.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Hidden,
    Entering,
    Visible,
    Leaving,
}

/// One-dimensional spring for the popup's horizontal slide.
#[derive(Clone, Copy, Debug, Default)]
struct SlideSpring {
    pos: f64,
    vel: f64,
    target: f64,
    last: Option<Instant>,
}

impl SlideSpring {
    fn new(pos: f64, vel: f64, target: f64) -> Self {
        Self {
            pos,
            vel,
            target,
            last: Some(Instant::now()),
        }
    }

    /// Advances the spring toward `target`; returns true while it is still
    /// moving. Fixed 1/240 s substeps keep a slow frame stable.
    fn step(&mut self, dt: f64, (k, c): (f64, f64)) -> bool {
        let mut left = dt.clamp(0.0, 0.05);
        while left > 0.0 {
            let h = left.min(1.0 / 240.0);
            self.vel += (k * (self.target - self.pos) - c * self.vel) * h;
            self.pos += self.vel * h;
            left -= h;
        }
        let moving = (self.target - self.pos).abs() > SETTLE_POS || self.vel.abs() > SETTLE_VEL;
        if !moving {
            self.pos = self.target;
            self.vel = 0.0;
        }
        moving
    }
}

thread_local! {
    static POPUP: RefCell<Option<Rc<VolumePopup>>> = const { RefCell::new(None) };
}

struct VolumePopup {
    window: gtk::Window,
    shadow_window: gtk::Window,
    area: gtk::DrawingArea,
    shadow_area: gtk::DrawingArea,
    volume: Rc<Cell<i32>>,
    palette: Rc<RefCell<Palette>>,
    font: String,
    stage: Cell<Stage>,
    /// Current horizontal slide offset in pixels from the resting position;
    /// 0 is the settled eww position, positive is off to the right.
    slide: Rc<RefCell<SlideSpring>>,
    /// Distance from the resting position to fully off-screen on the right.
    distance: Cell<f64>,
    /// Offset where the current plain slide-out began and when it started.
    exit_from: Cell<f64>,
    exit_started: Cell<Option<Instant>>,
    ticker: Cell<bool>,
    /// Latest delayed-hide request. Older timeouts compare against this and
    /// do nothing, so a continuous volume drag stays open and restarts the
    /// three-second grace period on every step.
    hide_generation: Rc<Cell<u64>>,
}

/// Starts the native volume popup and its volume-change watcher. Safe to call
/// once during shell startup; later calls leave the running watcher alone.
pub fn start(wm: Option<Rc<WindowManager>>) {
    if POPUP.with(|slot| slot.borrow().is_some()) {
        return;
    }

    let popup = Rc::new(build_popup(wm));
    let weak = Rc::downgrade(&popup);
    POPUP.with(|slot| *slot.borrow_mut() = Some(popup));

    let (sender, receiver) = mpsc::channel::<i32>();
    spawn_volume_watcher(sender);
    glib::timeout_add_local(DELIVERY_POLL, move || loop {
        match receiver.try_recv() {
            Ok(volume) => {
                if let Some(popup) = weak.upgrade() {
                    popup.show_volume(volume);
                }
            }
            Err(mpsc::TryRecvError::Empty) => return glib::ControlFlow::Continue,
            Err(mpsc::TryRecvError::Disconnected) => return glib::ControlFlow::Break,
        }
    });
}

/// Updates the palette of the popup when the theme is edited live.
pub fn refresh_theme(palette: Palette) {
    POPUP.with(|slot| {
        if let Some(popup) = slot.borrow().as_ref() {
            *popup.palette.borrow_mut() = palette;
            popup.area.queue_draw();
        }
    });
}

impl VolumePopup {
    /// Shows the pill at `volume`, or refreshes it if it is already visible,
    /// and starts a fresh three-second hide timer. A hidden popup slides in
    /// from beyond the right edge with a bouncy spring; a change arriving
    /// during the hide slide brings it back from its current offset.
    fn show_volume(self: &Rc<Self>, volume: i32) {
        let volume = volume.clamp(0, 100);
        self.volume.set(volume);

        match self.stage.get() {
            Stage::Hidden => {
                let monitor = crate::bar::monitor_rect();
                let (x, y) = popup_position(monitor);
                let distance = slide_distance(monitor, x);
                self.distance.set(distance);
                let (canvas_w, canvas_h) = canvas_size(monitor, x);
                self.area.set_size_request(canvas_w, canvas_h);
                self.shadow_area.set_size_request(canvas_w, canvas_h);
                self.window.resize(canvas_w, canvas_h);
                self.shadow_window.resize(canvas_w, canvas_h);
                // Both windows cover only the strip from the pill's left
                // shadow edge to the monitor's right edge, so the WM always
                // places them on-screen and never shifts the pill inward.
                // The slide happens on this fixed canvas; drawing past its
                // right edge is already past the monitor and clipped anyway.
                let origin_x = x - SHADOW_PAD;
                let origin_y = y - SHADOW_PAD;
                self.window.move_(origin_x, origin_y);
                self.shadow_window.move_(origin_x, origin_y);
                *self.slide.borrow_mut() = SlideSpring::new(distance, 0.0, 0.0);
                self.stage.set(Stage::Entering);
                // Map the shadow first so the pill stays stacked over it.
                self.shadow_window.show_all();
                self.window.show_all();
                apply_pill_shape(&self.window, distance);
                make_click_through(&self.window, Some(&self.area));
                make_click_through(&self.shadow_window, Some(&self.shadow_area));
                if let Some(gdk_window) = self.window.window() {
                    gdk_window.raise();
                }
                self.start_ticker();
            }
            Stage::Leaving => {
                let now = Instant::now();
                let offset = self.leaving_offset(now);
                *self.slide.borrow_mut() = SlideSpring::new(offset, 0.0, 0.0);
                self.exit_started.set(None);
                self.stage.set(Stage::Entering);
                self.start_ticker();
            }
            Stage::Entering | Stage::Visible => {}
        }
        self.area.queue_draw();

        let generation = self.hide_generation.get().wrapping_add(1);
        self.hide_generation.set(generation);
        let timer_generation = self.hide_generation.clone();
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(SHOW_DURATION, move || {
            if timer_generation.get() != generation {
                return;
            }
            if let Some(popup) = weak.upgrade() {
                popup.begin_hide();
            }
        });
    }

    /// Starts a plain constant-speed slide off the right edge after the grace
    /// period. There is no spring or wind-up here, so the popup simply glides
    /// away evenly.
    fn begin_hide(self: &Rc<Self>) {
        if !matches!(self.stage.get(), Stage::Entering | Stage::Visible) {
            return;
        }
        self.exit_from.set(self.slide.borrow().pos);
        self.exit_started.set(Some(Instant::now()));
        self.stage.set(Stage::Leaving);
        self.start_ticker();
    }

    fn leaving_offset(&self, now: Instant) -> f64 {
        let elapsed = self
            .exit_started
            .get()
            .map(|start| now.saturating_duration_since(start).as_secs_f64())
            .unwrap_or(0.0);
        slide_out_offset(self.exit_from.get(), self.distance.get(), elapsed)
    }

    fn start_ticker(self: &Rc<Self>) {
        if self.ticker.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        // Driven by the widget's GDK frame clock instead of a fixed 16 ms
        // timeout, so positions are requested once per compositor frame and a
        // short slide does not skip or double-pace frames.
        self.area.add_tick_callback(move |_area, _clock| {
            let Some(popup) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if popup.step_animation() {
                glib::ControlFlow::Continue
            } else {
                popup.ticker.set(false);
                glib::ControlFlow::Break
            }
        });
    }

    /// Advances the slide one frame. Returns true while another frame is
    /// needed.
    fn step_animation(self: &Rc<Self>) -> bool {
        let stage = self.stage.get();
        let now = Instant::now();
        match stage {
            Stage::Entering => {
                let (moving, pos) = {
                    let mut slide = self.slide.borrow_mut();
                    let dt = slide
                        .last
                        .map(|last| now.saturating_duration_since(last).as_secs_f64())
                        .unwrap_or(0.0);
                    slide.last = Some(now);
                    let moving = slide.step(dt, SLIDE_IN_SPRING);
                    (moving, slide.pos)
                };
                self.apply_slide(pos);
                if !moving {
                    self.stage.set(Stage::Visible);
                    return false;
                }
                true
            }
            Stage::Leaving => {
                let offset = self.leaving_offset(now);
                self.slide.borrow_mut().pos = offset;
                let elapsed = self
                    .exit_started
                    .get()
                    .map(|start| now.saturating_duration_since(start))
                    .unwrap_or_default();
                if elapsed >= SLIDE_OUT_DURATION {
                    self.finish_hide();
                    return false;
                }
                self.apply_slide(offset);
                true
            }
            Stage::Hidden | Stage::Visible => false,
        }
    }

    fn finish_hide(&self) {
        self.shadow_window.hide();
        self.window.hide();
        self.stage.set(Stage::Hidden);
        self.exit_started.set(None);
        *self.slide.borrow_mut() = SlideSpring::default();
    }

    /// Redraws the pill and its shadow at `offset`, and moves the pill
    /// window's rounded X11 shape with it so picom's blur follows the pill.
    fn apply_slide(&self, offset: f64) {
        apply_pill_shape(&self.window, offset);
        self.area.queue_draw();
        self.shadow_area.queue_draw();
    }
}

fn build_popup(wm: Option<Rc<WindowManager>>) -> VolumePopup {
    let palette = Rc::new(RefCell::new(current_palette()));
    let volume = Rc::new(Cell::new(0));
    let slide = Rc::new(RefCell::new(SlideSpring::default()));
    let initial_w = PILL_WIDTH as i32 + 2 * SHADOW_PAD;
    let initial_h = PILL_HEIGHT as i32 + 2 * SHADOW_PAD;

    let window = gtk::Window::new(gtk::WindowType::Toplevel);
    window.set_decorated(false);
    window.set_resizable(false);
    window.set_skip_taskbar_hint(true);
    window.set_skip_pager_hint(true);
    window.set_accept_focus(false);
    window.set_focus_on_map(false);
    window.set_type_hint(gdk::WindowTypeHint::Utility);
    // Eww gives the popup `:stacking "fg"`; keep it above ordinary windows
    // and the control center without ever taking focus.
    window.set_keep_above(true);
    window.set_app_paintable(true);
    window.stick();
    if let Some(screen) = gtk::prelude::WidgetExt::screen(&window) {
        if let Some(visual) = screen.rgba_visual() {
            window.set_visual(Some(&visual));
        }
    }
    window.set_title(POPUP_TITLE);
    window.set_default_size(initial_w, initial_h);

    let area = gtk::DrawingArea::new();
    area.set_size_request(initial_w, initial_h);
    window.add(&area);

    let font = gtk_font_name(&window);
    {
        let volume = volume.clone();
        let palette = palette.clone();
        let font = font.clone();
        let slide = slide.clone();
        area.connect_draw(move |_area, cr| {
            let offset = slide.borrow().pos;
            cr.save().ok();
            cr.translate(f64::from(SHADOW_PAD) + offset, f64::from(SHADOW_PAD));
            draw_pill(cr, volume.get(), &palette.borrow(), &font);
            cr.restore().ok();
            glib::Propagation::Proceed
        });
    }
    {
        let area = area.clone();
        let slide = slide.clone();
        let wm = wm.clone();
        window.connect_map_event(move |window, _event| {
            apply_pill_shape(window, slide.borrow().pos);
            make_click_through(window, Some(&area));
            if let Some(wm) = wm.as_ref() {
                wm.clear_frame_input_soon(POPUP_TITLE);
            }
            glib::Propagation::Proceed
        });
    }

    // The drop shadow sits in its own transparent window, as it does for the
    // bar and dock, so picom does not blur or square-shadow the rounded pill.
    // Its title shares the bar shadow's picom exclusion rule.
    let shadow_window = gtk::Window::new(gtk::WindowType::Toplevel);
    shadow_window.set_decorated(false);
    shadow_window.set_resizable(false);
    shadow_window.set_skip_taskbar_hint(true);
    shadow_window.set_skip_pager_hint(true);
    shadow_window.set_accept_focus(false);
    shadow_window.set_focus_on_map(false);
    shadow_window.set_type_hint(gdk::WindowTypeHint::Utility);
    shadow_window.set_keep_above(true);
    shadow_window.set_app_paintable(true);
    shadow_window.stick();
    if let Some(screen) = gtk::prelude::WidgetExt::screen(&shadow_window) {
        if let Some(visual) = screen.rgba_visual() {
            shadow_window.set_visual(Some(&visual));
        }
    }
    shadow_window.set_title(SHADOW_TITLE);
    shadow_window.set_default_size(initial_w, initial_h);

    let shadow_area = gtk::DrawingArea::new();
    shadow_area.set_size_request(initial_w, initial_h);
    {
        let slide = slide.clone();
        shadow_area.connect_draw(move |_area, cr| {
            crate::render::clear_bar_shadow(cr);
            let offset = slide.borrow().pos;
            crate::render::draw_bar_shadow_at(
                cr,
                f64::from(SHADOW_PAD) + offset,
                f64::from(SHADOW_PAD),
                PILL_WIDTH,
                PILL_HEIGHT,
                PILL_RADIUS,
                1.0,
            );
            glib::Propagation::Proceed
        });
    }
    shadow_window.add(&shadow_area);
    {
        let shadow_area = shadow_area.clone();
        let wm = wm.clone();
        shadow_window.connect_map_event(move |window, _event| {
            make_click_through(window, Some(&shadow_area));
            // The bar and popup shadows share the picom-excluded title "Warm
            // Moon shadow". The generic helper stops once any window with
            // that title is found (the bar's shadow is always there), so
            // retry explicitly until the popup shadow's own frame has also
            // been reparented and cleared.
            if let Some(wm) = wm.as_ref() {
                wm.clear_frame_input(SHADOW_TITLE);
            }
            if let Some(wm) = wm.clone() {
                let mut tries = 0_u32;
                glib::timeout_add_local(Duration::from_millis(50), move || {
                    tries += 1;
                    wm.clear_frame_input(SHADOW_TITLE);
                    if tries >= 30 {
                        glib::ControlFlow::Break
                    } else {
                        glib::ControlFlow::Continue
                    }
                });
            }
            glib::Propagation::Proceed
        });
    }

    VolumePopup {
        window,
        shadow_window,
        area,
        shadow_area,
        volume,
        palette,
        font,
        stage: Cell::new(Stage::Hidden),
        slide,
        distance: Cell::new(0.0),
        exit_from: Cell::new(0.0),
        exit_started: Cell::new(None),
        ticker: Cell::new(false),
        hide_generation: Rc::new(Cell::new(0)),
    }
}

/// Reads the default sink through `pactl subscribe` and reports only actual
/// changes in its volume percentage. The subscription is read directly in
/// Rust, with an in-memory previous reading; there are no shell pipes, cache
/// files or eww commands involved.
fn spawn_volume_watcher(sender: mpsc::Sender<i32>) {
    thread::spawn(move || loop {
        let child = Command::new("pactl")
            .arg("subscribe")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let Ok(mut child) = child else {
            thread::sleep(WATCH_RETRY);
            continue;
        };

        let mut previous = read_default_volume();
        if let Some(stdout) = child.stdout.take() {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                let Ok(line) = line else {
                    break;
                };
                if !is_volume_event(&line) {
                    continue;
                }
                let Some(volume) = read_default_volume() else {
                    continue;
                };
                match previous {
                    Some(last) if last == volume => {}
                    Some(_) => {
                        previous = Some(volume);
                        if sender.send(volume).is_err() {
                            let _ = child.kill();
                            let _ = child.wait();
                            return;
                        }
                    }
                    None => previous = Some(volume),
                }
            }
        }

        let _ = child.kill();
        let _ = child.wait();
        thread::sleep(WATCH_RETRY);
    });
}

fn read_default_volume() -> Option<i32> {
    let output = Command::new("pactl")
        .args(["get-sink-volume", "@DEFAULT_SINK@"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    parse_volume_percent(&text)
}

/// Parses the first `NN%` in pactl's output, clamping at 100% to match the
/// popup's range.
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

/// True for sink/server events that can change the default sink's volume.
/// Sink-input events belong to individual applications, not the master sink.
fn is_volume_event(line: &str) -> bool {
    let Some((_, target)) = line.trim().rsplit_once(" on ") else {
        return false;
    };
    matches!(
        target.split_whitespace().next(),
        Some("sink") | Some("server")
    )
}

/// Position of the popup's top-left corner for a monitor rectangle. Eww's
/// percentage geometry places the left edge at 98% of the monitor width and
/// the top at 43% of its height.
fn popup_position(monitor: (i32, i32, i32, i32)) -> (i32, i32) {
    let (mx, my, mw, mh) = monitor;
    (
        (f64::from(mx) + f64::from(mw) * POPUP_X_FRACTION).round() as i32,
        (f64::from(my) + f64::from(mh) * POPUP_Y_FRACTION).round() as i32,
    )
}

/// Distance the popup travels during its slide, from the resting position to
/// fully beyond the monitor's right edge. The whole shadow window is included
/// so neither the pill nor its shadow peeks in from the edge at either end of
/// the slide.
fn slide_distance(monitor: (i32, i32, i32, i32), popup_x: i32) -> f64 {
    let (mx, _my, mw, _mh) = monitor;
    let screen_right = f64::from(mx + mw);
    let shadow_left = f64::from(popup_x - SHADOW_PAD);
    (screen_right - shadow_left + SLIDE_MARGIN).max(PILL_WIDTH)
}

/// Fixed internal canvas shared by the pill and shadow windows. It starts at
/// the pill's left shadow edge and ends exactly at the monitor's right edge,
/// so the window never extends off-screen and the WM leaves it in place. The
/// pill slides across this canvas and is clipped at the right edge just as it
/// would be by the screen.
fn canvas_size(monitor: (i32, i32, i32, i32), popup_x: i32) -> (i32, i32) {
    let (mx, _my, mw, _mh) = monitor;
    let width = ((mx + mw) - (popup_x - SHADOW_PAD)).max(1);
    let height = (PILL_HEIGHT + 2.0 * f64::from(SHADOW_PAD)).ceil() as i32;
    (width, height)
}

/// Offset for the plain slide-out: a linear, constant-speed glide from
/// `from` to `distance` over [`SLIDE_OUT_DURATION`].
fn slide_out_offset(from: f64, distance: f64, elapsed_seconds: f64) -> f64 {
    let progress = (elapsed_seconds / SLIDE_OUT_DURATION.as_secs_f64()).clamp(0.0, 1.0);
    from + (distance - from) * progress
}

/// Height of the bottom-up foam highlight for `volume`.
fn highlight_height(volume: i32) -> f64 {
    PILL_HEIGHT * f64::from(volume.clamp(0, 100)) / VOLUME_MAX
}

fn draw_pill(cr: &cairo::Context, volume: i32, palette: &Palette, font: &str) {
    cr.set_operator(cairo::Operator::Source);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
    cr.paint().ok();
    cr.set_operator(cairo::Operator::Over);

    crate::render::rounded_rect(
        cr,
        0.0,
        0.0,
        PILL_WIDTH,
        PILL_HEIGHT,
        PILL_RADIUS,
        PILL_RADIUS,
        PILL_RADIUS,
        PILL_RADIUS,
    );
    cr.set_source_rgba(
        TROUGH_COLOR.r,
        TROUGH_COLOR.g,
        TROUGH_COLOR.b,
        TROUGH_COLOR.a,
    );
    cr.fill().ok();

    let height = highlight_height(volume);
    if height > 0.0 {
        let radius = PILL_RADIUS.min(PILL_WIDTH / 2.0).min(height / 2.0);
        crate::render::rounded_rect(
            cr,
            0.0,
            PILL_HEIGHT - height,
            PILL_WIDTH,
            height,
            radius,
            radius,
            radius,
            radius,
        );
        let foam = palette.info;
        cr.set_source_rgba(foam.r, foam.g, foam.b, foam.a);
        cr.fill().ok();
    }

    let layout = pangocairo::functions::create_layout(cr);
    let mut description = pango::FontDescription::from_string(font);
    description.set_absolute_size(GLYPH_SIZE * f64::from(pango::SCALE));
    layout.set_font_description(Some(&description));
    layout.set_text(SPEAKER_GLYPH);
    cr.move_to(GLYPH_X, GLYPH_Y);
    cr.set_source_rgba(GLYPH_COLOR.r, GLYPH_COLOR.g, GLYPH_COLOR.b, GLYPH_COLOR.a);
    pangocairo::functions::show_layout(cr, &layout);
}

fn current_palette() -> Palette {
    crate::prefs::enabled_docks()
        .first()
        .and_then(|name| crate::prefs::DockPreferences::new(name))
        .map(|prefs| crate::window::effective_theme(&prefs).palette)
        .unwrap_or_default()
}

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

/// Clips the pill window to the pill's rounded outline at `offset` so its
/// transparent canvas does not show up in the compositor and picom's blur
/// follows the moving pill.
fn apply_pill_shape(window: &gtk::Window, offset: f64) {
    let Some(gdk_window) = window.window() else {
        return;
    };
    let region = crate::shape::rounded_rect_region(
        f64::from(SHADOW_PAD) + offset,
        f64::from(SHADOW_PAD),
        PILL_WIDTH,
        PILL_HEIGHT,
        PILL_RADIUS,
    );
    gdk_window.shape_combine_region(Some(&region), 0, 0);
}

/// Makes the whole popup and its DrawingArea child ignore pointer input, so
/// clicks go to whatever application is underneath.
fn make_click_through(window: &gtk::Window, area: Option<&gtk::DrawingArea>) {
    for gdk_window in [window.window(), area.and_then(|area| area.window())]
        .into_iter()
        .flatten()
    {
        let empty = cairo::Region::create();
        gdk_window.input_shape_combine_region(&empty, 0, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_first_volume_percentage_from_pactl() {
        let text = "Volume: front-left: 32768 /  50% / -18.06 dB,   \
                    front-right: 32768 /  50% / -18.06 dB\n        balance 0.00\n";
        assert_eq!(parse_volume_percent(text), Some(50));
        assert_eq!(
            parse_volume_percent("Volume: mono: 65536 / 100% / 0.00 dB"),
            Some(100)
        );
        assert_eq!(
            parse_volume_percent("Volume: front-left: 0 /   0% / -inf dB"),
            Some(0)
        );
    }

    #[test]
    fn clamps_loud_percentages_and_rejects_missing_values() {
        assert_eq!(
            parse_volume_percent("Volume: mono: 98304 / 150% / 0.00 dB"),
            Some(100)
        );
        assert_eq!(parse_volume_percent("no percentage here"), None);
    }

    #[test]
    fn filters_pactl_events_to_sink_and_server_objects() {
        assert!(is_volume_event("Event 'change' on sink #62"));
        assert!(is_volume_event("Event 'new' on sink #63"));
        assert!(is_volume_event("Event 'remove' on sink #62"));
        assert!(is_volume_event("Event 'change' on server #4294967295"));
        assert!(!is_volume_event("Event 'change' on sink-input #198"));
        assert!(!is_volume_event("Event 'change' on source-output #7"));
        assert!(!is_volume_event("Event 'change' on card #1"));
    }

    #[test]
    fn positions_popup_like_eww_percentage_geometry() {
        assert_eq!(popup_position((0, 0, 1920, 1080)), (1882, 464));
        assert_eq!(popup_position((1920, 0, 1920, 1080)), (3802, 464));
        assert_eq!(popup_position((0, 1080, 2560, 1440)), (2509, 1699));
    }

    #[test]
    fn highlight_fills_from_bottom_between_eww_scale_bounds() {
        assert_eq!(highlight_height(0), 0.0);
        assert_eq!(highlight_height(-10), 0.0);
        assert!((highlight_height(50) - 66.3366).abs() < 0.001);
        assert!((highlight_height(100) - 132.6733).abs() < 0.001);
        assert_eq!(highlight_height(150), highlight_height(100));
    }

    #[test]
    fn slide_starts_and_ends_beyond_the_monitor_edge() {
        for monitor in [
            (0, 0, 1920, 1080),
            (1920, 0, 2560, 1440),
            (0, 1080, 3840, 2160),
        ] {
            let (x, _) = popup_position(monitor);
            let distance = slide_distance(monitor, x);
            let (mx, _, mw, _) = monitor;
            let hidden_shadow_left = f64::from(x - SHADOW_PAD) + distance;
            assert!(
                hidden_shadow_left >= f64::from(mx + mw) + SLIDE_MARGIN - 0.001,
                "monitor {monitor:?} left part of the shadow on screen"
            );
        }
    }

    #[test]
    fn fixed_canvas_stays_on_the_monitor_and_keeps_the_eww_position() {
        for monitor in [
            (0, 0, 1920, 1080),
            (1920, 0, 2560, 1440),
            (0, 1080, 3840, 2160),
        ] {
            let (x, y) = popup_position(monitor);
            let (width, height) = canvas_size(monitor, x);
            let (mx, my, mw, mh) = monitor;
            // The canvas ends exactly at the screen edge, so the WM has no
            // off-screen overhang to clamp and shift the pill inward.
            assert_eq!(x - SHADOW_PAD + width, mx + mw);
            let origin_y = y - SHADOW_PAD;
            assert!(origin_y >= my);
            assert!(origin_y + height <= my + mh);
            // At rest the pill sits at the original eww x, not shifted left.
            assert!(x + PILL_WIDTH as i32 <= mx + mw);
        }
    }

    #[test]
    fn entry_spring_overshoots_and_settles_at_rest() {
        let mut spring = SlideSpring::new(64.0, 0.0, 0.0);
        let dt = 1.0 / 60.0;
        let mut overshoot = 0.0_f64;
        let mut settled = false;
        for _ in 0..120 {
            let moving = spring.step(dt, SLIDE_IN_SPRING);
            overshoot = overshoot.min(spring.pos);
            if !moving {
                settled = true;
                break;
            }
        }
        assert!(
            overshoot < -2.0,
            "expected a visible bounce, got {overshoot}"
        );
        assert!(settled, "entry spring did not settle within two seconds");
        assert_eq!(spring.pos, 0.0);
        assert_eq!(spring.vel, 0.0);
    }

    #[test]
    fn slide_out_is_a_smooth_even_glide() {
        let distance = 64.0;
        let duration = SLIDE_OUT_DURATION.as_secs_f64();
        let frame = 1.0 / 60.0;
        let frames = (duration / frame).ceil() as usize;
        let mut previous = 0.0;
        let mut smallest_step = f64::INFINITY;
        let mut largest_step = 0.0_f64;
        for i in 1..=frames {
            let elapsed = (i as f64 * frame).min(duration);
            let offset = slide_out_offset(0.0, distance, elapsed);
            let step = offset - previous;
            assert!(step >= 0.0, "slide-out went backwards at frame {i}");
            if elapsed < duration {
                smallest_step = smallest_step.min(step);
            }
            largest_step = largest_step.max(step);
            previous = offset;
        }
        assert_eq!(
            slide_out_offset(0.0, distance, 0.0),
            0.0,
            "slide-out should start at rest"
        );
        assert_eq!(previous, distance, "slide-out should finish off-screen");
        assert!(
            smallest_step > 1.0,
            "slide-out moved too slowly on some frame: {smallest_step}"
        );
        assert!(
            largest_step <= 6.0,
            "slide-out jumped {largest_step}px in one frame"
        );
    }
}
