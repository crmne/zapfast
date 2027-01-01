//! The selected files on their way to a folder: how many are there, what the
//! rest are waiting for, and which could not be had.

use egui::Align;

use crate::app::App;
use crate::i18n::{gettext, ngettext};
use crate::model::{Action, SavingFile, SavingState};
use crate::theme;

use super::widgets;

pub(super) fn show(app: &mut App, ui: &mut egui::Ui) {
    let Some(saving) = app.saving_files.clone() else {
        app.actions.push(Action::CloseDialog);
        return;
    };
    let locale = app.locale;
    let palette = app.palette;
    let (saved, failed, count) = (saving.saved(), saving.failed(), saving.files.len());
    let finished = saving.finished();
    let heading = if finished {
        ngettext(
            locale,
            "{count} file could not be saved",
            "{count} files could not be saved",
            failed as u32,
        )
        .replace("{count}", &failed.to_string())
    } else {
        gettext(locale, "Saving files").into_owned()
    };
    super::dialogs::title(ui, app, &heading);
    theme::text(
        ui,
        crate::app::files_saved(locale, saved, count),
        theme::regular(13.5),
        palette.secondary,
    );
    if !finished {
        ui.add(
            egui::ProgressBar::new(saved as f32 / count.max(1) as f32)
                .fill(palette.accent)
                .desired_height(6.0),
        );
    }
    ui.add_space(4.0);
    // Room for the note and the buttons below.
    let height = (widgets::dialog_scroll_height(ui) - 100.0).clamp(80.0, 320.0);
    egui::ScrollArea::vertical()
        .id_salt("saving-files")
        .max_height(height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for file in saving
                .files
                .iter()
                .filter(|file| file.state != SavingState::Saved)
            {
                row(app, ui, &saving.chat, file);
            }
        });
    if saving
        .files
        .iter()
        .any(|file| file.state == SavingState::AskingPhone)
    {
        theme::paragraph(
            ui,
            gettext(
                locale,
                "WhatsApp's servers no longer have some of these files, so ZapFast is asking your phone for them. Open WhatsApp on your phone and keep it online.",
            ),
            theme::regular(13.0),
            palette.text,
        );
    }
    ui.add_space(8.0);
    // One under the other where they do not fit beside each other.
    let row = super::mirror::from_end(ui, Align::Min).with_main_wrap(true);
    ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 0.0), row, |ui| {
        let mut button = |label: &str, primary: bool, actions: Vec<Action>| {
            if theme::pill_button(ui, &palette, label, primary).clicked() {
                app.actions.extend(actions);
            }
        };
        if finished {
            button(
                &gettext(locale, "Try again"),
                true,
                vec![Action::RetrySavingFiles],
            );
            button(&gettext(locale, "Close"), false, vec![Action::CloseDialog]);
        } else {
            button(
                &gettext(locale, "Continue in background"),
                true,
                vec![Action::CloseDialog],
            );
            button(
                &gettext(locale, "Stop"),
                false,
                vec![Action::StopSavingFiles],
            );
        }
    });
}

/// A file that is not in the folder yet, with what it waits for or why it
/// will not come.
fn row(app: &App, ui: &mut egui::Ui, chat: &str, file: &SavingFile) {
    let palette = app.palette;
    let locale = app.locale;
    widgets::rich_text(ui, &file.name, theme::medium(14.0), palette.text)
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &file.name));
    let (words, color) = match &file.state {
        SavingState::Failed(reason) => (reason.clone(), palette.danger),
        state => (
            doing(app, locale, chat, &file.message, state),
            palette.secondary,
        ),
    };
    theme::paragraph(ui, words, theme::regular(12.5), color);
    ui.add_space(6.0);
}

fn doing(
    app: &App,
    locale: crate::i18n::Locale,
    chat: &str,
    message: &str,
    state: &SavingState,
) -> String {
    match state {
        SavingState::Reconnecting => gettext(locale, "Waiting for the connection…"),
        SavingState::Downloading => {
            let percent = app
                .download_progress
                .get(chat)
                .and_then(|progress| progress.get(message));
            return match percent {
                Some(percent) => format!("{} {percent}%", gettext(locale, "Downloading…")),
                None => gettext(locale, "Downloading…").into_owned(),
            };
        }
        SavingState::AskingPhone => gettext(locale, "Asking your phone…"),
        SavingState::Copying => gettext(locale, "Saving…"),
        SavingState::Waiting | SavingState::Saved | SavingState::Failed(_) => {
            gettext(locale, "Waiting…")
        }
    }
    .into_owned()
}
