//! Spring-driven liquid reveal animation shared by the calendar and control
//! center popups.
//!
//! Adapted from the reference egui prototype: a small bar-shaped capsule opens
//! into the full panel using independent width and height springs. The width
//! leads, the height follows and thins the body while moving, and a second
//! spring pair lets the bottom edge sag and the sides pinch/swell like liquid
//! before settling into the real panel surface.
//!
//! The mesh is painted by the card's draw handler and mirrored by the X11
//! window shape, so the compositor's blur follows the same moving outline.

use std::cell::RefCell;
use std::time::Instant;

use gtk::cairo;
use gtk::gdk;
use gtk::prelude::*;

use crate::theme::Rgba;

// Spring tuning (stiffness, damping): stiffer is faster, less damping is
// bouncier. Width leads; height follows like liquid.
const WIDTH_SPRING: (f64, f64) = (260.0, 27.0);
const HEIGHT_SPRING: (f64, f64) = (150.0, 19.0);
const WOBBLE_SPRING: (f64, f64) = (240.0, 16.0);
const SIDE_SPRING: (f64, f64) = (170.0, 22.0);

/// Depth of the bottom bulge per unit of vertical velocity.
const SAG: f64 = 1.5;
/// How far the sides pinch in and swell out per unit of vertical velocity.
const WAIST: f64 = 1.5;
/// How much the body thins horizontally while moving fast.
const STRETCH: f64 = 2.0;

/// Mesh resolution: cosine spacing concentrates vertices near the corners.
const MESH_COLS: usize = 64;
const MESH_ROWS: usize = 48;

/// Fraction of the final panel width the closed bar-like capsule starts at.
const CLOSED_WIDTH_RATIO: f64 = 0.76;

#[derive(Clone, Copy, Debug)]
pub struct RevealStyle {
    /// The settled card surface: its colour and effective alpha are used as
    /// the last animation frame so handing over to the real card is invisible.
    pub fill: Rgba,
    pub accent: Rgba,
    pub border: Option<Rgba>,
    pub border_width: f64,
    /// Height of the closed capsule, normally the bar's current height.
    pub closed_height: f64,
    /// Width of the closed capsule, normally the bar's date pill. Zero keeps
    /// the default fraction of the final panel width.
    pub closed_width: f64,
    /// Corner radius of the closed capsule. `None` uses a full pill cap
    /// (`closed_height / 2`), as in the standalone prototype; the embedded
    /// calendar passes the bar's configured radius so the pill's corners do
    /// not bulge rounder than the bar while it closes.
    pub closed_radius: Option<f64>,
    /// Opacity of the liquid surface at the closed capsule. Embedded reveals
    /// keep this at 1 so their closed pill hands over to the bar; standalone
    /// panels use 0 so the collapsing surface fades away smoothly instead of
    /// lingering as a thin bar before the window hides.
    pub closed_alpha: f64,
}

#[derive(Clone, Copy, Debug)]
pub struct RevealGeometry {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub radius: f64,
    /// Horizontal centre of the clicked bar glyph in the GdkWindow's
    /// coordinates.
    pub anchor_x: f64,
}

#[derive(Clone, Copy, Debug, Default)]
struct Spring {
    pos: f64,
    vel: f64,
}

impl Spring {
    /// Advances the spring from its current state toward `target`; returns
    /// true while it is still moving. Fixed 1/240 s substeps keep a slow frame
    /// stable.
    fn step(&mut self, target: f64, dt: f64, (k, c): (f64, f64)) -> bool {
        let mut left = dt.min(0.05);
        while left > 0.0 {
            let h = left.min(1.0 / 240.0);
            self.vel += (k * (target - self.pos) - c * self.vel) * h;
            self.pos += self.vel * h;
            left -= h;
        }
        let moving = (target - self.pos).abs() > 0.001 || self.vel.abs() > 0.01;
        if !moving {
            self.pos = target;
            self.vel = 0.0;
        }
        moving
    }
}

#[derive(Clone, Copy, Debug)]
struct SimFrame {
    width: f64,
    height: f64,
    height_vel: f64,
    sag: f64,
    waist: f64,
    done: bool,
}

struct Sim {
    last: Option<Instant>,
    /// 1.0 while expanding, 0.0 while collapsing. The same springs run in
    /// both directions, as in the reference prototype.
    target: f64,
    width: Spring,
    height: Spring,
    sag: Spring,
    waist: Spring,
    done: bool,
}

impl Sim {
    fn closed(target: f64) -> Self {
        Self {
            last: None,
            target,
            width: Spring::default(),
            height: Spring::default(),
            sag: Spring::default(),
            waist: Spring::default(),
            done: false,
        }
    }

    fn advance(&mut self, now: Instant) -> SimFrame {
        if !self.done {
            let dt = match self.last {
                Some(last) => now.saturating_duration_since(last).as_secs_f64().min(0.05),
                None => 0.0,
            };
            self.last = Some(now);
            if dt > 0.0 {
                let target = self.target;
                let width_moving = self.width.step(target, dt, WIDTH_SPRING);
                let height_moving = self.height.step(target, dt, HEIGHT_SPRING);
                // The bottom edge chases the height's speed, so it lags and
                // then wobbles; the sides lag more loosely.
                let sag_moving = self
                    .sag
                    .step(self.height.vel * SAG, dt, WOBBLE_SPRING);
                let waist_moving = self
                    .waist
                    .step(self.height.vel * WAIST, dt, SIDE_SPRING);
                if !(width_moving || height_moving || sag_moving || waist_moving) {
                    self.done = true;
                    self.width.pos = target;
                    self.height.pos = target;
                    self.width.vel = 0.0;
                    self.height.vel = 0.0;
                    self.sag.pos = 0.0;
                    self.waist.pos = 0.0;
                }
            }
        }
        SimFrame {
            width: self.width.pos,
            height: self.height.pos,
            height_vel: self.height.vel,
            sag: self.sag.pos,
            waist: self.waist.pos,
            done: self.done,
        }
    }
}

/// The current deformed panel rectangle in the window's coordinates.
#[derive(Clone, Copy, Debug)]
struct MeshFrame {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    radius: f64,
    sag: f64,
    waist: f64,
}

impl MeshFrame {
    fn half_width(&self) -> f64 {
        self.width * 0.5
    }

    /// Reference liquid mesh deformation: cosine spacing puts vertices in the
    /// corners, `radius` rounds all four corners, `sag` bends the bottom edge
    /// down in the middle, and `waist` scales the body below the top 30%.
    fn point(&self, i: usize, j: usize) -> (f64, f64) {
        use std::f64::consts::PI;

        let ease = |i: usize, n: usize| (1.0 - (PI * i as f64 / n as f64).cos()) / 2.0;
        let width = self.width.max(1.0);
        let height = self.height.max(1.0);
        let radius = self
            .radius
            .max(0.0)
            .min(height / 2.0)
            .min(width / 2.0);
        let right = self.x + width;
        let bottom = self.y + height;
        let half = width * 0.5;
        let center_x = self.x + half;

        let t = ease(i, MESH_COLS);
        let x = self.x + width * t;
        let edge = (x - self.x).min(right - x);
        let d = (radius - edge).max(0.0);
        let inset = radius - (radius * radius - d * d).max(0.0).sqrt();
        let u = 2.0 * t - 1.0;
        let top = self.y + inset;
        let bottom = bottom - inset + self.sag * (1.0 - u * u).powi(2);
        let y = top + (bottom - top) * ease(j, MESH_ROWS);

        // Squeeze the body below the header together, corners included, so
        // the sides and bottom corners move as one liquid surface.
        let v = ((y - self.y) / height / 0.3).clamp(0.0, 1.0);
        let squeeze = 1.0 - self.waist * (v * v * (3.0 - 2.0 * v)) / half;
        (center_x + (x - center_x) * squeeze, y)
    }

    fn boundary(&self) -> Vec<(f64, f64)> {
        let mut outline = Vec::with_capacity(2 * (MESH_COLS + MESH_ROWS));
        for i in 0..MESH_COLS {
            outline.push(self.point(i, 0));
        }
        for j in 0..MESH_ROWS {
            outline.push(self.point(MESH_COLS, j));
        }
        for i in (1..=MESH_COLS).rev() {
            outline.push(self.point(i, MESH_ROWS));
        }
        for j in (1..=MESH_ROWS).rev() {
            outline.push(self.point(0, j));
        }
        outline
    }
}

pub struct FluidReveal {
    anchor_root_x: f64,
    style: RevealStyle,
    sim: RefCell<Sim>,
}

impl FluidReveal {
    pub fn new(anchor_root_x: f64, style: RevealStyle) -> Self {
        Self {
            anchor_root_x,
            style,
            sim: RefCell::new(Sim::closed(1.0)),
        }
    }

    pub fn anchor_root_x(&self) -> f64 {
        self.anchor_root_x
    }

    /// Starts the reveal clock now. Call just before a popup is mapped so
    /// slower setup before showing does not eat the animation.
    pub fn restart(&mut self) {
        let mut sim = Sim::closed(1.0);
        sim.last = Some(Instant::now());
        *self.sim.borrow_mut() = sim;
    }

    /// Changes the spring target without resetting position or velocity, so
    /// closing reverses from wherever the expansion currently is, exactly as
    /// the reference toggles `open` and keeps stepping the same springs.
    pub fn set_open(&self, open: bool) {
        let target = if open { 1.0 } else { 0.0 };
        let mut sim = self.sim.borrow_mut();
        if (sim.target - target).abs() < f64::EPSILON {
            return;
        }
        sim.target = target;
        sim.done = false;
        sim.last = Some(Instant::now());
    }

    /// Whether the springs are currently aimed at the open panel.
    pub fn opens(&self) -> bool {
        self.sim.borrow().target > 0.5
    }

    /// Height progress in 0..=1 used to fade the card's content in and out.
    /// It reaches 1 only when an opening spring system has settled, and 0
    /// when a closing one has returned to the closed pill.
    pub fn progress(&self, now: Instant) -> f64 {
        let frame = self.sim.borrow_mut().advance(now);
        if frame.done {
            if self.sim.borrow().target > 0.5 {
                1.0
            } else {
                0.0
            }
        } else {
            frame.height.clamp(0.0, 0.999)
        }
    }

    pub fn is_done(&self, now: Instant) -> bool {
        self.sim.borrow_mut().advance(now).done
    }

    /// Clips `gdk_window` to the liquid mesh for the current frame, or to the
    /// settled rounded panel once all springs have come to rest.
    pub fn apply_shape(&self, gdk_window: &gdk::Window, geometry: RevealGeometry, now: Instant) {
        let sim = self.sim.borrow_mut().advance(now);
        if sim.done {
            crate::shape::apply_rounded_window(
                gdk_window,
                geometry.x,
                geometry.y,
                geometry.width,
                geometry.height,
                geometry.radius,
            );
            return;
        }
        let mesh = self.mesh_frame(geometry, sim);
        let region = mesh_region(&mesh);
        gdk_window.shape_combine_region(Some(&region), 0, 0);
        gdk_window.input_shape_combine_region(&region, 0, 0);
    }

    /// Shadow strength for the current frame, so the panel only casts its
    /// shadow once it has expanded.
    pub fn shadow_factor(&self, now: Instant) -> f64 {
        smoothstep(0.30, 0.92, self.progress(now))
    }

    /// Paints the liquid surface while the panel is still opening. The sheet
    /// stays opaque-ish while it is a bar-shaped liquid body and settles to
    /// exactly the card's surface colour and alpha, so hiding it hands over to
    /// the real card without a transparency jump.
    ///
    /// Only the mesh itself is painted; the surrounding surface is left
    /// untouched so a bar can paint the expanding date pill over the rest of
    /// its window.
    pub fn paint_overlay(&self, cr: &cairo::Context, geometry: RevealGeometry, now: Instant) {
        let sim = self.sim.borrow_mut().advance(now);
        if sim.done {
            return;
        }
        let mesh = self.mesh_frame(geometry, sim);
        let t = sim.height.clamp(0.0, 1.0);

        let fill = self.style.fill;
        let accent = self.style.accent;

        // Keep the same subtle 20% liquid glow Warm Moon settled on: most of
        // the body is the panel surface, with a slight accent tint while it is
        // moving, fading into the exact card fill by the final frame.
        let settle = smoothstep(0.72, 0.98, t);
        let glow = 0.20;
        let visibility = self.surface_visibility(t);
        let sheet_alpha = lerp(lerp(fill.a, 1.0, glow), fill.a, settle) * visibility;
        let light = mix(fill, mix(fill, accent, 0.45), glow);
        let middle = mix(fill, mix(fill, accent, 0.28), glow);
        let outer_tint = Rgba {
            r: (fill.r + (accent.r - fill.r) * 0.10) * 0.86,
            g: (fill.g + (accent.g - fill.g) * 0.10) * 0.86,
            b: (fill.b + (accent.b - fill.b) * 0.10) * 0.86,
            a: 1.0,
        };
        let outer = mix(fill, outer_tint, glow);
        let light = mix(light, fill, settle);
        let middle = mix(middle, fill, settle);
        let outer = mix(outer, fill, settle);

        let outline = mesh.boundary();
        cr.save().ok();
        cr.new_path();
        if let Some(&(x0, y0)) = outline.first() {
            cr.move_to(x0, y0);
            for &(x, y) in &outline[1..] {
                cr.line_to(x, y);
            }
            cr.close_path();
        }
        cr.clip();

        let center_x = mesh.x + mesh.width * 0.5;
        let radius = mesh.width.max(mesh.height).max(1.0);
        let gradient = cairo::RadialGradient::new(
            center_x,
            mesh.y,
            0.0,
            center_x,
            mesh.y,
            radius,
        );
        gradient.add_color_stop_rgba(0.0, light.r, light.g, light.b, sheet_alpha);
        gradient.add_color_stop_rgba(0.55, middle.r, middle.g, middle.b, sheet_alpha);
        gradient.add_color_stop_rgba(1.0, outer.r, outer.g, outer.b, sheet_alpha);
        cr.set_source(&gradient).ok();
        cr.paint().ok();

        // The real card's border fades in with the settled surface so the
        // handover does not add a one-pixel outline at the very end.
        if let Some(border) = self.style.border {
            let border_alpha = settle * border.a * visibility;
            if border_alpha > 0.001 && self.style.border_width > 0.0 {
                stroke_border(
                    cr,
                    geometry,
                    border,
                    border_alpha,
                    self.style.border_width,
                );
            }
        }
        cr.restore().ok();
    }

    /// Paints the liquid surface over a card after clearing it. Kept for the
    /// popup windows that own their whole surface.
    pub fn draw_overlay(&self, cr: &cairo::Context, geometry: RevealGeometry, now: Instant) {
        // Repaint from scratch so fading frames and rounded corners never
        // leave the previous frame behind.
        cr.save().ok();
        cr.set_operator(cairo::Operator::Source);
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
        cr.paint().ok();
        cr.restore().ok();
        self.paint_overlay(cr, geometry, now);
    }

    /// The current mesh as an X11 region, or `None` once the reveal has
    /// settled into the final rounded panel.
    pub fn frame_region(
        &self,
        geometry: RevealGeometry,
        now: Instant,
    ) -> Option<cairo::Region> {
        let sim = self.sim.borrow_mut().advance(now);
        if sim.done {
            return None;
        }
        Some(mesh_region(&self.mesh_frame(geometry, sim)))
    }

    /// Horizontal bounds `(x, width)` of the live liquid mesh, or `None` once
    /// the reveal has settled. Used by the embedded music bar to keep its
    /// controls centred in the expanding surface as it grows and shrinks.
    pub fn frame_bounds(&self, geometry: RevealGeometry, now: Instant) -> Option<(f64, f64)> {
        let sim = self.sim.borrow_mut().advance(now);
        if sim.done {
            return None;
        }
        let mesh = self.mesh_frame(geometry, sim);
        Some((mesh.x, mesh.width))
    }

    /// Appends the live liquid mesh as a closed subpath to the current Cairo
    /// path so another surface (a single long bar) can be filled around it
    /// with the even-odd rule. Returns `false` once the reveal has settled and
    /// no mesh was added.
    pub fn add_path(&self, cr: &cairo::Context, geometry: RevealGeometry, now: Instant) -> bool {
        let sim = self.sim.borrow_mut().advance(now);
        if sim.done {
            return false;
        }
        let mesh = self.mesh_frame(geometry, sim);
        let outline = mesh.boundary();
        let Some(&(first_x, first_y)) = outline.first() else {
            return false;
        };
        cr.new_sub_path();
        cr.move_to(first_x, first_y);
        for &(x, y) in &outline[1..] {
            cr.line_to(x, y);
        }
        cr.close_path();
        true
    }

    /// Opacity multiplier for the liquid sheet. Embedded reveals stay at 1,
    /// while a standalone panel fades smoothly to its closed opacity as the
    /// height collapses back into the little pill under the glyph.
    fn surface_visibility(&self, t: f64) -> f64 {
        lerp(
            self.style.closed_alpha.clamp(0.0, 1.0),
            1.0,
            smoothstep(0.0, 0.35, t),
        )
    }

    fn mesh_frame(&self, geometry: RevealGeometry, sim: SimFrame) -> MeshFrame {
        let final_w = geometry.width.max(1.0);
        let final_h = geometry.height.max(1.0);
        let closed_h = self
            .style
            .closed_height
            .clamp(12.0, final_h.max(12.0))
            .min(final_h);
        let closed_w = if self.style.closed_width > 0.0 {
            self.style.closed_width.clamp(1.0, final_w)
        } else {
            (final_w * CLOSED_WIDTH_RATIO)
                .max(closed_h * 2.0)
                .min(final_w)
        };

        // The spring positions are deliberately not clamped to 1 while
        // moving: the reference lets both springs overshoot slightly and
        // settle back, which is where the liquid bounce comes from. Width is
        // not even lower-clamped by the reference, so a slight undershoot on
        // close is allowed too.
        let w_pos = sim.width;
        let h_pos = sim.height.max(0.0);
        let stretch = (sim.height_vel.abs() * STRETCH).min(22.0);
        let width_raw = closed_w + (final_w - closed_w) * w_pos - stretch;
        let size_w = width_raw.clamp(1.0, final_w * 1.2);
        let target_h = closed_h + (final_h - closed_h) * h_pos;

        // Sag follows the growth and is bounded to the room the panel has
        // revealed, matching `size.y - CLOSED.y` clamped to 40 px.
        let growth = (target_h - closed_h).max(0.0);
        let sag = sim.sag.clamp(-growth.min(40.0), 40.0);
        // Keep the spring overshoot (it is only ~2% of the panel height) but
        // never allow a bogus value to escape the reserved window canvas.
        let max_h = final_h + (final_h * 0.12).max(16.0) + sag.max(0.0);
        let rect_h = target_h.max(1.0).min(max_h);

        let start_center = if final_w > closed_w {
            geometry
                .anchor_x
                .clamp(geometry.x + closed_w * 0.5, geometry.x + final_w - closed_w * 0.5)
        } else {
            geometry.x + final_w * 0.5
        };
        let final_center = geometry.x + final_w * 0.5;
        let center_x = lerp(start_center, final_center, w_pos);
        let x = geometry.x + (final_w - size_w) * 0.5
            + (center_x - final_center);

        // Reference waist: clamp the spring to +-12/18 px and fade it out
        // over the first 120 px of growth. Negative values swell the lower
        // sides outward, positive values pinch them in.
        let waist_scale = ((target_h - closed_h) / 120.0).clamp(0.0, 1.0);
        let waist = sim.waist.clamp(-12.0, 18.0) * waist_scale;

        // Corner radius blends linearly from the closed capsule's radius
        // into the panel's. The standalone prototype closes to a full pill
        // cap; the bar's embedded calendar passes the bar's own radius so the
        // corners stay the configured shape through the whole collapse and
        // hand over to the real bar pill without a rounded flash.
        let closed_radius = self.style.closed_radius.unwrap_or(closed_h * 0.5);
        let open_radius = geometry
            .radius
            .clamp(0.0, size_w * 0.5)
            .clamp(0.0, rect_h * 0.5);
        let radius = lerp(closed_radius, open_radius, h_pos.clamp(0.0, 1.0));

        MeshFrame {
            x,
            y: geometry.y,
            width: size_w,
            height: rect_h,
            radius,
            sag,
            waist,
        }
    }
}

/// Rasterises the mesh boundary polygon into an X11 region with one span per
/// row, using an even-odd scanline fill.
fn mesh_region(mesh: &MeshFrame) -> cairo::Region {
    use gtk::cairo::{RectangleInt, Region};

    let outline = mesh.boundary();
    let region = Region::create();
    if outline.len() < 3 {
        return region;
    }
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for &(_, y) in &outline {
        min_y = min_y.min(y);
        max_y = max_y.max(y);
    }
    let row_start = min_y.floor() as i32;
    let row_end = max_y.ceil() as i32;
    let mut xs: Vec<f64> = Vec::new();
    for row in row_start..row_end {
        let y = f64::from(row) + 0.5;
        xs.clear();
        for i in 0..outline.len() {
            let (x0, y0) = outline[i];
            let (x1, y1) = outline[(i + 1) % outline.len()];
            if (y0 <= y && y1 > y) || (y1 <= y && y0 > y) {
                xs.push(x0 + (y - y0) * (x1 - x0) / (y1 - y0));
            }
        }
        xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        for pair in xs.chunks_exact(2) {
            let x0 = pair[0].floor() as i32;
            let x1 = pair[1].ceil() as i32;
            if x1 > x0 {
                let _ = region.union_rectangle(&RectangleInt::new(x0, row, x1 - x0, 1));
            }
        }
    }
    region
}

/// Prepares a popup card to carry the liquid background itself. Its draw
/// handler paints the fluid sheet before the card's normal content, and its
/// CSS surface stays transparent until the reveal has settled.
pub fn prepare_card(card: &gtk::Box) {
    card.set_opacity(1.0);
    card.style_context().add_class("warm-moon-fluid-card");
}

/// Fades the card's content in while the liquid shape spreads, without
/// touching the card's own opacity (fading the card would also fade the fluid
/// sheet painted by its draw handler).
pub fn set_card_progress(card: &gtk::Box, t: f64) {
    let alpha = content_alpha(t);
    for child in card.children() {
        child.set_opacity(alpha);
    }
}

/// Opacity of the card content for a given reveal progress, shared with the
/// bar's embedded calendar so its contents fade in as the pill expands.
pub fn content_alpha(t: f64) -> f64 {
    smoothstep(0.30, 0.95, t)
}

/// Swaps the fluid stand-in for the card's real CSS surface.
pub fn settle_card(card: &gtk::Box) {
    for child in card.children() {
        child.set_opacity(1.0);
    }
    card.style_context().remove_class("warm-moon-fluid-card");
    card.queue_draw();
}

/// Geometry of the card in its own drawing coordinates.
pub fn overlay_geometry(
    window: &gtk::Window,
    card: &gtk::Box,
    radius: f64,
    anchor_root_x: f64,
) -> Option<RevealGeometry> {
    let panel_gdk = window.window()?;
    let (_, panel_x, _) = panel_gdk.origin();
    let card_alloc = card.allocation();
    let width = card.allocated_width();
    let height = card.allocated_height();
    if width <= 1 || height <= 1 {
        return None;
    }
    Some(RevealGeometry {
        x: 0.0,
        y: 0.0,
        width: f64::from(width),
        height: f64::from(height),
        radius,
        anchor_x: anchor_root_x - f64::from(panel_x + card_alloc.x()),
    })
}

/// Draws the card's outline while the fluid background is still standing in
/// for the real card. It fades in only once the shape has almost settled.
fn stroke_border(
    cr: &cairo::Context,
    geometry: RevealGeometry,
    color: Rgba,
    alpha: f64,
    width: f64,
) {
    let inset = width * 0.5;
    let left = geometry.x + inset;
    let top = geometry.y + inset;
    let right = geometry.x + geometry.width - inset;
    let bottom = geometry.y + geometry.height - inset;
    if right <= left || bottom <= top {
        return;
    }
    let radius = (geometry.radius - inset)
        .clamp(0.0, (right - left).min(bottom - top) * 0.5);
    rounded_rect_path(cr, left, top, right - left, bottom - top, radius);
    cr.set_source_rgba(color.r, color.g, color.b, alpha);
    cr.set_line_width(width);
    cr.stroke().ok();
}

fn rounded_rect_path(cr: &cairo::Context, x: f64, y: f64, width: f64, height: f64, radius: f64) {
    let radius = radius.clamp(0.0, width.min(height) * 0.5);
    if radius <= 0.0 {
        cr.rectangle(x, y, width, height);
        return;
    }
    let pi = std::f64::consts::PI;
    let right = x + width;
    let bottom = y + height;
    cr.new_path();
    cr.arc(right - radius, y + radius, radius, -pi / 2.0, 0.0);
    cr.arc(right - radius, bottom - radius, radius, 0.0, pi / 2.0);
    cr.arc(x + radius, bottom - radius, radius, pi / 2.0, pi);
    cr.arc(x + radius, y + radius, radius, pi, 3.0 * pi / 2.0);
    cr.close_path();
}

fn lerp(a: f64, b: f64, amount: f64) -> f64 {
    a + (b - a) * amount
}

fn smoothstep(edge0: f64, edge1: f64, value: f64) -> f64 {
    if edge1 <= edge0 {
        return if value < edge0 { 0.0 } else { 1.0 };
    }
    let t = ((value - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn mix(a: Rgba, b: Rgba, amount: f64) -> Rgba {
    Rgba {
        r: a.r + (b.r - a.r) * amount,
        g: a.g + (b.g - a.g) * amount,
        b: a.b + (b.b - a.b) * amount,
        a: a.a + (b.a - a.a) * amount,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gtk::cairo::RectangleInt;
    use std::time::Duration;

    const PANEL: RevealGeometry = RevealGeometry {
        x: 0.0,
        y: 0.0,
        width: 440.0,
        height: 552.0,
        radius: 12.0,
        anchor_x: 220.0,
    };

    const STYLE: RevealStyle = RevealStyle {
        fill: Rgba {
            r: 0.1,
            g: 0.1,
            b: 0.15,
            a: 0.5,
        },
        accent: Rgba {
            r: 0.7,
            g: 0.6,
            b: 0.9,
            a: 1.0,
        },
        border: None,
        border_width: 0.0,
        closed_height: 33.0,
        closed_width: 0.0,
        closed_radius: None,
        closed_alpha: 1.0,
    };

    fn extents(region: &cairo::Region) -> RectangleInt {
        let mut min_x = i32::MAX;
        let mut min_y = i32::MAX;
        let mut max_x = i32::MIN;
        let mut max_y = i32::MIN;
        for index in 0..region.num_rectangles() {
            let rect = region.rectangle(index);
            min_x = min_x.min(rect.x());
            min_y = min_y.min(rect.y());
            max_x = max_x.max(rect.x() + rect.width());
            max_y = max_y.max(rect.y() + rect.height());
        }
        if min_x == i32::MAX {
            RectangleInt::new(0, 0, 0, 0)
        } else {
            RectangleInt::new(min_x, min_y, max_x - min_x, max_y - min_y)
        }
    }

    fn region_at(reveal: &FluidReveal, geometry: RevealGeometry, now: Instant) -> cairo::Region {
        let sim = reveal.sim.borrow_mut().advance(now);
        assert!(!sim.done);
        mesh_region(&reveal.mesh_frame(geometry, sim))
    }

    #[test]
    fn starts_as_a_bar_sized_pill() {
        let reveal = FluidReveal::new(220.0, STYLE);
        let now = Instant::now();
        let region = region_at(&reveal, PANEL, now);
        let rect = extents(&region);
        assert!(rect.width() > 300 && rect.width() <= 440, "{rect:?}");
        assert!(rect.height() >= 20 && rect.height() <= 58, "{rect:?}");
        // Centred under the clicked glyph and touching the top edge.
        assert!(rect.x() > 30 && rect.x() + rect.width() < 410, "{rect:?}");
        assert!(rect.y() <= 1, "{rect:?}");
        // The rounded ends leave the closed capsule's corners cut away.
        assert!(!region.contains_point(34, 0));
        assert!(region.contains_point(220, 16));
    }

    #[test]
    fn spreads_to_the_rounded_panel_and_settles() {
        let reveal = FluidReveal::new(220.0, STYLE);
        let start = Instant::now();
        let early = extents(&region_at(&reveal, PANEL, start));
        // Tick like the frame clock so the spring sees normal frame times.
        let mut tick = start;
        while tick < start + Duration::from_millis(150) {
            tick += Duration::from_millis(8);
            reveal.progress(tick);
        }
        let mid = extents(&region_at(&reveal, PANEL, tick));
        assert!(mid.height() > early.height() + 150, "{early:?} -> {mid:?}");
        assert!(mid.width() >= 300, "{mid:?}");
        // The width spring leads, so the panel is getting wider as well as
        // much taller while staying anchored at the top.
        let mut now = start + Duration::from_millis(130);
        for _ in 0..400 {
            now += Duration::from_millis(8);
            if reveal.is_done(now) {
                break;
            }
        }
        assert!(reveal.is_done(now));
        let settled = reveal.sim.borrow_mut().advance(now);
        assert!(settled.done);
        // At rest the mesh is the full panel; corners are rounded.
        let mesh = reveal.mesh_frame(PANEL, settled);
        assert_eq!((mesh.x, mesh.y), (0.0, 0.0));
        assert_eq!((mesh.width, mesh.height), (440.0, 552.0));
        assert_eq!((mesh.sag, mesh.waist), (0.0, 0.0));
        let region = mesh_region(&mesh);
        assert!(region.contains_point(220, 276));
        assert!(region.contains_point(220, 4));
        assert!(!region.contains_point(0, 0));
        assert!(!region.contains_point(439, 0));
    }

    #[test]
    fn overshoots_the_open_height_before_settling() {
        let reveal = FluidReveal::new(220.0, STYLE);
        let start = Instant::now();
        let mut tick = start;
        let mut peak = 0.0_f64;
        for _ in 0..200 {
            tick += Duration::from_millis(4);
            let sim = reveal.sim.borrow_mut().advance(tick);
            peak = peak.max(reveal.mesh_frame(PANEL, sim).height);
            if sim.done {
                break;
            }
        }
        assert!(peak > PANEL.height + 1.0, "height never overshot: {peak}");
        assert!(peak < PANEL.height + 40.0, "overshoot escaped the canvas: {peak}");
    }

    #[test]
    fn reverses_from_open_back_to_the_closed_pill() {
        let style = RevealStyle {
            closed_width: 140.0,
            ..STYLE
        };
        let reveal = FluidReveal::new(220.0, style);
        let mut now = Instant::now();
        for _ in 0..400 {
            now += Duration::from_millis(8);
            if reveal.is_done(now) {
                break;
            }
        }
        let open = reveal.sim.borrow_mut().advance(now);
        assert!(open.done && open.height == 1.0);
        let open_mesh = reveal.mesh_frame(PANEL, open);
        assert_eq!(open_mesh.height, PANEL.height);

        // Change the target without resetting: the same springs run back.
        reveal.set_open(false);
        assert!(!reveal.opens());
        let mut saw_mid = false;
        for _ in 0..400 {
            now += Duration::from_millis(8);
            let done = reveal.is_done(now);
            let sim = reveal.sim.borrow_mut().advance(now);
            let mesh = reveal.mesh_frame(PANEL, sim);
            if !done && mesh.height < PANEL.height - 20.0 && mesh.height > 60.0 {
                saw_mid = true;
            }
            if done {
                break;
            }
        }
        assert!(saw_mid, "no reverse height frame was seen");
        let closed = reveal.sim.borrow_mut().advance(now);
        assert!(closed.done && closed.height == 0.0);
        let closed_mesh = reveal.mesh_frame(PANEL, closed);
        let rect = extents(&mesh_region(&closed_mesh));
        assert!(rect.width() >= 135 && rect.width() <= 142, "{rect:?}");
        assert!(rect.height() >= 20 && rect.height() <= 36, "{rect:?}");
    }

    #[test]
    fn frame_bounds_track_the_expanding_pill_and_clear_at_settle() {
        let geometry = RevealGeometry {
            x: 96.0,
            y: 0.0,
            width: 418.0,
            height: 140.0,
            radius: 12.0,
            anchor_x: 96.0 + 130.0,
        };
        let style = RevealStyle {
            closed_width: 260.0,
            closed_radius: Some(12.0),
            ..STYLE
        };
        let reveal = FluidReveal::new(geometry.anchor_x, style);
        let start = Instant::now();
        let (x, width) = reveal
            .frame_bounds(geometry, start)
            .expect("a moving reveal exposes its mesh bounds");
        assert!((x - geometry.x).abs() < 0.01, "{x}");
        assert!((width - 260.0).abs() < 5.0, "{width}");

        // As the panel expands to the right the mesh's centre travels from
        // the closed pill's centre to the final panel's centre.
        let mut tick = start;
        let mut reached_mid = false;
        let final_center = geometry.x + geometry.width / 2.0;
        for _ in 0..400 {
            tick += Duration::from_millis(8);
            match reveal.frame_bounds(geometry, tick) {
                Some((x, width)) => {
                    assert!((x - geometry.x).abs() < 12.0, "{x}");
                    if x + width / 2.0 > geometry.anchor_x + 40.0
                        && x + width / 2.0 < final_center - 10.0
                    {
                        reached_mid = true;
                    }
                }
                None => break,
            }
        }
        assert!(reached_mid, "mesh centre never moved toward the panel");
        assert!(reveal.is_done(tick));
        assert!(reveal.frame_bounds(geometry, tick).is_none());
    }

    #[test]
    fn configured_radius_matches_the_bar_pill() {
        let geometry = RevealGeometry {
            radius: 12.0,
            ..PANEL
        };
        let style = RevealStyle {
            closed_width: 140.0,
            closed_radius: Some(12.0),
            ..STYLE
        };
        let reveal = FluidReveal::new(220.0, style);
        let start = Instant::now();
        let mut now = start;
        for _ in 0..400 {
            let sim = reveal.sim.borrow_mut().advance(now);
            let mesh = reveal.mesh_frame(geometry, sim);
            let expected = if sim.height < 1.0 {
                12.0
            } else {
                // Even while overshooting, the effective corner stays the
                // configured radius.
                12.0
            };
            assert!(
                (mesh.radius - expected).abs() < 0.001,
                "frame {}: radius {} != {expected}",
                sim.height,
                mesh.radius
            );
            if sim.done {
                break;
            }
            now += Duration::from_millis(8);
        }
    }

    #[test]
    fn closed_capsule_matches_a_date_pill() {
        let geometry = RevealGeometry {
            width: 300.0,
            height: 300.0,
            radius: 12.0,
            anchor_x: 150.0,
            ..PANEL
        };
        let style = RevealStyle {
            closed_width: 140.0,
            ..STYLE
        };
        let reveal = FluidReveal::new(150.0, style);
        let rect = extents(&region_at(&reveal, geometry, Instant::now()));
        assert!(rect.width() >= 135 && rect.width() <= 142, "{rect:?}");
        assert!(rect.height() >= 20 && rect.height() <= 36, "{rect:?}");
    }

    #[test]
    fn standalone_collapse_fades_and_finishes_promptly() {
        let style = RevealStyle {
            closed_height: 12.0,
            closed_width: 44.0,
            closed_alpha: 0.0,
            ..STYLE
        };
        let reveal = FluidReveal::new(PANEL.anchor_x, style);
        let start = Instant::now();
        let mut open_tick = start;
        for _ in 0..400 {
            open_tick += Duration::from_millis(8);
            if reveal.is_done(open_tick) {
                break;
            }
        }
        assert!(reveal.is_done(open_tick));

        // The standalone surface is fully transparent at the closed capsule
        // and opaque once the expansion is underway.
        assert_eq!(reveal.surface_visibility(0.0), 0.0);
        let mid = reveal.surface_visibility(0.18);
        assert!(mid > 0.0 && mid < 1.0, "mid visibility {mid}");
        assert_eq!(reveal.surface_visibility(0.5), 1.0);
        assert_eq!(STYLE.closed_alpha, 1.0);
        assert_eq!(
            FluidReveal::new(PANEL.anchor_x, STYLE).surface_visibility(0.0),
            1.0
        );
        reveal.set_open(false);
        let close_start = Instant::now();
        let mut closed_at = None;
        for step in 1..=200 {
            let tick = close_start + Duration::from_millis(8 * step);
            let progress = reveal.progress(tick);
            if progress <= 0.0 {
                closed_at = Some(Duration::from_millis(8 * step));
                assert_eq!(reveal.surface_visibility(progress), 0.0);
                break;
            }
        }
        let closed_at = closed_at.expect("collapse should reach zero height");
        assert!(
            closed_at < Duration::from_millis(500),
            "collapse lingered for {closed_at:?}"
        );
    }

    #[test]
    fn follows_an_off_centre_anchor() {
        let geometry = RevealGeometry {
            anchor_x: 80.0,
            ..PANEL
        };
        let reveal = FluidReveal::new(geometry.anchor_x, STYLE);
        let now = Instant::now();
        let region = region_at(&reveal, geometry, now);
        let start = extents(&region);
        assert!(start.x() >= 0, "{start:?}");
        assert!(start.x() + start.width() <= 440, "{start:?}");
        assert!(region.contains_point(80, 16));
        let mut when = now;
        for _ in 0..400 {
            when += Duration::from_millis(8);
            if reveal.is_done(when) {
                break;
            }
        }
        let settled = reveal.sim.borrow_mut().advance(when);
        let late = mesh_region(&reveal.mesh_frame(geometry, settled));
        assert!(late.contains_point(220, 276));
        assert!(!late.contains_point(0, 0));
    }
}
