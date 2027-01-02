//! Messages pinned in a chat for everyone, kept in the encrypted archive.
//!
//! A pin is written here only after WhatsApp confirms it, so the archive never
//! claims something the server refused. Incoming `pin_in_chat_message` rows
//! from others land here at once. WhatsApp keeps at most three active pins
//! per chat; this table stores that cap and drops expired rows on read.

use std::collections::HashSet;

use rusqlite::{OptionalExtension, params};

use super::{Archive, Result};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS message_pins (
    chat TEXT NOT NULL,
    id TEXT NOT NULL,
    pinned INTEGER NOT NULL,
    pinned_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    by_me INTEGER NOT NULL DEFAULT 0,
    sender TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (chat, id)
);
CREATE INDEX IF NOT EXISTS message_pins_by_chat ON message_pins (chat, pinned_at);
";

/// Active pins one chat may keep, matching WhatsApp.
pub const MAX_ACTIVE: usize = 3;

/// Sets a pin row that ends because its message was cleared. The row stays,
/// with nothing but the message's id and the time, as an unpin made just after
/// the pin: a replay of the pin cannot bring it back without its message, and
/// one made since, as someone whose chat was not cleared can, still counts.
/// See [`Pinner::after`] for how long that is.
pub(super) const END_CLEARED: &str = "pinned = 0, expires_at = 0, sender = '', by_me = 0,
    pinned_at = pinned_at + CASE WHEN pinned = 0 THEN 0 WHEN by_me THEN 60 ELSE 1 END";

/// Holds for the pins of the chat `?1` made before it was last cleared or
/// deleted, and for all of them where no clear is on record.
/// Ours are dated by this computer, whose clock may be ahead of the phone's.
pub(super) const MADE_BEFORE_CLEAR: &str = "pinned_at - CASE WHEN by_me THEN 60 ELSE 0 END
    <= COALESCE((SELECT removed_at FROM chat_removals WHERE chat = ?1), 9223372036854775807)";

/// Who pinned a message, for the notice the chat shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pinner {
    /// Whether this account made the pin.
    pub by_me: bool,
    /// Who made it, when it was someone else.
    pub sender: String,
}

impl Pinner {
    /// This account, which is who pins from this window.
    pub fn here() -> Self {
        Self {
            by_me: true,
            sender: String::new(),
        }
    }

    /// The time of an unpin that outlasts every replay of the pin they made
    /// at `at`. Ours is dated by this computer, and comes back with the
    /// server's time, a little later.
    pub fn after(&self, at: i64) -> i64 {
        at.saturating_add(if self.by_me { 60 } else { 1 })
    }
}

/// One pinned message, as the line under the chat header shows it.
#[derive(Clone, Debug)]
pub struct Pinned {
    pub chat: String,
    pub id: String,
    pub pinned_at: i64,
    pub expires_at: i64,
    /// Whether the message is on this computer. A chat can pin one that never
    /// reached it, such as one from before it was linked.
    pub stored: bool,
    /// The message's own words, whole, for the line under the header. Empty
    /// for a message that is not stored.
    pub text: String,
    /// Whether `text` starts with a content label such as "Photo", which the
    /// line shows in the reader's language.
    pub labelled: bool,
    pub from_me: bool,
    pub sent_at: i64,
    /// Who made the pin, for the notice in the chat.
    pub pinner: Pinner,
}

impl Archive {
    /// Whether this chat already holds the WhatsApp pin cap, counting the
    /// pins still being sent.
    pub fn pin_full<'a>(
        &self,
        chat: &str,
        id: &str,
        now: i64,
        sending: impl IntoIterator<Item = &'a str>,
    ) -> Result<bool> {
        let mut ids = self.pinned_ids(chat, now)?;
        ids.extend(sending.into_iter().map(str::to_owned));
        Ok(!ids.contains(id) && ids.len() >= MAX_ACTIVE)
    }

    /// Records a pin or an unpin at `at`.
    ///
    /// An older event loses to the time already stored, so a replay or a
    /// response that finished late cannot put a pin back. The row stays after
    /// an unpin so that time is not forgotten. A message that is gone, deleted
    /// here or revoked for everyone, takes no pin at all: its row went with
    /// it, and a replayed pin would otherwise come back and hold one of the
    /// chat's three slots with nothing to show for it. The same goes for a pin
    /// made before its chat was cleared, whose message went with the clear.
    pub fn set_pin(
        &self,
        chat: &str,
        id: &str,
        pinned: bool,
        at: i64,
        expires_at: i64,
        by: &Pinner,
    ) -> Result<bool> {
        if pinned && self.message_gone(chat, id)? {
            return Ok(false);
        }
        if pinned
            && self
                .removal_point(chat)?
                .is_some_and(|through| at <= through)
            && self.message(chat, id)?.is_none()
        {
            return Ok(false);
        }
        let changed = self.connection.execute(
            "INSERT INTO message_pins (chat, id, pinned, pinned_at, expires_at, by_me, sender)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(chat, id) DO UPDATE SET
                pinned = excluded.pinned,
                pinned_at = excluded.pinned_at,
                expires_at = excluded.expires_at,
                by_me = excluded.by_me,
                sender = excluded.sender
             WHERE excluded.pinned_at >= message_pins.pinned_at",
            params![chat, id, pinned, at, expires_at, by.by_me, by.sender],
        )?;
        Ok(changed > 0)
    }

    /// Marks a message as pinned here, until `expires_at`.
    pub fn pin(&self, chat: &str, id: &str, at: i64, expires_at: i64) -> Result<bool> {
        self.set_pin(chat, id, true, at, expires_at, &Pinner::here())
    }

    /// Marks a message as pinned by someone else, whose notice names them.
    pub fn pin_from(
        &self,
        chat: &str,
        id: &str,
        at: i64,
        expires_at: i64,
        by: &Pinner,
    ) -> Result<bool> {
        self.set_pin(chat, id, true, at, expires_at, by)
    }

    /// Remembers an unpin at `at` without deleting the row.
    pub fn unpin(&self, chat: &str, id: &str, at: i64) -> Result<bool> {
        self.set_pin(chat, id, false, at, 0, &Pinner::here())
    }

    /// Whether a message is pinned. Asked for each message that is stored, so
    /// it reads nothing but the pin.
    pub fn is_pinned(&self, chat: &str, id: &str) -> Result<bool> {
        self.connection
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM message_pins
                 WHERE chat = ?1 AND id = ?2 AND pinned = 1)",
            )?
            .query_row(params![chat, id], |row| row.get(0))
    }

    /// The time of a pin or an unpin made here at `now`. Others carry the
    /// server's time. Where this computer's clock is behind it, ours still
    /// comes after the last one known, and a replay of that one stays before.
    /// Nothing comes after the end of a message that was deleted for everyone.
    pub fn next_pin_time(&self, chat: &str, id: &str, now: i64) -> Result<i64> {
        let last: Option<i64> = self
            .connection
            .query_row(
                "SELECT pinned_at FROM message_pins
                 WHERE chat = ?1 AND id = ?2 AND pinned_at < ?3",
                params![chat, id, i64::MAX],
                |row| row.get(0),
            )
            .optional()?;
        Ok(last.map_or(now, |last| now.max(last.saturating_add(1))))
    }

    /// When the pin made at `at` ends, for one that comes again without saying
    /// how long it lasts. Ours comes back with the server's time.
    pub fn pin_expiry(&self, chat: &str, id: &str, at: i64) -> Result<Option<i64>> {
        self.connection
            .query_row(
                "SELECT expires_at FROM message_pins
                 WHERE chat = ?1 AND id = ?2 AND pinned = 1 AND expires_at > ?3
                   AND ABS(pinned_at - ?3) <= CASE WHEN by_me THEN 60 ELSE 0 END",
                params![chat, id, at],
                |row| row.get(0),
            )
            .optional()
    }

    /// The chats with a pin made by `sender`.
    pub fn chats_pinned_by(&self, sender: &str) -> Result<Vec<String>> {
        let mut statement = self
            .connection
            .prepare("SELECT DISTINCT chat FROM message_pins WHERE sender = ?1 AND pinned = 1")?;
        statement.query_map([sender], |row| row.get(0))?.collect()
    }

    /// Ends the pin of a message found to be from before its chat was cleared.
    /// One made since stays: someone whose chat was not cleared can pin it.
    pub fn end_cleared_pin(&self, chat: &str, id: &str) -> Result<bool> {
        let changed = self.connection.execute(
            &format!(
                "UPDATE message_pins SET {END_CLEARED}
                 WHERE chat = ?1 AND id = ?2 AND pinned = 1 AND {MADE_BEFORE_CLEAR}"
            ),
            params![chat, id],
        )?;
        Ok(changed > 0)
    }

    /// Whether a pin made by `by` at `at` is from before its chat was last
    /// cleared, as `MADE_BEFORE_CLEAR` has it for the pins stored here.
    pub fn made_before_clear(&self, chat: &str, at: i64, by: &Pinner) -> Result<bool> {
        let removed_at: Option<Option<i64>> = self
            .connection
            .query_row(
                "SELECT removed_at FROM chat_removals WHERE chat = ?1",
                params![chat],
                |row| row.get(0),
            )
            .optional()?;
        let at = at.saturating_sub(if by.by_me { 60 } else { 0 });
        Ok(removed_at.is_some_and(|removed_at| removed_at.is_none_or(|removed| at <= removed)))
    }

    /// Forgets a message's pin, for a message that is gone.
    pub fn delete_pin(&self, chat: &str, id: &str) -> Result<()> {
        self.connection.execute(
            "DELETE FROM message_pins WHERE chat = ?1 AND id = ?2",
            params![chat, id],
        )?;
        Ok(())
    }

    /// Whether a message can no longer carry a pin or a clip: the archive
    /// keeps a deletion barrier for it, or it was revoked for everyone.
    pub(super) fn message_gone(&self, chat: &str, id: &str) -> Result<bool> {
        if self.message_removed(chat, id)? {
            return Ok(true);
        }
        Ok(self
            .message(chat, id)?
            .is_some_and(|message| matches!(message.content, crate::model::Content::Revoked)))
    }

    /// The ids of [`Self::chat_pins`], so the cap counts the very pins the
    /// line under the header shows.
    pub fn pinned_ids(&self, chat: &str, now: i64) -> Result<HashSet<String>> {
        let pins = self.chat_pins(chat, now)?;
        Ok(pins.into_iter().map(|pin| pin.id).collect())
    }

    /// Active pins of one chat, newest first, at most three. A message that
    /// never got here keeps its pin, without its words. One that is gone does
    /// not, even where an older archive still holds the row: it was deleted,
    /// or its chat was cleared after the pin.
    pub fn chat_pins(&self, chat: &str, now: i64) -> Result<Vec<Pinned>> {
        let mut statement = self.connection.prepare(
            "SELECT p.chat, p.id, p.pinned_at, p.expires_at, m.content, m.from_me, m.timestamp,
                    p.by_me, p.sender
             FROM message_pins p LEFT JOIN messages m ON m.chat = p.chat AND m.id = p.id
             WHERE p.chat = ?1 AND p.pinned = 1 AND p.expires_at > ?2
               AND (m.id IS NOT NULL OR p.pinned_at >
                    COALESCE((SELECT through FROM chat_removals WHERE chat = p.chat), 0))
             ORDER BY p.pinned_at DESC, p.rowid DESC",
        )?;
        let rows = statement.query_map(params![chat, now], |row| {
            let content = row.get::<_, Option<String>>(4)?.map(|raw| {
                serde_json::from_str(&raw).unwrap_or(crate::model::Content::Unsupported {
                    what: "pinned".to_owned(),
                })
            });
            Ok(Pinned {
                chat: row.get(0)?,
                id: row.get(1)?,
                pinned_at: row.get(2)?,
                expires_at: row.get(3)?,
                stored: content.is_some(),
                labelled: content
                    .as_ref()
                    .is_some_and(crate::model::Content::labelled),
                // The whole body: a pin row shows every line of the message.
                text: content.map_or_else(String::new, |content| content.full_summary()),
                from_me: row.get::<_, Option<bool>>(5)?.unwrap_or_default(),
                sent_at: row.get::<_, Option<i64>>(6)?.unwrap_or_default(),
                pinner: Pinner {
                    by_me: row.get(7)?,
                    sender: row.get(8)?,
                },
            })
        })?;
        let mut list = Vec::new();
        for row in rows {
            let pin = row?;
            if !self.message_gone(chat, &pin.id)? {
                list.push(pin);
                if list.len() == MAX_ACTIVE {
                    break;
                }
            }
        }
        Ok(list)
    }
}
