//! Dock preferences, read live from Plank's own GSettings schema.
//!
//! This mirrors `lib/DockPreferences.vala` from the original Plank. The keys,
//! schema id and path layout are identical, so `warm-moon` and Plank can share
//! the same configuration without copying anything.

use gtk::gio;
use gtk::gio::prelude::*;

pub const SCHEMA_ROOT: &str = "net.launchpad.plank";
pub const SCHEMA_DOCK: &str = "net.launchpad.plank.dock.settings";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Position {
    Left,
    Right,
    Top,
    Bottom,
}

impl Position {
    pub fn from_nick(nick: &str) -> Position {
        match nick {
            "left" => Position::Left,
            "right" => Position::Right,
            "top" => Position::Top,
            _ => Position::Bottom,
        }
    }

    pub fn is_horizontal(self) -> bool {
        matches!(self, Position::Top | Position::Bottom)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Fill,
    Start,
    End,
    Center,
}

impl Align {
    pub fn from_nick(nick: &str) -> Align {
        match nick {
            "fill" => Align::Fill,
            "start" => Align::Start,
            "end" => Align::End,
            _ => Align::Center,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HideMode {
    None,
    Intelligent,
    Auto,
    DodgeMaximized,
    WindowDodge,
    DodgeActive,
}

impl HideMode {
    pub fn from_nick(nick: &str) -> HideMode {
        match nick {
            "none" => HideMode::None,
            "auto" => HideMode::Auto,
            "dodge-maximized" => HideMode::DodgeMaximized,
            "window-dodge" => HideMode::WindowDodge,
            "dodge-active" => HideMode::DodgeActive,
            _ => HideMode::Intelligent,
        }
    }
}

#[derive(Clone)]
pub struct DockPreferences {
    pub settings: gio::Settings,
}

impl DockPreferences {
    /// Opens the settings for the dock named `name` (e.g. "dock1").
    pub fn new(name: &str) -> Option<Self> {
        if !schema_available(SCHEMA_DOCK) {
            eprintln!("warm-moon: GSettings schema `{SCHEMA_DOCK}` is not installed");
            return None;
        }
        let path = format!("/net/launchpad/plank/docks/{name}/");
        let settings = gio::Settings::with_path(SCHEMA_DOCK, path.as_str());
        Some(Self { settings })
    }

    pub fn icon_size(&self) -> i32 {
        self.settings.int("icon-size").clamp(24, 128)
    }

    /// Changes the dock's icon size, and with it the dock's height. Writing to
    /// Plank's own setting keeps the two in step: Plank would show the same
    /// size, and the change reaches every dock through the settings watch.
    pub fn set_icon_size(&self, size: i32) {
        if let Err(err) = self.settings.set_int("icon-size", size.clamp(24, 128)) {
            eprintln!("warm-moon: could not set icon-size: {err}");
        }
    }

    pub fn zoom_enabled(&self) -> bool {
        self.settings.boolean("zoom-enabled")
    }

    pub fn zoom_percent(&self) -> i32 {
        self.settings.int("zoom-percent").clamp(100, 200)
    }

    pub fn position(&self) -> Position {
        Position::from_nick(&self.settings.string("position"))
    }

    pub fn alignment(&self) -> Align {
        Align::from_nick(&self.settings.string("alignment"))
    }

    pub fn items_alignment(&self) -> Align {
        Align::from_nick(&self.settings.string("items-alignment"))
    }

    pub fn hide_mode(&self) -> HideMode {
        HideMode::from_nick(&self.settings.string("hide-mode"))
    }

    pub fn hide_delay(&self) -> u32 {
        self.settings.int("hide-delay").max(0) as u32
    }

    pub fn unhide_delay(&self) -> u32 {
        self.settings.int("unhide-delay").max(0) as u32
    }

    pub fn offset(&self) -> i32 {
        self.settings.int("offset").clamp(-100, 100)
    }

    pub fn monitor(&self) -> String {
        self.settings.string("monitor").to_string()
    }

    pub fn theme(&self) -> String {
        self.settings.string("theme").to_string()
    }

    pub fn tooltips_enabled(&self) -> bool {
        self.settings.boolean("tooltips-enabled")
    }

    pub fn lock_items(&self) -> bool {
        self.settings.boolean("lock-items")
    }

    /// When true, only pinned items are shown; running unpinned applications
    /// get no transient dock item.
    pub fn pinned_only(&self) -> bool {
        self.settings.boolean("pinned-only")
    }

    /// When true, transient items are limited to windows on the active
    /// workspace.
    pub fn current_workspace_only(&self) -> bool {
        self.settings.boolean("current-workspace-only")
    }

    pub fn dock_items(&self) -> Vec<String> {
        self.settings
            .strv("dock-items")
            .iter()
            .map(|s| s.to_string())
            .collect()
    }

    /// Re-run `f` whenever any of the given keys change.
    pub fn watch<F>(&self, keys: &[&str], f: F)
    where
        F: Fn() + Clone + 'static,
    {
        for key in keys {
            let f = f.clone();
            self.settings
                .connect_changed(Some(key), move |_, _| f());
        }
    }
}

fn schema_available(id: &str) -> bool {
    gio::SettingsSchemaSource::default()
        .and_then(|src| src.lookup(id, true))
        .is_some()
}

/// The names of all enabled docks, from the root schema.
pub fn enabled_docks() -> Vec<String> {
    if !schema_available(SCHEMA_ROOT) {
        return vec!["dock1".to_string()];
    }
    let settings = gio::Settings::new(SCHEMA_ROOT);
    let docks: Vec<String> = settings
        .strv("enabled-docks")
        .iter()
        .map(|s| s.to_string())
        .collect();
    if docks.is_empty() {
        vec!["dock1".to_string()]
    } else {
        docks
    }
}
