//! Rounded X11 shape masks for Warm Moon's translucent windows.
//!
//! Clipping the window shape to the rounded corners painted by CSS keeps
//! picom's background blur inside the drawn form. That lets picom's own
//! `corner-radius` stay at 0, so Warm Moon controls every corner itself
//! (including a square bar at radius 0).

use gtk::cairo;
use gtk::gdk;

/// Clips `gdk_window` to a rounded rectangle and applies the same region as
/// its input shape, so clicks at the transparent corners fall through.
pub fn apply_rounded_window(
    gdk_window: &gdk::Window,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    radius: f64,
) {
    let region = rounded_rect_region(x, y, width, height, radius);
    gdk_window.shape_combine_region(Some(&region), 0, 0);
    gdk_window.input_shape_combine_region(&region, 0, 0);
}

/// One rounded rectangle as an X11 region, one pixel-high strip per row. A
/// small fringe widens the arcs so the compositor's blur cannot slice through
/// Cairo's antialiasing at the corners.
pub fn rounded_rect_region(
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    radius: f64,
) -> cairo::Region {
    use gtk::cairo::{RectangleInt, Region};

    const CORNER_FRINGE: f64 = 0.3;

    let w = width.max(1.0);
    let h = height.max(1.0);
    let r = radius.clamp(0.0, w.min(h) / 2.0);
    let rows = h.ceil().max(1.0) as i32;
    let region = Region::create();
    for row in 0..rows {
        let yt = f64::from(row) + 0.5;
        let yb = h - yt;
        let inset = (corner_inset(yt, r).max(corner_inset(yb, r)) - CORNER_FRINGE).max(0.0);
        let x0 = (x + inset).round() as i32;
        let x1 = (x + w - inset).round() as i32;
        if x1 > x0 {
            let _ = region.union_rectangle(&RectangleInt::new(
                x0,
                y.round() as i32 + row,
                x1 - x0,
                1,
            ));
        }
    }
    region
}

/// Horizontal inset of a rounded rect's edge at `distance` from the corner.
fn corner_inset(distance: f64, radius: f64) -> f64 {
    if radius <= 0.0 || distance >= radius {
        0.0
    } else {
        let d = radius - distance;
        radius - (radius * radius - d * d).max(0.0).sqrt()
    }
}
