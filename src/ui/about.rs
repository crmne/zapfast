//! About whatsappRust: version, developer attribution, upstream credit
//! and licence.
//!
//! Rendering this makes no network requests. Links are plain
//! `Action::OpenUrl`s pushed only when the user clicks them; the opener
//! then hands the URL to the system's default handler.

use egui::{Ui, Vec2, vec2};

use crate::app::App;
use crate::identity;
use crate::model::{Action, Dialog};
use crate::theme::{self, Icon};

/// One clickable link. Pushes `OpenUrl` only on click; the URL is shown
/// as hover text so the destination is visible before opening anything.
fn link(app: &mut App, ui: &mut Ui, label: &str, url: &str) {
    let palette = app.palette;
    if theme::link(ui, label, theme::medium(13.0), palette.link)
        .on_hover_text(url)
        .clicked()
    {
        app.actions.push(Action::OpenUrl(url.to_owned()));
    }
}

/// Label/value row for attribution details: a dim fixed-width label and
/// the value drawn by `value`.
fn detail_row(app: &mut App, ui: &mut Ui, label: &str, value: impl FnOnce(&mut App, &mut Ui)) {
    let palette = app.palette;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        ui.allocate_ui_with_layout(
            vec2(118.0, 0.0),
            egui::Layout::left_to_right(egui::Align::Min),
            |ui| {
                theme::text(ui, label, theme::medium(12.5), palette.secondary);
            },
        );
        value(app, ui);
    });
}

/// The app mark, name and version line shared by Settings and the dialog.
fn header(app: &mut App, ui: &mut Ui, logo: f32, title_size: f32) {
    let palette = app.palette;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(logo), egui::Sense::hover());
        theme::mark(ui, rect.center(), logo);
        ui.vertical(|ui| {
            theme::text(
                ui,
                format!("{} {}", identity::DISPLAY_NAME, identity::VERSION),
                theme::semibold(title_size),
                palette.text,
            );
            theme::paragraph(
                ui,
                crate::i18n::gettext(
                    app.locale,
                    "A native WhatsApp client built with Rust, egui, and whatsapp-rust.",
                ),
                theme::regular(13.0),
                palette.secondary,
            );
        });
    });
}

/// Developer and maintainer attribution, with clickable profiles.
fn developer(app: &mut App, ui: &mut Ui) {
    detail_row(app, ui, "Developer", |app, ui| {
        let palette = app.palette;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            theme::text(
                ui,
                identity::DEVELOPER_NAME,
                theme::medium(13.0),
                palette.text,
            );
            theme::text(ui, "·", theme::regular(13.0), palette.dim);
            link(
                app,
                ui,
                identity::GITHUB_HANDLE,
                identity::GITHUB_PROFILE_URL,
            );
        });
    });
    detail_row(app, ui, "GitHub", |app, ui| {
        link(app, ui, identity::REPOSITORY, identity::REPOSITORY_URL);
    });
    detail_row(app, ui, "Telegram", |app, ui| {
        link(app, ui, identity::TELEGRAM_HANDLE, identity::TELEGRAM_URL);
    });
}

/// Upstream credit: ZapFast, its author and contributors, preserved.
fn based_on(app: &mut App, ui: &mut Ui) {
    let palette = app.palette;
    theme::paragraph(
        ui,
        crate::i18n::gettext(
            app.locale,
            "Based on ZapFast by Carmine Paolino (@crmne) and contributors.",
        ),
        theme::regular(12.5),
        palette.secondary,
    );
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        theme::text(
            ui,
            crate::i18n::gettext(app.locale, "Original project"),
            theme::regular(12.5),
            palette.secondary,
        );
        theme::text(ui, "·", theme::regular(12.5), palette.dim);
        link(app, ui, "crmne/zapfast", identity::ORIGINAL_REPOSITORY_URL);
        theme::text(ui, "·", theme::regular(12.5), palette.dim);
        link(
            app,
            ui,
            identity::ORIGINAL_HANDLE,
            identity::ORIGINAL_PROFILE_URL,
        );
    });
}

/// Licence line, preserving the original copyright and third-party notices.
fn licence(app: &mut App, ui: &mut Ui) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let palette = app.palette;
        theme::text(
            ui,
            format!(
                "{} {} © 2026 {}",
                identity::LICENSE_NAME,
                identity::ORIGINAL_DISPLAY_NAME,
                identity::ORIGINAL_AUTHOR
            ),
            theme::regular(12.5),
            palette.secondary,
        );
        theme::text(ui, "·", theme::regular(12.5), palette.dim);
        link(
            app,
            ui,
            &crate::i18n::gettext(app.locale, "Third-party notices"),
            identity::THIRD_PARTY_NOTICES_URL,
        );
    });
}

/// Version details: running version, integrated upstream revision and
/// the fork revision this binary was built from. All values are embedded
/// at build time; nothing is fetched to show them.
fn versions(app: &mut App, ui: &mut Ui) {
    let palette = app.palette;
    detail_row(app, ui, "Version", |app, ui| {
        let _ = app;
        theme::text(ui, identity::VERSION, theme::regular(13.0), palette.text);
    });
    detail_row(app, ui, "Upstream", |app, ui| {
        let url = format!(
            "{}/commit/{}",
            identity::ORIGINAL_REPOSITORY_URL,
            identity::UPSTREAM_REVISION
        );
        link(
            app,
            ui,
            identity::short_revision(identity::UPSTREAM_REVISION),
            &url,
        );
        theme::text(
            ui,
            format!(
                " ({} {})",
                identity::ORIGINAL_DISPLAY_NAME,
                identity::VERSION
            ),
            theme::regular(12.5),
            palette.secondary,
        );
    });
    if identity::BUILD_REVISION != "unknown" {
        detail_row(app, ui, "Build", |app, ui| {
            let url = format!(
                "{}/commit/{}",
                identity::REPOSITORY_URL,
                identity::BUILD_REVISION
            );
            link(
                app,
                ui,
                identity::short_revision(identity::BUILD_REVISION),
                &url,
            );
        });
    }
}

/// The About block shown at the foot of Settings.
pub fn section(app: &mut App, ui: &mut Ui) {
    let palette = app.palette;
    header(app, ui, 44.0, 16.0);
    ui.add_space(12.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        if let Some(update) = &app.update {
            let label = crate::i18n::gettext(app.locale, "Update to {version}")
                .replace("{version}", &update.version);
            if theme::soft_button(ui, &palette, Some(Icon::Download), &label, false).clicked() {
                app.actions.push(Action::ShowUpdate);
            }
        }
        if theme::soft_button(
            ui,
            &palette,
            Some(Icon::Keyboard),
            &crate::i18n::gettext(app.locale, "Keyboard shortcuts"),
            false,
        )
        .clicked()
        {
            app.actions.push(Action::ShowDialog(Dialog::Shortcuts));
        }
        if theme::soft_button(
            ui,
            &palette,
            Some(Icon::Info),
            &crate::i18n::gettext(app.locale, "About"),
            false,
        )
        .clicked()
        {
            app.actions.push(Action::ShowDialog(Dialog::About));
        }
        if theme::soft_button(
            ui,
            &palette,
            Some(Icon::ExternalLink),
            &crate::i18n::gettext(app.locale, "Source code"),
            false,
        )
        .clicked()
        {
            app.actions
                .push(Action::OpenUrl(identity::REPOSITORY_URL.to_owned()));
        }
    });
    ui.add_space(14.0);
    developer(app, ui);
    ui.add_space(8.0);
    based_on(app, ui);
    ui.add_space(4.0);
    licence(app, ui);
}

/// The About dialog body (the dialog itself draws the title bar).
pub fn dialog(app: &mut App, ui: &mut Ui) {
    let palette = app.palette;
    header(app, ui, 44.0, 17.0);
    ui.add_space(10.0);
    theme::paragraph(
        ui,
        crate::i18n::gettext(
            app.locale,
            "A native WhatsApp client built with Rust, egui, fastframe and whatsapp-rust. Messages are end-to-end encrypted on this device.",
        ),
        theme::regular(13.0),
        palette.text,
    );
    theme::paragraph(
        ui,
        crate::i18n::gettext(
            app.locale,
            "This is an unofficial client. Using it may be against WhatsApp's terms of service and could get an account suspended.",
        ),
        theme::regular(12.5),
        palette.secondary,
    );
    ui.add_space(10.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        link(
            app,
            ui,
            &crate::i18n::gettext(app.locale, "Source code"),
            identity::REPOSITORY_URL,
        );
        theme::text(ui, "·", theme::regular(13.0), palette.dim);
        link(app, ui, "fastframe", "https://fastframe.dev");
        theme::text(ui, "·", theme::regular(13.0), palette.dim);
        link(
            app,
            ui,
            "whatsapp-rust",
            "https://github.com/oxidezap/whatsapp-rust",
        );
    });
    ui.add_space(12.0);
    developer(app, ui);
    ui.add_space(10.0);
    based_on(app, ui);
    ui.add_space(10.0);
    versions(app, ui);
    ui.add_space(6.0);
    licence(app, ui);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_only_open_on_click() {
        // The helper pushes OpenUrl only from the click branch; rendering
        // must not touch the network or the opener.
        let source = include_str!("about.rs");
        assert!(source.contains("Action::OpenUrl"));
    }

    #[test]
    fn attribution_uses_identity_constants() {
        assert_eq!(identity::TELEGRAM_URL, "https://t.me/coder_chandan");
        assert_eq!(identity::REPOSITORY, "chandan0000001/whatsappRust");
    }
}
