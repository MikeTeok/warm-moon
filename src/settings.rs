//! Settings window and its menus, styled from Warm Moon's overall palette.
//! Lets the user pin/unpin applications, change Warm Moon's own appearance
//! overrides (gap, colours, opacity) and lay out the top bar.
//!
//! The sidebar groups the pages by the part of the shell they belong to: the
//! dock's own pages under **Dock**, the top bar's under **Bar**, and the
//! overall theme editor under **Shell**.

use crate::bar::{BarLayout, BarLayoutPreset};
use crate::config::Config;
use crate::launcher::{load_icon, Launcher};
use crate::theme::{DockTheme, Palette, PaletteKey, Rgba, ThemePreset};
use crate::window::{self, State};

use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

const MENU_RADIUS: f64 = 10.0;

thread_local! {
    static SETTINGS_WINDOW: RefCell<Option<gtk::Window>> = const { RefCell::new(None) };
    static PICKER_WINDOW: RefCell<Option<gtk::Window>> = const { RefCell::new(None) };
    static DOCK_MENU: RefCell<Option<gtk::Menu>> = const { RefCell::new(None) };
    static BAR_MENU: RefCell<Option<gtk::Menu>> = const { RefCell::new(None) };
    static CSS_PROVIDER: RefCell<Option<gtk::CssProvider>> = const { RefCell::new(None) };
    /// Corner radius currently painted by the shell's windows and panels.
    static SHELL_RADIUS: Cell<f64> = const { Cell::new(12.0) };
    /// The sidebar and the stack page each row leads to, so the window can be
    /// reopened on a particular page (the bar asks for its own).
    static SIDEBAR_NAV: RefCell<Option<(gtk::ListBox, Vec<Option<&'static str>>)>> =
        const { RefCell::new(None) };
}

/// Corner radius shared by the settings/calendar windows, control center and
/// dock panels. Used to clip their X11 shape to the same rounded corners.
pub fn shell_radius() -> f64 {
    SHELL_RADIUS.with(|slot| slot.get())
}

/// Gives the settings and picker windows the same rounded X11 shape as the CSS
/// they paint, so picom's background blur follows the corners.
fn apply_window_shape(window: &gtk::Window) {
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
        shell_radius(),
    );
}

fn reshape_shell_windows() {
    SETTINGS_WINDOW.with(|slot| {
        if let Some(window) = slot.borrow().as_ref() {
            apply_window_shape(window);
        }
    });
    PICKER_WINDOW.with(|slot| {
        if let Some(window) = slot.borrow().as_ref() {
            apply_window_shape(window);
        }
    });
    crate::bar::refresh_shape();
}

/// Adds Warm Moon's context-menu styling and clips the popup window to the
/// same rounded corners, so its translucent fill and picom blur line up.
pub fn theme_menu(menu: &gtk::Menu) {
    menu.style_context().add_class("warm-moon-menu");
    menu.connect_size_allocate(|menu, allocation| {
        shape_menu(
            menu,
            f64::from(allocation.width()),
            f64::from(allocation.height()),
        );
    });
    menu.connect_map(|menu| {
        shape_menu(
            menu,
            f64::from(menu.allocated_width()),
            f64::from(menu.allocated_height()),
        );
    });
}

fn shape_menu(menu: &gtk::Menu, width: f64, height: f64) {
    if width <= 1.0 || height <= 1.0 {
        return;
    }
    let Some(gdk_window) = menu.window() else {
        return;
    };
    // GtkMenu can live inside an internal popup window; shape the toplevel
    // GdkWindow so the compositor clips the blur, not just a child surface.
    let gdk_window = gdk_window.toplevel();
    crate::shape::apply_rounded_window(
        &gdk_window,
        0.0,
        0.0,
        width,
        height,
        MENU_RADIUS,
    );
}

/// Installs the dock-themed CSS for the whole screen. The background uses the
/// dock's own fill colour and effective opacity so picom blurs it exactly like
/// the dock; call again after the opacity slider moves to keep the settings
/// window in step with the dock.
pub fn install_css(theme: &DockTheme, opacity: f64) {
    let Some(screen) = gdk::Screen::default() else {
        return;
    };

    let provider = gtk::CssProvider::new();
    if let Err(err) = provider.load_from_data(build_css(theme, opacity).as_bytes()) {
        eprintln!("warm-moon: settings CSS: {err}");
        return;
    }

    SHELL_RADIUS.with(|slot| slot.set(f64::from(theme.top_roundness.max(0))));
    CSS_PROVIDER.with(|slot| {
        if let Some(old) = slot.borrow_mut().take() {
            gtk::StyleContext::remove_provider_for_screen(&screen, &old);
        }
        // Sit above GTK's user stylesheet (`~/.config/gtk-3.0/gtk.css`, loaded
        // at USER priority). Its generic `.background` and `headerbar` rules
        // otherwise repaint Warm Moon's windows and title bar on top of this
        // stylesheet, bringing back the stacked backgrounds.
        gtk::StyleContext::add_provider_for_screen(
            &screen,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_USER + 1,
        );
        *slot.borrow_mut() = Some(provider);
    });
    reshape_shell_windows();
}

/// Right-click on the dock background: dock actions plus the settings window.
pub fn show_dock_menu(st: Rc<RefCell<State>>, area: gtk::DrawingArea, ev: &gdk::EventButton) {
    let menu = gtk::Menu::new();

    let settings_item = gtk::MenuItem::with_label("Dock Settings…");
    {
        let st = st.clone();
        let area = area.clone();
        settings_item.connect_activate(move |_| open_settings(st.clone(), area.clone()));
    }

    let add = gtk::MenuItem::with_label("Add Application…");
    {
        let st = st.clone();
        add.connect_activate(move |_| open_picker(st.clone()));
    }

    let restart = gtk::MenuItem::with_label("Restart Dock");
    restart.connect_activate(|_| window::restart_dock());

    menu.append(&settings_item);
    menu.append(&add);
    menu.append(&gtk::SeparatorMenuItem::new());
    menu.append(&restart);
    theme_menu(&menu);
    menu.show_all();

    DOCK_MENU.with(|slot| {
        if let Some(old) = slot.borrow_mut().replace(menu.clone()) {
            old.popdown();
        }
    });
    menu.popup_at_pointer(Some(&**ev));
}

/// Opens (or raises) the settings window.
/// Right-click on the bar: the bar has no dock of its own, so its menu only
/// leads to the settings window. Reaching the dock's pages from here matters
/// when the dock is hidden behind a window.
pub fn show_bar_menu(ev: &gdk::EventButton) {
    let menu = gtk::Menu::new();

    let bar = gtk::MenuItem::with_label("Bar Settings…");
    bar.connect_activate(|_| open_bar_settings("bar"));
    let dock = gtk::MenuItem::with_label("Dock Settings…");
    dock.connect_activate(|_| open_bar_settings("apps"));

    menu.append(&bar);
    menu.append(&dock);
    theme_menu(&menu);
    menu.show_all();

    BAR_MENU.with(|slot| {
        if let Some(old) = slot.borrow_mut().replace(menu.clone()) {
            old.popdown();
        }
    });
    menu.popup_at_pointer(Some(&**ev));
}

/// Opens the settings window from the bar, on `page`. The pages that preview
/// the dock borrow the first dock's state; with no dock running there is
/// nothing to open, since every page is built around one.
fn open_bar_settings(page: &'static str) {
    let Some((st, area)) = window::primary_dock() else {
        return;
    };
    open_settings_page(st, area, Some(page));
}

pub fn open_settings(st: Rc<RefCell<State>>, area: gtk::DrawingArea) {
    open_settings_page(st, area, None);
}

/// Shows the settings window, on `page` when one is given. An already open
/// window is reused and switched to that page rather than built again.
fn open_settings_page(
    st: Rc<RefCell<State>>,
    area: gtk::DrawingArea,
    page: Option<&'static str>,
) {
    if let Some(window) = SETTINGS_WINDOW.with(|slot| slot.borrow().clone()) {
        window.present();
        if let Some(page) = page {
            select_page(page);
        }
        return;
    }

    let window = build_settings(&st, &area, page);
    SETTINGS_WINDOW.with(|slot| *slot.borrow_mut() = Some(window.clone()));
    window.connect_destroy(|_| {
        SETTINGS_WINDOW.with(|slot| *slot.borrow_mut() = None);
        SIDEBAR_NAV.with(|slot| *slot.borrow_mut() = None);
    });
    window.show_all();
    window.present();
}

/// Selects the sidebar row that leads to `page`, if the window is open.
fn select_page(page: &str) {
    SIDEBAR_NAV.with(|slot| {
        let slot = slot.borrow();
        let Some((sidebar, names)) = slot.as_ref() else {
            return;
        };
        let Some(index) = names.iter().position(|name| *name == Some(page)) else {
            return;
        };
        if let Some(row) = sidebar.row_at_index(index as i32) {
            sidebar.select_row(Some(&row));
        }
    });
}

/// One row of the sidebar: a section heading, or a page.
enum Nav {
    Section(&'static str),
    Page {
        title: &'static str,
        icon: &'static str,
        name: &'static str,
    },
}

fn build_settings(
    st: &Rc<RefCell<State>>,
    area: &gtk::DrawingArea,
    page: Option<&'static str>,
) -> gtk::Window {
    let window = themed_window("Warm Moon Settings");
    window.set_default_size(860, 580);

    let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    card.style_context().add_class("warm-moon-card");
    window.add(&card);

    let config = Rc::new(RefCell::new(Config::load()));

    let body = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    body.style_context().add_class("settings-body");
    card.pack_start(&body, true, true, 0);

    // --- Sidebar ----------------------------------------------------------
    let sidebar_pane = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sidebar_pane.style_context().add_class("sidebar-pane");
    sidebar_pane.set_size_request(200, -1);

    let sidebar = gtk::ListBox::new();
    sidebar.set_selection_mode(gtk::SelectionMode::Single);
    sidebar.style_context().add_class("sidebar");
    sidebar.set_vexpand(false);
    sidebar.set_valign(gtk::Align::Start);

    // Dock pages first, then the bar's: the two halves of the shell are kept
    // in separate sections so it is obvious which part a page changes.
    let nav = [
        Nav::Section("Dock"),
        Nav::Page {
            title: "Applications",
            icon: "applications-system",
            name: "apps",
        },
        Nav::Page {
            title: "Appearance",
            icon: "preferences-desktop-theme",
            name: "appearance",
        },
        Nav::Page {
            title: "Animation",
            icon: "preferences-system-time",
            name: "animation",
        },
        Nav::Section("Bar"),
        Nav::Page {
            title: "Layout",
            icon: "view-fullscreen",
            name: "bar",
        },
        Nav::Section("Shell"),
        Nav::Page {
            title: "Theme",
            icon: "applications-graphics",
            name: "theme",
        },
    ];

    let mut first: Option<gtk::ListBoxRow> = None;
    let mut names: Vec<Option<&'static str>> = Vec::with_capacity(nav.len());
    for entry in nav {
        match entry {
            Nav::Section(title) => {
                sidebar.add(&sidebar_header(title));
                names.push(None);
            }
            Nav::Page { title, icon, name } => {
                let row = sidebar_row(icon, title);
                sidebar.add(&row);
                if first.is_none() {
                    first = Some(row);
                }
                names.push(Some(name));
            }
        }
    }
    sidebar_pane.pack_start(&sidebar, false, false, 0);

    let spacer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    spacer.set_vexpand(true);
    sidebar_pane.pack_start(&spacer, true, true, 0);

    let footer = gtk::Box::new(gtk::Orientation::Vertical, 8);
    footer.set_margin_start(12);
    footer.set_margin_end(12);
    footer.set_margin_top(10);
    footer.set_margin_bottom(14);

    let restart = gtk::Button::with_label("Restart Dock");
    restart.style_context().add_class("suggested");
    restart.connect_clicked(|_| window::restart_dock());

    let close = gtk::Button::with_label("Close");
    {
        let window = window.clone();
        close.connect_clicked(move |_| window.close());
    }
    footer.pack_start(&restart, false, false, 0);
    footer.pack_start(&close, false, false, 0);
    sidebar_pane.pack_end(&footer, false, false, 0);

    body.pack_start(&sidebar_pane, false, false, 0);

    // --- Pages ------------------------------------------------------------
    let stack = gtk::Stack::new();
    stack.set_transition_type(gtk::StackTransitionType::SlideLeftRight);
    stack.set_transition_duration(240);
    stack.set_hexpand(true);
    stack.set_vexpand(true);
    stack.add_named(&applications_page(st), "apps");
    stack.add_named(&appearance_page(st, area, &config), "appearance");
    stack.add_named(&bar_page(&config), "bar");
    stack.add_named(&theme_page(st, area, &config), "theme");
    stack.add_named(&animation_page(st, area, &config), "animation");
    stack.set_visible_child_name("apps");
    body.pack_start(&stack, true, true, 0);

    {
        let stack = stack.clone();
        let names = names.clone();
        sidebar.connect_row_selected(move |_, row| {
            let Some(row) = row else {
                return;
            };
            if let Some(Some(name)) = names.get(row.index() as usize) {
                stack.set_visible_child_name(name);
            }
        });
    }

    // Reopen straight onto the requested page, unless it is missing, in which
    // case the first page is a safe landing spot.
    let start = page
        .and_then(|page| names.iter().position(|name| *name == Some(page)))
        .and_then(|index| sidebar.row_at_index(index as i32))
        .or(first);
    if let Some(row) = start.as_ref() {
        sidebar.select_row(Some(row));
    }

    SIDEBAR_NAV.with(|slot| *slot.borrow_mut() = Some((sidebar.clone(), names.clone())));

    close_on_escape(&window);
    window
}

fn sidebar_row(icon: &str, title: &str) -> gtk::ListBoxRow {
    let row = gtk::ListBoxRow::new();

    let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    line.set_margin_top(9);
    line.set_margin_bottom(9);
    line.set_margin_start(10);
    line.set_margin_end(10);

    if let Some(pixbuf) = load_icon(icon, 18) {
        line.pack_start(&gtk::Image::from_pixbuf(Some(&pixbuf)), false, false, 0);
    } else {
        let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        spacer.set_size_request(18, 18);
        line.pack_start(&spacer, false, false, 0);
    }

    let label = gtk::Label::new(Some(title));
    label.set_xalign(0.0);
    line.pack_start(&label, true, true, 0);

    row.add(&line);
    row
}

/// A sidebar section heading: "Dock", "Bar". It is not a page, so it cannot be
/// selected or hovered, and clicking it leaves the current page alone.
fn sidebar_header(title: &str) -> gtk::ListBoxRow {
    let row = gtk::ListBoxRow::new();
    row.set_selectable(false);
    row.set_activatable(false);
    row.style_context().add_class("sidebar-section");

    let label = gtk::Label::new(Some(&title.to_uppercase()));
    label.set_xalign(0.0);
    label.style_context().add_class("sidebar-header");
    label.set_margin_top(12);
    label.set_margin_bottom(2);
    label.set_margin_start(18);
    label.set_margin_end(10);

    row.add(&label);
    row
}

fn applications_page(st: &Rc<RefCell<State>>) -> gtk::ScrolledWindow {
    let (scroll, page) = settings_page();

    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::None);
    list.style_context().add_class("app-list");
    fill_app_list(&list, st);

    let add = gtk::Button::with_label("Add Application…");
    add.set_relief(gtk::ReliefStyle::None);
    add.style_context().add_class("add-application");
    {
        let st = st.clone();
        add.connect_clicked(move |_| open_picker(st.clone()));
    }

    let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    card.style_context().add_class("group");
    card.pack_start(&list, false, false, 0);
    card.pack_start(&hairline(), false, false, 0);
    card.pack_start(&add, false, false, 0);

    page.pack_start(&group_title("PINNED APPLICATIONS"), false, false, 0);
    page.pack_start(&card, false, false, 0);
    page.pack_start(
        &muted_label("Applications here are shared with Plank."),
        false,
        false,
        0,
    );

    scroll
}

fn appearance_page(
    st: &Rc<RefCell<State>>,
    area: &gtk::DrawingArea,
    config: &Rc<RefCell<Config>>,
) -> gtk::ScrolledWindow {
    let (scroll, page) = settings_page();

    let (icon_size, gap_value, edge_gap_value, radius_value, opacity) = {
        let s = st.borrow();
        let icon = s.prefs.icon_size() as f64;
        (
            icon,
            s.theme.item_px(icon),
            s.edge_gap.max(0) as f64,
            s.theme.top_roundness.max(0) as f64,
            s.bg_opacity,
        )
    };

    // Dock size is the icon size: the dock's height, icon padding and zoom all
    // derive from it. It lives in Plank's own setting, so Plank shows the same
    // size and every dock follows the change.
    let (size_row, size_scale, size_label) = slider_setting(
        "Dock size",
        Some("Icon size; the dock grows and shrinks with it"),
        &format!("{icon_size:.0} px"),
        24.0,
        96.0,
        1.0,
        icon_size,
    );
    {
        let st = st.clone();
        let size_label = size_label.clone();
        size_scale.connect_value_changed(move |scale| {
            let value = scale.value().round();
            size_label.set_text(&format!("{value:.0} px"));
            // Clone the preferences handle before writing. GLib delivers the
            // GSettings change notification synchronously when it is emitted
            // from this main context, so the dock's watch callback runs inside
            // `set_icon_size`; holding the State borrow across the write would
            // make that callback's own `borrow_mut` panic.
            let prefs = st.borrow().prefs.clone();
            prefs.set_icon_size(value as i32);
        });
    }

    let (gap_row, gap_scale, gap_label) = slider_setting(
        "Gap",
        Some("Space between icons"),
        &format!("{gap_value:.0} px"),
        0.0,
        40.0,
        1.0,
        gap_value,
    );
    {
        let config = config.clone();
        let gap_label = gap_label.clone();
        gap_scale.connect_value_changed(move |scale| {
            let value = scale.value().round();
            gap_label.set_text(&format!("{value:.0} px"));
            let mut config = config.borrow_mut();
            config.gap = Some(value);
            config.store();
        });
    }

    let (edge_gap_row, edge_gap_scale, edge_gap_label) = slider_setting(
        "Screen gap",
        Some("Distance between the dock and its screen edge"),
        &format!("{edge_gap_value:.0} px"),
        0.0,
        60.0,
        1.0,
        edge_gap_value,
    );
    {
        let config = config.clone();
        let st = st.clone();
        let area = area.clone();
        let edge_gap_label = edge_gap_label.clone();
        edge_gap_scale.connect_value_changed(move |scale| {
            let value = scale.value().round();
            edge_gap_label.set_text(&format!("{value:.0} px"));
            {
                let mut s = st.borrow_mut();
                s.edge_gap = value as i32;
            }
            area.queue_draw();
            let mut config = config.borrow_mut();
            config.edge_gap = Some(value);
            config.store();
        });
    }

    let (radius_row, radius_scale, radius_label) = slider_setting(
        "Corner radius",
        Some("Rounded corners of the dock"),
        &format!("{radius_value:.0} px"),
        0.0,
        40.0,
        1.0,
        radius_value,
    );
    {
        let config = config.clone();
        let radius_label = radius_label.clone();
        radius_scale.connect_value_changed(move |scale| {
            let value = scale.value().round();
            radius_label.set_text(&format!("{value:.0} px"));
            let mut config = config.borrow_mut();
            config.radius = Some(value);
            config.store();
        });
    }

    let (opacity_row, opacity_scale, opacity_label) = slider_setting(
        "Opacity",
        Some("Applies immediately"),
        &format!("{:.0}%", opacity * 100.0),
        0.2,
        1.0,
        0.01,
        opacity,
    );
    {
        let config = config.clone();
        let st = st.clone();
        let area = area.clone();
        let opacity_label = opacity_label.clone();
        opacity_scale.connect_value_changed(move |scale| {
            let value = scale.value();
            let theme = {
                let mut s = st.borrow_mut();
                s.bg_opacity = value;
                s.theme.clone()
            };
            install_css(&theme, value);
            area.queue_draw();
            crate::bar::set_opacity(value);
            opacity_label.set_text(&format!("{:.0}%", value * 100.0));
            let mut config = config.borrow_mut();
            config.opacity = value;
            config.store();
        });
    }

    let rows: Vec<gtk::Widget> = vec![
        size_row.upcast(),
        gap_row.upcast(),
        edge_gap_row.upcast(),
        radius_row.upcast(),
        opacity_row.upcast(),
    ];
    page.pack_start(&group("DOCK", rows), false, false, 0);
    page.pack_start(
        &muted_label(
            "Dock size and screen gap are live. Icon gap and corner radius \
             apply after restarting the dock. Colours live on the Theme page.",
        ),
        false,
        false,
        0,
    );

    scroll
}

/// Theme editor: built-in presets plus every individual colour hidden behind
/// an Advanced disclosure, applied live across the shell.
fn theme_page(
    st: &Rc<RefCell<State>>,
    area: &gtk::DrawingArea,
    config: &Rc<RefCell<Config>>,
) -> gtk::ScrolledWindow {
    let (scroll, page) = settings_page();
    let guard = Rc::new(Cell::new(false));
    let palette = config.borrow().palette;
    let mut controls: Vec<(PaletteKey, gtk::ColorButton, gtk::Label)> = Vec::new();

    // --- Preset dropdown --------------------------------------------------
    let preset_menu = gtk::Menu::new();
    theme_menu(&preset_menu);
    let items: Rc<Vec<(Option<ThemePreset>, gtk::RadioMenuItem)>> = Rc::new({
        let mut list = Vec::new();
        let mut first: Option<gtk::RadioMenuItem> = None;
        for preset in ThemePreset::ALL
            .into_iter()
            .map(Some)
            .chain(std::iter::once(None))
        {
            let text = preset.map(ThemePreset::label).unwrap_or("Custom");
            let item = match &first {
                Some(group) => {
                    gtk::RadioMenuItem::with_label_from_widget(group, Some(text))
                }
                None => gtk::RadioMenuItem::with_label(text),
            };
            if first.is_none() {
                first = Some(item.clone());
            }
            preset_menu.append(&item);
            list.push((preset, item));
        }
        list
    });
    let matched = ThemePreset::matching(palette);
    for (preset, item) in items.iter() {
        if *preset == matched {
            item.set_active(true);
            break;
        }
    }
    // Menu items are not automatically visible when appended; without this the
    // popup opens as an empty box.
    preset_menu.show_all();
    let current_label = gtk::Label::new(Some(
        matched.map(ThemePreset::label).unwrap_or("Custom"),
    ));
    current_label.set_xalign(1.0);
    let preset_ui = PresetUi {
        label: current_label.clone(),
        items: items.clone(),
        guard: guard.clone(),
    };

    let preset_button = gtk::MenuButton::new();
    preset_button.set_use_popover(false);
    preset_button.set_popup(Some(&preset_menu));
    gtk::prelude::MenuButtonExt::set_direction(&preset_button, gtk::ArrowType::Down);
    preset_button.set_valign(gtk::Align::Center);
    preset_button.style_context().add_class("preset-menu");
    let preset_button_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    preset_button_box.pack_start(&current_label, false, false, 0);
    let preset_arrow =
        gtk::Image::from_icon_name(Some("pan-down-symbolic"), gtk::IconSize::Button);
    preset_arrow.style_context().add_class("preset-arrow");
    preset_button_box.pack_start(&preset_arrow, false, false, 0);
    preset_button.add(&preset_button_box);

    let preset_row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    preset_row.set_margin_top(10);
    preset_row.set_margin_bottom(11);
    preset_row.set_margin_start(14);
    preset_row.set_margin_end(14);
    let preset_text = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let preset_title = gtk::Label::new(Some("Theme preset"));
    preset_title.set_xalign(0.0);
    preset_title.style_context().add_class("row-title");
    preset_text.pack_start(&preset_title, false, false, 0);
    let preset_sub = gtk::Label::new(Some("Choose a ready-made colour palette"));
    preset_sub.set_xalign(0.0);
    preset_sub.set_line_wrap(true);
    preset_sub.style_context().add_class("subtitle");
    preset_text.pack_start(&preset_sub, false, false, 0);
    preset_row.pack_start(&preset_text, true, true, 0);
    preset_row.pack_end(&preset_button, false, false, 0);
    page.pack_start(
        &group("THEME", vec![preset_row.upcast()]),
        false,
        false,
        0,
    );

    // --- Advanced colour details -----------------------------------------
    let sections: [(&str, &[PaletteKey]); 3] = [
        (
            "SURFACES",
            &[PaletteKey::Base, PaletteKey::Panel, PaletteKey::Border],
        ),
        ("TEXT", &[PaletteKey::Text, PaletteKey::Muted]),
        (
            "ACCENTS",
            &[
                PaletteKey::Accent,
                PaletteKey::Secondary,
                PaletteKey::Highlight,
                PaletteKey::Danger,
                PaletteKey::Info,
                PaletteKey::Active,
            ],
        ),
    ];

    let details = gtk::Box::new(gtk::Orientation::Vertical, 0);
    for (index, (title, keys)) in sections.iter().enumerate() {
        if index > 0 {
            details.pack_start(&hairline(), false, false, 0);
        }
        let heading = gtk::Label::new(Some(title));
        heading.set_xalign(0.0);
        heading.set_margin_start(14);
        heading.set_margin_top(12);
        heading.set_margin_bottom(2);
        heading.style_context().add_class("group-title");
        details.pack_start(&heading, false, false, 0);
        for &key in *keys {
            let (row, button, hex_label) = palette_color_row(
                key,
                palette.get(key),
                st,
                area,
                config,
                &preset_ui,
            );
            controls.push((key, button, hex_label));
            details.pack_start(&row, false, false, 0);
        }
    }

    // Reset every colour to the shipped Rosé Pine Moon palette.
    details.pack_start(&hairline(), false, false, 0);
    let reset_row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    reset_row.set_margin_top(10);
    reset_row.set_margin_bottom(11);
    reset_row.set_margin_start(14);
    reset_row.set_margin_end(14);

    let reset_text = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let reset_title = gtk::Label::new(Some("Reset colours"));
    reset_title.set_xalign(0.0);
    reset_title.style_context().add_class("row-title");
    reset_text.pack_start(&reset_title, false, false, 0);
    let reset_sub = gtk::Label::new(Some("Restore the Rosé Pine Moon palette"));
    reset_sub.set_xalign(0.0);
    reset_sub.set_line_wrap(true);
    reset_sub.style_context().add_class("subtitle");
    reset_text.pack_start(&reset_sub, false, false, 0);
    reset_row.pack_start(&reset_text, true, true, 0);

    let reset_button = gtk::Button::with_label("Reset to Rosé Pine Moon");
    {
        let st = st.clone();
        let area = area.clone();
        let config = config.clone();
        let preset_ui = preset_ui.clone();
        let controls = controls.clone();
        reset_button.connect_clicked(move |_| {
            let defaults = ThemePreset::RosePineMoon.palette();
            {
                let mut cfg = config.borrow_mut();
                cfg.palette = defaults;
                cfg.store();
            }
            apply_palette(&st, &area, &config);
            preset_ui.guard.set(true);
            update_palette_controls(&controls, defaults);
            preset_ui.guard.set(false);
            preset_ui.sync(defaults);
        });
    }
    reset_row.pack_end(&reset_button, false, false, 0);
    details.pack_start(&reset_row, false, false, 0);

    // Preset menu handlers. They are connected only after the colour rows
    // exist so choosing a preset can refresh every swatch immediately.
    for (preset, item) in items.iter() {
        let preset = *preset;
        let st = st.clone();
        let area = area.clone();
        let config = config.clone();
        let preset_ui = preset_ui.clone();
        let controls = controls.clone();
        item.connect_toggled(move |item| {
            if preset_ui.guard.get() || !item.is_active() {
                return;
            }
            match preset {
                Some(preset) => {
                    let palette = preset.palette();
                    {
                        let mut cfg = config.borrow_mut();
                        cfg.palette = palette;
                        cfg.store();
                    }
                    apply_palette(&st, &area, &config);
                    preset_ui.guard.set(true);
                    update_palette_controls(&controls, palette);
                    preset_ui.label.set_text(preset.label());
                    preset_ui.guard.set(false);
                }
                None => {
                    let palette = config.borrow().palette;
                    if ThemePreset::matching(palette).is_some() {
                        // Clicking "Custom" while a preset is active snaps
                        // back to that preset.
                        preset_ui.sync(palette);
                    } else {
                        preset_ui.guard.set(true);
                        preset_ui.label.set_text("Custom");
                        preset_ui.guard.set(false);
                    }
                }
            }
        });
    }

    let advanced_card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    advanced_card.style_context().add_class("group");

    let advanced_button = gtk::Button::new();
    advanced_button.style_context().add_class("advanced-toggle");
    let advanced_line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    advanced_line.set_margin_top(10);
    advanced_line.set_margin_bottom(11);
    advanced_line.set_margin_start(14);
    advanced_line.set_margin_end(14);
    let advanced_text = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let advanced_title = gtk::Label::new(Some("Advanced"));
    advanced_title.set_xalign(0.0);
    advanced_title.style_context().add_class("row-title");
    advanced_text.pack_start(&advanced_title, false, false, 0);
    let advanced_sub = gtk::Label::new(Some("Edit individual colour details"));
    advanced_sub.set_xalign(0.0);
    advanced_sub.set_line_wrap(true);
    advanced_sub.style_context().add_class("subtitle");
    advanced_text.pack_start(&advanced_sub, false, false, 0);
    advanced_line.pack_start(&advanced_text, true, true, 0);
    let advanced_arrow =
        gtk::Image::from_icon_name(Some("pan-end-symbolic"), gtk::IconSize::Button);
    advanced_arrow.set_valign(gtk::Align::Center);
    advanced_arrow.style_context().add_class("advanced-chevron");
    advanced_line.pack_end(&advanced_arrow, false, false, 0);
    advanced_button.add(&advanced_line);

    let revealer = gtk::Revealer::new();
    revealer.set_transition_type(gtk::RevealerTransitionType::SlideDown);
    revealer.set_transition_duration(180);
    revealer.set_reveal_child(false);
    revealer.add(&details);

    let expanded = Rc::new(Cell::new(false));
    {
        let revealer = revealer.clone();
        let advanced_arrow = advanced_arrow.clone();
        let expanded = expanded.clone();
        advanced_button.connect_clicked(move |_| {
            let open = !expanded.get();
            expanded.set(open);
            revealer.set_reveal_child(open);
            advanced_arrow.set_from_icon_name(
                Some(if open {
                    "pan-down-symbolic"
                } else {
                    "pan-end-symbolic"
                }),
                gtk::IconSize::Button,
            );
        });
    }

    advanced_card.pack_start(&advanced_button, false, false, 0);
    advanced_card.pack_start(&revealer, false, false, 0);
    let advanced_wrapper = gtk::Box::new(gtk::Orientation::Vertical, 0);
    advanced_wrapper.set_margin_bottom(20);
    advanced_wrapper.pack_start(&group_title("COLOURS"), false, false, 0);
    advanced_wrapper.pack_start(&advanced_card, false, false, 0);
    page.pack_start(&advanced_wrapper, false, false, 0);
    page.pack_start(
        &muted_label(
            "Choose a preset or expand Advanced to tune individual colours. \
             Changes apply live across the dock, bar, settings, calendar and \
             control center; Reset restores the Rosé Pine Moon palette.",
        ),
        false,
        false,
        0,
    );

    scroll
}

#[derive(Clone)]
struct PresetUi {
    label: gtk::Label,
    items: Rc<Vec<(Option<ThemePreset>, gtk::RadioMenuItem)>>,
    guard: Rc<Cell<bool>>,
}

impl PresetUi {
    /// Reflects the palette's matching preset (or Custom) in the dropdown
    /// label and radio selection without firing the menu handlers.
    fn sync(&self, palette: Palette) {
        let matched = ThemePreset::matching(palette);
        self.label.set_text(matched.map(ThemePreset::label).unwrap_or("Custom"));
        self.guard.set(true);
        for (preset, item) in self.items.iter() {
            if *preset == matched {
                item.set_active(true);
                break;
            }
        }
        self.guard.set(false);
    }
}

fn update_palette_controls(
    controls: &[(PaletteKey, gtk::ColorButton, gtk::Label)],
    palette: Palette,
) {
    for (key, button, label) in controls {
        let color = palette.get(*key);
        button.set_rgba(&rgba_to_gdk(color));
        label.set_text(&color.to_hex());
    }
}

fn palette_meta(key: PaletteKey) -> (&'static str, &'static str) {
    match key {
        PaletteKey::Base => ("Background", "Dock, bar, panels and window surfaces"),
        PaletteKey::Panel => ("Panel", "Raised tiles, tabs, menus and controls"),
        PaletteKey::Border => ("Border", "Outlines, frames and hairlines"),
        PaletteKey::Text => ("Text", "Primary labels, clock and foreground text"),
        PaletteKey::Muted => ("Muted", "Secondary text, icons and hover tint"),
        PaletteKey::Accent => ("Accent", "Focus, switches and selection"),
        PaletteKey::Secondary => ("Secondary", "Wi-Fi/Bluetooth glyphs and suggested actions"),
        PaletteKey::Highlight => ("Highlight", "Volume glyph and highlighted workspace dot"),
        PaletteKey::Danger => ("Danger", "Shutdown glyph, errors and destructive actions"),
        PaletteKey::Info => ("Info", "Logout glyph"),
        PaletteKey::Active => ("Active", "Active workspace dot and focused-app glow"),
    }
}

fn palette_color_row(
    key: PaletteKey,
    initial: Rgba,
    st: &Rc<RefCell<State>>,
    area: &gtk::DrawingArea,
    config: &Rc<RefCell<Config>>,
    preset_ui: &PresetUi,
) -> (gtk::Box, gtk::ColorButton, gtk::Label) {
    let guard = preset_ui.guard.clone();
    let (title, subtitle) = palette_meta(key);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.set_margin_top(10);
    row.set_margin_bottom(11);
    row.set_margin_start(14);
    row.set_margin_end(14);

    let texts = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let label = gtk::Label::new(Some(title));
    label.set_xalign(0.0);
    label.style_context().add_class("row-title");
    texts.pack_start(&label, false, false, 0);
    let sub = gtk::Label::new(Some(subtitle));
    sub.set_xalign(0.0);
    sub.set_line_wrap(true);
    sub.style_context().add_class("subtitle");
    texts.pack_start(&sub, false, false, 0);
    row.pack_start(&texts, true, true, 0);

    let hex_label = gtk::Label::new(Some(&initial.to_hex()));
    hex_label.set_xalign(1.0);
    hex_label.style_context().add_class("value");
    row.pack_end(&hex_label, false, false, 0);

    let button = gtk::ColorButton::with_rgba(&rgba_to_gdk(initial));
    button.set_use_alpha(false);
    button.set_valign(gtk::Align::Center);
    row.pack_end(&button, false, false, 0);

    {
        let st = st.clone();
        let area = area.clone();
        let config = config.clone();
        let guard = guard.clone();
        let preset_ui = preset_ui.clone();
        let hex_label = hex_label.clone();
        button.connect_color_set(move |button| {
            if guard.get() {
                return;
            }
            let c = button.rgba();
            let new = Rgba {
                r: c.red(),
                g: c.green(),
                b: c.blue(),
                a: 1.0,
            };
            let current = config.borrow().palette.get(key);
            if same_rgb(current, new) {
                return;
            }
            {
                let mut cfg = config.borrow_mut();
                cfg.palette.set(key, new);
                cfg.store();
            }
            hex_label.set_text(&new.to_hex());
            apply_palette(&st, &area, &config);
            let palette = config.borrow().palette;
            preset_ui.sync(palette);
        });
    }

    (row, button, hex_label)
}

fn rgba_to_gdk(color: Rgba) -> gdk::RGBA {
    gdk::RGBA::new(color.r, color.g, color.b, 1.0)
}

fn same_rgb(a: Rgba, b: Rgba) -> bool {
    let byte = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    byte(a.r) == byte(b.r) && byte(a.g) == byte(b.g) && byte(a.b) == byte(b.b)
}

/// Applies the edited palette to the running shell: the dock's own draw state,
/// the bar, the control center's custom tab highlight and all CSS surfaces.
fn apply_palette(st: &Rc<RefCell<State>>, area: &gtk::DrawingArea, config: &Rc<RefCell<Config>>) {
    let (palette, opacity) = {
        let cfg = config.borrow();
        (cfg.palette, cfg.opacity)
    };
    let theme = {
        let mut s = st.borrow_mut();
        let mut theme = s.theme.clone();
        theme.palette = palette;
        let base = palette.base;
        theme.fill_start = Rgba {
            r: base.r,
            g: base.g,
            b: base.b,
            a: theme.fill_start.a,
        };
        theme.fill_end = Rgba {
            r: base.r,
            g: base.g,
            b: base.b,
            a: theme.fill_end.a,
        };
        theme.inner_stroke = Rgba {
            r: base.r,
            g: base.g,
            b: base.b,
            a: theme.inner_stroke.a,
        };
        s.theme = theme.clone();
        theme
    };
    install_css(&theme, opacity);
    area.queue_draw();
    crate::bar::refresh_theme(&theme);
    crate::control::refresh_theme(palette);
    crate::volume_popup::refresh_theme(palette);
}

#[derive(Clone, Copy)]
enum AnimField {
    Hover,
    Zoom,
    Click,
    Bounce,
    Move,
    Glow,
    Hide,
    Fade,
}

/// Bar settings: built-in layout presets at the top, with every individual
/// layout, spacing, size and reserve control under an Advanced disclosure.
fn bar_page(config: &Rc<RefCell<Config>>) -> gtk::ScrolledWindow {
    let (scroll, page) = settings_page();
    let guard = Rc::new(Cell::new(false));
    let initial = BarLayout::from_config(&config.borrow());
    let BarLayout {
        split,
        height,
        radius,
        shadow,
        vertical_gap: vertical,
        horizontal_gap: horizontal,
        reserve,
        reserve_gap,
    } = initial;

    // --- Layout preset dropdown ------------------------------------------
    let preset_menu = gtk::Menu::new();
    theme_menu(&preset_menu);
    let items: Rc<Vec<(Option<BarLayoutPreset>, gtk::RadioMenuItem)>> = Rc::new({
        let mut list = Vec::new();
        let mut first: Option<gtk::RadioMenuItem> = None;
        for preset in BarLayoutPreset::ALL
            .into_iter()
            .map(Some)
            .chain(std::iter::once(None))
        {
            let text = preset.map(BarLayoutPreset::label).unwrap_or("Custom");
            let item = match &first {
                Some(group) => gtk::RadioMenuItem::with_label_from_widget(group, Some(text)),
                None => gtk::RadioMenuItem::with_label(text),
            };
            if first.is_none() {
                first = Some(item.clone());
            }
            preset_menu.append(&item);
            list.push((preset, item));
        }
        list
    });
    let matched = BarLayoutPreset::matching(initial);
    for (preset, item) in items.iter() {
        if *preset == matched {
            item.set_active(true);
            break;
        }
    }
    preset_menu.show_all();
    let current_label = gtk::Label::new(Some(
        matched.map(BarLayoutPreset::label).unwrap_or("Custom"),
    ));
    current_label.set_xalign(1.0);
    let preset_ui = BarPresetUi {
        label: current_label.clone(),
        items: items.clone(),
        guard: guard.clone(),
    };

    let preset_button = gtk::MenuButton::new();
    preset_button.set_use_popover(false);
    preset_button.set_popup(Some(&preset_menu));
    gtk::prelude::MenuButtonExt::set_direction(&preset_button, gtk::ArrowType::Down);
    preset_button.set_valign(gtk::Align::Center);
    preset_button.style_context().add_class("preset-menu");
    let preset_button_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    preset_button_box.pack_start(&current_label, false, false, 0);
    let preset_arrow =
        gtk::Image::from_icon_name(Some("pan-down-symbolic"), gtk::IconSize::Button);
    preset_arrow.style_context().add_class("preset-arrow");
    preset_button_box.pack_start(&preset_arrow, false, false, 0);
    preset_button.add(&preset_button_box);

    let preset_row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    preset_row.set_margin_top(10);
    preset_row.set_margin_bottom(11);
    preset_row.set_margin_start(14);
    preset_row.set_margin_end(14);
    let preset_text = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let preset_title = gtk::Label::new(Some("Layout preset"));
    preset_title.set_xalign(0.0);
    preset_title.style_context().add_class("row-title");
    preset_text.pack_start(&preset_title, false, false, 0);
    let preset_sub = gtk::Label::new(Some("Choose a ready-made bar layout"));
    preset_sub.set_xalign(0.0);
    preset_sub.set_line_wrap(true);
    preset_sub.style_context().add_class("subtitle");
    preset_text.pack_start(&preset_sub, false, false, 0);
    preset_row.pack_start(&preset_text, true, true, 0);
    preset_row.pack_end(&preset_button, false, false, 0);
    page.pack_start(
        &group("BAR", vec![preset_row.upcast()]),
        false,
        false,
        0,
    );

    let sync_ui = {
        let config = config.clone();
        let preset_ui = preset_ui.clone();
        move || {
            let layout = BarLayout::from_config(&config.borrow());
            preset_ui.sync(layout);
        }
    };

    let (split_row, split_switch) = switch_setting(
        "Separated bars",
        "Separate workspace, music, clock and status bars with gaps; off is one full-width bar",
        split,
    );
    {
        let config = config.clone();
        let guard = guard.clone();
        let sync_ui = sync_ui.clone();
        split_switch.connect_state_set(move |_switch, active| {
            if guard.get() {
                return glib::Propagation::Proceed;
            }
            {
                let mut config = config.borrow_mut();
                config.bar_split = Some(active);
                config.store();
            }
            crate::bar::set_split(active);
            sync_ui();
            glib::Propagation::Proceed
        });
    }

    // Height drives every other bar metric: the dots, the glyphs, the clock
    // text and the gaps between them all scale with it.
    let (height_row, height_scale, height_label) = slider_setting(
        "Height",
        Some("Dots, icons and the clock scale with the bar"),
        &format!("{height:.0} px"),
        f64::from(crate::bar::MIN_HEIGHT),
        f64::from(crate::bar::MAX_HEIGHT),
        1.0,
        height,
    );
    {
        let config = config.clone();
        let guard = guard.clone();
        let sync_ui = sync_ui.clone();
        let height_label = height_label.clone();
        height_scale.connect_value_changed(move |scale| {
            if guard.get() {
                return;
            }
            let value = scale.value().round();
            height_label.set_text(&format!("{value:.0} px"));
            {
                let mut config = config.borrow_mut();
                config.bar_height = Some(value);
                config.store();
            }
            crate::bar::set_height(value as i32);
            sync_ui();
        });
    }

    // Warm Moon now draws the bar's rounded corners and its shadow itself, so
    // the radius applies to the fill, the X window shape and the shadow band.
    let (radius_row, radius_scale, radius_label) = slider_setting(
        "Corner radius",
        Some("Rounded corners of the bar and its shadow"),
        &format!("{radius:.0} px"),
        0.0,
        crate::bar::MAX_RADIUS,
        1.0,
        radius,
    );
    {
        let config = config.clone();
        let guard = guard.clone();
        let sync_ui = sync_ui.clone();
        let radius_label = radius_label.clone();
        radius_scale.connect_value_changed(move |scale| {
            if guard.get() {
                return;
            }
            let value = scale.value().round();
            radius_label.set_text(&format!("{value:.0} px"));
            {
                let mut config = config.borrow_mut();
                config.bar_radius = Some(value);
                config.store();
            }
            crate::bar::set_radius(value);
            sync_ui();
        });
    }

    let (shadow_row, shadow_switch) = switch_setting(
        "Shadow",
        "Draw the bar's drop shadow below and to the right",
        shadow,
    );
    {
        let config = config.clone();
        let guard = guard.clone();
        let sync_ui = sync_ui.clone();
        shadow_switch.connect_state_set(move |_switch, active| {
            if guard.get() {
                return glib::Propagation::Proceed;
            }
            {
                let mut config = config.borrow_mut();
                config.bar_shadow = Some(active);
                config.store();
            }
            crate::bar::set_shadow(active);
            sync_ui();
            glib::Propagation::Proceed
        });
    }

    let (reserve_gap_row, reserve_gap_scale, reserve_gap_label) = slider_setting(
        "Reserve gap",
        Some("Extra space below the bar that maximised windows leave"),
        &format!("{reserve_gap:.0} px"),
        0.0,
        100.0,
        1.0,
        reserve_gap,
    );
    reserve_gap_scale.set_sensitive(reserve);
    {
        let config = config.clone();
        let guard = guard.clone();
        let sync_ui = sync_ui.clone();
        let reserve_gap_label = reserve_gap_label.clone();
        reserve_gap_scale.connect_value_changed(move |scale| {
            if guard.get() {
                return;
            }
            let value = scale.value().round();
            reserve_gap_label.set_text(&format!("{value:.0} px"));
            {
                let mut config = config.borrow_mut();
                config.bar_reserve_gap = Some(value);
                config.store();
            }
            crate::bar::set_reserve_gap(value as i32);
            sync_ui();
        });
    }

    let (reserve_row, reserve_switch) = switch_setting(
        "Reserve screen space",
        "Keep maximised windows below the bar",
        reserve,
    );
    {
        let config = config.clone();
        let guard = guard.clone();
        let sync_ui = sync_ui.clone();
        let reserve_gap_scale = reserve_gap_scale.clone();
        reserve_switch.connect_state_set(move |_switch, active| {
            if guard.get() {
                return glib::Propagation::Proceed;
            }
            {
                let mut config = config.borrow_mut();
                config.bar_reserve = Some(active);
                config.store();
            }
            reserve_gap_scale.set_sensitive(active);
            crate::bar::set_reserve(active);
            sync_ui();
            glib::Propagation::Proceed
        });
    }

    let (vertical_row, vertical_scale, vertical_label) = slider_setting(
        "Vertical gap",
        Some("Space between the bar and the top screen edge"),
        &format!("{vertical:.0} px"),
        0.0,
        60.0,
        1.0,
        vertical,
    );
    {
        let config = config.clone();
        let guard = guard.clone();
        let sync_ui = sync_ui.clone();
        let vertical_label = vertical_label.clone();
        vertical_scale.connect_value_changed(move |scale| {
            if guard.get() {
                return;
            }
            let value = scale.value().round();
            vertical_label.set_text(&format!("{value:.0} px"));
            let horizontal = {
                let mut config = config.borrow_mut();
                config.bar_vertical_gap = Some(value);
                config.store();
                config.bar_horizontal_gap.unwrap_or(0.0).round().max(0.0)
            };
            crate::bar::set_gaps(value as i32, horizontal as i32);
            sync_ui();
        });
    }

    let (horizontal_row, horizontal_scale, horizontal_label) = slider_setting(
        "Horizontal gap",
        Some("Space between the bar and the left and right screen edges"),
        &format!("{horizontal:.0} px"),
        0.0,
        60.0,
        1.0,
        horizontal,
    );
    {
        let config = config.clone();
        let guard = guard.clone();
        let sync_ui = sync_ui.clone();
        let horizontal_label = horizontal_label.clone();
        horizontal_scale.connect_value_changed(move |scale| {
            if guard.get() {
                return;
            }
            let value = scale.value().round();
            horizontal_label.set_text(&format!("{value:.0} px"));
            let vertical = {
                let mut config = config.borrow_mut();
                config.bar_horizontal_gap = Some(value);
                config.store();
                config.bar_vertical_gap.unwrap_or(0.0).round().max(0.0)
            };
            crate::bar::set_gaps(vertical as i32, value as i32);
            sync_ui();
        });
    }

    // --- Advanced bar details --------------------------------------------
    let details = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let all_rows: [gtk::Box; 8] = [
        split_row,
        height_row,
        radius_row,
        shadow_row,
        vertical_row,
        horizontal_row,
        reserve_row,
        reserve_gap_row,
    ];
    for (index, row) in all_rows.into_iter().enumerate() {
        if index > 0 {
            details.pack_start(&hairline(), false, false, 0);
        }
        details.pack_start(&row, false, false, 0);
    }

    let advanced_card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    advanced_card.style_context().add_class("group");
    let advanced_button = gtk::Button::new();
    advanced_button.style_context().add_class("advanced-toggle");
    let advanced_line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    advanced_line.set_margin_top(10);
    advanced_line.set_margin_bottom(11);
    advanced_line.set_margin_start(14);
    advanced_line.set_margin_end(14);
    let advanced_text = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let advanced_title = gtk::Label::new(Some("Advanced"));
    advanced_title.set_xalign(0.0);
    advanced_title.style_context().add_class("row-title");
    advanced_text.pack_start(&advanced_title, false, false, 0);
    let advanced_sub =
        gtk::Label::new(Some("Adjust split, size, spacing, corners and screen space"));
    advanced_sub.set_xalign(0.0);
    advanced_sub.set_line_wrap(true);
    advanced_sub.style_context().add_class("subtitle");
    advanced_text.pack_start(&advanced_sub, false, false, 0);
    advanced_line.pack_start(&advanced_text, true, true, 0);
    let advanced_arrow =
        gtk::Image::from_icon_name(Some("pan-end-symbolic"), gtk::IconSize::Button);
    advanced_arrow.set_valign(gtk::Align::Center);
    advanced_arrow.style_context().add_class("advanced-chevron");
    advanced_line.pack_end(&advanced_arrow, false, false, 0);
    advanced_button.add(&advanced_line);

    let revealer = gtk::Revealer::new();
    revealer.set_transition_type(gtk::RevealerTransitionType::SlideDown);
    revealer.set_transition_duration(180);
    revealer.set_reveal_child(false);
    revealer.add(&details);

    let expanded = Rc::new(Cell::new(false));
    {
        let revealer = revealer.clone();
        let advanced_arrow = advanced_arrow.clone();
        let expanded = expanded.clone();
        advanced_button.connect_clicked(move |_| {
            let open = !expanded.get();
            expanded.set(open);
            revealer.set_reveal_child(open);
            advanced_arrow.set_from_icon_name(
                Some(if open {
                    "pan-down-symbolic"
                } else {
                    "pan-end-symbolic"
                }),
                gtk::IconSize::Button,
            );
        });
    }

    advanced_card.pack_start(&advanced_button, false, false, 0);
    advanced_card.pack_start(&revealer, false, false, 0);
    let advanced_wrapper = gtk::Box::new(gtk::Orientation::Vertical, 0);
    advanced_wrapper.set_margin_bottom(20);
    advanced_wrapper.pack_start(&group_title("BAR DETAILS"), false, false, 0);
    advanced_wrapper.pack_start(&advanced_card, false, false, 0);
    page.pack_start(&advanced_wrapper, false, false, 0);

    // Preset handlers update every control and apply the full layout live.
    for (preset, item) in items.iter() {
        let preset = *preset;
        let config = config.clone();
        let preset_ui = preset_ui.clone();
        let split_switch = split_switch.clone();
        let height_scale = height_scale.clone();
        let height_label = height_label.clone();
        let radius_scale = radius_scale.clone();
        let radius_label = radius_label.clone();
        let shadow_switch = shadow_switch.clone();
        let reserve_switch = reserve_switch.clone();
        let reserve_gap_scale = reserve_gap_scale.clone();
        let reserve_gap_label = reserve_gap_label.clone();
        let vertical_scale = vertical_scale.clone();
        let vertical_label = vertical_label.clone();
        let horizontal_scale = horizontal_scale.clone();
        let horizontal_label = horizontal_label.clone();
        item.connect_toggled(move |item| {
            if preset_ui.guard.get() || !item.is_active() {
                return;
            }
            match preset {
                Some(preset) => {
                    let layout = preset.layout();
                    {
                        let mut cfg = config.borrow_mut();
                        layout.apply_to(&mut cfg);
                        cfg.store();
                    }
                    crate::bar::set_height(layout.height as i32);
                    crate::bar::set_shadow(layout.shadow);
                    crate::bar::set_reserve(layout.reserve);
                    crate::bar::set_reserve_gap(layout.reserve_gap as i32);
                    crate::bar::set_split(layout.split);
                    crate::bar::set_radius(layout.radius);
                    crate::bar::set_gaps(layout.vertical_gap as i32, layout.horizontal_gap as i32);

                    preset_ui.guard.set(true);
                    split_switch.set_active(layout.split);
                    shadow_switch.set_active(layout.shadow);
                    reserve_switch.set_active(layout.reserve);
                    height_scale.set_value(layout.height);
                    height_label.set_text(&format!("{:.0} px", layout.height));
                    radius_scale.set_value(layout.radius);
                    radius_label.set_text(&format!("{:.0} px", layout.radius));
                    vertical_scale.set_value(layout.vertical_gap);
                    vertical_label.set_text(&format!("{:.0} px", layout.vertical_gap));
                    horizontal_scale.set_value(layout.horizontal_gap);
                    horizontal_label.set_text(&format!("{:.0} px", layout.horizontal_gap));
                    reserve_gap_scale.set_value(layout.reserve_gap);
                    reserve_gap_label.set_text(&format!("{:.0} px", layout.reserve_gap));
                    reserve_gap_scale.set_sensitive(layout.reserve);
                    preset_ui.guard.set(false);
                    preset_ui.label.set_text(preset.label());
                }
                None => {
                    let layout = BarLayout::from_config(&config.borrow());
                    if BarLayoutPreset::matching(layout).is_some() {
                        // Clicking "Custom" while a preset is active snaps
                        // back to that preset.
                        preset_ui.sync(layout);
                    } else {
                        preset_ui.guard.set(true);
                        preset_ui.label.set_text("Custom");
                        preset_ui.guard.set(false);
                    }
                }
            }
        });
    }

    page.pack_start(
        &muted_label(
            "Presets apply live across the bar. Expand Advanced to tune the \
             split pills, height, corners, shadow, edge gaps and reserved \
             screen space individually; changing any of them switches the \
             preset to Custom. Reserve gap adds space below the bar that \
             maximised windows leave, using an EWMH strut.",
        ),
        false,
        false,
        0,
    );

    scroll
}

#[derive(Clone)]
struct BarPresetUi {
    label: gtk::Label,
    items: Rc<Vec<(Option<BarLayoutPreset>, gtk::RadioMenuItem)>>,
    guard: Rc<Cell<bool>>,
}

impl BarPresetUi {
    /// Reflects the current bar layout as a matching preset (or Custom)
    /// without firing the menu handlers.
    fn sync(&self, layout: BarLayout) {
        let matched = BarLayoutPreset::matching(layout);
        self.label
            .set_text(matched.map(BarLayoutPreset::label).unwrap_or("Custom"));
        self.guard.set(true);
        for (preset, item) in self.items.iter() {
            if *preset == matched {
                item.set_active(true);
                break;
            }
        }
        self.guard.set(false);
    }
}

fn animation_page(
    st: &Rc<RefCell<State>>,
    area: &gtk::DrawingArea,
    config: &Rc<RefCell<Config>>,
) -> gtk::ScrolledWindow {
    let (scroll, page) = settings_page();

    let (hover, zoom, click, bounce, movement, glow, hide, fade) = {
        let s = st.borrow();
        (
            s.theme.hover_time,
            s.theme.zoom_time,
            s.theme.click_time,
            s.theme.launch_bounce_time,
            s.theme.item_move_time,
            s.theme.glow_time,
            s.theme.hide_time,
            s.theme.fade_time,
        )
    };

    let interaction = vec![
        duration_row(
            st, area, config, AnimField::Hover,
            "Hover", "Icon lighten when the pointer enters",
            hover, 0.0, 600.0, 10.0,
        )
        .upcast(),
        duration_row(
            st, area, config, AnimField::Zoom,
            "Zoom", "Icon spread when the pointer enters",
            zoom, 0.0, 600.0, 10.0,
        )
        .upcast(),
        duration_row(
            st, area, config, AnimField::Click,
            "Click", "Darken flash when an icon is clicked",
            click, 0.0, 1000.0, 10.0,
        )
        .upcast(),
    ];
    page.pack_start(&group("INTERACTION", interaction), false, false, 0);

    let motion = vec![
        duration_row(
            st, area, config, AnimField::Bounce,
            "Launch bounce", "Bounce when an application starts",
            bounce, 0.0, 2000.0, 25.0,
        )
        .upcast(),
        duration_row(
            st, area, config, AnimField::Move,
            "Item move", "Slide when items are added or removed",
            movement, 0.0, 1200.0, 10.0,
        )
        .upcast(),
        duration_row(
            st, area, config, AnimField::Glow,
            "Focus glow", "Fade of the active-application glow",
            glow, 0.0, 2000.0, 25.0,
        )
        .upcast(),
    ];
    page.pack_start(&group("MOTION", motion), false, false, 0);

    let autohide = vec![
        duration_row(
            st, area, config, AnimField::Hide,
            "Hide", "Time to slide the dock away",
            hide, 0.0, 1000.0, 10.0,
        )
        .upcast(),
        duration_row(
            st, area, config, AnimField::Fade,
            "Fade", "Time to fade the dock out",
            fade, 0.0, 1000.0, 10.0,
        )
        .upcast(),
    ];
    page.pack_start(&group("AUTO-HIDE", autohide), false, false, 0);
    page.pack_start(
        &muted_label("Animation durations are applied live."),
        false,
        false,
        0,
    );

    scroll
}

#[allow(clippy::too_many_arguments)]
fn duration_row(
    st: &Rc<RefCell<State>>,
    area: &gtk::DrawingArea,
    config: &Rc<RefCell<Config>>,
    field: AnimField,
    title: &str,
    subtitle: &str,
    value: i32,
    min: f64,
    max: f64,
    step: f64,
) -> gtk::Box {
    let (row, scale, value_label) = slider_setting(
        title,
        Some(subtitle),
        &format!("{value} ms"),
        min,
        max,
        step,
        value as f64,
    );

    let st = st.clone();
    let area = area.clone();
    let config = config.clone();
    scale.connect_value_changed(move |scale| {
        let value = scale.value().round() as i32;
        value_label.set_text(&format!("{value} ms"));
        {
            let mut s = st.borrow_mut();
            let theme = &mut s.theme;
            match field {
                AnimField::Hover => theme.hover_time = value,
                AnimField::Zoom => theme.zoom_time = value,
                AnimField::Click => theme.click_time = value,
                AnimField::Bounce => theme.launch_bounce_time = value,
                AnimField::Move => theme.item_move_time = value,
                AnimField::Glow => theme.glow_time = value,
                AnimField::Hide => theme.hide_time = value,
                AnimField::Fade => theme.fade_time = value,
            }
        }
        area.queue_draw();
        let mut config = config.borrow_mut();
        match field {
            AnimField::Hover => config.hover_time = Some(value as f64),
            AnimField::Zoom => config.zoom_time = Some(value as f64),
            AnimField::Click => config.click_time = Some(value as f64),
            AnimField::Bounce => config.bounce_time = Some(value as f64),
            AnimField::Move => config.move_time = Some(value as f64),
            AnimField::Glow => config.glow_time = Some(value as f64),
            AnimField::Hide => config.hide_time = Some(value as f64),
            AnimField::Fade => config.fade_time = Some(value as f64),
        }
        config.store();
    });

    row
}

fn settings_page() -> (gtk::ScrolledWindow, gtk::Box) {
    let scroll = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.style_context().add_class("settings-page");

    let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    page.set_margin_start(24);
    page.set_margin_end(24);
    page.set_margin_top(20);
    page.set_margin_bottom(20);
    scroll.add(&page);

    (scroll, page)
}

fn group_title(title: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(title));
    label.set_xalign(0.0);
    label.set_margin_start(4);
    label.set_margin_bottom(6);
    label.style_context().add_class("group-title");
    label
}

fn group(title: &str, rows: Vec<gtk::Widget>) -> gtk::Box {
    let wrapper = gtk::Box::new(gtk::Orientation::Vertical, 0);
    wrapper.set_margin_bottom(20);
    wrapper.pack_start(&group_title(title), false, false, 0);

    let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    card.style_context().add_class("group");
    for (index, row) in rows.into_iter().enumerate() {
        if index > 0 {
            card.pack_start(&hairline(), false, false, 0);
        }
        card.pack_start(&row, false, false, 0);
    }
    wrapper.pack_start(&card, false, false, 0);
    wrapper
}

fn hairline() -> gtk::Separator {
    let line = gtk::Separator::new(gtk::Orientation::Horizontal);
    line.style_context().add_class("hairline");
    line
}

fn muted_label(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_line_wrap(true);
    label.set_margin_start(4);
    label.set_margin_end(4);
    label.set_margin_bottom(8);
    label.style_context().add_class("muted");
    label
}

/// Label + value + full-width slider, used by the App and Animation pages.
fn switch_setting(title: &str, subtitle: &str, active: bool) -> (gtk::Box, gtk::Switch) {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.set_margin_top(10);
    row.set_margin_bottom(11);
    row.set_margin_start(14);
    row.set_margin_end(14);

    let texts = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let label = gtk::Label::new(Some(title));
    label.set_xalign(0.0);
    label.style_context().add_class("row-title");
    texts.pack_start(&label, false, false, 0);

    let sub = gtk::Label::new(Some(subtitle));
    sub.set_xalign(0.0);
    sub.set_line_wrap(true);
    sub.style_context().add_class("subtitle");
    texts.pack_start(&sub, false, false, 0);
    row.pack_start(&texts, true, true, 0);

    let switch = gtk::Switch::new();
    switch.set_active(active);
    switch.set_valign(gtk::Align::Center);
    row.pack_end(&switch, false, false, 0);
    (row, switch)
}

fn slider_setting(
    title: &str,
    subtitle: Option<&str>,
    value_text: &str,
    min: f64,
    max: f64,
    step: f64,
    value: f64,
) -> (gtk::Box, gtk::Scale, gtk::Label) {
    let row = gtk::Box::new(gtk::Orientation::Vertical, 4);
    row.set_margin_top(10);
    row.set_margin_bottom(11);
    row.set_margin_start(14);
    row.set_margin_end(14);

    let top = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let label = gtk::Label::new(Some(title));
    label.set_xalign(0.0);
    label.style_context().add_class("row-title");
    top.pack_start(&label, true, true, 0);

    let value_label = gtk::Label::new(Some(value_text));
    value_label.set_xalign(1.0);
    value_label.style_context().add_class("value");
    top.pack_end(&value_label, false, false, 0);
    row.pack_start(&top, false, false, 0);

    if let Some(subtitle) = subtitle {
        let sub = gtk::Label::new(Some(subtitle));
        sub.set_xalign(0.0);
        sub.set_line_wrap(true);
        sub.style_context().add_class("subtitle");
        row.pack_start(&sub, false, false, 0);
    }

    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, min, max, step);
    scale.set_draw_value(false);
    scale.set_hexpand(true);
    scale.set_value(value);
    scale.set_margin_top(4);
    row.pack_start(&scale, false, false, 0);

    (row, scale, value_label)
}

/// Opens (or raises) the application picker.
fn open_picker(st: Rc<RefCell<State>>) {
    if let Some(window) = PICKER_WINDOW.with(|slot| slot.borrow().clone()) {
        window.present();
        return;
    }

    let window = build_picker(&st);
    PICKER_WINDOW.with(|slot| *slot.borrow_mut() = Some(window.clone()));
    window.connect_destroy(|_| PICKER_WINDOW.with(|slot| *slot.borrow_mut() = None));
    window.show_all();
    window.present();
}

fn build_picker(st: &Rc<RefCell<State>>) -> gtk::Window {
    let window = themed_window("Warm Moon — Add Application");
    window.set_default_size(400, 520);

    let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    card.style_context().add_class("warm-moon-card");
    window.add(&card);

    let search = gtk::Entry::new();
    search.set_placeholder_text(Some("Search applications…"));
    search.set_margin_top(12);
    search.set_margin_start(20);
    search.set_margin_end(20);
    search.set_margin_bottom(8);
    card.pack_start(&search, false, false, 0);

    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::Single);
    list.style_context().add_class("app-list");

    let scroll = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.set_margin_start(12);
    scroll.set_margin_end(12);
    scroll.set_margin_bottom(16);
    scroll.add(&list);
    card.pack_start(&scroll, true, true, 0);

    let apps = Rc::new(st.borrow().catalog.applications());
    let pinned: Vec<std::path::PathBuf> = {
        let s = st.borrow();
        let count = s.pinned_len.min(s.items.len());
        s.items[..count]
            .iter()
            .map(|item| item.launcher.desktop_path.clone())
            .collect()
    };

    let mut rows: Vec<(gtk::ListBoxRow, String)> = Vec::new();
    for app in apps.iter() {
        let added = pinned.contains(&app.desktop_path);
        let row = picker_row(app, added);
        rows.push((row.clone(), search_key(app)));
        list.add(&row);
    }

    // Activate a row to pin that application.
    {
        let apps = apps.clone();
        let st = st.clone();
        let window = window.clone();
        list.connect_row_activated(move |_, row| {
            let index = row.index();
            if index < 0 {
                return;
            }
            let Some(app) = apps.get(index as usize) else {
                return;
            };
            let (name, settings) = {
                let s = st.borrow();
                (s.name.clone(), s.prefs.settings.clone())
            };
            if window::add_launcher_to_dock(&name, app, &settings) {
                window.close();
            }
        });
    }

    // Live filter.
    {
        let rows = rows.clone();
        search.connect_changed(move |entry| {
            let query = entry.text().to_lowercase();
            for (row, key) in &rows {
                row.set_visible(query.is_empty() || key.contains(&query));
            }
        });
    }

    close_on_escape(&window);
    window
}

fn picker_row(app: &Launcher, added: bool) -> gtk::ListBoxRow {
    let row = gtk::ListBoxRow::new();
    row.set_activatable(!added);

    let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    line.set_margin_top(6);
    line.set_margin_bottom(6);
    line.set_margin_start(8);
    line.set_margin_end(8);

    if let Some(pixbuf) = load_icon(&app.icon_name, 28) {
        line.pack_start(&gtk::Image::from_pixbuf(Some(&pixbuf)), false, false, 0);
    }

    let label = gtk::Label::new(Some(&app.name));
    label.set_xalign(0.0);
    label.set_ellipsize(pango::EllipsizeMode::End);
    line.pack_start(&label, true, true, 0);

    if added {
        let tag = gtk::Label::new(Some("Added"));
        tag.style_context().add_class("muted");
        line.pack_end(&tag, false, false, 0);
    }

    row.add(&line);
    row
}

fn fill_app_list(list: &gtk::ListBox, st: &Rc<RefCell<State>>) {
    for child in list.children() {
        list.remove(&child);
    }

    let entries: Vec<(usize, String, String)> = {
        let s = st.borrow();
        let count = s.pinned_len.min(s.items.len());
        s.items[..count]
            .iter()
            .enumerate()
            .map(|(index, item)| {
                (
                    index,
                    item.launcher.name.clone(),
                    item.launcher.icon_name.clone(),
                )
            })
            .collect()
    };

    if entries.is_empty() {
        let empty = gtk::Label::new(Some("No applications pinned yet."));
        empty.set_xalign(0.0);
        empty.set_margin_top(8);
        empty.style_context().add_class("muted");
        list.add(&empty);
        list.show_all();
        return;
    }

    for (index, name, icon_name) in entries {
        let row = gtk::ListBoxRow::new();
        row.set_activatable(false);

        let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        line.set_margin_top(5);
        line.set_margin_bottom(5);
        line.set_margin_start(8);
        line.set_margin_end(4);

        if let Some(pixbuf) = load_icon(&icon_name, 24) {
            line.pack_start(&gtk::Image::from_pixbuf(Some(&pixbuf)), false, false, 0);
        }

        let label = gtk::Label::new(Some(&name));
        label.set_xalign(0.0);
        label.set_ellipsize(pango::EllipsizeMode::End);
        line.pack_start(&label, true, true, 0);

        let remove = gtk::Button::with_label("Remove");
        remove.style_context().add_class("flat");
        remove.style_context().add_class("destructive");
        {
            let st = st.clone();
            let list = list.clone();
            remove.connect_clicked(move |_| {
                window::remove_item(&st, index);
                fill_app_list(&list, &st);
            });
        }
        line.pack_end(&remove, false, false, 0);

        row.add(&line);
        list.add(&row);
    }
    list.show_all();
}

fn themed_window(title: &str) -> gtk::Window {
    let window = gtk::Window::new(gtk::WindowType::Toplevel);
    window.set_title(title);
    window.set_resizable(false);
    window.set_position(gtk::WindowPosition::Center);
    window.set_app_paintable(true);
    window.style_context().add_class("warm-moon-settings");
    if let Some(screen) = gtk::prelude::WidgetExt::screen(&window) {
        if let Some(visual) = screen.rgba_visual() {
            window.set_visual(Some(&visual));
        }
    }

    // A normal client-side title bar: GTK makes it draggable and supplies the
    // close button, while the CSS below paints it with the dock's colours.
    let bar = gtk::HeaderBar::new();
    bar.set_show_close_button(true);
    bar.style_context().add_class("warm-moon-titlebar");
    let label = gtk::Label::new(Some(title));
    label.style_context().add_class("titlebar-title");
    bar.set_custom_title(Some(&label));
    window.set_titlebar(Some(&bar));

    window.connect_size_allocate(|window, _| apply_window_shape(window));
    window.connect_map(|window| apply_window_shape(window));
    window
}

fn close_on_escape(window: &gtk::Window) {
    let target = window.clone();
    window.connect_key_press_event(move |_, ev| {
        if ev.keyval() == gdk::keys::constants::Escape {
            target.close();
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
}

/// Search key for the picker: name plus desktop id, punctuation-insensitive.
fn search_key(app: &Launcher) -> String {
    format!("{} {}", app.name, app.desktop_id).to_lowercase()
}

fn css_rgba(color: Rgba, alpha: f64) -> String {
    format!(
        "rgba({}, {}, {}, {:.3})",
        (color.r * 255.0).round() as i32,
        (color.g * 255.0).round() as i32,
        (color.b * 255.0).round() as i32,
        alpha.clamp(0.0, 1.0)
    )
}

fn mix(a: Rgba, b: Rgba, amount: f64) -> Rgba {
    Rgba {
        r: a.r + (b.r - a.r) * amount,
        g: a.g + (b.g - a.g) * amount,
        b: a.b + (b.b - a.b) * amount,
        a: a.a + (b.a - a.a) * amount,
    }
}

fn build_css(theme: &DockTheme, opacity: f64) -> String {
    // The settings surface uses the dock's fill colour at the same effective
    // alpha as the dock, so picom blurs both windows identically.
    let palette = theme.palette;
    let alpha = theme.fill_end.a.min(opacity).clamp(0.0, 1.0);
    let surface = css_rgba(theme.fill_end, alpha);
    let base = Rgba {
        a: 1.0,
        ..palette.base
    };
    let panel = css_rgba(palette.panel, (alpha + 0.2).min(1.0));
    // Popup menus share the raised panel surface, translucent like the
    // settings cards and control-center tiles.
    let menu_panel = css_rgba(palette.panel, (alpha + 0.2).min(1.0));
    let border = Rgba {
        a: 0.35,
        ..palette.border
    };
    // Match the dock's own outline: a LineWidth=0 theme has no border at all.
    let line = theme.line_width.max(0);
    let frame_width = format!("{line}px");
    let frame_border = if line > 0 {
        css_rgba(palette.border, 1.0)
    } else {
        "transparent".to_string()
    };
    let hover = css_rgba(palette.accent, 0.18);
    let hover_soft = css_rgba(palette.accent, 0.10);
    let text = css_rgba(palette.text, 1.0);
    let muted = css_rgba(palette.muted, 1.0);
    let accent = css_rgba(palette.accent, 1.0);
    // The suggested action (Restart Dock) uses the secondary accent.
    let secondary = css_rgba(palette.secondary, 1.0);
    let secondary_hover = css_rgba(mix(palette.secondary, palette.text, 0.12), 1.0);
    // Control center surfaces: the quick toggles highlight in accent when on,
    // while rows sit on the same raised panel as the settings groups.
    let on_bg = css_rgba(mix(base, palette.accent, 0.22), (alpha + 0.25).min(0.95));
    let on_hover = css_rgba(mix(base, palette.accent, 0.30), (alpha + 0.28).min(0.98));
    let row_hover = css_rgba(mix(base, palette.text, 0.13), (alpha + 0.25).min(0.95));
    // List rows use the panel tint at interaction-dependent opacity: subtle on
    // hover, strong when clicked, medium while a network's password field is
    // open, and an accent-tinted fill for the connected row.
    let row_tint = palette.panel;
    let row_hover_bg = css_rgba(palette.accent, 0.08);
    let row_selected_bg = css_rgba(row_tint, 0.50);
    let row_clicked_bg = css_rgba(row_tint, 0.80);
    let row_expanded_bg = css_rgba(palette.accent, 0.10);
    let row_connected_bg = css_rgba(palette.accent, 0.20);
    let scrollbar = css_rgba(palette.muted, 0.45);
    let danger = css_rgba(palette.danger, 1.0);
    let danger_border = css_rgba(palette.danger, 0.45);
    let danger_soft = css_rgba(palette.danger, 0.15);
    // Keep the settings surface's corners in step with the dock.
    let radius = theme.top_roundness.max(0);
    let menu_radius = MENU_RADIUS.round() as i32;

    format!(
        r#"
window.warm-moon-settings,
window.warm-moon-settings.background {{
    background-color: transparent;
    background-image: none;
}}
window.warm-moon-settings decoration {{
    background-color: transparent;
    border-radius: {radius}px;
    box-shadow: none;
    margin: 0;
}}
window.warm-moon-settings > box {{
    background-color: transparent;
}}
headerbar.warm-moon-titlebar {{
    background-image: none;
    background-color: {surface};
    border: {frame_width} solid {frame_border};
    border-radius: {radius}px {radius}px 0 0;
    box-shadow: none;
    min-height: 38px;
    padding: 2px 8px;
    color: {text};
}}
headerbar.warm-moon-titlebar:backdrop {{
    background-color: {surface};
}}
headerbar.warm-moon-titlebar label.titlebar-title {{
    color: {text};
    font-weight: 700;
    font-size: 105%;
}}
headerbar.warm-moon-titlebar button {{
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    color: {text};
    padding: 4px;
}}
headerbar.warm-moon-titlebar button:hover {{
    background-color: {hover};
}}
window.warm-moon-settings .warm-moon-card {{
    background-color: {surface};
    border: {frame_width} solid {frame_border};
    border-top-width: 0;
    border-radius: 0 0 {radius}px {radius}px;
}}
window.warm-moon-settings .settings-body,
window.warm-moon-settings stack {{
    background-color: transparent;
    background-image: none;
}}
/* The whole settings window is one flat surface: the sidebar, pages, groups
   and rows do not paint their own backgrounds on top of it. */
window.warm-moon-settings scrolledwindow.settings-page,
window.warm-moon-settings scrolledwindow.settings-page viewport,
window.warm-moon-settings scrolledwindow.settings-page > box {{
    background-image: none;
    background-color: transparent;
}}
window.warm-moon-settings scrolledwindow.settings-page {{
    border-radius: 0 0 {radius}px 0;
}}
window.warm-moon-settings .sidebar-pane {{
    background-color: transparent;
    border-right: 1px solid {border};
    border-radius: 0 0 0 {radius}px;
}}
window.warm-moon-settings list.sidebar {{
    background-color: transparent;
    padding: 10px 8px;
}}
window.warm-moon-settings list.sidebar row {{
    background-color: transparent;
    border-radius: 8px;
    padding: 0;
}}
window.warm-moon-settings list.sidebar row:hover {{
    background-color: {hover_soft};
}}
window.warm-moon-settings list.sidebar row:selected {{
    background-color: {hover};
}}
/* Section headings are not pages: no hover tint, and tighter than a row. */
window.warm-moon-settings list.sidebar row.sidebar-section,
window.warm-moon-settings list.sidebar row.sidebar-section:hover,
window.warm-moon-settings list.sidebar row.sidebar-section:selected {{
    background-color: transparent;
}}
window.warm-moon-settings list.sidebar row.sidebar-section label.sidebar-header {{
    color: {muted};
    font-size: 80%;
    font-weight: 700;
    letter-spacing: 1px;
}}
window.warm-moon-settings .group {{
    background-color: transparent;
    background-image: none;
    box-shadow: none;
}}
window.warm-moon-settings label.group-title {{
    color: {muted};
    font-size: 82%;
    font-weight: 700;
    letter-spacing: 0.5px;
}}
window.warm-moon-settings label.row-title {{
    font-weight: 500;
}}
window.warm-moon-settings label.subtitle {{
    color: {muted};
    font-size: 88%;
}}
window.warm-moon-settings label.value {{
    color: {muted};
    font-size: 92%;
}}
window.warm-moon-settings switch {{
    background-image: none;
    background-color: transparent;
    border: 1px solid {border};
}}
window.warm-moon-settings switch:checked {{
    background-color: {accent};
    border-color: {accent};
}}
window.warm-moon-settings switch slider {{
    background-image: none;
    background-color: {text};
}}
window.warm-moon-settings .hairline {{
    background-color: {border};
    min-height: 1px;
    margin-left: 14px;
}}
window.warm-moon-settings button.add-application {{
    background-image: none;
    background-color: transparent;
    border: none;
    border-radius: 0;
    box-shadow: none;
    color: {accent};
    padding: 12px 14px;
    font-weight: 500;
}}
window.warm-moon-settings button.add-application:hover {{
    background-color: {hover};
}}
window.warm-moon-settings button.destructive {{
    color: {danger};
}}
window.warm-moon-settings button.destructive:hover {{
    background-color: {danger_soft};
}}
window.warm-moon-settings label {{
    color: {text};
}}
window.warm-moon-settings label.title {{
    font-size: 145%;
    font-weight: 700;
}}
window.warm-moon-settings label.section-title {{
    font-size: 88%;
    font-weight: 700;
    color: {muted};
    letter-spacing: 1px;
}}
window.warm-moon-settings label.muted {{
    color: {muted};
    font-size: 90%;
}}
window.warm-moon-settings button {{
    background-image: none;
    background-color: transparent;
    border: 1px solid {border};
    border-radius: 9px;
    color: {text};
    padding: 7px 13px;
    box-shadow: none;
    text-shadow: none;
}}
window.warm-moon-settings button:hover {{
    background-color: {hover};
}}
window.warm-moon-settings button:active,
window.warm-moon-settings button:checked {{
    background-color: {accent};
    color: {base};
}}
window.warm-moon-settings button.suggested {{
    background-color: {secondary};
    border-color: {secondary};
    color: {base};
    font-weight: 600;
}}
window.warm-moon-settings button.suggested:hover {{
    background-color: {secondary_hover};
}}
window.warm-moon-settings .preset-menu,
window.warm-moon-settings .preset-menu button {{
    background-image: none;
    background-color: transparent;
    border: 1px solid {border};
    border-radius: 9px;
    box-shadow: none;
    color: {text};
    padding: 5px 10px;
    text-shadow: none;
}}
window.warm-moon-settings .preset-menu:hover,
window.warm-moon-settings .preset-menu button:hover {{
    background-color: {hover};
}}
window.warm-moon-settings .preset-menu:active,
window.warm-moon-settings .preset-menu:checked,
window.warm-moon-settings .preset-menu button:active,
window.warm-moon-settings .preset-menu button:checked {{
    background-color: {hover};
    color: {text};
}}
window.warm-moon-settings .preset-arrow {{
    color: {muted};
}}
window.warm-moon-settings button.advanced-toggle {{
    background-image: none;
    background-color: transparent;
    border: none;
    border-radius: 8px;
    box-shadow: none;
    color: {text};
    padding: 0;
    text-shadow: none;
}}
window.warm-moon-settings button.advanced-toggle:hover {{
    background-color: {hover_soft};
}}
window.warm-moon-settings button.advanced-toggle:active,
window.warm-moon-settings button.advanced-toggle:checked {{
    background-color: {hover_soft};
    color: {text};
}}
window.warm-moon-settings .advanced-chevron {{
    color: {muted};
}}
window.warm-moon-settings button.flat {{
    background-color: transparent;
    border-color: transparent;
    padding: 4px 9px;
}}
window.warm-moon-settings button.flat:hover {{
    background-color: {hover};
}}
window.warm-moon-settings entry {{
    background-image: none;
    background-color: transparent;
    border: 1px solid {border};
    border-radius: 9px;
    color: {text};
    padding: 7px 11px;
    caret-color: {accent};
    box-shadow: none;
}}
window.warm-moon-settings entry selection {{
    background-color: {accent};
    color: {base};
}}
window.warm-moon-settings list,
window.warm-moon-settings listbox {{
    background-color: transparent;
}}
window.warm-moon-settings row {{
    background-color: transparent;
    border-radius: 8px;
    padding: 1px;
}}
window.warm-moon-settings row:hover {{
    background-color: {hover};
}}
window.warm-moon-settings row:selected {{
    background-color: {hover};
}}
window.warm-moon-settings scrolledwindow {{
    border: none;
    background-color: transparent;
}}
window.warm-moon-settings scrollbar {{
    background-color: transparent;
}}
window.warm-moon-settings scale trough {{
    background-color: transparent;
    border: 1px solid {border};
    border-radius: 999px;
    min-height: 6px;
}}
window.warm-moon-settings scale highlight {{
    background-color: {accent};
    border-radius: 999px;
}}
window.warm-moon-settings scale slider {{
    background-color: {text};
    border: none;
    border-radius: 999px;
    min-width: 16px;
    min-height: 16px;
    margin: -5px;
    box-shadow: none;
}}
window.warm-moon-settings separator {{
    background-color: {border};
    min-height: 1px;
}}
window.warm-moon-settings colorbutton button {{
    padding: 2px;
    min-width: 28px;
    min-height: 20px;
}}
window.popup.background {{
    background-color: transparent;
    background-image: none;
    border: none;
    box-shadow: none;
}}
window.popup decoration {{
    background-color: transparent;
    background-image: none;
    border: none;
    box-shadow: none;
    margin: 0;
}}
menu.warm-moon-menu {{
    background-color: {menu_panel};
    background-image: none;
    border: 1px solid {border};
    border-radius: {menu_radius}px;
    box-shadow: none;
    margin: 0;
    padding: 5px;
}}
menu.warm-moon-menu menuitem {{
    color: {text};
    border-radius: 6px;
    padding: 6px 12px;
}}
menu.warm-moon-menu menuitem:hover {{
    background-color: {hover};
}}
menu.warm-moon-menu menuitem:disabled {{
    color: {muted};
}}
menu.warm-moon-menu separator {{
    background-color: {border};
    min-height: 1px;
    margin: 4px 6px;
}}
window.warm-moon-calendar,
window.warm-moon-calendar.background {{
    background-color: transparent;
    background-image: none;
}}
window.warm-moon-calendar decoration {{
    background-color: transparent;
    border: none;
    box-shadow: none;
    margin: 0;
}}
.warm-moon-calendar-card {{
    background-color: {surface};
    border: {frame_width} solid {frame_border};
    border-radius: {radius}px;
    box-shadow: none;
    padding: 10px;
}}
/* The embedded calendar sits over the panel the bar paints itself. */
.warm-moon-calendar-content {{
    background-color: transparent;
    padding: 6px 12px 10px 12px;
}}
.warm-moon-calendar-title {{
    color: {text};
    font-weight: 600;
    padding: 2px 6px 4px 6px;
}}
calendar.warm-moon-calendar-view {{
    background-color: transparent;
    color: {text};
    border: none;
    border-radius: 0;
    padding: 2px;
}}
calendar.warm-moon-calendar-view:selected {{
    background-color: {accent};
    color: {base};
    border-radius: 999px;
}}
calendar.warm-moon-calendar-view:indeterminate {{
    color: {muted};
}}
calendar.warm-moon-calendar-view.header {{
    color: {text};
    border: none;
    background-color: transparent;
}}
calendar.warm-moon-calendar-view.button {{
    color: {text};
    background-color: transparent;
    border: none;
    background-image: none;
}}
calendar.warm-moon-calendar-view.button:hover {{
    background-color: {hover};
    border-radius: 999px;
}}
calendar.warm-moon-calendar-view.highlight {{
    color: {text};
}}
/* --- Control center ---------------------------------------------------- */
window.warm-moon-control,
window.warm-moon-control.background {{
    background-color: transparent;
    background-image: none;
}}
window.warm-moon-control decoration {{
    background-color: transparent;
    border: none;
    box-shadow: none;
    margin: 0;
}}
.warm-moon-control-card {{
    background-color: {surface};
    border: {frame_width} solid {frame_border};
    border-radius: {radius}px;
    box-shadow: none;
    padding: 16px;
}}
/* During the fluid reveal the drawing area behind the card paints the panel
   surface itself; the card's own surface is restored when the reveal ends. */
.warm-moon-calendar-card.warm-moon-fluid-card,
.warm-moon-control-card.warm-moon-fluid-card {{
    background-color: transparent;
    background-image: none;
    border-color: transparent;
}}
.warm-moon-control-title {{
    color: {text};
    font-size: 122%;
    font-weight: 700;
}}
.warm-moon-control-subtitle {{
    color: {muted};
    font-size: 86%;
}}
button.warm-moon-control-close,
button.warm-moon-control-iconbutton {{
    background-image: none;
    background-color: transparent;
    border: none;
    border-radius: 999px;
    box-shadow: none;
    color: {text};
    padding: 6px;
    min-width: 16px;
    min-height: 16px;
}}
button.warm-moon-control-close:hover,
button.warm-moon-control-iconbutton:hover {{
    background-color: {hover};
}}
button.warm-moon-control-tile {{
    background-image: none;
    background-color: {panel};
    border: 1px solid {border};
    border-radius: 12px;
    box-shadow: none;
    color: {text};
    padding: 9px 10px;
    text-shadow: none;
}}
button.warm-moon-control-tile:hover {{
    background-color: {row_hover};
}}
button.warm-moon-control-tile.on {{
    background-color: {on_bg};
    border-color: {accent};
}}
button.warm-moon-control-tile.on:hover {{
    background-color: {on_hover};
}}
button.warm-moon-control-tile image.warm-moon-control-tile-icon {{
    color: {muted};
}}
button.warm-moon-control-tile.on image.warm-moon-control-tile-icon {{
    color: {accent};
}}
.warm-moon-control-tile-title {{
    color: {text};
    font-weight: 600;
}}
.warm-moon-control-tile-state {{
    color: {muted};
    font-size: 84%;
}}
button.warm-moon-control-tile.on .warm-moon-control-tile-title {{
    color: {text};
}}
.warm-moon-control-tabs {{
    background-color: {panel};
    border-radius: 10px;
    padding: 3px;
}}
.warm-moon-control-tabs-box {{
    background-color: transparent;
    background-image: none;
    border: none;
    box-shadow: none;
}}
button.warm-moon-control-tab {{
    background-image: none;
    background-color: transparent;
    border: none;
    border-radius: 8px;
    box-shadow: none;
    color: {muted};
    padding: 6px 8px;
    text-shadow: none;
}}
button.warm-moon-control-tab:hover {{
    background-color: {hover_soft};
    color: {text};
}}
button.warm-moon-control-tab.selected {{
    background-color: transparent;
    color: {base};
    font-weight: 600;
}}
button.warm-moon-control-tab.selected:hover,
button.warm-moon-control-tab:active,
button.warm-moon-control-tab:active:hover,
button.warm-moon-control-tab:focus {{
    background-color: transparent;
    background-image: none;
    border: none;
    box-shadow: none;
    outline: none;
}}
.warm-moon-control-status {{
    color: {muted};
    font-size: 88%;
    padding: 1px 4px 0 4px;
}}
.warm-moon-control-status.error {{
    color: {danger};
}}
.warm-moon-control-heading {{
    color: {muted};
    font-size: 82%;
    font-weight: 700;
    letter-spacing: 0.7px;
    padding: 4px 2px 2px 2px;
}}
button.warm-moon-control-pill {{
    background-image: none;
    background-color: {panel};
    border: 1px solid {border};
    border-radius: 999px;
    box-shadow: none;
    color: {text};
    padding: 5px 10px;
    text-shadow: none;
}}
button.warm-moon-control-pill:hover {{
    background-color: {hover};
    border-color: {accent};
}}
button.warm-moon-control-pill:disabled {{
    color: {muted};
}}
scrolledwindow.warm-moon-control-scroll,
scrolledwindow.warm-moon-control-scroll viewport {{
    background-color: transparent;
    background-image: none;
    border: none;
}}
scrolledwindow.warm-moon-control-scroll scrollbar {{
    background-color: transparent;
    border: none;
}}
scrolledwindow.warm-moon-control-scroll scrollbar slider {{
    background-color: {scrollbar};
    border: none;
    border-radius: 999px;
    min-width: 4px;
    min-height: 28px;
}}
.warm-moon-control-list {{
    background-color: transparent;
    background-image: none;
    border: none;
    box-shadow: none;
    padding: 0;
}}
.warm-moon-control-row {{
    background-color: transparent;
    background-image: none;
    border: 1px solid transparent;
    border-radius: 10px;
    box-shadow: none;
    padding: 7px 9px;
    margin-bottom: 2px;
}}
.warm-moon-control-row:hover {{
    background-color: {row_hover_bg};
}}
.warm-moon-control-row.selected {{
    background-color: {row_connected_bg};
    border-color: {accent};
}}
.warm-moon-control-row.selected:hover,
.warm-moon-control-row.selected.clicked,
.warm-moon-control-row.selected.clicked:hover {{
    background-color: {row_connected_bg};
    border-color: {accent};
}}
.warm-moon-control-row.clicked {{
    background-color: {row_clicked_bg};
}}
.warm-moon-control-row.clicked:hover {{
    background-color: {row_clicked_bg};
}}
.warm-moon-control-row.expanded,
.warm-moon-control-row.expanded.clicked {{
    background-color: {row_expanded_bg};
}}
.warm-moon-control-row.expanded:hover,
.warm-moon-control-row.expanded.clicked:hover {{
    background-color: {row_expanded_bg};
}}
.warm-moon-control-row.pressed,
.warm-moon-control-row.pressed:hover,
.warm-moon-control-row.clicked.pressed,
.warm-moon-control-row.clicked.pressed:hover,
.warm-moon-control-row.expanded.pressed,
.warm-moon-control-row.expanded.pressed:hover,
.warm-moon-control-row.selected.pressed,
.warm-moon-control-row.selected.pressed:hover {{
    background-color: {row_selected_bg};
}}
button.warm-moon-control-row-main {{
    background-image: none;
    background-color: transparent;
    border: none;
    border-radius: 7px;
    box-shadow: none;
    color: {text};
    padding: 3px 4px;
    text-shadow: none;
}}
button.warm-moon-control-row-main:hover,
button.warm-moon-control-row-main:active {{
    background-color: transparent;
}}
.warm-moon-control-icon {{
    color: {muted};
}}
.warm-moon-control-icon.on {{
    color: {accent};
}}
.warm-moon-control-check {{
    color: {accent};
}}
.warm-moon-control-row-title {{
    color: {text};
    font-weight: 500;
}}
.warm-moon-control-row-sub {{
    color: {muted};
    font-size: 86%;
}}
.warm-moon-control-row-status {{
    color: {muted};
    font-size: 86%;
}}
button.warm-moon-control-action {{
    background-image: none;
    background-color: transparent;
    border: 1px solid {border};
    border-radius: 8px;
    box-shadow: none;
    color: {text};
    padding: 5px 10px;
    text-shadow: none;
}}
button.warm-moon-control-action:hover {{
    background-color: {hover};
    border-color: {accent};
}}
button.warm-moon-control-action.accent {{
    color: {accent};
    border-color: {accent};
}}
button.warm-moon-control-action.danger {{
    color: {danger};
    border-color: {danger_border};
}}
button.warm-moon-control-action.danger:hover {{
    background-color: {danger_soft};
}}
.warm-moon-control-row button.warm-moon-control-action:hover,
.warm-moon-control-row button.warm-moon-control-action:active {{
    background-color: transparent;
}}
.warm-moon-control-empty {{
    color: {muted};
    font-size: 92%;
    padding: 22px 8px;
}}
.warm-moon-control-volume {{
    background-color: {panel};
    border-radius: 10px;
    padding: 10px 12px;
}}
.warm-moon-control-password {{
    padding: 4px 2px 1px 2px;
}}
entry.warm-moon-control-entry {{
    background-image: none;
    background-color: {panel};
    border: 1px solid {border};
    border-radius: 8px;
    box-shadow: none;
    color: {text};
    caret-color: {accent};
    padding: 6px 9px;
}}
entry.warm-moon-control-entry:focus {{
    border-color: {accent};
}}
entry.warm-moon-control-entry selection {{
    background-color: {accent};
    color: {base};
}}
.warm-moon-control-card scale trough {{
    background-color: {on_bg};
    border: none;
    border-radius: 999px;
    min-height: 6px;
}}
.warm-moon-control-card scale highlight {{
    background-color: {accent};
    border-radius: 999px;
}}
.warm-moon-control-card scale slider {{
    background-image: none;
    background-color: {text};
    border: none;
    border-radius: 999px;
    box-shadow: none;
    min-width: 16px;
    min-height: 16px;
    margin: -5px;
}}
"#,
        surface = surface,
        base = css_rgba(base, 1.0),
        panel = panel,
        menu_panel = menu_panel,
        border = css_rgba(border, border.a),
        frame_width = frame_width,
        frame_border = frame_border,
        radius = radius,
        menu_radius = menu_radius,
        hover = hover,
        hover_soft = hover_soft,
        text = text,
        muted = muted,
        accent = accent,
        row_hover_bg = row_hover_bg,
        row_selected_bg = row_selected_bg,
        row_clicked_bg = row_clicked_bg,
        row_expanded_bg = row_expanded_bg,
        row_connected_bg = row_connected_bg,
        danger = danger,
        danger_border = danger_border,
        danger_soft = danger_soft,
    )
}
