//! Conversation appearance: built-in chat themes and per-chat overrides.
//!
//! This layer sits *on top of* the existing global [`crate::theme::Palette`]
//! (see `src/theme.rs`): the global palette still drives the whole window,
//! and a resolved chat appearance only recolors the conversation view
//! (its `chat`, bubble and accent tokens), bubble shape, message text
//! size, density and wallpaper. Nothing here replaces the theme system,
//! custom JSON palettes, or the wallpaper cache in `src/wallpaper.rs`.

use std::collections::BTreeMap;
use std::path::PathBuf;

use egui::Color32;
use serde::{Deserialize, Serialize};

use crate::theme::Palette;

/// Format version of [`ChatAppearance`]. Imported JSON with any other
/// version is refused rather than guessed at.
pub const CHAT_APPEARANCE_VERSION: u32 = 1;
/// Bubble corner radius when the appearance does not set one.
pub const DEFAULT_RADIUS: f32 = 10.0;
/// Message text size when the appearance does not set one (the size every
/// built-in theme uses today).
pub const DEFAULT_FONT_SIZE: f32 = 14.5;
/// Bounds for a custom bubble radius, in points.
pub const RADIUS_RANGE: (f32, f32) = (0.0, 24.0);
/// Bounds for a custom message font size, in points.
pub const FONT_SIZE_RANGE: (f32, f32) = (11.0, 19.0);

fn rgb([r, g, b]: [u8; 3]) -> Color32 {
    Color32::from_rgb(r, g, b)
}

fn rgba(color: Color32) -> [u8; 3] {
    [color.r(), color.g(), color.b()]
}

/// A built-in conversation theme. `Inherit` keeps the global palette.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatThemeId {
    #[default]
    Inherit,
    RustEmber,
    Obsidian,
    Midnight,
    Nord,
    Catppuccin,
    Forest,
    Paper,
}

impl ChatThemeId {
    /// Every choice Settings offers, after `Inherit`.
    pub const ALL: [Self; 7] = [
        Self::RustEmber,
        Self::Obsidian,
        Self::Midnight,
        Self::Nord,
        Self::Catppuccin,
        Self::Forest,
        Self::Paper,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Inherit => "Inherit theme",
            Self::RustEmber => "Rust Ember",
            Self::Obsidian => "Obsidian",
            Self::Midnight => "Midnight",
            Self::Nord => "Nord",
            Self::Catppuccin => "Catppuccin",
            Self::Forest => "Forest",
            Self::Paper => "Paper",
        }
    }

    /// The signature accent of the theme, for swatches and previews.
    pub fn accent(self, base: &Palette) -> Color32 {
        self.palette(base).accent
    }

    /// The palette this theme imposes on a conversation, derived from the
    /// base by replacing the chat tokens. `Inherit` returns `base` as-is.
    /// Only conversation-facing fields change; window/panel/surface stay
    /// with the base palette so the rest of the app is untouched unless
    /// the conversation view draws them.
    pub fn palette(self, base: &Palette) -> Palette {
        match self {
            Self::Inherit => *base,
            Self::RustEmber => Self::ember(base),
            Self::Obsidian => Self::obsidian(base),
            Self::Midnight => Self::midnight(base),
            Self::Nord => Self::nord(base),
            Self::Catppuccin => Self::catppuccin(base),
            Self::Forest => Self::forest(base),
            Self::Paper => Self::paper(base),
        }
    }

    fn chat(
        base: &Palette,
        dark: bool,
        chat: [u8; 3],
        bubble_in: [u8; 3],
        bubble_out: [u8; 3],
        accent: [u8; 3],
        link: [u8; 3],
    ) -> Palette {
        let mut palette = if dark {
            Palette::dark()
        } else {
            Palette::light()
        };
        // Keep the window chrome of the chosen base look the same in the
        // conversation header/composer as outside it where the theme does
        // not care: only the tokens below are conversation-specific.
        palette.window = base.window;
        palette.panel = base.panel;
        palette.surface = base.surface;
        palette.surface_hover = base.surface_hover;
        palette.surface_active = base.surface_active;
        palette.outline = base.outline;
        palette.chat = rgb(chat);
        palette.bubble_in = rgb(bubble_in);
        palette.bubble_out = rgb(bubble_out);
        palette.accent = rgb(accent);
        palette.accent_hover = rgb(accent);
        palette.link = rgb(link);
        palette.read = rgb(link);
        palette.bubbles = base.bubbles;
        palette
    }

    /// Rust Ember: warm copper/orange on a near-black ember brown.
    fn ember(base: &Palette) -> Palette {
        Self::chat(
            base,
            true,
            [0x1a, 0x12, 0x0b],
            [0x2b, 0x1d, 0x12],
            [0x8a, 0x3c, 0x12],
            [0xe8, 0x59, 0x0c],
            [0xff, 0xc3, 0x8a],
        )
    }

    /// Obsidian: true OLED black.
    fn obsidian(base: &Palette) -> Palette {
        Self::chat(
            base,
            true,
            [0x00, 0x00, 0x00],
            [0x0a, 0x0a, 0x0a],
            [0x2c, 0x2c, 0x2e],
            [0xf5, 0xf5, 0xf7],
            [0xa8, 0xc7, 0xfa],
        )
    }

    /// Midnight: deep blue.
    fn midnight(base: &Palette) -> Palette {
        Self::chat(
            base,
            true,
            [0x0a, 0x11, 0x28],
            [0x16, 0x23, 0x3f],
            [0x1d, 0x4e, 0x89],
            [0x5b, 0x8d, 0xef],
            [0x9e, 0xc3, 0xff],
        )
    }

    /// Nord-inspired polar-night blues.
    fn nord(base: &Palette) -> Palette {
        Self::chat(
            base,
            true,
            [0x2e, 0x34, 0x40],
            [0x3b, 0x42, 0x52],
            [0x3e, 0x59, 0x7e],
            [0x88, 0xc0, 0xd0],
            [0xd8, 0xde, 0xe9],
        )
    }

    /// Catppuccin-inspired (Mocha) mauve greys.
    fn catppuccin(base: &Palette) -> Palette {
        let mut palette = Self::chat(
            base,
            true,
            [0x1e, 0x1e, 0x2e],
            [0x31, 0x32, 0x44],
            [0x45, 0x47, 0x5a],
            [0xba, 0xe0, 0xfd],
            [0xba, 0xe0, 0xfd],
        );
        palette.text = rgb([0xcd, 0xd6, 0xf4]);
        palette.secondary = rgb([0xa6, 0xad, 0xc8]);
        palette.dim = rgb([0x94, 0x95, 0xb5]);
        palette.on_accent = rgb([0x1e, 0x1e, 0x2e]);
        palette
    }

    /// Forest green.
    fn forest(base: &Palette) -> Palette {
        Self::chat(
            base,
            true,
            [0x0d, 0x1f, 0x16],
            [0x1b, 0x33, 0x25],
            [0x25, 0x6b, 0x3a],
            [0x7f, 0xb0, 0x69],
            [0xc5, 0xe8, 0xa9],
        )
    }

    /// Paper: a warm light theme.
    fn paper(base: &Palette) -> Palette {
        let mut palette = Self::chat(
            base,
            false,
            [0xf5, 0xef, 0xe6],
            [0xff, 0xfd, 0xf8],
            [0xee, 0xd9, 0xae],
            [0xb3, 0x54, 0x1e],
            [0x9a, 0x44, 0x14],
        );
        palette.text = rgb([0x33, 0x30, 0x2b]);
        palette.secondary = rgb([0x66, 0x5d, 0x4f]);
        palette.dim = rgb([0x77, 0x6d, 0x5e]);
        palette
    }
}

/// How much room a message bubble gets around its contents.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatDensity {
    Compact,
    #[default]
    Comfortable,
    Spacious,
}

impl ChatDensity {
    pub const ALL: [Self; 3] = [Self::Compact, Self::Comfortable, Self::Spacious];

    pub fn label(self) -> &'static str {
        match self {
            Self::Compact => "Compact",
            Self::Comfortable => "Comfortable",
            Self::Spacious => "Spacious",
        }
    }

    /// Extra vertical padding added to (or taken from) a bubble's normal
    /// top/bottom margin, in points per side.
    pub fn vertical_delta(self) -> i8 {
        match self {
            Self::Compact => -3,
            Self::Comfortable => 0,
            Self::Spacious => 5,
        }
    }

    /// Vertical gap between consecutive messages inside one run.
    pub fn message_gap(self) -> f32 {
        match self {
            Self::Compact => 1.5,
            Self::Comfortable => 3.0,
            Self::Spacious => 6.0,
        }
    }

    /// Extra space above the first message of a run from another sender/side.
    pub fn group_gap(self) -> f32 {
        match self {
            Self::Compact => 3.0,
            Self::Comfortable => 5.0,
            Self::Spacious => 9.0,
        }
    }
}

/// What sits behind the bubbles, beyond the theme's chat colour.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum ChatBackground {
    /// The resolved palette's chat colour (with the wallpaper doodles as
    /// the global wallpaper setting asks).
    #[default]
    Theme,
    /// A solid colour, no doodles.
    Solid([u8; 3]),
    /// A lightweight drawn pattern over the chat colour.
    Pattern(crate::wallpaper::Pattern),
    /// A local image file, decoded through the wallpaper cache with its
    /// dimension limits. The path is the app's own copied wallpaper.
    Image(PathBuf),
}

/// One chat appearance: a global default, or a per-chat override with the
/// same shape. `None` fields inherit from the global default (and the
/// built-in theme inherits the global palette).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChatAppearance {
    #[serde(default = "current_version")]
    pub version: u32,
    #[serde(default)]
    pub theme: ChatThemeId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent: Option<[u8; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bubble_in: Option<[u8; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bubble_out: Option<[u8; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f32>,
    #[serde(default)]
    pub density: ChatDensity,
    #[serde(default)]
    pub background: ChatBackground,
}

fn current_version() -> u32 {
    CHAT_APPEARANCE_VERSION
}

impl Default for ChatAppearance {
    fn default() -> Self {
        Self {
            version: CHAT_APPEARANCE_VERSION,
            theme: ChatThemeId::Inherit,
            accent: None,
            bubble_in: None,
            bubble_out: None,
            radius: None,
            font_size: None,
            density: ChatDensity::Comfortable,
            background: ChatBackground::Theme,
        }
    }
}

impl ChatAppearance {
    /// Whether this appearance changes anything from a plain inherit.
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// The appearance with every value brought inside its supported
    /// range, so a hand-edited or imported file cannot ask for a
    /// half-point font or a 900-point corner.
    pub fn sanitized(mut self) -> Self {
        self.version = CHAT_APPEARANCE_VERSION;
        if let Some(radius) = self.radius {
            self.radius = Some(radius.clamp(RADIUS_RANGE.0, RADIUS_RANGE.1));
        }
        if let Some(size) = self.font_size {
            self.font_size = Some(size.clamp(FONT_SIZE_RANGE.0, FONT_SIZE_RANGE.1));
        }
        self
    }

    /// Merge `over` (a per-chat override) onto `self` (the global
    /// default), field by field: unset fields and an inherited theme
    /// fall through to the global, everything else wins. Density and
    /// background come from `over` only when `over` was stored at all,
    /// because they have no "unset" form; callers pass `None` for
    /// "no override", which keeps the global values.
    pub fn merged_with(&self, over: Option<&Self>) -> Self {
        let Some(over) = over else {
            return self.clone();
        };
        Self {
            version: CHAT_APPEARANCE_VERSION,
            theme: if over.theme == ChatThemeId::Inherit {
                self.theme
            } else {
                over.theme
            },
            accent: over.accent.or(self.accent),
            bubble_in: over.bubble_in.or(self.bubble_in),
            bubble_out: over.bubble_out.or(self.bubble_out),
            radius: over.radius.or(self.radius),
            font_size: over.font_size.or(self.font_size),
            density: over.density,
            background: over.background.clone(),
        }
    }

    /// Export this appearance as JSON for import on another install.
    pub fn to_json(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self).map_err(|error| error.to_string())
    }

    /// Import an appearance exported by [`Self::to_json`]. A different
    /// format version, malformed JSON and out-of-range values are
    /// refused or clamped, never applied blindly.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let parsed: Self = serde_json::from_str(text).map_err(|error| error.to_string())?;
        if parsed.version != CHAT_APPEARANCE_VERSION {
            return Err(format!(
                "unsupported chat appearance version {} (expected {})",
                parsed.version, CHAT_APPEARANCE_VERSION
            ));
        }
        Ok(parsed.sanitized())
    }
}

/// The appearance a conversation actually draws with, after theme,
/// custom colours and overrides are resolved against the global palette.
#[derive(Clone, Debug)]
pub struct Resolved {
    pub palette: Palette,
    /// Bubble corner radius in points (0 for square).
    pub radius: u8,
    /// Multiplier for the normal message text size.
    pub font_scale: f32,
    pub density: ChatDensity,
    pub background: ChatBackground,
}

impl Resolved {
    /// Resolve `global` with the optional per-chat `over` against the
    /// global application palette `base`.
    pub fn resolve(base: &Palette, global: &ChatAppearance, over: Option<&ChatAppearance>) -> Self {
        let appearance = global.merged_with(over).sanitized();
        let mut palette = appearance.theme.palette(base);
        if let Some(accent) = appearance.accent {
            palette.accent = rgb(accent);
            palette.accent_hover = rgb(accent);
        }
        if let Some(bubble_in) = appearance.bubble_in {
            palette.bubble_in = rgb(bubble_in);
        }
        if let Some(bubble_out) = appearance.bubble_out {
            palette.bubble_out = rgb(bubble_out);
        }
        Self {
            radius: appearance
                .radius
                .unwrap_or(DEFAULT_RADIUS)
                .round()
                .clamp(RADIUS_RANGE.0, RADIUS_RANGE.1) as u8,
            font_scale: appearance.font_size.unwrap_or(DEFAULT_FONT_SIZE) / DEFAULT_FONT_SIZE,
            density: appearance.density,
            background: appearance.background,
            palette,
        }
    }

    /// Accessibility warnings for this resolution: body text and links
    /// that would fall under WCAG AA (4.5:1), and ticks/icons under
    /// 3:1, on either bubble as [`Palette::on_bubble`] would draw them.
    /// Empty when the appearance is comfortably readable.
    pub fn contrast_warnings(&self) -> Vec<&'static str> {
        let mut warnings = Vec::new();
        for own in [false, true] {
            let on_bubble = self.palette.on_bubble(own);
            let fill = if own {
                self.palette.bubble_out
            } else {
                self.palette.bubble_in
            };
            if crate::theme::contrast(on_bubble.text, fill) < 4.5 {
                warnings.push("Message text is hard to read on its bubble");
            }
            if crate::theme::contrast(on_bubble.link, fill) < 4.5
                && !warnings.contains(&"Links inside bubbles are hard to read")
            {
                warnings.push("Links inside bubbles are hard to read");
            }
            if crate::theme::contrast(on_bubble.read, fill) < 3.0
                && !warnings.contains(&"Read ticks lack contrast on bubbles")
            {
                warnings.push("Read ticks lack contrast on bubbles");
            }
        }
        warnings
    }

    /// The resolved palette as stored RGB triples, for persistence in
    /// older tools that only know colours. Unused by the UI.
    pub fn bubble_colors(&self) -> ([u8; 3], [u8; 3], [u8; 3]) {
        (
            rgba(self.palette.accent),
            rgba(self.palette.bubble_in),
            rgba(self.palette.bubble_out),
        )
    }
}

/// Per-chat overrides keyed by canonical chat id, as account settings
/// store them.
pub type ChatOverrides = BTreeMap<String, ChatAppearance>;

#[cfg(test)]
mod tests {
    use super::*;

    fn ratio(a: Color32, b: Color32) -> f32 {
        crate::theme::contrast(a, b)
    }

    #[test]
    fn every_built_in_theme_keeps_body_text_readable() {
        for theme in ChatThemeId::ALL {
            for base in [Palette::dark(), Palette::light()] {
                let palette = theme.palette(&base);
                for own in [false, true] {
                    let on_bubble = palette.on_bubble(own);
                    let fill = if own {
                        palette.bubble_out
                    } else {
                        palette.bubble_in
                    };
                    assert!(
                        ratio(on_bubble.text, fill) >= 4.5,
                        "{theme:?} own={own} text contrast {}",
                        ratio(on_bubble.text, fill)
                    );
                }
                let resolved = Resolved {
                    palette,
                    radius: 10,
                    font_scale: 1.0,
                    density: ChatDensity::Comfortable,
                    background: ChatBackground::Theme,
                };
                assert!(
                    resolved.contrast_warnings().is_empty(),
                    "{theme:?}: {:?}",
                    resolved.contrast_warnings()
                );
            }
        }
    }

    #[test]
    fn obsidian_is_true_black_and_paper_is_light() {
        let base = Palette::dark();
        assert_eq!(ChatThemeId::Obsidian.palette(&base).chat, Color32::BLACK);
        let paper = ChatThemeId::Paper.palette(&base);
        assert!(!paper.dark);
        assert!(paper.chat.r() > 200);
    }

    #[test]
    fn custom_colours_and_sizing_apply_and_clamp() {
        let base = Palette::dark();
        let global = ChatAppearance {
            theme: ChatThemeId::Midnight,
            accent: Some([1, 2, 3]),
            radius: Some(900.0),
            font_size: Some(99.0),
            ..Default::default()
        };
        let resolved = Resolved::resolve(&base, &global, None);
        assert_eq!(resolved.palette.accent, rgb([1, 2, 3]));
        assert_eq!(resolved.radius, 24);
        assert!((resolved.font_scale - FONT_SIZE_RANGE.1 / DEFAULT_FONT_SIZE).abs() < 0.001);
    }

    #[test]
    fn per_chat_override_merges_field_by_field() {
        let global = ChatAppearance {
            theme: ChatThemeId::Nord,
            accent: Some([9, 9, 9]),
            radius: Some(4.0),
            density: ChatDensity::Spacious,
            ..Default::default()
        };
        let over = ChatAppearance {
            bubble_out: Some([7, 7, 7]),
            ..Default::default()
        };
        let merged = global.merged_with(Some(&over));
        assert_eq!(merged.theme, ChatThemeId::Nord);
        assert_eq!(merged.accent, Some([9, 9, 9]));
        assert_eq!(merged.radius, Some(4.0));
        assert_eq!(merged.bubble_out, Some([7, 7, 7]));
    }

    #[test]
    fn import_export_round_trips_and_refuses_other_versions() {
        let appearance = ChatAppearance {
            theme: ChatThemeId::Forest,
            accent: Some([12, 34, 56]),
            radius: Some(6.0),
            density: ChatDensity::Compact,
            background: ChatBackground::Pattern(crate::wallpaper::Pattern::Dots),
            ..Default::default()
        };
        let json = appearance.to_json().unwrap();
        assert_eq!(
            ChatAppearance::from_json(&json).unwrap(),
            appearance.sanitized()
        );
        let future = json.replace(
            &format!("\"version\": {}", CHAT_APPEARANCE_VERSION),
            "\"version\": 99",
        );
        assert!(ChatAppearance::from_json(&future).is_err());
        assert!(ChatAppearance::from_json("not json").is_err());
    }

    #[test]
    fn unreadable_custom_bubbles_are_reported() {
        let base = Palette::dark();
        let global = ChatAppearance {
            bubble_in: Some([230, 230, 230]),
            bubble_out: Some([240, 240, 240]),
            ..Default::default()
        };
        let resolved = Resolved::resolve(&base, &global, None);
        assert!(!resolved.contrast_warnings().is_empty());
    }

    #[test]
    fn density_metrics_increase_monotonically_and_preserve_comfortable_baseline() {
        assert_eq!(ChatDensity::Comfortable.vertical_delta(), 0);
        assert_eq!(ChatDensity::Comfortable.message_gap(), 3.0);
        assert_eq!(ChatDensity::Comfortable.group_gap(), 5.0);

        assert!(ChatDensity::Compact.vertical_delta() < ChatDensity::Comfortable.vertical_delta());
        assert!(ChatDensity::Comfortable.vertical_delta() < ChatDensity::Spacious.vertical_delta());
        assert!(ChatDensity::Compact.message_gap() < ChatDensity::Comfortable.message_gap());
        assert!(ChatDensity::Comfortable.message_gap() < ChatDensity::Spacious.message_gap());
        assert!(ChatDensity::Compact.group_gap() < ChatDensity::Comfortable.group_gap());
        assert!(ChatDensity::Comfortable.group_gap() < ChatDensity::Spacious.group_gap());

        for density in ChatDensity::ALL {
            let appearance = ChatAppearance {
                density,
                ..Default::default()
            };
            let json = appearance.to_json().expect("serializes");
            assert_eq!(
                ChatAppearance::from_json(&json).expect("parses").density,
                density
            );
        }
    }
}
