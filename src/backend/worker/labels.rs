//! Chat labels synced with WhatsApp Custom Lists and Business Labels.
//!
//! WhatsApp keeps lists and labels in the `regular` app-state collection:
//! - `label_edit`       (`["label_edit", labelId]`) -> `LabelEditAction`
//! - `label_jid`        (`["label_jid", labelId, chatJid]`) -> `LabelAssociationAction`
//! - `label_reordering` (`["label_reordering"]`) -> `LabelReorderingAction`
//!
//! Built-in filter lists (`UNREAD`, `GROUPS`, `FAVORITES`, `ARCHIVED`,
//! `LOCKED`, `CHANNELS`, `COMMUNITY`, etc.) already have dedicated filters or
//! tabs in ZapFast, so only user lists (`CUSTOM`), WhatsApp Business labels
//! (`NONE`, `PREDEFINED` when active and mutable), and deletions are synced.
//! All observed remote IDs are still reserved so local allocations never
//! collide with built-in or hidden phone lists.
//!
//! Existing lists on the phone may predate this computer's link, so the first
//! connection replays `WAPatchName::Regular` once as a snapshot before
//! allocating new remote IDs or flushing queued mutations (edits before
//! associations, then reordering; one request at a time with capped
//! exponential backoff).

use std::collections::VecDeque;

use super::*;
use crate::archive::{
    LIST_TYPE_CUSTOM, QueuedLabelAssociation, QueuedLabelEdit, QueuedLabelReorder, wa_color_hex,
    wa_color_index,
};
use wa::sync_action_value::label_edit_action::ListType;
use whatsapp_rust::schemas;

/// A local archive acknowledgement that failed after the server already
/// accepted the mutation; retried before pumping any further sends so the
/// mutation is never re-sent or stuck behind an error.
#[derive(Clone, Debug, PartialEq, Eq)]
enum PendingLabelAck {
    Edit {
        remote_id: String,
        mutation_id: i64,
    },
    Association {
        remote_id: String,
        chat: String,
        mutation_id: i64,
    },
    Reorder {
        mutation_id: i64,
    },
}

/// One label sync operation at a time, with capped exponential backoff.
#[derive(Default)]
pub(super) struct LabelSync {
    /// The one-time `regular` snapshot is running.
    reading: bool,
    /// Set if any inbound label write or batch commit failed during the active
    /// snapshot read; prevents marking the snapshot complete so recovery
    /// retries with backoff.
    read_had_error: bool,
    /// Active syncable remote label IDs observed during the current snapshot
    /// read, used to reconcile phone-deleted lists once the read completes.
    snapshot_seen_ids: HashSet<String>,
    /// Set once at least one `from_full_sync` record arrives during the active
    /// `regular` snapshot read, distinguishing a served snapshot from an empty
    /// unserved `synced` response.
    snapshot_served: bool,
    /// Set when `labels_synced_at` must be cleared before any outbound sends
    /// resume (for example after re-enabling sync or a failed write).
    needs_recovery: bool,
    /// Tracks whether the open archive batch wrote inbound label updates so a
    /// rolled-back commit triggers snapshot recovery.
    batch_wrote_labels: bool,
    /// An outbound `label_edit`, `label_jid`, or `label_reordering` mutation
    /// is in flight.
    sending: bool,
    /// Local queue acknowledgements that failed to persist after a remote
    /// mutation succeeded, retried before sending anything else.
    pending_acks: VecDeque<PendingLabelAck>,
    /// Set once the snapshot is complete and all outbound queues are observed
    /// empty so the periodic worker tick does not poll SQLite while idle.
    idle: bool,
    /// Set when the `regular` snapshot fails with a fatal app-state error
    /// (such as a MAC mismatch) so we stop re-triggering recovery loops until
    /// the next connection.
    snapshot_fatal: bool,
    retry_at: Option<Instant>,
    failures: u32,
}

impl LabelSync {
    pub(super) fn wake(&mut self) {
        self.idle = false;
    }

    pub(super) fn on_connected(&mut self) {
        self.snapshot_fatal = false;
        self.idle = false;
    }

    fn ready(&self, now: Instant) -> bool {
        !self.idle
            && !self.snapshot_fatal
            && !self.reading
            && !self.sending
            && self.retry_at.is_none_or(|retry| now >= retry)
    }

    fn settle(&mut self, success: bool, now: Instant) {
        self.idle = false;
        if success {
            self.failures = 0;
            self.retry_at = None;
        } else {
            self.failures = self.failures.saturating_add(1);
            let seconds = (30 * (1_u64 << (self.failures - 1).min(5))).min(15 * 60);
            self.retry_at = Some(now + Duration::from_secs(seconds));
            log::warn!("label sync paused; retrying in {seconds} seconds");
        }
    }
}

/// Whether an inbound `LabelEditAction` represents a user-facing custom list
/// or Business label that belongs in ZapFast's label bar.
fn is_syncable_list(action: &wa::sync_action_value::LabelEditAction) -> bool {
    if action.is_immutable == Some(true) || action.is_active == Some(false) {
        return false;
    }
    match action.r#type {
        None | Some(ListType::NONE | ListType::CUSTOM) => true,
        Some(ListType::PREDEFINED) => action
            .name
            .as_deref()
            .is_some_and(|name| !name.trim().is_empty()),
        Some(_) => false,
    }
}

fn wire_list_type(raw: i32) -> ListType {
    match raw {
        0 => ListType::NONE,
        4 => ListType::PREDEFINED,
        _ => ListType::CUSTOM,
    }
}

fn list_type_code(list_type: Option<ListType>) -> i32 {
    match list_type {
        Some(ListType::NONE) => 0,
        Some(ListType::PREDEFINED) => 4,
        Some(ListType::CUSTOM) | None => LIST_TYPE_CUSTOM,
        Some(_) => LIST_TYPE_CUSTOM,
    }
}

/// Builds the app-state payload for an outbound `label_edit` mutation.
pub(super) fn label_edit_value(edit: &QueuedLabelEdit, at_ms: i64) -> wa::SyncActionValue {
    let mut proto = wa::SyncActionValue::default();
    proto.label_edit_action = MessageField::some({
        let mut action = wa::sync_action_value::LabelEditAction::default();
        if edit.deleted {
            action.deleted = Some(true);
        } else {
            action.name = Some(edit.name.clone());
            action.color = Some(wa_color_index(&edit.color_hex));
            action.deleted = Some(false);
            action.is_active = Some(true);
            let lt = wire_list_type(edit.list_type);
            if lt != ListType::NONE {
                action.r#type = Some(lt);
            }
        }
        action
    });
    proto.timestamp = Some(at_ms);
    proto
}

/// Builds the app-state payload for an outbound `label_reordering` mutation.
pub(super) fn label_reorder_value(reorder: &QueuedLabelReorder, at_ms: i64) -> wa::SyncActionValue {
    let mut proto = wa::SyncActionValue::default();
    proto.label_reordering_action = MessageField::some({
        let mut action = wa::sync_action_value::LabelReorderingAction::default();
        action.sorted_label_ids = reorder.sorted_label_ids.clone();
        action
    });
    proto.timestamp = Some(at_ms);
    proto
}

impl Worker {
    /// Marks the current archive batch as committed cleanly for label tracking.
    pub(super) fn on_label_batch_committed(&mut self) {
        self.label_sync.batch_wrote_labels = false;
    }

    /// Propagates a rolled-back archive batch commit into label snapshot
    /// recovery so dropped inbound label writes are never silently lost.
    pub(super) fn on_label_batch_rollback(&mut self) {
        let had_writes = std::mem::take(&mut self.label_sync.batch_wrote_labels);
        if self.label_sync.reading {
            self.label_sync.read_had_error = true;
        } else if had_writes {
            self.schedule_label_recovery();
        }
    }

    /// Clears the initial-sync marker and schedules a snapshot recovery with
    /// backoff when a live inbound label write fails to persist.
    fn schedule_label_recovery(&mut self) {
        self.label_sync.needs_recovery = true;
        if let Err(error) = self.archive.clear_labels_synced_at() {
            log::warn!("could not schedule label snapshot recovery: {error}");
        } else {
            self.label_sync.needs_recovery = false;
        }
        self.label_sync.settle(false, Instant::now());
    }

    /// Updates the global WhatsApp Lists sync toggle. Pausing during an active
    /// snapshot marks that read incomplete; re-enabling schedules a snapshot
    /// recovery so inbound phone changes received while paused are replayed
    /// without overwriting unsent local edits. Outbound pumping resumes only
    /// once `labels_synced_at` has been cleared cleanly.
    pub(super) fn set_sync_whatsapp_lists(&mut self, enabled: bool) {
        let was_enabled = self.sync_whatsapp_lists;
        self.sync_whatsapp_lists = enabled;
        if !enabled {
            if self.label_sync.reading {
                self.label_sync.read_had_error = true;
            }
            return;
        }
        if !was_enabled {
            self.label_sync.needs_recovery = true;
            if let Err(error) = self.archive.clear_labels_synced_at() {
                log::warn!("could not schedule label snapshot recovery on re-enable: {error}");
                self.label_sync.settle(false, Instant::now());
                return;
            }
            self.label_sync.needs_recovery = false;
            self.label_sync.settle(true, Instant::now());
        }
        let _ = self.archive.retry_failed_label_sync();
        self.label_sync.on_connected();
        self.pump_labels();
    }

    /// Applies an inbound `label_edit` update from WhatsApp.
    /// Always reserves the remote ID (even for built-in/hidden lists) so local
    /// allocations never collide with it. Updates without an authoritative
    /// `action_timestamp` are otherwise ignored so synthetic timestamps cannot
    /// corrupt conflict ordering.
    pub(super) fn label_edit_update(&mut self, update: &wa_events::LabelEditUpdate) {
        if let Err(error) = self.archive.reserve_remote_label_id(&update.label_id) {
            if self.label_sync.reading {
                self.label_sync.read_had_error = true;
            }
            log::warn!("could not reserve remote label id: {error}");
        } else {
            self.label_sync.batch_wrote_labels = true;
        }
        if !self.sync_whatsapp_lists {
            if self.label_sync.reading {
                self.label_sync.read_had_error = true;
            } else {
                self.label_sync.needs_recovery = true;
                self.label_sync.wake();
                if self.archive.clear_labels_synced_at().is_ok() {
                    self.label_sync.needs_recovery = false;
                }
            }
            return;
        }
        if self.label_sync.reading && update.sync_origin.is_full_sync() {
            self.label_sync.snapshot_served = true;
        }
        let deleted = update.action.deleted.unwrap_or(false);
        if !deleted && !is_syncable_list(&update.action) {
            return;
        }
        if self.label_sync.reading && !deleted {
            self.label_sync
                .snapshot_seen_ids
                .insert(update.label_id.clone());
        }
        let Some(at_ms) = update.action_timestamp.map(|ts| ts.as_millis()) else {
            log::debug!("ignoring label_edit without authoritative timestamp");
            return;
        };
        let color_hex = update
            .action
            .color
            .map(wa_color_hex)
            .unwrap_or(crate::archive::DEFAULT_COLOR);
        let list_type = list_type_code(update.action.r#type);
        self.label_sync.batch_wrote_labels = true;
        match self.archive.apply_phone_label_edit_with_order_mode(
            &update.label_id,
            update.action.name.as_deref(),
            color_hex,
            list_type,
            update.action.order_index,
            deleted,
            at_ms,
            self.label_sync.reading,
        ) {
            Ok((changed, touched_chats)) => {
                if changed {
                    self.emit_labels();
                }
                for chat in touched_chats {
                    self.emit_chat(&chat);
                }
                if changed && !self.label_sync.reading {
                    self.label_sync.wake();
                    self.pump_labels();
                }
            }
            Err(error) => {
                if self.label_sync.reading {
                    self.label_sync.read_had_error = true;
                } else {
                    self.schedule_label_recovery();
                }
                log::warn!("could not apply phone label edit: {error}");
            }
        }
    }

    /// Applies an inbound `label_jid` association update from WhatsApp,
    /// resolving privacy LIDs through the store before writing.
    pub(super) async fn label_association_update(
        &mut self,
        update: &wa_events::LabelAssociationUpdate,
    ) {
        if !self.sync_whatsapp_lists {
            if self.label_sync.reading {
                self.label_sync.read_had_error = true;
            } else {
                self.label_sync.needs_recovery = true;
                self.label_sync.wake();
                if self.archive.clear_labels_synced_at().is_ok() {
                    self.label_sync.needs_recovery = false;
                }
            }
            return;
        }
        if self.label_sync.reading && update.sync_origin.is_full_sync() {
            self.label_sync.snapshot_served = true;
        }
        let chat = self.canonical_sync_chat(&update.chat_jid).await;
        if chat.ends_with("@newsletter") {
            return;
        }
        let Some(at_ms) = update.action_timestamp.map(|ts| ts.as_millis()) else {
            log::debug!("ignoring label_jid without authoritative timestamp");
            return;
        };
        let labeled = update.action.labeled.unwrap_or(false);
        self.label_sync.batch_wrote_labels = true;
        match self
            .archive
            .apply_phone_label_association(&update.label_id, &chat, labeled, at_ms)
        {
            Ok(true) => self.emit_chat(&chat),
            Ok(false) => {}
            Err(error) => {
                if self.label_sync.reading {
                    self.label_sync.read_had_error = true;
                } else {
                    self.schedule_label_recovery();
                }
                log::warn!("could not apply phone label association: {error}");
            }
        }
    }

    /// Creates a label locally and, when `sync` is requested and global list
    /// sync is enabled, queues it as a WhatsApp List.
    pub(super) fn create_synced_label(&mut self, name: String, color_hex: String, sync: bool) {
        let now_ms = jiff::Timestamp::now().as_millisecond();
        let sync_as_list = sync && self.sync_whatsapp_lists;
        match self.archive.create_label_and_queue(
            &name,
            &color_hex,
            crate::util::now(),
            now_ms,
            sync_as_list,
        ) {
            Ok(Some(_)) => {
                self.emit_labels();
                self.label_sync.wake();
                self.pump_labels();
            }
            Ok(None) => log::info!("label not created: full, empty, or taken"),
            Err(error) => log::warn!("could not create label: {error}"),
        }
    }

    /// Promotes a local-only label so it syncs as a WhatsApp List.
    pub(super) fn promote_label_to_whatsapp(&mut self, id: String) {
        let now_ms = jiff::Timestamp::now().as_millisecond();
        match self.archive.promote_label_to_whatsapp(&id, now_ms) {
            Ok(true) => {
                self.emit_labels();
                self.label_sync.wake();
                self.pump_labels();
            }
            Ok(false) => {}
            Err(error) => log::warn!("could not promote label to WhatsApp list: {error}"),
        }
    }

    /// Renames/recolours a label locally and queues it for WhatsApp sync when
    /// the label is synced.
    pub(super) fn update_synced_label(&mut self, id: String, name: String, color_hex: String) {
        let now_ms = jiff::Timestamp::now().as_millisecond();
        match self
            .archive
            .update_label_and_queue(&id, &name, &color_hex, now_ms)
        {
            Ok(true) => {
                self.emit_labels();
                self.label_sync.wake();
                self.pump_labels();
            }
            Ok(false) => log::info!("label not updated: gone, empty, or taken"),
            Err(error) => log::warn!("could not update label: {error}"),
        }
    }

    /// Moves a label up or down in display order and queues a
    /// `label_reordering` sync for synced WhatsApp Lists.
    pub(super) fn reorder_synced_label(&mut self, id: String, up: bool) {
        let now_ms = jiff::Timestamp::now().as_millisecond();
        match self
            .archive
            .reorder_label_and_queue(&id, up, now_ms, self.sync_whatsapp_lists)
        {
            Ok(true) => {
                self.emit_labels();
                self.label_sync.wake();
                self.pump_labels();
            }
            Ok(false) => {}
            Err(error) => log::warn!("could not reorder label: {error}"),
        }
    }

    /// Deletes a label locally and queues deletion for WhatsApp sync when
    /// synced.
    pub(super) fn delete_synced_label(&mut self, id: String) {
        let now_ms = jiff::Timestamp::now().as_millisecond();
        match self.archive.delete_label_and_queue(&id, now_ms) {
            Ok((true, touched_chats)) => {
                self.emit_labels();
                for chat in touched_chats {
                    self.emit_chat(&chat);
                }
                self.label_sync.wake();
                self.pump_labels();
            }
            Ok((false, _)) => {}
            Err(error) => log::warn!("could not delete label: {error}"),
        }
    }

    /// Adds or removes one label on a chat without touching other labels.
    pub(super) fn toggle_synced_chat_label(&mut self, chat: String, label: String, assigned: bool) {
        let now_ms = jiff::Timestamp::now().as_millisecond();
        if let Err(error) = self
            .archive
            .toggle_chat_label_and_queue(&chat, &label, assigned, now_ms)
        {
            log::warn!("could not toggle label: {error}");
        }
        self.emit_chat(&chat);
        self.label_sync.wake();
        self.pump_labels();
    }

    /// Updates a chat's labels locally and queues diffed `label_jid` updates.
    pub(super) fn set_synced_chat_labels(&mut self, chat: String, labels: Vec<String>) {
        let now_ms = jiff::Timestamp::now().as_millisecond();
        if let Err(error) = self
            .archive
            .set_chat_labels_and_queue(&chat, &labels, now_ms)
        {
            log::warn!("could not assign labels: {error}");
        }
        self.emit_chat(&chat);
        self.label_sync.wake();
        self.pump_labels();
    }

    /// Retries any local queue acknowledgements whose previous write failed.
    /// Returns `true` when all pending acknowledgements are flushed cleanly.
    fn flush_pending_label_acks(&mut self, now: Instant) -> bool {
        while let Some(ack) = self.label_sync.pending_acks.pop_front() {
            let result = match &ack {
                PendingLabelAck::Edit {
                    remote_id,
                    mutation_id,
                } => self.archive.ack_label_edit(remote_id, *mutation_id),
                PendingLabelAck::Association {
                    remote_id,
                    chat,
                    mutation_id,
                } => self
                    .archive
                    .ack_label_association(remote_id, chat, *mutation_id),
                PendingLabelAck::Reorder { mutation_id } => {
                    self.archive.ack_label_reorder(*mutation_id)
                }
            };
            if let Err(error) = result {
                log::warn!("could not persist deferred label sync ack: {error}");
                self.label_sync.pending_acks.push_front(ack);
                self.label_sync.settle(false, now);
                return false;
            }
        }
        true
    }

    /// Replays the phone's `regular` label snapshot once, then flushes queued
    /// label edits before queued chat associations and reordering.
    pub(super) fn pump_labels(&mut self) {
        let now = Instant::now();
        if !self.sync_whatsapp_lists
            || !matches!(self.status, LinkStatus::Connected)
            || !self.label_sync.ready(now)
        {
            return;
        }
        if !self.flush_pending_label_acks(now) {
            return;
        }
        if self.label_sync.needs_recovery {
            if let Err(error) = self.archive.clear_labels_synced_at() {
                log::warn!("could not clear label snapshot marker for recovery: {error}");
                self.label_sync.settle(false, now);
                return;
            }
            self.label_sync.needs_recovery = false;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        match self.archive.labels_synced_at() {
            Ok(Some(_)) => {}
            Ok(None) => {
                self.label_sync.reading = true;
                self.label_sync.read_had_error = false;
                self.label_sync.snapshot_seen_ids.clear();
                self.label_sync.snapshot_served = false;
                let sender = self.wa_sender.clone();
                let generation = self.privacy_generation;
                tokio::spawn(async move {
                    use whatsapp_rust::WAPatchName;
                    let (complete, fatal) = match client
                        .resync_app_state(
                            [WAPatchName::Regular],
                            whatsapp_rust::AppStateResyncMode::Snapshot,
                        )
                        .await
                    {
                        Ok(report) => (
                            report.synced.contains(&WAPatchName::Regular),
                            report.fatal.contains(&WAPatchName::Regular),
                        ),
                        Err(error) => {
                            let message = error.to_string();
                            let fatal = message.contains("MAC mismatch");
                            log::warn!("could not read labels from the phone: {message}");
                            (false, fatal)
                        }
                    };
                    let _ = sender.send(RuntimeEvent::LabelsRead {
                        generation,
                        complete,
                        fatal,
                    });
                });
                return;
            }
            Err(error) => {
                log::warn!("could not read label sync state: {error}");
                self.label_sync.settle(false, now);
                return;
            }
        }

        match self.archive.next_queued_label_edit() {
            Ok(Some(edit)) => {
                self.label_sync.sending = true;
                let commands = self.commands.clone();
                let session = self.privacy_generation;
                tokio::spawn(async move {
                    let at_ms = jiff::Timestamp::now().as_millisecond();
                    let value = label_edit_value(&edit, at_ms);
                    let result = client
                        .send_app_state_action(
                            &schemas::LABEL_EDIT,
                            &[edit.remote_id.as_str()],
                            &value,
                        )
                        .await;
                    if let Err(error) = &result {
                        log::debug!("label edit not synced: {error}");
                    }
                    let _ = commands.send(Command::LabelEditSent {
                        session,
                        remote_id: edit.remote_id,
                        mutation_id: edit.mutation_id,
                        success: result.is_ok(),
                    });
                });
                return;
            }
            Ok(None) => {}
            Err(error) => {
                log::warn!("could not read queued label edit: {error}");
                self.label_sync.settle(false, now);
                return;
            }
        }

        match self.archive.next_queued_label_association() {
            Ok(Some(assoc)) => {
                self.send_label_association(client, assoc);
                return;
            }
            Ok(None) => {}
            Err(error) => {
                log::warn!("could not read queued label association: {error}");
                self.label_sync.settle(false, now);
                return;
            }
        }

        match self.archive.next_queued_label_reorder() {
            Ok(Some(reorder)) => {
                self.send_label_reorder(client, reorder);
            }
            Ok(None) => {
                self.label_sync.idle = true;
            }
            Err(error) => {
                log::warn!("could not read queued label reorder: {error}");
                self.label_sync.settle(false, now);
            }
        }
    }

    fn send_label_association(&mut self, client: Arc<Client>, assoc: QueuedLabelAssociation) {
        let Some(jid) = Self::jid_of(&assoc.chat) else {
            if let Err(error) =
                self.archive
                    .ack_label_association(&assoc.remote_id, &assoc.chat, assoc.mutation_id)
            {
                log::warn!("could not drop unparseable label chat association: {error}");
                self.label_sync
                    .pending_acks
                    .push_back(PendingLabelAck::Association {
                        remote_id: assoc.remote_id,
                        chat: assoc.chat,
                        mutation_id: assoc.mutation_id,
                    });
                self.label_sync.settle(false, Instant::now());
                return;
            }
            self.pump_labels();
            return;
        };
        self.label_sync.sending = true;
        let commands = self.commands.clone();
        let session = self.privacy_generation;
        tokio::spawn(async move {
            let result = if assoc.labeled {
                client.labels().add_chat_label(&assoc.remote_id, &jid).await
            } else {
                client
                    .labels()
                    .remove_chat_label(&assoc.remote_id, &jid)
                    .await
            };
            if let Err(error) = &result {
                log::debug!("label chat association not synced: {error}");
            }
            let _ = commands.send(Command::LabelAssociationSent {
                session,
                remote_id: assoc.remote_id,
                chat: assoc.chat,
                mutation_id: assoc.mutation_id,
                success: result.is_ok(),
            });
        });
    }

    fn send_label_reorder(&mut self, client: Arc<Client>, reorder: QueuedLabelReorder) {
        self.label_sync.sending = true;
        let commands = self.commands.clone();
        let session = self.privacy_generation;
        tokio::spawn(async move {
            let at_ms = jiff::Timestamp::now().as_millisecond();
            let value = label_reorder_value(&reorder, at_ms);
            let result = client
                .send_app_state_action(&schemas::LABEL_REORDERING, &[], &value)
                .await;
            if let Err(error) = &result {
                log::debug!("label reorder not synced: {error}");
            }
            let _ = commands.send(Command::LabelReorderSent {
                session,
                mutation_id: reorder.mutation_id,
                success: result.is_ok(),
            });
        });
    }

    /// Completes the one-time `regular` snapshot recovery for labels only if
    /// the collection synced and every inbound label write succeeded.
    pub(super) fn labels_read(&mut self, generation: u64, complete: bool, fatal: bool) {
        if generation != self.privacy_generation {
            return;
        }
        let had_error = std::mem::take(&mut self.label_sync.read_had_error);
        let seen_ids = std::mem::take(&mut self.label_sync.snapshot_seen_ids);
        let snapshot_served = std::mem::take(&mut self.label_sync.snapshot_served);
        self.label_sync.reading = false;
        let has_linked_remote_labels = self.archive.has_linked_remote_labels().unwrap_or(true);
        let ok = complete && !had_error && (snapshot_served || !has_linked_remote_labels);
        if !ok {
            if fatal {
                self.label_sync.snapshot_fatal = true;
                log::warn!(
                    "label sync paused after fatal app-state error; retrying on the next connection"
                );
                return;
            }
            if complete && !had_error && !snapshot_served {
                log::debug!("regular label snapshot was not served; keeping recovery pending");
            }
            self.label_sync.settle(false, Instant::now());
            return;
        }
        let now_ms = jiff::Timestamp::now().as_millisecond();
        self.label_sync.batch_wrote_labels = true;
        let touched_chats = match self
            .archive
            .finalize_label_snapshot(now_ms, snapshot_served.then_some(&seen_ids))
        {
            Ok(chats) => chats,
            Err(error) => {
                log::warn!("could not finalize initial label sync: {error}");
                self.label_sync.settle(false, Instant::now());
                return;
            }
        };
        self.label_sync.settle(true, Instant::now());
        self.emit_labels();
        for chat in touched_chats {
            self.emit_chat(&chat);
        }
        self.pump_labels();
    }

    /// Settles an outbound `label_edit` mutation, ignoring stale completions
    /// from an unlinked or previous account session.
    pub(super) fn label_edit_sent(
        &mut self,
        session: u64,
        remote_id: String,
        mutation_id: i64,
        success: bool,
    ) {
        if session != self.privacy_generation || !self.label_sync.sending {
            return;
        }
        self.label_sync.sending = false;
        if success {
            if let Err(error) = self.archive.ack_label_edit(&remote_id, mutation_id) {
                log::warn!("could not acknowledge label edit locally: {error}");
                self.label_sync
                    .pending_acks
                    .push_back(PendingLabelAck::Edit {
                        remote_id,
                        mutation_id,
                    });
                self.label_sync.settle(false, Instant::now());
                return;
            }
            self.label_sync.settle(true, Instant::now());
            self.pump_labels();
        } else {
            self.label_sync.settle(false, Instant::now());
            let _ = self.archive.fail_label_edit(&remote_id, mutation_id);
        }
    }

    /// Settles an outbound `label_jid` mutation, ignoring stale completions
    /// from an unlinked or previous account session.
    pub(super) fn label_association_sent(
        &mut self,
        session: u64,
        remote_id: String,
        chat: String,
        mutation_id: i64,
        success: bool,
    ) {
        if session != self.privacy_generation || !self.label_sync.sending {
            return;
        }
        self.label_sync.sending = false;
        if success {
            if let Err(error) = self
                .archive
                .ack_label_association(&remote_id, &chat, mutation_id)
            {
                log::warn!("could not acknowledge label association locally: {error}");
                self.label_sync
                    .pending_acks
                    .push_back(PendingLabelAck::Association {
                        remote_id,
                        chat,
                        mutation_id,
                    });
                self.label_sync.settle(false, Instant::now());
                return;
            }
            self.label_sync.settle(true, Instant::now());
            self.pump_labels();
        } else {
            self.label_sync.settle(false, Instant::now());
            let _ = self
                .archive
                .fail_label_association(&remote_id, &chat, mutation_id);
        }
    }

    /// Settles an outbound `label_reordering` mutation, ignoring stale
    /// completions from an unlinked or previous account session.
    pub(super) fn label_reorder_sent(&mut self, session: u64, mutation_id: i64, success: bool) {
        if session != self.privacy_generation || !self.label_sync.sending {
            return;
        }
        self.label_sync.sending = false;
        if success {
            if let Err(error) = self.archive.ack_label_reorder(mutation_id) {
                log::warn!("could not acknowledge label reorder locally: {error}");
                self.label_sync
                    .pending_acks
                    .push_back(PendingLabelAck::Reorder { mutation_id });
                self.label_sync.settle(false, Instant::now());
                return;
            }
            self.label_sync.settle(true, Instant::now());
            self.pump_labels();
        } else {
            self.label_sync.settle(false, Instant::now());
            let _ = self.archive.fail_label_reorder(mutation_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::receipt_tests::worker;
    use super::*;

    fn edit_event(
        label_id: &str,
        name: Option<&str>,
        color: Option<i32>,
        list_type: Option<ListType>,
        deleted: bool,
        at_ms: Option<i64>,
    ) -> wa_events::LabelEditUpdate {
        let mut action = wa::sync_action_value::LabelEditAction::default();
        action.name = name.map(str::to_owned);
        action.color = color;
        action.r#type = list_type;
        action.deleted = Some(deleted);
        action.is_active = Some(!deleted);
        let ts = at_ms.map(whatsapp_rust::wacore::time::from_millis_or_now);
        wa_events::LabelEditUpdate::builder()
            .label_id(label_id.to_owned())
            .timestamp(ts.unwrap_or_else(|| whatsapp_rust::wacore::time::from_millis_or_now(0)))
            .maybe_action_timestamp(ts)
            .action(Box::new(action))
            .sync_origin(whatsapp_rust::types::events::AppStateSyncOrigin::from_full_sync(false))
            .build()
    }

    fn assoc_event(
        label_id: &str,
        chat: &str,
        labeled: bool,
        at_ms: Option<i64>,
    ) -> wa_events::LabelAssociationUpdate {
        let mut action = wa::sync_action_value::LabelAssociationAction::default();
        action.labeled = Some(labeled);
        let ts = at_ms.map(whatsapp_rust::wacore::time::from_millis_or_now);
        wa_events::LabelAssociationUpdate::builder()
            .label_id(label_id.to_owned())
            .chat_jid(chat.parse().unwrap())
            .timestamp(ts.unwrap_or_else(|| whatsapp_rust::wacore::time::from_millis_or_now(0)))
            .maybe_action_timestamp(ts)
            .action(Box::new(action))
            .sync_origin(whatsapp_rust::types::events::AppStateSyncOrigin::from_full_sync(false))
            .build()
    }

    #[tokio::test]
    async fn custom_lists_sync_and_builtin_filters_are_skipped_and_reserved() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker
            .archive
            .ensure_chat("15550001@s.whatsapp.net", "Ana")
            .unwrap();

        // Missing authoritative timestamp is ignored, but its ID is reserved.
        worker.label_edit_update(&edit_event(
            "9",
            Some("No Timestamp"),
            Some(0),
            Some(ListType::CUSTOM),
            false,
            None,
        ));
        // Built-in filter lists (Unread, Groups, Favorites) must not pollute labels,
        // yet their remote IDs must be reserved so local creates never collide.
        worker.label_edit_update(&edit_event(
            "1",
            Some("Unread"),
            Some(0),
            Some(ListType::UNREAD),
            false,
            Some(1_000),
        ));
        worker.label_edit_update(&edit_event(
            "2",
            Some("Groups"),
            Some(1),
            Some(ListType::GROUPS),
            false,
            Some(1_000),
        ));
        worker.label_edit_update(&edit_event(
            "3",
            Some("Favorites"),
            Some(2),
            Some(ListType::FAVORITES),
            false,
            Some(1_000),
        ));
        assert!(worker.archive.labels().unwrap().is_empty());

        // Custom list arrives after an early chat association (out-of-order snapshot safe).
        worker
            .label_association_update(&assoc_event(
                "42",
                "15550001@s.whatsapp.net",
                true,
                Some(1_500),
            ))
            .await;
        worker.label_edit_update(&edit_event(
            "42",
            Some("VIP Clients"),
            Some(4),
            Some(ListType::CUSTOM),
            false,
            Some(2_000),
        ));
        let labels = worker.archive.labels().unwrap();
        assert_eq!(labels.len(), 1);
        assert_eq!(labels[0].name, "VIP Clients");
        assert!(labels[0].synced);
        assert_eq!(labels[0].color_hex, wa_color_hex(4));
        assert_eq!(
            worker
                .archive
                .chat_labels("15550001@s.whatsapp.net")
                .unwrap(),
            vec![labels[0].id.clone()]
        );

        // Creating a local synced label skips reserved IDs 1, 2, 3 and picks 4.
        worker.archive.finalize_initial_label_sync(2_500).unwrap();
        worker.create_synced_label("New List".into(), "#22c55e".into(), true);
        let queued = worker.archive.next_queued_label_edit().unwrap().unwrap();
        assert_eq!(queued.remote_id, "4");

        // Deleting from phone removes the label and strips it from the chat.
        worker.label_edit_update(&edit_event("42", None, None, None, true, Some(3_000)));
        assert_eq!(worker.archive.labels().unwrap().len(), 1);
        assert!(
            worker
                .archive
                .chat_labels("15550001@s.whatsapp.net")
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn lid_chat_associations_canonicalize_to_phone_chat() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.learn_lid("123456", "15550009");
        worker
            .archive
            .ensure_chat("15550009@s.whatsapp.net", "Bia")
            .unwrap();

        worker.label_edit_update(&edit_event(
            "7",
            Some("Family"),
            Some(1),
            Some(ListType::CUSTOM),
            false,
            Some(1_000),
        ));
        worker
            .label_association_update(&assoc_event("7", "123456@lid", true, Some(1_100)))
            .await;

        let label = worker.archive.labels().unwrap().pop().unwrap();
        assert_eq!(
            worker
                .archive
                .chat_labels("15550009@s.whatsapp.net")
                .unwrap(),
            vec![label.id]
        );
    }

    #[tokio::test]
    async fn local_create_toggle_reorder_promote_and_sync_toggle() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker
            .archive
            .ensure_chat("15550001@s.whatsapp.net", "Ana")
            .unwrap();
        worker.archive.finalize_initial_label_sync(1_000).unwrap();

        // Synced WhatsApp list vs local-only label.
        worker.create_synced_label("Work".into(), "#22c55e".into(), true);
        worker.create_synced_label("Private Note".into(), "#eab308".into(), false);
        let labels = worker.archive.labels().unwrap();
        assert_eq!(labels.len(), 2);
        assert!(labels[0].synced);
        assert!(!labels[1].synced);

        let queued = worker.archive.next_queued_label_edit().unwrap().unwrap();
        assert_eq!(queued.name, "Work");
        assert_eq!(queued.remote_id, "1");
        let wire = label_edit_value(&queued, 5_000);
        let action = wire.label_edit_action.as_option().unwrap();
        assert_eq!(action.r#type, Some(ListType::CUSTOM));
        assert_eq!(action.color, Some(1));

        // Stale completion from another account session is ignored.
        worker.label_sync.sending = true;
        worker.label_edit_sent(
            worker.privacy_generation + 99,
            queued.remote_id.clone(),
            queued.mutation_id,
            true,
        );
        assert!(worker.label_sync.sending);
        assert!(worker.archive.next_queued_label_edit().unwrap().is_some());

        // Matching session completion clears the queued edit.
        worker.label_edit_sent(
            worker.privacy_generation,
            queued.remote_id.clone(),
            queued.mutation_id,
            true,
        );
        assert!(worker.archive.next_queued_label_edit().unwrap().is_none());

        // Promote local-only label -> queues WhatsApp list creation.
        let local_id = labels[1].id.clone();
        worker.promote_label_to_whatsapp(local_id.clone());
        let promoted_edit = worker.archive.next_queued_label_edit().unwrap().unwrap();
        assert_eq!(promoted_edit.name, "Private Note");
        assert_eq!(promoted_edit.remote_id, "2");
        worker.label_sync.sending = true;
        worker.label_edit_sent(
            worker.privacy_generation,
            promoted_edit.remote_id,
            promoted_edit.mutation_id,
            true,
        );

        // Reorder moves Private Note above Work and queues label_reordering.
        worker.reorder_synced_label(local_id, true);
        let reordered = worker.archive.labels().unwrap();
        assert_eq!(reordered[0].name, "Private Note");
        assert_eq!(reordered[1].name, "Work");
        let queued_reorder = worker.archive.next_queued_label_reorder().unwrap().unwrap();
        assert_eq!(queued_reorder.sorted_label_ids, vec![2, 1]);
        let reorder_wire = label_reorder_value(&queued_reorder, 6_000);
        assert_eq!(
            reorder_wire
                .label_reordering_action
                .as_option()
                .unwrap()
                .sorted_label_ids,
            vec![2, 1]
        );
        worker.label_sync.sending = true;
        worker.label_reorder_sent(worker.privacy_generation, queued_reorder.mutation_id, true);
        assert!(
            worker
                .archive
                .next_queued_label_reorder()
                .unwrap()
                .is_none()
        );

        // Turning global WhatsApp Lists sync OFF pauses inbound updates without deleting labels.
        worker.sync_whatsapp_lists = false;
        worker.label_edit_update(&edit_event(
            "3",
            Some("Ignored While Off"),
            Some(0),
            Some(ListType::CUSTOM),
            false,
            Some(7_000),
        ));
        assert_eq!(worker.archive.labels().unwrap().len(), 2);

        // Phone adds another label once sync is back ON; toggling Work keeps it.
        worker.sync_whatsapp_lists = true;
        worker.label_edit_update(&edit_event(
            "4",
            Some("Friends"),
            Some(0),
            Some(ListType::CUSTOM),
            false,
            Some(8_000),
        ));
        worker
            .label_association_update(&assoc_event(
                "4",
                "15550001@s.whatsapp.net",
                true,
                Some(8_100),
            ))
            .await;
        let work_id = reordered[1].id.clone();
        worker.toggle_synced_chat_label("15550001@s.whatsapp.net".into(), work_id, true);
        assert_eq!(
            worker
                .archive
                .chat_labels("15550001@s.whatsapp.net")
                .unwrap()
                .len(),
            2
        );
    }

    #[tokio::test]
    async fn snapshot_error_or_batch_rollback_prevents_marking_initial_sync_complete() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.label_sync.reading = true;
        worker.label_sync.batch_wrote_labels = true;
        worker.on_label_batch_rollback();
        worker.labels_read(worker.privacy_generation, true, false);
        assert!(
            worker.archive.labels_synced_at().unwrap().is_none(),
            "batch rollback during snapshot must keep recovery incomplete"
        );
        assert!(worker.label_sync.retry_at.is_some());
    }

    #[tokio::test]
    async fn fatal_snapshot_error_pauses_retries_until_reconnect() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.label_sync.reading = true;
        worker.labels_read(worker.privacy_generation, false, true);
        let now = Instant::now();
        assert!(
            !worker.label_sync.ready(now),
            "fatal snapshot MAC mismatch must pause retries for the current connection"
        );
        worker.label_sync.wake();
        assert!(
            !worker.label_sync.ready(now),
            "ordinary wake must not re-trigger a fatal snapshot mismatch loop"
        );
        worker.label_sync.on_connected();
        assert!(
            worker.label_sync.ready(now),
            "reconnecting must allow label snapshot sync to try again"
        );
    }

    #[test]
    fn idle_flag_gates_periodic_polling_until_woken() {
        let now = Instant::now();
        let mut sync = LabelSync::default();
        assert!(sync.ready(now));
        sync.idle = true;
        assert!(!sync.ready(now));
        sync.wake();
        assert!(sync.ready(now));
        sync.idle = true;
        sync.settle(true, now);
        assert!(sync.ready(now));
    }

    #[tokio::test]
    async fn first_synced_list_created_before_empty_snapshot_completes_recovery_and_queues_edit() {
        let (mut worker, _events, _inbox, _wa) = worker();
        // Create a synced list before the first connection / snapshot completes.
        worker.create_synced_label("First List".into(), "#4EA8DE".into(), true);
        assert!(worker.archive.labels_synced_at().unwrap().is_none());
        assert!(!worker.archive.has_linked_remote_labels().unwrap());
        assert!(worker.archive.next_queued_label_edit().unwrap().is_none());

        // Phone has no existing label records, so the snapshot completes with snapshot_served = false.
        worker.label_sync.reading = true;
        worker.label_sync.snapshot_served = false;
        worker.labels_read(worker.privacy_generation, true, false);

        assert!(
            worker.archive.labels_synced_at().unwrap().is_some(),
            "empty confirmed snapshot must finish recovery even with pending local synced labels"
        );
        assert!(worker.archive.has_linked_remote_labels().unwrap());
        let queued = worker
            .archive
            .next_queued_label_edit()
            .unwrap()
            .expect("pending list should be assigned a phone ID and queued");
        assert_eq!(queued.name, "First List");
        assert_eq!(queued.remote_id, "1");
    }

    #[tokio::test]
    async fn inbound_adoption_while_idle_wakes_label_sync_for_adopted_chats() {
        let (mut worker, _events, _inbox, _wa) = worker();
        let chat = "15550009@s.whatsapp.net";
        worker.archive.ensure_chat(chat, "Alice").unwrap();
        // Legacy pre-sync local label (local_only = 0, remote_id = NULL) with an assigned chat.
        let label = worker
            .archive
            .create_label("Work", "#4EA8DE", 1_000)
            .unwrap()
            .expect("create legacy label");
        worker
            .archive
            .mark_label_legacy_adoptable(&label.id)
            .unwrap();
        worker
            .archive
            .set_chat_labels(chat, std::slice::from_ref(&label.id))
            .unwrap();
        worker.archive.finalize_initial_label_sync(2_000).unwrap();

        // Simulate label_sync going idle before a matching phone list arrives.
        worker.label_sync.idle = true;
        assert!(!worker.label_sync.ready(Instant::now()));

        worker.label_edit_update(&edit_event(
            "7",
            Some("Work"),
            Some(0),
            Some(ListType::CUSTOM),
            false,
            Some(3_000),
        ));

        assert!(
            !worker.label_sync.idle,
            "inbound adoption must wake label_sync so queued chat assignments can flush"
        );
        let assoc = worker
            .archive
            .next_queued_label_association()
            .unwrap()
            .expect("adopted local chat assignment should be queued");
        assert_eq!(assoc.remote_id, "7");
        assert_eq!(assoc.chat, chat);
        assert!(assoc.labeled);
    }
}
