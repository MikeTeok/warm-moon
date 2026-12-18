//! Dock theme loading, mirroring `lib/Drawing/Theme.vala` and
//! `lib/Drawing/DockTheme.vala`. Themes are Plank's `dock.theme` files.

use gtk::glib;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug)]
pub struct Rgba {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

impl Rgba {
    const fn rgb(r: f64, g: f64, b: f64) -> Self {
        Self { r, g, b, a: 1.0 }
    }

    fn parse(s: &str) -> Option<Self> {
        let parts: Vec<&str> = s.split(';').filter(|p| !p.trim().is_empty()).collect();
        if parts.len() < 3 {
            return None;
        }
        let n = |i: usize, d: f64| {
            parts
                .get(i)
                .and_then(|v| v.trim().parse::<f64>().ok())
                .map(|v| v / 255.0)
                .unwrap_or(d)
        };
        Some(Self {
            r: n(0, 0.0),
            g: n(1, 0.0),
            b: n(2, 0.0),
            a: n(3, 1.0),
        })
    }
}

#[derive(Clone, Debug)]
pub struct DockTheme {
    pub top_roundness: i32,
    pub bottom_roundness: i32,
    pub line_width: i32,
    pub outer_stroke: Rgba,
    pub fill_start: Rgba,
    pub fill_end: Rgba,
    pub inner_stroke: Rgba,

    pub horiz_padding: f64,
    pub top_padding: f64,
    pub bottom_padding: f64,
    pub item_padding: f64,
    pub indicator_size: f64,
    pub icon_shadow_size: f64,
    pub fade_opacity: f64,
    pub badge_color: Rgba,

    pub urgent_bounce_height: f64,
    pub launch_bounce_height: f64,
    pub click_time: i32,
    pub urgent_bounce_time: i32,
    pub launch_bounce_time: i32,
    pub active_time: i32,
    pub slide_time: i32,
    pub fade_time: i32,
    pub hide_time: i32,
    pub item_move_time: i32,
    /// Warm Moon's own interaction timings (not part of Plank's theme keys).
    pub hover_time: i32,
    pub zoom_time: i32,
    pub glow_time: i32,
    pub cascade_hide: bool,
}

impl Default for DockTheme {
    /// Built-in defaults, matching `DockTheme.reset_properties()` and the
    /// shipped `Default` theme.
    fn default() -> Self {
        Self {
            top_roundness: 4,
            bottom_roundness: 0,
            line_width: 1,
            outer_stroke: Rgba::rgb(41.0 / 255.0, 41.0 / 255.0, 41.0 / 255.0),
            fill_start: Rgba::rgb(41.0 / 255.0, 41.0 / 255.0, 41.0 / 255.0),
            fill_end: Rgba::rgb(80.0 / 255.0, 80.0 / 255.0, 80.0 / 255.0),
            inner_stroke: Rgba::rgb(1.0, 1.0, 1.0),
            horiz_padding: 0.0,
            top_padding: -11.0,
            bottom_padding: 2.5,
            item_padding: 2.5,
            indicator_size: 5.0,
            icon_shadow_size: 1.0,
            fade_opacity: 1.0,
            badge_color: Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.0 },

            urgent_bounce_height: 5.0 / 3.0,
            launch_bounce_height: 0.625,
            click_time: 300,
            urgent_bounce_time: 600,
            launch_bounce_time: 600,
            active_time: 300,
            slide_time: 300,
            fade_time: 250,
            hide_time: 250,
            item_move_time: 450,
            hover_time: 150,
            zoom_time: 200,
            glow_time: 300,
            cascade_hide: true,
        }
    }
}

impl DockTheme {
    /// Loads the theme named `name`, falling back to the built-in defaults.
    pub fn load(name: &str) -> Self {
        let mut theme = Self::default();
        if let Some(path) = find_theme_file(name) {
            theme.parse(&path);
        }
        theme
    }

    fn parse(&mut self, path: &Path) {
        let kf = glib::KeyFile::new();
        if kf.load_from_file(path, glib::KeyFileFlags::NONE).is_err() {
            eprintln!("warm-moon: could not parse theme {}", path.display());
            return;
        }

        if let Ok(v) = kf.integer("PlankTheme", "TopRoundness") {
            self.top_roundness = v;
        }
        if let Ok(v) = kf.integer("PlankTheme", "BottomRoundness") {
            self.bottom_roundness = v;
        }
        if let Ok(v) = kf.integer("PlankTheme", "LineWidth") {
            self.line_width = v;
        }
        if let Ok(v) = kf.string("PlankTheme", "OuterStrokeColor") {
            if let Some(c) = Rgba::parse(&v) {
                self.outer_stroke = c;
            }
        }
        if let Ok(v) = kf.string("PlankTheme", "FillStartColor") {
            if let Some(c) = Rgba::parse(&v) {
                self.fill_start = c;
            }
        }
        if let Ok(v) = kf.string("PlankTheme", "FillEndColor") {
            if let Some(c) = Rgba::parse(&v) {
                self.fill_end = c;
            }
        }
        if let Ok(v) = kf.string("PlankTheme", "InnerStrokeColor") {
            if let Some(c) = Rgba::parse(&v) {
                self.inner_stroke = c;
            }
        }

        if let Ok(v) = kf.double("PlankDockTheme", "HorizPadding") {
            self.horiz_padding = v;
        }
        if let Ok(v) = kf.double("PlankDockTheme", "TopPadding") {
            self.top_padding = v;
        }
        if let Ok(v) = kf.double("PlankDockTheme", "BottomPadding") {
            self.bottom_padding = v;
        }
        if let Ok(v) = kf.double("PlankDockTheme", "ItemPadding") {
            self.item_padding = v;
        }
        if let Ok(v) = kf.double("PlankDockTheme", "IndicatorSize") {
            self.indicator_size = v;
        }
        if let Ok(v) = kf.double("PlankDockTheme", "IconShadowSize") {
            self.icon_shadow_size = v;
        }
        if let Ok(v) = kf.double("PlankDockTheme", "FadeOpacity") {
            self.fade_opacity = v;
        }
        if let Ok(v) = kf.string("PlankDockTheme", "BadgeColor") {
            if let Some(c) = Rgba::parse(&v) {
                self.badge_color = c;
            }
        }

        if let Ok(v) = kf.double("PlankDockTheme", "UrgentBounceHeight") {
            self.urgent_bounce_height = v.max(0.0);
        }
        if let Ok(v) = kf.double("PlankDockTheme", "LaunchBounceHeight") {
            self.launch_bounce_height = v.max(0.0);
        }
        if let Ok(v) = kf.integer("PlankDockTheme", "ClickTime") {
            self.click_time = v.max(0);
        }
        if let Ok(v) = kf.integer("PlankDockTheme", "UrgentBounceTime") {
            self.urgent_bounce_time = v.max(0);
        }
        if let Ok(v) = kf.integer("PlankDockTheme", "LaunchBounceTime") {
            self.launch_bounce_time = v.max(0);
        }
        if let Ok(v) = kf.integer("PlankDockTheme", "ActiveTime") {
            self.active_time = v.max(0);
        }
        if let Ok(v) = kf.integer("PlankDockTheme", "SlideTime") {
            self.slide_time = v.max(0);
        }
        if let Ok(v) = kf.integer("PlankDockTheme", "FadeTime") {
            self.fade_time = v.max(0);
        }
        if let Ok(v) = kf.integer("PlankDockTheme", "HideTime") {
            self.hide_time = v.max(0);
        }
        if let Ok(v) = kf.integer("PlankDockTheme", "ItemMoveTime") {
            self.item_move_time = v.max(0);
        }
        if let Ok(v) = kf.boolean("PlankDockTheme", "CascadeHide") {
            self.cascade_hide = v;
        }
    }

    /// The padding on the leading edge, in pixels, for an icon size.
    pub fn horiz_px(&self, icon: f64) -> f64 {
        let scaled = icon / 10.0;
        let raw = self.horiz_padding * scaled;
        if raw < 0.0 {
            scaled
        } else {
            raw
        }
    }

    pub fn top_px(&self, icon: f64) -> f64 {
        let scaled = icon / 10.0;
        let raw = self.top_padding * scaled;
        if raw < 0.0 {
            scaled
        } else {
            raw
        }
    }

    pub fn bottom_px(&self, icon: f64) -> f64 {
        let scaled = icon / 10.0;
        let raw = self.bottom_padding * scaled;
        if raw < 0.0 {
            scaled
        } else {
            raw
        }
    }

    pub fn item_px(&self, icon: f64) -> f64 {
        (self.item_padding * icon / 10.0).max(0.0)
    }

    pub fn indicator_px(&self, icon: f64) -> f64 {
        (self.indicator_size * icon / 10.0).max(0.0)
    }
}

fn data_home() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_DATA_HOME") {
        return PathBuf::from(dir);
    }
    home().join(".local/share")
}

fn data_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(raw) = std::env::var_os("XDG_DATA_DIRS") {
        for part in std::env::split_paths(&raw) {
            dirs.push(part);
        }
    } else {
        dirs.push(PathBuf::from("/usr/local/share"));
        dirs.push(PathBuf::from("/usr/share"));
    }
    dirs
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn find_theme_file(name: &str) -> Option<PathBuf> {
    let mut bases = vec![data_home().join("plank/themes")];
    bases.extend(data_dirs().iter().map(|d| d.join("plank/themes")));

    for base in &bases {
        // Named theme directory.
        let named = base.join(name).join("dock.theme");
        if named.is_file() {
            return Some(named);
        }
        // A bare dock.theme dropped directly in the themes folder.
        let bare = base.join("dock.theme");
        if bare.is_file() {
            return Some(bare);
        }
    }
    // Shipped fallback.
    for base in &bases {
        let def = base.join("Default").join("dock.theme");
        if def.is_file() {
            return Some(def);
        }
    }
    None
}
