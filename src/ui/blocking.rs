//! Blocking controls shared by the contact panel, menus and privacy dialog.

use crate::app::App;
use crate::i18n::gettext;
use crate::model::{Action, Dialog};
use crate::theme::{self, Icon};

use super::focus::{Stop, TabStop};
use super::widgets;

pub(super) fn label(app: &App, chat: &str) -> std::borrow::Cow<'static, str> {
    if app.blocklist.contains(chat) {
        gettext(app.locale, "Unblock contact")
    } else {
        gettext(app.locale, "Block contact")
    }
}

fn confirm(chat: &str, blocked: bool, from_list: bool) -> Action {
    Action::ShowDialog(Dialog::ConfirmBlock {
        chat: chat.into(),
        blocked,
        from_list,
    })
}

pub(super) fn menu(app: &mut App, ui: &mut fastframe_ui::MenuUi<'_>, chat: &str) {
    if !crate::blocking::eligible(chat, app.me.as_deref(), app.me_lid.as_deref()) {
        return;
    }
    if super::menu::item_enabled(
        ui,
        Some(Icon::Ban),
        &label(app, chat),
        app.is_connected() && app.blocklist.editable(),
    ) {
        app.actions
            .push(confirm(chat, !app.blocklist.contains(chat), false));
    }
}

pub(super) fn button(app: &mut App, ui: &mut egui::Ui, chat: &str, stop: Stop) {
    if !crate::blocking::eligible(chat, app.me.as_deref(), app.me_lid.as_deref()) {
        return;
    }
    let text = label(app, chat);
    let enabled = app.is_connected() && app.blocklist.editable();
    if ui
        .add_enabled_ui(enabled, |ui| {
            theme::soft_button(ui, &app.palette, Some(Icon::Ban), &text, false)
        })
        .inner
        .tab_stop(stop)
        .clicked()
    {
        app.actions
            .push(confirm(chat, !app.blocklist.contains(chat), false));
    }
}

fn hidden(app: &App, chat: &str) -> bool {
    app.chat(chat).is_some_and(|chat| chat.locked) && !app.locked_folder_open()
}

fn name(app: &App, chat: &str) -> String {
    if hidden(app, chat) {
        gettext(app.locale, "Locked chat").into_owned()
    } else {
        app.chat_title_of(chat)
    }
}

pub(super) fn confirmation(app: &mut App, ui: &mut egui::Ui, chat: &str, blocked: bool) {
    let title = if blocked {
        gettext(app.locale, "Block contact?")
    } else {
        gettext(app.locale, "Unblock contact?")
    };
    let body = if blocked {
        gettext(app.locale, "Block {name}? You will no longer receive their direct messages or calls. This keeps your chat history.")
    } else {
        gettext(app.locale, "Unblock {name}? You will be able to exchange messages and calls again.")
    }.replace("{name}", &name(app, chat));
    let button = if blocked {
        gettext(app.locale, "Block")
    } else {
        gettext(app.locale, "Unblock")
    };
    super::dialogs::confirm_destructive(
        app,
        ui,
        &title,
        &[&body],
        &button,
        [Action::SetBlocked {
            chat: chat.into(),
            blocked,
        }],
    );
}

pub(super) fn list(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let top = ui.cursor().min.y;
    super::dialogs::title(ui, app, &gettext(app.locale, "Blocked contacts"));
    // Keep the spinner's room even while idle so rows never shift.
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), 16.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            if app.blocklist.loading || app.blocklist.pending {
                theme::spinner(ui, 16.0, palette.accent);
            }
        },
    );
    if !app.is_connected() {
        theme::paragraph(
            ui,
            gettext(
                app.locale,
                "Connect to WhatsApp to block or unblock contacts.",
            ),
            theme::regular(13.5),
            palette.secondary,
        );
    }
    if app.blocklist.failed {
        theme::paragraph(
            ui,
            gettext(app.locale, "Could not load blocked contacts."),
            theme::regular(13.5),
            palette.secondary,
        );
        if ui
            .add_enabled_ui(app.is_connected(), |ui| {
                theme::pill_button(ui, &palette, &gettext(app.locale, "Try again"), false)
            })
            .inner
            .clicked()
        {
            app.actions.push(Action::FetchBlocklist);
        }
    }
    let mut ids: Vec<_> = app.blocklist.ids.iter().flatten().cloned().collect();
    ids.sort_by_cached_key(|id| crate::util::search_key(&name(app, id)));
    if app.blocklist.ids.is_some() && ids.is_empty() && !app.blocklist.failed {
        theme::paragraph(
            ui,
            gettext(app.locale, "No blocked contacts"),
            theme::regular(13.5),
            palette.secondary,
        );
    }
    let header_height = ui.cursor().min.y - top;
    let footer_reserve = 10.0 + 32.0 + 12.0 + 44.0;
    let max_height = (ui.ctx().content_rect().height() - header_height - footer_reserve).max(0.0);
    let unblock = gettext(app.locale, "Unblock");
    let button_width = ui
        .painter()
        .layout_no_wrap(unblock.to_string(), theme::semibold(13.0), palette.text)
        .size()
        .x
        + 36.0
        + ui.spacing().item_spacing.x;
    ui.scope(|ui| {
        ui.spacing_mut().scroll.floating = false;
        ui.spacing_mut().scroll.bar_width = 6.0;
        ui.spacing_mut().scroll.bar_inner_margin = 6.0;
        ui.spacing_mut().scroll.bar_outer_margin = 2.0;
        egui::ScrollArea::vertical()
            .max_height(max_height)
            .min_scrolled_height(0.0)
            .show_rows(ui, 36.0, ids.len(), |ui, range| {
                let row_width = ui.available_width();
                for id in &ids[range] {
                    ui.push_id(id, |ui| {
                        ui.allocate_ui_with_layout(
                            egui::vec2(row_width, 36.0),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                let private = hidden(app, id);
                                let name = name(app, id);
                                let picture = (!private).then(|| app.avatar(id)).flatten();
                                widgets::avatar(
                                    ui,
                                    &palette,
                                    &name,
                                    if private { "locked" } else { id },
                                    32.0,
                                    picture.as_deref(),
                                );
                                let name_width = (ui.available_width() - button_width).max(0.0);
                                let (name_rect, name_response) = ui.allocate_exact_size(
                                    egui::vec2(name_width, 36.0),
                                    egui::Sense::hover(),
                                );
                                let line = widgets::line(
                                    ui,
                                    &name,
                                    theme::regular(14.0),
                                    palette.text,
                                    name_width,
                                    1,
                                );
                                if ui.is_rect_visible(name_rect) {
                                    line.paint(
                                        ui,
                                        egui::pos2(
                                            name_rect.left(),
                                            name_rect.center().y - line.size().y / 2.0,
                                        ),
                                        palette.text,
                                    );
                                }
                                if line.elided {
                                    name_response.on_hover_text(&name);
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .add_enabled_ui(
                                                app.is_connected() && app.blocklist.editable(),
                                                |ui| {
                                                    theme::pill_button(
                                                        ui, &palette, &unblock, false,
                                                    )
                                                },
                                            )
                                            .inner
                                            .clicked()
                                        {
                                            app.actions.push(confirm(id, false, true));
                                        }
                                    },
                                );
                            },
                        );
                    });
                }
            });
    });
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if theme::pill_button(ui, &palette, &gettext(app.locale, "Close"), false).clicked() {
                app.actions.push(Action::CloseDialog);
            }
        });
    });
}
