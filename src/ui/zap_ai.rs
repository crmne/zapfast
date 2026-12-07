//! Integrated Zap AI assistant view, modeled after Meta AI.

use egui::{Align, CornerRadius, Frame, Key, Layout, Margin, Stroke, Vec2, vec2};

use crate::app::App;
use crate::i18n::gettext;
use crate::model::Action;
use crate::theme::{self, Icon, Palette};
use crate::zap_ai::ZapAiRole;

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let locale = app.locale;

    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        header(app, ui, &palette);
        ui.painter().hline(
            ui.available_rect_before_wrap().x_range(),
            ui.cursor().top(),
            Stroke::new(1.0, palette.outline),
        );
        if app.zap_ai_chat_context.is_some() {
            chat_context_bar(app, ui, &palette);
            ui.painter().hline(
                ui.available_rect_before_wrap().x_range(),
                ui.cursor().top(),
                Stroke::new(1.0, palette.outline),
            );
        }

        let composer_height = if app.zap_ai_custom_open { 232.0 } else { 112.0 };
        let body_height = (ui.available_height() - composer_height).max(80.0);
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), body_height),
            Layout::top_down(Align::Min),
            |ui| messages_area(app, ui, &palette),
        );

        ui.painter().hline(
            ui.available_rect_before_wrap().x_range(),
            ui.cursor().top(),
            Stroke::new(1.0, palette.outline),
        );
        composer(app, ui, &palette, locale);
    });
}

/// In-chat floating modal window for Zap AI so users stay inside their chat
/// while analyzing messages, photos, and emojis or drafting replies.
pub fn show_modal(app: &mut App, ctx: &egui::Context) {
    if !app.zap_ai_modal_open {
        return;
    }
    let palette = app.palette;
    let locale = app.locale;

    if ctx.input(|i| i.key_pressed(Key::Escape)) {
        app.actions.push(Action::CloseZapAiModal);
        return;
    }

    let screen = ctx.content_rect();
    let backdrop = egui::Area::new(egui::Id::unique("zap-ai-modal-backdrop"))
        .fixed_pos(screen.min)
        .order(egui::Order::Middle)
        .show(ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
            ui.painter()
                .rect_filled(rect, 0.0, egui::Color32::from_black_alpha(120));
            if resp.clicked() {
                app.actions.push(Action::CloseZapAiModal);
            }
        });
    let _ = backdrop;

    let modal_w = (screen.width() * 0.72).clamp(420.0, 780.0);
    let modal_h = (screen.height() * 0.80).clamp(380.0, 680.0);
    let pos = egui::pos2(
        screen.center().x - modal_w / 2.0,
        screen.center().y - modal_h / 2.0,
    );

    egui::Area::new(egui::Id::unique("zap-ai-modal-window"))
        .fixed_pos(pos)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            Frame::new()
                .fill(palette.panel)
                .stroke(Stroke::new(1.0, palette.outline))
                .corner_radius(CornerRadius::same(16))
                .shadow(palette.float_shadow())
                .show(ui, |ui| {
                    ui.set_width(modal_w);
                    ui.set_height(modal_h);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        // Modal header
                        Frame::new()
                            .inner_margin(Margin::symmetric(16, 12))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    let (icon_rect, _) = ui.allocate_exact_size(
                                        Vec2::splat(20.0),
                                        egui::Sense::hover(),
                                    );
                                    theme::paint_icon(
                                        ui,
                                        Icon::Sparkles,
                                        icon_rect,
                                        20.0,
                                        palette.accent,
                                    );
                                    ui.add_space(8.0);
                                    theme::text(ui, "Zap AI", theme::semibold(15.0), palette.text);
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if theme::icon_button(
                                            ui,
                                            Icon::X,
                                            16.0,
                                            palette.dim,
                                            palette.text,
                                            &gettext(locale, "Close"),
                                        )
                                        .clicked()
                                        {
                                            app.actions.push(Action::CloseZapAiModal);
                                        }
                                        if !app.zap_ai_messages.is_empty()
                                            && theme::soft_button(
                                                ui,
                                                &palette,
                                                Some(Icon::Eraser),
                                                &gettext(locale, "New chat"),
                                                false,
                                            )
                                            .clicked()
                                        {
                                            app.actions.push(Action::ClearZapAi);
                                        }
                                    });
                                });
                            });
                        ui.painter().hline(
                            ui.available_rect_before_wrap().x_range(),
                            ui.cursor().top(),
                            Stroke::new(1.0, palette.outline),
                        );
                        if app.zap_ai_chat_context.is_some() {
                            chat_context_bar(app, ui, &palette);
                            ui.painter().hline(
                                ui.available_rect_before_wrap().x_range(),
                                ui.cursor().top(),
                                Stroke::new(1.0, palette.outline),
                            );
                        }
                        let composer_height = if app.zap_ai_custom_open { 232.0 } else { 112.0 };
                        let body_height = (ui.available_height() - composer_height).max(80.0);
                        ui.allocate_ui_with_layout(
                            vec2(ui.available_width(), body_height),
                            Layout::top_down(Align::Min),
                            |ui| messages_area(app, ui, &palette),
                        );
                        ui.painter().hline(
                            ui.available_rect_before_wrap().x_range(),
                            ui.cursor().top(),
                            Stroke::new(1.0, palette.outline),
                        );
                        composer(app, ui, &palette, locale);
                    });
                });
        });
}

fn header(app: &mut App, ui: &mut egui::Ui, palette: &Palette) {
    let locale = app.locale;
    let rect = egui::Rect::from_min_size(
        ui.cursor().min,
        vec2(ui.available_width(), theme::TOP_BAR_HEIGHT),
    );
    let room = super::caption_room(ui.ctx(), rect, 120.0);
    let body_rect =
        egui::Rect::from_min_max(egui::pos2(rect.left(), rect.top() + room.top), rect.max);
    ui.allocate_ui_with_layout(
        body_rect.size(),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.add_space(18.0 + room.left);
            let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(22.0), egui::Sense::hover());
            theme::paint_icon(ui, Icon::Sparkles, icon_rect, 22.0, palette.accent);
            ui.add_space(10.0);
            Frame::new()
                .inner_margin(Margin::symmetric(0, 11))
                .show(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        theme::text(ui, "Zap AI", theme::semibold(15.0), palette.text);
                        let subtitle = if app.settings.zap_ai.model.trim().is_empty() {
                            app.settings.zap_ai.provider.label().to_owned()
                        } else {
                            format!(
                                "{} · {}",
                                app.settings.zap_ai.provider.label(),
                                app.settings.zap_ai.model.trim()
                            )
                        };
                        theme::text(ui, subtitle, theme::regular(11.5), palette.dim);
                    });
                });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(12.0 + room.right);
                if !app.zap_ai_messages.is_empty()
                    && theme::soft_button(
                        ui,
                        palette,
                        Some(Icon::Eraser),
                        &gettext(locale, "New chat"),
                        false,
                    )
                    .clicked()
                {
                    app.actions.push(Action::ClearZapAi);
                }
            });
        },
    );
}

fn messages_area(app: &mut App, ui: &mut egui::Ui, palette: &Palette) {
    let locale = app.locale;
    egui::ScrollArea::vertical()
        .id_salt("zap-ai-messages")
        .stick_to_bottom(true)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            Frame::new().inner_margin(Margin::same(18)).show(ui, |ui| {
                if app.zap_ai_messages.is_empty() && !app.zap_ai_busy {
                    empty_state(app, ui, palette, locale);
                    return;
                }
                ui.spacing_mut().item_spacing.y = 12.0;
                let max_bubble = (ui.available_width() * 0.76).clamp(240.0, 680.0);
                for message in &app.zap_ai_messages {
                    let is_user = message.role == ZapAiRole::User;
                    let fill = if is_user {
                        palette.bubble_out
                    } else {
                        palette.bubble_in
                    };
                    let layout = if is_user {
                        Layout::right_to_left(Align::Min)
                    } else {
                        Layout::left_to_right(Align::Min)
                    };
                    ui.with_layout(layout, |ui| {
                        Frame::new()
                            .fill(fill)
                            .corner_radius(CornerRadius::same(12))
                            .inner_margin(Margin::symmetric(14, 10))
                            .show(ui, |ui| {
                                ui.set_max_width(max_bubble);
                                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&message.text)
                                                .font(theme::regular(14.0))
                                                .color(palette.text),
                                        )
                                        .wrap()
                                        .selectable(true),
                                    );
                                    if let Some(provider) = &message.provider_used {
                                        ui.add_space(4.0);
                                        ui.horizontal(|ui| {
                                            theme::text(
                                                ui,
                                                provider,
                                                theme::regular(11.0),
                                                palette.dim,
                                            );
                                            if theme::icon_button(
                                                ui,
                                                Icon::Copy,
                                                13.0,
                                                palette.dim,
                                                palette.text,
                                                &gettext(locale, "Copy"),
                                            )
                                            .clicked()
                                            {
                                                ui.ctx().copy_text(message.text.clone());
                                            }
                                            if let Some(ctx) = &app.zap_ai_chat_context
                                                && theme::pill_button(
                                                    ui,
                                                    palette,
                                                    "Use in reply",
                                                    false,
                                                )
                                                .clicked()
                                            {
                                                app.actions.push(Action::UseZapAiReply {
                                                    chat: ctx.chat_id.clone(),
                                                    text: message.text.clone(),
                                                });
                                            }
                                        });
                                    }
                                });
                            });
                    });
                }
                if app.zap_ai_busy {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        theme::text(
                            ui,
                            &*gettext(locale, "Zap AI is thinking…"),
                            theme::regular(13.0),
                            palette.dim,
                        );
                    });
                }
            });
        });
}

fn empty_state(app: &mut App, ui: &mut egui::Ui, palette: &Palette, locale: crate::i18n::Locale) {
    ui.add_space(24.0);
    ui.vertical_centered(|ui| {
        theme::text(
            ui,
            gettext(locale, "Ask Zap AI anything").as_ref(),
            theme::semibold(20.0),
            palette.text,
        );
        ui.add_space(6.0);
        theme::paragraph(
            ui,
            gettext(
                locale,
                "Powered by OpenCode and Antigravity CLI by default, or connect Ollama / any OpenAI-compatible API in Settings.",
            )
            .as_ref(),
            theme::regular(13.0),
            palette.secondary,
        );
        ui.add_space(14.0);
        let cli_summary = if app.zap_ai_cli.clis.is_empty() {
            "No AI CLIs detected on PATH".to_owned()
        } else {
            let names = app
                .zap_ai_cli
                .clis
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>()
                .join("  ·  ");
            format!("Detected CLIs: {names}")
        };
        theme::text(ui, cli_summary, theme::regular(12.0), palette.dim);
        if !app.zap_ai_cli.available_models.is_empty() {
            ui.add_space(4.0);
            theme::text(
                ui,
                format!(
                    "{} model(s) detected (configure in Settings > Zap AI)",
                    app.zap_ai_cli.available_models.len()
                ),
                theme::regular(12.0),
                palette.dim,
            );
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if theme::soft_button(
                ui,
                palette,
                Some(Icon::Refresh),
                if app.zap_ai_cli.bootstrapping {
                    "Scanning…"
                } else {
                    "Scan CLIs & Models"
                },
                false,
            )
            .clicked()
                && !app.zap_ai_cli.bootstrapping
            {
                app.actions.push(Action::ScanZapAi);
            }
            if app.zap_ai_cli.opencode.is_none()
                && theme::soft_button(
                    ui,
                    palette,
                    Some(Icon::Download),
                    "Install OpenCode",
                    false,
                )
                .clicked()
                && !app.zap_ai_cli.bootstrapping
            {
                app.actions.push(Action::BootstrapZapAiClis);
            }
        });
        if let Some(note) = &app.zap_ai_cli.last_note {
            ui.add_space(6.0);
            theme::paragraph(ui, note, theme::regular(12.0), palette.dim);
        }
        ui.add_space(18.0);
        let starters: &[&str] = if app.zap_ai_chat_context.is_some() {
            &[
                "Analyze this chat's conversation & tone",
                "Suggest 3 replies I can send",
                "Analyze the photos & emojis in this chat",
                "Summarize key points & action items",
            ]
        } else {
            &[
                "Draft a polite reply declining a meeting",
                "Summarize these notes into bullet points",
                "Translate this message to Spanish",
            ]
        };
        ui.horizontal_wrapped(|ui| {
            for &starter in starters {
                if theme::pill_button(ui, palette, starter, false).clicked() {
                    app.actions.push(Action::SendZapAiPrompt(starter.to_owned()));
                }
            }
        });
    });
}

fn chat_context_bar(app: &mut App, ui: &mut egui::Ui, palette: &Palette) {
    let Some(ctx) = &app.zap_ai_chat_context else {
        return;
    };
    let info = format!(
        "Chat: {}  ·  {} msgs  ·  {} photos",
        ctx.chat_title,
        ctx.message_count,
        ctx.image_paths.len()
    );
    Frame::new()
        .fill(palette.surface)
        .inner_margin(Margin::symmetric(16, 6))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                theme::text(ui, info, theme::medium(12.0), palette.accent);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::pill_button(ui, palette, "Detach", false).clicked() {
                        app.actions.push(Action::DetachZapAiChat);
                    }
                });
            });
        });
}

fn composer(app: &mut App, ui: &mut egui::Ui, palette: &Palette, locale: crate::i18n::Locale) {
    Frame::new()
        .inner_margin(Margin::symmetric(16, 10))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            // Model / CLI / Custom Model selector bar (Codex / Claude Code / Antigravity style).
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let provider_label = match app.settings.zap_ai.provider {
                    crate::settings::ZapAiProvider::Auto => {
                        if app.settings.zap_ai.selected_cli.is_empty() {
                            "Auto (Detected CLIs)".to_owned()
                        } else {
                            app.zap_ai_cli
                                .clis
                                .iter()
                                .find(|c| c.id == app.settings.zap_ai.selected_cli)
                                .map(|c| c.name.clone())
                                .unwrap_or_else(|| app.settings.zap_ai.selected_cli.clone())
                        }
                    }
                    crate::settings::ZapAiProvider::CustomModel => app
                        .settings
                        .zap_ai
                        .selected_custom_model
                        .and_then(|i| app.settings.zap_ai.custom_models.get(i))
                        .map(|m| {
                            if m.name.trim().is_empty() {
                                m.model_id.clone()
                            } else {
                                m.name.clone()
                            }
                        })
                        .unwrap_or_else(|| "Custom Model".to_owned()),
                    other => other.label().to_owned(),
                };
                let mut picked_provider: Option<(
                    crate::settings::ZapAiProvider,
                    String,
                    Option<usize>,
                )> = None;
                egui::ComboBox::from_id_salt("zap-ai-bar-provider")
                    .selected_text(provider_label)
                    .show_ui(ui, |ui| {
                        let is_auto = app.settings.zap_ai.provider
                            == crate::settings::ZapAiProvider::Auto
                            && app.settings.zap_ai.selected_cli.is_empty();
                        if ui
                            .selectable_label(is_auto, "Auto (Detected CLIs)")
                            .clicked()
                        {
                            picked_provider =
                                Some((crate::settings::ZapAiProvider::Auto, String::new(), None));
                        }
                        for cli in &app.zap_ai_cli.clis {
                            let active = app.settings.zap_ai.provider
                                == crate::settings::ZapAiProvider::Auto
                                && app.settings.zap_ai.selected_cli == cli.id;
                            if ui.selectable_label(active, &cli.name).clicked() {
                                picked_provider = Some((
                                    crate::settings::ZapAiProvider::Auto,
                                    cli.id.clone(),
                                    None,
                                ));
                            }
                        }
                        ui.separator();
                        for p in [
                            crate::settings::ZapAiProvider::Ollama,
                            crate::settings::ZapAiProvider::OpenAiCompatible,
                        ] {
                            if ui
                                .selectable_label(app.settings.zap_ai.provider == p, p.label())
                                .clicked()
                            {
                                picked_provider = Some((p, String::new(), None));
                            }
                        }
                        if !app.settings.zap_ai.custom_models.is_empty() {
                            ui.separator();
                            for (idx, m) in app.settings.zap_ai.custom_models.iter().enumerate() {
                                let label = if m.name.trim().is_empty() {
                                    format!("Custom: {}", m.model_id)
                                } else {
                                    format!("Custom: {} ({})", m.name, m.model_id)
                                };
                                let active = app.settings.zap_ai.provider
                                    == crate::settings::ZapAiProvider::CustomModel
                                    && app.settings.zap_ai.selected_custom_model == Some(idx);
                                if ui.selectable_label(active, label).clicked() {
                                    picked_provider = Some((
                                        crate::settings::ZapAiProvider::CustomModel,
                                        String::new(),
                                        Some(idx),
                                    ));
                                }
                            }
                        }
                    });
                if let Some((provider, cli_id, custom_idx)) = picked_provider {
                    app.settings.zap_ai.provider = provider;
                    app.settings.zap_ai.selected_cli = cli_id;
                    app.settings.zap_ai.selected_custom_model = custom_idx;
                    if let Some(idx) = custom_idx
                        && let Some(m) = app.settings.zap_ai.custom_models.get(idx)
                    {
                        app.settings.zap_ai.model = m.model_id.clone();
                    }
                    app.mark_settings_dirty();
                }

                let model_label = if app.settings.zap_ai.model.trim().is_empty() {
                    "Model: Default".to_owned()
                } else {
                    format!("Model: {}", app.settings.zap_ai.model.trim())
                };
                let mut picked_model: Option<Option<String>> = None;
                egui::ComboBox::from_id_salt("zap-ai-bar-model")
                    .selected_text(model_label)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(
                                app.settings.zap_ai.model.trim().is_empty(),
                                "Default (auto)",
                            )
                            .clicked()
                        {
                            picked_model = Some(None);
                        }
                        for m in &app.zap_ai_cli.available_models {
                            let label = format!("{} ({})", m.id, m.source);
                            if ui
                                .selectable_label(app.settings.zap_ai.model == m.id, label)
                                .clicked()
                            {
                                picked_model = Some(Some(m.id.clone()));
                            }
                        }
                    });
                if let Some(choice) = picked_model {
                    match choice {
                        None => app.settings.zap_ai.model.clear(),
                        Some(id) => app.settings.zap_ai.model = id,
                    }
                    app.mark_settings_dirty();
                }

                if theme::pill_button(
                    ui,
                    palette,
                    if app.zap_ai_custom_open {
                        "Close custom"
                    } else {
                        "+ Custom model"
                    },
                    app.zap_ai_custom_open,
                )
                .clicked()
                {
                    app.zap_ai_custom_open = !app.zap_ai_custom_open;
                }
                if theme::icon_button(
                    ui,
                    Icon::Refresh,
                    15.0,
                    palette.dim,
                    palette.text,
                    "Scan AI CLIs & models",
                )
                .clicked()
                    && !app.zap_ai_cli.bootstrapping
                {
                    app.actions.push(Action::ScanZapAi);
                }
            });

            if app.zap_ai_custom_open {
                Frame::new()
                    .fill(palette.surface)
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 6.0;
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut app.zap_ai_draft_name)
                                    .hint_text("Name (optional)")
                                    .desired_width(140.0),
                            );
                            ui.add(
                                egui::TextEdit::singleline(&mut app.zap_ai_draft_url)
                                    .hint_text("Base URL (https://api.openai.com/v1)")
                                    .desired_width(240.0),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut app.zap_ai_draft_key)
                                    .password(true)
                                    .hint_text("API Key (sk-…)")
                                    .desired_width(180.0),
                            );
                            ui.add(
                                egui::TextEdit::singleline(&mut app.zap_ai_draft_model_id)
                                    .hint_text("Model ID (e.g. gpt-4o-mini)")
                                    .desired_width(160.0),
                            );
                            let can_save = !app.zap_ai_draft_url.trim().is_empty()
                                && !app.zap_ai_draft_model_id.trim().is_empty();
                            if ui
                                .add_enabled(can_save, egui::Button::new("Save & Use"))
                                .clicked()
                            {
                                let model_id = std::mem::take(&mut app.zap_ai_draft_model_id)
                                    .trim()
                                    .to_owned();
                                let entry = crate::settings::CustomAiModel {
                                    name: std::mem::take(&mut app.zap_ai_draft_name)
                                        .trim()
                                        .to_owned(),
                                    url: std::mem::take(&mut app.zap_ai_draft_url)
                                        .trim()
                                        .to_owned(),
                                    api_key: std::mem::take(&mut app.zap_ai_draft_key)
                                        .trim()
                                        .to_owned(),
                                    model_id: model_id.clone(),
                                };
                                app.settings.zap_ai.custom_models.push(entry);
                                let idx = app.settings.zap_ai.custom_models.len() - 1;
                                app.settings.zap_ai.selected_custom_model = Some(idx);
                                app.settings.zap_ai.provider =
                                    crate::settings::ZapAiProvider::CustomModel;
                                app.settings.zap_ai.model = model_id;
                                app.zap_ai_custom_open = false;
                                app.mark_settings_dirty();
                                app.actions.push(Action::ScanZapAi);
                            }
                        });
                    });
            }

            let hint = match &app.zap_ai_chat_context {
                Some(ctx) => format!("Ask Zap AI about {}…", ctx.chat_title),
                None => gettext(locale, "Ask Zap AI…").into_owned(),
            };
            let mut send = false;
            ui.horizontal(|ui| {
                let field_width = (ui.available_width() - 48.0).max(120.0);
                Frame::new()
                    .fill(palette.surface)
                    .corner_radius(CornerRadius::same(18))
                    .inner_margin(Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        let output = egui::TextEdit::multiline(&mut app.zap_ai_input)
                            .id(egui::Id::unique("zap-ai-composer"))
                            .hint_text(
                                egui::RichText::new(hint)
                                    .color(palette.dim)
                                    .font(theme::regular(14.0)),
                            )
                            .font(theme::regular(14.0))
                            .text_color(palette.text)
                            .frame(Frame::NONE)
                            .desired_rows(1)
                            .desired_width(field_width - 28.0)
                            .show(ui);
                        if output.response.has_focus()
                            && ui.input(|i| i.key_pressed(Key::Enter) && !i.modifiers.shift)
                        {
                            send = true;
                        }
                    });
                let can_send = !app.zap_ai_input.trim().is_empty() && !app.zap_ai_busy;
                if theme::circle_button(
                    ui,
                    Icon::Send,
                    38.0,
                    if can_send {
                        palette.accent
                    } else {
                        palette.surface
                    },
                    if can_send {
                        palette.accent_hover
                    } else {
                        palette.surface_hover
                    },
                    if can_send {
                        palette.on_accent
                    } else {
                        palette.dim
                    },
                    &gettext(locale, "Send"),
                )
                .clicked()
                    && can_send
                {
                    send = true;
                }
            });
            if send && !app.zap_ai_input.trim().is_empty() && !app.zap_ai_busy {
                let prompt = std::mem::take(&mut app.zap_ai_input);
                app.actions.push(Action::SendZapAiPrompt(prompt));
            }
        });
}
