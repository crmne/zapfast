//! Call entries: the calls of a chat as messages of their own kind, which is
//! how WhatsApp files them too. They come from the phone's call-log messages
//! in history and from the call records ZapFast files (the phone's call log
//! and the calls it took part in, under ids that start with
//! [`crate::model::CALL_ENTRY_PREFIX`]).

use super::{Archive, Batch, Result, params};
use crate::model::{CALL_ENTRY_PREFIX, CALL_ENTRY_WINDOW, Content, Message};

/// How many entries the Calls page lists.
pub const CALL_LOG_LIMIT: usize = 500;

const CALL_LOG_CLEARED_THROUGH: &str = "call_log_cleared_through";
// Older versions also clear this metadata when unlinking an account.
const CALL_REMOVALS_LINK: &str = "call_removals_current_link";

/// Only a shared call id proves that two entries are the same call. Nearby
/// calls are useful for display deduplication, not for deciding what to hide.
fn paired_call_key(id: &str) -> String {
    if let Some(call_id) = id.strip_prefix(CALL_ENTRY_PREFIX) {
        call_id.to_owned()
    } else {
        format!("{CALL_ENTRY_PREFIX}{id}")
    }
}

impl Archive {
    /// Whether the chat already has an entry for a call placed by the same
    /// side around `timestamp`, other than `except`: the phone's own message
    /// for a call this side recorded, or the other way round.
    pub fn call_entry_near(
        &self,
        chat: &str,
        timestamp: i64,
        from_me: bool,
        except: &str,
        backfill: bool,
    ) -> Result<bool> {
        let include_cleared = self.is_backfill_before_clear(timestamp, backfill)?;
        self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM messages AS m
             WHERE m.chat = ?1 AND m.from_me = ?2 AND m.id <> ?3
             AND json_extract(m.content, '$.kind') = 'call'
             AND m.timestamp BETWEEN ?4 - ?5 AND ?4 + ?5
             AND (?6 OR m.id = ?7 OR NOT EXISTS (
                 SELECT 1 FROM cleared_calls AS c WHERE c.chat = m.chat AND c.id = m.id
             )))",
            params![
                chat,
                from_me,
                except,
                timestamp,
                CALL_ENTRY_WINDOW,
                include_cleared,
                paired_call_key(except)
            ],
            |row| row.get(0),
        )
    }

    /// ZapFast's own entries for a call the phone has now filed itself: the
    /// same side's local entries around `timestamp`. If either entry was
    /// cleared, retire it only on an exact call-id match.
    pub fn local_call_twins(
        &self,
        chat: &str,
        timestamp: i64,
        from_me: bool,
        replacement: &str,
    ) -> Result<Vec<String>> {
        let mut statement = self.connection.prepare(
            "SELECT m.id FROM messages AS m
             WHERE m.chat = ?1 AND m.from_me = ?2 AND substr(m.id, 1, length(?3)) = ?3
             AND json_extract(m.content, '$.kind') = 'call'
             AND (m.id = ?7 OR (
                 m.timestamp BETWEEN ?4 - ?5 AND ?4 + ?5
                 AND (?8 IS NULL OR (m.timestamp < ?8) = (?4 < ?8))
                 AND NOT EXISTS (
                     SELECT 1 FROM cleared_calls AS c
                     WHERE c.chat = m.chat AND c.id IN (m.id, ?6)
                 )
             ))",
        )?;
        let ids = statement.query_map(
            params![
                chat,
                from_me,
                crate::model::CALL_ENTRY_PREFIX,
                timestamp,
                CALL_ENTRY_WINDOW,
                replacement,
                paired_call_key(replacement),
                self.call_log_cleared_through()?
            ],
            |row| row.get(0),
        )?;
        ids.collect()
    }

    /// The other chats that hold the call entry `id`, and whether each has it
    /// as a group call.
    pub fn call_entry_elsewhere(&self, id: &str, chat: &str) -> Result<Vec<(String, bool)>> {
        let mut statement = self.connection.prepare(
            "SELECT chat, COALESCE(json_extract(content, '$.group'), 0) FROM messages
             WHERE json_extract(content, '$.kind') = 'call' AND id = ?1 AND chat <> ?2",
        )?;
        let chats = statement.query_map(params![id, chat], |row| Ok((row.get(0)?, row.get(1)?)))?;
        chats.collect()
    }

    /// Remembers that the call entry `id` belongs to `group`, a deleted group
    /// it is not filed in, as if it had been deleted there. An entry the
    /// group does have stays.
    pub fn remember_unfiled_group_call(&self, group: &str, id: &str) -> Result<()> {
        self.connection.execute(
            "INSERT INTO message_removals (account, chat, id)
             SELECT COALESCE((SELECT value FROM meta WHERE key = 'me_pn'), ''), ?1, ?2
             WHERE NOT EXISTS (SELECT 1 FROM messages WHERE chat = ?1 AND id = ?2)
             ON CONFLICT(chat, id) DO UPDATE SET account = excluded.account",
            params![group, id],
        )?;
        Ok(())
    }

    /// Whether the call entry `id` was deleted from a group, or never filed
    /// there because the group was deleted.
    pub fn group_call_removed(&self, id: &str) -> Result<bool> {
        self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM message_removals WHERE id = ?1 AND chat LIKE '%@g.us'
                AND account = COALESCE((SELECT value FROM meta WHERE key = 'me_pn'), ''))",
            params![id],
            |row| row.get(0),
        )
    }

    /// A call entry moves from chat `from` to chat `to`: cleared from the
    /// Calls page there, it stays cleared here.
    pub fn keep_call_cleared(&self, id: &str, from: &str, to: &str) -> Result<()> {
        let transaction = Batch::begin(&self.connection)?;
        transaction.execute(
            "INSERT OR IGNORE INTO cleared_calls (chat, id)
             SELECT ?3, id FROM cleared_calls WHERE chat = ?2 AND id = ?1",
            params![id, from, to],
        )?;
        transaction.execute(
            "INSERT OR IGNORE INTO hidden_call_entries (chat, id)
             SELECT ?4, id FROM hidden_call_entries
             WHERE chat = ?3 AND id IN (?1, ?2)",
            params![id, paired_call_key(id), from, to],
        )?;
        transaction.commit()
    }

    /// The ids of ZapFast's own call entries in one chat.
    pub fn local_call_entries(&self, chat: &str) -> Result<Vec<String>> {
        let mut statement = self.connection.prepare(
            "SELECT id FROM messages
             WHERE chat = ?1 AND substr(id, 1, length(?2)) = ?2
             AND json_extract(content, '$.kind') = 'call'",
        )?;
        let ids = statement.query_map(params![chat, crate::model::CALL_ENTRY_PREFIX], |row| {
            row.get(0)
        })?;
        ids.collect()
    }

    fn call_log_cleared_through(&self) -> Result<Option<i64>> {
        Ok(self
            .meta(CALL_LOG_CLEARED_THROUGH)?
            .and_then(|value| value.parse().ok()))
    }

    fn is_backfill_before_clear(&self, timestamp: i64, backfill: bool) -> Result<bool> {
        Ok(backfill
            && self
                .call_log_cleared_through()?
                .is_some_and(|cleared| timestamp < cleared))
    }

    /// An absent device store means this is a fresh phone link. A previous
    /// logout's archive wipe may have failed; never inherit its Calls choices.
    pub(crate) fn reset_call_log_state(&self) -> Result<()> {
        let transaction = Batch::begin(&self.connection)?;
        transaction.execute("DELETE FROM cleared_calls", [])?;
        transaction.execute("DELETE FROM hidden_call_entries", [])?;
        transaction.execute(
            "DELETE FROM meta WHERE key = ?1",
            [CALL_LOG_CLEARED_THROUGH],
        )?;
        transaction.commit()
    }

    /// Snapshot all stored call keys, including calls whose phone timestamp is
    /// ahead of this desktop. The clock is only a hint for later history imports.
    pub fn clear_call_log(&self, timestamp: i64) -> Result<()> {
        let transaction = Batch::begin(&self.connection)?;
        transaction.execute(
            "INSERT OR IGNORE INTO cleared_calls (chat, id)
             SELECT chat, id FROM messages WHERE json_extract(content, '$.kind') = 'call'",
            [],
        )?;
        if self
            .call_log_cleared_through()?
            .is_none_or(|cleared| cleared < timestamp)
        {
            self.set_meta(CALL_LOG_CLEARED_THROUGH, &timestamp.to_string())?;
        }
        transaction.commit()
    }

    /// Store a call and its cleared state together, including inside an
    /// existing history batch. Use time only for previously unseen backfill;
    /// a live call can have a phone clock behind the desktop.
    pub(crate) fn insert_with_call_log_state(
        &self,
        message: &Message,
        raw: Option<&[u8]>,
        backfill: bool,
    ) -> Result<()> {
        if !matches!(message.content, Content::Call { .. }) {
            return self.insert_message(message, raw);
        }
        let transaction = Batch::begin(&self.connection)?;
        let paired = paired_call_key(&message.id);
        if self.is_backfill_before_clear(message.timestamp, backfill)? {
            transaction.execute(
                "INSERT OR IGNORE INTO cleared_calls (chat, id)
                 SELECT ?1, ?2 WHERE NOT EXISTS (
                     SELECT 1 FROM messages WHERE chat = ?1 AND id IN (?2, ?3)
                 )",
                params![message.chat, message.id, paired],
            )?;
        }
        self.insert_message(message, raw)?;
        transaction.execute(
            "INSERT OR IGNORE INTO cleared_calls (chat, id)
             SELECT chat, ?2 FROM cleared_calls WHERE chat = ?1 AND id = ?3",
            params![message.chat, message.id, paired],
        )?;
        transaction.commit()
    }

    /// Reset removals if an older version wiped the link's archive metadata.
    pub(crate) fn reconcile_call_removals(&self) -> Result<()> {
        if self.meta(CALL_REMOVALS_LINK)?.is_some() {
            return Ok(());
        }
        let transaction = Batch::begin(&self.connection)?;
        transaction.execute("DELETE FROM hidden_call_entries", [])?;
        self.set_meta(CALL_REMOVALS_LINK, "1")?;
        transaction.commit()
    }

    /// Hide one exact call and return the updated list as a single operation.
    /// If neither spelling of that call ID exists, leave the list unchanged.
    pub(crate) fn remove_call_log_entry(
        &self,
        chat: &str,
        id: &str,
    ) -> Result<Option<Vec<Message>>> {
        let transaction = Batch::begin(&self.connection)?;
        let paired = paired_call_key(id);
        let exists: bool = transaction.query_row(
            "SELECT EXISTS (
                 SELECT 1 FROM messages WHERE chat = ?1 AND id IN (?2, ?3)
                 AND json_extract(content, '$.kind') = 'call'
             )",
            params![chat, id, paired],
            |row| row.get(0),
        )?;
        if !exists {
            return Ok(None);
        }
        self.reconcile_call_removals()?;
        transaction.execute(
            "INSERT OR IGNORE INTO hidden_call_entries (chat, id) VALUES (?1, ?2), (?1, ?3)",
            params![chat, id, paired],
        )?;
        let entries = self.call_log(CALL_LOG_LIMIT)?;
        transaction.commit()?;
        Ok(Some(entries))
    }

    /// The account's visible call entries, newest first.
    pub fn call_log(&self, limit: usize) -> Result<Vec<Message>> {
        let mut statement = self.connection.prepare(
            "SELECT m.chat, m.id FROM messages AS m
             WHERE json_extract(m.content, '$.kind') = 'call'
             AND NOT EXISTS (SELECT 1 FROM cleared_calls AS c WHERE c.chat = m.chat AND c.id = m.id)
              AND NOT EXISTS (
                  SELECT 1 FROM hidden_call_entries AS h, meta AS link
                  WHERE h.chat = m.chat AND h.id = m.id AND link.key = ?2
              )
             ORDER BY m.timestamp DESC, m.rowid DESC LIMIT ?1",
        )?;
        let keys: Vec<(String, String)> = statement
            .query_map(params![limit as i64, CALL_REMOVALS_LINK], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<Result<_>>()?;
        let mut entries = Vec::with_capacity(keys.len());
        for (chat, id) in keys {
            if let Some(message) = self.message(&chat, &id)? {
                entries.push(Message { chat, ..message });
            }
        }
        Ok(entries)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CallStatus, Content, Delivery};

    fn entry(chat: &str, id: &str, from_me: bool, timestamp: i64) -> Message {
        Message {
            id: id.to_owned(),
            chat: chat.to_owned(),
            sender: chat.to_owned(),
            sender_name: None,
            from_me,
            timestamp,
            history_order: None,
            content: Content::Call {
                video: false,
                status: CallStatus::Missed,
                duration: 0,
                group: false,
                participants: None,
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
        }
    }

    #[test]
    fn removing_one_call_survives_restart_and_exact_phone_replay() {
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("archive.db");
        let open = || Archive::prepare(super::super::Connection::open(&db).unwrap()).unwrap();
        let chat = "15550001111@s.whatsapp.net";
        let other = "15550002222@s.whatsapp.net";
        let id = format!("{CALL_ENTRY_PREFIX}first");
        let archive = open();
        for name in [chat, other] {
            archive.ensure_chat(name, "Example").unwrap();
            archive
                .insert_message(&entry(name, &id, false, 100), None)
                .unwrap();
        }
        archive
            .insert_message(&entry(chat, "nearby", false, 101), None)
            .unwrap();

        let visible = archive.remove_call_log_entry(chat, &id).unwrap().unwrap();
        assert_eq!(visible.len(), 2);
        assert!(visible.iter().any(|call| call.id == "nearby"));
        assert!(visible.iter().any(|call| call.chat == other));
        drop(archive);

        let archive = open();
        archive
            .insert_message(&entry(chat, "first", false, 100), None)
            .unwrap();
        assert_eq!(archive.call_log(10).unwrap().len(), 2);
        assert!(archive.message(chat, &id).unwrap().is_some());
        assert!(archive.message(chat, "first").unwrap().is_some());
    }

    #[test]
    fn clearing_all_then_hiding_one_keeps_both_kinds_of_removal_local() {
        let archive = Archive::in_memory().unwrap();
        let chat = "15550001111@s.whatsapp.net";
        archive.ensure_chat(chat, "Example").unwrap();
        for (id, timestamp) in [("before-clear", 100), ("selected", 300), ("remaining", 301)] {
            archive
                .insert_message(&entry(chat, id, false, timestamp), None)
                .unwrap();
            if id == "before-clear" {
                archive.clear_call_log(200).unwrap();
            }
        }

        let visible = archive
            .remove_call_log_entry(chat, "selected")
            .unwrap()
            .unwrap();
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].id, "remaining");

        archive
            .insert_with_call_log_state(&entry(chat, "backfilled", false, 150), None, true)
            .unwrap();
        let visible = archive.call_log(10).unwrap();
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].id, "remaining");
        for id in ["before-clear", "selected", "remaining", "backfilled"] {
            assert!(archive.message(chat, id).unwrap().is_some());
        }

        archive.reset_call_log_state().unwrap();
        assert_eq!(archive.call_log(10).unwrap().len(), 4);
    }

    #[test]
    fn an_individually_hidden_call_stays_hidden_when_moved_to_its_group() {
        let archive = Archive::in_memory().unwrap();
        let person = "15550001111@s.whatsapp.net";
        let group = "120363000000000000@g.us";
        let local = format!("{CALL_ENTRY_PREFIX}first");
        archive
            .insert_message(&entry(person, &local, false, 100), None)
            .unwrap();
        archive.remove_call_log_entry(person, &local).unwrap();
        archive.keep_call_cleared(&local, person, group).unwrap();
        archive
            .insert_with_call_log_state(&entry(group, "first", false, 100), None, false)
            .unwrap();

        assert!(archive.call_log(10).unwrap().is_empty());
        assert!(archive.message(group, "first").unwrap().is_some());
    }

    #[test]
    fn removing_a_stale_row_uses_its_exact_phone_replacement() {
        let archive = Archive::in_memory().unwrap();
        let chat = "15550001111@s.whatsapp.net";
        archive.ensure_chat(chat, "Example").unwrap();
        archive
            .insert_message(&entry(chat, "first", false, 100), None)
            .unwrap();
        let id = format!("{CALL_ENTRY_PREFIX}first");
        assert!(
            archive
                .remove_call_log_entry(chat, &id)
                .unwrap()
                .unwrap()
                .is_empty()
        );
        assert!(archive.message(chat, "first").unwrap().is_some());
    }

    #[test]
    fn an_unknown_call_does_not_hide_a_nearby_call() {
        let archive = Archive::in_memory().unwrap();
        let chat = "15550001111@s.whatsapp.net";
        archive
            .insert_message(&entry(chat, "unrelated", false, 100), None)
            .unwrap();
        assert!(
            archive
                .remove_call_log_entry(chat, "missing")
                .unwrap()
                .is_none()
        );
        assert_eq!(archive.call_log(10).unwrap()[0].id, "unrelated");
    }

    #[test]
    fn an_older_unlink_does_not_restore_stale_removals_on_reupgrade() {
        let archive = Archive::in_memory().unwrap();
        let chat = "15550001111@s.whatsapp.net";
        archive
            .insert_message(&entry(chat, "first", false, 100), None)
            .unwrap();
        assert!(
            archive
                .remove_call_log_entry(chat, "first")
                .unwrap()
                .unwrap()
                .is_empty()
        );
        archive.reconcile_call_removals().unwrap();
        assert!(archive.call_log(10).unwrap().is_empty());

        // The older app wipes rows and metadata, but doesn't know the new
        // table. The same phone can then send the same call into its new link.
        archive
            .connection
            .execute_batch("DELETE FROM messages; DELETE FROM meta;")
            .unwrap();
        archive
            .insert_message(&entry(chat, "first", false, 100), None)
            .unwrap();
        assert_eq!(archive.call_log(10).unwrap()[0].id, "first");
        archive.reconcile_call_removals().unwrap();
        assert_eq!(archive.call_log(10).unwrap()[0].id, "first");
    }

    #[test]
    fn hiding_a_call_does_not_change_chat_deduplication() {
        let archive = Archive::in_memory().unwrap();
        let chat = "15550001111@s.whatsapp.net";
        let local = format!("{CALL_ENTRY_PREFIX}first");
        archive
            .insert_message(&entry(chat, &local, false, 100), None)
            .unwrap();
        archive.remove_call_log_entry(chat, &local).unwrap();
        assert!(
            archive
                .call_entry_near(chat, 101, false, "new", false)
                .unwrap()
        );
        assert_eq!(
            archive.local_call_twins(chat, 101, false, "new").unwrap(),
            [local]
        );
    }

    #[test]
    fn a_failed_refresh_does_not_commit_a_removal() {
        let archive = Archive::in_memory().unwrap();
        let chat = "15550001111@s.whatsapp.net";
        archive.ensure_chat(chat, "Example").unwrap();
        for (id, timestamp) in [("first", 100), ("unrelated", 101)] {
            archive
                .insert_message(&entry(chat, id, false, timestamp), None)
                .unwrap();
        }
        // Keep the call JSON valid for the archive's indexes, but make the
        // unrelated row fail to decode when the updated list is read.
        archive
            .connection
            .execute(
                "UPDATE messages SET status = 'invalid' WHERE chat = ?1 AND id = 'unrelated'",
                [chat],
            )
            .unwrap();
        assert!(matches!(
            archive.remove_call_log_entry(chat, "first"),
            Err(rusqlite::Error::InvalidColumnType(_, ref name, _)) if name == "status"
        ));
        let marked: i64 = archive
            .connection
            .query_row("SELECT count(*) FROM hidden_call_entries", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(marked, 0);
    }

    #[test]
    fn a_call_recorded_twice_is_found_near_its_other_entry() {
        let archive = Archive::in_memory().unwrap();
        let chat = "15550001111@s.whatsapp.net";
        archive.ensure_chat(chat, "Ada").unwrap();
        archive
            .insert_message(&entry(chat, "PHONE-CALL-LOG", false, 1_000), None)
            .unwrap();
        let ours = format!("{CALL_ENTRY_PREFIX}call-1");
        assert!(
            archive
                .call_entry_near(chat, 1_090, false, &ours, false)
                .unwrap()
        );
        assert!(
            !archive
                .call_entry_near(chat, 1_090, true, &ours, false)
                .unwrap(),
            "a call the other way is another call"
        );
        assert!(
            !archive
                .call_entry_near(chat, 2_000, false, &ours, false)
                .unwrap(),
            "a call minutes later is another call"
        );
        assert!(
            !archive
                .call_entry_near(chat, 1_000, false, "PHONE-CALL-LOG", false)
                .unwrap(),
            "an entry is not near itself"
        );
    }

    #[test]
    fn clearing_the_call_log_stays_local_and_survives_history_sync_and_restart() {
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("archive.db");
        let open = || Archive::prepare(super::super::Connection::open(&db).unwrap()).unwrap();
        let archive = open();
        let other = Archive::in_memory().unwrap();
        let chat = "15550001111@s.whatsapp.net";
        for account in [&archive, &other] {
            account.ensure_chat(chat, "Ada").unwrap();
            account
                .insert_message(&entry(chat, "old", false, 100), None)
                .unwrap();
            assert_eq!(account.call_log(10).unwrap().len(), 1);
        }
        archive.clear_call_log(100).unwrap();
        archive.clear_call_log(75).unwrap();
        assert!(archive.call_log(10).unwrap().is_empty());
        assert_eq!(other.call_log(10).unwrap().len(), 1);
        drop(archive);

        let archive = open();
        archive
            .insert_with_call_log_state(&entry(chat, "backfill", true, 90), None, true)
            .unwrap();
        archive
            .insert_message(&entry(chat, "new", true, 101), None)
            .unwrap();
        let mut ordinary = entry(chat, "ordinary", false, 98);
        ordinary.content = Content::Text {
            text: "hello".into(),
            preview: None,
        };
        archive.insert_message(&ordinary, None).unwrap();
        let log = archive.call_log(10).unwrap();
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].id, "new");
        assert!(archive.message(chat, "old").unwrap().is_some());
        assert!(archive.message(chat, "backfill").unwrap().is_some());
        assert!(archive.message(chat, "ordinary").unwrap().is_some());
    }

    #[test]
    fn clear_hides_existing_calls_even_when_their_phone_clock_is_ahead() {
        let archive = Archive::in_memory().unwrap();
        let chat = "15550001111@s.whatsapp.net";
        archive.ensure_chat(chat, "Ada").unwrap();
        for (id, time) in [("old", 50), ("same-second-old", 100), ("ahead", 300)] {
            archive
                .insert_message(&entry(chat, id, false, time), None)
                .unwrap();
        }
        archive.clear_call_log(100).unwrap();
        assert!(archive.call_log(10).unwrap().is_empty());

        // A replay of a known call remains hidden even if its timestamp changes.
        archive
            .insert_with_call_log_state(&entry(chat, "ahead", false, 301), None, true)
            .unwrap();
        for (id, time) in [("same-second-new", 100), ("behind-new", 75)] {
            archive
                .insert_message(&entry(chat, id, false, time), None)
                .unwrap();
            archive
                .insert_with_call_log_state(&entry(chat, id, false, time), None, true)
                .unwrap();
        }
        let calls = archive.call_log(10).unwrap();
        assert_eq!(
            calls
                .iter()
                .map(|call| call.id.as_str())
                .collect::<Vec<_>>(),
            ["same-second-new", "behind-new"]
        );
        assert!(archive.message(chat, "ahead").unwrap().is_some());
    }

    #[test]
    fn a_failed_clear_rolls_back_the_call_snapshot() {
        let archive = Archive::in_memory().unwrap();
        let chat = "15550001111@s.whatsapp.net";
        archive.ensure_chat(chat, "Ada").unwrap();
        archive
            .insert_message(&entry(chat, "old", false, 100), None)
            .unwrap();
        archive
            .connection
            .execute_batch(
                "CREATE TRIGGER block_watermark BEFORE INSERT ON meta
             WHEN NEW.key = 'call_log_cleared_through'
             BEGIN SELECT RAISE(ABORT, 'test write failure'); END;",
            )
            .unwrap();

        assert!(archive.clear_call_log(100).is_err());
        assert_eq!(archive.call_log(10).unwrap()[0].id, "old");
        assert_eq!(archive.call_log_cleared_through().unwrap(), None);
    }

    #[test]
    fn a_cleared_call_is_inherited_only_by_its_matching_call_id() {
        let archive = Archive::in_memory().unwrap();
        let chat = "15550001111@s.whatsapp.net";
        archive.ensure_chat(chat, "Ada").unwrap();
        let id = format!("{CALL_ENTRY_PREFIX}same-call");
        archive
            .insert_message(&entry(chat, &id, false, 300), None)
            .unwrap();
        archive.clear_call_log(100).unwrap();

        // A nearby cleared call is not a duplicate of a new live one.
        assert!(
            !archive
                .call_entry_near(chat, 301, false, "new-call", false)
                .unwrap()
        );
        assert!(
            !archive
                .call_entry_near(chat, 101, false, "new-history", true)
                .unwrap()
        );
        archive
            .insert_with_call_log_state(&entry(chat, "new-call", false, 301), None, false)
            .unwrap();
        archive
            .insert_with_call_log_state(&entry(chat, "same-call", false, 301), None, false)
            .unwrap();

        archive.delete_message(chat, &id).unwrap();

        assert_eq!(archive.call_log(10).unwrap()[0].id, "new-call");
        assert_eq!(archive.call_log(10).unwrap().len(), 1);
        assert!(archive.message(chat, "same-call").unwrap().is_some());
    }

    #[test]
    fn failing_to_inherit_a_clear_rolls_back_the_replacement_insert() {
        let archive = Archive::in_memory().unwrap();
        let chat = "15550001111@s.whatsapp.net";
        archive.ensure_chat(chat, "Ada").unwrap();
        let local = format!("{CALL_ENTRY_PREFIX}same-call");
        archive
            .insert_message(&entry(chat, &local, false, 90), None)
            .unwrap();
        archive.clear_call_log(100).unwrap();
        archive
            .connection
            .execute_batch(
                "CREATE TRIGGER block_replacement BEFORE INSERT ON cleared_calls
             WHEN NEW.id = 'same-call'
             BEGIN SELECT RAISE(ABORT, 'test marker failure'); END;",
            )
            .unwrap();

        assert!(
            archive
                .insert_with_call_log_state(&entry(chat, "same-call", false, 90), None, false)
                .is_err()
        );
        assert!(archive.message(chat, "same-call").unwrap().is_none());
        assert!(archive.message(chat, &local).unwrap().is_some());
        assert!(archive.call_log(10).unwrap().is_empty());
    }

    #[test]
    fn a_fresh_link_does_not_inherit_a_previous_clear() {
        let archive = Archive::in_memory().unwrap();
        let chat = "15550001111@s.whatsapp.net";
        archive.ensure_chat(chat, "Ada").unwrap();
        archive
            .insert_message(&entry(chat, "prior", false, 90), None)
            .unwrap();
        archive.clear_call_log(100).unwrap();
        assert!(archive.call_log(10).unwrap().is_empty());

        archive.reset_call_log_state().unwrap();
        archive
            .insert_with_call_log_state(&entry(chat, "fresh-history", true, 95), None, true)
            .unwrap();
        assert_eq!(archive.call_log(10).unwrap()[0].id, "fresh-history");
        assert_eq!(archive.call_log_cleared_through().unwrap(), None);
    }

    #[test]
    fn backfilled_calls_survive_the_outer_history_batch_in_their_chats() {
        let archive = Archive::in_memory().unwrap();
        let chat = "15550001111@s.whatsapp.net";
        archive.ensure_chat(chat, "Ada").unwrap();
        archive.clear_call_log(100).unwrap();

        archive.begin_batch().unwrap();
        archive
            .insert_with_call_log_state(&entry(chat, "old-history", false, 90), None, true)
            .unwrap();
        archive
            .insert_with_call_log_state(&entry(chat, "new-history", false, 101), None, true)
            .unwrap();
        archive.end_batch().unwrap();

        assert!(archive.message(chat, "old-history").unwrap().is_some());
        assert_eq!(archive.call_log(10).unwrap()[0].id, "new-history");
        assert_eq!(archive.call_log(10).unwrap().len(), 1);
    }

    #[test]
    fn the_call_log_lists_every_chats_calls_newest_first() {
        let archive = Archive::in_memory().unwrap();
        let ada = "15550001111@s.whatsapp.net";
        let grace = "15550002222@s.whatsapp.net";
        archive.ensure_chat(ada, "Ada").unwrap();
        archive.ensure_chat(grace, "Grace").unwrap();
        archive
            .insert_message(&entry(ada, "zapfast-call-a", true, 100), None)
            .unwrap();
        archive
            .insert_message(&entry(grace, "zapfast-call-b", false, 300), None)
            .unwrap();
        let mut text = entry(ada, "TEXT", false, 200);
        text.content = Content::Text {
            text: "Hello".into(),
            preview: None,
        };
        archive.insert_message(&text, None).unwrap();
        let log = archive.call_log(CALL_LOG_LIMIT).unwrap();
        let ids: Vec<&str> = log.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(ids, ["zapfast-call-b", "zapfast-call-a"]);
        assert_eq!(log[0].chat, grace);
    }

    #[test]
    fn the_phones_own_entry_finds_ours_for_the_same_call() {
        let archive = Archive::in_memory().unwrap();
        let chat = "15550001111@s.whatsapp.net";
        archive.ensure_chat(chat, "Ada").unwrap();
        let ours = format!("{CALL_ENTRY_PREFIX}call-1");
        archive
            .insert_message(&entry(chat, &ours, true, 1_000), None)
            .unwrap();
        archive
            .insert_message(&entry(chat, "PHONE-CALL-LOG", true, 1_030), None)
            .unwrap();
        assert_eq!(
            archive
                .local_call_twins(chat, 1_030, true, "PHONE-CALL-LOG")
                .unwrap(),
            [ours]
        );
        assert!(
            archive
                .local_call_twins(chat, 1_030, false, "PHONE-CALL-LOG")
                .unwrap()
                .is_empty()
        );
        assert!(
            archive
                .local_call_twins(chat, 5_000, true, "PHONE-CALL-LOG")
                .unwrap()
                .is_empty()
        );
    }

    /// An entry filed before a count was kept reads back without one, so no migration is needed:
    /// the content is JSON and the field is simply absent.
    #[test]
    fn an_entry_filed_before_the_count_reads_back_without_one() {
        let archive = Archive::in_memory().unwrap();
        let chat = "15550001111@s.whatsapp.net";
        archive.ensure_chat(chat, "Ada").unwrap();
        archive
            .connection
            .execute(
                "INSERT INTO messages (chat, id, sender, from_me, timestamp, content)
                 VALUES (?1, ?2, ?3, 0, 100, ?4)",
                params![
                    chat,
                    "PHONE-CALL-LOG",
                    chat,
                    r#"{"kind":"call","video":true,"status":"missed","duration":0,"group":true}"#
                ],
            )
            .unwrap();

        let log = archive.call_log(10).unwrap();
        assert_eq!(log.len(), 1);
        assert!(
            matches!(
                log[0].content,
                Content::Call {
                    group: true,
                    participants: None,
                    ..
                }
            ),
            "an older entry keeps its call and gains no count: {:?}",
            log[0].content
        );
        // And it is not rewritten with one: the field is left out of what is stored.
        let stored = serde_json::to_string(&log[0].content).unwrap();
        assert!(!stored.contains("participants"), "{stored}");
    }

    #[test]
    fn our_own_call_entries_never_wait_for_a_read_receipt() {
        let archive = Archive::in_memory().unwrap();
        let chat = "15550001111@s.whatsapp.net";
        archive.ensure_chat(chat, "Ada").unwrap();
        archive
            .insert_message(&entry(chat, "zapfast-call-1", false, 100), None)
            .unwrap();
        archive
            .insert_message(&entry(chat, "PHONE-CALL-LOG", false, 200), None)
            .unwrap();
        let unread = archive.unread_incoming(chat, 10).unwrap();
        let ids: Vec<&str> = unread.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["PHONE-CALL-LOG"]);
    }
}
