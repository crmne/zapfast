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
    /// WASA root secret reaches `session.db` before incoming bot replies fail,
    /// or fulfills a bot-failure replay that was deferred while connecting.
    pub(super) fn recover_wasa_roots(&mut self) {
        if self.wasa_roots_recovering || !matches!(self.status, LinkStatus::Connected) {
            return;
        }
        if !self.wasa_roots_recovered {
            self.spawn_wasa_roots_resync();
        } else if self.wasa_bot_failure_pending {
            self.recover_wasa_roots_on_bot_failure();
        }
    }

    /// Replays `regular_high` at most once per connection when an incoming bot
    /// reply fails decryption, in case a WASA root secret was added or rotated
    /// outside our incremental sync window. If the link is still connecting or
    /// another replay is already running, the request stays pending until it
    /// can run.
    pub(super) fn recover_wasa_roots_on_bot_failure(&mut self) {
        if self.wasa_bot_failure_resynced {
            return;
        }
        if self.wasa_roots_recovering
            || !matches!(self.status, LinkStatus::Connected)
            || self.client.is_none()
        {
            self.wasa_bot_failure_pending = true;
            return;
        }
        self.wasa_bot_failure_pending = false;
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
            if self.wasa_bot_failure_pending && !self.wasa_bot_failure_resynced {
                self.recover_wasa_roots_on_bot_failure();
            }
            return;
        }
        log::info!("Muse/WASA bot keys synced from the phone");
        self.wasa_roots_recovered = true;
        self.wasa_bot_failure_pending = false;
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

    fn read_self(id: &str) -> wa_events::Receipt {
        let bot: Jid = BOT.parse().unwrap();
        wa_events::Receipt::builder()
            .source(MessageSource {
                chat: bot.clone(),
                sender: bot,
                is_from_me: true,
                is_group: false,
                ..Default::default()
            })
            .message_ids(vec![id.into()])
            .timestamp(whatsapp_rust::wacore::time::from_secs(300).unwrap())
            .r#type(ReceiptType::ReadSelf)
            .offline(false)
            .build()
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
    fn undecryptable_edit_targeting_decrypted_reply_keeps_its_own_placeholder() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker
            .archive
            .insert_message(
                &Message {
                    id: "REPLY-A".into(),
                    chat: BOT.into(),
                    sender: BOT.into(),
                    sender_name: Some("Meta AI".into()),
                    from_me: false,
                    timestamp: 100,
                    content: Content::text("Hello"),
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
                },
                None,
            )
            .unwrap();

        worker.ingest_undecryptable(
            &bot_chunk("EDIT-B", Some("REPLY-A"), 105),
            wa_events::UnavailableType::Bot,
            wa_events::DecryptFailMode::Show,
        );
        worker.ingest_undecryptable(
            &bot_chunk("EDIT-C", Some("REPLY-A"), 106),
            wa_events::UnavailableType::Bot,
            wa_events::DecryptFailMode::Show,
        );

        let rows = worker.archive.messages(BOT, None, 10).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, "REPLY-A");
        assert_eq!(rows[1].id, "EDIT-B");
        assert!(matches!(rows[1].content, Content::PhoneOnly { .. }));
        assert_eq!(
            worker.archive.receipt_target(BOT, "EDIT-C").unwrap(),
            "EDIT-B"
        );
        assert_eq!(worker.archive.chat(BOT).unwrap().unwrap().unread, 1);
        worker.on_receipt(&read_self("EDIT-C"));
        assert_eq!(worker.archive.chat(BOT).unwrap().unwrap().unread, 0);
    }

    #[test]
    fn redelivered_failed_chunk_after_target_becomes_readable_clears_stale_alias() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.ingest_undecryptable(
            &bot_chunk("EDIT-X", Some("REPLY-R"), 100),
            wa_events::UnavailableType::Bot,
            wa_events::DecryptFailMode::Show,
        );
        assert_eq!(
            worker.archive.receipt_target(BOT, "EDIT-X").unwrap(),
            "REPLY-R"
        );

        worker
            .archive
            .insert_message(
                &Message {
                    id: "REPLY-R".into(),
                    chat: BOT.into(),
                    sender: BOT.into(),
                    sender_name: Some("Meta AI".into()),
                    from_me: false,
                    timestamp: 100,
                    content: Content::text("Decrypted"),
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
                },
                None,
            )
            .unwrap();

        worker.ingest_undecryptable(
            &bot_chunk("EDIT-X", Some("REPLY-R"), 110),
            wa_events::UnavailableType::Bot,
            wa_events::DecryptFailMode::Show,
        );

        let rows = worker.archive.messages(BOT, None, 10).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, "REPLY-R");
        assert_eq!(rows[1].id, "EDIT-X");
        assert_eq!(
            worker.archive.receipt_target(BOT, "EDIT-X").unwrap(),
            "EDIT-X"
        );
        assert!(worker.archive.chat(BOT).unwrap().unwrap().unread > 0);
        worker.on_receipt(&read_self("EDIT-X"));
        assert_eq!(worker.archive.chat(BOT).unwrap().unwrap().unread, 0);
    }

    #[test]
    fn phone_read_receipts_clear_collapsed_bot_placeholders_for_live_and_early_reads() {
        let (mut worker, _events, _inbox, _wa) = worker();
        // Live ReadSelf naming a suppressed streaming chunk clears the placeholder.
        worker.ingest_undecryptable(
            &bot_chunk("CHUNK-1", Some("ROOT-1"), 100),
            wa_events::UnavailableType::Bot,
            wa_events::DecryptFailMode::Show,
        );
        worker.ingest_undecryptable(
            &bot_chunk("CHUNK-2", Some("ROOT-1"), 101),
            wa_events::UnavailableType::Bot,
            wa_events::DecryptFailMode::Show,
        );
        assert_eq!(worker.archive.chat(BOT).unwrap().unwrap().unread, 1);
        worker.on_receipt(&read_self("CHUNK-2"));
        assert_eq!(worker.archive.chat(BOT).unwrap().unwrap().unread, 0);

        // Early ReadSelf arriving before the chunk also clears the placeholder once filed.
        worker.on_receipt(&read_self("CHUNK-3"));
        worker.ingest_undecryptable(
            &bot_chunk("CHUNK-3", Some("ROOT-2"), 200),
            wa_events::UnavailableType::Bot,
            wa_events::DecryptFailMode::Show,
        );
        assert_eq!(worker.archive.chat(BOT).unwrap().unwrap().unread, 0);
    }

    #[test]
    fn bot_failure_while_connecting_or_replaying_stays_pending() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.status = LinkStatus::Connecting;
        worker.recover_wasa_roots_on_bot_failure();
        assert!(worker.wasa_bot_failure_pending);
        assert!(!worker.wasa_bot_failure_resynced);
        assert!(!worker.wasa_roots_recovering);

        // A failure received while a connect-time replay is running stays pending
        // and clears once a replay succeeds.
        worker.status = LinkStatus::Connected;
        worker.wasa_roots_recovering = true;
        worker.wasa_bot_failure_pending = false;
        worker.recover_wasa_roots_on_bot_failure();
        assert!(worker.wasa_bot_failure_pending);
        assert!(!worker.wasa_bot_failure_resynced);

        worker.wasa_roots_recovered(worker.privacy_generation, false);
        // Without a live client handle the pending flag stays set so the next
        // connection can fulfill it.
        assert!(worker.wasa_bot_failure_pending);
        assert!(!worker.wasa_roots_recovering);

        worker.wasa_roots_recovering = true;
        worker.wasa_roots_recovered(worker.privacy_generation, true);
        assert!(!worker.wasa_bot_failure_pending);
        assert!(worker.wasa_roots_recovered);
    }
}
