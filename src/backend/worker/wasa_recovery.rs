//! Muse / WASA bot root secrets synced before ZapFast persisted them.
//!
//! Muse (`1807055946647697@bot`) encrypts 1:1 replies with a WASA root secret
//! distributed through the phone's `regular_high` app-state collection. An
//! account linked before `whatsapp-rust` persisted `wasa_root_secret` mutations
//! already advanced its `regular_high` cursor past that mutation, so ordinary
//! incremental syncs never replay it and every incoming bot reply fails
//! `msmsg` decryption until a message is sent from this device.
//!
//! Rebuilding `regular_high` once from a snapshot replays `wasa_root_secret`
//! into `session.db` (`wasa_active_roots` and `msg_secrets`). If an
//! undecryptable bot reply still arrives later in a session (for example after
//! a root rotation missed by an incremental sync), one on-demand snapshot
//! replay runs for that session.

use super::*;

/// Archive marker: the phone's `regular_high` collection was replayed to
/// recover WASA root secrets.
pub(super) const WASA_ROOTS_RECOVERED: &str = "wasa_roots_recovered_v1";

impl Worker {
    /// Replays `regular_high` once for an upgraded archive so any existing
    /// WASA root secret reaches `session.db` before incoming bot replies fail.
    pub(super) fn recover_wasa_roots(&mut self) {
        if self.wasa_roots_recovered
            || self.wasa_roots_recovering
            || !matches!(self.status, LinkStatus::Connected)
        {
            return;
        }
        self.spawn_wasa_roots_resync();
    }

    /// Replays `regular_high` at most once per connection when an incoming bot
    /// reply fails decryption, in case a WASA root secret was added or rotated
    /// outside our incremental sync window.
    pub(super) fn recover_wasa_roots_on_bot_failure(&mut self) {
        if self.wasa_roots_recovering
            || self.wasa_bot_failure_resynced
            || !matches!(self.status, LinkStatus::Connected)
            || self.client.is_none()
        {
            return;
        }
        self.wasa_bot_failure_resynced = true;
        self.spawn_wasa_roots_resync();
    }

    fn spawn_wasa_roots_resync(&mut self) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.wasa_roots_recovering = true;
        log::info!("recovering Muse/WASA bot keys from the phone");
        let commands = self.commands.clone();
        let generation = self.privacy_generation;
        tokio::spawn(async move {
            use whatsapp_rust::WAPatchName;
            let complete = match client
                .resync_app_state(
                    [WAPatchName::RegularHigh],
                    whatsapp_rust::AppStateResyncMode::Snapshot,
                )
                .await
            {
                Ok(report) => report.synced.contains(&WAPatchName::RegularHigh),
                Err(error) => {
                    log::warn!("could not recover Muse/WASA bot keys from the phone: {error}");
                    false
                }
            };
            let _ = commands.send(Command::WasaRootsRecovered {
                generation,
                complete,
            });
        });
    }

    /// The `regular_high` snapshot replay for WASA root secrets finished.
    pub(super) fn wasa_roots_recovered(&mut self, generation: u64, complete: bool) {
        if generation != self.privacy_generation {
            return;
        }
        self.wasa_roots_recovering = false;
        if !complete {
            log::warn!("Muse/WASA bot keys not recovered yet; retrying on the next connection");
            return;
        }
        log::info!("Muse/WASA bot keys synced from the phone");
        self.wasa_roots_recovered = true;
        if let Err(error) = self.archive.set_meta(WASA_ROOTS_RECOVERED, "complete") {
            log::warn!("could not record the WASA root replay: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::receipt_tests::worker;
    use super::*;
    use whatsapp_rust::wacore::types::message::{BotEditType, MessageSource, MsgBotInfo};

    const BOT: &str = "1807000000000001@bot";

    fn bot_chunk(id: &str, edit_target_id: Option<&str>, timestamp: i64) -> MessageInfo {
        let bot: Jid = BOT.parse().unwrap();
        let mut info = MessageInfo {
            source: MessageSource {
                chat: bot.clone(),
                sender: bot,
                is_from_me: false,
                is_group: false,
                ..Default::default()
            },
            id: id.into(),
            timestamp: whatsapp_rust::wacore::time::from_secs(timestamp).unwrap(),
            push_name: "Meta AI".into(),
            ..Default::default()
        };
        if let Some(target) = edit_target_id {
            info.bot_info = Some(Box::new(MsgBotInfo {
                edit_target_id: Some(target.into()),
                edit_type: Some(BotEditType::Inner),
                edit_sender_timestamp_ms: None,
            }));
        }
        info
    }

    #[test]
    fn unfinished_replay_waits_for_next_connection_and_complete_persists() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.wasa_roots_recovered = false;
        worker.wasa_roots_recovering = true;

        worker.wasa_roots_recovered(worker.privacy_generation, false);
        assert!(!worker.wasa_roots_recovered);
        assert!(!worker.wasa_roots_recovering);
        assert_eq!(worker.archive.meta(WASA_ROOTS_RECOVERED).unwrap(), None);

        worker.wasa_roots_recovering = true;
        worker.wasa_roots_recovered(worker.privacy_generation, true);
        assert!(worker.wasa_roots_recovered);
        assert!(!worker.wasa_roots_recovering);
        assert_eq!(
            worker
                .archive
                .meta(WASA_ROOTS_RECOVERED)
                .unwrap()
                .as_deref(),
            Some("complete")
        );
    }

    #[test]
    fn stale_generation_completion_is_ignored() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.wasa_roots_recovered = false;
        worker.wasa_roots_recovering = true;
        worker.privacy_generation = 2;

        worker.wasa_roots_recovered(1, true);
        assert!(!worker.wasa_roots_recovered);
        assert!(worker.wasa_roots_recovering);
    }

    #[test]
    fn undecryptable_bot_streaming_chunks_collapse_into_one_placeholder() {
        let (mut worker, _events, _inbox, _wa) = worker();
        for chunk in [
            bot_chunk("STREAM-1", None, 100),
            bot_chunk("STREAM-2", Some("STREAM-1"), 101),
            bot_chunk("STREAM-3", Some("STREAM-1"), 102),
        ] {
            worker.ingest_undecryptable(
                &chunk,
                wa_events::UnavailableType::Bot,
                wa_events::DecryptFailMode::Show,
            );
        }
        let rows = worker.archive.messages(BOT, None, 10).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "STREAM-1");
        assert!(matches!(
            rows[0].content,
            Content::PhoneOnly {
                view_once: false,
                live_location: false,
                once: None
            }
        ));

        // A second distinct streaming reply gets its own single placeholder,
        // even when its first chunk was never seen and only an edit arrives.
        worker.ingest_undecryptable(
            &bot_chunk("STREAM-4-EDIT-1", Some("STREAM-4"), 200),
            wa_events::UnavailableType::Bot,
            wa_events::DecryptFailMode::Show,
        );
        worker.ingest_undecryptable(
            &bot_chunk("STREAM-4-EDIT-2", Some("STREAM-4"), 201),
            wa_events::UnavailableType::Bot,
            wa_events::DecryptFailMode::Show,
        );
        let rows = worker.archive.messages(BOT, None, 10).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].id, "STREAM-4");
    }

    #[test]
    fn bot_failure_resync_waits_for_connected_client() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.status = LinkStatus::Connecting;
        worker.recover_wasa_roots_on_bot_failure();
        assert!(!worker.wasa_bot_failure_resynced);
        assert!(!worker.wasa_roots_recovering);

        worker.status = LinkStatus::Connected;
        // Without a live client handle, the claim stays unspent.
        worker.recover_wasa_roots_on_bot_failure();
        assert!(!worker.wasa_bot_failure_resynced);
        assert!(!worker.wasa_roots_recovering);
    }
}
