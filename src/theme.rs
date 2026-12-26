//! Dock theme loading, mirroring `lib/Drawing/Theme.vala` and
//! `lib/Drawing/DockTheme.vala`. Themes are Plank's `dock.theme` files.

use gtk::glib;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgba {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

impl Rgba {
    pub const fn rgb(r: f64, g: f64, b: f64) -> Self {
        Self { r, g, b, a: 1.0 }
    }

    /// Parses a `#rrggbb` colour as opaque RGB.
    pub fn from_hex(s: &str) -> Option<Self> {
        let value = s.trim();
        let hex = value.strip_prefix('#').unwrap_or(value);
        if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let channel = |start: usize| {
            u8::from_str_radix(&hex[start..start + 2], 16)
                .ok()
                .map(|v| f64::from(v) / 255.0)
        };
        Some(Self::rgb(channel(0)?, channel(2)?, channel(4)?))
    }

    pub fn to_hex(&self) -> String {
        let byte = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        format!(
            "#{:02x}{:02x}{:02x}",
            byte(self.r),
            byte(self.g),
            byte(self.b)
        )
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

/// Every editable colour Warm Moon paints. The defaults are Rosé Pine Moon.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub base: Rgba,
    pub panel: Rgba,
    pub border: Rgba,
    pub text: Rgba,
    pub muted: Rgba,
    /// Primary accent: focus, switches and selection.
    pub accent: Rgba,
    /// Secondary accent: connection glyphs and suggested actions.
    pub secondary: Rgba,
    /// Highlight: volume glyph and hover accent.
    pub highlight: Rgba,
    /// Danger: shutdown glyph, errors and destructive actions.
    pub danger: Rgba,
    /// Info: logout glyph.
    pub info: Rgba,
    /// Active-workspace dot, its hover halo and the focused-app glow.
    pub active: Rgba,
}

impl Default for Palette {
    fn default() -> Self {
        ThemePreset::RosePineMoon.palette()
    }
}

/// Built-in palettes users can switch between from the Theme settings page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemePreset {
    RosePine,
    RosePineMoon,
    RosePineDawn,
    Dracula,
    Catppuccin,
}

impl ThemePreset {
    pub const ALL: [ThemePreset; 5] = [
        ThemePreset::RosePine,
        ThemePreset::RosePineMoon,
        ThemePreset::RosePineDawn,
        ThemePreset::Dracula,
        ThemePreset::Catppuccin,
    ];

    pub fn id(self) -> &'static str {
        match self {
            ThemePreset::RosePine => "rose_pine",
            ThemePreset::RosePineMoon => "rose_pine_moon",
            ThemePreset::RosePineDawn => "rose_pine_dawn",
            ThemePreset::Dracula => "dracula",
            ThemePreset::Catppuccin => "catppuccin",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ThemePreset::RosePine => "Rosé Pine",
            ThemePreset::RosePineMoon => "Rosé Pine Moon",
            ThemePreset::RosePineDawn => "Rosé Pine Dawn",
            ThemePreset::Dracula => "Dracula",
            ThemePreset::Catppuccin => "Catppuccin",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|preset| preset.id() == id)
    }

    pub fn matching(palette: Palette) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|preset| preset.palette() == palette)
    }

    pub fn palette(self) -> Palette {
        match self {
            ThemePreset::RosePine => Palette {
                base: hex("#191724"),
                panel: hex("#1f1d2e"),
                border: hex("#403d52"),
                text: hex("#e0def4"),
                muted: hex("#908caa"),
                accent: hex("#c4a7e7"),
                secondary: hex("#31748f"),
                highlight: hex("#f6c177"),
                danger: hex("#eb6f92"),
                info: hex("#9ccfd8"),
                active: hex("#ebbcba"),
            },
            ThemePreset::RosePineMoon => Palette {
                // Official Rosé Pine Moon roles: base, surface, highlight high,
                // text, subtle, iris, pine, gold, love, foam and rose.
                base: hex("#232136"),
                panel: hex("#2a273f"),
                border: hex("#56526e"),
                text: hex("#e0def4"),
                muted: hex("#908caa"),
                accent: hex("#c4a7e7"),
                secondary: hex("#3e8fb0"),
                highlight: hex("#f6c177"),
                danger: hex("#eb6f92"),
                info: hex("#9ccfd8"),
                active: hex("#ea9a97"),
            },
            ThemePreset::RosePineDawn => Palette {
                base: hex("#faf4ed"),
                panel: hex("#fffaf3"),
                border: hex("#cecacd"),
                text: hex("#575279"),
                muted: hex("#797593"),
                accent: hex("#907aa9"),
                secondary: hex("#286983"),
                highlight: hex("#ea9d34"),
                danger: hex("#b4637a"),
                info: hex("#56949f"),
                active: hex("#d7827e"),
            },
            ThemePreset::Dracula => Palette {
                base: hex("#282a36"),
                panel: hex("#44475a"),
                border: hex("#6272a4"),
                text: hex("#f8f8f2"),
                muted: hex("#7d85b0"),
                accent: hex("#bd93f9"),
                secondary: hex("#8be9fd"),
                highlight: hex("#f1fa8c"),
                danger: hex("#ff5555"),
                info: hex("#50fa7b"),
                active: hex("#ff79c6"),
            },
            ThemePreset::Catppuccin => Palette {
                base: hex("#1e1e2e"),
                panel: hex("#313244"),
                border: hex("#45475a"),
                text: hex("#cdd6f4"),
                muted: hex("#a6adc8"),
                accent: hex("#cba6f7"),
                secondary: hex("#89b4fa"),
                highlight: hex("#f9e2af"),
                danger: hex("#f38ba8"),
                info: hex("#94e2d5"),
                active: hex("#f5c2e7"),
            },
        }
    }
}

fn hex(value: &str) -> Rgba {
    Rgba::from_hex(value).expect("theme preset colours are valid hex")
}

/// Identifies one palette entry for persistence and the colour editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaletteKey {
    Base,
    Panel,
    Border,
    Text,
    Muted,
    Accent,
    Secondary,
    Highlight,
    Danger,
    Info,
    Active,
}

impl PaletteKey {
    pub const ALL: [PaletteKey; 11] = [
        PaletteKey::Base,
        PaletteKey::Panel,
        PaletteKey::Border,
        PaletteKey::Text,
        PaletteKey::Muted,
        PaletteKey::Accent,
        PaletteKey::Secondary,
        PaletteKey::Highlight,
        PaletteKey::Danger,
        PaletteKey::Info,
        PaletteKey::Active,
    ];

    /// Config file key for this colour.
    pub fn config_key(self) -> &'static str {
        match self {
            PaletteKey::Base => "theme_base",
            PaletteKey::Panel => "theme_panel",
            PaletteKey::Border => "theme_border",
            PaletteKey::Text => "theme_text",
            PaletteKey::Muted => "theme_muted",
            PaletteKey::Accent => "theme_accent",
            PaletteKey::Secondary => "theme_secondary",
            PaletteKey::Highlight => "theme_highlight",
            PaletteKey::Danger => "theme_danger",
            PaletteKey::Info => "theme_info",
            PaletteKey::Active => "theme_active",
        }
    }
}

impl Palette {
    pub fn get(&self, key: PaletteKey) -> Rgba {
        match key {
            PaletteKey::Base => self.base,
            PaletteKey::Panel => self.panel,
            PaletteKey::Border => self.border,
            PaletteKey::Text => self.text,
            PaletteKey::Muted => self.muted,
            PaletteKey::Accent => self.accent,
            PaletteKey::Secondary => self.secondary,
            PaletteKey::Highlight => self.highlight,
            PaletteKey::Danger => self.danger,
            PaletteKey::Info => self.info,
            PaletteKey::Active => self.active,
        }
    }

    pub fn set(&mut self, key: PaletteKey, color: Rgba) {
        match key {
            PaletteKey::Base => self.base = color,
            PaletteKey::Panel => self.panel = color,
            PaletteKey::Border => self.border = color,
            PaletteKey::Text => self.text = color,
            PaletteKey::Muted => self.muted = color,
            PaletteKey::Accent => self.accent = color,
            PaletteKey::Secondary => self.secondary = color,
            PaletteKey::Highlight => self.highlight = color,
            PaletteKey::Danger => self.danger = color,
            PaletteKey::Info => self.info = color,
            PaletteKey::Active => self.active = color,
        }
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
    /// Overall shell colours loaded from Warm Moon's config.
    pub palette: Palette,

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
            palette: Palette::default(),
            horiz_padding: 0.0,
            top_padding: -11.0,
            bottom_padding: 2.5,
            item_padding: 2.5,
            indicator_size: 5.0,
            icon_shadow_size: 1.0,
            fade_opacity: 1.0,
            badge_color: Rgba {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            },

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_round_trip_through_hex_and_match() {
        for preset in ThemePreset::ALL {
            let palette = preset.palette();
            assert_eq!(ThemePreset::matching(palette), Some(preset));
            for key in PaletteKey::ALL {
                let color = palette.get(key);
                assert_eq!(Rgba::from_hex(&color.to_hex()), Some(color));
            }
        }
    }

    #[test]
    fn rose_pine_moon_matches_official_palette() {
        let moon = ThemePreset::RosePineMoon.palette();
        assert_eq!(moon.base.to_hex(), "#232136");
        assert_eq!(moon.panel.to_hex(), "#2a273f");
        assert_eq!(moon.border.to_hex(), "#56526e");
        assert_eq!(moon.text.to_hex(), "#e0def4");
        assert_eq!(moon.muted.to_hex(), "#908caa");
        assert_eq!(moon.accent.to_hex(), "#c4a7e7");
        assert_eq!(moon.secondary.to_hex(), "#3e8fb0");
        assert_eq!(moon.highlight.to_hex(), "#f6c177");
        assert_eq!(moon.danger.to_hex(), "#eb6f92");
        assert_eq!(moon.info.to_hex(), "#9ccfd8");
        assert_eq!(moon.active.to_hex(), "#ea9a97");
    }

    #[test]
    fn presets_are_distinct() {
        for (index, preset) in ThemePreset::ALL.into_iter().enumerate() {
            for other in &ThemePreset::ALL[index + 1..] {
                assert_ne!(preset.palette(), other.palette());
            }
        }
    }
}
