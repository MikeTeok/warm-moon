//! Calendar popup, opened by clicking the date in the middle of the bar.
//!
//! This is Warm Moon's own GTK calendar: no eww, no external scripts. It is a
//! separate undecorated window placed under the clock rather than a modal
//! popover, so it never grabs input away from the bar: the bar keeps receiving
//! hover and clicks while the calendar is open.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;

use crate::config::Config;
use crate::fluid::{self, FluidReveal, RevealGeometry, RevealStyle};
use crate::theme::Rgba;

thread_local! {
    /// The calendar currently on screen, if any. A fresh calendar is built for
    /// each opening so it always starts on the current month and day.
    static CALENDAR: RefCell<Option<CalendarView>> = const { RefCell::new(None) };
}

struct CalendarView {
    window: gtk::Window,
    reveal: Rc<RefCell<FluidReveal>>,
}

/// Re-clips the open calendar to its current corner radius, for example after
/// the shell theme is reloaded.
pub fn refresh_shape() {
    CALENDAR.with(|slot| {
        if let Some(view) = slot.borrow().as_ref() {
            shape_calendar_window(&view.window, &view.reveal.borrow());
        }
    });
}

fn shape_calendar_window(window: &gtk::Window, reveal: &FluidReveal) {
    let width = f64::from(window.allocated_width());
    let height = f64::from(window.allocated_height());
    if width <= 1.0 || height <= 1.0 {
        return;
    }
    let Some(gdk_window) = window.window() else {
        return;
    };
    let (_, window_x, _) = gdk_window.origin();
    let geometry = RevealGeometry {
        x: 0.0,
        y: 0.0,
        width,
        height,
        radius: crate::settings::shell_radius(),
        anchor_x: reveal.anchor_root_x() - f64::from(window_x),
    };
    reveal.apply_shape(&gdk_window, geometry, Instant::now());
}

/// Closes the calendar if it is open. Returns whether one was closed.
pub fn close() -> bool {
    let old = CALENDAR.with(|slot| slot.borrow_mut().take());
    if let Some(view) = old {
        view.window.hide();
        true
    } else {
        false
    }
}

/// Opens the calendar under the clock, or closes it when it is already open.
/// `pointing` is the clock's rectangle in the bar drawing-area coordinates.
pub fn toggle(anchor: &gtk::DrawingArea, pointing: gdk::Rectangle) {
    if close() {
        return;
    }

    let window = gtk::Window::new(gtk::WindowType::Toplevel);
    window.set_decorated(false);
    window.set_resizable(false);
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
    let bar_window = anchor
        .toplevel()
        .and_then(|widget| widget.downcast::<gtk::Window>().ok());
    let (bar_x, bar_y) = bar_window
        .as_ref()
        .map(|bar| bar.position())
        .unwrap_or((0, 0));
    if let Some(toplevel) = bar_window.as_ref() {
        window.set_transient_for(Some(toplevel));
    }
    window.style_context().add_class("warm-moon-calendar");
    window.set_title("Warm Moon Calendar");

    let reveal_theme = crate::prefs::enabled_docks()
        .first()
        .and_then(|name| crate::prefs::DockPreferences::new(name))
        .map(|prefs| crate::window::effective_theme(&prefs))
        .unwrap_or_default();
    let anchor_root_x = f64::from(bar_x + pointing.x() + pointing.width() / 2);
    let surface_alpha = reveal_theme
        .fill_end
        .a
        .min(Config::load().opacity)
        .clamp(0.0, 1.0);
    let reveal = Rc::new(RefCell::new(FluidReveal::new(
        anchor_root_x,
        RevealStyle {
            fill: Rgba {
                a: surface_alpha,
                ..reveal_theme.fill_end
            },
            accent: reveal_theme.palette.accent,
            border: (reveal_theme.line_width > 0).then_some(reveal_theme.palette.border),
            border_width: f64::from(reveal_theme.line_width.max(0)),
        },
    )));

    let card = gtk::Box::new(gtk::Orientation::Vertical, 4);
    card.style_context().add_class("warm-moon-calendar-card");
    fluid::prepare_card(&card);

    let title = gtk::Label::new(Some(&today_text()));
    title.set_xalign(0.0);
    title.style_context().add_class("warm-moon-calendar-title");
    card.pack_start(&title, false, false, 0);

    let calendar = gtk::Calendar::new();
    calendar.style_context().add_class("warm-moon-calendar-view");
    calendar.set_show_heading(true);
    calendar.set_show_day_names(true);
    calendar.set_show_week_numbers(false);
    if let Ok(now) = glib::DateTime::now_local() {
        let month = (now.month() - 1).clamp(0, 11) as u32;
        let year = now.year().max(1) as u32;
        let day = now.day_of_month().clamp(1, 31) as u32;
        calendar.select_month(month, year);
        calendar.select_day(day);
    }
    card.pack_start(&calendar, false, false, 0);

    window.add(&card);
    {
        let window = window.clone();
        let reveal = reveal.clone();
        card.connect_draw(move |card, cr| {
            let now = Instant::now();
            let reveal = reveal.borrow();
            if let Some(geometry) = fluid::overlay_geometry(
                &window,
                card,
                crate::settings::shell_radius(),
                reveal.anchor_root_x(),
            ) {
                reveal.draw_overlay(cr, geometry, now);
            }
            glib::Propagation::Proceed
        });
    }

    // Clicking any other window moves focus away; close then. The flag avoids
    // closing on a focus-out that can arrive before the first focus-in.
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
        window.connect_focus_out_event(move |_, _| {
            if has_focus.get() {
                close();
            }
            glib::Propagation::Proceed
        });
    }
    window.connect_key_press_event(move |_, event| {
        if event.keyval() == gdk::keys::constants::Escape {
            close();
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    {
        let reveal = reveal.clone();
        window.connect_size_allocate(move |window, _| {
            shape_calendar_window(window, &reveal.borrow())
        });
    }
    {
        let reveal = reveal.clone();
        window.connect_map(move |window| shape_calendar_window(window, &reveal.borrow()));
    }

    fluid::set_card_progress(&card, 0.0);
    reveal.borrow_mut().restart();
    window.show_all();

    // Place the card just below the clock, centred on it and clamped to the
    // screen.
    let (_, natural) = card.preferred_size();
    let card_w = natural.width.max(1);
    let card_h = natural.height.max(1);
    let screen_w = anchor
        .screen()
        .and_then(|screen| screen.root_window())
        .map(|root| root.width())
        .unwrap_or(1920);
    let x = bar_x + pointing.x() + pointing.width() / 2 - card_w / 2;
    let x = x.clamp(0, (screen_w - card_w).max(0));
    let y = bar_y + pointing.y() + pointing.height() + 4;
    window.move_(x, y);

    // Start clipped to one water drop hanging under the clock.
    {
        let geometry = RevealGeometry {
            x: 0.0,
            y: 0.0,
            width: f64::from(card_w),
            height: f64::from(card_h),
            radius: crate::settings::shell_radius(),
            anchor_x: anchor_root_x - f64::from(x),
        };
        if let Some(gdk_window) = window.window() {
            reveal
                .borrow()
                .apply_shape(&gdk_window, geometry, Instant::now());
        }
    }
    window.present();

    {
        let window = window.clone();
        let card = card.clone();
        let reveal = reveal.clone();
        card.clone().add_tick_callback(move |_widget, _clock| {
            if !window.is_visible() {
                return glib::ControlFlow::Break;
            }
            let now = Instant::now();
            let t = reveal.borrow().progress(now);
            let done = t >= 1.0;
            fluid::set_card_progress(&card, t);
            shape_calendar_window(&window, &reveal.borrow());
            card.queue_draw();
            if done {
                fluid::settle_card(&card);
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
    }

    CALENDAR.with(|slot| {
        *slot.borrow_mut() = Some(CalendarView { window, reveal });
    });
}

/// The full date shown above the month grid.
fn today_text() -> String {
    glib::DateTime::now_local()
        .ok()
        .and_then(|now| now.format("%A, %d %B %Y").ok())
        .map(|text| text.to_string())
        .unwrap_or_else(|| "Calendar".to_string())
}
