//! Settings controls for conversation appearance (see
//! [`crate::chat_theme`]).
//!
//! The global application theme stays where it was (Appearance above);
//! everything here only changes how conversations look: a chat theme,
//! custom accent/bubble colours, bubble radius, message font size,
//! density, and the background behind bubbles. Changes apply live to
//! the open conversation and to the preview below. A per-chat override
//! can be edited for the chat currently open; otherwise these controls
//! edit the account's default for every chat.

use egui::{Color32, Ui, pos2, vec2};

use crate::app::App;
use crate::chat_theme::{ChatAppearance, ChatBackground, ChatDensity, ChatThemeId, Resolved};
use crate::model::Action;
use crate::theme::{self, Icon};
use crate::ui::widgets;

fn rgb([r, g, b]: [u8; 3]) -> Color32 {
    Color32::from_rgb(r, g, b)
}

fn rgba(color: Color32) -> [u8; 3] {
    [color.r(), color.g(), color.b()]
}

/// Whether the controls edit the open chat alone. Kept in egui temp
/// data, like other one-off settings state, so no App field is needed.
fn scope_is_chat(ui: &Ui) -> bool {
    ui.ctx()
        .data(|data| data.get_temp::<bool>(egui::Id::unique("chat-appearance-chat-scope")))
        .unwrap_or(false)
}

fn set_scope(ui: &Ui, value: bool) {
    ui.ctx()
        .data_mut(|data| data.insert_temp(egui::Id::unique("chat-appearance-chat-scope"), value));
}

/// The appearance being edited: the open chat's override seeded from the
/// merged appearance, or the account default.
fn editing(app: &App, chat_scope: Option<&str>) -> ChatAppearance {
    let settings = &app.account().settings;
    match chat_scope {
        Some(id) => settings
            .chat_appearances
            .get(id)
            .cloned()
            .unwrap_or_else(|| app.chat_appearance_for(Some(id))),
        None => settings.chat_appearance.clone(),
    }
}

fn push(app: &mut App, chat_scope: Option<&str>, appearance: ChatAppearance) {
    app.actions.push(Action::SetChatAppearance {
        chat: chat_scope.map(str::to_owned),
        appearance: appearance.sanitized(),
    });
}

/// A colour row: the effective colour in egui's colour button, with a
/// small reset back to the theme's colour. `current` is the custom
/// value, if any; the button always shows what the chat would use.
#[allow(clippy::too_many_arguments)]
fn color_row(
    app: &mut App,
    ui: &mut Ui,
    label: &str,
    effective: Color32,
    current: Option<[u8; 3]>,
    slot: impl Fn(&mut ChatAppearance, Option<[u8; 3]>),
    edit: &mut ChatAppearance,
    chat_scope: Option<&str>,
) {
    let palette = app.palette;
    let mut changed = false;
    widgets::setting_row(ui, &palette, label, "", |ui| {
        ui.horizontal(|ui| {
            let mut color = effective;
            if ui
                .color_edit_button_srgba(&mut color)
                .on_hover_text(label)
                .changed()
            {
                slot(edit, Some(rgba(color)));
                changed = true;
            }
            if current.is_some() && theme::soft_button(ui, &palette, None, "Reset", false).clicked()
            {
                slot(edit, None);
                changed = true;
            }
        });
    });
    if changed {
        push(app, chat_scope, edit.clone());
    }
}

/// A miniature conversation painted with the resolved appearance: the
/// background look, one incoming and one outgoing bubble.
fn preview(app: &mut App, ui: &mut Ui, resolved: &Resolved) {
    let palette = &resolved.palette;
    let height = 104.0;
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), height), egui::Sense::hover());
    let look = match &resolved.background {
        ChatBackground::Theme | ChatBackground::Pattern(_) | ChatBackground::Solid(_) => {
            crate::wallpaper::Look {
                color: palette.chat,
                doodles: false,
                image: None,
                pattern: match &resolved.background {
                    ChatBackground::Pattern(pattern) => Some(*pattern),
                    _ => None,
                },
            }
        }
        ChatBackground::Image(_) => {
            // The shared decoder, synced for the open chat in the
            // background frame; until ready the chat colour shows.
            crate::wallpaper::Look {
                color: palette.chat,
                doodles: false,
                image: app.wallpaper_image.ready(),
                pattern: None,
            }
        }
    };
    if let ChatBackground::Solid(c) = &resolved.background {
        crate::wallpaper::paint_rect(
            ui,
            rect,
            &crate::wallpaper::Look {
                color: rgb(*c),
                ..look
            },
        );
    } else {
        crate::wallpaper::paint_rect(ui, rect, &look);
    }
    let painter = ui.painter();
    let radius = resolved.radius;
    let sample = |painter: &egui::Painter,
                  x: f32,
                  y: f32,
                  fill: Color32,
                  on: &crate::theme::Palette,
                  text: &str| {
        let w = 118.0;
        let h = 30.0;
        let bubble = egui::Rect::from_min_size(pos2(x, y), vec2(w, h));
        painter.rect_filled(bubble, radius, fill);
        painter.text(
            bubble.center(),
            egui::Align2::CENTER_CENTER,
            text,
            theme::regular(12.5),
            on.text,
        );
    };
    let incoming = palette.on_bubble(false);
    let outgoing = palette.on_bubble(true);
    sample(
        painter,
        rect.left() + 14.0,
        rect.top() + 14.0,
        palette.bubble_in,
        &incoming,
        "Hello!",
    );
    sample(
        painter,
        rect.right() - 118.0 - 14.0,
        rect.top() + 54.0,
        palette.bubble_out,
        &outgoing,
        "Hi there",
    );
}

/// The whole Chat appearance block: scope, theme, colours, shape, type,
/// density, background, preview, accessibility warnings, reset and
/// JSON import/export.
pub fn controls(app: &mut App, ui: &mut Ui) {
    let palette = app.palette;
    let locale = app.locale;
    let open_chat = app.current_chat().map(|chat| chat.id.clone());
    let chat_scope = if scope_is_chat(ui) {
        open_chat.as_deref()
    } else {
        None
    };
    let mut edit = editing(app, chat_scope);
    let resolved = Resolved::resolve(
        &app.palette,
        &app.account().settings.chat_appearance,
        chat_scope.and_then(|id| app.account().settings.chat_appearances.get(id)),
    );
    let effective = edit.clone().sanitized();
    let mut changed = false;

    // Scope: every chat, or only the open one.
    if open_chat.is_some() {
        widgets::setting_row(
            ui,
            &palette,
            &crate::i18n::gettext(locale, "Applies to"),
            "",
            |ui| {
                ui.horizontal(|ui| {
                    let all = theme::soft_button(
                        ui,
                        &palette,
                        None,
                        &crate::i18n::gettext(locale, "All chats"),
                        chat_scope.is_none(),
                    );
                    if all.clicked() {
                        set_scope(ui, false);
                    }
                    let this = theme::soft_button(
                        ui,
                        &palette,
                        None,
                        &crate::i18n::gettext(locale, "This chat only"),
                        chat_scope.is_some(),
                    );
                    if this.clicked() {
                        set_scope(ui, true);
                    }
                });
            },
        );
    }

    // Chat theme.
    widgets::setting_row(
        ui,
        &palette,
        &crate::i18n::gettext(locale, "Chat theme"),
        &crate::i18n::gettext(
            locale,
            "Colours of this conversation only; the rest of the app keeps its theme above.",
        ),
        |ui| {
            let mut selected = effective.theme.label().to_owned();
            egui::ComboBox::from_id_salt("chat-theme")
                .selected_text(selected.clone())
                .width(200.0)
                .show_ui(ui, |ui| {
                    for theme in [ChatThemeId::Inherit].into_iter().chain(ChatThemeId::ALL) {
                        if ui
                            .selectable_value(
                                &mut selected,
                                theme.label().to_owned(),
                                theme.label(),
                            )
                            .clicked()
                        {
                            edit.theme = theme;
                            changed = true;
                        }
                    }
                });
        },
    );

    // Custom colours (unset = the theme's colour; Reset clears back).
    color_row(
        app,
        ui,
        &crate::i18n::gettext(locale, "Accent"),
        resolved.palette.accent,
        effective.accent,
        |appearance, value| appearance.accent = value,
        &mut edit,
        chat_scope,
    );
    color_row(
        app,
        ui,
        &crate::i18n::gettext(locale, "Incoming bubbles"),
        resolved.palette.bubble_in,
        effective.bubble_in,
        |appearance, value| appearance.bubble_in = value,
        &mut edit,
        chat_scope,
    );
    color_row(
        app,
        ui,
        &crate::i18n::gettext(locale, "Outgoing bubbles"),
        resolved.palette.bubble_out,
        effective.bubble_out,
        |appearance, value| appearance.bubble_out = value,
        &mut edit,
        chat_scope,
    );

    // Bubble radius and message font size.
    widgets::setting_row(
        ui,
        &palette,
        &crate::i18n::gettext(locale, "Bubble corners"),
        "",
        |ui| {
            let mut radius = edit.radius.unwrap_or(crate::chat_theme::DEFAULT_RADIUS);
            if ui
                .add(
                    egui::Slider::new(
                        &mut radius,
                        crate::chat_theme::RADIUS_RANGE.0..=crate::chat_theme::RADIUS_RANGE.1,
                    )
                    .text(""),
                )
                .changed()
            {
                edit.radius = Some(radius);
                changed = true;
            }
        },
    );
    widgets::setting_row(
        ui,
        &palette,
        &crate::i18n::gettext(locale, "Message text size"),
        "",
        |ui| {
            let mut size = edit
                .font_size
                .unwrap_or(crate::chat_theme::DEFAULT_FONT_SIZE);
            if ui
                .add(
                    egui::Slider::new(
                        &mut size,
                        crate::chat_theme::FONT_SIZE_RANGE.0..=crate::chat_theme::FONT_SIZE_RANGE.1,
                    )
                    .text(""),
                )
                .changed()
            {
                edit.font_size = Some(size);
                changed = true;
            }
        },
    );

    // Density.
    widgets::setting_row(
        ui,
        &palette,
        &crate::i18n::gettext(locale, "Message density"),
        "",
        |ui| {
            ui.horizontal(|ui| {
                for density in ChatDensity::ALL {
                    if theme::soft_button(
                        ui,
                        &palette,
                        None,
                        density.label(),
                        effective.density == density,
                    )
                    .clicked()
                    {
                        edit.density = density;
                        changed = true;
                    }
                }
            });
        },
    );

    // Background behind the bubbles.
    widgets::setting_row(
        ui,
        &palette,
        &crate::i18n::gettext(locale, "Background"),
        &crate::i18n::gettext(
            locale,
            "An image uses the wallpaper picked on the Wallpaper page.",
        ),
        |ui| {
            let label = match &effective.background {
                ChatBackground::Theme => "Theme colour".to_owned(),
                ChatBackground::Solid(_) => "Solid colour".to_owned(),
                ChatBackground::Pattern(pattern) => pattern.label().to_owned(),
                ChatBackground::Image(_) => "Image".to_owned(),
            };
            egui::ComboBox::from_id_salt("chat-background")
                .selected_text(label)
                .width(200.0)
                .show_ui(ui, |ui| {
                    if ui.selectable_label(matches!(effective.background, ChatBackground::Theme), "Theme colour").clicked() {
                        edit.background = ChatBackground::Theme;
                        changed = true;
                    }
                    let solid = matches!(effective.background, ChatBackground::Solid(_));
                    if ui.selectable_label(solid, "Solid colour").clicked() {
                        edit.background = ChatBackground::Solid(rgba(resolved.palette.chat));
                        changed = true;
                    }
                    for pattern in [crate::wallpaper::Pattern::Dots, crate::wallpaper::Pattern::Diagonal] {
                        if ui
                            .selectable_label(
                                matches!(effective.background, ChatBackground::Pattern(p) if p == pattern),
                                pattern.label(),
                            )
                            .clicked()
                        {
                            edit.background = ChatBackground::Pattern(pattern);
                            changed = true;
                        }
                    }
                    if ui
                        .selectable_label(matches!(effective.background, ChatBackground::Image(_)), "Image")
                        .clicked()
                    {
                        edit.background = ChatBackground::Image(Default::default());
                        changed = true;
                    }
                });
            if let ChatBackground::Solid(c) = &effective.background {
                let mut color = rgb(*c);
                if ui.color_edit_button_srgba(&mut color).changed() {
                    edit.background = ChatBackground::Solid(rgba(color));
                    changed = true;
                }
            }
        },
    );

    if changed {
        push(app, chat_scope, edit.clone());
    }

    // Live preview and accessibility feedback.
    ui.add_space(8.0);
    preview(app, ui, &resolved);
    for warning in resolved.contrast_warnings() {
        ui.add_space(4.0);
        theme::text(
            ui,
            crate::i18n::gettext(locale, warning).into_owned(),
            theme::regular(12.5),
            palette.warning,
        );
    }

    // Reset, export and import.
    ui.add_space(10.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        if theme::soft_button(
            ui,
            &palette,
            Some(Icon::ArrowLeft),
            &crate::i18n::gettext(locale, "Reset to defaults"),
            false,
        )
        .clicked()
        {
            app.actions.push(Action::ResetChatAppearance {
                chat: chat_scope.map(str::to_owned),
            });
        }
        let import_id = egui::Id::unique("chat-appearance-import");
        if theme::soft_button(
            ui,
            &palette,
            None,
            &crate::i18n::gettext(locale, "Export as JSON"),
            false,
        )
        .clicked()
            && let Ok(json) = edit.to_json()
        {
            ui.ctx().copy_text(json.clone());
            ui.ctx().data_mut(|data| data.insert_temp(import_id, json));
        }
    });
    ui.add_space(6.0);
    let import_id = egui::Id::unique("chat-appearance-import");
    let mut buf: String = ui
        .ctx()
        .data(|data| data.get_temp(import_id))
        .unwrap_or_default();
    let mut error: Option<String> = ui
        .ctx()
        .data(|data| data.get_temp(egui::Id::unique("chat-appearance-error")));
    ui.horizontal(|ui| {
        let field = ui.add(
            egui::TextEdit::singleline(&mut buf)
                .desired_width(320.0)
                .hint_text("JSON"),
        );
        if field.changed() {
            ui.ctx()
                .data_mut(|data| data.insert_temp(import_id, buf.clone()));
        }
        if theme::soft_button(
            ui,
            &palette,
            None,
            &crate::i18n::gettext(locale, "Import"),
            false,
        )
        .clicked()
        {
            match ChatAppearance::from_json(&buf) {
                Ok(appearance) => {
                    error = None;
                    push(app, chat_scope, appearance);
                }
                Err(problem) => error = Some(problem),
            }
        }
    });
    ui.ctx().data_mut(|data| {
        data.insert_temp(egui::Id::unique("chat-appearance-error"), error.clone())
    });
    if let Some(problem) = &error {
        theme::text(ui, problem, theme::regular(12.5), palette.danger);
    }
}
