//! Shortcuts, account, linking, contact, and chat dialogs.

use egui::{Align, CornerRadius, Frame, Layout, Margin, Rect, Sense, Stroke, pos2, vec2};

use crate::app::App;
use crate::bidi::{PainterExt as _, ResponseExt as _, TextEditExt as _};
use crate::model::{Action, Dialog};
use crate::theme::{self, Icon};

/// The dialogs' `Modal`, the layer they are drawn on.
pub(crate) fn modal_id() -> egui::Id {
    egui::Id::unique("dialog")
}

pub fn show(app: &mut App, ctx: &egui::Context) {
    let Some(dialog) = app.dialog.clone() else {
        return;
    };
    let palette = app.palette;
    let frame = Frame::new()
        .fill(palette.overlay)
        .stroke(Stroke::new(1.0, palette.outline))
        .corner_radius(CornerRadius::same(theme::RADIUS + 4))
        .inner_margin(Margin::same(if matches!(dialog, Dialog::Forward { .. }) {
            12
        } else {
            22
        }))
        .shadow(palette.modal_shadow());
    let response = egui::Modal::new(modal_id())
        .frame(frame)
        .backdrop_color(palette.shadow)
        .show(ctx, |ui| {
            ui.set_width(match dialog {
                Dialog::Shortcuts => shortcuts_width(ui.ctx().content_rect().width()),
                Dialog::About => 380.0,
                Dialog::ConfirmUnlink => 380.0,
                Dialog::ConfirmRemoveAccount(_) => 380.0,
                Dialog::ConfirmClearMediaCache(_) | Dialog::ConfirmClearCallLog(_) => 380.0,
                Dialog::ConfirmLeaveGroup(_) => 380.0,
                Dialog::PairWithPhone => 380.0,
                Dialog::NewContact => 380.0,
                Dialog::NewChat | Dialog::AddGroupMembers(_) if app.new_group.is_some() => {
                    420.0_f32.min((ui.ctx().content_rect().width() - 48.0).max(1.0))
                }
                Dialog::NewChat => 420.0,
                Dialog::SendContact(_) => {
                    420.0_f32.min((ui.ctx().content_rect().width() - 48.0).max(1.0))
                }
                Dialog::UnlockLockedChats | Dialog::ConfirmLockChat(_) => 380.0,
                Dialog::ConfirmDeleteChat(_) | Dialog::JoinGroup | Dialog::ConfirmStartOver => {
                    380.0
                }
                Dialog::ConfirmClearChat(_) | Dialog::ConfirmRemoveContact(_) => 380.0,
                Dialog::ExportChat { .. } => {
                    380.0_f32.min((ui.ctx().content_rect().width() - 48.0).max(180.0))
                }
                Dialog::ConfirmBlock { .. } => 380.0,
                Dialog::BlockedContacts => {
                    420.0_f32.min((ui.ctx().content_rect().width() - 48.0).max(180.0))
                }
                Dialog::ConfirmDeleteMessage { .. } | Dialog::ConfirmDeleteSelection { .. } => {
                    380.0
                }
                Dialog::ConfirmRemoveStickerPack { .. } => 380.0,
                Dialog::StickerPack => 420.0,
                Dialog::StickerMaker => 400.0,
                Dialog::Forward { .. } => {
                    let width = ui.ctx().content_rect().width();
                    (width * 0.6)
                        .clamp(420.0, 760.0)
                        .min((width - 48.0).max(1.0))
                }
                Dialog::CreatePoll(_) => 420.0,
                Dialog::SendLocation(_) => 420.0,
                Dialog::PollResults { .. }
                | Dialog::InteractiveList { .. }
                | Dialog::MessageInfo { .. } => {
                    420.0_f32.min((ui.ctx().content_rect().width() - 64.0).max(180.0))
                }
                Dialog::Labels => 460.0,
                Dialog::AddGroupMembers(_) => 420.0,
                Dialog::ConfirmResetInviteLink(_)
                | Dialog::ConfirmRemoveMember { .. }
                | Dialog::ConfirmCallWithoutProxy { .. }
                | Dialog::ConfirmJoinCallLink { .. } => 380.0,
            });
            ui.spacing_mut().item_spacing.y = 8.0;
            // Mirrored, the dialog's rows start at its right: egui lays a
            // horizontal row out from the side its parent aligns to.
            super::mirror::column(ui, |ui| match dialog {
                Dialog::CreatePoll(chat) => super::polls::create(app, ui, &chat),
                Dialog::SendLocation(chat) => super::locations::send(app, ui, &chat),
                Dialog::PollResults { chat, message } => {
                    super::polls::results(app, ui, &chat, &message)
                }
                Dialog::InteractiveList {
                    chat,
                    message,
                    button,
                } => interactive_list(app, ui, &chat, &message, button),
                Dialog::Labels => super::labels::manager(app, ui, &palette),
                Dialog::Shortcuts => shortcuts(app, ui),
                Dialog::About => about(app, ui),
                Dialog::ConfirmUnlink => confirm_unlink(app, ui),
                Dialog::ConfirmRemoveAccount(id) => confirm_remove(app, ui, id),
                Dialog::ConfirmClearMediaCache(id) => confirm_clear_media(app, ui, id),
                Dialog::ConfirmClearCallLog(id) => confirm_clear_call_log(app, ui, id),
                Dialog::ConfirmLeaveGroup(id) => confirm_leave_group(app, ui, &id),
                Dialog::PairWithPhone => pair_with_phone(app, ui),
                Dialog::NewContact => new_contact(app, ui),
                Dialog::NewChat => new_chat(app, ui),
                Dialog::SendContact(id) => send_contact(app, ui, &id),
                Dialog::UnlockLockedChats => unlock_locked_chats(app, ui),
                Dialog::ConfirmLockChat(id) => confirm_lock_chat(app, ui, &id),
                Dialog::ConfirmDeleteChat(id) => confirm_delete_chat(app, ui, &id),
                Dialog::ConfirmClearChat(id) => confirm_clear_chat(app, ui, &id),
                Dialog::ConfirmRemoveContact(id) => confirm_remove_contact(app, ui, &id),
                Dialog::ExportChat {
                    chat,
                    include_media,
                } => super::chat_export::show(app, ui, &chat, include_media),
                Dialog::BlockedContacts => super::blocking::list(app, ui),
                Dialog::ConfirmBlock { chat, blocked, .. } => {
                    super::blocking::confirmation(app, ui, &chat, blocked)
                }
                Dialog::ConfirmDeleteMessage {
                    chat,
                    message,
                    for_everyone,
                } => confirm_delete_message(app, ui, &chat, &message, for_everyone),
                Dialog::ConfirmRemoveStickerPack { name, dir } => {
                    confirm_remove_sticker_pack(app, ui, &name, dir)
                }
                Dialog::ConfirmDeleteSelection {
                    chat,
                    messages,
                    for_everyone,
                } => {
                    confirm_delete_messages(app, ui, &chat, &messages, for_everyone, true);
                }
                Dialog::Forward { messages, .. } => forward(app, ui, &messages),
                Dialog::JoinGroup => join_group(app, ui),
                Dialog::ConfirmStartOver => confirm_start_over(app, ui),
                Dialog::StickerPack => sticker_pack(app, ui),
                Dialog::StickerMaker => sticker_maker(app, ui),
                Dialog::MessageInfo { chat, message } => {
                    super::message_info::show(app, ui, &chat, &message)
                }
                Dialog::AddGroupMembers(_) => {
                    if app.new_group.is_some() {
                        super::new_group::show(app, ui);
                    } else {
                        app.actions.push(Action::CloseDialog);
                    }
                }
                Dialog::ConfirmResetInviteLink(chat) => confirm_reset_invite_link(app, ui, &chat),
                Dialog::ConfirmRemoveMember { chat, member } => {
                    confirm_remove_member(app, ui, &chat, &member)
                }
                Dialog::ConfirmCallWithoutProxy { chat, video, proxy } => {
                    confirm_call_without_proxy(app, ui, chat, video, proxy)
                }
                Dialog::ConfirmJoinCallLink {
                    token,
                    video,
                    proxy,
                } => confirm_join_call_link(app, ui, token, video, proxy),
            });
        });
    #[cfg(any(test, feature = "demo"))]
    if matches!(app.dialog, Some(Dialog::Forward { .. })) {
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::unique(("forward-layout", "modal")),
                response.response.rect,
            )
        });
    }
    if response.should_close() {
        app.actions.push(Action::CloseDialog);
    }
}

fn interactive_list(app: &mut App, ui: &mut egui::Ui, chat: &str, message: &str, button: usize) {
    use super::widgets;
    use crate::model::{Content, InteractiveAction};

    let palette = app.palette;
    let row = app
        .conversations
        .get(chat)
        .and_then(|c| c.message(message))
        .cloned();
    let selected = row.as_ref().and_then(|row| match &row.content {
        Content::Interactive {
            card: Some(card), ..
        } => card.buttons.get(button),
        _ => None,
    });
    ui.horizontal(|ui| {
        let default_label = crate::i18n::gettext(app.locale, "Choose an option");
        let label = selected.map_or(default_label.as_ref(), |button| button.label.as_str());
        let heading = widgets::line(
            ui,
            label,
            theme::semibold(18.0),
            palette.text,
            (ui.available_width() - 36.0).max(1.0),
            2,
        );
        let (rect, _) = ui.allocate_exact_size(heading.size(), Sense::hover());
        heading.paint(ui, rect.min, palette.text);
        ui.with_layout(super::mirror::from_end(ui, Align::Center), |ui| {
            if theme::icon_button(
                ui,
                Icon::X,
                16.0,
                palette.secondary,
                palette.text,
                &crate::i18n::gettext(app.locale, "Close"),
            )
            .clicked()
            {
                app.actions.push(Action::CloseDialog);
            }
        });
    });
    let Some(InteractiveAction::Select(options)) = selected.map(|button| &button.action) else {
        widgets::rich_text(
            ui,
            &crate::i18n::gettext(app.locale, "This list is no longer available."),
            theme::regular(14.0),
            palette.secondary,
        );
        return;
    };
    let available = row.as_ref().is_some_and(|row| !row.from_me && !row.edited)
        && app.chat(chat).is_some_and(|chat| chat.can_send());
    let pending = app
        .interactive_sending
        .contains(&(chat.to_owned(), message.to_owned()));
    let enabled = available && app.link.is_connected() && !pending;
    if !enabled {
        let reason = if !available {
            crate::i18n::gettext(app.locale, "This list can no longer receive replies.")
        } else if pending {
            crate::i18n::gettext(app.locale, "Sending reply…")
        } else {
            crate::i18n::gettext(app.locale, "Connect to WhatsApp to reply")
        };
        widgets::rich_text(ui, &reason, theme::regular(13.0), palette.secondary);
    }
    ui.add_space(8.0);
    let height = (ui.ctx().content_rect().height() - 200.0).clamp(100.0, 420.0);
    egui::ScrollArea::vertical()
        .id_salt(("interactive-list", chat, message, button))
        .max_height(height)
        .min_scrolled_height(height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.add_enabled_ui(enabled, |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                let mut section = "";
                for (choice, option) in options.iter().enumerate() {
                    if section != option.section {
                        section = &option.section;
                        if !section.is_empty() {
                            ui.add_space(8.0);
                            widgets::rich_text(
                                ui,
                                section,
                                theme::semibold(12.5),
                                palette.secondary,
                            );
                            ui.add_space(4.0);
                        }
                    }
                    let id = super::conversation::bubble_id(chat, message).with((
                        "interactive-option",
                        button,
                        choice,
                    ));
                    if interactive_option(ui, &palette, option, id).clicked() {
                        app.actions.push(Action::ReplyInteractive {
                            chat: chat.to_owned(),
                            message: message.to_owned(),
                            button,
                            choice: Some(choice),
                        });
                        app.actions.push(Action::CloseDialog);
                    }
                }
            });
        });
}

/// List choices preserve emoji and wrap their descriptions without clipping.
fn interactive_option(
    ui: &mut egui::Ui,
    palette: &crate::theme::Palette,
    option: &crate::model::InteractiveOption,
    id: egui::Id,
) -> egui::Response {
    let width = ui.available_width().max(1.0);
    let title = super::widgets::line(
        ui,
        &option.title,
        theme::medium(14.0),
        palette.text,
        (width - 52.0).max(1.0),
        2,
    );
    let description = (!option.description.is_empty()).then(|| {
        super::widgets::line(
            ui,
            &option.description,
            theme::regular(12.5),
            palette.secondary,
            (width - 52.0).max(1.0),
            3,
        )
    });
    let height =
        (title.size().y + description.as_ref().map_or(0.0, |line| line.size().y + 4.0) + 20.0)
            .max(60.0);
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let sense = if ui.is_enabled() {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, id, sense);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &option.title)
    });
    ui.ctx().data_mut(|data| data.insert_temp(id, rect));
    if ui.is_enabled() && (response.hovered() || response.has_focus()) {
        ui.painter().rect_filled(
            rect,
            8.0,
            palette
                .text
                .gamma_multiply(if response.is_pointer_button_down_on() {
                    0.10
                } else {
                    0.06
                }),
        );
    }
    ui.painter().circle_stroke(
        egui::pos2(rect.right() - 18.0, rect.center().y),
        7.0,
        Stroke::new(1.5, palette.secondary),
    );
    theme::reveal_focus(&response);
    let pos = rect.min + vec2(10.0, 10.0);
    title.paint(ui, pos, palette.text);
    if let Some(description) = description {
        description.paint(ui, pos + vec2(0.0, title.size().y + 4.0), palette.secondary);
    }
    if ui.is_enabled() {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    }
}

fn unlock_locked_chats(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let setup = app.settings.chat_lock_code_hash.is_none();
    let title_text = if setup {
        crate::i18n::gettext(app.locale, "Set up locked chats")
    } else {
        crate::i18n::gettext(app.locale, "Locked chats")
    };
    title(ui, app, &title_text);
    let desc_text = if setup {
        crate::i18n::gettext(
            app.locale,
            "Choose a local code to open the Locked tab. It is separate from your phone's code. This hides chats in ZapFast, it does not add another encryption layer.",
        )
    } else {
        crate::i18n::gettext(
            app.locale,
            "Enter your local ZapFast code. Leaving the Locked tab or closing the window locks it again.",
        )
    };
    theme::paragraph(ui, desc_text, theme::regular(13.0), palette.secondary);
    let entry_id = ui.make_persistent_id("locked-code");
    let confirm_id = ui.make_persistent_id("locked-code-confirm");
    // TextEdit consumes Enter while surrendering focus. Capture and consume
    // it before drawing either editor instead of looking for it afterwards.
    let mut submit = ui
        .memory(|memory| memory.has_focus(entry_id) || (setup && memory.has_focus(confirm_id)))
        && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
    let local_code_hint = crate::i18n::gettext(app.locale, "Local code");
    let entry = ui
        .add(
            super::widgets::one_line(&mut app.chat_lock_entry)
                .id(entry_id)
                .password(true)
                .bidi_hint_text(ui, &*local_code_hint, egui::FontSelection::Default)
                .desired_width(f32::INFINITY),
        )
        .bidi_hint(&local_code_hint);
    if ui.memory(|memory| memory.focused().is_none()) {
        entry.request_focus();
    }
    if setup {
        let confirm_code_hint = crate::i18n::gettext(app.locale, "Confirm code");
        ui.add(
            super::widgets::one_line(&mut app.chat_lock_confirm)
                .id(confirm_id)
                .password(true)
                .bidi_hint_text(ui, &*confirm_code_hint, egui::FontSelection::Default)
                .desired_width(f32::INFINITY),
        )
        .bidi_hint(&confirm_code_hint);
    }
    if app.chat_lock_error {
        theme::paragraph(
            ui,
            crate::i18n::gettext(app.locale, "That code did not match. Try again."),
            theme::regular(13.0),
            palette.danger,
        );
    }
    let ready = !app.chat_lock_entry.trim().is_empty()
        && (!setup || app.chat_lock_entry.trim() == app.chat_lock_confirm.trim());
    ui.horizontal(|ui| {
        let button_label = if setup {
            crate::i18n::gettext(app.locale, "Set code and open")
        } else {
            crate::i18n::gettext(app.locale, "Open locked chats")
        };
        submit |= ui
            .add_enabled_ui(ready, |ui| {
                theme::pill_button(ui, &palette, &button_label, true)
            })
            .inner
            .clicked();
        if theme::pill_button(
            ui,
            &palette,
            &crate::i18n::gettext(app.locale, "Cancel"),
            false,
        )
        .clicked()
        {
            app.actions.push(Action::CloseDialog);
        }
    });
    if submit && ready {
        let code = std::mem::take(&mut app.chat_lock_entry);
        app.actions.push(if setup {
            Action::CreateChatLockCode(code)
        } else {
            Action::UnlockLockedFolder(code)
        });
    }
}

fn confirm_lock_chat(app: &mut App, ui: &mut egui::Ui, id: &str) {
    let palette = app.palette;
    title(
        ui,
        app,
        &crate::i18n::gettext(app.locale, "Lock this chat?"),
    );
    theme::paragraph(
        ui,
        crate::i18n::gettext(
            app.locale,
            "This moves the chat to the Locked tab, hiding it from the normal chat list, search, unread badges, and notifications. The lock status also syncs to your phone. Open Locked with a separate local ZapFast code to read it.",
        ),
        theme::regular(13.0),
        palette.secondary,
    );
    ui.horizontal(|ui| {
        if theme::pill_button(
            ui,
            &palette,
            &crate::i18n::gettext(app.locale, "Lock chat"),
            true,
        )
        .clicked()
        {
            app.actions.push(Action::SetLocked(id.to_owned(), true));
            app.actions.push(Action::CloseDialog);
            if app.settings.chat_lock_code_hash.is_none() {
                app.actions.push(Action::OpenLockedFolder);
            }
        }
        if theme::pill_button(
            ui,
            &palette,
            &crate::i18n::gettext(app.locale, "Cancel"),
            false,
        )
        .clicked()
        {
            app.actions.push(Action::CloseDialog);
        }
    });
}

fn new_chat(app: &mut App, ui: &mut egui::Ui) {
    // Making a group turns the same dialog into its steps.
    if app.new_group.is_some() {
        super::new_group::show(app, ui);
        return;
    }
    let palette = app.palette;
    title(ui, app, &crate::i18n::gettext(app.locale, "New chat"));
    let width = ui.available_width();
    let search_hint = crate::i18n::gettext(app.locale, "Search contacts");
    let field = egui::Id::unique("new-chat-search");
    // Enter opens the first match the list highlights. It is taken before
    // the field reads the key, so the field does not lose focus first. The
    // matches are worked out after the field, so they include this frame's
    // typing.
    let open_first = !app.new_chat_search.trim().is_empty()
        && ui.memory(|memory| memory.has_focus(field))
        && ui.input_mut(|input| super::keys::take_plain(input, egui::Key::Enter));
    let search = super::widgets::search_field(
        ui,
        app.locale,
        &palette,
        field,
        &mut app.new_chat_search,
        &search_hint,
        width,
    );
    if ui.memory(|memory| memory.focused().is_none()) {
        search.request_focus();
    }
    let needle = crate::util::search_key(app.new_chat_search.trim());
    let contacts = contact_choices(app, &needle);
    let offer_self = app.offers_self(&needle);
    let link = crate::target::parse_link(&app.new_chat_search);
    if let Some(request) = link.clone().filter(|_| open_first) {
        super::chats::open_link(app, request);
    } else if let Some(id) = contacts
        .first()
        .filter(|_| open_first && !needle.is_empty())
    {
        let name = app.display_name(id);
        app.actions.push(Action::StartChat {
            id: id.clone(),
            name,
            dismiss_dialog: true,
        });
    }
    // The list is as tall as its rows, up to the space the dialog has, so a
    // search with few matches gives a short list and many give a full one.
    // Its height comes from this frame's rows, not last frame's size.
    let listed = if link.is_some() {
        1 + contacts.len() + usize::from(offer_self)
    } else if contacts.is_empty() && !offer_self {
        1
    } else {
        contacts.len() + usize::from(offer_self)
    };
    let rows = 2 + listed;
    let spacing = ui.spacing().item_spacing.y;
    let content_height = rows as f32 * theme::ROW_HEIGHT + (rows - 1) as f32 * spacing;
    let room = (ui.ctx().content_rect().height() - 280.0).clamp(100.0, 420.0);
    let list_height = content_height.min(room);
    egui::ScrollArea::vertical()
        .id_salt("new-chat-contacts")
        .max_height(list_height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            // A pasted link's chat is what was asked for, so it comes first.
            if let Some(request) = &link
                && super::chats::link_row(app, ui, request).clicked()
            {
                super::chats::open_link(app, request.clone());
            }
            // New group and Add contact head the list, then "Message
            // yourself", as on the phone.
            let new_group = crate::i18n::gettext(app.locale, "New group");
            if super::chats::action_row(app, ui, Icon::Users, &new_group).clicked() {
                app.actions.push(Action::StartNewGroup);
            }
            let add_contact = crate::i18n::gettext(app.locale, "Add contact");
            if super::chats::action_row(app, ui, Icon::Plus, &add_contact).clicked() {
                app.actions.push(Action::ShowDialog(Dialog::NewContact));
            }
            if offer_self {
                super::chats::self_row(app, ui);
            }
            if contacts.is_empty() && !offer_self && link.is_none() {
                // No row is drawn to forget the one scrolled into view last.
                ui.ctx()
                    .data_mut(|data| data.remove::<String>(super::chats::revealed_row_id()));
                theme::text(
                    ui,
                    crate::i18n::gettext(app.locale, "No matching contacts"),
                    theme::regular(13.0),
                    palette.secondary,
                );
            }
            // Rows a list's height or more away from view only take their
            // room: drawing hundreds of unseen contacts each frame stalled
            // the dialog. Those near it stay, for Tab to reach the next.
            let near = ui.clip_rect().expand2(vec2(0.0, list_height));
            for (index, id) in contacts.into_iter().enumerate() {
                let selected = index == 0 && !needle.is_empty();
                let row = Rect::from_min_size(
                    ui.cursor().min,
                    vec2(ui.available_width(), theme::ROW_HEIGHT),
                );
                if !selected && !near.intersects(row) {
                    // A skipped row still lets go of the scroll it was given
                    // as the first match, as a drawn one does, so the same
                    // search again brings it back into view.
                    let revealed = super::chats::revealed_row_id();
                    if ui
                        .ctx()
                        .data(|data| data.get_temp::<String>(revealed))
                        .as_deref()
                        == Some(id.as_str())
                    {
                        ui.ctx().data_mut(|data| data.remove::<String>(revealed));
                    }
                    ui.allocate_space(row.size());
                    continue;
                }
                ui.push_id(&id, |ui| super::chats::contact_row(app, ui, &id, selected));
            }
        });
}

/// Picks one of the reader's contacts to send to a chat as a contact card.
fn send_contact(app: &mut App, ui: &mut egui::Ui, chat: &str) {
    if let Some(contact) = app.send_contact_picked.clone() {
        confirm_send_contact(app, ui, chat, &contact);
        return;
    }
    let palette = app.palette;
    title(ui, app, &crate::i18n::gettext(app.locale, "Send contact"));
    let width = ui.available_width();
    let search_hint = crate::i18n::gettext(app.locale, "Search contacts");
    let field = egui::Id::unique("send-contact-search");
    let search = super::widgets::search_field(
        ui,
        app.locale,
        &palette,
        field,
        &mut app.send_contact_search,
        &search_hint,
        width,
    );
    if std::mem::take(&mut app.focus_send_contact) || ui.memory(|memory| memory.focused().is_none())
    {
        search.request_focus();
    }
    let needle = crate::util::search_key(app.send_contact_search.trim());
    let contacts: Vec<_> = shareable_contacts(app, &needle)
        .into_iter()
        .filter(|contact| contact != chat)
        .collect();
    let list_height = (ui.ctx().content_rect().height() - 280.0).clamp(100.0, 420.0);
    egui::ScrollArea::vertical()
        .id_salt("send-contact-list")
        .max_height(list_height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            if contacts.is_empty() {
                theme::text(
                    ui,
                    crate::i18n::gettext(app.locale, "No matching contacts"),
                    theme::regular(13.0),
                    palette.secondary,
                );
            }
            // As in New chat, rows far from view only take their room, and
            // those near it stay for Tab to reach.
            let near = ui.clip_rect().expand2(vec2(0.0, list_height));
            for contact in contacts {
                let row = Rect::from_min_size(
                    ui.cursor().min,
                    vec2(ui.available_width(), theme::ROW_HEIGHT),
                );
                if !near.intersects(row) {
                    ui.allocate_space(row.size());
                    continue;
                }
                let name = app.display_name(&contact);
                let detail = crate::model::phone_of(&contact).map(crate::util::phone);
                let clicked = ui
                    .push_id(&contact, |ui| {
                        let row = super::chats::person_row(
                            app,
                            ui,
                            &contact,
                            &name,
                            detail.as_deref(),
                            false,
                        );
                        row.clicked()
                    })
                    .inner;
                if clicked {
                    app.actions.push(Action::PickContact(contact));
                }
            }
        });
    cancel_row(app, ui);
}

/// Asks before sending the picked contact's number, naming who gets it.
fn confirm_send_contact(app: &mut App, ui: &mut egui::Ui, chat: &str, contact: &str) {
    let palette = app.palette;
    let locale = app.locale;
    // A held Enter that picked the contact must not press Send as well.
    ui.input_mut(|input| {
        input.events.retain(|event| {
            !matches!(
                event,
                egui::Event::Key {
                    key: egui::Key::Enter | egui::Key::Space,
                    repeat: true,
                    ..
                }
            )
        });
    });
    title(ui, app, &crate::i18n::gettext(locale, "Send contact"));
    let name = app.card_name(contact);
    ui.horizontal(|ui| {
        let picture = app.avatar(contact);
        super::widgets::avatar(ui, &palette, &name, contact, 48.0, picture.as_deref());
        ui.add_space(6.0);
        super::mirror::vertical(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.add_space(4.0);
            super::widgets::rich_text(ui, &name, theme::medium(14.5), palette.text);
            if let Some(phone) = crate::model::phone_of(contact) {
                theme::text(
                    ui,
                    crate::util::phone(phone),
                    theme::regular(13.0),
                    palette.secondary,
                );
            }
        });
    });
    ui.add_space(4.0);
    let question = crate::a11y::fill(
        &crate::i18n::gettext(locale, "Send {contact}'s contact to {chat}?"),
        &[("contact", &name), ("chat", &app.chat_title_of(chat))],
    );
    theme::paragraph(ui, question, theme::regular(13.5), palette.text);
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.with_layout(super::mirror::from_end(ui, Align::Center), |ui| {
            let send =
                theme::pill_button(ui, &palette, &crate::i18n::gettext(locale, "Send"), true);
            if std::mem::take(&mut app.focus_send_contact) {
                send.request_focus();
            }
            // The second click of a double-click on the list may land here.
            if send.clicked() && !send.double_clicked() {
                app.actions.push(Action::SendContact {
                    account: app.account().id.clone(),
                    chat: chat.to_owned(),
                    contact: contact.to_owned(),
                    name,
                });
                app.actions.push(Action::CloseDialog);
            }
            if theme::pill_button(ui, &palette, &crate::i18n::gettext(locale, "Cancel"), false)
                .clicked()
            {
                app.actions.push(Action::CloseDialog);
            }
        });
    });
}

/// The people New chat and New call offer, by name: the contacts and the
/// one-to-one chats, without ourselves or a locked chat, matching `needle`
/// (a `search_key`) by name or number.
pub(super) fn contact_choices(app: &App, needle: &str) -> Vec<String> {
    people(app, needle, |_, chat| !chat.is_some_and(|chat| chat.locked))
}

/// The people Send contact offers: saved contacts, and people with an unlocked
/// one-to-one chat. A chat lock hides the conversation, not an address-book
/// entry, and someone only seen in a group is not offered.
pub(crate) fn shareable_contacts(app: &App, needle: &str) -> Vec<String> {
    people(app, needle, |contact, chat| {
        chat.is_some_and(|chat| !chat.locked)
            || contact
                .and_then(|contact| contact.full_name.as_deref())
                .is_some_and(|name| !name.is_empty())
    })
}

/// The contacts and one-to-one chats with a phone number, without ourselves,
/// that `offered` accepts and `needle` matches, by name.
fn people(
    app: &App,
    needle: &str,
    offered: impl Fn(Option<&crate::model::Contact>, Option<&crate::model::Chat>) -> bool,
) -> Vec<String> {
    use std::collections::HashMap;

    let number = number_query(needle);
    let me = app.me.as_deref();
    let chats: HashMap<&str, &crate::model::Chat> = app
        .chats
        .iter()
        .map(|chat| (chat.id.as_str(), chat))
        .collect();
    let mut choices: Vec<(String, String)> = Vec::new();
    let mut consider =
        |id: &str, contact: Option<&crate::model::Contact>, chat: Option<&crate::model::Chat>| {
            if crate::model::phone_of(id).is_none() || me == Some(id) {
                return;
            }
            if !offered(contact, chat) {
                return;
            }
            let display = contact
                .and_then(|contact| contact.full_name.as_deref())
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    contact
                        .and_then(|contact| contact.push_name.as_deref())
                        .filter(|name| !name.is_empty())
                        .map(|name| format!("~{name}"))
                })
                .or_else(|| {
                    chat.filter(|chat| {
                        !chat.name.is_empty() && !crate::model::is_number_only(&chat.name)
                    })
                    .map(|chat| chat.name.clone())
                });
            let phone = crate::model::phone_of(id).unwrap_or_default();
            let key = match &display {
                Some(name) => app.folded_key(name),
                None => format!("+{phone}"),
            };
            if !needle.is_empty() {
                let named = display
                    .as_ref()
                    .is_some_and(|_| crate::util::search_matches(&key, needle));
                let matched_phone = if display.is_some() {
                    phone.contains(needle)
                } else {
                    phone_fallback_matches(app, phone, needle)
                } || number
                    .as_deref()
                    .is_some_and(|digits| phone.contains(digits));
                if !named && !matched_phone {
                    return;
                }
            }
            choices.push((key, id.to_owned()));
        };
    for contact in app.contacts.values() {
        consider(
            &contact.id,
            Some(contact),
            chats.get(contact.id.as_str()).copied(),
        );
    }
    for chat in &app.chats {
        if chat.kind == crate::model::ChatKind::Direct && !app.contacts.contains_key(&chat.id) {
            consider(&chat.id, None, Some(chat));
        }
    }
    choices.sort_by(|a, b| a.0.cmp(&b.0));
    choices.into_iter().map(|(_, id)| id).collect()
}

/// Whether an unnamed phone contact matches `needle` by its displayed number.
/// Digit queries need no formatting; a formatted query formats only numbers
/// whose raw digits contain its digit words in order.
fn phone_fallback_matches(app: &App, phone: &str, needle: &str) -> bool {
    if phone.contains(needle) || needle == "+" {
        return true;
    }
    if !needle
        .chars()
        .all(|c| c.is_ascii_digit() || c.is_whitespace() || c.is_ascii_punctuation())
    {
        return false;
    }
    let mut rest = phone;
    for part in needle.split(|c: char| c.is_whitespace() || c.is_ascii_punctuation()) {
        if part.is_empty() {
            continue;
        }
        if !part.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        let Some(at) = rest.find(part) else {
            return false;
        };
        rest = &rest[at + part.len()..];
    }
    let formatted = crate::util::phone(phone);
    app.name_matches(&formatted, needle)
}

/// The digits of a query written as a phone number, such as `+55 (11) 9000-0000`.
/// `None` when it has no digit or has anything a number is not written with.
fn number_query(needle: &str) -> Option<String> {
    let written_as_number = needle
        .chars()
        .all(|c| c.is_ascii_digit() || c.is_whitespace() || "+-().".contains(c));
    let digits: String = needle.chars().filter(char::is_ascii_digit).collect();
    (written_as_number && !digits.is_empty()).then_some(digits)
}

/// Draws recipient selection or, for two or more recipients, their
/// confirmation. A single recipient is forwarded to without one.
fn forward(app: &mut App, ui: &mut egui::Ui, messages: &[String]) {
    let palette = app.palette;
    ui.spacing_mut().item_spacing.y = 4.0;
    let height = ui.ctx().content_rect().height();
    ui.set_height(
        (height * 0.8)
            .clamp(300.0, 800.0)
            .min((height - 48.0).max(1.0)),
    );
    let heading = if messages.len() == 1 {
        crate::i18n::gettext(app.locale, "Forward message").into_owned()
    } else {
        crate::i18n::ngettext(
            app.locale,
            "Forward {count} message",
            "Forward {count} messages",
            messages.len() as u32,
        )
        .replace("{count}", &messages.len().to_string())
    };
    title(ui, app, &heading);
    // Lay out the real footer first, upwards from the bottom. Wrapped notes
    // and translated buttons then leave exactly their measured room for the
    // list, rather than relying on a guessed header/footer height.
    let mut footer = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("forward-footer")
            .max_rect(ui.available_rect_before_wrap())
            .layout(Layout::bottom_up(if super::mirror::rtl(ui.ctx()) {
                Align::Max
            } else {
                Align::Min
            })),
    );
    forward_footer(app, &mut footer);
    let footer_rect = footer.min_rect();
    #[cfg(any(test, feature = "demo"))]
    ui.ctx().data_mut(|data| {
        data.insert_temp(egui::Id::unique(("forward-layout", "footer")), footer_rect)
    });
    if app.forward_reviewing {
        theme::text(
            ui,
            crate::i18n::gettext(app.locale, "Forward to these chats?"),
            theme::medium(14.5),
            palette.text,
        );
        ui.add_space(8.0);
        let list = egui::ScrollArea::vertical()
            .id_salt("forward-review")
            .max_height((footer_rect.top() - ui.cursor().top() - 8.0).max(1.0))
            .min_scrolled_height(0.0)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for id in &app.forward_recipients {
                    if let Some(chat) = app.chat(id) {
                        theme::text(ui, app.chat_title(chat), theme::regular(14.0), palette.text);
                    }
                }
            });
        #[cfg(any(test, feature = "demo"))]
        ui.ctx().data_mut(|data| {
            data.insert_temp(
                egui::Id::unique(("forward-layout", "list")),
                list.inner_rect,
            )
        });
        #[cfg(not(any(test, feature = "demo")))]
        let _ = list;
        return;
    }
    let width = ui.available_width();
    let search = super::widgets::search_field(
        ui,
        app.locale,
        &palette,
        egui::Id::unique("forward-search"),
        &mut app.forward_search,
        crate::i18n::gettext(app.locale, "Search chats").as_ref(),
        width,
    );
    if ui.memory(|memory| memory.focused().is_none()) {
        search.request_focus();
    }
    ui.add_space(4.0);

    let needle = crate::util::search_key(app.forward_search.trim());
    // Keep indices so only rows on screen copy the participant lists.
    let mut chats: Vec<usize> = (0..app.chats.len())
        .filter(|&index| {
            let chat = &app.chats[index];
            if !forwardable(chat) || app.blocklist.contains(&chat.id) {
                return false;
            }
            needle.is_empty() || forward_matches(app, chat, &forward_title(app, chat), &needle)
        })
        .collect();
    chats.sort_by_key(|&index| std::cmp::Reverse(app.chats[index].last_activity));

    let row_height = 52.0;
    let max_height = (footer_rect.top() - ui.cursor().top() - 8.0).max(1.0);
    // With room for one recipient a click swaps it; otherwise a full list
    // takes no more.
    let full = app.forward_limit > 1 && app.forward_recipients.len() >= app.forward_limit;

    let list = egui::ScrollArea::vertical()
        .id_salt("forward-chats")
        .max_height(max_height)
        .min_scrolled_height(0.0)
        .auto_shrink([false, false])
        .show_rows(ui, row_height, chats.len(), |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for &index in &chats[range] {
                let chat = &app.chats[index];
                let title = forward_title(app, chat);
                let id = chat.id.clone();
                let (_, rect) = ui.allocate_space(vec2(ui.available_width(), row_height));
                let response = ui.interact(
                    rect,
                    ui.scope_id().with(("forward-row", &id)),
                    Sense::click(),
                );
                theme::reveal_focus(&response);
                response.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::Role::Button,
                        ui.is_enabled(),
                        app.forward_recipients.contains(&id),
                        &title,
                    )
                });
                #[cfg(any(test, feature = "demo"))]
                ui.ctx().data_mut(|data| {
                    data.insert_temp(egui::Id::unique(("forward-recipient", &id)), rect)
                });
                let selected = app.forward_recipients.contains(&id);
                let blocked = full && !selected;
                super::mirror::row(ui, |ui| {
                    if !ui.is_rect_visible(rect) {
                        return;
                    }
                    if (response.hovered() && !blocked) || selected {
                        super::widgets::dialog_row_highlight(ui, rect, palette.surface_hover);
                    }
                    let check = egui::Rect::from_center_size(
                        pos2(rect.right() - 18.0, rect.center().y),
                        egui::Vec2::splat(20.0),
                    );
                    // Hit, focused and painted where the mirrored row shows it.
                    let check = super::mirror::place(ui, check);
                    if super::mirror::kept(ui, || {
                        super::widgets::round_check(
                            ui, &palette, check, &id, selected, !blocked, &title,
                        )
                    }) {
                        app.actions.push(Action::ToggleForwardRecipient(id.clone()));
                    }
                    let avatar = egui::Rect::from_center_size(
                        pos2(rect.left() + 23.0, rect.center().y),
                        egui::Vec2::splat(38.0),
                    );
                    let picture = app.avatar(&id);
                    super::widgets::paint_avatar(
                        ui,
                        &palette,
                        avatar,
                        &title,
                        &id,
                        picture.as_deref(),
                    );
                    let line = super::widgets::line(
                        ui,
                        &title,
                        theme::medium(14.5),
                        palette.text,
                        rect.width() - 90.0,
                        1,
                    );
                    let colour = if blocked {
                        palette.secondary
                    } else {
                        palette.text
                    };
                    line.paint(
                        ui,
                        pos2(rect.left() + 50.0, rect.center().y - line.size().y / 2.0),
                        colour,
                    );
                });
                let response = if blocked {
                    response
                } else {
                    response.on_hover_cursor(egui::CursorIcon::PointingHand)
                };
                if response.clicked() && !blocked {
                    app.actions.push(Action::ToggleForwardRecipient(id));
                }
            }
            if chats.is_empty() {
                theme::text(
                    ui,
                    crate::i18n::gettext(app.locale, "No writable chats found"),
                    theme::regular(13.5),
                    palette.secondary,
                );
            }
        });
    #[cfg(any(test, feature = "demo"))]
    ui.ctx().data_mut(|data| {
        data.insert_temp(
            egui::Id::unique(("forward-layout", "list")),
            list.inner_rect,
        )
    });
    #[cfg(not(any(test, feature = "demo")))]
    let _ = list;
}

fn forward_footer(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    if app.forward_reviewing {
        ui.horizontal(|ui| {
            if theme::pill_button(
                ui,
                &palette,
                &crate::i18n::gettext(app.locale, "Back"),
                false,
            )
            .clicked()
            {
                app.actions.push(Action::BackToForwardSelection);
            }
            if theme::pill_button(
                ui,
                &palette,
                &crate::i18n::gettext(app.locale, "Forward"),
                true,
            )
            .clicked()
            {
                app.actions.push(Action::ConfirmForward);
            }
        });
        return;
    }
    let count = app.forward_recipients.len();
    // Keep the action visible even when the translated count needs truncation.
    let (label, action) = if count > 1 {
        (
            crate::i18n::gettext(app.locale, "Review recipients"),
            Action::ReviewForward,
        )
    } else {
        (
            crate::i18n::gettext(app.locale, "Forward"),
            Action::ConfirmForward,
        )
    };
    ui.horizontal(|ui| {
        let button_width = ui
            .painter()
            .bidi_layout_no_wrap(label.to_string(), theme::semibold(13.0), palette.on_accent)
            .size()
            .x
            + 36.0;
        let count_width =
            (ui.available_width() - button_width - ui.spacing().item_spacing.x).max(1.0);
        ui.allocate_ui(vec2(count_width, 20.0), |ui| {
            theme::text(
                ui,
                crate::i18n::ngettext(
                    app.locale,
                    "{count} recipient selected",
                    "{count} recipients selected",
                    count as u32,
                )
                .replace("{count}", &count.to_string()),
                theme::regular(13.5),
                palette.secondary,
            );
        });
        let button = ui
            .add_enabled_ui(count > 0, |ui| {
                theme::pill_button(ui, &palette, &label, true)
            })
            .inner;
        if button.clicked() {
            app.actions.push(action);
        }
    });
    // This UI lays out bottom-up: the note sits above the action row.
    let full = app.forward_limit > 1 && app.forward_recipients.len() >= app.forward_limit;
    let limit = if app.forward_limit == 1 {
        Some(
            crate::i18n::gettext(
                app.locale,
                "Messages forwarded many times can be sent to one chat at a time",
            )
            .into_owned(),
        )
    } else if full {
        Some(
            crate::i18n::ngettext(
                app.locale,
                "You can forward to up to {count} chat",
                "You can forward to up to {count} chats",
                app.forward_limit as u32,
            )
            .replace("{count}", &app.forward_limit.to_string()),
        )
    } else {
        None
    };
    if let Some(limit) = limit {
        ui.add(crate::bidi::label_widget(
            ui,
            egui::RichText::new(limit)
                .font(theme::regular(13.0))
                .color(palette.secondary),
            egui::TextWrapMode::Wrap,
        ));
    }
}

fn forward_title(app: &App, chat: &crate::model::Chat) -> String {
    if let Some(title) = app.forward_titles.borrow().get(&chat.id) {
        return title.clone();
    }
    let title = app.chat_title(chat);
    app.forward_titles
        .borrow_mut()
        .insert(chat.id.clone(), title.clone());
    title
}

/// Whether the forward search `needle` (a `search_key`) finds a chat by the
/// already-built `title`, ignoring case and accents, or by its number.
fn forward_matches(app: &App, chat: &crate::model::Chat, title: &str, needle: &str) -> bool {
    needle.is_empty()
        || app.text_matches(title, needle)
        || chat.phone().is_some_and(|phone| phone.contains(needle))
}

/// Uses the model's send permissions to reject unavailable forwarding
/// destinations. Locked chats stay out of the picker, which would otherwise
/// list them outside the locked folder.
pub(crate) fn forwardable(chat: &crate::model::Chat) -> bool {
    chat.can_send() && !chat.locked
}

fn title(ui: &mut egui::Ui, app: &mut App, label: &str) {
    let palette = app.palette;
    ui.horizontal(|ui| {
        theme::text(ui, label, theme::bold(18.0), palette.text);
        ui.with_layout(super::mirror::from_end(ui, Align::Center), |ui| {
            let close = theme::icon_button(
                ui,
                Icon::X,
                16.0,
                palette.secondary,
                palette.text,
                &crate::i18n::gettext(app.locale, "Close"),
            );
            #[cfg(any(test, feature = "demo"))]
            if matches!(app.dialog, Some(Dialog::Forward { .. })) {
                ui.ctx().data_mut(|data| {
                    data.insert_temp(egui::Id::unique(("forward-layout", "close")), close.rect)
                });
            }
            if close.clicked() {
                app.actions.push(Action::CloseDialog);
            }
        });
    });
    ui.add_space(4.0);
}

/// The shortcuts dialog's width with its two columns, and with one.
const SHORTCUTS_WIDE: f32 = 920.0;
const SHORTCUTS_NARROW: f32 = 540.0;
/// The space between the two columns.
const SHORTCUTS_GUTTER: f32 = 32.0;

/// How wide the shortcuts dialog is in a window `window` wide: two columns
/// where they fit, one otherwise, and never wider than the window.
fn shortcuts_width(window: f32) -> f32 {
    let room = window - 64.0;
    if room >= SHORTCUTS_WIDE {
        SHORTCUTS_WIDE
    } else {
        SHORTCUTS_NARROW.min(room).max(180.0)
    }
}

/// One shortcut: its keys in a column `keys_width` wide, then what it does,
/// wrapped in the room that is left.
fn shortcut_row(
    ui: &mut egui::Ui,
    palette: &theme::Palette,
    keys_width: f32,
    keys: &str,
    what: &str,
) {
    ui.horizontal_top(|ui| {
        let rest = (ui.available_width() - keys_width - ui.spacing().item_spacing.x).max(60.0);
        ui.allocate_ui_with_layout(vec2(keys_width, 0.0), super::mirror::down(ui), |ui| {
            ui.set_width(keys_width);
            theme::text(
                ui,
                super::keys::label(keys),
                theme::semibold(13.0),
                palette.text,
            );
        });
        ui.allocate_ui_with_layout(vec2(rest, 0.0), super::mirror::down(ui), |ui| {
            ui.set_width(rest);
            theme::paragraph(ui, what, theme::regular(13.0), palette.secondary);
        });
    });
}

fn shortcuts(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let locale = app.locale;
    title(
        ui,
        app,
        &crate::i18n::gettext(app.locale, "Keyboard shortcuts"),
    );
    // Reserve enough width for the longest shortcut before laying out the rows.
    let keys_width = super::keys::SHORTCUTS
        .iter()
        .map(|(keys, _)| {
            ui.painter()
                .bidi_layout_no_wrap(
                    super::keys::label(keys),
                    theme::semibold(13.0),
                    egui::Color32::WHITE,
                )
                .size()
                .x
        })
        .fold(0.0, f32::max)
        .ceil();
    // Two columns in a window wide enough for them; whatever the window
    // still cannot show scrolls, so the title and the close button stay.
    let width = ui.available_width();
    let columns = if width >= SHORTCUTS_WIDE { 2 } else { 1 };
    // Mirrored, the keys start on the right, where the scroll bar floats.
    let bar_room = if super::mirror::rtl(ui.ctx()) {
        let scroll = ui.spacing().scroll;
        scroll.bar_width + scroll.bar_outer_margin + 4.0
    } else {
        0.0
    };
    let column = (width - bar_room - SHORTCUTS_GUTTER * (columns - 1) as f32) / columns as f32;
    let per_column = super::keys::SHORTCUTS.len().div_ceil(columns);
    let height = (ui.ctx().content_rect().height() - 190.0).max(120.0);
    egui::ScrollArea::vertical()
        .id_salt("shortcuts")
        .max_height(height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.add_space(bar_room);
                ui.spacing_mut().item_spacing.x = SHORTCUTS_GUTTER;
                for rows in super::keys::SHORTCUTS.chunks(per_column) {
                    ui.allocate_ui_with_layout(vec2(column, 0.0), super::mirror::down(ui), |ui| {
                        ui.set_width(column);
                        ui.spacing_mut().item_spacing = vec2(18.0, 8.0);
                        for (keys, what) in rows {
                            shortcut_row(
                                ui,
                                &palette,
                                keys_width,
                                keys,
                                &super::keys::does(locale, what),
                            );
                        }
                    });
                }
            });
        });
    ui.add_space(12.0);
    // The hint bar's × hides it; this brings it back.
    let mut hints = app.settings.show_shortcut_hints;
    let show_hints = crate::i18n::gettext(app.locale, "Show shortcut hints under the message box");
    if super::mirror::in_place(ui, |ui| {
        ui.checkbox(&mut hints, crate::bidi::atom(&*show_hints))
    })
    .bidi_name(&show_hints)
    .changed()
    {
        app.actions.push(Action::SetShortcutHints(hints));
    }
}

fn about(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    title(ui, app, &crate::i18n::gettext(app.locale, "About"));
    ui.horizontal(|ui| {
        let (logo, _) = ui.allocate_exact_size(egui::Vec2::splat(44.0), egui::Sense::hover());
        theme::mark(ui, logo.center(), 44.0);
        super::mirror::vertical(ui, |ui| {
            theme::text(ui, "ZapFast", theme::bold(17.0), palette.text);
            let version_label = crate::i18n::gettext(app.locale, "Version {version}")
                .replace("{version}", env!("CARGO_PKG_VERSION"));
            theme::text(ui, version_label, theme::regular(13.0), palette.secondary);
        });
    });
    ui.add_space(6.0);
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
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        if theme::link(
            ui,
            crate::i18n::gettext(app.locale, "Source code"),
            theme::medium(13.0),
            palette.link,
        )
        .clicked()
        {
            app.actions
                .push(Action::OpenUrl(env!("CARGO_PKG_REPOSITORY").to_owned()));
        }
        theme::text(ui, "·", theme::regular(13.0), palette.dim);
        if theme::link(ui, "fastframe", theme::medium(13.0), palette.link).clicked() {
            app.actions
                .push(Action::OpenUrl("https://fastframe.dev".to_owned()));
        }
        theme::text(ui, "·", theme::regular(13.0), palette.dim);
        if theme::link(ui, "whatsapp-rust", theme::medium(13.0), palette.link).clicked() {
            app.actions.push(Action::OpenUrl(
                "https://github.com/oxidezap/whatsapp-rust".to_owned(),
            ));
        }
    });
    ui.add_space(4.0);
    if super::widgets::credit(ui, &palette, app.locale) {
        app.actions
            .push(Action::OpenUrl(super::widgets::AUTHOR_URL.to_owned()));
    }
}

/// Formats the localized singular or plural selected-message count.
fn selected_message_count(locale: crate::i18n::Locale, count: usize) -> String {
    crate::i18n::ngettext(
        locale,
        "{count} selected message",
        "{count} selected messages",
        count as u32,
    )
    .replace("{count}", &count.to_string())
}

fn confirm_delete_chat(app: &mut App, ui: &mut egui::Ui, id: &str) {
    let locale = app.locale;
    let name = app.chat(id).map_or_else(
        || crate::i18n::gettext(locale, "this chat").into_owned(),
        |chat| chat.name.clone(),
    );
    let body = crate::i18n::gettext(
        locale,
        "This deletes your chat with {name}, including all messages, on this computer and on your phone. It cannot be undone.",
    )
    .replace("{name}", &name);
    confirm_destructive(
        app,
        ui,
        &crate::i18n::gettext(locale, "Delete chat?"),
        &[&body],
        &crate::i18n::gettext(locale, "Delete"),
        [Action::DeleteChat(id.to_owned())],
    );
}

fn confirm_clear_chat(app: &mut App, ui: &mut egui::Ui, id: &str) {
    let locale = app.locale;
    let name = app.chat(id).map_or_else(
        || crate::i18n::gettext(locale, "this chat").into_owned(),
        |chat| chat.name.clone(),
    );
    let body = crate::i18n::gettext(
        locale,
        "This clears every message in your chat with {name}, including downloaded media, on this computer and on your phone. The chat itself stays. It cannot be undone.",
    )
    .replace("{name}", &name);
    let starred = crate::i18n::gettext(locale, "Starred messages are kept.");
    confirm_destructive(
        app,
        ui,
        &crate::i18n::gettext(locale, "Clear chat?"),
        &[&body, &starred],
        &crate::i18n::gettext(locale, "Clear chat"),
        [Action::ClearChat(id.to_owned())],
    );
}

fn join_group(app: &mut App, ui: &mut egui::Ui) {
    use crate::model::InviteState;
    let palette = app.palette;
    let Some(invite) = app.invite.clone() else {
        app.actions.push(Action::CloseDialog);
        return;
    };
    let (info, joining) = match &invite.state {
        InviteState::Loading => {
            title(ui, app, &crate::i18n::gettext(app.locale, "Group invite"));
            ui.horizontal(|ui| {
                theme::spinner(ui, 16.0, palette.accent);
                crate::bidi::label(
                    ui,
                    egui::RichText::new(crate::i18n::gettext(app.locale, "Looking up the group…"))
                        .color(palette.secondary),
                );
            });
            cancel_row(app, ui);
            return;
        }
        InviteState::Failed(error) => {
            title(ui, app, &crate::i18n::gettext(app.locale, "Group invite"));
            theme::paragraph(ui, error, theme::regular(13.5), palette.text);
            cancel_row(app, ui);
            return;
        }
        InviteState::Ready(info) => (info, false),
        InviteState::Joining(info) => (info, true),
    };
    super::widgets::rich_text(ui, &info.subject, theme::semibold(17.0), palette.text);
    if let Some(count) = info.members {
        let members = crate::i18n::ngettext(app.locale, "{} member", "{} members", count as u32)
            .replace("{}", &count.to_string());
        crate::bidi::label(ui, egui::RichText::new(members).color(palette.secondary));
    }
    if let Some(description) = &info.description {
        ui.add_space(4.0);
        egui::ScrollArea::vertical()
            .max_height(140.0)
            .show(ui, |ui| {
                super::widgets::rich_text(ui, description, theme::regular(13.5), palette.text);
            });
    }
    let member = app
        .chats
        .iter()
        .any(|chat| chat.id == info.id && !chat.left);
    if info.approval && !member {
        ui.add_space(4.0);
        theme::paragraph(
            ui,
            crate::i18n::gettext(
                app.locale,
                "An admin must approve your request before you join.",
            ),
            theme::regular(13.0),
            palette.secondary,
        );
    }
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.with_layout(super::mirror::from_end(ui, Align::Center), |ui| {
            let label = match (member, info.approval) {
                (true, _) => crate::i18n::gettext(app.locale, "Open chat"),
                (false, true) => crate::i18n::gettext(app.locale, "Request to join"),
                (false, false) => crate::i18n::gettext(app.locale, "Join group"),
            };
            let button_text = if joining {
                crate::i18n::gettext(app.locale, "Joining…")
            } else {
                label
            };
            let join = ui.add_enabled_ui(!joining, |ui| {
                theme::pill_button(ui, &palette, &button_text, true)
            });
            if join.inner.clicked() {
                app.actions.push(Action::JoinGroup);
            }
            if theme::pill_button(
                ui,
                &palette,
                &crate::i18n::gettext(app.locale, "Cancel"),
                false,
            )
            .clicked()
            {
                app.actions.push(Action::CloseDialog);
            }
        });
    });
}

fn cancel_row(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.with_layout(super::mirror::from_end(ui, Align::Center), |ui| {
            if theme::pill_button(
                ui,
                &palette,
                &crate::i18n::gettext(app.locale, "Close"),
                false,
            )
            .clicked()
            {
                app.actions.push(Action::CloseDialog);
            }
        });
    });
}

/// A sticker pack shared in a chat: its stickers, and a button to add it.
fn sticker_pack(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let locale = app.locale;
    let Some((pack, publisher)) = app.sticker_preview.clone() else {
        title(ui, app, &crate::i18n::gettext(locale, "Sticker pack"));
        ui.horizontal(|ui| {
            theme::spinner(ui, 16.0, palette.accent);
            theme::text(
                ui,
                crate::i18n::gettext(locale, "Downloading the pack…"),
                theme::regular(13.0),
                palette.secondary,
            );
        });
        cancel_row(app, ui);
        return;
    };
    title(ui, app, &pack.name);
    if !publisher.trim().is_empty() {
        theme::text(ui, &publisher, theme::regular(13.0), palette.secondary);
    }
    egui::ScrollArea::vertical()
        .max_height(320.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            super::picker::sticker_preview_grid(ui, &palette, &pack.stickers, app.window_focused);
        });
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.with_layout(super::mirror::from_end(ui, Align::Center), |ui| {
            if theme::pill_button(
                ui,
                &palette,
                &crate::i18n::gettext(locale, "Add to my stickers"),
                true,
            )
            .clicked()
            {
                app.actions.push(Action::AddStickerPack);
            }
            if theme::pill_button(ui, &palette, &crate::i18n::gettext(locale, "Close"), false)
                .clicked()
            {
                app.actions.push(Action::CloseDialog);
            }
        });
    });
}

/// Height of the sticker maker's picture area.
const MAKER_VIEW: f32 = 300.0;

/// Crops a chosen picture or video into a sticker.
fn sticker_preview_pending_id(source: &std::path::Path) -> egui::Id {
    #[allow(deprecated)]
    egui::Id::new(("sticker-preview-pending", source.to_path_buf()))
}

fn sticker_maker(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let locale = app.locale;
    title(ui, app, &crate::i18n::gettext(locale, "Make a sticker"));

    let active_kind = app.sticker_draft.as_ref().map(|d| d.kind);
    let converting = app.sticker_draft.as_ref().is_some_and(|d| d.converting);
    ui.horizontal(|ui| {
        if theme::soft_button(
            ui,
            &palette,
            Some(Icon::Image),
            &crate::i18n::gettext(locale, "Picture"),
            active_kind == Some(crate::model::StickerSourceKind::Static),
        )
        .clicked()
            && !converting
        {
            app.actions.push(Action::PickStickerSource(
                crate::model::StickerSourceKind::Static,
            ));
        }
        if theme::soft_button(
            ui,
            &palette,
            Some(Icon::Play),
            &crate::i18n::gettext(locale, "Video / audio"),
            active_kind == Some(crate::model::StickerSourceKind::Video),
        )
        .clicked()
            && !converting
        {
            app.actions.push(Action::PickStickerSource(
                crate::model::StickerSourceKind::Video,
            ));
        }
    });
    ui.add_space(8.0);

    let Some(mut draft) = app.sticker_draft.clone() else {
        theme::paragraph(
            ui,
            crate::i18n::gettext(
                locale,
                "Choose a picture, or a video to make a sticker with sound.",
            ),
            theme::regular(13.0),
            palette.secondary,
        );
        ui.add_space(8.0);
        cancel_row(app, ui);
        return;
    };

    if let Some(created) = draft.created.clone() {
        let max_body = (ui.available_height() - 52.0).max(0.0);
        egui::ScrollArea::vertical()
            .id_salt("sticker-maker-result-body")
            .max_height(max_body)
            .min_scrolled_height(0.0)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let preview_h = (max_body - 8.0).clamp(0.0, 220.0);
                let (area, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), preview_h), Sense::hover());
                if ui.is_rect_visible(area) && preview_h > 1.0 {
                    ui.painter().rect_filled(
                        area,
                        CornerRadius::same(theme::RADIUS),
                        palette.surface,
                    );
                    let side = (preview_h - 20.0).min(area.width() - 20.0).max(1.0);
                    let preview_rect =
                        egui::Rect::from_center_size(area.center(), vec2(side, side));
                    if created.animated {
                        match crate::animation::frame(
                            ui,
                            &created.path,
                            preview_rect,
                            app.window_focused,
                        ) {
                            crate::animation::Frame::Ready(texture) => {
                                ui.painter().image(
                                    texture.id(),
                                    preview_rect,
                                    egui::Rect::from_min_max(egui::Pos2::ZERO, pos2(1.0, 1.0)),
                                    egui::Color32::WHITE,
                                );
                            }
                            _ => {
                                theme::paint_icon(
                                    ui,
                                    Icon::Sticker,
                                    preview_rect,
                                    40.0,
                                    palette.secondary,
                                );
                            }
                        }
                    } else {
                        super::widgets::file_image(ui, &created.path)
                            .fit_to_exact_size(preview_rect.size())
                            .paint_at(ui, preview_rect);
                    }
                }
                ui.add_space(6.0);
                let kind_label = if created.animated {
                    crate::i18n::gettext(locale, "Animated")
                } else {
                    crate::i18n::gettext(locale, "Static")
                };
                let kb = format!("{:.0}", (created.bytes as f64 / 1024.0).max(1.0));
                let summary = if created.audio_path.is_some() {
                    crate::i18n::gettext(
                        locale,
                        "Sticker ready · 512x512 · {kind} · audio · {kb} KB",
                    )
                    .replace("{kind}", &kind_label)
                    .replace("{kb}", &kb)
                } else {
                    crate::i18n::gettext(locale, "Sticker ready · 512x512 · {kind} · {kb} KB")
                        .replace("{kind}", &kind_label)
                        .replace("{kb}", &kb)
                };
                theme::text(ui, summary, theme::medium(12.5), palette.secondary);
                if let Some(audio_path) = &created.audio_path {
                    let preview_id = format!("sticker-maker-preview:{}", audio_path.display());
                    let playing =
                        app.player.status(&preview_id).state == crate::audio::State::Playing;
                    let label = if playing {
                        crate::i18n::gettext(locale, "Stop sound")
                    } else {
                        crate::i18n::gettext(locale, "Play sound")
                    };
                    if theme::soft_button(
                        ui,
                        &palette,
                        Some(if playing { Icon::Pause } else { Icon::Play }),
                        &label,
                        playing,
                    )
                    .clicked()
                    {
                        app.actions.push(Action::PlayStickerAudio {
                            message: preview_id,
                            path: audio_path.clone(),
                            picture: created.path.clone(),
                        });
                    }
                }
                ui.add_space(10.0);
            });

        let can_send = app.open_chat.is_some();
        ui.horizontal(|ui| {
            ui.with_layout(super::mirror::from_end(ui, Align::Center), |ui| {
                if can_send
                    && theme::pill_button(ui, &palette, &crate::i18n::gettext(locale, "Send"), true)
                        .clicked()
                {
                    app.actions
                        .push(Action::SendCreatedSticker(created.path.clone()));
                }
                if theme::pill_button(
                    ui,
                    &palette,
                    &crate::i18n::gettext(locale, "Save"),
                    !can_send,
                )
                .clicked()
                {
                    app.actions
                        .push(Action::SaveCreatedSticker(created.path.clone()));
                }
                if theme::pill_button(ui, &palette, &crate::i18n::gettext(locale, "Back"), false)
                    .clicked()
                {
                    app.actions.push(Action::StickerMakerBack);
                }
                if theme::pill_button(ui, &palette, &crate::i18n::gettext(locale, "Cancel"), false)
                    .clicked()
                {
                    app.actions.push(Action::CloseDialog);
                }
            });
        });
        return;
    }

    let max_body = (ui.available_height() - 52.0).max(0.0);
    egui::ScrollArea::vertical()
        .id_salt("sticker-maker-body")
        .max_height(max_body)
        .min_scrolled_height(0.0)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let maker_view = MAKER_VIEW.min((ui.available_height() - 120.0).max(180.0));
            let (area, response) =
                ui.allocate_exact_size(vec2(ui.available_width(), maker_view), Sense::drag());
            let response = if draft.converting {
                response.on_hover_cursor(egui::CursorIcon::NotAllowed)
            } else {
                response
            };
            let scale =
                (area.width() / draft.width as f32).min(area.height() / draft.height as f32);
            let picture = egui::Rect::from_center_size(
                area.center(),
                vec2(draft.width as f32 * scale, draft.height as f32 * scale),
            );
            if response.dragged() && !draft.converting && scale > 0.0 {
                let delta = response.drag_delta() / scale;
                draft.crop = draft.crop.moved(
                    delta.x.round() as i64,
                    delta.y.round() as i64,
                    draft.width,
                    draft.height,
                );
            }
            if ui.is_rect_visible(area) {
                ui.painter()
                    .rect_filled(area, CornerRadius::same(theme::RADIUS), palette.surface);
                super::widgets::file_image(ui, &draft.preview)
                    .fit_to_exact_size(picture.size())
                    .paint_at(ui, picture);
                let crop = egui::Rect::from_min_size(
                    picture.min + vec2(draft.crop.x as f32, draft.crop.y as f32) * scale,
                    egui::Vec2::splat(draft.crop.side as f32 * scale),
                );
                let shade = palette.shadow.gamma_multiply(1.6);
                for outside in [
                    egui::Rect::from_min_max(picture.min, pos2(picture.max.x, crop.min.y)),
                    egui::Rect::from_min_max(pos2(picture.min.x, crop.max.y), picture.max),
                    egui::Rect::from_min_max(
                        pos2(picture.min.x, crop.min.y),
                        pos2(crop.min.x, crop.max.y),
                    ),
                    egui::Rect::from_min_max(
                        pos2(crop.max.x, crop.min.y),
                        pos2(picture.max.x, crop.max.y),
                    ),
                ] {
                    if outside.is_positive() {
                        ui.painter().rect_filled(outside, 0.0, shade);
                    }
                }
                ui.painter().rect_stroke(
                    crop,
                    0.0,
                    Stroke::new(2.0, egui::Color32::WHITE),
                    egui::StrokeKind::Inside,
                );
            }
            let _ = response.on_hover_cursor(if draft.converting {
                egui::CursorIcon::NotAllowed
            } else {
                egui::CursorIcon::Grab
            });

            let largest = draft.width.min(draft.height).max(1);
            let smallest = (largest / 8).max(1);
            let mut side = draft.crop.side;
            ui.horizontal(|ui| {
                theme::text(
                    ui,
                    crate::i18n::gettext(locale, "Size"),
                    theme::regular(13.0),
                    palette.secondary,
                );
                ui.spacing_mut().slider_width = ui.available_width() - 8.0;
                ui.add_enabled(
                    !draft.converting,
                    egui::Slider::new(&mut side, smallest..=largest).show_value(false),
                );
            });
            if side != draft.crop.side {
                draft.crop = draft.crop.resized(side, draft.width, draft.height);
            }

            if draft.kind == crate::model::StickerSourceKind::Video
                && let Some(duration) = draft.duration_secs
            {
                ui.add_space(4.0);
                let max_start = (duration - 0.5).max(0.0);
                let mut start_changed = false;
                let mut start_dragging = false;
                let mut start_drag_stopped = false;
                ui.horizontal(|ui| {
                    theme::text(
                        ui,
                        crate::i18n::gettext(locale, "Start"),
                        theme::regular(13.0),
                        palette.secondary,
                    );
                    ui.spacing_mut().slider_width = ui.available_width() - 8.0;
                    let response = ui.add_enabled(
                        !draft.converting,
                        egui::Slider::new(&mut draft.trim_start, 0.0..=max_start)
                            .suffix(" s")
                            .clamping(egui::SliderClamping::Always),
                    );
                    start_changed = response.changed();
                    start_dragging = response.dragged();
                    start_drag_stopped = response.drag_stopped();
                });
                let preview_pending_id = sticker_preview_pending_id(&draft.source);
                let mut pending_start: Option<f32> = ui
                    .ctx()
                    .data(|d| d.get_temp::<Option<f32>>(preview_pending_id))
                    .flatten();
                let mut pending_due: Option<f64> = ui
                    .ctx()
                    .data(|d| d.get_temp::<Option<f64>>(preview_pending_id.with("due")))
                    .flatten();
                let now = ui.input(|i| i.time);
                let mismatch = (draft.trim_start - draft.preview_start).abs() > 0.01;
                if draft.converting || !mismatch {
                    pending_start = None;
                    pending_due = None;
                } else if start_drag_stopped {
                    // Render the released position immediately.
                    pending_start = Some(draft.trim_start);
                    pending_due = Some(0.0);
                } else if start_dragging {
                    // Wait for release; drag_stopped will schedule the final frame.
                    pending_start = None;
                    pending_due = None;
                } else if start_changed {
                    // Debounce non-drag edits and keep only the latest start.
                    pending_start = Some(draft.trim_start);
                    pending_due = Some(now + 0.25);
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(260));
                } else if let Some(due) = pending_due
                    && now < due
                {
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_secs_f64(
                            (due - now).max(0.0),
                        ));
                }
                if let (Some(start), Some(due)) = (pending_start, pending_due)
                    && !draft.converting
                    && (start - draft.preview_start).abs() > 0.01
                    && (start_drag_stopped || (!start_dragging && now >= due))
                {
                    app.actions.push(Action::RenderStickerVideoPreview(start));
                    pending_start = None;
                    pending_due = None;
                }
                ui.ctx().data_mut(|d| {
                    d.insert_temp(preview_pending_id, pending_start);
                    d.insert_temp(preview_pending_id.with("due"), pending_due);
                });
                let remaining = (duration - draft.trim_start).max(0.5);
                let max_len = if draft.include_audio && draft.has_audio {
                    60.0f32.min(remaining)
                } else {
                    6.0f32.min(remaining)
                };
                draft.trim_duration = draft.trim_duration.clamp(0.5, max_len);
                ui.horizontal(|ui| {
                    theme::text(
                        ui,
                        crate::i18n::gettext(locale, "Length"),
                        theme::regular(13.0),
                        palette.secondary,
                    );
                    ui.spacing_mut().slider_width = ui.available_width() - 8.0;
                    ui.add_enabled(
                        !draft.converting,
                        egui::Slider::new(&mut draft.trim_duration, 0.5..=max_len)
                            .suffix(" s")
                            .clamping(egui::SliderClamping::Always),
                    );
                });
                if draft.has_audio {
                    ui.horizontal(|ui| {
                        ui.add_enabled_ui(!draft.converting, |ui| {
                            super::widgets::switch(ui, &mut draft.include_audio);
                        });
                        theme::text(
                            ui,
                            crate::i18n::gettext(locale, "Include sound"),
                            theme::regular(13.0),
                            palette.text,
                        );
                    });
                    if draft.include_audio {
                        ui.horizontal(|ui| {
                            theme::text(
                                ui,
                                crate::i18n::gettext(locale, "Sound length"),
                                theme::regular(13.0),
                                palette.secondary,
                            );
                            ui.spacing_mut().slider_width = ui.available_width() - 8.0;
                            draft.audio_duration =
                                draft.audio_duration.clamp(0.5, 60.0f32.min(remaining));
                            ui.add_enabled(
                                !draft.converting,
                                egui::Slider::new(
                                    &mut draft.audio_duration,
                                    0.5..=60.0f32.min(remaining),
                                )
                                .suffix(" s")
                                .clamping(egui::SliderClamping::Always),
                            );
                        });
                    }
                }
            }

            if draft.transparent {
                ui.horizontal(|ui| {
                    ui.add_enabled_ui(!draft.converting, |ui| {
                        super::widgets::switch(ui, &mut draft.keep_transparent);
                    });
                    theme::text(
                        ui,
                        crate::i18n::gettext(locale, "Keep the transparent background"),
                        theme::regular(13.0),
                        palette.text,
                    );
                });
            }

            Frame::new()
                .fill(palette.surface)
                .corner_radius(CornerRadius::same(theme::RADIUS))
                .inner_margin(Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    let hint =
                        crate::i18n::gettext(locale, "Emojis that describe it, like 😂 or ❤️");
                    ui.add_enabled(
                        !draft.converting,
                        super::widgets::one_line(&mut draft.emojis)
                            .id(egui::Id::unique("sticker-maker-emojis"))
                            .bidi_hint_text(
                                ui,
                                egui::RichText::new(&*hint)
                                    .color(palette.dim)
                                    .font(theme::regular(13.0)),
                                theme::regular(13.0),
                            )
                            .font(theme::regular(13.0))
                            .text_color(palette.text)
                            .frame(Frame::NONE)
                            .desired_width(f32::INFINITY),
                    )
                    .bidi_hint(&hint);
                });

            if let Some(error) = &draft.error {
                ui.add_space(4.0);
                theme::text(ui, error.clone(), theme::regular(12.0), palette.danger);
            }
        });

    let converting = draft.converting;
    app.sticker_draft = Some(draft);
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.with_layout(super::mirror::from_end(ui, Align::Center), |ui| {
            let label = if converting {
                crate::i18n::gettext(locale, "Creating…")
            } else {
                crate::i18n::gettext(locale, "Create sticker")
            };
            if theme::pill_button(ui, &palette, &label, !converting).clicked() && !converting {
                app.actions.push(Action::CreateSticker);
            }
            if theme::pill_button(ui, &palette, &crate::i18n::gettext(locale, "Cancel"), false)
                .clicked()
            {
                app.actions.push(Action::CloseDialog);
            }
        });
    });
}

fn confirm_start_over(app: &mut App, ui: &mut egui::Ui) {
    let locale = app.locale;
    confirm_destructive(
        app,
        ui,
        &crate::i18n::gettext(locale, "Start over?"),
        &[
            &crate::i18n::gettext(
                locale,
                "ZapFast keeps your unreadable archive as a separate file, creates a new one, and asks you to link again. Linking again brings back recent history from your phone. Afterwards, remove the old ZapFast entry under Linked devices on your phone.",
            ),
            &crate::i18n::gettext(
                locale,
                "If you can restore the original keyring instead, choose Cancel and Try again: nothing is lost that way.",
            ),
        ],
        &crate::i18n::gettext(locale, "Start over"),
        [Action::StartOverArchive],
    );
}

/// Formats localized deletion guidance for direct or selected messages and the chosen scope.
fn deletion_body(locale: crate::i18n::Locale, for_everyone: bool, count: Option<usize>) -> String {
    match (for_everyone, count) {
        (false, None) => crate::i18n::gettext(locale, "This removes the message from your phone and linked devices. Other people keep their copy. Connect to WhatsApp to delete it. This cannot be undone.").into_owned(),
        (true, None) => crate::i18n::gettext(locale, "Everyone in this chat will see \"This message was deleted\" instead. It cannot be undone.").into_owned(),
        (false, Some(_)) => crate::i18n::gettext(locale, "This removes these messages from your phone and linked devices. Other people keep their copy. Connect to WhatsApp to delete them. This cannot be undone.").into_owned(),
        (true, Some(count)) => crate::i18n::ngettext(locale, "Everyone in this chat will see \"This message was deleted\" in place of the selected message. This cannot be undone.", "Everyone in this chat will see \"This message was deleted\" in place of the selected messages. This cannot be undone.", count as u32).into_owned(),
    }
}

/// Confirms deleting one message. Enter is deliberately not bound here: a
/// stray keypress must not destroy a message.
fn confirm_delete_message(
    app: &mut App,
    ui: &mut egui::Ui,
    chat: &str,
    id: &str,
    for_everyone: bool,
) {
    confirm_delete_messages(app, ui, chat, &[id.to_owned()], for_everyone, false);
}

/// Confirms deleting messages, one or the whole selection, and queues one
/// deletion per message in the chosen scope. A confirmed selection ends.
fn confirm_delete_messages(
    app: &mut App,
    ui: &mut egui::Ui,
    chat: &str,
    ids: &[String],
    for_everyone: bool,
    selection: bool,
) {
    let locale = app.locale;
    let heading = if for_everyone {
        crate::i18n::gettext(locale, "Delete for everyone?")
    } else {
        crate::i18n::gettext(locale, "Delete for me?")
    };
    let body = deletion_body(locale, for_everyone, selection.then_some(ids.len()));
    let count = selected_message_count(locale, ids.len());
    let paragraphs: Vec<&str> = if selection && !ids.is_empty() {
        vec![&count, &body]
    } else {
        vec![&body]
    };
    let mut actions: Vec<Action> = ids
        .iter()
        .map(|id| {
            let (chat, id) = (chat.to_owned(), id.clone());
            if for_everyone {
                Action::DeleteForEveryone { chat, id }
            } else {
                Action::DeleteForMe { chat, id }
            }
        })
        .collect();
    if selection {
        actions.push(Action::CancelSelection);
    }
    confirm_destructive(
        app,
        ui,
        &heading,
        &paragraphs,
        &crate::i18n::gettext(locale, "Delete"),
        actions,
    );
}

fn confirm_remove_sticker_pack(
    app: &mut App,
    ui: &mut egui::Ui,
    name: &str,
    dir: std::path::PathBuf,
) {
    let locale = app.locale;
    let body = crate::i18n::gettext(
        locale,
        "This deletes \"{name}\" and its stickers from this computer. To use it again, import it again.",
    )
    .replace("{name}", name);
    confirm_destructive(
        app,
        ui,
        &crate::i18n::gettext(locale, "Remove sticker pack?"),
        &[&body],
        &crate::i18n::gettext(locale, "Remove"),
        [Action::DeleteStickerPack(dir)],
    );
}

fn confirm_unlink(app: &mut App, ui: &mut egui::Ui) {
    let locale = app.locale;
    confirm_destructive(
        app,
        ui,
        &crate::i18n::gettext(locale, "Unlink this computer?"),
        &[&crate::i18n::gettext(
            locale,
            "This removes the device from WhatsApp and deletes the chats stored here. You can link again with a new code.",
        )],
        &crate::i18n::gettext(locale, "Unlink"),
        [Action::Unlink],
    );
}

fn confirm_clear_call_log(app: &mut App, ui: &mut egui::Ui, id: crate::model::AccountId) {
    let locale = app.locale;
    confirm_destructive(
        app,
        ui,
        &crate::i18n::gettext(locale, "Clear call history?"),
        &[&crate::i18n::gettext(
            locale,
            "This clears all calls for this account from the Calls list on this computer. Call entries in chats and the history on your phone stay. New calls will appear here.",
        )],
        &crate::i18n::gettext(locale, "Clear"),
        [Action::ClearCallLog(id)],
    );
}

fn confirm_clear_media(app: &mut App, ui: &mut egui::Ui, id: crate::model::AccountId) {
    let locale = app.locale;
    let account = app
        .accounts
        .iter()
        .find(|account| account.id == id)
        .map(|account| account.display_label(locale))
        .unwrap_or_default();
    confirm_destructive(
        app,
        ui,
        &crate::i18n::gettext(locale, "Clear the media cache?"),
        &[
            &crate::i18n::gettext(
                locale,
                "This deletes the photos, videos, stickers and files {account} downloaded to this computer. Messages stay, and attachments download again when you open them, while WhatsApp still has them.",
            )
            .replace("{account}", &account),
            &crate::i18n::gettext(
                locale,
                "Files in a download folder you chose are kept.",
            ),
        ],
        &crate::i18n::gettext(locale, "Clear"),
        [Action::ClearMediaCache(id)],
    );
}

fn confirm_remove(app: &mut App, ui: &mut egui::Ui, id: crate::model::AccountId) {
    let locale = app.locale;
    confirm_destructive(
        app,
        ui,
        &crate::i18n::gettext(locale, "Remove this account?"),
        &[&crate::i18n::gettext(
            locale,
            "This unlinks the number on this computer and deletes its local chats. Other accounts stay.",
        )],
        &crate::i18n::gettext(locale, "Remove"),
        [Action::RemoveAccount(id)],
    );
}

/// A confirmation for a destructive or sensitive action: the question, its
/// consequences (the first paragraph in the text colour, any after it as a smaller
/// note), then Cancel and a red button that queues `action` and closes the
/// dialog. Callers pass translated text. Enter is deliberately not bound: a
/// stray keypress must not destroy anything.
pub(super) fn confirm_destructive(
    app: &mut App,
    ui: &mut egui::Ui,
    heading: &str,
    body: &[&str],
    button: &str,
    actions: impl IntoIterator<Item = Action>,
) {
    let palette = app.palette;
    title(ui, app, heading);
    for (index, paragraph) in body.iter().enumerate() {
        let (font, colour) = if index == 0 {
            (theme::regular(13.5), palette.text)
        } else {
            (theme::regular(13.0), palette.secondary)
        };
        theme::paragraph(ui, *paragraph, font, colour);
    }
    ui.add_space(10.0);
    let cancel = crate::i18n::gettext(app.locale, "Cancel");
    ui.horizontal(|ui| {
        ui.with_layout(super::mirror::from_end(ui, Align::Center), |ui| {
            let enabled = !matches!(app.dialog, Some(Dialog::ConfirmBlock { .. }))
                || (app.is_connected() && app.blocklist.editable());
            if ui
                .add_enabled_ui(enabled, |ui| danger_button(ui, app, button))
                .inner
                .clicked()
            {
                app.actions.extend(actions);
                app.actions.push(Action::CloseDialog);
            }
            if theme::pill_button(ui, &palette, &cancel, false).clicked() {
                app.actions.push(Action::CloseDialog);
            }
        });
    });
}

/// Asks before deleting a saved contact, which also leaves the phone.
fn confirm_remove_contact(app: &mut App, ui: &mut egui::Ui, id: &str) {
    let locale = app.locale;
    let heading = crate::i18n::gettext(locale, "Delete contact?");
    let body = crate::i18n::gettext(
        locale,
        "{name} is removed from your contacts here and on your phone. The chat stays.",
    )
    .replace("{name}", &app.chat_title_of(id));
    let button = crate::i18n::gettext(locale, "Delete");
    confirm_destructive(
        app,
        ui,
        &heading,
        &[&body],
        &button,
        [Action::RemoveContact(id.to_owned())],
    );
}

/// Asks before revoking a group's invite link: everyone holding the old
/// one loses the way in.
fn confirm_reset_invite_link(app: &mut App, ui: &mut egui::Ui, chat: &str) {
    let palette = app.palette;
    let locale = app.locale;
    title(
        ui,
        app,
        crate::i18n::gettext(locale, "Reset the invite link?").as_ref(),
    );
    theme::paragraph(
        ui,
        crate::i18n::gettext(
            locale,
            "The current link will stop working, and nobody can join with it any more. A new link replaces it.",
        ),
        theme::regular(13.5),
        palette.text,
    );
    ui.add_space(10.0);
    confirm_buttons(
        app,
        ui,
        crate::i18n::gettext(locale, "Reset link").as_ref(),
        Action::ResetInviteLink(chat.to_owned()),
    );
}

/// What a call says while a proxy is set, before it is placed, before a
/// call link is joined, and while it rings. The literal stays inside
/// `gettext` so the catalogs pick it up.
pub(crate) fn proxy_skipped_by_calls(locale: crate::i18n::Locale) -> String {
    crate::i18n::gettext(
        locale,
        "Calls don't use your proxy. WhatsApp's call servers will see this computer's address.",
    )
    .into_owned()
}

/// Asks before a call while a proxy is set: the call's audio and video go
/// around it, straight to WhatsApp's call servers.
fn confirm_call_without_proxy(
    app: &mut App,
    ui: &mut egui::Ui,
    chat: crate::model::ChatId,
    video: bool,
    proxy: crate::proxy::CallProxyKey,
) {
    let palette = app.palette;
    let locale = app.locale;
    title(
        ui,
        app,
        crate::i18n::gettext(locale, "Call without the proxy?").as_ref(),
    );
    theme::paragraph(
        ui,
        proxy_skipped_by_calls(locale),
        theme::regular(13.5),
        palette.text,
    );
    ui.add_space(10.0);
    confirm_buttons(
        app,
        ui,
        crate::i18n::gettext(locale, "Call anyway").as_ref(),
        Action::CallWithoutProxy { chat, video, proxy },
    );
}

/// Asks before joining a call link: the message, button or preview that
/// held it may have said anything, and joining turns on the microphone.
/// While a proxy is set it says the call goes around it too, so a link
/// asks once.
fn confirm_join_call_link(
    app: &mut App,
    ui: &mut egui::Ui,
    token: String,
    video: bool,
    proxy: Option<crate::proxy::CallProxyKey>,
) {
    let palette = app.palette;
    let locale = app.locale;
    title(
        ui,
        app,
        crate::i18n::gettext(locale, "Join the call?").as_ref(),
    );
    let said = if video {
        crate::i18n::gettext(
            locale,
            "This link joins a video call. Your microphone and camera turn on as you join.",
        )
    } else {
        crate::i18n::gettext(
            locale,
            "This link joins a voice call. Your microphone turns on as you join.",
        )
    };
    theme::paragraph(ui, said, theme::regular(13.5), palette.text);
    if proxy.is_some() {
        ui.add_space(4.0);
        theme::paragraph(
            ui,
            proxy_skipped_by_calls(locale),
            theme::regular(13.5),
            palette.text,
        );
    }
    ui.add_space(10.0);
    confirm_buttons(
        app,
        ui,
        crate::i18n::gettext(locale, "Join").as_ref(),
        Action::JoinCallLink {
            token,
            video,
            proxy,
        },
    );
}

/// Asks before removing someone from a group.
fn confirm_remove_member(app: &mut App, ui: &mut egui::Ui, chat: &str, member: &str) {
    let palette = app.palette;
    let locale = app.locale;
    let name = app.display_name(member);
    let group = app
        .chat(chat)
        .map(|chat| app.chat_title(chat))
        .unwrap_or_default();
    title(
        ui,
        app,
        crate::i18n::gettext(locale, "Remove from the group?").as_ref(),
    );
    theme::paragraph(
        ui,
        crate::i18n::fill(
            &crate::i18n::gettext(
                locale,
                "{name} will no longer receive messages from {group}. You can add them again later.",
            ),
            &[("name", &name), ("group", &group)],
        ),
        theme::regular(13.5),
        palette.text,
    );
    ui.add_space(10.0);
    confirm_buttons(
        app,
        ui,
        crate::i18n::gettext(locale, "Remove").as_ref(),
        Action::ChangeGroupMember {
            chat: chat.to_owned(),
            member: member.to_owned(),
            change: crate::group_admin::MemberChange::Remove,
        },
    );
}

/// A destructive button and Cancel, at the right.
fn confirm_buttons(app: &mut App, ui: &mut egui::Ui, label: &str, action: Action) {
    let palette = app.palette;
    let cancel = crate::i18n::gettext(app.locale, "Cancel");
    ui.horizontal(|ui| {
        ui.with_layout(super::mirror::from_end(ui, Align::Center), |ui| {
            if danger_button(ui, app, label).clicked() {
                app.actions.push(action);
            }
            if theme::pill_button(ui, &palette, cancel.as_ref(), false).clicked() {
                app.actions.push(Action::CloseDialog);
            }
        });
    });
}

fn confirm_leave_group(app: &mut App, ui: &mut egui::Ui, id: &str) {
    let palette = app.palette;
    let chat = app.chat(id);
    let archived = chat.is_some_and(|chat| chat.archived);
    let channel = chat.is_some_and(crate::model::Chat::is_channel);
    let locale = app.locale;
    let question = if channel {
        crate::i18n::gettext(locale, "Leave this channel?")
    } else {
        crate::i18n::gettext(locale, "Leave this group?")
    };
    title(ui, app, question.as_ref());
    theme::paragraph(
        ui,
        crate::i18n::gettext(
            locale,
            "You will not receive new messages. The local history stays on this computer.",
        ),
        theme::regular(13.5),
        palette.text,
    );
    ui.add_space(10.0);
    let leave_label = if channel {
        crate::i18n::gettext(locale, "Leave channel")
    } else {
        crate::i18n::gettext(locale, "Leave group")
    };
    if danger_button(ui, app, leave_label.as_ref()).clicked() {
        app.actions.push(Action::LeaveGroup {
            chat: id.to_owned(),
            archive: false,
        });
    }
    if !archived {
        ui.add_space(4.0);
        let archive_label = if channel {
            crate::i18n::gettext(locale, "Leave channel and archive")
        } else {
            crate::i18n::gettext(locale, "Leave group and archive")
        };
        if theme::pill_button(ui, &palette, archive_label.as_ref(), false).clicked() {
            app.actions.push(Action::LeaveGroup {
                chat: id.to_owned(),
                archive: true,
            });
        }
    }
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.with_layout(super::mirror::from_end(ui, Align::Center), |ui| {
            if theme::pill_button(
                ui,
                &palette,
                crate::i18n::gettext(locale, "Cancel").as_ref(),
                false,
            )
            .clicked()
            {
                app.actions.push(Action::CloseDialog);
            }
        });
    });
}

fn pair_with_phone(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    title(
        ui,
        app,
        &crate::i18n::gettext(app.locale, "Link with a phone number"),
    );
    theme::paragraph(
        ui,
        crate::i18n::gettext(
            app.locale,
            "Enter the WhatsApp phone number with its country code. Do not include a plus sign or leading zero. You will get a code to enter on the phone.",
        ),
        theme::regular(13.0),
        palette.secondary,
    );
    ui.add_space(4.0);
    let id = egui::Id::unique("pair-phone");
    let submit = ui.memory(|memory| memory.has_focus(id))
        && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
    let field = Frame::new()
        .fill(palette.surface)
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                // Set the row height from the field instead of the shorter label.
                ui.set_min_height(
                    ui.ctx()
                        .fonts_mut(|fonts| fonts.row_height(&theme::regular(16.0)))
                        + 4.0,
                );
                theme::text(ui, "+", theme::semibold(16.0), palette.secondary);
                let response = ui.add(
                    super::widgets::one_line(&mut app.pair_phone)
                        .id(id)
                        .bidi_hint_text(
                            ui,
                            egui::RichText::new("15551234567")
                                .color(palette.dim)
                                .font(theme::regular(16.0)),
                            theme::regular(16.0),
                        )
                        .font(theme::regular(16.0))
                        .text_color(palette.text)
                        .frame(egui::Frame::NONE)
                        .desired_width(f32::INFINITY),
                );
                if !response.has_focus() && app.pair_phone.is_empty() {
                    response.request_focus();
                }
            });
        });
    theme::focus_outline(ui, id, field.response.rect, f32::from(theme::RADIUS));
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.with_layout(super::mirror::from_end(ui, Align::Center), |ui| {
            let ready = app.pair_phone.chars().filter(char::is_ascii_digit).count() >= 7;
            // Stay the main action, but look and read as unavailable until
            // the number is long enough.
            let hint = crate::i18n::gettext(
                app.locale,
                "Enter the whole number, starting with the country code",
            );
            let get_code = ui
                .add_enabled_ui(ready, |ui| {
                    theme::pill_button(
                        ui,
                        &palette,
                        &crate::i18n::gettext(app.locale, "Get a code"),
                        true,
                    )
                    .bidi_disabled_hover_text(hint)
                })
                .inner;
            if (get_code.clicked() || submit) && ready {
                app.actions
                    .push(Action::PairWithPhone(app.pair_phone.clone()));
            }
            if theme::pill_button(
                ui,
                &palette,
                &crate::i18n::gettext(app.locale, "Cancel"),
                false,
            )
            .clicked()
            {
                app.actions.push(Action::CloseDialog);
            }
        });
    });
}

fn new_contact(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    title(ui, app, &crate::i18n::gettext(app.locale, "New contact"));
    theme::paragraph(
        ui,
        crate::i18n::gettext(
            app.locale,
            "Enter a phone number with its country code. Add a name to save the contact, or leave it blank to message the number without saving it. WhatsApp uses the first name as the display name.",
        ),
        theme::regular(13.0),
        palette.secondary,
    );
    ui.add_space(4.0);
    let boxed = |ui: &mut egui::Ui, inner: &mut dyn FnMut(&mut egui::Ui) -> egui::Response| {
        let field = Frame::new()
            .fill(palette.surface)
            .corner_radius(CornerRadius::same(theme::RADIUS))
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.set_min_height(
                        ui.ctx()
                            .fonts_mut(|fonts| fonts.row_height(&theme::regular(16.0)))
                            + 4.0,
                    );
                    inner(ui)
                })
                .inner
            });
        theme::focus_outline(
            ui,
            field.inner.id,
            field.response.rect,
            f32::from(theme::RADIUS),
        );
        field.inner
    };
    macro_rules! edit {
        ($ui:expr, $buffer:expr, $salt:literal, $hint:expr, $width:expr) => {
            super::widgets::one_line($buffer)
                .id(egui::Id::unique($salt))
                .bidi_hint_text(
                    $ui,
                    egui::RichText::new($hint)
                        .color(palette.dim)
                        .font(theme::regular(16.0)),
                    theme::regular(16.0),
                )
                .font(theme::regular(16.0))
                .text_color(palette.text)
                .frame(egui::Frame::NONE)
                .desired_width($width)
        };
    }
    let phone_empty = app.new_contact_phone.is_empty();
    let phone_field = boxed(ui, &mut |ui| {
        let response = ui.add(edit!(
            ui,
            &mut app.new_contact_phone,
            "new-contact-phone",
            "+1 555 123 4567",
            f32::INFINITY
        ));
        if !response.has_focus() && phone_empty {
            response.request_focus();
        }
        response
    });
    ui.add_space(4.0);
    let first_name_hint = crate::i18n::gettext(app.locale, "First name");
    let surname_hint = crate::i18n::gettext(app.locale, "Surname");
    let (first_field, last_field) = ui
        .horizontal(|ui| {
            let half = (ui.available_width() - ui.spacing().item_spacing.x) / 2.0 - 24.0;
            let format = egui::TextFormat::simple(theme::regular(16.0), palette.text);
            let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, _: f32| {
                crate::bidi::layout_field(ui, text.as_str(), &format)
            };
            let first_align = if crate::bidi::base_rtl(&app.new_contact_name) {
                Align::RIGHT
            } else {
                Align::LEFT
            };
            let last_align = if crate::bidi::base_rtl(&app.new_contact_last) {
                Align::RIGHT
            } else {
                Align::LEFT
            };
            let first = boxed(ui, &mut |ui| {
                ui.add(
                    edit!(
                        ui,
                        &mut app.new_contact_name,
                        "new-contact-first",
                        first_name_hint.as_ref(),
                        half
                    )
                    .align(egui::Align2([first_align, egui::Align::Center]))
                    .layouter(&mut layouter),
                )
                .bidi_hint(&first_name_hint)
            });
            let last = boxed(ui, &mut |ui| {
                ui.add(
                    edit!(
                        ui,
                        &mut app.new_contact_last,
                        "new-contact-last",
                        surname_hint.as_ref(),
                        half
                    )
                    .align(egui::Align2([last_align, egui::Align::Center]))
                    .layouter(&mut layouter),
                )
                .bidi_hint(&surname_hint)
            });
            (first, last)
        })
        .inner;
    // A leading plus, spaces, hyphens and brackets are formatting; anything
    // else (an extension, a letter) would change the number, so it is refused.
    let digits =
        crate::util::international_phone_with_default(&app.new_contact_phone, app.home_region())
            .unwrap_or_default();
    let ready = !digits.is_empty() && !app.new_contact_pending;
    let named = !app.new_contact_name.trim().is_empty() || !app.new_contact_last.trim().is_empty();
    let submitted =
        (phone_field.lost_focus() || first_field.lost_focus() || last_field.lost_focus())
            && ui.input(|input| input.key_pressed(egui::Key::Enter));
    ui.add_space(4.0);
    // As on the phone, each contact chooses; the choice starts the next one.
    let to_phone = crate::i18n::gettext(app.locale, "Also save to your phone's contacts");
    super::mirror::in_place(ui, |ui| {
        ui.add_enabled(
            named,
            egui::Checkbox::new(&mut app.new_contact_to_phone, crate::bidi::atom(&*to_phone)),
        )
    })
    .bidi_name(&to_phone);
    let to_phone = Some(app.new_contact_to_phone);
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if app.new_contact_pending {
            theme::spinner(ui, 16.0, palette.accent);
            theme::text(
                ui,
                crate::i18n::gettext(app.locale, "Checking the number…"),
                theme::regular(12.5),
                palette.secondary,
            );
        }
        ui.with_layout(super::mirror::from_end(ui, Align::Center), |ui| {
            let (save, message) = ui
                .add_enabled_ui(ready, |ui| {
                    let hint = if app.new_contact_pending {
                        crate::i18n::gettext(app.locale, "Checking the number…")
                    } else {
                        crate::i18n::gettext(
                            app.locale,
                            "Enter a phone number with its country code, using only digits, spaces, hyphens and brackets",
                        )
                    };
                    let save = theme::pill_button(
                        ui,
                        &palette,
                        &crate::i18n::gettext(app.locale, "Save contact"),
                        named,
                    )
                    .bidi_disabled_hover_text(hint.as_ref())
                    .clicked();
                    let message = theme::pill_button(
                        ui,
                        &palette,
                        &crate::i18n::gettext(app.locale, "Message"),
                        !named,
                    )
                    .bidi_disabled_hover_text(hint.as_ref())
                    .clicked();
                    (save, message)
                })
                .inner;
            if theme::pill_button(
                ui,
                &palette,
                &crate::i18n::gettext(app.locale, "Cancel"),
                false,
            )
            .clicked()
            {
                app.actions.push(Action::CloseDialog);
            }
            // Enter saves a named contact or opens an unnamed chat.
            if ready && (save || (submitted && named)) {
                app.actions.push(Action::NewContact {
                    phone: app.new_contact_phone.clone(),
                    first: app.new_contact_name.trim().to_owned(),
                    last: app.new_contact_last.trim().to_owned(),
                    to_phone,
                });
            } else if ready && (message || submitted) {
                app.actions.push(Action::NewContact {
                    phone: app.new_contact_phone.clone(),
                    first: String::new(),
                    last: String::new(),
                    to_phone: None,
                });
            }
        });
    });
}

/// The disappearing-message timer line, centred under a chat's photo with the
/// same timer icon as the chat list badge, and what it drew.
///
/// The row is measured and centred by hand: a nested centred container claims
/// the column's whole height in egui. The text is cut to what is left beside
/// the icon, so a long translation cannot widen the dialog, and the horizontal
/// item spacing is cleared because egui adds it on top of `gap`, which would
/// otherwise make the row wider than the budget it was measured against.
pub(super) fn disappearing_timer_row(
    ui: &mut egui::Ui,
    palette: &theme::Palette,
    text: &str,
) -> TimerRow {
    const ICON: f32 = 12.0;
    const GAP: f32 = 5.0;
    let font = theme::regular(12.5);
    let line = super::widgets::line(
        ui,
        text,
        font,
        palette.secondary,
        (ui.available_width() - ICON - GAP).max(0.0),
        1,
    );
    let height = line.size().y;
    let mut drawn = TimerRow {
        text: text.to_owned(),
        rect: Rect::NOTHING,
    };
    // The icon leads, on the right in a mirrored interface.
    let rtl = super::mirror::rtl(ui.ctx());
    super::mirror::horizontal(ui, rtl, |ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(((ui.available_width() - ICON - GAP - line.size().x) / 2.0).max(0.0));
        let (slot, _) = ui.allocate_exact_size(vec2(ICON, height), Sense::hover());
        let icon = Rect::from_center_size(slot.center(), vec2(ICON, ICON));
        theme::paint_icon(ui, Icon::Timer, icon, ICON, palette.secondary);
        ui.add_space(GAP);
        let (slot, _) = ui.allocate_exact_size(line.size(), Sense::hover());
        line.paint(ui, slot.min, palette.secondary);
        drawn.rect = icon.union(slot);
    });
    drawn
}

/// Where the disappearing-message timer row was drawn, for tests: what it
/// said and where it landed, and nothing at all when no row was drawn.
pub fn disappearing_timer_id() -> egui::Id {
    egui::Id::unique("disappearing-timer")
}

/// The timer row as drawn, for tests.
#[derive(Clone, Debug)]
pub struct TimerRow {
    pub text: String,
    pub rect: egui::Rect,
}

/// A filled button for a destructive action.
pub(super) fn danger_button(ui: &mut egui::Ui, app: &mut App, label: &str) -> egui::Response {
    let palette = app.palette;
    let galley = ui.painter().bidi_layout_no_wrap(
        label.to_owned(),
        theme::semibold(13.0),
        egui::Color32::WHITE,
    );
    let size = galley.size() + egui::vec2(36.0, 16.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    // Announced like every other button: AccessKit reads its label. In a
    // dialog egui's own Tab order reaches it; in the info panel the caller
    // puts it in the main cycle.
    theme::reveal_focus(&response);
    theme::focus_outline(ui, response.id, rect, rect.height() / 2.0);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    if ui.is_rect_visible(rect) {
        let fill = if response.hovered() {
            palette.danger.gamma_multiply(0.85)
        } else {
            palette.danger
        };
        ui.painter().rect_filled(rect, rect.height() / 2.0, fill);
        ui.painter().galley(
            rect.center() - galley.size() / 2.0,
            galley,
            egui::Color32::WHITE,
        );
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

#[cfg(test)]
mod tests {
    /// An app over a temporary home the caller keeps alive for the test.
    fn forward_app() -> (tempfile::TempDir, crate::app::App) {
        let root = tempfile::tempdir().unwrap();
        let app = crate::app::App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        (root, app)
    }

    #[test]
    fn forward_search_reuses_unsaved_phone_titles() {
        let (_root, app) = forward_app();
        let chat = crate::model::Chat::new("5511999990000@s.whatsapp.net".into(), String::new());
        // An empty query matches without building the title.
        assert!(super::forward_matches(&app, &chat, "", ""));
        assert!(app.forward_titles.borrow().is_empty());
        // The first search builds the title once and keeps it.
        let title = super::forward_title(&app, &chat);
        assert!(!super::forward_matches(&app, &chat, &title, "alice"));
        assert_eq!(app.forward_titles.borrow()[&chat.id], app.chat_title(&chat));
        // The number alone still finds the chat.
        assert!(super::forward_matches(&app, &chat, &title, "5511"));
    }

    /// Frame cost of the forward dialog over an account the size of a busy
    /// phone: `cargo test --release forward_dialog_frame_cost -- --ignored --nocapture`.
    #[test]
    #[ignore = "benchmark"]
    fn forward_dialog_frame_cost() {
        use crate::model::{Chat, Dialog};
        let (_root, mut app) = forward_app();
        let named = 1500;
        for index in 0..named {
            let mut chat = Chat::new(
                format!("5527{index:09}@s.whatsapp.net"),
                format!("Contato Simões {index}"),
            );
            chat.last_activity = index;
            app.chats.push(chat);
        }
        // The two newest named chats, the rows the warm phase hovers and
        // selects between.
        let row_ids = [named - 1, named - 2].map(|index| format!("5527{index:09}@s.whatsapp.net"));
        // More unsaved numbers than util::phone can cache.
        for index in 0..5000 {
            app.chats.push(Chat::new(
                format!("55119{index:08}@s.whatsapp.net"),
                String::new(),
            ));
        }
        for index in 0..500 {
            let name = if index % 5 == 0 {
                String::new()
            } else {
                format!("Grupo 🚗 {index}")
            };
            let mut chat = Chat::new(format!("1203630{index:09}@g.us"), name);
            chat.participants = (0..256)
                .map(|member| format!("5511{:09}@s.whatsapp.net", index * 1000 + member))
                .collect();
            chat.last_activity = 2000 + index;
            app.chats.push(chat);
        }
        app.dialog = Some(Dialog::Forward {
            chat: "source".into(),
            messages: vec!["m".into()],
        });
        let ctx = egui::Context::default();
        for search in ["", "sim", "simo"] {
            app.forward_search = search.into();
            let mut times = Vec::new();
            while times.len() < 30 {
                // The warm search phase hovers the drawn rows and keeps one of
                // them selected every few frames, as a reader picking
                // recipients does.
                let mut events = Vec::new();
                if search == "simo" {
                    let id = &row_ids[times.len() % row_ids.len()];
                    let rect = ctx
                        .data(|data| {
                            data.get_temp::<egui::Rect>(egui::Id::unique(("forward-recipient", id)))
                        })
                        .expect("the hovered forward row is drawn");
                    events.push(egui::Event::PointerMoved(rect.center()));
                    if times.len() % 4 == 0 {
                        if times.len() % 8 == 0 {
                            app.forward_recipients.clear();
                        } else {
                            app.forward_recipients.push(row_ids[0].clone());
                        }
                    }
                }
                let start = std::time::Instant::now();
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1400.0, 900.0),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ui| super::show(&mut app, ui.ctx()),
                );
                output.textures_delta.clear();
                times.push(start.elapsed());
            }
            let first = times[0];
            times.sort();
            println!(
                "forward frame search={search:?} first={first:?} median={:?} min={:?} max={:?} ({} frames), {} cached titles",
                times[times.len() / 2],
                times[0],
                times.last().unwrap(),
                times.len(),
                app.forward_titles.borrow().len()
            );
        }
    }

    /// New chat's people come filtered by the search key worked out once per
    /// name, and sorted by it: case and accents neither hide nor reorder.
    #[test]
    fn new_chat_choices_match_and_sort_by_their_search_key() {
        let root = tempfile::tempdir().unwrap();
        let mut app = crate::app::App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        for (number, name) in [
            ("491500000001", "Zoe"),
            ("491500000002", "émile"),
            ("491500000003", "Ada"),
            ("491500000004", "Eva"),
        ] {
            let id = format!("{number}@s.whatsapp.net");
            app.contacts.insert(
                id.clone(),
                crate::model::Contact {
                    id,
                    full_name: Some(name.into()),
                    ..Default::default()
                },
            );
        }
        let names = |needle: &str| -> Vec<String> {
            super::contact_choices(&app, &crate::util::search_key(needle))
                .into_iter()
                .filter_map(|id| app.contacts[&id].full_name.clone())
                .collect()
        };
        assert_eq!(names(""), ["Ada", "émile", "Eva", "Zoe"]);
        assert_eq!(names("E"), ["émile", "Eva", "Zoe"]);
        assert_eq!(names("EMI"), ["émile"]);
        assert_eq!(names("4915000000"), ["Ada", "émile", "Eva", "Zoe"]);
    }

    #[test]
    fn keyboard_start_edit_refreshes_sticker_crop_preview_after_debounce() {
        let root = tempfile::tempdir().unwrap();
        let mut app = crate::app::App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        let (backend, _commands) = crate::backend::Backend::recording();
        app.backend = backend;
        app.dialog = Some(crate::model::Dialog::StickerMaker);
        app.sticker_draft = Some(crate::model::StickerDraft {
            source: std::path::PathBuf::from("/tmp/video.mp4"),
            preview: std::path::PathBuf::from("/tmp/video-preview.png"),
            kind: crate::model::StickerSourceKind::Video,
            width: 100,
            height: 100,
            duration_secs: Some(10.0),
            // A non-drag edit (keyboard/numeric) leaves trim_start ahead of the shown preview.
            trim_start: 2.0,
            preview_start: 0.0,
            trim_duration: 4.0,
            audio_duration: 4.0,
            use_full_video: false,
            no_loop: false,
            has_audio: true,
            include_audio: true,
            transparent: false,
            crop: crate::model::StickerCrop::centered(100, 100),
            keep_transparent: false,
            emojis: String::new(),
            converting: false,
            create_generation: 0,
            error: None,
            created: None,
        });

        let ctx = egui::Context::default();
        let frame = |ctx: &egui::Context, app: &mut crate::app::App, time: f64| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800.0, 900.0),
                    )),
                    time: Some(time),
                    ..Default::default()
                },
                |ui| super::show(app, ui.ctx()),
            );
            output.textures_delta.clear();
        };

        // Store a pending debounce (same shape the UI stores: Option<f32>/Option<f64> temps).
        let pending_id = super::sticker_preview_pending_id(std::path::Path::new("/tmp/video.mp4"));
        ctx.data_mut(|d| {
            d.insert_temp(pending_id, Some(2.0f32));
            d.insert_temp(pending_id.with("due"), Some(0.2f64));
        });

        // Before the debounce deadline: keep waiting.
        frame(&ctx, &mut app, 0.1);
        assert!(
            !app.actions
                .iter()
                .any(|action| matches!(action, crate::model::Action::RenderStickerVideoPreview(_))),
            "debounced edit should not render before deadline"
        );

        // After the debounce deadline: render the latest selected start.
        app.actions.clear();
        frame(&ctx, &mut app, 0.3);
        assert!(app.actions.iter().any(|action| matches!(
            action,
            crate::model::Action::RenderStickerVideoPreview(start) if (*start - 2.0).abs() < 0.01
        )));
    }

    #[test]
    fn forward_search_ignores_case_and_accents() {
        let (_root, app) = forward_app();
        let debora = crate::model::Chat::new("1@g.us".into(), "Débora".into());
        let decomposed = crate::model::Chat::new("2@g.us".into(), "De\u{301}bora".into());
        let ada = crate::model::Chat::new("5511999990000@s.whatsapp.net".into(), "Ada".into());
        for query in ["debora", "DÉB", "De\u{301}bora"] {
            let needle = crate::util::search_key(query);
            assert!(
                super::forward_matches(&app, &debora, &debora.name, &needle),
                "{query}"
            );
            assert!(
                super::forward_matches(&app, &decomposed, &decomposed.name, &needle),
                "{query}"
            );
        }
        let needle = crate::util::search_key("5511");
        assert!(super::forward_matches(&app, &ada, &ada.name, &needle));
        assert!(!super::forward_matches(
            &app,
            &ada,
            &ada.name,
            &crate::util::search_key("bob")
        ));
    }

    #[test]
    fn chinese_delete_body_is_neutral_for_one_or_multiple_selected_messages() {
        for count in [1, 2] {
            let body =
                super::deletion_body(crate::i18n::Locale::ChineseSimplified, false, Some(count));
            assert!(body.contains("手机和关联设备"), "{body}");
            assert!(body.contains("所选消息"), "{body}");
            assert!(!body.contains("这些消息"), "{body}");
        }
    }
    use crate::model::{Chat, ChatKind};
    use crate::theme;

    #[test]
    fn contact_choices_list_named_chats_and_contacts_once_without_locked_ones() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, _events) = crate::app::App::headless(
            crate::paths::AppDirs::under(directory.path()),
            crate::settings::Settings::default(),
        );
        app.me = Some("490000000000@s.whatsapp.net".into());
        let ada = "491700000001@s.whatsapp.net";
        app.contacts.insert(
            ada.into(),
            crate::model::Contact {
                id: ada.into(),
                full_name: Some("Débora".into()),
                ..Default::default()
            },
        );
        let chat = "491700000003@s.whatsapp.net";
        app.chats.push(Chat::new(chat.into(), "Chat Name".into()));
        let mut locked = Chat::new("491700000002@s.whatsapp.net".into(), "Locked".into());
        locked.locked = true;
        app.chats.push(locked);
        let phone = "5511999999999@s.whatsapp.net";
        app.chats.push(Chat::new(phone.into(), String::new()));

        let search = |app: &crate::app::App, query: &str| {
            super::contact_choices(app, &crate::util::search_key(query))
        };
        assert_eq!(search(&app, ""), [phone, chat, ada]);
        assert_eq!(search(&app, "chat"), [chat]);
        assert_eq!(search(&app, "debora"), [ada]);
        assert_eq!(search(&app, "55119999"), [phone]);
        let italian = "393331234567@s.whatsapp.net";
        app.contacts.insert(
            italian.into(),
            crate::model::Contact {
                id: italian.into(),
                ..Default::default()
            },
        );
        assert_eq!(search(&app, "333 123"), [italian]);
        assert_eq!(search(&app, "333.123"), [italian]);
    }

    /// Frame cost of the member picker's contact list over a busy account:
    /// `cargo test --release contact_choices_frame_cost -- --ignored --nocapture`.
    #[test]
    #[ignore = "benchmark"]
    fn contact_choices_frame_cost() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, _events) = crate::app::App::headless(
            crate::paths::AppDirs::under(directory.path()),
            crate::settings::Settings::default(),
        );
        for index in 0..3_000 {
            let id = format!("5527{index:09}@s.whatsapp.net");
            app.contacts.insert(
                id.clone(),
                crate::model::Contact {
                    id,
                    full_name: Some(format!("Contato Simões {index}")),
                    ..Default::default()
                },
            );
        }
        for index in 0..3_000 {
            app.chats.push(Chat::new(
                format!("55119{index:08}@s.whatsapp.net"),
                format!("Chat {index}"),
            ));
        }
        let mut times = Vec::new();
        for _ in 0..10 {
            let start = std::time::Instant::now();
            let choices = super::contact_choices(&app, "simo");
            std::hint::black_box(choices);
            times.push(start.elapsed());
        }
        eprintln!("contact choices frames: {times:?}");
    }

    /// The timer line stays inside the chat info dialog's own width whatever it
    /// has to say: a label longer than the dialog is cut, not laid out wider,
    /// and a short one is centred on it.
    #[test]
    fn the_timer_row_fits_the_dialog_however_long_its_label() {
        let width = 360.0_f32;
        for label in [
            "Disappearing messages: 24 hours",
            "Disappearing messages: 90 days",
            &"Disappearing messages: a translation far longer than any chat info dialog can be "
                .repeat(4),
        ] {
            let bounds = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 400.0));
            let ctx = egui::Context::default();
            let slot = std::cell::RefCell::new(None);
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(bounds),
                    ..Default::default()
                },
                |ui| {
                    let mut row_ui = egui::Ui::new(
                        ui.ctx().clone(),
                        egui::Id::unique("timer-row-test"),
                        egui::UiBuilder::new().max_rect(bounds),
                    );
                    *slot.borrow_mut() = Some(super::disappearing_timer_row(
                        &mut row_ui,
                        &theme::Palette::dark(),
                        label,
                    ));
                },
            );
            // Headless tests must apply font-atlas updates themselves.
            output.textures_delta.clear();
            let drawn = slot.into_inner().expect("a drawn row");
            assert!(
                drawn.rect.left() >= bounds.left() - 0.5,
                "{label:?}: {} starts left of the dialog",
                drawn.rect.left()
            );
            assert!(
                drawn.rect.right() <= bounds.right() + 0.5,
                "{label:?}: {} runs past the dialog",
                drawn.rect.right()
            );
            assert!(
                (drawn.rect.center().x - bounds.center().x).abs() < 1.0,
                "{label:?}: off centre by {}",
                drawn.rect.center().x - bounds.center().x
            );
        }
    }

    #[test]
    fn locked_chats_are_not_forward_destinations() {
        let mut chat = Chat::new("1@s.whatsapp.net".into(), "Ada".into());
        chat.locked = true;

        assert!(!super::forwardable(&chat));

        chat.locked = false;
        assert!(super::forwardable(&chat));

        chat.kind = ChatKind::Broadcast;
        assert!(!super::forwardable(&chat));
    }
}

#[cfg(test)]
mod deletion_count_tests {
    #[test]
    fn confirmation_counts_include_a_single_selected_message() {
        assert_eq!(
            super::selected_message_count(crate::i18n::Locale::English, 1),
            "1 selected message"
        );
        assert_eq!(
            super::selected_message_count(crate::i18n::Locale::English, 2),
            "2 selected messages"
        );
        for (count, expected) in [
            (1, "1 сообщение выбрано"),
            (2, "2 сообщения выбрано"),
            (5, "5 сообщений выбрано"),
        ] {
            assert_eq!(
                super::selected_message_count(crate::i18n::Locale::Russian, count),
                expected
            );
        }
    }
}
