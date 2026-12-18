//! Dock geometry, following the same padding maths as
//! `lib/PositionManager.vala` and the animation placement from
//! `update_draw_values()`.

use crate::prefs::{DockPreferences, Position};
use crate::theme::DockTheme;

/// How far Warm Moon's own drop shadow reaches outside the dock background.
///
/// The window canvas grows by this much on the sides facing the screen centre
/// (so the shadow has room and is only clipped by the screen edge), and
/// `window::shape_region` grows the bounding shape by the same amount.
pub const SHADOW: f64 = 16.0;

#[derive(Clone, Copy, Debug, Default)]
pub struct Effect {
    /// Inward bounce offset in pixels (towards the screen centre).
    pub bounce: f64,
    pub lighten: f64,
    pub darken: f64,
    /// 0..1 opacity of the active-window glow (Plank's `ItemState.ACTIVE`).
    pub glow: f64,
}

#[derive(Clone, Debug)]
pub struct ItemFrame {
    pub index: usize,
    pub center_x: f64,
    pub center_y: f64,
    /// Unzoomed centre, used for hit-testing. Plank does the same with
    /// `DockItemDrawValue.static_center`, so the zooming icons cannot move the
    /// hover target away from a stationary pointer.
    pub static_center_x: f64,
    pub static_center_y: f64,
    pub draw_size: f64,
    pub lighten: f64,
    pub darken: f64,
    /// 0..1 opacity of the active-window glow.
    pub glow: f64,
    pub running: bool,
    /// 0..1 while an item is being added, 1 when fully shown.
    pub appear: f64,
}

#[derive(Clone, Debug)]
pub struct Frame {
    pub canvas_w: f64,
    pub canvas_h: f64,
    pub bg_x: f64,
    pub bg_y: f64,
    pub bg_w: f64,
    pub bg_h: f64,
    pub icon: f64,
    pub item_pad: f64,
    pub horizontal: bool,
    pub position: Position,
    pub top_left: f64,
    pub top_right: f64,
    pub bottom_right: f64,
    pub bottom_left: f64,
    pub items: Vec<ItemFrame>,
    pub opacity: f64,
}

impl Frame {
    /// Returns the item under the given point, if any.
    ///
    /// Hit-testing uses the unzoomed item centres and ignores the distance
    /// across the dock, like Plank's `get_nearest_item_at()`. This makes each
    /// item's hover zone span the whole dock thickness, so a cursor parked on
    /// the screen edge stays over the same item for the whole slide-in
    /// animation instead of alternately hitting and missing icon squares.
    pub fn hit(&self, x: f64, y: f64) -> Option<usize> {
        let along = if self.horizontal { x } else { y };

        // Contiguous slots: neighbouring hit areas meet at the slot boundary,
        // so there is no dead pixel between two icons either.
        let half = self.icon / 2.0 + self.item_pad / 2.0 + 2.0;
        let mut best: Option<(f64, usize)> = None;
        for item in &self.items {
            let center = if self.horizontal {
                item.static_center_x
            } else {
                item.static_center_y
            };
            let distance = (along - center).abs();
            if distance <= half {
                match best {
                    Some((best_distance, _)) if best_distance <= distance => {}
                    _ => best = Some((distance, item.index)),
                }
            }
        }

        best.map(|(_, index)| index)
    }

    /// Precise hit test against the icons as they are currently drawn (zoomed
    /// size and position). Right-clicking here opens the application menu;
    /// anywhere else on the dock background opens the dock menu.
    pub fn icon_hit(&self, x: f64, y: f64) -> Option<usize> {
        for item in &self.items {
            let half = item.draw_size / 2.0 + 1.0;
            if (x - item.center_x).abs() <= half && (y - item.center_y).abs() <= half {
                return Some(item.index);
            }
        }
        None
    }

    /// Like `hit`, but keeps the item that is already hovered as long as the
    /// pointer is still inside its slot. Plank's `DockWindow.update_hovered()`
    /// has the same fast path, which stops the hover target from changing on
    /// the small overlap between two neighbouring slots.
    pub fn hover_hit(&self, x: f64, y: f64, current: Option<usize>) -> Option<usize> {        let along = if self.horizontal { x } else { y };
        let half = self.icon / 2.0 + self.item_pad / 2.0 + 2.0;
        if let Some(index) = current {
            if let Some(item) = self.items.iter().find(|item| item.index == index) {
                let center = if self.horizontal {
                    item.static_center_x
                } else {
                    item.static_center_y
                };
                if (along - center).abs() <= half {
                    return Some(index);
                }
            }
        }
        self.hit(x, y)
    }

    /// The point in canvas coordinates for a screen point, given the window's
    /// current position.
    pub fn local(&self, screen_x: f64, screen_y: f64, origin: (f64, f64)) -> (f64, f64) {
        (screen_x - origin.0, screen_y - origin.1)
    }
}

#[derive(Clone, Debug)]
pub struct StaticItem {
    pub index: usize,
    /// Position along the dock's long axis (canvas coordinates).
    pub along: f64,
    /// The item's screen-facing edge along the thickness axis (canvas coords).
    pub outward: f64,
}

#[derive(Clone, Debug)]
pub struct Layout {
    pub canvas_w: f64,
    pub canvas_h: f64,
    pub bg_x: f64,
    pub bg_y: f64,
    pub bg_w: f64,
    pub bg_h: f64,
    pub icon: f64,
    pub item_pad: f64,
    pub horizontal: bool,
    pub position: Position,
    pub top_left: f64,
    pub top_right: f64,
    pub bottom_right: f64,
    pub bottom_left: f64,
    pub items: Vec<StaticItem>,
}

impl Layout {
    /// Computes the layout for `count` items. The canvas is monitor-wide on
    /// the dock's long axis (like Plank's composited window), so adding or
    /// removing an item never resizes or moves the X window: only the drawn
    /// dock inside it changes.
    pub fn compute(
        prefs: &DockPreferences,
        theme: &DockTheme,
        count: usize,
        workarea: (i32, i32, i32, i32),
    ) -> Layout {
        let icon = prefs.icon_size() as f64;
        let horizontal = prefs.position().is_horizontal();
        let position = prefs.position();
        let offset = prefs.offset();
        let item_pad = theme.item_px(icon);
        let side_pad = theme.horiz_px(icon);
        let top_pad = theme.top_px(icon);
        let bottom_pad = theme.bottom_px(icon);
        let line = theme.line_width.max(0) as f64;
        let edge = side_pad + 2.0 * line + item_pad;

        let zoom_extra = if prefs.zoom_enabled() {
            (icon * (prefs.zoom_percent() as f64 / 100.0 - 1.0)).max(0.0)
        } else {
            0.0
        };
        // Room either side for the cursor-driven spread of the zoomed icons.
        let side_margin = (zoom_extra / 2.0).ceil() + 8.0;
        // Room on the inward side for a bounce (and any zoom overflow).
        let bounce_margin = ((theme.launch_bounce_height.max(theme.urgent_bounce_height) * icon)
            .max(zoom_extra))
        .ceil();

        let content = if count == 0 {
            0.0
        } else {
            count as f64 * icon + (count as f64 - 1.0) * item_pad
        };
        let length = content + 2.0 * edge;
        let thickness = icon + top_pad + bottom_pad + 2.0 * line;
        let (ww, wh) = (workarea.2 as f64, workarea.3 as f64);
        let centered = |available: f64, size: f64| -> f64 {
            let free = (available - size).max(0.0);
            free / 2.0 + free / 2.0 * offset as f64 / 100.0
        };

        let (canvas_w, canvas_h, bg_x, bg_y) = if horizontal {
            (
                (length + 2.0 * side_margin).max(ww),
                thickness + bounce_margin + SHADOW,
                centered((length + 2.0 * side_margin).max(ww), length),
                if position == Position::Bottom {
                    bounce_margin
                } else {
                    SHADOW
                },
            )
        } else {
            (
                thickness + bounce_margin + SHADOW,
                (length + 2.0 * side_margin).max(wh),
                if position == Position::Right {
                    bounce_margin
                } else {
                    SHADOW
                },
                centered((length + 2.0 * side_margin).max(wh), length),
            )
        };

        let outward = match position {
            Position::Bottom => bg_y + thickness - line - bottom_pad,
            Position::Top => bg_y + line + bottom_pad,
            Position::Left => bg_x + line + bottom_pad,
            Position::Right => bg_x + thickness - line - bottom_pad,
        };

        let tr = theme.top_roundness.max(0) as f64;
        let br = theme.bottom_roundness.max(0) as f64;
        let (top_left, top_right, bottom_right, bottom_left) = match position {
            Position::Bottom => (tr, tr, br, br),
            Position::Top => (br, br, tr, tr),
            Position::Left => (br, tr, tr, br),
            Position::Right => (tr, br, br, tr),
        };

        let mut items = Vec::with_capacity(count);
        for i in 0..count {
            let along = if horizontal {
                bg_x + edge + i as f64 * (icon + item_pad) + icon / 2.0
            } else {
                bg_y + edge + i as f64 * (icon + item_pad) + icon / 2.0
            };
            items.push(StaticItem {
                index: i,
                along,
                outward,
            });
        }

        Layout {
            canvas_w,
            canvas_h,
            bg_x,
            bg_y,
            bg_w: if horizontal { length } else { thickness },
            bg_h: if horizontal { thickness } else { length },
            icon,
            item_pad,
            horizontal,
            position,
            top_left,
            top_right,
            bottom_right,
            bottom_left,
            items,
        }
    }

    /// The direction (in canvas coordinates) towards the screen centre.
    fn inward_sign(&self) -> f64 {
        match self.position {
            Position::Bottom | Position::Right => -1.0,
            Position::Top | Position::Left => 1.0,
        }
    }

    /// Computes the animated positions for one frame. `from` is the previous
    /// layout while items are being added/removed; `move_progress` runs 0..1
    /// over the theme's item-move time.
    #[allow(clippy::too_many_arguments)]
    pub fn frame(
        &self,
        zoom_enabled: bool,
        zoom_percent: f64,
        zoom_in_progress: f64,
        cursor: Option<(f64, f64)>,
        effects: &[Effect],
        running: &[bool],
        opacity: f64,
        from: Option<&Layout>,
        move_progress: f64,
    ) -> Frame {
        let zoom_pct = if zoom_enabled {
            (zoom_percent / 100.0).max(1.0)
        } else {
            1.0
        };
        let zoom_in_percent = 1.0 + (zoom_pct - 1.0) * zoom_in_progress.clamp(0.0, 1.0);
        let zoom_icon_size = if zoom_enabled {
            (self.icon * zoom_pct).round()
        } else {
            self.icon
        };
        let cursor_along = cursor.map(|(x, y)| if self.horizontal { x } else { y });
        let sign = self.inward_sign();
        let progress = move_progress.clamp(0.0, 1.0);

        let mut items = Vec::with_capacity(self.items.len());
        for static_item in &self.items {
            let mut along = static_item.along;
            let mut appear = 1.0;

            if let Some(from) = from {
                if progress < 1.0 {
                    match from.items.get(static_item.index) {
                        Some(old) => {
                            along = old.along + (static_item.along - old.along) * progress
                        }
                        // This item did not exist yet: grow it in at its slot.
                        None => appear = progress,
                    }
                }
            }

            let mut size = self.icon;

            if zoom_enabled && zoom_in_progress > 0.0 {
                if let Some(cursor_along) = cursor_along {
                    let mut offset = (cursor_along - along).abs().min(zoom_icon_size);
                    let offset_percent = (offset / zoom_icon_size).min(1.0);
                    offset *= zoom_in_percent - 1.0;
                    offset *= 1.0 - offset_percent / 3.0;

                    if cursor_along > along {
                        along -= offset;
                    } else {
                        along += offset;
                    }

                    let mut zoom = 1.0 - offset_percent * offset_percent;
                    zoom = 1.0 + zoom * (zoom_in_percent - 1.0);
                    size = (zoom * self.icon).round();
                    if (zoom - 1.0).abs() < f64::EPSILON {
                        along = along.round();
                    }
                }
            } else if appear >= 1.0 {
                along = along.round();
            }

            if appear < 1.0 {
                size = (size * appear).max(1.0);
            }

            let effect = effects
                .get(static_item.index)
                .copied()
                .unwrap_or_default();
            let thickness =
                static_item.outward + sign * size / 2.0 + sign * effect.bounce;

            let (center_x, center_y) = if self.horizontal {
                (along, thickness)
            } else {
                (thickness, along)
            };

            let static_thickness = static_item.outward + sign * self.icon / 2.0;
            let (static_center_x, static_center_y) = if self.horizontal {
                (static_item.along, static_thickness)
            } else {
                (static_thickness, static_item.along)
            };

            items.push(ItemFrame {
                index: static_item.index,
                center_x,
                center_y,
                static_center_x,
                static_center_y,
                draw_size: size,
                lighten: effect.lighten,
                darken: effect.darken,
                glow: effect.glow,
                running: running.get(static_item.index).copied().unwrap_or(false),
                appear,
            });
        }

        let (bg_x, bg_y, bg_w, bg_h) = match from {
            Some(from) if progress < 1.0 => (
                from.bg_x + (self.bg_x - from.bg_x) * progress,
                from.bg_y + (self.bg_y - from.bg_y) * progress,
                from.bg_w + (self.bg_w - from.bg_w) * progress,
                from.bg_h + (self.bg_h - from.bg_h) * progress,
            ),
            _ => (self.bg_x, self.bg_y, self.bg_w, self.bg_h),
        };

        Frame {
            canvas_w: self.canvas_w,
            canvas_h: self.canvas_h,
            bg_x,
            bg_y,
            bg_w,
            bg_h,
            icon: self.icon,
            item_pad: self.item_pad,
            horizontal: self.horizontal,
            position: self.position,
            top_left: self.top_left,
            top_right: self.top_right,
            bottom_right: self.bottom_right,
            bottom_left: self.bottom_left,
            items,
            opacity,
        }
    }
}

/// Screen placement for a dock, given the monitor work area.
pub struct Geometry {
    pub shown_x: i32,
    pub shown_y: i32,
    pub hidden_x: i32,
    pub hidden_y: i32,
    pub width: i32,
    pub height: i32,
    pub bg_shown_x: i32,
    pub bg_shown_y: i32,
    pub bg_w: i32,
    pub bg_h: i32,
}

pub fn geometry(
    position: Position,
    _offset: i32,
    layout: &Layout,
    workarea: (i32, i32, i32, i32),
    edge_gap: i32,
) -> Geometry {
    let (wx, wy, ww, wh) = workarea;
    let gap = edge_gap.max(0);
    let width = layout.canvas_w.round() as i32;
    let height = layout.canvas_h.round() as i32;
    let bg_w = layout.bg_w.round() as i32;
    let bg_h = layout.bg_h.round() as i32;
    let bg_x = layout.bg_x.round() as i32;
    let bg_y = layout.bg_y.round() as i32;

    // The canvas carries room for the bounce and for Warm Moon's own shadow,
    // so the window is anchored by where the *background* has to land rather
    // than by the canvas edge: `gap` lifts the dock itself off its screen edge
    // (Warm Moon's "screen gap" setting).
    let (shown_x, shown_y) = match position {
        Position::Bottom => (wx + (ww - width) / 2, wy + wh - gap - bg_y - bg_h),
        Position::Top => (wx + (ww - width) / 2, wy + gap - bg_y),
        Position::Left => (wx + gap - bg_x, wy + (wh - height) / 2),
        Position::Right => (wx + ww - gap - bg_x - bg_w, wy + (wh - height) / 2),
    };

    let bg_shown_x = shown_x + bg_x;
    let bg_shown_y = shown_y + bg_y;

    // The hidden position moves the background and its shadow fully past the
    // screen edge, so the gap also has to be covered while sliding away.
    let shadow = SHADOW.round() as i32;
    let (hidden_x, hidden_y) = match position {
        Position::Bottom => (shown_x, shown_y + bg_h + gap + shadow),
        Position::Top => (shown_x, shown_y - bg_h - gap - shadow),
        Position::Left => (shown_x - bg_w - gap - shadow, shown_y),
        Position::Right => (shown_x + bg_w + gap + shadow, shown_y),
    };

    Geometry {
        shown_x,
        shown_y,
        hidden_x,
        hidden_y,
        width,
        height,
        bg_shown_x,
        bg_shown_y,
        bg_w,
        bg_h,
    }
}
