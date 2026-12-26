//! Embedded calendar shown by expanding the bar's date pill.
//!
//! The widget tree lives inside the bar window itself: the bar paints the
//! expanding liquid surface, clips the window shape around it and positions
//! this content below the date header. This module only builds, measures and
//! refreshes the native GTK calendar.

use gtk::glib;
use gtk::prelude::*;

/// Vertical gap between the date pill's header and the calendar grid.
pub const PANEL_GAP: f64 = 8.0;

pub struct CalendarContent {
    pub root: gtk::Box,
    pub calendar: gtk::Calendar,
    pub title: gtk::Label,
}

/// Builds the hidden calendar content once; the bar shows and moves it when
/// the date pill expands.
pub fn build_content() -> CalendarContent {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 4);
    root.style_context().add_class("warm-moon-calendar-content");

    let title = gtk::Label::new(Some(&today_text()));
    title.set_xalign(0.0);
    title.style_context().add_class("warm-moon-calendar-title");

    let calendar = gtk::Calendar::new();
    calendar.style_context().add_class("warm-moon-calendar-view");
    calendar.set_show_heading(true);
    calendar.set_show_day_names(true);
    calendar.set_show_week_numbers(false);

    root.pack_start(&title, false, false, 0);
    root.pack_start(&calendar, false, false, 0);
    // Realize the children's style before measuring, then keep the root out
    // of the bar window's initial show_all so nothing flashes before a click.
    root.show_all();
    root.hide();
    root.set_no_show_all(true);

    let content = CalendarContent {
        root,
        calendar,
        title,
    };
    content.reset_today();
    content
}

impl CalendarContent {
    /// Puts the calendar back on today's month and day each time it opens.
    pub fn reset_today(&self) {
        self.title.set_text(&today_text());
        if let Ok(now) = glib::DateTime::now_local() {
            let month = (now.month() - 1).clamp(0, 11) as u32;
            let year = now.year().max(1) as u32;
            let day = now.day_of_month().clamp(1, 31) as u32;
            self.calendar.select_month(month, year);
            self.calendar.select_day(day);
        }
    }

    /// Natural size reported by GTK. Returns zero dimensions if the widget is
    /// not rooted/shown yet, so callers should apply their own fallback.
    pub fn natural_size(&self) -> (f64, f64) {
        let (_, natural) = self.root.preferred_size();
        (f64::from(natural.width), f64::from(natural.height))
    }

    pub fn show(&self) {
        self.root.set_no_show_all(false);
        self.root.show_all();
    }

    pub fn hide(&self) {
        self.root.hide();
    }
}

/// The full date shown above the month grid.
fn today_text() -> String {
    glib::DateTime::now_local()
        .ok()
        .and_then(|now| now.format("%A, %d %B %Y").ok())
        .map(|text| text.to_string())
        .unwrap_or_default()
}
