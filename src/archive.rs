//! SQLite archive of chats, messages, contacts, and stickers.
//!
//! Each message keeps its raw protobuf because attachment download keys may be
//! needed long after history sync.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};

use crate::model::{
    Chat, ChatKind, Contact, Content, Delivery, GroupSettings, LastMessage, Media, MediaItem,
    Message, StatusUpdate,
};

mod broadcast_lists;
pub use broadcast_lists::Adopted;
mod calls;
pub mod chat_export;
pub use calls::CALL_LOG_LIMIT;
mod drafts;
mod encryption;
pub use encryption::{archive_key_identity, copy_archive_key, forget_archive_key};
mod favorites;
pub use favorites::Favorite;
mod labels;
pub use labels::{DEFAULT_COLOR, LABEL_LIMIT, NAME_LIMIT};
mod pins;
use pins::{END_CLEARED, MADE_BEFORE_CLEAR};
pub use pins::{Pinned, Pinner};
mod polls;
#[cfg(test)]
mod read_bench;
mod receipts;
mod reconcile;
#[cfg(test)]
mod reconcile_tests;
#[cfg(test)]
mod shared_tests;
mod stars;
mod stickers;
pub use polls::PollVote;
pub use stars::Starred;
pub use stickers::FavoriteSticker;

/// Outcome of deleting or clearing a chat.
#[derive(Clone, Debug, Default)]
pub struct Removed {
    /// Whether a chat row was present before the change.
    pub existed: bool,
    /// Attachment paths the removed messages pointed at.
    pub media: Vec<PathBuf>,
    /// Whether starred messages survived the clear in the archive.
    pub kept_starred: bool,
}

/// Recent phone sticker metadata, last-used time, and optional local file.
#[derive(Clone, Debug)]
pub struct PhoneSticker {
    pub hash: String,
    pub raw: Vec<u8>,
    pub last_used: i64,
    pub path: Option<std::path::PathBuf>,
}

/// Downloaded chat sticker with its last-seen time and source message.
#[derive(Clone, Debug)]
pub struct ArchivedSticker {
    pub last_used: i64,
    pub path: std::path::PathBuf,
    pub raw: Option<Vec<u8>>,
}

pub struct Archive {
    connection: Connection,
}

pub type Result<T> = std::result::Result<T, rusqlite::Error>;

/// Writes that commit together, or not at all.
///
/// Batches nest. The outermost one is the transaction; inside another it is
/// a savepoint, so a step that fails rolls back alone and the writes around
/// it still commit, as when each step committed on its own. Dropped without
/// `commit`, it rolls back its own writes.
pub(crate) struct Batch<'a> {
    connection: &'a Connection,
    open: bool,
}

impl<'a> Batch<'a> {
    pub(crate) fn begin(connection: &'a Connection) -> Result<Self> {
        connection.execute_batch("SAVEPOINT batch")?;
        Ok(Self {
            connection,
            open: true,
        })
    }

    /// A failed commit rolls back, as rusqlite's own transaction does.
    pub(crate) fn commit(mut self) -> Result<()> {
        self.connection.execute_batch("RELEASE batch")?;
        self.open = false;
        Ok(())
    }
}

impl Drop for Batch<'_> {
    fn drop(&mut self) {
        if self.open {
            let _ = self
                .connection
                .execute_batch("ROLLBACK TO batch; RELEASE batch");
        }
    }
}

impl std::ops::Deref for Batch<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        self.connection
    }
}

/// Marks an archived photo whose clip is known as a motion photo. Only the
/// photo's own sender can give it a clip.
const MARK_MOTION: &str = "UPDATE messages SET content = json_set(content, '$.motion', json('{}'))
    WHERE chat = ?1 AND id = ?2 AND json_valid(content)
      AND json_extract(content, '$.kind') = 'image'
      AND json_extract(content, '$.motion') IS NULL
      AND EXISTS (SELECT 1 FROM motion_clips c
                  WHERE c.chat = ?1 AND c.parent = ?2 AND c.sender = messages.sender)";

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS chats (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    last_activity INTEGER NOT NULL DEFAULT 0,
    unread INTEGER NOT NULL DEFAULT 0,
    archived INTEGER NOT NULL DEFAULT 0,
    pinned INTEGER NOT NULL DEFAULT 0,
    muted_until INTEGER,
    locked INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS messages (
    chat TEXT NOT NULL,
    id TEXT NOT NULL,
    sender TEXT NOT NULL,
    sender_name TEXT,
    from_me INTEGER NOT NULL,
    timestamp INTEGER NOT NULL,
    content TEXT NOT NULL,
    status INTEGER NOT NULL DEFAULT 0,
    quoted TEXT,
    reactions TEXT NOT NULL DEFAULT '[]',
    edited INTEGER NOT NULL DEFAULT 0,
    raw BLOB,
    PRIMARY KEY (chat, id)
);
CREATE INDEX IF NOT EXISTS messages_by_time ON messages (chat, timestamp);
CREATE TABLE IF NOT EXISTS cleared_calls (
    chat TEXT NOT NULL,
    id TEXT NOT NULL,
    PRIMARY KEY (chat, id)
);
CREATE TABLE IF NOT EXISTS motion_clips (
    chat TEXT NOT NULL,
    parent TEXT NOT NULL,
    sender TEXT NOT NULL,
    raw BLOB NOT NULL,
    PRIMARY KEY (chat, parent, sender)
);
CREATE TRIGGER IF NOT EXISTS delete_motion_clips AFTER DELETE ON messages BEGIN
    DELETE FROM motion_clips WHERE chat = OLD.chat AND parent = OLD.id;
END;
CREATE INDEX IF NOT EXISTS messages_stickers ON messages (from_me, timestamp)
    WHERE json_extract(content, '$.kind') = 'sticker';
CREATE INDEX IF NOT EXISTS messages_calls ON messages (timestamp)
    WHERE json_extract(content, '$.kind') = 'call';
CREATE TABLE IF NOT EXISTS contacts (
    id TEXT PRIMARY KEY,
    full_name TEXT,
    push_name TEXT
);
-- Status (story) updates of the account, kept for their 24-hour life.
-- `raw` is the post's own protobuf, kept so its picture can be downloaded
-- again while the post is live.
CREATE TABLE IF NOT EXISTS statuses (
    id TEXT PRIMARY KEY,
    sender TEXT NOT NULL,
    sender_name TEXT,
    timestamp INTEGER NOT NULL,
    from_me INTEGER NOT NULL DEFAULT 0,
    content TEXT NOT NULL,
    background INTEGER,
    viewed INTEGER NOT NULL DEFAULT 0,
    raw BLOB,
    download_failed INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS statuses_by_sender_time ON statuses (sender, timestamp);
CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS chat_removals (
    chat TEXT PRIMARY KEY,
    through INTEGER NOT NULL,
    muted_until INTEGER,
    mute_updated_at INTEGER,
    removed_at INTEGER
);
CREATE TABLE IF NOT EXISTS message_removals (
    account TEXT NOT NULL DEFAULT '',
    chat TEXT NOT NULL,
    id TEXT NOT NULL,
    PRIMARY KEY (chat, id)
);
CREATE TABLE IF NOT EXISTS pending_message_removals (
    account TEXT NOT NULL,
    chat TEXT NOT NULL,
    id TEXT NOT NULL,
    confirmed INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (chat, id)
);
CREATE TABLE IF NOT EXISTS lids (
    lid TEXT PRIMARY KEY,
    pn TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS stickers (
    hash TEXT PRIMARY KEY,
    raw BLOB NOT NULL,
    last_used INTEGER NOT NULL DEFAULT 0,
    weight REAL NOT NULL DEFAULT 0,
    path TEXT
);
CREATE TABLE IF NOT EXISTS group_receipts (
    chat TEXT NOT NULL,
    id TEXT NOT NULL,
    recipient TEXT NOT NULL,
    expected INTEGER NOT NULL DEFAULT 0,
    status INTEGER NOT NULL DEFAULT 0,
    delivered_at INTEGER,
    read_at INTEGER,
    played_at INTEGER,
    PRIMARY KEY (chat, id, recipient)
);
CREATE TRIGGER IF NOT EXISTS delete_group_receipts AFTER DELETE ON messages BEGIN
    DELETE FROM group_receipts WHERE chat = OLD.chat AND id = OLD.id;
END;
-- One person can be both a privacy id and a phone number; merging the two
-- looks receipts up by recipient, and the primary key cannot serve that.
CREATE INDEX IF NOT EXISTS group_receipts_by_recipient ON group_receipts (recipient);
-- An edit goes out under an id of its own, which its receipts may name.
CREATE TABLE IF NOT EXISTS edit_ids (
    chat TEXT NOT NULL,
    edit TEXT NOT NULL,
    id TEXT NOT NULL,
    PRIMARY KEY (chat, edit)
);
-- Deleting a message looks its edits up by the message.
CREATE INDEX IF NOT EXISTS edit_ids_by_message ON edit_ids (chat, id);
CREATE TRIGGER IF NOT EXISTS delete_edit_ids AFTER DELETE ON messages BEGIN
    DELETE FROM edit_ids WHERE chat = OLD.chat AND id = OLD.id;
END;
CREATE TABLE IF NOT EXISTS communities (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    description TEXT,
    participant_count INTEGER
);
CREATE TABLE IF NOT EXISTS community_subgroups (
    community_id TEXT NOT NULL,
    subgroup_id TEXT NOT NULL,
    name TEXT NOT NULL,
    participant_count INTEGER,
    is_default_sub_group INTEGER NOT NULL DEFAULT 0,
    is_general_chat INTEGER NOT NULL DEFAULT 0,
    is_hidden_group INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (community_id, subgroup_id)
);
";

const CHAT_COLUMNS: &str =
    "c.id, c.name, c.kind, c.last_activity, c.unread, c.archived, c.pinned, c.muted_until,
                    m.from_me, m.sender_name, m.content, m.status, m.sender, c.participants, c.read_only,
                    c.pinned_at, c.ephemeral_expiration, c.locked, c.group_subject_known,
                    c.notification_sound, c.marked_unread,
                    (SELECT f.position FROM favorites f WHERE f.chat = c.id), c.left,
                    c.info_locked, c.group_admin, c.group_description, c.voice_speed,
                    c.group_settings, c.parent_group_jid,
                    (c.is_parent_group != 0 OR EXISTS(SELECT 1 FROM communities cm WHERE cm.id = c.id)),
                    c.is_default_sub_group, m.mentions";

/// The indexes `Archive::unread_mention` reads. They name columns that
/// `MIGRATIONS` adds, so they are created after it.
const UNREAD_MENTION_INDEXES: &str = "
CREATE INDEX IF NOT EXISTS messages_incoming ON messages (chat, from_me, timestamp, id);
CREATE INDEX IF NOT EXISTS messages_mentioning ON messages (chat, timestamp)
    WHERE mentions <> '[]' AND from_me = 0;
";

/// Which of the info panel's lists a message may belong to: `media`,
/// `document`, `link`, or NULL for none. A text row counts as a link only with
/// a preview or an address that names its scheme or starts with `www.`:
/// finding a bare domain the way the bubble underlines it would parse every
/// text row of a long chat on the worker thread, so a bare domain without a
/// preview is not listed.
///
/// Every write to the table evaluates it, so it matches the stored text, whose
/// first key is always the kind, instead of parsing it with `json_extract`.
///
/// SQLite uses `messages_shared` only for this exact expression. Changing it
/// needs a new index name, since `IF NOT EXISTS` keeps the old one.
const SHARED_KIND: &str = r#"CASE substr(content, 1, 14)
    WHEN '{"kind":"image' THEN 'media'
    WHEN '{"kind":"video' THEN 'media'
    WHEN '{"kind":"docum' THEN 'document'
    WHEN '{"kind":"text"' THEN CASE WHEN content LIKE '%"preview":{%'
        OR content LIKE '%http://%'
        OR content LIKE '%https://%'
        OR content LIKE '%www.%' THEN 'link' END
END"#;

/// Creates the index `Archive::media_docs_links` reads, so opening the info
/// panel does not parse every message of a long chat.
fn create_shared_index(connection: &Connection) -> Result<()> {
    connection.execute_batch(&format!(
        "CREATE INDEX IF NOT EXISTS messages_shared ON messages (chat, {SHARED_KIND}, timestamp)
         WHERE {SHARED_KIND} IS NOT NULL;"
    ))
}

/// The second of a chat's `?2 + 1`th newest incoming message, from the index
/// alone.
const UNREAD_WINDOW_START: &str = "SELECT timestamp FROM messages INDEXED BY messages_incoming
     WHERE chat = ?1 AND from_me = 0 AND id NOT LIKE 'zapfast-timer-%'
     ORDER BY timestamp DESC LIMIT 1 OFFSET ?2";

/// How many of a chat's incoming messages are newer than second `?2`.
const UNREAD_NEWER_THAN: &str = "SELECT COUNT(*) FROM messages INDEXED BY messages_incoming
     WHERE chat = ?1 AND from_me = 0 AND id NOT LIKE 'zapfast-timer-%' AND timestamp > ?2";

/// A chat's incoming messages from second `?2` on that mention someone,
/// oldest first.
const UNREAD_MENTIONING: &str = "SELECT id, mentions, timestamp,
            COALESCE(history_order, 9223372036854775807), rowid
     FROM messages INDEXED BY messages_mentioning
     WHERE chat = ?1 AND from_me = 0 AND mentions <> '[]'
       AND id NOT LIKE 'zapfast-timer-%' AND timestamp >= ?2
     ORDER BY timestamp, 4, rowid";

/// Adds columns introduced after the initial schema when missing.
const MIGRATIONS: &[(&str, &str, &str)] = &[
    ("message_removals", "account", "TEXT NOT NULL DEFAULT ''"),
    (
        "pending_message_removals",
        "confirmed",
        "INTEGER NOT NULL DEFAULT 0",
    ),
    (
        "pending_message_removals",
        "account",
        "TEXT NOT NULL DEFAULT ''",
    ),
    // A removed chat keeps its mute so it stays quiet when someone writes again.
    ("chat_removals", "muted_until", "INTEGER"),
    ("chat_removals", "mute_updated_at", "INTEGER"),
    // When the chat was cleared or deleted. `through` is the time of a message.
    ("chat_removals", "removed_at", "INTEGER"),
    ("messages", "history_order", "INTEGER"),
    ("messages", "thumbnail", "BLOB"),
    ("messages", "mentions", "TEXT NOT NULL DEFAULT '[]'"),
    ("chats", "participants", "TEXT NOT NULL DEFAULT '[]'"),
    ("chats", "read_only", "INTEGER NOT NULL DEFAULT 0"),
    ("messages", "forwarded", "INTEGER NOT NULL DEFAULT 0"),
    ("messages", "delivered_at", "INTEGER"),
    ("messages", "read_at", "INTEGER"),
    ("chats", "read_through", "INTEGER"),
    ("chats", "pending_read", "INTEGER"),
    ("chats", "ephemeral_expiration", "INTEGER"),
    ("chats", "ephemeral_setting_timestamp", "INTEGER"),
    ("chats", "pinned_at", "INTEGER NOT NULL DEFAULT 0"),
    ("chats", "pin_updated_at", "INTEGER"),
    ("chats", "mute_updated_at", "INTEGER"),
    ("chats", "locked", "INTEGER NOT NULL DEFAULT 0"),
    ("chats", "lock_updated_at", "INTEGER"),
    ("chats", "archive_updated_at", "INTEGER"),
    ("chats", "notification_sound", "TEXT"),
    ("chats", "left", "INTEGER NOT NULL DEFAULT 0"),
    ("chats", "group_subject_known", "INTEGER NOT NULL DEFAULT 0"),
    ("chats", "marked_unread", "INTEGER NOT NULL DEFAULT 0"),
    ("chats", "pending_unread", "INTEGER"),
    // NULL until the group's metadata says whether only admins edit its info.
    ("chats", "info_locked", "INTEGER"),
    ("chats", "group_admin", "INTEGER NOT NULL DEFAULT 0"),
    ("chats", "group_description", "TEXT"),
    // Set once the phone says it holds nothing older than what it sent.
    ("chats", "history_start", "INTEGER NOT NULL DEFAULT 0"),
    // NULL plays voice messages at the speed in Settings.
    ("chats", "voice_speed", "REAL"),
    // A group's permissions and admins as JSON; NULL until its metadata says.
    ("chats", "group_settings", "TEXT"),
    ("contacts", "first_name", "TEXT"),
    // Whether the phone's address book saved the contact, for status audiences.
    ("contacts", "saved", "INTEGER NOT NULL DEFAULT 0"),
    // Set while a contact is deleted: history from before still names them.
    ("contacts", "removed", "INTEGER NOT NULL DEFAULT 0"),
    // A status's own protobuf, so its picture can be downloaded again, and
    // whether the last download failed.
    ("statuses", "raw", "BLOB"),
    ("statuses", "download_failed", "INTEGER NOT NULL DEFAULT 0"),
    // The broadcast list a received message came through, for its receipts.
    ("messages", "broadcast_list", "TEXT"),
    // WhatsApp Community hierarchy metadata on group chats.
    ("chats", "parent_group_jid", "TEXT"),
    ("chats", "is_parent_group", "INTEGER NOT NULL DEFAULT 0"),
    (
        "chats",
        "is_default_sub_group",
        "INTEGER NOT NULL DEFAULT 0",
    ),
];

/// The chat WhatsApp sends status updates in, under which the archive keeps
/// the deletion barriers of those taken back.
pub(crate) const STATUS_CHAT: &str = "status@broadcast";

/// One copy of a message that a merge meets twice, as stored.
struct MessageCopy {
    chat: String,
    json: String,
    /// What this build reads `json` as; `None` for content a newer build
    /// wrote that it cannot read.
    content: Option<Content>,
    edited: bool,
    reactions: Vec<crate::model::Reaction>,
}

impl MessageCopy {
    fn new(chat: &str, json: String, edited: bool, reactions: &str) -> Self {
        Self {
            chat: chat.to_owned(),
            content: serde_json::from_str(&json).ok(),
            json,
            edited,
            reactions: serde_json::from_str(reactions).unwrap_or_default(),
        }
    }
}

/// How a merge settles the reactions of a message it meets twice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reactions {
    /// As the upsert left them: the kept row's, or the other copy's when
    /// the kept row has none. A privacy-id merge keeps this rule.
    Kept,
    /// Both copies', one per person.
    Both,
}

/// Whether a merge may replace this content with another copy's: an
/// unsupported or unreadable placeholder, or a phone-only one other than
/// view-once, which is the message's final state on a linked device.
fn replaceable(content: &Content) -> bool {
    matches!(
        content,
        Content::Unsupported { .. }
            | Content::PhoneOnly {
                view_once: false,
                ..
            }
    )
}

const CHAT_JOIN: &str = "FROM chats c
             LEFT JOIN messages m ON m.chat = c.id AND m.rowid = (
                 SELECT rowid FROM messages WHERE chat = c.id ORDER BY timestamp DESC, COALESCE(history_order, 9223372036854775807) DESC, rowid DESC LIMIT 1
             )";

fn chat_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Chat> {
    let content: Option<String> = row.get(10)?;
    let last = match content {
        Some(content) => {
            let content: Content = serde_json::from_str(&content).unwrap_or(Content::Unsupported {
                what: "unreadable".into(),
            });
            Some(LastMessage {
                labelled: content.labelled(),
                missed_call: content.is_missed_call(),
                from_me: row.get(8)?,
                sender: row.get::<_, Option<String>>(12)?.unwrap_or_default(),
                sender_name: row.get(9)?,
                summary: content.summary(),
                full: content.full_summary(),
                status: status_from_rank(row.get(11)?),
                mentions: row
                    .get::<_, Option<String>>(31)?
                    .and_then(|mentions| serde_json::from_str(&mentions).ok())
                    .unwrap_or_default(),
            })
        }
        None => None,
    };
    let kind: String = row.get(2)?;
    let participants: String = row.get(13)?;
    Ok(Chat {
        id: row.get(0)?,
        name: row.get(1)?,
        group_subject_known: row.get(18)?,
        kind: kind_from_name(&kind),
        last_activity: row.get(3)?,
        unread: row.get(4)?,
        marked_unread: row.get(20)?,
        archived: row.get(5)?,
        pinned: row.get(6)?,
        pinned_at: row.get(15)?,
        muted_until: row.get(7)?,
        locked: row.get(17)?,
        last,
        participants: serde_json::from_str(&participants).unwrap_or_default(),
        read_only: row.get(14)?,
        labels: Vec::new(),
        ephemeral_expiration: row.get::<_, Option<u32>>(16)?,
        unread_mention: None,
        notification_sound: row
            .get::<_, Option<String>>(19)?
            .and_then(|sound| serde_json::from_str(&sound).ok()),
        favorite: row.get::<_, Option<i64>>(21)?.is_some(),
        favorite_position: row
            .get::<_, Option<i64>>(21)?
            .map_or(0, |position| u32::try_from(position).unwrap_or(u32::MAX)),
        left: row.get(22)?,
        info_locked: row.get(23)?,
        admin: row.get(24)?,
        group_description: row.get(25)?,
        voice_speed: row.get(26)?,
        group_settings: row
            .get::<_, Option<String>>(27)?
            .and_then(|settings| serde_json::from_str(&settings).ok()),
        parent_group_jid: row.get(28)?,
        is_parent_group: row.get(29)?,
        is_default_sub_group: row.get(30)?,
    })
}

/// The columns [`searched_message`] reads, in its order.
const SEARCH_COLUMNS: &str = "chat, id, sender, sender_name, from_me, timestamp, content, status, quoted, reactions, edited, thumbnail, mentions, forwarded, delivered_at, read_at, history_order";

/// The same columns without the preview blob, for rows whose preview is
/// never drawn.
const BARE_COLUMNS: &str = "chat, id, sender, sender_name, from_me, timestamp, content, status, quoted, reactions, edited, NULL AS thumbnail, mentions, forwarded, delivered_at, read_at, history_order";

/// The text a search looks in: text, captions, file names, poll questions,
/// contact names and places, one per line. `Content::text_matching` previews
/// from the same fields.
const SEARCHED_TEXT: &str = "(
    coalesce(json_extract(content, '$.text'), '') || char(10) ||
    coalesce(json_extract(content, '$.caption'), '') || char(10) ||
    coalesce(json_extract(content, '$.file_name'), '') || char(10) ||
    coalesce(json_extract(content, '$.card.document.file_name'), '') || char(10) ||
    coalesce(json_extract(content, '$.question'), '') || char(10) ||
    coalesce(json_extract(content, '$.display_name'), '') || char(10) ||
    coalesce(json_extract(content, '$.name'), '')
)";

/// Lets the archive's SQL call `holds_words(text, words)`: whether `text`,
/// folded by [`crate::util::search_key`], holds every one of `words`, from
/// [`search_words`]. "voce" finds "Você" in the archive as it does in the
/// chat list.
fn register_holds_words(connection: &Connection) -> Result<()> {
    use rusqlite::functions::FunctionFlags;
    connection.create_scalar_function(
        "holds_words",
        2,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |context| {
            let argument = |index| {
                context
                    .get_raw(index)
                    .as_str_or_null()
                    .map_err(|error| rusqlite::Error::UserFunctionError(error.into()))
            };
            let (Some(text), Some(words)) = (argument(0)?, argument(1)?) else {
                return Ok(false);
            };
            let mut key = crate::util::search_key(text);
            // Only a phrase holds a space, and the text may put more than one,
            // or a line break, between the same words.
            if words.contains(' ') {
                key = key.split_whitespace().collect::<Vec<_>>().join(" ");
            }
            Ok(words.split('\n').all(|word| key.contains(word)))
        },
    )
}

/// The words of `needle`, folded as the searched text is, one per line, or
/// `None` for a blank needle.
fn search_words(needle: &str) -> Option<String> {
    let needle = needle.trim();
    (!needle.is_empty()).then(|| {
        let words = crate::util::search_terms(needle);
        // A lone accent folds to nothing; kept as typed, it matches nothing
        // rather than every message.
        if words.is_empty() {
            needle.to_owned()
        } else {
            words.join("\n")
        }
    })
}

/// The whole of `needle` as one phrase, folded as the searched text is, its
/// words one space apart, or `None` for a single word.
fn search_phrase(needle: &str) -> Option<String> {
    let key = crate::util::search_key(needle);
    let words: Vec<&str> = key.split_whitespace().collect();
    (words.len() > 1).then(|| words.join(" "))
}

/// A message from a row of [`SEARCH_COLUMNS`].
fn searched_message(row: &rusqlite::Row<'_>) -> rusqlite::Result<Message> {
    let content: String = row.get(6)?;
    let quoted: Option<String> = row.get(8)?;
    let reactions: String = row.get(9)?;
    let mentions: String = row.get(12)?;
    Ok(Message {
        chat: row.get(0)?,
        id: row.get(1)?,
        sender: row.get(2)?,
        sender_name: row.get(3)?,
        from_me: row.get(4)?,
        timestamp: row.get(5)?,
        content: serde_json::from_str(&content).unwrap_or(Content::Unsupported {
            what: "unreadable".into(),
        }),
        status: status_from_rank(row.get(7)?),
        delivered_at: row.get(14)?,
        read_at: row.get(15)?,
        quoted: quoted.and_then(|quoted| serde_json::from_str(&quoted).ok()),
        reactions: serde_json::from_str(&reactions).unwrap_or_default(),
        history_order: row.get(16)?,
        edited: row.get(10)?,
        mentions: serde_json::from_str(&mentions).unwrap_or_default(),
        forwarded: row.get(13)?,
        thumbnail: row.get(11)?,
    })
}

fn status_rank(status: Delivery) -> i64 {
    match status {
        Delivery::None => 0,
        Delivery::Pending => 1,
        Delivery::Sent => 2,
        Delivery::Delivered => 3,
        Delivery::Read => 4,
        Delivery::Played => 5,
        Delivery::Failed => 6,
    }
}

/// Timestamp column for a remembered delivery stage.
fn stamp_column(status: Delivery) -> Option<&'static str> {
    match status {
        Delivery::Delivered => Some("delivered_at"),
        Delivery::Read | Delivery::Played => Some("read_at"),
        _ => None,
    }
}

fn status_from_rank(rank: i64) -> Delivery {
    match rank {
        1 => Delivery::Pending,
        2 => Delivery::Sent,
        3 => Delivery::Delivered,
        4 => Delivery::Read,
        5 => Delivery::Played,
        6 => Delivery::Failed,
        _ => Delivery::None,
    }
}

fn kind_name(kind: ChatKind) -> &'static str {
    match kind {
        ChatKind::Direct => "direct",
        ChatKind::Group => "group",
        ChatKind::Broadcast => "broadcast",
    }
}

fn kind_from_name(name: &str) -> ChatKind {
    match name {
        "group" => ChatKind::Group,
        "broadcast" => ChatKind::Broadcast,
        _ => ChatKind::Direct,
    }
}

/// The most album items one answer carries. The strip cannot show more, and
/// every item brings its thumbnail with it, so the album is a page of the chat
/// rather than every photo it ever held.
pub const GALLERY_PAGE: usize = 200;

/// `meta` keys for the phone's "Keep chats archived" and when it changed.
const UNARCHIVE_CHATS: &str = "unarchive_chats";
const UNARCHIVE_CHATS_AT: &str = "unarchive_chats_at";
/// `meta` keys for the phone's "Disable link previews" and when it changed.
const LINK_PREVIEWS_DISABLED: &str = "link_previews_disabled";
const LINK_PREVIEWS_DISABLED_AT: &str = "link_previews_disabled_at";

impl Archive {
    /// Unlocks the on-disk archive with its OS keyring key, migrating plaintext
    /// archives before their first encrypted use. Never falls back to plaintext.
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let key = encryption::key_for(path)?;
        Self::open_with_key(path, &key)
    }

    fn open_with_key(path: &Path, key: &[u8; 32]) -> anyhow::Result<Self> {
        Ok(Self::prepare(encryption::open(path, key)?)?)
    }

    /// An encrypted archive with a fixture key, for tests and benchmarks that
    /// must write what a real one writes.
    #[cfg(test)]
    pub(crate) fn open_encrypted_for_test(path: &Path, key: &[u8; 32]) -> anyhow::Result<Self> {
        Self::open_with_key(path, key)
    }

    /// Starts writes that commit together at `end_batch`, for a caller that
    /// cannot hold a `Batch` across its work. Each call must be paired with
    /// one `end_batch`. Batches opened meanwhile nest inside it.
    pub fn begin_batch(&self) -> Result<()> {
        self.connection.execute_batch("SAVEPOINT outer_batch")
    }

    /// Commits the writes since `begin_batch`. When the commit fails, they
    /// roll back, so no transaction is left open.
    pub fn end_batch(&self) -> Result<()> {
        if let Err(error) = self.connection.execute_batch("RELEASE outer_batch") {
            let _ = self
                .connection
                .execute_batch("ROLLBACK TO outer_batch; RELEASE outer_batch");
            return Err(error);
        }
        Ok(())
    }

    /// Whether writes made now may still roll back with an open batch.
    pub fn in_batch(&self) -> bool {
        !self.connection.is_autocommit()
    }

    #[cfg(test)]
    pub(crate) fn in_batch_for_test(&self) -> bool {
        self.in_batch()
    }

    #[cfg(test)]
    pub(crate) fn count_messages_for_test(&self) -> Result<i64> {
        self.connection
            .query_row("SELECT COUNT(*) FROM messages", [], |row| row.get(0))
    }

    pub fn in_memory() -> Result<Self> {
        Self::prepare(Connection::open_in_memory()?)
    }

    fn prepare(connection: Connection) -> Result<Self> {
        connection.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
        register_holds_words(&connection)?;
        connection.execute_batch(SCHEMA)?;
        connection.execute_batch(labels::SCHEMA)?;
        connection.execute_batch(polls::SCHEMA)?;
        connection.execute_batch(drafts::SCHEMA)?;
        connection.execute_batch(stickers::SCHEMA)?;
        connection.execute_batch(favorites::SCHEMA)?;
        connection.execute_batch(stars::SCHEMA)?;
        connection.execute_batch(pins::SCHEMA)?;
        for (table, column, definition) in MIGRATIONS {
            let exists = connection
                .prepare(&format!("PRAGMA table_info({table})"))?
                .query_map([], |row| row.get::<_, String>(1))?
                .any(|name| name.as_deref() == Ok(*column));
            if !exists {
                connection.execute_batch(&format!(
                    "ALTER TABLE {table} ADD COLUMN {column} {definition}"
                ))?;
            }
        }
        // Older versions did not say when a chat was cleared. It was before
        // now, so a pin made from now on is not one the clear took.
        connection.execute(
            "UPDATE chat_removals SET removed_at = ?1 WHERE removed_at IS NULL",
            [crate::util::now()],
        )?;
        connection.execute_batch(broadcast_lists::INDEX)?;
        connection.execute_batch(UNREAD_MENTION_INDEXES)?;
        create_shared_index(&connection)?;
        favorites::adopt_local_marks(&connection)?;
        Self::prune_receipts(&connection)?;
        Ok(Self { connection })
    }

    /// Creates a chat or replaces a phone-number title with a better name. A
    /// chat removed while muted takes that mute back when its row returns,
    /// unless the arriving snapshot carries a newer state of its own.
    pub fn upsert_chat(&self, chat: &Chat) -> Result<()> {
        self.connection.execute(
            "INSERT INTO chats (id, name, kind, last_activity, unread, archived, pinned,
                muted_until, pinned_at, group_subject_known, mute_updated_at, is_parent_group)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7,
                CASE
                    WHEN (SELECT mute_updated_at FROM chat_removals WHERE chat = ?1) IS NOT NULL
                        THEN (SELECT muted_until FROM chat_removals WHERE chat = ?1)
                    WHEN ?8 IS NULL
                        THEN (SELECT muted_until FROM chat_removals WHERE chat = ?1)
                    ELSE ?8
                END,
                ?9, ?10,
                (SELECT mute_updated_at FROM chat_removals WHERE chat = ?1),
                EXISTS(SELECT 1 FROM communities WHERE id = ?1))
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                group_subject_known = excluded.group_subject_known,
                last_activity = MAX(last_activity, excluded.last_activity),
                archived = CASE WHEN archive_updated_at IS NULL THEN excluded.archived ELSE archived END,
                pinned = CASE WHEN pin_updated_at IS NULL THEN excluded.pinned ELSE pinned END,
                pinned_at = CASE WHEN pin_updated_at IS NULL THEN excluded.pinned_at ELSE pinned_at END,
                muted_until = CASE WHEN mute_updated_at IS NULL THEN excluded.muted_until ELSE muted_until END,
                is_parent_group = MAX(is_parent_group, excluded.is_parent_group)",
            params![
                chat.id,
                chat.name,
                kind_name(chat.kind),
                chat.last_activity,
                chat.unread,
                chat.archived,
                chat.pinned,
                chat.muted_until,
                chat.pinned_at,
                chat.group_subject_known,
            ],
        )?;
        Ok(())
    }

    /// Inserts a chat row only when missing, muted as it was before its
    /// removal if it was.
    pub fn ensure_chat(&self, id: &str, name: &str) -> Result<()> {
        self.connection.execute(
            "INSERT OR IGNORE INTO chats (id, name, kind, muted_until, mute_updated_at)
             VALUES (?1, ?2, ?3,
                (SELECT muted_until FROM chat_removals WHERE chat = ?1),
                (SELECT mute_updated_at FROM chat_removals WHERE chat = ?1))",
            params![id, name, kind_name(ChatKind::from_id(id))],
        )?;
        Ok(())
    }

    /// Moves a chat's activity forward to `timestamp` (Unix seconds), never back.
    pub fn touch_activity(&self, id: &str, timestamp: i64) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET last_activity = MAX(last_activity, ?2) WHERE id = ?1",
            params![id, timestamp],
        )?;
        Ok(())
    }

    /// Updates group subject, members, and posting permission. Returns whether
    /// the subject renamed something in the cached communities.
    pub fn set_group_info(
        &self,
        id: &str,
        name: Option<&str>,
        participants: &[String],
        read_only: bool,
    ) -> Result<bool> {
        // Incomplete metadata must not erase a subject learned from history.
        // Keep unresolved subjects eligible for another metadata request.
        let name = name.filter(|name| !name.trim().is_empty());
        let batch = Batch::begin(&self.connection)?;
        self.connection.execute(
            "UPDATE chats SET name = COALESCE(?2, name), participants = ?3, read_only = ?4,
                group_subject_known = CASE WHEN ?2 IS NOT NULL THEN 1 ELSE group_subject_known END
             WHERE id = ?1",
            params![
                id,
                name,
                serde_json::to_string(participants).unwrap_or_else(|_| "[]".into()),
                read_only
            ],
        )?;
        let renamed = match name {
            Some(name) => self.rename_in_communities(id, name)?,
            None => false,
        };
        batch.commit()?;
        Ok(renamed)
    }

    /// Gives a renamed group its new name in the cached communities, whether
    /// it is one of a community's groups or the community itself. Returns
    /// whether it had another name there; one that did not writes nothing.
    fn rename_in_communities(&self, id: &str, name: &str) -> Result<bool> {
        let groups = self.connection.execute(
            "UPDATE community_subgroups SET name = ?2 WHERE subgroup_id = ?1 AND name != ?2",
            params![id, name],
        )?;
        let communities = self.connection.execute(
            "UPDATE communities SET name = ?2 WHERE id = ?1 AND name != ?2",
            params![id, name],
        )?;
        Ok(groups + communities > 0)
    }

    /// Stores a fetched description, keeping an empty value distinct from
    /// metadata that has not been fetched. Preserve nonblank text verbatim.
    pub fn set_group_description(&self, id: &str, description: &str) -> Result<()> {
        let description = if description.trim().is_empty() {
            ""
        } else {
            description
        };
        self.connection.execute(
            "UPDATE chats SET group_description = ?2 WHERE id = ?1",
            params![id, description],
        )?;
        Ok(())
    }

    /// Records a group's community parent and role flags from group metadata.
    pub fn set_group_community_meta(
        &self,
        id: &str,
        parent_group_jid: Option<&str>,
        is_parent_group: bool,
        is_default_sub_group: bool,
    ) -> Result<()> {
        self.connection.execute(
            "UPDATE chats
             SET parent_group_jid = ?2, is_parent_group = ?3, is_default_sub_group = ?4
             WHERE id = ?1",
            params![id, parent_group_jid, is_parent_group, is_default_sub_group],
        )?;
        Ok(())
    }

    /// Replaces cached communities and subgroups inside a nestable savepoint,
    /// propagating links onto existing chat rows.
    ///
    /// Each entry pairs a [`crate::model::CommunityInfo`] with `subgroups_loaded`: when
    /// `false` (transient `get_subgroups` error), that community's previously
    /// cached subgroups and chat links are preserved; when `true`, its cached
    /// subgroups and owned chat links are replaced (even if empty).
    pub fn save_communities(
        &self,
        communities: &[(crate::model::CommunityInfo, bool)],
    ) -> Result<()> {
        let batch = Batch::begin(&self.connection)?;

        // Snapshot previously cached communities and subgroups so failed
        // subgroup lookups can preserve their prior rows and removed/refreshed
        // communities can clean up stale links in `chats` without disturbing
        // group-metadata links for communities outside this snapshot.
        let prev_communities = self.communities()?;
        let prev_ids: std::collections::HashSet<String> =
            prev_communities.iter().map(|c| c.id.clone()).collect();
        let prev_subgroups: std::collections::HashMap<
            String,
            Vec<crate::model::CommunitySubgroup>,
        > = prev_communities
            .into_iter()
            .map(|c| (c.id, c.subgroups))
            .collect();
        let next_ids: std::collections::HashSet<&str> =
            communities.iter().map(|(c, _)| c.id.as_str()).collect();

        // Where each group is now, by the lists that did load.
        let current_parents: std::collections::HashMap<&str, &str> = communities
            .iter()
            .filter(|(_, loaded)| *loaded)
            .flat_map(|(community, _)| {
                community
                    .subgroups
                    .iter()
                    .map(|subgroup| (subgroup.id.as_str(), community.id.as_str()))
            })
            .collect();

        // Clear links for communities no longer present in the participating snapshot.
        for old_id in &prev_ids {
            if !next_ids.contains(old_id.as_str()) {
                self.connection.execute(
                    "UPDATE chats SET is_parent_group = 0 WHERE id = ?1",
                    params![old_id],
                )?;
                self.connection.execute(
                    "UPDATE chats
                     SET parent_group_jid = NULL, is_default_sub_group = 0
                     WHERE parent_group_jid = ?1",
                    params![old_id],
                )?;
            }
        }
        // Reset chat links for communities whose subgroup list was freshly loaded.
        for (community, subgroups_loaded) in communities {
            if *subgroups_loaded {
                self.connection.execute(
                    "UPDATE chats
                     SET parent_group_jid = NULL, is_default_sub_group = 0
                     WHERE parent_group_jid = ?1",
                    params![community.id],
                )?;
            }
        }

        self.connection
            .execute("DELETE FROM community_subgroups", [])?;
        self.connection.execute("DELETE FROM communities", [])?;
        for (community, subgroups_loaded) in communities {
            self.connection.execute(
                "INSERT INTO communities (id, name, description, participant_count)
                 VALUES (?1, ?2, ?3, ?4)",
                params![
                    community.id,
                    community.name,
                    community.description,
                    community.participant_count,
                ],
            )?;
            self.connection.execute(
                "UPDATE chats SET is_parent_group = 1 WHERE id = ?1",
                params![community.id],
            )?;
            let effective_subgroups: &[crate::model::CommunitySubgroup] = if *subgroups_loaded {
                &community.subgroups
            } else {
                prev_subgroups
                    .get(&community.id)
                    .map(Vec::as_slice)
                    .unwrap_or(&[])
            };
            for subgroup in effective_subgroups {
                // A group that moved leaves its old community, even when that
                // community's own list could not be refreshed.
                if !*subgroups_loaded
                    && current_parents
                        .get(subgroup.id.as_str())
                        .is_some_and(|parent| *parent != community.id)
                {
                    continue;
                }
                self.connection.execute(
                    "INSERT INTO community_subgroups (
                        community_id, subgroup_id, name, participant_count,
                        is_default_sub_group, is_general_chat, is_hidden_group
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        community.id,
                        subgroup.id,
                        subgroup.name,
                        subgroup.participant_count,
                        subgroup.is_default_sub_group,
                        subgroup.is_general_chat,
                        subgroup.is_hidden_group,
                    ],
                )?;
                if *subgroups_loaded {
                    self.connection.execute(
                        "UPDATE chats
                         SET parent_group_jid = ?2, is_default_sub_group = ?3
                         WHERE id = ?1",
                        params![subgroup.id, community.id, subgroup.is_default_sub_group],
                    )?;
                }
            }
        }
        batch.commit()?;
        Ok(())
    }

    /// Whether `id` is a WhatsApp Community parent JID (cached in `communities`
    /// or flagged as `is_parent_group` on `chats`). Used to route profile-picture
    /// lookups through `ProfilePictureTarget::Community`.
    pub fn is_community(&self, id: &str) -> bool {
        self.connection
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM communities WHERE id = ?1
                    UNION ALL
                    SELECT 1 FROM chats WHERE id = ?1 AND is_parent_group = 1
                )",
                params![id],
                |row| row.get::<_, bool>(0),
            )
            .unwrap_or(false)
    }

    /// Loads cached communities with their subgroups, announcements first.
    pub fn communities(&self) -> Result<Vec<crate::model::CommunityInfo>> {
        let mut stmt = self.connection.prepare(
            "SELECT id, name, description, participant_count FROM communities ORDER BY name COLLATE NOCASE",
        )?;
        let mut communities: Vec<crate::model::CommunityInfo> = stmt
            .query_map([], |row| {
                Ok(crate::model::CommunityInfo {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    description: row.get(2)?,
                    participant_count: row.get(3)?,
                    subgroups: Vec::new(),
                })
            })?
            .collect::<Result<Vec<_>>>()?;

        let mut sub_stmt = self.connection.prepare(
            "SELECT subgroup_id, name, participant_count, is_default_sub_group, is_general_chat, is_hidden_group
             FROM community_subgroups
             WHERE community_id = ?1
             ORDER BY is_default_sub_group DESC, is_general_chat DESC, name COLLATE NOCASE",
        )?;
        for community in &mut communities {
            community.subgroups = sub_stmt
                .query_map(params![community.id], |row| {
                    Ok(crate::model::CommunitySubgroup {
                        id: row.get(0)?,
                        name: row.get(1)?,
                        participant_count: row.get(2)?,
                        is_default_sub_group: row.get(3)?,
                        is_general_chat: row.get(4)?,
                        is_hidden_group: row.get(5)?,
                    })
                })?
                .collect::<Result<Vec<_>>>()?;
        }
        Ok(communities)
    }

    /// Records a group's permissions and admins, from its metadata or a
    /// change WhatsApp accepted.
    pub fn set_group_settings(&self, id: &str, settings: &GroupSettings) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET group_settings = ?2 WHERE id = ?1",
            params![
                id,
                serde_json::to_string(settings).unwrap_or_else(|_| "{}".into())
            ],
        )?;
        Ok(())
    }

    /// Records the group's members alone, as a member change WhatsApp
    /// accepted leaves them.
    pub fn set_participants(&self, id: &str, participants: &[String]) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET participants = ?2 WHERE id = ?1",
            params![
                id,
                serde_json::to_string(participants).unwrap_or_else(|_| "[]".into())
            ],
        )?;
        Ok(())
    }

    /// Records who may edit the group's name and photo, from its metadata:
    /// whether only admins may, and whether we are one.
    pub fn set_group_rights(&self, id: &str, info_locked: bool, admin: bool) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET info_locked = ?2, group_admin = ?3 WHERE id = ?1",
            params![id, info_locked, admin],
        )?;
        Ok(())
    }

    /// Records a lock or unlock of the group's info announced by WhatsApp,
    /// which leaves our own role as it was.
    pub fn set_info_locked(&self, id: &str, info_locked: bool) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET info_locked = ?2 WHERE id = ?1",
            params![id, info_locked],
        )?;
        Ok(())
    }

    /// Records that we left a group or channel, or that we are back in it.
    /// A durable mark of its own, because `read_only` also covers an
    /// announcement group we are still a member of, and a later metadata
    /// refresh rewrites it.
    pub fn set_left(&self, id: &str, left: bool) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET left = ?2 WHERE id = ?1",
            params![id, left],
        )?;
        Ok(())
    }

    /// Records that the phone holds nothing older for this chat, so asking
    /// it for earlier history again is pointless.
    pub fn set_history_start(&self, id: &str) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET history_start = 1 WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    /// Whether the phone said this chat's history starts at what we hold.
    pub fn history_start(&self, id: &str) -> Result<bool> {
        Ok(self
            .connection
            .query_row(
                "SELECT history_start FROM chats WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or(false))
    }

    /// Renames a chat. Returns whether that renamed something in the cached
    /// communities too.
    pub fn rename_chat(&self, id: &str, name: &str) -> Result<bool> {
        let batch = Batch::begin(&self.connection)?;
        self.connection.execute(
            "UPDATE chats SET name = ?2, group_subject_known = 1 WHERE id = ?1",
            params![id, name],
        )?;
        let renamed = self.rename_in_communities(id, name)?;
        batch.commit()?;
        Ok(renamed)
    }

    /// Apply archive state in timestamp order, like pin and mute, so history
    /// arriving later cannot undo an archive change received from the phone.
    pub fn set_archived_at(&self, id: &str, archived: bool, timestamp: i64) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET archived = ?2, archive_updated_at = ?3 WHERE id = ?1
                AND (archive_updated_at IS NULL OR archive_updated_at <= ?3)",
            params![id, archived, timestamp],
        )?;
        Ok(())
    }

    /// Brings an archived chat back for a message sent at `timestamp`
    /// (milliseconds), as the phone does with "Keep chats archived" off. A
    /// message from before the chat was archived leaves it there.
    pub fn unarchive_for_message(&self, id: &str, timestamp: i64) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET archived = 0, archive_updated_at = ?2 WHERE id = ?1
                AND archived AND (archive_updated_at IS NULL OR archive_updated_at < ?2)",
            params![id, timestamp],
        )?;
        Ok(())
    }

    /// A chat's own notification sound; `None` follows Settings.
    pub fn set_notification_sound(
        &self,
        id: &str,
        sound: Option<&crate::settings::NotificationSound>,
    ) -> Result<()> {
        let sound = sound.map(|sound| serde_json::to_string(sound).unwrap_or_default());
        self.connection.execute(
            "UPDATE chats SET notification_sound = ?2 WHERE id = ?1",
            params![id, sound],
        )?;
        Ok(())
    }

    /// Every chat with a notification sound of its own; an error if any of
    /// them cannot be read.
    pub fn chat_sounds(&self) -> Result<Vec<(String, crate::settings::NotificationSound)>> {
        let mut statement = self.connection.prepare(
            "SELECT id, notification_sound FROM chats WHERE notification_sound IS NOT NULL",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut sounds = Vec::new();
        for row in rows {
            let (id, sound) = row?;
            let sound = serde_json::from_str(&sound).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    1,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?;
            sounds.push((id, sound));
        }
        Ok(sounds)
    }

    /// A chat's sound as a version this one does not know would save it.
    #[cfg(test)]
    pub(crate) fn set_unreadable_sound(&self, id: &str) {
        self.connection
            .execute(
                "UPDATE chats SET notification_sound = '{\"later\":1}' WHERE id = ?1",
                [id],
            )
            .unwrap();
    }

    /// A chat's own voice message speed; `None` follows Settings. Any other
    /// speed is stored as the nearest supported one.
    pub fn set_voice_speed(&self, id: &str, speed: Option<f32>) -> Result<()> {
        let speed = speed.map(crate::audio::supported_speed);
        self.connection.execute(
            "UPDATE chats SET voice_speed = ?2 WHERE id = ?1",
            params![id, speed],
        )?;
        Ok(())
    }

    pub fn set_pinned(&self, id: &str, pinned: bool) -> Result<()> {
        self.set_pinned_at(id, pinned, jiff::Timestamp::now().as_millisecond())
    }

    /// Apply app-state in timestamp order. A later history chunk has no state
    /// version and must not overwrite a pin/unpin already received from sync.
    pub fn set_pinned_at(&self, id: &str, pinned: bool, timestamp: i64) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET pinned = ?2, pinned_at = CASE WHEN ?2 THEN ?3 ELSE 0 END,
                pin_updated_at = ?3 WHERE id = ?1
                AND (pin_updated_at IS NULL OR pin_updated_at <= ?3)",
            params![id, pinned, timestamp],
        )?;
        Ok(())
    }

    pub fn set_muted(&self, id: &str, until: Option<i64>) -> Result<()> {
        self.set_muted_at(id, until, jiff::Timestamp::now().as_millisecond())
    }
    /// Keep mute/unmute actions across history replay, including actions that
    /// precede the initial chat snapshot and older app-state replay.
    pub fn set_muted_at(&self, id: &str, until: Option<i64>, timestamp: i64) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET muted_until = ?2, mute_updated_at = ?3 WHERE id = ?1
                AND (mute_updated_at IS NULL OR mute_updated_at <= ?3)",
            params![id, until, timestamp],
        )?;
        Ok(())
    }

    /// Keeps a mute or unmute of a deleted chat with its removal, for when the
    /// chat returns: a newer one than what is kept, and only while it is gone.
    pub fn set_removed_muted_at(&self, id: &str, until: Option<i64>, timestamp: i64) -> Result<()> {
        self.connection.execute(
            "UPDATE chat_removals SET muted_until = ?2, mute_updated_at = ?3 WHERE chat = ?1
                AND NOT EXISTS(SELECT 1 FROM chats WHERE id = ?1)
                AND (mute_updated_at IS NULL OR mute_updated_at <= ?3)",
            params![id, until, timestamp],
        )?;
        Ok(())
    }

    pub fn set_locked(&self, id: &str, locked: bool) -> Result<()> {
        self.set_locked_at(id, locked, jiff::Timestamp::now().as_millisecond())
    }

    /// Records history metadata only until app-state provides its version.
    pub fn set_locked_snapshot(&self, id: &str, locked: bool) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET locked = ?2 WHERE id = ?1 AND lock_updated_at IS NULL",
            params![id, locked],
        )?;
        Ok(())
    }

    /// Apply lock state in timestamp order, like pin and mute, so an old
    /// replay cannot undo a lock change just received from the phone.
    pub fn set_locked_at(&self, id: &str, locked: bool, timestamp: i64) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET locked = ?2, lock_updated_at = ?3 WHERE id = ?1
                AND (lock_updated_at IS NULL OR lock_updated_at <= ?3)",
            params![id, locked, timestamp],
        )?;
        Ok(())
    }

    /// Applies disappearing-message metadata unless a newer setting is stored.
    pub fn set_ephemeral(&self, id: &str, expiration: u32, setting_timestamp: i64) -> Result<bool> {
        // The phone can report the setting time in milliseconds. Compare in
        // seconds, including a millisecond time an older build stored, or that
        // value outranks every later change.
        let setting_timestamp = if setting_timestamp > 100_000_000_000 {
            setting_timestamp / 1000
        } else {
            setting_timestamp
        };
        Ok(self.connection.execute(
            "UPDATE chats SET ephemeral_expiration = ?2, ephemeral_setting_timestamp = ?3
             WHERE id = ?1 AND (ephemeral_setting_timestamp IS NULL
                 OR CASE WHEN ephemeral_setting_timestamp > 100000000000
                     THEN ephemeral_setting_timestamp / 1000
                     ELSE ephemeral_setting_timestamp END <= ?3)",
            params![id, expiration, setting_timestamp],
        )? > 0)
    }

    /// Returns the chat timer, including zero for an explicitly disabled timer.
    pub fn ephemeral_expiration(&self, id: &str) -> Result<Option<u32>> {
        self.connection
            .query_row(
                "SELECT ephemeral_expiration FROM chats WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()
            .map(Option::flatten)
    }

    pub fn mark_read(&self, id: &str) -> Result<()> {
        let through = self
            .latest_real_message_timestamp(id, i64::MAX)?
            .unwrap_or(0);
        self.connection.execute(
            "UPDATE chats SET unread = 0, marked_unread = 0, pending_unread = NULL,
             read_through = MAX(COALESCE(read_through, 0), ?2) WHERE id = ?1",
            params![id, through],
        )?;
        Ok(())
    }

    /// A zero-unread history snapshot reads real messages through its activity
    /// timestamp, but a protocol-only timer change is not a message position.
    pub fn mark_history_read_through(&self, id: &str, activity: i64) -> Result<()> {
        let through = self
            .latest_real_message_timestamp(id, activity)?
            .unwrap_or(0);
        self.mark_read_through(id, through)
    }

    fn latest_real_message_timestamp(&self, id: &str, through: i64) -> Result<Option<i64>> {
        self.connection.query_row(
            "SELECT MAX(timestamp) FROM messages
                 WHERE chat = ?1 AND id NOT LIKE 'zapfast-timer-%' AND timestamp <= ?2",
            params![id, through],
            |row| row.get(0),
        )
    }

    /// A read on another device covers messages up to its position, not newer
    /// arrivals. Keep the position across restarts and history replays.
    pub fn mark_read_through(&self, id: &str, timestamp: i64) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET read_through = MAX(COALESCE(read_through, 0), ?2),
             unread = MIN(unread, (SELECT COUNT(*) FROM messages
                 WHERE chat = ?1 AND from_me = 0 AND id NOT LIKE 'zapfast-timer-%'
                 AND timestamp > MAX(COALESCE(read_through, 0), ?2))) WHERE id = ?1",
            params![id, timestamp],
        )?;
        Ok(())
    }

    /// A message id disambiguates rapid messages with the same second-level
    /// timestamp. A receipt for the first must leave the later messages unread.
    pub fn mark_read_to(&self, chat: &str, message: &str) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET
             read_through = MAX(COALESCE(read_through, 0),
                 (SELECT timestamp FROM messages WHERE chat = ?1 AND id = ?2)),
             unread = MIN(unread, (SELECT COUNT(*) FROM messages m
                 JOIN messages boundary ON boundary.chat = m.chat AND boundary.id = ?2
                 WHERE m.chat = ?1 AND m.from_me = 0 AND m.id NOT LIKE 'zapfast-timer-%'
                 AND (m.timestamp > boundary.timestamp
                      OR (m.timestamp = boundary.timestamp AND
                          (COALESCE(m.history_order, 9223372036854775807), m.rowid) >
                          (COALESCE(boundary.history_order, 9223372036854775807), boundary.rowid)))))
             WHERE id = ?1 AND EXISTS(SELECT 1 FROM messages WHERE chat = ?1 AND id = ?2)",
            params![chat, message],
        )?;
        Ok(())
    }

    pub fn read_through(&self, id: &str) -> Result<Option<i64>> {
        self.connection
            .query_row(
                "SELECT read_through FROM chats WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()
            .map(Option::flatten)
    }

    pub fn queue_read_sync(&self, id: &str) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET pending_read = read_through WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    pub fn pending_reads(&self) -> Result<Vec<(String, i64)>> {
        self.connection
            .prepare("SELECT id, pending_read FROM chats WHERE pending_read IS NOT NULL")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect()
    }

    pub fn finish_read_sync(&self, id: &str, through: i64) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET pending_read = NULL WHERE id = ?1 AND pending_read <= ?2",
            params![id, through],
        )?;
        Ok(())
    }

    /// Limit a phone snapshot to messages after any more recent read here.
    pub fn history_unread(&self, id: &str, unread: u32) -> Result<u32> {
        let Some(through) = self.read_through(id)? else {
            return Ok(unread);
        };
        let remaining: u32 = self.connection.query_row(
            "SELECT COUNT(*) FROM messages WHERE chat = ?1 AND from_me = 0
             AND id NOT LIKE 'zapfast-timer-%' AND timestamp > ?2",
            params![id, through],
            |row| row.get(0),
        )?;
        Ok(unread.min(remaining))
    }

    /// A count above zero replaces the empty unread mark. A zero count leaves
    /// it alone: the mark is its own sync action.
    pub fn set_unread(&self, id: &str, unread: u32) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET unread = ?2,
             marked_unread = CASE WHEN ?2 > 0 THEN 0 ELSE marked_unread END
             WHERE id = ?1",
            params![id, unread],
        )?;
        Ok(())
    }

    /// Marks a chat with nothing pending as unread, and queues the mark for
    /// the phone and the other linked devices. A chat that counts unread
    /// messages already reads as unread and is left alone. Returns whether the
    /// mark was set.
    pub fn mark_unread(&self, id: &str) -> Result<bool> {
        // The queue holds when the mark was made, so a completion for an
        // earlier mark cannot drop a newer one.
        let at = jiff::Timestamp::now().as_millisecond();
        Ok(self.connection.execute(
            "UPDATE chats SET marked_unread = 1,
             pending_unread = MAX(COALESCE(pending_unread, 0) + 1, ?2)
             WHERE id = ?1 AND unread = 0",
            params![id, at],
        )? > 0)
    }

    /// The phone's own unread mark, from a sync action or a history snapshot.
    /// It replaces a mark still waiting to reach the phone.
    pub fn set_marked_unread(&self, id: &str, marked: bool) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET marked_unread = ?2, pending_unread = NULL WHERE id = ?1",
            params![id, marked],
        )?;
        Ok(())
    }

    /// The unread mark in a history snapshot from the phone. A mark made here
    /// and not sent yet is newer, so it stays.
    pub fn history_marked_unread(&self, id: &str, marked: bool) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET marked_unread = ?2 WHERE id = ?1 AND pending_unread IS NULL",
            params![id, marked],
        )?;
        Ok(())
    }

    /// Chats whose unread mark has not reached the phone yet: the chat, when
    /// the mark was made, and the latest activity the mark covers.
    pub fn pending_unreads(&self) -> Result<Vec<(String, i64, i64)>> {
        self.connection
            .prepare(
                "SELECT id, pending_unread, last_activity FROM chats
                 WHERE pending_unread IS NOT NULL",
            )?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect()
    }

    /// The phone has the unread mark. A mark made again since then stays
    /// queued.
    pub fn finish_unread_sync(&self, id: &str, through: i64) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET pending_unread = NULL WHERE id = ?1 AND pending_unread <= ?2",
            params![id, through],
        )?;
        Ok(())
    }

    /// Returns all chats with their latest message, newest first.
    pub fn chats(&self) -> Result<Vec<Chat>> {
        let mut statement = self.connection.prepare(&format!(
            "SELECT {CHAT_COLUMNS} {CHAT_JOIN} ORDER BY c.last_activity DESC"
        ))?;
        let rows = statement.query_map([], chat_from_row)?;
        rows.collect()
    }

    pub fn chat(&self, id: &str) -> Result<Option<Chat>> {
        let mut statement = self.connection.prepare(&format!(
            "SELECT {CHAT_COLUMNS} {CHAT_JOIN} WHERE c.id = ?1"
        ))?;
        statement.query_row(params![id], chat_from_row).optional()
    }

    pub fn bump_unread(&self, id: &str) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET unread = unread + 1, marked_unread = 0 WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    /// Returns recent incoming message ids and senders for read receipts.
    pub fn unread_incoming(&self, chat: &str, limit: u32) -> Result<Vec<(String, String)>> {
        let mut statement = self.connection.prepare(
            "SELECT id, sender FROM messages WHERE chat = ?1 AND from_me = 0
             AND id NOT LIKE 'zapfast-call-%' AND id NOT LIKE 'zapfast-timer-%'
             AND timestamp >= COALESCE((SELECT read_through FROM chats WHERE id = ?1), -1)
             ORDER BY timestamp DESC, COALESCE(history_order, 9223372036854775807) DESC, rowid DESC LIMIT ?2",
        )?;
        let rows = statement.query_map(params![chat, i64::from(limit)], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
        rows.collect()
    }

    /// Records an attachment's local path.
    pub fn set_media_path(&self, chat: &str, id: &str, path: &Path) -> Result<Option<Message>> {
        self.put_media_path(chat, id, Some(path))
    }

    /// Clears an attachment path so it can be downloaded again.
    pub fn clear_media_path(&self, chat: &str, id: &str) -> Result<Option<Message>> {
        self.put_media_path(chat, id, None)
    }

    fn put_media_path(&self, chat: &str, id: &str, path: Option<&Path>) -> Result<Option<Message>> {
        self.put_media_path_at(chat, id, None, path)
    }

    pub fn put_media_path_at(
        &self,
        chat: &str,
        id: &str,
        card: Option<usize>,
        path: Option<&Path>,
    ) -> Result<Option<Message>> {
        let Some(mut message) = self.message(chat, id)? else {
            return Ok(None);
        };
        let Some(media) = message.content.media_at_mut(card) else {
            return Ok(None);
        };
        media.path = path.map(Path::to_path_buf);
        if self.set_content(chat, id, &message.content, message.edited)? {
            Ok(Some(message))
        } else {
            Ok(None)
        }
    }

    /// Keeps the download keys of a motion photo's clip and marks its photo.
    /// Returns whether an archived photo changed.
    pub fn put_motion_clip(
        &self,
        chat: &str,
        parent: &str,
        sender: &str,
        raw: &[u8],
    ) -> Result<bool> {
        if self.message_gone(chat, parent)? {
            return Ok(false);
        }
        self.connection.execute(
            "INSERT OR REPLACE INTO motion_clips (chat, parent, sender, raw) VALUES (?1, ?2, ?3, ?4)",
            params![chat, parent, sender, raw],
        )?;
        Ok(self
            .connection
            .execute(MARK_MOTION, params![chat, parent])?
            > 0)
    }

    /// The raw video message of a motion photo's clip, from the photo's sender.
    pub fn motion_clip(&self, chat: &str, parent: &str) -> Result<Option<Vec<u8>>> {
        self.connection
            .query_row(
                "SELECT c.raw FROM motion_clips c
                 JOIN messages m ON m.chat = c.chat AND m.id = c.parent AND m.sender = c.sender
                 WHERE c.chat = ?1 AND c.parent = ?2",
                params![chat, parent],
                |row| row.get(0),
            )
            .optional()
    }

    /// Returns whether the photo's updated path was actually written.
    pub fn put_motion_path(&self, chat: &str, id: &str, path: Option<&Path>) -> Result<bool> {
        let Some(mut message) = self.message(chat, id)? else {
            return Ok(false);
        };
        let clip = match &mut message.content {
            Content::Image { motion, .. } => motion.get_or_insert_default(),
            Content::Sticker {
                audio: Some(audio), ..
            } => audio,
            _ => return Ok(false),
        };
        clip.path = path.map(Path::to_path_buf);
        self.set_content(chat, id, &message.content, message.edited)
    }

    /// Returns all recorded motion clip paths.
    pub fn motion_paths(&self) -> Result<Vec<(String, String, PathBuf)>> {
        let mut statement = self.connection.prepare(
            "SELECT chat, id, coalesce(json_extract(content, '$.motion.path'),
                json_extract(content, '$.audio.path')) AS path
             FROM messages WHERE path IS NOT NULL",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                PathBuf::from(row.get::<_, String>(2)?),
            ))
        })?;
        rows.collect()
    }

    /// Returns all recorded attachment paths.
    pub fn media_paths(&self) -> Result<Vec<(String, String, std::path::PathBuf)>> {
        let mut statement = self.connection.prepare(
            "SELECT chat, id, coalesce(json_extract(content, '$.media.path'),
                 json_extract(content, '$.card.image.path'),
                 json_extract(content, '$.card.document.media.path')) AS path
             FROM messages WHERE path IS NOT NULL",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                std::path::PathBuf::from(row.get::<_, String>(2)?),
            ))
        })?;
        rows.collect()
    }

    /// Includes each carousel attachment separately so moves and cache cleanup
    /// never reuse one card's image for another.
    pub fn carousel_media_paths(&self) -> Result<Vec<(String, String, usize, std::path::PathBuf)>> {
        let mut statement = self.connection.prepare(
            "SELECT m.chat, m.id, c.key, json_extract(c.value, '$.image.path') AS image_path
             FROM messages m, json_each(m.content, '$.card.carousel') c WHERE image_path IS NOT NULL",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get::<_, u32>(2)? as usize,
                std::path::PathBuf::from(row.get::<_, String>(3)?),
            ))
        })?;
        rows.collect()
    }

    /// Stores a privacy id mapping and reconciles history already filed under
    /// the privacy id with the canonical phone-number chat.
    pub fn put_lid(&self, lid: &str, pn: &str) -> Result<bool> {
        let transaction = Batch::begin(&self.connection)?;
        let lid_chat = format!("{lid}@lid");
        let phone_chat = format!("{pn}@s.whatsapp.net");
        Self::merge_group_recipient(&transaction, &lid_chat, &phone_chat)?;
        let favorite = Self::move_favorite(&transaction, &lid_chat, &phone_chat)?;
        self.connection.execute(
            "INSERT INTO lids (lid, pn) VALUES (?1, ?2) ON CONFLICT(lid) DO UPDATE SET pn = excluded.pn",
            params![lid, pn],
        )?;
        self.connection.execute(
            "INSERT INTO chat_removals (chat, through, muted_until, mute_updated_at, removed_at)
             SELECT ?2, through, muted_until, mute_updated_at, removed_at
             FROM chat_removals WHERE chat = ?1
             ON CONFLICT(chat) DO UPDATE SET
                through = MAX(through, excluded.through),
                removed_at = CASE WHEN excluded.through > through THEN excluded.removed_at
                    WHEN excluded.through < through THEN removed_at
                    ELSE COALESCE(MAX(removed_at, excluded.removed_at),
                        removed_at, excluded.removed_at) END,
                muted_until = CASE
                    WHEN (excluded.muted_until IS NOT NULL OR excluded.mute_updated_at IS NOT NULL)
                     AND ((chat_removals.muted_until IS NULL
                           AND chat_removals.mute_updated_at IS NULL)
                          OR (excluded.mute_updated_at IS NOT NULL
                              AND (chat_removals.mute_updated_at IS NULL
                                   OR excluded.mute_updated_at
                                       > chat_removals.mute_updated_at)))
                    THEN excluded.muted_until
                    ELSE chat_removals.muted_until END,
                mute_updated_at = CASE
                    WHEN (excluded.muted_until IS NOT NULL OR excluded.mute_updated_at IS NOT NULL)
                     AND ((chat_removals.muted_until IS NULL
                           AND chat_removals.mute_updated_at IS NULL)
                          OR (excluded.mute_updated_at IS NOT NULL
                              AND (chat_removals.mute_updated_at IS NULL
                                   OR excluded.mute_updated_at
                                       > chat_removals.mute_updated_at)))
                    THEN excluded.mute_updated_at
                    ELSE chat_removals.mute_updated_at END",
            params![lid_chat, phone_chat],
        )?;
        self.connection.execute(
            "INSERT INTO message_removals (account, chat, id)
             SELECT account, chat, id FROM pending_message_removals WHERE confirmed = 1 AND chat IN (?1, ?2)
             AND account = (SELECT value FROM meta WHERE key = 'me_pn')
             ON CONFLICT(chat, id) DO UPDATE SET account = excluded.account",
            params![lid_chat, phone_chat],
        )?;
        self.connection.execute(
            "INSERT INTO message_removals (account, chat, id)
             SELECT account, ?2, id FROM message_removals WHERE chat = ?1
             AND account = COALESCE((SELECT value FROM meta WHERE key = 'me_pn'), '')
             ON CONFLICT(chat, id) DO UPDATE SET account = excluded.account",
            params![lid_chat, phone_chat],
        )?;
        self.connection.execute(
            "INSERT INTO message_removals (account, chat, id)
             SELECT account, ?1, id FROM message_removals WHERE chat = ?2
             AND account = COALESCE((SELECT value FROM meta WHERE key = 'me_pn'), '')
             ON CONFLICT(chat, id) DO UPDATE SET account = excluded.account",
            params![lid_chat, phone_chat],
        )?;
        self.connection.execute(
            "INSERT INTO pending_message_removals (account, chat, id, confirmed)
             SELECT account, ?2, id, confirmed FROM pending_message_removals WHERE chat = ?1
             ON CONFLICT(chat, id) DO UPDATE SET
                confirmed = CASE WHEN pending_message_removals.account = excluded.account
                    THEN MAX(pending_message_removals.confirmed, excluded.confirmed) ELSE 0 END,
                account = excluded.account",
            params![lid_chat, phone_chat],
        )?;
        self.connection.execute(
            "DELETE FROM pending_message_removals WHERE chat = ?1",
            params![lid_chat],
        )?;
        // Statuses filed under the privacy id join the phone-number poster.
        self.connection.execute(
            "UPDATE statuses SET sender = ?2 WHERE sender = ?1",
            params![lid_chat, phone_chat],
        )?;
        // So do the pins they made, in any chat: the notice names them.
        self.connection.execute(
            "UPDATE message_pins SET sender = ?2 WHERE sender = ?1",
            params![lid_chat, phone_chat],
        )?;
        let removed = self.connection.execute(
            "DELETE FROM messages WHERE chat IN (?1, ?2) AND id IN
             (SELECT id FROM message_removals WHERE chat = ?1
                AND account = COALESCE((SELECT value FROM meta WHERE key = 'me_pn'), ''))",
            params![phone_chat, lid_chat],
        )?;
        self.connection.execute(
            "DELETE FROM pending_message_removals WHERE chat IN (?1, ?2) AND id IN
             (SELECT id FROM message_removals WHERE chat = ?1
                AND account = COALESCE((SELECT value FROM meta WHERE key = 'me_pn'), ''))",
            params![phone_chat, lid_chat],
        )?;
        // Mapping can arrive after messages were synced under the LID. Keep
        // those messages and chat-scoped state reachable through the PN chat.
        let had_lid_chat: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM chats WHERE id = ?1)",
            params![lid_chat],
            |row| row.get(0),
        )?;
        transaction.execute(
            "INSERT OR IGNORE INTO chats (id, name, kind, last_activity, unread, archived, pinned, muted_until, pinned_at, group_subject_known)
             SELECT ?2, name, kind, last_activity, unread, archived, pinned, muted_until, pinned_at, group_subject_known
             FROM chats WHERE id = ?1",
            params![lid_chat, phone_chat],
        )?;
        // Before the messages move: each chat counts its newest ones, which are
        // the other chat's as well when both ids carried them.
        let unread = self.unread_of_both(&lid_chat, &phone_chat)?;
        let copies = self.duplicate_copies(&lid_chat, &phone_chat)?;
        transaction.execute(
            "INSERT INTO messages (chat, id, sender, sender_name, from_me, timestamp, content, status, quoted, reactions, edited, raw, thumbnail, mentions, forwarded, delivered_at, read_at, history_order, broadcast_list)
             SELECT ?2, id, sender, sender_name, from_me, timestamp, content, status, quoted, reactions, edited, raw, thumbnail, mentions, forwarded, delivered_at, read_at, history_order, broadcast_list
             FROM messages WHERE chat = ?1 AND (
                timestamp > COALESCE((SELECT through FROM chat_removals WHERE chat = ?2), -1)
                OR EXISTS (SELECT 1 FROM stars s
                    WHERE s.chat = messages.chat AND s.id = messages.id AND s.starred = 1)
             )
             ON CONFLICT(chat, id) DO UPDATE SET
                content = CASE WHEN excluded.edited > messages.edited THEN excluded.content ELSE messages.content END,
                sender_name = COALESCE(messages.sender_name, excluded.sender_name),
                status = MAX(messages.status, excluded.status),
                quoted = COALESCE(messages.quoted, excluded.quoted),
                reactions = CASE WHEN messages.reactions = '[]' THEN excluded.reactions ELSE messages.reactions END,
                edited = MAX(messages.edited, excluded.edited),
                raw = COALESCE(messages.raw, excluded.raw),
                thumbnail = COALESCE(messages.thumbnail, excluded.thumbnail),
                mentions = CASE WHEN excluded.edited > messages.edited OR messages.mentions = '[]'
                    THEN excluded.mentions ELSE messages.mentions END,
                forwarded = MAX(messages.forwarded, excluded.forwarded),
                delivered_at = COALESCE(messages.delivered_at, excluded.delivered_at),
                read_at = COALESCE(messages.read_at, excluded.read_at),
                history_order = COALESCE(messages.history_order, excluded.history_order),
                broadcast_list = COALESCE(messages.broadcast_list, excluded.broadcast_list)",
            params![lid_chat, phone_chat],
        )?;
        // Keep the old key too: the phone can replay a call under either id.
        transaction.execute(
            "INSERT OR IGNORE INTO cleared_calls (chat, id)
             SELECT ?2, id FROM cleared_calls WHERE chat = ?1",
            params![lid_chat, phone_chat],
        )?;
        Self::move_message_metadata(&transaction, &lid_chat, &phone_chat)?;
        self.settle_duplicates(&phone_chat, copies, Reactions::Kept)?;
        transaction.execute(
            "INSERT OR IGNORE INTO polls (chat, id, creator, secret) SELECT ?2, id, creator, secret FROM polls WHERE chat = ?1",
            params![lid_chat, phone_chat],
        )?;
        transaction.execute(
            "INSERT OR IGNORE INTO poll_history (chat, id) SELECT ?2, id FROM poll_history WHERE chat = ?1",
            params![lid_chat, phone_chat],
        )?;
        transaction.execute(
            "INSERT INTO poll_votes (chat, poll, voter, sender, update_id, at, from_me, choices, encrypted, attempted)
             SELECT ?2, poll, voter, sender, update_id, at, from_me, choices, encrypted, attempted FROM poll_votes WHERE chat = ?1
             ON CONFLICT(chat, poll, voter) DO UPDATE SET
                sender = excluded.sender, update_id = excluded.update_id, at = excluded.at,
                from_me = excluded.from_me, choices = excluded.choices,
                encrypted = excluded.encrypted, attempted = excluded.attempted
             WHERE (excluded.at, excluded.update_id) > (poll_votes.at, poll_votes.update_id)
                OR ((excluded.at, excluded.update_id) = (poll_votes.at, poll_votes.update_id)
                    AND poll_votes.choices IS NULL AND excluded.choices IS NOT NULL)",
            params![lid_chat, phone_chat],
        )?;
        transaction.execute(
            "INSERT OR IGNORE INTO local_chat_labels (chat, label) SELECT ?2, label FROM local_chat_labels WHERE chat = ?1",
            params![lid_chat, phone_chat],
        )?;
        transaction.execute(
            "INSERT INTO drafts (chat, text, updated_at) SELECT ?2, text, updated_at FROM drafts WHERE chat = ?1
             ON CONFLICT(chat) DO UPDATE SET text = excluded.text, updated_at = excluded.updated_at
             WHERE excluded.updated_at > drafts.updated_at",
            params![lid_chat, phone_chat],
        )?;
        let changed = self.connection.execute(
            "INSERT INTO chats (id, name, kind, pinned, pinned_at, pin_updated_at,
                muted_until, mute_updated_at, locked, lock_updated_at, archived, archive_updated_at)
             SELECT ?2, ?3, 'direct', pinned, pinned_at, pin_updated_at,
                muted_until, mute_updated_at, locked, lock_updated_at, archived, archive_updated_at
                FROM chats WHERE id = ?1
                AND (pin_updated_at IS NOT NULL OR mute_updated_at IS NOT NULL
                    OR lock_updated_at IS NOT NULL OR locked OR archive_updated_at IS NOT NULL)
             ON CONFLICT(id) DO UPDATE SET
                pinned = CASE WHEN excluded.pin_updated_at >= COALESCE(pin_updated_at, -1)
                    THEN excluded.pinned ELSE pinned END,
                pinned_at = CASE WHEN excluded.pin_updated_at >= COALESCE(pin_updated_at, -1)
                    THEN excluded.pinned_at ELSE pinned_at END,
                pin_updated_at = NULLIF(MAX(COALESCE(pin_updated_at, -1), COALESCE(excluded.pin_updated_at, -1)), -1),
                muted_until = CASE WHEN excluded.mute_updated_at >= COALESCE(mute_updated_at, -1)
                    THEN excluded.muted_until ELSE muted_until END,
                mute_updated_at = NULLIF(MAX(COALESCE(mute_updated_at, -1), COALESCE(excluded.mute_updated_at, -1)), -1),
                locked = CASE WHEN excluded.lock_updated_at >= COALESCE(lock_updated_at, -1)
                    THEN excluded.locked
                    WHEN lock_updated_at IS NULL AND excluded.lock_updated_at IS NULL
                    THEN MAX(locked, excluded.locked) ELSE locked END,
                lock_updated_at = NULLIF(MAX(COALESCE(lock_updated_at, -1), COALESCE(excluded.lock_updated_at, -1)), -1),
                archived = CASE WHEN excluded.archive_updated_at >= COALESCE(archive_updated_at, -1)
                    THEN excluded.archived ELSE archived END,
                archive_updated_at = NULLIF(MAX(COALESCE(archive_updated_at, -1), COALESCE(excluded.archive_updated_at, -1)), -1)",
            params![lid_chat, phone_chat, pn],
        )?;
        transaction.execute(
            "UPDATE chats SET
                name = CASE WHEN name = '' OR name = ?2 THEN (SELECT name FROM chats WHERE id = ?1) ELSE name END,
                last_activity = MAX(last_activity, (SELECT last_activity FROM chats WHERE id = ?1)),
                unread = MAX(unread, (SELECT unread FROM chats WHERE id = ?1), ?5),
                read_through = CASE WHEN read_through IS NULL THEN (SELECT read_through FROM chats WHERE id = ?1)
                    WHEN (SELECT read_through FROM chats WHERE id = ?1) IS NULL THEN read_through
                    ELSE MAX(read_through, (SELECT read_through FROM chats WHERE id = ?1)) END,
                pending_read = CASE WHEN pending_read IS NULL THEN (SELECT pending_read FROM chats WHERE id = ?1)
                    WHEN (SELECT pending_read FROM chats WHERE id = ?1) IS NULL THEN pending_read
                    ELSE MAX(pending_read, (SELECT pending_read FROM chats WHERE id = ?1)) END,
                marked_unread = MAX(marked_unread, COALESCE((SELECT marked_unread FROM chats WHERE id = ?1), 0)),
                pending_unread = CASE WHEN pending_unread IS NULL THEN (SELECT pending_unread FROM chats WHERE id = ?1)
                    WHEN (SELECT pending_unread FROM chats WHERE id = ?1) IS NULL THEN pending_unread
                    ELSE MAX(pending_unread, (SELECT pending_unread FROM chats WHERE id = ?1)) END,
                ephemeral_expiration = CASE
                    WHEN (SELECT ephemeral_setting_timestamp FROM chats WHERE id = ?1) IS NOT NULL
                        AND (ephemeral_setting_timestamp IS NULL OR (SELECT CASE WHEN ephemeral_setting_timestamp > 100000000000 THEN ephemeral_setting_timestamp / 1000 ELSE ephemeral_setting_timestamp END FROM chats WHERE id = ?1)
                            >= CASE WHEN ephemeral_setting_timestamp > 100000000000 THEN ephemeral_setting_timestamp / 1000 ELSE ephemeral_setting_timestamp END)
                    THEN (SELECT ephemeral_expiration FROM chats WHERE id = ?1)
                    ELSE ephemeral_expiration END,
                ephemeral_setting_timestamp = CASE WHEN ephemeral_setting_timestamp IS NULL THEN (SELECT CASE WHEN ephemeral_setting_timestamp > 100000000000 THEN ephemeral_setting_timestamp / 1000 ELSE ephemeral_setting_timestamp END FROM chats WHERE id = ?1)
                    WHEN (SELECT ephemeral_setting_timestamp FROM chats WHERE id = ?1) IS NULL THEN CASE WHEN ephemeral_setting_timestamp > 100000000000 THEN ephemeral_setting_timestamp / 1000 ELSE ephemeral_setting_timestamp END
                    ELSE MAX(CASE WHEN ephemeral_setting_timestamp > 100000000000 THEN ephemeral_setting_timestamp / 1000 ELSE ephemeral_setting_timestamp END, (SELECT CASE WHEN ephemeral_setting_timestamp > 100000000000 THEN ephemeral_setting_timestamp / 1000 ELSE ephemeral_setting_timestamp END FROM chats WHERE id = ?1)) END,
                notification_sound = COALESCE(notification_sound, (SELECT notification_sound FROM chats WHERE id = ?1)),
                voice_speed = COALESCE(voice_speed, (SELECT voice_speed FROM chats WHERE id = ?1)),
                history_start = MAX(history_start, COALESCE((SELECT history_start FROM chats WHERE id = ?1), 0))
             WHERE id = ?4 AND EXISTS(SELECT 1 FROM chats WHERE id = ?1)",
            params![lid_chat, pn, phone_chat, phone_chat, unread],
        )?;
        // A mute saved for the removed chat outlives the merge. The privacy id
        // may have recreated the row unmuted, so restore it unless the merged
        // row carries a state of its own at the same or a later timestamp.
        let restored = transaction.execute(
            "UPDATE chats SET
                muted_until = (SELECT muted_until FROM chat_removals WHERE chat = ?1),
                mute_updated_at = (SELECT mute_updated_at FROM chat_removals WHERE chat = ?1)
             WHERE id = ?1
               AND EXISTS (SELECT 1 FROM chat_removals WHERE chat = ?1
                   AND (muted_until IS NOT NULL OR mute_updated_at IS NOT NULL))
               AND (mute_updated_at IS NULL
                   OR mute_updated_at < COALESCE(
                       (SELECT mute_updated_at FROM chat_removals WHERE chat = ?1), -1))",
            params![phone_chat],
        )?;
        self.purge_chat_rows(&lid_chat)?;
        transaction.execute("DELETE FROM chats WHERE id = ?1", params![lid_chat])?;
        transaction.commit()?;
        Ok(changed > 0 || favorite || removed > 0 || had_lid_chat || restored > 0)
    }

    /// How many distinct messages the unread counts of `from` and `to` cover,
    /// past the read position of either and `to`'s removal point.
    fn unread_of_both(&self, from: &str, to: &str) -> Result<i64> {
        const NEWEST_UNREAD: &str = "SELECT id, timestamp FROM messages
             WHERE chat = {chat} AND from_me = 0 AND id NOT LIKE 'zapfast-timer-%'
             ORDER BY timestamp DESC, COALESCE(history_order, 9223372036854775807) DESC, rowid DESC
             LIMIT COALESCE((SELECT unread FROM chats WHERE id = {chat}), 0)";
        self.connection.query_row(
            &format!(
                "SELECT COUNT(DISTINCT id) FROM
                 (SELECT * FROM ({}) UNION ALL SELECT * FROM ({}))
                 WHERE timestamp > MAX(
                    COALESCE((SELECT MAX(read_through) FROM chats WHERE id IN (?1, ?2)), -1),
                    COALESCE((SELECT through FROM chat_removals WHERE chat = ?2), -1))",
                NEWEST_UNREAD.replace("{chat}", "?1"),
                NEWEST_UNREAD.replace("{chat}", "?2"),
            ),
            params![from, to],
            |row| row.get(0),
        )
    }

    /// Both copies of each message that merging `from` into `to` meets and
    /// on which they differ: the rows of `from` past `to`'s removal point
    /// that `to` holds as well. Raw messages are not read here: a merge
    /// fetches one only for the copy whose content it takes.
    fn duplicate_copies(&self, from: &str, to: &str) -> Result<Vec<(String, [MessageCopy; 2])>> {
        let mut statement = self.connection.prepare(
            "SELECT f.id, f.content, f.edited, f.reactions, t.content, t.edited, t.reactions
             FROM messages f JOIN messages t ON t.chat = ?2 AND t.id = f.id
             WHERE f.chat = ?1 AND f.timestamp > COALESCE(
                (SELECT through FROM chat_removals WHERE chat = ?2), -1)
             AND (f.content <> t.content OR f.reactions <> t.reactions)
             ORDER BY f.id",
        )?;
        let rows = statement.query_map(params![from, to], |row| {
            Ok((
                row.get::<_, String>(0)?,
                [
                    MessageCopy::new(from, row.get(1)?, row.get(2)?, &row.get::<_, String>(3)?),
                    MessageCopy::new(to, row.get(4)?, row.get(5)?, &row.get::<_, String>(6)?),
                ],
            ))
        })?;
        rows.collect()
    }

    fn stored_copy(&self, chat: &str, id: &str) -> Result<Option<MessageCopy>> {
        self.connection
            .query_row(
                "SELECT content, edited, reactions FROM messages WHERE chat = ?1 AND id = ?2",
                params![chat, id],
                |row| {
                    Ok(MessageCopy::new(
                        chat,
                        row.get(0)?,
                        row.get(1)?,
                        &row.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()
    }

    /// Settles a merged message that `chat` met twice, after the merge's
    /// upsert kept one copy's content. `copies` are the copy merged in and
    /// the copy that was there, as they were before it.
    ///
    /// Content this build cannot read, which a newer build wrote, is kept as
    /// it is. Otherwise a deletion for everyone on either copy stands; real
    /// content beats a placeholder (unsupported or unreadable, or phone-only
    /// other than view-once, which is final), together with its raw
    /// message; and a file either copy downloaded stays. With
    /// [`Reactions::Both`] the reactions of both copies are kept, one per
    /// person; with [`Reactions::Kept`] they stay as the upsert left them.
    fn settle_duplicates(
        &self,
        chat: &str,
        copies: Vec<(String, [MessageCopy; 2])>,
        reactions: Reactions,
    ) -> Result<()> {
        for (id, copies) in copies {
            let Some(row) = self.stored_copy(chat, &id)? else {
                continue;
            };
            let [_, there] = &copies;
            if there.content.is_none() {
                // What was there cannot be read here: it stays as it was.
                if row.json != there.json || row.edited != there.edited {
                    self.connection.execute(
                        "UPDATE messages SET content = ?3, edited = ?4 WHERE chat = ?1 AND id = ?2",
                        params![chat, id, there.json, there.edited],
                    )?;
                }
            } else if let Some(kept) = &row.content {
                self.settle_content(chat, &id, kept, row.edited, &copies)?;
            }
            if reactions == Reactions::Both {
                self.merge_reactions(chat, &id, &row.reactions, &copies)?;
            }
        }
        Ok(())
    }

    fn settle_content(
        &self,
        chat: &str,
        id: &str,
        kept: &Content,
        kept_edited: bool,
        copies: &[MessageCopy; 2],
    ) -> Result<()> {
        if copies
            .iter()
            .any(|copy| matches!(copy.content, Some(Content::Revoked)))
        {
            if !matches!(kept, Content::Revoked) {
                self.set_content(chat, id, &Content::Revoked, false)?;
            }
            return Ok(());
        }
        let real = if replaceable(kept) {
            copies.iter().find(|copy| {
                copy.content
                    .as_ref()
                    .is_none_or(|content| !replaceable(content))
            })
        } else {
            None
        };
        if let Some(real) = real {
            self.connection.execute(
                "UPDATE messages SET raw = COALESCE(
                    (SELECT raw FROM messages WHERE chat = ?3 AND id = ?2), raw)
                 WHERE chat = ?1 AND id = ?2",
                params![chat, id, real.chat],
            )?;
        }
        let (mut content, edited) = match real {
            Some(real) => match &real.content {
                Some(content) => (content.clone(), real.edited),
                None => {
                    // Real content from a newer build goes in as it is stored.
                    self.connection.execute(
                        "UPDATE messages SET content = ?3, edited = ?4 WHERE chat = ?1 AND id = ?2",
                        params![chat, id, real.json, real.edited],
                    )?;
                    return Ok(());
                }
            },
            None => (kept.clone(), kept_edited),
        };
        for copy in copies {
            if let Some(other) = &copy.content {
                content.fill_local_paths(other);
            }
        }
        if content != *kept || edited != kept_edited {
            self.set_content(chat, id, &content, edited)?;
        }
        Ok(())
    }

    /// Adds the reactions of both copies to the kept row's, one per person:
    /// a reactor known by a privacy id counts as its phone number. Where
    /// both copies hold one from the same person, the kept row's stays.
    fn merge_reactions(
        &self,
        chat: &str,
        id: &str,
        kept: &[crate::model::Reaction],
        copies: &[MessageCopy; 2],
    ) -> Result<()> {
        let mut merged = kept.to_vec();
        let mut people = kept
            .iter()
            .map(|reaction| self.reactor(&reaction.sender))
            .collect::<Result<Vec<_>>>()?;
        for reaction in copies.iter().flat_map(|copy| &copy.reactions) {
            let person = self.reactor(&reaction.sender)?;
            if !people.contains(&person) {
                merged.push(crate::model::Reaction {
                    sender: person.clone(),
                    ..reaction.clone()
                });
                people.push(person);
            }
        }
        if merged != kept {
            self.connection.execute(
                "UPDATE messages SET reactions = ?3 WHERE chat = ?1 AND id = ?2",
                params![chat, id, serde_json::to_string(&merged).unwrap_or_default()],
            )?;
        }
        Ok(())
    }

    /// A reactor's phone-number id, when they reacted under a privacy id
    /// whose number is known.
    fn reactor(&self, sender: &str) -> Result<String> {
        let Some(lid) = sender.strip_suffix("@lid") else {
            return Ok(sender.to_owned());
        };
        let pn: Option<String> = self
            .connection
            .query_row("SELECT pn FROM lids WHERE lid = ?1", params![lid], |row| {
                row.get(0)
            })
            .optional()?;
        Ok(pn.map_or_else(|| sender.to_owned(), |pn| format!("{pn}@s.whatsapp.net")))
    }

    pub fn lids(&self) -> Result<Vec<(String, String)>> {
        let mut statement = self.connection.prepare("SELECT lid, pn FROM lids")?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect()
    }

    /// Upserts a message, preserves the furthest delivery state, and updates
    /// chat activity. `raw` contains attachment metadata.
    ///
    /// Both preservation rules run inside the UPSERT: the stored delivery state
    /// only moves forward, and a history row that arrives without reactions
    /// keeps the reactions already stored. Inserting a message is therefore one
    /// write instead of a read followed by a write.
    pub fn insert_message(&self, message: &Message, raw: Option<&[u8]>) -> Result<()> {
        if self.message_removed(&message.chat, &message.id)? {
            return Ok(());
        }
        // Preparing this costs more than running it: it compiles the checks of
        // every index on the table.
        let mut insert = self.connection.prepare_cached(
            "INSERT INTO messages (chat, id, sender, sender_name, from_me, timestamp, content, status, quoted, reactions, edited, raw, thumbnail, mentions, forwarded, delivered_at, read_at, history_order)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?19)
             ON CONFLICT(chat, id) DO UPDATE SET
                history_order = COALESCE(excluded.history_order, messages.history_order),
                sender_name = COALESCE(excluded.sender_name, sender_name),
                content = excluded.content,
                status = CASE
                    WHEN messages.status > excluded.status AND excluded.status <> ?18
                    THEN messages.status
                    ELSE excluded.status
                END,
                quoted = COALESCE(excluded.quoted, quoted),
                reactions = CASE
                    WHEN excluded.reactions = '[]' THEN messages.reactions
                    ELSE excluded.reactions
                END,
                edited = excluded.edited,
                raw = COALESCE(excluded.raw, raw),
                thumbnail = COALESCE(excluded.thumbnail, thumbnail),
                mentions = excluded.mentions,
                forwarded = excluded.forwarded,
                delivered_at = COALESCE(delivered_at, excluded.delivered_at),
                read_at = COALESCE(read_at, excluded.read_at)",
        )?;
        insert.execute(params![
            message.chat,
            message.id,
            message.sender,
            message.sender_name,
            message.from_me,
            message.timestamp,
            serde_json::to_string(&message.content).unwrap_or_default(),
            status_rank(message.status),
            message
                .quoted
                .as_ref()
                .map(|quoted| serde_json::to_string(quoted).unwrap_or_default()),
            serde_json::to_string(&message.reactions).unwrap_or_default(),
            message.edited,
            raw,
            message.thumbnail.as_deref(),
            serde_json::to_string(&message.mentions).unwrap_or_default(),
            message.forwarded,
            message.delivered_at,
            message.read_at,
            // An explicit failure still writes over a further state.
            status_rank(Delivery::Failed),
            message.history_order,
        ])?;
        if matches!(message.content, Content::Image { motion: None, .. }) {
            self.connection
                .execute(MARK_MOTION, params![message.chat, message.id])?;
        }
        self.connection.execute(
            "UPDATE chats SET last_activity = MAX(last_activity, ?2) WHERE id = ?1",
            params![message.chat, message.timestamp],
        )?;
        Ok(())
    }

    /// Returns up to `limit` messages before an optional timestamp/id boundary,
    /// in ascending order.
    pub fn messages(
        &self,
        chat: &str,
        before: Option<(i64, &str)>,
        limit: usize,
    ) -> Result<Vec<Message>> {
        let mut statement = self.connection.prepare(
            "SELECT id, sender, sender_name, from_me, timestamp, content, status, quoted, reactions, edited, thumbnail, mentions, forwarded, delivered_at, read_at, history_order
             FROM messages
             WHERE chat = ?1 AND (timestamp < ?2 OR (timestamp = ?2 AND (COALESCE(history_order, 9223372036854775807), rowid) <
                 (SELECT COALESCE(history_order, 9223372036854775807), rowid
                  FROM messages WHERE chat = ?1 AND id = ?3)))
             ORDER BY timestamp DESC, COALESCE(history_order, 9223372036854775807) DESC, rowid DESC
             LIMIT ?4",
        )?;
        let (before_time, before_id) = before.unwrap_or((i64::MAX, ""));
        let rows =
            statement.query_map(params![chat, before_time, before_id, limit as i64], |row| {
                let content: String = row.get(5)?;
                let quoted: Option<String> = row.get(7)?;
                let reactions: String = row.get(8)?;
                let mentions: String = row.get(11)?;
                Ok(Message {
                    id: row.get(0)?,
                    chat: chat.to_owned(),
                    sender: row.get(1)?,
                    sender_name: row.get(2)?,
                    from_me: row.get(3)?,
                    timestamp: row.get(4)?,
                    content: serde_json::from_str(&content).unwrap_or(Content::Unsupported {
                        what: "unreadable".into(),
                    }),
                    status: status_from_rank(row.get(6)?),
                    delivered_at: row.get(13)?,
                    read_at: row.get(14)?,
                    quoted: quoted.and_then(|quoted| serde_json::from_str(&quoted).ok()),
                    reactions: serde_json::from_str(&reactions).unwrap_or_default(),
                    history_order: row.get(15)?,
                    edited: row.get(9)?,
                    mentions: serde_json::from_str(&mentions).unwrap_or_default(),
                    forwarded: row.get(12)?,
                    thumbnail: row.get(10)?,
                })
            })?;
        let mut messages: Vec<Message> = rows.collect::<Result<_>>()?;
        messages.reverse();
        self.name_quoted_mentions(&mut messages)?;
        Ok(messages)
    }

    /// Gives a quote kept without its mentions those of the message it
    /// quotes, so it names people instead of showing their privacy ids.
    fn name_quoted_mentions(&self, messages: &mut [Message]) -> Result<()> {
        let mut statement = self
            .connection
            .prepare_cached("SELECT mentions FROM messages WHERE chat = ?1 AND id = ?2")?;
        for message in messages {
            let Some(quoted) = &mut message.quoted else {
                continue;
            };
            if !quoted.mentions.is_empty() || !quoted.summary.contains('@') {
                continue;
            }
            let chat = quoted.chat.as_deref().unwrap_or(&message.chat);
            quoted.mentions = statement
                .query_row(params![chat, quoted.id], |row| row.get::<_, String>(0))
                .optional()?
                .and_then(|mentions| serde_json::from_str(&mentions).ok())
                .unwrap_or_default();
        }
        Ok(())
    }

    /// Searches one chat, optionally inside a Unix-second range (`from`
    /// inclusive, `until` exclusive). Same fields as the global search.
    ///
    /// An empty needle matches everything in the range, so the day filter
    /// works on its own. Newest first, the order the pane lists them in.
    pub fn search_chat_messages(
        &self,
        chat: &str,
        needle: &str,
        from: Option<i64>,
        until: Option<i64>,
        limit: usize,
    ) -> Result<Vec<Message>> {
        // Concrete bounds rather than `?2 IS NULL OR ...`, so SQLite walks the
        // `(chat, timestamp)` index over just the range.
        let sql = format!(
            "SELECT {SEARCH_COLUMNS}
             FROM messages
             WHERE chat = ?1 AND timestamp >= ?2 AND timestamp < ?3
             AND json_valid(content)
             AND json_extract(content, '$.kind') != 'disappearing_timer'
             AND (?4 IS NULL OR holds_words({SEARCHED_TEXT}, ?4))
             ORDER BY timestamp DESC, COALESCE(history_order, 9223372036854775807) DESC, rowid DESC
             LIMIT ?5"
        );
        let mut statement = self.connection.prepare(&sql)?;
        let rows = statement.query_map(
            params![
                chat,
                from.unwrap_or(i64::MIN),
                until.unwrap_or(i64::MAX),
                search_words(needle),
                limit as i64
            ],
            searched_message,
        )?;
        rows.collect()
    }

    /// The rows the info panel files as media, documents and links: this
    /// chat's pictures and videos, its documents, and its text messages that
    /// hold a web link, each kind newest first and cut at `limit`.
    pub fn media_docs_links(&self, chat: &str, limit: usize) -> Result<Vec<Message>> {
        let mut rows = self.shared_rows(chat, "media", SEARCH_COLUMNS, limit, |_| true)?;
        rows.extend(self.shared_rows(chat, "document", SEARCH_COLUMNS, limit, |_| true)?);
        // The bubble's parser keeps the rows that do hold an address, and
        // the reading stops at the newest `limit` of those, so text such as
        // "http://x" never takes the place of an older link.
        rows.extend(self.shared_rows(chat, "link", BARE_COLUMNS, limit, |row| {
            !row.content.web_links().is_empty()
        })?);
        rows.sort_by_key(|row| std::cmp::Reverse(row.timestamp));
        Ok(rows)
    }

    /// One chat's newest `limit` messages of a [`SHARED_KIND`] that `keep`
    /// accepts, read from its index alone.
    fn shared_rows(
        &self,
        chat: &str,
        kind: &str,
        columns: &str,
        limit: usize,
        keep: impl Fn(&Message) -> bool,
    ) -> Result<Vec<Message>> {
        let sql = format!(
            "SELECT {columns}
             FROM messages INDEXED BY messages_shared
             WHERE chat = ?1 AND {SHARED_KIND} = ?2
             ORDER BY timestamp DESC, rowid DESC"
        );
        let mut statement = self.connection.prepare(&sql)?;
        statement
            .query_map(params![chat, kind], searched_message)?
            .filter(|row| row.as_ref().map_or(true, &keep))
            .take(limit)
            .collect()
    }

    /// Searches visible message text, filenames, polls, contacts, and places
    /// for every word of `needle`, in any order, ignoring case and accents as
    /// the chat list's search does.
    ///
    /// Messages with the whole phrase come first, then the others, newest
    /// first in each group. Words match inside longer ones too, "te amo" in
    /// "gente, vamos", and enough newer matches like that would push the
    /// message meant past the limit. This reads every message anyway;
    /// [`Self::search_chat_messages`] stops at its limit, so it stays newest
    /// first.
    pub fn search_messages(&self, needle: &str, limit: usize) -> Result<Vec<Message>> {
        let sql = format!(
            "SELECT {SEARCH_COLUMNS}
             FROM messages
             WHERE json_valid(content) AND holds_words({SEARCHED_TEXT}, ?1)
             ORDER BY CASE WHEN ?3 IS NULL THEN 0 ELSE holds_words({SEARCHED_TEXT}, ?3) END DESC,
                 timestamp DESC, COALESCE(history_order, 9223372036854775807) DESC, rowid DESC
             LIMIT ?2"
        );
        let mut statement = self.connection.prepare(&sql)?;
        let rows = statement.query_map(
            params![search_words(needle), limit as i64, search_phrase(needle)],
            searched_message,
        )?;
        rows.collect()
    }

    /// Runs `sql` on the archive, for tests that need a row it cannot read.
    #[cfg(test)]
    pub(crate) fn execute_for_tests(&self, sql: &str) {
        self.connection.execute_batch(sql).unwrap();
    }

    /// Returns messages from `from` through `before`, ascending and limited.
    pub fn messages_range(
        &self,
        chat: &str,
        from: i64,
        before: (i64, &str),
        limit: usize,
    ) -> Result<Vec<Message>> {
        let mut statement = self.connection.prepare(
            "SELECT id, sender, sender_name, from_me, timestamp, content, status, quoted, reactions, edited, thumbnail, mentions, forwarded, delivered_at, read_at, history_order
             FROM messages
             WHERE chat = ?1 AND timestamp >= ?2 AND (timestamp < ?3 OR (timestamp = ?3 AND (COALESCE(history_order, 9223372036854775807), rowid) <
                 (SELECT COALESCE(history_order, 9223372036854775807), rowid
                  FROM messages WHERE chat = ?1 AND id = ?4)))
             ORDER BY timestamp ASC, COALESCE(history_order, 9223372036854775807) ASC, rowid ASC
             LIMIT ?5",
        )?;
        let rows = statement.query_map(
            params![chat, from, before.0, before.1, limit as i64],
            |row| {
                let content: String = row.get(5)?;
                let quoted: Option<String> = row.get(7)?;
                let reactions: String = row.get(8)?;
                let mentions: String = row.get(11)?;
                Ok(Message {
                    id: row.get(0)?,
                    chat: chat.to_owned(),
                    sender: row.get(1)?,
                    sender_name: row.get(2)?,
                    from_me: row.get(3)?,
                    timestamp: row.get(4)?,
                    content: serde_json::from_str(&content).unwrap_or(Content::Unsupported {
                        what: "unreadable".into(),
                    }),
                    status: status_from_rank(row.get(6)?),
                    delivered_at: row.get(13)?,
                    read_at: row.get(14)?,
                    quoted: quoted.and_then(|quoted| serde_json::from_str(&quoted).ok()),
                    reactions: serde_json::from_str(&reactions).unwrap_or_default(),
                    history_order: row.get(15)?,
                    edited: row.get(9)?,
                    mentions: serde_json::from_str(&mentions).unwrap_or_default(),
                    forwarded: row.get(12)?,
                    thumbnail: row.get(10)?,
                })
            },
        )?;
        let mut messages: Vec<Message> = rows.collect::<Result<_>>()?;
        self.name_quoted_mentions(&mut messages)?;
        Ok(messages)
    }

    /// Returns downloaded stickers we sent (`from_me`) or received, newest
    /// first. Received stickers stay out of Recent, as in WhatsApp's own apps,
    /// and get their own shelf, which leaves out locked chats so a sticker
    /// cannot hint at who is behind the lock.
    pub fn recent_stickers(&self, limit: usize, from_me: bool) -> Result<Vec<ArchivedSticker>> {
        let mut statement = self.connection.prepare(
            "SELECT json_extract(content, '$.media.path') AS path, MAX(timestamp), raw
             FROM messages
             WHERE json_extract(content, '$.kind') = 'sticker' AND path IS NOT NULL
               AND from_me = ?2
               AND (from_me OR NOT EXISTS (
                   SELECT 1 FROM chats WHERE chats.id = messages.chat AND chats.locked))
             GROUP BY path
             ORDER BY 2 DESC
             LIMIT ?1",
        )?;
        let rows = statement.query_map(params![limit as i64, from_me], |row| {
            Ok(ArchivedSticker {
                last_used: row.get(1)?,
                path: std::path::PathBuf::from(row.get::<_, String>(0)?),
                raw: row.get(2)?,
            })
        })?;
        Ok(rows
            .flatten()
            .filter(|sticker| sticker.path.exists())
            .collect())
    }

    /// Returns undownloaded stickers we sent, newest first, for Recent.
    pub fn stickers_without_file(&self, limit: usize) -> Result<Vec<(String, String)>> {
        let mut statement = self.connection.prepare(
            "SELECT chat, id FROM messages
             WHERE json_extract(content, '$.kind') = 'sticker'
               AND json_extract(content, '$.media.path') IS NULL
               AND raw IS NOT NULL
               AND from_me = 1
             ORDER BY timestamp DESC
             LIMIT ?1",
        )?;
        let rows = statement.query_map(params![limit as i64], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        rows.collect()
    }

    /// Upserts a recent phone sticker, preserving the latest use time.
    pub fn upsert_phone_sticker(
        &self,
        hash: &str,
        raw: &[u8],
        last_used: i64,
        weight: f32,
    ) -> Result<()> {
        self.connection.execute(
            "INSERT INTO stickers (hash, raw, last_used, weight) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(hash) DO UPDATE SET
                 raw = excluded.raw,
                 last_used = MAX(stickers.last_used, excluded.last_used),
                 weight = excluded.weight",
            params![hash, raw, last_used, weight as f64],
        )?;
        Ok(())
    }

    /// Returns recent phone stickers by latest use.
    pub fn phone_stickers(&self) -> Result<Vec<PhoneSticker>> {
        let mut statement = self.connection.prepare(
            "SELECT hash, raw, last_used, path FROM stickers
             ORDER BY last_used DESC, weight DESC
             LIMIT 120",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(PhoneSticker {
                hash: row.get(0)?,
                raw: row.get(1)?,
                last_used: row.get(2)?,
                path: row
                    .get::<_, Option<String>>(3)?
                    .map(std::path::PathBuf::from),
            })
        })?;
        rows.collect()
    }

    pub fn set_sticker_path(&self, hash: &str, path: &Path) -> Result<()> {
        self.connection.execute(
            "UPDATE stickers SET path = ?2 WHERE hash = ?1",
            params![hash, path.to_string_lossy()],
        )?;
        Ok(())
    }

    /// Returns raw messages for re-deriving fields in newer versions.
    pub fn rows_with_raw(&self) -> Result<Vec<(String, String, Vec<u8>)>> {
        let mut statement = self
            .connection
            .prepare("SELECT chat, id, raw FROM messages WHERE raw IS NOT NULL")?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        rows.collect()
    }

    /// Video messages with their raw protobuf.
    pub fn videos_with_raw(&self) -> Result<Vec<(String, String, Vec<u8>)>> {
        let mut statement = self.connection.prepare(
            "SELECT chat, id, raw FROM messages WHERE raw IS NOT NULL AND json_valid(content)
             AND json_extract(content, '$.kind') = 'video'",
        )?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        rows.collect()
    }

    /// Photo, video, and audio messages with their raw protobuf.
    pub fn media_with_raw(&self) -> Result<Vec<(String, String, Vec<u8>)>> {
        let mut statement = self.connection.prepare(
            "SELECT chat, id, raw FROM messages WHERE raw IS NOT NULL AND json_valid(content)
             AND json_extract(content, '$.kind') IN ('image', 'video', 'audio')",
        )?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        rows.collect()
    }

    /// Messages filed as unsupported without a named kind, with their raw protobuf.
    pub fn unsupported_with_raw(&self) -> Result<Vec<(String, String, Vec<u8>)>> {
        self.unsupported_kind_with_raw("message")
    }

    /// Messages filed under a particular unsupported kind, with their raw protobuf.
    pub(crate) fn unsupported_kind_with_raw(
        &self,
        kind: &str,
    ) -> Result<Vec<(String, String, Vec<u8>)>> {
        let mut statement = self.connection.prepare(
            "SELECT chat, id, raw FROM messages WHERE raw IS NOT NULL AND json_valid(content)
             AND json_extract(content, '$.kind') = 'unsupported'
             AND json_extract(content, '$.what') = ?1",
        )?;
        let rows =
            statement.query_map([kind], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        rows.collect()
    }

    /// Interactive messages eligible for a derived presentation upgrade.
    /// Deleted and edited rows are left intact; callers preserve local media paths.
    pub fn interactive_placeholders(&self) -> Result<Vec<(String, String, Vec<u8>)>> {
        let mut statement = self.connection.prepare(
            "SELECT chat, id, raw FROM messages WHERE raw IS NOT NULL AND edited = 0 AND json_valid(content)
             AND ((json_extract(content, '$.kind') = 'unsupported'
                   AND json_extract(content, '$.what') = 'interactive message')
                  OR json_extract(content, '$.kind') = 'interactive')",
        )?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        rows.collect()
    }

    /// Replaces protobuf-derived fields. Callers must retain local media paths.
    pub fn set_derived(
        &self,
        chat: &str,
        id: &str,
        content: &Content,
        mentions: &[crate::model::MentionRef],
        thumbnail: Option<&[u8]>,
        forwarded: bool,
    ) -> Result<()> {
        self.connection.execute(
            "UPDATE messages SET content = ?3, mentions = ?4, thumbnail = COALESCE(?5, thumbnail), forwarded = ?6
             WHERE chat = ?1 AND id = ?2",
            params![
                chat,
                id,
                serde_json::to_string(content).unwrap_or_default(),
                serde_json::to_string(mentions).unwrap_or_default(),
                thumbnail,
                forwarded
            ],
        )?;
        Ok(())
    }

    /// Atomically deletes a message and records a durable barrier against replay.
    pub fn delete_message(&self, chat: &str, id: &str) -> Result<bool> {
        self.delete_message_aliases(&[chat.to_owned()], id)
    }

    /// Commits removal, barriers, and pending cleanup for every known identity.
    pub fn delete_message_aliases(&self, chats: &[String], id: &str) -> Result<bool> {
        let transaction = Batch::begin(&self.connection)?;
        let mut deleted = 0;
        for chat in chats {
            transaction.execute(
                "INSERT INTO message_removals (account, chat, id)
                 VALUES (COALESCE((SELECT value FROM meta WHERE key = 'me_pn'), ''), ?1, ?2)
                 ON CONFLICT(chat, id) DO UPDATE SET account = excluded.account",
                params![chat, id],
            )?;
            deleted += transaction.execute(
                "DELETE FROM messages WHERE chat = ?1 AND id = ?2",
                params![chat, id],
            )?;
            transaction.execute(
                "DELETE FROM pending_message_removals WHERE chat = ?1 AND id = ?2",
                params![chat, id],
            )?;
            transaction.execute(
                "DELETE FROM stars WHERE chat = ?1 AND id = ?2",
                params![chat, id],
            )?;
            // A pin outlives its message in the table only until the message
            // goes. Left behind, it would hold one of the chat's three slots
            // while the line under the header had nothing to show for it.
            transaction.execute(
                "DELETE FROM message_pins WHERE chat = ?1 AND id = ?2",
                params![chat, id],
            )?;
        }
        transaction.commit()?;
        Ok(deleted > 0)
    }

    /// Records intent before sending so interruption cannot lose the deletion.
    pub fn queue_message_removal(&self, account: &str, chat: &str, id: &str) -> Result<()> {
        self.connection.execute(
            "INSERT INTO pending_message_removals (account, chat, id) VALUES (?1, ?2, ?3)
             ON CONFLICT(chat, id) DO UPDATE SET
                confirmed = CASE WHEN account = excluded.account THEN confirmed ELSE 0 END,
                account = excluded.account",
            params![account, chat, id],
        )?;
        Ok(())
    }

    /// Saves authoritative acceptance separately from fallible physical cleanup.
    pub fn confirm_message_removal(&self, account: &str, chats: &[String], id: &str) -> Result<()> {
        let transaction = Batch::begin(&self.connection)?;
        // The caller supplies the current protocol account, including before its
        // Connected event. Bind replay checks to that same persisted identity.
        transaction.execute(
            "INSERT INTO meta (key, value) VALUES ('me_pn', ?1) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [account],
        )?;
        for chat in chats {
            transaction.execute(
                "INSERT INTO pending_message_removals (account, chat, id, confirmed) VALUES (?1, ?2, ?3, 1)
                 ON CONFLICT(chat, id) DO UPDATE SET account = excluded.account, confirmed = 1",
                params![account, chat, id],
            )?;
        }
        transaction.commit()
    }

    /// Accepted account deletions that need only local cleanup, never another send.
    pub fn confirmed_message_removals(&self, account: &str) -> Result<Vec<(String, String)>> {
        let mut statement = self.connection.prepare(
            "SELECT chat, id FROM pending_message_removals WHERE account = ?1 AND confirmed = 1",
        )?;
        statement
            .query_map([account], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect()
    }

    /// Removes a refused request, or an intent completed with a durable barrier.
    pub fn cancel_message_removal(&self, chat: &str, id: &str) -> Result<()> {
        self.connection.execute(
            "DELETE FROM pending_message_removals WHERE chat = ?1 AND id = ?2",
            params![chat, id],
        )?;
        Ok(())
    }

    /// Incomplete account deletions to retry through the protocol client.
    pub fn pending_message_removals(&self, account: &str) -> Result<Vec<(String, String)>> {
        let mut statement = self.connection.prepare(
            "SELECT chat, id FROM pending_message_removals WHERE account = ?1 AND confirmed = 0",
        )?;
        statement
            .query_map([account], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect()
    }

    /// Whether an account deletion prevents this message from being imported again.
    pub fn message_removed(&self, chat: &str, id: &str) -> Result<bool> {
        self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM message_removals WHERE chat = ?1 AND id = ?2
                AND account = COALESCE((SELECT value FROM meta WHERE key = 'me_pn'), ''))
                OR EXISTS(SELECT 1 FROM pending_message_removals WHERE chat = ?1 AND id = ?2 AND confirmed = 1
                    AND account = (SELECT value FROM meta WHERE key = 'me_pn'))",
            params![chat, id],
            |row| row.get(0),
        )
    }

    /// Deletion barriers to reconcile when a privacy id gains its canonical chat.
    pub fn removed_message_ids(&self, chat: &str) -> Result<Vec<String>> {
        let mut statement = self.connection.prepare(
            "SELECT id FROM message_removals WHERE chat = ?1
                AND account = COALESCE((SELECT value FROM meta WHERE key = 'me_pn'), '')",
        )?;
        statement.query_map([chat], |row| row.get(0))?.collect()
    }

    /// Removes a chat with everything stored for it.
    pub fn removal_point(&self, chat: &str) -> Result<Option<i64>> {
        self.connection
            .query_row(
                "SELECT through FROM chat_removals WHERE chat = ?1",
                params![chat],
                |row| row.get(0),
            )
            .optional()
    }

    /// Atomically removes only the range the linked device knew about, keeping
    /// newer messages and a durable barrier against replay after restart.
    pub fn remove_chat_through(&self, chat: &str, through: i64, delete: bool) -> Result<Removed> {
        self.remove_chat_range(chat, through, None, delete, delete)
    }

    /// The same for a deletion the phone made at `at`.
    pub fn remove_chat_at(&self, chat: &str, through: i64, at: i64) -> Result<Removed> {
        self.remove_chat_range(chat, through, Some(at), true, true)
    }

    /// Clears messages through `through` while keeping the chat listed and
    /// preserving starred messages unless `delete_starred` is set.
    pub fn clear_chat_through(
        &self,
        chat: &str,
        through: i64,
        delete_starred: bool,
    ) -> Result<Removed> {
        self.remove_chat_range(chat, through, None, false, delete_starred)
    }

    /// The same for a clear the phone made at `at`.
    pub fn clear_chat_at(
        &self,
        chat: &str,
        through: i64,
        at: i64,
        delete_starred: bool,
    ) -> Result<Removed> {
        self.remove_chat_range(chat, through, Some(at), false, delete_starred)
    }

    fn remove_chat_range(
        &self,
        chat: &str,
        through: i64,
        at: Option<i64>,
        delete: bool,
        delete_starred: bool,
    ) -> Result<Removed> {
        let transaction = Batch::begin(&self.connection)?;
        // One made here comes after every pin known by now, also where this
        // computer's clock is behind.
        let at = match at {
            Some(at) if at > 0 => at,
            _ => self
                .connection
                .query_row(
                    "SELECT MAX(pinned_at) FROM message_pins WHERE chat = ?1 AND pinned = 1",
                    params![chat],
                    |row| row.get::<_, Option<i64>>(0),
                )?
                .map_or(crate::util::now(), |last| last.max(crate::util::now())),
        };
        // The time belongs to the widest range. A later clear of less says
        // nothing of the messages beyond it.
        self.connection.execute(
            "INSERT INTO chat_removals (chat, through, removed_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(chat) DO UPDATE SET through = MAX(through, excluded.through),
                removed_at = CASE WHEN excluded.through > through THEN excluded.removed_at
                    WHEN excluded.through < through THEN removed_at
                    ELSE MAX(COALESCE(removed_at, 0), excluded.removed_at) END",
            params![chat, through, at],
        )?;
        let keep_starred = !delete && !delete_starred;
        let newer: bool = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM messages WHERE chat = ?1 AND timestamp > ?2)",
            params![chat, through],
            |row| row.get(0),
        )?;
        let kept_starred = keep_starred
            && self.connection.query_row(
                "SELECT EXISTS(SELECT 1 FROM messages m
                 JOIN stars s ON s.chat = m.chat AND s.id = m.id AND s.starred = 1
                 WHERE m.chat = ?1 AND m.timestamp <= ?2)",
                params![chat, through],
                |row| row.get(0),
            )?;
        let removed = if newer || kept_starred {
            let filter = if keep_starred {
                "m.chat = ?1 AND m.timestamp <= ?2
                 AND NOT EXISTS (SELECT 1 FROM stars s
                     WHERE s.chat = m.chat AND s.id = m.id AND s.starred = 1)"
            } else {
                "m.chat = ?1 AND m.timestamp <= ?2"
            };
            let mut media = self.cached_media(filter, params![chat, through])?;
            // With nothing newer than the boundary, a pin whose message never
            // got here is from before the clear as well.
            self.connection.execute(
                &format!(
                    "UPDATE message_pins SET {END_CLEARED}
                     WHERE chat = ?1 AND pinned = 1
                       AND pinned_at - CASE WHEN by_me THEN 60 ELSE 0 END <= ?4
                       AND (id IN (SELECT m.id FROM messages m WHERE {filter})
                         OR (?3 AND id NOT IN (SELECT id FROM messages WHERE chat = ?1)))"
                ),
                params![chat, through, !newer, at],
            )?;
            if !keep_starred {
                self.connection.execute(
                    "DELETE FROM stars WHERE chat = ?1 AND id IN
                     (SELECT id FROM messages WHERE chat = ?1 AND timestamp <= ?2)",
                    params![chat, through],
                )?;
            }
            self.connection.execute(
                &format!("DELETE FROM messages AS m WHERE {filter}"),
                params![chat, through],
            )?;
            self.drop_referenced_media(&mut media)?;
            let existed = if newer {
                self.connection.execute(
                    "UPDATE chats SET unread = MIN(unread, (SELECT COUNT(*) FROM messages
                        WHERE chat = ?1 AND from_me = 0 AND id NOT LIKE 'zapfast-timer-%'
                        AND timestamp > MAX(COALESCE(read_through, 0), ?2))),
                        pending_read = CASE WHEN pending_read <= ?2 THEN NULL ELSE pending_read END
                     WHERE id = ?1",
                    params![chat, through],
                )? > 0
            } else {
                self.connection
                    .execute("DELETE FROM drafts WHERE chat = ?1", params![chat])?;
                self.connection.execute(
                    "UPDATE chats SET unread = 0, read_through = NULL, pending_read = NULL,
                         marked_unread = 0, pending_unread = NULL
                         WHERE id = ?1",
                    params![chat],
                )? > 0
            };
            Removed {
                existed,
                media,
                kept_starred,
            }
        } else if delete {
            self.delete_chat(chat)?
        } else {
            self.clear_chat_all(chat)?
        };
        transaction.commit()?;
        Ok(removed)
    }

    /// Removes a chat with everything stored for it. Its mute outlives the
    /// row, so a chat that comes back stays quiet until it is unmuted.
    ///
    /// `existed` reports whether a chat row was actually there, so a replayed
    /// sync action does not announce a removal twice.
    pub fn delete_chat(&self, chat: &str) -> Result<Removed> {
        let media = self.chat_media(chat)?;
        self.connection.execute(
            "INSERT INTO chat_removals (chat, through, muted_until, mute_updated_at)
             SELECT id, COALESCE((SELECT through FROM chat_removals WHERE chat = ?1), 0),
                 muted_until, mute_updated_at
             FROM chats WHERE id = ?1
                 AND (muted_until IS NOT NULL OR mute_updated_at IS NOT NULL)
             ON CONFLICT(chat) DO UPDATE SET
                 muted_until = excluded.muted_until,
                 mute_updated_at = excluded.mute_updated_at
             WHERE COALESCE(excluded.mute_updated_at, -1)
                 >= COALESCE(chat_removals.mute_updated_at, -1)",
            params![chat],
        )?;
        let existed = self
            .connection
            .execute("DELETE FROM chats WHERE id = ?1", params![chat])?
            > 0;
        self.purge_chat_rows(chat)?;
        Ok(Removed {
            existed,
            media,
            kept_starred: false,
        })
    }

    /// Removes a chat's unstarred messages while keeping the chat itself,
    /// matching WhatsApp's "clear chat". The chat list preview follows the
    /// remaining messages; unread counters reset because clearing implies read.
    pub fn clear_chat(&self, chat: &str) -> Result<Removed> {
        let has_starred: bool = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM messages m
             JOIN stars s ON s.chat = m.chat AND s.id = m.id AND s.starred = 1
             WHERE m.chat = ?1)",
            params![chat],
            |row| row.get(0),
        )?;
        if !has_starred {
            return self.clear_chat_all(chat);
        }
        let filter = "m.chat = ?1 AND NOT EXISTS (SELECT 1 FROM stars s
                      WHERE s.chat = m.chat AND s.id = m.id AND s.starred = 1)";
        let mut media = self.cached_media(filter, params![chat])?;
        self.connection.execute(
            &format!(
                "DELETE FROM message_pins WHERE chat = ?1 AND id IN
                 (SELECT m.id FROM messages m WHERE {filter})"
            ),
            params![chat],
        )?;
        self.connection.execute(
            &format!("DELETE FROM messages AS m WHERE {filter}"),
            params![chat],
        )?;
        self.drop_referenced_media(&mut media)?;
        self.connection
            .execute("DELETE FROM drafts WHERE chat = ?1", params![chat])?;
        let existed = self.connection.execute(
            "UPDATE chats SET unread = 0, read_through = NULL, pending_read = NULL,
                 marked_unread = 0, pending_unread = NULL
                 WHERE id = ?1",
            params![chat],
        )? > 0;
        Ok(Removed {
            existed,
            media,
            kept_starred: true,
        })
    }

    /// Removes every message and chat-scoped row while keeping the chat row.
    fn clear_chat_all(&self, chat: &str) -> Result<Removed> {
        let media = self.chat_media(chat)?;
        let existed = self.connection.execute(
            "UPDATE chats SET unread = 0, read_through = NULL, pending_read = NULL,
                 marked_unread = 0, pending_unread = NULL
                 WHERE id = ?1",
            params![chat],
        )? > 0;
        self.purge_chat_rows(chat)?;
        Ok(Removed {
            existed,
            media,
            kept_starred: false,
        })
    }

    /// Drops every chat-scoped row outside the `chats` table itself, but for
    /// what keeps ended pins from coming back.
    fn purge_chat_rows(&self, chat: &str) -> Result<()> {
        for table in [
            "messages",
            "motion_clips",
            "group_receipts",
            "edit_ids",
            "polls",
            "poll_history",
            "local_chat_labels",
            "drafts",
            "stars",
        ] {
            self.connection.execute(
                &format!("DELETE FROM {table} WHERE chat = ?1"),
                params![chat],
            )?;
        }
        self.connection.execute(
            &format!(
                "UPDATE message_pins SET {END_CLEARED} WHERE chat = ?1 AND {MADE_BEFORE_CLEAR}"
            ),
            params![chat],
        )?;
        self.connection
            .execute("DELETE FROM poll_votes WHERE chat = ?1", params![chat])?;
        Ok(())
    }

    /// The chat's photos and playable clips for the viewer album, oldest
    /// first: the newest page of at most `limit` items.
    ///
    /// The path each row records is checked here, once: an attachment that was
    /// deleted or moved is reported as missing, so the item offers Download
    /// again instead of drawing a dead frame, and the strip never has to ask
    /// the filesystem again for a thumbnail it is drawing.
    pub fn gallery_media(&self, chat: &str, limit: usize) -> Result<Vec<MediaItem>> {
        // The query walks the newest first, so the page is turned back round:
        // the strip and the stepping both read oldest to newest.
        let mut list = self.gallery_query(
            "SELECT id, timestamp, content, thumbnail, sender, sender_name FROM messages
             WHERE chat = ?1 AND json_valid(content)
             AND json_extract(content, '$.kind') IN ('image', 'video', 'interactive')
             ORDER BY timestamp DESC, rowid DESC",
            params![chat],
            limit,
            true,
        )?;
        list.reverse();
        Ok(list)
    }

    /// The album around one message, oldest first: the newest items at or
    /// before it, and the ones after it, up to `limit` in all. A viewer opened
    /// on a photo older than the newest page still has an album to step
    /// through, instead of a position of `None` and arrows that do nothing.
    ///
    /// A message the album does not hold, or that this archive does not have,
    /// falls back to the newest page.
    pub fn gallery_around(
        &self,
        chat: &str,
        message: &str,
        limit: usize,
    ) -> Result<Vec<MediaItem>> {
        let anchor = self
            .connection
            .query_row(
                "SELECT timestamp, rowid FROM messages WHERE chat = ?1 AND id = ?2",
                params![chat, message],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
            .optional()?;
        let Some((timestamp, rowid)) = anchor else {
            return self.gallery_media(chat, limit);
        };
        // Half the page looks forward, so stepping works both ways from the
        // item the viewer opened on.
        let ahead = limit / 2;
        let behind = limit - ahead;
        let mut list = self.gallery_query(
            "SELECT id, timestamp, content, thumbnail, sender, sender_name FROM messages
             WHERE chat = ?1 AND json_valid(content)
             AND json_extract(content, '$.kind') IN ('image', 'video', 'interactive')
             AND (timestamp < ?2 OR (timestamp = ?2 AND rowid <= ?3))
             ORDER BY timestamp DESC, rowid DESC",
            params![chat, timestamp, rowid],
            behind,
            true,
        )?;
        list.reverse();
        let mut newer = self.gallery_query(
            "SELECT id, timestamp, content, thumbnail, sender, sender_name FROM messages
             WHERE chat = ?1 AND json_valid(content)
             AND json_extract(content, '$.kind') IN ('image', 'video', 'interactive')
             AND (timestamp > ?2 OR (timestamp = ?2 AND rowid > ?3))
             ORDER BY timestamp ASC, rowid ASC",
            params![chat, timestamp, rowid],
            ahead,
            false,
        )?;
        list.append(&mut newer);
        Ok(list)
    }

    /// Runs one album query and maps its rows, in the order the query asks for.
    ///
    /// The path each row records is checked here, once: an attachment that was
    /// deleted or moved is reported as missing, so the item offers Download
    /// again instead of drawing a dead frame, and the strip never has to ask
    /// the filesystem again for a thumbnail it is drawing.
    ///
    /// The SQL carries no `LIMIT`: a row the filtering drops (a GIF, which is
    /// an inline animation, or a file the viewer cannot draw) would otherwise
    /// take a place in the page and push older items out of it.
    fn gallery_query(
        &self,
        sql: &str,
        parameters: impl rusqlite::Params,
        limit: usize,
        newest_first: bool,
    ) -> Result<Vec<MediaItem>> {
        let mut statement = self.connection.prepare(sql)?;
        let rows = statement.query_map(parameters, |row| {
            let id: String = row.get(0)?;
            let timestamp: i64 = row.get(1)?;
            let raw: String = row.get(2)?;
            let thumbnail: Option<Vec<u8>> = row.get(3)?;
            let sender: String = row.get(4)?;
            let sender_name: Option<String> = row.get(5)?;
            Ok((id, timestamp, raw, thumbnail, sender, sender_name))
        })?;
        let mut list = Vec::new();
        for row in rows {
            if list.len() >= limit {
                break;
            }
            let (id, timestamp, raw, thumbnail, sender, sender_name) = row?;
            let content: Content = serde_json::from_str(&raw).unwrap_or(Content::Unsupported {
                what: "unreadable".into(),
            });
            let mut items = MediaItem::of_content(
                &id,
                timestamp,
                &content,
                thumbnail.as_deref(),
                Path::is_file,
                &sender,
                sender_name.as_deref(),
            );
            // A carousel's cards stay in their own order once the page is
            // turned back round.
            if newest_first {
                items.reverse();
            }
            // A message's pictures are kept together, so a page may run a
            // few items over: cutting a carousel would leave the viewer
            // opened on one of its cards without that card in the album.
            list.extend(items);
        }
        Ok(list)
    }

    /// Attachment paths of one chat.
    fn chat_media(&self, chat: &str) -> Result<Vec<PathBuf>> {
        self.cached_media("m.chat = ?1", params![chat])
    }

    /// Attachment paths of message `id` in any of `chats` (one chat, or its
    /// phone-number and privacy-id aliases) that no other message uses. Read
    /// before the message is deleted or revoked, so its files can go too.
    pub fn files_only_in(&self, chats: &[String], id: &str) -> Result<Vec<PathBuf>> {
        let chats = serde_json::to_string(chats).unwrap_or_default();
        let mut files = self.cached_media(
            "m.id = ?2 AND m.chat IN (SELECT value FROM json_each(?1))",
            params![chats, id],
        )?;
        files.sort();
        files.dedup();
        let mut only = Vec::new();
        for file in files {
            if !self.file_used_outside(&chats, id, &file)? {
                only.push(file);
            }
        }
        Ok(only)
    }

    /// Whether any message points at `file`, such as a forward made here of
    /// the message a late download belonged to.
    pub fn file_in_use(&self, file: &Path) -> Result<bool> {
        self.file_used_outside("[]", "", file)
    }

    /// Whether a message other than `id` in the JSON list `chats` points at
    /// `file`, as an attachment, a card picture or document, a carousel
    /// picture, a motion clip or a sticker's sound.
    fn file_used_outside(&self, chats: &str, id: &str, file: &Path) -> Result<bool> {
        self.connection
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM messages
                     WHERE NOT (id = ?2 AND chat IN (SELECT value FROM json_each(?1)))
                       AND (json_extract(content, '$.media.path') = ?3
                            OR json_extract(content, '$.card.image.path') = ?3
                            OR json_extract(content, '$.card.document.media.path') = ?3
                            OR json_extract(content, '$.motion.path') = ?3
                            OR json_extract(content, '$.audio.path') = ?3
                            OR EXISTS (SELECT 1 FROM json_each(content, '$.card.carousel') c
                                       WHERE json_extract(c.value, '$.image.path') = ?3)))",
            )?
            .query_row(params![chats, id, file.to_string_lossy()], |row| row.get(0))
    }

    /// Drops paths from `media` that are still referenced by any surviving
    /// message in one pass, avoiding per-file scans when clearing large chats.
    fn drop_referenced_media(&self, media: &mut Vec<PathBuf>) -> Result<()> {
        if media.is_empty() {
            return Ok(());
        }
        let in_use: std::collections::HashSet<PathBuf> =
            self.cached_media("1=1", [])?.into_iter().collect();
        media.retain(|file| !in_use.contains(file));
        Ok(())
    }

    /// Attachment paths of the messages matching `filter` (over `messages m`),
    /// including an interactive card's image or document and each carousel card's image.
    fn cached_media(&self, filter: &str, params: impl rusqlite::Params) -> Result<Vec<PathBuf>> {
        let mut statement = self.connection.prepare(&format!(
            "SELECT file FROM (
                 SELECT json_extract(m.content, '$.media.path') AS file FROM messages m WHERE {filter}
                 UNION ALL
                 SELECT json_extract(m.content, '$.card.image.path') FROM messages m WHERE {filter}
                 UNION ALL
                 SELECT json_extract(m.content, '$.card.document.media.path') FROM messages m WHERE {filter}
                 UNION ALL
                 SELECT json_extract(m.content, '$.motion.path') FROM messages m WHERE {filter}
                 UNION ALL
                 SELECT json_extract(m.content, '$.audio.path') FROM messages m WHERE {filter}
                 UNION ALL
                 SELECT json_extract(c.value, '$.image.path')
                 FROM messages m, json_each(m.content, '$.card.carousel') c WHERE {filter}
             ) WHERE file IS NOT NULL"
        ))?;
        let rows =
            statement.query_map(params, |row| Ok(PathBuf::from(row.get::<_, String>(0)?)))?;
        rows.collect()
    }

    /// The id of `sender`'s newest live location in `chat` sent at or after
    /// `since`.
    pub fn latest_live_location(
        &self,
        chat: &str,
        sender: &str,
        since: i64,
    ) -> Result<Option<String>> {
        self.connection
            .query_row(
                "SELECT id FROM messages
                 WHERE chat = ?1 AND timestamp >= ?3 AND sender = ?2
                   AND json_extract(content, '$.kind') = 'livelocation'
                 ORDER BY timestamp DESC LIMIT 1",
                params![chat, sender, since],
                |row| row.get(0),
            )
            .optional()
    }

    /// The id of `sender`'s only live location in `chat` since `since`.
    /// Returns `None` when more than one share could match an unreferenced update.
    pub fn unique_live_location(
        &self,
        chat: &str,
        sender: &str,
        since: i64,
    ) -> Result<Option<String>> {
        let mut statement = self.connection.prepare(
            "SELECT id FROM messages
             WHERE chat = ?1 AND timestamp >= ?3 AND sender = ?2
               AND json_extract(content, '$.kind') = 'livelocation'
             ORDER BY timestamp DESC LIMIT 2",
        )?;
        let mut ids = statement
            .query_map(params![chat, sender, since], |row| row.get(0))?
            .collect::<Result<Vec<String>>>()?;
        Ok((ids.len() == 1).then(|| ids.remove(0)))
    }

    /// The id of `sender`'s newest message in `chat`.
    pub fn latest_id_from(&self, chat: &str, sender: &str) -> Result<Option<String>> {
        self.connection
            .query_row(
                "SELECT id FROM messages WHERE chat = ?1 AND sender = ?2
                 ORDER BY timestamp DESC, COALESCE(history_order, 9223372036854775807) DESC, rowid DESC LIMIT 1",
                params![chat, sender],
                |row| row.get(0),
            )
            .optional()
    }

    /// The oldest of a chat's `unread` newest incoming messages that mentions
    /// us (under any id in `ours`) or everyone.
    ///
    /// It runs for every message a group receives, so it does not read the
    /// window's messages: each row is a page to find and decrypt, and a
    /// catch-up into a group with many unread messages grew quadratically.
    /// The window's oldest second is counted out on `messages_incoming`, from
    /// the index alone, and only the messages that mention someone are read,
    /// through `messages_mentioning`.
    pub fn unread_mention(&self, chat: &str, unread: u32, ours: &[&str]) -> Result<Option<String>> {
        if unread == 0 {
            return Ok(None);
        }
        let oldest_second: Option<i64> = self
            .connection
            .prepare_cached(UNREAD_WINDOW_START)?
            .query_row(params![chat, unread - 1], |row| row.get(0))
            .optional()?;
        // Of the window's messages in its oldest second, the newest `room`.
        let mut room_at_start = None;
        if let Some(second) = oldest_second {
            let newer: u32 = self
                .connection
                .prepare_cached(UNREAD_NEWER_THAN)?
                .query_row(params![chat, second], |row| row.get(0))?;
            let room = unread.saturating_sub(newer);
            let positions = self
                .connection
                .prepare_cached(
                    "SELECT COALESCE(history_order, 9223372036854775807), rowid FROM messages
                     WHERE chat = ?1 AND from_me = 0 AND id NOT LIKE 'zapfast-timer-%'
                       AND timestamp = ?2
                     ORDER BY 1 DESC, 2 DESC LIMIT ?3",
                )?
                .query_map(params![chat, second, room], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
                })?
                .collect::<Result<std::collections::HashSet<_>>>()?;
            room_at_start = Some(positions);
        }
        let from = oldest_second.unwrap_or(i64::MIN);
        let mut statement = self.connection.prepare_cached(UNREAD_MENTIONING)?;
        let rows = statement.query_map(params![chat, from], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                (row.get::<_, i64>(3)?, row.get::<_, i64>(4)?),
            ))
        })?;
        for row in rows {
            let (id, mentions, timestamp, position) = row?;
            if Some(timestamp) == oldest_second
                && !room_at_start
                    .as_ref()
                    .is_some_and(|room| room.contains(&position))
            {
                continue;
            }
            let mentions: Vec<crate::model::MentionRef> =
                serde_json::from_str(&mentions).unwrap_or_default();
            if mentions
                .iter()
                .any(|mention| crate::mentions::names_us(mention, ours))
            {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }

    pub fn message(&self, chat: &str, id: &str) -> Result<Option<Message>> {
        let mut statement = self.connection.prepare(
            "SELECT sender, sender_name, from_me, timestamp, content, status, quoted, reactions, edited, thumbnail, mentions, forwarded, delivered_at, read_at, history_order
             FROM messages WHERE chat = ?1 AND id = ?2",
        )?;
        statement
            .query_row(params![chat, id], |row| {
                let content: String = row.get(4)?;
                let quoted: Option<String> = row.get(6)?;
                let reactions: String = row.get(7)?;
                let mentions: String = row.get(10)?;
                Ok(Message {
                    id: id.to_owned(),
                    chat: chat.to_owned(),
                    sender: row.get(0)?,
                    sender_name: row.get(1)?,
                    from_me: row.get(2)?,
                    timestamp: row.get(3)?,
                    content: serde_json::from_str(&content).unwrap_or(Content::Unsupported {
                        what: "unreadable".into(),
                    }),
                    status: status_from_rank(row.get(5)?),
                    delivered_at: row.get(12)?,
                    read_at: row.get(13)?,
                    quoted: quoted.and_then(|quoted| serde_json::from_str(&quoted).ok()),
                    reactions: serde_json::from_str(&reactions).unwrap_or_default(),
                    history_order: row.get(14)?,
                    edited: row.get(8)?,
                    mentions: serde_json::from_str(&mentions).unwrap_or_default(),
                    forwarded: row.get(11)?,
                    thumbnail: row.get(9)?,
                })
            })
            .optional()
    }

    /// Returns the earliest message for phone-history requests.
    pub fn oldest(&self, chat: &str) -> Result<Option<Message>> {
        let id: Option<String> = self
            .connection
            .query_row(
                "SELECT id FROM messages WHERE chat = ?1
                 AND id NOT LIKE 'zapfast-call-%' AND id NOT LIKE 'zapfast-timer-%'
                 ORDER BY timestamp ASC, COALESCE(history_order, 9223372036854775807) ASC, rowid ASC LIMIT 1",
                params![chat],
                |row| row.get(0),
            )
            .optional()?;
        match id {
            Some(id) => self.message(chat, &id),
            None => Ok(None),
        }
    }

    /// Returns a message's raw protobuf for attachment downloads.
    pub fn raw(&self, chat: &str, id: &str) -> Result<Option<Vec<u8>>> {
        self.connection
            .query_row(
                "SELECT raw FROM messages WHERE chat = ?1 AND id = ?2",
                params![chat, id],
                |row| row.get(0),
            )
            .optional()
            .map(Option::flatten)
    }

    /// Advances delivery state, except that `Failed` may replace it. Keeps the
    /// earliest time of each delivery stage, also for a stage the message is
    /// already past: a delivery receipt may arrive after the read one. A
    /// receipt proves the message went out, so it lifts a `Failed` one too.
    pub fn set_status(&self, chat: &str, id: &str, status: Delivery, at: i64) -> Result<bool> {
        let rank = status_rank(status);
        let changed = if status == Delivery::Failed {
            self.connection.execute(
                "UPDATE messages SET status = ?3 WHERE chat = ?1 AND id = ?2",
                params![chat, id, rank],
            )?
        } else if let Some(column) = stamp_column(status) {
            self.connection.execute(
                &format!(
                    "UPDATE messages SET
                         status = CASE WHEN status = ?5 THEN ?3 ELSE MAX(status, ?3) END,
                         {column} = MIN(COALESCE({column}, ?4), ?4)
                     WHERE chat = ?1 AND id = ?2
                     AND (status < ?3 OR status = ?5 OR {column} IS NULL OR {column} > ?4)"
                ),
                params![chat, id, rank, at, status_rank(Delivery::Failed)],
            )?
        } else {
            self.connection.execute(
                "UPDATE messages SET status = ?3 WHERE chat = ?1 AND id = ?2 AND status < ?3",
                params![chat, id, rank],
            )?
        };
        Ok(changed > 0)
    }

    /// [`Archive::set_status`] for a stage a receipt implies without saying
    /// when: the present stands in for the time only if the message moves, and
    /// a stage it is already past stays undated.
    fn reach_status(
        &self,
        chat: &str,
        id: &str,
        status: Delivery,
        at: Option<i64>,
        now: i64,
    ) -> Result<bool> {
        if at.is_none() {
            let past: bool = self.connection.query_row(
                "SELECT EXISTS (SELECT 1 FROM messages WHERE chat = ?1 AND id = ?2
                 AND status >= ?3 AND status <> ?4)",
                params![chat, id, status_rank(status), status_rank(Delivery::Failed)],
                |row| row.get(0),
            )?;
            if past {
                return Ok(false);
            }
        }
        self.set_status(chat, id, status, at.unwrap_or(now))
    }

    /// Replaces the local clock's stamp on a message we sent with the time
    /// WhatsApp's server acknowledged it, which incoming messages are stamped
    /// with too, so a reply never sorts above it when this computer's clock is
    /// ahead. Returns whether the stamp changed.
    /// The chat's activity follows: an activity time this message set moves
    /// to the chat's newest message, and later activity stays.
    pub fn restamp_sent(&self, chat: &str, id: &str, timestamp: i64) -> Result<bool> {
        let transaction = Batch::begin(&self.connection)?;
        let Some(old) = transaction
            .query_row(
                "SELECT timestamp FROM messages
                 WHERE chat = ?1 AND id = ?2 AND from_me = 1 AND timestamp != ?3",
                params![chat, id, timestamp],
                |row| row.get::<_, i64>(0),
            )
            .optional()?
        else {
            return Ok(false);
        };
        transaction.execute(
            "UPDATE messages SET timestamp = ?3 WHERE chat = ?1 AND id = ?2",
            params![chat, id, timestamp],
        )?;
        transaction.execute(
            "UPDATE chats SET last_activity = MAX(?3, CASE WHEN last_activity = ?2
                 THEN COALESCE((SELECT MAX(timestamp) FROM messages WHERE chat = ?1), ?3)
                 ELSE last_activity END)
             WHERE id = ?1",
            params![chat, old, timestamp],
        )?;
        transaction.commit()?;
        Ok(true)
    }

    /// Marks an incoming message as played and returns whether it was not yet.
    pub fn mark_played(&self, chat: &str, id: &str) -> Result<bool> {
        let changed = self.connection.execute(
            "UPDATE messages SET status = ?3 WHERE chat = ?1 AND id = ?2 AND from_me = 0 AND status < ?3",
            params![chat, id, status_rank(Delivery::Played)],
        )?;
        Ok(changed > 0)
    }

    /// Advances acknowledged outgoing messages through `timestamp` to `status` and returns changed ids.
    pub fn advance_statuses(
        &self,
        chat: &str,
        up_to: i64,
        status: Delivery,
        at: i64,
    ) -> Result<Vec<String>> {
        let rank = status_rank(status);
        let sent = status_rank(Delivery::Sent);
        let mut statement = self.connection.prepare(
            "SELECT id FROM messages WHERE chat = ?1 AND from_me = 1 AND timestamp <= ?2 AND status >= ?4 AND status < ?3",
        )?;
        let ids: Vec<String> = statement
            .query_map(params![chat, up_to, rank, sent], |row| row.get(0))?
            .collect::<Result<_>>()?;
        if let Some(column) = stamp_column(status) {
            self.connection.execute(
                &format!(
                    "UPDATE messages SET status = ?3, {column} = COALESCE({column}, ?4)
                     WHERE chat = ?1 AND from_me = 1 AND timestamp <= ?2 AND status >= ?5 AND status < ?3"
                ),
                params![chat, up_to, rank, at, sent],
            )?;
        } else {
            self.connection.execute(
                "UPDATE messages SET status = ?3 WHERE chat = ?1 AND from_me = 1 AND timestamp <= ?2 AND status >= ?4 AND status < ?3",
                params![chat, up_to, rank, sent],
            )?;
        }
        Ok(ids)
    }

    pub fn set_content(
        &self,
        chat: &str,
        id: &str,
        content: &Content,
        edited: bool,
    ) -> Result<bool> {
        // A revoke's writes land together, or a failed one leaves the row
        // as it was for a retry.
        let batch = Batch::begin(&self.connection)?;
        let changed = self.write_content(chat, id, content, edited)?;
        if matches!(content, Content::Revoked) {
            self.forget_revoked(chat, id)?;
        }
        batch.commit()?;
        Ok(changed)
    }

    /// Shows a message we are deleting for everyone as deleted, keeping its
    /// original protobuf, preview picture, pin and motion clip until
    /// WhatsApp accepts the revoke ([`Archive::forget_revoked`]): should the
    /// send fail, [`Archive::set_content`] with the old content restores it.
    pub fn mark_revoking(&self, chat: &str, id: &str) -> Result<bool> {
        self.write_content(chat, id, &Content::Revoked, false)
    }

    /// Lets go of what a message deleted for everyone has nothing left to
    /// serve: the original protobuf (body, media keys), the preview picture,
    /// its pin, and a motion photo's clip with the keys to fetch it. Only a
    /// row still shown as revoked is touched; false when there was none.
    pub fn forget_revoked(&self, chat: &str, id: &str) -> Result<bool> {
        let batch = Batch::begin(&self.connection)?;
        let changed = batch.execute(
            "UPDATE messages SET raw = NULL, thumbnail = NULL
             WHERE chat = ?1 AND id = ?2 AND json_valid(content)
               AND json_extract(content, '$.kind') = 'revoked'",
            params![chat, id],
        )?;
        if changed > 0 {
            // For good: the row that refuses the pin again can be cleared.
            self.unpin(chat, id, i64::MAX)?;
            batch.execute(
                "DELETE FROM motion_clips WHERE chat = ?1 AND parent = ?2",
                params![chat, id],
            )?;
        }
        batch.commit()?;
        Ok(changed > 0)
    }

    fn write_content(&self, chat: &str, id: &str, content: &Content, edited: bool) -> Result<bool> {
        let changed = self.connection.execute(
            "UPDATE messages SET content = ?3, edited = ?4 WHERE chat = ?1 AND id = ?2",
            params![
                chat,
                id,
                serde_json::to_string(content).unwrap_or_default(),
                edited
            ],
        )?;
        Ok(changed > 0)
    }

    /// Replaces an edited body and its mention metadata in one write. An edit
    /// that arrives after the message was deleted for everyone changes nothing.
    pub fn set_edited_content(
        &self,
        chat: &str,
        id: &str,
        content: &Content,
        mentions: &[crate::model::MentionRef],
    ) -> Result<bool> {
        let changed = self.connection.execute(
            "UPDATE messages SET content = ?3, mentions = ?4, edited = 1
             WHERE chat = ?1 AND id = ?2
               AND NOT (json_valid(content) AND json_extract(content, '$.kind') = 'revoked')",
            params![
                chat,
                id,
                serde_json::to_string(content).unwrap_or_default(),
                serde_json::to_string(mentions).unwrap_or_default(),
            ],
        )?;
        Ok(changed > 0)
    }

    /// Upserts a reaction, or removes it when the emoji is empty.
    pub fn set_reaction(
        &self,
        chat: &str,
        id: &str,
        sender: &str,
        from_me: bool,
        emoji: &str,
    ) -> Result<Option<Message>> {
        let Some(mut message) = self.message(chat, id)? else {
            return Ok(None);
        };
        message
            .reactions
            .retain(|reaction| reaction.sender != sender);
        if !emoji.is_empty() {
            message.reactions.push(crate::model::Reaction {
                sender: sender.to_owned(),
                from_me,
                emoji: emoji.to_owned(),
            });
        }
        self.connection.execute(
            "UPDATE messages SET reactions = ?3 WHERE chat = ?1 AND id = ?2",
            params![
                chat,
                id,
                serde_json::to_string(&message.reactions).unwrap_or_default()
            ],
        )?;
        Ok(Some(message))
    }

    pub fn upsert_contact(&self, contact: &Contact) -> Result<()> {
        self.connection.execute(
            "INSERT INTO contacts (id, full_name, first_name, push_name, saved) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET
                first_name = CASE WHEN excluded.full_name IS NULL THEN first_name
                    ELSE excluded.first_name END,
                full_name = COALESCE(excluded.full_name, full_name),
                push_name = COALESCE(excluded.push_name, push_name),
                saved = MAX(contacts.saved, excluded.saved),
                removed = CASE WHEN excluded.saved THEN 0 ELSE removed END",
            params![
                contact.id,
                contact.full_name,
                contact.first_name,
                contact.push_name,
                i64::from(contact.saved)
            ],
        )?;
        Ok(())
    }

    /// Returns a contact by id.
    pub fn contact(&self, id: &str) -> Result<Option<Contact>> {
        self.connection
            .query_row(
                "SELECT id, full_name, first_name, push_name, saved FROM contacts WHERE id = ?1",
                params![id],
                |row| {
                    Ok(Contact {
                        id: row.get(0)?,
                        full_name: saved_name(row.get(1)?),
                        first_name: row.get(2)?,
                        push_name: row.get(3)?,
                        saved: row.get::<_, i64>(4)? != 0,
                    })
                },
            )
            .optional()
    }

    pub fn contacts(&self) -> Result<Vec<Contact>> {
        let mut statement = self
            .connection
            .prepare("SELECT id, full_name, first_name, push_name, saved FROM contacts")?;
        let rows = statement.query_map([], |row| {
            Ok(Contact {
                id: row.get(0)?,
                full_name: saved_name(row.get(1)?),
                first_name: row.get(2)?,
                push_name: row.get(3)?,
                saved: row.get::<_, i64>(4)? != 0,
            })
        })?;
        rows.collect()
    }

    /// Drops a contact's saved name, keeping the name they gave themselves.
    /// They count as deleted until the address book saves them again.
    pub fn forget_contact(&self, id: &str) -> Result<()> {
        self.connection.execute(
            "UPDATE contacts SET saved = 0, removed = 1, full_name = NULL, first_name = NULL
             WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    /// Whether the contact was deleted and not saved again since.
    pub fn contact_removed(&self, id: &str) -> Result<bool> {
        self.connection.query_row(
            "SELECT EXISTS (SELECT 1 FROM contacts WHERE id = ?1 AND removed)",
            params![id],
            |row| row.get(0),
        )
    }

    /// Whether any status update is filed under `sender`.
    pub fn has_statuses_from(&self, sender: &str) -> Result<bool> {
        self.connection.query_row(
            "SELECT EXISTS (SELECT 1 FROM statuses WHERE sender = ?1)",
            params![sender],
            |row| row.get(0),
        )
    }

    /// Stores one status update, keeping its seen state when it is already
    /// there, taking a better poster name when the row offers one, and never
    /// dropping a picture or video that already downloaded.
    pub fn put_status(&self, status: &StatusUpdate) -> Result<()> {
        let mut status = status.clone();
        if let Ok(Some(existing)) = self.status(&status.id)
            && let Some(media) = status_media_mut(&mut status.content)
            && media.path.is_none()
            && let Some(downloaded) = status_media(&existing.content)
        {
            media.path = downloaded.path.clone();
        }
        let content = serde_json::to_string(&status.content)
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
        self.connection.execute(
            "INSERT INTO statuses (id, sender, sender_name, timestamp, from_me, content, background, viewed)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
                sender_name = COALESCE(excluded.sender_name, statuses.sender_name),
                content = excluded.content,
                background = COALESCE(excluded.background, statuses.background),
                viewed = statuses.viewed",
            params![
                status.id,
                status.sender,
                status.sender_name,
                status.timestamp,
                i64::from(status.from_me),
                content,
                status.background.map(i64::from),
                i64::from(status.viewed),
            ],
        )?;
        Ok(())
    }

    /// Every status update in the archive, newest first.
    pub fn statuses(&self) -> Result<Vec<StatusUpdate>> {
        self.query_statuses("SELECT id, sender, sender_name, timestamp, from_me, content, background, viewed, download_failed FROM statuses ORDER BY timestamp DESC")
    }

    /// One status update by id.
    pub fn status(&self, id: &str) -> Result<Option<StatusUpdate>> {
        self.connection
            .query_row(
                "SELECT id, sender, sender_name, timestamp, from_me, content, background, viewed, download_failed FROM statuses WHERE id = ?1",
                params![id],
                status_row,
            )
            .optional()
    }

    /// The status's own protobuf, kept for downloading its picture again.
    pub fn status_raw(&self, id: &str) -> Result<Option<Vec<u8>>> {
        self.connection
            .query_row(
                "SELECT raw FROM statuses WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()
            .map(Option::flatten)
    }

    /// Stores the status's own protobuf.
    pub fn set_status_raw(&self, id: &str, raw: &[u8]) -> Result<()> {
        self.connection.execute(
            "UPDATE statuses SET raw = ?2 WHERE id = ?1",
            params![id, raw],
        )?;
        Ok(())
    }

    /// Records whether the status picture's last download failed.
    pub fn set_status_download_failed(&self, id: &str, failed: bool) -> Result<()> {
        self.connection.execute(
            "UPDATE statuses SET download_failed = ?2 WHERE id = ?1",
            params![id, i64::from(failed)],
        )?;
        Ok(())
    }

    /// Stores a downloaded picture's or video's path on a status.
    pub fn set_status_media_path(&self, id: &str, path: &Path) -> Result<()> {
        let Some(mut status) = self.status(id)? else {
            return Ok(());
        };
        let Some(media) = status_media_mut(&mut status.content) else {
            return Ok(());
        };
        media.path = Some(path.to_owned());
        self.put_status(&status)
    }

    /// Forgets statuses posted before `before` (unix seconds); their 24 hours
    /// are up.
    pub fn prune_statuses(&self, before: i64) -> Result<()> {
        self.connection
            .execute("DELETE FROM statuses WHERE timestamp < ?1", params![before])?;
        Ok(())
    }

    /// Forgets a status update its poster took back, and keeps it out should
    /// it be delivered again.
    pub fn remove_status(&self, id: &str) -> Result<()> {
        let transaction = Batch::begin(&self.connection)?;
        self.delete_message(STATUS_CHAT, id)?;
        transaction.execute("DELETE FROM statuses WHERE id = ?1", params![id])?;
        transaction.commit()
    }

    /// Whether a status update was taken back by its poster.
    pub fn status_removed(&self, id: &str) -> Result<bool> {
        self.message_removed(STATUS_CHAT, id)
    }

    /// Marks one status update as seen on this device.
    pub fn mark_status_viewed(&self, id: &str) -> Result<()> {
        self.connection
            .execute("UPDATE statuses SET viewed = 1 WHERE id = ?1", params![id])?;
        Ok(())
    }

    fn query_statuses(&self, sql: &str) -> Result<Vec<StatusUpdate>> {
        let mut statement = self.connection.prepare(sql)?;
        let rows = statement.query_map([], status_row)?;
        rows.collect()
    }

    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        self.connection
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()
    }

    /// Older archives discarded pin times and could lose mute sync. Request
    /// one library-managed snapshot for an existing archive. Fresh links
    /// already receive snapshots; reconnecting must not add another request.
    pub fn take_preferences_refresh(&self) -> Result<bool> {
        const KEY: &str = "chat_preferences_refresh_v1";
        if self.meta(KEY)?.is_some() {
            return Ok(false);
        }
        let existing: bool =
            self.connection
                .query_row("SELECT EXISTS(SELECT 1 FROM chats)", [], |row| row.get(0))?;
        self.set_meta(KEY, "requested")?;
        Ok(existing)
    }

    /// The phone's "Keep chats archived", inverted as WhatsApp sends it:
    /// `Some(true)` when a new message brings an archived chat back. `None`
    /// until the phone has said.
    pub fn unarchive_chats(&self) -> Result<Option<bool>> {
        Ok(self.meta(UNARCHIVE_CHATS)?.map(|value| value == "1"))
    }

    /// Records the phone's "Keep chats archived" (inverted, as
    /// [`Archive::unarchive_chats`]) changed at `timestamp` milliseconds,
    /// unless a newer change is stored, so a replayed snapshot cannot undo
    /// it. Returns the setting in force.
    pub fn set_unarchive_chats_at(&self, unarchive: bool, timestamp: i64) -> Result<bool> {
        let stored = self
            .meta(UNARCHIVE_CHATS_AT)?
            .and_then(|value| value.parse::<i64>().ok());
        if stored.is_some_and(|stored| stored > timestamp) {
            return Ok(self.unarchive_chats()?.unwrap_or(unarchive));
        }
        // One statement, so a failed write leaves the previous pair intact.
        self.connection.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2), (?3, ?4)
                ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![
                UNARCHIVE_CHATS,
                if unarchive { "1" } else { "0" },
                UNARCHIVE_CHATS_AT,
                timestamp.to_string()
            ],
        )?;
        Ok(unarchive)
    }

    /// The phone's "Disable link previews": `Some(true)` when it is on.
    /// `None` until the phone has said.
    pub fn link_previews_disabled(&self) -> Result<Option<bool>> {
        Ok(self.meta(LINK_PREVIEWS_DISABLED)?.map(|value| value == "1"))
    }

    /// Records the phone's "Disable link previews" changed at `timestamp`
    /// milliseconds, unless a newer change is stored, so a replayed snapshot
    /// cannot undo it. Returns the setting in force.
    pub fn set_link_previews_disabled_at(&self, disabled: bool, timestamp: i64) -> Result<bool> {
        let stored = self
            .meta(LINK_PREVIEWS_DISABLED_AT)?
            .and_then(|value| value.parse::<i64>().ok());
        if stored.is_some_and(|stored| stored > timestamp) {
            return Ok(self.link_previews_disabled()?.unwrap_or(disabled));
        }
        // One statement, so a failed write leaves the previous pair intact.
        self.connection.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2), (?3, ?4)
                ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![
                LINK_PREVIEWS_DISABLED,
                if disabled { "1" } else { "0" },
                LINK_PREVIEWS_DISABLED_AT,
                timestamp.to_string()
            ],
        )?;
        Ok(disabled)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.connection.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// Clears all archived data during unlinking.
    pub fn clear(&self) -> Result<()> {
        self.connection.execute_batch(
            "DELETE FROM poll_history; DELETE FROM poll_votes; DELETE FROM polls; DELETE FROM group_receipts; DELETE FROM edit_ids; DELETE FROM cleared_calls; DELETE FROM messages; DELETE FROM stars; DELETE FROM motion_clips; DELETE FROM statuses; DELETE FROM community_subgroups; DELETE FROM communities; DELETE FROM chats; DELETE FROM chat_removals; DELETE FROM message_removals; DELETE FROM pending_message_removals; DELETE FROM contacts; DELETE FROM meta; DELETE FROM lids; DELETE FROM drafts; DELETE FROM message_pins; DELETE FROM stickers; DELETE FROM local_chat_labels; DELETE FROM local_labels; DELETE FROM removed_recent_stickers; DELETE FROM favorite_stickers; DELETE FROM favorites; DELETE FROM favorite_changes;",
        )
    }
}

/// A stored saved name, unless it is only a phone number: history once filed
/// WhatsApp's masked number (`+55∙∙∙∙∙∙∙∙12`) as one, hiding the profile name.
fn saved_name(name: Option<String>) -> Option<String> {
    name.filter(|name| !crate::model::is_number_only(name))
}

/// The file a status post downloads: its picture or its video.
fn status_media(content: &Content) -> Option<&Media> {
    match content {
        Content::Image { media, .. } | Content::Video { media, .. } => Some(media),
        _ => None,
    }
}

fn status_media_mut(content: &mut Content) -> Option<&mut Media> {
    match content {
        Content::Image { media, .. } | Content::Video { media, .. } => Some(media),
        _ => None,
    }
}

/// Reads one `statuses` row.
fn status_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<StatusUpdate> {
    let content: String = row.get(5)?;
    Ok(StatusUpdate {
        id: row.get(0)?,
        sender: row.get(1)?,
        sender_name: saved_name(row.get(2)?),
        timestamp: row.get(3)?,
        from_me: row.get::<_, i64>(4)? != 0,
        content: serde_json::from_str(&content).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                5,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?,
        background: row.get::<_, Option<i64>>(6)?.map(|value| value as u32),
        viewed: row.get::<_, i64>(7)? != 0,
        download_failed: row.get::<_, i64>(8)? != 0,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    /// Makes filing the message `id` fail, as a full disk would.
    pub(crate) fn reject_message(archive: &super::Archive, id: &str) {
        archive
            .connection
            .execute_batch(&format!(
                "CREATE TRIGGER reject_message BEFORE INSERT ON messages WHEN NEW.id = '{id}'
                 BEGIN SELECT RAISE(ABORT, 'fixture failure'); END;"
            ))
            .unwrap();
    }

    /// Every row of the tables history fills, in insertion order, to tell
    /// two archives apart.
    pub(crate) fn dump(archive: &super::Archive) -> Vec<String> {
        let mut rows = Vec::new();
        for table in [
            "chats",
            "messages",
            "contacts",
            "group_receipts",
            "lids",
            "message_removals",
            "pending_message_removals",
            "chat_removals",
            "meta",
        ] {
            let mut statement = archive
                .connection
                .prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))
                .unwrap();
            let columns = statement.column_count();
            let table_rows = statement
                .query_map([], |row| {
                    let values: Vec<rusqlite::types::Value> = (0..columns)
                        .map(|column| row.get(column))
                        .collect::<rusqlite::Result<_>>()?;
                    Ok(format!("{table}: {values:?}"))
                })
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap();
            rows.extend(table_rows);
        }
        rows
    }

    #[test]
    fn a_batch_commits_its_writes_together() {
        let archive = super::Archive::in_memory().unwrap();
        archive.begin_batch().unwrap();
        archive.ensure_chat("1@s.whatsapp.net", "One").unwrap();
        archive.ensure_chat("2@s.whatsapp.net", "Two").unwrap();
        assert!(archive.in_batch_for_test());
        archive.end_batch().unwrap();
        assert!(!archive.in_batch_for_test(), "nothing is left open");
        assert!(archive.chat("1@s.whatsapp.net").unwrap().is_some());
        assert!(archive.chat("2@s.whatsapp.net").unwrap().is_some());
    }

    /// A step that fails inside a batch rolls back alone, as it did when
    /// it committed by itself, and the steps around it still land.
    #[test]
    fn a_failed_step_inside_a_batch_rolls_back_alone() {
        let archive = super::Archive::in_memory().unwrap();
        archive.ensure_chat("1@s.whatsapp.net", "One").unwrap();
        archive
            .insert_message(&message("1@s.whatsapp.net", "gone", 100, false), None)
            .unwrap();
        archive.begin_batch().unwrap();
        archive.ensure_chat("2@s.whatsapp.net", "Two").unwrap();
        // A nested batch of its own that fails half way.
        set_message_deletion_failure(&archive, true);
        assert!(
            archive
                .delete_message_aliases(&["1@s.whatsapp.net".into()], "gone")
                .is_err()
        );
        set_message_deletion_failure(&archive, false);
        archive.ensure_chat("3@s.whatsapp.net", "Three").unwrap();
        archive.end_batch().unwrap();
        assert!(!archive.in_batch_for_test());
        assert!(archive.chat("2@s.whatsapp.net").unwrap().is_some());
        assert!(archive.chat("3@s.whatsapp.net").unwrap().is_some());
        assert!(
            !archive.message_removed("1@s.whatsapp.net", "gone").unwrap(),
            "the failed step's barrier rolled back with it"
        );
        assert!(
            archive
                .message("1@s.whatsapp.net", "gone")
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn a_batch_that_cannot_commit_leaves_no_transaction_open() {
        let archive = super::Archive::in_memory().unwrap();
        archive.begin_batch().unwrap();
        archive.ensure_chat("1@s.whatsapp.net", "One").unwrap();
        // Something ended the transaction under the batch.
        archive.connection.execute_batch("ROLLBACK").unwrap();
        assert!(archive.end_batch().is_err());
        assert!(!archive.in_batch_for_test());
        archive.ensure_chat("2@s.whatsapp.net", "Two").unwrap();
        assert!(archive.chat("2@s.whatsapp.net").unwrap().is_some());
    }

    /// Makes dropping a contact's saved name fail, as a full disk would.
    pub(crate) fn set_contact_removal_failure(archive: &super::Archive, fail: bool) {
        archive.connection.execute_batch(if fail {
            "CREATE TRIGGER reject_contact_removal BEFORE UPDATE OF removed ON contacts WHEN NEW.removed BEGIN SELECT RAISE(ABORT, 'fixture failure'); END;"
        } else {
            "DROP TRIGGER reject_contact_removal"
        }).unwrap();
    }

    pub(crate) fn reject_archive_updates(archive: &super::Archive) {
        archive.connection.execute_batch(
            "CREATE TRIGGER reject_archive_update BEFORE UPDATE OF archived ON chats BEGIN SELECT RAISE(ABORT, 'fixture failure'); END;"
        ).unwrap();
    }

    pub(crate) fn set_derived_update_failure(archive: &super::Archive, fail: bool) {
        archive.connection.execute_batch(if fail {
            "CREATE TRIGGER reject_derived_update BEFORE UPDATE OF content ON messages BEGIN SELECT RAISE(ABORT, 'fixture failure'); END;"
        } else {
            "DROP TRIGGER reject_derived_update"
        }).unwrap();
    }

    pub(crate) fn set_message_deletion_failure(archive: &super::Archive, fail: bool) {
        archive.connection.execute_batch(if fail {
            "CREATE TRIGGER reject_message_deletion BEFORE DELETE ON messages BEGIN SELECT RAISE(ABORT, 'fixture failure'); END;"
        } else {
            "DROP TRIGGER reject_message_deletion"
        }).unwrap();
    }

    /// Failed unlink cannot apply the previous account's terminal barriers.
    #[test]
    fn completed_deletion_barriers_remain_owned_after_failed_unlink() {
        let archive = Archive::in_memory().unwrap();
        let chat = "1-1@g.us";
        archive.set_meta("me_pn", "old-account").unwrap();
        archive.ensure_chat(chat, "Fixture").unwrap();
        archive
            .insert_message(&message(chat, "removed", 100, true), None)
            .unwrap();
        archive.delete_message(chat, "removed").unwrap();
        archive
            .insert_message(&message(chat, "kept", 200, true), None)
            .unwrap();
        set_message_deletion_failure(&archive, true);
        assert!(archive.clear().is_err());
        set_message_deletion_failure(&archive, false);
        archive.set_meta("me_pn", "new-account").unwrap();
        assert!(!archive.message_removed(chat, "removed").unwrap());
        assert!(archive.removed_message_ids(chat).unwrap().is_empty());
        archive
            .insert_message(&message(chat, "removed", 100, true), None)
            .unwrap();
        assert!(archive.message(chat, "removed").unwrap().is_some());
        archive.set_meta("me_pn", "old-account").unwrap();
        assert!(archive.message_removed(chat, "removed").unwrap());
        archive.set_meta("me_pn", "new-account").unwrap();
        archive.delete_message(chat, "removed").unwrap();
        assert!(archive.message_removed(chat, "removed").unwrap());
        archive.set_meta("me_pn", "old-account").unwrap();
        assert!(!archive.message_removed(chat, "removed").unwrap());
    }

    /// Confirmed work survives encrypted restart and blocks replay before cleanup.
    #[test]
    fn confirmed_deletion_survives_restart_without_an_outgoing_request() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("fixture.db");
        let key = [73; 32];
        let chat = "1@s.whatsapp.net";
        let aliases = [chat.to_owned()];
        {
            let archive = Archive::open_with_key(&path, &key).unwrap();
            archive.ensure_chat(chat, "Fixture").unwrap();
            archive
                .insert_message(&message(chat, "removed", 100, true), None)
                .unwrap();
            archive
                .confirm_message_removal("fixture-account", &aliases, "removed")
                .unwrap();
            set_message_deletion_failure(&archive, true);
            assert!(archive.delete_message_aliases(&aliases, "removed").is_err());
            // A confirmation for an unseen message also survives without message metadata.
            archive
                .confirm_message_removal("fixture-account", &aliases, "unseen")
                .unwrap();
        }
        let archive = Archive::open_with_key(&path, &key).unwrap();
        assert!(
            archive
                .confirmed_message_removals("another-account")
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            archive
                .confirmed_message_removals("fixture-account")
                .unwrap()
                .len(),
            2
        );
        assert!(
            archive
                .pending_message_removals("fixture-account")
                .unwrap()
                .is_empty()
        );
        assert!(archive.message_removed(chat, "removed").unwrap());
        archive.set_meta("me_pn", "another-account").unwrap();
        assert!(!archive.message_removed(chat, "removed").unwrap());
        archive.set_meta("me_pn", "fixture-account").unwrap();
        assert!(archive.message_removed(chat, "removed").unwrap());
        archive
            .insert_message(&message(chat, "unseen", 200, true), None)
            .unwrap();
        assert!(archive.message(chat, "unseen").unwrap().is_none());
        set_message_deletion_failure(&archive, false);
        for (chat, id) in archive
            .confirmed_message_removals("fixture-account")
            .unwrap()
        {
            archive.delete_message_aliases(&[chat], &id).unwrap();
        }
        assert!(archive.message(chat, "removed").unwrap().is_none());
        assert!(
            archive
                .confirmed_message_removals("fixture-account")
                .unwrap()
                .is_empty()
        );
        archive
            .confirm_message_removal("fixture-account", &aliases, "unlinked")
            .unwrap();
        archive.clear().unwrap();
        assert!(
            archive
                .confirmed_message_removals("fixture-account")
                .unwrap()
                .is_empty()
        );
    }
    use super::*;
    use crate::model::Content;

    #[test]
    fn group_description_migrates_existing_chats() {
        let connection = Connection::open_in_memory().unwrap();
        connection.execute_batch(SCHEMA).unwrap();
        connection
            .execute_batch(
                "INSERT INTO chats (id, name, kind) VALUES ('fixture@g.us', 'Fixture', 'group');",
            )
            .unwrap();
        let archive = Archive::prepare(connection).unwrap();
        let columns: Vec<String> = archive
            .connection
            .prepare("PRAGMA table_info(chats)")
            .unwrap()
            .query_map([], |row| row.get(1))
            .unwrap()
            .collect::<Result<_>>()
            .unwrap();
        assert!(columns.iter().any(|name| name == "group_description"));
        let description: Option<String> = archive
            .connection
            .query_row(
                "SELECT group_description FROM chats WHERE id = 'fixture@g.us'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(description, None);
    }

    #[test]
    fn group_description_states_survive_partial_updates_and_reopening() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("fixture.db");
        let key = [32; 32];
        let group = "fixture@g.us";
        {
            let archive = Archive::open_with_key(&path, &key).unwrap();
            archive.ensure_chat(group, "Fixture").unwrap();
            assert_eq!(
                archive.chat(group).unwrap().unwrap().group_description,
                None
            );
            archive.set_group_description(group, " \n\t").unwrap();
            assert_eq!(
                archive
                    .chat(group)
                    .unwrap()
                    .unwrap()
                    .group_description
                    .as_deref(),
                Some("")
            );
            archive
                .set_group_description(group, " First line 🦀\nSecond line ")
                .unwrap();
            archive
                .upsert_chat(&Chat::new(group.into(), "From history".into()))
                .unwrap();
            archive
                .set_group_info(group, None, &["peer@s.whatsapp.net".into()], false)
                .unwrap();
            assert_eq!(
                archive.chats().unwrap()[0].group_description.as_deref(),
                Some(" First line 🦀\nSecond line ")
            );
        }
        let archive = Archive::open_with_key(&path, &key).unwrap();
        assert_eq!(
            archive
                .chat(group)
                .unwrap()
                .unwrap()
                .group_description
                .as_deref(),
            Some(" First line 🦀\nSecond line ")
        );
        archive.set_group_description(group, "").unwrap();
        drop(archive);
        let archive = Archive::open_with_key(&path, &key).unwrap();
        assert_eq!(
            archive
                .chat(group)
                .unwrap()
                .unwrap()
                .group_description
                .as_deref(),
            Some("")
        );
    }

    #[test]
    fn group_descriptions_stay_in_their_account_archives() {
        let root = tempfile::tempdir().unwrap();
        let dirs = crate::paths::AppDirs::under(root.path());
        let first = dirs.account(&crate::model::AccountId("1".into()));
        let second = dirs.account(&crate::model::AccountId("2".into()));
        first.ensure().unwrap();
        second.ensure().unwrap();
        let first_archive = Archive::open_with_key(&first.archive_db(), &[11; 32]).unwrap();
        let second_archive = Archive::open_with_key(&second.archive_db(), &[12; 32]).unwrap();
        let group = "fixture@g.us";
        first_archive.ensure_chat(group, "Fixture").unwrap();
        second_archive.ensure_chat(group, "Fixture").unwrap();
        first_archive
            .set_group_description(group, "First account")
            .unwrap();
        assert_eq!(
            second_archive
                .chat(group)
                .unwrap()
                .unwrap()
                .group_description,
            None
        );
        second_archive
            .set_group_description(group, "Second account")
            .unwrap();
        assert_eq!(
            first_archive
                .chat(group)
                .unwrap()
                .unwrap()
                .group_description
                .as_deref(),
            Some("First account")
        );
        drop(first_archive);
        drop(second_archive);
        for (account, key, expected) in [
            (first, [11; 32], "First account"),
            (second, [12; 32], "Second account"),
        ] {
            let archive = Archive::open_with_key(&account.archive_db(), &key).unwrap();
            assert_eq!(
                archive
                    .chat(group)
                    .unwrap()
                    .unwrap()
                    .group_description
                    .as_deref(),
                Some(expected)
            );
        }
    }

    pub(crate) fn message(chat: &str, id: &str, timestamp: i64, from_me: bool) -> Message {
        Message {
            id: id.into(),
            chat: chat.into(),
            sender: if from_me { "me@s.whatsapp.net" } else { chat }.into(),
            sender_name: None,
            from_me,
            timestamp,
            content: Content::text(format!("message {id}")),
            status: if from_me {
                Delivery::Pending
            } else {
                Delivery::None
            },
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            history_order: None,
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        }
    }

    /// A disappearing-timer notice as the worker files it, under the prefix
    /// the archive's queries filter on, so a change to either fails a test.
    pub(crate) fn timer_notice(chat: &str, suffix: &str, timestamp: i64) -> Message {
        let mut notice = message(
            chat,
            &format!("{}{suffix}", crate::model::TIMER_NOTICE_PREFIX),
            timestamp,
            false,
        );
        notice.content = Content::DisappearingTimer { seconds: 86_400 };
        notice
    }

    #[test]
    fn starring_a_message_survives_a_restart() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("fixture.db");
        let key = [7; 32];
        {
            let archive = Archive::open_with_key(&path, &key).unwrap();
            archive.ensure_chat("1@s.whatsapp.net", "Fixture").unwrap();
            archive
                .insert_message(&message("1@s.whatsapp.net", "m1", 100, false), None)
                .unwrap();
            archive.star("1@s.whatsapp.net", "m1", 500).unwrap();
        }
        let archive = Archive::open_with_key(&path, &key).unwrap();
        assert!(
            archive
                .starred_ids("1@s.whatsapp.net")
                .unwrap()
                .contains("m1")
        );
        let list = archive.starred(50).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].starred_at, 500);
        assert_eq!(list[0].message.content.full_summary(), "message m1");
        archive.unstar("1@s.whatsapp.net", "m1", 600).unwrap();
        assert!(archive.starred(50).unwrap().is_empty());
    }

    #[test]
    fn an_older_unstar_does_not_clear_a_newer_star() {
        let archive = Archive::in_memory().unwrap();
        archive.ensure_chat("1@s.whatsapp.net", "Fixture").unwrap();
        archive
            .insert_message(&message("1@s.whatsapp.net", "m1", 100, false), None)
            .unwrap();
        archive.star("1@s.whatsapp.net", "m1", 500).unwrap();
        assert!(
            !archive
                .set_star("1@s.whatsapp.net", "m1", false, 400, false)
                .unwrap()
        );
        assert_eq!(archive.starred(50).unwrap().len(), 1);
        assert!(
            archive
                .set_star("1@s.whatsapp.net", "m1", false, 700, false)
                .unwrap()
        );
        assert!(archive.starred(50).unwrap().is_empty());
    }

    /// A star and the unstar that follows it can share a second, and the
    /// phone may replay the star later with that same second. The replay must
    /// not put back a star the reader has already removed.
    #[test]
    fn a_replayed_star_in_the_same_second_does_not_come_back() {
        let archive = Archive::in_memory().unwrap();
        archive.ensure_chat("1@s.whatsapp.net", "Fixture").unwrap();
        archive
            .insert_message(&message("1@s.whatsapp.net", "m1", 100, false), None)
            .unwrap();
        archive.star("1@s.whatsapp.net", "m1", 500).unwrap();
        assert!(
            archive
                .set_star("1@s.whatsapp.net", "m1", false, 500, false)
                .unwrap(),
            "the unstar of the same second is the newer one"
        );
        assert!(
            !archive
                .set_star("1@s.whatsapp.net", "m1", true, 500, true)
                .unwrap(),
            "the replay does not put the star back"
        );
        assert!(archive.starred(50).unwrap().is_empty());
        // A live event of that same second still wins over the stored row.
        assert!(
            archive
                .set_star("1@s.whatsapp.net", "m1", true, 500, false)
                .unwrap()
        );
        assert_eq!(archive.starred(50).unwrap().len(), 1);
    }

    #[test]
    fn a_locked_chat_stays_out_of_the_starred_list() {
        let archive = Archive::in_memory().unwrap();
        archive.ensure_chat("1@s.whatsapp.net", "Fixture").unwrap();
        archive
            .insert_message(&message("1@s.whatsapp.net", "m1", 100, false), None)
            .unwrap();
        archive.star("1@s.whatsapp.net", "m1", 500).unwrap();
        archive.set_locked("1@s.whatsapp.net", true).unwrap();
        assert!(archive.starred(50).unwrap().is_empty());
        archive.set_locked("1@s.whatsapp.net", false).unwrap();
        assert_eq!(archive.starred(50).unwrap().len(), 1);
    }

    #[test]
    fn a_deleted_message_leaves_the_starred_list() {
        let archive = Archive::in_memory().unwrap();
        archive.ensure_chat("1@s.whatsapp.net", "Fixture").unwrap();
        archive
            .insert_message(&message("1@s.whatsapp.net", "m1", 100, false), None)
            .unwrap();
        archive.star("1@s.whatsapp.net", "m1", 500).unwrap();
        assert_eq!(archive.starred(50).unwrap().len(), 1);
        assert!(archive.delete_message("1@s.whatsapp.net", "m1").unwrap());
        assert!(
            archive.starred(50).unwrap().is_empty(),
            "the list hides a message deleted here"
        );
    }

    #[test]
    fn starred_messages_come_back_newest_star_first() {
        let archive = Archive::in_memory().unwrap();
        archive.ensure_chat("1@s.whatsapp.net", "Fixture").unwrap();
        for (id, at) in [("old", 100), ("new", 900)] {
            archive
                .insert_message(&message("1@s.whatsapp.net", id, 50, false), None)
                .unwrap();
            archive.star("1@s.whatsapp.net", id, at).unwrap();
        }
        let list = archive.starred(50).unwrap();
        let ids: Vec<&str> = list.iter().map(|entry| entry.message.id.as_str()).collect();
        assert_eq!(ids, vec!["new", "old"]);
    }

    #[test]
    fn a_starred_message_keeps_its_whole_text() {
        let archive = Archive::in_memory().unwrap();
        archive.ensure_chat("1@s.whatsapp.net", "Fixture").unwrap();
        let mut written = message("1@s.whatsapp.net", "m1", 100, false);
        written.content = Content::text("first line\nsecond line");
        archive.insert_message(&written, None).unwrap();
        archive.star("1@s.whatsapp.net", "m1", 500).unwrap();
        let list = archive.starred(50).unwrap();
        assert_eq!(
            list[0].message.content.full_summary(),
            "first line\nsecond line",
            "the list draws the message as written, not only its first line"
        );
        assert_eq!(
            list[0].message.timestamp, 100,
            "the bubble can show the message's time"
        );
    }

    /// `left` reads like a SQL keyword, so this pins down that it is usable as
    /// a column name on the engine the app ships: the migration adds it to an
    /// archive that predates it and already holds rows, and the reads and the
    /// write the leave goes through name it bare and qualified.
    #[test]
    fn the_leave_column_lands_on_an_archive_that_predates_it() {
        fn has_left(connection: &Connection) -> bool {
            connection
                .prepare("PRAGMA table_info(chats)")
                .expect("table info")
                .query_map([], |row| row.get::<_, String>(1))
                .expect("column names")
                .any(|name| name.as_deref() == Ok("left"))
        }

        let connection = Connection::open_in_memory().expect("opens");
        // An archive made before the leave feature: the chats table without
        // `left`, and rows already in it. `left` is not in `SCHEMA`, it only
        // ever arrives through `MIGRATIONS`.
        connection.execute_batch(SCHEMA).expect("the older schema");
        connection
            .execute_batch(
                "INSERT INTO chats (id, name, kind) VALUES ('1-2@g.us', 'Rust', 'group');
                 INSERT INTO chats (id, name, kind) VALUES ('3@s.whatsapp.net', 'Ana', 'direct');",
            )
            .expect("rows");
        assert!(!has_left(&connection), "the table predates the column");

        // The archive the migration leaves behind, not a fresh one: every
        // assertion below has to run against the table `left` was just added
        // to, which is the one the review asked about.
        let archive = Archive::prepare(connection).expect("the migration adds the column");
        assert!(has_left(&archive.connection), "the column arrived");

        // The row that was there when the column arrived takes the default.
        let id = "1-2@g.us";
        assert!(
            !archive.chat(id).expect("row").expect("chat").left,
            "an existing row takes the default"
        );
        assert!(
            !archive
                .chat("3@s.whatsapp.net")
                .expect("row")
                .expect("chat")
                .left,
            "and so does the other one"
        );
        // The write, then the read that goes through `CHAT_COLUMNS`, which
        // names `c.left` in the same statement as its `LEFT JOIN`.
        archive.set_left(id, true).expect("the update");
        assert!(archive.chat(id).expect("row").expect("chat").left);
        archive.set_left(id, false).expect("the update back");
        assert!(!archive.chat(id).expect("row").expect("chat").left);
        // And the name on its own, bare and unqualified, in a select, in an
        // update and in a where.
        let mut statement = archive
            .connection
            .prepare("SELECT left FROM chats")
            .expect("a bare left in a select");
        assert_eq!(
            statement
                .query_row([], |row| row.get::<_, i64>(0))
                .expect("the value"),
            0
        );
        archive
            .connection
            .execute("UPDATE chats SET left = 1", [])
            .expect("a bare left in an update");
        let marked: i64 = archive
            .connection
            .query_row("SELECT COUNT(*) FROM chats WHERE left = 1", [], |row| {
                row.get(0)
            })
            .expect("a bare left in a where");
        assert_eq!(marked, 2, "both rows took the update");
    }

    #[test]
    fn a_leave_outlives_a_group_info_refresh() {
        let archive = Archive::in_memory().expect("opens");
        let id = "1-2@g.us";
        archive.ensure_chat(id, "Rust").expect("chat");
        archive.set_left(id, true).expect("left");
        assert!(archive.chat(id).expect("row").expect("chat").left);
        // The phone's metadata rewrites `read_only` on every refresh, which is
        // why the leave needs a field of its own.
        archive
            .set_group_info(id, Some("Rust"), &["other@s.whatsapp.net".into()], false)
            .expect("info");
        let row = archive.chat(id).expect("row").expect("chat");
        assert!(row.left, "the leave is remembered");
        assert!(!row.read_only, "the metadata is applied as it came");
        archive.set_left(id, false).expect("rejoined");
        assert!(!archive.chat(id).expect("row").expect("chat").left);
    }

    #[test]
    fn pinning_caps_at_three_active_and_drops_expired() {
        let archive = Archive::in_memory().unwrap();
        archive.ensure_chat("1@s.whatsapp.net", "Fixture").unwrap();
        for id in ["a", "b", "c", "d"] {
            archive
                .insert_message(&message("1@s.whatsapp.net", id, 100, false), None)
                .unwrap();
        }
        archive.pin("1@s.whatsapp.net", "a", 10, 1_000).unwrap();
        archive.pin("1@s.whatsapp.net", "b", 20, 1_000).unwrap();
        archive.pin("1@s.whatsapp.net", "c", 30, 1_000).unwrap();
        assert!(archive.pin_full("1@s.whatsapp.net", "d", 50, []).unwrap());
        assert!(!archive.pin_full("1@s.whatsapp.net", "a", 50, []).unwrap());
        archive.unpin("1@s.whatsapp.net", "b", 35).unwrap();
        assert!(!archive.pin_full("1@s.whatsapp.net", "d", 50, []).unwrap());
        archive.pin("1@s.whatsapp.net", "d", 40, 1_000).unwrap();
        let ids = archive.pinned_ids("1@s.whatsapp.net", 50).unwrap();
        assert!(ids.contains("a") && ids.contains("c") && ids.contains("d"));
        assert!(!ids.contains("b"));
        archive.pin("1@s.whatsapp.net", "a", 10, 40).unwrap();
        let ids = archive.pinned_ids("1@s.whatsapp.net", 50).unwrap();
        assert!(!ids.contains("a"), "expired pins leave the active set");
    }

    #[test]
    fn chat_pins_list_newest_first_with_message_body() {
        let archive = Archive::in_memory().unwrap();
        archive.ensure_chat("1@s.whatsapp.net", "Fixture").unwrap();
        archive
            .insert_message(&message("1@s.whatsapp.net", "old", 10, false), None)
            .unwrap();
        archive
            .insert_message(&message("1@s.whatsapp.net", "new", 20, true), None)
            .unwrap();
        archive.pin("1@s.whatsapp.net", "old", 1, 1_000).unwrap();
        archive.pin("1@s.whatsapp.net", "new", 2, 1_000).unwrap();
        archive.pin("1@s.whatsapp.net", "ghost", 3, 1_000).unwrap();
        let rows = archive.chat_pins("1@s.whatsapp.net", 50).unwrap();
        let ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, vec!["ghost", "new", "old"]);
        assert!(!rows[0].stored, "its message never reached this computer");
        assert!(rows[0].text.is_empty());
        assert!(rows[1].stored);
        assert_eq!(rows[1].text, "message new");
        assert!(rows[1].from_me);
        assert!(rows[1].pinner.by_me, "a pin made here says so");
        assert!(rows[1].pinner.sender.is_empty());
    }

    /// A chat can pin a message from before this computer was linked. The pin
    /// takes one of the chat's three slots, so the line has to show it.
    #[test]
    fn a_pin_waits_for_a_message_that_is_not_stored_here() {
        let chat = "1-2@g.us";
        let by = Pinner {
            by_me: false,
            sender: "2@s.whatsapp.net".into(),
        };
        let archive = Archive::in_memory().unwrap();
        archive.ensure_chat(chat, "Fixture").unwrap();
        for (id, at) in [("a", 210), ("b", 220), ("c", 230)] {
            archive.pin_from(chat, id, at, 9_000, &by).unwrap();
        }
        assert!(archive.pin_full(chat, "d", 300, []).unwrap());
        let rows = archive.chat_pins(chat, 300).unwrap();
        assert_eq!(rows.len(), 3, "the line shows what fills the slots");
        assert!(rows.iter().all(|row| !row.stored && row.pinner == by));

        // Older history brings one of them.
        archive
            .insert_message(&message(chat, "c", 100, false), None)
            .unwrap();
        let rows = archive.chat_pins(chat, 300).unwrap();
        assert!(rows[0].stored);
        assert_eq!(rows[0].text, "message c");
        assert_eq!(rows[0].sent_at, 100);
        assert!(!rows[1].stored);
    }

    /// A pin from before a clear went with it, whether or not its message was
    /// here. One made after the clear stands.
    #[test]
    fn a_clear_takes_the_pins_of_messages_not_stored_here() {
        let chat = "1-2@g.us";
        for newer in [false, true] {
            let archive = Archive::in_memory().unwrap();
            archive.ensure_chat(chat, "Fixture").unwrap();
            archive
                .insert_message(&message(chat, "old", 100, false), None)
                .unwrap();
            archive.star(chat, "old", 110).unwrap();
            archive.pin(chat, "missing", 150, 9_000).unwrap();
            if newer {
                archive
                    .insert_message(&message(chat, "new", 300, false), None)
                    .unwrap();
            }
            assert!(!archive.pinned_ids(chat, 400).unwrap().is_empty());
            archive.clear_chat_through(chat, 200, false).unwrap();
            assert!(archive.pinned_ids(chat, 400).unwrap().is_empty());
            assert!(!archive.pin(chat, "missing", 150, 9_000).unwrap());

            assert!(archive.pin(chat, "missing", 350, 9_000).unwrap());
            assert_eq!(archive.chat_pins(chat, 400).unwrap().len(), 1);
        }
    }

    #[test]
    fn deleting_a_message_that_is_not_stored_here_ends_its_pin() {
        let chat = "1-2@g.us";
        let archive = Archive::in_memory().unwrap();
        archive.ensure_chat(chat, "Fixture").unwrap();
        archive.pin(chat, "missing", 100, 9_000).unwrap();
        assert!(archive.is_pinned(chat, "missing").unwrap());
        archive.delete_message(chat, "missing").unwrap();
        assert!(!archive.is_pinned(chat, "missing").unwrap());
        assert!(archive.chat_pins(chat, 200).unwrap().is_empty());
        // The same pin again, as a reconnect can send it.
        assert!(!archive.pin(chat, "missing", 100, 9_000).unwrap());
    }

    /// The boundary of a clear is the time of a message, and its pin can be
    /// later than that. The pin still went with the message.
    #[test]
    fn a_replay_cannot_restore_a_pin_that_a_clear_took() {
        let chat = "1-2@g.us";
        // Cleared whole, beside a newer message, and beside a starred one.
        for kept in [None, Some("newer"), Some("starred")] {
            let archive = Archive::in_memory().unwrap();
            archive.ensure_chat(chat, "Fixture").unwrap();
            let mut messages = vec![("old", 100)];
            messages.extend(kept.map(|id| (id, if id == "newer" { 300 } else { 90 })));
            for (id, at) in messages {
                archive
                    .insert_message(&message(chat, id, at, false), None)
                    .unwrap();
            }
            archive.star(chat, "starred", 95).unwrap();
            archive.pin(chat, "old", 250, 9_000).unwrap();
            archive.clear_chat_through(chat, 200, false).unwrap();
            assert!(archive.chat_pins(chat, 400).unwrap().is_empty());

            assert!(!archive.pin(chat, "old", 250, 9_000).unwrap(), "{kept:?}");
            assert!(archive.chat_pins(chat, 400).unwrap().is_empty());
        }
    }

    /// A clear also takes the row that said the message was deleted for
    /// everyone. Its pin must not come back as one of a missing message.
    #[test]
    fn a_clear_does_not_bring_back_the_pin_of_a_deleted_message() {
        let chat = "1-2@g.us";
        let archive = Archive::in_memory().unwrap();
        archive.ensure_chat(chat, "Fixture").unwrap();
        archive
            .insert_message(&message(chat, "m", 100, false), None)
            .unwrap();
        archive.pin(chat, "m", 250, i64::MAX).unwrap();
        archive
            .set_content(chat, "m", &Content::Revoked, false)
            .unwrap();
        archive.clear_chat_at(chat, 100, 400, true).unwrap();
        assert!(archive.message(chat, "m").unwrap().is_none());
        assert!(!archive.pin(chat, "m", 250, i64::MAX).unwrap());
        assert!(archive.chat_pins(chat, 500).unwrap().is_empty());
    }

    /// The pin of a message deleted for everyone ends at the end of time. A
    /// clear made after that is not from then.
    #[test]
    fn a_clear_beside_a_deleted_message_leaves_later_pins_alone() {
        let _clock = crate::util::fixed_clock::set(crate::util::fixed_clock::Clock {
            now: 400,
            zone: jiff::tz::TimeZone::UTC,
            twelve_hour: false,
        });
        let chat = "1-2@g.us";
        let archive = Archive::in_memory().unwrap();
        archive.ensure_chat(chat, "Fixture").unwrap();
        archive.unpin(chat, "deleted", i64::MAX).unwrap();
        archive.clear_chat_through(chat, 200, false).unwrap();
        let by = Pinner {
            by_me: false,
            sender: "2@s.whatsapp.net".into(),
        };
        assert!(archive.pin_from(chat, "old", 910, 9_000, &by).unwrap());
        assert!(!archive.end_cleared_pin(chat, "old").unwrap());
        assert_eq!(archive.chat_pins(chat, 950).unwrap().len(), 1);
        // Nor does a pin made here undo the deletion.
        let at = archive.next_pin_time(chat, "deleted", 920).unwrap();
        assert!(!archive.pin(chat, "deleted", at, 9_000).unwrap());
    }

    /// An archive from before clears were dated knows only that the clear was
    /// before this version. Pins made since are not the clear's.
    #[test]
    fn a_clear_from_an_older_version_leaves_later_pins_alone() {
        let _clock = crate::util::fixed_clock::set(crate::util::fixed_clock::Clock {
            now: 1_000,
            zone: jiff::tz::TimeZone::UTC,
            twelve_hour: false,
        });
        let chat = "1-2@g.us";
        let connection = Connection::open_in_memory().unwrap();
        connection.execute_batch(SCHEMA).unwrap();
        connection
            .execute(
                "INSERT INTO chat_removals (chat, through) VALUES (?1, 200)",
                [chat],
            )
            .unwrap();
        let archive = Archive::prepare(connection).unwrap();
        let by = Pinner {
            by_me: false,
            sender: "2@s.whatsapp.net".into(),
        };
        for (id, at, ends) in [("before", 900, true), ("since", 1_100, false)] {
            assert_eq!(archive.made_before_clear(chat, at, &by).unwrap(), ends);
            archive.pin_from(chat, id, at, 9_000, &by).unwrap();
            assert_eq!(archive.end_cleared_pin(chat, id).unwrap(), ends);
        }
    }

    #[test]
    fn a_deleted_chat_forgets_who_pinned_in_it() {
        let chat = "1-2@g.us";
        let archive = Archive::in_memory().unwrap();
        archive.ensure_chat(chat, "Fixture").unwrap();
        let by = Pinner {
            by_me: false,
            sender: "2@s.whatsapp.net".into(),
        };
        archive.pin_from(chat, "m", 100, 9_000, &by).unwrap();
        archive.remove_chat_through(chat, 200, true).unwrap();
        let named: i64 = archive
            .connection
            .query_row(
                "SELECT COUNT(*) FROM message_pins WHERE sender <> ''",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(named, 0);
    }

    /// A clear that keeps only starred messages takes every other pin, those
    /// of messages that never got here included.
    #[test]
    fn a_clear_that_keeps_a_star_takes_the_pins_of_missing_messages() {
        let chat = "1-2@g.us";
        let archive = Archive::in_memory().unwrap();
        archive.ensure_chat(chat, "Fixture").unwrap();
        archive
            .insert_message(&message(chat, "starred", 100, false), None)
            .unwrap();
        archive.star(chat, "starred", 110).unwrap();
        archive.pin(chat, "starred", 120, 9_000).unwrap();
        archive.pin(chat, "missing", 130, 9_000).unwrap();
        archive.clear_chat_through(chat, 100, false).unwrap();
        assert_eq!(
            archive.pinned_ids(chat, 400).unwrap(),
            std::collections::HashSet::from(["starred".to_owned()])
        );
    }

    #[test]
    fn a_pin_made_elsewhere_remembers_who_made_it() {
        let archive = Archive::in_memory().unwrap();
        archive.ensure_chat("1@s.whatsapp.net", "Fixture").unwrap();
        archive
            .insert_message(&message("1@s.whatsapp.net", "m1", 10, false), None)
            .unwrap();
        let bob = Pinner {
            by_me: false,
            sender: "bob@s.whatsapp.net".to_owned(),
        };
        archive
            .pin_from("1@s.whatsapp.net", "m1", 500, 9_000, &bob)
            .unwrap();
        let rows = archive.chat_pins("1@s.whatsapp.net", 600).unwrap();
        assert_eq!(rows[0].pinner, bob, "the notice can name who pinned it");
        // An older pin from anyone loses to the state already stored.
        assert!(
            !archive
                .pin_from("1@s.whatsapp.net", "m1", 400, 9_000, &bob)
                .unwrap()
        );
        let rows = archive.chat_pins("1@s.whatsapp.net", 600).unwrap();
        assert_eq!(rows.len(), 1, "the newer pin stands");
        assert_eq!(rows[0].pinned_at, 500);
        // And an unpin from someone else takes it away.
        archive
            .set_pin("1@s.whatsapp.net", "m1", false, 700, 0, &bob)
            .unwrap();
        assert!(
            archive
                .chat_pins("1@s.whatsapp.net", 800)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_message_deleted_here_or_for_everyone_stops_being_a_pin() {
        let archive = Archive::in_memory().unwrap();
        archive.ensure_chat("1@s.whatsapp.net", "Fixture").unwrap();
        for id in ["a", "b", "c", "d"] {
            archive
                .insert_message(&message("1@s.whatsapp.net", id, 100, false), None)
                .unwrap();
        }
        for id in ["a", "b", "c"] {
            archive.pin("1@s.whatsapp.net", id, 10, 9_000).unwrap();
        }
        assert!(archive.pin_full("1@s.whatsapp.net", "d", 50, []).unwrap());

        // Deleted here: the pin goes with the message, so the slot is free
        // rather than held for the rest of the pin's seven days.
        archive.delete_message("1@s.whatsapp.net", "c").unwrap();
        assert!(!archive.pin_full("1@s.whatsapp.net", "d", 50, []).unwrap());
        assert_eq!(
            archive.chat_pins("1@s.whatsapp.net", 50).unwrap().len(),
            2,
            "the line shows the pins left"
        );

        // Deleted for everyone: the same, for the stub that stays behind.
        archive
            .set_content("1@s.whatsapp.net", "b", &Content::Revoked, false)
            .unwrap();
        assert!(!archive.pin_full("1@s.whatsapp.net", "d", 50, []).unwrap());
        assert_eq!(archive.chat_pins("1@s.whatsapp.net", 50).unwrap().len(), 1);
    }

    /// History and reconnects replay old pins. A message deleted here keeps a
    /// deletion barrier, so its replayed pin must not come back and take one
    /// of the chat's three slots again; nor may one revoked for everyone.
    #[test]
    fn a_replayed_pin_of_a_deleted_message_stays_gone() {
        let chat = "1@s.whatsapp.net";
        let archive = Archive::in_memory().unwrap();
        archive.ensure_chat(chat, "Fixture").unwrap();
        for id in ["a", "b", "c", "d"] {
            archive
                .insert_message(&message(chat, id, 100, false), None)
                .unwrap();
        }
        for id in ["a", "b", "c"] {
            archive.pin(chat, id, 10, 9_000).unwrap();
        }
        archive.delete_message(chat, "c").unwrap();
        archive
            .set_content(chat, "b", &Content::Revoked, false)
            .unwrap();

        // The same pins arrive again, as a history replay sends them.
        for id in ["b", "c"] {
            let by = Pinner {
                by_me: false,
                sender: "2@s.whatsapp.net".into(),
            };
            assert!(
                !archive.pin_from(chat, id, 10, 9_000, &by).unwrap(),
                "{id} takes no pin back"
            );
        }
        assert_eq!(
            archive.pinned_ids(chat, 50).unwrap(),
            std::collections::HashSet::from(["a".to_owned()]),
            "only the message still here counts"
        );
        assert!(!archive.pin_full(chat, "d", 50, []).unwrap());
        // A barrier from before the pin row existed counts the same.
        archive.delete_message(chat, "a").unwrap();
        archive
            .connection
            .execute(
                "INSERT INTO message_pins (chat, id, pinned, pinned_at, expires_at)
                 VALUES (?1, 'a', 1, 10, 9000)",
                [chat],
            )
            .unwrap();
        assert!(archive.pinned_ids(chat, 50).unwrap().is_empty());
    }

    #[test]
    fn clearing_a_chat_frees_its_pins() {
        let chat = "1-2@g.us";
        let by = Pinner {
            by_me: false,
            sender: "2@s.whatsapp.net".into(),
        };
        // Cleared whole, and with a message newer than the clear.
        for newer in [false, true] {
            let archive = Archive::in_memory().unwrap();
            archive.ensure_chat(chat, "Fixture").unwrap();
            for id in ["a", "b", "c"] {
                archive
                    .insert_message(&message(chat, id, 100, false), None)
                    .unwrap();
                archive.pin_from(chat, id, 110, 9_000, &by).unwrap();
            }
            if newer {
                archive
                    .insert_message(&message(chat, "d", 300, false), None)
                    .unwrap();
            }
            archive.remove_chat_through(chat, 200, false).unwrap();
            assert!(archive.pinned_ids(chat, 400).unwrap().is_empty());
            // History brings the cleared messages' pins again.
            for id in ["a", "b", "c"] {
                assert!(!archive.pin_from(chat, id, 110, 9_000, &by).unwrap());
            }
            if !newer {
                archive
                    .insert_message(&message(chat, "d", 300, false), None)
                    .unwrap();
            }
            assert!(!archive.pin_full(chat, "d", 400, []).unwrap());
            assert!(archive.pin(chat, "d", 310, 9_000).unwrap());
            archive.remove_chat_through(chat, 250, false).unwrap();
            assert!(archive.pinned_ids(chat, 400).unwrap().contains("d"));
        }
    }

    #[test]
    fn an_older_pin_does_not_undo_a_newer_unpin() {
        let archive = Archive::in_memory().unwrap();
        archive.ensure_chat("1@s.whatsapp.net", "Fixture").unwrap();
        archive
            .insert_message(&message("1@s.whatsapp.net", "m1", 100, false), None)
            .unwrap();
        assert!(archive.pin("1@s.whatsapp.net", "m1", 500, 9_000).unwrap());
        assert!(!archive.unpin("1@s.whatsapp.net", "m1", 400).unwrap());
        assert!(
            archive
                .pinned_ids("1@s.whatsapp.net", 600)
                .unwrap()
                .contains("m1")
        );
        assert!(archive.unpin("1@s.whatsapp.net", "m1", 700).unwrap());
        assert!(
            archive
                .pinned_ids("1@s.whatsapp.net", 800)
                .unwrap()
                .is_empty()
        );
        assert!(!archive.pin("1@s.whatsapp.net", "m1", 650, 9_000).unwrap());
        assert!(
            archive
                .pinned_ids("1@s.whatsapp.net", 800)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_chat_search_is_scoped_ordered_and_escaped() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        let other = "2@s.whatsapp.net";
        archive.ensure_chat(chat, "Ada").expect("chat");
        archive.ensure_chat(other, "Grace").expect("chat");
        let text = |id: &str, at: i64, body: &str| {
            let mut message = message(chat, id, at, false);
            message.content = Content::text(body);
            message
        };
        let mut elsewhere = message(other, "x1", 15, false);
        elsewhere.content = Content::text("engine notes");
        for message in [
            text("m1", 10, "The Difference Engine"),
            text("m2", 20, "Nothing here"),
            text("m3", 30, "the engine again"),
            elsewhere,
        ] {
            archive.insert_message(&message, None).expect("insert");
        }
        fn ids(hits: Vec<Message>) -> Vec<String> {
            hits.into_iter().map(|hit| hit.id).collect()
        }
        // Only this chat, newest first, the order the pane lists them in.
        assert_eq!(
            ids(archive
                .search_chat_messages(chat, "engine", None, None, 50)
                .expect("search")),
            vec!["m3".to_owned(), "m1".to_owned()]
        );
        // The limit keeps the newest matches.
        assert_eq!(
            ids(archive
                .search_chat_messages(chat, "engine", None, None, 1)
                .expect("search")),
            vec!["m3".to_owned()]
        );
        // A chat whose messages do not match has no hits.
        assert!(
            archive
                .search_chat_messages(other, "nothing", None, None, 50)
                .expect("search")
                .is_empty()
        );
        // Wildcards are text, like the cross-chat search.
        assert!(
            archive
                .search_chat_messages(chat, "%", None, None, 50)
                .expect("search")
                .is_empty()
        );
        // A day range narrows it, and an empty query matches the whole day.
        assert_eq!(
            ids(archive
                .search_chat_messages(chat, "engine", Some(25), Some(100), 50)
                .expect("day")),
            vec!["m3".to_owned()]
        );
        assert_eq!(
            ids(archive
                .search_chat_messages(chat, "", Some(25), Some(100), 50)
                .expect("day only")),
            vec!["m3".to_owned()]
        );
    }

    /// Checks that archive search indexes fixture text, attachment captions and file names.
    #[test]
    fn search_finds_text_captions_and_file_names() {
        let archive = Archive::in_memory().expect("opens");
        archive
            .ensure_chat("1@s.whatsapp.net", "Ada")
            .expect("chat");
        let media = || crate::model::Media {
            mime: "application/pdf".into(),
            size: 1,
            width: None,
            height: None,
            album: None,
            path: None,
            state: crate::model::MediaState::Idle,
        };
        let mut plain = message("1@s.whatsapp.net", "m1", 10, false);
        plain.content = Content::text("The Difference Engine assembles");
        let mut caption = message("1@s.whatsapp.net", "m2", 20, true);
        caption.content = Content::Document {
            media: media(),
            file_name: "Notes on the Engine.pdf".into(),
            caption: Some("progress at 100% now".into()),
            pages: None,
        };
        let mut other = message("1@s.whatsapp.net", "m3", 30, false);
        other.content = Content::text("Nothing of note");
        for row in [&plain, &caption, &other] {
            archive.insert_message(row, None).expect("insert");
        }
        // Match body and filename case-insensitively, newest first.
        let hits = archive.search_messages("ENGINE", 10).expect("search");
        let ids: Vec<&str> = hits.iter().map(|hit| hit.id.as_str()).collect();
        assert_eq!(ids, vec!["m2", "m1"]);
        // Punctuation in the search query is text.
        let hits = archive.search_messages("100%", 10).expect("search");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "m2");
        assert!(
            archive
                .search_messages("100&", 10)
                .expect("search")
                .is_empty(),
            "the percent sign was matched literally"
        );
        assert!(
            archive
                .search_messages("zebra", 10)
                .expect("search")
                .is_empty()
        );
        // Apply the result limit.
        let hits = archive.search_messages("e", 1).expect("search");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "m3", "newest first");
    }

    /// Checks that the archive's search ignores accents and case beyond
    /// ASCII, on both sides, as the chat list's search does.
    #[test]
    fn search_ignores_accents_and_case() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "Ada").expect("chat");
        for (id, timestamp, text) in [
            ("m1", 10, "Você vem amanhã?"),
            ("m2", 20, "A AÇÃO começa às seis"),
            ("m3", 30, "Cafe\u{301} da manhã"),
            ("m4", 40, "Nada a ver"),
        ] {
            let mut row = message(chat, id, timestamp, false);
            row.content = Content::text(text);
            archive.insert_message(&row, None).expect("insert");
        }
        let ids =
            |hits: Vec<Message>| -> Vec<String> { hits.into_iter().map(|hit| hit.id).collect() };
        for (typed, expected) in [
            ("voce", vec!["m1"]),
            ("VOCÊ", vec!["m1"]),
            ("acao", vec!["m2"]),
            ("ação", vec!["m2"]),
            ("café", vec!["m3"]),
            ("manha", vec!["m3", "m1"]),
            ("as seis", vec!["m2"]),
            // Every word has to be there, in any order.
            ("amanha voce", vec!["m1"]),
            ("manha  cafe", vec!["m3"]),
            ("voce cafe", vec![]),
        ] {
            assert_eq!(
                ids(archive.search_messages(typed, 10).expect("search")),
                expected,
                "global search for {typed:?}"
            );
            assert_eq!(
                ids(archive
                    .search_chat_messages(chat, typed, None, None, 10)
                    .expect("search")),
                expected,
                "chat search for {typed:?}"
            );
        }
        // A lone accent folds to nothing, and matches nothing rather than
        // every message.
        assert!(
            archive
                .search_messages("\u{301}", 10)
                .expect("search")
                .is_empty()
        );
        assert!(
            archive
                .search_chat_messages(chat, "\u{301}", None, None, 10)
                .expect("search")
                .is_empty()
        );
    }

    /// Short words sit inside many longer ones, so newer messages that only
    /// hold the pieces must not push the phrase typed past the limit.
    #[test]
    fn the_phrase_typed_comes_before_newer_messages_with_its_words() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "Ada").expect("chat");
        let insert = |id: &str, timestamp: i64, text: &str| {
            let mut row = message(chat, id, timestamp, false);
            row.content = Content::text(text);
            archive.insert_message(&row, None).expect("insert");
        };
        insert("spaced", 0, "Te\n  amo");
        insert("older", 1, "Eu te amo");
        insert("newer", 2, "TE AMO!");
        for minute in 0..60 {
            insert(&format!("m{minute}"), 10 + minute, "Gente, vamos almoçar?");
        }
        let expected: Vec<String> = ["newer", "older", "spaced"]
            .into_iter()
            .map(str::to_owned)
            .chain((13..60).rev().map(|minute| format!("m{minute}")))
            .collect();
        let ids =
            |hits: Vec<Message>| -> Vec<String> { hits.into_iter().map(|hit| hit.id).collect() };
        for typed in ["te amo", "  Té   AMO "] {
            assert_eq!(
                ids(archive.search_messages(typed, 50).expect("search")),
                expected,
                "search for {typed:?}"
            );
        }
        // The other order is no phrase of theirs: newest first throughout.
        let hits = ids(archive.search_messages("amo te", 50).expect("search"));
        assert_eq!(hits[0], "m59");
        // One chat's search stops at its limit, so it stays newest first.
        let hits = archive.search_chat_messages(chat, "te amo", None, None, 50);
        assert_eq!(ids(hits.expect("search"))[0], "m59");
    }

    #[test]
    fn migrations_add_columns_to_an_older_archive() {
        let connection = Connection::open_in_memory().expect("opens");
        connection
            .execute_batch(
                "CREATE TABLE chats (id TEXT PRIMARY KEY, name TEXT NOT NULL, kind TEXT NOT NULL,
                    last_activity INTEGER NOT NULL DEFAULT 0, unread INTEGER NOT NULL DEFAULT 0,
                    archived INTEGER NOT NULL DEFAULT 0, pinned INTEGER NOT NULL DEFAULT 0, muted_until INTEGER);
                 INSERT INTO chats (id, name, kind) VALUES ('1@s.whatsapp.net', 'A', 'direct');",
            )
            .expect("old schema");
        let archive = Archive::prepare(connection).expect("migrates");
        let chats = archive.chats().expect("chats");
        assert_eq!(chats.len(), 1);
        assert!(chats[0].participants.is_empty());
        assert!(!chats[0].read_only);
        assert!(!chats[0].marked_unread);
        assert!(!chats[0].locked, "the lock column migrates in unset");
        assert!(
            !chats[0].group_subject_known,
            "legacy group placeholders remain identifiable"
        );
        let mut with_thumbnail = message("1@s.whatsapp.net", "m1", 1, false);
        with_thumbnail.thumbnail = Some(vec![1, 2, 3]);
        archive
            .insert_message(&with_thumbnail, None)
            .expect("insert");
        assert_eq!(
            archive
                .message("1@s.whatsapp.net", "m1")
                .expect("read")
                .expect("exists")
                .thumbnail,
            Some(vec![1, 2, 3])
        );
        assert_eq!(
            archive
                .oldest("1@s.whatsapp.net")
                .expect("oldest")
                .map(|m| m.id),
            Some("m1".into())
        );
    }

    #[test]
    fn a_favorite_mark_survives_a_chat_update() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "Ada").expect("chat");
        archive.ensure_chat("2@s.whatsapp.net", "Bo").expect("chat");
        assert!(!archive.chat(chat).expect("read").expect("exists").favorite);
        archive
            .set_favorite("2@s.whatsapp.net", true)
            .expect("mark");
        archive.set_favorite(chat, true).expect("mark");
        assert_eq!(
            archive
                .chat(chat)
                .expect("read")
                .expect("exists")
                .favorite_position,
            1,
            "a new favorite goes to the end"
        );
        // Pinning and renaming leave the mark alone.
        archive.set_pinned(chat, true).expect("pin");
        archive.ensure_chat(chat, "Ada L.").expect("rename");
        let row = archive.chat(chat).expect("read").expect("exists");
        assert!(row.favorite);
        assert!(row.pinned);
        archive.set_favorite(chat, false).expect("unmark");
        assert!(!archive.chat(chat).expect("read").expect("exists").favorite);
    }

    #[test]
    fn ephemeral_setting_keeps_the_newest_timestamp() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "Ada").expect("chat");

        assert!(archive.set_ephemeral(chat, 604_800, 20).expect("setting"));
        assert!(!archive.set_ephemeral(chat, 86_400, 10).expect("stale"));

        assert_eq!(
            archive.ephemeral_expiration(chat).expect("expiration"),
            Some(604_800)
        );
    }

    #[test]
    fn ephemeral_setting_in_milliseconds_does_not_block_later_changes() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "Ada").expect("chat");

        // The phone can report the setting time in milliseconds.
        assert!(
            archive
                .set_ephemeral(chat, 604_800, 1_795_455_896_000)
                .expect("ms")
        );
        assert!(
            archive
                .set_ephemeral(chat, 0, 1_795_466_124)
                .expect("newer")
        );
        assert_eq!(
            archive.ephemeral_expiration(chat).expect("expiration"),
            Some(0)
        );
        assert!(
            !archive
                .set_ephemeral(chat, 86_400, 1_795_455_000_000)
                .expect("older ms")
        );
        assert_eq!(
            archive.ephemeral_expiration(chat).expect("expiration"),
            Some(0)
        );
    }

    #[test]
    fn merging_a_privacy_id_keeps_its_newer_timer_over_a_millisecond_one() {
        let archive = Archive::in_memory().expect("opens");
        let phone = "1@s.whatsapp.net";
        let lid = "9@lid";
        archive.ensure_chat(phone, "Ada").expect("phone chat");
        archive.ensure_chat(lid, "Ada").expect("lid chat");
        // The phone-number row holds an older time in milliseconds.
        archive
            .connection
            .execute(
                "UPDATE chats SET ephemeral_expiration = 604800,
                 ephemeral_setting_timestamp = 1795455896000 WHERE id = ?1",
                params![phone],
            )
            .expect("seed");
        assert!(archive.set_ephemeral(lid, 0, 1_795_466_124).expect("newer"));

        archive.put_lid("9", "1").expect("merge");

        assert_eq!(
            archive.ephemeral_expiration(phone).expect("expiration"),
            Some(0)
        );
        let stored: Option<i64> = archive
            .connection
            .query_row(
                "SELECT ephemeral_setting_timestamp FROM chats WHERE id = ?1",
                params![phone],
                |row| row.get(0),
            )
            .expect("timestamp");
        assert_eq!(stored, Some(1_795_466_124));
    }

    #[test]
    fn a_stored_millisecond_setting_does_not_block_later_changes() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "Ada").expect("chat");
        // Archives written before the fix may hold a millisecond time.
        archive
            .connection
            .execute(
                "UPDATE chats SET ephemeral_expiration = 604800,
                 ephemeral_setting_timestamp = 1795455896000 WHERE id = ?1",
                params![chat],
            )
            .expect("seed");

        assert!(
            !archive
                .set_ephemeral(chat, 86_400, 1_795_455_000)
                .expect("older")
        );
        assert!(
            archive
                .set_ephemeral(chat, 0, 1_795_466_124)
                .expect("newer")
        );
        assert_eq!(
            archive.ephemeral_expiration(chat).expect("expiration"),
            Some(0)
        );
    }

    #[test]
    fn live_location_round_trips_and_upserts_in_place() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "Ada").expect("chat");
        let live = |sequence: i64, ended: bool, thumbnail: Option<Vec<u8>>| {
            let mut row = message(chat, "live", 100, false);
            row.content = Content::LiveLocation {
                latitude: 51.5,
                longitude: -0.12,
                accuracy_m: Some(10),
                speed_mps: Some(1.1),
                heading_deg: Some(45),
                sequence,
                ended,
                updated: 0,
                newer_on_phone: false,
            };
            row.thumbnail = thumbnail;
            row
        };
        archive
            .insert_message(&live(1, false, None), None)
            .expect("insert");
        let read = archive
            .message(chat, "live")
            .expect("read")
            .expect("exists");
        assert_eq!(read.content, live(1, false, None).content);
        assert_eq!(read.thumbnail, None);

        // A newer update replaces the row in place rather than appending one.
        archive
            .insert_message(&live(2, false, Some(vec![1, 2, 3])), None)
            .expect("update");
        let updated = archive
            .message(chat, "live")
            .expect("read")
            .expect("exists");
        assert_eq!(
            updated.content,
            Content::LiveLocation {
                latitude: 51.5,
                longitude: -0.12,
                accuracy_m: Some(10),
                speed_mps: Some(1.1),
                heading_deg: Some(45),
                sequence: 2,
                ended: false,
                updated: 0,
                newer_on_phone: false,
            }
        );
        assert_eq!(updated.thumbnail, Some(vec![1, 2, 3]));
        assert_eq!(
            archive
                .latest_live_location(chat, &updated.sender, 100)
                .expect("query"),
            Some("live".to_owned())
        );
        assert_eq!(
            archive
                .latest_live_location(chat, &updated.sender, 101)
                .expect("query"),
            None
        );

        let rows: i64 = archive
            .connection
            .query_row(
                "SELECT COUNT(*) FROM messages WHERE chat = ?1 AND id = ?2",
                rusqlite::params![chat, "live"],
                |row| row.get(0),
            )
            .expect("count");
        assert_eq!(rows, 1);
    }

    #[test]
    fn ephemeral_setting_preserves_explicitly_disabled_timer() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "Ada").expect("chat");

        archive.set_ephemeral(chat, 0, 20).expect("setting");

        assert_eq!(
            archive.ephemeral_expiration(chat).expect("expiration"),
            Some(0)
        );
    }

    /// A timer WhatsApp turned off reaches the model as a zero rather than as
    /// nothing, so the chat details can say "Off" instead of staying silent
    /// about a timer the phone told us about.
    #[test]
    fn a_disabled_timer_reaches_the_chat() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "Ada").expect("chat");

        archive.set_ephemeral(chat, 0, 20).expect("setting");

        let loaded = archive.chat(chat).expect("chat row").expect("a chat");
        assert_eq!(loaded.ephemeral_expiration, Some(0));
        assert_eq!(loaded.disappearing_timer(), None);

        archive.set_ephemeral(chat, 86_400, 30).expect("setting");

        let loaded = archive.chat(chat).expect("chat row").expect("a chat");
        assert_eq!(loaded.disappearing_timer(), Some(86_400));
    }

    /// The system row a timer change leaves is stored as structured content
    /// and reloads as the same variant, not as prose; search never matches it.
    #[test]
    fn a_timer_notice_round_trips_and_stays_out_of_search() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "Ada").expect("chat");
        let mut notice = message(chat, "timer", 100, false);
        notice.content = Content::DisappearingTimer { seconds: 604_800 };
        archive.insert_message(&notice, None).expect("insert");

        let loaded = archive
            .message(chat, "timer")
            .expect("reads")
            .expect("exists");
        assert_eq!(
            loaded.content,
            Content::DisappearingTimer { seconds: 604_800 }
        );
        assert_eq!(loaded.summary(), "Disappearing messages: 7 days");
        assert!(
            archive
                .search_messages("Disappearing", 10)
                .expect("search")
                .is_empty(),
            "a timer notice is not searchable"
        );
        // A date-only search in the chat (an empty needle) is not a text
        // search: the notice must be kept out of it as well, or it shows as a
        // result nothing can scroll to.
        archive
            .insert_message(&message(chat, "hello", 150, false), None)
            .expect("insert");
        let found: Vec<String> = archive
            .search_chat_messages(chat, "", Some(0), Some(200), 10)
            .expect("search")
            .into_iter()
            .map(|message| message.id)
            .collect();
        assert_eq!(found, vec!["hello"], "only real messages are listed");
    }

    #[test]
    fn reading_a_chat_uses_the_latest_real_message_not_a_timer_notice() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "Ada").expect("chat");
        archive
            .insert_message(&message(chat, "real", 100, false), None)
            .expect("real message");
        let notice = timer_notice(chat, "change", 300);
        archive.insert_message(&notice, None).expect("timer notice");

        archive.mark_read(chat).expect("read");

        assert_eq!(
            archive.read_through(chat).expect("read position"),
            Some(100)
        );
    }

    #[test]
    fn a_zero_unread_snapshot_does_not_read_through_a_timer_notice() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "Ada").expect("chat");
        archive
            .insert_message(&message(chat, "real", 100, false), None)
            .expect("real message");
        let notice = timer_notice(chat, "change", 300);
        archive.insert_message(&notice, None).expect("timer notice");
        archive.bump_unread(chat).expect("unread");

        archive
            .mark_history_read_through(chat, 300)
            .expect("history snapshot");

        assert_eq!(
            archive.read_through(chat).expect("read position"),
            Some(100)
        );
        assert_eq!(archive.chat(chat).expect("chat").unwrap().unread, 0);
    }

    /// A timer notice is not a message the reader owes a receipt for, and it
    /// must not keep a chat looking unread after the real message was read.
    #[test]
    fn a_timer_notice_does_not_keep_a_chat_unread() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "Ada").expect("chat");
        archive
            .insert_message(&message(chat, "real", 100, false), None)
            .expect("insert");
        let notice = timer_notice(chat, "x", 200);
        archive.insert_message(&notice, None).expect("insert");

        // The id path counts only the real incoming messages after the read.
        archive.bump_unread(chat).expect("bump");
        archive.mark_read_to(chat, "real").expect("read");
        assert_eq!(archive.chat(chat).expect("chat").expect("exists").unread, 0);

        // The timestamp path counts the same way.
        archive.bump_unread(chat).expect("bump");
        archive.mark_read_through(chat, 100).expect("read through");
        assert_eq!(archive.chat(chat).expect("chat").expect("exists").unread, 0);
    }

    /// An archive from before group editing learns who may edit a group's
    /// info: its rows start as unknown, not as open to everyone, and the
    /// metadata's answer and later lock notices are kept.
    #[test]
    fn group_edit_rights_migrate_as_unknown_and_persist() {
        let connection = Connection::open_in_memory().expect("opens");
        connection.execute_batch(SCHEMA).expect("the older schema");
        connection
            .execute_batch(
                "INSERT INTO chats (id, name, kind) VALUES ('1-2@g.us', 'Rust', 'group');",
            )
            .expect("row");
        let archive = Archive::prepare(connection).expect("the migration adds the columns");
        let id = "1-2@g.us";
        let row = archive.chat(id).unwrap().unwrap();
        assert_eq!(row.info_locked, None, "unknown until the metadata says");
        assert!(!row.admin);
        assert!(!row.can_edit_info());

        archive.set_group_rights(id, true, true).unwrap();
        let row = archive.chat(id).unwrap().unwrap();
        assert_eq!(row.info_locked, Some(true));
        assert!(row.admin);
        assert!(row.can_edit_info());

        // A lock notice leaves our role alone; a metadata refresh replaces both.
        archive.set_info_locked(id, false).unwrap();
        let row = archive.chat(id).unwrap().unwrap();
        assert_eq!(row.info_locked, Some(false));
        assert!(row.admin);
        archive.set_group_rights(id, true, false).unwrap();
        let row = archive.chat(id).unwrap().unwrap();
        assert!(!row.can_edit_info(), "demoted in a locked group");
        // A metadata refresh of members and subject does not touch them.
        archive
            .set_group_info(id, Some("Rust"), &["1@s.whatsapp.net".into()], false)
            .unwrap();
        assert_eq!(archive.chat(id).unwrap().unwrap().info_locked, Some(true));
    }

    /// An archive from before the history-start mark migrates every chat as
    /// worth asking, and the mark persists once the phone sets it.
    #[test]
    fn history_start_migrates_unset_and_persists() {
        let connection = Connection::open_in_memory().expect("opens");
        connection.execute_batch(SCHEMA).expect("the older schema");
        connection
            .execute_batch(
                "INSERT INTO chats (id, name, kind) VALUES ('1@s.whatsapp.net', 'A', 'direct');",
            )
            .expect("row");
        let archive = Archive::prepare(connection).expect("the migration adds the column");
        let id = "1@s.whatsapp.net";
        assert!(!archive.history_start(id).unwrap());
        archive.set_history_start(id).unwrap();
        assert!(archive.history_start(id).unwrap());
        assert!(
            !archive.history_start("2@s.whatsapp.net").unwrap(),
            "an unknown chat has not reached its start"
        );
    }

    #[test]
    fn group_info_is_kept() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1-2@g.us";
        archive.ensure_chat(chat, "Group").expect("chat");
        archive
            .set_group_info(
                chat,
                Some("Rust Berlin"),
                &["a@s.whatsapp.net".into()],
                true,
            )
            .expect("info");
        let row = archive.chat(chat).expect("chat").expect("exists");
        assert_eq!(row.name, "Rust Berlin");
        assert_eq!(row.participants, vec!["a@s.whatsapp.net"]);
        assert!(row.read_only);
        archive
            .set_group_info(chat, None, &[], false)
            .expect("info");
        assert_eq!(
            archive.chat(chat).expect("chat").expect("exists").name,
            "Rust Berlin"
        );
    }

    #[test]
    fn empty_metadata_preserves_group_titles_and_keeps_placeholders_unresolved() {
        let archive = Archive::in_memory().unwrap();
        let id = "fixture@g.us";
        archive.ensure_chat(id, "Group").unwrap();
        assert!(!archive.chat(id).unwrap().unwrap().group_subject_known);
        archive
            .set_group_info(id, Some(""), &["1@s.whatsapp.net".into()], false)
            .unwrap();
        let row = archive.chat(id).unwrap().unwrap();
        assert_eq!(row.name, "Group");
        assert!(!row.group_subject_known);
        archive.rename_chat(id, "Weekend plans").unwrap();
        archive.set_group_info(id, Some("  "), &[], false).unwrap();
        assert_eq!(archive.chat(id).unwrap().unwrap().name, "Weekend plans");
        archive.rename_chat(id, "Group").unwrap();
        let row = archive.chat(id).unwrap().unwrap();
        assert_eq!(row.name, "Group");
        assert!(row.group_subject_known);
        archive.set_group_info(id, None, &[], false).unwrap();
        assert!(archive.chat(id).unwrap().unwrap().group_subject_known);
    }

    #[test]
    fn existing_archives_request_preference_recovery_once_across_restarts() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("fixture.db");
        let key = [31; 32];
        {
            let archive = Archive::open_with_key(&path, &key).unwrap();
            archive.ensure_chat("1@s.whatsapp.net", "Fixture").unwrap();
            assert!(archive.take_preferences_refresh().unwrap());
            assert!(!archive.take_preferences_refresh().unwrap());
        }
        let archive = Archive::open_with_key(&path, &key).unwrap();
        assert!(!archive.take_preferences_refresh().unwrap());
        let fresh = Archive::in_memory().unwrap();
        assert!(!fresh.take_preferences_refresh().unwrap());
        fresh
            .ensure_chat("1@s.whatsapp.net", "Initial history")
            .unwrap();
        assert!(!fresh.take_preferences_refresh().unwrap());
    }

    #[test]
    fn link_preview_setting_newest_wins() {
        let archive = Archive::in_memory().unwrap();
        assert_eq!(archive.link_previews_disabled().unwrap(), None);
        assert!(archive.set_link_previews_disabled_at(true, 200).unwrap());
        assert_eq!(archive.link_previews_disabled().unwrap(), Some(true));
        // A replayed older change does not undo it; a newer one does.
        assert!(archive.set_link_previews_disabled_at(false, 100).unwrap());
        assert_eq!(archive.link_previews_disabled().unwrap(), Some(true));
        assert!(!archive.set_link_previews_disabled_at(false, 300).unwrap());
        assert_eq!(archive.link_previews_disabled().unwrap(), Some(false));
    }

    #[test]
    fn the_phones_keep_chats_archived_applies_in_timestamp_order() {
        let archive = Archive::in_memory().unwrap();
        assert_eq!(archive.unarchive_chats().unwrap(), None);
        assert!(archive.set_unarchive_chats_at(true, 200).unwrap());
        assert_eq!(archive.unarchive_chats().unwrap(), Some(true));
        // A replayed older change does not undo it; a newer one does.
        assert!(archive.set_unarchive_chats_at(false, 100).unwrap());
        assert_eq!(archive.unarchive_chats().unwrap(), Some(true));
        assert!(!archive.set_unarchive_chats_at(false, 300).unwrap());
        assert_eq!(archive.unarchive_chats().unwrap(), Some(false));
    }

    #[test]
    fn mute_and_pin_versions_survive_restart_and_ignore_older_updates() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("fixture.db");
        let key = [29; 32];
        let id = "1@s.whatsapp.net";
        {
            let archive = Archive::open_with_key(&path, &key).unwrap();
            archive.ensure_chat(id, "Fixture").unwrap();
            archive.set_muted_at(id, Some(0), 200).unwrap();
            archive.set_pinned_at(id, true, 200).unwrap();
        }
        let archive = Archive::open_with_key(&path, &key).unwrap();
        archive.set_muted_at(id, None, 100).unwrap();
        archive.set_pinned_at(id, false, 100).unwrap();
        archive
            .upsert_chat(&Chat::new(id.into(), "History name".into()))
            .unwrap();
        let chat = archive.chat(id).unwrap().unwrap();
        assert_eq!(chat.name, "History name");
        assert_eq!(chat.muted_until, Some(0));
        assert!(chat.pinned);
        assert_eq!(chat.pinned_at, 200);
        archive.set_muted_at(id, None, 300).unwrap();
        archive.set_pinned_at(id, false, 300).unwrap();
        let chat = archive.chat(id).unwrap().unwrap();
        assert_eq!(chat.muted_until, None);
        assert!(!chat.pinned);
        assert_eq!(chat.pinned_at, 0);
    }

    #[test]
    fn a_deleted_chats_mute_survives_its_return() {
        let archive = Archive::in_memory().unwrap();
        let id = "1@s.whatsapp.net";
        archive.ensure_chat(id, "Fixture").unwrap();
        archive.set_muted_at(id, Some(0), 200).unwrap();
        archive.delete_chat(id).unwrap();
        assert!(archive.chat(id).unwrap().is_none());
        // Writing again recreates the row, still muted.
        archive.ensure_chat(id, "Fixture").unwrap();
        assert_eq!(archive.chat(id).unwrap().unwrap().muted_until, Some(0));
        // A newer unmute still wins over the restored mute, and that unmute
        // survives a deletion of its own.
        archive.set_muted_at(id, None, 300).unwrap();
        assert_eq!(archive.chat(id).unwrap().unwrap().muted_until, None);
        archive.delete_chat(id).unwrap();
        archive.ensure_chat(id, "Fixture").unwrap();
        assert_eq!(archive.chat(id).unwrap().unwrap().muted_until, None);
    }

    #[test]
    fn a_recreated_chat_takes_its_stored_mute_over_stale_history() {
        let archive = Archive::in_memory().unwrap();
        let id = "1@s.whatsapp.net";
        archive.ensure_chat(id, "Fixture").unwrap();
        archive.set_muted_at(id, Some(0), 200).unwrap();
        archive.delete_chat(id).unwrap();
        // History replay creates the row without a mute of its own.
        archive
            .upsert_chat(&Chat::new(id.into(), "History name".into()))
            .unwrap();
        assert_eq!(archive.chat(id).unwrap().unwrap().muted_until, Some(0));
        // An unmute newer than the restored mute survives a deletion, and a
        // versionless history snapshot does not bring the old mute back.
        archive.set_muted_at(id, None, 300).unwrap();
        archive.delete_chat(id).unwrap();
        let mut history = Chat::new(id.into(), "History name".into());
        history.muted_until = Some(0);
        archive.upsert_chat(&history).unwrap();
        assert_eq!(archive.chat(id).unwrap().unwrap().muted_until, None);
    }

    #[test]
    fn clearing_a_chat_keeps_it_muted() {
        let archive = Archive::in_memory().unwrap();
        let id = "1@s.whatsapp.net";
        archive.ensure_chat(id, "Fixture").unwrap();
        archive.set_muted_at(id, Some(0), 200).unwrap();
        archive.clear_chat(id).unwrap();
        assert_eq!(archive.chat(id).unwrap().unwrap().muted_until, Some(0));
    }

    #[test]
    fn a_history_mute_survives_deletion_without_a_timestamp() {
        let archive = Archive::in_memory().unwrap();
        let id = "1@s.whatsapp.net";
        // A chat muted only by history has no mute version of its own.
        let mut history = Chat::new(id.into(), "Fixture".into());
        history.muted_until = Some(0);
        archive.upsert_chat(&history).unwrap();
        archive.delete_chat(id).unwrap();
        // A later history chunk with no mute field must not bring it back loud.
        archive
            .upsert_chat(&Chat::new(id.into(), "Fixture".into()))
            .unwrap();
        assert_eq!(archive.chat(id).unwrap().unwrap().muted_until, Some(0));
        // A newer explicit unmute still wins.
        archive.set_muted_at(id, None, 300).unwrap();
        assert_eq!(archive.chat(id).unwrap().unwrap().muted_until, None);
    }

    #[test]
    fn a_removed_chats_mute_follows_its_privacy_id_to_the_phone_number() {
        let archive = Archive::in_memory().unwrap();
        let lid = "42@lid";
        let phone = "15550000000@s.whatsapp.net";
        // The chat is muted and deleted under its phone number.
        archive.ensure_chat(phone, "Fixture").unwrap();
        archive.set_muted_at(phone, Some(0), 200).unwrap();
        archive.delete_chat(phone).unwrap();
        // A message arrives under its privacy id before the mapping is known,
        // which files that id as a new, unmuted chat.
        archive.ensure_chat(lid, "Fixture").unwrap();
        archive.put_lid("42", "15550000000").unwrap();
        assert_eq!(archive.chat(phone).unwrap().unwrap().muted_until, Some(0));
        // A newer explicit unmute under the phone number wins over the saved
        // mute when the merge meets it again.
        archive.set_muted_at(phone, None, 300).unwrap();
        archive.delete_chat(phone).unwrap();
        archive.put_lid("42", "15550000000").unwrap();
        archive.ensure_chat(phone, "Fixture").unwrap();
        assert_eq!(archive.chat(phone).unwrap().unwrap().muted_until, None);
    }

    #[test]
    fn a_privacy_id_merge_keeps_the_newer_removal_cutoff() {
        let archive = Archive::in_memory().unwrap();
        let phone = "15550000000@s.whatsapp.net";
        archive.remove_chat_through(phone, 100, false).unwrap();
        archive.remove_chat_through("42@lid", 200, false).unwrap();
        archive.put_lid("42", "15550000000").unwrap();
        assert_eq!(archive.removal_point(phone).unwrap(), Some(200));
    }

    #[test]
    fn a_privacy_id_merge_reports_a_restored_mute() {
        let archive = Archive::in_memory().unwrap();
        let lid = "42@lid";
        let phone = "15550000000@s.whatsapp.net";
        archive.ensure_chat(lid, "Fixture").unwrap();
        archive.set_muted_at(lid, Some(0), 200).unwrap();
        archive.delete_chat(lid).unwrap();
        // The phone-number chat exists and is not muted.
        archive.ensure_chat(phone, "Fixture").unwrap();
        assert!(
            archive.put_lid("42", "15550000000").unwrap(),
            "restoring the mute is a change the chat list must hear about"
        );
        assert_eq!(archive.chat(phone).unwrap().unwrap().muted_until, Some(0));
    }

    #[test]
    fn a_privacy_id_merge_keeps_the_live_state_at_the_saved_timestamp() {
        let archive = Archive::in_memory().unwrap();
        let phone = "15550000000@s.whatsapp.net";
        archive.ensure_chat(phone, "Fixture").unwrap();
        archive.set_muted_at(phone, Some(0), 200).unwrap();
        archive.delete_chat(phone).unwrap();
        archive.ensure_chat(phone, "Fixture").unwrap();
        // An explicit unmute at the saved timestamp is the live state.
        archive.set_muted_at(phone, None, 200).unwrap();
        assert_eq!(archive.chat(phone).unwrap().unwrap().muted_until, None);
        archive.ensure_chat("42@lid", "Fixture").unwrap();
        archive.put_lid("42", "15550000000").unwrap();
        assert_eq!(archive.chat(phone).unwrap().unwrap().muted_until, None);
    }

    /// Builds a chat with rows in every chat-scoped table: a text message, a
    /// downloaded image, a poll with its history and a vote, and a group
    /// receipt. The builder checks each table, so a missing row cannot let a
    /// broken purge pass.
    #[test]
    fn only_the_sender_of_a_photo_gives_it_a_motion_clip() {
        let archive = Archive::in_memory().expect("archive");
        let chat = "group@g.us";
        archive.ensure_chat(chat, "Group").expect("chat");
        let mut photo = message(chat, "photo", 100, false);
        photo.sender = "alice@s.whatsapp.net".into();
        photo.content = Content::Image {
            motion: None,
            caption: None,
            media: crate::model::Media {
                mime: "image/jpeg".into(),
                size: 1,
                width: None,
                height: None,
                album: None,
                path: None,
                state: crate::model::MediaState::Idle,
            },
        };
        archive.insert_message(&photo, None).expect("insert");
        let marked = |archive: &Archive| {
            matches!(
                archive.message(chat, "photo").unwrap().unwrap().content,
                Content::Image {
                    motion: Some(_),
                    ..
                }
            )
        };
        assert!(
            !archive
                .put_motion_clip(chat, "photo", "mallory@s.whatsapp.net", b"theirs")
                .unwrap()
        );
        assert!(!marked(&archive));
        assert_eq!(archive.motion_clip(chat, "photo").unwrap(), None);
        assert!(
            archive
                .put_motion_clip(chat, "photo", "alice@s.whatsapp.net", b"hers")
                .unwrap()
        );
        assert!(marked(&archive));
        assert_eq!(
            archive.motion_clip(chat, "photo").unwrap().as_deref(),
            Some(&b"hers"[..])
        );
        // A clip that came first marks its photo when the photo is filed, and
        // leaves with it.
        archive
            .put_motion_clip(chat, "later", "alice@s.whatsapp.net", b"early")
            .unwrap();
        photo.id = "later".into();
        archive.insert_message(&photo, None).expect("insert");
        assert!(matches!(
            archive.message(chat, "later").unwrap().unwrap().content,
            Content::Image {
                motion: Some(_),
                ..
            }
        ));
        archive.delete_message(chat, "later").expect("delete");
        let left: i64 = archive
            .connection
            .query_row("SELECT COUNT(*) FROM motion_clips", [], |row| row.get(0))
            .unwrap();
        assert_eq!(left, 2);
    }

    fn furnished_chat(archive: &Archive, chat: &str, media: &Path) -> String {
        archive.ensure_chat(chat, "Somebody").expect("chat");
        archive
            .insert_message(&message(chat, "m1", 100, false), None)
            .expect("insert");
        let mut image = message(chat, "m2", 200, false);
        image.content = Content::Image {
            motion: None,
            caption: None,
            media: crate::model::Media {
                mime: "image/jpeg".into(),
                size: 1,
                width: None,
                height: None,
                album: None,
                path: None,
                state: crate::model::MediaState::Idle,
            },
        };
        archive.insert_message(&image, None).expect("insert");
        archive
            .set_media_path(chat, "m2", media)
            .expect("media path");
        // No photo: the trigger on messages cannot remove this clip.
        archive
            .put_motion_clip(chat, "absent", chat, b"clip")
            .expect("motion clip");
        archive.set_unread(chat, 3).expect("unread");
        archive
            .connection
            .execute_batch(&format!(
                "INSERT INTO polls (chat, id, creator, secret) VALUES ('{chat}', 'p1', '{chat}', x'00');
                 INSERT INTO poll_history (chat, id) VALUES ('{chat}', 'p1');
                 INSERT INTO poll_votes (chat, poll, voter, sender, update_id, at, from_me)
                     VALUES ('{chat}', 'p1', '{chat}', '{chat}', 'u1', 150, 0);
                 INSERT INTO group_receipts (chat, id, recipient) VALUES ('{chat}', 'm1', '{chat}');
                 INSERT INTO local_chat_labels (chat, label) VALUES ('{chat}', 'label-1');
                 INSERT INTO drafts (chat, text, updated_at) VALUES ('{chat}', 'unsent', 150);"
            ))
            .expect("poll and receipt rows");
        for table in CHAT_TABLES {
            assert!(
                rows(archive, table, chat) > 0,
                "{table} needs a row to remove"
            );
        }
        chat.to_owned()
    }

    #[test]
    fn a_revoked_message_lets_go_of_its_protobuf_and_its_own_files() {
        let archive = Archive::in_memory().expect("archive");
        let chat = "peer@s.whatsapp.net";
        archive.ensure_chat(chat, "Somebody").expect("chat");
        let image = |id: &str, file: &str| {
            let mut row = message(chat, id, 100, false);
            row.content = Content::Image {
                motion: None,
                caption: None,
                media: crate::model::Media {
                    mime: "image/jpeg".into(),
                    size: 1,
                    width: None,
                    height: None,
                    album: None,
                    path: None,
                    state: crate::model::MediaState::Idle,
                },
            };
            row.thumbnail = Some(vec![1, 2, 3]);
            archive.insert_message(&row, Some(b"raw")).expect("insert");
            archive
                .set_media_path(chat, id, Path::new(file))
                .expect("media path");
        };
        image("own", "own.jpg");
        archive
            .put_motion_clip(chat, "own", chat, b"clip")
            .expect("motion clip");
        // A forward made here points at the file its original downloaded.
        image("original", "shared.jpg");
        image("forward", "shared.jpg");
        let here = [chat.to_owned()];
        assert_eq!(
            archive.files_only_in(&here, "own").unwrap(),
            vec![PathBuf::from("own.jpg")]
        );
        assert!(archive.files_only_in(&here, "original").unwrap().is_empty());

        assert!(
            archive
                .set_content(chat, "own", &Content::Revoked, false)
                .unwrap()
        );
        assert_eq!(archive.raw(chat, "own").unwrap(), None);
        assert_eq!(archive.motion_clip(chat, "own").unwrap(), None);
        let revoked = archive.message(chat, "own").unwrap().unwrap();
        assert!(matches!(revoked.content, Content::Revoked));
        assert_eq!(revoked.thumbnail, None);
        assert!(archive.files_only_in(&here, "own").unwrap().is_empty());
        // An edit keeps them.
        let edited = Content::text("edited".to_owned());
        assert!(archive.set_content(chat, "forward", &edited, true).unwrap());
        assert_eq!(
            archive.raw(chat, "forward").unwrap().as_deref(),
            Some(&b"raw"[..])
        );
        assert!(
            archive
                .message(chat, "forward")
                .unwrap()
                .unwrap()
                .thumbnail
                .is_some()
        );

        archive.delete_message(chat, "forward").expect("delete");
        assert_eq!(
            archive.files_only_in(&here, "original").unwrap(),
            vec![PathBuf::from("shared.jpg")]
        );
        // A carousel card's picture counts as a use too.
        archive
            .insert_message(&message(chat, "carousel", 300, false), None)
            .expect("insert");
        archive
            .connection
            .execute(
                "UPDATE messages SET content = json_set(content, '$.card',
                     json('{\"carousel\": [{\"image\": {\"path\": \"shared.jpg\"}}]}'))
                 WHERE chat = ?1 AND id = 'carousel'",
                params![chat],
            )
            .expect("carousel card");
        assert!(archive.files_only_in(&here, "original").unwrap().is_empty());
        assert!(archive.file_in_use(Path::new("shared.jpg")).unwrap());
        assert!(!archive.file_in_use(Path::new("own.jpg")).unwrap());
        // So does an audio sticker's sound.
        archive
            .connection
            .execute(
                "UPDATE messages SET content = json_set(content, '$.audio',
                     json('{\"path\": \"sound.ogg\"}'))
                 WHERE chat = ?1 AND id = 'carousel'",
                params![chat],
            )
            .expect("sticker sound");
        assert!(archive.file_in_use(Path::new("sound.ogg")).unwrap());
    }

    /// Every table keyed by chat besides `chats` itself.
    const CHAT_TABLES: [&str; 8] = [
        "messages",
        "motion_clips",
        "group_receipts",
        "polls",
        "poll_history",
        "poll_votes",
        "local_chat_labels",
        "drafts",
    ];

    fn rows(archive: &Archive, table: &str, chat: &str) -> i64 {
        archive
            .connection
            .query_row(
                &format!("SELECT COUNT(*) FROM {table} WHERE chat = ?1"),
                params![chat],
                |row| row.get(0),
            )
            .expect("count")
    }

    /// The clip travels as a message of its own, so it can arrive again after
    /// the photo was deleted for everyone.
    #[test]
    fn a_deleted_photo_takes_no_clip_back() {
        let archive = Archive::in_memory().unwrap();
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "Fixture").unwrap();
        archive
            .insert_message(&message(chat, "photo", 100, false), None)
            .unwrap();
        archive
            .put_motion_clip(chat, "photo", chat, b"clip")
            .unwrap();
        archive
            .set_content(chat, "photo", &Content::Revoked, false)
            .unwrap();
        assert!(
            !archive
                .put_motion_clip(chat, "photo", chat, b"clip")
                .unwrap()
        );
        assert_eq!(archive.motion_clip(chat, "photo").unwrap(), None);
    }

    #[test]
    fn deleting_a_chat_removes_it_with_its_messages_and_reports_its_media() {
        let archive = Archive::in_memory().expect("opens");
        let media = PathBuf::from("/cache/zapfast/media/m2.jpg");
        let gone = furnished_chat(&archive, "1@s.whatsapp.net", &media);
        let kept = furnished_chat(&archive, "2@s.whatsapp.net", &media);

        let removed = archive.delete_chat(&gone).expect("delete");

        assert!(removed.existed);
        assert_eq!(removed.media, vec![media]);
        assert!(archive.chat(&gone).expect("chat").is_none());
        assert!(
            archive
                .messages(&gone, None, 50)
                .expect("messages")
                .is_empty()
        );
        for table in CHAT_TABLES {
            assert_eq!(
                rows(&archive, table, &gone),
                0,
                "{table} still holds the chat"
            );
        }
        // Only the named chat goes; its neighbour is untouched.
        assert!(archive.chat(&kept).expect("chat").is_some());
        assert_eq!(
            archive.messages(&kept, None, 50).expect("messages").len(),
            2
        );
        for table in CHAT_TABLES {
            assert!(
                rows(&archive, table, &kept) > 0,
                "{table} lost the other chat"
            );
        }
    }

    #[test]
    fn deleting_an_unknown_chat_reports_that_nothing_was_there() {
        let archive = Archive::in_memory().expect("opens");
        let removed = archive
            .delete_chat("nobody@s.whatsapp.net")
            .expect("delete");
        assert!(!removed.existed);
        assert!(removed.media.is_empty());
    }

    #[test]
    fn delayed_chat_removal_preserves_newer_messages_and_survives_restart() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("fixture.db");
        let key = [42; 32];
        let chat = "1@s.whatsapp.net";
        {
            let archive = Archive::open_with_key(&path, &key).unwrap();
            archive.ensure_chat(chat, "Fixture").unwrap();
            for at in [100, 200, 300] {
                archive
                    .insert_message(&message(chat, &format!("m{at}"), at, false), None)
                    .unwrap();
            }
            archive.remove_chat_through(chat, 200, true).unwrap();
            assert!(archive.chat(chat).unwrap().is_some());
            assert_eq!(
                archive
                    .messages(chat, None, 50)
                    .unwrap()
                    .iter()
                    .map(|m| m.timestamp)
                    .collect::<Vec<_>>(),
                [300]
            );
            archive.remove_chat_through(chat, 100, false).unwrap();
            assert_eq!(archive.removal_point(chat).unwrap(), Some(200));
        }
        let archive = Archive::open_with_key(&path, &key).unwrap();
        assert_eq!(archive.removal_point(chat).unwrap(), Some(200));
        assert!(archive.message(chat, "m300").unwrap().is_some());
        archive.remove_chat_through("42@lid", 150, true).unwrap();
        archive.put_lid("42", "15550000000").unwrap();
        assert_eq!(
            archive.removal_point("15550000000@s.whatsapp.net").unwrap(),
            Some(150)
        );
        archive.clear().unwrap();
        assert_eq!(archive.removal_point(chat).unwrap(), None);
    }

    #[test]
    fn chat_removal_rolls_back_the_cutoff_and_rows_on_failure() {
        let archive = Archive::in_memory().unwrap();
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "Fixture").unwrap();
        archive
            .insert_message(&message(chat, "m1", 100, false), None)
            .unwrap();
        archive.connection.execute_batch("CREATE TRIGGER refuse_delete BEFORE DELETE ON messages BEGIN SELECT RAISE(ABORT, 'fixture failure'); END;").unwrap();
        assert!(archive.remove_chat_through(chat, 100, true).is_err());
        assert!(archive.chat(chat).unwrap().is_some());
        assert!(archive.message(chat, "m1").unwrap().is_some());
        assert_eq!(archive.removal_point(chat).unwrap(), None);
    }

    /// Checks that chat removal includes downloaded interactive-card paths in its media cleanup list.
    #[test]
    fn removing_a_chat_reports_interactive_card_images() {
        let image = |name: &str| crate::model::Media {
            mime: "image/jpeg".into(),
            size: 1,
            width: None,
            height: None,
            album: None,
            path: Some(PathBuf::from(format!("/cache/zapfast/media/{name}.jpg"))),
            state: Default::default(),
        };
        let card = |image: crate::model::Media| crate::model::InteractiveCard {
            image: Some(image),
            ..Default::default()
        };
        let insert = |archive: &Archive, chat: &str| {
            archive.ensure_chat(chat, "Shop").unwrap();
            let mut single = message(chat, "card", 100, false);
            single.content = Content::Interactive {
                text: String::new(),
                card: Some(Box::new(card(image("card")))),
            };
            let mut carousel = message(chat, "carousel", 100, false);
            carousel.content = Content::Interactive {
                text: String::new(),
                card: Some(Box::new(crate::model::InteractiveCard {
                    carousel: vec![card(image("first")), card(image("second"))],
                    ..Default::default()
                })),
            };
            archive.insert_message(&single, None).unwrap();
            archive.insert_message(&carousel, None).unwrap();
        };
        let mut expected: Vec<_> = ["card", "first", "second"]
            .map(|name| image(name).path.unwrap())
            .into();
        expected.sort();
        let chat = "1@s.whatsapp.net";
        for removal in ["clear", "delete", "through"] {
            let archive = Archive::in_memory().expect("opens");
            insert(&archive, chat);
            let mut removed = match removal {
                "clear" => archive.clear_chat(chat),
                "delete" => archive.delete_chat(chat),
                _ => {
                    // A newer message makes the removal keep the chat's tail.
                    archive
                        .insert_message(&message(chat, "newer", 200, false), None)
                        .unwrap();
                    archive.remove_chat_through(chat, 100, false)
                }
            }
            .expect("removes")
            .media;
            removed.sort();
            assert_eq!(removed, expected, "{removal}");
        }
    }

    #[test]
    fn clearing_a_chat_keeps_it_but_empties_its_messages_and_unread_count() {
        let archive = Archive::in_memory().expect("opens");
        let media = PathBuf::from("/cache/zapfast/media/m2.jpg");
        let chat = furnished_chat(&archive, "1@s.whatsapp.net", &media);

        let removed = archive.clear_chat(&chat).expect("clear");

        assert!(removed.existed);
        assert_eq!(removed.media, vec![media]);
        let row = archive.chat(&chat).expect("chat").expect("still listed");
        assert_eq!(row.unread, 0);
        // The chat-list preview comes from the message join, so it empties too.
        assert!(row.last.is_none());
        for table in CHAT_TABLES {
            assert_eq!(
                rows(&archive, table, &chat),
                0,
                "{table} still holds the chat"
            );
        }
        assert!(
            archive
                .messages(&chat, None, 50)
                .expect("messages")
                .is_empty()
        );
    }

    #[test]
    fn clearing_a_chat_keeps_starred_messages_and_their_media() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "Somebody").expect("chat");
        let image = |id: &str, ts: i64, file: &str| {
            let mut row = message(chat, id, ts, false);
            row.content = Content::Image {
                motion: None,
                caption: None,
                media: crate::model::Media {
                    mime: "image/jpeg".into(),
                    size: 1,
                    width: None,
                    height: None,
                    album: None,
                    path: None,
                    state: crate::model::MediaState::Idle,
                },
            };
            archive.insert_message(&row, None).expect("insert");
            archive
                .set_media_path(chat, id, Path::new(file))
                .expect("media path");
        };
        image("normal", 100, "/cache/zapfast/media/normal.jpg");
        image("starred", 200, "/cache/zapfast/media/starred.jpg");
        archive
            .insert_message(&message(chat, "unstarred", 300, false), None)
            .expect("insert");
        archive.star(chat, "starred", 210).expect("star");
        archive.star(chat, "unstarred", 310).expect("star");
        archive.unstar(chat, "unstarred", 320).expect("unstar");
        archive.set_unread(chat, 3).expect("unread");
        archive
            .connection
            .execute(
                "INSERT INTO drafts (chat, text, updated_at) VALUES (?1, 'unsent', 300)",
                params![chat],
            )
            .expect("draft");

        let removed = archive
            .clear_chat_through(chat, 300, false)
            .expect("clear keeping starred");
        assert!(removed.existed);
        assert_eq!(
            removed.media,
            vec![PathBuf::from("/cache/zapfast/media/normal.jpg")]
        );
        let remaining: Vec<String> = archive
            .messages(chat, None, 50)
            .expect("messages")
            .into_iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(remaining, ["starred"]);
        assert!(
            archive
                .starred_ids(chat)
                .expect("stars")
                .contains("starred")
        );
        assert_eq!(archive.removal_point(chat).expect("barrier"), Some(300));
        assert_eq!(rows(&archive, "drafts", chat), 0);
        let row = archive.chat(chat).expect("chat").expect("still listed");
        assert_eq!(row.unread, 0);
        assert!(row.last.is_some());

        // An earlier delete_starred=true cutoff (100) must not delete the
        // starred message at 200 even though the replay barrier stays at 300.
        let earlier = archive
            .clear_chat_through(chat, 100, true)
            .expect("earlier delete_starred clear");
        assert!(earlier.media.is_empty());
        assert_eq!(archive.removal_point(chat).expect("barrier"), Some(300));
        assert_eq!(
            archive
                .messages(chat, None, 50)
                .expect("messages")
                .into_iter()
                .map(|m| m.id)
                .collect::<Vec<_>>(),
            ["starred"]
        );

        // Phone clear with delete_starred=true through 300 removes the remaining starred message too.
        let removed_all = archive
            .clear_chat_through(chat, 300, true)
            .expect("clear deleting starred");
        assert!(removed_all.existed);
        assert_eq!(
            removed_all.media,
            vec![PathBuf::from("/cache/zapfast/media/starred.jpg")]
        );
        assert!(
            archive
                .messages(chat, None, 50)
                .expect("messages")
                .is_empty()
        );
        assert!(archive.starred_ids(chat).expect("stars").is_empty());
        assert!(
            archive
                .chat(chat)
                .expect("chat")
                .expect("still listed")
                .last
                .is_none()
        );

        // Mapping a LID chat to its phone chat preserves starred messages
        // retained behind the LID chat's clear cutoff.
        let lid = "77@lid";
        let phone = "5511999990000@s.whatsapp.net";
        archive.ensure_chat(lid, "Ada").expect("lid chat");
        archive
            .insert_message(&message(lid, "m100", 100, false), None)
            .expect("insert");
        archive.star(lid, "m100", 110).expect("star");
        archive.clear_chat_through(lid, 200, false).expect("clear");
        archive.put_lid("77", "5511999990000").expect("put_lid");
        let moved: Vec<String> = archive
            .messages(phone, None, 50)
            .expect("phone messages")
            .into_iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(moved, ["m100"]);
        assert!(
            archive
                .starred_ids(phone)
                .expect("phone stars")
                .contains("m100")
        );
    }

    #[test]
    fn late_privacy_mapping_moves_history_into_the_phone_chat() {
        let archive = Archive::in_memory().unwrap();
        let lid = "9@lid";
        let phone = "1@s.whatsapp.net";
        archive.ensure_chat(lid, "Ada").unwrap();
        archive.ensure_chat(phone, "1").unwrap();
        archive
            .insert_message(&message(lid, "from-lid", 100, false), None)
            .unwrap();
        archive
            .insert_message(&message(phone, "from-phone", 200, false), None)
            .unwrap();
        let mut original = message(phone, "edited-on-lid", 150, false);
        original.mentions = vec![crate::model::MentionRef {
            user: "@phone".into(),
            id: phone.into(),
        }];
        archive.insert_message(&original, None).unwrap();
        let mut edited = message(lid, "edited-on-lid", 150, false);
        edited.content = Content::text("edited under privacy id");
        edited.edited = true;
        edited.mentions = vec![crate::model::MentionRef {
            user: "@lid".into(),
            id: lid.into(),
        }];
        archive.insert_message(&edited, None).unwrap();
        let label = archive
            .create_label("Follow up", "#123456", 1)
            .unwrap()
            .unwrap();
        archive
            .set_chat_labels(lid, std::slice::from_ref(&label.id))
            .unwrap();
        archive.set_draft(lid, "unsent", 100).unwrap();

        assert!(archive.put_lid("9", "1").unwrap());

        let messages = archive.messages(phone, None, 50).unwrap();
        assert_eq!(messages.len(), 3);
        assert!(messages.iter().any(|row| row.id == "from-lid"));
        assert!(messages.iter().any(|row| row.id == "from-phone"));
        let edited = archive.message(phone, "edited-on-lid").unwrap().unwrap();
        assert_eq!(edited.content, Content::text("edited under privacy id"));
        assert_eq!(
            edited.mentions,
            vec![crate::model::MentionRef {
                user: "@lid".into(),
                id: lid.into(),
            }]
        );
        assert!(archive.chat(lid).unwrap().is_none());
        assert!(archive.messages(lid, None, 50).unwrap().is_empty());
        assert_eq!(archive.chat_labels(phone).unwrap(), [label.id]);
        assert_eq!(archive.drafts().unwrap(), [(phone.into(), "unsent".into())]);
        assert_eq!(archive.read_through(phone).unwrap(), None);
        let ephemeral_timestamp: Option<i64> = archive
            .connection
            .query_row(
                "SELECT ephemeral_setting_timestamp FROM chats WHERE id = ?1",
                params![phone],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(ephemeral_timestamp, None);
    }

    #[test]
    fn late_privacy_mapping_respects_phone_chat_removal_and_moves_pending_deletions() {
        let archive = Archive::in_memory().unwrap();
        let lid = "9@lid";
        let phone = "1@s.whatsapp.net";
        archive.ensure_chat(lid, "Ada").unwrap();
        archive.ensure_chat(phone, "1").unwrap();
        archive
            .insert_message(&message(phone, "cleared", 100, false), None)
            .unwrap();
        archive.remove_chat_through(phone, 100, false).unwrap();
        archive
            .insert_message(&message(lid, "old-lid-copy", 100, false), None)
            .unwrap();
        archive
            .insert_message(&message(lid, "new-lid-copy", 200, false), None)
            .unwrap();
        archive
            .queue_message_removal("account", lid, "new-lid-copy")
            .unwrap();

        archive.put_lid("9", "1").unwrap();

        assert_eq!(
            archive
                .messages(phone, None, 50)
                .unwrap()
                .iter()
                .map(|message| message.id.as_str())
                .collect::<Vec<_>>(),
            ["new-lid-copy"]
        );
        assert_eq!(
            archive.pending_message_removals("account").unwrap(),
            [(phone.into(), "new-lid-copy".into())]
        );
    }

    #[test]
    fn lock_versions_survive_restart_and_ignore_older_updates() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("fixture.db");
        let key = [37; 32];
        let id = "491700000001@s.whatsapp.net";
        {
            let archive = Archive::open_with_key(&path, &key).unwrap();
            archive.ensure_chat(id, "Ada").expect("chat");
            archive.set_locked_at(id, true, 200).unwrap();
        }
        let archive = Archive::open_with_key(&path, &key).unwrap();
        // An older replayed patch must not undo the newer lock.
        archive.set_locked_at(id, false, 100).unwrap();
        assert!(archive.chat(id).unwrap().unwrap().locked);
        archive.set_locked_at(id, false, 300).unwrap();
        assert!(!archive.chat(id).unwrap().unwrap().locked);
        // Upserts from history metadata never touch the lock state.
        archive.set_locked(id, true).unwrap();
        archive
            .upsert_chat(&Chat::new(id.into(), "History name".into()))
            .unwrap();
        assert!(archive.chat(id).unwrap().unwrap().locked);
    }

    #[test]
    fn privacy_id_mapping_preserves_history_locks_but_respects_versioned_unlocks() {
        for existing in [false, true] {
            let archive = Archive::in_memory().unwrap();
            let lid = "2@lid";
            let phone = "1@s.whatsapp.net";
            archive.ensure_chat(lid, "Fixture").unwrap();
            archive.set_locked_snapshot(lid, true).unwrap();
            if existing {
                archive.ensure_chat(phone, "Fixture").unwrap();
            }
            archive.put_lid("2", "1").unwrap();
            assert!(archive.chat(phone).unwrap().unwrap().locked);

            // Conflicting unversioned history cannot expose the mapped chat.
            archive.set_locked_snapshot(lid, false).unwrap();
            archive.set_pinned_at(lid, true, 100).unwrap();
            archive.put_lid("2", "1").unwrap();
            assert!(archive.chat(phone).unwrap().unwrap().locked);

            // An authenticated unlock takes precedence over stale history.
            archive.set_locked_at(phone, false, 200).unwrap();
            archive.set_locked_snapshot(lid, true).unwrap();
            archive.put_lid("2", "1").unwrap();
            assert!(!archive.chat(phone).unwrap().unwrap().locked);
        }
    }

    #[test]
    fn a_chat_keeps_its_own_notification_sound() {
        use crate::settings::NotificationSound;
        let archive = Archive::in_memory().unwrap();
        let id = "1@s.whatsapp.net";
        archive.ensure_chat(id, "Ada").unwrap();
        assert_eq!(archive.chat(id).unwrap().unwrap().notification_sound, None);
        let sound = NotificationSound::Custom("/sounds/ada.ogg".into());
        archive.set_notification_sound(id, Some(&sound)).unwrap();
        assert_eq!(
            archive.chat(id).unwrap().unwrap().notification_sound,
            Some(sound)
        );
        archive.set_notification_sound(id, None).unwrap();
        assert_eq!(archive.chat(id).unwrap().unwrap().notification_sound, None);
    }

    #[test]
    fn a_chat_keeps_its_own_voice_speed() {
        let archive = Archive::in_memory().unwrap();
        let id = "1@s.whatsapp.net";
        archive.ensure_chat(id, "Ada").unwrap();
        assert_eq!(archive.chat(id).unwrap().unwrap().voice_speed, None);
        archive.set_voice_speed(id, Some(1.0)).unwrap();
        assert_eq!(archive.chat(id).unwrap().unwrap().voice_speed, Some(1.0));
        archive.set_voice_speed(id, Some(1.3)).unwrap();
        assert_eq!(archive.chat(id).unwrap().unwrap().voice_speed, Some(1.25));
        archive.set_voice_speed(id, None).unwrap();
        assert_eq!(archive.chat(id).unwrap().unwrap().voice_speed, None);
    }

    #[test]
    fn privacy_id_mapping_carries_the_newest_archive_state() {
        for existing in [false, true] {
            let archive = Archive::in_memory().unwrap();
            let lid = "2@lid";
            let phone = "1@s.whatsapp.net";
            archive.ensure_chat(lid, "Fixture").unwrap();
            archive.set_archived_at(lid, true, 100).unwrap();
            if existing {
                archive.ensure_chat(phone, "Fixture").unwrap();
            }
            archive.put_lid("2", "1").unwrap();
            assert!(archive.chat(phone).unwrap().unwrap().archived);

            // An older privacy-id version cannot undo a newer one.
            archive.set_archived_at(phone, false, 200).unwrap();
            archive.put_lid("2", "1").unwrap();
            assert!(!archive.chat(phone).unwrap().unwrap().archived);

            // History cannot supersede a versioned archive state.
            let mut history = Chat::new(phone.into(), "History name".into());
            history.archived = true;
            archive.upsert_chat(&history).unwrap();
            assert!(!archive.chat(phone).unwrap().unwrap().archived);
        }
    }

    #[test]
    fn previews_and_quotes_carry_who_the_message_mentions() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@g.us";
        archive.ensure_chat(chat, "Group").expect("chat");
        let named = vec![crate::model::MentionRef {
            user: "271790000000001".into(),
            id: "2@s.whatsapp.net".into(),
        }];
        let mut original = message(chat, "m1", 100, false);
        original.mentions = named.clone();
        archive.insert_message(&original, None).expect("insert");
        assert_eq!(
            archive.chat(chat).unwrap().unwrap().last.unwrap().mentions,
            named
        );
        let mut reply = message(chat, "m2", 200, true);
        reply.quoted = Some(crate::model::Quoted {
            chat: None,
            id: "m1".into(),
            sender: "3@s.whatsapp.net".into(),
            sender_name: None,
            summary: "@271790000000001 can you share it?".into(),
            labelled: Some(false),
            mentions: Vec::new(),
        });
        archive.insert_message(&reply, None).expect("insert");
        let quoted = |messages: Vec<Message>| messages.last().unwrap().quoted.clone().unwrap();
        assert_eq!(
            quoted(archive.messages(chat, None, 9).unwrap()).mentions,
            named
        );
        assert_eq!(
            quoted(archive.messages_range(chat, 0, (i64::MAX, ""), 9).unwrap()).mentions,
            named
        );
    }

    #[test]
    fn chats_order_by_activity_and_carry_their_last_message() {
        let archive = Archive::in_memory().expect("opens");
        let a = "1@s.whatsapp.net";
        let b = "2@s.whatsapp.net";
        archive.ensure_chat(a, "A").expect("chat");
        archive.ensure_chat(b, "B").expect("chat");
        archive
            .insert_message(&message(a, "m1", 100, false), None)
            .expect("insert");
        archive
            .insert_message(&message(b, "m2", 200, true), None)
            .expect("insert");
        archive
            .insert_message(&message(a, "m3", 150, false), None)
            .expect("insert");
        let chats = archive.chats().expect("chats");
        assert_eq!(chats[0].id, b);
        assert_eq!(
            chats[0].last.as_ref().map(|last| last.summary.as_str()),
            Some("message m2")
        );
        assert_eq!(
            chats[0].last.as_ref().map(|last| last.status),
            Some(Delivery::Pending)
        );
        assert_eq!(chats[1].id, a);
        assert_eq!(chats[1].last_activity, 150);
        assert_eq!(
            chats[1].last.as_ref().map(|last| last.summary.as_str()),
            Some("message m3")
        );
    }

    #[test]
    fn a_saved_name_keeps_the_push_name_beside_it() {
        let archive = Archive::in_memory().expect("opens");
        let id = "491700000001@s.whatsapp.net";
        archive
            .upsert_contact(&Contact {
                id: id.into(),
                full_name: None,
                first_name: None,
                push_name: Some("~slavic".into()),
                saved: false,
            })
            .expect("stores");
        archive
            .upsert_contact(&Contact {
                id: id.into(),
                full_name: Some("Slavic".into()),
                first_name: None,
                push_name: None,
                saved: false,
            })
            .expect("renames");
        let stored = archive.contact(id).expect("reads").expect("exists");
        assert_eq!(stored.full_name.as_deref(), Some("Slavic"));
        assert_eq!(stored.push_name.as_deref(), Some("~slavic"));
        assert!(
            archive
                .contact("nobody@s.whatsapp.net")
                .expect("reads")
                .is_none()
        );
    }

    #[test]
    fn a_masked_number_is_no_saved_name() {
        let archive = Archive::in_memory().expect("opens");
        let id = "554100000046@s.whatsapp.net";
        archive
            .upsert_contact(&Contact {
                id: id.into(),
                full_name: Some(
                    "+55\u{2219}\u{2219}\u{2219}\u{2219}\u{2219}\u{2219}\u{2219}\u{2219}46".into(),
                ),
                first_name: None,
                push_name: Some("Janderson".into()),
                saved: false,
            })
            .expect("stores");
        let stored = archive.contact(id).expect("reads").expect("exists");
        assert_eq!(stored.full_name, None);
        assert_eq!(stored.display_name(), Some("Janderson"));
        let listed = archive.contacts().expect("lists");
        assert_eq!(listed[0].full_name, None);
    }

    #[test]
    fn a_first_name_travels_with_its_saved_name() {
        let archive = Archive::in_memory().expect("opens");
        let id = "491700000002@s.whatsapp.net";
        let saved = |full: Option<&str>, first: Option<&str>, push: Option<&str>| Contact {
            id: id.into(),
            full_name: full.map(Into::into),
            first_name: first.map(Into::into),
            push_name: push.map(Into::into),
            saved: false,
        };
        let first_name = || {
            archive
                .contact(id)
                .expect("reads")
                .expect("exists")
                .first_name
        };
        archive
            .upsert_contact(&saved(Some("My Dih"), Some("My Dih"), None))
            .expect("stores");
        assert_eq!(first_name().as_deref(), Some("My Dih"));
        archive
            .upsert_contact(&saved(None, None, Some("dih")))
            .expect("push name");
        assert_eq!(
            first_name().as_deref(),
            Some("My Dih"),
            "a push name leaves the saved names alone"
        );
        archive
            .upsert_contact(&saved(Some("Dih"), None, None))
            .expect("renames");
        assert_eq!(
            first_name(),
            None,
            "a rename without a first name drops the old one"
        );
    }

    #[test]
    fn statuses_only_move_forward() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "A").expect("chat");
        archive
            .insert_message(&message(chat, "m1", 100, true), None)
            .expect("insert");
        assert!(
            archive
                .set_status(chat, "m1", Delivery::Read, 500)
                .expect("status")
        );
        // The delivery receipt may come last: it dates its stage only.
        assert!(
            archive
                .set_status(chat, "m1", Delivery::Delivered, 400)
                .expect("status")
        );
        let stored = archive.message(chat, "m1").expect("read").expect("exists");
        assert_eq!(stored.status, Delivery::Read);
        assert_eq!(stored.read_at, Some(500));
        assert_eq!(stored.delivered_at, Some(400));
        // The earliest time stays, and a repeat changes nothing.
        for (status, at) in [(Delivery::Delivered, 600), (Delivery::Read, 500)] {
            assert!(!archive.set_status(chat, "m1", status, at).expect("status"));
        }
        // History replay must not lower an existing Read state.
        archive
            .insert_message(&message(chat, "m1", 100, true), None)
            .expect("insert");
        assert_eq!(
            archive
                .message(chat, "m1")
                .expect("read")
                .expect("exists")
                .status,
            Delivery::Read
        );
        assert!(
            archive
                .set_status(chat, "m1", Delivery::Failed, 700)
                .expect("status")
        );
    }

    #[test]
    fn a_receipt_lifts_a_message_marked_failed() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "A").expect("chat");
        let mut row = message(chat, "m1", 100, true);
        row.status = Delivery::Failed;
        archive.insert_message(&row, None).expect("insert");
        // Only a receipt proves it went out: our own bookkeeping does not.
        assert!(
            !archive
                .set_status(chat, "m1", Delivery::Sent, 110)
                .expect("status")
        );
        assert!(
            archive
                .set_status(chat, "m1", Delivery::Delivered, 120)
                .expect("status")
        );
        let stored = archive.message(chat, "m1").expect("read").expect("exists");
        assert_eq!(stored.status, Delivery::Delivered);
        assert_eq!(stored.delivered_at, Some(120));
    }

    #[test]
    fn a_receipt_without_a_time_leaves_a_passed_stage_undated() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "A").expect("chat");
        let mut row = message(chat, "m1", 100, true);
        row.status = Delivery::Read;
        archive.insert_message(&row, None).expect("insert");
        assert!(
            !archive
                .reach_status(chat, "m1", Delivery::Delivered, None, 900)
                .expect("status")
        );
        let stored = archive.message(chat, "m1").expect("read").expect("exists");
        assert_eq!(stored.delivered_at, None);
        assert!(
            archive
                .reach_status(chat, "m1", Delivery::Played, None, 900)
                .expect("status")
        );
    }

    #[test]
    fn a_moved_group_leaves_a_community_that_could_not_refresh() {
        let archive = Archive::in_memory().expect("opens");
        let community = |id: &str, groups: &[&str]| crate::model::CommunityInfo {
            id: id.into(),
            name: id.into(),
            description: None,
            participant_count: None,
            subgroups: groups
                .iter()
                .map(|group| crate::model::CommunitySubgroup {
                    id: (*group).into(),
                    name: (*group).into(),
                    participant_count: None,
                    is_default_sub_group: false,
                    is_general_chat: false,
                    is_hidden_group: false,
                })
                .collect(),
        };
        archive
            .save_communities(&[
                (community("old@g.us", &["stays@g.us", "moves@g.us"]), true),
                (community("new@g.us", &[]), true),
            ])
            .unwrap();
        archive
            .save_communities(&[
                (community("old@g.us", &[]), false),
                (community("new@g.us", &["moves@g.us"]), true),
            ])
            .unwrap();
        let listed = |id: &str| {
            archive
                .communities()
                .unwrap()
                .into_iter()
                .find(|community| community.id == id)
                .unwrap()
                .subgroups
                .into_iter()
                .map(|group| group.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(listed("old@g.us"), ["stays@g.us"]);
        assert_eq!(listed("new@g.us"), ["moves@g.us"]);
    }

    #[test]
    fn one_insert_keeps_the_furthest_status_and_the_stored_reactions() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "A").expect("chat");
        let reaction = |sender: &str, emoji: &str| crate::model::Reaction {
            sender: sender.into(),
            from_me: false,
            emoji: emoji.into(),
        };

        let mut sent = message(chat, "m1", 100, true);
        sent.status = Delivery::Sent;
        sent.reactions = vec![reaction("2@s.whatsapp.net", "🎉")];
        archive.insert_message(&sent, None).expect("insert");
        let stored = archive.message(chat, "m1").expect("read").expect("exists");
        assert_eq!(stored.status, Delivery::Sent);
        assert_eq!(stored.reactions.len(), 1);

        // A receipt moves the state forward, and the history row that arrives
        // without reactions must not wipe the stored list.
        let mut receipt = message(chat, "m1", 100, true);
        receipt.status = Delivery::Delivered;
        archive.insert_message(&receipt, None).expect("receipt");
        let stored = archive.message(chat, "m1").expect("read").expect("exists");
        assert_eq!(stored.status, Delivery::Delivered);
        assert_eq!(stored.reactions.len(), 1, "an empty list must not wipe");
        assert_eq!(stored.reactions[0].emoji, "🎉");

        // A replay cannot lower the state, but an explicit failure must show.
        let mut replay = message(chat, "m1", 100, true);
        replay.status = Delivery::Pending;
        archive.insert_message(&replay, None).expect("replay");
        assert_eq!(
            archive
                .message(chat, "m1")
                .expect("read")
                .expect("exists")
                .status,
            Delivery::Delivered
        );
        let mut failure = message(chat, "m1", 100, true);
        failure.status = Delivery::Failed;
        archive.insert_message(&failure, None).expect("failure");
        assert_eq!(
            archive
                .message(chat, "m1")
                .expect("read")
                .expect("exists")
                .status,
            Delivery::Failed
        );

        // A history snapshot with reactions replaces the list.
        let mut snapshot = message(chat, "m1", 100, true);
        snapshot.reactions = vec![reaction("3@s.whatsapp.net", "👍")];
        archive.insert_message(&snapshot, None).expect("snapshot");
        let stored = archive.message(chat, "m1").expect("read").expect("exists");
        assert_eq!(stored.reactions.len(), 1);
        assert_eq!(stored.reactions[0].sender, "3@s.whatsapp.net");
    }

    /// A cumulative receipt advances earlier acknowledged sends, preserving later and incoming rows.
    #[test]
    fn a_read_receipt_covers_everything_before_it() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "A").expect("chat");
        for (id, timestamp) in [("m1", 100), ("m2", 200), ("m3", 300)] {
            let mut sent = message(chat, id, timestamp, true);
            sent.status = Delivery::Sent;
            archive.insert_message(&sent, None).expect("insert");
        }
        archive
            .insert_message(&message(chat, "theirs", 250, false), None)
            .expect("insert");
        let changed = archive
            .advance_statuses(chat, 200, Delivery::Read, 400)
            .expect("advance");
        assert_eq!(changed, vec!["m1", "m2"]);
        let messages = archive.messages(chat, None, 10).expect("messages");
        let statuses: Vec<Delivery> = messages.iter().map(|message| message.status).collect();
        assert_eq!(
            statuses,
            vec![
                Delivery::Read,
                Delivery::Read,
                Delivery::None,
                Delivery::Sent
            ]
        );
        assert_eq!(messages[0].read_at, Some(400));
    }

    /// A receipt for a later send is no proof that a still-pending send went out.
    #[test]
    fn later_receipts_leave_unacknowledged_sends_and_other_chats_alone() {
        for receipt in [Delivery::Delivered, Delivery::Read, Delivery::Played] {
            let archive = Archive::in_memory().unwrap();
            let chat = "1@s.whatsapp.net";
            let other = "2@s.whatsapp.net";
            archive.ensure_chat(chat, "Fixture").unwrap();
            archive.ensure_chat(other, "Other fixture").unwrap();
            for (id, status) in [
                ("pending", Delivery::Pending),
                ("failed", Delivery::Failed),
                ("sent", Delivery::Sent),
            ] {
                let mut row = message(chat, id, 100, true);
                row.status = status;
                archive.insert_message(&row, None).unwrap();
            }
            let mut other_row = message(other, "other", 100, true);
            other_row.status = Delivery::Sent;
            archive.insert_message(&other_row, None).unwrap();
            assert_eq!(
                archive.advance_statuses(chat, 200, receipt, 300).unwrap(),
                ["sent"]
            );
            for (id, expected) in [("pending", Delivery::Pending), ("failed", Delivery::Failed)] {
                let row = archive.message(chat, id).unwrap().unwrap();
                assert_eq!(row.status, expected);
                assert_eq!(row.delivered_at, None);
                assert_eq!(row.read_at, None);
            }
            assert_eq!(
                archive.message(chat, "sent").unwrap().unwrap().status,
                receipt
            );
            assert_eq!(
                archive.message(other, "other").unwrap().unwrap().status,
                Delivery::Sent
            );
            assert!(
                archive
                    .advance_statuses(chat, 200, Delivery::Delivered, 400)
                    .unwrap()
                    .is_empty()
            );
        }
    }

    #[test]
    fn paging_walks_backwards_in_time() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "A").expect("chat");
        for index in 0..10 {
            archive
                .insert_message(
                    &message(chat, &format!("m{index}"), 100 + index, false),
                    None,
                )
                .expect("insert");
        }
        let newest = archive.messages(chat, None, 3).expect("messages");
        assert_eq!(
            newest.iter().map(|m| m.timestamp).collect::<Vec<_>>(),
            vec![107, 108, 109]
        );
        let older = archive
            .messages(chat, Some((107, "m7")), 3)
            .expect("messages");
        assert_eq!(
            older.iter().map(|m| m.timestamp).collect::<Vec<_>>(),
            vec![104, 105, 106]
        );
    }

    #[test]
    fn history_fidelity_pages_and_receipts_follow_phone_order() {
        let archive = Archive::in_memory().unwrap();
        let chat = "fixture@s.whatsapp.net";
        archive.ensure_chat(chat, "Fixture").unwrap();
        // Initial insertion order is deliberately different. Replay repairs it
        // in place, without deleting rows or changing their local row ids.
        for (id, order) in [("third", 3), ("first", 1), ("second", 2)] {
            let mut row = message(chat, id, 100, false);
            archive.insert_message(&row, None).unwrap();
            row.history_order = Some(order);
            archive.insert_message(&row, None).unwrap();
            row.history_order = None;
            archive.insert_message(&row, None).unwrap();
            assert_eq!(
                archive.message(chat, id).unwrap().unwrap().history_order,
                Some(order)
            );
        }
        archive
            .insert_message(&message(chat, "live", 100, false), None)
            .unwrap();
        let ids = |rows: Vec<Message>| rows.into_iter().map(|m| m.id).collect::<Vec<_>>();
        assert_eq!(
            ids(archive.messages(chat, None, 2).unwrap()),
            ["third", "live"]
        );
        assert_eq!(
            ids(archive.messages(chat, Some((100, "third")), 2).unwrap()),
            ["first", "second"]
        );
        assert_eq!(
            ids(archive
                .messages_range(chat, 100, (100, "third"), 10)
                .unwrap()),
            ["first", "second"]
        );
        assert_eq!(archive.oldest(chat).unwrap().unwrap().id, "first");
        assert_eq!(
            ids(archive
                .search_chat_messages(chat, "", Some(0), Some(200), 10)
                .unwrap()),
            ["live", "third", "second", "first"]
        );
        archive.set_unread(chat, 4).unwrap();
        archive.mark_read_to(chat, "second").unwrap();
        assert_eq!(archive.chat(chat).unwrap().unwrap().unread, 2);
    }

    #[test]
    fn a_sent_message_restamped_with_the_server_time_sorts_before_a_later_reply() {
        let archive = Archive::in_memory().unwrap();
        let chat = "fixture@s.whatsapp.net";
        archive.ensure_chat(chat, "Fixture").unwrap();
        // Our clock was ahead: the message was stamped 200, the reply came at 150.
        archive
            .insert_message(&message(chat, "mine", 200, true), None)
            .unwrap();
        archive
            .insert_message(&message(chat, "reply", 150, false), None)
            .unwrap();
        let ids = |rows: Vec<Message>| rows.into_iter().map(|m| m.id).collect::<Vec<_>>();
        assert_eq!(
            ids(archive.messages(chat, None, 10).unwrap()),
            ["reply", "mine"]
        );
        assert!(archive.restamp_sent(chat, "mine", 140).unwrap());
        assert!(!archive.restamp_sent(chat, "mine", 140).unwrap());
        // The chat's activity came from our message and now follows the reply.
        assert_eq!(archive.chat(chat).unwrap().unwrap().last_activity, 150);
        // Only our own messages are restamped.
        assert!(!archive.restamp_sent(chat, "reply", 100).unwrap());
        assert_eq!(
            archive.message(chat, "reply").unwrap().unwrap().timestamp,
            150
        );
        assert_eq!(
            ids(archive.messages(chat, None, 10).unwrap()),
            ["mine", "reply"]
        );
    }

    #[test]
    fn paging_keeps_every_message_of_a_second() {
        // Cover messages sharing one timestamp across page boundaries.
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "A").expect("chat");
        archive
            .insert_message(&message(chat, "before", 99, false), None)
            .expect("insert");
        for index in 0..5 {
            archive
                .insert_message(&message(chat, &format!("a{index}"), 100, false), None)
                .expect("insert");
        }
        let first = archive.messages(chat, None, 3).expect("messages");
        assert_eq!(
            first.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["a2", "a3", "a4"]
        );
        let oldest = &first[0];
        let second = archive
            .messages(chat, Some((oldest.timestamp, &oldest.id)), 3)
            .expect("messages");
        assert_eq!(
            second.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["before", "a0", "a1"],
            "the rest of the second comes next, not the message before it alone"
        );
        let range = archive
            .messages_range(chat, 100, (100, "a2"), 10)
            .expect("range");
        assert_eq!(
            range.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["a0", "a1"]
        );
    }

    #[test]
    fn ranges_and_deletion() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "A").expect("chat");
        for index in 0..6 {
            archive
                .insert_message(
                    &message(chat, &format!("m{index}"), 100 + index, false),
                    None,
                )
                .expect("insert");
        }
        let range = archive
            .messages_range(chat, 102, (105, "m5"), 10)
            .expect("range");
        assert_eq!(
            range.iter().map(|m| m.timestamp).collect::<Vec<_>>(),
            vec![102, 103, 104]
        );
        assert!(archive.delete_message(chat, "m3").expect("delete"));
        assert!(!archive.delete_message(chat, "m3").expect("delete"));
        assert!(archive.message(chat, "m3").expect("read").is_none());
        archive
            .insert_message(&message(chat, "m3", 103, false), None)
            .unwrap();
        assert!(
            archive.message(chat, "m3").unwrap().is_none(),
            "replay stays deleted"
        );
        archive.delete_message(chat, "not-yet-synced").unwrap();
        archive
            .insert_message(&message(chat, "not-yet-synced", 90, false), None)
            .unwrap();
        assert!(archive.message(chat, "not-yet-synced").unwrap().is_none());
        archive.put_lid("9", "1").unwrap();
        archive.delete_message("9@lid", "lid-deleted").unwrap();
        archive.put_lid("9", "1").unwrap();
        assert!(archive.message_removed(chat, "lid-deleted").unwrap());
        archive.clear().unwrap();
        assert!(!archive.message_removed(chat, "m3").unwrap());
    }

    #[test]
    /// A failed SQL deletion must roll back its replay barrier as well as the row.
    fn individual_deletion_rolls_back_on_storage_failure() {
        let archive = Archive::in_memory().unwrap();
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "Fixture").unwrap();
        let aliases = [chat.to_owned(), "9@lid".to_owned()];
        for alias in &aliases {
            archive
                .insert_message(&message(alias, "kept", 100, true), None)
                .unwrap();
            archive
                .queue_message_removal("fixture-account", alias, "kept")
                .unwrap();
        }
        archive.connection.execute_batch("CREATE TRIGGER refuse_delete BEFORE DELETE ON messages WHEN OLD.chat = '9@lid' BEGIN SELECT RAISE(ABORT, 'fixture failure'); END;").unwrap();
        assert!(archive.delete_message_aliases(&aliases, "kept").is_err());
        for alias in &aliases {
            assert!(archive.message(alias, "kept").unwrap().is_some());
            assert!(!archive.message_removed(alias, "kept").unwrap());
        }
        assert_eq!(
            archive
                .pending_message_removals("fixture-account")
                .unwrap()
                .len(),
            2
        );
    }

    /// Mapping removes an existing canonical copy and rolls back on storage failure.
    #[test]
    fn privacy_mapping_reconciles_deleted_messages_atomically() {
        let archive = Archive::in_memory().unwrap();
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "Fixture").unwrap();
        archive
            .insert_message(&message(chat, "removed", 100, false), None)
            .unwrap();
        archive
            .insert_message(&message(chat, "kept", 200, false), None)
            .unwrap();
        archive.delete_message("9@lid", "removed").unwrap();
        archive.connection.execute_batch(
            "INSERT INTO group_receipts (chat, id, recipient, expected) VALUES ('1-1@g.us', 'fixture', '9@lid', 1);
             INSERT INTO favorites (chat, jid, position) VALUES ('9@lid', '9@lid', 0);
             INSERT INTO favorite_changes (chat, favorite) VALUES ('9@lid', 1);"
        ).unwrap();
        let identity = |table: &str, column: &str| {
            archive
                .connection
                .query_row(&format!("SELECT {column} FROM {table}"), [], |row| {
                    row.get::<_, String>(0)
                })
                .unwrap()
        };
        archive.connection.execute_batch("CREATE TRIGGER refuse_delete BEFORE DELETE ON messages BEGIN SELECT RAISE(ABORT, 'fixture failure'); END;").unwrap();
        assert!(archive.put_lid("9", "1").is_err());
        assert!(archive.lids().unwrap().is_empty());
        assert!(!archive.message_removed(chat, "removed").unwrap());
        assert!(archive.message(chat, "removed").unwrap().is_some());
        assert_eq!(identity("group_receipts", "recipient"), "9@lid");
        assert_eq!(identity("favorites", "chat"), "9@lid");
        assert_eq!(identity("favorite_changes", "chat"), "9@lid");
        archive
            .connection
            .execute_batch("DROP TRIGGER refuse_delete")
            .unwrap();
        assert!(archive.put_lid("9", "1").unwrap());
        assert!(archive.message_removed(chat, "removed").unwrap());
        assert!(archive.message(chat, "removed").unwrap().is_none());
        assert!(archive.message(chat, "kept").unwrap().is_some());
        assert_eq!(identity("group_receipts", "recipient"), chat);
        assert_eq!(identity("favorites", "chat"), chat);
        assert_eq!(identity("favorite_changes", "chat"), chat);
    }

    /// Interrupted requests persist independently of acceptance and clear on unlink.
    #[test]
    fn pending_message_deletion_survives_restart() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("fixture.db");
        let key = [37; 32];
        let chat = "1-1@g.us";
        {
            let archive = Archive::open_with_key(&path, &key).unwrap();
            archive.ensure_chat(chat, "Fixture").unwrap();
            archive
                .insert_message(&message(chat, "own", 100, true), None)
                .unwrap();
            archive
                .queue_message_removal("fixture-account", chat, "own")
                .unwrap();
        }
        let archive = Archive::open_with_key(&path, &key).unwrap();
        assert!(
            archive
                .pending_message_removals("another-account")
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            archive.pending_message_removals("fixture-account").unwrap(),
            [(chat.into(), "own".into())]
        );
        assert!(archive.message(chat, "own").unwrap().is_some());
        archive.delete_message(chat, "own").unwrap();
        assert!(
            archive
                .pending_message_removals("fixture-account")
                .unwrap()
                .is_empty()
        );
        archive
            .queue_message_removal("fixture-account", chat, "kept")
            .unwrap();
        archive.clear().unwrap();
        assert!(
            archive
                .pending_message_removals("fixture-account")
                .unwrap()
                .is_empty()
        );
    }

    /// Failed unlink cleanup cannot make old requests recoverable by another account.
    #[test]
    fn pending_deletions_remain_owned_after_cleanup_failure() {
        let archive = Archive::in_memory().unwrap();
        let chat = "1-1@g.us";
        archive.ensure_chat(chat, "Fixture").unwrap();
        archive
            .insert_message(&message(chat, "own", 100, true), None)
            .unwrap();
        archive
            .queue_message_removal("old-account", chat, "own")
            .unwrap();
        archive.connection.execute_batch("CREATE TRIGGER refuse_delete BEFORE DELETE ON messages BEGIN SELECT RAISE(ABORT, 'fixture failure'); END;").unwrap();
        assert!(archive.clear().is_err());
        assert_eq!(
            archive
                .pending_message_removals("old-account")
                .unwrap()
                .len(),
            1
        );
        assert!(
            archive
                .pending_message_removals("new-account")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    /// The encrypted archive retains only the deleted message's replay barrier.
    fn individual_deletion_survives_restart() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("fixture.db");
        let key = [37; 32];
        let chat = "1-1@g.us";
        {
            let archive = Archive::open_with_key(&path, &key).unwrap();
            archive.ensure_chat(chat, "Fixture").unwrap();
            archive
                .insert_message(&message(chat, "own", 100, true), None)
                .unwrap();
            archive.delete_message(chat, "own").unwrap();
        }
        let archive = Archive::open_with_key(&path, &key).unwrap();
        archive
            .insert_message(&message(chat, "own", 100, true), None)
            .unwrap();
        archive
            .insert_message(&message(chat, "kept", 100, true), None)
            .unwrap();
        assert!(archive.message(chat, "own").unwrap().is_none());
        assert!(archive.message(chat, "kept").unwrap().is_some());
    }

    #[test]
    fn reactions_replace_per_sender() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "A").expect("chat");
        archive
            .insert_message(&message(chat, "m1", 100, false), None)
            .expect("insert");
        archive
            .set_reaction(chat, "m1", chat, false, "👍")
            .expect("react");
        let updated = archive
            .set_reaction(chat, "m1", chat, false, "❤️")
            .expect("react")
            .expect("exists");
        assert_eq!(updated.reactions.len(), 1);
        assert_eq!(updated.reactions[0].emoji, "❤️");
        let removed = archive
            .set_reaction(chat, "m1", chat, false, "")
            .expect("react")
            .expect("exists");
        assert!(removed.reactions.is_empty());
    }

    #[test]
    fn a_history_replay_keeps_another_senders_custom_reaction() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "A").expect("chat");
        archive
            .insert_message(&message(chat, "m1", 100, false), None)
            .expect("insert");
        archive
            .set_reaction(chat, "m1", "2@s.whatsapp.net", false, "🏆")
            .expect("react");
        archive
            .insert_message(&message(chat, "m1", 100, false), None)
            .expect("replay");
        let stored = archive.message(chat, "m1").expect("read").expect("exists");
        assert_eq!(stored.reactions.len(), 1);
        assert_eq!(stored.reactions[0].emoji, "🏆");
        assert!(!stored.reactions[0].from_me);
    }

    #[test]
    fn a_history_snapshot_replaces_the_reaction_list() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "A").expect("chat");
        archive
            .insert_message(&message(chat, "m1", 100, false), None)
            .expect("insert");
        archive
            .set_reaction(chat, "m1", "2@s.whatsapp.net", false, "👍")
            .expect("react");
        archive
            .set_reaction(chat, "m1", "3@s.whatsapp.net", false, "❤️")
            .expect("react");
        let mut replay = message(chat, "m1", 100, false);
        replay.reactions = vec![crate::model::Reaction {
            sender: "3@s.whatsapp.net".into(),
            from_me: false,
            emoji: "🎉".into(),
        }];
        archive.insert_message(&replay, None).expect("replay");
        let stored = archive.message(chat, "m1").expect("read").expect("exists");
        assert_eq!(stored.reactions.len(), 1);
        assert_eq!(stored.reactions[0].sender, "3@s.whatsapp.net");
        assert_eq!(stored.reactions[0].emoji, "🎉");
    }

    #[test]
    fn unread_counts_and_incoming_ids_track_the_other_side() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "A").expect("chat");
        archive
            .insert_message(&message(chat, "m1", 100, false), None)
            .expect("insert");
        archive.bump_unread(chat).expect("bump");
        archive
            .insert_message(&message(chat, "mine", 150, true), None)
            .expect("insert");
        archive
            .insert_message(&message(chat, "m2", 200, false), None)
            .expect("insert");
        archive.bump_unread(chat).expect("bump");
        assert_eq!(archive.chat(chat).expect("chat").expect("exists").unread, 2);
        let ids: Vec<String> = archive
            .unread_incoming(chat, 2)
            .expect("ids")
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(ids, vec!["m2", "m1"]);
        archive.mark_read(chat).expect("read");
        assert_eq!(archive.chat(chat).expect("chat").expect("exists").unread, 0);
    }

    /// The local rows ZapFast invents (call entries, disappearing-timer
    /// notices) have no counterpart on the phone: a receipt for their id would
    /// name a message the phone never sent, and a history anchor for one would
    /// ask for something it does not hold.
    #[test]
    fn synthetic_rows_stay_out_of_receipts_and_history_anchors() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "A").expect("chat");
        let call = format!("{}1", crate::model::CALL_ENTRY_PREFIX);
        let notice = format!("{}1", crate::model::TIMER_NOTICE_PREFIX);
        for (id, at) in [(call.as_str(), 40), (notice.as_str(), 50)] {
            archive
                .insert_message(&message(chat, id, at, false), None)
                .expect("insert");
        }
        archive
            .insert_message(&message(chat, "m1", 100, false), None)
            .expect("insert");
        archive
            .insert_message(&message(chat, "m2", 200, false), None)
            .expect("insert");
        assert_eq!(
            archive.oldest(chat).expect("oldest").expect("row").id,
            "m1",
            "the phone-history anchor is a real message"
        );
        let ids: Vec<String> = archive
            .unread_incoming(chat, 10)
            .expect("ids")
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(ids, vec!["m2", "m1"], "receipts name only real messages");
    }

    #[test]
    fn marked_unread_stays_a_dot_until_read_or_a_real_count() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "A").expect("chat");
        archive.set_marked_unread(chat, true).expect("mark");
        let row = archive.chat(chat).expect("chat").expect("exists");
        assert!(row.marked_unread);
        assert_eq!(row.unread, 0);
        assert!(row.looks_unread());
        // A zero snapshot from the phone must not clear the local reminder.
        archive.set_unread(chat, 0).expect("keep");
        assert!(
            archive
                .chat(chat)
                .expect("chat")
                .expect("exists")
                .marked_unread,
            "a zero snapshot must not clear the local reminder"
        );
        // A real count takes over, and the dot goes away.
        archive.bump_unread(chat).expect("bump");
        let row = archive.chat(chat).expect("chat").expect("exists");
        assert_eq!(row.unread, 1);
        assert!(!row.marked_unread);
        archive.set_marked_unread(chat, true).expect("mark again");
        archive.set_unread(chat, 4).expect("count");
        let row = archive.chat(chat).expect("chat").expect("exists");
        assert_eq!(row.unread, 4);
        assert!(!row.marked_unread, "a counted chat drops the empty dot");
        // Reading clears both.
        archive
            .set_marked_unread(chat, true)
            .expect("mark once more");
        archive.mark_read(chat).expect("read");
        let row = archive.chat(chat).expect("chat").expect("exists");
        assert_eq!(row.unread, 0);
        assert!(!row.marked_unread);
        assert!(!row.looks_unread());
        // Clearing a chat reads it, so the mark and its queued sync go too.
        assert!(archive.mark_unread(chat).expect("mark here"));
        assert_eq!(archive.pending_unreads().expect("queue").len(), 1);
        archive.clear_chat(chat).expect("clear");
        let row = archive.chat(chat).expect("chat").expect("exists");
        assert!(!row.marked_unread);
        assert!(archive.pending_unreads().expect("queue").is_empty());
    }

    #[test]
    fn read_positions_and_pending_sync_survive_reopening_the_archive() {
        let dir = std::env::temp_dir().join(format!("zapfast-read-test-{}", std::process::id()));
        let path = dir.join("archive.db");
        let _ = std::fs::remove_dir_all(&dir);
        let chat = "1@s.whatsapp.net";
        {
            let archive = Archive::open_with_key(&path, &[7; 32]).unwrap();
            archive.ensure_chat(chat, "A").unwrap();
            archive
                .insert_message(&message(chat, "a", 100, false), None)
                .unwrap();
            archive.bump_unread(chat).unwrap();
            archive.mark_read(chat).unwrap();
            archive.queue_read_sync(chat).unwrap();
        }
        {
            let archive = Archive::open_with_key(&path, &[7; 32]).unwrap();
            assert_eq!(archive.read_through(chat).unwrap(), Some(100));
            assert_eq!(archive.pending_reads().unwrap(), vec![(chat.into(), 100)]);
            archive
                .insert_message(&message(chat, "b", 200, false), None)
                .unwrap();
            archive.bump_unread(chat).unwrap();
            archive.mark_read(chat).unwrap();
            archive.queue_read_sync(chat).unwrap();
            archive.finish_read_sync(chat, 100).unwrap();
            assert_eq!(
                archive.pending_reads().unwrap(),
                vec![(chat.into(), 200)],
                "an old completion must not lose the next read"
            );
            archive.finish_read_sync(chat, 200).unwrap();
            assert!(archive.pending_reads().unwrap().is_empty());
            archive.clear().unwrap();
            assert!(archive.read_through(chat).unwrap().is_none());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A statement that succeeds without changing a row cannot confirm either media path.
    #[test]
    fn media_path_updates_must_actually_write_the_row() {
        let archive = Archive::in_memory().unwrap();
        let chat = "fixture@s.whatsapp.net";
        archive.ensure_chat(chat, "Fixture").unwrap();
        let mut picture = message(chat, "picture", 100, false);
        picture.content = Content::Image {
            caption: None,
            motion: Some(crate::model::Motion::default()),
            media: crate::model::Media {
                mime: "image/jpeg".into(),
                size: 7,
                width: None,
                height: None,
                album: None,
                path: None,
                state: Default::default(),
            },
        };
        archive.insert_message(&picture, None).unwrap();
        archive.connection.execute_batch("CREATE TRIGGER ignore_media_paths BEFORE UPDATE OF content ON messages BEGIN SELECT RAISE(IGNORE); END;").unwrap();
        let path = Path::new("synthetic/download.jpg");
        assert!(
            archive
                .put_media_path_at(chat, "picture", None, Some(path))
                .unwrap()
                .is_none()
        );
        assert!(
            !archive
                .put_motion_path(chat, "picture", Some(path))
                .unwrap()
        );
        assert_eq!(
            archive.message(chat, "picture").unwrap().unwrap().content,
            picture.content
        );
        archive
            .connection
            .execute_batch("DROP TRIGGER ignore_media_paths")
            .unwrap();
        assert!(
            archive
                .put_media_path_at(chat, "picture", None, Some(path))
                .unwrap()
                .is_some()
        );
        assert!(
            archive
                .put_motion_path(chat, "picture", Some(path))
                .unwrap()
        );
    }

    /// Checks that persisting a downloaded path updates the attachment content stored in the archive.
    #[test]
    fn media_paths_are_written_into_the_content() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "A").expect("chat");
        let mut picture = message(chat, "p1", 100, false);
        picture.content = Content::Image {
            motion: None,
            caption: None,
            media: crate::model::Media {
                mime: "image/jpeg".into(),
                size: 10,
                width: None,
                height: None,
                album: None,
                path: None,
                state: Default::default(),
            },
        };
        archive.insert_message(&picture, None).expect("insert");
        let updated = archive
            .set_media_path(chat, "p1", Path::new("/tmp/p1.jpg"))
            .expect("set")
            .expect("exists");
        assert_eq!(
            updated.content.media().and_then(|media| media.path.clone()),
            Some(std::path::PathBuf::from("/tmp/p1.jpg"))
        );
        let reread = archive.message(chat, "p1").expect("read").expect("exists");
        assert_eq!(reread.content, updated.content);
    }

    /// What `unread_mention` returned when it read every message in the
    /// window.
    fn unread_mention_by_reading(
        archive: &Archive,
        chat: &str,
        unread: u32,
        ours: &[&str],
    ) -> Option<String> {
        let mut statement = archive
            .connection
            .prepare(
                "SELECT id, mentions FROM messages WHERE chat = ?1 AND from_me = 0
                 AND id NOT LIKE 'zapfast-timer-%'
                 ORDER BY timestamp DESC, COALESCE(history_order, 9223372036854775807) DESC,
                          rowid DESC
                 LIMIT ?2",
            )
            .unwrap();
        let rows = statement
            .query_map(params![chat, unread], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .unwrap();
        let mut oldest = None;
        for row in rows {
            let (id, mentions) = row.unwrap();
            let mentions: Vec<crate::model::MentionRef> =
                serde_json::from_str(&mentions).unwrap_or_default();
            if mentions
                .iter()
                .any(|mention| crate::mentions::names_us(mention, ours))
            {
                oldest = Some(id);
            }
        }
        oldest
    }

    /// The indexed lookup agrees with reading every unread message, with many
    /// messages to a second, history order, our own messages and timer
    /// notices mixed in.
    #[test]
    fn the_indexed_unread_mention_matches_reading_every_message() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1-3@g.us";
        archive.ensure_chat(chat, "Club").expect("chat");
        let me = "15550001111@s.whatsapp.net";
        let ours = [me];
        let ping = crate::model::MentionRef {
            user: "15550001111".into(),
            id: me.into(),
        };
        let other = crate::model::MentionRef {
            user: "15550002222".into(),
            id: "15550002222@s.whatsapp.net".into(),
        };
        let mut state = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = |below: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % below
        };
        let count = 400;
        for n in 0..count {
            let id = if next(25) == 0 {
                format!("zapfast-timer-{n}")
            } else {
                format!("m{n}")
            };
            let mut row = message(chat, &id, 1_000 + next(80) as i64, next(5) == 0);
            row.mentions = match next(6) {
                0 => vec![ping.clone()],
                1 => vec![other.clone()],
                _ => Vec::new(),
            };
            row.history_order = (next(3) == 0).then(|| next(1_000) as i64);
            archive.insert_message(&row, None).expect("insert");
        }
        let mut found = 0;
        for unread in 0..=count + 5 {
            let indexed = archive.unread_mention(chat, unread, &ours).unwrap();
            assert_eq!(
                indexed,
                unread_mention_by_reading(&archive, chat, unread, &ours),
                "{unread} unread"
            );
            found += usize::from(indexed.is_some());
        }
        assert!(found > 300, "the mentions were found: {found}");
    }

    /// Counting out the unread window reads the index alone.
    #[test]
    fn the_unread_window_is_counted_on_the_index() {
        let archive = Archive::in_memory().expect("opens");
        for query in [UNREAD_WINDOW_START, UNREAD_NEWER_THAN] {
            let plan: Vec<String> = archive
                .connection
                .prepare(&format!("EXPLAIN QUERY PLAN {query}"))
                .unwrap()
                .query_map(params!["1-3@g.us", 5], |row| row.get(3))
                .unwrap()
                .collect::<Result<_>>()
                .unwrap();
            assert!(
                plan.iter()
                    .any(|step| step.contains("COVERING INDEX messages_incoming")),
                "{query}: {plan:?}"
            );
        }
    }

    #[test]
    fn the_oldest_unread_mention_of_us_is_found() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1-2@g.us";
        archive.ensure_chat(chat, "Club").expect("chat");
        let me = "15550001111@s.whatsapp.net";
        let mention = |user: &str, id: &str| crate::model::MentionRef {
            user: user.into(),
            id: id.into(),
        };
        let rows = [
            ("old", 100, vec![mention("15550001111", me)]),
            ("first", 200, vec![mention("15550001111", me)]),
            (
                "other",
                300,
                vec![mention("15550002222", "x@s.whatsapp.net")],
            ),
            ("lid", 400, vec![mention("98765", "98765@lid")]),
            ("plain", 500, Vec::new()),
        ];
        for (id, timestamp, mentions) in rows {
            let mut row = message(chat, id, timestamp, false);
            row.mentions = mentions;
            archive.insert_message(&row, None).expect("insert");
        }
        let mut own = message(chat, "mine", 600, true);
        own.mentions = vec![mention("15550001111", me)];
        archive.insert_message(&own, None).expect("insert");
        let ours = [me, "98765@lid"];
        assert_eq!(archive.unread_mention(chat, 0, &ours).unwrap(), None);
        assert_eq!(archive.unread_mention(chat, 1, &ours).unwrap(), None);
        assert_eq!(
            archive.unread_mention(chat, 2, &ours).unwrap().as_deref(),
            Some("lid")
        );
        assert_eq!(
            archive.unread_mention(chat, 4, &ours).unwrap().as_deref(),
            Some("first"),
            "the oldest unread one, not one already read"
        );
        assert_eq!(archive.unread_mention(chat, 4, &[]).unwrap(), None);
    }

    #[test]
    fn raw_bytes_survive_a_replay_without_them() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "A").expect("chat");
        archive
            .insert_message(&message(chat, "m1", 100, false), Some(&[1, 2, 3]))
            .expect("insert");
        archive
            .insert_message(&message(chat, "m1", 100, false), None)
            .expect("insert");
        assert_eq!(archive.raw(chat, "m1").expect("raw"), Some(vec![1, 2, 3]));
    }

    #[test]
    fn a_privacy_id_merge_keeps_a_download_and_a_deletion_from_either_copy() {
        let archive = Archive::in_memory().unwrap();
        let (phone, lid) = ("1@s.whatsapp.net", "9@lid");
        let photo = || Content::Image {
            motion: None,
            caption: None,
            media: crate::model::Media {
                mime: "image/jpeg".into(),
                size: 10,
                width: None,
                height: None,
                album: None,
                path: None,
                state: Default::default(),
            },
        };
        archive.ensure_chat(phone, "Fixture").unwrap();
        archive.ensure_chat(lid, "Fixture").unwrap();
        for chat in [phone, lid] {
            for (id, content) in [("photo", photo()), ("gone", Content::text("Hello fixture"))] {
                let row = Message {
                    content,
                    ..message(chat, id, 100, false)
                };
                archive.insert_message(&row, None).unwrap();
            }
        }
        archive
            .set_media_path(lid, "photo", Path::new("C:/fixture/lid.jpg"))
            .unwrap();
        archive
            .set_content(lid, "gone", &Content::Revoked, false)
            .unwrap();

        archive.put_lid("9", "1").unwrap();

        let photo = archive.message(phone, "photo").unwrap().unwrap();
        assert_eq!(
            photo
                .content
                .media()
                .and_then(|media| media.path.as_deref()),
            Some(Path::new("C:/fixture/lid.jpg"))
        );
        assert_eq!(
            archive.message(phone, "gone").unwrap().unwrap().content,
            Content::Revoked
        );
    }
    /// A privacy-id chat and its phone-number chat, each holding message
    /// `m` from that person, with `edit` applied to each copy.
    fn both_copies(edit: impl Fn(&mut Message, &str)) -> Archive {
        let archive = Archive::in_memory().unwrap();
        for chat in ["1@s.whatsapp.net", "9@lid"] {
            archive.ensure_chat(chat, "Fixture").unwrap();
            let mut row = message(chat, "m", 100, false);
            edit(&mut row, chat);
            archive.insert_message(&row, None).unwrap();
        }
        archive
    }

    fn reacted(sender: &str, emoji: &str) -> crate::model::Reaction {
        crate::model::Reaction {
            sender: sender.into(),
            from_me: false,
            emoji: emoji.into(),
        }
    }

    #[test]
    fn a_privacy_id_merge_keeps_one_reaction_per_person() {
        let archive = both_copies(|row, chat| {
            row.reactions = vec![reacted(chat, if chat == "9@lid" { "B" } else { "A" })];
        });
        archive.put_lid("9", "1").unwrap();
        assert_eq!(
            archive
                .message("1@s.whatsapp.net", "m")
                .unwrap()
                .unwrap()
                .reactions,
            [reacted("1@s.whatsapp.net", "A")]
        );
    }

    /// The phone-number copy saw a reaction removed that the privacy-id
    /// copy still holds; the merge keeps the copy it keeps.
    #[test]
    fn a_privacy_id_merge_does_not_bring_back_a_removed_reaction() {
        let archive = both_copies(|row, chat| {
            row.reactions = vec![reacted("5@s.whatsapp.net", "A")];
            if chat == "9@lid" {
                row.reactions.push(reacted("6@s.whatsapp.net", "X"));
            }
        });
        archive.put_lid("9", "1").unwrap();
        assert_eq!(
            archive
                .message("1@s.whatsapp.net", "m")
                .unwrap()
                .unwrap()
                .reactions,
            [reacted("5@s.whatsapp.net", "A")]
        );
    }

    /// A view-once message is final on a linked device: an older copy filed
    /// as a plain attachment does not replace it.
    #[test]
    fn a_privacy_id_merge_keeps_a_view_once_placeholder() {
        let once = Content::PhoneOnly {
            view_once: true,
            live_location: false,
            once: None,
        };
        let archive = both_copies(|row, chat| {
            row.content = if chat == "9@lid" {
                Content::Image {
                    motion: None,
                    caption: None,
                    media: crate::model::Media {
                        mime: "image/jpeg".into(),
                        size: 10,
                        width: None,
                        height: None,
                        album: None,
                        path: None,
                        state: Default::default(),
                    },
                }
            } else {
                once.clone()
            };
        });
        archive.put_lid("9", "1").unwrap();
        assert_eq!(
            archive
                .message("1@s.whatsapp.net", "m")
                .unwrap()
                .unwrap()
                .content,
            once
        );
    }

    /// A merge reads only the copies it has something to settle on, and
    /// never their raw messages.
    #[test]
    fn a_merge_reads_only_the_copies_that_differ() {
        let archive = both_copies(|row, _| row.id = "same".into());
        for chat in ["1@s.whatsapp.net", "9@lid"] {
            let row = Message {
                content: Content::text(format!("copy in {chat}")),
                ..message(chat, "different", 100, false)
            };
            archive.insert_message(&row, Some(b"raw")).unwrap();
        }
        let copies = archive
            .duplicate_copies("9@lid", "1@s.whatsapp.net")
            .unwrap();
        assert_eq!(
            copies.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
            ["different"]
        );
    }

    /// A status keeps its seen state and its downloaded picture when the
    /// same post arrives again, and the 24-hour prune forgets it.
    #[test]
    fn statuses_keep_their_seen_state_and_downloaded_picture() {
        let archive = super::Archive::in_memory().expect("opens");
        let mut status = StatusUpdate {
            id: "status-1".into(),
            sender: "1@s.whatsapp.net".into(),
            sender_name: Some("Ada".into()),
            timestamp: 1_700_000_000,
            from_me: false,
            content: Content::Image {
                caption: None,
                media: crate::model::Media {
                    mime: "image/jpeg".into(),
                    size: 10,
                    width: Some(2),
                    height: Some(2),
                    album: None,
                    path: None,
                    state: Default::default(),
                },
                motion: None,
            },
            background: None,
            viewed: false,
            download_failed: false,
        };
        archive.put_status(&status).expect("stored");
        archive.mark_status_viewed("status-1").expect("viewed");
        if let Content::Image { media, .. } = &mut status.content {
            media.path = Some(std::path::PathBuf::from("/cache/status-1.jpg"));
        }
        archive.put_status(&status).expect("updated");
        // A redelivery without the picture must not drop the downloaded one.
        let mut again = status.clone();
        if let Content::Image { media, .. } = &mut again.content {
            media.path = None;
        }
        archive.put_status(&again).expect("redelivered");
        let stored = archive.status("status-1").expect("read").expect("there");
        assert!(stored.viewed, "seen state survives");
        assert_eq!(
            stored
                .content
                .media()
                .and_then(|media| media.path.as_deref()),
            Some(std::path::Path::new("/cache/status-1.jpg"))
        );
        archive
            .prune_statuses(stored.timestamp + 1)
            .expect("pruned");
        assert!(archive.status("status-1").expect("read").is_none());
    }

    /// A video status keeps its downloaded clip the way a picture keeps its
    /// file: storing the path files it, and a redelivery keeps it.
    #[test]
    fn a_video_status_keeps_its_downloaded_clip() {
        let archive = super::Archive::in_memory().expect("opens");
        let status = StatusUpdate {
            id: "status-video".into(),
            sender: "1@s.whatsapp.net".into(),
            sender_name: None,
            timestamp: 1_700_000_000,
            from_me: false,
            content: Content::Video {
                caption: Some("cheers".into()),
                media: crate::model::Media {
                    mime: "video/mp4".into(),
                    size: 10,
                    width: None,
                    height: None,
                    album: None,
                    path: None,
                    state: Default::default(),
                },
                seconds: Some(12),
                gif: false,
                note: false,
            },
            background: None,
            viewed: false,
            download_failed: false,
        };
        archive.put_status(&status).expect("stored");
        let clip = std::path::Path::new("/cache/status-video.mp4");
        archive
            .set_status_media_path("status-video", clip)
            .expect("filed");
        archive.put_status(&status).expect("redelivered");
        let stored = archive
            .status("status-video")
            .expect("read")
            .expect("there");
        assert_eq!(
            stored
                .content
                .media()
                .and_then(|media| media.path.as_deref()),
            Some(clip)
        );
    }

    /// Unlinking clears statuses with the rest of the archive, so the next
    /// number linked into the slot never sees the last one's posts.
    #[test]
    fn clearing_the_archive_forgets_statuses() {
        let archive = super::Archive::in_memory().expect("opens");
        archive
            .put_status(&StatusUpdate {
                id: "status-1".into(),
                sender: "1@s.whatsapp.net".into(),
                sender_name: None,
                timestamp: 1_700_000_000,
                from_me: false,
                content: Content::text("hello"),
                background: None,
                viewed: false,
                download_failed: false,
            })
            .expect("stored");
        archive.clear().expect("cleared");
        assert!(archive.statuses().expect("read").is_empty());
    }

    /// A status filed under a privacy id joins the phone-number poster once
    /// the mapping is learned.
    #[test]
    fn learning_a_lid_mapping_moves_statuses_to_the_phone_number() {
        let archive = super::Archive::in_memory().expect("opens");
        archive
            .put_status(&StatusUpdate {
                id: "status-1".into(),
                sender: "42@lid".into(),
                sender_name: None,
                timestamp: 1_700_000_000,
                from_me: false,
                content: Content::text("hello"),
                background: None,
                viewed: false,
                download_failed: false,
            })
            .expect("stored");
        archive.put_lid("42", "15550000001").expect("mapped");
        let sender = archive.statuses().expect("read")[0].sender.clone();
        assert_eq!(sender, "15550000001@s.whatsapp.net");
    }

    #[test]
    fn clearing_a_chat_blocks_same_second_and_lagging_clock_replays_and_allows_later_pins() {
        let chat = "1-2@g.us";
        // 1. Replay must fail even when local clock is behind or in the same second.
        for clock_now in [240, 250] {
            for kept in [None, Some("newer"), Some("starred")] {
                let _clock = crate::util::fixed_clock::set(crate::util::fixed_clock::Clock {
                    now: clock_now,
                    zone: jiff::tz::TimeZone::UTC,
                    twelve_hour: false,
                });
                let archive = Archive::in_memory().unwrap();
                archive.ensure_chat(chat, "Fixture").unwrap();
                let mut messages = vec![("old", 100)];
                messages.extend(kept.map(|id| (id, if id == "newer" { 300 } else { 90 })));
                for (id, at) in messages {
                    archive
                        .insert_message(&message(chat, id, at, false), None)
                        .unwrap();
                }
                archive.star(chat, "starred", 95).unwrap();
                archive.pin(chat, "old", 250, 9_000).unwrap();
                archive.clear_chat_through(chat, 200, false).unwrap();

                assert!(
                    !archive.pin(chat, "old", 250, 9_000).unwrap(),
                    "clock_now={clock_now}, kept={kept:?}: replay must not resurrect cleared pin"
                );
                assert!(archive.chat_pins(chat, 400).unwrap().is_empty());
            }
        }

        // 2. A later genuine pin in the group must still work even if our clock
        //    was ahead (or the clear synced late).
        let _clock = crate::util::fixed_clock::set(crate::util::fixed_clock::Clock {
            now: 1_000,
            zone: jiff::tz::TimeZone::UTC,
            twelve_hour: false,
        });
        let archive = Archive::in_memory().unwrap();
        archive.ensure_chat(chat, "Fixture").unwrap();
        archive
            .insert_message(&message(chat, "old", 100, false), None)
            .unwrap();
        archive.pin(chat, "old", 110, 9_000).unwrap();
        archive.clear_chat_through(chat, 200, false).unwrap();

        assert!(
            archive.pin(chat, "old", 910, 9_000).unwrap(),
            "a genuine later pin must not be rejected by a leading local clock"
        );
        assert_eq!(archive.chat_pins(chat, 950).unwrap().len(), 1);
    }
}

#[cfg(test)]
mod sticker_tests {
    use super::*;
    use crate::model::{Content, Delivery, Media, MediaState};

    /// Builds a synthetic archived sticker fixture for local-path preservation tests.
    fn sticker(chat: &str, id: &str, timestamp: i64, path: Option<&str>) -> Message {
        Message {
            id: id.into(),
            chat: chat.into(),
            sender: chat.into(),
            sender_name: None,
            from_me: true,
            timestamp,
            content: Content::Sticker {
                media: Media {
                    mime: "image/webp".into(),
                    size: 10,
                    width: Some(512),
                    height: Some(512),
                    album: None,
                    path: path.map(std::path::PathBuf::from),
                    state: MediaState::Idle,
                },
                animated: false,
                audio: None,
            },
            status: Delivery::None,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            history_order: None,
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        }
    }

    #[test]
    fn clearing_the_archive_forgets_stickers_and_pins() {
        let archive = Archive::in_memory().unwrap();
        archive
            .upsert_phone_sticker("aa", b"one", 100, 0.5)
            .unwrap();
        archive.pin("1@s.whatsapp.net", "m", 100, 9_000).unwrap();
        archive.clear().unwrap();
        assert!(archive.phone_stickers().unwrap().is_empty());
        assert!(
            archive
                .pinned_ids("1@s.whatsapp.net", 200)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn phone_stickers_keep_the_latest_use_and_their_file() {
        let archive = Archive::in_memory().expect("opens");
        archive
            .upsert_phone_sticker("aa", b"one", 100, 0.5)
            .expect("stored");
        archive
            .upsert_phone_sticker("bb", b"two", 300, 0.1)
            .expect("stored");
        // Older repeated use does not lower the last-used time.
        archive
            .upsert_phone_sticker("aa", b"one", 50, 0.9)
            .expect("stored");
        let list = archive.phone_stickers().expect("lists");
        assert_eq!(
            list.iter().map(|s| s.hash.as_str()).collect::<Vec<_>>(),
            ["bb", "aa"]
        );
        assert_eq!(list[1].last_used, 100);
        assert!(list.iter().all(|s| s.path.is_none()));
        archive
            .set_sticker_path("aa", Path::new("/tmp/aa.webp"))
            .expect("filed");
        let list = archive.phone_stickers().expect("lists");
        assert_eq!(list[1].path.as_deref(), Some(Path::new("/tmp/aa.webp")));
    }

    #[test]
    fn unfetched_stickers_are_listed_for_the_picker_and_fetched_ones_are_not() {
        let archive = Archive::in_memory().expect("opens");
        archive.ensure_chat("a@s.whatsapp.net", "A").expect("chat");
        archive
            .insert_message(&sticker("a@s.whatsapp.net", "s1", 10, None), Some(b"raw"))
            .expect("inserted");
        archive
            .insert_message(
                &sticker("a@s.whatsapp.net", "s2", 20, Some("/nowhere/s2.webp")),
                Some(b"raw"),
            )
            .expect("inserted");
        let missing = archive.stickers_without_file(10).expect("lists");
        assert_eq!(
            missing,
            vec![("a@s.whatsapp.net".to_owned(), "s1".to_owned())]
        );
        // Exclude missing local files.
        assert!(archive.recent_stickers(10, true).expect("lists").is_empty());
    }

    #[test]
    fn only_stickers_we_sent_are_recent() {
        let dir = tempfile::tempdir().expect("temp");
        let file = |name: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, b"webp").expect("writes");
            path.display().to_string()
        };
        let (sent, received) = (file("sent.webp"), file("received.webp"));
        let archive = Archive::in_memory().expect("opens");
        archive.ensure_chat("a@s.whatsapp.net", "A").expect("chat");
        archive
            .insert_message(&sticker("a@s.whatsapp.net", "s1", 10, Some(&sent)), None)
            .expect("inserted");
        let mut theirs = sticker("a@s.whatsapp.net", "s2", 20, Some(&received));
        theirs.from_me = false;
        archive.insert_message(&theirs, None).expect("inserted");
        let mut unfetched = sticker("a@s.whatsapp.net", "s3", 30, None);
        unfetched.from_me = false;
        archive
            .insert_message(&unfetched, Some(b"raw"))
            .expect("inserted");
        let recent: Vec<_> = archive
            .recent_stickers(10, true)
            .expect("lists")
            .into_iter()
            .map(|sticker| sticker.path.display().to_string())
            .collect();
        assert_eq!(recent, vec![sent], "a received sticker is not recent");
        assert!(
            archive.stickers_without_file(10).expect("lists").is_empty(),
            "a received sticker is not fetched for Recent"
        );
    }

    #[test]
    fn received_stickers_have_their_own_list() {
        let dir = tempfile::tempdir().expect("temp");
        let file = |name: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, b"webp").expect("writes");
            path.display().to_string()
        };
        let (sent, received) = (file("sent.webp"), file("received.webp"));
        let archive = Archive::in_memory().expect("opens");
        archive.ensure_chat("a@s.whatsapp.net", "A").expect("chat");
        archive
            .insert_message(&sticker("a@s.whatsapp.net", "s1", 10, Some(&sent)), None)
            .expect("inserted");
        let mut theirs = sticker("a@s.whatsapp.net", "s2", 20, Some(&received));
        theirs.from_me = false;
        archive.insert_message(&theirs, None).expect("inserted");
        let listed: Vec<_> = archive
            .recent_stickers(10, false)
            .expect("lists")
            .into_iter()
            .map(|sticker| sticker.path.display().to_string())
            .collect();
        assert_eq!(listed, vec![received]);
    }

    #[test]
    fn a_sticker_received_in_a_locked_chat_is_not_listed() {
        let dir = tempfile::tempdir().expect("temp");
        let file = |name: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, b"webp").expect("writes");
            path.display().to_string()
        };
        let (open, hidden) = (file("open.webp"), file("hidden.webp"));
        let archive = Archive::in_memory().expect("opens");
        for (chat, id, path) in [
            ("a@s.whatsapp.net", "s1", &open),
            ("b@s.whatsapp.net", "s2", &hidden),
        ] {
            archive.ensure_chat(chat, "A").expect("chat");
            let mut theirs = sticker(chat, id, 10, Some(path));
            theirs.from_me = false;
            archive.insert_message(&theirs, None).expect("inserted");
        }
        archive.set_locked("b@s.whatsapp.net", true).expect("locks");
        let listed: Vec<_> = archive
            .recent_stickers(10, false)
            .expect("lists")
            .into_iter()
            .map(|sticker| sticker.path.display().to_string())
            .collect();
        assert_eq!(listed, vec![open]);
    }
}

#[cfg(test)]
mod media_path_tests {
    use super::*;
    use crate::model::{Content, Delivery, Media, MediaState};

    /// Builds a synthetic archived picture fixture for local-path preservation tests.
    fn picture(id: &str) -> Message {
        Message {
            id: id.into(),
            chat: "a@s.whatsapp.net".into(),
            sender: "a@s.whatsapp.net".into(),
            sender_name: None,
            from_me: false,
            timestamp: 1,
            content: Content::Image {
                motion: None,
                media: Media {
                    mime: "image/jpeg".into(),
                    size: 10,
                    width: None,
                    height: None,
                    album: None,
                    path: None,
                    state: MediaState::Idle,
                },
                caption: None,
            },
            status: Delivery::None,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            history_order: None,
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        }
    }

    /// A recorded path whose file is gone is not a downloaded attachment: the
    /// viewer would draw a dead frame and offer Save and Play instead of
    /// Download, so the album reports it as missing. The page comes back
    /// oldest first, and a document is not an album item at all.
    #[test]
    fn the_album_keeps_a_photo_and_forgets_a_missing_file() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("photo.jpg");
        std::fs::write(&file, b"jpeg").unwrap();

        let archive = Archive::in_memory().expect("opens");
        archive.ensure_chat("a@s.whatsapp.net", "A").expect("chat");
        archive
            .insert_message(&picture("p1"), None)
            .expect("inserted");
        let mut later = picture("p2");
        later.timestamp = 2;
        archive.insert_message(&later, None).expect("inserted");
        archive
            .set_media_path("a@s.whatsapp.net", "p1", &file)
            .expect("filed");
        archive
            .set_media_path("a@s.whatsapp.net", "p2", Path::new("/gone/photo.jpg"))
            .expect("filed");

        let album = archive
            .gallery_media("a@s.whatsapp.net", GALLERY_PAGE)
            .expect("album");
        assert_eq!(album.len(), 2);
        assert_eq!(album[0].id, "p1", "the page is oldest first");
        assert_eq!(album[0].path.as_deref(), Some(file.as_path()));
        assert_eq!(
            album[1].path, None,
            "the file that is gone is not a downloaded attachment"
        );

        // One item is a page too: the newest one, which is where a chat's
        // album is looked at.
        let page = archive.gallery_media("a@s.whatsapp.net", 1).expect("album");
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].id, "p2");
    }

    /// A downloaded file the viewer cannot decode is not a tile. A bmp opens
    /// in the system viewer from the bubble; the album must not hand it to
    /// the in-app decoder. A photo that is not downloaded yet stays, so the
    /// tile can still offer Download.
    #[test]
    fn the_album_skips_a_downloaded_file_the_viewer_cannot_decode() {
        let root = tempfile::tempdir().unwrap();
        let jpeg = root.path().join("photo.jpg");
        let bmp = root.path().join("scan.bmp");
        std::fs::write(&jpeg, b"jpeg").unwrap();
        std::fs::write(&bmp, b"bmp").unwrap();

        let archive = Archive::in_memory().expect("opens");
        archive.ensure_chat("a@s.whatsapp.net", "A").expect("chat");
        archive
            .insert_message(&picture("p1"), None)
            .expect("inserted");
        let mut later = picture("p2");
        later.timestamp = 2;
        archive.insert_message(&later, None).expect("inserted");
        let mut waiting = picture("p3");
        waiting.timestamp = 3;
        archive.insert_message(&waiting, None).expect("inserted");
        archive
            .set_media_path("a@s.whatsapp.net", "p1", &jpeg)
            .expect("filed");
        archive
            .set_media_path("a@s.whatsapp.net", "p2", &bmp)
            .expect("filed");

        let album = archive
            .gallery_media("a@s.whatsapp.net", GALLERY_PAGE)
            .expect("album");
        let ids: Vec<_> = album.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(ids, vec!["p1", "p3"]);
    }

    /// The album around one message holds it with its neighbours on both sides,
    /// oldest first, so a viewer opened on a photo older than the newest page
    /// can still step through it.
    /// An interactive message's downloaded card pictures are album items of
    /// their own, in the card's order and among the chat's photos, so the
    /// viewer reaches them as it reaches any other picture. A card picture
    /// that is not downloaded is left out: the card fetches its own.
    #[test]
    fn the_album_holds_downloaded_card_pictures_in_their_order() {
        let root = tempfile::tempdir().unwrap();
        let file = |name: &str| {
            let path = root.path().join(name);
            std::fs::write(&path, b"picture").unwrap();
            path
        };
        let image = |path: Option<std::path::PathBuf>| Media {
            album: None,
            mime: "image/jpeg".into(),
            size: 10,
            width: None,
            height: None,
            path,
            state: MediaState::Idle,
        };
        let archive = Archive::in_memory().expect("opens");
        archive.ensure_chat("a@s.whatsapp.net", "A").expect("chat");
        archive
            .insert_message(&picture("p1"), None)
            .expect("inserted");
        let mut card = picture("card");
        card.timestamp = 2;
        card.content = Content::Interactive {
            text: String::new(),
            card: Some(Box::new(crate::model::InteractiveCard {
                image: Some(image(Some(file("header.jpg")))),
                carousel: vec![
                    crate::model::InteractiveCard {
                        image: Some(image(Some(file("first.jpg")))),
                        ..Default::default()
                    },
                    crate::model::InteractiveCard {
                        image: Some(image(None)),
                        ..Default::default()
                    },
                    crate::model::InteractiveCard {
                        image: Some(image(Some(file("third.png")))),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            })),
        };
        archive.insert_message(&card, None).expect("inserted");
        let mut later = picture("p2");
        later.timestamp = 3;
        archive.insert_message(&later, None).expect("inserted");

        let album = archive
            .gallery_media("a@s.whatsapp.net", GALLERY_PAGE)
            .expect("album");
        let items: Vec<_> = album
            .iter()
            .map(|item| (item.id.as_str(), item.card))
            .collect();
        assert_eq!(
            items,
            [
                ("p1", None),
                ("card", None),
                ("card", Some(0)),
                ("card", Some(2)),
                ("p2", None),
            ]
        );
        assert!(album[2..4].iter().all(|item| !item.video));
        let around = archive
            .gallery_around("a@s.whatsapp.net", "card", 4)
            .expect("album");
        let items: Vec<_> = around
            .iter()
            .map(|item| (item.id.as_str(), item.card))
            .collect();
        assert_eq!(
            items,
            [
                ("card", None),
                ("card", Some(0)),
                ("card", Some(2)),
                ("p2", None),
            ],
            "a page keeps a message's card pictures together, in the card's order"
        );
    }

    #[test]
    fn the_album_around_a_message_holds_it_with_its_neighbours() {
        let archive = Archive::in_memory().expect("opens");
        archive.ensure_chat("a@s.whatsapp.net", "A").expect("chat");
        for n in 0..10 {
            let mut row = picture(&format!("p{n}"));
            row.timestamp = n;
            archive.insert_message(&row, None).expect("inserted");
        }

        // A page of four centred on p5 holds two either side of it.
        let around = archive
            .gallery_around("a@s.whatsapp.net", "p5", 4)
            .expect("album");
        let ids: Vec<&str> = around.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(
            ids,
            ["p4", "p5", "p6", "p7"],
            "oldest first, around the item"
        );

        // A message the album does not hold falls back to the newest page.
        let fallback = archive
            .gallery_around("a@s.whatsapp.net", "gone", 3)
            .expect("album");
        assert_eq!(fallback.len(), 3);
        assert_eq!(fallback.last().unwrap().id, "p9", "the newest page");
    }

    #[test]
    fn attachment_paths_can_be_listed_moved_and_forgotten() {
        let archive = Archive::in_memory().expect("opens");
        archive.ensure_chat("a@s.whatsapp.net", "A").expect("chat");
        archive
            .insert_message(&picture("p1"), None)
            .expect("inserted");
        assert!(archive.media_paths().expect("lists").is_empty());
        archive
            .set_media_path("a@s.whatsapp.net", "p1", Path::new("/old/media/p1.jpg"))
            .expect("filed");
        let listed = archive.media_paths().expect("lists");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].2, Path::new("/old/media/p1.jpg"));
        archive
            .clear_media_path("a@s.whatsapp.net", "p1")
            .expect("cleared");
        assert!(archive.media_paths().expect("lists").is_empty());
    }

    /// The info panel's media, documents and links come from one chat only,
    /// newest first, without stickers, audio, deleted or phone-only rows, and
    /// without text that holds no link.
    #[test]
    fn a_chats_media_rows_are_scoped_filtered_and_ordered() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        let other = "2@s.whatsapp.net";
        archive.ensure_chat(chat, "Ada").expect("chat");
        archive.ensure_chat(other, "Grace").expect("chat");
        let media = || crate::model::Media {
            album: None,
            mime: "image/jpeg".into(),
            size: 1,
            width: None,
            height: None,
            path: None,
            state: Default::default(),
        };
        let rows = [
            (
                chat,
                "photo",
                10,
                Content::Image {
                    motion: None,
                    caption: None,
                    media: media(),
                },
            ),
            (
                chat,
                "sticker",
                11,
                Content::Sticker {
                    media: media(),
                    animated: false,
                    audio: None,
                },
            ),
            (
                chat,
                "voice",
                12,
                Content::Audio {
                    media: media(),
                    seconds: None,
                    voice_note: true,
                    waveform: Vec::new(),
                },
            ),
            (chat, "deleted", 13, Content::Revoked),
            (
                chat,
                "view-once",
                14,
                Content::PhoneOnly {
                    view_once: true,
                    live_location: false,
                    once: None,
                },
            ),
            (chat, "plain", 15, Content::text("nothing to open. really")),
            (
                chat,
                "doc",
                16,
                Content::Document {
                    media: media(),
                    file_name: "Notes.pdf".into(),
                    caption: None,
                    pages: Some(2),
                },
            ),
            // A bare domain is only listed with a preview: the query keeps
            // to rows with a scheme or a preview.
            (chat, "bare", 16, Content::text("see engine.rocks")),
            (chat, "link", 17, Content::text("see https://engine.rocks")),
            (
                chat,
                "clip",
                18,
                Content::Video {
                    caption: None,
                    media: media(),
                    seconds: Some(3),
                    gif: false,
                    note: false,
                },
            ),
            (
                other,
                "elsewhere",
                19,
                Content::Image {
                    motion: None,
                    caption: None,
                    media: media(),
                },
            ),
            (
                chat,
                "preview",
                20,
                Content::Text {
                    text: "look".into(),
                    preview: Some(crate::model::LinkPreview {
                        url: "https://spotifast.rocks/".into(),
                        title: None,
                        description: None,
                    }),
                },
            ),
        ];
        for (chat, id, timestamp, content) in rows {
            let mut row = super::tests::message(chat, id, timestamp, false);
            row.content = content;
            row.thumbnail = Some(vec![1, 2, 3]);
            archive.insert_message(&row, None).expect("stored");
        }
        let ids = |rows: Vec<Message>| rows.into_iter().map(|row| row.id).collect::<Vec<_>>();
        let rows = archive.media_docs_links(chat, 10).expect("rows");
        // Text rows leave their preview blob behind: the panel never draws it.
        for row in &rows {
            let text = matches!(row.content, Content::Text { .. });
            assert_eq!(row.thumbnail.is_none(), text, "{}", row.id);
        }
        assert_eq!(ids(rows), ["preview", "clip", "link", "doc", "photo"]);
        // The limit applies to each kind, so a chat full of photos still
        // lists its documents and links.
        assert_eq!(
            ids(archive.media_docs_links(chat, 1).expect("rows")),
            ["preview", "clip", "doc"]
        );
    }

    /// Text that only looks like a link in SQL never takes the place of an
    /// older link: the limit counts rows that hold one.
    #[test]
    fn rows_that_hold_no_link_do_not_use_up_the_limit() {
        let archive = Archive::in_memory().expect("opens");
        let chat = "1@s.whatsapp.net";
        archive.ensure_chat(chat, "Ada").expect("chat");
        let rows = [
            ("link", 1, "see https://engine.rocks"),
            ("scheme", 2, "type http:// first"),
            ("prefix", 3, "a www. and nothing"),
            ("bare", 4, "http://x"),
        ];
        for (id, timestamp, text) in rows {
            let mut row = super::tests::message(chat, id, timestamp, false);
            row.content = Content::text(text);
            archive.insert_message(&row, None).expect("stored");
        }
        let ids = |rows: Vec<Message>| rows.into_iter().map(|row| row.id).collect::<Vec<_>>();
        assert_eq!(
            ids(archive.media_docs_links(chat, 2).expect("rows")),
            ["link"]
        );
    }

    #[test]
    fn communities_round_trip_nest_preserve_failed_lookups_and_clear_on_unlink() {
        let archive = Archive::in_memory().expect("opens");
        archive.ensure_chat("comm-1@g.us", "Rust Berlin").unwrap();
        archive.ensure_chat("ann-1@g.us", "Announcements").unwrap();
        archive.ensure_chat("sub-1@g.us", "Async WG").unwrap();
        archive.ensure_chat("sub-2@g.us", "GUI WG").unwrap();
        archive
            .ensure_chat("external-sub@g.us", "Outside Snapshot")
            .unwrap();
        archive
            .set_group_community_meta("external-sub@g.us", Some("comm-ext@g.us"), false, false)
            .unwrap();

        let make_sg = |id: &str, name: &str, is_default: bool| crate::model::CommunitySubgroup {
            id: id.into(),
            name: name.into(),
            participant_count: Some(12),
            is_default_sub_group: is_default,
            is_general_chat: false,
            is_hidden_group: false,
        };
        let initial = crate::model::CommunityInfo {
            id: "comm-1@g.us".into(),
            name: "Rust Berlin".into(),
            description: Some("Systems programming".into()),
            participant_count: Some(42),
            subgroups: vec![
                make_sg("sub-1@g.us", "Async WG", false),
                make_sg("ann-1@g.us", "Announcements", true),
                make_sg("sub-2@g.us", "GUI WG", false),
            ],
        };

        // Must nest inside an outer worker batch without failing on transactions.
        archive.begin_batch().unwrap();
        archive
            .save_communities(&[(initial.clone(), true)])
            .unwrap();
        archive.end_batch().unwrap();

        let loaded = archive.communities().unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].name, "Rust Berlin");
        assert_eq!(
            loaded[0].description.as_deref(),
            Some("Systems programming")
        );
        // Announcements are returned first.
        assert_eq!(loaded[0].subgroups[0].id, "ann-1@g.us");
        assert!(archive.is_community("comm-1@g.us"));
        assert!(!archive.is_community("ann-1@g.us"));
        assert!(!archive.is_community("sub-1@g.us"));
        assert!(
            archive
                .chat("comm-1@g.us")
                .unwrap()
                .unwrap()
                .is_parent_group
        );
        let ann = archive.chat("ann-1@g.us").unwrap().unwrap();
        assert_eq!(ann.parent_group_jid.as_deref(), Some("comm-1@g.us"));
        assert!(ann.is_default_sub_group);

        // A transient `get_subgroups` failure (`subgroups_loaded = false`) preserves
        // cached subgroups and chat links instead of wiping them.
        let mut failed_lookup = initial.clone();
        failed_lookup.subgroups.clear();
        archive.save_communities(&[(failed_lookup, false)]).unwrap();
        let after_failed = archive.communities().unwrap();
        assert_eq!(after_failed[0].subgroups.len(), 3);
        assert_eq!(
            archive
                .chat("sub-2@g.us")
                .unwrap()
                .unwrap()
                .parent_group_jid
                .as_deref(),
            Some("comm-1@g.us")
        );

        // A successful refresh removing `sub-2@g.us` clears its stale link in `chats`
        // without disturbing links for communities outside the snapshot.
        let mut pruned = initial.clone();
        pruned.subgroups.retain(|sg| sg.id != "sub-2@g.us");
        archive.save_communities(&[(pruned, true)]).unwrap();
        let sub2 = archive.chat("sub-2@g.us").unwrap().unwrap();
        assert_eq!(sub2.parent_group_jid, None);
        assert!(!sub2.is_default_sub_group);
        let external = archive.chat("external-sub@g.us").unwrap().unwrap();
        assert_eq!(external.parent_group_jid.as_deref(), Some("comm-ext@g.us"));

        // Inserting a community parent chat row AFTER `save_communities` still marks it
        // as a non-sendable parent container regardless of insertion order.
        let late_parent = crate::model::CommunityInfo {
            id: "comm-late@g.us".into(),
            name: "Late Parent".into(),
            description: None,
            participant_count: Some(5),
            subgroups: Vec::new(),
        };
        archive.save_communities(&[(late_parent, true)]).unwrap();
        let late_chat = Chat::new("comm-late@g.us".into(), "Late Parent".into());
        archive.upsert_chat(&late_chat).unwrap();
        let loaded_late = archive.chat("comm-late@g.us").unwrap().unwrap();
        assert!(loaded_late.is_parent_group);
        assert!(!loaded_late.can_send());

        // Unlinking clears both community tables completely.
        archive.clear().unwrap();
        assert!(archive.communities().unwrap().is_empty());
        let remaining_subgroups: i64 = archive
            .connection
            .query_row("SELECT COUNT(*) FROM community_subgroups", [], |r| r.get(0))
            .unwrap();
        assert_eq!(remaining_subgroups, 0);
    }

    /// A new subject, from a rename made here or from the group's metadata,
    /// reaches the cached communities: their groups, and themselves even
    /// without a chat of their own.
    #[test]
    fn a_renamed_group_is_renamed_in_its_community() {
        let archive = Archive::in_memory().expect("opens");
        archive.ensure_chat("sub@g.us", "Old group").unwrap();
        archive
            .save_communities(&[(
                crate::model::CommunityInfo {
                    id: "comm@g.us".into(),
                    name: "Old community".into(),
                    description: None,
                    participant_count: None,
                    subgroups: vec![crate::model::CommunitySubgroup {
                        id: "sub@g.us".into(),
                        name: "Old group".into(),
                        participant_count: None,
                        is_default_sub_group: false,
                        is_general_chat: false,
                        is_hidden_group: false,
                    }],
                },
                true,
            )])
            .unwrap();
        let names = || {
            let communities = archive.communities().unwrap();
            (
                communities[0].name.clone(),
                communities[0].subgroups[0].name.clone(),
            )
        };
        assert!(archive.rename_chat("sub@g.us", "Renamed here").unwrap());
        assert_eq!(names(), ("Old community".into(), "Renamed here".into()));
        assert!(
            archive
                .set_group_info("sub@g.us", Some("Renamed there"), &[], false)
                .unwrap()
        );
        assert!(
            archive
                .set_group_info("comm@g.us", Some("New community"), &[], false)
                .unwrap()
        );
        assert_eq!(names(), ("New community".into(), "Renamed there".into()));

        // Metadata without a subject, or with the one known, changes nothing.
        for name in [None, Some(" "), Some("Renamed there")] {
            assert!(
                !archive
                    .set_group_info("sub@g.us", name, &[], false)
                    .unwrap()
            );
        }
        assert_eq!(names(), ("New community".into(), "Renamed there".into()));
    }
}
