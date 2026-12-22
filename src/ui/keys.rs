//! Keyboard shortcuts.

use egui::{Key, Modifiers};

use crate::app::App;
use crate::model::{Action, Chat, ChatId, Dialog, InfoView, Page, PickerTab, Scroll};

/// Whether Home, End and Ctrl+End scroll the open chat rather than move the
/// cursor of the focused text field (#456).
fn jump_keys_reach_chat(editing_text: bool, composer_focused: bool, composer_empty: bool) -> bool {
    !editing_text || (composer_focused && composer_empty)
}

/// Takes the quit shortcut, Ctrl+Q (Command+Q on macOS), and reports whether
/// it was pressed. `consume_key` ignores extra Alt, but Ctrl+Alt+Q / AltGr+Q
/// types `@`, so Alt-modified presses stay for text input.
pub(super) fn take_quit(input: &mut egui::InputState) -> bool {
    let mut quit = false;
    input.events.retain(|event| {
        let matched = matches!(
            event,
            egui::Event::Key {
                key: Key::Q,
                pressed: true,
                modifiers,
                ..
            } if !modifiers.alt && modifiers.matches_logically(Modifiers::COMMAND)
        );
        quit |= matched;
        !matched
    });
    quit
}

/// The camera covers the window: Escape closes it, and Enter takes the
/// photo unless a button has the focus, which Enter presses instead.
fn camera_keys(app: &mut App, ctx: &egui::Context) {
    let on_button = on_overlay_button(ctx, super::viewfinder::area_id());
    ctx.input_mut(|input| {
        if input.consume_key(Modifiers::NONE, Key::Escape) {
            app.actions.push(Action::CloseCamera);
        } else if !on_button && input.consume_key(Modifiers::NONE, Key::Enter) {
            app.actions.push(Action::TakePhoto);
        }
    });
}

/// Routes keyboard commands to actions, respecting overlays and text focus.
pub fn handle(app: &mut App, ctx: &egui::Context) {
    // Track IME preedit composition so shortcuts do not interrupt active CJK/dead-key input.
    update_ime_composing(app, ctx);
    // Commit an active Ctrl+Tab MRU cycle once Control is released.
    if app.quick_switcher.mru_cycle.is_some()
        && !ctx.input(|input| {
            input.modifiers.ctrl
                || input.events.iter().any(|event| {
                    matches!(
                        event,
                        egui::Event::Key {
                            modifiers,
                            pressed: true,
                            ..
                        } if modifiers.ctrl
                    )
                })
        })
    {
        app.commit_mru_cycle();
    }
    // A focused menu takes what is typed before any shortcut sees it.
    super::widgets::menu_letters(ctx);
    if ctx.input_mut(take_quit) {
        app.actions.push(Action::Quit);
    }
    if app.quick_switcher.open {
        quick_switcher_keys(app, ctx);
        return;
    }
    if app.camera.is_some() {
        camera_keys(app, ctx);
        return;
    }
    if app.picture_edit.is_some() {
        editor_keys(app, ctx);
        return;
    }
    if app.image_preview.is_some() {
        video_keys(app, ctx);
        preview_keys(app, ctx);
        return;
    }
    if app.sticker_view.is_some() {
        sticker_view_keys(app, ctx);
        return;
    }
    let editing_text = ctx.text_edit_focused();
    let menu_open = egui::Popup::is_any_open(ctx);
    let find = find_action(app);
    let archive = archive_action(app);
    let next_account = next_account_action(app);
    let composer_focused = ctx.memory(|memory| memory.has_focus(egui::Id::unique("composer-text")));
    // Home/End (and Ctrl+End) move the text cursor in a field with text in
    // it, as in any editor; they scroll the chat only from an empty composer
    // or with no field focused.
    let jump_allowed =
        jump_keys_reach_chat(editing_text, composer_focused, app.composer.is_empty());
    // The emoji keys open the picker only where the smiley would: beside the
    // focused message field, which hides the smiley while editing. A
    // selection, a block or a read-only chat replaces the field, which can
    // keep its focus for a frame after.
    let emoji_keys_allowed = composer_focused
        && app.chat_view()
        && app.current_chat().is_some_and(|chat| {
            chat.can_send() && !app.blocklist.contains(&chat.id) && !app.selecting_in(&chat.id)
        })
        && app.editing.is_none()
        && app.dialog.is_none()
        && !app.show_update
        && app.picker != Some(PickerTab::Emoji)
        && app.reaction_target.is_none()
        && app.recording.is_none()
        // The call screen covers the chats.
        && (app.call.is_none() || app.call_surface_hidden);
    let mut actions = Vec::new();
    ctx.input_mut(|input| {
        // The message list's key counts only with its modifier alone:
        // `consume_key` would also take Alt+Shift+2, and on macOS
        // Command+Control+2, which is Command+2's chat.
        let messages_key_free = input.events.iter().any(|event| {
            matches!(
                event,
                egui::Event::Key {
                    key: Key::Num2,
                    pressed: true,
                    modifiers,
                    ..
                } if messages_modifier_alone(*modifiers)
            )
        });
        let mut key = |modifiers: Modifiers, key: Key, action: Action| {
            if input.consume_key(modifiers, key) {
                actions.push(action);
            }
        };
        // Checked first: a plain Ctrl+F binding also matches Ctrl+Shift+F.
        key(
            Modifiers::COMMAND | Modifiers::SHIFT,
            Key::F,
            Action::FocusSearch,
        );
        key(Modifiers::COMMAND, Key::F, find);
        // Before Ctrl+L, which would also match it with Shift held.
        if app.settings.app_lock_hash.is_some() {
            key(
                Modifiers::COMMAND | Modifiers::SHIFT,
                Key::L,
                Action::LockApp,
            );
        }
        key(Modifiers::COMMAND, Key::K, Action::FocusSearch);
        if let Some(next_account) = next_account {
            key(Modifiers::COMMAND | Modifiers::SHIFT, Key::A, next_account);
        }
        if app.is_linked() {
            key(
                Modifiers::COMMAND,
                Key::N,
                Action::ShowDialog(Dialog::NewChat),
            );
        }
        if !editing_text {
            key(
                Modifiers::NONE,
                Key::Questionmark,
                Action::ShowDialog(Dialog::Shortcuts),
            );
        }
        if app.chat_view()
            && app.open_chat.is_some()
            && app.dialog.is_none()
            && !app.show_update
            && app.picker.is_none()
            && app.reaction_target.is_none()
            && app.recording.is_none()
        {
            key(Modifiers::COMMAND, Key::L, Action::FocusComposer);
        }
        if let Some(archive) = archive {
            key(Modifiers::COMMAND, Key::E, archive);
        }
        key(Modifiers::COMMAND, Key::B, Action::ToggleSidebar);
        key(Modifiers::COMMAND, Key::Comma, Action::ToggleSettings);
        key(Modifiers::COMMAND, Key::W, Action::CloseWindow);
        key(
            Modifiers::COMMAND,
            Key::Slash,
            Action::ShowDialog(Dialog::Shortcuts),
        );
        key(Modifiers::COMMAND, Key::Plus, Action::ZoomBy(0.1));
        key(Modifiers::COMMAND, Key::Equals, Action::ZoomBy(0.1));
        key(Modifiers::COMMAND, Key::Minus, Action::ZoomBy(-0.1));
        key(Modifiers::COMMAND, Key::Num0, Action::ResetZoom);
        if jump_allowed {
            key(Modifiers::COMMAND, Key::End, Action::ScrollToBottom);
        }
        // Alt+2 goes to the message list. On macOS it is Control+2:
        // Command+1 to 9 open chats there, and Option with a digit types
        // characters some keyboard layouts need, such as # and €.
        if app.dialog.is_none()
            && !app.show_update
            && app.picker.is_none()
            && app.reaction_target.is_none()
            && app.recording.is_none()
            // The call screen covers the chats.
            && (app.call.is_none() || app.call_surface_hidden)
            && messages_key_free
        {
            key(
                if cfg!(target_os = "macos") {
                    Modifiers::CTRL
                } else {
                    Modifiers::ALT
                },
                Key::Num2,
                Action::FocusMessages,
            );
        }
        // The rail's Chats and Calls, by the digit's place on the keyboard:
        // with Shift held, layouts report the digits as their symbols.
        // Ctrl+1..9 without Shift open chats by their place in the list.
        if app.is_linked() {
            match take_destination(input) {
                Some(1) => actions.extend(super::rail::Destination::Chats.actions(app)),
                Some(2) => actions.extend(super::rail::Destination::Calls.actions(app)),
                Some(3) => actions.extend(super::rail::Destination::Updates.actions(app)),
                Some(4) => actions.extend(super::rail::Destination::Communities.actions(app)),
                _ => {}
            }
        }
        // Ctrl+. and Ctrl+; open the emoji picker with its search focused,
        // the keys GTK's text fields open their emoji chooser with (#822).
        if emoji_keys_allowed && take_emoji_key(input) {
            actions.push(Action::TogglePicker(PickerTab::Emoji));
        }
        if !app.ime_composing
            && app.is_linked()
            && !app.app_lock.is_locked()
            && app.dialog.is_none()
            && !app.show_update
            && !app.call_surface_open()
            && take_command_p(input)
        {
            actions.push(Action::ToggleQuickSwitcher);
        }
        if !app.ime_composing
            && app.is_linked()
            && !app.app_lock.is_locked()
            && app.dialog.is_none()
            && !app.show_update
            && app.picker.is_none()
            && app.reaction_target.is_none()
            && app.recording.is_none()
            && !app.call_surface_open()
            && !menu_open
            && let Some(dir) = take_ctrl_tab(input)
        {
            actions.push(Action::StepMruChat(dir));
        }
    });
    drop_shortcut_text(ctx);
    // Escape cancels the topmost state. Menus handle Escape themselves.
    let search_focused = ctx.memory(|memory| memory.has_focus(egui::Id::unique("chat-search")));
    if app.chat_view()
        && app.selection.as_ref().is_some_and(|(chat, selected)| {
            app.open_chat.as_ref() == Some(chat) && !selected.is_empty()
        })
        && app.dialog.is_none()
        && !app.show_update
        && app.picker.is_none()
        && app.reaction_target.is_none()
        && app.recording.is_none()
        && !app.chat_search_calendar
        && !menu_open
        // The selection bar replaces the composer. Its previous frame's
        // focus must not swallow Copy before egui drops that hidden field.
        && (!editing_text || composer_focused)
        && ctx.input(|input| input.events.iter().any(is_copy_event))
        && let Some(text) = super::conversation::selected_text(app)
    {
        // Native clipboard commands arrive as Event::Copy, including Copy
        // from the macOS menu. Consume only when we have text to export;
        // otherwise leave Copy available to egui's text-selection hook.
        ctx.input_mut(|input| {
            input.events.retain(|event| !is_copy_event(event));
        });
        actions.push(Action::CopyText(text));
    }
    // The focused message list takes the arrows, Home, End and the page keys
    // to move its current message, ahead of the scrolling below.
    if app.chat_view()
        && app.dialog.is_none()
        && !app.show_update
        && app.picker.is_none()
        && app.reaction_target.is_none()
        && (app.call.is_none() || app.call_surface_hidden)
        && !menu_open
        && let Some(chat) = app.open_chat.clone()
        && ctx.memory(|memory| memory.has_focus(crate::ui::conversation::messages_list_id(&chat)))
        && let Some(step) =
            crate::ui::list_nav::take_step(ctx, || app.message_page_rows(ctx, &chat))
    {
        actions.push(Action::MessageCursor(step));
    }
    // The focused list's current message takes the keys that act on it.
    if app.dialog.is_none()
        && !app.show_update
        && app.picker.is_none()
        && app.reaction_target.is_none()
        && app.recording.is_none()
        && !menu_open
        // The call screen covers the chats.
        && (app.call.is_none() || app.call_surface_hidden)
        && let Some((chat, id)) = focused_message(app, ctx)
    {
        let taken = message_keys(app, ctx, &chat, &id);
        if !taken.is_empty() {
            // Acting from the keyboard is keyboard navigation, as Tab is:
            // the focus these keys move (into the menu, the picker, the
            // input, a dialog) is shown.
            ctx.data_mut(|data| data.insert_temp(crate::theme::keyboard_focus_id(), true));
            actions.extend(taken);
        }
    }
    // PgUp/PgDn/Home/End scroll the open chat. PgUp/PgDn also work while the
    // composer has focus, since egui's TextEdit does not handle them itself;
    // Home/End keep moving the text cursor in a non-empty field, as ↑ keeps
    // its normal meaning outside an empty composer.
    if app.chat_view()
        && app.open_chat.is_some()
        && app.dialog.is_none()
        && !app.show_update
        && app.picker.is_none()
        && app.reaction_target.is_none()
        && !menu_open
    {
        ctx.input_mut(|input| {
            if take_plain(input, Key::PageUp) {
                actions.push(Action::ScrollPage(Scroll::PageUp));
            }
            if take_plain(input, Key::PageDown) {
                actions.push(Action::ScrollPage(Scroll::PageDown));
            }
            if jump_allowed {
                if take_plain(input, Key::Home) {
                    actions.push(Action::ScrollPage(Scroll::Top));
                }
                if take_plain(input, Key::End) {
                    actions.push(Action::ScrollPage(Scroll::Bottom));
                }
            }
        });
    }
    // The strip's keys work where the strip is: a paused take left behind in
    // the chat is not sent or discarded from Settings or a search field.
    let recording = app.recording.is_some()
        && app.chat_view()
        && app.open_chat.is_some()
        && (!editing_text || composer_focused);
    let escape = (!menu_open || app.reaction_target.is_some())
        && ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape));
    if escape {
        if app.show_update {
            actions.push(Action::CloseUpdate);
        } else if matches!(app.dialog, Some(Dialog::SendContact(_)))
            && app.send_contact_picked.is_some()
        {
            actions.push(Action::BackToContacts);
        } else if app.dialog.is_some() {
            actions.push(Action::CloseDialog);
        } else if recording {
            actions.push(Action::CancelRecording);
        } else if app.picker.is_some() || app.reaction_target.is_some() {
            actions.push(Action::ClosePicker);
        } else if app.selection.is_some() {
            // Taken here, the key never reaches the selection bar, and
            // would otherwise fall through to closing the chat.
            actions.push(Action::CancelSelection);
        } else if app.show_all_unread && app.page == Page::Chats {
            actions.push(Action::ShowAllUnread(false));
        } else if app.show_starred {
            actions.push(Action::ToggleStarred);
        } else if app.chat_search_visible() && app.chat_search_calendar {
            // The day filter first, then the pane it hangs from.
            app.chat_search_calendar = false;
        } else if app.chat_search_visible() && !composer_focused {
            actions.push(Action::CloseChatSearch);
        } else if app.emoji_suggestions_open() {
            actions.push(Action::CloseEmojiSuggestions);
        } else if app.mention_start.is_some() {
            actions.push(Action::CloseMentions);
        } else if !app.pending.is_empty() {
            actions.push(Action::ClearPending);
        } else if app.editing.is_some() {
            actions.push(Action::CancelEdit);
        } else if app.reply_to.is_some() {
            actions.push(Action::CancelReply);
        } else if app.call_fullscreen {
            // The window shrinks back first, and only then does the next Escape put the surface
            // aside. Neither one ends the call; only the hang-up button does that.
            actions.push(Action::ToggleCallFullscreen);
        } else if app.call_surface_open() {
            // The same move the surface's own button makes: the call keeps running, and the bar at
            // the bottom of the chat offers the way back.
            actions.push(Action::LeaveCallSurface);
        } else if app.info_visible() && app.group_name_edit.is_some() {
            // Cancels the group rename and keeps the panel open.
            actions.push(Action::CloseGroupName);
        } else if app.info_visible() && app.group_description_edit.is_some() {
            actions.push(Action::CloseGroupDescription);
        } else if app.info_visible() && app.contact_edit.is_some() {
            actions.push(Action::CloseContactEdit);
        } else if app.info_visible() {
            // After what the composer was in the middle of: the media view
            // and the members page go back to the overview, and the
            // overview closes the panel.
            let media = matches!(
                app.info.as_ref().map(|info| info.view),
                Some(InfoView::Media(_) | InfoView::Members)
            );
            actions.push(if media {
                Action::ShowInfo(InfoView::Overview)
            } else {
                Action::CloseInfo
            });
        } else if app.page == Page::Wallpaper {
            actions.push(Action::Open(Page::Settings));
        } else if app.page == Page::Settings && !app.settings_search.is_empty() {
            actions.push(Action::SearchSettings(String::new()));
        } else if app.page == Page::Calls && app.new_call {
            actions.push(Action::ShowNewCall(false));
        } else if app.page == Page::Updates && app.status_composing {
            actions.push(Action::ComposeStatus);
        } else if app.page == Page::Updates && app.status_viewer.is_some() {
            actions.push(Action::CloseStatusViewer);
        } else if app.page == Page::Calls && super::narrow(ctx) && app.call_picked() {
            // A narrow window shows the picked call's chat over the history:
            // Escape goes back to it, as the chat's Back does.
            actions.push(Action::CloseChat);
        } else if app.page == Page::Communities && app.open_chat.is_some() {
            actions.push(Action::CloseChat);
        } else if app.page == Page::Communities && app.selected_community.is_some() {
            actions.push(Action::SelectCommunity(None));
        } else if app.page == Page::Settings
            || app.page == Page::Calls
            || app.page == Page::Updates
            || app.page == Page::Communities
        {
            actions.push(Action::Open(Page::Chats));
        } else if search_focused || !app.search.is_empty() {
            if !app.search.is_empty() {
                actions.push(Action::Search(String::new()));
            }
            if app.open_chat.is_some() {
                actions.push(Action::FocusComposer);
            }
        } else if app.chat_search_visible() {
            actions.push(Action::CloseChatSearch);
        } else if app.open_chat.is_some() {
            actions.push(Action::CloseChat);
        } else if app.locked_folder {
            actions.push(Action::CloseLockedFolder);
        } else if app.show_archived {
            // As the locked folder above and WhatsApp Web: with no chat open,
            // Escape goes back from the archive to the chats.
            actions.push(Action::ShowArchived(false));
        }
    }
    if escape {
        keep_focus_on_escape(app, ctx);
    }
    // Enter sends a recording because the text field is hidden, unless a
    // button has the focus, which Enter presses instead.
    if recording
        && app.dialog.is_none()
        && !app.show_update
        && !on_button(ctx)
        && ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter))
    {
        actions.push(Action::SendRecording);
    }
    // Alt+Up/Down switches chats without leaving the composer, and so do
    // Ctrl+Shift+[ and Ctrl+Shift+], WhatsApp's own keys. With Shift held,
    // US-style layouts report the brackets as braces, so both spellings
    // count; a layout with another character on the shifted key has Alt.
    let step = ctx.input_mut(|input| {
        let brackets = Modifiers::COMMAND | Modifiers::SHIFT;
        let mut pressed = |modifiers: Modifiers, keys: &[Key]| {
            keys.iter().any(|key| input.consume_key(modifiers, *key))
        };
        if pressed(Modifiers::ALT, &[Key::ArrowDown])
            || pressed(brackets, &[Key::CloseBracket, Key::CloseCurlyBracket])
        {
            1
        } else if pressed(Modifiers::ALT, &[Key::ArrowUp])
            || pressed(brackets, &[Key::OpenBracket, Key::OpenCurlyBracket])
        {
            -1
        } else {
            0
        }
    });
    // Numbered shortcuts use the same ordering and filters as the sidebar.
    let number = if app.page == Page::Chats
        && app.dialog.is_none()
        && !app.show_update
        && app.picker.is_none()
        && app.reaction_target.is_none()
        && app.recording.is_none()
        && !menu_open
    {
        ctx.input_mut(take_chat_number)
    } else {
        None
    };
    if step != 0 || number.is_some() {
        // Switching chats from the keyboard is keyboard navigation, as Tab
        // is: a chat without a message field then hands its focus to the
        // message list rather than to nothing.
        ctx.data_mut(|data| data.insert_temp(crate::theme::keyboard_focus_id(), true));
        let every = app.show_all_unread && app.page == Page::Chats;
        if every {
            // The rows of every account's unread chats, each in its account.
            actions.extend(all_unread_step(&app.all_unread, step, number));
        }
        let visible = if every {
            Vec::new()
        } else {
            app.visible_chats()
        };
        if !visible.is_empty() {
            let current = app
                .open_chat
                .as_ref()
                .and_then(|open| visible.iter().position(|chat| chat.id == *open));
            let next = number.unwrap_or_else(|| match current {
                Some(index) => (index as i64 + step).rem_euclid(visible.len() as i64) as usize,
                None => 0,
            });
            if let Some(next) = visible.get(next).map(|chat| chat.id.clone()) {
                if number.is_some() {
                    app.search_selected = None;
                }
                // Stepping through the Unread list must not shift it underfoot.
                if app.search.trim().is_empty() && !app.show_archived {
                    actions.push(Action::KeepUnread(next.clone()));
                }
                app.scroll_chat_into_view = Some(next.clone());
                actions.push(Action::OpenChat(next));
            }
        }
    }
    // Arrow Up in an empty, focused composer edits the user's most recent
    // message, as WhatsApp does. The key keeps its normal meaning everywhere
    // else: it navigates open overlays and moves the cursor in a non-empty
    // field.
    let edit_previous = composer_focused
        && app.chat_view()
        && app.open_chat.is_some()
        && app
            .open_chat
            .as_deref()
            .and_then(|id| app.chat(id))
            .is_some_and(Chat::can_send)
        && app.composer.is_empty()
        && app.pending.is_empty()
        && app.editing.is_none()
        && app.picker.is_none()
        && app.reaction_target.is_none()
        && app.dialog.is_none()
        && !app.show_update
        && app.recording.is_none()
        && !menu_open
        && ctx.input_mut(|input| take_plain(input, Key::ArrowUp));
    if let Some(id) = edit_previous.then(|| app.previous_own_editable()).flatten() {
        actions.push(Action::Edit(id));
    }
    app.actions.extend(actions);
}

/// What Ctrl+1..9 (`number`) or Alt+Up/Down (`step`) opens among every
/// account's unread chats: the row at that place, or the one beside the
/// open chat's, in the row's own account.
fn all_unread_step(
    rows: &[crate::app::UnreadRow],
    step: i64,
    number: Option<usize>,
) -> Option<Action> {
    if rows.is_empty() {
        return None;
    }
    let current = rows.iter().position(|row| row.open);
    let next = number.unwrap_or_else(|| match current {
        Some(index) => (index as i64 + step).rem_euclid(rows.len() as i64) as usize,
        None => 0,
    });
    rows.get(next).map(|row| Action::OpenUnreadIn {
        account: row.account.clone(),
        chat: row.chat.clone(),
    })
}

/// Recognizes native Copy and plain Command/Ctrl+C presses.
fn is_copy_event(event: &egui::Event) -> bool {
    matches!(event, egui::Event::Copy)
        || matches!(event, egui::Event::Key {
            key: Key::C, pressed: true, modifiers, ..
        } if (modifiers.command || modifiers.ctrl)
            && !modifiers.alt && !modifiers.shift)
}

/// The open chat's current message while its message list has keyboard
/// focus: the message the cursor names, or the newest when it names none
/// loaded, as the list itself resolves it. An album is one row, named by
/// its first item. The Calls tab shows the open chat beside its history, so
/// its list counts there too; a narrow window showing only the history has
/// no list on screen, and so none with focus.
pub fn focused_message(app: &App, ctx: &egui::Context) -> Option<(ChatId, String)> {
    use crate::ui::conversation::{row_of, row_starts};
    if !app.chat_view() {
        return None;
    }
    let chat = app.open_chat.as_ref()?;
    if !ctx.memory(|memory| memory.has_focus(crate::ui::conversation::messages_list_id(chat))) {
        return None;
    }
    let messages = &app.conversations.get(chat)?.messages;
    let index = app
        .message_cursor
        .get(chat)
        .and_then(|id| messages.iter().position(|message| &message.id == id))
        .or(messages.len().checked_sub(1))?;
    let starts = row_starts(messages, app.selecting_in(chat));
    let first = starts.get(row_of(&starts, index)).copied().unwrap_or(index);
    Some((chat.clone(), messages.get(first)?.id.clone()))
}

/// Takes this frame's key for the focused message `id`, if any, and returns
/// what it does: each key is the message menu's item of the same name, with
/// the same conditions, so the keys never offer what the menu does not.
/// Shift+F10 opens the menu itself: egui never reports the Applications
/// key. Enter opens no message's menu: only a call, whose menu is all it
/// offers, opens it on Space or Enter too. A key whose item the menu does
/// not offer does nothing, except Shift+Delete, which says why.
fn message_keys(app: &mut App, ctx: &egui::Context, chat: &str, id: &str) -> Vec<Action> {
    use crate::ui::conversation as view;
    // Every key below is a press: a frame without one has nothing to take.
    // On Windows, Shift+Delete arrives as Cut alone.
    if !ctx.input(|input| {
        input.events.iter().any(|event| {
            matches!(
                event,
                egui::Event::Key { pressed: true, .. } | egui::Event::Cut
            )
        })
    }) {
        return Vec::new();
    }
    // While this chat selects messages, a key acting on one message would
    // act behind the selection's back, and the bubbles draw no menu then: one
    // asked for would open only once the selection ends. The keys that move
    // the list still move it.
    if app.selecting_in(chat) {
        return Vec::new();
    }
    let Some(message) = app
        .conversations
        .get(chat)
        .and_then(|conversation| conversation.message(id))
    else {
        return Vec::new();
    };
    // A call in the chat is a record: its menu only calls back, so Space and
    // Enter open that menu and the other keys that act on a message leave it
    // alone.
    let record = matches!(message.content, crate::model::Content::Call { .. });
    let mut actions = Vec::new();
    let mut revoke_refused = None;
    let moderator = app.moderates(chat);
    ctx.input_mut(|input| {
        if take_exact(input, Modifiers::SHIFT, Key::F10) {
            actions.push(Action::OpenMessageMenu(id.to_owned()));
        } else if record {
            // Nothing else acts on a call.
            if take_space_or_enter(input) {
                actions.push(Action::OpenMessageMenu(id.to_owned()));
            }
        } else if take_plain(input, Key::R) {
            if view::can_reply(&message.content) {
                actions.push(Action::Reply(id.to_owned()));
                actions.push(Action::FocusComposer);
            }
        } else if let Some(quoted) = &message.quoted
            && take_plain_once(input, Key::G)
        {
            // The quote's jump: the list moves to the replied message, once
            // for a key held down.
            actions.push(view::quote_key_action(quoted));
        } else if take_plain(input, Key::E) {
            actions.push(view::open_reaction_picker_action(chat, id, true));
        } else if take_plain(input, Key::C) {
            let names = |mention: &str| app.mention_name(mention);
            actions.extend(view::copy_key_action(message, &names));
        } else if take_plain(input, Key::F) {
            if crate::app::can_forward(message) {
                actions.push(view::forward_action(chat, id));
            }
        } else if take_delete(input, Modifiers::SHIFT) {
            // Never a deletion: the confirmation that "Delete for everyone"
            // opens, where the menu offers it.
            match view::revoke_blocker(message, crate::util::now(), moderator) {
                None => actions.push(view::delete_for_everyone_action(chat, id)),
                Some(blocker) => revoke_refused = Some(blocker),
            }
        } else if take_delete(input, Modifiers::NONE) {
            // Never a deletion: the confirmation that "Delete for me" opens.
            actions.push(view::delete_for_me_action(chat, id));
        }
    });
    if let Some(blocker) = revoke_refused {
        let text = view::revoke_refusal_said(app.locale, blocker);
        app.announcer.say(crate::announcer::Category::Status, text);
    }
    actions
}

/// Takes this frame's first press of the Delete key with exactly
/// `modifiers`. A Mac's Delete key is Backspace, and Fn with it is Delete.
/// On Windows egui reports Shift+Delete as Cut, with no key, so a Cut while
/// Shift alone is held is that press; Ctrl+X, also Cut, is left alone.
fn take_delete(input: &mut egui::InputState, modifiers: Modifiers) -> bool {
    if take_exact(input, modifiers, Key::Delete)
        || (cfg!(target_os = "macos") && take_exact(input, modifiers, Key::Backspace))
    {
        return true;
    }
    if !cfg!(target_os = "windows") || modifiers != Modifiers::SHIFT || input.modifiers != modifiers
    {
        return false;
    }
    let mut taken = false;
    input.events.retain(|event| {
        let cut = !taken && matches!(event, egui::Event::Cut);
        taken |= cut;
        !cut
    });
    taken
}

/// Takes an exact Command/Ctrl+1..9 press, leaving modified number keys alone.
fn take_chat_number(input: &mut egui::InputState) -> Option<usize> {
    let keys = [
        Key::Num1,
        Key::Num2,
        Key::Num3,
        Key::Num4,
        Key::Num5,
        Key::Num6,
        Key::Num7,
        Key::Num8,
        Key::Num9,
    ];
    let mut number = None;
    input.events.retain(|event| {
        if number.is_none()
            && let egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = event
            && modifiers.matches_exact(Modifiers::COMMAND)
            && let Some(index) = keys.iter().position(|candidate| candidate == key)
        {
            number = Some(index);
            return false;
        }
        true
    });
    number
}

/// Takes this frame's first Ctrl+. or Ctrl+;, the emoji picker's keys. On
/// macOS they are Control's too, held alone: Command+. and Command+Control
/// are the system's.
fn take_emoji_key(input: &mut egui::InputState) -> bool {
    let mut taken = false;
    input.events.retain(|event| {
        let matches = !taken
            && matches!(
                event,
                egui::Event::Key {
                    key: Key::Period | Key::Semicolon,
                    pressed: true,
                    modifiers,
                    ..
                } if emoji_modifiers(*modifiers)
            );
        taken |= matches;
        !matches
    });
    taken
}

/// Control held with no other modifier, as the emoji keys want it.
fn emoji_modifiers(modifiers: Modifiers) -> bool {
    if cfg!(target_os = "macos") {
        control_alone(modifiers)
    } else {
        modifiers.matches_exact(Modifiers::CTRL)
    }
}

/// Takes Ctrl+Shift+1 to Ctrl+Shift+4 (Cmd on macOS), the rail's Chats,
/// Calls, Updates and Communities, and says which. It goes by the key's place
/// on the keyboard: with Shift held, each layout reports the digit as a
/// symbol of its own.
fn take_destination(input: &mut egui::InputState) -> Option<u8> {
    let mut destination = None;
    input.events.retain(|event| {
        if destination.is_none()
            && let egui::Event::Key {
                key,
                physical_key,
                pressed: true,
                modifiers,
                ..
            } = event
            && modifiers.matches_exact(Modifiers::COMMAND | Modifiers::SHIFT)
        {
            destination = match physical_key.unwrap_or(*key) {
                Key::Num1 => Some(1),
                Key::Num2 => Some(2),
                Key::Num3 => Some(3),
                Key::Num4 => Some(4),
                _ => None,
            };
            return destination.is_none();
        }
        true
    });
    destination
}

/// Removes this frame's first plain (unmodified) press of `key`, if any, and
/// reports whether one was found. `consume_key` is unsuitable here: it also
/// matches the key with Shift or Alt held, and a plain binding must leave
/// those combinations, such as Shift+Home for text selection, alone.
pub(crate) fn take_plain(input: &mut egui::InputState, key: Key) -> bool {
    take_exact(input, Modifiers::NONE, key)
}

/// [`take_plain`] for a key that acts once however long it is held: its
/// first press counts, and a repeat is taken without acting, so nothing
/// else acts on it either.
fn take_plain_once(input: &mut egui::InputState, key: Key) -> bool {
    let mut taken = None;
    input.events.retain(|event| {
        if taken.is_some() {
            return true;
        }
        if let egui::Event::Key {
            key: found,
            pressed: true,
            repeat,
            modifiers,
            ..
        } = event
            && *found == key
            && *modifiers == Modifiers::NONE
        {
            taken = Some(!repeat);
            return false;
        }
        true
    });
    taken.unwrap_or(false)
}

/// Removes this frame's first press of `key` with exactly `modifiers`, if
/// any, and reports whether one was found.
pub(crate) fn take_exact(input: &mut egui::InputState, modifiers: Modifiers, key: Key) -> bool {
    let wanted = modifiers;
    let mut taken = false;
    input.events.retain(|event| {
        if taken {
            return true;
        }
        let matches = matches!(
            event,
            egui::Event::Key {
                key: found,
                pressed: true,
                modifiers,
                ..
            } if *found == key && *modifiers == wanted
        );
        taken |= matches;
        !matches
    });
    taken
}

/// Takes this frame's first plain Space or, failing that, its first plain
/// Enter: the message list's current message takes the two alike, a held
/// key acting on each repeat.
fn take_space_or_enter(input: &mut egui::InputState) -> bool {
    take_plain(input, Key::Space) || take_plain(input, Key::Enter)
}

/// Handles keys while the image preview is open. No chat shortcut runs, and
/// typing and clipboard input are swallowed; Left/Right browse photos, while
/// Tab, Enter, Space and Up/Down stay for the preview's own controls.
fn preview_keys(app: &mut App, ctx: &egui::Context) {
    let mut actions = Vec::new();
    ctx.input_mut(|input| {
        // Cmd+P (Ctrl+P on Linux/Windows) opens the Quick-Switcher even from
        // the photo viewer so the user can jump straight to any chat.
        if !app.ime_composing
            && app.is_linked()
            && !app.app_lock.is_locked()
            && app.dialog.is_none()
            && !app.show_update
            && take_command_p(input)
        {
            actions.push(Action::ToggleQuickSwitcher);
            return;
        }
        if input.consume_key(Modifiers::NONE, Key::Escape) {
            actions.push(Action::CloseImagePreview);
        }
        if input.events.iter().any(is_copy_event)
            && let Some(preview) = &app.image_preview
            && let Some(action) = if preview.shows_video(&app.viewer_media) {
                preview
                    .clip_path()
                    .map(|path| Action::CopyFile(path.to_owned()))
            } else {
                preview
                    .path()
                    .map(|path| Action::CopyImage(path.to_owned()))
            }
        {
            input.events.retain(|event| !is_copy_event(event));
            actions.push(action);
        }
        let mut event_actions = Vec::new();
        for event in &input.events {
            if let egui::Event::Key {
                key,
                modifiers,
                pressed: true,
                ..
            } = event
            {
                event_actions.extend(crate::image_preview::preview_action(*key, *modifiers));
            }
        }
        // A clip has no zoom, as its header has no zoom controls.
        let clip = app
            .image_preview
            .as_ref()
            .is_some_and(|preview| preview.shows_video(&app.viewer_media));
        if clip {
            event_actions.retain(|action| {
                !matches!(
                    action,
                    Action::ZoomImageIn
                        | Action::ZoomImageOut
                        | Action::FitImage
                        | Action::ImageActualSize
                )
            });
        }
        actions.extend(event_actions);
        input
            .events
            .retain(|event| !crate::image_preview::consumes_key(event));
    });
    app.actions.extend(actions);
}

/// Keeps keyboard focus where it was on an Escape in the window itself,
/// anywhere in the app, after keyboard navigation or with a screen reader
/// attached; a dialog or the update notice keep their own handling of it.
/// egui lets go of focus on a plain Escape at the start of the pass, before
/// anything is drawn, unless the focused widget claims the key, and a screen
/// reader then hears focus fall to the window. Given back in this pass,
/// which draws the widget again, focus stays on it while Escape still does
/// what `handle` gives it to do: it closes or clears the topmost thing, up
/// to the open chat itself. When that takes the focused widget away, as
/// closing the chat does, focus goes with it once the widget is no longer
/// drawn, as before; with nothing to close, focus stays where it was.
fn keep_focus_on_escape(app: &App, ctx: &egui::Context) {
    if app.dialog.is_some() || app.show_update || ctx.memory(|memory| memory.focused().is_some()) {
        return;
    }
    // Only for the keyboard: a pointer user who clicked into a field sees
    // it let go on Escape, as egui does.
    if escape_keeps_focus(ctx)
        && let Some(id) = focus_before_escape(ctx)
    {
        ctx.memory_mut(|memory| memory.request_focus(id));
    }
}

/// The widget that had focus when this pass began, among those the last
/// pass drew.
fn focus_before_escape(ctx: &egui::Context) -> Option<egui::Id> {
    let drawn: Vec<egui::Id> = ctx.viewport(|viewport| {
        viewport
            .prev_pass
            .widgets
            .layers()
            .flat_map(|(_, widgets)| widgets.iter().map(|widget| widget.id))
            .collect()
    });
    ctx.memory(|memory| {
        drawn
            .into_iter()
            .find(|id| memory.had_focus_last_frame(*id))
    })
}

/// Whether Escape keeps focus where it was: after keyboard navigation, or
/// with a screen reader attached, which always hears where focus goes.
fn escape_keeps_focus(ctx: &egui::Context) -> bool {
    keyboard_or_reader(ctx)
}

/// Whether focus is followed: after keyboard navigation, or with a screen
/// reader attached, which always hears where focus goes. A pointer user
/// sees focus move only on a text field, as its caret and outline.
pub(crate) fn keyboard_or_reader(ctx: &egui::Context) -> bool {
    let keyboard = ctx.data(|data| {
        data.get_temp::<bool>(crate::theme::keyboard_focus_id())
            .unwrap_or(false)
    });
    // A node builder exists only while AccessKit is on.
    let screen_reader = ctx
        .accesskit_node_builder(egui::accesskit_root_id(), |_| ())
        .is_some();
    keyboard || screen_reader
}

/// Drops the text of a digit shortcut taken this frame: a digit with Alt,
/// or with Control on macOS, such as Alt+2. Windows delivers Alt+2 as the
/// key and as the text "2": with the key taken by its shortcut, the text
/// would still reach a focused field and be typed there. Control with a
/// digit types nothing.
fn drop_shortcut_text(ctx: &egui::Context) {
    let held = |modifiers: &Modifiers| {
        if cfg!(target_os = "macos") {
            modifiers.ctrl
        } else {
            modifiers.alt
        }
    };
    ctx.input_mut(|input| {
        // Taken: in this frame's input, but no longer among its events.
        let taken: Vec<&str> = input
            .raw
            .events
            .iter()
            .filter(|event| !input.events.contains(event))
            .filter_map(|event| match event {
                egui::Event::Key {
                    key:
                        key @ (Key::Num0
                        | Key::Num1
                        | Key::Num2
                        | Key::Num3
                        | Key::Num4
                        | Key::Num5
                        | Key::Num6
                        | Key::Num7
                        | Key::Num8
                        | Key::Num9),
                    pressed: true,
                    modifiers,
                    ..
                } if held(modifiers) => Some(key.name()),
                _ => None,
            })
            .collect();
        for digit in taken {
            if let Some(index) = input
                .events
                .iter()
                .position(|event| matches!(event, egui::Event::Text(text) if text == digit))
            {
                input.events.remove(index);
            }
        }
    });
}

/// Handles keys while the cropper covers the window: Escape leaves the
/// staged picture alone, Enter keeps the edit, Ctrl+Z (Command+Z on macOS)
/// takes the latest mark back, and Ctrl+Shift+Z or Ctrl+Y puts it back.
///
/// Enter on a focused button the reader can reach, the cropper's own or the
/// window's above it, presses that button instead, as anywhere else, so Enter
/// on Cancel cancels and Enter on Turn left turns the picture. A control under
/// the cropper, such as the message field it was opened over, leaves Enter to
/// the edit, also in the cropper's first frame, before egui knows it covers
/// that control.
fn editor_keys(app: &mut App, ctx: &egui::Context) {
    let on_button = on_overlay_button(ctx, super::image_editor::area_id());
    let mut actions = Vec::new();
    ctx.input_mut(|input| {
        if input.consume_key(Modifiers::NONE, Key::Escape) {
            actions.push(Action::CancelPictureEdit);
        }
        if !on_button && input.consume_key(Modifiers::NONE, Key::Enter) {
            actions.push(Action::ApplyPictureEdit);
        }
    });
    let mut history = None;
    ctx.input_mut(|input| {
        // A pattern without Shift matches with Shift held too, so the redo
        // spelling is asked for first.
        if input.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z)
            || input.consume_key(Modifiers::COMMAND, Key::Y)
        {
            history = Some(Step::Redo);
        } else if input.consume_key(Modifiers::COMMAND, Key::Z) {
            history = Some(Step::Undo);
        }
    });
    if let Some(edit) = app
        .picture_edit
        .as_mut()
        .filter(|edit| edit.drawing.is_none())
    {
        match history {
            Some(Step::Undo) => edit.undo(),
            Some(Step::Redo) => edit.redo(),
            None => {}
        }
    }
    app.actions.extend(actions);
}

/// Whether the focus is on something Enter presses. The hidden message field
/// may still hold it.
fn on_button(ctx: &egui::Context) -> bool {
    let Some(focused) = ctx.memory(|memory| memory.focused()) else {
        return false;
    };
    focused != egui::Id::unique("composer-text")
        && ctx.viewport(|viewport| {
            viewport
                .prev_pass
                .widgets
                .get(focused)
                .is_some_and(|widget| widget.sense.senses_click())
        })
}

/// Whether the focus is on a button of the full-window overlay `area`, which
/// Enter then presses rather than the overlay's own Enter.
fn on_overlay_button(ctx: &egui::Context, area: egui::Id) -> bool {
    let focused = ctx.memory(|memory| memory.focused()).and_then(|focused| {
        ctx.viewport(|viewport| {
            viewport
                .prev_pass
                .widgets
                .get(focused)
                .map(|widget| (widget.layer_id, widget.sense.senses_click()))
        })
    });
    let overlay = egui::LayerId::new(egui::Order::Foreground, area);
    focused.is_some_and(|(layer, clicks)| {
        clicks
            && ctx.memory(|memory| {
                // The overlay is the modal layer from the pass after its
                // first: until then everything takes the pointer and the
                // keys, the message field under it too, so only a layer
                // drawn above every Foreground one is surely above it.
                memory.allows_interaction(layer)
                    && (memory.top_modal_layer() == Some(overlay)
                        || layer.order > egui::Order::Foreground)
            })
    })
}

/// A step through the picture editor's marks.
enum Step {
    Undo,
    Redo,
}

/// Handles a playing clip's keys while the viewer shows it: Space plays or
/// pauses, M mutes, S changes the speed, and the arrows jump five seconds, as
/// they step through the album only while a picture is on the stage. Escape
/// closes the viewer, which puts a video back in its message.
fn video_keys(app: &mut App, ctx: &egui::Context) {
    let Some((message, path)) = app
        .video
        .message()
        .map(str::to_owned)
        .zip(app.video.path().map(std::path::Path::to_owned))
    else {
        return;
    };
    // Only the clip on the viewer: anything else was stopped as it opened.
    let on_screen = app.image_preview.as_ref().is_some_and(|preview| {
        preview.message() == message
            && preview.shows_video(&app.viewer_media)
            && preview.clip_path() == Some(path.as_path())
    });
    if !on_screen {
        return;
    }
    let status = app.video.status(&message);
    let jump = |seconds: f32| {
        let status = status.as_ref()?;
        let total = status.total.as_secs_f32();
        (total > 0.0).then(|| Action::SeekVideo {
            message: message.clone(),
            fraction: ((status.position.as_secs_f32() + seconds) / total).clamp(0.0, 1.0),
        })
    };
    let mut actions = Vec::new();
    ctx.input_mut(|input| {
        if input.consume_key(Modifiers::NONE, Key::Space) {
            actions.push(Action::PlayVideo {
                message: message.clone(),
                path: path.clone(),
            });
        }
        if input.consume_key(Modifiers::NONE, Key::M) {
            actions.push(Action::ToggleVideoSound);
        }
        if input.consume_key(Modifiers::NONE, Key::S) {
            actions.push(Action::CycleVideoSpeed);
        }
        if input.consume_key(Modifiers::NONE, Key::ArrowLeft) {
            actions.extend(jump(-5.0));
        }
        if input.consume_key(Modifiers::NONE, Key::ArrowRight) {
            actions.extend(jump(5.0));
        }
    });
    app.actions.extend(actions);
}

/// Handles keys while a sticker is shown large: Escape closes it, Cmd/Ctrl+P
/// opens the Quick-Switcher, and no chat shortcut or typing reaches the chat
/// behind it.
fn sticker_view_keys(app: &mut App, ctx: &egui::Context) {
    let mut actions = Vec::new();
    ctx.input_mut(|input| {
        if !app.ime_composing
            && app.is_linked()
            && !app.app_lock.is_locked()
            && app.dialog.is_none()
            && !app.show_update
            && take_command_p(input)
        {
            actions.push(Action::ToggleQuickSwitcher);
            return;
        }
        if input.consume_key(Modifiers::NONE, Key::Escape) {
            actions.push(Action::CloseStickerPreview);
        }
        input
            .events
            .retain(|event| !crate::image_preview::consumes_key(event));
    });
    app.actions.extend(actions);
}

/// Ctrl+F searches the open chat, as in WhatsApp, the chat list when no
/// chat is open, and the settings on the Settings page.
fn find_action(app: &App) -> Action {
    match app.page {
        Page::Settings => Action::FocusSettingsSearch,
        Page::Chats | Page::Calls | Page::Communities if app.open_chat.is_some() => {
            Action::OpenChatSearch
        }
        _ => Action::FocusSearch,
    }
}

/// Ctrl+E archives the open chat, or unarchives an archived one, as in
/// WhatsApp. Archiving closes the chat, as the chat menus do.
fn archive_action(app: &App) -> Option<Action> {
    if !app.chat_view()
        || app.dialog.is_some()
        || app.show_update
        || app.picker.is_some()
        || app.reaction_target.is_some()
        || app.recording.is_some()
    {
        return None;
    }
    let chat = app.chat(app.open_chat.as_deref()?)?;
    Some(Action::SetArchived(chat.id.clone(), !chat.archived))
}

/// Ctrl+Shift+A shows the next linked number, in the switcher's order and
/// wrapping after the last. An account still being added is left through
/// its own Cancel, not by this shortcut.
fn next_account_action(app: &App) -> Option<Action> {
    if !app.has_several_accounts()
        || app.adding_account
        || app.dialog.is_some()
        || app.show_update
        || app.picker.is_some()
        || app.reaction_target.is_some()
        || app.recording.is_some()
    {
        return None;
    }
    let next = (app.active + 1) % app.accounts.len();
    Some(Action::SwitchAccount(app.accounts[next].id.clone()))
}

/// Control held with no other modifier: on macOS, Command+Control is
/// Command's, which `consume_key` would also match as Control.
fn control_alone(modifiers: Modifiers) -> bool {
    modifiers.ctrl && !modifiers.command && !modifiers.mac_cmd && !modifiers.alt && !modifiers.shift
}

/// The message list's modifier held alone: Control on macOS, Alt elsewhere.
fn messages_modifier_alone(modifiers: Modifiers) -> bool {
    if cfg!(target_os = "macos") {
        control_alone(modifiers)
    } else {
        modifiers.matches_exact(Modifiers::ALT)
    }
}

/// The message list's shortcut: Alt+2, but Control+2 on macOS, where
/// Command with a digit opens a chat. `label` shows "Control" as ⌃ there.
const MESSAGES_KEYS: &str = if cfg!(target_os = "macos") {
    "Control+2"
} else {
    "Alt+2"
};

/// Opens the emoji picker from the message input. Control on every platform:
/// `label` would show "Ctrl" as ⌘ on macOS.
const EMOJI_KEYS: &str = if cfg!(target_os = "macos") {
    "Control+. / Control+;"
} else {
    "Ctrl+. / Ctrl+;"
};

/// Deletes the current message for me. A Mac's Delete key is Backspace, and
/// Fn+Delete is Delete.
const DELETE_KEYS: &str = if cfg!(target_os = "macos") {
    "Delete / Fn+Delete"
} else {
    "Delete"
};

/// Deletes the current message for everyone, the same keys with Shift.
const DELETE_FOR_EVERYONE_KEYS: &str = if cfg!(target_os = "macos") {
    "Shift+Delete / Shift+Fn+Delete"
} else {
    "Shift+Delete"
};

/// Cycles recently visited chats: Control+Tab everywhere, shown as ⌃+Tab
/// on macOS (through `label`) and Ctrl+Tab on Linux and Windows.
const RECENT_CHAT_KEYS: &str = if cfg!(target_os = "macos") {
    "Control+Tab"
} else {
    "Ctrl+Tab"
};

/// Shortcuts shown in the help dialog.
pub const SHORTCUTS: &[(&str, &str)] = &[
    ("Ctrl+P", "Quick-switch chats"),
    (RECENT_CHAT_KEYS, "Switch to recent chat"),
    ("Ctrl+K / Ctrl+Shift+F", "Search chats"),
    ("Ctrl+F", "Search the open chat or the settings"),
    (
        "↑ / ↓, Enter",
        "Walk the open chat's search results and jump to one",
    ),
    ("Ctrl+L", "Focus the message input"),
    (EMOJI_KEYS, "Emoji picker (in the message input)"),
    ("Alt+↑ / Alt+↓", "Previous / next chat"),
    ("Ctrl+Shift+[ / ]", "Previous / next chat, as in WhatsApp"),
    ("Ctrl+1..9", "Open a chat by its position in the chat list"),
    ("Ctrl+Shift+1", "Chats"),
    ("Ctrl+Shift+2", "Calls"),
    ("Ctrl+Shift+3", "Updates"),
    ("Ctrl+Shift+4", "Communities"),
    ("↑", "Edit the previous message (when the input is empty)"),
    ("Enter", "Send (Shift+Enter for a new line)"),
    (
        "Escape",
        "Dismiss the current action, close the chat, or return from search, Calls, Starred or Archived",
    ),
    ("Ctrl+N", "New chat or message yourself"),
    ("Ctrl+E", "Archive or unarchive the open chat"),
    ("Ctrl+Shift+A", "Switch to the next linked number"),
    (
        "Ctrl+V",
        "Paste text, or stage a picture from the clipboard",
    ),
    ("Ctrl+C", "Copy the selected messages"),
    ("Ctrl+B", "Collapse or expand the chat list"),
    (
        "Ctrl+End",
        "Jump to the newest message (when the input is empty)",
    ),
    (MESSAGES_KEYS, "Go to the message list"),
    (
        "↑ / ↓, Home / End, PgUp / PgDn",
        "Move through messages (in the message list)",
    ),
    ("Shift+F10", "Message menu (in the message list)"),
    ("R", "Reply to the message (in the message list)"),
    ("E", "React to the message (in the message list)"),
    ("C", "Copy the message (in the message list)"),
    ("F", "Forward the message (in the message list)"),
    (
        DELETE_KEYS,
        "Delete the message for me (in the message list)",
    ),
    (
        DELETE_FOR_EVERYONE_KEYS,
        "Delete the message for everyone (in the message list)",
    ),
    ("G", "Go to the replied message (in the message list)"),
    ("PgUp / PgDn", "Scroll the open chat by a page"),
    (
        "Home / End",
        "Top / bottom of the open chat (when the input is empty)",
    ),
    ("Ctrl+,", "Settings"),
    ("Ctrl++ / Ctrl+-", "Zoom in / out"),
    ("Ctrl+0", "Reset zoom"),
    ("← / →", "Previous / next item in the media viewer"),
    ("? / Ctrl+/", "Keyboard shortcuts (? when not typing)"),
    ("Ctrl+Shift+L", "Lock ZapFast (with an app lock password)"),
    ("Ctrl+W", "Close the window (ZapFast remains in the tray)"),
    ("Ctrl+Q", "Quit"),
];

/// What a shortcut does, in the reader's language. The table keeps each
/// description's English words, which never change under it; this is where
/// each is said.
pub fn does(locale: crate::i18n::Locale, what: &'static str) -> std::borrow::Cow<'static, str> {
    use crate::i18n::gettext;
    match what {
        "Quick-switch chats" => gettext(locale, "Quick-switch chats"),
        "Switch to recent chat" => gettext(locale, "Switch to recent chat"),
        "Search chats" => gettext(locale, "Search chats"),
        "Search the open chat or the settings" => {
            gettext(locale, "Search the open chat or the settings")
        }
        "Walk the open chat's search results and jump to one" => gettext(
            locale,
            "Walk the open chat's search results and jump to one",
        ),
        "Focus the message input" => gettext(locale, "Focus the message input"),
        "Emoji picker (in the message input)" => {
            gettext(locale, "Emoji picker (in the message input)")
        }
        "Previous / next chat" => gettext(locale, "Previous / next chat"),
        "Previous / next chat, as in WhatsApp" => {
            gettext(locale, "Previous / next chat, as in WhatsApp")
        }
        "Open a chat by its position in the chat list" => {
            gettext(locale, "Open a chat by its position in the chat list")
        }
        "Chats" => gettext(locale, "Chats"),
        "Calls" => gettext(locale, "Calls"),
        "Updates" => gettext(locale, "Updates"),
        "Communities" => gettext(locale, "Communities"),
        "Edit the previous message (when the input is empty)" => gettext(
            locale,
            "Edit the previous message (when the input is empty)",
        ),
        "Send (Shift+Enter for a new line)" => gettext(locale, "Send (Shift+Enter for a new line)"),
        "Dismiss the current action, close the chat, or return from search, Calls, Starred or Archived" => {
            gettext(
                locale,
                "Dismiss the current action, close the chat, or return from search, Calls, Starred or Archived",
            )
        }
        "New chat or message yourself" => gettext(locale, "New chat or message yourself"),
        "Archive or unarchive the open chat" => {
            gettext(locale, "Archive or unarchive the open chat")
        }
        "Switch to the next linked number" => gettext(locale, "Switch to the next linked number"),
        "Paste text, or stage a picture from the clipboard" => {
            gettext(locale, "Paste text, or stage a picture from the clipboard")
        }
        "Copy the selected messages" => gettext(locale, "Copy the selected messages"),
        "Collapse or expand the chat list" => gettext(locale, "Collapse or expand the chat list"),
        "Jump to the newest message (when the input is empty)" => gettext(
            locale,
            "Jump to the newest message (when the input is empty)",
        ),
        "Go to the message list" => gettext(locale, "Go to the message list"),
        "Move through messages (in the message list)" => {
            gettext(locale, "Move through messages (in the message list)")
        }
        "Message menu (in the message list)" => {
            gettext(locale, "Message menu (in the message list)")
        }
        "Reply to the message (in the message list)" => {
            gettext(locale, "Reply to the message (in the message list)")
        }
        "React to the message (in the message list)" => {
            gettext(locale, "React to the message (in the message list)")
        }
        "Copy the message (in the message list)" => {
            gettext(locale, "Copy the message (in the message list)")
        }
        "Forward the message (in the message list)" => {
            gettext(locale, "Forward the message (in the message list)")
        }
        "Delete the message for me (in the message list)" => {
            gettext(locale, "Delete the message for me (in the message list)")
        }
        "Delete the message for everyone (in the message list)" => gettext(
            locale,
            "Delete the message for everyone (in the message list)",
        ),
        "Go to the replied message (in the message list)" => {
            gettext(locale, "Go to the replied message (in the message list)")
        }
        "Scroll the open chat by a page" => gettext(locale, "Scroll the open chat by a page"),
        "Top / bottom of the open chat (when the input is empty)" => gettext(
            locale,
            "Top / bottom of the open chat (when the input is empty)",
        ),
        "Settings" => gettext(locale, "Settings"),
        "Zoom in / out" => gettext(locale, "Zoom in / out"),
        "Reset zoom" => gettext(locale, "Reset zoom"),
        "Previous / next item in the media viewer" => {
            gettext(locale, "Previous / next item in the media viewer")
        }
        "Keyboard shortcuts (? when not typing)" => {
            gettext(locale, "Keyboard shortcuts (? when not typing)")
        }
        "Lock ZapFast (with an app lock password)" => {
            gettext(locale, "Lock ZapFast (with an app lock password)")
        }
        "Close the window (ZapFast remains in the tray)" => {
            gettext(locale, "Close the window (ZapFast remains in the tray)")
        }
        "Quit" => gettext(locale, "Quit"),
        other => other.into(),
    }
}

/// Updates [`App::ime_composing`] from this frame's IME events so keyboard
/// shortcuts never interrupt an active preedit composition.
fn update_ime_composing(app: &mut App, ctx: &egui::Context) {
    ctx.input(|input| {
        if !input.focused {
            app.ime_composing = false;
        }
        for event in &input.events {
            if let egui::Event::Ime(ime) = event {
                match ime {
                    egui::ImeEvent::Preedit { text, .. } => {
                        app.ime_composing = !text.is_empty();
                    }
                    egui::ImeEvent::Commit(_) => {
                        app.ime_composing = false;
                    }
                    _ => {}
                }
            }
        }
    });
}

/// Takes an exact `Cmd+P` (`Ctrl+P` on Linux/Windows), leaving `Ctrl+P` on
/// macOS and shifted/alt variants alone.
fn take_command_p(input: &mut egui::InputState) -> bool {
    let mut taken = false;
    input.events.retain(|event| {
        if taken {
            return true;
        }
        let matched = matches!(
            event,
            egui::Event::Key {
                key: Key::P,
                pressed: true,
                modifiers,
                ..
            } if !modifiers.alt
                && !modifiers.shift
                && modifiers.matches_exact(Modifiers::COMMAND)
        );
        taken |= matched;
        !matched
    });
    taken
}

/// Takes `Ctrl+Tab` (`Some(1)`) or `Ctrl+Shift+Tab` (`Some(-1)`), leaving
/// plain `Tab`, `Shift+Tab`, `Cmd+Tab`, and `Alt+Tab` untouched.
fn take_ctrl_tab(input: &mut egui::InputState) -> Option<i8> {
    let mut dir = None;
    input.events.retain(|event| {
        if dir.is_some() {
            return true;
        }
        if let egui::Event::Key {
            key: Key::Tab,
            pressed: true,
            modifiers,
            ..
        } = event
            && modifiers.ctrl
            && !modifiers.mac_cmd
            && !modifiers.alt
        {
            dir = Some(if modifiers.shift { -1 } else { 1 });
            return false;
        }
        true
    });
    dir
}

/// Takes `Ctrl+key` alone (Emacs/macOS-style list navigation inside the
/// Quick-Switcher). On Linux/Windows `Ctrl+P` toggles the palette closed via
/// [`take_command_p`] before reaching this check.
fn take_ctrl_letter(input: &mut egui::InputState, key: Key) -> bool {
    let mut taken = false;
    input.events.retain(|event| {
        if taken {
            return true;
        }
        let matched = matches!(
            event,
            egui::Event::Key {
                key: found,
                pressed: true,
                modifiers,
                ..
            } if *found == key
                && modifiers.ctrl
                && !modifiers.mac_cmd
                && !modifiers.alt
                && !modifiers.shift
        );
        taken |= matched;
        !matched
    });
    taken
}

/// Handles keys while the floating Quick-Switcher palette is open.
fn quick_switcher_keys(app: &mut App, ctx: &egui::Context) {
    let first_pass = ctx.current_pass_index() == 0;
    if first_pass {
        app.quick_switcher.pending_confirm = false;
    }
    if app.ime_composing {
        return;
    }
    let mut toggle = false;
    let mut close = false;
    let mut step: isize = 0;
    let mut confirm = false;
    let mut consumed_tab = false;
    ctx.input_mut(|input| {
        if take_command_p(input) {
            toggle = true;
            return;
        }
        if input.consume_key(Modifiers::NONE, Key::Escape) {
            close = true;
            return;
        }
        if take_plain(input, Key::ArrowDown) || take_ctrl_letter(input, Key::N) {
            step = 1;
        } else if take_plain(input, Key::ArrowUp)
            || (cfg!(target_os = "macos") && take_ctrl_letter(input, Key::P))
        {
            step = -1;
        }
        if take_plain(input, Key::Enter) {
            confirm = true;
        }
        // Keep Tab / Shift+Tab from moving focus out of the palette's search field.
        input.events.retain(|event| {
            let is_tab = matches!(
                event,
                egui::Event::Key {
                    key: Key::Tab,
                    pressed: true,
                    ..
                }
            );
            consumed_tab |= is_tab;
            !is_tab
        });
    });
    if consumed_tab {
        ctx.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
    }
    if !first_pass {
        return;
    }
    if toggle {
        app.actions.push(Action::ToggleQuickSwitcher);
        return;
    }
    if close {
        app.actions.push(Action::CloseQuickSwitcher);
        return;
    }
    if step != 0 {
        app.quick_switcher.step(step);
    }
    if confirm {
        // Resolve after the search field processes this frame's text/paste
        // events and re-ranks candidates inside `ui::quick_switcher::show`.
        app.quick_switcher.pending_confirm = true;
    }
}

/// Uses Command and Option labels on macOS.
pub fn label(keys: &str) -> String {
    if cfg!(target_os = "macos") {
        keys.replace("Control", "⌃")
            .replace("Ctrl", "⌘")
            .replace("Strg", "⌘")
            .replace("Alt", "⌥")
    } else {
        keys.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every description the shortcuts dialog shows is asked for by its own
    /// literal, so a catalog can translate it, and a language without the
    /// words keeps the English.
    #[test]
    fn every_shortcut_description_is_said_through_gettext() {
        let source = include_str!("keys.rs");
        // The function's own text, however rustfmt lays it out.
        let said = source
            .split("pub fn does(")
            .nth(1)
            .and_then(|rest| {
                rest.split(
                    "
}
",
                )
                .next()
            })
            .expect("the function that says them");
        let english = crate::i18n::Locale::default();
        for (_, what) in SHORTCUTS {
            assert!(
                said.contains(&format!("\"{what}\"")),
                "{what:?} is not said by its own literal"
            );
            assert_eq!(does(english, what), *what);
        }
    }

    /// An app whose open chat holds `messages`, by id and content, in order,
    /// with the folder it keeps its files in, which goes when dropped.
    fn app_with(messages: Vec<(&str, crate::model::Content)>) -> (tempfile::TempDir, App, String) {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        let chat = "1@s.whatsapp.net".to_owned();
        let conversation = app.conversations.entry(chat.clone()).or_default();
        for (index, (id, content)) in messages.into_iter().enumerate() {
            conversation.messages.push(crate::model::Message {
                id: id.into(),
                chat: chat.clone(),
                sender: chat.clone(),
                sender_name: None,
                from_me: false,
                timestamp: 1 + index as i64,
                history_order: None,
                content,
                status: crate::model::Delivery::None,
                delivered_at: None,
                read_at: None,
                quoted: None,
                reactions: Vec::new(),
                edited: false,
                mentions: Vec::new(),
                forwarded: false,
                thumbnail: None,
            });
        }
        app.open_chat = Some(chat.clone());
        (root, app, chat)
    }

    /// G takes no key from a message that replies to nothing.
    #[test]
    fn g_is_left_alone_without_a_quote() {
        let (_root, mut app, chat) = app_with(vec![("text", crate::model::Content::text("Hello"))]);
        let ctx = egui::Context::default();
        let mut left = 0;
        let mut output = ctx.run_ui(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: Key::G,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ui| {
                assert!(message_keys(&mut app, ui.ctx(), &chat, "text").is_empty());
                left = ui.input(|input| input.events.len());
            },
        );
        output.textures_delta.clear();
        assert_eq!(left, 1, "G is still there for others");
    }

    #[test]
    fn ctrl_f_searches_the_open_chat_the_list_or_the_settings() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        assert!(matches!(find_action(&app), Action::FocusSearch));
        app.open_chat = Some("1@s.whatsapp.net".into());
        app.page = Page::Chats;
        assert!(matches!(find_action(&app), Action::OpenChatSearch));
        app.page = Page::Settings;
        assert!(matches!(find_action(&app), Action::FocusSettingsSearch));
        app.page = Page::Wallpaper;
        assert!(matches!(find_action(&app), Action::FocusSearch));
    }

    /// An app with three texts in its open chat, the message list focused.
    fn focused_list() -> (tempfile::TempDir, App, String, egui::Context) {
        let (root, mut app, chat) = app_with(vec![
            ("one", crate::model::Content::text("One")),
            (
                "two",
                crate::model::Content::text("Two https://a.org https://b.org"),
            ),
            ("three", crate::model::Content::text("Three")),
        ]);
        app.page = Page::Chats;
        app.message_cursor.insert(chat.clone(), "two".into());
        (root, app, chat, egui::Context::default())
    }

    /// `press` with the message list of `chat` focused, and the actions it
    /// queued.
    fn press_in_list(app: &mut App, ctx: &egui::Context, chat: &str, key: Key) -> Vec<Action> {
        app.actions.clear();
        let list = crate::ui::conversation::messages_list_id(chat);
        ctx.memory_mut(|memory| memory.request_focus(list));
        press(app, ctx, key, Modifiers::NONE);
        std::mem::take(&mut app.actions)
    }

    /// The keys that act on one message (R, E, C, F, Delete) wait while the
    /// chat selects messages: the bubbles draw no menu then, and the keys
    /// would act behind the selection's back. Up and Down still move the
    /// list.
    #[test]
    fn a_selection_holds_the_keys_that_act_on_a_message() {
        let (_root, mut app, chat, ctx) = focused_list();
        let keys = [Key::R, Key::E, Key::C, Key::F, Key::Delete];
        for key in keys {
            assert!(
                !press_in_list(&mut app, &ctx, &chat, key).is_empty(),
                "{key:?} acts without a selection"
            );
        }
        app.selection = Some((chat.clone(), Vec::new()));
        for key in keys {
            let actions = press_in_list(&mut app, &ctx, &chat, key);
            assert!(actions.is_empty(), "{key:?} while selecting: {actions:?}");
        }
        assert_eq!(
            press_in_list(&mut app, &ctx, &chat, Key::ArrowUp),
            [Action::MessageCursor(crate::ui::list_nav::Step::Previous)]
        );
    }

    /// The call screen covers the chats: the message keys leave the list
    /// behind it alone, and come back once the screen is put aside.
    #[test]
    fn the_call_screen_holds_the_message_keys() {
        let (_root, mut app, chat, ctx) = focused_list();
        app.call = Some(crate::calls::CallUpdate {
            generation: 1,
            chat: chat.clone(),
            direction: crate::model::CallDirection::Outgoing,
            video: false,
            phase: crate::calls::CallPhase::Active,
            started: Some(std::time::Instant::now()),
            muted: false,
            camera_on: false,
            speaker_muted: false,
            remote_video: false,
            video_requested: false,
            outcome: None,
            peer_audio: None,
            lost_devices: Vec::new(),
            microphone: None,
            speaker: None,
            camera: None,
            group: None,
        });
        assert_eq!(press_in_list(&mut app, &ctx, &chat, Key::R), []);
        app.call_surface_hidden = true;
        assert_eq!(
            press_in_list(&mut app, &ctx, &chat, Key::R),
            [Action::Reply("two".into()), Action::FocusComposer]
        );
    }

    /// One frame with the message list of `chat` focused, `events` in it and
    /// `modifiers` held: the actions it queued, and what it said.
    fn in_list_with(
        app: &mut App,
        ctx: &egui::Context,
        chat: &str,
        modifiers: Modifiers,
        events: Vec<egui::Event>,
    ) -> (Vec<Action>, String) {
        app.actions.clear();
        app.announcer = Default::default();
        let list = crate::ui::conversation::messages_list_id(chat);
        ctx.memory_mut(|memory| memory.request_focus(list));
        let held = std::iter::once(egui::Event::ModifiersChanged(modifiers));
        let mut output = ctx.run_ui(
            egui::RawInput {
                events: held.chain(events).collect(),
                ..Default::default()
            },
            |ui| {
                handle(app, ui.ctx());
                app.announcer.show(ui.ctx(), true);
            },
        );
        output.textures_delta.clear();
        let spoken = app.announcer.spoken().concat();
        (std::mem::take(&mut app.actions), spoken)
    }

    /// Shift+Delete, as egui reports it outside Windows.
    fn shift_delete() -> egui::Event {
        egui::Event::Key {
            key: Key::Delete,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::SHIFT,
        }
    }

    /// The focused list's current message made ours, sent now.
    fn own_recent(app: &mut App, chat: &str) {
        let conversation = app.conversations.get_mut(chat).unwrap();
        let message = conversation
            .messages
            .iter_mut()
            .find(|message| message.id == "two")
            .unwrap();
        message.from_me = true;
        message.timestamp = crate::util::now();
    }

    /// Shift+Delete on our own recent message opens the confirmation that
    /// the menu's "Delete for everyone" opens, and deletes nothing itself.
    /// On Windows egui reports the press as Cut alone, with Shift held;
    /// Ctrl+X, also Cut, deletes nothing.
    #[test]
    fn shift_delete_asks_to_delete_the_message_for_everyone() {
        let (_root, mut app, chat, ctx) = focused_list();
        own_recent(&mut app, &chat);
        let everyone = crate::ui::conversation::delete_for_everyone_action(&chat, "two");
        let (actions, spoken) = in_list_with(
            &mut app,
            &ctx,
            &chat,
            Modifiers::SHIFT,
            vec![shift_delete()],
        );
        assert_eq!(actions, std::slice::from_ref(&everyone));
        assert_eq!(spoken, "");
        assert!(
            app.dialog.is_none(),
            "the dialog opens from the action, not before"
        );
        let (actions, _) = in_list_with(
            &mut app,
            &ctx,
            &chat,
            Modifiers::SHIFT,
            vec![egui::Event::Cut],
        );
        if cfg!(target_os = "windows") {
            assert_eq!(actions, [everyone]);
        } else {
            assert_eq!(actions, []);
        }
        let (actions, _) = in_list_with(
            &mut app,
            &ctx,
            &chat,
            Modifiers::COMMAND,
            vec![egui::Event::Cut],
        );
        assert_eq!(actions, [], "Ctrl+X");
        assert!(
            app.conversations[&chat]
                .message("two")
                .is_some_and(|message| !matches!(message.content, crate::model::Content::Revoked)),
            "nothing deleted"
        );
    }

    /// Where the menu offers no "Delete for everyone", Shift+Delete opens
    /// nothing and says why, as the keyboard menu names an unavailable entry.
    #[test]
    fn shift_delete_says_why_a_message_cannot_be_deleted_for_everyone() {
        let (_root, mut app, chat, ctx) = focused_list();
        let said = |app: &mut App| {
            let (actions, spoken) =
                in_list_with(app, &ctx, &chat, Modifiers::SHIFT, vec![shift_delete()]);
            assert_eq!(actions, []);
            spoken
        };
        assert_eq!(
            said(&mut app),
            "Delete for everyone, unavailable: Only messages you sent"
        );
        own_recent(&mut app, &chat);
        let two = app.conversations[&chat].message("two").unwrap().clone();
        let mut old = two.clone();
        old.timestamp = 1;
        let mut deleted = two;
        deleted.content = crate::model::Content::Revoked;
        for (message, reason) in [
            (old, "The time limit has passed"),
            (deleted, "This message was deleted"),
        ] {
            let messages = &mut app.conversations.get_mut(&chat).unwrap().messages;
            messages[1] = message;
            assert_eq!(
                said(&mut app),
                format!("Delete for everyone, unavailable: {reason}")
            );
        }
        assert!(app.dialog.is_none());
    }

    /// Shift+Delete waits during a selection and under the call screen, as
    /// the other message keys do, and while the message field has focus it
    /// is the field's.
    #[test]
    fn shift_delete_waits_as_the_other_message_keys_do() {
        let (_root, mut app, chat, ctx) = focused_list();
        own_recent(&mut app, &chat);
        app.selection = Some((chat.clone(), Vec::new()));
        let (actions, spoken) = in_list_with(
            &mut app,
            &ctx,
            &chat,
            Modifiers::SHIFT,
            vec![shift_delete()],
        );
        assert_eq!((actions, spoken.as_str()), (Vec::new(), ""), "selecting");
        app.selection = None;
        app.call_surface_hidden = false;
        app.call = Some(crate::calls::CallUpdate {
            generation: 1,
            chat: chat.clone(),
            direction: crate::model::CallDirection::Outgoing,
            video: false,
            phase: crate::calls::CallPhase::Active,
            started: Some(std::time::Instant::now()),
            muted: false,
            camera_on: false,
            speaker_muted: false,
            remote_video: false,
            video_requested: false,
            outcome: None,
            peer_audio: None,
            lost_devices: Vec::new(),
            microphone: None,
            speaker: None,
            camera: None,
            group: None,
        });
        let (actions, spoken) = in_list_with(
            &mut app,
            &ctx,
            &chat,
            Modifiers::SHIFT,
            vec![shift_delete()],
        );
        assert_eq!((actions, spoken.as_str()), (Vec::new(), ""), "call screen");
        app.call = None;
        // Focus on the message field, not the list: no message is current.
        app.actions.clear();
        let mut output = ctx.run_ui(
            egui::RawInput {
                events: vec![
                    egui::Event::ModifiersChanged(Modifiers::SHIFT),
                    shift_delete(),
                ],
                ..Default::default()
            },
            |ui| {
                ui.memory_mut(|memory| memory.request_focus(egui::Id::unique("composer-text")));
                handle(&mut app, ui.ctx());
            },
        );
        output.textures_delta.clear();
        assert_eq!(app.actions, [], "typing");
    }

    /// A Mac's Delete key is Backspace: there it asks to delete the message
    /// for me, as Delete does; elsewhere Backspace is left alone.
    #[test]
    fn backspace_deletes_for_me_on_macos_only() {
        let (_root, mut app, chat) = app_with(vec![("text", crate::model::Content::text("Hello"))]);
        let mut key = |key: Key, modifiers: Modifiers| {
            let ctx = egui::Context::default();
            let mut actions = Vec::new();
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events: vec![egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers,
                    }],
                    ..Default::default()
                },
                |ui| actions = message_keys(&mut app, ui.ctx(), &chat, "text"),
            );
            output.textures_delta.clear();
            actions
        };
        let actions = key(Key::Backspace, Modifiers::NONE);
        if cfg!(target_os = "macos") {
            assert_eq!(
                actions,
                [crate::ui::conversation::delete_for_me_action(&chat, "text")]
            );
        } else {
            assert!(actions.is_empty(), "{actions:?}");
        }
        let actions = key(Key::Backspace, Modifiers::COMMAND);
        assert!(actions.is_empty(), "only plain: {actions:?}");
    }

    #[test]
    fn escape_clears_the_settings_search_before_leaving_settings() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        app.page = Page::Settings;
        app.settings_search = "sound".into();
        let ctx = egui::Context::default();
        escape(&mut app, &ctx);
        assert!(
            matches!(app.actions.as_slice(), [Action::SearchSettings(text)] if text.is_empty())
        );
        app.actions.clear();
        app.settings_search.clear();
        escape(&mut app, &ctx);
        assert!(matches!(
            app.actions.as_slice(),
            [Action::Open(Page::Chats)]
        ));
    }

    #[test]
    fn escape_leaves_the_calls_page() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        app.page = Page::Calls;
        escape(&mut app, &egui::Context::default());
        assert!(matches!(
            app.actions.as_slice(),
            [Action::Open(Page::Chats)]
        ));
    }

    #[test]
    fn escape_closes_the_new_call_list_then_returns_to_the_chats() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        app.page = Page::Calls;
        app.new_call = true;
        app.open_chat = Some("ada@s.whatsapp.net".into());
        app.picked_call = Some(("ada@s.whatsapp.net".into(), "call-1".into()));
        let ctx = egui::Context::default();
        escape(&mut app, &ctx);
        assert!(matches!(
            app.actions.as_slice(),
            [Action::ShowNewCall(false)]
        ));
        app.actions.clear();
        app.new_call = false;
        // Beside the history, the picked chat stays open on the way out.
        escape(&mut app, &ctx);
        assert!(matches!(
            app.actions.as_slice(),
            [Action::Open(Page::Chats)]
        ));
    }

    /// Escape leaves the call screen rather than the call.
    ///
    /// The window shrinks back first and only the next Escape puts the surface aside, and neither
    /// one hangs up: a call the reader stepped away from is still running behind the bar. This is
    /// the rule the whole call surface turns on, so it is checked through the real key handler
    /// rather than only through the actions it pushes.
    #[test]
    fn escape_leaves_the_call_screen_without_ending_the_call() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        app.call = Some(crate::calls::CallUpdate {
            generation: 1,
            chat: "1@s.whatsapp.net".to_owned(),
            direction: crate::model::CallDirection::Outgoing,
            video: false,
            phase: crate::calls::CallPhase::Active,
            started: Some(std::time::Instant::now()),
            muted: false,
            camera_on: false,
            speaker_muted: false,
            remote_video: false,
            video_requested: false,
            outcome: None,
            peer_audio: None,
            lost_devices: Vec::new(),
            microphone: None,
            speaker: None,
            camera: None,
            group: None,
        });
        app.call_fullscreen = true;
        let ctx = egui::Context::default();
        escape(&mut app, &ctx);
        assert!(
            matches!(app.actions.as_slice(), [Action::ToggleCallFullscreen]),
            "the window shrinks back first: {:?}",
            app.actions
        );
        app.actions.clear();
        // The window is back at its normal size, which is what that action does, so the next
        // Escape reaches the surface rather than the full-screen state.
        app.call_fullscreen = false;
        escape(&mut app, &ctx);
        assert!(
            matches!(app.actions.as_slice(), [Action::LeaveCallSurface]),
            "and only then does the surface step aside: {:?}",
            app.actions
        );
        assert!(
            !app.actions
                .iter()
                .any(|action| matches!(action, Action::HangupCall)),
            "neither Escape hangs up"
        );
        assert_eq!(
            app.call.as_ref().map(|call| call.phase),
            Some(crate::calls::CallPhase::Active),
            "Escape never ends the call"
        );
    }

    /// Ctrl+C / Cmd+C (both Key::C and native egui::Event::Copy) copies images
    /// as image data and copies videos (including playing motion photo clips)
    /// as files via `clip_path`.
    #[test]
    fn ctrl_c_copies_images_and_videos_from_the_viewer() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        let ctx = egui::Context::default();
        let send_events = |app: &mut App, ctx: &egui::Context, events: Vec<egui::Event>| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| handle(app, ui.ctx()),
            );
            output.textures_delta.clear();
        };
        let key_copy = || {
            vec![egui::Event::Key {
                key: Key::C,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::CTRL,
            }]
        };
        let showing = |path: &str, message: &str| {
            Some(crate::image_preview::PreviewState::new(
                Some(std::path::PathBuf::from(path)),
                "fixture".into(),
                message.into(),
            ))
        };
        app.image_preview = showing("/cache/photo.png", "m1");
        send_events(&mut app, &ctx, key_copy());
        assert_eq!(
            app.actions.as_slice(),
            [Action::CopyImage(std::path::PathBuf::from(
                "/cache/photo.png"
            ))]
        );

        app.actions.clear();
        app.image_preview = showing("/cache/clip.mp4", "m2");
        send_events(&mut app, &ctx, key_copy());
        assert_eq!(
            app.actions.as_slice(),
            [Action::CopyFile(std::path::PathBuf::from(
                "/cache/clip.mp4"
            ))]
        );

        app.actions.clear();
        send_events(&mut app, &ctx, vec![egui::Event::Copy]);
        assert_eq!(
            app.actions.as_slice(),
            [Action::CopyFile(std::path::PathBuf::from(
                "/cache/clip.mp4"
            ))]
        );

        app.actions.clear();
        let mut motion = crate::image_preview::PreviewState::new(
            Some(std::path::PathBuf::from("/cache/motion.jpg")),
            "fixture".into(),
            "m3".into(),
        );
        motion.play_motion(std::path::PathBuf::from("/cache/motion.mp4"));
        app.image_preview = Some(motion);
        send_events(&mut app, &ctx, vec![egui::Event::Copy]);
        assert_eq!(
            app.actions.as_slice(),
            [Action::CopyFile(std::path::PathBuf::from(
                "/cache/motion.mp4"
            ))]
        );
    }

    /// A paused take waits in its chat: Enter and Escape pressed in Settings
    /// or a search field neither send nor discard it.
    #[test]
    fn a_waiting_recording_takes_enter_and_escape_only_in_its_chat() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        let ctx = egui::Context::default();
        app.open_chat = Some("fixture@s.whatsapp.net".into());
        app.recording = Some(crate::audio::Recorder::paused_rehearsal());
        let reaches = |app: &mut App| {
            [Key::Enter, Key::Escape].map(|key| {
                app.actions.clear();
                press(app, &ctx, key, Modifiers::NONE);
                app.actions
                    .iter()
                    .any(|action| matches!(action, Action::SendRecording | Action::CancelRecording))
            })
        };
        assert_eq!(reaches(&mut app), [true, true]);
        app.page = Page::Settings;
        assert_eq!(reaches(&mut app), [false, false]);
        app.page = Page::Chats;
        app.dialog = Some(Dialog::Shortcuts);
        assert_eq!(reaches(&mut app), [false, false]);
        app.dialog = None;
        let search = egui::Id::unique("fixture-search");
        ctx.memory_mut(|memory| memory.request_focus(search));
        egui::text_edit::TextEditState::default().store(&ctx, search);
        assert!(ctx.text_edit_focused());
        press(&mut app, &ctx, Key::Enter, Modifiers::NONE);
        assert!(
            !app.actions
                .iter()
                .any(|action| matches!(action, Action::SendRecording))
        );
    }

    /// Under the cropper, Enter on a focused button the reader can reach
    /// presses that button, here one above the cropper, as ZapFast's own
    /// window buttons are; with focus on a control under the cropper, such
    /// as the message field it was opened over, Enter keeps the crop.
    #[test]
    fn the_croppers_enter_presses_a_reachable_button_and_keeps_the_crop_otherwise() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        let ctx = egui::Context::default();
        let cropper =
            egui::LayerId::new(egui::Order::Foreground, crate::ui::image_editor::area_id());
        let above = egui::Id::unique("fixture-window-button");
        let under = egui::Id::unique("fixture-field-under");
        let place = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(40.0, 40.0));
        let enter = |app: &mut App, focus: egui::Id| {
            app.actions.clear();
            for events in [
                Vec::new(),
                vec![egui::Event::Key {
                    key: Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
            ] {
                let pressed = !events.is_empty();
                ctx.memory_mut(|memory| memory.request_focus(focus));
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        if pressed {
                            editor_keys(app, ui.ctx());
                        }
                        let ctx = ui.ctx().clone();
                        ctx.memory_mut(|memory| memory.set_modal_layer(cropper));
                        egui::Area::new(egui::Id::unique("fixture-under"))
                            .order(egui::Order::Middle)
                            .show(&ctx, |ui| {
                                ui.interact(place, under, egui::Sense::click());
                            });
                        egui::Area::new(egui::Id::unique("fixture-above"))
                            .order(egui::Order::Tooltip)
                            .show(&ctx, |ui| {
                                ui.interact(place, above, egui::Sense::click());
                            });
                    },
                );
                output.textures_delta.clear();
            }
            std::mem::take(&mut app.actions)
        };
        assert!(
            enter(&mut app, above).is_empty(),
            "the button above the cropper takes Enter"
        );
        assert_eq!(enter(&mut app, under), [Action::ApplyPictureEdit]);
    }

    /// Ctrl+Z takes the latest mark back, and Ctrl+Shift+Z and Ctrl+Y put
    /// it back: the Shift spelling must not undo again.
    #[test]
    fn the_editors_undo_and_redo_keys_step_through_its_marks() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        let mut edit = crate::model::PictureEdit::new(
            0,
            crate::model::PictureSource::File("photo.png".into()),
            100,
            100,
        );
        for at in [10.0, 30.0] {
            edit.begin_mark(crate::model::Brush::default(), [at, at]);
            edit.finish_mark();
        }
        app.picture_edit = Some(edit);
        let ctx = egui::Context::default();
        let press = |app: &mut App, key: Key, modifiers: Modifiers| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events: vec![egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers,
                    }],
                    ..Default::default()
                },
                |ui| handle(app, ui.ctx()),
            );
            output.textures_delta.clear();
            app.picture_edit.as_ref().map_or(0, |edit| edit.marks.len())
        };
        assert_eq!(press(&mut app, Key::Z, Modifiers::COMMAND), 1);
        assert_eq!(press(&mut app, Key::Z, Modifiers::COMMAND), 0);
        let redo = Modifiers::COMMAND | Modifiers::SHIFT;
        assert_eq!(press(&mut app, Key::Z, redo), 1);
        assert_eq!(press(&mut app, Key::Y, Modifiers::COMMAND), 2);
        assert_eq!(
            press(&mut app, Key::Z, Modifiers::NONE),
            2,
            "Z alone does nothing"
        );
        assert!(app.actions.is_empty());
    }

    fn escape(app: &mut App, ctx: &egui::Context) {
        let mut output = ctx.run_ui(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ui| handle(app, ui.ctx()),
        );
        output.textures_delta.clear();
    }

    #[test]
    fn escape_folds_the_day_filter_then_the_search_pane_then_the_chat() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        app.page = Page::Chats;
        app.open_chat = Some("fixture".into());
        app.chat_search_open = true;
        app.chat_search_calendar = true;
        let ctx = egui::Context::default();
        escape(&mut app, &ctx);
        assert!(!app.chat_search_calendar);
        assert!(app.actions.is_empty(), "the pane stays for now");
        escape(&mut app, &ctx);
        assert!(matches!(app.actions.as_slice(), [Action::CloseChatSearch]));
        app.actions.clear();
        // Settings hide the pane, so Escape leaves them instead.
        app.page = Page::Settings;
        escape(&mut app, &ctx);
        assert!(matches!(
            app.actions.as_slice(),
            [Action::Open(Page::Chats)]
        ));
    }

    #[test]
    fn escape_closes_the_chat_then_leaves_the_archive() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        app.page = Page::Chats;
        app.show_archived = true;
        app.open_chat = Some("fixture".into());
        let ctx = egui::Context::default();
        escape(&mut app, &ctx);
        assert!(
            matches!(app.actions.as_slice(), [Action::CloseChat]),
            "the open chat closes first"
        );
        app.actions.clear();
        app.open_chat = None;
        escape(&mut app, &ctx);
        assert!(matches!(
            app.actions.as_slice(),
            [Action::ShowArchived(false)]
        ));
        app.actions.clear();
        app.show_archived = false;
        escape(&mut app, &ctx);
        assert!(app.actions.is_empty(), "the chats have nothing to leave");
    }

    #[test]
    fn escape_returns_from_the_media_view_then_closes_the_info_panel() {
        use crate::model::{InfoPanel, InfoView, MediaTab};
        let root = tempfile::tempdir().unwrap();
        let mut app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        app.page = Page::Chats;
        app.open_chat = Some("fixture".into());
        app.info = Some(InfoPanel {
            chat: "fixture".into(),
            view: InfoView::Media(MediaTab::Links),
        });
        let ctx = egui::Context::default();
        escape(&mut app, &ctx);
        assert!(matches!(
            app.actions.as_slice(),
            [Action::ShowInfo(InfoView::Overview)]
        ));
        app.actions.clear();
        app.info.as_mut().unwrap().view = InfoView::Overview;
        // A group rename in the panel is cancelled before the panel closes.
        app.group_name_edit = Some("Rust".into());
        escape(&mut app, &ctx);
        assert!(matches!(app.actions.as_slice(), [Action::CloseGroupName]));
        app.actions.clear();
        app.group_name_edit = None;
        escape(&mut app, &ctx);
        assert!(matches!(app.actions.as_slice(), [Action::CloseInfo]));
    }

    /// What the composer is in the middle of goes first: a reply, an edit,
    /// staged files and suggestions are cancelled before the panel closes,
    /// and a focused composer with nothing to cancel still closes the panel
    /// rather than the chat.
    #[test]
    fn escape_cancels_composer_state_before_closing_the_info_panel() {
        use crate::model::{InfoPanel, InfoView};
        let root = tempfile::tempdir().unwrap();
        let mut app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        app.page = Page::Chats;
        app.open_chat = Some("fixture".into());
        app.info = Some(InfoPanel {
            chat: "fixture".into(),
            view: InfoView::Overview,
        });
        let ctx = egui::Context::default();
        app.reply_to = Some("reply".into());
        escape(&mut app, &ctx);
        assert!(matches!(app.actions.as_slice(), [Action::CancelReply]));
        assert!(app.info.is_some(), "the panel stays");
        app.actions.clear();
        app.emoji_start = Some(0);
        app.emoji_list_shown = false;
        escape(&mut app, &ctx);
        assert!(
            matches!(app.actions.as_slice(), [Action::CancelReply]),
            "a query showing no suggestions (`:D`) leaves Escape to the reply"
        );
        app.actions.clear();
        app.reply_to = None;
        app.emoji_list_shown = true;
        escape(&mut app, &ctx);
        assert!(matches!(
            app.actions.as_slice(),
            [Action::CloseEmojiSuggestions]
        ));
        app.actions.clear();
        app.emoji_start = None;
        app.emoji_list_shown = false;
        app.stage(crate::app::Pending::File("unsent.png".into()));
        escape(&mut app, &ctx);
        assert!(matches!(app.actions.as_slice(), [Action::ClearPending]));
        app.actions.clear();
        app.pending.clear();
        ctx.memory_mut(|memory| memory.request_focus(egui::Id::unique("composer-text")));
        escape(&mut app, &ctx);
        assert!(
            matches!(app.actions.as_slice(), [Action::CloseInfo]),
            "the panel, not the chat: {:?}",
            app.actions
        );
    }

    #[test]
    fn escape_cancels_a_contact_rename_and_keeps_the_info_panel() {
        use crate::model::{InfoPanel, InfoView};
        let root = tempfile::tempdir().unwrap();
        let mut app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        app.page = Page::Chats;
        app.open_chat = Some("fixture".into());
        app.info = Some(InfoPanel {
            chat: "fixture".into(),
            view: InfoView::Overview,
        });
        app.contact_edit = Some(("Ada".into(), String::new()));
        let ctx = egui::Context::default();
        escape(&mut app, &ctx);
        assert!(matches!(app.actions.as_slice(), [Action::CloseContactEdit]));
    }

    #[test]
    fn focus_input_shortcut_only_targets_an_available_composer() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        let ctx = egui::Context::default();
        for (page, chat, dialog, expected) in [
            (Page::Chats, Some("fixture"), None, true),
            (Page::Chats, None, None, false),
            (Page::Settings, Some("fixture"), None, false),
            (Page::Chats, Some("fixture"), Some(Dialog::Shortcuts), false),
        ] {
            app.page = page;
            app.open_chat = chat.map(str::to_owned);
            app.dialog = dialog;
            app.actions.clear();
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events: vec![egui::Event::Key {
                        key: Key::L,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: Modifiers::COMMAND,
                    }],
                    ..Default::default()
                },
                |ui| handle(&mut app, ui.ctx()),
            );
            output.textures_delta.clear();
            assert_eq!(
                matches!(app.actions.as_slice(), [Action::FocusComposer]),
                expected
            );
        }
    }

    #[test]
    fn escape_returns_from_search_and_reply_before_closing_the_chat() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        app.page = Page::Chats;
        app.open_chat = Some("fixture".into());
        let ctx = egui::Context::default();
        app.reply_to = Some("reply".into());
        escape(&mut app, &ctx);
        assert!(matches!(app.actions.as_slice(), [Action::CancelReply]));
        app.actions.clear();
        app.reply_to = None;
        app.search = "Ada".into();
        escape(&mut app, &ctx);
        assert!(
            matches!(app.actions.as_slice(), [Action::Search(text), Action::FocusComposer] if text.is_empty())
        );
        app.actions.clear();
        app.search.clear();
        escape(&mut app, &ctx);
        assert!(matches!(app.actions.as_slice(), [Action::CloseChat]));
    }

    #[test]
    fn escape_closes_the_update_before_touching_an_unfinished_message() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        app.show_update = true;
        app.page = Page::Settings;
        app.reply_to = Some("reply-fixture".into());
        app.stage(crate::app::Pending::File("unsent.png".into()));
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ui| handle(&mut app, ui.ctx()),
        );
        output.textures_delta.clear();
        assert!(matches!(app.actions.as_slice(), [Action::CloseUpdate]));
    }

    fn app_with_chats(count: usize) -> (tempfile::TempDir, App, Vec<String>) {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        let ids: Vec<String> = (0..count)
            .map(|index| format!("49170000{index:04}@s.whatsapp.net"))
            .collect();
        for (index, id) in ids.iter().enumerate() {
            let mut chat = Chat::new(id.clone(), format!("Chat {index:02}"));
            chat.last_activity = 100 - index as i64;
            app.chats.push(chat);
        }
        app.page = Page::Chats;
        (root, app, ids)
    }

    /// Runs `handle` on one key press and reports whether the press was left
    /// for the views, as every press that is not a shortcut must be.
    fn press(app: &mut App, ctx: &egui::Context, key: Key, modifiers: Modifiers) -> bool {
        let mut survived = false;
        let mut output = ctx.run_ui(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                }],
                ..Default::default()
            },
            |ui| {
                handle(app, ui.ctx());
                survived = ui.ctx().input(|input| {
                    input.events.iter().any(|event| {
                        matches!(
                            event,
                            egui::Event::Key {
                                key: found,
                                pressed: true,
                                ..
                            } if *found == key
                        )
                    })
                });
            },
        );
        output.textures_delta.clear();
        survived
    }

    /// Ctrl+Q (Command+Q on macOS) quits, with or without Shift, while Alt
    /// (Ctrl+Alt+Q, AltGr+Q) leaves the press for the focused text field.
    #[test]
    fn alt_q_never_quits_but_the_quit_shortcut_still_does() {
        let (_root, mut app, _) = app_with_chats(1);
        let ctx = egui::Context::default();
        for command in [
            Modifiers::COMMAND,
            Modifiers::CTRL | Modifiers::COMMAND,
            Modifiers::MAC_CMD | Modifiers::COMMAND,
        ] {
            for shift in [Modifiers::NONE, Modifiers::SHIFT] {
                app.actions.clear();
                assert!(press(
                    &mut app,
                    &ctx,
                    Key::Q,
                    command | shift | Modifiers::ALT
                ));
                assert!(
                    !app.actions
                        .iter()
                        .any(|action| matches!(action, Action::Quit))
                );
                app.actions.clear();
                assert!(!press(&mut app, &ctx, Key::Q, command | shift));
                assert!(
                    app.actions
                        .iter()
                        .any(|action| matches!(action, Action::Quit))
                );
            }
        }
    }

    /// egui's own quit binding is off, so the quit shortcut must also reach
    /// past the screens that take every other key, such as the media viewer.
    #[test]
    fn the_quit_shortcut_quits_over_the_media_viewer() {
        let (_root, mut app, _) = app_with_chats(1);
        let ctx = egui::Context::default();
        app.image_preview = Some(crate::image_preview::PreviewState::new(
            None,
            "1@s.whatsapp.net".into(),
            "m1".into(),
        ));
        assert!(!press(&mut app, &ctx, Key::Q, Modifiers::COMMAND));
        assert!(
            app.actions
                .iter()
                .any(|action| matches!(action, Action::Quit))
        );
        app.actions.clear();
        // The viewer swallows typing itself, so only the quit is checked.
        press(&mut app, &ctx, Key::Q, Modifiers::COMMAND | Modifiers::ALT);
        assert!(
            !app.actions
                .iter()
                .any(|action| matches!(action, Action::Quit))
        );
    }

    /// Q without the command key, with or without Shift or Alt (Option+Q on
    /// macOS), is typing and neither quits nor is taken.
    #[test]
    fn q_without_the_command_key_is_left_for_typing() {
        let (_root, mut app, _) = app_with_chats(1);
        let ctx = egui::Context::default();
        for modifiers in [
            Modifiers::NONE,
            Modifiers::SHIFT,
            Modifiers::ALT,
            Modifiers::ALT | Modifiers::SHIFT,
        ] {
            app.actions.clear();
            assert!(press(&mut app, &ctx, Key::Q, modifiers));
            assert!(
                !app.actions
                    .iter()
                    .any(|action| matches!(action, Action::Quit))
            );
        }
    }

    /// The modifiers a real Ctrl+Shift press carries on Linux and Windows,
    /// and a real Cmd+Shift press on macOS.
    fn ctrl_shift() -> [Modifiers; 3] {
        [
            Modifiers::COMMAND | Modifiers::SHIFT,
            Modifiers {
                ctrl: true,
                command: true,
                shift: true,
                ..Modifiers::NONE
            },
            Modifiers {
                mac_cmd: true,
                command: true,
                shift: true,
                ..Modifiers::NONE
            },
        ]
    }

    /// Ctrl+. and Ctrl+; open the emoji picker from the focused message
    /// field, as they open GTK's emoji chooser (#822). Elsewhere, with
    /// another modifier, while editing, or with the emoji tab already open,
    /// the keys are left for the views.
    #[test]
    fn ctrl_period_and_semicolon_open_the_emoji_picker_from_the_composer() {
        let (_root, mut app, ids) = app_with_chats(1);
        app.open_chat = Some(ids[0].clone());
        let ctx = egui::Context::default();
        // What a real Control press carries: Ctrl alone on macOS, where
        // Command is its own key, and Ctrl and Command elsewhere.
        let control = if cfg!(target_os = "macos") {
            Modifiers::CTRL
        } else {
            Modifiers {
                ctrl: true,
                command: true,
                ..Modifiers::NONE
            }
        };
        let composer = egui::Id::unique("composer-text");
        let press_in_composer = |app: &mut App, key: Key, modifiers: Modifiers| {
            app.actions.clear();
            ctx.memory_mut(|memory| memory.request_focus(composer));
            let survived = press(app, &ctx, key, modifiers);
            (survived, std::mem::take(&mut app.actions))
        };
        for key in [Key::Period, Key::Semicolon] {
            assert_eq!(
                press_in_composer(&mut app, key, control),
                (false, vec![Action::TogglePicker(PickerTab::Emoji)]),
                "{key:?}"
            );
            let shifted = Modifiers {
                shift: true,
                ..control
            };
            assert_eq!(
                press_in_composer(&mut app, key, shifted),
                (true, vec![]),
                "Shift with {key:?}"
            );
        }
        // Another tab switches to the emoji; the emoji tab stays open.
        app.picker = Some(PickerTab::Gifs);
        assert_eq!(
            press_in_composer(&mut app, Key::Period, control),
            (false, vec![Action::TogglePicker(PickerTab::Emoji)])
        );
        app.picker = Some(PickerTab::Emoji);
        assert_eq!(
            press_in_composer(&mut app, Key::Period, control),
            (true, vec![])
        );
        app.picker = None;
        // Editing hides the smiley, and the keys open nothing either.
        app.editing = Some("sent".into());
        assert_eq!(
            press_in_composer(&mut app, Key::Period, control),
            (true, vec![])
        );
        app.editing = None;
        // The call screen covers the chats, and the message field under it.
        app.call = Some(crate::calls::CallUpdate {
            generation: 1,
            chat: ids[0].clone(),
            direction: crate::model::CallDirection::Outgoing,
            video: false,
            phase: crate::calls::CallPhase::Active,
            started: Some(std::time::Instant::now()),
            muted: false,
            speaker_muted: false,
            camera_on: false,
            remote_video: false,
            video_requested: false,
            outcome: None,
            peer_audio: None,
            lost_devices: Vec::new(),
            microphone: None,
            speaker: None,
            camera: None,
            group: None,
        });
        assert_eq!(
            press_in_composer(&mut app, Key::Period, control),
            (true, vec![])
        );
        app.call_surface_hidden = true;
        assert_eq!(
            press_in_composer(&mut app, Key::Period, control),
            (false, vec![Action::TogglePicker(PickerTab::Emoji)])
        );
        app.call = None;
        app.call_surface_hidden = false;
        // A selection or a block replaces the message field, and the keys
        // open nothing in the frame it may still hold focus.
        app.selection = Some((ids[0].clone(), Vec::new()));
        assert_eq!(
            press_in_composer(&mut app, Key::Period, control),
            (true, vec![])
        );
        app.selection = None;
        app.blocklist.ids = Some(std::iter::once(ids[0].clone()).collect());
        assert_eq!(
            press_in_composer(&mut app, Key::Period, control),
            (true, vec![])
        );
        app.blocklist.ids = None;
        app.chats[0].read_only = true;
        assert_eq!(
            press_in_composer(&mut app, Key::Period, control),
            (true, vec![])
        );
        app.chats[0].read_only = false;
        // Without the message field focused, the keys are not the picker's.
        ctx.memory_mut(|memory| memory.surrender_focus(composer));
        app.actions.clear();
        assert!(press(&mut app, &ctx, Key::Period, control));
        assert_eq!(app.actions, []);
    }

    #[test]
    fn bracket_shortcuts_step_to_the_previous_and_next_chat() {
        let (_root, mut app, ids) = app_with_chats(3);
        app.open_chat = Some(ids[1].clone());
        let ctx = egui::Context::default();
        // With Shift held, US-style layouts report the brackets as braces.
        for modifiers in ctrl_shift() {
            for (key, expected) in [
                (Key::CloseBracket, &ids[2]),
                (Key::CloseCurlyBracket, &ids[2]),
                (Key::OpenBracket, &ids[0]),
                (Key::OpenCurlyBracket, &ids[0]),
            ] {
                app.actions.clear();
                app.scroll_chat_into_view = None;
                let survived = press(&mut app, &ctx, key, modifiers);
                assert!(!survived, "{key:?} with {modifiers:?} reached the views");
                assert!(
                    app.actions.contains(&Action::OpenChat(expected.clone())),
                    "{key:?} with {modifiers:?} opens {expected}: {:?}",
                    app.actions
                );
                assert_eq!(app.scroll_chat_into_view.as_ref(), Some(expected));
            }
        }
    }

    #[test]
    fn only_control_alone_counts_as_the_macos_messages_key() {
        assert!(control_alone(Modifiers::CTRL));
        // Command+Control+2 stays Command+2's chat.
        assert!(!control_alone(Modifiers {
            ctrl: true,
            command: true,
            ..Modifiers::NONE
        }));
        assert!(!control_alone(Modifiers {
            ctrl: true,
            mac_cmd: true,
            command: true,
            ..Modifiers::NONE
        }));
        assert!(!control_alone(Modifiers::CTRL | Modifiers::SHIFT));
        assert!(!control_alone(Modifiers::NONE));
    }

    #[test]
    fn numbered_shortcuts_open_each_position_with_platform_command_modifiers() {
        let (_root, mut app, ids) = app_with_chats(9);
        let ctx = egui::Context::default();
        for modifiers in ctrl_shift().map(|modifiers| Modifiers {
            shift: false,
            ..modifiers
        }) {
            for (key, expected) in [
                Key::Num1,
                Key::Num2,
                Key::Num3,
                Key::Num4,
                Key::Num5,
                Key::Num6,
                Key::Num7,
                Key::Num8,
                Key::Num9,
            ]
            .into_iter()
            .zip(&ids)
            {
                app.actions.clear();
                app.scroll_chat_into_view = None;
                assert!(!press(&mut app, &ctx, key, modifiers));
                assert!(app.actions.contains(&Action::OpenChat(expected.clone())));
                assert_eq!(app.scroll_chat_into_view.as_ref(), Some(expected));
            }
        }
    }

    #[test]
    fn numbered_shortcuts_follow_pins_filters_search_and_archived_order() {
        let (_root, mut app, ids) = app_with_chats(4);
        let ctx = egui::Context::default();
        app.chats[3].pinned = true;
        app.chats[2].archived = true;
        app.chats[1].locked = true;
        assert!(!press(&mut app, &ctx, Key::Num1, Modifiers::COMMAND));
        assert!(app.actions.contains(&Action::OpenChat(ids[3].clone())));
        app.actions.clear();
        assert!(!press(&mut app, &ctx, Key::Num2, Modifiers::COMMAND));
        assert!(app.actions.contains(&Action::OpenChat(ids[0].clone())));

        app.chat_filter = crate::model::ChatFilter::Unread;
        app.chats[0].unread = 1;
        app.actions.clear();
        press(&mut app, &ctx, Key::Num1, Modifiers::COMMAND);
        assert!(app.actions.contains(&Action::OpenChat(ids[0].clone())));
        assert!(app.actions.contains(&Action::KeepUnread(ids[0].clone())));

        app.search = "Chat 02".into();
        app.search_selected = Some(ids[0].clone());
        app.actions.clear();
        press(&mut app, &ctx, Key::Num9, Modifiers::COMMAND);
        assert!(app.actions.is_empty());
        assert_eq!(app.search_selected.as_ref(), Some(&ids[0]));
        press(&mut app, &ctx, Key::Num1, Modifiers::COMMAND);
        assert_eq!(app.actions, [Action::OpenChat(ids[2].clone())]);
        assert!(app.search_selected.is_none());

        app.search.clear();
        app.show_archived = true;
        app.actions.clear();
        press(&mut app, &ctx, Key::Num1, Modifiers::COMMAND);
        assert_eq!(app.actions, [Action::OpenChat(ids[2].clone())]);
    }

    #[test]
    fn numbered_shortcuts_do_not_wrap_missing_positions_or_change_zero_zoom() {
        let (_root, mut app, ids) = app_with_chats(2);
        let ctx = egui::Context::default();
        app.open_chat = Some(ids[0].clone());
        for key in [Key::Num3, Key::Num9] {
            assert!(!press(&mut app, &ctx, key, Modifiers::COMMAND));
            assert!(app.actions.is_empty());
            assert!(app.scroll_chat_into_view.is_none());
        }
        app.chats.clear();
        press(&mut app, &ctx, Key::Num1, Modifiers::COMMAND);
        assert!(app.actions.is_empty());
        press(&mut app, &ctx, Key::Num0, Modifiers::COMMAND);
        assert_eq!(app.actions, [Action::ResetZoom]);
    }

    #[test]
    fn numbered_shortcuts_leave_plain_and_modified_numbers_alone() {
        let (_root, mut app, _ids) = app_with_chats(2);
        let ctx = egui::Context::default();
        for modifiers in [
            Modifiers::NONE,
            Modifiers::SHIFT,
            Modifiers::ALT,
            Modifiers::COMMAND | Modifiers::ALT,
        ] {
            assert!(press(&mut app, &ctx, Key::Num1, modifiers));
            assert!(app.actions.is_empty());
        }
    }

    /// Ctrl+Shift+1 and Ctrl+Shift+2 (Cmd on macOS) lead to the rail's
    /// Chats and Calls by where the digit sits, whatever symbol the layout
    /// puts on it with Shift held; Ctrl+1 and Ctrl+2 still open chats.
    #[test]
    fn shifted_digits_lead_to_the_chats_and_the_calls() {
        let (_root, mut app, ids) = app_with_chats(2);
        app.link = crate::backend::LinkStatus::Connected;
        let ctx = egui::Context::default();
        let shifted = |app: &mut App, key: Key, physical: Key| {
            app.actions.clear();
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events: vec![egui::Event::Key {
                        key,
                        physical_key: Some(physical),
                        pressed: true,
                        repeat: false,
                        modifiers: Modifiers::COMMAND | Modifiers::SHIFT,
                    }],
                    ..Default::default()
                },
                |ui| handle(app, ui.ctx()),
            );
            output.textures_delta.clear();
            std::mem::take(&mut app.actions)
        };
        // US layouts report Shift+2 as "@", which egui has no key for, and
        // Shift+1 as "!".
        assert_eq!(
            shifted(&mut app, Key::Num2, Key::Num2),
            [Action::Open(Page::Calls)]
        );
        app.page = Page::Calls;
        assert!(
            shifted(&mut app, Key::Num2, Key::Num2).is_empty(),
            "Calls is not a toggle"
        );
        assert_eq!(
            shifted(&mut app, Key::Num4, Key::Num4),
            [Action::Open(Page::Communities)]
        );
        app.page = Page::Communities;
        assert!(
            shifted(&mut app, Key::Num4, Key::Num4).is_empty(),
            "Communities is not a toggle"
        );
        assert_eq!(
            shifted(&mut app, Key::Exclamationmark, Key::Num1),
            [Action::Open(Page::Chats)]
        );
        app.page = Page::Chats;
        app.show_starred = true;
        assert_eq!(
            shifted(&mut app, Key::Exclamationmark, Key::Num1),
            [Action::ToggleStarred]
        );
        app.show_starred = false;
        app.show_all_unread = true;
        assert_eq!(
            shifted(&mut app, Key::Exclamationmark, Key::Num1),
            [Action::ShowAllUnread(false)]
        );
        // Escape leaves every account's unread chats too, but over Settings
        // it closes Settings first.
        assert!(!press(&mut app, &ctx, Key::Escape, Modifiers::NONE));
        assert!(app.actions.contains(&Action::ShowAllUnread(false)));
        app.actions.clear();
        app.page = Page::Settings;
        press(&mut app, &ctx, Key::Escape, Modifiers::NONE);
        assert!(!app.actions.contains(&Action::ShowAllUnread(false)));
        app.actions.clear();
        app.page = Page::Chats;
        app.show_all_unread = false;
        assert!(!press(&mut app, &ctx, Key::Num2, Modifiers::COMMAND));
        assert!(app.actions.contains(&Action::OpenChat(ids[1].clone())));
    }

    /// Ctrl+1..9 and Alt+Up/Down walk every account's unread chats by their
    /// rows, each opened in its own account.
    #[test]
    fn chat_shortcuts_walk_every_accounts_unread_rows() {
        let row = |account: &str, chat: &str, open: bool| crate::app::UnreadRow {
            account: crate::model::AccountId::parse(account).unwrap(),
            account_me: String::new(),
            account_name: String::new(),
            account_picture: None,
            chat: chat.into(),
            title: String::new(),
            picture: None,
            preview: String::new(),
            last_activity: 0,
            unread: 1,
            marked_unread: false,
            muted: false,
            mention: false,
            open,
        };
        let opens = |action: Option<Action>, account: &str, chat: &str| {
            matches!(action, Some(Action::OpenUnreadIn { account: a, chat: c })
                if a.as_str() == account && c == chat)
        };
        let rows = [
            row("2", "a", false),
            row("1", "b", true),
            row("2", "c", false),
        ];
        assert!(opens(all_unread_step(&rows, 0, Some(0)), "2", "a"));
        assert!(opens(all_unread_step(&rows, 1, None), "2", "c"));
        assert!(opens(all_unread_step(&rows, -1, None), "2", "a"));
        assert!(all_unread_step(&rows, 0, Some(5)).is_none());
        assert!(all_unread_step(&[], 1, None).is_none());
    }

    #[test]
    fn numbered_shortcuts_leave_settings_and_overlays_alone() {
        let (_root, mut app, _ids) = app_with_chats(2);
        let ctx = egui::Context::default();
        app.page = Page::Settings;
        assert!(press(&mut app, &ctx, Key::Num1, Modifiers::COMMAND));
        app.page = Page::Chats;
        app.dialog = Some(Dialog::Shortcuts);
        assert!(press(&mut app, &ctx, Key::Num1, Modifiers::COMMAND));
        app.dialog = None;
        app.show_update = true;
        assert!(press(&mut app, &ctx, Key::Num1, Modifiers::COMMAND));
        app.show_update = false;
        app.reaction_target = Some(("chat-fixture".into(), "message-fixture".into()));
        assert!(press(&mut app, &ctx, Key::Num1, Modifiers::COMMAND));
        assert!(app.actions.is_empty());
    }

    /// One number on screen and a second linked beside it.
    fn app_with_two_numbers() -> (tempfile::TempDir, App) {
        let root = tempfile::tempdir().unwrap();
        let dirs = crate::paths::AppDirs::under(root.path());
        let mut app = App::headless(dirs.clone(), crate::settings::Settings::default()).0;
        let second = crate::account::Account::detached(
            &dirs,
            crate::model::AccountId::parse("2").unwrap(),
            crate::settings::AccountSettings::default(),
        )
        .unwrap()
        .0;
        app.accounts.push(second);
        app.active = 0;
        app.page = Page::Chats;
        (root, app)
    }

    #[test]
    fn ctrl_shift_a_steps_through_linked_numbers_and_wraps() {
        let (_root, mut app) = app_with_two_numbers();
        let ids: Vec<_> = app
            .accounts
            .iter()
            .map(|account| account.id.clone())
            .collect();
        let ctx = egui::Context::default();
        for modifiers in ctrl_shift() {
            for (active, expected) in [(0, &ids[1]), (1, &ids[0])] {
                app.active = active;
                app.actions.clear();
                assert!(!press(&mut app, &ctx, Key::A, modifiers));
                assert_eq!(app.actions, [Action::SwitchAccount(expected.clone())]);
            }
        }
    }

    #[test]
    fn ctrl_shift_a_needs_a_second_number_that_is_not_being_added() {
        let (_root, mut single, _ids) = app_with_chats(1);
        let ctx = egui::Context::default();
        let ctrl_shift_a = Modifiers::COMMAND | Modifiers::SHIFT;
        assert!(press(&mut single, &ctx, Key::A, ctrl_shift_a));
        assert!(
            single.actions.is_empty(),
            "one number has nothing to switch to"
        );
        let (_root, mut app) = app_with_two_numbers();
        app.adding_account = true;
        assert!(press(&mut app, &ctx, Key::A, ctrl_shift_a));
        assert!(
            app.actions.is_empty(),
            "a number being added keeps its Cancel"
        );
    }

    #[test]
    fn ctrl_shift_a_leaves_dialogs_and_other_combinations_alone() {
        let (_root, mut app) = app_with_two_numbers();
        let ctx = egui::Context::default();
        app.dialog = Some(Dialog::Shortcuts);
        assert!(press(
            &mut app,
            &ctx,
            Key::A,
            Modifiers::COMMAND | Modifiers::SHIFT
        ));
        app.dialog = None;
        for modifiers in [Modifiers::NONE, Modifiers::SHIFT, Modifiers::COMMAND] {
            assert!(press(&mut app, &ctx, Key::A, modifiers));
        }
        assert!(
            !app.actions
                .iter()
                .any(|action| matches!(action, Action::SwitchAccount(_))),
            "{:?}",
            app.actions
        );
    }

    #[test]
    fn ctrl_e_archives_and_unarchives_the_open_chat() {
        let (_root, mut app, ids) = app_with_chats(2);
        app.open_chat = Some(ids[1].clone());
        let ctx = egui::Context::default();
        for modifiers in ctrl_shift().map(|modifiers| Modifiers {
            shift: false,
            ..modifiers
        }) {
            app.chats[1].archived = false;
            app.actions.clear();
            assert!(!press(&mut app, &ctx, Key::E, modifiers));
            assert_eq!(app.actions, [Action::SetArchived(ids[1].clone(), true)]);
            app.chats[1].archived = true;
            app.actions.clear();
            assert!(!press(&mut app, &ctx, Key::E, modifiers));
            assert_eq!(app.actions, [Action::SetArchived(ids[1].clone(), false)]);
        }
    }

    #[test]
    fn ctrl_e_needs_an_open_chat_and_no_overlay() {
        let (_root, mut app, ids) = app_with_chats(1);
        let ctx = egui::Context::default();
        assert!(press(&mut app, &ctx, Key::E, Modifiers::COMMAND));
        assert!(app.actions.is_empty(), "no chat is open");
        app.open_chat = Some(ids[0].clone());
        app.dialog = Some(Dialog::Shortcuts);
        assert!(press(&mut app, &ctx, Key::E, Modifiers::COMMAND));
        app.dialog = None;
        app.page = Page::Settings;
        assert!(press(&mut app, &ctx, Key::E, Modifiers::COMMAND));
        app.page = Page::Chats;
        assert!(press(&mut app, &ctx, Key::E, Modifiers::NONE));
        assert!(app.actions.is_empty());
    }

    #[test]
    fn a_bracket_without_ctrl_and_shift_together_stays_typed() {
        let (_root, mut app, ids) = app_with_chats(3);
        app.open_chat = Some(ids[1].clone());
        let ctx = egui::Context::default();
        let typed = [
            Modifiers::NONE,
            Modifiers::SHIFT,
            Modifiers::COMMAND,
            Modifiers {
                ctrl: true,
                command: true,
                ..Modifiers::NONE
            },
            Modifiers {
                mac_cmd: true,
                command: true,
                ..Modifiers::NONE
            },
            Modifiers::ALT,
            Modifiers::ALT | Modifiers::SHIFT,
        ];
        for modifiers in typed {
            for key in [
                Key::OpenBracket,
                Key::OpenCurlyBracket,
                Key::CloseBracket,
                Key::CloseCurlyBracket,
            ] {
                app.actions.clear();
                let survived = press(&mut app, &ctx, key, modifiers);
                assert!(survived, "{key:?} with {modifiers:?} was consumed");
                assert!(
                    !app.actions
                        .iter()
                        .any(|action| matches!(action, Action::OpenChat(_))),
                    "{key:?} with {modifiers:?} switched chats"
                );
            }
        }
    }

    #[test]
    fn page_keys_scroll_the_open_chat_and_are_consumed() {
        let (_root, mut app, ids) = app_with_chats(1);
        app.open_chat = Some(ids[0].clone());
        let ctx = egui::Context::default();
        for (key, expected) in [
            (Key::PageUp, Action::ScrollPage(Scroll::PageUp)),
            (Key::PageDown, Action::ScrollPage(Scroll::PageDown)),
            (Key::Home, Action::ScrollPage(Scroll::Top)),
            (Key::End, Action::ScrollPage(Scroll::Bottom)),
        ] {
            app.actions.clear();
            let survived = press(&mut app, &ctx, key, Modifiers::NONE);
            assert!(!survived, "{key:?} reached the views");
            assert_eq!(
                app.actions,
                [expected],
                "{key:?} did not push the expected action"
            );
        }
    }

    /// The focused message list takes the arrows, Home, End and the page
    /// keys for its cursor; unfocused, the page keys still scroll.
    #[test]
    fn a_focused_message_list_takes_the_navigation_keys() {
        use crate::ui::list_nav::Step;
        let (_root, mut app, ids) = app_with_chats(1);
        app.open_chat = Some(ids[0].clone());
        let ctx = egui::Context::default();
        let list = crate::ui::conversation::messages_list_id(&ids[0]);
        for (key, expected) in [
            (Key::ArrowUp, Step::Previous),
            (Key::ArrowDown, Step::Next),
            (Key::Home, Step::First),
            (Key::End, Step::Last),
            (Key::PageUp, Step::PageUp(8)),
            (Key::PageDown, Step::PageDown(8)),
        ] {
            app.actions.clear();
            ctx.memory_mut(|memory| memory.request_focus(list));
            let survived = press(&mut app, &ctx, key, Modifiers::NONE);
            assert!(!survived, "{key:?} reached the views");
            assert_eq!(app.actions, [Action::MessageCursor(expected)], "{key:?}");
        }
        // Shift+Home and the like are not list keys.
        app.actions.clear();
        ctx.memory_mut(|memory| memory.request_focus(list));
        assert!(press(&mut app, &ctx, Key::Home, Modifiers::SHIFT));
        assert!(app.actions.is_empty(), "{:?}", app.actions);
        // Unfocused, PgUp scrolls as before and the arrows are left alone.
        ctx.memory_mut(|memory| memory.surrender_focus(list));
        app.actions.clear();
        assert!(!press(&mut app, &ctx, Key::PageUp, Modifiers::NONE));
        assert_eq!(app.actions, [Action::ScrollPage(Scroll::PageUp)]);
        app.actions.clear();
        assert!(press(&mut app, &ctx, Key::ArrowDown, Modifiers::NONE));
        assert!(app.actions.is_empty());
    }

    #[test]
    fn the_messages_shortcut_focuses_the_list() {
        let (_root, mut app, ids) = app_with_chats(1);
        app.open_chat = Some(ids[0].clone());
        let ctx = egui::Context::default();
        let modifiers = if cfg!(target_os = "macos") {
            Modifiers::CTRL
        } else {
            Modifiers::ALT
        };
        assert!(!press(&mut app, &ctx, Key::Num2, modifiers));
        assert_eq!(app.actions, [Action::FocusMessages]);
        // The call screen covers the list, so the shortcut leaves it be.
        app.actions.clear();
        app.call = Some(crate::calls::CallUpdate {
            generation: 1,
            chat: ids[0].clone(),
            direction: crate::model::CallDirection::Outgoing,
            video: false,
            phase: crate::calls::CallPhase::Active,
            started: Some(std::time::Instant::now()),
            muted: false,
            camera_on: false,
            speaker_muted: false,
            remote_video: false,
            video_requested: false,
            outcome: None,
            peer_audio: None,
            lost_devices: Vec::new(),
            microphone: None,
            speaker: None,
            camera: None,
            group: None,
        });
        press(&mut app, &ctx, Key::Num2, modifiers);
        assert!(app.actions.is_empty(), "{:?}", app.actions);
        // Stepped away from the call, the chats are back, and so is the key.
        app.call_surface_hidden = true;
        assert!(!press(&mut app, &ctx, Key::Num2, modifiers));
        assert_eq!(app.actions, [Action::FocusMessages]);
    }

    /// The list's shortcut and the rail's Ctrl+Shift+2 (Cmd on macOS) never
    /// take each other's keys, and Shift does not turn one into the other.
    #[test]
    fn the_messages_shortcut_and_the_rail_keys_stay_apart() {
        let (_root, mut app, ids) = app_with_chats(2);
        app.link = crate::backend::LinkStatus::Connected;
        app.open_chat = Some(ids[0].clone());
        let ctx = egui::Context::default();
        let messages = if cfg!(target_os = "macos") {
            Modifiers::CTRL
        } else {
            Modifiers::ALT
        };
        press(&mut app, &ctx, Key::Num2, messages);
        assert_eq!(app.actions, [Action::FocusMessages]);
        app.actions.clear();
        press(
            &mut app,
            &ctx,
            Key::Num2,
            Modifiers::COMMAND | Modifiers::SHIFT,
        );
        assert_eq!(app.actions, [Action::Open(Page::Calls)]);
        app.actions.clear();
        app.page = Page::Chats;
        press(&mut app, &ctx, Key::Num2, messages | Modifiers::SHIFT);
        assert!(
            !app.actions.contains(&Action::Open(Page::Calls)),
            "{:?}",
            app.actions
        );
        assert!(
            !app.actions.contains(&Action::FocusMessages),
            "{:?}",
            app.actions
        );
    }

    #[test]
    fn page_keys_leave_shift_and_ctrl_combinations_alone() {
        let (_root, mut app, ids) = app_with_chats(1);
        app.open_chat = Some(ids[0].clone());
        let ctx = egui::Context::default();
        for (key, modifiers) in [
            (Key::Home, Modifiers::SHIFT),
            (Key::PageUp, Modifiers::SHIFT),
            (Key::Home, Modifiers::COMMAND),
        ] {
            app.actions.clear();
            let survived = press(&mut app, &ctx, key, modifiers);
            assert!(survived, "{key:?} with {modifiers:?} was consumed");
            assert!(app.actions.is_empty(), "{key:?} with {modifiers:?} acted");
        }
        // Ctrl+End (Cmd+End on macOS) still jumps to the newest message.
        app.actions.clear();
        let survived = press(&mut app, &ctx, Key::End, Modifiers::COMMAND);
        assert!(!survived);
        assert_eq!(app.actions, [Action::ScrollToBottom]);
    }

    #[test]
    fn ctrl_end_and_home_end_leave_a_field_with_text_alone() {
        // No field focused, or an empty composer: the keys scroll the chat.
        assert!(jump_keys_reach_chat(false, false, false));
        assert!(jump_keys_reach_chat(true, true, true));
        // A composer with text, or any other field (search, dialogs): the
        // keys move the text cursor (#456).
        assert!(!jump_keys_reach_chat(true, true, false));
        assert!(!jump_keys_reach_chat(true, false, true));
        assert!(!jump_keys_reach_chat(true, false, false));
    }

    #[test]
    fn page_keys_do_nothing_without_an_open_chat_a_dialog_or_off_the_chats_page() {
        let (_root, mut app, ids) = app_with_chats(1);
        let ctx = egui::Context::default();
        let keys = [Key::PageUp, Key::PageDown, Key::Home, Key::End];
        // No chat open.
        for key in keys {
            app.actions.clear();
            assert!(
                press(&mut app, &ctx, key, Modifiers::NONE),
                "{key:?} survived with no chat open"
            );
            assert!(app.actions.is_empty());
        }
        app.open_chat = Some(ids[0].clone());
        // A dialog is open.
        app.dialog = Some(Dialog::Shortcuts);
        for key in keys {
            app.actions.clear();
            assert!(press(&mut app, &ctx, key, Modifiers::NONE));
            assert!(app.actions.is_empty());
        }
        app.dialog = None;
        // Off the Chats page.
        app.page = Page::Settings;
        for key in keys {
            app.actions.clear();
            assert!(press(&mut app, &ctx, key, Modifiers::NONE));
            assert!(app.actions.is_empty());
        }
    }

    #[test]
    fn cmd_p_toggles_quick_switcher_and_keeps_cmd_k_intact() {
        let (_root, mut app, ids) = app_with_chats(3);
        app.link = crate::backend::LinkStatus::Connected;
        app.sidebar_visible = false;
        app.open_chat = Some(ids[0].clone());
        let ctx = egui::Context::default();

        // Cmd+K keeps its sidebar search action untouched.
        press(&mut app, &ctx, Key::K, Modifiers::COMMAND);
        assert_eq!(app.actions, [Action::FocusSearch]);
        app.actions.clear();

        // Cmd+P opens even when the sidebar is hidden.
        press(&mut app, &ctx, Key::P, Modifiers::COMMAND);
        assert_eq!(app.actions, [Action::ToggleQuickSwitcher]);
        for action in std::mem::take(&mut app.actions) {
            app.apply_for_test(action, &ctx);
        }
        assert!(app.quick_switcher.open);
        assert!(!app.sidebar_visible);

        // Cmd+P while already open toggles it closed cleanly.
        press(&mut app, &ctx, Key::P, Modifiers::COMMAND);
        assert_eq!(app.actions, [Action::ToggleQuickSwitcher]);
        for action in std::mem::take(&mut app.actions) {
            app.apply_for_test(action, &ctx);
        }
        assert!(!app.quick_switcher.open);
    }

    #[test]
    fn cmd_p_refuses_to_open_when_locked_unlinked_dialog_or_ime_composing() {
        let (_root, mut app, ids) = app_with_chats(2);
        app.open_chat = Some(ids[0].clone());
        let ctx = egui::Context::default();

        // 1. Not linked -> must NOT open.
        app.link = crate::backend::LinkStatus::LoggedOut;
        press(&mut app, &ctx, Key::P, Modifiers::COMMAND);
        assert!(app.actions.is_empty());

        // 2. App lock active -> must NOT open.
        app.link = crate::backend::LinkStatus::Connected;
        app.app_lock = crate::app_lock::AppLock::new(true);
        press(&mut app, &ctx, Key::P, Modifiers::COMMAND);
        assert!(app.actions.is_empty());
        app.app_lock.release();

        // 3. Another modal dialog open -> must NOT open.
        app.dialog = Some(Dialog::Shortcuts);
        press(&mut app, &ctx, Key::P, Modifiers::COMMAND);
        assert!(app.actions.is_empty());
        app.dialog = None;

        // 4. Active IME composition -> must NOT open.
        let mut output = ctx.run_ui(
            egui::RawInput {
                events: vec![
                    egui::Event::Ime(egui::ImeEvent::Preedit {
                        text: "nihao".into(),
                        active_range_chars: None,
                    }),
                    egui::Event::Key {
                        key: Key::P,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: Modifiers::COMMAND,
                    },
                ],
                ..Default::default()
            },
            |ui| {
                handle(&mut app, ui.ctx());
            },
        );
        output.textures_delta.clear();
        assert!(app.ime_composing);
        assert!(app.actions.is_empty());
    }

    #[test]
    fn cmd_p_from_photo_viewer_closes_viewer_switches_chat_and_focuses_composer() {
        let (_root, mut app, ids) = app_with_chats(3);
        app.link = crate::backend::LinkStatus::Connected;
        app.open_chat = Some(ids[0].clone());
        app.account_mut().mru_chats = vec![ids[0].clone(), ids[2].clone(), ids[1].clone()];
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("sample.png");
        std::fs::write(&photo, b"fake").unwrap();
        app.image_preview = Some(crate::image_preview::PreviewState::new(
            Some(photo),
            ids[0].clone(),
            "m1".into(),
        ));
        let ctx = egui::Context::default();

        // Cmd+P opens over the photo viewer.
        press(&mut app, &ctx, Key::P, Modifiers::COMMAND);
        assert_eq!(app.actions, [Action::ToggleQuickSwitcher]);
        for action in std::mem::take(&mut app.actions) {
            app.apply_for_test(action, &ctx);
        }
        assert!(app.quick_switcher.open);
        assert!(app.image_preview.is_some());
        // Previous chat (ids[2]) is pre-selected at index 0!
        assert_eq!(
            app.quick_switcher
                .selected_candidate()
                .map(|c| c.chat_id.as_str()),
            Some(ids[2].as_str())
        );

        // ArrowDown moves to ids[1], ArrowUp wraps back to ids[2].
        press(&mut app, &ctx, Key::ArrowDown, Modifiers::NONE);
        assert_eq!(app.quick_switcher.selected, 1);
        press(&mut app, &ctx, Key::ArrowUp, Modifiers::NONE);
        assert_eq!(app.quick_switcher.selected, 0);

        // Enter jumps to ids[2], closes Quick-Switcher & photo viewer, focuses composer.
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::pos2(0.0, 0.0),
                    egui::vec2(1200.0, 800.0),
                )),
                events: vec![egui::Event::Key {
                    key: Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ui| {
                handle(&mut app, ui.ctx());
                crate::ui::quick_switcher::show(&mut app, ui.ctx());
            },
        );
        output.textures_delta.clear();
        for action in std::mem::take(&mut app.actions) {
            app.apply_for_test(action, &ctx);
        }
        assert!(!app.quick_switcher.open);
        assert!(app.image_preview.is_none());
        assert_eq!(app.open_chat.as_deref(), Some(ids[2].as_str()));
        assert!(app.focus_composer);
    }

    #[test]
    fn ctrl_tab_cycles_mru_and_skips_locked_chats() {
        let (_root, mut app, ids) = app_with_chats(4);
        app.link = crate::backend::LinkStatus::Connected;
        // Lock chat 3 — must NEVER be visited while locked folder is closed.
        app.chats[3].locked = true;
        let ctx = egui::Context::default();

        app.apply_for_test(Action::OpenChat(ids[0].clone()), &ctx);
        app.apply_for_test(Action::OpenChat(ids[1].clone()), &ctx);
        app.apply_for_test(Action::OpenChat(ids[2].clone()), &ctx);
        assert_eq!(
            app.account().mru_chats,
            vec![ids[2].clone(), ids[1].clone(), ids[0].clone()]
        );

        let ctrl_only = Modifiers {
            ctrl: true,
            ..Modifiers::NONE
        };
        let run_key = |app: &mut App, events: Vec<egui::Event>| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| handle(app, ui.ctx()),
            );
            output.textures_delta.clear();
        };

        // Step 1: 2 -> 1 while holding Ctrl.
        run_key(
            &mut app,
            vec![egui::Event::Key {
                key: Key::Tab,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: ctrl_only,
            }],
        );
        assert_eq!(app.actions, [Action::StepMruChat(1)]);
        for action in std::mem::take(&mut app.actions) {
            app.apply_for_test(action, &ctx);
        }
        assert_eq!(app.open_chat.as_deref(), Some(ids[1].as_str()));

        // Step 2: 1 -> 0 while still holding Ctrl.
        run_key(
            &mut app,
            vec![egui::Event::Key {
                key: Key::Tab,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: ctrl_only,
            }],
        );
        for action in std::mem::take(&mut app.actions) {
            app.apply_for_test(action, &ctx);
        }
        assert_eq!(app.open_chat.as_deref(), Some(ids[0].as_str()));

        // Step 3: Shift+Ctrl+Tab goes back 0 -> 1.
        let ctrl_shift = Modifiers {
            ctrl: true,
            shift: true,
            ..Modifiers::NONE
        };
        run_key(
            &mut app,
            vec![egui::Event::Key {
                key: Key::Tab,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: ctrl_shift,
            }],
        );
        for action in std::mem::take(&mut app.actions) {
            app.apply_for_test(action, &ctx);
        }
        assert_eq!(app.open_chat.as_deref(), Some(ids[1].as_str()));

        // Releasing Ctrl commits ids[1] to front of MRU.
        run_key(&mut app, Vec::new());
        assert!(app.quick_switcher.mru_cycle.is_none());
        assert_eq!(app.account().mru_chats[0], ids[1]);
        assert!(!app.account().mru_chats.contains(&ids[3]));
    }

    #[test]
    fn quick_switcher_scopes_accounts_and_forgets_deleted_chats() {
        let (_root, mut app, ids) = app_with_chats(2);
        app.link = crate::backend::LinkStatus::Connected;
        let ctx = egui::Context::default();

        // Add a second linked account with its own chat + a locked chat.
        let (mut second, _rx) = crate::account::Account::detached(
            &app.dirs,
            crate::model::AccountId::from("2"),
            crate::settings::AccountSettings::default(),
        )
        .unwrap();
        second.link = crate::backend::LinkStatus::Connected;
        second.me_name = Some("Work".into());
        second.chats.push(Chat::new(
            "work@s.whatsapp.net".into(),
            "Work Design".into(),
        ));
        let mut locked_other = Chat::new("secret@s.whatsapp.net".into(), "Secret Work".into());
        locked_other.locked = true;
        second.chats.push(locked_other);
        app.accounts.push(second);

        app.apply_for_test(Action::OpenChat(ids[0].clone()), &ctx);
        app.apply_for_test(Action::ToggleQuickSwitcher, &ctx);
        assert!(app.quick_switcher.open);

        // Candidates are strictly scoped to the active account: inactive
        // accounts' chats (normal or locked) never appear.
        assert!(
            app.quick_switcher
                .candidates
                .iter()
                .all(|c| c.account == crate::model::AccountId::first())
        );
        app.quick_switcher.set_query("work".into());
        assert!(app.quick_switcher.results.is_empty());

        app.quick_switcher.set_query("secret".into());
        assert!(app.quick_switcher.results.is_empty());

        // Switching to account 2 scopes candidates strictly to account 2 and
        // still never leaks locked chats.
        app.apply_for_test(
            Action::SwitchAccount(crate::model::AccountId::from("2")),
            &ctx,
        );
        app.apply_for_test(Action::ToggleQuickSwitcher, &ctx);
        assert!(app.quick_switcher.open);
        assert!(
            app.quick_switcher
                .candidates
                .iter()
                .all(|c| c.account.as_str() == "2")
        );
        app.quick_switcher.set_query("work".into());
        assert_eq!(app.quick_switcher.results.len(), 1);
        let hit = app.quick_switcher.selected_candidate().unwrap();
        assert_eq!(hit.account.as_str(), "2");
        assert_eq!(hit.chat_id, "work@s.whatsapp.net");
        app.quick_switcher.set_query("secret".into());
        assert!(app.quick_switcher.results.is_empty());

        // Picking the chat in account 2 opens it and records account 2's MRU.
        app.apply_for_test(
            Action::QuickSwitch {
                account: crate::model::AccountId::from("2"),
                chat: "work@s.whatsapp.net".into(),
            },
            &ctx,
        );
        assert_eq!(app.account().id.as_str(), "2");
        assert_eq!(app.open_chat.as_deref(), Some("work@s.whatsapp.net"));
        assert!(!app.quick_switcher.open);
        assert_eq!(app.account().mru_chats, vec!["work@s.whatsapp.net"]);

        // Switching back to account 1 preserves account 1's isolated MRU.
        app.apply_for_test(
            Action::SwitchAccount(crate::model::AccountId::first()),
            &ctx,
        );
        assert_eq!(app.account().mru_chats, vec![ids[0].clone()]);

        // Removing a chat removes it from MRU.
        app.forget_chat_for_test(&ids[0]);
        assert!(!app.account().mru_chats.contains(&ids[0]));
    }

    #[test]
    fn cmd_p_from_sticker_viewer_opens_quick_switcher_and_closes_sticker_on_switch() {
        let (_root, mut app, ids) = app_with_chats(2);
        app.link = crate::backend::LinkStatus::Connected;
        app.open_chat = Some(ids[0].clone());
        let dir = tempfile::tempdir().unwrap();
        let sticker = dir.path().join("sticker.webp");
        std::fs::write(&sticker, b"fake").unwrap();
        app.sticker_view = Some(crate::image_preview::StickerPreview::new(sticker));
        let ctx = egui::Context::default();

        press(&mut app, &ctx, Key::P, Modifiers::COMMAND);
        assert_eq!(app.actions, [Action::ToggleQuickSwitcher]);
        for action in std::mem::take(&mut app.actions) {
            app.apply_for_test(action, &ctx);
        }
        assert!(app.quick_switcher.open);
        assert!(app.sticker_view.is_some());

        app.apply_for_test(
            Action::QuickSwitch {
                account: crate::model::AccountId::first(),
                chat: ids[1].clone(),
            },
            &ctx,
        );
        assert!(!app.quick_switcher.open);
        assert!(app.sticker_view.is_none());
        assert_eq!(app.open_chat.as_deref(), Some(ids[1].as_str()));
    }

    #[test]
    fn escape_dismisses_quick_switcher_before_lower_picture_editor() {
        let (_root, mut app, _ids) = app_with_chats(2);
        app.link = crate::backend::LinkStatus::Connected;
        app.picture_edit = Some(crate::model::PictureEdit::new(
            1,
            crate::model::PictureSource::Pasted(std::sync::Arc::new(vec![0; 4])),
            1,
            1,
        ));
        app.quick_switcher.open();
        let ctx = egui::Context::default();

        // While quick-switcher floats on top, Escape closes it first, not the cropper.
        press(&mut app, &ctx, Key::Escape, Modifiers::NONE);
        assert_eq!(app.actions, [Action::CloseQuickSwitcher]);
        for action in std::mem::take(&mut app.actions) {
            app.apply_for_test(action, &ctx);
        }
        assert!(!app.quick_switcher.open);
        assert!(app.picture_edit.is_some());

        // Once quick-switcher is closed, Escape reaches the picture editor underneath.
        press(&mut app, &ctx, Key::Escape, Modifiers::NONE);
        assert_eq!(app.actions, [Action::CancelPictureEdit]);
    }

    #[test]
    fn tab_and_shift_tab_keep_focus_in_quick_switcher_search_field() {
        let (_root, mut app, _ids) = app_with_chats(3);
        app.link = crate::backend::LinkStatus::Connected;
        app.quick_switcher.open();
        app.refresh_quick_switcher();
        app.quick_switcher.set_query("ch".into());
        let ctx = egui::Context::default();
        let screen = Some(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(1200.0, 800.0),
        ));

        // Frame 1: draw palette and let the search field take focus.
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: screen,
                ..Default::default()
            },
            |ui| {
                handle(&mut app, ui.ctx());
                crate::ui::quick_switcher::show(&mut app, ui.ctx());
            },
        );
        output.textures_delta.clear();
        assert_eq!(
            ctx.memory(|m| m.focused()),
            Some(crate::ui::quick_switcher::search_id())
        );

        // Tab and Shift+Tab must cancel egui's pending focus movement so focus
        // never leaves the search field (even with the Clear button and rows present).
        for modifiers in [Modifiers::NONE, Modifiers::SHIFT] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: screen,
                    events: vec![egui::Event::Key {
                        key: Key::Tab,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers,
                    }],
                    ..Default::default()
                },
                |ui| {
                    handle(&mut app, ui.ctx());
                    crate::ui::quick_switcher::show(&mut app, ui.ctx());
                },
            );
            output.textures_delta.clear();
            assert_eq!(
                ctx.memory(|m| m.focused()),
                Some(crate::ui::quick_switcher::search_id()),
                "focus moved off search field for Tab with {modifiers:?}"
            );
        }
    }

    #[test]
    fn same_frame_text_and_enter_opens_newly_matched_chat() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        app.link = crate::backend::LinkStatus::Connected;
        app.page = Page::Chats;

        let mut ada = Chat::new("ada@s.whatsapp.net".into(), "Ada Lovelace".into());
        ada.last_activity = 500;
        let mut grace = Chat::new("grace@s.whatsapp.net".into(), "Grace Hopper".into());
        grace.last_activity = 100;
        app.chats = vec![ada, grace];

        let ctx = egui::Context::default();
        let screen = Some(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(1200.0, 800.0),
        ));

        // Open quick-switcher and render one frame so the search field is focused
        // with Ada initially selected at row 0.
        app.apply_for_test(Action::ToggleQuickSwitcher, &ctx);
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: screen,
                ..Default::default()
            },
            |ui| {
                handle(&mut app, ui.ctx());
                crate::ui::quick_switcher::show(&mut app, ui.ctx());
            },
        );
        output.textures_delta.clear();
        assert_eq!(
            app.quick_switcher
                .selected_candidate()
                .map(|c| c.chat_id.as_str()),
            Some("ada@s.whatsapp.net")
        );

        // Send Text("Grace") AND Key::Enter in the exact same frame!
        let mut enter_survived = false;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: screen,
                events: vec![
                    egui::Event::Text("Grace".into()),
                    egui::Event::Key {
                        key: Key::Enter,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ui| {
                handle(&mut app, ui.ctx());
                enter_survived = ui.ctx().input(|input| {
                    input.events.iter().any(|event| {
                        matches!(
                            event,
                            egui::Event::Key {
                                key: Key::Enter,
                                pressed: true,
                                ..
                            }
                        )
                    })
                });
                crate::ui::quick_switcher::show(&mut app, ui.ctx());
            },
        );
        output.textures_delta.clear();

        assert!(!enter_survived, "Enter must be consumed by quick-switcher");
        assert_eq!(
            app.actions,
            [Action::QuickSwitch {
                account: crate::model::AccountId::first(),
                chat: "grace@s.whatsapp.net".into(),
            }]
        );
        for action in std::mem::take(&mut app.actions) {
            app.apply_for_test(action, &ctx);
        }
        assert_eq!(app.open_chat.as_deref(), Some("grace@s.whatsapp.net"));
        assert!(!app.quick_switcher.open);
    }
}
