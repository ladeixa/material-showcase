use std::collections::BTreeMap;

use crate::kitty::{format_hex_rgb, parse_hex_rgb};

/// Semantic Material 3 Expressive color palette used identically in Standalone and End4Dots modes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaterialPalette {
    pub background: u32,
    pub foreground: u32,
    pub primary: u32,
    pub primary_container: u32,
    pub on_primary_container: u32,
    pub secondary: u32,
    pub tertiary: u32,
    pub outline_variant: u32,
    pub error: u32,
}

impl MaterialPalette {
    /// Look up one of the built-in Material 3 Expressive standalone presets.
    #[must_use]
    #[allow(clippy::unreadable_literal)]
    pub fn from_preset(name: &str) -> Self {
        match name.trim().to_ascii_lowercase().as_str() {
            "ocean-teal" => Self {
                background: 0x0F1517,
                foreground: 0xDEE3E6,
                primary: 0x82D3E0,
                primary_container: 0x1E4E57,
                on_primary_container: 0xBCEFF8,
                secondary: 0xB1CBD0,
                tertiary: 0xBAC6EA,
                outline_variant: 0x3F484A,
                error: 0xFFB4AB,
            },
            "warm-amber" => Self {
                background: 0x151311,
                foreground: 0xE8E1DD,
                primary: 0xDCC1AE,
                primary_container: 0x564334,
                on_primary_container: 0xFADDC9,
                secondary: 0xD6C3B6,
                tertiary: 0xE3C0A6,
                outline_variant: 0x4A4644,
                error: 0xFFB4AB,
            },
            "rose-quartz" => Self {
                background: 0x171215,
                foreground: 0xEAE0E4,
                primary: 0xF5B7D1,
                primary_container: 0x67374D,
                on_primary_container: 0xFFD8E7,
                secondary: 0xDEC0CC,
                tertiary: 0xF3BD9B,
                outline_variant: 0x4D4449,
                error: 0xFFB4AB,
            },
            // Default: Material 3 Expressive Tonal Violet
            _ => Self {
                background: 0x141218,
                foreground: 0xE6E0E9,
                primary: 0xD0BCFF,
                primary_container: 0x4F378B,
                on_primary_container: 0xEADDFF,
                secondary: 0xCCC2DC,
                tertiary: 0xEFB8C8,
                outline_variant: 0x49454F,
                error: 0xF2B8B5,
            },
        }
    }

    /// Apply optional `#RRGGBB` token overrides from `config.toml` `[theme.custom_colors]`.
    pub fn apply_overrides(&mut self, overrides: &BTreeMap<String, String>) {
        for (key, hex) in overrides {
            let Some(rgb) = parse_hex_rgb(hex) else {
                continue;
            };
            match key.as_str() {
                "background" | "surface" => self.background = rgb,
                "foreground" | "on_surface" => self.foreground = rgb,
                "primary" => self.primary = rgb,
                "primary_container" => self.primary_container = rgb,
                "on_primary_container" => self.on_primary_container = rgb,
                "secondary" => self.secondary = rgb,
                "tertiary" => self.tertiary = rgb,
                "outline_variant" => self.outline_variant = rgb,
                "error" => self.error = rgb,
                _ => {}
            }
        }
    }

    /// Derive the smooth 6-stop vertical gradient used by CAVA.
    #[must_use]
    pub fn cava_gradient(&self) -> [String; 6] {
        [
            format_hex_rgb(self.primary_container),
            format_hex_rgb(blend_rgb(self.primary_container, self.primary, 0.50)),
            format_hex_rgb(self.primary),
            format_hex_rgb(blend_rgb(self.primary, self.secondary, 0.50)),
            format_hex_rgb(self.tertiary),
            format_hex_rgb(blend_rgb(self.tertiary, self.on_primary_container, 0.40)),
        ]
    }

    /// Synthesize a full Kitty color map that preserves BOTH:
    /// - `background == color0` (so CMatrix stays transparent at configured opacity)
    /// - End4Dots-compatible semantic 256-color slots (`color255`, `color254`, `color253`,
    ///   `color251`, `color250`, `color249`, `color245`) so Clock and Fastfetch render
    ///   identically in Standalone and End4Dots modes!
    #[must_use]
    pub fn to_kitty_colors(&self) -> BTreeMap<String, u32> {
        let mut m = BTreeMap::new();
        m.insert("background".to_string(), self.background);
        m.insert("foreground".to_string(), self.foreground);
        m.insert("cursor".to_string(), self.foreground);
        m.insert("selection_background".to_string(), self.primary_container);
        m.insert(
            "selection_foreground".to_string(),
            self.on_primary_container,
        );

        // Standard ANSI 0..15 (color0 == background guarantees CMatrix transparency!)
        m.insert("color0".to_string(), self.background);
        m.insert("color1".to_string(), self.error);
        m.insert(
            "color2".to_string(),
            blend_rgb(self.primary, self.tertiary, 0.35),
        );
        m.insert("color3".to_string(), self.tertiary);
        m.insert("color4".to_string(), self.primary);
        m.insert("color5".to_string(), self.primary);
        m.insert("color6".to_string(), self.secondary);
        m.insert("color7".to_string(), self.foreground);
        m.insert("color8".to_string(), self.outline_variant);
        m.insert("color9".to_string(), self.error);
        m.insert("color10".to_string(), self.on_primary_container);
        m.insert("color11".to_string(), self.tertiary);
        m.insert("color12".to_string(), self.primary);
        m.insert(
            "color13".to_string(),
            blend_rgb(self.primary, self.foreground, 0.25),
        );
        m.insert("color14".to_string(), self.secondary);
        m.insert("color15".to_string(), self.foreground);

        // Semantic Material 3 slots matching End4Dots indices
        m.insert("color255".to_string(), self.primary);
        m.insert("color254".to_string(), self.primary_container);
        m.insert("color253".to_string(), self.secondary);
        m.insert("color252".to_string(), self.outline_variant);
        m.insert("color251".to_string(), self.tertiary);
        m.insert(
            "color250".to_string(),
            blend_rgb(self.primary, self.outline_variant, 0.40),
        );
        m.insert("color249".to_string(), self.error);
        m.insert("color245".to_string(), self.outline_variant);
        m
    }
}

#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn blend_rgb(c1: u32, c2: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let r1 = f32::from(((c1 >> 16) & 0xFF) as u8);
    let g1 = f32::from(((c1 >> 8) & 0xFF) as u8);
    let b1 = f32::from((c1 & 0xFF) as u8);

    let r2 = f32::from(((c2 >> 16) & 0xFF) as u8);
    let g2 = f32::from(((c2 >> 8) & 0xFF) as u8);
    let b2 = f32::from((c2 & 0xFF) as u8);

    let r = (r1 + (r2 - r1) * t).round().clamp(0.0, 255.0) as u32;
    let g = (g1 + (g2 - g1) * t).round().clamp(0.0, 255.0) as u32;
    let b = (b1 + (b2 - b1) * t).round().clamp(0.0, 255.0) as u32;
    (r << 16) | (g << 8) | b
}
