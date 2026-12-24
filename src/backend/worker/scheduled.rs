//! Scheduled messages: envelopes kept off the chat until WhatsApp reveals them.
//!
//! WhatsApp sends a scheduled message as an encrypted envelope, and a separate
//! notification later carries the key that opens it. The envelope is not a
//! message of its own: it waits in the archive, invisible, and is filed under
//! its own id, sender and time when the reveal arrives. Our own scheduled
//! messages are held the same way and shown once the phone reports them posted.
//!
//! Nothing here sends, schedules, or cancels anything: the protocol side of
//! scheduling belongs to WhatsApp Web and the phone.

use std::sync::Arc;

use whatsapp_rust::prelude::{Jid, wa};
use whatsapp_rust::types::events::{ScheduledMessagePosted, ScheduledMessageRevealed};
use whatsapp_rust::types::message::{MessageInfo, MessageSource};
use whatsapp_rust::wacore::time::from_secs_or_now;
use whatsapp_rust::wacore_binary::jid::JidExt;
use whatsapp_rust::waproto::protobuf::Message as _;
use whatsapp_rust::{ScheduledMessage, ScheduledRevealKey};

use crate::archive::{ScheduledEnvelope, ScheduledKey};

use super::{HistoryScheduled, Worker};

/// A scheduled message on its way into the archive.
pub(super) struct Held {
    pub chat: String,
    pub id: Option<String>,
    pub reveal_key_id: String,
    pub sender: String,
    pub from_me: bool,
    pub timestamp: i64,
    /// Unix seconds it is meant to be posted, `0` when it did not say.
    pub scheduled_at: i64,
    pub sender_name: Option<String>,
    /// The envelope's protobuf; `None` when only its key arrived.
    pub raw: Option<Vec<u8>>,
    /// The key that opens it, which only our own messages carry.
    pub key: Option<Vec<u8>>,
}

impl Worker {
    /// Holds a scheduled message's envelope off the chat. True when the
    /// message was one, so the caller files nothing for it.
    pub(super) fn hold_scheduled(
        &mut self,
        message: &wa::Message,
        info: &MessageInfo,
        chat: &str,
        sender: &str,
        from_me: bool,
        sender_name: Option<&str>,
    ) -> bool {
        let Some(envelope) = ScheduledMessage::from_message(message) else {
            return false;
        };
        let reveal_key_id = envelope.reveal_key_id().to_owned();
        // Our own message carries the key it will be opened with. It is held,
        // not used yet: the phone has not posted it.
        let schedule = info
            .meta_info
            .as_deref()
            .and_then(|meta| meta.scheduled.as_deref())
            .filter(|meta| meta.reveal_key_id.as_str() == reveal_key_id);
        let key = schedule
            .and_then(|meta| meta.reveal_key.as_ref())
            .map(|key| key.as_bytes().to_vec());
        let scheduled_at = schedule.map_or(0, |meta| u64_to_seconds(meta.scheduled_at));
        self.keep_scheduled(Held {
            chat: chat.to_owned(),
            id: Some(info.id.to_string()),
            reveal_key_id,
            sender: sender.to_owned(),
            from_me,
            timestamp: info.timestamp.as_secs(),
            scheduled_at,
            sender_name: sender_name.map(str::to_owned),
            raw: Some(message.encode_to_vec()),
            key,
        });
        true
    }

    /// Holds a scheduled message a history chunk carried: its envelope, or only
    /// the key of one the phone still holds.
    pub(super) fn hold_history_scheduled(&mut self, chat: &str, entry: HistoryScheduled) {
        let sender = if entry.from_me {
            self.me()
        } else {
            entry
                .sender
                .as_deref()
                .map(|sender| self.canonical_str(sender))
                .unwrap_or_else(|| chat.to_owned())
        };
        let id = entry.raw.is_some().then_some(entry.id);
        self.keep_scheduled(Held {
            chat: chat.to_owned(),
            id,
            reveal_key_id: entry.reveal_key_id,
            sender,
            from_me: entry.from_me,
            timestamp: entry.timestamp,
            scheduled_at: entry.scheduled_at.unwrap_or(0),
            sender_name: entry.push_name,
            raw: entry.raw,
            key: entry.reveal_key,
        });
    }

    fn keep_scheduled(&mut self, held: Held) {
        // A message the phone deleted before it was posted is gone, not
        // pending, so no key of it is kept either.
        if let Some(id) = &held.id
            && self.message_was_removed(&held.chat, id)
        {
            return;
        }
        // Delivered again after its message was filed: nothing to wait for.
        if self.scheduled_was_filed(&held.reveal_key_id) {
            return;
        }
        if let Some(key) = &held.key
            && let Err(error) = self.archive.save_scheduled_key(&ScheduledKey {
                reveal_key_id: held.reveal_key_id.clone(),
                chat: Some(held.chat.clone()),
                scheduled_at: held.scheduled_at,
                key: key.clone(),
            })
        {
            log::warn!("could not keep a scheduled message's key: {error}");
        }
        if let (Some(id), Some(raw)) = (&held.id, &held.raw)
            && let Err(error) = self.archive.save_scheduled_envelope(&ScheduledEnvelope {
                chat: held.chat.clone(),
                id: id.clone(),
                reveal_key_id: held.reveal_key_id.clone(),
                sender: held.sender.clone(),
                from_me: held.from_me,
                timestamp: held.timestamp,
                scheduled_at: held.scheduled_at,
                sender_name: held.sender_name.clone(),
                raw: raw.clone(),
            })
        {
            log::warn!("could not keep a scheduled message: {error}");
            return;
        }
        // The reveal may have arrived before its envelope, and then waits in
        // the archive for it. One of ours waits for the phone to report it
        // posted instead, even though its key is here.
        if matches!(
            self.archive.scheduled_revealed(&held.reveal_key_id),
            Ok(true)
        ) && let Ok(Some(key)) = self.archive.scheduled_key(&held.reveal_key_id)
        {
            self.open_scheduled(&held.reveal_key_id, &key.key, None);
        }
    }

    /// Opens the message a reveal notification carries, if its envelope is
    /// here, and files it as an ordinary message.
    pub(super) fn scheduled_revealed(&mut self, revealed: &ScheduledMessageRevealed) {
        let reveal_key_id = revealed.reveal_key_id.as_str();
        if self.scheduled_was_filed(reveal_key_id) {
            // The message is already in the chat: a repeated notification.
            return;
        }
        // Its envelope is opened now, or as soon as it arrives. One this key
        // does not open keeps waiting for a reveal that does.
        self.mark_revealed(reveal_key_id);
        let at = revealed
            .scheduled_at
            .map(u64_to_seconds)
            .filter(|&at| at > 0);
        let chat = revealed.chat.as_ref().map(|jid| self.canonical(jid));
        let key = revealed.reveal_key.as_bytes().to_vec();
        if let Err(error) = self.archive.save_scheduled_key(&ScheduledKey {
            reveal_key_id: reveal_key_id.to_owned(),
            chat: chat.clone(),
            scheduled_at: at.unwrap_or(0),
            key: key.clone(),
        }) {
            log::warn!("could not keep a scheduled message's key: {error}");
        }
        if !self.open_scheduled(reveal_key_id, &key, at)
            && let Some(chat) = chat
        {
            // An older build may have shown the envelope as an unsupported
            // message, whose row the real message can replace.
            self.reveal_unsupported(&chat, reveal_key_id, &key, at);
        }
    }

    /// Shows one of our own scheduled messages once the phone reports that it
    /// went out. A failure is not a sent message: nothing appears.
    pub(super) fn scheduled_posted(&mut self, posted: &ScheduledMessagePosted) {
        if !posted.was_posted() {
            log::debug!("a scheduled message was not posted; it stays hidden");
            return;
        }
        let reveal_key_id = posted.reveal_key_id.as_str();
        if self.scheduled_was_filed(reveal_key_id) {
            return;
        }
        self.mark_revealed(reveal_key_id);
        match self.archive.scheduled_key(reveal_key_id) {
            Ok(Some(key)) => {
                self.open_scheduled(reveal_key_id, &key.key, None);
            }
            // The key comes later, with a reveal or with our own envelope.
            Ok(None) => {}
            Err(error) => log::warn!("could not read a scheduled message's key: {error}"),
        }
    }

    /// Opens and files every envelope held for a reveal key id, and says
    /// whether any was. One the key does not open stays pending.
    fn open_scheduled(&mut self, reveal_key_id: &str, key: &[u8], at: Option<i64>) -> bool {
        let envelopes = match self.archive.scheduled_envelopes_for(reveal_key_id) {
            Ok(envelopes) => envelopes,
            Err(error) => {
                log::warn!("could not read the scheduled messages waiting here: {error}");
                return false;
            }
        };
        if envelopes.is_empty() {
            return false;
        }
        let Some(key) = reveal_key(key) else {
            log::warn!("a scheduled message revealed an unusable key");
            return false;
        };
        // The notification's time is when the message was posted. Without
        // one, the time it was scheduled for stands, and the present after it.
        let known = at.filter(|&at| at > 0).or_else(|| {
            self.archive
                .scheduled_key(reveal_key_id)
                .ok()
                .flatten()
                .map(|key| key.scheduled_at)
                .filter(|&at| at > 0)
        });
        let mut opened = 0;
        let mut failed = 0;
        for envelope in envelopes {
            let Some(inner) = open_envelope(&envelope.raw, &key) else {
                failed += 1;
                continue;
            };
            let timestamp = known
                .or_else(|| Some(envelope.scheduled_at).filter(|&at| at > 0))
                .unwrap_or_else(crate::util::now);
            self.file_scheduled(&envelope, inner, timestamp);
            if let Err(error) = self
                .archive
                .delete_scheduled_envelope(&envelope.chat, &envelope.id)
            {
                log::warn!("could not clear a scheduled message: {error}");
            }
            opened += 1;
        }
        if failed > 0 {
            // Counts only: no ids, no keys.
            log::warn!("{failed} scheduled messages could not be opened by their reveal");
        }
        if opened > 0 {
            self.mark_filed(reveal_key_id);
        }
        opened > 0
    }

    /// Who scheduled the message waiting under this id.
    pub(super) fn scheduled_by(&self, chat: &str, id: &str) -> Option<String> {
        let envelope = self.archive.scheduled_envelope(chat, id).ok().flatten()?;
        // Filed under a privacy id until its number was known.
        Some(self.canonical_str(&envelope.sender))
    }

    /// Drops a scheduled message that was cancelled or deleted before it was
    /// posted, with the key that would have opened it.
    pub(super) fn cancel_scheduled(&mut self, chat: &str, id: &str) {
        let Ok(Some(envelope)) = self.archive.scheduled_envelope(chat, id) else {
            return;
        };
        if let Err(error) = self.archive.delete_scheduled_envelope(chat, id) {
            log::warn!("could not drop a cancelled scheduled message: {error}");
        }
        self.forget_key(&envelope.reveal_key_id);
    }

    /// Files the message an envelope carried, as an ordinary message of the
    /// chat: its content, media, quotes, mentions, unread count and
    /// notification all come from the normal path.
    fn file_scheduled(&mut self, envelope: &ScheduledEnvelope, inner: wa::Message, at: i64) {
        let (Ok(chat), Ok(sender)) = (envelope.chat.parse::<Jid>(), envelope.sender.parse::<Jid>())
        else {
            log::warn!("a scheduled message named no chat to file its message in");
            return;
        };
        let info = MessageInfo {
            id: envelope.id.as_str().into(),
            source: MessageSource {
                is_group: chat.is_group(),
                chat,
                sender,
                is_from_me: envelope.from_me,
                ..Default::default()
            },
            timestamp: from_secs_or_now(at),
            push_name: envelope.sender_name.clone().unwrap_or_default().into(),
            ..Default::default()
        };
        self.ingest(&Arc::new(inner), &info);
    }

    /// Replaces the unsupported row an older build showed for an envelope this
    /// reveal opens (#1614). Only that chat's unsupported rows are read.
    fn reveal_unsupported(&mut self, chat: &str, reveal_key_id: &str, key: &[u8], at: Option<i64>) {
        let Ok(candidates) = self.archive.unsupported_messages(chat) else {
            return;
        };
        let Some(key) = reveal_key(key) else {
            return;
        };
        let timestamp = at.filter(|&at| at > 0).unwrap_or_else(crate::util::now);
        for row in candidates {
            let Some(inner) = open_envelope_with(&row.raw, &key, reveal_key_id) else {
                continue;
            };
            let envelope = ScheduledEnvelope {
                chat: chat.to_owned(),
                id: row.id,
                reveal_key_id: reveal_key_id.to_owned(),
                sender: row.sender,
                from_me: row.from_me,
                timestamp,
                scheduled_at: timestamp,
                sender_name: None,
                raw: row.raw,
            };
            self.file_scheduled(&envelope, inner, timestamp);
            self.mark_filed(reveal_key_id);
            return;
        }
    }

    /// Whether the message behind this key id is already in its chat.
    fn scheduled_was_filed(&self, reveal_key_id: &str) -> bool {
        matches!(self.archive.scheduled_filed(reveal_key_id), Ok(true))
    }

    /// Records that WhatsApp revealed or posted the message.
    fn mark_revealed(&self, reveal_key_id: &str) {
        if let Err(error) = self.archive.mark_scheduled_revealed(reveal_key_id) {
            log::warn!("could not settle a scheduled message: {error}");
        }
    }

    /// Records that the message was filed, and forgets its key.
    fn mark_filed(&self, reveal_key_id: &str) {
        if let Err(error) = self.archive.mark_scheduled_filed(reveal_key_id) {
            log::warn!("could not settle a scheduled message: {error}");
        }
        self.forget_key(reveal_key_id);
    }

    /// Forgets the key that opened a message. The reveal key id is not a
    /// secret; the key is, and does not outlive its use.
    fn forget_key(&self, reveal_key_id: &str) {
        if let Err(error) = self.archive.delete_scheduled_key(reveal_key_id) {
            log::warn!("could not forget a scheduled message's key: {error}");
        }
    }
}

/// Whether `base` is a scheduled message's envelope. Any other conditional
/// reveal is still shown as unsupported.
pub(super) fn is_envelope(base: &wa::Message) -> bool {
    use wa::message::conditional_reveal_message::ConditionalRevealMessageType;
    base.conditional_reveal_message
        .as_option()
        .is_some_and(|reveal| {
            reveal.conditional_reveal_message_type
                == Some(ConditionalRevealMessageType::SCHEDULED_MESSAGE)
        })
}

fn u64_to_seconds(at: u64) -> i64 {
    i64::try_from(at).unwrap_or(i64::MAX)
}

/// A reveal key from the bytes WhatsApp sent, which must be a whole key.
fn reveal_key(bytes: &[u8]) -> Option<ScheduledRevealKey> {
    <[u8; 32]>::try_from(bytes)
        .ok()
        .map(ScheduledRevealKey::from_bytes)
}

/// The message an envelope holds, once its reveal key opens it.
fn open_envelope(raw: &[u8], key: &ScheduledRevealKey) -> Option<wa::Message> {
    let message = wa::Message::decode_from_slice(raw).ok()?;
    ScheduledMessage::from_message(&message)?.open(key).ok()
}

/// [`open_envelope`] for a given reveal, so a key cannot open another one.
fn open_envelope_with(
    raw: &[u8],
    key: &ScheduledRevealKey,
    reveal_key_id: &str,
) -> Option<wa::Message> {
    let message = wa::Message::decode_from_slice(raw).ok()?;
    let envelope = ScheduledMessage::from_message(&message)?;
    (envelope.reveal_key_id() == reveal_key_id)
        .then(|| envelope.open(key).ok())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::super::receipt_tests::{PEER, worker};
    use super::*;
    use crate::backend::Event;
    use crate::model::Content;
    use whatsapp_rust::prelude::MessageField;
    use whatsapp_rust::types::events::ScheduledMessageRevealed;
    use whatsapp_rust::wacore::scheduled::seal;

    /// A time well inside every timestamp's range, and after the epoch.
    const AT: i64 = 1_700_000_000;

    /// An envelope holding `text`, with the key that opens it.
    fn envelope(text: &str, reveal_key_id: &str) -> (wa::Message, ScheduledRevealKey) {
        let mut inner = wa::Message::default();
        inner.conversation = Some(text.to_owned());
        let sealed =
            seal(inner, reveal_key_id.to_owned(), &mut rand::rng()).expect("a sealed message");
        (sealed.message, sealed.reveal_key)
    }

    fn info(id: &str, at: i64) -> MessageInfo {
        MessageInfo {
            id: id.into(),
            source: MessageSource {
                chat: PEER.parse().unwrap(),
                sender: PEER.parse().unwrap(),
                ..Default::default()
            },
            timestamp: whatsapp_rust::wacore::time::from_secs(at).unwrap(),
            push_name: "Sam".into(),
            ..Default::default()
        }
    }

    fn own_info(id: &str, at: i64, reveal_key_id: &str, key: &ScheduledRevealKey) -> MessageInfo {
        let mut info = info(id, at);
        info.source.is_from_me = true;
        let metadata = whatsapp_rust::ScheduledMessageMetadata::new(
            reveal_key_id.to_owned(),
            at as u64,
            key.clone(),
        );
        let meta = whatsapp_rust::wacore::types::message::MsgMetaInfo {
            scheduled: Some(Box::new(metadata)),
            ..Default::default()
        };
        info.meta_info = Some(Box::new(meta));
        info
    }

    fn reveal(key_id: &str, key: &ScheduledRevealKey, at: Option<u64>) -> ScheduledMessageRevealed {
        ScheduledMessageRevealed::builder()
            .reveal_key_id(key_id.into())
            .reveal_key(key.clone())
            .maybe_chat(Some(PEER.parse().unwrap()))
            .maybe_scheduled_at(at)
            .build()
    }

    fn posted(key_id: &str, status: &str) -> ScheduledMessagePosted {
        ScheduledMessagePosted::builder()
            .reveal_key_id(key_id.into())
            .status(status.into())
            .build()
    }

    fn history(raw: &wa::Message, id: &str, at: i64, from_me: bool) -> super::super::ParsedChat {
        let mut entry = wa::HistorySyncMsg::default();
        entry.message = MessageField::some({
            let mut item = wa::WebMessageInfo::default();
            item.key = MessageField::some({
                let mut key = wa::MessageKey::default();
                key.id = Some(id.into());
                key.remote_jid = Some(PEER.into());
                key.from_me = Some(from_me);
                key
            });
            item.message = MessageField::some(raw.clone());
            item.message_timestamp = Some(at as u64);
            item
        });
        let mut conversation = wa::Conversation::default();
        conversation.id = PEER.to_owned();
        conversation.messages = vec![entry];
        super::super::parse_conversation(conversation)
    }

    /// An envelope waiting for its reveal is not a message: no row, no unread
    /// count, no chat moved, no notification.
    #[test]
    fn a_pending_scheduled_message_is_invisible_live() {
        let (mut worker, events, _, _) = worker();
        let (raw, _key) = envelope("see you at nine", "key-live");
        worker.ingest(&Arc::new(raw.clone()), &info("scheduled-live", AT));

        assert!(worker.archive.messages(PEER, None, 50).unwrap().is_empty());
        assert!(worker.archive.chat(PEER).unwrap().is_none());
        assert!(
            events.try_iter().next().is_none(),
            "nothing reaches the window"
        );
        assert!(
            worker
                .archive
                .scheduled_envelope(PEER, "scheduled-live")
                .unwrap()
                .is_some(),
            "the envelope waits in the archive"
        );
    }

    /// The same envelope in a history chunk is no message either.
    #[test]
    fn a_pending_scheduled_message_is_invisible_from_history() {
        let (mut worker, _events, _, _) = worker();
        let (raw, _key) = envelope("later", "key-history");
        let parsed = history(&raw, "scheduled-history", AT, false);
        assert!(parsed.messages.is_empty(), "history files no row for it");
        assert_eq!(parsed.diagnostics.scheduled, 1);
        worker.file_history(
            super::super::ParsedHistory {
                chats: vec![parsed],
                push_names: Vec::new(),
                lids: Vec::new(),
                stickers: Vec::new(),
            },
            true,
        );
        assert!(worker.archive.messages(PEER, None, 50).unwrap().is_empty());
        assert!(
            worker
                .archive
                .scheduled_envelope(PEER, "scheduled-history")
                .unwrap()
                .is_some()
        );
    }

    /// The reveal files the real message once, under the envelope's id and
    /// sender, dated when it was posted, and counts it unread.
    #[test]
    fn a_reveal_files_the_real_message_once() {
        let (mut worker, events, _, _) = worker();
        let (raw, key) = envelope("see you at nine", "key-reveal");
        worker.ingest(&Arc::new(raw), &info("scheduled-reveal", AT));
        events.try_iter().for_each(drop);

        worker.scheduled_revealed(&reveal("key-reveal", &key, Some(AT as u64 + 60)));

        let rows = worker.archive.messages(PEER, None, 50).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "scheduled-reveal");
        assert_eq!(rows[0].content, Content::text("see you at nine"));
        assert_eq!(rows[0].sender, PEER);
        assert!(!rows[0].from_me);
        assert_eq!(rows[0].timestamp, AT + 60, "dated when it was posted");
        assert_eq!(rows[0].sender_name.as_deref(), Some("Sam"));
        assert_eq!(worker.archive.chat(PEER).unwrap().unwrap().unread, 1);
        assert!(
            worker
                .archive
                .scheduled_envelope(PEER, "scheduled-reveal")
                .unwrap()
                .is_none(),
            "the envelope is gone once filed"
        );
        assert!(
            worker
                .archive
                .scheduled_key("key-reveal")
                .unwrap()
                .is_none(),
            "the key does not outlive its use"
        );
        let notified: Vec<_> = events
            .try_iter()
            .filter_map(|event| match event {
                Event::Incoming { notify, .. } => Some(notify),
                _ => None,
            })
            .collect();
        assert_eq!(notified, [true], "it notifies as a new message");

        // A repeated notification adds nothing.
        worker.scheduled_revealed(&reveal("key-reveal", &key, Some(AT as u64 + 60)));
        assert_eq!(worker.archive.messages(PEER, None, 50).unwrap().len(), 1);
        assert_eq!(worker.archive.chat(PEER).unwrap().unwrap().unread, 1);
    }

    /// A reveal that arrives before its envelope keeps the key until the
    /// envelope follows, then files it.
    #[test]
    fn a_reveal_before_its_envelope_waits_for_it() {
        let (mut worker, _events, _, _) = worker();
        let (raw, key) = envelope("catch-up", "key-first");
        worker.scheduled_revealed(&reveal("key-first", &key, Some(AT as u64 + 60)));
        assert!(worker.archive.messages(PEER, None, 50).unwrap().is_empty());
        assert!(
            worker.archive.scheduled_key("key-first").unwrap().is_some(),
            "the key waits for its envelope"
        );

        worker.ingest(&Arc::new(raw), &info("scheduled-first", AT));

        let rows = worker.archive.messages(PEER, None, 50).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].content, Content::text("catch-up"));
        assert_eq!(rows[0].timestamp, AT + 60);
        assert!(
            worker
                .archive
                .scheduled_envelope(PEER, "scheduled-first")
                .unwrap()
                .is_none()
        );
    }

    /// An envelope delivered again after its reveal adds neither a second
    /// message nor an unsupported row.
    #[test]
    fn a_redelivered_envelope_after_its_reveal_adds_nothing() {
        let (mut worker, _events, _, _) = worker();
        let (raw, key) = envelope("once", "key-again");
        worker.ingest(&Arc::new(raw.clone()), &info("scheduled-again", AT));
        worker.scheduled_revealed(&reveal("key-again", &key, Some(AT as u64)));

        worker.ingest(&Arc::new(raw), &info("scheduled-again", AT));

        let rows = worker.archive.messages(PEER, None, 50).unwrap();
        assert_eq!(rows.len(), 1);
        assert!(matches!(rows[0].content, Content::Text { .. }));
        assert!(
            worker
                .archive
                .scheduled_envelope(PEER, "scheduled-again")
                .unwrap()
                .is_none(),
            "no hidden row is left behind"
        );
    }

    /// A key that does not open its envelope shows nothing and keeps it.
    #[test]
    fn a_wrong_key_leaves_the_envelope_pending() {
        let (mut worker, _events, _, _) = worker();
        let (raw, key) = envelope("not for you", "key-wrong");
        worker.ingest(&Arc::new(raw), &info("scheduled-wrong", AT));
        let wrong = ScheduledRevealKey::from_bytes([9; 32]);

        worker.scheduled_revealed(&reveal("key-wrong", &wrong, Some(AT as u64)));

        assert!(worker.archive.messages(PEER, None, 50).unwrap().is_empty());
        assert!(
            worker
                .archive
                .scheduled_envelope(PEER, "scheduled-wrong")
                .unwrap()
                .is_some(),
            "the envelope stays for a key that opens it"
        );

        // The right key still opens it afterwards.
        worker.scheduled_revealed(&reveal("key-wrong", &key, Some(AT as u64)));
        let rows = worker.archive.messages(PEER, None, 50).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].content, Content::text("not for you"));
    }

    /// A post reported before the reveal does not make its key too late.
    #[test]
    fn a_reveal_after_the_post_still_opens_the_message() {
        for envelope_first in [true, false] {
            let (mut worker, _events, _, _) = worker();
            let (raw, key) = envelope("posted first", "key-late");
            let raw = Arc::new(raw);
            if envelope_first {
                worker.ingest(&raw, &info("scheduled-late", AT));
            }
            worker.scheduled_posted(&posted("key-late", "SUCCESS"));
            assert!(worker.archive.messages(PEER, None, 50).unwrap().is_empty());
            worker.scheduled_revealed(&reveal("key-late", &key, Some(AT as u64)));
            worker.ingest(&raw, &info("scheduled-late", AT));
            assert_eq!(worker.archive.messages(PEER, None, 50).unwrap().len(), 1);
            assert!(worker.archive.scheduled_key("key-late").unwrap().is_none());
        }
    }

    /// Someone else's message takes the time it was scheduled for when the
    /// reveal names none.
    #[test]
    fn a_reveal_without_a_time_uses_the_scheduled_one() {
        let (mut worker, _events, _, _) = worker();
        let (raw, key) = envelope("on time", "key-time");
        let mut info = own_info("scheduled-time", AT + 600, "key-time", &key);
        info.source.is_from_me = false;
        info.timestamp = whatsapp_rust::wacore::time::from_secs(AT).unwrap();
        if let Some(schedule) = info
            .meta_info
            .as_mut()
            .and_then(|meta| meta.scheduled.as_mut())
        {
            schedule.reveal_key = None;
        }
        worker.ingest(&Arc::new(raw), &info);
        worker.scheduled_revealed(&reveal("key-time", &key, None));
        let rows = worker.archive.messages(PEER, None, 50).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].timestamp, AT + 600);
    }

    /// Nobody but its sender cancels a scheduled message.
    #[test]
    fn only_the_sender_cancels_a_schedule() {
        const GROUP: &str = "120363000000000001@g.us";
        let (mut worker, _events, _, _) = worker();
        let in_group = |id: &str, sender: &str| {
            let mut info = info(id, AT);
            info.source.chat = GROUP.parse().unwrap();
            info.source.sender = sender.parse().unwrap();
            info.source.is_group = true;
            info
        };
        let mut protocol = wa::message::ProtocolMessage::default();
        protocol.key = MessageField::some({
            let mut target = wa::MessageKey::default();
            target.id = Some("scheduled-group".into());
            target
        });
        protocol.r#type = Some(wa::message::protocol_message::Type::MESSAGE_UNSCHEDULE);
        let mut cancel = wa::Message::default();
        cancel.protocol_message = MessageField::some(protocol);
        let cancel = Arc::new(cancel);
        let waiting = |worker: &Worker| {
            worker
                .archive
                .scheduled_envelope(GROUP, "scheduled-group")
                .unwrap()
                .is_some()
        };

        let (raw, _key) = envelope("group plan", "key-group");
        worker.ingest(&Arc::new(raw), &in_group("scheduled-group", PEER));
        worker.ingest(
            &cancel,
            &in_group("cancel-1", "4917000000000@s.whatsapp.net"),
        );
        assert!(waiting(&worker), "another member cancels nothing");
        worker.ingest(&cancel, &in_group("cancel-2", PEER));
        assert!(!waiting(&worker));
    }

    /// Only a scheduled envelope is hidden; an unknown conditional reveal
    /// still says it is unsupported.
    #[test]
    fn another_conditional_reveal_is_still_unsupported() {
        let mut message = wa::Message::default();
        message.conditional_reveal_message = MessageField::some({
            let mut reveal = wa::message::ConditionalRevealMessage::default();
            reveal.reveal_key_id = Some("another-kind".into());
            reveal
        });
        assert!(matches!(
            super::super::classify(&message),
            Some(Content::Unsupported { .. })
        ));
        let (scheduled, _) = envelope("later", "key-kind");
        assert!(super::super::classify(&scheduled).is_none());
    }

    /// A schedule cancelled before its reveal is dropped, and nothing appears.
    #[test]
    fn a_cancelled_schedule_never_appears() {
        let (mut worker, _events, _, _) = worker();
        let (raw, key) = envelope("cancelled", "key-cancelled");
        worker.ingest(&Arc::new(raw), &info("scheduled-cancelled", AT));

        let mut protocol = wa::message::ProtocolMessage::default();
        protocol.key = MessageField::some({
            let mut target = wa::MessageKey::default();
            target.id = Some("scheduled-cancelled".into());
            target
        });
        protocol.r#type = Some(wa::message::protocol_message::Type::REVOKE);
        let mut revoke = wa::Message::default();
        revoke.protocol_message = MessageField::some(protocol);
        worker.ingest(&Arc::new(revoke), &info("revoke", AT + 10));

        assert!(
            worker
                .archive
                .scheduled_envelope(PEER, "scheduled-cancelled")
                .unwrap()
                .is_none()
        );
        worker.scheduled_revealed(&reveal("key-cancelled", &key, Some(AT as u64 + 60)));
        assert!(worker.archive.messages(PEER, None, 50).unwrap().is_empty());
    }

    /// Our own scheduled message stays hidden until the phone reports it
    /// posted, then appears as outgoing under the key it carried.
    #[test]
    fn our_own_scheduled_message_appears_once_posted() {
        let (mut worker, _events, _, _) = worker();
        let (raw, key) = envelope("from my phone", "key-own");
        worker.ingest(
            &Arc::new(raw),
            &own_info("scheduled-own", AT, "key-own", &key),
        );
        assert!(
            worker.archive.messages(PEER, None, 50).unwrap().is_empty(),
            "a scheduled message is not sent yet"
        );
        assert!(worker.archive.scheduled_key("key-own").unwrap().is_some());

        worker.scheduled_posted(&posted("key-own", "SUCCESS"));

        let rows = worker.archive.messages(PEER, None, 50).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].content, Content::text("from my phone"));
        assert!(rows[0].from_me);
        assert_eq!(rows[0].timestamp, AT);
        assert_eq!(worker.archive.chat(PEER).unwrap().unwrap().unread, 0);
    }

    /// A post that failed is not a sent message.
    #[test]
    fn our_own_scheduled_message_never_appears_when_the_post_failed() {
        let (mut worker, _events, _, _) = worker();
        let (raw, key) = envelope("did not go out", "key-failed");
        worker.ingest(
            &Arc::new(raw),
            &own_info("scheduled-failed", AT, "key-failed", &key),
        );

        worker.scheduled_posted(&posted("key-failed", "UNRECOGNIZED"));

        assert!(worker.archive.messages(PEER, None, 50).unwrap().is_empty());
        assert!(
            worker
                .archive
                .scheduled_envelope(PEER, "scheduled-failed")
                .unwrap()
                .is_some()
        );
    }

    /// One chat's reveal leaves another chat's waiting envelope alone, and two
    /// accounts keep their own.
    #[test]
    fn a_reveal_reaches_only_its_own_chat_and_account() {
        const OTHER: &str = "4917000000000@s.whatsapp.net";
        let (mut worker, _events, _, _) = worker();
        let (raw, key) = envelope("mine", "key-mixed");
        worker.ingest(&Arc::new(raw), &info("scheduled-mixed", AT));
        let mut other = info("other-mixed", AT);
        other.source.chat = OTHER.parse().unwrap();
        other.source.sender = OTHER.parse().unwrap();
        let (other_raw, _other_key) = envelope("theirs", "key-other");
        worker.ingest(&Arc::new(other_raw), &other);

        worker.scheduled_revealed(&reveal("key-mixed", &key, Some(AT as u64)));

        assert_eq!(worker.archive.messages(PEER, None, 50).unwrap().len(), 1);
        assert!(
            worker.archive.messages(OTHER, None, 50).unwrap().is_empty(),
            "the other chat still shows nothing"
        );
        assert!(
            worker
                .archive
                .scheduled_envelope(OTHER, "other-mixed")
                .unwrap()
                .is_some()
        );

        // Another account's archive never sees this one's rows.
        let (other_worker, _, _, _) = super::super::receipt_tests::worker();
        assert!(
            other_worker
                .archive
                .scheduled_envelope(PEER, "scheduled-mixed")
                .unwrap()
                .is_none()
        );
    }

    /// An unsupported row an older build left for an envelope is replaced by
    /// the real message once its reveal arrives (#1614).
    #[test]
    fn a_reveal_replaces_the_unsupported_row_an_older_build_left() {
        use crate::model::{Delivery, Message};
        use whatsapp_rust::waproto::protobuf::Message as _;

        let (mut worker, _events, _, _) = worker();
        let (raw, key) = envelope("the real body", "key-old");
        let row = Message {
            id: "unsupported-old".into(),
            chat: PEER.into(),
            sender: PEER.into(),
            sender_name: Some("Sam".into()),
            from_me: false,
            timestamp: AT,
            history_order: None,
            content: Content::Unsupported {
                what: "message".into(),
            },
            status: Delivery::None,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        };
        worker.store_message(row, Some(raw.encode_to_vec()), None);

        worker.scheduled_revealed(&reveal("key-old", &key, Some(AT as u64 + 60)));

        let rows = worker.archive.messages(PEER, None, 50).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "unsupported-old");
        assert_eq!(rows[0].content, Content::text("the real body"));
    }

    /// Deleting a chat takes the envelopes it waited on, and a privacy id
    /// mapping moves them to the phone-number chat.
    #[test]
    fn chat_deletion_and_privacy_mapping_settle_the_pending_rows() {
        let (mut worker, _events, _, _) = worker();
        let (raw, _key) = envelope("gone with the chat", "key-deleted");
        worker.ingest(&Arc::new(raw), &info("scheduled-deleted", AT));
        worker.archive.delete_chat(PEER).unwrap();
        assert!(
            worker
                .archive
                .scheduled_envelope(PEER, "scheduled-deleted")
                .unwrap()
                .is_none()
        );

        let lid = "9@lid";
        let phone = "1@s.whatsapp.net";
        worker.archive.ensure_chat(lid, "Ada").unwrap();
        let (raw, key) = envelope("moved", "key-moved");
        let mut pending = info("scheduled-moved", AT);
        pending.source.chat = lid.parse().unwrap();
        pending.source.sender = lid.parse().unwrap();
        worker.ingest(&Arc::new(raw), &pending);
        assert!(
            worker
                .archive
                .scheduled_envelope(lid, "scheduled-moved")
                .unwrap()
                .is_some()
        );

        worker.archive.put_lid("9", "1").unwrap();

        assert!(
            worker
                .archive
                .scheduled_envelope(lid, "scheduled-moved")
                .unwrap()
                .is_none(),
            "nothing is left under the privacy id"
        );
        assert!(
            worker
                .archive
                .scheduled_envelope(phone, "scheduled-moved")
                .unwrap()
                .is_some(),
            "the envelope moved with the chat"
        );
        let revealed = ScheduledMessageRevealed::builder()
            .reveal_key_id("key-moved".into())
            .reveal_key(key)
            .maybe_chat(Some(phone.parse().unwrap()))
            .maybe_scheduled_at(Some(AT as u64))
            .build();
        worker.scheduled_revealed(&revealed);
        let rows = worker.archive.messages(phone, None, 50).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].content, Content::text("moved"));
    }
}
