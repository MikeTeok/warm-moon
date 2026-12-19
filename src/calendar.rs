//! Calendar popup, opened by clicking the date in the middle of the bar.
//!
//! This is Warm Moon's own GTK calendar: no eww, no external scripts. It is a
//! separate undecorated window placed under the clock rather than a modal
//! popover, so it never grabs input away from the bar: the bar keeps receiving
//! hover and clicks while the calendar is open.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;

thread_local! {
    /// The calendar currently on screen, if any. A fresh calendar is built for
    /// each opening so it always starts on the current month and day.
    static CALENDAR: RefCell<Option<CalendarView>> = const { RefCell::new(None) };
}

struct CalendarView {
    window: gtk::Window,
}

/// Re-clips the open calendar to its current corner radius, for example after
/// the shell theme is reloaded.
pub fn refresh_shape() {
    CALENDAR.with(|slot| {
        if let Some(view) = slot.borrow().as_ref() {
            shape_calendar_window(&view.window);
        }
    });
}

fn shape_calendar_window(window: &gtk::Window) {
    let width = f64::from(window.allocated_width());
    let height = f64::from(window.allocated_height());
    if width <= 1.0 || height <= 1.0 {
        return;
    }
    let Some(gdk_window) = window.window() else {
        return;
    };
    crate::shape::apply_rounded_window(
        &gdk_window,
        0.0,
        0.0,
        width,
        height,
        crate::settings::shell_radius(),
    );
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
    if let Some(toplevel) = anchor
        .toplevel()
        .and_then(|widget| widget.downcast::<gtk::Window>().ok())
    {
        window.set_transient_for(Some(&toplevel));
    }
    window.style_context().add_class("warm-moon-calendar");
    window.set_title("Warm Moon Calendar");

    let card = gtk::Box::new(gtk::Orientation::Vertical, 4);
    card.style_context().add_class("warm-moon-calendar-card");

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
    window.connect_size_allocate(|window, _| shape_calendar_window(window));
    window.connect_map(|window| shape_calendar_window(window));

    window.show_all();
    shape_calendar_window(&window);

    // Place the card just below the clock, centred on it and clamped to the
    // screen.
    let (bar_x, bar_y) = anchor
        .toplevel()
        .and_then(|widget| widget.downcast::<gtk::Window>().ok())
        .map(|bar| bar.position())
        .unwrap_or((0, 0));
    let (_, natural) = card.preferred_size();
    let card_w = natural.width.max(1);
    let screen_w = anchor
        .screen()
        .and_then(|screen| screen.root_window())
        .map(|root| root.width())
        .unwrap_or(1920);
    let x = bar_x + pointing.x() + pointing.width() / 2 - card_w / 2;
    let x = x.clamp(0, (screen_w - card_w).max(0));
    let y = bar_y + pointing.y() + pointing.height() + 4;
    window.move_(x, y);
    window.present();

    CALENDAR.with(|slot| *slot.borrow_mut() = Some(CalendarView { window }));
}

/// The full date shown above the month grid.
fn today_text() -> String {
    glib::DateTime::now_local()
        .ok()
        .and_then(|now| now.format("%A, %d %B %Y").ok())
        .map(|text| text.to_string())
        .unwrap_or_else(|| "Calendar".to_string())
}
