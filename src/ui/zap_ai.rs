//! Integrated Zap AI assistant view, modeled after Meta AI.

use egui::{Align, CornerRadius, Frame, Key, Layout, Margin, Stroke, Vec2, vec2};

use crate::app::App;
use crate::i18n::gettext;
use crate::model::{Action, Page};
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

        let composer_height = 74.0;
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
            ui.add_space(16.0 + room.left);
            theme::paint_icon(
                ui,
                Icon::Sparkles,
                egui::Rect::from_min_size(ui.cursor().min, Vec2::splat(22.0)),
                22.0,
                palette.accent,
            );
            ui.add_space(28.0);
            ui.vertical(|ui| {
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
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(12.0 + room.right);
                if theme::icon_button(
                    ui,
                    Icon::Settings,
                    18.0,
                    palette.dim,
                    palette.text,
                    &gettext(locale, "Zap AI settings"),
                )
                .clicked()
                {
                    app.actions.push(Action::Open(Page::Settings));
                }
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
        ui.horizontal_wrapped(|ui| {
            for starter in [
                "Draft a polite reply declining a meeting",
                "Summarize these notes into bullet points",
                "Translate this message to Spanish",
            ] {
                if theme::pill_button(ui, palette, starter, false).clicked() {
                    app.actions.push(Action::SendZapAiPrompt(starter.to_owned()));
                }
            }
        });
    });
}

fn composer(app: &mut App, ui: &mut egui::Ui, palette: &Palette, locale: crate::i18n::Locale) {
    Frame::new()
        .inner_margin(Margin::symmetric(16, 12))
        .show(ui, |ui| {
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
                                egui::RichText::new(gettext(locale, "Ask Zap AI…"))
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
