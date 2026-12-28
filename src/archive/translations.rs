//! Per-chat language choices and a disposable cache in the account's
//! encrypted archive. Neither is included in messages, exports or search.
use super::{Archive, Batch, Result};
use crate::model::{CachedTranslation, ChatTranslation};
use rusqlite::{OptionalExtension, params};

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS message_translations (
    chat TEXT NOT NULL,
    id TEXT NOT NULL,
    input_key BLOB NOT NULL,
    translation TEXT,
    PRIMARY KEY (chat, id, input_key)
);
CREATE TRIGGER IF NOT EXISTS delete_translations AFTER DELETE ON messages BEGIN
    DELETE FROM message_translations WHERE chat = OLD.chat AND id = OLD.id;
END;
CREATE TRIGGER IF NOT EXISTS invalidate_translations AFTER UPDATE OF content, mentions ON messages
WHEN OLD.content IS NOT NEW.content OR OLD.mentions IS NOT NEW.mentions BEGIN
    DELETE FROM message_translations WHERE chat = OLD.chat AND id = OLD.id;
END;
CREATE TRIGGER IF NOT EXISTS stop_translating AFTER UPDATE OF auto_translate ON chats
WHEN NEW.auto_translate IS NULL BEGIN
    DELETE FROM message_translations WHERE chat = OLD.id;
END;
";

/// A sliding window of recent inserts per account. Gaps from deleted or
/// replaced messages can make the cache smaller, never larger.
const CACHE_LIMIT: i64 = 8192;

impl Archive {
    pub fn set_chat_translation(&self, id: &str, choice: Option<&ChatTranslation>) -> Result<()> {
        let value = choice
            .map(serde_json::to_string)
            .transpose()
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
        let changed = self.connection.execute(
            "UPDATE chats SET auto_translate = ?2 WHERE id = ?1",
            params![id, value],
        )?;
        if changed == 0 {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        Ok(())
    }

    pub(crate) fn cached_translations(
        &self,
        chat: &str,
        keys: &[(String, [u8; 32])],
    ) -> Result<Vec<(String, Option<String>)>> {
        let mut query = self.connection.prepare_cached(
            "SELECT translation FROM message_translations
             WHERE chat = ?1 AND id = ?2 AND input_key = ?3",
        )?;
        let mut hits = Vec::new();
        for (id, key) in keys {
            if let Some(text) = query
                .query_row(params![chat, id, key], |row| row.get(0))
                .optional()?
            {
                hits.push((id.clone(), text));
            }
        }
        Ok(hits)
    }

    pub(crate) fn cache_translations(&self, chat: &str, rows: &[CachedTranslation]) -> Result<()> {
        let batch = Batch::begin(&self.connection)?;
        // A deletion, edit, or revoke can land while the translator runs.
        // Compare with the archived original in the same statement as the insert.
        let mut insert = batch.prepare_cached(
            "INSERT OR REPLACE INTO message_translations (chat, id, input_key, translation)
             SELECT chat, id, ?3, ?4 FROM messages
             WHERE chat = ?1 AND id = ?2 AND json_extract(content, '$.kind') = 'text'
               AND json_extract(content, '$.text') = ?5",
        )?;
        for row in rows {
            insert.execute(params![chat, row.id, row.key, row.text, row.body])?;
        }
        drop(insert);
        batch.execute(
            "DELETE FROM message_translations
             WHERE rowid <= (SELECT MAX(rowid) FROM message_translations) - ?1",
            [CACHE_LIMIT],
        )?;
        batch.commit()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::tests::message;
    use crate::model::{Chat, Content};

    #[test]
    fn translation_cache_follows_the_original_message_and_chat() {
        let archive = Archive::in_memory().unwrap();
        let other = Archive::in_memory().unwrap();
        let rows = [CachedTranslation {
            id: "m".into(),
            body: "message m".into(),
            key: [7; 32],
            text: Some("mensagem".into()),
        }];
        let keys = [("m".into(), [7; 32])];
        let cached = |db: &Archive, id: &str| db.cached_translations(id, &keys).unwrap().len();
        for chat in ["edited", "deleted", "cleared", "off", "kept"] {
            archive.ensure_chat(chat, "Fixture").unwrap();
            let original = message(chat, "m", 1, false);
            archive.insert_message(&original, None).unwrap();
            assert_eq!(cached(&archive, chat), 0);
            archive.cache_translations(chat, &rows).unwrap();
            // Replaying the same content does not evict its translation.
            archive.insert_message(&original, None).unwrap();
            assert_eq!(cached(&archive, chat), 1);
            assert_eq!(cached(&other, chat), 0);
        }
        archive
            .set_edited_content("edited", "m", &Content::text("changed"), &[])
            .unwrap();
        archive.delete_message("deleted", "m").unwrap();
        archive.clear_chat("cleared").unwrap();
        archive.set_chat_translation("off", None).unwrap();
        assert_eq!(cached(&archive, "off"), 0);
        for chat in ["edited", "deleted", "cleared"] {
            assert_eq!(cached(&archive, chat), 0);
            archive.cache_translations(chat, &rows).unwrap();
            assert_eq!(cached(&archive, chat), 0, "a late result cannot restore it");
        }
        assert_eq!(cached(&archive, "kept"), 1);
        assert!(archive.search_messages("mensagem", 10).unwrap().is_empty());
    }

    #[test]
    fn translation_choice_survives_history_and_a_privacy_id_change() {
        let archive = Archive::in_memory().unwrap();
        let choice = ChatTranslation::TranslateLocally {
            model: "de-en-tiny".into(),
        };
        let phone = "1@s.whatsapp.net";
        archive.ensure_chat("2@lid", "Fixture").unwrap();
        archive
            .set_chat_translation("2@lid", Some(&choice))
            .unwrap();
        archive.put_lid("2", "1").unwrap();
        archive
            .upsert_chat(&Chat::new(phone.into(), "Fixture".into()))
            .unwrap();
        assert_eq!(
            archive.chat(phone).unwrap().unwrap().auto_translate,
            Some(choice)
        );
        archive.delete_chat(phone).unwrap();
        archive.ensure_chat(phone, "Fixture").unwrap();
        assert!(
            archive
                .chat(phone)
                .unwrap()
                .unwrap()
                .auto_translate
                .is_none()
        );
    }
}
