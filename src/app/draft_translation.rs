//! A translation belongs to one open composer. Editing the text, sending it,
//! or leaving the chat drops the receiver and any one-click undo.
use super::{AccountId, App, ChatId};
use crate::i18n::gettext;
use crate::model::ReplyTarget;
use crate::translation::{Outcome, Target, draft};
use std::sync::mpsc::{Receiver, TryRecvError};

pub(crate) enum DraftButton {
    Translate(Target),
    Working,
    Undo,
}

enum State {
    Working(Receiver<Outcome>),
    Translated(String),
}

pub(super) struct DraftTranslation {
    account: AccountId,
    chat: ChatId,
    reply: Option<ReplyTarget>,
    original: String,
    state: State,
}

impl DraftTranslation {
    fn matches(&self, app: &App) -> bool {
        let expected = match &self.state {
            State::Working(_) => &self.original,
            State::Translated(text) => text,
        };
        app.account().id == self.account
            && app.open_chat.as_ref() == Some(&self.chat)
            && app.reply_to == self.reply
            && &app.composer == expected
            && app.editing.is_none()
            && app.pending.is_empty()
            && app.recording.is_none()
    }
}

impl App {
    pub(crate) fn draft_button(&self) -> Option<DraftButton> {
        let translations = &self
            .conversations
            .get(self.open_chat.as_ref()?)?
            .translations;
        let reading = translations.automatic.as_ref()?;
        if let Some(edit) = &self.draft_translation
            && edit.matches(self)
        {
            return Some(match edit.state {
                State::Working(_) => DraftButton::Working,
                State::Translated(_) => DraftButton::Undo,
            });
        }
        if self.editing.is_some() || !self.pending.is_empty() || !draft::eligible(&self.composer) {
            return None;
        }
        let target = self
            .translation_languages
            .reply_target(reading, translations.reply_language.code.as_deref())?;
        Some(DraftButton::Translate(target.clone()))
    }

    pub(super) fn translate_draft(&mut self, chat: &str, code: &str, ctx: &egui::Context) {
        if self.translation_chat(chat).is_none() {
            return;
        }
        let Some(DraftButton::Translate(target)) = self.draft_button() else {
            return;
        };
        if target.code() != code {
            return;
        }
        let Some(reading) = &self.conversations[chat].translations.automatic else {
            return;
        };
        let original = self.composer.clone();
        let receiver = {
            let start = || {
                draft::start(
                    &self.waker,
                    target,
                    reading,
                    original.clone(),
                    self.composer_mentions
                        .iter()
                        .map(|m| m.name.clone())
                        .collect(),
                )
            };
            #[cfg(any(test, feature = "demo"))]
            if self.backend.is_offline() {
                let (send, receive) = std::sync::mpsc::channel();
                let _ = send.send(crate::demo::draft_translation(&original, code));
                receive
            } else {
                start()
            }
            #[cfg(not(any(test, feature = "demo")))]
            start()
        };
        self.draft_translation = Some(DraftTranslation {
            account: self.account().id.clone(),
            chat: chat.to_owned(),
            reply: self.reply_to.clone(),
            original,
            state: State::Working(receiver),
        });
        self.focus_composer = true;
        ctx.request_repaint();
    }

    pub(super) fn revert_draft_translation(&mut self, ctx: &egui::Context) {
        if let Some(edit) = self.draft_translation.take()
            && edit.matches(self)
        {
            if matches!(edit.state, State::Translated(_)) {
                self.replace_draft(ctx, edit.original);
            }
            self.focus_composer = true;
            ctx.request_repaint();
        }
    }

    pub(super) fn poll_draft_translation(&mut self, ctx: &egui::Context) {
        if let Some(edit) = &self.draft_translation {
            if !edit.matches(self)
                || self.app_lock.is_locked()
                || !self.chat_view()
                || self
                    .conversations
                    .get(&edit.chat)
                    .is_none_or(|c| c.translations.automatic.is_none())
            {
                self.draft_translation = None;
                ctx.request_repaint();
                return;
            }
            let State::Working(receiver) = &edit.state else {
                return;
            };
            let outcome = match receiver.try_recv() {
                Ok(outcome) => outcome,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => Outcome::Failed,
            };
            let mut edit = self.draft_translation.take().unwrap();
            if self.translation_chat(&edit.chat).is_none() {
                return;
            }
            match outcome {
                Outcome::Translated { text } => {
                    self.replace_draft(ctx, text.clone());
                    edit.state = State::Translated(text);
                    self.draft_translation = Some(edit);
                }
                Outcome::Same => self.toast(gettext(self.locale, "No changes to translate.")),
                Outcome::Missing => self.toast_error(gettext(
                    self.locale,
                    "Check language downloads in System Settings",
                )),
                Outcome::Failed | Outcome::Unclear => self.toast_error(gettext(
                    self.locale,
                    "Couldn't translate this draft. Your text is unchanged.",
                )),
            }
            ctx.request_repaint();
            return;
        }

        // The destination is a suggestion from incoming text only. Never run
        // translation on the draft until the reader presses the button.
        if cfg!(test)
            || self.backend.is_offline()
            || self.composer.is_empty()
            || self.editing.is_some()
            || !self.pending.is_empty()
            || self
                .open_chat
                .as_ref()
                .and_then(|id| self.conversations.get(id))
                .and_then(|c| c.translations.automatic.as_ref())
                .is_none_or(|t| t.is_pair() || t.from.is_some())
        {
            return;
        }
        let Some(chat) = self.open_chat.clone() else {
            return;
        };
        let reply = self
            .reply_to
            .as_ref()
            .filter(|r| r.chat.is_none())
            .map(|r| r.id.clone());
        let waker = self.waker.clone();
        let Some(conversation) = self.translation_chat(&chat) else {
            return;
        };
        let single = reply.as_deref().filter(|id| {
            conversation
                .message(id)
                .filter(|m| !m.from_me)
                .and_then(crate::translation::body)
                .is_some_and(|s| s.chars().filter(|c| c.is_alphabetic()).nth(3).is_some())
        });
        let detection = &mut conversation.translations.reply_language;
        let had_code = detection.code.is_some();
        detection.update(&conversation.messages, single, &waker);
        if had_code != detection.code.is_some() {
            ctx.request_repaint();
        }
    }

    /// Keep a normal keyboard undo boundary even for a just-typed draft.
    fn replace_draft(&mut self, ctx: &egui::Context, text: String) {
        use egui::text::{CCursor, CCursorRange};
        let id = egui::Id::unique("composer-text");
        let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
        let end = |text: &str| CCursorRange::one(CCursor::new(text.chars().count()));
        let mut undo = state.undoer();
        let before = state
            .cursor
            .char_range()
            .unwrap_or_else(|| end(&self.composer));
        undo.add_undo(&(before, std::mem::replace(&mut self.composer, text)));
        let after = end(&self.composer);
        undo.feed_state(ctx.input(|i| i.time), &(after, self.composer.clone()));
        state.set_undoer(undo);
        state.cursor.set_char_range(Some(after));
        egui::TextEdit::store_state(ctx, id, state);
        self.emoji_start = None;
        self.mention_start = None;
    }
}
