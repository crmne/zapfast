//! Scheduled messages kept out of the chat until WhatsApp posts them.
//!
//! A scheduled message arrives as an encrypted envelope (a
//! `conditional_reveal_message` of type `SCHEDULED_MESSAGE`), and the
//! notification that follows carries the key that opens it. Neither is a
//! message of its own: the envelope waits here, off the chat, and is filed
//! under the id it came with when the reveal opens it.
//!
//! A reveal can arrive before the envelope an offline catch-up has not
//! delivered yet, so its key waits here too. `scheduled_reveals` records the
//! reveal key ids WhatsApp has revealed or posted, and whether the message has
//! been filed since, which keeps a repeated notification, or a redelivery of
//! the envelope, from showing it twice.

use super::{Archive, Result};
use rusqlite::{OptionalExtension, params};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS scheduled_messages (
    chat TEXT NOT NULL, id TEXT NOT NULL, reveal_key_id TEXT NOT NULL,
    sender TEXT NOT NULL, from_me INTEGER NOT NULL, timestamp INTEGER NOT NULL,
    scheduled_at INTEGER NOT NULL DEFAULT 0, sender_name TEXT, raw BLOB NOT NULL,
    PRIMARY KEY (chat, id)
);
CREATE INDEX IF NOT EXISTS scheduled_messages_by_key
    ON scheduled_messages (reveal_key_id);
CREATE TABLE IF NOT EXISTS scheduled_keys (
    reveal_key_id TEXT PRIMARY KEY, chat TEXT,
    scheduled_at INTEGER NOT NULL DEFAULT 0, key BLOB NOT NULL
);
CREATE TABLE IF NOT EXISTS scheduled_reveals (
    reveal_key_id TEXT PRIMARY KEY, filed INTEGER NOT NULL DEFAULT 0
);
CREATE TRIGGER IF NOT EXISTS delete_scheduled_messages AFTER DELETE ON messages BEGIN
    DELETE FROM scheduled_messages WHERE chat = OLD.chat AND id = OLD.id;
END;
";

/// One envelope waiting for the reveal that opens it. Its contents are never
/// shown, counted, or notified before then.
pub struct ScheduledEnvelope {
    pub chat: String,
    pub id: String,
    pub reveal_key_id: String,
    pub sender: String,
    pub from_me: bool,
    pub timestamp: i64,
    /// Unix seconds it is meant to be posted, `0` when it did not say.
    pub scheduled_at: i64,
    pub sender_name: Option<String>,
    /// The envelope's own protobuf, kept to open it later.
    pub raw: Vec<u8>,
}

/// A message row an older build showed as unsupported, with what its reveal
/// needs to file the real message in its place.
pub struct UnsupportedRow {
    pub id: String,
    pub sender: String,
    pub from_me: bool,
    /// The row's raw protobuf, which may be a scheduled envelope.
    pub raw: Vec<u8>,
}

/// The key of a reveal whose envelope has not arrived yet, or of one of our
/// own messages the phone has not posted yet.
pub struct ScheduledKey {
    pub reveal_key_id: String,
    pub chat: Option<String>,
    /// Unix seconds the phone means to post it, `0` when the notification
    /// named no time.
    pub scheduled_at: i64,
    pub key: Vec<u8>,
}

impl Archive {
    /// Keeps an envelope off the chat until its reveal opens it. A redelivery
    /// replaces the row it repeats.
    pub fn save_scheduled_envelope(&self, envelope: &ScheduledEnvelope) -> Result<()> {
        self.connection.execute(
            "INSERT INTO scheduled_messages
                (chat, id, reveal_key_id, sender, from_me, timestamp, sender_name, raw,
                 scheduled_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(chat, id) DO UPDATE SET
                reveal_key_id = excluded.reveal_key_id,
                sender = excluded.sender,
                from_me = excluded.from_me,
                timestamp = excluded.timestamp,
                sender_name = COALESCE(excluded.sender_name, scheduled_messages.sender_name),
                raw = excluded.raw,
                scheduled_at = CASE WHEN excluded.scheduled_at > 0
                    THEN excluded.scheduled_at ELSE scheduled_messages.scheduled_at END",
            params![
                envelope.chat,
                envelope.id,
                envelope.reveal_key_id,
                envelope.sender,
                envelope.from_me,
                envelope.timestamp,
                envelope.sender_name,
                envelope.raw,
                envelope.scheduled_at,
            ],
        )?;
        Ok(())
    }

    /// The envelope waiting under this chat and message id.
    pub fn scheduled_envelope(&self, chat: &str, id: &str) -> Result<Option<ScheduledEnvelope>> {
        self.connection
            .query_row(
                "SELECT chat, id, reveal_key_id, sender, from_me, timestamp, sender_name, raw,
                        scheduled_at
                 FROM scheduled_messages WHERE chat = ?1 AND id = ?2",
                params![chat, id],
                envelope_row,
            )
            .optional()
    }

    /// Every envelope waiting for this reveal key id.
    pub fn scheduled_envelopes_for(&self, reveal_key_id: &str) -> Result<Vec<ScheduledEnvelope>> {
        let mut statement = self.connection.prepare(
            "SELECT chat, id, reveal_key_id, sender, from_me, timestamp, sender_name, raw,
                    scheduled_at
             FROM scheduled_messages WHERE reveal_key_id = ?1",
        )?;
        let rows = statement.query_map(params![reveal_key_id], envelope_row)?;
        rows.collect()
    }

    /// Drops the envelope, once its message was filed or WhatsApp cancelled it.
    pub fn delete_scheduled_envelope(&self, chat: &str, id: &str) -> Result<()> {
        self.connection.execute(
            "DELETE FROM scheduled_messages WHERE chat = ?1 AND id = ?2",
            params![chat, id],
        )?;
        Ok(())
    }

    /// Remembers a reveal key until the envelope it opens arrives, or, for one
    /// of our own, until the phone posts it.
    pub fn save_scheduled_key(&self, key: &ScheduledKey) -> Result<()> {
        self.connection.execute(
            "INSERT INTO scheduled_keys (reveal_key_id, chat, scheduled_at, key)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(reveal_key_id) DO UPDATE SET
                chat = COALESCE(scheduled_keys.chat, excluded.chat),
                scheduled_at = CASE WHEN excluded.scheduled_at > 0
                    THEN excluded.scheduled_at ELSE scheduled_keys.scheduled_at END,
                key = excluded.key",
            params![key.reveal_key_id, key.chat, key.scheduled_at, key.key],
        )?;
        Ok(())
    }

    /// The key held for this reveal key id, if any.
    pub fn scheduled_key(&self, reveal_key_id: &str) -> Result<Option<ScheduledKey>> {
        self.connection
            .query_row(
                "SELECT reveal_key_id, chat, scheduled_at, key FROM scheduled_keys
                 WHERE reveal_key_id = ?1",
                params![reveal_key_id],
                |row| {
                    Ok(ScheduledKey {
                        reveal_key_id: row.get(0)?,
                        chat: row.get(1)?,
                        scheduled_at: row.get(2)?,
                        key: row.get(3)?,
                    })
                },
            )
            .optional()
    }

    /// Forgets a key once it opened its envelope, so no secret outlives the
    /// message it was for.
    pub fn delete_scheduled_key(&self, reveal_key_id: &str) -> Result<()> {
        self.connection.execute(
            "DELETE FROM scheduled_keys WHERE reveal_key_id = ?1",
            params![reveal_key_id],
        )?;
        Ok(())
    }

    /// Records that WhatsApp revealed or posted the message, so its envelope
    /// may be opened, now or when it arrives. The reveal key id is no secret.
    pub fn mark_scheduled_revealed(&self, reveal_key_id: &str) -> Result<()> {
        self.connection.execute(
            "INSERT OR IGNORE INTO scheduled_reveals (reveal_key_id) VALUES (?1)",
            params![reveal_key_id],
        )?;
        Ok(())
    }

    /// Records that the message was filed, so a repeated notification or a
    /// redelivery of its envelope adds nothing.
    pub fn mark_scheduled_filed(&self, reveal_key_id: &str) -> Result<()> {
        self.connection.execute(
            "INSERT INTO scheduled_reveals (reveal_key_id, filed) VALUES (?1, 1)
             ON CONFLICT(reveal_key_id) DO UPDATE SET filed = 1",
            params![reveal_key_id],
        )?;
        Ok(())
    }

    /// Whether the message behind this reveal key id was filed.
    pub fn scheduled_filed(&self, reveal_key_id: &str) -> Result<bool> {
        self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM scheduled_reveals WHERE reveal_key_id = ?1 AND filed)",
            params![reveal_key_id],
            |row| row.get(0),
        )
    }

    /// Whether WhatsApp revealed or posted the message behind this key id.
    pub fn scheduled_revealed(&self, reveal_key_id: &str) -> Result<bool> {
        self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM scheduled_reveals WHERE reveal_key_id = ?1)",
            params![reveal_key_id],
            |row| row.get(0),
        )
    }

    /// The rows an older build showed as unsupported: one of them may be an
    /// envelope a reveal can still open (#1614).
    pub fn unsupported_messages(&self, chat: &str) -> Result<Vec<UnsupportedRow>> {
        let mut statement = self.connection.prepare(
            "SELECT id, sender, from_me, raw FROM messages WHERE chat = ?1 AND raw IS NOT NULL
             AND json_extract(content, '$.kind') = 'unsupported'",
        )?;
        let rows = statement.query_map(params![chat], |row| {
            Ok(UnsupportedRow {
                id: row.get(0)?,
                sender: row.get(1)?,
                from_me: row.get::<_, i64>(2)? != 0,
                raw: row.get(3)?,
            })
        })?;
        rows.collect()
    }
}

fn envelope_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ScheduledEnvelope> {
    Ok(ScheduledEnvelope {
        chat: row.get(0)?,
        id: row.get(1)?,
        reveal_key_id: row.get(2)?,
        sender: row.get(3)?,
        from_me: row.get::<_, i64>(4)? != 0,
        timestamp: row.get(5)?,
        sender_name: row.get(6)?,
        raw: row.get(7)?,
        scheduled_at: row.get(8)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn envelope(id: &str) -> ScheduledEnvelope {
        ScheduledEnvelope {
            chat: "1@s.whatsapp.net".into(),
            id: id.into(),
            reveal_key_id: "key-1".into(),
            sender: "1@s.whatsapp.net".into(),
            from_me: false,
            timestamp: 100,
            scheduled_at: 200,
            sender_name: Some("Ada".into()),
            raw: vec![1, 2, 3],
        }
    }

    fn key() -> ScheduledKey {
        ScheduledKey {
            reveal_key_id: "key-1".into(),
            chat: Some("1@s.whatsapp.net".into()),
            scheduled_at: 200,
            key: vec![7; 32],
        }
    }

    #[test]
    fn an_envelope_waits_under_its_chat_and_id_until_it_is_settled() {
        let archive = Archive::in_memory().unwrap();
        archive
            .save_scheduled_envelope(&envelope("pending"))
            .unwrap();
        let waiting = archive
            .scheduled_envelope("1@s.whatsapp.net", "pending")
            .unwrap()
            .expect("waiting");
        assert_eq!(waiting.sender_name.as_deref(), Some("Ada"));
        assert_eq!(waiting.raw, [1, 2, 3]);
        assert!(!archive.scheduled_revealed("key-1").unwrap());
        assert_eq!(archive.scheduled_envelopes_for("key-1").unwrap().len(), 1);

        archive
            .delete_scheduled_envelope("1@s.whatsapp.net", "pending")
            .unwrap();
        assert!(
            archive
                .scheduled_envelope("1@s.whatsapp.net", "pending")
                .unwrap()
                .is_none()
        );
        archive.mark_scheduled_revealed("key-1").unwrap();
        assert!(archive.scheduled_revealed("key-1").unwrap());
        assert!(!archive.scheduled_filed("key-1").unwrap());
        archive.mark_scheduled_filed("key-1").unwrap();
        assert!(archive.scheduled_filed("key-1").unwrap());
    }

    #[test]
    fn a_deleted_message_takes_its_pending_envelope_with_it() {
        let archive = Archive::in_memory().unwrap();
        let chat = "1@s.whatsapp.net";
        archive
            .insert_message(
                &super::super::tests::message(chat, "pending", 100, false),
                None,
            )
            .unwrap();
        archive
            .save_scheduled_envelope(&envelope("pending"))
            .unwrap();
        archive.delete_message(chat, "pending").unwrap();
        assert!(
            archive
                .scheduled_envelope(chat, "pending")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn the_key_and_its_reveal_survive_an_encrypted_restart() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("archive.db");
        {
            let archive = Archive::open_with_key(&path, &[42; 32]).unwrap();
            archive
                .save_scheduled_envelope(&envelope("pending"))
                .unwrap();
            archive.save_scheduled_key(&key()).unwrap();
        }
        let archive = Archive::open_with_key(&path, &[42; 32]).unwrap();
        let kept = archive.scheduled_key("key-1").unwrap().expect("key");
        assert_eq!(kept.key, vec![7; 32]);
        assert_eq!(kept.scheduled_at, 200);
        assert_eq!(
            archive.scheduled_envelopes_for("key-1").unwrap().len(),
            1,
            "the envelope survives the restart"
        );
        // Clearing the archive, as unlinking does, leaves none of it.
        archive.clear().unwrap();
        assert!(archive.scheduled_key("key-1").unwrap().is_none());
        assert!(archive.scheduled_envelopes_for("key-1").unwrap().is_empty());
        assert!(!archive.scheduled_revealed("key-1").unwrap());
    }
}
