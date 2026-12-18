//! ZapFast's look for fastframe-ui's components: its palette as their
//! colours, its sizes as their shape, fastframe's pill for its main
//! buttons, and styles of its own where no built-in one draws as ZapFast
//! does (the soft filter buttons, menus, the switch).
//!
//! The look is built from the palette and set again whenever the palette
//! changes ([`install`], from `theme::apply`). ZapFast's palette is its own
//! setting (built-in, custom or Omarchy), not egui's light or dark
//! appearance, so both of the theme's appearances carry the one palette.
//!
//! Focus: the components never paint fastframe's own focus ring (the
//! look's ring is zero points wide). ZapFast shows one ring, the central
//! one in `ui::focus_ring`, after keyboard navigation; the wrappers in
//! `theme` register each control's outline for it
//! (`theme::focus_outline`).

use egui::{Color32, Stroke, StrokeKind, Vec2};
use fastframe_ui::metrics::{Corner, MenuMetrics};
use fastframe_ui::{
    BaseColors, ButtonConfiguration, ButtonStyle, Colors, ControlSizes, Elevation, FocusRing, Look,
    MenuItemColors, MenuItemConfiguration, MenuStyle, PerSize, ShadowColors, ShadowShape, Shape,
    Size, Theme, Tint, ToggleConfiguration, ToggleLayout, ToggleStyle, Tokens, TypeScale,
    TypeStyle, Weight, button_styles, menu_styles, toggle_styles,
};

use crate::theme::{self, Icon, Palette};

/// The height of a menu row, as ZapFast's menus have always drawn them.
pub const MENU_ROW: f32 = 28.0;

/// Draws fastframe-ui's components in `palette`, keeping the egui style
/// `theme::apply` set.
pub fn install(ctx: &egui::Context, palette: &Palette) {
    fastframe_ui::set_look(ctx, look(palette));
}

/// ZapFast's look in `palette`.
pub fn look(palette: &Palette) -> Look {
    let colors = colors(palette);
    Look::new("ZapFast", shape(palette))
        .with_theme(Theme::uniform("ZapFast", colors))
        .replace(button_styles::Standard, button_styles::Pill)
        .replace(button_styles::Ghost, Soft { palette: *palette })
        .replace(menu_styles::Standard, Menu { palette: *palette })
        .replace(toggle_styles::Switch, Switch { palette: *palette })
}

/// fastframe's colours from the palette's shared names; the chat's own
/// colours (bubbles, read ticks) have no place among them.
fn colors(palette: &Palette) -> Colors {
    let p = *palette;
    let mut colors = Colors::from_base(
        "ZapFast",
        p.dark,
        &BaseColors {
            window: p.window,
            panel: p.panel,
            surface: p.surface,
            surface_hover: p.surface_hover,
            surface_active: p.surface_active,
            outline: p.outline,
            text: p.text,
            secondary: p.secondary,
            accent: p.accent,
            accent_hover: p.accent_hover,
            on_accent: p.on_accent,
            danger: p.danger,
            warning: p.warning,
            popover: p.overlay,
            scrim: p.shadow,
        },
    );
    // The pill's outline at rest is muted ink, which ZapFast has always
    // drawn in its faintest text colour.
    colors.muted_foreground = p.dim;
    colors.shadows = ShadowColors::uniform(
        palette.bubble_shadow().color,
        palette.float_shadow().color,
        palette.modal_shadow().color,
    );
    colors
}

/// ZapFast's corners, type and density.
fn shape(palette: &Palette) -> Shape {
    let mut shape = Shape {
        radius: f32::from(theme::RADIUS_SMALL + 2),
        radius_lg: f32::from(theme::RADIUS),
        type_scale: TypeScale::for_base_size(14.0),
        elevation: Elevation::uniform(
            ShadowShape::from(palette.bubble_shadow()),
            ShadowShape::from(palette.float_shadow()),
            ShadowShape::from(palette.modal_shadow()),
        ),
        controls: controls(),
        // ZapFast's central ring shows focus (see the module's notes).
        focus_ring: FocusRing {
            width: 0.0,
            ..FocusRing::default()
        },
        ..Shape::default()
    };
    // Menus and egui's labels read 13.5-point regular text.
    shape.type_scale.body = TypeStyle::new(13.5, Weight::Regular);
    shape.metrics.menu = MenuMetrics {
        row_height: MENU_ROW,
        small_row_height: 24.0,
        label_height: MENU_ROW,
        // egui's item spacing, which ZapFast's menu rows always had.
        row_gap: 6.0,
        padding: 6.0,
        inset: 10.0,
        icon: 16.0,
        icon_gap: 10.0,
        separator: 9.0,
    };
    shape.metrics.popover.radius = Corner::LargeRadius(1.0);
    shape.metrics.dialog.radius = Corner::Points(f32::from(theme::RADIUS + 2));
    shape
}

/// The labelled buttons' sizes: the soft buttons draw at [`Size::Medium`]
/// and the pills at [`Size::Large`]. Icon buttons give their icon size, and
/// fastframe-ui sizes them as the icon with the padding of
/// [`Size::Medium`] round it: [`theme::ICON_BUTTON_PAD`].
fn controls() -> ControlSizes {
    ControlSizes {
        heights: PerSize::new(26.0, 28.0, 30.0, 32.0),
        paddings: PerSize::new(12.0, 12.0, 12.0, 18.0),
        text_sizes: PerSize::all(13.0),
        icon_sizes: PerSize::all(16.0),
        gaps: PerSize::all(6.0),
    }
}

/// A quiet button on the surface colour, tinted with the accent while it is
/// the current choice. It replaces fastframe's ghost button.
struct Soft {
    palette: Palette,
}

impl ButtonStyle for Soft {
    fn paint(&self, ui: &egui::Ui, button: &ButtonConfiguration<'_>) {
        let palette = &self.palette;
        let state = button.state;
        let (fill, ink) = if !state.enabled {
            (palette.surface, palette.dim)
        } else if state.pressed {
            (palette.surface_active, palette.text)
        } else if state.selected {
            (palette.accent.gamma_multiply(0.18), palette.accent)
        } else if state.hovered {
            (palette.surface_hover, palette.text)
        } else {
            (palette.surface, palette.text)
        };
        button.paint_frame(button.rect.height() / 2.0, fill, None);
        button.paint_content(ui, ink, false);
    }

    fn font(&self, _: &egui::Context, _: &Tokens, _: Size, _: Option<Tint>) -> egui::FontId {
        theme::medium(13.0)
    }

    fn cursor(&self) -> Option<egui::CursorIcon> {
        Some(egui::CursorIcon::PointingHand)
    }
}

/// ZapFast's menus: its raised menu surface, rows that light up in the
/// surface's hover colour, and greyed rows that stay readable.
struct Menu {
    palette: Palette,
}

impl Menu {
    fn ink(&self, item: &MenuItemConfiguration<'_>) -> Color32 {
        if item.state.enabled {
            self.palette.text
        } else {
            self.palette.dim
        }
    }
}

impl MenuStyle for Menu {
    fn paint(&self, ui: &egui::Ui, item: &MenuItemConfiguration<'_>) {
        if item.highlighted && item.state.enabled {
            item.paint_highlight(self.palette.surface_hover);
        }
        let secondary = if item.state.enabled {
            self.palette.secondary
        } else {
            self.palette.dim
        };
        // Icons dimmer than their labels, in the shortcut's colour, as
        // ZapFast's menus drew them before fastframe-ui; check marks keep
        // the label's.
        item.paint_content(
            ui,
            MenuItemColors {
                icon: secondary,
                ..MenuItemColors::new(self.ink(item), secondary)
            },
        );
    }

    fn foreground(&self, _: &Tokens, item: &MenuItemConfiguration<'_>) -> Color32 {
        self.ink(item)
    }

    fn frame(&self, _: &Tokens) -> egui::Frame {
        crate::ui::widgets::menu_frame(&self.palette)
    }
}

/// ZapFast's switch, which shows its state by shape as well as colour: off
/// is an outlined track with a small grey knob, on a filled track with a
/// larger white knob carrying a check (WCAG 1.4.1). It replaces fastframe's
/// switch.
struct Switch {
    palette: Palette,
}

impl ToggleStyle for Switch {
    fn paint(&self, ui: &egui::Ui, toggle: &ToggleConfiguration<'_>) {
        let palette = &self.palette;
        let rect = toggle.indicator;
        let t = toggle.progress;
        let painter = toggle.painter();
        let enabled = toggle.state.enabled;
        let hovered = enabled && toggle.state.hovered;
        let pressed = enabled && toggle.state.pressed;
        let dim = |color: Color32| {
            if enabled {
                color
            } else {
                color.gamma_multiply(0.5)
            }
        };
        let off_fill = if pressed {
            palette.surface_active
        } else if hovered {
            palette.surface_hover
        } else {
            palette.surface
        };
        let on_fill = if pressed {
            theme::blend(palette.accent_hover, Color32::BLACK, 0.15)
        } else if hovered {
            palette.accent_hover
        } else {
            palette.accent
        };
        let fill = egui::lerp(egui::Rgba::from(off_fill)..=egui::Rgba::from(on_fill), t);
        let radius = rect.height() / 2.0;
        painter.rect_filled(rect, radius, dim(Color32::from(fill)));
        // The outline keeps the off track visible on a light panel.
        if t < 1.0 {
            let outline = if hovered {
                palette.text
            } else {
                palette.secondary
            };
            painter.rect_stroke(
                rect,
                radius,
                Stroke::new(1.5, dim(outline.gamma_multiply(1.0 - t))),
                StrokeKind::Inside,
            );
        }
        let center = egui::pos2(
            egui::lerp(rect.left() + 11.0..=rect.right() - 11.0, t),
            rect.center().y,
        );
        let off_knob = if hovered {
            palette.text
        } else {
            palette.secondary
        };
        let knob = egui::lerp(
            egui::Rgba::from(off_knob)..=egui::Rgba::from(Color32::WHITE),
            t,
        );
        let knob_radius = egui::lerp(6.0..=8.0, t) + if hovered || pressed { 0.4 } else { 0.0 };
        painter.circle_filled(center, knob_radius, dim(Color32::from(knob)));
        if t > 0.5 {
            let check = egui::Rect::from_center_size(center, Vec2::splat(12.0));
            Icon::Check
                .image(dim(palette.accent).gamma_multiply((t - 0.5) * 2.0), 12.0)
                .paint_at(ui, check);
        }
        toggle.paint_label(ui, if enabled { palette.text } else { palette.dim });
    }

    fn layout(&self, _: Size) -> ToggleLayout {
        ToggleLayout::Indicator {
            size: egui::vec2(40.0, 22.0),
            line_height: None,
        }
    }

    fn role(&self) -> egui::Role {
        egui::Role::Switch
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_palette_drives_the_components() {
        for palette in [Palette::dark(), Palette::light()] {
            let tokens = look(&palette).tokens(palette.dark);
            assert_eq!(tokens.dark, palette.dark);
            assert_eq!(tokens.background, palette.window);
            assert_eq!(tokens.foreground, palette.text);
            assert_eq!(tokens.primary.background, palette.accent);
            assert_eq!(tokens.popover, palette.overlay);
            assert_eq!(tokens.border, palette.outline);
            assert_eq!(tokens.shape.metrics.menu.row_height, MENU_ROW);
        }
    }

    /// An icon button is its icon with twelve points round it at every
    /// size ZapFast uses, as before fastframe-ui: the composer's 22-point
    /// plus and emoji are 34 points square, not the look's 32.
    #[test]
    fn icon_buttons_keep_twelve_points_round_their_icon() {
        let ctx = egui::Context::default();
        install(&ctx, &Palette::dark());
        for icon in [13.0, 14.0, 15.0, 16.0, 18.0, 20.0, 22.0] {
            let mut side = egui::Vec2::ZERO;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                side = theme::icon_button(
                    ui,
                    Icon::Plus,
                    icon,
                    egui::Color32::GRAY,
                    egui::Color32::WHITE,
                    "Attach",
                )
                .rect
                .size();
            });
            output.textures_delta.clear();
            assert_eq!(
                side,
                egui::Vec2::splat(icon + theme::ICON_BUTTON_PAD),
                "{icon}"
            );
        }
    }

    #[test]
    fn the_pill_outline_is_the_palettes_faint_ink() {
        for palette in [Palette::dark(), Palette::light()] {
            let tokens = look(&palette).tokens(palette.dark);
            assert_eq!(tokens.muted_foreground, palette.dim);
            assert_eq!(tokens.primary.hover, palette.accent_hover);
            assert_eq!(tokens.primary.foreground, palette.on_accent);
        }
    }
}
