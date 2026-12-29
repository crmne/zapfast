//! Colors, typography, icons, and base widgets.
//!
//! The UI uses Inter's font weights and Lucide icons. [`Palette`] holds all
//! light and dark theme colors.

use crate::bidi::{PainterExt as _, ResponseExt as _};
use egui::{Color32, CornerRadius, Response, Sense, Stroke, Vec2};

/// A local JSON palette, known by its filename in the themes directory.
pub type CustomTheme = fastframe_theme::CustomTheme<Palette>;

/// The palettes Settings offers: local files, the shared presets, and on
/// Linux the live Omarchy palette.
pub type Catalog = fastframe_theme::Catalog<Palette>;

/// What a normal launch adds to the catalogue. Demos and tests leave it out
/// and stay isolated from the desktop and its files.
pub const DESKTOP_THEMES: fastframe_theme::DesktopThemes = fastframe_theme::DesktopThemes {
    slug: "zapfast",
    omarchy_template: include_str!("../contrib/omarchy/zapfast.json.tpl"),
    // Every template ZapFast shipped before, so an untouched copy installed
    // by an older release is replaced with the current one.
    omarchy_previous_templates: &[include_str!(
        "../contrib/omarchy/previous/zapfast-1.json.tpl"
    )],
    presets: true,
};

/// The shared palettes, as ZapFast reads them.
pub fn presets() -> impl Iterator<Item = CustomTheme> {
    fastframe_theme::presets::themes::<Palette>()
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Palette {
    pub dark: bool,
    pub window: Color32,
    pub panel: Color32,
    pub surface: Color32,
    pub surface_hover: Color32,
    pub surface_active: Color32,
    pub outline: Color32,
    pub text: Color32,
    pub secondary: Color32,
    pub dim: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    pub on_accent: Color32,
    pub danger: Color32,
    pub warning: Color32,
    pub overlay: Color32,
    pub shadow: Color32,
    /// Conversation background behind message bubbles.
    pub chat: Color32,
    /// Incoming message bubble.
    pub bubble_in: Color32,
    /// Outgoing message bubble.
    pub bubble_out: Color32,
    pub link: Color32,
    /// Read-receipt blue.
    pub read: Color32,
    /// The outline around focused controls and the field being typed in.
    /// Unset, it follows `accent`; read it through [`Palette::focus`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus: Option<Color32>,
    /// How message bubbles are shaped. A palette file cannot set it: it
    /// comes with the base the file starts from. The copy of a palette
    /// cached in settings remembers it, because the window is made before
    /// the file is read. WhatsApp's is left out, as caches always did.
    #[serde(default, skip_serializing_if = "BubbleStyle::is_whatsapp")]
    pub bubbles: BubbleStyle,
}

/// The shape of message bubbles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BubbleStyle {
    /// Softly rounded, lifted by a shadow, with a tail at the top of a run.
    #[default]
    WhatsApp,
    /// As macOS Messages draws them: rounder, flat, with a curled tail under
    /// the last message of a run.
    Messages,
}

impl BubbleStyle {
    // Serde passes the field by reference.
    #[allow(clippy::trivially_copy_pass_by_ref)]
    fn is_whatsapp(&self) -> bool {
        *self == Self::WhatsApp
    }
}

impl Palette {
    pub fn dark() -> Self {
        Self {
            dark: true,
            window: Color32::from_rgb(0x0b, 0x14, 0x1a),
            panel: Color32::from_rgb(0x11, 0x1b, 0x21),
            surface: Color32::from_rgb(0x20, 0x2c, 0x33),
            surface_hover: Color32::from_rgb(0x2a, 0x39, 0x42),
            surface_active: Color32::from_rgb(0x35, 0x44, 0x4d),
            outline: Color32::from_rgb(0x22, 0x2d, 0x34),
            text: Color32::from_rgb(0xe9, 0xed, 0xef),
            // Secondary and dim text reach WCAG AA (4.5:1) on the window,
            // panel, surface, and menu colours.
            secondary: Color32::from_rgb(0x97, 0xa5, 0xae),
            dim: Color32::from_rgb(0x8a, 0x98, 0x9f),
            accent: Color32::from_rgb(0x00, 0xa8, 0x84),
            accent_hover: Color32::from_rgb(0x06, 0xcf, 0x9c),
            on_accent: Color32::from_rgb(0x0b, 0x14, 0x1a),
            danger: Color32::from_rgb(0xf1, 0x5c, 0x6d),
            warning: Color32::from_rgb(0xff, 0xd2, 0x79),
            overlay: Color32::from_rgb(0x23, 0x31, 0x38),
            shadow: Color32::from_black_alpha(140),
            chat: Color32::from_rgb(0x0b, 0x14, 0x1a),
            bubble_in: Color32::from_rgb(0x20, 0x2c, 0x33),
            bubble_out: Color32::from_rgb(0x00, 0x5c, 0x4b),
            link: Color32::from_rgb(0x53, 0xbd, 0xeb),
            read: Color32::from_rgb(0x53, 0xbd, 0xeb),
            focus: None,
            bubbles: BubbleStyle::WhatsApp,
        }
    }

    /// A dark theme in the neutral greys of macOS, with bubbles shaped and
    /// coloured as a default Mac's Messages draws them: others' in its grey,
    /// yours in iMessage blue with white text, shaded down the view. The
    /// accent is the system blue, as on the Mac.
    pub fn messages() -> Self {
        Self {
            dark: true,
            window: Color32::from_rgb(0x1e, 0x1e, 0x1e),
            panel: Color32::from_rgb(0x26, 0x26, 0x27),
            surface: Color32::from_rgb(0x32, 0x32, 0x34),
            surface_hover: Color32::from_rgb(0x3a, 0x3a, 0x3c),
            surface_active: Color32::from_rgb(0x46, 0x46, 0x49),
            outline: Color32::from_rgb(0x38, 0x38, 0x3a),
            text: Color32::from_rgb(0xf5, 0xf5, 0xf7),
            secondary: Color32::from_rgb(0xae, 0xae, 0xb2),
            dim: Color32::from_rgb(0xa4, 0xa4, 0xa9),
            // `NSColor.systemBlue` in Dark Aqua, lightening on hover to
            // Messages' own lighter blue, white on it as on the Mac.
            accent: Color32::from_rgb(0x00, 0x91, 0xff),
            accent_hover: Color32::from_rgb(0x40, 0x9c, 0xff),
            on_accent: Color32::WHITE,
            danger: Color32::from_rgb(0xff, 0x45, 0x3a),
            warning: Color32::from_rgb(0xff, 0xd6, 0x0a),
            overlay: Color32::from_rgb(0x2c, 0x2c, 0x2e),
            shadow: Color32::from_black_alpha(150),
            chat: Color32::from_rgb(0x1e, 0x1e, 0x1e),
            bubble_in: MESSAGES_GRAY_DARK,
            bubble_out: MESSAGES_BLUE_DARK[0],
            link: Color32::from_rgb(0x64, 0xd2, 0xff),
            read: Color32::from_rgb(0x64, 0xd2, 0xff),
            focus: None,
            bubbles: BubbleStyle::Messages,
        }
    }

    /// The Messages theme in macOS's light greys, with Messages' light grey
    /// and its light iMessage blue, white text on it.
    pub fn messages_light() -> Self {
        Self {
            dark: false,
            window: Color32::WHITE,
            panel: Color32::from_rgb(0xf2, 0xf2, 0xf4),
            surface: Color32::from_rgb(0xe8, 0xe8, 0xea),
            surface_hover: Color32::from_rgb(0xde, 0xde, 0xe0),
            surface_active: Color32::from_rgb(0xd1, 0xd1, 0xd6),
            outline: Color32::from_rgb(0xd8, 0xd8, 0xdc),
            text: Color32::from_rgb(0x1d, 0x1d, 0x1f),
            secondary: Color32::from_rgb(0x5e, 0x5e, 0x63),
            dim: Color32::from_rgb(0x64, 0x64, 0x69),
            // `NSColor.systemBlue` in Aqua, deepening on hover to the
            // Mac's own deeper blue, `NSColor.linkColor`.
            accent: Color32::from_rgb(0x00, 0x88, 0xff),
            accent_hover: Color32::from_rgb(0x00, 0x68, 0xda),
            on_accent: Color32::WHITE,
            danger: Color32::from_rgb(0xd7, 0x00, 0x15),
            warning: Color32::from_rgb(0xa0, 0x5a, 0x00),
            overlay: Color32::WHITE,
            shadow: Color32::from_black_alpha(LIGHT_SHADOW_ALPHA),
            chat: Color32::WHITE,
            bubble_in: MESSAGES_GRAY_LIGHT,
            bubble_out: MESSAGES_BLUE_LIGHT[0],
            link: Color32::from_rgb(0x00, 0x66, 0xcc),
            read: Color32::from_rgb(0x00, 0x66, 0xcc),
            focus: None,
            bubbles: BubbleStyle::Messages,
        }
    }

    pub fn light() -> Self {
        Self {
            dark: false,
            window: Color32::from_rgb(0xf0, 0xf2, 0xf5),
            panel: Color32::from_rgb(0xff, 0xff, 0xff),
            surface: Color32::from_rgb(0xf0, 0xf2, 0xf5),
            surface_hover: Color32::from_rgb(0xe6, 0xe9, 0xec),
            surface_active: Color32::from_rgb(0xd9, 0xdd, 0xe1),
            outline: Color32::from_rgb(0xe9, 0xed, 0xef),
            text: Color32::from_rgb(0x11, 0x1b, 0x21),
            // Secondary and dim text reach WCAG AA (4.5:1) on the window,
            // panel, surface, chat, and menu colours. The accent is the green
            // WhatsApp uses in its light theme, readable as text on white and
            // under white button labels.
            secondary: Color32::from_rgb(0x51, 0x5f, 0x67),
            dim: Color32::from_rgb(0x63, 0x6b, 0x72),
            accent: Color32::from_rgb(0x00, 0x80, 0x69),
            accent_hover: Color32::from_rgb(0x00, 0x6e, 0x5a),
            on_accent: Color32::WHITE,
            danger: Color32::from_rgb(0xea, 0x00, 0x38),
            warning: Color32::from_rgb(0xa0, 0x6b, 0x00),
            overlay: Color32::from_rgb(0xff, 0xff, 0xff),
            shadow: Color32::from_black_alpha(LIGHT_SHADOW_ALPHA),
            chat: Color32::from_rgb(0xef, 0xea, 0xe2),
            bubble_in: Color32::from_rgb(0xff, 0xff, 0xff),
            bubble_out: Color32::from_rgb(0xd9, 0xfd, 0xd3),
            link: Color32::from_rgb(0x02, 0x7e, 0xb5),
            // The lighter blue vanished on the green outgoing bubble.
            read: Color32::from_rgb(0x02, 0x7e, 0xb5),
            focus: None,
            bubbles: BubbleStyle::WhatsApp,
        }
    }

    /// The two ends of the gradient your own bubbles run through in the
    /// Messages style, top of the view to bottom: ChatKit draws them with a
    /// dynamic gradient (`CKUIBehavior.shouldUseDynamicGradient`, on for the
    /// Mac). [`Palette::bubble_out`] is the top, the lighter end. A custom
    /// theme's own colour deepens toward the bottom as far as the text on it
    /// stays readable. `None` elsewhere.
    pub fn bubble_out_gradient(&self) -> Option<(Color32, Color32)> {
        (self.bubbles == BubbleStyle::Messages).then(|| {
            let top = self.bubble_out;
            if let Some(blue) = self.messages_blue() {
                return (top, blue[1]);
            }
            let text = self.own_messages_text();
            let mut shade = MESSAGES_SHADE;
            let mut bottom = top.lerp_to_gamma(Color32::BLACK, shade);
            while shade > 0.0 && contrast(text, bottom) < 4.5 {
                shade = (shade - 0.02).max(0.0);
                bottom = top.lerp_to_gamma(Color32::BLACK, shade);
            }
            (top, bottom)
        })
    }

    /// Apple's two blues, while your own Messages bubbles are drawn in them
    /// and not in a custom theme's colour.
    pub fn messages_blue(&self) -> Option<[Color32; 2]> {
        let blue = if self.dark {
            MESSAGES_BLUE_DARK
        } else {
            MESSAGES_BLUE_LIGHT
        };
        (self.bubble_out == blue[0]).then_some(blue)
    }

    /// The text on your own bubbles in the Messages style: the palette's in
    /// the dark, white in the light. On a custom colour too pale for that it
    /// is black or white, one of which always reaches WCAG AA. Apple's blue
    /// keeps Apple's white.
    fn own_messages_text(&self) -> Color32 {
        let usual = if self.dark { self.text } else { Color32::WHITE };
        if self.messages_blue().is_some() || contrast(usual, self.bubble_out) >= 4.5 {
            usual
        } else if contrast(Color32::WHITE, self.bubble_out) >= 4.5 {
            Color32::WHITE
        } else {
            Color32::BLACK
        }
    }

    /// Whether this is the Messages theme's glass: a frosted header, glass
    /// pills and tints, on every platform. Whether the desktop also shows
    /// through the window is [`crate::backdrop::active`].
    pub fn vibrant(&self) -> bool {
        self.bubbles == BubbleStyle::Messages
    }

    /// The chat list's background. Over a window's material it only darkens
    /// it a little; without one, it is the panel's own colour.
    pub fn sidebar(&self) -> Color32 {
        if self.vibrant() && crate::backdrop::active() {
            self.panel.gamma_multiply(SIDEBAR_TINT)
        } else {
            self.panel
        }
    }

    /// The navigation rail's background: the chat list's, one shade darker,
    /// so the two read as separate columns without a line between them. A
    /// translucent sidebar darkens the same way, with a little more of it
    /// opaque.
    pub fn rail(&self) -> Color32 {
        let sidebar = self.sidebar();
        let shade = if self.dark {
            DARK_RAIL_SHADE
        } else {
            RAIL_SHADE
        };
        let keep = 1.0 - shade;
        let channel = |value: u8| (f32::from(value) * keep).round() as u8;
        Color32::from_rgba_premultiplied(
            channel(sidebar.r()),
            channel(sidebar.g()),
            channel(sidebar.b()),
            (f32::from(sidebar.a()) + (255.0 - f32::from(sidebar.a())) * shade).round() as u8,
        )
    }

    /// The conversation's background on a vibrant theme: mostly `color`,
    /// with a little of the material behind the window showing through.
    pub fn vibrant_chat(&self, color: Color32) -> Color32 {
        color.gamma_multiply(CHAT_TINT)
    }

    /// The veil of a vibrant header over the frosted messages under it, a
    /// light one: its name and buttons sit on pills of their own.
    pub fn vibrant_header(&self, color: Color32) -> Color32 {
        // A light veil over dark content reads as fog where a dark one
        // reads as shade, so the light palette's is thinner.
        color.gamma_multiply(if self.dark {
            HEADER_TINT
        } else {
            LIGHT_HEADER_TINT
        })
    }

    /// A glass pill under a vibrant header's name or buttons: much more of
    /// `color` than the veil, so text on it reads over any picture.
    pub fn vibrant_pill(&self, color: Color32) -> Color32 {
        // White glass reads as an opaque box well before dark glass does.
        color.gamma_multiply(if self.dark {
            PILL_TINT
        } else {
            LIGHT_PILL_TINT
        })
    }

    /// A see-through tint of the text colour, for surfaces over a vibrant
    /// window's material: white in a dark palette and black in a light one,
    /// `strength` of the way to opaque, so the blur shows through.
    pub fn tint(&self, strength: f32) -> Color32 {
        let [r, g, b, _] = self.text.to_srgba_unmultiplied();
        Color32::from_rgba_unmultiplied(r, g, b, (strength * 255.0).round() as u8)
    }

    /// Glass: what floats over a vibrant conversation, such as the header's
    /// pills, the composer and the day chips.
    pub fn glass(&self) -> Color32 {
        self.vibrant_pill(self.chat)
    }

    /// The faint edge around glass.
    pub fn glass_edge(&self) -> Stroke {
        Stroke::new(1.0, self.text.gamma_multiply(0.08))
    }

    /// The colour of focus outlines: the theme's `focus`, or its accent.
    pub fn focus(&self) -> Color32 {
        self.focus.unwrap_or(self.accent)
    }

    /// The ring around a focused control filled with `fill`. On an accent
    /// fill, such as a primary button, any focus colour could vanish into
    /// it, so the ring takes the colour drawn on the accent instead.
    pub fn focus_ring(&self, fill: Color32) -> Color32 {
        if fill == self.accent {
            self.on_accent
        } else {
            self.focus()
        }
    }

    /// The palette for a message bubble's contents. Secondary and dim text,
    /// and the read ticks, move toward the text colour just far enough to
    /// stay readable on the bubble: a grey that reads on the panel can vanish
    /// on the outgoing bubble. Works for custom themes as well.
    pub fn on_bubble(&self, own: bool) -> Self {
        let fill = if own { self.bubble_out } else { self.bubble_in };
        // Buttons and icons inside a bubble tint it with the accent, which in
        // Messages is the bubble's own blue: draw them white on your own.
        let own_messages = own && self.bubbles == BubbleStyle::Messages;
        // Light Messages draws your own bubble saturated, with white on it.
        // So does a custom theme whose own text does not read on its bubble,
        // with black where the bubble is pale.
        if own_messages
            && let ink = self.own_messages_text()
            && (!self.dark || ink != self.text)
        {
            // The end of the gradient that is harder to read on, and the
            // colour furthest from the text.
            let (hard, away) = match self.bubble_out_gradient() {
                Some((_, bottom)) if ink == Color32::BLACK => (bottom, Color32::WHITE),
                _ => (fill, Color32::BLACK),
            };
            let soft = readable_on(hard, ink.lerp_to_gamma(fill, 0.2), ink, 4.5);
            return Self {
                text: ink,
                secondary: soft,
                dim: soft,
                link: ink,
                read: ink,
                // Cards inside the bubble wash it with the window colour,
                // and buttons tint it with the accent: a colour further from
                // the text and the text's own keep both visible.
                window: fill.lerp_to_gamma(away, 0.55),
                accent: ink,
                accent_hover: ink,
                on_accent: fill,
                ..*self
            };
        }
        let (accent, on_accent) = if own_messages {
            (Color32::WHITE, fill)
        } else {
            (self.accent, self.on_accent)
        };
        Self {
            secondary: readable_on(fill, self.secondary, self.text, 4.5),
            dim: readable_on(fill, self.dim, self.text, 4.5),
            // Icons need 3:1 (WCAG 1.4.11).
            read: readable_on(fill, self.read, self.text, 3.0),
            accent,
            accent_hover: if own_messages {
                accent
            } else {
                self.accent_hover
            },
            on_accent,
            // The palette's cyan all but vanishes on the blue; white, as in
            // the light palette and in Messages, stands out.
            link: if own_messages {
                Color32::WHITE
            } else {
                self.link
            },
            ..*self
        }
    }

    /// The soft shadow that lifts message bubbles and date chips off the
    /// wallpaper: two points down with a short blur, a little denser than
    /// the palette's own shadow colour, so custom themes steer it. A shadow
    /// alone barely darkens a dark chat; [`Palette::raised_edge`] lights
    /// the top as well.
    pub fn bubble_shadow(&self) -> egui::epaint::Shadow {
        egui::epaint::Shadow {
            offset: [0, 2],
            blur: 6,
            spread: 0,
            color: denser(self.lift_shadow(), SHADOW_DENSITY),
        }
    }

    /// The shadow under a surface that floats over the window for a moment:
    /// menus, toasts, the emoji picker, and egui's own popups.
    pub fn float_shadow(&self) -> egui::epaint::Shadow {
        egui::epaint::Shadow {
            offset: [0, 6],
            blur: 20,
            spread: 0,
            color: self.shadow,
        }
    }

    /// The deeper shadow under a modal surface that holds the window until
    /// it closes: dialogs, the update dialog, and the image preview.
    pub fn modal_shadow(&self) -> egui::epaint::Shadow {
        egui::epaint::Shadow {
            offset: [0, 12],
            blur: 40,
            spread: 0,
            color: self.shadow,
        }
    }

    /// The palette's shadow colour, no heavier than the light theme's: a
    /// dark palette's own shadow is meant for popups and menus, and under
    /// every bubble it weighed on an otherwise flat theme.
    pub fn lift_shadow(&self) -> Color32 {
        let [r, g, b, a] = self.shadow.to_srgba_unmultiplied();
        Color32::from_rgba_unmultiplied(r, g, b, a.min(LIGHT_SHADOW_ALPHA))
    }

    /// The faint light along the top edge of a raised surface of colour
    /// `fill`. In a dark theme the fill moves a little toward the text
    /// colour, so it follows every dark palette, mid-dark ones included; in
    /// a light one, where the text is dark, it moves toward white instead,
    /// which shows on tinted surfaces and vanishes on white ones.
    pub fn raised_edge(&self, fill: Color32) -> Color32 {
        if self.dark {
            fill.lerp_to_gamma(self.text, DARK_EDGE_TINT)
        } else {
            fill.lerp_to_gamma(Color32::WHITE, LIGHT_EDGE_TINT)
        }
    }

    /// Group-sender color derived from the avatar hue.
    pub fn sender(&self, hue: f32) -> Color32 {
        if self.dark {
            hsl(hue, 0.6, 0.68)
        } else {
            hsl(hue, 0.65, 0.38)
        }
    }

    /// Avatar background derived from the chat hue.
    pub fn avatar(&self, hue: f32) -> Color32 {
        let (saturation, lightness) = if self.dark {
            (0.38, 0.42)
        } else {
            (0.45, 0.62)
        };
        hsl(hue, saturation, lightness)
    }
}

impl fastframe_theme::Palette for Palette {
    fn base(base: fastframe_theme::Base) -> Self {
        match base {
            fastframe_theme::Base::Dark => Self::dark(),
            fastframe_theme::Base::Light => Self::light(),
        }
    }

    /// The Messages theme, with its bubbles and glass, in either appearance.
    fn named_base(name: &str) -> Option<Self> {
        match name {
            "messages" => Some(Self::messages()),
            "messages-light" => Some(Self::messages_light()),
            _ => None,
        }
    }

    fn set(&mut self, name: &str, color: Color32) -> bool {
        match name {
            "window" => self.window = color,
            "panel" => self.panel = color,
            "surface" => self.surface = color,
            "surface_hover" => self.surface_hover = color,
            "surface_active" => self.surface_active = color,
            "outline" => self.outline = color,
            "text" => self.text = color,
            "secondary" => self.secondary = color,
            "dim" => self.dim = color,
            "accent" => self.accent = color,
            "accent_hover" => self.accent_hover = color,
            "on_accent" => self.on_accent = color,
            "danger" => self.danger = color,
            "warning" => self.warning = color,
            "overlay" => self.overlay = color,
            "shadow" => self.shadow = color,
            "chat" => self.chat = color,
            "bubble_in" => self.bubble_in = color,
            "bubble_out" => self.bubble_out = color,
            "link" => self.link = color,
            "read" => self.read = color,
            "focus" => self.focus = Some(color),
            _ => return false,
        }
        true
    }

    /// Spotifast palettes share the sixteen interface colours. Derive the
    /// chat-only colours when importing one, while keeping explicit ZapFast
    /// overrides.
    fn derive(&mut self, given: &std::collections::BTreeSet<&str>) {
        if given.contains("window") && !given.contains("chat") {
            self.chat = self.window;
        }
        // Bubbles stand a little further from the chat than the interface's
        // surfaces do, keeping text on them at 4.5:1 in every shared palette.
        if given.contains("surface") && !given.contains("bubble_in") {
            self.bubble_in = self.surface.lerp_to_gamma(self.text, 0.05);
        }
        if given.contains("accent") {
            if !given.contains("bubble_out") && self.bubbles == BubbleStyle::Messages {
                // Messages fills your own bubbles with the accent itself,
                // darkened only where the text on them needs it.
                let text = if self.dark { self.text } else { Color32::WHITE };
                self.bubble_out = readable_on(text, self.accent, Color32::BLACK, 4.5);
            } else if !given.contains("bubble_out") {
                // Less of the accent where that much would leave the text
                // under 4.5:1 (Catppuccin Frappe's mauve).
                let mut tint = 0.24;
                self.bubble_out = self.surface.lerp_to_gamma(self.accent, tint);
                while tint > 0.1 && contrast(self.text, self.bubble_out) < 4.5 {
                    tint -= 0.02;
                    self.bubble_out = self.surface.lerp_to_gamma(self.accent, tint);
                }
            }
            if !given.contains("link") {
                self.link = self.accent;
            }
            if !given.contains("read") {
                self.read = self.accent;
            }
        }
        if given.contains("panel") && !given.contains("overlay") {
            self.overlay = self.panel;
        }
    }
}

/// How strong the tint of a field over a vibrant window is, and of a row
/// under the pointer and a selected one.
pub const TINT_FIELD: f32 = 0.08;
pub const TINT_HOVER: f32 = 0.06;
pub const TINT_SELECTED: f32 = 0.12;
// Messages' balloon colours, as ChatKit's asset catalogue defines them
// (`/System/iOSSupport/System/Library/PrivateFrameworks/ChatKit.framework/
// Resources/Assets.car`, macOS 27 build 26A428, `assetutil --info`) and
// `CKUITheme` resolves them for light and dark. Others' balloons are
// `gray_balloonColors`, flat. Your own are iMessage blue, `blue_balloonColors`
// (`CKBlueBalloonColor0` to `CKBlueBalloonColor1`) in their default
// appearances, as a Mac with default settings draws them. White text on
// them is Apple's choice and falls short of WCAG AA (about 1.9:1 at the
// light top, 3.3:1 at the dark bottom); see `own_messages_bubbles_follow_apple`.
/// How far your own balloons deepen toward the bottom of the view when a
/// custom theme gives them its own colour: about as much as Apple's blues.
const MESSAGES_SHADE: f32 = 0.2;
/// Messages' grey for others' balloons in the light appearance.
pub const MESSAGES_GRAY_LIGHT: Color32 = Color32::from_rgb(0xe9, 0xe9, 0xeb);
/// Messages' grey for others' balloons in the dark appearance.
pub const MESSAGES_GRAY_DARK: Color32 = Color32::from_rgb(0x3b, 0x3b, 0x3d);
/// iMessage blue, top and bottom, in the light appearance.
pub const MESSAGES_BLUE_LIGHT: [Color32; 2] = [
    Color32::from_rgb(0x5a, 0xc8, 0xfa),
    Color32::from_rgb(0x00, 0x88, 0xff),
];
/// iMessage blue, top and bottom, in the dark appearance.
pub const MESSAGES_BLUE_DARK: [Color32; 2] = [
    Color32::from_rgb(0x40, 0x9c, 0xff),
    Color32::from_rgb(0x00, 0x91, 0xff),
];

/// How opaque a vibrant theme's header is over the messages under it.
const HEADER_TINT: f32 = 0.3;
/// The same in a light palette, where a veil over dark content reads as fog.
const LIGHT_HEADER_TINT: f32 = 0.2;
/// How opaque the glass pills under a vibrant header's name and buttons are.
const PILL_TINT: f32 = 0.72;
/// The same in a light palette.
const LIGHT_PILL_TINT: f32 = 0.5;
/// How opaque a vibrant theme's conversation background is.
const CHAT_TINT: f32 = 0.82;
/// How much of the panel colour tints a vibrant sidebar.
const SIDEBAR_TINT: f32 = 0.35;
/// How much black the rail lays over the chat list's colour in a light
/// palette.
const RAIL_SHADE: f32 = 0.05;
/// The same in a dark palette, whose panel is already near black.
const DARK_RAIL_SHADE: f32 = 0.22;
/// How much denser than the palette's shadow colour a bubble's shadow is.
const SHADOW_DENSITY: f32 = 1.04;
/// How far a dark theme's raised edge moves from the surface toward the text.
const DARK_EDGE_TINT: f32 = 0.128;
/// The light palette's shadow opacity, the most a raised surface casts.
const LIGHT_SHADOW_ALPHA: u8 = 50;
/// How far a light theme's raised edge moves from the surface toward white.
const LIGHT_EDGE_TINT: f32 = 0.48;
/// How thick the raised edge is, in points.
pub const RAISED_EDGE: f32 = 1.0;

/// `color` with its opacity scaled by `factor`, up to opaque.
fn denser(color: Color32, factor: f32) -> Color32 {
    let [r, g, b, a] = color.to_srgba_unmultiplied();
    let alpha = (f32::from(a) * factor).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgba_unmultiplied(r, g, b, alpha)
}

/// Converts HSL to color bytes for non-egui drawing.
pub fn hsl_rgb(hue: f32, saturation: f32, lightness: f32) -> [u8; 3] {
    let color = hsl(hue, saturation, lightness);
    [color.r(), color.g(), color.b()]
}

fn hsl(hue: f32, saturation: f32, lightness: f32) -> Color32 {
    let chroma = (1.0 - (2.0 * lightness - 1.0).abs()) * saturation;
    let sector = hue / 60.0;
    let x = chroma * (1.0 - (sector % 2.0 - 1.0).abs());
    let (r, g, b) = match sector as u32 {
        0 => (chroma, x, 0.0),
        1 => (x, chroma, 0.0),
        2 => (0.0, chroma, x),
        3 => (0.0, x, chroma),
        4 => (x, 0.0, chroma),
        _ => (chroma, 0.0, x),
    };
    let m = lightness - chroma / 2.0;
    let channel = |value: f32| ((value + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgb(channel(r), channel(g), channel(b))
}

pub const RADIUS: u8 = 8;
pub const RADIUS_SMALL: u8 = 4;
pub const FOCUS_STROKE_WIDTH: f32 = 1.0;
pub const ROW_HEIGHT: f32 = 68.0;
pub const TOP_BAR_HEIGHT: f32 = 60.0;

pub fn regular(size: f32) -> egui::FontId {
    fastframe_fonts::Weight::Regular.font_id(size)
}

pub fn medium(size: f32) -> egui::FontId {
    fastframe_fonts::Weight::Medium.font_id(size)
}

pub fn semibold(size: f32) -> egui::FontId {
    fastframe_fonts::Weight::SemiBold.font_id(size)
}

pub fn bold(size: f32) -> egui::FontId {
    fastframe_fonts::Weight::Bold.font_id(size)
}

/// The face for counting timers (recording, playback positions): Inter at
/// `weight`, whose figures are all one width, so a timer does not shift as
/// it counts. San Francisco and Segoe UI draw proportional figures.
pub fn tabular(weight: fastframe_fonts::Weight, size: f32) -> egui::FontId {
    egui::FontId::new(size, tabular_family(weight))
}

fn tabular_family(weight: fastframe_fonts::Weight) -> egui::FontFamily {
    egui::FontFamily::Name(format!("zapfast-tabular-{}", weight.name()).into())
}

/// Installs fonts, icons, and base style.
pub fn install(ctx: &egui::Context) {
    install_fonts(ctx);
    // A size-bounded image loader on top of egui_extras', so a received
    // thumbnail or photo declaring absurd dimensions cannot allocate past a
    // ceiling (a zero-click DoS otherwise); see `crate::bounded_image`.
    crate::bounded_image::install(ctx);
    // Served by a loader that never forgets them, so `reduce_texture_memory`
    // below cannot leave an icon drawn at two sizes without bytes.
    fastframe_icons::install::<Icon>(ctx);
    // The drawn caption buttons' fallback glyphs.
    fastframe_titlebar::install(ctx);
    // Drop the raw bytes and the decoded pixels once a texture is on the GPU.
    // egui keeps all three copies of every image otherwise, and only ever
    // evicts the textures of SVGs.
    ctx.options_mut(|options| options.reduce_texture_memory = true);
}

/// Applies the palette to egui widgets.
pub fn apply(ctx: &egui::Context, palette: &Palette) {
    let mut style = (*ctx.global_style()).clone();
    let visuals = &mut style.visuals;
    *visuals = if palette.dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    visuals.dark_mode = palette.dark;
    // Hinting, sub-pixel positions and glyph coverage as the desktop draws
    // them. On Linux coverage stays linear in both themes, as FreeType and
    // cairo draw it; egui's dark curve (2c - c²) made text heavier than GTK's.
    text_rendering().apply_to_visuals(visuals);
    visuals.panel_fill = palette.panel;
    visuals.window_fill = palette.overlay;
    visuals.extreme_bg_color = palette.surface;
    visuals.faint_bg_color = palette.surface;
    visuals.code.bg_color = palette.surface;
    visuals.override_text_color = Some(palette.text);
    visuals.weak_text_color = Some(palette.secondary);
    visuals.hyperlink_color = palette.link;
    visuals.selection.bg_fill = palette.accent.gamma_multiply(0.35);
    visuals.selection.stroke = Stroke::new(FOCUS_STROKE_WIDTH, palette.focus());
    visuals.window_stroke = Stroke::new(1.0, palette.outline);
    visuals.window_corner_radius = CornerRadius::same(RADIUS + 2);
    visuals.menu_corner_radius = CornerRadius::same(RADIUS);
    visuals.window_shadow = palette.modal_shadow();
    visuals.popup_shadow = palette.float_shadow();
    let corner = CornerRadius::same(RADIUS_SMALL + 2);
    for widget in [
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        widget.corner_radius = corner;
        widget.bg_stroke = Stroke::NONE;
        widget.fg_stroke = Stroke::new(1.0, palette.text);
        widget.expansion = 0.0;
    }
    visuals.widgets.noninteractive.corner_radius = corner;
    visuals.widgets.noninteractive.bg_fill = palette.panel;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, palette.outline);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, palette.text);
    visuals.widgets.inactive.bg_fill = palette.surface;
    visuals.widgets.inactive.weak_bg_fill = palette.surface;
    visuals.widgets.hovered.bg_fill = palette.surface_hover;
    visuals.widgets.hovered.weak_bg_fill = palette.surface_hover;
    visuals.widgets.active.bg_fill = palette.surface_active;
    visuals.widgets.active.weak_bg_fill = palette.surface_active;
    visuals.widgets.open.bg_fill = palette.surface_hover;
    visuals.widgets.open.weak_bg_fill = palette.surface_hover;
    visuals.text_cursor.stroke = Stroke::new(2.0, palette.accent);
    visuals.grid.striped = false;
    visuals.table.striped = false;
    visuals.slider_trailing_fill = true;
    visuals.handle_shape = egui::style::HandleShape::Circle;

    use egui::FontFamily::{Monospace, Proportional};
    use egui::{FontId, TextStyle};
    style.text_styles = [
        (TextStyle::Small, FontId::new(11.5, Proportional)),
        (TextStyle::Body, FontId::new(14.0, Proportional)),
        (TextStyle::Button, FontId::new(14.0, Proportional)),
        (TextStyle::Heading, FontId::new(22.0, Proportional)),
        (TextStyle::Monospace, FontId::new(13.0, Monospace)),
    ]
    .into();
    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    style.spacing.button_padding = Vec2::new(12.0, 6.0);
    style.spacing.interact_size = Vec2::new(40.0, 28.0);
    style.spacing.menu_margin = egui::Margin::same(6);
    style.spacing.window_margin = egui::Margin::same(16);
    style.spacing.scroll = egui::style::ScrollStyle {
        bar_width: 8.0,
        floating_width: 6.0,
        floating_allocated_width: 0.0,
        handle_min_length: 28.0,
        bar_inner_margin: 3.0,
        bar_outer_margin: 2.0,
        dormant_background_opacity: 0.0,
        dormant_handle_opacity: 0.0,
        active_background_opacity: 0.0,
        active_handle_opacity: 0.55,
        interact_handle_opacity: 0.85,
        foreground_color: true,
        ..egui::style::ScrollStyle::floating()
    };
    style.interaction.selectable_labels = false;
    style.interaction.tooltip_delay = 0.4;
    style.animation_time = 0.12;
    style.url_in_tooltip = false;
    ctx.set_global_style(style);
    // Blink at the system's rate, or not at all where it says so, after the
    // style is in place so its answer cannot be overwritten by it.
    crate::caret::follow_system(ctx);
    crate::ui::look::install(ctx, palette);
}

/// Whether the interface is drawn in the bundled Inter instead of the
/// platform's font (Settings, Appearance, Font).
static INTER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Chooses the interface's typeface and installs it. Call it before
/// [`install`] with the saved choice, and again when the choice changes.
pub fn set_font(ctx: &egui::Context, font: crate::settings::FontChoice) {
    let inter = font == crate::settings::FontChoice::Inter;
    if INTER.swap(inter, std::sync::atomic::Ordering::AcqRel) != inter {
        install_fonts(ctx);
    }
}

/// Whether Inter is the chosen typeface.
#[cfg(test)]
pub fn inter_chosen() -> bool {
    INTER.load(std::sync::atomic::Ordering::Acquire)
}

/// The typeface the interface is asked to draw with: the setting's, and
/// always Inter in tests, so layouts do not depend on the machine.
fn primary_font() -> fastframe_fonts::Primary {
    if cfg!(test) || INTER.load(std::sync::atomic::Ordering::Acquire) {
        fastframe_fonts::Primary::Inter
    } else {
        fastframe_fonts::Primary::System
    }
}

/// The chosen interface font at four weights (the platform's, or Inter
/// where there is none), egui's own fonts behind it, and installed fonts
/// for the scripts it lacks, hinted as the desktop asks. Inter also draws
/// the [`tabular`] timers.
fn install_fonts(ctx: &egui::Context) {
    let primary = primary_font();
    let mut fonts = fastframe_fonts::FontSetup::default()
        .primary(primary)
        .definitions();
    add_tabular(&mut fonts);
    text_rendering().apply_to(&mut fonts);
    ctx.set_fonts(fonts);
    crate::markup::fonts_changed(ctx);
}

/// Registers Inter at each weight as the [`tabular`] families, each falling
/// back like the interface family of the same weight.
fn add_tabular(fonts: &mut egui::FontDefinitions) {
    use fastframe_fonts::Weight;
    for weight in Weight::ALL {
        let name = format!("zapfast-tabular-{}", weight.name());
        let mut data = egui::FontData::from_static(fastframe_fonts::INTER);
        data.tweak.coords = egui::epaint::text::VariationCoords::new([(b"wght", weight.value())]);
        fonts
            .font_data
            .insert(name.clone(), std::sync::Arc::new(data));
        let mut family = vec![name];
        if let Some(behind) = fonts.families.get(&weight.family()) {
            family.extend(behind.iter().cloned());
        }
        fonts.families.insert(tabular_family(weight), family);
    }
}

/// The desktop's text rendering: read once, on the first window, and kept
/// current by [`follow_text_rendering`].
static TEXT_RENDERING: std::sync::Mutex<Option<fastframe_text::TextRendering>> =
    std::sync::Mutex::new(None);

/// Set when the desktop's text rendering changed and no window has applied
/// it yet.
static TEXT_RENDERING_CHANGED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// How the desktop draws text. The first call reads its settings, which can
/// block for about a second on Linux when the desktop portal does not answer;
/// tests use the platform's defaults, so the machine does not decide them.
pub fn text_rendering() -> fastframe_text::TextRendering {
    *TEXT_RENDERING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_or_insert_with(|| {
            if cfg!(test) {
                fastframe_text::TextRendering::platform_default()
            } else {
                fastframe_text::detect()
            }
        })
}

/// Follows changes to the desktop's font settings (the desktop portal on
/// Linux) and calls `wake` so a window picks them up through
/// [`apply_text_rendering_change`]. Elsewhere, and without a portal, the
/// settings read at start stay.
pub fn follow_text_rendering(wake: impl Fn() + Send + 'static) {
    let current = text_rendering();
    let watched = fastframe_text::watch::watch(current, move |rendering| {
        *TEXT_RENDERING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(rendering);
        TEXT_RENDERING_CHANGED.store(true, std::sync::atomic::Ordering::Release);
        wake();
    });
    if let Err(error) = watched {
        log::debug!("not following the desktop's font settings: {error}");
    }
}

/// Reinstalls the fonts when the desktop's text rendering changed since the
/// last call. Returns whether it did, so the caller reapplies its visuals.
pub fn apply_text_rendering_change(ctx: &egui::Context) -> bool {
    let changed = TEXT_RENDERING_CHANGED.swap(false, std::sync::atomic::Ordering::AcqRel);
    if changed {
        install_fonts(ctx);
    }
    changed
}

fastframe_icons::icons! {
    /// Every icon the interface draws. Icons Spotifast ships too come from
    /// fastframe-icons (`lucide`); the rest are ZapFast's own files.
    pub enum Icon {
        prefix: "zapfast-icon-",
        directory: "../assets/icons/",
        Archive => "archive",
        ArrowDown => "arrow-down",
        ArrowLeft => lucide "arrow-left",
        ArrowRight => "arrow-right",
        ArrowUpRight => "arrow-up-right",
        Ban => "ban",
        Bell => "bell",
        BellOff => "bell-off",
        Calendar => "calendar",
        Camera => "camera",
        Check => lucide "check",
        CheckCheck => "check-check",
        ChevronDown => lucide "chevron-down",
        ChevronLeft => lucide "chevron-left",
        ChevronRight => lucide "chevron-right",
        ChevronUp => lucide "chevron-up",
        ListChecks => "list-checks",
        CircleAlert => lucide "circle-alert",
        CircleCheck => lucide "circle-check",
        CircleDashed => "circle-dashed",
        CircleX => lucide "circle-x",
        Clock => lucide "clock",
        Contact => "contact",
        Copy => lucide "copy",
        Crop => "crop",
        Download => "download",
        Timer => "timer",
        Ellipsis => lucide "ellipsis",
        Eraser => "eraser",
        ExternalLink => lucide "external-link",
        Eye => lucide "eye",
        EyeOff => lucide "eye-off",
        FileText => "file-text",
        Forward => "forward",
        /// Lucide's `reply-all`, mirrored: the action, told apart from Reply.
        ForwardAll => "forward-all",
        Gif => "gif",
        Grid => "grid-3x3",
        Heart => "heart",
        Highlighter => "highlighter",
        Image => "image",
        Inbox => "inbox",
        Info => lucide "info",
        Keyboard => "keyboard",
        Link => "link",
        Lock => lucide "lock",
        LockOpen => "lock-open",
        LogOut => lucide "log-out",
        MapPin => "map-pin",
        Maximize => lucide "maximize-2",
        MessageCircle => "message-circle",
        Mic => lucide "mic",
        MicOff => "mic-off",
        Minimize => lucide "minimize-2",
        Minus => lucide "minus",
        Monitor => lucide "monitor",
        Moon => lucide "moon",
        Music => "music",
        PanelLeft => lucide "panel-left",
        Paperclip => "paperclip",
        Pause => lucide "pause",
        Pencil => lucide "pencil",
        Phone => "phone",
        PhoneIncoming => "phone-incoming",
        PhoneMissed => "phone-missed",
        PhoneOff => "phone-off",
        PhoneOutgoing => "phone-outgoing",
        PhonePlus => "phone-plus",
        Pin => lucide "pin",
        PinOff => lucide "pin-off",
        Play => lucide "play",
        Plus => lucide "plus",
        QrCode => "qr-code",
        Redo => "redo-2",
        Refresh => lucide "refresh-cw",
        RotateLeft => "rotate-ccw",
        RotateRight => "rotate-cw",
        Reply => "reply",
        Search => lucide "search",
        Send => "send",
        Settings => lucide "settings",
        Shield => "shield",
        ShieldOff => "shield-off",
        Smartphone => lucide "smartphone",
        Smile => "smile",
        Square => lucide "square",
        SquarePen => lucide "square-pen",
        Star => "star",
        StarFill => "star-fill",
        StarOff => "star-off",
        Sticker => "sticker",
        Sun => lucide "sun",
        Tag => "tag",
        Trash => lucide "trash-2",
        Undo => "undo-2",
        User => lucide "user",
        UserMinus => "user-minus",
        UserPlus => "user-plus",
        Users => lucide "users",
        Video => "video",
        VideoOff => "video-off",
        ViewOnce => "view-once",
        Volume2 => lucide "volume-2",
        VolumeX => lucide "volume-x",
        WifiOff => "wifi-off",
        X => lucide "x",
    }
}

/// A static icon.
pub fn icon(ui: &mut egui::Ui, icon: Icon, size: f32, color: Color32) -> Response {
    ui.add(icon.image(color, size))
}

/// Paints a centered icon in `rect` without allocating space.
pub fn paint_icon(ui: &egui::Ui, icon: Icon, rect: egui::Rect, size: f32, color: Color32) {
    let icon_rect = egui::Rect::from_center_size(rect.center(), Vec2::splat(size));
    icon.image(color, size).paint_at(ui, icon_rect);
}

/// The room an icon button keeps around its icon: one is this much wider
/// than its icon.
pub const ICON_BUTTON_PAD: f32 = 12.0;

/// Frameless icon button with hover color: fastframe-ui's button drawn
/// with its [`FramelessIcon`](fastframe_ui::button_styles::FramelessIcon)
/// style, named for screen readers by its tooltip.
pub fn icon_button(
    ui: &mut egui::Ui,
    icon: Icon,
    size: f32,
    color: Color32,
    hover: Color32,
    tooltip: &str,
) -> Response {
    let style = fastframe_ui::button_styles::FramelessIcon { color, hover };
    let response = ui.add(
        fastframe_ui::Button::icon_only(icon.image(color, size))
            .style(&style)
            .icon_size(size)
            // An icon-only button has no name of its own: the tooltip is
            // its name.
            .accessibility_label(tooltip),
    );
    reveal_focus(&response);
    #[cfg(any(test, feature = "demo"))]
    crate::ui::focus::name_button(ui.ctx(), tooltip, response.id);
    if tooltip.is_empty() {
        response
    } else {
        response.bidi_hover_text(tooltip)
    }
}

/// Round filled icon button: fastframe-ui's button in its own colours,
/// as round as it is tall, named for screen readers by its tooltip.
pub fn circle_button(
    ui: &mut egui::Ui,
    icon: Icon,
    diameter: f32,
    fill: Color32,
    fill_hover: Color32,
    icon_color: Color32,
    tooltip: &str,
) -> Response {
    let icon_size = diameter * 0.46;
    let response = ui.add(
        fastframe_ui::Button::icon_only(icon.image(icon_color, icon_size))
            .height(diameter)
            .icon_size(icon_size)
            .colors(fastframe_ui::ButtonColors {
                background: fill,
                foreground: icon_color,
                hover_background: fill_hover,
                hover_foreground: icon_color,
            })
            .accessibility_label(tooltip),
    );
    reveal_focus(&response);
    focus_outline_on_fill(ui, response.id, response.rect, diameter / 2.0, fill);
    #[cfg(any(test, feature = "demo"))]
    crate::ui::focus::name_button(ui.ctx(), tooltip, response.id);
    if tooltip.is_empty() {
        response
    } else {
        response.bidi_hover_text(tooltip)
    }
}

/// Draws the app's mark as it ships: the lit disc and the ink bubble of
/// `packaging/icons/zapfast.svg`, rendered once per pixel size.
pub fn mark(ui: &egui::Ui, center: egui::Pos2, diameter: f32) {
    let ctx = ui.ctx();
    let pixels = (diameter * ctx.pixels_per_point()).round().max(1.0) as usize;
    let id = egui::Id::unique(("zapfast-mark", pixels));
    let texture = match ctx.data_mut(|data| data.get_temp::<egui::TextureHandle>(id)) {
        Some(texture) => texture,
        None => {
            let rgba = crate::util::app_icon_rgba(pixels);
            let image = egui::ColorImage::from_rgba_unmultiplied([pixels, pixels], &rgba);
            let texture = ctx.load_texture(
                format!("zapfast-mark-{pixels}"),
                image,
                egui::TextureOptions::LINEAR,
            );
            ctx.data_mut(|data| data.insert_temp(id, texture.clone()));
            texture
        }
    };
    let rect = egui::Rect::from_center_size(center, Vec2::splat(diameter));
    let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    ui.painter().image(texture.id(), rect, uv, Color32::WHITE);
}

/// Draws the logo's shape in two flat colours, for the empty conversation's
/// faint watermark.
pub fn logo(ui: &egui::Ui, center: egui::Pos2, diameter: f32, disc: Color32, glyph: Color32) {
    ui.painter().circle_filled(center, diameter / 2.0, disc);
    // Match `packaging/icons/zapfast-small.svg`: the bubble sits a little
    // right of and above the centre, where its tail balances it.
    let icon_size = diameter * 0.674;
    let icon_rect = egui::Rect::from_center_size(
        center + Vec2::new(diameter * 0.009, -diameter * 0.009),
        Vec2::splat(icon_size),
    );
    Icon::MessageCircle
        .image(glyph, icon_size)
        .paint_at(ui, icon_rect);
}

/// A pill-shaped text button: filled for the primary action, outlined
/// otherwise. fastframe-ui's button, which the look draws as a pill.
pub fn pill_button(ui: &mut egui::Ui, palette: &Palette, label: &str, primary: bool) -> Response {
    pill_button_with_size(ui, palette, label, primary, fastframe_ui::Size::Large)
}

pub(crate) fn pill_button_with_size(
    ui: &mut egui::Ui,
    palette: &Palette,
    label: &str,
    primary: bool,
    size: fastframe_ui::Size,
) -> Response {
    let role = if primary {
        fastframe_ui::ButtonRole::Primary
    } else {
        fastframe_ui::ButtonRole::Normal
    };
    let response = ui.add(fastframe_ui::Button::new(label).role(role).size(size));
    reveal_focus(&response);
    focus_outline_on_fill(
        ui,
        response.id,
        response.rect,
        response.rect.height() / 2.0,
        if primary {
            palette.accent
        } else {
            Color32::TRANSPARENT
        },
    );
    response
}

/// Subtle button with an optional icon and label: fastframe-ui's ghost
/// button, which the look draws on the surface colour.
pub fn soft_button(
    ui: &mut egui::Ui,
    palette: &Palette,
    icon: Option<Icon>,
    label: &str,
    active: bool,
) -> Response {
    let mut button = fastframe_ui::Button::new(label)
        .style(&fastframe_ui::button_styles::Ghost)
        .size(fastframe_ui::Size::Medium)
        .selected(active);
    if let Some(icon) = icon {
        button = button
            .icon(icon.image(palette.text, SOFT_ICON))
            .icon_size(SOFT_ICON);
    }
    let response = ui.add(button);
    reveal_focus(&response);
    // A filter that is off says so, which fastframe's button leaves unsaid.
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), active, label)
    });
    focus_outline(ui, response.id, response.rect, response.rect.height() / 2.0);
    response
}

/// The icon in a [`soft_button`].
const SOFT_ICON: f32 = 15.0;

/// Calculates [`soft_button`] width before layout.
pub fn soft_button_width(ui: &egui::Ui, label: &str, icon: bool) -> f32 {
    let galley = ui
        .painter()
        .bidi_layout_no_wrap(label.to_owned(), medium(13.0), Color32::WHITE);
    let icon_width = if icon { SOFT_ICON + 6.0 } else { 0.0 };
    (galley.size().x + icon_width + 24.0).ceil()
}

/// Whether focus last moved by keyboard, like the web's `:focus-visible`.
pub fn keyboard_focus_id() -> egui::Id {
    egui::Id::unique("keyboard-focus")
}

/// The visible control may be larger than its text editor, or circular rather
/// than rectangular. Keep its outline geometry with the current frame only.
#[derive(Clone, Copy, Debug)]
pub struct FocusOutline {
    pub rect: egui::Rect,
    pub radius: f32,
    pub clip: egui::Rect,
    pub frame: u64,
    pub fill: Color32,
}

pub fn focus_outline(ui: &egui::Ui, id: egui::Id, rect: egui::Rect, radius: f32) {
    focus_outline_on_fill(ui, id, rect, radius, Color32::TRANSPARENT);
}

fn focus_outline_on_fill(
    ui: &egui::Ui,
    id: egui::Id,
    rect: egui::Rect,
    radius: f32,
    fill: Color32,
) {
    let outline = FocusOutline {
        rect,
        radius,
        clip: ui.clip_rect(),
        frame: ui.ctx().cumulative_frame_nr(),
        fill,
    };
    ui.ctx()
        .data_mut(|data| data.insert_temp(id.with("focus-outline"), outline));
}

/// Leaves the focused widget to show its focus itself when it lies in
/// `ui`'s layer, as a fastframe-ui menu's rows do by their highlight: the
/// central ring then skips it.
pub fn no_focus_ring_in_layer(ui: &egui::Ui) {
    let ctx = ui.ctx();
    let Some(id) = ctx.memory(|memory| memory.focused()) else {
        return;
    };
    if ctx
        .read_response(id)
        .is_some_and(|response| response.layer_id == ui.layer_id())
    {
        focus_outline(ui, id, egui::Rect::NOTHING, 0.0);
    }
}

/// Scrolls a widget that keyboard focus reached into view. egui does not do
/// this itself, and a scroll target only counts when set while the widget's
/// scroll area is being laid out, so each focusable widget calls this.
pub fn reveal_focus(response: &Response) {
    reveal_focus_aligned(response, None);
}

/// [`reveal_focus`] for a widget in `ui`'s scroll area that may be too short
/// for the margin egui keeps around a scroll target (ours, and the item
/// spacing at each end): there egui would line the margin up with the top
/// and leave the widget's foot cut off, so the widget is centred instead.
pub fn reveal_focus_in(ui: &egui::Ui, response: &Response) {
    let margin = 2.0 * (FOCUS_SCROLL_MARGIN + ui.spacing().item_spacing.y);
    let short = response.rect.height() + margin > ui.clip_rect().height();
    reveal_focus_aligned(response, short.then_some(egui::Align::Center));
}

/// Room kept around a widget [`reveal_focus`] scrolls into view.
const FOCUS_SCROLL_MARGIN: f32 = 4.0;

fn reveal_focus_aligned(response: &Response, align: Option<egui::Align>) {
    let keyboard = response
        .ctx
        .data(|data| data.get_temp::<bool>(keyboard_focus_id()).unwrap_or(false));
    // Once per focus change: scrolling again before the first scroll lands
    // would overshoot.
    if keyboard && response.gained_focus() && response.interact_rect != response.rect {
        // Jump rather than glide: the focus should be visible at once.
        // A small margin avoids subpixel clipping when scroll offsets round to
        // device pixels, and leaves room for the focus stroke.
        let mut target = response.clone();
        target.rect = target.rect.expand(FOCUS_SCROLL_MARGIN);
        target.scroll_to_me_animation(align, egui::style::ScrollAnimation::none());
    }
}

/// Animated busy indicator: fastframe-ui's stepped spinner, one spoke lit
/// with the others fading behind it, ten frames a second.
pub fn spinner(ui: &mut egui::Ui, size: f32, color: Color32) -> Response {
    progress(ui, size, None, color)
}

/// Paints a centered spinner `size` points across in `rect` without
/// allocating space: fastframe-ui's stepped spinner.
pub fn paint_spinner(ui: &egui::Ui, rect: egui::Rect, size: f32, color: Color32) {
    paint_progress(ui, rect, size, None, color);
}

/// A ring `size` points across in the middle of `rect`, filled to
/// `fraction` of the way round, or a stepped spinner while how far it has
/// got is unknown, painted without allocating space: fastframe-ui's
/// progress circle.
pub fn paint_progress(
    ui: &egui::Ui,
    rect: egui::Rect,
    size: f32,
    fraction: Option<f32>,
    color: Color32,
) {
    let ring = egui::Rect::from_center_size(rect.center(), Vec2::splat(size));
    fastframe_ui::Progress::new()
        .style(&fastframe_ui::progress_styles::Circular)
        .value(fraction.map(|fraction| fraction * 100.0))
        .color(color)
        .paint_at(ui, ring);
}

/// A ring `size` points across filled to `fraction`, or a [`spinner`] while
/// how far it has got is unknown: fastframe-ui's progress circle in space
/// of its own.
pub fn progress(ui: &mut egui::Ui, size: f32, fraction: Option<f32>, color: Color32) -> Response {
    ui.add(
        fastframe_ui::Progress::new()
            .style(&fastframe_ui::progress_styles::Circular)
            .value(fraction.map(|fraction| fraction * 100.0))
            .width(size)
            .color(color),
    )
}

/// Truncated single-line text.
pub fn text(
    ui: &mut egui::Ui,
    text: impl Into<String>,
    font: egui::FontId,
    color: Color32,
) -> Response {
    ui.add(
        crate::bidi::label_widget(
            ui,
            egui::RichText::new(text).font(font).color(color),
            egui::TextWrapMode::Truncate,
        )
        .selectable(false),
    )
}

/// Selectable text label.
pub fn selectable_text(
    ui: &mut egui::Ui,
    text: impl Into<String>,
    font: egui::FontId,
    color: Color32,
) -> Response {
    ui.add(
        crate::bidi::label_widget(
            ui,
            egui::RichText::new(text).font(font).color(color),
            ui.wrap_mode(),
        )
        .selectable(true),
    )
}

/// Wrapping text label.
pub fn paragraph(
    ui: &mut egui::Ui,
    text: impl Into<String>,
    font: egui::FontId,
    color: Color32,
) -> Response {
    ui.add(
        crate::bidi::label_widget(
            ui,
            egui::RichText::new(text).font(font).color(color),
            egui::TextWrapMode::Wrap,
        )
        .selectable(false),
    )
}

/// Clickable single-line text with a hover underline.
pub fn link(
    ui: &mut egui::Ui,
    text: impl Into<String>,
    font: egui::FontId,
    color: Color32,
) -> Response {
    let response = ui.add(
        crate::bidi::label_widget(
            ui,
            egui::RichText::new(text).font(font).color(color),
            egui::TextWrapMode::Truncate,
        )
        .selectable(false)
        .sense(Sense::click()),
    );
    if response.hovered() {
        let rect = response.rect;
        ui.painter()
            .hline(rect.x_range(), rect.bottom() - 1.0, Stroke::new(1.0, color));
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub fn section_title(ui: &mut egui::Ui, palette: &Palette, label: &str) -> Response {
    text(ui, label, bold(17.0), palette.text)
}

pub fn subtle(ui: &mut egui::Ui, palette: &Palette, label: &str) -> Response {
    text(ui, label, regular(13.0), palette.secondary)
}

/// Mixes two colors; `t = 1` returns `b`.
pub fn blend(a: Color32, b: Color32, t: f32) -> Color32 {
    let mix = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Color32::from_rgba_unmultiplied(
        mix(a.r(), b.r()),
        mix(a.g(), b.g()),
        mix(a.b(), b.b()),
        mix(a.a(), b.a()),
    )
}

/// WCAG contrast ratio between two opaque colours, from 1 to 21.
pub fn contrast(a: Color32, b: Color32) -> f32 {
    fn luminance(color: Color32) -> f32 {
        let channel = |value: u8| {
            let value = f32::from(value) / 255.0;
            if value <= 0.040_45 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(color.r()) + 0.7152 * channel(color.g()) + 0.0722 * channel(color.b())
    }
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// `color`, blended toward `toward` only as far as needed to reach `target`
/// contrast on `background`.
pub fn readable_on(background: Color32, color: Color32, toward: Color32, target: f32) -> Color32 {
    let mut step = 0.0;
    loop {
        let candidate = blend(color, toward, step);
        if step >= 1.0 || contrast(candidate, background) >= target {
            return candidate;
        }
        step = (step + 0.05_f32).min(1.0);
    }
}

/// Native macOS layout, also selectable in offline layout previews.
pub fn macos_chrome(ctx: &egui::Context) -> bool {
    #[cfg(any(test, feature = "demo"))]
    if ctx.data(|data| {
        data.get_temp::<bool>(egui::Id::unique("macos-preview"))
            .unwrap_or(false)
    }) {
        return true;
    }
    let _ = ctx;
    cfg!(target_os = "macos")
}

#[cfg(any(test, feature = "demo"))]
pub fn preview_macos(ctx: &egui::Context) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::unique("macos-preview"), true));
}

/// Horizontal clearance for the window's buttons at the left of its top
/// edge: the traffic lights on macOS, which do not scale with UI zoom, or the
/// caption buttons ZapFast draws where the desktop puts them on the left.
pub fn traffic_light_inset(ctx: &egui::Context) -> f32 {
    if cfg!(target_os = "macos") {
        fastframe_titlebar::footprint(ctx, TOP_BAR_HEIGHT).left
    } else if macos_chrome(ctx) && !ctx.input(|input| input.viewport().fullscreen.unwrap_or(false))
    {
        // The demo's preview of the macOS layout on other platforms.
        fastframe_titlebar::TRAFFIC_LIGHTS_WIDTH / ctx.zoom_factor()
    } else {
        caption_footprint(ctx).left
    }
}

/// Whether ZapFast draws the window's title bar itself: on Windows and
/// Linux when Settings > Appearance > Custom title bar is on
/// (fastframe-titlebar), or in a layout test's preview of it.
pub fn drawn_titlebar(ctx: &egui::Context) -> bool {
    #[cfg(any(test, feature = "demo"))]
    if ctx.data(|data| {
        data.get_temp::<fastframe_titlebar::Footprint>(titlebar_preview_id())
            .is_some()
    }) {
        return true;
    }
    let _ = ctx;
    fastframe_titlebar::enabled()
}

/// Whether the headers run to the window's top edge and share it with the
/// window's buttons: macOS's hidden title bar, or the one ZapFast draws.
/// Status banners then go under the open chat's header, not across the top.
pub fn chrome_in_headers(ctx: &egui::Context) -> bool {
    macos_chrome(ctx) || drawn_titlebar(ctx)
}

/// The room the caption buttons ZapFast draws take at each end of the top
/// edge, beside a header [`TOP_BAR_HEIGHT`] tall. Zero on macOS (the traffic
/// lights are [`traffic_light_inset`]), under the desktop's own title bar,
/// and in full screen. On macOS in a mirrored interface, the traffic lights':
/// the chat list moves to the right, so the open chat or page reaches the
/// lights' corner and makes room for them as for caption buttons.
pub fn caption_footprint(ctx: &egui::Context) -> fastframe_titlebar::Footprint {
    #[cfg(any(test, feature = "demo"))]
    if let Some(preview) =
        ctx.data(|data| data.get_temp::<fastframe_titlebar::Footprint>(titlebar_preview_id()))
    {
        let fullscreen = ctx.input(|input| input.viewport().fullscreen.unwrap_or(false));
        return if fullscreen {
            fastframe_titlebar::Footprint::default()
        } else {
            preview
        };
    }
    if cfg!(target_os = "macos") {
        if crate::ui::mirror::rtl(ctx) {
            return fastframe_titlebar::footprint(ctx, TOP_BAR_HEIGHT);
        }
        return fastframe_titlebar::Footprint::default();
    }
    fastframe_titlebar::footprint(ctx, TOP_BAR_HEIGHT)
}

#[cfg(any(test, feature = "demo"))]
fn titlebar_preview_id() -> egui::Id {
    egui::Id::unique("titlebar-preview")
}

/// Lays the window out around drawn caption buttons taking `footprint`, for
/// layout tests. The buttons themselves follow the process-wide choice
/// (`fastframe_titlebar::set_enabled`), which tests running side by side
/// must not change, so only the room they take is previewed here; the demo
/// binary's `--demo-titlebar` makes the choice for real.
#[cfg(any(test, feature = "demo"))]
pub fn preview_titlebar(ctx: &egui::Context, footprint: fastframe_titlebar::Footprint) {
    ctx.data_mut(|data| data.insert_temp(titlebar_preview_id(), footprint));
}

/// Traffic-light strip used only while linking, before the chat header exists.
pub fn titlebar_inset(ctx: &egui::Context) -> f32 {
    if macos_chrome(ctx) && !ctx.input(|input| input.viewport().fullscreen.unwrap_or(false)) {
        28.0 / ctx.zoom_factor()
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Timers count in Inter's tabular figures whatever face draws the
    /// rest, and fall back like the interface text of their weight.
    #[test]
    fn timers_count_in_figures_of_one_width() {
        use fastframe_fonts::Weight;
        let mut fonts = fastframe_fonts::FontSetup::default().definitions();
        add_tabular(&mut fonts);
        for weight in Weight::ALL {
            let family = &fonts.families[&tabular_family(weight)];
            assert_eq!(family[0], format!("zapfast-tabular-{}", weight.name()));
            assert_eq!(family[1..], fonts.families[&weight.family()][..]);
        }
        let ctx = egui::Context::default();
        ctx.set_fonts(fonts);
        let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
        output.textures_delta.clear();
        let widths: Vec<f32> = ["0:00", "1:11", "8:48"]
            .into_iter()
            .map(|time| {
                ctx.fonts_mut(|fonts| {
                    fonts
                        .layout_no_wrap(
                            time.into(),
                            tabular(Weight::Medium, 14.0),
                            egui::Color32::WHITE,
                        )
                        .size()
                        .x
                })
            })
            .collect();
        ctx.tex_manager().write().take_delta().clear();
        assert!(
            widths.iter().all(|width| (width - widths[0]).abs() < 0.01),
            "{widths:?}"
        );
    }

    #[test]
    fn raised_surfaces_get_a_lit_edge_and_a_denser_shadow() {
        let preset = |name: &str| {
            crate::theme::presets()
                .find(|theme| theme.filename == name)
                .unwrap()
                .palette
        };
        // A mid-dark custom palette follows too.
        let mut mid = Palette::dark();
        mid.chat = Color32::from_rgb(0x3a, 0x3f, 0x4b);
        mid.bubble_in = Color32::from_rgb(0x4c, 0x52, 0x60);
        let palettes = [
            Palette::dark(),
            preset("Catppuccin.json"),
            mid,
            Palette::light(),
            preset("Catppuccin Latte.json"),
        ];
        let luminance = |color: Color32| contrast(color, Color32::BLACK);
        for palette in palettes {
            for fill in [palette.bubble_in, palette.bubble_out, palette.panel] {
                let edge = palette.raised_edge(fill);
                // Lighter than the surface, or the same where it is white.
                assert!(
                    luminance(edge) > luminance(fill) || fill == Color32::WHITE,
                    "{fill:?} -> {edge:?}"
                );
                if palette.dark {
                    // Close to a bubble: a hint, not an outline.
                    if fill != palette.panel {
                        let lift = contrast(edge, palette.chat) / contrast(fill, palette.chat);
                        assert!(lift > 1.05 && lift < 1.6, "{fill:?} -> {edge:?}: {lift}");
                    }
                } else {
                    // Toward white, never toward the dark text.
                    assert_eq!(edge, fill.lerp_to_gamma(Color32::WHITE, LIGHT_EDGE_TINT));
                }
            }
            // The same lift in every theme, as heavy as the light theme's.
            let shadow = palette.bubble_shadow();
            assert_eq!((shadow.offset, shadow.blur), ([0, 2], 6));
            assert_eq!(
                shadow.color,
                Palette::light().bubble_shadow().color,
                "{:?}",
                palette.shadow
            );
        }
    }

    /// The palette decides the theme, and the desktop's rendering its text
    /// options: linear coverage in both themes on Linux, as GTK draws it.
    #[test]
    fn text_follows_the_desktop_rendering_in_both_themes() {
        let rendering = text_rendering();
        for palette in [Palette::dark(), Palette::light()] {
            let ctx = egui::Context::default();
            apply(&ctx, &palette);
            let options = ctx.global_style().visuals.text_options;
            assert_eq!(
                options.color_transfer_function,
                rendering.color_transfer_function(palette.dark),
                "dark: {}",
                palette.dark
            );
            assert_eq!(options.subpixel_binning, rendering.subpixel_positioning);
            #[cfg(target_os = "linux")]
            assert_eq!(
                options.color_transfer_function,
                egui::epaint::FontColorTransferFunction::Off
            );
        }
    }

    fn assert_readable(name: &str, pairs: &[(&str, Color32, Color32)], target: f32) {
        for (what, color, background) in pairs {
            let ratio = contrast(*color, *background);
            assert!(
                ratio >= target,
                "{name}: {what} is {ratio:.2}:1, needs {target}:1"
            );
        }
    }

    /// Secondary and dim carry real content: previews, times, numbers,
    /// hints. They must reach WCAG AA wherever the built-in themes put them.
    #[test]
    fn built_in_text_colours_reach_aa() {
        for (name, p) in [
            ("dark", Palette::dark()),
            ("light", Palette::light()),
            ("messages", Palette::messages()),
            ("messages light", Palette::messages_light()),
        ] {
            let mut pairs = Vec::new();
            for (surface, background) in [
                ("window", p.window),
                ("panel", p.panel),
                ("surface", p.surface),
                ("menu", p.overlay),
            ] {
                pairs.push((
                    "secondary on ".to_owned() + surface,
                    p.secondary,
                    background,
                ));
                pairs.push(("dim on ".to_owned() + surface, p.dim, background));
            }
            // The Messages palettes take the Mac's system blue as their
            // accent, with white labels on it, exactly as macOS draws its
            // own controls; Apple accepts under 4.5:1 there, so they are
            // checked against Apple's colours in `messages_accent_is_apples`
            // instead. Their text colours above still reach AA.
            if p.bubbles != BubbleStyle::Messages {
                pairs.push(("accent text on panel".into(), p.accent, p.panel));
                pairs.push(("button label on accent".into(), p.on_accent, p.accent));
            }
            let pairs: Vec<_> = pairs
                .iter()
                .map(|(what, color, background)| (what.as_str(), *color, *background))
                .collect();
            assert_readable(name, &pairs, 4.5);
        }
        let light = Palette::light();
        assert_readable(
            "light",
            &[
                ("secondary on chat", light.secondary, light.chat),
                ("dim on chat", light.dim, light.chat),
            ],
            4.5,
        );
    }

    /// Links in others' Messages bubbles reach WCAG AA, as does their
    /// secondary text.
    #[test]
    fn links_read_on_messages_bubbles() {
        for palette in [Palette::messages(), Palette::messages_light()] {
            let fill = palette.bubble_in;
            let inside = palette.on_bubble(false);
            for (what, color) in [("link", inside.link), ("secondary", inside.secondary)] {
                let ratio = contrast(color, fill);
                assert!(ratio >= 4.5, "dark {}, {what}: {ratio:.2}:1", palette.dark);
            }
        }
    }

    /// The Messages palettes' accent is the Mac's system blue
    /// (`NSColor.systemBlue`, macOS 27: `#0088FF` in Aqua, `#0091FF` in
    /// Dark Aqua), with white on it, as macOS draws its controls.
    #[test]
    fn messages_accent_is_apples() {
        let light = Palette::messages_light();
        assert_eq!(light.accent, Color32::from_rgb(0x00, 0x88, 0xff));
        assert_eq!(light.on_accent, Color32::WHITE);
        let dark = Palette::messages();
        assert_eq!(dark.accent, Color32::from_rgb(0x00, 0x91, 0xff));
        assert_eq!(dark.on_accent, Color32::WHITE);
    }

    /// Your own Messages bubbles follow a default Mac exactly rather than
    /// WCAG: iMessage blue with white text, links and ticks on it, which
    /// Apple accepts at under 4.5:1 (about 1.9:1 at the light gradient's
    /// cyan top). Their colours are Apple's, and everything on them is
    /// white, the most any colour reaches on that blue.
    #[test]
    fn own_messages_bubbles_follow_apple() {
        for (palette, blue) in [
            (Palette::messages(), MESSAGES_BLUE_DARK),
            (Palette::messages_light(), MESSAGES_BLUE_LIGHT),
        ] {
            assert_eq!(palette.bubble_out_gradient(), Some((blue[0], blue[1])));
            let inside = palette.on_bubble(true);
            let white = |c: Color32| {
                contrast(c, palette.bubble_out)
                    >= contrast(Color32::WHITE, palette.bubble_out) * 0.9
            };
            assert!(white(inside.text), "dark {}: text", palette.dark);
            assert!(white(inside.link), "dark {}: link", palette.dark);
            assert_eq!(inside.accent, Color32::WHITE);
        }
    }

    /// The cached copy of a theme that starts from Messages keeps its style,
    /// so the next window is made for it before the file is read. Palettes
    /// cached before that have no style, and stay WhatsApp's.
    #[test]
    fn cached_palettes_remember_their_bubbles() {
        for palette in [Palette::messages(), Palette::messages_light()] {
            let stored = serde_json::to_value(palette).unwrap();
            assert_eq!(stored["bubbles"], "messages");
            assert_eq!(serde_json::from_value::<Palette>(stored).unwrap(), palette);
        }
        for palette in [Palette::dark(), Palette::light()] {
            let stored = serde_json::to_value(palette).unwrap();
            assert!(stored.get("bubbles").is_none(), "{stored}");
            assert_eq!(serde_json::from_value::<Palette>(stored).unwrap(), palette);
        }
    }

    fn theme(json: &str) -> Palette {
        fastframe_theme::parse_palette(json).unwrap_or_else(|error| panic!("{json}: {error}"))
    }

    /// A theme file may start from Messages, in either appearance, and gets
    /// everything it leaves out from there. Nothing else gives it that style.
    #[test]
    fn themes_may_start_from_messages() {
        assert_eq!(theme(r#"{"base": "messages"}"#), Palette::messages());
        assert_eq!(
            theme(r#"{"base": "messages-light"}"#),
            Palette::messages_light()
        );
        let mine = theme(r##"{"base": "messages", "colors": {"panel": "#101010"}}"##);
        assert_eq!(mine.panel, Color32::from_rgb(0x10, 0x10, 0x10));
        assert_eq!(mine.bubble_out, Palette::messages().bubble_out);
        assert!(mine.vibrant());
        for base in ["dark", "light"] {
            let plain = theme(&format!(
                r##"{{"base": "{base}", "colors": {{"accent": "#c22d30"}}}}"##
            ));
            assert_eq!(plain.bubbles, BubbleStyle::WhatsApp);
        }
        for wrong in [
            r#"{"base": "Messages"}"#,
            r#"{"base": "messages-dark"}"#,
            r##"{"colors": {"bubbles": "#ffffff"}}"##,
        ] {
            assert!(
                fastframe_theme::parse_palette::<Palette>(wrong).is_err(),
                "{wrong}"
            );
        }
    }

    /// Your own bubbles take a custom theme's accent as it is where the text
    /// on it reads, and `bubble_out` where the theme sets that.
    #[test]
    fn own_messages_bubbles_take_the_accent() {
        let red = Color32::from_rgb(0xc2, 0x2d, 0x30);
        for base in ["messages", "messages-light"] {
            let mine = theme(&format!(
                r##"{{"base": "{base}", "colors": {{"accent": "#c22d30"}}}}"##
            ));
            assert_eq!(mine.bubble_out, red);
            let (top, bottom) = mine.bubble_out_gradient().expect("a gradient");
            assert_eq!(top, red);
            assert!(contrast(Color32::WHITE, bottom) > contrast(Color32::WHITE, top));
            let set = theme(&format!(
                r##"{{"base": "{base}", "colors": {{"accent": "#c22d30", "bubble_out": "#123456"}}}}"##
            ));
            assert_eq!(set.bubble_out, Color32::from_rgb(0x12, 0x34, 0x56));
        }
    }

    /// Whatever accent or `bubble_out` a theme that starts from Messages
    /// picks, the text on your own bubbles reaches WCAG AA and the ticks 3:1,
    /// at both ends of the gradient.
    #[test]
    fn text_on_own_messages_bubbles_reads_on_any_colour() {
        let levels = [0x00, 0x33, 0x66, 0x99, 0xcc, 0xff];
        for (r, g, b) in levels
            .iter()
            .flat_map(|r| levels.iter().map(move |g| (r, g)))
            .flat_map(|(r, g)| levels.iter().map(move |b| (r, g, b)))
        {
            for base in ["messages", "messages-light"] {
                for key in ["accent", "bubble_out"] {
                    let name = format!("{base}, {key} #{r:02x}{g:02x}{b:02x}");
                    let mine = theme(&format!(
                        r##"{{"base": "{base}", "colors": {{"{key}": "#{r:02x}{g:02x}{b:02x}"}}}}"##
                    ));
                    let inside = mine.on_bubble(true);
                    let (top, bottom) = mine.bubble_out_gradient().expect("a gradient");
                    for (end, fill) in [("top", top), ("bottom", bottom)] {
                        let name = format!("{name}, {end}");
                        assert_readable(
                            &name,
                            &[
                                ("text", inside.text, fill),
                                ("secondary", inside.secondary, fill),
                                ("dim", inside.dim, fill),
                                ("link", inside.link, fill),
                            ],
                            4.5,
                        );
                        assert_readable(&name, &[("read ticks", inside.read, fill)], 3.0);
                    }
                }
            }
        }
    }

    /// Bubble contents stay readable for every palette, custom ones included.
    #[test]
    fn bubble_text_is_readable_in_every_palette() {
        let palettes = [
            ("dark", Palette::dark()),
            ("light", Palette::light()),
            ("messages", Palette::messages()),
            ("messages light", Palette::messages_light()),
        ]
        .into_iter()
        .map(|(name, palette)| (name.to_owned(), palette))
        .chain(presets().map(|theme| (theme.filename.clone(), theme.palette)));
        for (name, palette) in palettes {
            for own in [false, true] {
                // Your own Messages bubbles are Apple's white on iMessage
                // blue: see `own_messages_bubbles_follow_apple`.
                if own && palette.bubbles == BubbleStyle::Messages {
                    continue;
                }
                let fill = if own {
                    palette.bubble_out
                } else {
                    palette.bubble_in
                };
                let bubble = palette.on_bubble(own);
                let name = format!("{name}, {} bubble", if own { "own" } else { "their" });
                assert_readable(
                    &name,
                    &[
                        ("text", bubble.text, fill),
                        ("secondary", bubble.secondary, fill),
                        ("dim", bubble.dim, fill),
                    ],
                    4.5,
                );
                assert_readable(&name, &[("read ticks", bubble.read, fill)], 3.0);
            }
        }
    }

    /// WCAG contrast ratio between two opaque colours.
    fn contrast(a: Color32, b: Color32) -> f32 {
        let luminance = |color: Color32| {
            let linear = egui::Rgba::from(color);
            0.2126 * linear.r() + 0.7152 * linear.g() + 0.0722 * linear.b()
        };
        let (light, dark) = {
            let (a, b) = (luminance(a), luminance(b));
            (a.max(b), a.min(b))
        };
        (light + 0.05) / (dark + 0.05)
    }

    #[test]
    fn spotifast_palettes_also_colour_the_conversation() {
        let themes: Vec<_> = presets().collect();
        assert_eq!(themes.len(), 12);
        for theme in themes {
            let palette = theme.palette;
            assert_eq!(palette.chat, palette.window);
            assert_eq!(
                palette.bubble_in,
                palette.surface.lerp_to_gamma(palette.text, 0.05)
            );
            assert_ne!(palette.bubble_out, palette.bubble_in);
            assert_eq!(palette.link, palette.accent);
            // Bubbles stand out from the chat more than surfaces do, and
            // their text stays readable.
            let name = &theme.filename;
            assert!(
                contrast(palette.bubble_in, palette.chat) > contrast(palette.surface, palette.chat),
                "{name}: incoming bubbles stand out"
            );
            assert!(
                contrast(palette.bubble_out, palette.chat) > 1.35,
                "{name}: outgoing bubbles stand out"
            );
            for bubble in [palette.bubble_in, palette.bubble_out] {
                assert!(
                    contrast(palette.text, bubble) >= 4.5,
                    "{name}: text on {bubble:?} is readable"
                );
            }
            assert_eq!(
                palette.dark,
                !matches!(
                    theme.filename.as_str(),
                    "Alucard.json" | "Catppuccin Latte.json" | "Rose Pine Dawn.json"
                )
            );
        }
    }

    #[test]
    fn rose_pine_dawn_hovered_primary_buttons_keep_readable_content() {
        let palette = presets()
            .find(|theme| theme.filename == "Rose Pine Dawn.json")
            .unwrap()
            .palette;
        let ratio = contrast(palette.on_accent, palette.accent_hover);
        assert!(ratio >= 4.5, "hover contrast is only {ratio:.2}:1");
    }

    /// Every colour ZapFast has can be set by name, including the chat
    /// colours Spotifast's palettes lack; explicit ones win over derived ones.
    #[test]
    fn palette_files_set_every_colour_and_keep_explicit_chat_colours() {
        let palette: Palette = fastframe_theme::parse_palette(
            r##"{"base":"light","colors":{"window":"#101010","accent":"#203040","chat":"#010203","bubble_out":"#040506","shadow":"#00000080"}}"##,
        )
        .unwrap();
        assert!(!palette.dark);
        assert_eq!(palette.chat, Color32::from_rgb(1, 2, 3));
        assert_eq!(palette.bubble_out, Color32::from_rgb(4, 5, 6));
        assert_eq!(palette.link, Color32::from_rgb(0x20, 0x30, 0x40));
        assert_eq!(palette.shadow, Color32::from_black_alpha(128));
        assert_eq!(palette.panel, Palette::light().panel);
        for name in [
            "window",
            "panel",
            "surface",
            "surface_hover",
            "surface_active",
            "outline",
            "text",
            "secondary",
            "dim",
            "accent",
            "accent_hover",
            "on_accent",
            "danger",
            "warning",
            "overlay",
            "shadow",
            "chat",
            "bubble_in",
            "bubble_out",
            "link",
            "read",
            "focus",
        ] {
            let mut palette = Palette::dark();
            assert!(
                fastframe_theme::Palette::set(&mut palette, name, Color32::RED),
                "{name}"
            );
        }
        assert!(
            fastframe_theme::parse_palette::<Palette>(r##"{"colors":{"typo":"#ffffff"}}"##)
                .is_err()
        );
    }

    /// Focus outlines follow the accent unless a theme gives them their own
    /// colour, and palettes cached before `focus` existed still load.
    #[test]
    fn focus_follows_the_accent_unless_a_theme_sets_it() {
        let accent_only: Palette =
            fastframe_theme::parse_palette(r##"{"colors":{"accent":"#203040"}}"##).unwrap();
        assert_eq!(accent_only.focus(), Color32::from_rgb(0x20, 0x30, 0x40));
        let own: Palette = fastframe_theme::parse_palette(
            r##"{"colors":{"accent":"#203040","focus":"#3c3c3c"}}"##,
        )
        .unwrap();
        assert_eq!(own.focus(), Color32::from_rgb(0x3c, 0x3c, 0x3c));
        assert_eq!(own.accent, Color32::from_rgb(0x20, 0x30, 0x40));
        let stored = serde_json::to_value(Palette::dark()).unwrap();
        assert!(stored.get("focus").is_none());
        let cached: Palette = serde_json::from_value(stored).unwrap();
        assert_eq!(cached.focus(), Palette::dark().accent);
        // A primary button keeps a ring that contrasts with its accent fill.
        assert_eq!(own.focus_ring(own.accent), own.on_accent);
        assert_eq!(own.focus_ring(Color32::TRANSPARENT), own.focus());
        let round_trip: Palette =
            serde_json::from_value(serde_json::to_value(own).unwrap()).unwrap();
        assert_eq!(round_trip.focus(), own.focus());
    }

    /// ZapFast's Omarchy template adds the chat colours to the base ones and
    /// renders as Omarchy's own renderer does.
    #[test]
    fn the_omarchy_template_renders_like_omarchy_in_light_and_dark_themes() {
        const TEMPLATE: &str = include_str!("../contrib/omarchy/zapfast.json.tpl");
        for (colors, expected) in [
            (
                include_str!("../tests/fixtures/omarchy/catppuccin.tsv"),
                include_str!("../tests/fixtures/omarchy/catppuccin.json"),
            ),
            (
                include_str!("../tests/fixtures/omarchy/catppuccin-latte.tsv"),
                include_str!("../tests/fixtures/omarchy/catppuccin-latte.json"),
            ),
        ] {
            let actual =
                fastframe_theme::omarchy::render_seed::<Palette>(TEMPLATE, colors).unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&actual).unwrap(),
                serde_json::from_str::<serde_json::Value>(expected).unwrap()
            );
        }
        assert_eq!(DESKTOP_THEMES.omarchy_template, TEMPLATE);
        // A copy of the current template is never taken for an outdated one.
        assert!(
            !DESKTOP_THEMES
                .omarchy_previous_templates
                .contains(&TEMPLATE)
        );
    }

    /// The hook packages install must be the one fastframe-theme describes.
    /// A Windows checkout may turn its line endings into CRLF.
    #[test]
    fn the_shipped_omarchy_hook_has_not_drifted() {
        assert_eq!(
            include_str!("../contrib/omarchy/zapfast-theme").replace("\r\n", "\n"),
            fastframe_theme::omarchy::hook_script("zapfast")
        );
    }

    #[test]
    fn readable_on_leaves_a_readable_colour_alone() {
        let light = Palette::light();
        assert_eq!(
            readable_on(light.bubble_in, light.secondary, light.text, 4.5),
            light.secondary
        );
    }

    #[test]
    fn hsl_hits_the_primaries() {
        assert_eq!(hsl(0.0, 1.0, 0.5), Color32::from_rgb(255, 0, 0));
        assert_eq!(hsl(120.0, 1.0, 0.5), Color32::from_rgb(0, 255, 0));
        assert_eq!(hsl(240.0, 1.0, 0.5), Color32::from_rgb(0, 0, 255));
    }
}
