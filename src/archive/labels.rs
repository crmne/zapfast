//! Chat labels synced with WhatsApp Custom Lists and Business Labels.
//!
//! Each label has a local id, name, colour, display `position`, a `sync_enabled`
//! flag (WhatsApp List vs local-only label), and an optional `remote_id` matching
//! WhatsApp's `label_edit`, `label_jid`, and `label_reordering` app-state records
//! in the `regular` collection.

use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, params};

use super::{Archive, Result};
use crate::model::Label;

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS local_labels (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    color TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    remote_id TEXT,
    list_type INTEGER NOT NULL DEFAULT 5,
    updated_at INTEGER NOT NULL DEFAULT 0,
    needs_sync INTEGER NOT NULL DEFAULT 0,
    position INTEGER NOT NULL DEFAULT 0,
    sync_enabled INTEGER NOT NULL DEFAULT 0,
    local_only INTEGER NOT NULL DEFAULT 0,
    remote_name TEXT,
    remote_order INTEGER
);
CREATE TABLE IF NOT EXISTS local_chat_labels (
    chat TEXT NOT NULL,
    label TEXT NOT NULL,
    PRIMARY KEY (chat, label)
);
CREATE INDEX IF NOT EXISTS local_chat_labels_by_label ON local_chat_labels (label);
CREATE TABLE IF NOT EXISTS label_tombstones (
    remote_id TEXT PRIMARY KEY,
    deleted_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS reserved_remote_label_ids (
    remote_id TEXT PRIMARY KEY
);
CREATE TABLE IF NOT EXISTS chat_label_state (
    remote_id TEXT NOT NULL,
    chat TEXT NOT NULL,
    labeled INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (remote_id, chat)
);
CREATE TABLE IF NOT EXISTS provisional_chat_labels (
    label_id TEXT NOT NULL,
    chat TEXT NOT NULL,
    labeled INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (label_id, chat)
);
CREATE TABLE IF NOT EXISTS label_edit_queue (
    remote_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    color TEXT NOT NULL,
    list_type INTEGER NOT NULL,
    deleted INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1,
    attempts INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS label_association_queue (
    remote_id TEXT NOT NULL,
    chat TEXT NOT NULL,
    labeled INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1,
    attempts INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (remote_id, chat)
);
CREATE TABLE IF NOT EXISTS label_reorder_queue (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    updated_at INTEGER NOT NULL,
    mutation_id INTEGER NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    sorted_label_ids TEXT NOT NULL DEFAULT ''
);
CREATE TABLE IF NOT EXISTS pending_remote_chat_labels (
    remote_id TEXT NOT NULL,
    chat TEXT NOT NULL,
    labeled INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (remote_id, chat)
);
";

/// Created after column migrations so pre-existing databases gain `remote_id` first.
pub const INDEX: &str = "
CREATE UNIQUE INDEX IF NOT EXISTS local_labels_remote_id
    ON local_labels (remote_id)
    WHERE remote_id IS NOT NULL;
";

/// `meta` key recording the millisecond timestamp when the phone's `regular`
/// label snapshot has been read and committed cleanly at least once.
const LABELS_SYNCED_AT: &str = "labels_synced_at";
/// `meta` key holding a strictly monotonic mutation ID across all label queues
/// so a stale in-flight completion can never acknowledge a replacement row.
const LABEL_MUTATION_SEQ: &str = "label_mutation_seq";
/// `meta` key marking one-time initialization of `position` and `sync_enabled`.
const LABELS_ORDER_INITIALIZED: &str = "labels_order_initialized";

/// WhatsApp `LabelEditAction::ListType::CUSTOM` wire value.
pub const LIST_TYPE_CUSTOM: i32 = 5;

/// Attempts before a failing queue row yields to fresher rows until reconnect
/// or user edit resets its attempt count.
pub const MAX_SYNC_ATTEMPTS: i64 = 5;

/// WhatsApp's 20-colour label/list palette (indices 0..20). The first ten
/// match `ui::labels::PRESET_COLORS` so local picks round-trip cleanly.
pub const WA_LABEL_PALETTE: [&str; 20] = [
    "#3b82f6", // 0: blue
    "#22c55e", // 1: green
    "#eab308", // 2: yellow
    "#f97316", // 3: orange
    "#ef4444", // 4: red
    "#ec4899", // 5: pink
    "#a855f7", // 6: purple
    "#14b8a6", // 7: teal
    "#64748b", // 8: slate
    "#0ea5e9", // 9: sky
    "#84cc16", // 10: lime
    "#f59e0b", // 11: amber
    "#f43f5e", // 12: rose
    "#8b5cf6", // 13: violet
    "#06b6d4", // 14: cyan
    "#10b981", // 15: emerald
    "#6366f1", // 16: indigo
    "#d946ef", // 17: fuchsia
    "#78716c", // 18: stone
    "#0284c7", // 19: deep sky
];

/// Most labels kept, so the chip row and the chat menu stay short.
pub const LABEL_LIMIT: usize = 20;
/// Longest label name kept, in characters.
pub const NAME_LIMIT: usize = 32;
/// Colour used when the given one is not a hex colour.
pub const DEFAULT_COLOR: &str = "#3b82f6";

/// A queued outbound `label_edit` mutation waiting to be pushed to WhatsApp.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedLabelEdit {
    pub remote_id: String,
    pub name: String,
    pub color_hex: String,
    pub list_type: i32,
    pub deleted: bool,
    pub updated_at: i64,
    pub mutation_id: i64,
}

/// A queued outbound `label_jid` mutation waiting to be pushed to WhatsApp.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedLabelAssociation {
    pub remote_id: String,
    pub chat: String,
    pub labeled: bool,
    pub updated_at: i64,
    pub mutation_id: i64,
}

/// A queued outbound `label_reordering` mutation waiting to be pushed to WhatsApp.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedLabelReorder {
    pub sorted_label_ids: Vec<i32>,
    pub updated_at: i64,
    pub mutation_id: i64,
}

/// One-time migration initializing sequential `position` values and
/// `sync_enabled = 1` for pre-existing rows that already carry a `remote_id`.
pub(super) fn migrate_order_and_sync_flags(connection: &Connection) -> Result<()> {
    let done: Option<String> = connection
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![LABELS_ORDER_INITIALIZED],
            |row| row.get(0),
        )
        .optional()?;
    if done.is_some() {
        return Ok(());
    }
    let transaction = super::Batch::begin(connection)?;
    connection.execute(
        "UPDATE local_labels SET sync_enabled = 1 WHERE remote_id IS NOT NULL",
        [],
    )?;
    let ids: Vec<String> = {
        let mut stmt =
            connection.prepare("SELECT id FROM local_labels ORDER BY created_at ASC, rowid ASC")?;
        stmt.query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<_>>()?
    };
    for (index, id) in ids.into_iter().enumerate() {
        connection.execute(
            "UPDATE local_labels SET position = ?2 WHERE id = ?1",
            params![id, index as i64],
        )?;
    }
    connection.execute(
        "INSERT INTO meta (key, value) VALUES (?1, '1')
         ON CONFLICT(key) DO UPDATE SET value = '1'",
        params![LABELS_ORDER_INITIALIZED],
    )?;
    transaction.commit()
}

/// Maps a WhatsApp colour index onto a `#rrggbb` hex colour.
pub fn wa_color_hex(index: i32) -> &'static str {
    let idx = usize::try_from(index).unwrap_or(0) % WA_LABEL_PALETTE.len();
    WA_LABEL_PALETTE[idx]
}

/// Maps a `#rrggbb` hex colour onto the closest WhatsApp colour index (`0..20`).
pub fn wa_color_index(hex: &str) -> i32 {
    let normalized = clean_color(hex);
    if let Some(exact) = WA_LABEL_PALETTE
        .iter()
        .position(|candidate| candidate.eq_ignore_ascii_case(&normalized))
    {
        return exact as i32;
    }
    let Some((r, g, b)) = parse_rgb(&normalized) else {
        return 0;
    };
    WA_LABEL_PALETTE
        .iter()
        .enumerate()
        .min_by_key(|(_, candidate)| {
            let (cr, cg, cb) = parse_rgb(candidate).unwrap_or((0, 0, 0));
            let dr = i32::from(r) - i32::from(cr);
            let dg = i32::from(g) - i32::from(cg);
            let db = i32::from(b) - i32::from(cb);
            dr * dr + dg * dg + db * db
        })
        .map(|(index, _)| index as i32)
        .unwrap_or(0)
}

fn parse_rgb(hex: &str) -> Option<(u8, u8, u8)> {
    let raw = hex.trim_start_matches('#');
    if raw.len() != 6 {
        return None;
    }
    Some((
        u8::from_str_radix(&raw[0..2], 16).ok()?,
        u8::from_str_radix(&raw[2..4], 16).ok()?,
        u8::from_str_radix(&raw[4..6], 16).ok()?,
    ))
}

/// Unicode case-folded equality (keeps accents significant while matching
/// non-ASCII case pairs like `Équipe` and `équipe`).
fn names_match(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

impl Archive {
    /// Labels in their display order (`position`, then creation order).
    pub fn labels(&self) -> Result<Vec<Label>> {
        let mut statement = self.connection.prepare(
            "SELECT id, name, color, created_at, (remote_id IS NOT NULL OR sync_enabled <> 0)
             FROM local_labels
             ORDER BY position ASC, created_at ASC, rowid ASC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(Label {
                id: row.get(0)?,
                name: row.get(1)?,
                color_hex: row.get(2)?,
                created_at: row.get(3)?,
                synced: row.get::<_, i64>(4)? != 0,
            })
        })?;
        rows.collect()
    }

    /// Whether at least one label is already linked to a WhatsApp phone ID
    /// (`remote_id IS NOT NULL`), as distinct from locally created or promoted
    /// synced labels still waiting for initial snapshot recovery.
    pub fn has_linked_remote_labels(&self) -> Result<bool> {
        let exists: i64 = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM local_labels WHERE remote_id IS NOT NULL)",
            [],
            |row| row.get(0),
        )?;
        Ok(exists != 0)
    }

    /// Marks an unlinked label as a pre-sync legacy label (`local_only = 0`)
    /// so tests can exercise inbound name adoption after initial recovery.
    #[cfg(test)]
    pub fn mark_label_legacy_adoptable(&self, id: &str) -> Result<()> {
        self.connection.execute(
            "UPDATE local_labels SET local_only = 0, sync_enabled = 0, remote_id = NULL WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    /// Creates a local-only label, unless the ceiling is reached or the name is taken.
    pub fn create_label(
        &self,
        name: &str,
        color_hex: &str,
        created_at: i64,
    ) -> Result<Option<Label>> {
        let name = clean_name(name);
        let existing = self.labels()?;
        if name.is_empty() || existing.len() >= LABEL_LIMIT {
            return Ok(None);
        }
        if existing.iter().any(|row| names_match(&row.name, &name)) {
            return Ok(None);
        }
        let position = self.next_label_position()?;
        let label = Label {
            id: self.label_id(created_at)?,
            name,
            color_hex: clean_color(color_hex),
            created_at,
            synced: false,
        };
        self.connection.execute(
            "INSERT INTO local_labels (id, name, color, created_at, position, sync_enabled, local_only)
             VALUES (?1, ?2, ?3, ?4, ?5, 0, 1)",
            params![
                label.id,
                label.name,
                label.color_hex,
                label.created_at,
                position
            ],
        )?;
        Ok(Some(label))
    }

    /// Renames and recolours a label. Returns false when the name is taken.
    pub fn update_label(&self, id: &str, name: &str, color_hex: &str) -> Result<bool> {
        let name = clean_name(name);
        if name.is_empty() {
            return Ok(false);
        }
        if self
            .labels()?
            .iter()
            .any(|row| row.id != id && names_match(&row.name, &name))
        {
            return Ok(false);
        }
        let changed = self.connection.execute(
            "UPDATE local_labels SET name = ?2, color = ?3 WHERE id = ?1",
            params![id, name, clean_color(color_hex)],
        )?;
        Ok(changed > 0)
    }

    /// Deletes a label and takes it off every chat that wore it.
    pub fn delete_label(&self, id: &str) -> Result<bool> {
        let transaction = super::Batch::begin(&self.connection)?;
        transaction.execute(
            "DELETE FROM local_chat_labels WHERE label = ?1",
            params![id],
        )?;
        transaction.execute(
            "DELETE FROM provisional_chat_labels WHERE label_id = ?1",
            params![id],
        )?;
        let changed = transaction.execute("DELETE FROM local_labels WHERE id = ?1", params![id])?;
        transaction.commit()?;
        Ok(changed > 0)
    }

    /// Replaces the labels of one chat; a shorter list unassigns the rest.
    pub fn set_chat_labels(&self, chat: &str, labels: &[String]) -> Result<()> {
        let transaction = super::Batch::begin(&self.connection)?;
        transaction.execute(
            "DELETE FROM local_chat_labels WHERE chat = ?1",
            params![chat],
        )?;
        for label in labels {
            transaction.execute(
                "INSERT OR IGNORE INTO local_chat_labels (chat, label)
                 SELECT ?1, id FROM local_labels WHERE id = ?2",
                params![chat, label],
            )?;
        }
        transaction.commit()
    }

    /// The label ids a chat wears, in display order.
    pub fn chat_labels(&self, chat: &str) -> Result<Vec<String>> {
        let mut statement = self.connection.prepare(
            "SELECT local_chat_labels.label FROM local_chat_labels
             JOIN local_labels ON local_labels.id = local_chat_labels.label
             WHERE local_chat_labels.chat = ?1
             ORDER BY local_labels.position ASC, local_labels.created_at ASC, local_labels.rowid ASC",
        )?;
        let rows = statement.query_map(params![chat], |row| row.get::<_, String>(0))?;
        rows.collect()
    }

    /// When the initial `regular` snapshot for labels finished, or `None` if
    /// we have not yet recovered existing lists from the phone.
    pub fn labels_synced_at(&self) -> Result<Option<i64>> {
        Ok(self
            .meta(LABELS_SYNCED_AT)?
            .and_then(|value| value.parse().ok()))
    }

    /// Clears `labels_synced_at` so the next pump runs a recovery snapshot
    /// (used when a live inbound write fails so missing phone state recovers).
    pub fn clear_labels_synced_at(&self) -> Result<()> {
        self.connection
            .execute("DELETE FROM meta WHERE key = ?1", params![LABELS_SYNCED_AT])?;
        Ok(())
    }

    /// Reserves a phone list ID even when the list itself is hidden, inactive,
    /// or built-in so local ID allocation never reuses an occupied phone key.
    pub fn reserve_remote_label_id(&self, remote_id: &str) -> Result<()> {
        if remote_id.is_empty() {
            return Ok(());
        }
        self.connection.execute(
            "INSERT OR IGNORE INTO reserved_remote_label_ids (remote_id) VALUES (?1)",
            params![remote_id],
        )?;
        Ok(())
    }

    /// Resets transient failure attempt counts on reconnect so queued edits,
    /// associations, and reorders become eligible again.
    pub fn retry_failed_label_sync(&self) -> Result<()> {
        let transaction = super::Batch::begin(&self.connection)?;
        self.connection.execute(
            "UPDATE label_edit_queue SET attempts = 0 WHERE attempts > 0",
            [],
        )?;
        self.connection.execute(
            "UPDATE label_association_queue SET attempts = 0 WHERE attempts > 0",
            [],
        )?;
        self.connection.execute(
            "UPDATE label_reorder_queue SET attempts = 0 WHERE attempts > 0",
            [],
        )?;
        transaction.commit()
    }

    /// Completes the initial `regular` snapshot recovery: records `labels_synced_at`
    /// and allocates unused remote IDs for synced labels created/promoted locally
    /// before the phone's IDs were known, queueing their definitions and
    /// provisional/existing non-channel chat memberships together.
    pub fn finalize_initial_label_sync(&self, now_ms: i64) -> Result<()> {
        let _ = self.finalize_label_snapshot(now_ms, None)?;
        Ok(())
    }

    /// Completes a confirmed full `regular` label snapshot:
    /// 1. When `seen_remote_ids` is provided, removes synced labels that are
    ///    absent from the phone's complete snapshot (skipping any label with an
    ///    unsent local create/update in `label_edit_queue`), returning affected
    ///    chats so the UI refreshes.
    /// 2. Normalizes synced label order once from saved `remote_order` values
    ///    while preserving local-only rows in their current slots (skipped when
    ///    a pending local reorder exists).
    /// 3. Allocates unused remote IDs for pre-sync synced labels and marks
    ///    `labels_synced_at`.
    pub fn finalize_label_snapshot(
        &self,
        now_ms: i64,
        seen_remote_ids: Option<&HashSet<String>>,
    ) -> Result<Vec<String>> {
        let transaction = super::Batch::begin(&self.connection)?;
        let mut touched_chats: Vec<String> = Vec::new();
        let mut seen_chats: HashSet<String> = HashSet::new();

        if let Some(seen) = seen_remote_ids {
            let synced_rows: Vec<(String, String, i64)> = {
                let mut stmt = self.connection.prepare(
                    "SELECT id, remote_id, updated_at FROM local_labels
                     WHERE remote_id IS NOT NULL",
                )?;
                stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                    .collect::<Result<_>>()?
            };
            for (local_id, remote_id, stored_at) in synced_rows {
                if seen.contains(&remote_id) {
                    continue;
                }
                let has_pending_upsert: bool = self.connection.query_row(
                    "SELECT EXISTS(
                         SELECT 1 FROM label_edit_queue
                         WHERE remote_id = ?1 AND deleted = 0
                     )",
                    params![remote_id],
                    |row| row.get(0),
                )?;
                if has_pending_upsert {
                    continue;
                }
                let stamp = stored_at.saturating_add(1).max(now_ms);
                self.record_tombstone(&remote_id, stamp)?;
                self.connection.execute(
                    "DELETE FROM chat_label_state WHERE remote_id = ?1 AND updated_at <= ?2",
                    params![remote_id, stamp],
                )?;
                self.connection.execute(
                    "DELETE FROM label_association_queue WHERE remote_id = ?1",
                    params![remote_id],
                )?;
                self.connection.execute(
                    "DELETE FROM pending_remote_chat_labels WHERE remote_id = ?1",
                    params![remote_id],
                )?;
                for chat in self.chats_with_label(&local_id)? {
                    if seen_chats.insert(chat.clone()) {
                        touched_chats.push(chat);
                    }
                }
                self.delete_label(&local_id)?;
            }
        }

        if self.pending_reorder_timestamp()?.is_none() {
            self.recompute_synced_order(None)?;
        }

        self.set_meta(LABELS_SYNCED_AT, &now_ms.to_string())?;
        let pending: Vec<(String, String, String, i32, i64)> = {
            let mut stmt = self.connection.prepare(
                "SELECT id, name, color, list_type, updated_at
                 FROM local_labels
                 WHERE remote_id IS NULL AND sync_enabled <> 0 AND needs_sync = 1
                 ORDER BY position ASC, created_at ASC, rowid ASC",
            )?;
            stmt.query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })?
            .collect::<Result<_>>()?
        };
        for (id, name, color, list_type, updated_at) in pending {
            let remote_id = self.next_remote_label_id()?;
            let stamp = updated_at.max(now_ms);
            self.connection.execute(
                "UPDATE local_labels
                 SET remote_id = ?2, remote_name = ?3, updated_at = ?4, needs_sync = 0, sync_enabled = 1
                 WHERE id = ?1",
                params![id, remote_id, name, stamp],
            )?;
            self.enqueue_label_edit(&remote_id, &name, &color, list_type, false, stamp)?;
            self.reconcile_provisional_and_existing_chats(&id, &remote_id, stamp)?;
        }
        transaction.commit()?;
        Ok(touched_chats)
    }

    /// Creates a label, optionally marked for WhatsApp List sync (`sync = true`).
    /// Purely local labels (`sync = false`) never allocate a `remote_id` and
    /// never enqueue outbound mutations.
    pub fn create_label_and_queue(
        &self,
        name: &str,
        color_hex: &str,
        created_at: i64,
        now_ms: i64,
        sync: bool,
    ) -> Result<Option<Label>> {
        let transaction = super::Batch::begin(&self.connection)?;
        let Some(mut label) = self.create_label(name, color_hex, created_at)? else {
            return Ok(None);
        };
        if sync {
            label.synced = true;
            if self.labels_synced_at()?.is_some() {
                let remote_id = self.next_remote_label_id()?;
                self.connection.execute(
                    "UPDATE local_labels
                     SET remote_id = ?2, list_type = ?3, updated_at = ?4, needs_sync = 0,
                         sync_enabled = 1, local_only = 0
                     WHERE id = ?1",
                    params![label.id, remote_id, LIST_TYPE_CUSTOM, now_ms],
                )?;
                self.enqueue_label_edit(
                    &remote_id,
                    &label.name,
                    &label.color_hex,
                    LIST_TYPE_CUSTOM,
                    false,
                    now_ms,
                )?;
            } else {
                self.connection.execute(
                    "UPDATE local_labels
                     SET list_type = ?2, updated_at = ?3, needs_sync = 1,
                         sync_enabled = 1, local_only = 0
                     WHERE id = ?1",
                    params![label.id, LIST_TYPE_CUSTOM, now_ms],
                )?;
            }
        } else {
            self.connection.execute(
                "UPDATE local_labels SET sync_enabled = 0, local_only = 1 WHERE id = ?1",
                params![label.id],
            )?;
        }
        transaction.commit()?;
        Ok(Some(label))
    }

    /// Promotes an existing local-only label to a synced WhatsApp List and
    /// queues its definition and non-channel chat memberships.
    pub fn promote_label_to_whatsapp(&self, id: &str, now_ms: i64) -> Result<bool> {
        let transaction = super::Batch::begin(&self.connection)?;
        let row: Option<(Option<String>, i32, String, String, i64, bool)> = self
            .connection
            .query_row(
                "SELECT remote_id, list_type, name, color, updated_at, sync_enabled <> 0
                 FROM local_labels WHERE id = ?1",
                params![id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )
            .optional()?;
        let Some((existing_remote, list_type, name, color, updated_at, sync_enabled)) = row else {
            return Ok(false);
        };
        if existing_remote.is_some() || sync_enabled {
            return Ok(false);
        }
        let stamp = updated_at.max(now_ms);
        if self.labels_synced_at()?.is_some() {
            let remote_id = self.next_remote_label_id()?;
            self.connection.execute(
                "UPDATE local_labels
                 SET remote_id = ?2, list_type = ?3, updated_at = ?4, needs_sync = 0,
                     sync_enabled = 1, local_only = 0
                 WHERE id = ?1",
                params![id, remote_id, list_type, stamp],
            )?;
            self.enqueue_label_edit(&remote_id, &name, &color, list_type, false, stamp)?;
            self.reconcile_provisional_and_existing_chats(id, &remote_id, stamp)?;
        } else {
            self.connection.execute(
                "UPDATE local_labels
                 SET updated_at = ?2, needs_sync = 1, sync_enabled = 1, local_only = 0
                 WHERE id = ?1",
                params![id, stamp],
            )?;
        }
        transaction.commit()?;
        Ok(true)
    }

    /// Updates a label and, when it is a synced WhatsApp List, queues an
    /// outbound `label_edit` mutation. Local-only labels stay local. Colour-only
    /// edits preserve the phone's original `remote_name` when the local display
    /// name was disambiguated.
    pub fn update_label_and_queue(
        &self,
        id: &str,
        name: &str,
        color_hex: &str,
        now_ms: i64,
    ) -> Result<bool> {
        let transaction = super::Batch::begin(&self.connection)?;
        let before: Option<(String, Option<String>)> = self
            .connection
            .query_row(
                "SELECT name, remote_name FROM local_labels WHERE id = ?1",
                params![id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((previous_name, previous_remote_name)) = before else {
            return Ok(false);
        };
        if !self.update_label(id, name, color_hex)? {
            return Ok(false);
        }
        let (existing_remote, list_type, stored_name, stored_color, stored_at, sync_enabled): (
            Option<String>,
            i32,
            String,
            String,
            i64,
            bool,
        ) = self.connection.query_row(
            "SELECT remote_id, list_type, name, color, updated_at, sync_enabled <> 0
             FROM local_labels WHERE id = ?1",
            params![id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )?;
        if !sync_enabled && existing_remote.is_none() {
            transaction.commit()?;
            return Ok(true);
        }
        let name_changed = stored_name != previous_name;
        let wire_name = if !name_changed {
            previous_remote_name.unwrap_or_else(|| stored_name.clone())
        } else {
            stored_name.clone()
        };
        // Strictly outrank the replaced stored definition so an equal-stamped
        // replay of the old phone definition cannot undo an unsent rename.
        let stamp = stored_at.saturating_add(1).max(now_ms);
        match existing_remote {
            Some(remote_id) => {
                self.connection.execute(
                    "UPDATE local_labels
                     SET updated_at = ?2, remote_name = ?3, needs_sync = 0, sync_enabled = 1
                     WHERE id = ?1",
                    params![id, stamp, wire_name],
                )?;
                self.enqueue_label_edit(
                    &remote_id,
                    &wire_name,
                    &stored_color,
                    list_type,
                    false,
                    stamp,
                )?;
            }
            None if self.labels_synced_at()?.is_some() => {
                let remote_id = self.next_remote_label_id()?;
                self.connection.execute(
                    "UPDATE local_labels
                     SET remote_id = ?2, remote_name = ?3, list_type = ?4, updated_at = ?5,
                         needs_sync = 0, sync_enabled = 1
                     WHERE id = ?1",
                    params![id, remote_id, wire_name, list_type, stamp],
                )?;
                self.enqueue_label_edit(
                    &remote_id,
                    &wire_name,
                    &stored_color,
                    list_type,
                    false,
                    stamp,
                )?;
                self.reconcile_provisional_and_existing_chats(id, &remote_id, stamp)?;
            }
            None => {
                self.connection.execute(
                    "UPDATE local_labels SET updated_at = ?2, needs_sync = 1 WHERE id = ?1",
                    params![id, stamp],
                )?;
            }
        }
        transaction.commit()?;
        Ok(true)
    }

    /// Moves a label one slot up (`up = true`) or down (`up = false`) in display
    /// order. When `sync_enabled` is true and synced remote lists exist, queues
    /// an outbound `label_reordering` mutation.
    pub fn reorder_label_and_queue(
        &self,
        id: &str,
        up: bool,
        now_ms: i64,
        sync_order: bool,
    ) -> Result<bool> {
        let transaction = super::Batch::begin(&self.connection)?;
        let rows: Vec<(String, i64)> = {
            let mut stmt = self.connection.prepare(
                "SELECT id, position FROM local_labels
                 ORDER BY position ASC, created_at ASC, rowid ASC",
            )?;
            stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<Result<_>>()?
        };
        let Some(index) = rows.iter().position(|(row_id, _)| row_id == id) else {
            return Ok(false);
        };
        let neighbor = if up {
            if index == 0 {
                return Ok(false);
            }
            index - 1
        } else {
            if index + 1 >= rows.len() {
                return Ok(false);
            }
            index + 1
        };
        let mut ordered: Vec<String> = rows.into_iter().map(|(row_id, _)| row_id).collect();
        ordered.swap(index, neighbor);
        for (pos, row_id) in ordered.iter().enumerate() {
            self.connection.execute(
                "UPDATE local_labels SET position = ?2 WHERE id = ?1",
                params![row_id, pos as i64],
            )?;
        }
        if sync_order && self.labels_synced_at()?.is_some() {
            let sorted_ids = self.synced_remote_label_ids()?;
            if !sorted_ids.is_empty() {
                self.enqueue_label_reorder(now_ms, &sorted_ids)?;
            }
        }
        transaction.commit()?;
        Ok(true)
    }

    /// Deletes a label, queues an outbound `label_edit` deletion when synced,
    /// records a clock-skew-safe deletion tombstone, and returns
    /// `(deleted, affected_chats)`.
    pub fn delete_label_and_queue(&self, id: &str, now_ms: i64) -> Result<(bool, Vec<String>)> {
        let transaction = super::Batch::begin(&self.connection)?;
        let meta: Option<(Option<String>, String, String, i32, i64)> = self
            .connection
            .query_row(
                "SELECT remote_id, name, color, list_type, updated_at FROM local_labels WHERE id = ?1",
                params![id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()?;
        let Some((remote_id, name, color, list_type, stored_at)) = meta else {
            return Ok((false, Vec::new()));
        };
        let affected_chats = self.chats_with_label(id)?;
        let deleted = self.delete_label(id)?;
        if deleted && let Some(remote_id) = remote_id {
            // Strictly outrank the stored definition so an equal-stamped replay
            // cannot resurrect a locally deleted list.
            let stamp = stored_at.saturating_add(1).max(now_ms);
            self.record_tombstone(&remote_id, stamp)?;
            self.connection.execute(
                "DELETE FROM label_association_queue WHERE remote_id = ?1",
                params![remote_id],
            )?;
            self.connection.execute(
                "DELETE FROM pending_remote_chat_labels WHERE remote_id = ?1",
                params![remote_id],
            )?;
            self.connection.execute(
                "DELETE FROM chat_label_state WHERE remote_id = ?1",
                params![remote_id],
            )?;
            self.enqueue_label_edit(&remote_id, &name, &color, list_type, true, stamp)?;
        }
        transaction.commit()?;
        Ok((deleted, affected_chats))
    }

    /// Adds or removes a single label on a chat without clobbering concurrent
    /// changes to other labels, and queues the `label_jid` mutation when the
    /// label is synced (skipping channels).
    pub fn toggle_chat_label_and_queue(
        &self,
        chat: &str,
        label_id: &str,
        assigned: bool,
        now_ms: i64,
    ) -> Result<bool> {
        let transaction = super::Batch::begin(&self.connection)?;
        let label_meta: Option<(Option<String>, i32, String, String, bool)> = self
            .connection
            .query_row(
                "SELECT remote_id, list_type, name, color, sync_enabled <> 0
                 FROM local_labels WHERE id = ?1",
                params![label_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()?;
        let Some((existing_remote, list_type, name, color, sync_enabled)) = label_meta else {
            return Ok(false);
        };

        let changed = if assigned {
            self.connection.execute(
                "INSERT OR IGNORE INTO local_chat_labels (chat, label) VALUES (?1, ?2)",
                params![chat, label_id],
            )? > 0
        } else {
            self.connection.execute(
                "DELETE FROM local_chat_labels WHERE chat = ?1 AND label = ?2",
                params![chat, label_id],
            )? > 0
        };

        if changed && !chat.ends_with("@newsletter") && (sync_enabled || existing_remote.is_some())
        {
            match existing_remote {
                Some(remote_id) => {
                    // Use one version >= stored association version so a backward
                    // clock step never leaves stale chat_label_state behind.
                    let stored_at: Option<i64> = self
                        .connection
                        .query_row(
                            "SELECT updated_at FROM chat_label_state
                             WHERE remote_id = ?1 AND chat = ?2",
                            params![remote_id, chat],
                            |row| row.get(0),
                        )
                        .optional()?;
                    // Strictly outrank the replaced assignment version so an
                    // equal-stamped replay cannot undo an unsent local toggle,
                    // while keeping stored state and queued write aligned.
                    let stamp = stored_at.map_or(now_ms, |prev| prev.saturating_add(1).max(now_ms));
                    self.record_chat_label_state(&remote_id, chat, assigned, stamp)?;
                    self.enqueue_label_association(&remote_id, chat, assigned, stamp)?;
                }
                None if self.labels_synced_at()?.is_some() => {
                    self.record_provisional_chat_label(label_id, chat, assigned, now_ms)?;
                    if assigned {
                        let remote_id = self.next_remote_label_id()?;
                        self.connection.execute(
                            "UPDATE local_labels
                             SET remote_id = ?2, list_type = ?3, updated_at = MAX(updated_at, ?4),
                                 needs_sync = 0, sync_enabled = 1
                             WHERE id = ?1",
                            params![label_id, remote_id, list_type, now_ms],
                        )?;
                        self.enqueue_label_edit(
                            &remote_id, &name, &color, list_type, false, now_ms,
                        )?;
                        self.reconcile_provisional_and_existing_chats(
                            label_id, &remote_id, now_ms,
                        )?;
                    }
                }
                None => {
                    self.record_provisional_chat_label(label_id, chat, assigned, now_ms)?;
                    self.connection.execute(
                        "UPDATE local_labels SET needs_sync = 1 WHERE id = ?1",
                        params![label_id],
                    )?;
                }
            }
        }
        transaction.commit()?;
        Ok(changed)
    }

    /// Replaces a chat's labels and queues added/removed `label_jid` mutations
    /// for WhatsApp sync (skipping channels).
    pub fn set_chat_labels_and_queue(
        &self,
        chat: &str,
        labels: &[String],
        now_ms: i64,
    ) -> Result<()> {
        let transaction = super::Batch::begin(&self.connection)?;
        let before: HashSet<String> = self.chat_labels(chat)?.into_iter().collect();
        let wanted: HashSet<String> = labels.iter().cloned().collect();
        for label_id in wanted.difference(&before) {
            self.toggle_chat_label_and_queue(chat, label_id, true, now_ms)?;
        }
        for label_id in before.difference(&wanted) {
            self.toggle_chat_label_and_queue(chat, label_id, false, now_ms)?;
        }
        transaction.commit()
    }

    /// Applies an inbound WhatsApp `label_edit` mutation.
    ///
    /// Returns `(labels_changed, touched_chats)`.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_phone_label_edit(
        &self,
        remote_id: &str,
        name: Option<&str>,
        color_hex: &str,
        list_type: i32,
        order_index: Option<i32>,
        deleted: bool,
        at_ms: i64,
    ) -> Result<(bool, Vec<String>)> {
        self.apply_phone_label_edit_with_order_mode(
            remote_id,
            name,
            color_hex,
            list_type,
            order_index,
            deleted,
            at_ms,
            false,
        )
    }

    /// Applies an inbound WhatsApp `label_edit` mutation. When `defer_order` is
    /// true (during an in-flight snapshot), each list's `remote_order` is saved
    /// without permuting slots until `finalize_label_snapshot` normalizes all
    /// imported synced labels together.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_phone_label_edit_with_order_mode(
        &self,
        remote_id: &str,
        name: Option<&str>,
        color_hex: &str,
        list_type: i32,
        order_index: Option<i32>,
        deleted: bool,
        at_ms: i64,
        defer_order: bool,
    ) -> Result<(bool, Vec<String>)> {
        let transaction = super::Batch::begin(&self.connection)?;
        self.reserve_remote_label_id(remote_id)?;

        // Never let an older phone patch overwrite a newer queued local edit.
        let pending_local_at: Option<i64> = self
            .connection
            .query_row(
                "SELECT updated_at FROM label_edit_queue WHERE remote_id = ?1",
                params![remote_id],
                |row| row.get(0),
            )
            .optional()?;
        if pending_local_at.is_some_and(|local_at| at_ms < local_at) {
            return Ok((false, Vec::new()));
        }

        let existing: Option<(String, i64)> = self
            .connection
            .query_row(
                "SELECT id, updated_at FROM local_labels WHERE remote_id = ?1",
                params![remote_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;

        let tombstone_at: Option<i64> = self
            .connection
            .query_row(
                "SELECT deleted_at FROM label_tombstones WHERE remote_id = ?1",
                params![remote_id],
                |row| row.get(0),
            )
            .optional()?;

        if deleted {
            if existing
                .as_ref()
                .is_some_and(|(_, updated_at)| at_ms < *updated_at)
                || tombstone_at.is_some_and(|del_at| at_ms < del_at)
            {
                return Ok((false, Vec::new()));
            }
            self.record_tombstone(remote_id, at_ms)?;
            // Keep pending assignments and state strictly newer than this deletion.
            self.connection.execute(
                "DELETE FROM pending_remote_chat_labels WHERE remote_id = ?1 AND updated_at <= ?2",
                params![remote_id, at_ms],
            )?;
            self.connection.execute(
                "DELETE FROM label_edit_queue WHERE remote_id = ?1 AND updated_at <= ?2",
                params![remote_id, at_ms],
            )?;
            self.connection.execute(
                "DELETE FROM label_association_queue WHERE remote_id = ?1 AND updated_at <= ?2",
                params![remote_id, at_ms],
            )?;
            self.connection.execute(
                "DELETE FROM chat_label_state WHERE remote_id = ?1 AND updated_at <= ?2",
                params![remote_id, at_ms],
            )?;
            let Some((local_id, _)) = existing else {
                transaction.commit()?;
                return Ok((false, Vec::new()));
            };
            let touched = self.chats_with_label(&local_id)?;
            self.delete_label(&local_id)?;
            transaction.commit()?;
            return Ok((true, touched));
        }

        // Ignore an older replayed definition for a label already deleted later.
        if tombstone_at.is_some_and(|del_at| at_ms <= del_at) {
            return Ok((false, Vec::new()));
        }

        let Some(clean) = name.map(clean_name).filter(|s| !s.is_empty()) else {
            return Ok((false, Vec::new()));
        };
        let color = clean_color(color_hex);

        let valid_order = order_index.filter(|idx| *idx >= 0);
        let reorder_blocked = self
            .pending_reorder_timestamp()?
            .is_some_and(|queued_at| at_ms <= queued_at);
        let mut adopted_local = false;
        let local_id = if let Some((existing_id, updated_at)) = existing {
            if at_ms < updated_at {
                return Ok((false, Vec::new()));
            }
            let final_name = self.dedupe_remote_label_name(&clean, Some(&existing_id))?;
            self.connection.execute(
                "UPDATE local_labels
                 SET name = ?2, remote_name = ?3, color = ?4, list_type = ?5,
                     updated_at = MAX(updated_at, ?6), needs_sync = 0,
                     sync_enabled = 1, local_only = 0
                 WHERE id = ?1",
                params![existing_id, final_name, clean, color, list_type, at_ms],
            )?;
            if let Some(idx) = valid_order
                && !reorder_blocked
            {
                self.connection.execute(
                    "UPDATE local_labels SET remote_order = ?2 WHERE id = ?1",
                    params![existing_id, i64::from(idx)],
                )?;
                self.connection.execute(
                    "DELETE FROM label_reorder_queue WHERE id = 1 AND updated_at < ?1",
                    params![at_ms],
                )?;
                if !defer_order {
                    self.recompute_synced_order(Some((&existing_id, idx)))?;
                }
            }
            existing_id
        } else if let Some(unlinked_id) = self.find_unlinked_label_by_name(&clean)? {
            // Adopt an eligible pre-sync local label that has the same name (Unicode fold).
            self.connection.execute(
                "UPDATE local_labels
                 SET remote_id = ?2, remote_name = ?3, color = ?4, list_type = ?5,
                     updated_at = MAX(updated_at, ?6), needs_sync = 0,
                     sync_enabled = 1, local_only = 0
                 WHERE id = ?1",
                params![unlinked_id, remote_id, clean, color, list_type, at_ms],
            )?;
            if let Some(idx) = valid_order
                && !reorder_blocked
            {
                self.connection.execute(
                    "UPDATE local_labels SET remote_order = ?2 WHERE id = ?1",
                    params![unlinked_id, i64::from(idx)],
                )?;
                self.connection.execute(
                    "DELETE FROM label_reorder_queue WHERE id = 1 AND updated_at < ?1",
                    params![at_ms],
                )?;
                if !defer_order {
                    self.recompute_synced_order(Some((&unlinked_id, idx)))?;
                }
            }
            adopted_local = true;
            unlinked_id
        } else {
            let final_name = self.dedupe_remote_label_name(&clean, None)?;
            let id = self.synced_label_id(remote_id)?;
            let created_at = if at_ms > 0 { at_ms / 1000 } else { 0 };
            let position = self.next_label_position()?;
            let remote_order = valid_order.filter(|_| !reorder_blocked).map(i64::from);
            self.connection.execute(
                "INSERT INTO local_labels
                    (id, name, remote_name, color, created_at, remote_id, list_type, updated_at,
                     needs_sync, position, sync_enabled, local_only, remote_order)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, ?9, 1, 0, ?10)",
                params![
                    id,
                    final_name,
                    clean,
                    color,
                    created_at,
                    remote_id,
                    list_type,
                    at_ms,
                    position,
                    remote_order
                ],
            )?;
            if let Some(idx) = valid_order
                && !reorder_blocked
            {
                self.connection.execute(
                    "DELETE FROM label_reorder_queue WHERE id = 1 AND updated_at < ?1",
                    params![at_ms],
                )?;
                if !defer_order {
                    self.recompute_synced_order(Some((&id, idx)))?;
                }
            }
            id
        };

        // A newer phone definition retires any older queued local edit and older tombstone.
        self.connection.execute(
            "DELETE FROM label_tombstones WHERE remote_id = ?1 AND deleted_at < ?2",
            params![remote_id, at_ms],
        )?;
        self.connection.execute(
            "DELETE FROM label_edit_queue WHERE remote_id = ?1 AND updated_at <= ?2",
            params![remote_id, at_ms],
        )?;

        // Drain any chat associations that arrived before this label definition
        // AND restore any surviving newer chat_label_state memberships when a
        // previously deleted list returns.
        let mut touched = self.materialize_pending_associations(remote_id, &local_id)?;
        let restored = self.restore_known_memberships(remote_id, &local_id)?;
        for chat in restored {
            if !touched.contains(&chat) {
                touched.push(chat);
            }
        }
        // When adopting an existing local label by name, reconcile provisional
        // timestamps and pre-existing non-channel local assignments against phone state.
        if adopted_local {
            let reconciled =
                self.reconcile_provisional_and_existing_chats(&local_id, remote_id, at_ms)?;
            for chat in reconciled {
                if !touched.contains(&chat) {
                    touched.push(chat);
                }
            }
        }
        let current_chats = self.chats_with_label(&local_id)?;
        for chat in current_chats {
            if !touched.contains(&chat) {
                touched.push(chat);
            }
        }
        transaction.commit()?;
        Ok((true, touched))
    }

    /// Applies an inbound WhatsApp `label_jid` mutation.
    ///
    /// Returns whether the chat's visible labels changed.
    pub fn apply_phone_label_association(
        &self,
        remote_id: &str,
        chat: &str,
        labeled: bool,
        at_ms: i64,
    ) -> Result<bool> {
        let transaction = super::Batch::begin(&self.connection)?;
        self.reserve_remote_label_id(remote_id)?;

        let pending_local_at: Option<i64> = self
            .connection
            .query_row(
                "SELECT updated_at FROM label_association_queue
                 WHERE remote_id = ?1 AND chat = ?2",
                params![remote_id, chat],
                |row| row.get(0),
            )
            .optional()?;
        if pending_local_at.is_some_and(|local_at| at_ms < local_at) {
            return Ok(false);
        }

        let state_at: Option<i64> = self
            .connection
            .query_row(
                "SELECT updated_at FROM chat_label_state
                 WHERE remote_id = ?1 AND chat = ?2",
                params![remote_id, chat],
                |row| row.get(0),
            )
            .optional()?;
        if state_at.is_some_and(|existing_at| at_ms < existing_at) {
            return Ok(false);
        }

        let tombstone_at: Option<i64> = self
            .connection
            .query_row(
                "SELECT deleted_at FROM label_tombstones WHERE remote_id = ?1",
                params![remote_id],
                |row| row.get(0),
            )
            .optional()?;
        if tombstone_at.is_some_and(|del_at| at_ms <= del_at) {
            return Ok(false);
        }

        // A newer phone association retires any older queued local toggle.
        self.connection.execute(
            "DELETE FROM label_association_queue
             WHERE remote_id = ?1 AND chat = ?2 AND updated_at <= ?3",
            params![remote_id, chat, at_ms],
        )?;
        self.record_chat_label_state(remote_id, chat, labeled, at_ms)?;

        let local_id: Option<String> = self
            .connection
            .query_row(
                "SELECT id FROM local_labels WHERE remote_id = ?1",
                params![remote_id],
                |row| row.get(0),
            )
            .optional()?;

        let changed = match local_id {
            Some(local_id) => {
                if labeled {
                    self.connection.execute(
                        "INSERT OR IGNORE INTO local_chat_labels (chat, label) VALUES (?1, ?2)",
                        params![chat, local_id],
                    )? > 0
                } else {
                    self.connection.execute(
                        "DELETE FROM local_chat_labels WHERE chat = ?1 AND label = ?2",
                        params![chat, local_id],
                    )? > 0
                }
            }
            None => {
                self.connection.execute(
                    "INSERT INTO pending_remote_chat_labels (remote_id, chat, labeled, updated_at)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(remote_id, chat) DO UPDATE SET
                        labeled = excluded.labeled,
                        updated_at = excluded.updated_at
                     WHERE excluded.updated_at >= pending_remote_chat_labels.updated_at",
                    params![remote_id, chat, labeled, at_ms],
                )?;
                false
            }
        };
        transaction.commit()?;
        Ok(changed)
    }

    /// Next eligible queued outbound `label_edit` mutation.
    pub fn next_queued_label_edit(&self) -> Result<Option<QueuedLabelEdit>> {
        self.connection
            .query_row(
                "SELECT remote_id, name, color, list_type, deleted, updated_at, revision
                 FROM label_edit_queue
                 WHERE attempts < ?1
                 ORDER BY attempts ASC, updated_at ASC, rowid ASC
                 LIMIT 1",
                params![MAX_SYNC_ATTEMPTS],
                |row| {
                    Ok(QueuedLabelEdit {
                        remote_id: row.get(0)?,
                        name: row.get(1)?,
                        color_hex: row.get(2)?,
                        list_type: row.get(3)?,
                        deleted: row.get::<_, i64>(4)? != 0,
                        updated_at: row.get(5)?,
                        mutation_id: row.get(6)?,
                    })
                },
            )
            .optional()
    }

    /// Removes a queued `label_edit` only if its exact sent `mutation_id` is
    /// still the current row.
    pub fn ack_label_edit(&self, remote_id: &str, mutation_id: i64) -> Result<()> {
        self.connection.execute(
            "DELETE FROM label_edit_queue WHERE remote_id = ?1 AND revision = ?2",
            params![remote_id, mutation_id],
        )?;
        Ok(())
    }

    /// Records a failed delivery attempt for `label_edit` on `mutation_id`.
    pub fn fail_label_edit(&self, remote_id: &str, mutation_id: i64) -> Result<()> {
        self.connection.execute(
            "UPDATE label_edit_queue
             SET attempts = attempts + 1
             WHERE remote_id = ?1 AND revision = ?2",
            params![remote_id, mutation_id],
        )?;
        Ok(())
    }

    /// Next eligible queued outbound `label_jid` mutation.
    pub fn next_queued_label_association(&self) -> Result<Option<QueuedLabelAssociation>> {
        self.connection
            .query_row(
                "SELECT remote_id, chat, labeled, updated_at, revision
                 FROM label_association_queue
                 WHERE attempts < ?1
                 ORDER BY attempts ASC, updated_at ASC, rowid ASC
                 LIMIT 1",
                params![MAX_SYNC_ATTEMPTS],
                |row| {
                    Ok(QueuedLabelAssociation {
                        remote_id: row.get(0)?,
                        chat: row.get(1)?,
                        labeled: row.get::<_, i64>(2)? != 0,
                        updated_at: row.get(3)?,
                        mutation_id: row.get(4)?,
                    })
                },
            )
            .optional()
    }

    /// Removes a queued `label_jid` mutation only if its exact sent `mutation_id`
    /// is still the current row.
    pub fn ack_label_association(
        &self,
        remote_id: &str,
        chat: &str,
        mutation_id: i64,
    ) -> Result<()> {
        self.connection.execute(
            "DELETE FROM label_association_queue
             WHERE remote_id = ?1 AND chat = ?2 AND revision = ?3",
            params![remote_id, chat, mutation_id],
        )?;
        Ok(())
    }

    /// Records a failed delivery attempt for `label_jid` on `mutation_id`.
    pub fn fail_label_association(
        &self,
        remote_id: &str,
        chat: &str,
        mutation_id: i64,
    ) -> Result<()> {
        self.connection.execute(
            "UPDATE label_association_queue
             SET attempts = attempts + 1
             WHERE remote_id = ?1 AND chat = ?2 AND revision = ?3",
            params![remote_id, chat, mutation_id],
        )?;
        Ok(())
    }

    /// Next eligible queued outbound `label_reordering` mutation.
    pub fn next_queued_label_reorder(&self) -> Result<Option<QueuedLabelReorder>> {
        let row: Option<(i64, i64, String)> = self
            .connection
            .query_row(
                "SELECT updated_at, mutation_id, sorted_label_ids FROM label_reorder_queue
                 WHERE id = 1 AND attempts < ?1",
                params![MAX_SYNC_ATTEMPTS],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let Some((updated_at, mutation_id, stored_ids)) = row else {
            return Ok(None);
        };
        let current_ids = self.synced_remote_label_ids()?;
        let live_set: HashSet<i32> = current_ids.iter().copied().collect();
        let parsed: Vec<i32> = stored_ids
            .split(',')
            .filter_map(|part| part.trim().parse::<i32>().ok())
            .filter(|id| live_set.contains(id))
            .collect();
        let sorted_label_ids = if stored_ids.trim().is_empty() {
            current_ids
        } else {
            parsed
        };
        if sorted_label_ids.is_empty() {
            self.ack_label_reorder(mutation_id)?;
            return Ok(None);
        }
        Ok(Some(QueuedLabelReorder {
            sorted_label_ids,
            updated_at,
            mutation_id,
        }))
    }

    /// Acknowledges a queued `label_reordering` mutation by exact `mutation_id`.
    pub fn ack_label_reorder(&self, mutation_id: i64) -> Result<()> {
        self.connection.execute(
            "DELETE FROM label_reorder_queue WHERE id = 1 AND mutation_id = ?1",
            params![mutation_id],
        )?;
        Ok(())
    }

    /// Records a failed delivery attempt for `label_reordering`.
    pub fn fail_label_reorder(&self, mutation_id: i64) -> Result<()> {
        self.connection.execute(
            "UPDATE label_reorder_queue
             SET attempts = attempts + 1
             WHERE id = 1 AND mutation_id = ?1",
            params![mutation_id],
        )?;
        Ok(())
    }

    fn synced_remote_label_ids(&self) -> Result<Vec<i32>> {
        let mut stmt = self.connection.prepare(
            "SELECT remote_id FROM local_labels
             WHERE remote_id IS NOT NULL
             ORDER BY position ASC, created_at ASC, rowid ASC",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut ids = Vec::new();
        for row in rows {
            if let Ok(parsed) = row?.parse::<i32>() {
                ids.push(parsed);
            }
        }
        Ok(ids)
    }

    pub(super) fn next_mutation_id(&self) -> Result<i64> {
        let current: i64 = self
            .meta(LABEL_MUTATION_SEQ)?
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let next = current.saturating_add(1);
        self.set_meta(LABEL_MUTATION_SEQ, &next.to_string())?;
        Ok(next)
    }

    fn next_label_position(&self) -> Result<i64> {
        let next: i64 = self.connection.query_row(
            "SELECT COALESCE(MAX(position), -1) + 1 FROM local_labels",
            [],
            |row| row.get(0),
        )?;
        Ok(next)
    }

    fn enqueue_label_edit(
        &self,
        remote_id: &str,
        name: &str,
        color: &str,
        list_type: i32,
        deleted: bool,
        updated_at: i64,
    ) -> Result<()> {
        let mutation_id = self.next_mutation_id()?;
        self.connection.execute(
            "INSERT INTO label_edit_queue
                (remote_id, name, color, list_type, deleted, updated_at, revision, attempts)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0)
             ON CONFLICT(remote_id) DO UPDATE SET
                name = excluded.name,
                color = excluded.color,
                list_type = excluded.list_type,
                deleted = excluded.deleted,
                updated_at = MAX(label_edit_queue.updated_at, excluded.updated_at),
                revision = excluded.revision,
                attempts = 0",
            params![
                remote_id,
                name,
                color,
                list_type,
                deleted,
                updated_at,
                mutation_id
            ],
        )?;
        Ok(())
    }

    fn enqueue_label_association(
        &self,
        remote_id: &str,
        chat: &str,
        labeled: bool,
        updated_at: i64,
    ) -> Result<()> {
        let mutation_id = self.next_mutation_id()?;
        self.connection.execute(
            "INSERT INTO label_association_queue
                (remote_id, chat, labeled, updated_at, revision, attempts)
             VALUES (?1, ?2, ?3, ?4, ?5, 0)
             ON CONFLICT(remote_id, chat) DO UPDATE SET
                labeled = excluded.labeled,
                updated_at = MAX(label_association_queue.updated_at, excluded.updated_at),
                revision = excluded.revision,
                attempts = 0",
            params![remote_id, chat, labeled, updated_at, mutation_id],
        )?;
        Ok(())
    }

    fn pending_reorder_timestamp(&self) -> Result<Option<i64>> {
        self.connection
            .query_row(
                "SELECT updated_at FROM label_reorder_queue WHERE id = 1",
                [],
                |row| row.get(0),
            )
            .optional()
    }

    fn enqueue_label_reorder(&self, updated_at: i64, sorted_label_ids: &[i32]) -> Result<()> {
        let mutation_id = self.next_mutation_id()?;
        let encoded: String = sorted_label_ids
            .iter()
            .map(i32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        self.connection.execute(
            "INSERT INTO label_reorder_queue (id, updated_at, mutation_id, attempts, sorted_label_ids)
             VALUES (1, ?1, ?2, 0, ?3)
             ON CONFLICT(id) DO UPDATE SET
                updated_at = MAX(label_reorder_queue.updated_at, excluded.updated_at),
                mutation_id = excluded.mutation_id,
                attempts = 0,
                sorted_label_ids = excluded.sorted_label_ids",
            params![updated_at, mutation_id, encoded],
        )?;
        Ok(())
    }

    fn record_provisional_chat_label(
        &self,
        label_id: &str,
        chat: &str,
        labeled: bool,
        updated_at: i64,
    ) -> Result<()> {
        self.connection.execute(
            "INSERT INTO provisional_chat_labels (label_id, chat, labeled, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(label_id, chat) DO UPDATE SET
                labeled = excluded.labeled,
                updated_at = MAX(provisional_chat_labels.updated_at, excluded.updated_at)",
            params![label_id, chat, labeled, updated_at],
        )?;
        Ok(())
    }

    fn record_chat_label_state(
        &self,
        remote_id: &str,
        chat: &str,
        labeled: bool,
        updated_at: i64,
    ) -> Result<()> {
        self.connection.execute(
            "INSERT INTO chat_label_state (remote_id, chat, labeled, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(remote_id, chat) DO UPDATE SET
                labeled = excluded.labeled,
                updated_at = excluded.updated_at
             WHERE excluded.updated_at >= chat_label_state.updated_at",
            params![remote_id, chat, labeled, updated_at],
        )?;
        Ok(())
    }

    fn record_tombstone(&self, remote_id: &str, deleted_at: i64) -> Result<()> {
        self.connection.execute(
            "INSERT INTO label_tombstones (remote_id, deleted_at)
             VALUES (?1, ?2)
             ON CONFLICT(remote_id) DO UPDATE SET
                deleted_at = MAX(label_tombstones.deleted_at, excluded.deleted_at)",
            params![remote_id, deleted_at],
        )?;
        Ok(())
    }

    /// Reconciles timestamped provisional local chat toggles AND any pre-existing
    /// non-channel local assignments when a local label becomes linked to `remote_id`.
    fn reconcile_provisional_and_existing_chats(
        &self,
        local_id: &str,
        remote_id: &str,
        fallback_at_ms: i64,
    ) -> Result<Vec<String>> {
        let mut touched = Vec::new();
        let provisional: Vec<(String, bool, i64)> = {
            let mut stmt = self.connection.prepare(
                "SELECT chat, labeled, updated_at FROM provisional_chat_labels WHERE label_id = ?1",
            )?;
            stmt.query_map(params![local_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)? != 0,
                    row.get::<_, i64>(2)?,
                ))
            })?
            .collect::<Result<_>>()?
        };
        self.connection.execute(
            "DELETE FROM provisional_chat_labels WHERE label_id = ?1",
            params![local_id],
        )?;

        let mut handled_chats = HashSet::new();
        for (chat, labeled, prov_at) in provisional {
            if chat.ends_with("@newsletter") {
                continue;
            }
            handled_chats.insert(chat.clone());
            let phone_state: Option<(bool, i64)> = self
                .connection
                .query_row(
                    "SELECT labeled, updated_at FROM chat_label_state
                     WHERE remote_id = ?1 AND chat = ?2",
                    params![remote_id, chat],
                    |row| Ok((row.get::<_, i64>(0)? != 0, row.get::<_, i64>(1)?)),
                )
                .optional()?;
            if let Some((phone_labeled, phone_at)) = phone_state
                && phone_at > prov_at
            {
                // Newer phone state wins over older offline provisional toggle.
                let changed = if phone_labeled {
                    self.connection.execute(
                        "INSERT OR IGNORE INTO local_chat_labels (chat, label) VALUES (?1, ?2)",
                        params![chat, local_id],
                    )? > 0
                } else {
                    self.connection.execute(
                        "DELETE FROM local_chat_labels WHERE chat = ?1 AND label = ?2",
                        params![chat, local_id],
                    )? > 0
                };
                if changed {
                    touched.push(chat);
                }
                continue;
            }
            // Local provisional intent wins (or phone has no record yet): apply & queue.
            let changed = if labeled {
                self.connection.execute(
                    "INSERT OR IGNORE INTO local_chat_labels (chat, label) VALUES (?1, ?2)",
                    params![chat, local_id],
                )? > 0
            } else {
                self.connection.execute(
                    "DELETE FROM local_chat_labels WHERE chat = ?1 AND label = ?2",
                    params![chat, local_id],
                )? > 0
            };
            if changed {
                touched.push(chat.clone());
            }
            self.record_chat_label_state(remote_id, &chat, labeled, prov_at)?;
            self.enqueue_label_association(remote_id, &chat, labeled, prov_at)?;
        }

        // Queue any pre-upgrade local memberships that have no phone state yet.
        let chats = self.chats_with_label(local_id)?;
        for chat in chats {
            if chat.ends_with("@newsletter") || handled_chats.contains(&chat) {
                continue;
            }
            let phone_state: Option<bool> = self
                .connection
                .query_row(
                    "SELECT labeled FROM chat_label_state WHERE remote_id = ?1 AND chat = ?2",
                    params![remote_id, chat],
                    |row| Ok(row.get::<_, i64>(0)? != 0),
                )
                .optional()?;
            if phone_state.is_some() {
                continue;
            }
            self.record_chat_label_state(remote_id, &chat, true, fallback_at_ms)?;
            self.enqueue_label_association(remote_id, &chat, true, fallback_at_ms)?;
        }
        Ok(touched)
    }

    fn restore_known_memberships(&self, remote_id: &str, local_id: &str) -> Result<Vec<String>> {
        let chats: Vec<String> = {
            let mut stmt = self.connection.prepare(
                "SELECT chat FROM chat_label_state WHERE remote_id = ?1 AND labeled = 1",
            )?;
            stmt.query_map(params![remote_id], |row| row.get::<_, String>(0))?
                .collect::<Result<_>>()?
        };
        let mut touched = Vec::new();
        for chat in chats {
            if self.connection.execute(
                "INSERT OR IGNORE INTO local_chat_labels (chat, label) VALUES (?1, ?2)",
                params![chat, local_id],
            )? > 0
            {
                touched.push(chat);
            }
        }
        Ok(touched)
    }

    fn chats_with_label(&self, label_id: &str) -> Result<Vec<String>> {
        let mut statement = self
            .connection
            .prepare("SELECT chat FROM local_chat_labels WHERE label = ?1")?;
        let rows = statement.query_map(params![label_id], |row| row.get::<_, String>(0))?;
        rows.collect()
    }

    fn next_remote_label_id(&self) -> Result<String> {
        let mut used: HashSet<i32> = HashSet::new();
        for query in [
            "SELECT remote_id FROM local_labels WHERE remote_id IS NOT NULL",
            "SELECT remote_id FROM label_edit_queue",
            "SELECT remote_id FROM label_tombstones",
            "SELECT remote_id FROM pending_remote_chat_labels",
            "SELECT remote_id FROM chat_label_state",
            "SELECT remote_id FROM reserved_remote_label_ids",
        ] {
            let mut stmt = self.connection.prepare(query)?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            for row in rows {
                if let Ok(id) = row?.parse::<i32>() {
                    used.insert(id);
                }
            }
        }
        let mut candidate = 1_i32;
        while used.contains(&candidate) {
            candidate = candidate.saturating_add(1);
        }
        Ok(candidate.to_string())
    }

    fn synced_label_id(&self, remote_id: &str) -> Result<String> {
        let base = format!("wa-{remote_id}");
        for suffix in 0..1000 {
            let id = if suffix == 0 {
                base.clone()
            } else {
                format!("{base}-{suffix}")
            };
            let taken: i64 = self.connection.query_row(
                "SELECT COUNT(*) FROM local_labels WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )?;
            if taken == 0 {
                return Ok(id);
            }
        }
        Ok(format!("{base}-{}", self.labels()?.len()))
    }

    /// Recomputes display `position` for synced labels using phone `remote_order`
    /// while keeping local-only / unlinked rows pinned in their current slots.
    /// When `preferred` is `Some((id, target_index))`, `id` is moved to exact
    /// synced slot `target_index` (clamped to the synced label count).
    fn recompute_synced_order(&self, preferred: Option<(&str, i32)>) -> Result<()> {
        struct Row {
            id: String,
            synced: bool,
            position: i64,
            remote_order: Option<i64>,
            created_at: i64,
            rowid: i64,
        }
        let rows: Vec<Row> = {
            let mut stmt = self.connection.prepare(
                "SELECT id, remote_id IS NOT NULL, position, remote_order, created_at, rowid
                 FROM local_labels
                 ORDER BY position ASC, created_at ASC, rowid ASC",
            )?;
            stmt.query_map([], |row| {
                Ok(Row {
                    id: row.get(0)?,
                    synced: row.get(1)?,
                    position: row.get(2)?,
                    remote_order: row.get(3)?,
                    created_at: row.get(4)?,
                    rowid: row.get(5)?,
                })
            })?
            .collect::<Result<_>>()?
        };

        let mut synced_slots: Vec<usize> = Vec::new();
        let mut synced_rows: Vec<&Row> = Vec::new();
        for (slot, row) in rows.iter().enumerate() {
            if row.synced {
                synced_slots.push(slot);
                synced_rows.push(row);
            }
        }
        if synced_rows.is_empty() {
            return Ok(());
        }

        let mut synced_ids: Vec<String> = if let Some((target_id, target_index)) = preferred {
            let mut ids: Vec<String> = synced_rows.iter().map(|r| r.id.clone()).collect();
            if let Some(current) = ids.iter().position(|id| id == target_id) {
                let desired = usize::try_from(target_index)
                    .unwrap_or(0)
                    .min(ids.len().saturating_sub(1));
                if current != desired {
                    let moved = ids.remove(current);
                    ids.insert(desired, moved);
                }
            }
            ids
        } else {
            synced_rows.sort_by_key(|r| {
                (
                    r.remote_order.unwrap_or(i64::MAX),
                    r.position,
                    r.created_at,
                    r.rowid,
                )
            });
            synced_rows.into_iter().map(|r| r.id.clone()).collect()
        };

        let mut final_ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
        for (slot, synced_id) in synced_slots.into_iter().zip(synced_ids.drain(..)) {
            final_ids[slot] = synced_id;
        }
        for (pos, label_id) in final_ids.into_iter().enumerate() {
            self.connection.execute(
                "UPDATE local_labels SET position = ?2 WHERE id = ?1",
                params![label_id, pos as i64],
            )?;
        }
        Ok(())
    }

    fn find_unlinked_label_by_name(&self, name: &str) -> Result<Option<String>> {
        let mut stmt = self.connection.prepare(
            "SELECT id, name FROM local_labels
             WHERE remote_id IS NULL AND local_only = 0
             ORDER BY position ASC, created_at ASC, rowid ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (id, existing_name) = row?;
            if names_match(&existing_name, name) {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }

    fn dedupe_remote_label_name(&self, name: &str, exclude_id: Option<&str>) -> Result<String> {
        let existing = self.labels()?;
        let is_taken = |candidate: &str| {
            existing.iter().any(|row| {
                exclude_id.is_none_or(|excluded| row.id != excluded)
                    && names_match(&row.name, candidate)
            })
        };
        if !is_taken(name) {
            return Ok(name.to_owned());
        }
        for n in 2..100 {
            let suffix = format!(" ({n})");
            let max_base = NAME_LIMIT.saturating_sub(suffix.chars().count());
            let base: String = name.chars().take(max_base).collect();
            let candidate = format!("{base}{suffix}");
            if !is_taken(&candidate) {
                return Ok(candidate);
            }
        }
        Ok(name.to_owned())
    }

    fn materialize_pending_associations(
        &self,
        remote_id: &str,
        local_id: &str,
    ) -> Result<Vec<String>> {
        let pending: Vec<(String, bool, i64)> = {
            let mut stmt = self.connection.prepare(
                "SELECT chat, labeled, updated_at FROM pending_remote_chat_labels WHERE remote_id = ?1",
            )?;
            stmt.query_map(params![remote_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)? != 0,
                    row.get::<_, i64>(2)?,
                ))
            })?
            .collect::<Result<_>>()?
        };
        self.connection.execute(
            "DELETE FROM pending_remote_chat_labels WHERE remote_id = ?1",
            params![remote_id],
        )?;
        let mut touched = Vec::new();
        for (chat, labeled, at_ms) in pending {
            let state_at: Option<i64> = self
                .connection
                .query_row(
                    "SELECT updated_at FROM chat_label_state WHERE remote_id = ?1 AND chat = ?2",
                    params![remote_id, chat],
                    |row| row.get(0),
                )
                .optional()?;
            if state_at.is_some_and(|existing_at| at_ms < existing_at) {
                continue;
            }
            self.record_chat_label_state(remote_id, &chat, labeled, at_ms)?;
            let changed = if labeled {
                self.connection.execute(
                    "INSERT OR IGNORE INTO local_chat_labels (chat, label) VALUES (?1, ?2)",
                    params![chat, local_id],
                )? > 0
            } else {
                self.connection.execute(
                    "DELETE FROM local_chat_labels WHERE chat = ?1 AND label = ?2",
                    params![chat, local_id],
                )? > 0
            };
            if changed {
                touched.push(chat);
            }
        }
        Ok(touched)
    }

    /// An id that is free, derived from the creation time.
    fn label_id(&self, created_at: i64) -> Result<String> {
        for suffix in 0..1000 {
            let id = if suffix == 0 {
                format!("label-{created_at}")
            } else {
                format!("label-{created_at}-{suffix}")
            };
            let taken: i64 = self.connection.query_row(
                "SELECT COUNT(*) FROM local_labels WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )?;
            if taken == 0 {
                return Ok(id);
            }
        }
        Ok(format!("label-{created_at}-{}", self.labels()?.len()))
    }
}

/// Trims a label name and caps its length.
fn clean_name(name: &str) -> String {
    name.trim().chars().take(NAME_LIMIT).collect()
}

/// Normalises `#rgb`, `#rrggbb`, `rgb` and `rrggbb` to `#rrggbb`.
///
/// Anything else falls back to [`DEFAULT_COLOR`], so a stray paste cannot make
/// a label invisible.
pub fn clean_color(color: &str) -> String {
    let raw = color.trim().trim_start_matches('#');
    let expanded = match raw.len() {
        3 => raw.chars().flat_map(|c| [c, c]).collect::<String>(),
        6 => raw.to_owned(),
        _ => return DEFAULT_COLOR.to_owned(),
    };
    if !expanded.chars().all(|c| c.is_ascii_hexdigit()) {
        return DEFAULT_COLOR.to_owned();
    }
    format!("#{}", expanded.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn archive() -> Archive {
        Archive::in_memory().expect("opens")
    }

    #[test]
    fn labels_are_created_in_order_and_names_are_unique() {
        let archive = archive();
        let first = archive
            .create_label("Novos Clientes", "#FF8800", 10)
            .expect("create")
            .expect("created");
        assert_eq!(first.name, "Novos Clientes");
        assert_eq!(first.color_hex, "#ff8800", "colours normalise");
        assert_eq!(first.created_at, 10);
        assert!(!first.synced);
        let second = archive
            .create_label("Pagamento Pendente", "3b82f6", 20)
            .expect("create")
            .expect("created");
        assert_eq!(second.color_hex, "#3b82f6", "a bare hex is accepted");
        assert!(
            archive
                .create_label("novos clientes", "#000000", 30)
                .expect("create")
                .is_none(),
            "names are unique regardless of case"
        );
        // Unicode case folding prevents duplicates outside ASCII too.
        let accented = archive
            .create_label("Équipe", "#3b82f6", 35)
            .expect("create")
            .expect("created");
        assert_eq!(accented.name, "Équipe");
        assert!(
            archive
                .create_label("équipe", "#000000", 36)
                .expect("create")
                .is_none()
        );
        assert!(
            archive
                .create_label("   ", "#000000", 40)
                .expect("create")
                .is_none()
        );
        assert_eq!(archive.labels().expect("labels").len(), 3);
    }

    #[test]
    fn the_ceiling_is_twenty_labels() {
        let archive = archive();
        for index in 0..LABEL_LIMIT {
            assert!(
                archive
                    .create_label(&format!("Label {index}"), "#101010", index as i64)
                    .expect("create")
                    .is_some(),
                "label {index} fits"
            );
        }
        assert!(
            archive
                .create_label("One too many", "#101010", 99)
                .expect("create")
                .is_none(),
            "the twenty-first label is refused"
        );
        assert_eq!(archive.labels().expect("labels").len(), LABEL_LIMIT);
    }

    #[test]
    fn a_chat_can_wear_several_labels_and_deleting_one_takes_it_off() {
        let archive = archive();
        archive
            .ensure_chat("1@s.whatsapp.net", "Ana")
            .expect("chat");
        archive
            .ensure_chat("2@s.whatsapp.net", "Bia")
            .expect("chat");
        let work = archive
            .create_label("Trabalho", "#111111", 1)
            .expect("create")
            .expect("created");
        let money = archive
            .create_label("Dinheiro", "#222222", 2)
            .expect("create")
            .expect("created");
        archive
            .set_chat_labels("1@s.whatsapp.net", &[work.id.clone(), money.id.clone()])
            .expect("assign");
        archive
            .set_chat_labels("2@s.whatsapp.net", std::slice::from_ref(&money.id))
            .expect("assign");
        assert_eq!(
            archive.chat_labels("1@s.whatsapp.net").expect("labels"),
            vec![work.id.clone(), money.id.clone()]
        );
        assert_eq!(
            archive.chat_labels("2@s.whatsapp.net").expect("labels"),
            vec![money.id.clone()],
            "the money label is on both chats"
        );

        archive
            .set_chat_labels("1@s.whatsapp.net", std::slice::from_ref(&work.id))
            .expect("assign");
        assert_eq!(
            archive.chat_labels("1@s.whatsapp.net").expect("labels"),
            vec![work.id.clone()]
        );
        assert!(archive.delete_label(&money.id).expect("delete"));
        assert!(
            archive
                .chat_labels("2@s.whatsapp.net")
                .expect("labels")
                .is_empty(),
            "deleting a label takes it off every chat"
        );
        assert_eq!(archive.labels().expect("labels").len(), 1);
    }

    #[test]
    fn labels_made_in_the_same_second_keep_their_order() {
        let archive = archive();
        for name in ["Zeta", "Alpha", "Mid"] {
            archive
                .create_label(name, "#111111", 7)
                .expect("create")
                .expect("created");
        }
        let names: Vec<String> = archive
            .labels()
            .expect("labels")
            .into_iter()
            .map(|label| label.name)
            .collect();
        assert_eq!(names, ["Zeta", "Alpha", "Mid"]);
    }

    #[test]
    fn a_deleted_label_cannot_be_put_back_on_a_chat() {
        let archive = archive();
        archive
            .ensure_chat("1@s.whatsapp.net", "Ana")
            .expect("chat");
        archive
            .set_chat_labels("1@s.whatsapp.net", &["label-gone".to_owned()])
            .expect("assign");
        let stored: i64 = archive
            .connection
            .query_row("SELECT COUNT(*) FROM local_chat_labels", [], |row| {
                row.get(0)
            })
            .expect("count");
        assert_eq!(stored, 0);
    }

    #[test]
    fn colours_fall_back_to_the_default() {
        assert_eq!(clean_color("#abc"), "#aabbcc");
        assert_eq!(clean_color("AABBCC"), "#aabbcc");
        assert_eq!(clean_color(""), DEFAULT_COLOR);
        assert_eq!(clean_color("not a colour"), DEFAULT_COLOR);
        assert_eq!(clean_color("#12345"), DEFAULT_COLOR);
    }

    #[test]
    fn wa_color_palette_round_trips_and_matches_nearest() {
        for (index, hex) in WA_LABEL_PALETTE.iter().enumerate() {
            assert_eq!(wa_color_hex(index as i32), *hex);
            assert_eq!(wa_color_index(hex), index as i32);
        }
        assert_eq!(wa_color_hex(-1), WA_LABEL_PALETTE[0]);
        assert_eq!(wa_color_index("#3a81f5"), 0);
    }

    #[test]
    fn local_only_labels_stay_local_until_promoted_and_reorder_queues_sync() {
        let archive = archive();
        archive.ensure_chat("1@s.whatsapp.net", "Ana").unwrap();
        archive.finalize_initial_label_sync(1_000).unwrap();

        // Local-only label never enqueues outbound mutations.
        let local = archive
            .create_label_and_queue("Private Notes", "#3b82f6", 10, 2_000, false)
            .unwrap()
            .unwrap();
        assert!(!local.synced);
        archive
            .toggle_chat_label_and_queue("1@s.whatsapp.net", &local.id, true, 2_100)
            .unwrap();
        assert!(archive.next_queued_label_edit().unwrap().is_none());
        assert!(archive.next_queued_label_association().unwrap().is_none());

        // Synced WhatsApp list enqueues immediately.
        let synced = archive
            .create_label_and_queue("Clients", "#22c55e", 11, 2_200, true)
            .unwrap()
            .unwrap();
        assert!(synced.synced);
        let edit = archive.next_queued_label_edit().unwrap().unwrap();
        assert_eq!(edit.remote_id, "1");
        archive
            .ack_label_edit(&edit.remote_id, edit.mutation_id)
            .unwrap();

        // Promoting local label allocates ID "2" and queues both edit & existing chat!
        assert!(archive.promote_label_to_whatsapp(&local.id, 2_500).unwrap());
        let promoted_edit = archive.next_queued_label_edit().unwrap().unwrap();
        assert_eq!(promoted_edit.remote_id, "2");
        assert_eq!(promoted_edit.name, "Private Notes");
        let promoted_assoc = archive.next_queued_label_association().unwrap().unwrap();
        assert_eq!(promoted_assoc.remote_id, "2");
        assert_eq!(promoted_assoc.chat, "1@s.whatsapp.net");

        // Reordering moves Clients ahead of Private Notes and queues `label_reordering`.
        assert!(
            archive
                .reorder_label_and_queue(&synced.id, true, 3_000, true)
                .unwrap()
        );
        let names: Vec<String> = archive
            .labels()
            .unwrap()
            .into_iter()
            .map(|l| l.name)
            .collect();
        assert_eq!(names, ["Clients", "Private Notes"]);
        let reorder = archive.next_queued_label_reorder().unwrap().unwrap();
        assert_eq!(reorder.sorted_label_ids, vec![1, 2]);
    }

    #[test]
    fn offline_label_waits_for_phone_ids_and_respects_reserved_hidden_ids() {
        let archive = archive();
        archive.ensure_chat("1@s.whatsapp.net", "Ana").unwrap();

        // Hidden/inactive phone list ID "1" is reserved even though not imported.
        archive.reserve_remote_label_id("1").unwrap();

        let local = archive
            .create_label_and_queue("Work", "#ef4444", 10, 5_000, true)
            .unwrap()
            .unwrap();
        archive
            .toggle_chat_label_and_queue("1@s.whatsapp.net", &local.id, true, 5_100)
            .unwrap();
        assert!(archive.next_queued_label_edit().unwrap().is_none());

        // Phone already owns remote_id "2".
        archive
            .apply_phone_label_edit(
                "2",
                Some("Family"),
                "#22c55e",
                LIST_TYPE_CUSTOM,
                None,
                false,
                1_000,
            )
            .unwrap();

        // Finalizing allocates unused ID "3" (skipping reserved "1" and phone "2").
        archive.finalize_initial_label_sync(6_000).unwrap();
        let queued = archive.next_queued_label_edit().unwrap().unwrap();
        assert_eq!(queued.remote_id, "3");
        assert_eq!(queued.name, "Work");
        let assoc = archive.next_queued_label_association().unwrap().unwrap();
        assert_eq!(assoc.remote_id, "3");
        assert_eq!(assoc.chat, "1@s.whatsapp.net");
    }

    #[test]
    fn mutation_ids_survive_row_replacement_and_clock_skew_tombstones_hold() {
        let archive = archive();
        archive.finalize_initial_label_sync(1_000).unwrap();
        let created = archive
            .create_label_and_queue("Urgent", "#ef4444", 10, 5_000, true)
            .unwrap()
            .unwrap();
        let first = archive.next_queued_label_edit().unwrap().unwrap();

        // Newer phone rename retires queued edit.
        archive
            .apply_phone_label_edit(
                "1",
                Some("Priority"),
                "#22c55e",
                LIST_TYPE_CUSTOM,
                None,
                false,
                6_000,
            )
            .unwrap();
        assert!(archive.next_queued_label_edit().unwrap().is_none());

        // Local user renames again before the first in-flight send returned.
        archive
            .update_label_and_queue(&created.id, "Critical", "#eab308", 6_500)
            .unwrap();
        let second = archive.next_queued_label_edit().unwrap().unwrap();
        assert!(second.mutation_id > first.mutation_id);
        // Stale ack from first send must NOT delete second queued rename!
        archive
            .ack_label_edit(&first.remote_id, first.mutation_id)
            .unwrap();
        assert_eq!(
            archive.next_queued_label_edit().unwrap().unwrap().name,
            "Critical"
        );

        // Local delete with backward clock (4_000 < stored 6_500) dates tombstone at 6_500
        // so replay of Priority at 6_000 cannot resurrect it!
        let (deleted, _) = archive.delete_label_and_queue(&created.id, 4_000).unwrap();
        assert!(deleted);
        let (resurrected, _) = archive
            .apply_phone_label_edit(
                "1",
                Some("Priority"),
                "#22c55e",
                LIST_TYPE_CUSTOM,
                None,
                false,
                6_000,
            )
            .unwrap();
        assert!(!resurrected);
        assert!(archive.labels().unwrap().is_empty());
    }

    #[test]
    fn recreating_deleted_list_restores_surviving_newer_membership() {
        let archive = archive();
        archive.ensure_chat("1@s.whatsapp.net", "Ana").unwrap();
        archive.finalize_initial_label_sync(1_000).unwrap();
        archive
            .apply_phone_label_edit(
                "5",
                Some("VIP"),
                "#eab308",
                LIST_TYPE_CUSTOM,
                None,
                false,
                150,
            )
            .unwrap();
        // Membership at 300, then delayed deletion at 200 (kept in chat_label_state at 300).
        archive
            .apply_phone_label_association("5", "1@s.whatsapp.net", true, 300)
            .unwrap();
        archive
            .apply_phone_label_edit("5", None, "#eab308", LIST_TYPE_CUSTOM, None, true, 200)
            .unwrap();
        // Valid definition at 250 recreates the list and restores surviving membership at 300.
        archive
            .apply_phone_label_edit(
                "5",
                Some("VIP"),
                "#eab308",
                LIST_TYPE_CUSTOM,
                None,
                false,
                250,
            )
            .unwrap();
        let label = archive.labels().unwrap().pop().unwrap();
        assert_eq!(
            archive.chat_labels("1@s.whatsapp.net").unwrap(),
            vec![label.id]
        );
    }

    #[test]
    fn explicit_local_label_is_never_adopted_and_clock_skew_replays_cannot_undo_edits() {
        let archive = archive();
        archive.ensure_chat("1@s.whatsapp.net", "Ana").unwrap();
        archive.finalize_initial_label_sync(1_000).unwrap();

        // User explicitly creates a local-only "Work" label and assigns Ana to it.
        let local = archive
            .create_label_and_queue("Work", "#3b82f6", 1, 1_100, false)
            .unwrap()
            .unwrap();
        archive
            .toggle_chat_label_and_queue("1@s.whatsapp.net", &local.id, true, 1_150)
            .unwrap();

        // Phone sends a synced list also named "Work": local-only label stays untouched and unsynced.
        archive
            .apply_phone_label_edit(
                "10",
                Some("Work"),
                "#22c55e",
                LIST_TYPE_CUSTOM,
                Some(0),
                false,
                2_000,
            )
            .unwrap();
        let labels = archive.labels().unwrap();
        assert_eq!(labels.len(), 2);
        assert!(
            !labels[0].synced,
            "explicit local-only label stays local and pinned in its slot"
        );
        assert!(labels[1].synced, "synced phone list stays separate");
        assert!(
            archive.next_queued_label_association().unwrap().is_none(),
            "local-only assignments must never leak to WhatsApp"
        );

        // Phone assigns Ana at 500, user renames & removes while clock reads 499.
        archive
            .apply_phone_label_edit(
                "11",
                Some("Clients"),
                "#eab308",
                LIST_TYPE_CUSTOM,
                None,
                false,
                500,
            )
            .unwrap();
        archive
            .apply_phone_label_association("11", "1@s.whatsapp.net", true, 500)
            .unwrap();
        let clients = archive
            .labels()
            .unwrap()
            .into_iter()
            .find(|l| l.name == "Clients")
            .unwrap();
        assert!(
            archive
                .update_label_and_queue(&clients.id, "VIP Clients", "#eab308", 499)
                .unwrap()
        );
        archive
            .toggle_chat_label_and_queue("1@s.whatsapp.net", &clients.id, false, 499)
            .unwrap();

        // Replaying the replaced 500 definition and 500 association must NOT undo local edits.
        archive
            .apply_phone_label_edit(
                "11",
                Some("Clients"),
                "#eab308",
                LIST_TYPE_CUSTOM,
                None,
                false,
                500,
            )
            .unwrap();
        archive
            .apply_phone_label_association("11", "1@s.whatsapp.net", true, 500)
            .unwrap();
        let kept = archive
            .labels()
            .unwrap()
            .into_iter()
            .find(|l| l.id == clients.id)
            .unwrap();
        assert_eq!(kept.name, "VIP Clients");
        assert!(
            !archive
                .chat_labels("1@s.whatsapp.net")
                .unwrap()
                .contains(&clients.id)
        );
        assert!(archive.next_queued_label_edit().unwrap().is_some());
        assert!(archive.next_queued_label_association().unwrap().is_some());

        // Explicit order_index on an existing synced list moves it to slot 0
        // among synced lists (keeping local-only labels pinned in their slots).
        archive
            .apply_phone_label_edit(
                "11",
                Some("VIP Clients"),
                "#eab308",
                LIST_TYPE_CUSTOM,
                Some(0),
                false,
                900,
            )
            .unwrap();
        let synced_only: Vec<String> = archive
            .labels()
            .unwrap()
            .into_iter()
            .filter(|l| l.synced)
            .map(|l| l.id)
            .collect();
        assert_eq!(synced_only[0], clients.id);
    }

    #[test]
    fn snapshot_order_colour_only_remote_name_pending_reorder_and_snapshot_deletions() {
        let archive = archive();
        archive.ensure_chat("1@s.whatsapp.net", "Ana").unwrap();

        // Explicit local-only label named "Work" sits at slot 0.
        let local = archive
            .create_label_and_queue("Work", "#3b82f6", 1, 100, false)
            .unwrap()
            .unwrap();

        // Out-of-order snapshot records arrive (order_index 2 before order_index 0).
        archive
            .apply_phone_label_edit_with_order_mode(
                "20",
                Some("Third"),
                "#eab308",
                LIST_TYPE_CUSTOM,
                Some(2),
                false,
                200,
                true,
            )
            .unwrap();
        archive
            .apply_phone_label_edit_with_order_mode(
                "21",
                Some("Work"),
                "#22c55e",
                LIST_TYPE_CUSTOM,
                Some(0),
                false,
                200,
                true,
            )
            .unwrap();
        archive
            .apply_phone_label_edit_with_order_mode(
                "22",
                Some("Second"),
                "#f97316",
                LIST_TYPE_CUSTOM,
                Some(1),
                false,
                200,
                true,
            )
            .unwrap();
        let seen: HashSet<String> = ["20", "21", "22"].into_iter().map(str::to_owned).collect();
        archive.finalize_label_snapshot(300, Some(&seen)).unwrap();

        // Local-only "Work" stays pinned at slot 0; synced lists sort by remote_order (0, 1, 2).
        let labels = archive.labels().unwrap();
        assert_eq!(labels[0].id, local.id);
        assert_eq!(labels[1].name, "Work (2)");
        assert_eq!(labels[2].name, "Second");
        assert_eq!(labels[3].name, "Third");

        // Colour-only edit on disambiguated "Work (2)" preserves phone's "Work" name on the wire.
        assert!(
            archive
                .update_label_and_queue(&labels[1].id, "Work (2)", "#ef4444", 400)
                .unwrap()
        );
        let edit = archive.next_queued_label_edit().unwrap().unwrap();
        assert_eq!(edit.name, "Work");
        archive
            .ack_label_edit(&edit.remote_id, edit.mutation_id)
            .unwrap();

        // Pending local reorder is preserved even if an equal-stamped phone definition replays.
        assert!(
            archive
                .reorder_label_and_queue(&labels[3].id, true, 500, true)
                .unwrap()
        );
        let queued_before = archive.next_queued_label_reorder().unwrap().unwrap();
        assert_eq!(queued_before.sorted_label_ids, vec![21, 20, 22]);
        archive
            .apply_phone_label_edit(
                "20",
                Some("Third"),
                "#eab308",
                LIST_TYPE_CUSTOM,
                Some(2),
                false,
                500,
            )
            .unwrap();
        let queued_after = archive.next_queued_label_reorder().unwrap().unwrap();
        assert_eq!(queued_after.sorted_label_ids, vec![21, 20, 22]);
        archive.ack_label_reorder(queued_after.mutation_id).unwrap();

        // A later complete snapshot missing remote ID "22" removes it and reports touched chats.
        archive
            .apply_phone_label_association("22", "1@s.whatsapp.net", true, 550)
            .unwrap();
        let smaller_seen: HashSet<String> = ["20", "21"].into_iter().map(str::to_owned).collect();
        let touched = archive
            .finalize_label_snapshot(600, Some(&smaller_seen))
            .unwrap();
        assert_eq!(touched, vec!["1@s.whatsapp.net".to_owned()]);
        assert!(archive.labels().unwrap().iter().all(|l| l.name != "Second"));
    }
}
