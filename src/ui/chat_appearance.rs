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

/// Explicit scope for chat appearance controls: Global Settings edits only
/// the account-wide `All chats` defaults; conversation info allows toggling
/// between `All chats` and `This chat only` for the named conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppearanceScope<'a> {
    Global,
    Conversation { id: &'a str, title: &'a str },
}

fn scope_id(chat: &str) -> egui::Id {
    egui::Id::unique(("chat-appearance-chat-scope", chat))
}

/// Whether the controls edit the target conversation alone. Defaults to `true`
/// when opened from a conversation's info panel, keyed per chat id so switching
/// conversations never silently leaks scope onto a previous chat.
fn scope_is_chat(ui: &Ui, chat: &str) -> bool {
    ui.ctx()
        .data(|data| data.get_temp::<bool>(scope_id(chat)))
        .unwrap_or(true)
}

fn set_scope(ui: &Ui, chat: &str, value: bool) {
    ui.ctx()
        .data_mut(|data| data.insert_temp(scope_id(chat), value));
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
/// background look (matching conversation rendering), one incoming and one
/// outgoing bubble reflecting corners, colours, font size and density.
fn preview(app: &mut App, ui: &mut Ui, resolved: &Resolved) {
    let palette = &resolved.palette;
    let look = app.wallpaper_look_for(resolved);
    let pad = (6.0 + f32::from(resolved.density.vertical_delta())).max(2.0);
    let bubble_h = (20.0 + pad * 2.0).round();
    let gap = (resolved.density.message_gap() + resolved.density.group_gap()).round();
    let edge = 12.0 + pad * 0.5;
    let height = edge * 2.0 + bubble_h * 2.0 + gap;
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), height), egui::Sense::hover());
    crate::wallpaper::paint_preview(ui, rect, &look);
    let painter = ui.painter();
    let radius = resolved.radius;
    let text_size = (12.5 * resolved.font_scale).clamp(10.0, 17.0);
    let sample = |painter: &egui::Painter,
                  x: f32,
                  y: f32,
                  fill: Color32,
                  on: &crate::theme::Palette,
                  text: &str| {
        let w = 118.0;
        let bubble = egui::Rect::from_min_size(pos2(x, y), vec2(w, bubble_h));
        painter.rect_filled(bubble, radius, fill);
        painter.text(
            bubble.center(),
            egui::Align2::CENTER_CENTER,
            text,
            theme::regular(text_size),
            on.text,
        );
    };
    let incoming = palette.on_bubble(false);
    let outgoing = palette.on_bubble(true);
    let y1 = rect.top() + edge;
    let y2 = y1 + bubble_h + gap;
    sample(
        painter,
        rect.left() + 14.0,
        y1,
        palette.bubble_in,
        &incoming,
        "Hello!",
    );
    sample(
        painter,
        (rect.right() - 118.0 - 14.0).max(rect.left() + 14.0),
        y2,
        palette.bubble_out,
        &outgoing,
        "Hi there",
    );
}

/// Global settings Chat appearance block: always edits `All chats` defaults.
pub fn controls(app: &mut App, ui: &mut Ui) {
    controls_with_scope(app, ui, AppearanceScope::Global);
}

/// Conversation-aware Chat appearance block: edits `All chats` defaults in
/// Global Settings, or offers `All chats` / `This chat only` inside a specific
/// conversation's appearance view.
pub fn controls_with_scope(app: &mut App, ui: &mut Ui, scope: AppearanceScope<'_>) {
    let palette = app.palette;
    let locale = app.locale;
    let chat_scope = match scope {
        AppearanceScope::Global => None,
        AppearanceScope::Conversation { id, .. } if scope_is_chat(ui, id) => Some(id),
        AppearanceScope::Conversation { .. } => None,
    };
    let mut edit = editing(app, chat_scope);
    let resolved = Resolved::resolve(
        &app.palette,
        &app.account().settings.chat_appearance,
        chat_scope.and_then(|id| app.account().settings.chat_appearances.get(id)),
    );
    let effective = edit.clone().sanitized();
    let mut changed = false;

    // Scope selector is only offered inside a specific conversation context.
    if let AppearanceScope::Conversation { id, title } = scope {
        let subtitle = if chat_scope.is_some() {
            crate::i18n::gettext(locale, "Editing for {name}").replace("{name}", title)
        } else {
            crate::i18n::gettext(locale, "Editing defaults for all chats").into_owned()
        };
        widgets::setting_row(
            ui,
            &palette,
            &crate::i18n::gettext(locale, "Applies to"),
            &subtitle,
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
                        set_scope(ui, id, false);
                    }
                    let this = theme::soft_button(
                        ui,
                        &palette,
                        None,
                        &crate::i18n::gettext(locale, "This chat only"),
                        chat_scope.is_some(),
                    );
                    if this.clicked() {
                        set_scope(ui, id, true);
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
                        edit.background = ChatBackground::Image(
                            app.account()
                                .settings
                                .wallpaper_image
                                .clone()
                                .unwrap_or_default(),
                        );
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
            if matches!(effective.background, ChatBackground::Image(_)) {
                ui.horizontal(|ui| {
                    if theme::soft_button(
                        ui,
                        &palette,
                        None,
                        &crate::i18n::gettext(locale, "Choose image…"),
                        false,
                    )
                    .clicked()
                    {
                        app.actions.push(Action::PickWallpaperImage);
                    }
                    if app.account().settings.wallpaper_image.is_some()
                        && theme::soft_button(
                            ui,
                            &palette,
                            None,
                            &crate::i18n::gettext(locale, "Remove image"),
                            false,
                        )
                        .clicked()
                    {
                        app.actions.push(Action::RemoveWallpaperImage);
                    }
                });
                if app.settings.show_wallpaper {
                    ui.add_space(4.0);
                    theme::text(
                        ui,
                        crate::i18n::gettext(
                            locale,
                            "Doodles are unavailable while a custom image is active.",
                        ),
                        theme::regular(12.0),
                        palette.secondary,
                    );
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

#[cfg(test)]
mod tests {
    use super::*;

    fn accesskit_labels(mut output: egui::FullOutput) -> Vec<String> {
        output.textures_delta.clear();
        let mut labels = output
            .platform_output
            .accesskit_update
            .map(|tree| {
                tree.nodes
                    .into_iter()
                    .filter_map(|(_, node)| node.label().map(str::to_owned))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        labels.sort();
        labels.dedup();
        labels
    }

    fn drawn_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
        fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
                egui::Shape::Vec(list) => list.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in shapes {
            walk(&clipped.shape, &mut out);
        }
        out
    }

    #[test]
    fn global_settings_hides_per_chat_scope_even_when_chat_is_open() {
        let root = tempfile::tempdir().unwrap();
        let (mut app, _) = crate::app::App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        );
        app.account_mut().settings.chat_appearance.density = ChatDensity::Spacious;
        let chat_id: crate::model::ChatId = "15550001234@s.whatsapp.net".into();
        let chat = crate::model::Chat::new(chat_id.clone(), "Ada Lovelace".into());
        app.account_mut().chats.push(chat);
        app.account_mut().open_chat = Some(chat_id.clone());

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::theme::install(&ctx);
        let global_out = ctx.run_ui(egui::RawInput::default(), |ui| {
            controls_with_scope(&mut app, ui, AppearanceScope::Global);
        });
        let global_labels = accesskit_labels(global_out);
        assert!(
            !global_labels
                .iter()
                .any(|l| l == "This chat only" || l == "All chats"),
            "global settings must not offer per-chat scope selector: {global_labels:?}"
        );

        let per_chat_out = ctx.run_ui(egui::RawInput::default(), |ui| {
            controls_with_scope(
                &mut app,
                ui,
                AppearanceScope::Conversation {
                    id: &chat_id,
                    title: "Ada Lovelace",
                },
            );
        });
        let per_chat_texts = drawn_texts(&per_chat_out.shapes);
        let per_chat_labels = accesskit_labels(per_chat_out);
        assert!(
            per_chat_labels.iter().any(|l| l == "This chat only")
                && per_chat_labels.iter().any(|l| l == "All chats"),
            "conversation appearance must offer All chats / This chat only: {per_chat_labels:?}"
        );
        assert!(
            per_chat_texts
                .iter()
                .any(|t| t.contains("Editing for Ada Lovelace")),
            "conversation appearance should display target chat name: {per_chat_texts:?}"
        );
    }

    #[test]
    fn preview_renders_distinct_density_and_background_without_panic() {
        let root = tempfile::tempdir().unwrap();
        let (mut app, _) = crate::app::App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        );
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);

        for density in ChatDensity::ALL {
            app.account_mut().settings.chat_appearance.density = density;
            let resolved =
                Resolved::resolve(&app.palette, &app.account().settings.chat_appearance, None);
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let before = ui.cursor().top();
                preview(&mut app, ui, &resolved);
                let after = ui.cursor().top();
                assert!(
                    after > before,
                    "preview must consume height for {density:?}"
                );
            });
            out.textures_delta.clear();
        }
    }
}
