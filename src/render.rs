//! Cairo drawing of the dock background and icons. A port of the drawing
//! parts of `lib/DockRenderer.vala`, including lighten/darken overlays and
//! the global hide fade.

use crate::layout::{Frame, ItemFrame};
use crate::prefs::Position;
use crate::theme::{DockTheme, Rgba};
use gtk::cairo;
use gtk::gdk_pixbuf::{InterpType, Pixbuf};
use gtk::prelude::*;

/// Rosé Pine Moon rose. Used for the focused-app glow and the bar's current
/// workspace dot.
pub(crate) const ROSE: Rgba = Rgba {
    r: 0xea as f64 / 255.0,
    g: 0x9a as f64 / 255.0,
    b: 0x97 as f64 / 255.0,
    a: 1.0,
};

pub fn draw(
    cr: &cairo::Context,
    frame: &Frame,
    theme: &DockTheme,
    position: Position,
    icons: &[Option<Pixbuf>],
    bg_opacity: f64,
) {
    cr.set_operator(cairo::Operator::Source);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
    cr.paint().ok();
    cr.set_operator(cairo::Operator::Over);

    let opacity = frame.opacity.clamp(0.0, 1.0);
    if opacity <= 0.0 {
        return;
    }

    let faded = opacity < 0.999;
    if faded {
        cr.push_group();
    }

    draw_background(cr, frame, theme, position, bg_opacity);
    // Active-window glow, behind the indicators and icons.
    for item in &frame.items {
        draw_active_glow(cr, frame, theme, position, item, ROSE);
    }
    for item in &frame.items {
        if item.running && item.appear >= 0.999 {
            draw_indicator(cr, frame, theme, position, item.center_x, item.center_y);
        }
    }
    for item in &frame.items {
        let Some(pixbuf) = icons.get(item.index).and_then(|i| i.as_ref()) else {
            continue;
        };
        draw_icon(cr, frame, pixbuf, item);
    }

    if faded {
        cr.pop_group_to_source().ok();
        cr.paint_with_alpha(opacity).ok();
    }
}

/// Paints only the dock's drop shadow, for the dedicated shadow window that
/// sits behind the dock.
///
/// Picom blurs a window's whole bounding shape, and the dock's shape has to
/// include the shadow band (otherwise the band would be clipped), so the band
/// would come with a halo of blurred wallpaper. Keeping the shadow in its own,
/// blur-excluded window lets it composite over the untouched backdrop.
pub fn draw_shadow_layer(
    cr: &cairo::Context,
    frame: &Frame,
    theme: &DockTheme,
    position: Position,
    bg_opacity: f64,
) {
    cr.set_operator(cairo::Operator::Source);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
    cr.paint().ok();
    cr.set_operator(cairo::Operator::Over);

    let opacity = frame.opacity.clamp(0.0, 1.0);
    if opacity <= 0.0 {
        return;
    }

    // Fade with the dock's own hide animation.
    let faded = opacity < 0.999;
    if faded {
        cr.push_group();
    }

    let lw = theme.line_width.max(0) as f64;
    let (_, tr, br, bl) = corners(position, theme);
    draw_shadow(
        cr,
        frame.bg_x + lw / 2.0,
        frame.bg_y + lw / 2.0,
        frame.bg_w - lw,
        frame.bg_h - lw,
        tr,
        br,
        bl,
        bg_opacity,
    );

    if faded {
        cr.pop_group_to_source().ok();
        cr.paint_with_alpha(opacity).ok();
    }
}

fn draw_background(
    cr: &cairo::Context,
    frame: &Frame,
    theme: &DockTheme,
    position: Position,
    bg_opacity: f64,
) {
    let (x, y, w, h) = (frame.bg_x, frame.bg_y, frame.bg_w, frame.bg_h);
    let lw = theme.line_width.max(0) as f64;
    let (tl, tr, br, bl) = corners(position, theme);

    // Picom blurs the backdrop across the dock's whole bounding shape, so the
    // shadow window's band is replaced by plain blurred wallpaper under the
    // antialiased edge. The fill only partly covers that edge pixel, which
    // leaves a bright hairline between the bar and its shadow - worst around
    // the corners, where the shape keeps a ~2 px fringe outside the arc.
    // Repaint the band's inner rings inside this window, under the fill, so the
    // edge blends into the shadow. Rings farther out are clipped by the shape;
    // the shadow window still paints the rest of the band.
    let peak = (0.45 * bg_opacity).clamp(0.0, 0.28);
    let reach = crate::layout::SHADOW;
    const RIM: f64 = 2.0;
    const RIM_STEP: f64 = 0.5;
    cr.save().ok();
    cr.set_line_cap(cairo::LineCap::Butt);
    let mut d = 0.0;
    while d < RIM {
        let grow = d + RIM_STEP / 2.0;
        let alpha = peak * (1.0 - grow / reach).powf(1.7);
        if alpha > 0.002 {
            cr.set_line_width(RIM_STEP);
            shadow_ring(
                cr,
                x + lw / 2.0 - grow,
                y + lw / 2.0 - grow,
                w - lw + 2.0 * grow,
                h - lw + 2.0 * grow,
                tr + grow,
                br + grow,
                bl + grow,
                alpha,
            );
        }
        d += RIM_STEP;
    }
    cr.restore().ok();

    let gradient = cairo::LinearGradient::new(
        x,
        y,
        if frame.horizontal { x } else { x + w },
        if frame.horizontal { y + h } else { y },
    );
    add_stop(&gradient, 0.0, capped(theme.fill_start, bg_opacity));
    add_stop(&gradient, 1.0, capped(theme.fill_end, bg_opacity));
    rounded_rect(cr, x + lw / 2.0, y + lw / 2.0, w - lw, h - lw, tl, tr, br, bl);
    cr.set_source(&gradient).ok();
    cr.fill_preserve().ok();

    // A borderless theme sets LineWidth=0; skip the strokes entirely so no
    // hairline outline is drawn around the dock.
    if lw > 0.0 {
        set_color(cr, theme.outer_stroke);
        cr.set_line_width(lw);
        cr.stroke().ok();

        if theme.inner_stroke.a > 0.0 {
            let inset = lw + 0.5;
            rounded_rect(
                cr,
                x + inset,
                y + inset,
                w - 2.0 * inset,
                h - 2.0 * inset,
                (tl - inset).max(0.0),
                (tr - inset).max(0.0),
                (br - inset).max(0.0),
                (bl - inset).max(0.0),
            );
            set_color(cr, theme.inner_stroke);
            cr.set_line_width(0.5);
            cr.stroke().ok();
        }
    }

    cr.new_path();
}

/// Plank's `DockTheme.draw_active_glow`: a gradient in the glow colour,
/// transparent at the inner edge and strongest at the screen edge, confined
/// to the item's column of the dock background.
#[allow(clippy::too_many_arguments)]
fn draw_active_glow(
    cr: &cairo::Context,
    frame: &Frame,
    theme: &DockTheme,
    position: Position,
    item: &ItemFrame,
    color: Rgba,
) {
    let opacity = item.glow.clamp(0.0, 1.0);
    if opacity <= 0.001 {
        return;
    }

    let lw = theme.line_width.max(0) as f64;
    let (tl, tr, br, bl) = corners(position, theme);

    let _ = cr.save();
    // Stay inside the painted (rounded) background.
    rounded_rect(
        cr,
        frame.bg_x + lw / 2.0,
        frame.bg_y + lw / 2.0,
        (frame.bg_w - lw).max(0.0),
        (frame.bg_h - lw).max(0.0),
        tl,
        tr,
        br,
        bl,
    );
    cr.clip();

    let pad = frame.item_pad.max(0.0);
    let (rx, ry, rw, rh) = if frame.horizontal {
        let width = (item.draw_size + pad).max(1.0);
        (
            item.center_x - width / 2.0,
            frame.bg_y,
            width,
            frame.bg_h,
        )
    } else {
        let height = (item.draw_size + pad).max(1.0);
        (
            frame.bg_x,
            item.center_y - height / 2.0,
            frame.bg_w,
            height,
        )
    };

    let gradient = match position {
        Position::Bottom => cairo::LinearGradient::new(rx, ry, rx, ry + rh),
        Position::Top => cairo::LinearGradient::new(rx, ry + rh, rx, ry),
        Position::Left => cairo::LinearGradient::new(rx + rw, ry, rx, ry),
        Position::Right => cairo::LinearGradient::new(rx, ry, rx + rw, ry),
    };
    gradient.add_color_stop_rgba(0.0, color.r, color.g, color.b, 0.0);
    gradient.add_color_stop_rgba(1.0, color.r, color.g, color.b, 0.6 * opacity);

    cr.set_source(&gradient).ok();
    cr.rectangle(rx, ry, rw, rh);
    cr.fill().ok();
    let _ = cr.restore();
}

fn draw_icon(cr: &cairo::Context, frame: &Frame, pixbuf: &Pixbuf, item: &ItemFrame) {
    let size = item.draw_size.round().max(1.0) as i32;
    let (pw, ph) = (pixbuf.width() as f64, pixbuf.height() as f64);
    let scale = size as f64 / pw.max(ph).max(1.0);
    let tw = (pw * scale).round().max(1.0) as i32;
    let th = (ph * scale).round().max(1.0) as i32;
    let x = item.center_x - tw as f64 / 2.0;
    let y = item.center_y - th as f64 / 2.0;
    // Downscaling from the higher-resolution source stays crisp; upscaling
    // (only possible when zoom exceeds the loaded size) is smooth.
    let interpolation = if tw < pixbuf.width() || th < pixbuf.height() {
        InterpType::Hyper
    } else {
        InterpType::Bilinear
    };

    let needs_overlay = item.lighten > 0.001 || item.darken > 0.001;
    if !needs_overlay {
        let scaled;
        let source = if tw == pixbuf.width() && th == pixbuf.height() {
            pixbuf
        } else {
            match pixbuf.scale_simple(tw, th, interpolation) {
                Some(p) => {
                    scaled = p;
                    &scaled
                }
                None => pixbuf,
            }
        };
        cr.set_source_pixbuf(source, x, y);
        cr.paint().ok();
        return;
    }

    // Draw into an icon-sized surface so the lighten/darken overlay affects
    // only the icon's own pixels (as `DockRenderer.draw_item` does).
    let Ok(surface) = cairo::ImageSurface::create(cairo::Format::ARgb32, size, size) else {
        return;
    };
    let Ok(icon_cr) = cairo::Context::new(&surface) else {
        return;
    };

    if let Some(p) = pixbuf.scale_simple(tw, th, interpolation) {
        let xoff = (size - p.width()) as f64 / 2.0;
        let yoff = (size - p.height()) as f64 / 2.0;
        icon_cr.set_source_pixbuf(&p, xoff, yoff);
        icon_cr.paint().ok();
    }

    if item.lighten > 0.001 {
        icon_cr.set_operator(cairo::Operator::Atop);
        icon_cr.set_source_rgba(1.0, 1.0, 1.0, item.lighten.min(1.0));
        icon_cr.paint().ok();
    }
    if item.darken > 0.001 {
        icon_cr.set_operator(cairo::Operator::Atop);
        icon_cr.set_source_rgba(0.0, 0.0, 0.0, item.darken.min(1.0));
        icon_cr.paint().ok();
    }
    icon_cr.set_operator(cairo::Operator::Over);

    let dx = item.center_x - size as f64 / 2.0;
    let dy = item.center_y - size as f64 / 2.0;
    cr.set_source_surface(&surface, dx, dy).ok();
    cr.paint().ok();

    let _ = frame;
}

fn capped(color: Rgba, opacity: f64) -> Rgba {
    Rgba {
        a: color.a.min(opacity.clamp(0.0, 1.0)),
        ..color
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_indicator(
    cr: &cairo::Context,
    frame: &Frame,
    theme: &DockTheme,
    position: Position,
    center_x: f64,
    center_y: f64,
) {
    let icon = frame.icon;
    let line = theme.line_width.max(0) as f64;
    let edge = theme.bottom_px(icon) / 2.0;
    let lift = 2.0;

    let (cx, cy) = match position {
        Position::Bottom => (
            center_x,
            frame.bg_y + frame.bg_h - line - edge - lift,
        ),
        Position::Top => (center_x, frame.bg_y + line + edge + lift),
        Position::Left => (frame.bg_x + line + edge + lift, center_y),
        Position::Right => (
            frame.bg_x + frame.bg_w - line - edge - lift,
            center_y,
        ),
    };

    let radius = (theme.indicator_px(icon) / 8.0).clamp(1.5, 2.5);
    cr.new_path();
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.95);
    cr.arc(cx, cy, radius, 0.0, std::f64::consts::PI * 2.0);
    cr.fill().ok();
}

fn corners(position: Position, theme: &DockTheme) -> (f64, f64, f64, f64) {
    let tr = theme.top_roundness.max(0) as f64;
    let br = theme.bottom_roundness.max(0) as f64;
    match position {
        Position::Bottom => (tr, tr, br, br),
        Position::Top => (br, br, tr, tr),
        Position::Left => (br, tr, tr, br),
        Position::Right => (tr, br, br, tr),
    }
}

fn add_stop(gradient: &cairo::LinearGradient, offset: f64, color: Rgba) {
    gradient.add_color_stop_rgba(offset, color.r, color.g, color.b, color.a);
}

fn set_color(cr: &cairo::Context, color: Rgba) {
    cr.set_source_rgba(color.r, color.g, color.b, color.a);
}

/// Paints the dock's drop shadow around its background.
///
/// Warm Moon draws this itself rather than letting the compositor do it. Picom
/// builds a window's shadow out of the window's bounding shape, and the launch
/// bounce has to be in that shape or it would be clipped - so a compositor
/// shadow would put a square shadow around an icon every time it jumps out of
/// the dock.
///
/// The shadow is a stack of thin rings whose alpha falls off like a blurred
/// shadow. `layout::SHADOW` is the reach, and `window::shape_region` grows the
/// bounding shape by the same amount so nothing is clipped.
///
/// Only the right and bottom sides cast a shadow, like a window shadow offset
/// towards the bottom right. The rings follow the rounded corners those sides
/// own, so the band wraps the top-right and bottom-left arcs instead of ending
/// in a square notch, and fades out at each end.
fn draw_shadow(
    cr: &cairo::Context,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    tr: f64,
    br: f64,
    bl: f64,
    bg_opacity: f64,
) {
    // Fully transparent docks should not float a phantom shadow.
    if bg_opacity <= 0.02 {
        return;
    }

    // Darkest right at the edge, fading to nothing at the reach. A fainter
    // dock casts a proportionally fainter shadow.
    let peak = (0.45 * bg_opacity).clamp(0.0, 0.28);
    let reach = crate::layout::SHADOW;
    // Half-pixel steps keep the falloff smooth instead of visibly banded.
    const STEP: f64 = 0.5;

    cr.save().ok();
    cr.set_line_cap(cairo::LineCap::Butt);

    let mut d = 0.0;
    while d < reach {
        let alpha = peak * (1.0 - (d + STEP / 2.0) / reach).powf(1.7);
        if alpha > 0.002 {
            let grow = d + STEP / 2.0;
            cr.set_line_width(STEP);
            shadow_ring(
                cr,
                x - grow,
                y - grow,
                w + 2.0 * grow,
                h + 2.0 * grow,
                tr + grow,
                br + grow,
                bl + grow,
                alpha,
            );
        }
        d += STEP;
    }

    cr.restore().ok();
    cr.new_path();
}

/// Strokes one ring of the shadow along the right and bottom sides of a rounded
/// rectangle, wrapping round the top-right and bottom-left corner arcs.
///
/// A rectangular clip used to cut those arcs off, which left the corner notch -
/// the wallpaper between the rounded corner and the corner of the rectangle -
/// unshadowed, so a pale wedge showed up next to every corner. Following the
/// arcs keeps that notch shaded, and the gradient at each end fades the band
/// out instead of stopping it with a hard edge.
#[allow(clippy::too_many_arguments)]
fn shadow_ring(
    cr: &cairo::Context,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    tr: f64,
    br: f64,
    bl: f64,
    alpha: f64,
) {
    let pi = std::f64::consts::PI;
    let max = (w.min(h) / 2.0).max(0.0);
    let tr = tr.clamp(0.0, max);
    let br = br.clamp(0.0, max);
    let bl = bl.clamp(0.0, max);
    let clear = Rgba {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    };
    let solid = Rgba {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: alpha,
    };

    // Top-right corner: fade in from the top edge round to the right edge.
    if tr > 0.0 {
        let fade = cairo::LinearGradient::new(x + w - tr, y, x + w, y + tr);
        add_stop(&fade, 0.0, clear);
        add_stop(&fade, 1.0, solid);
        cr.set_source(&fade).ok();
        cr.new_path();
        cr.move_to(x + w - tr, y);
        cr.arc(x + w - tr, y + tr, tr, -pi / 2.0, 0.0);
        cr.stroke().ok();
    }

    // Right side, running on into the bottom-right corner.
    cr.set_source_rgba(0.0, 0.0, 0.0, alpha);
    cr.new_path();
    cr.move_to(x + w, y + tr.max(0.0));
    cr.line_to(x + w, y + h - br);
    if br > 0.0 {
        cr.arc(x + w - br, y + h - br, br, 0.0, pi / 2.0);
    }
    cr.stroke().ok();

    // Bottom side, fading out round the bottom-left corner.
    cr.new_path();
    cr.move_to(x + w - br, y + h);
    if bl > 0.0 {
        cr.line_to(x + bl, y + h);
        let fade = cairo::LinearGradient::new(x + bl, y + h, x, y + h - bl);
        add_stop(&fade, 0.0, solid);
        add_stop(&fade, 1.0, clear);
        cr.set_source(&fade).ok();
        cr.arc(x + bl, y + h - bl, bl, pi / 2.0, pi);
    } else {
        cr.line_to(x, y + h);
        cr.set_source_rgba(0.0, 0.0, 0.0, alpha);
    }
    cr.stroke().ok();
}

/// Clears the bar's shadow window to fully transparent before its shadows are
/// painted. The dock layer windows are ARGB, so the gaps between three short
/// bars show whatever is behind them.
pub fn clear_bar_shadow(cr: &cairo::Context) {
    cr.set_operator(cairo::Operator::Source);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
    cr.paint().ok();
    cr.set_operator(cairo::Operator::Over);
}

/// Paints the drop shadow of one bar pill into its shadow window. The caller
/// clears the window first with [`clear_bar_shadow`]. A zero opacity (or the
/// shadow switched off) draws nothing.
pub fn draw_bar_shadow_at(
    cr: &cairo::Context,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    radius: f64,
    bg_opacity: f64,
) {
    // The bar draws its own rounded corners, so the shadow wraps the same
    // radius.
    draw_shadow(
        cr, x, y, width, height, radius, radius, radius, bg_opacity,
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn rounded_rect(
    cr: &cairo::Context,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    tl: f64,
    tr: f64,
    br: f64,
    bl: f64,
) {
    cr.new_path();
    rounded_rect_path(cr, x, y, w, h, tl, tr, br, bl);
}

#[allow(clippy::too_many_arguments)]
fn rounded_rect_path(
    cr: &cairo::Context,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    tl: f64,
    tr: f64,
    br: f64,
    bl: f64,
) {
    let max = (w.min(h) / 2.0).max(0.0);
    let tl = tl.clamp(0.0, max);
    let tr = tr.clamp(0.0, max);
    let br = br.clamp(0.0, max);
    let bl = bl.clamp(0.0, max);
    let pi = std::f64::consts::PI;

    cr.move_to(x + tl, y);
    cr.line_to(x + w - tr, y);
    if tr > 0.0 {
        cr.arc(x + w - tr, y + tr, tr, -pi / 2.0, 0.0);
    }
    cr.line_to(x + w, y + h - br);
    if br > 0.0 {
        cr.arc(x + w - br, y + h - br, br, 0.0, pi / 2.0);
    }
    cr.line_to(x + bl, y + h);
    if bl > 0.0 {
        cr.arc(x + bl, y + h - bl, bl, pi / 2.0, pi);
    }
    cr.line_to(x, y + tl);
    if tl > 0.0 {
        cr.arc(x + tl, y + tl, tl, pi, 3.0 * pi / 2.0);
    }
    cr.close_path();
}
