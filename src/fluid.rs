//! Fluid "water droplet" reveal animation shared by the calendar and control
//! center popups.
//!
//! Each popup opens as a single drop under its bar glyph, swells and spreads
//! into the panel while its X11 shape mask follows an implicit liquid surface.
//! The liquid is painted behind the card; as it settles it becomes exactly the
//! card's own surface, so the final handover to the normal window is invisible.

use std::time::Instant;

use gtk::cairo;
use gtk::gdk;
use gtk::prelude::*;

use crate::anim;
use crate::theme::Rgba;

/// How long the droplet takes to become the full panel.
pub const REVEAL_MS: f64 = 540.0;

/// Smallest drop radius at the start of the reveal, in pixels.
const DROP_START: f64 = 6.5;
/// Radius the drop swells to before it starts spreading into the panel.
const DROP_SWELL: f64 = 21.0;

#[derive(Clone, Copy, Debug)]
pub struct RevealStyle {
    /// The settled card surface: its colour and effective alpha are used as the
    /// last animation frame so handing over to the real card is invisible.
    pub fill: Rgba,
    pub accent: Rgba,
    pub border: Option<Rgba>,
    pub border_width: f64,
}

#[derive(Clone, Copy, Debug)]
pub struct RevealGeometry {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub radius: f64,
    /// Horizontal position of the drop's origin in the GdkWindow's
    /// coordinates.
    pub anchor_x: f64,
}

pub struct FluidReveal {
    start: Instant,
    duration_ms: f64,
    anchor_root_x: f64,
    style: RevealStyle,
}

impl FluidReveal {
    pub fn new(anchor_root_x: f64, style: RevealStyle) -> Self {
        Self {
            start: Instant::now(),
            duration_ms: REVEAL_MS,
            anchor_root_x,
            style,
        }
    }

    pub fn anchor_root_x(&self) -> f64 {
        self.anchor_root_x
    }

    /// Starts the reveal clock now. Call just before a popup is mapped so
    /// slower setup before showing does not eat the animation.
    pub fn restart(&mut self) {
        self.start = Instant::now();
    }

    pub fn progress(&self, now: Instant) -> f64 {
        anim::progress(now, self.start, self.duration_ms)
    }

    pub fn is_done(&self, now: Instant) -> bool {
        self.progress(now) >= 1.0
    }

    /// Clips `gdk_window` to the liquid shape for the current frame, or to the
    /// settled rounded panel once the reveal has finished.
    pub fn apply_shape(&self, gdk_window: &gdk::Window, geometry: RevealGeometry, now: Instant) {
        let t = self.progress(now);
        if t >= 1.0 {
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
        let region = fluid_region(geometry, t);
        gdk_window.shape_combine_region(Some(&region), 0, 0);
        gdk_window.input_shape_combine_region(&region, 0, 0);
    }

    /// Shadow strength for the current frame, so the drop only casts its
    /// panel shadow once it has spread out.
    pub fn shadow_factor(&self, now: Instant) -> f64 {
        smoothstep(0.30, 0.92, self.progress(now))
    }

    /// Paints the liquid background while the panel is still spreading. The
    /// sheet is drawn *behind* the card content, and by the end of the reveal
    /// it has settled to exactly the card's own surface colour and alpha, so
    /// hiding it hands over to the real card without a transparency jump.
    pub fn draw_overlay(&self, cr: &cairo::Context, geometry: RevealGeometry, now: Instant) {
        // Repaint the sheet from scratch so fading frames and rounded corners
        // never leave the previous frame behind.
        cr.save().ok();
        cr.set_operator(cairo::Operator::Source);
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
        cr.paint().ok();
        cr.restore().ok();

        let t = self.progress(now);
        if t >= 1.0 {
            return;
        }
        let params = ShapeParams::new(geometry, t);
        let fill = self.style.fill;
        let accent = self.style.accent;

        // The liquid is bright and opaque while it is a drop, then settles to
        // the exact translucent panel surface. `settle` reaches 1 before the
        // final frame, so the shape's last expansion is over the settled panel
        // surface rather than a fading sheet.
        let settle = smoothstep(0.70, 0.96, t);
        // Keep only 20% of the original liquid highlight: a faint tint toward
        // the accent and only a slight opacity lift over the settled panel.
        let glow = 0.20;
        let fade = smoothstep(0.55, 0.96, t);
        let sheet_alpha = lerp(lerp(fill.a, 1.0, glow), fill.a, fade);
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
        let radius = geometry.width.max(geometry.height).max(1.0);
        let gradient = cairo::RadialGradient::new(
            params.drop_x,
            params.drop_y,
            0.0,
            params.drop_x,
            params.drop_y,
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
            let border_alpha = settle * border.a;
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
    }
}

/// Prepares a popup card to carry the liquid background itself. Its draw
/// handler paints the fluid sheet before the card's normal content, and its
/// CSS surface stays transparent until the reveal has settled. The card stays
/// fully opaque so the fluid sheet is never faded with the content.
pub fn prepare_card(card: &gtk::Box) {
    card.set_opacity(1.0);
    card.style_context().add_class("warm-moon-fluid-card");
}

/// Fades the card's content in while the liquid shape spreads, without
/// touching the card's own opacity (fading the card would also fade the fluid
/// sheet painted by its draw handler). At the end of the reveal the content is
/// fully opaque and the card's normal CSS surface takes over.
pub fn set_card_progress(card: &gtk::Box, t: f64) {
    let alpha = smoothstep(0.18, 0.85, t);
    for child in card.children() {
        child.set_opacity(alpha);
    }
}

/// Swaps the fluid stand-in for the card's real CSS surface. The last fluid
/// frame already matches this surface, so the change is invisible.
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

#[derive(Clone, Copy, Debug)]
struct ShapeParams {
    box_x: f64,
    box_y: f64,
    box_w: f64,
    box_h: f64,
    corner: f64,
    drop_x: f64,
    drop_y: f64,
    drop_r: f64,
    blend: f64,
}

impl ShapeParams {
    fn new(geometry: RevealGeometry, t: f64) -> Self {
        let width = geometry.width.max(1.0);
        let height = geometry.height.max(1.0);
        let left = geometry.x;
        let top = geometry.y;
        let right = left + width;
        let bottom = top + height;
        let anchor_x = geometry
            .anchor_x
            .clamp(left + DROP_START, right - DROP_START);
        let grow_x = anim::ease_out_cubic(clamp01((t - 0.03) / 0.82));
        let grow_y = anim::ease_out_cubic(clamp01((t - 0.06) / 0.82));
        let box_x = lerp(anchor_x - DROP_START, left, grow_x);
        let box_right = lerp(anchor_x + DROP_START, right, grow_x);
        let box_y = top;
        let box_bottom = lerp(top + 2.2 * DROP_START, bottom, grow_y);
        let box_w = (box_right - box_x).max(1.0);
        let box_h = (box_bottom - box_y).max(1.0);
        let half_w = box_w * 0.5;
        // While the panel is still growing, keep the ends fully rounded so the
        // expanding sheet has a smooth curved outline instead of flat edges.
        let early_corner = half_w.min(box_h * 0.5);
        let final_corner = geometry.radius.clamp(0.0, half_w.min(box_h * 0.5));
        let corner = lerp(
            early_corner,
            final_corner,
            smoothstep(0.42, 0.92, t),
        );
        let swell_t = clamp01(t / 0.28);
        let swell = 1.0
            + 0.08
                * (std::f64::consts::PI * swell_t).sin()
                * (1.0 - swell_t)
                * 2.0;
        let drop_base = lerp(
            DROP_START,
            DROP_SWELL,
            anim::ease_out_cubic(swell_t) * swell,
        );
        let drop_r = drop_base * (1.0 - 0.62 * smoothstep(0.44, 0.88, t));
        let drop_x = box_x + half_w;
        // Keep the drop anchored under the bar glyph instead of carrying it on
        // the growing bottom edge. As the sheet spreads the drop is absorbed
        // into the panel, so no protruding nub travels down the window.
        let drop_y = (top + DROP_START * 1.55)
            .max(top + drop_r + 0.5)
            .min(bottom - drop_r - 1.0);
        let blend = 22.0 * (1.0 - smoothstep(0.55, 0.95, t));
        Self {
            box_x,
            box_y,
            box_w,
            box_h,
            corner,
            drop_x,
            drop_y,
            drop_r,
            blend,
        }
    }

    fn field(&self, x: f64, y: f64) -> f64 {
        let box_dist = sd_round_box(
            x,
            y,
            self.box_x,
            self.box_y,
            self.box_w,
            self.box_h,
            self.corner,
        );
        let dx = x - self.drop_x;
        let dy = y - self.drop_y;
        let drop_dist = (dx * dx + dy * dy).sqrt() - self.drop_r;
        smooth_min(box_dist, drop_dist, self.blend)
    }
}

fn fluid_region(geometry: RevealGeometry, t: f64) -> cairo::Region {
    use gtk::cairo::{RectangleInt, Region};

    let params = ShapeParams::new(geometry, t);
    let left = geometry.x.floor() as i32;
    let top = geometry.y.floor() as i32;
    let right = (geometry.x + geometry.width).ceil() as i32;
    let bottom = (geometry.y + geometry.height).ceil() as i32;
    let region = Region::create();
    if right <= left || bottom <= top {
        return region;
    }

    // Only scan the area the liquid and its blend margin can reach this frame.
    let margin = params.blend * 0.5 + 1.5;
    let shape_left = params.box_x.min(params.drop_x - params.drop_r) - margin;
    let shape_right =
        (params.box_x + params.box_w).max(params.drop_x + params.drop_r) + margin;
    let shape_top = params.box_y.min(params.drop_y - params.drop_r) - margin;
    let shape_bottom =
        (params.box_y + params.box_h).max(params.drop_y + params.drop_r) + margin;
    let scan_left = left.max(shape_left.floor() as i32);
    let scan_right = right.min(shape_right.ceil() as i32);
    let scan_top = top.max(shape_top.floor() as i32);
    let scan_bottom = bottom.min(shape_bottom.ceil() as i32);

    // Merge equal spans on neighbouring rows into tall rectangles so the X11
    // shape request stays small.
    let mut open: Vec<(i32, i32, i32)> = Vec::new();
    for row in top..bottom {
        let mut spans: Vec<(i32, i32)> = Vec::new();
        if row >= scan_top && row < scan_bottom && scan_right > scan_left {
            let y = f64::from(row) + 0.5;
            let mut x = scan_left;
            while x < scan_right {
                if params.field(f64::from(x) + 0.5, y) <= 0.0 {
                    let start = x;
                    x += 1;
                    while x < scan_right && params.field(f64::from(x) + 0.5, y) <= 0.0 {
                        x += 1;
                    }
                    spans.push((start, x));
                } else {
                    x += 1;
                }
            }
        }
        let mut next_open = Vec::new();
        for &(x0, x1, start_y) in &open {
            if spans.iter().any(|&(sx0, sx1)| sx0 == x0 && sx1 == x1) {
                next_open.push((x0, x1, start_y));
            } else {
                let _ = region.union_rectangle(&RectangleInt::new(
                    x0,
                    start_y,
                    x1 - x0,
                    row - start_y,
                ));
            }
        }
        for &(x0, x1) in &spans {
            if !open.iter().any(|&(ox0, ox1, _)| ox0 == x0 && ox1 == x1) {
                next_open.push((x0, x1, row));
            }
        }
        open = next_open;
    }
    for (x0, x1, start_y) in open {
        let _ = region.union_rectangle(&RectangleInt::new(
            x0,
            start_y,
            x1 - x0,
            bottom - start_y,
        ));
    }
    region
}

fn sd_round_box(
    x: f64,
    y: f64,
    bx: f64,
    by: f64,
    bw: f64,
    bh: f64,
    radius: f64,
) -> f64 {
    let hx = bw * 0.5;
    let hy = bh * 0.5;
    let cx = bx + hx;
    let cy = by + hy;
    let r = radius.max(0.0).min(hx).min(hy);
    let qx = (x - cx).abs() - (hx - r);
    let qy = (y - cy).abs() - (hy - r);
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    outside + qx.max(qy).min(0.0) - r
}

fn smooth_min(a: f64, b: f64, k: f64) -> f64 {
    if k <= 0.0 {
        return a.min(b);
    }
    let h = (k - (a - b).abs()).max(0.0) / k;
    a.min(b) - h * h * k * 0.25
}

fn clamp01(value: f64) -> f64 {
    value.clamp(0.0, 1.0)
}

fn lerp(a: f64, b: f64, amount: f64) -> f64 {
    a + (b - a) * amount
}

fn smoothstep(edge0: f64, edge1: f64, value: f64) -> f64 {
    if edge1 <= edge0 {
        return if value < edge0 { 0.0 } else { 1.0 };
    }
    let t = clamp01((value - edge0) / (edge1 - edge0));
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

    const PANEL: RevealGeometry = RevealGeometry {
        x: 0.0,
        y: 0.0,
        width: 440.0,
        height: 552.0,
        radius: 12.0,
        anchor_x: 220.0,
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

    #[test]
    fn starts_as_one_small_drop() {
        let region = fluid_region(PANEL, 0.0);
        assert!(!region.is_empty());
        let rect = extents(&region);
        assert!(rect.width() > 4 && rect.width() <= 30, "{rect:?}");
        assert!(rect.height() > 4 && rect.height() <= 40, "{rect:?}");
        // Hanging just under the bar glyph, not spread across the panel.
        assert!(rect.x() > 190 && rect.x() + rect.width() < 250, "{rect:?}");
        assert!(rect.y() <= 2, "{rect:?}");
    }

    #[test]
    fn spreads_to_the_rounded_panel() {
        let early = extents(&fluid_region(PANEL, 0.12));
        let middle = extents(&fluid_region(PANEL, 0.45));
        let late = fluid_region(PANEL, 0.99);
        assert!(middle.width() > early.width() && middle.height() > early.height());
        assert!(late.contains_point(220, 276));
        assert!(late.contains_point(220, 4));
        let rect = extents(&late);
        assert_eq!((rect.width(), rect.height()), (440, 552));
        // Corners are rounded by the final panel radius.
        assert!(!late.contains_point(0, 0));
        assert!(!late.contains_point(439, 0));
    }

    #[test]
    fn follows_an_off_centre_anchor() {
        let geometry = RevealGeometry {
            anchor_x: 30.0,
            ..PANEL
        };
        let start = extents(&fluid_region(geometry, 0.0));
        assert!(start.x() < 30 && start.x() + start.width() > 30);
        let late = fluid_region(geometry, 0.99);
        assert!(late.contains_point(220, 276));
        assert!(!late.contains_point(0, 0));
    }
}
