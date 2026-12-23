use egui::{Align, CornerRadius, Frame, Margin, RichText, Stroke};

use crate::app::App;
use crate::model::Action;
use crate::theme::{self, Icon};
use crate::updates::DownloadState;

pub fn show(app: &mut App, ctx: &egui::Context) {
    if !app.show_update {
        return;
    }
    let Some(release) = app.update.clone() else {
        app.actions.push(Action::CloseUpdate);
        return;
    };
    let palette = app.palette;
    let locale = app.locale;
    let mut close = false;
    let frame = Frame::new()
        .fill(palette.overlay)
        .stroke(Stroke::new(1.0, palette.outline))
        .corner_radius(CornerRadius::same(theme::RADIUS + 4))
        .inner_margin(Margin::same(22))
        .shadow(palette.modal_shadow());
    egui::Window::new(crate::i18n::gettext(locale, "Update ZapFast"))
        .id(egui::Id::unique("zapfast-update"))
        .title_bar(false)
        .resizable(false)
        .auto_sized()
        .frame(frame)
        .default_width(420.0)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ctx, |ui| {
            ui.set_width(420.0_f32.min((ctx.content_rect().width() - 64.0).max(240.0)));
            super::mirror::horizontal(ui, locale.rtl(), |ui| {
                theme::text(
                    ui,
                    crate::i18n::gettext(locale, "Update ZapFast"),
                    theme::bold(20.0),
                    palette.text,
                );
                ui.with_layout(super::mirror::from_end(ui, Align::Center), |ui| {
                    close |= theme::icon_button(
                        ui,
                        Icon::X,
                        18.0,
                        palette.secondary,
                        palette.text,
                        &crate::i18n::gettext(locale, "Close update"),
                    )
                    .clicked();
                });
            });
            ui.add_space(4.0);
            theme::text(
                ui,
                format!("{} → {}", env!("CARGO_PKG_VERSION"), release.version),
                theme::regular(14.0),
                palette.secondary,
            );
            ui.add_space(20.0);
            let mut action = None;
            let mut release_link = crate::i18n::gettext(locale, "Release notes");
            match &app.update_download {
                DownloadState::Downloading { received, total } => {
                    let checking = *total > 0 && received == total;
                    theme::text(
                        ui,
                        if checking {
                            crate::i18n::gettext(locale, "Checking download…")
                        } else {
                            crate::i18n::gettext(locale, "Downloading update…")
                        },
                        theme::medium(14.0),
                        palette.text,
                    );
                    ui.add_space(8.0);
                    if *total > 0 {
                        ui.add(
                            egui::ProgressBar::new(*received as f32 / *total as f32)
                                .fill(palette.accent)
                                .desired_height(6.0),
                        );
                        ui.add_space(6.0);
                        let progress_text = crate::i18n::gettext(locale, "{received} of {total} MB")
                            .replace(
                                "{received}",
                                &format!("{:.1}", *received as f64 / 1_000_000.0),
                            )
                            .replace("{total}", &format!("{:.1}", *total as f64 / 1_000_000.0));
                        theme::text(
                            ui,
                            progress_text,
                            theme::regular(12.0),
                            palette.secondary,
                        );
                    } else {
                        theme::spinner(ui, 16.0, palette.accent);
                    }
                }
                DownloadState::Ready(_) => {
                    theme::text(
                        ui,
                        crate::i18n::gettext(locale, "Ready to install"),
                        theme::semibold(14.0),
                        palette.text,
                    );
                    ui.add_space(6.0);
                    ui.add(
                        crate::bidi::label_widget(ui, RichText::new(crate::i18n::gettext(
                                locale,
                                "Finish any unsent messages or recordings before restarting. ZapFast will briefly disconnect, then reconnect automatically.",
                            ))
                            .font(theme::regular(14.0))
                            .color(palette.secondary), egui::TextWrapMode::Wrap),
                    );
                    action = Some((
                        crate::i18n::gettext(locale, "Restart to update"),
                        Action::InstallUpdate,
                    ));
                }
                DownloadState::Installing => {
                    ui.horizontal(|ui| {
                        theme::spinner(ui, 16.0, palette.accent);
                        theme::text(
                            ui,
                            crate::i18n::gettext(locale, "Preparing to restart…"),
                            theme::regular(14.0),
                            palette.text,
                        );
                    });
                }
                // Idle, failed, or a state this build does not know.
                _ => {
                    if let DownloadState::Failed(error) = &app.update_download {
                        message(ui, locale, error, palette.danger);
                        ui.add_space(8.0);
                    }
                    match &app.update_support {
                        None => {
                            theme::spinner(ui, 16.0, palette.accent);
                        }
                        Some(Err(reason)) => {
                            message(ui, locale, reason, palette.secondary);
                            release_link = crate::i18n::gettext(locale, "Download from GitHub");
                        }
                        Some(Ok(_)) => {
                            action = Some((
                                if matches!(app.update_download, DownloadState::Failed(_)) {
                                    crate::i18n::gettext(locale, "Retry download")
                                } else {
                                    crate::i18n::gettext(locale, "Download update")
                                },
                                Action::DownloadUpdate,
                            ));
                        }
                    }
                }
            }
            ui.add_space(16.0);
            super::mirror::horizontal(ui, locale.rtl(), |ui| {
                ui.with_layout(super::mirror::from_end(ui, Align::Center), |ui| {
                    if let Some((label, action)) = action
                        && theme::soft_button(ui, &palette, None, &label, true).clicked()
                    {
                        app.actions.push(action);
                    }
                    ui.add_space(8.0);
                    ui.add(egui::Hyperlink::from_label_and_url(
                        RichText::new(release_link)
                            .font(theme::medium(13.0))
                            .color(palette.secondary),
                        &release.url,
                    ));
                });
            });
        });
    if close {
        app.actions.push(Action::CloseUpdate);
    }
}

fn message(ui: &mut egui::Ui, locale: crate::i18n::Locale, text: &str, color: egui::Color32) {
    let text = readable(locale, text);
    let line = super::widgets::line(
        ui,
        &text,
        theme::regular(14.0),
        color,
        ui.available_width(),
        MESSAGE_LINES,
    );
    let (rect, _) = ui.allocate_exact_size(line.size(), egui::Sense::hover());
    line.paint(ui, rect.min, color);
}

/// The most lines an update error takes in the dialog.
const MESSAGE_LINES: usize = 4;

/// An update error as the dialog shows it. A server that answers with an
/// error page hands back its whole HTML, which filled the window with code
/// and covered the composer; that becomes a plain sentence.
fn readable(locale: crate::i18n::Locale, text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    if lower.contains("<html") || lower.contains("<!doctype") || lower.contains("<script") {
        return crate::i18n::gettext(
            locale,
            "The update server answered with an error page. Try again later.",
        )
        .into_owned();
    }
    text.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_page_becomes_a_sentence() {
        let locale = crate::i18n::Locale::English;
        let page = "error 502: <!DOCTYPE html><html><body><script>x()</script></body></html>";
        assert_eq!(
            readable(locale, page),
            "The update server answered with an error page. Try again later."
        );
        assert_eq!(readable(locale, " timed out \n"), "timed out");
    }
}
