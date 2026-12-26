//! Small user configuration for Warm Moon.
//!
//! File: `~/.config/warm-moon/config` (or `$XDG_CONFIG_HOME/warm-moon/config`)
//! ```ini
//! # 0.0 = fully transparent, 1.0 = opaque; the theme's own alpha still caps it
//! opacity = 0.6
//! # Space between icons, in pixels at the normal icon size
//! gap = 12
//! # Dock background corner radius, in pixels
//! radius = 12
//! # Gap between the dock and the screen edge, in pixels
//! edge_gap = 8
//! # Gap between the top bar and the top screen edge, in pixels
//! bar_vertical_gap = 0
//! # Gap between the top bar and the side screen edges, in pixels
//! bar_horizontal_gap = 0
//! # Height of the top bar, in pixels; its contents scale with it
//! bar_height = 34
//! # Split the top bar into separated bars: workspace, music, clock and status
//! bar_split = false
//! # Corner radius of the top bar and its shadow, in pixels
//! bar_radius = 12
//! # Draw the top bar's drop shadow
//! bar_shadow = true
//! # Reserve screen space for the bar so maximised windows stop below it
//! bar_reserve = true
//! # Extra reserved space below the bar, in pixels
//! bar_reserve_gap = 0
//! # Overall theme colours, #rrggbb (Rosé Pine Moon defaults when omitted)
//! theme_base = #191724
//! theme_panel = #272533
//! theme_border = #575279
//! theme_text = #e0def4
//! theme_muted = #908caa
//! theme_accent = #c4a7e7
//! theme_secondary = #3e8fb0
//! theme_highlight = #f6c177
//! theme_danger = #eb6f92
//! theme_info = #9ccfd8
//! theme_active = #ea9a97
//! # Animation durations, in milliseconds
//! hover_time = 150
//! zoom_time = 200
//! click_time = 300
//! bounce_time = 600
//! move_time = 450
//! glow_time = 300
//! hide_time = 250
//! fade_time = 250
//! ```
//! `WARM_MOON_OPACITY` overrides the file's opacity.

use crate::theme::{Palette, PaletteKey, Rgba};
use std::path::PathBuf;

pub struct Config {
    /// Maximum background alpha of the dock (blur shows through below this).
    pub opacity: f64,
    /// Gap between items in pixels at the base icon size (`ItemPadding`).
    pub gap: Option<f64>,
    /// Corner radius of the dock background in pixels.
    pub radius: Option<f64>,
    /// Gap between the dock and the screen edge in pixels.
    pub edge_gap: Option<f64>,
    /// Gap between the top bar and the top screen edge in pixels.
    pub bar_vertical_gap: Option<f64>,
    /// Gap between the top bar and the side screen edges in pixels.
    pub bar_horizontal_gap: Option<f64>,
    /// Height of the top bar in pixels. The bar's dots, glyphs and clock scale
    /// with it.
    pub bar_height: Option<f64>,
    /// Whether the top bar is split into separated bars: workspace dots,
    /// optional music pill, clock and status glyphs, each with its own rounded
    /// background.
    pub bar_split: Option<bool>,
    /// Corner radius of the top bar and its shadow in pixels.
    pub bar_radius: Option<f64>,
    /// Whether the top bar draws its drop shadow.
    pub bar_shadow: Option<bool>,
    /// Whether the bar reserves screen space (EWMH strut) for itself.
    pub bar_reserve: Option<bool>,
    /// Extra reserved space below the bar, in pixels.
    pub bar_reserve_gap: Option<f64>,
    /// Overall shell palette edited from the Theme settings page.
    pub palette: Palette,
    /// Hover-lighten duration in ms.
    pub hover_time: Option<f64>,
    /// Zoom (spread) duration in ms.
    pub zoom_time: Option<f64>,
    /// Click darken duration in ms.
    pub click_time: Option<f64>,
    /// Launch bounce duration in ms.
    pub bounce_time: Option<f64>,
    /// Item add/remove slide duration in ms.
    pub move_time: Option<f64>,
    /// Focused-application glow fade duration in ms.
    pub glow_time: Option<f64>,
    /// Hide (auto-hide) duration in ms.
    pub hide_time: Option<f64>,
    /// Fade (auto-hide) duration in ms.
    pub fade_time: Option<f64>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            opacity: 0.5,
            gap: None,
            radius: None,
            edge_gap: None,
            bar_vertical_gap: None,
            bar_horizontal_gap: None,
            bar_height: None,
            bar_split: None,
            bar_radius: None,
            bar_shadow: None,
            bar_reserve: None,
            bar_reserve_gap: None,
            palette: Palette::default(),
            hover_time: None,
            zoom_time: None,
            click_time: None,
            bounce_time: None,
            move_time: None,
            glow_time: None,
            hide_time: None,
            fade_time: None,
        }
    }
}

impl Config {
    pub fn load() -> Self {
        let mut config = Self::default();
        let mut legacy_color: Option<String> = None;
        let mut base_from_theme = false;

        if let Ok(text) = std::fs::read_to_string(config_path()) {
            for line in text.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let Some((key, value)) = line.split_once('=') else {
                    continue;
                };
                let value = value.trim();
                match key.trim() {
                    "opacity" => {
                        if let Ok(v) = value.parse::<f64>() {
                            config.opacity = v.clamp(0.0, 1.0);
                        }
                    }
                    "gap" => {
                        if let Ok(v) = value.parse::<f64>() {
                            config.gap = Some(v.clamp(0.0, 60.0));
                        }
                    }
                    "radius" => {
                        if let Ok(v) = value.parse::<f64>() {
                            config.radius = Some(v.clamp(0.0, 60.0));
                        }
                    }
                    "edge_gap" => {
                        if let Ok(v) = value.parse::<f64>() {
                            config.edge_gap = Some(v.clamp(0.0, 200.0));
                        }
                    }
                    "bar_vertical_gap" => {
                        if let Ok(v) = value.parse::<f64>() {
                            config.bar_vertical_gap = Some(v.clamp(0.0, 200.0));
                        }
                    }
                    "bar_horizontal_gap" => {
                        if let Ok(v) = value.parse::<f64>() {
                            config.bar_horizontal_gap = Some(v.clamp(0.0, 200.0));
                        }
                    }
                    "bar_height" => {
                        if let Ok(v) = value.parse::<f64>() {
                            config.bar_height = Some(v.clamp(22.0, 80.0));
                        }
                    }
                    "bar_split" => {
                        if let Ok(v) = value.parse::<bool>() {
                            config.bar_split = Some(v);
                        }
                    }
                    "bar_radius" => {
                        if let Ok(v) = value.parse::<f64>() {
                            config.bar_radius = Some(v.clamp(0.0, 60.0));
                        }
                    }
                    "bar_shadow" => {
                        if let Ok(v) = value.parse::<bool>() {
                            config.bar_shadow = Some(v);
                        }
                    }
                    "bar_reserve" => {
                        if let Ok(v) = value.parse::<bool>() {
                            config.bar_reserve = Some(v);
                        }
                    }
                    "bar_reserve_gap" => {
                        if let Ok(v) = value.parse::<f64>() {
                            config.bar_reserve_gap = Some(v.clamp(0.0, 200.0));
                        }
                    }
                    "color" => {
                        if !value.is_empty() {
                            legacy_color = Some(value.to_string());
                        }
                    }
                    // Overall palette colours.
                    "theme_base" => {
                        if let Some(c) = Rgba::from_hex(value) {
                            config.palette.base = c;
                            base_from_theme = true;
                        }
                    }
                    "theme_panel" => {
                        if let Some(c) = Rgba::from_hex(value) {
                            config.palette.panel = c;
                        }
                    }
                    "theme_border" => {
                        if let Some(c) = Rgba::from_hex(value) {
                            config.palette.border = c;
                        }
                    }
                    "theme_text" => {
                        if let Some(c) = Rgba::from_hex(value) {
                            config.palette.text = c;
                        }
                    }
                    "theme_muted" => {
                        if let Some(c) = Rgba::from_hex(value) {
                            config.palette.muted = c;
                        }
                    }
                    "theme_accent" | "theme_iris" => {
                        if let Some(c) = Rgba::from_hex(value) {
                            config.palette.accent = c;
                        }
                    }
                    "theme_secondary" | "theme_pine" => {
                        if let Some(c) = Rgba::from_hex(value) {
                            config.palette.secondary = c;
                        }
                    }
                    "theme_highlight" | "theme_gold" => {
                        if let Some(c) = Rgba::from_hex(value) {
                            config.palette.highlight = c;
                        }
                    }
                    "theme_danger" | "theme_love" => {
                        if let Some(c) = Rgba::from_hex(value) {
                            config.palette.danger = c;
                        }
                    }
                    "theme_info" | "theme_foam" => {
                        if let Some(c) = Rgba::from_hex(value) {
                            config.palette.info = c;
                        }
                    }
                    "theme_active" | "theme_rose" => {
                        if let Some(c) = Rgba::from_hex(value) {
                            config.palette.active = c;
                        }
                    }
                    "hover_time" => config.hover_time = millis(value),
                    "zoom_time" => config.zoom_time = millis(value),
                    "click_time" => config.click_time = millis(value),
                    "bounce_time" => config.bounce_time = millis(value),
                    "move_time" => config.move_time = millis(value),
                    "glow_time" => config.glow_time = millis(value),
                    "hide_time" => config.hide_time = millis(value),
                    "fade_time" => config.fade_time = millis(value),
                    _ => {}
                }
            }
        }

        // Older configs used a single dock background colour; keep honouring
        // it as the base colour unless the overall theme sets its own base.
        if !base_from_theme {
            if let Some(base) = legacy_color.as_deref().and_then(Rgba::from_hex) {
                config.palette.base = base;
            }
        }

        if let Ok(value) = std::env::var("WARM_MOON_OPACITY") {
            if let Ok(v) = value.trim().parse::<f64>() {
                config.opacity = v.clamp(0.0, 1.0);
            }
        }

        config
    }

    /// Writes the current values back to the config file, creating the
    /// directory when needed.
    pub fn store(&self) {
        let mut text = String::new();
        text.push_str("# Warm Moon configuration\n");
        text.push_str("# Background opacity, 0.0 (transparent) to 1.0 (opaque).\n");
        text.push_str(&format!("opacity = {:.3}\n", self.opacity));
        if let Some(gap) = self.gap {
            text.push_str("# Space between icons, in pixels at the normal icon size.\n");
            text.push_str(&format!("gap = {:.1}\n", gap));
        }
        if let Some(radius) = self.radius {
            text.push_str("# Corner radius of the dock background, in pixels.\n");
            text.push_str(&format!("radius = {:.0}\n", radius));
        }
        if let Some(edge_gap) = self.edge_gap {
            text.push_str("# Gap between the dock and the screen edge, in pixels.\n");
            text.push_str(&format!("edge_gap = {:.0}\n", edge_gap));
        }
        if let Some(gap) = self.bar_vertical_gap {
            text.push_str("# Gap between the top bar and the top screen edge, in pixels.\n");
            text.push_str(&format!("bar_vertical_gap = {:.0}\n", gap));
        }
        if let Some(gap) = self.bar_horizontal_gap {
            text.push_str("# Gap between the top bar and the side screen edges, in pixels.\n");
            text.push_str(&format!("bar_horizontal_gap = {:.0}\n", gap));
        }
        if let Some(height) = self.bar_height {
            text.push_str("# Height of the top bar, in pixels; its contents scale with it.\n");
            text.push_str(&format!("bar_height = {:.0}\n", height));
        }
        if let Some(split) = self.bar_split {
            text.push_str("# Split the top bar into separated bars: workspace, music, clock and status.\n");
            text.push_str(&format!("bar_split = {split}\n"));
        }
        if let Some(radius) = self.bar_radius {
            text.push_str("# Corner radius of the top bar and its shadow, in pixels.\n");
            text.push_str(&format!("bar_radius = {:.0}\n", radius));
        }
        if let Some(shadow) = self.bar_shadow {
            text.push_str("# Draw the top bar's drop shadow.\n");
            text.push_str(&format!("bar_shadow = {shadow}\n"));
        }
        if let Some(reserve) = self.bar_reserve {
            text.push_str("# Reserve screen space for the bar so maximised windows stop below it.\n");
            text.push_str(&format!("bar_reserve = {reserve}\n"));
        }
        if let Some(gap) = self.bar_reserve_gap {
            text.push_str("# Extra reserved space below the bar, in pixels.\n");
            text.push_str(&format!("bar_reserve_gap = {:.0}\n", gap));
        }
        text.push_str("# Overall theme colours, #rrggbb.\n");
        text.push_str("# Defaults are Rosé Pine Moon; pick a preset in Settings > Theme.\n");
        for key in PaletteKey::ALL {
            text.push_str(&format!(
                "{} = {}\n",
                key.config_key(),
                self.palette.get(key).to_hex()
            ));
        }
        let durations = [
            ("hover_time", self.hover_time, "Hover-lighten duration, milliseconds."),
            ("zoom_time", self.zoom_time, "Icon zoom duration, milliseconds."),
            ("click_time", self.click_time, "Click darken duration, milliseconds."),
            ("bounce_time", self.bounce_time, "Launch bounce duration, milliseconds."),
            ("move_time", self.move_time, "Item add/remove slide duration, milliseconds."),
            ("glow_time", self.glow_time, "Focused-app glow fade duration, milliseconds."),
            ("hide_time", self.hide_time, "Auto-hide duration, milliseconds."),
            ("fade_time", self.fade_time, "Auto-hide fade duration, milliseconds."),
        ];
        for (key, value, comment) in durations {
            if let Some(value) = value {
                text.push_str(&format!("# {comment}\n{key} = {value:.0}\n"));
            }
        }

        let path = config_path();
        if let Some(dir) = path.parent() {
            if let Err(err) = std::fs::create_dir_all(dir) {
                eprintln!("warm-moon: could not create {}: {err}", dir.display());
                return;
            }
        }
        if let Err(err) = std::fs::write(&path, text) {
            eprintln!("warm-moon: could not write {}: {err}", path.display());
        }
    }

}

/// Parses a millisecond duration, clamped to a sane range.
fn millis(value: &str) -> Option<f64> {
    value
        .trim()
        .parse::<f64>()
        .ok()
        .map(|v| v.clamp(0.0, 5000.0))
}

fn config_path() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME") {
        return PathBuf::from(dir).join("warm-moon/config");
    }
    std::env::var_os("HOME")
        .map(|home| PathBuf::from(home).join(".config/warm-moon/config"))
        .unwrap_or_else(|| PathBuf::from("/tmp/warm-moon-config"))
}
