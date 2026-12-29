//! Resolve direct chats whose message or history did not supply a phone number.
//! Only the account worker writes the archive. The network task owns one batch.

use super::*;
use whatsapp_rust::wacore::iq::usync::{LidQueryResponse, LidQuerySpec};

const BATCH: usize = 50;
const FIRST_RETRY: Duration = Duration::from_secs(30);
const MAX_RETRY: Duration = Duration::from_secs(15 * 60);
const SERVER_COOLDOWN: Duration = Duration::from_secs(10 * 60);

struct Retry {
    due: Instant,
    delay: Duration,
    server_after: Instant,
}

#[derive(Default)]
pub(super) struct Lookups {
    waiting: HashMap<String, Retry>,
    active: Option<tokio::task::JoinHandle<()>>,
    serial: u64,
}

pub(super) struct Answer {
    serial: u64,
    pairs: Vec<(String, String)>,
    asked: Vec<String>,
}

impl Lookups {
    pub(super) fn clear(&mut self) {
        self.disconnect();
        self.waiting.clear();
    }

    pub(super) fn forget(&mut self, id: &str) {
        self.waiting.remove(id);
    }

    pub(super) fn disconnect(&mut self) {
        if let Some(task) = self.active.take() {
            task.abort();
        }
        self.serial = self.serial.wrapping_add(1);
    }

    fn queue(&mut self, id: &str) {
        let now = Instant::now();
        self.waiting.entry(id.to_owned()).or_insert(Retry {
            due: now,
            delay: FIRST_RETRY,
            server_after: now,
        });
    }
}

/// The library may return no number, or a canonicalized JID. Match only the
/// requested user, and never choose arbitrarily between conflicting answers.
fn number_for<'a>(lid: &str, response: &'a LidQueryResponse) -> Option<&'a str> {
    let mut numbers = response
        .lid_mappings
        .iter()
        .filter(|pair| pair.lid.as_str() == lid)
        .map(|pair| pair.phone_number.as_str());
    let first = numbers.next()?;
    (!first.is_empty()
        && first != "0"
        && first.bytes().all(|b| b.is_ascii_digit())
        && numbers.all(|pn| pn == first))
    .then_some(first)
}

async fn resolve(client: Arc<Client>, serial: u64, batch: Vec<(String, bool)>) -> Answer {
    let mut pairs = Vec::new();
    let mut asked = Vec::new();
    let mut query = Vec::new();
    for (lid, eligible) in batch {
        let jid = Jid::lid(lid.as_str());
        // The phone may have taught the library since our last server miss.
        match client.get_lid_pn_entry(&jid).await {
            Ok(Some(entry)) if *entry.lid == lid => {
                pairs.push((lid, entry.phone_number.to_string()));
            }
            Ok(None) if eligible => {
                asked.push(lid);
                query.push(jid);
            }
            _ => {}
        }
    }
    if !query.is_empty() {
        let sid = format!("ZAPFAST{}-{serial}", crate::util::now());
        let request = client.execute(LidQuerySpec::new(query, sid));
        if let Ok(Ok(response)) = tokio::time::timeout(Duration::from_secs(10), request).await {
            asked.retain(|id| {
                !response
                    .errored_jids
                    .iter()
                    .any(|jid| jid.user_base() == id.as_str())
            });
            for lid in &asked {
                if let Some(pn) = number_for(lid, &response) {
                    pairs.push((lid.clone(), pn.to_owned()));
                }
            }
        } else {
            // A timeout or protocol failure is not a negative answer.
            asked.clear();
        }
    }
    Answer {
        serial,
        pairs,
        asked,
    }
}

impl Worker {
    pub(super) fn queue_lid(&mut self, jid: &Jid) {
        let jid = Self::account_jid(jid);
        if jid.is_lid() && !self.lid_to_pn.contains_key(jid.user_base()) {
            self.lid_lookups.queue(jid.user_base());
        }
    }

    pub(super) fn repair_lid_chats(&mut self) {
        let Ok(chats) = self.archive.privacy_chats() else {
            log::warn!("could not list chats with unresolved identities");
            return;
        };
        // Resolve legacy hosted device rows first, even when no number is
        // available yet. Live traffic already uses the ordinary account JID.
        for from in chats {
            let Some(jid) = Self::jid_of(&from) else {
                continue;
            };
            let account = Self::account_jid(&jid);
            let to = account.to_non_ad_string();
            if from != to {
                self.merge_privacy_chat(&from, &to, None);
            }
            if account.is_lid() {
                match self.lid_to_pn.get(account.user_base()).cloned() {
                    Some(pn) => self.merge_privacy_chat(&to, &Jid::pn(pn).to_non_ad_string(), None),
                    None => self.queue_lid(&account),
                }
            }
        }
        self.pump_lids();
    }

    /// A single bounded query on the worker's existing tick. Only the ids
    /// actually selected get a retry delay, so a timeout cannot strand a tail.
    pub(super) fn pump_lids(&mut self) {
        let state = &mut self.lid_lookups;
        if !self.status.is_connected() || state.active.is_some() || state.waiting.is_empty() {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        let now = Instant::now();
        let mut batch = Vec::new();
        for (lid, retry) in &mut state.waiting {
            if retry.due <= now {
                batch.push((lid.clone(), retry.server_after <= now));
                retry.due = now + retry.delay;
                retry.delay = (retry.delay * 2).min(MAX_RETRY);
                if batch.len() == BATCH {
                    break;
                }
            }
        }
        if batch.is_empty() {
            return;
        }
        state.serial = state.serial.wrapping_add(1);
        let serial = state.serial;
        let sender = self.wa_sender.clone();
        state.active = Some(tokio::spawn(async move {
            let answer =
                tokio::time::timeout(Duration::from_secs(30), resolve(client, serial, batch))
                    .await
                    .unwrap_or_else(|_| Answer {
                        serial,
                        pairs: vec![],
                        asked: vec![],
                    });
            let _ = sender.send(RuntimeEvent::LidLookup(answer));
        }));
    }

    pub(super) fn finish_lids(&mut self, answer: Answer) {
        let state = &mut self.lid_lookups;
        if answer.serial != state.serial || state.active.take().is_none() {
            return;
        }
        for id in answer.asked {
            if let Some(retry) = state.waiting.get_mut(&id) {
                retry.server_after = Instant::now() + SERVER_COOLDOWN;
            }
        }
        for (lid, pn) in answer.pairs {
            // An explicit pair learned while the request was out wins.
            if self.lid_lookups.waiting.contains_key(&lid) && !self.lid_to_pn.contains_key(&lid) {
                self.learn_lid(&lid, &pn);
            }
        }
    }
    pub(super) fn migrate_lid_chat_state(&mut self, from: &str, to: &str) {
        if let Some(mut pending) = self.pending_older.remove(from) {
            if let Some(current) = self.pending_older.get_mut(to) {
                // Preserve both send ids. A foreground page takes priority
                // over the background turn that it now shares.
                if (pending.explicit, !pending.background, pending.serial)
                    > (current.explicit, !current.background, current.serial)
                {
                    std::mem::swap(current, &mut pending);
                }
                if pending.background {
                    self.prefetch.promote(from);
                    self.prefetch.promote(to);
                }
                self.remember_late(to.to_owned(), pending);
            } else {
                self.pending_older.insert(to.to_owned(), pending);
            }
        }
        if let Some((chat, _)) = &mut self.receipts_watch
            && chat == from
        {
            *chat = to.to_owned();
        }
        for late in &mut self.late_older {
            if late.chat == from {
                late.chat = to.to_owned();
            }
        }
        if self.older_warned.remove(from) {
            self.older_warned.insert(to.to_owned());
        }
        self.prefetch.merge_chat(from, to);
        self.poll_history.merge_chat(from, to);
        for page in &mut self.withheld_pages {
            let (WithheldPage::Page(chat, _)
            | WithheldPage::Until(chat, _, _)
            | WithheldPage::Media(chat, _)) = page;
            if chat == from {
                *chat = to.to_owned();
            }
        }
    }

    pub(super) fn move_avatar(&mut self, from: &str, to: &str) {
        let mut moved = false;
        for full in [false, true] {
            if let Some(retries) = self.pending_avatars.remove(&(from.to_owned(), full)) {
                self.pending_avatars
                    .entry((to.to_owned(), full))
                    .or_insert(retries);
            }
            let source = self.avatar_file(from, full);
            let target = self.avatar_file(to, full);
            if target.exists() {
                continue;
            }
            match std::fs::rename(&source, &target) {
                Ok(()) => {
                    moved = true;
                    self.emit(Event::Avatar {
                        id: to.to_owned(),
                        full,
                        path: Some(target),
                        changed: true,
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => log::debug!("could not move a cached picture: {error}"),
            }
        }
        if moved {
            for full in [false, true] {
                self.emit(Event::Avatar {
                    id: from.to_owned(),
                    full,
                    path: None,
                    changed: true,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PEER: &str = "4917663430455@s.whatsapp.net";
    const PEER_LID_USER: &str = "167650256810092";
    const PEER_LID: &str = "167650256810092@lid";
    const HOSTED_LID: &str = "100000000002:99@hosted.lid";

    /// A bot that only serves its persisted privacy-id table, never a socket.
    async fn mapped_bot(lid: &str, pn: &str) -> (Bot, tempfile::TempDir) {
        let directory = tempfile::tempdir().unwrap();
        let store = whatsapp_rust::store::SqliteStore::open(
            &directory.path().join("fixture.db").to_string_lossy(),
        )
        .await
        .unwrap();
        let bot = Bot::builder().with_backend(store).build().await.unwrap();
        bot.client()
            .add_lid_pn_mapping(
                lid,
                pn,
                whatsapp_rust::wacore::types::lid_pn::LearningSource::Usync,
            )
            .await
            .unwrap();
        (bot, directory)
    }

    #[test]
    fn an_empty_privacy_chat_is_not_asked_about_automatically() {
        let (mut worker, events, _commands, _runtime) = receipt_tests::worker();
        worker.ensure_chat(PEER_LID, None);
        while events.try_recv().is_ok() {}

        assert!(!worker.fetch_older(PEER_LID.into(), false, false));
        assert!(
            events.try_recv().is_err(),
            "an unresolved phantom chat must not start a history request"
        );

        // A reader who scrolls may still try; offline, that reports itself.
        assert!(!worker.fetch_older(PEER_LID.into(), true, false));
        assert!(matches!(
            events.try_recv(),
            Ok(Event::OlderFetched {
                more: true,
                silent: false,
                ..
            })
        ));
    }

    #[test]
    fn a_server_result_must_confirm_the_requested_pair_unambiguously() {
        use whatsapp_rust::wacore::iq::spec::IqSpec;
        use whatsapp_rust::wacore_binary::builder::NodeBuilder;
        let ids: Vec<Jid> = [PEER_LID, HOSTED_LID, "201@lid", "202@lid"]
            .into_iter()
            .map(|id| id.parse().unwrap())
            .collect();
        let query = LidQuerySpec::new(ids, "fixture");
        let users = [
            (PEER_LID, PEER),
            (HOSTED_LID, "4915700000002@hosted"),
            ("201@lid", "100@s.whatsapp.net"),
            ("201@lid", "101@s.whatsapp.net"),
            ("203@lid", "102@s.whatsapp.net"),
        ]
        .map(|(id, phone)| {
            NodeBuilder::new("user")
                .attr("jid", id)
                .attr("pn_jid", phone)
                .build()
        });
        let node = NodeBuilder::new("iq")
            .attr("type", "result")
            .children([NodeBuilder::new("usync")
                .children([NodeBuilder::new("list").children(users).build()])
                .build()])
            .build();
        let response = query.parse_response(&node.as_node_ref()).unwrap();
        assert_eq!(number_for(PEER_LID_USER, &response), Some("4917663430455"));
        assert_eq!(number_for("100000000002", &response), Some("4915700000002"));
        assert_eq!(number_for("201", &response), None);
        assert_eq!(number_for("202", &response), None);
    }

    #[test]
    fn history_pairs_an_id_with_a_number_even_without_a_separate_lid_field() {
        let (mut worker, _, _, _) = receipt_tests::worker();
        let mut chunk = chat_removal_tests::history(PEER_LID, &[100, 200]);
        chunk.chats[0].pn_jid = Some(PEER.into());
        let filed = worker.apply_history(chunk, true);
        assert_eq!(filed[0].0, PEER);
        assert!(worker.archive.chat(PEER_LID).unwrap().is_none());
        assert!(worker.archive.message(PEER, "m200").unwrap().is_some());
    }

    #[tokio::test]
    async fn a_miss_does_not_hide_a_mapping_learned_by_the_library() {
        let (bot, _directory) = mapped_bot(PEER_LID_USER, "4917663430455").await;
        let (mut worker, events, _, mut runtime) = receipt_tests::worker();
        worker.status = LinkStatus::Connected;
        worker.client = Some(bot.client());
        worker.apply_history(chat_removal_tests::history(PEER_LID, &[100, 200]), true);
        worker.apply_history(chat_removal_tests::history(PEER, &[200, 300]), true);
        worker
            .lid_lookups
            .waiting
            .get_mut(PEER_LID_USER)
            .unwrap()
            .server_after = Instant::now() + SERVER_COOLDOWN;
        while events.try_recv().is_ok() {}
        worker.repair_lid_chats();
        let answer = tokio::time::timeout(Duration::from_secs(5), runtime.recv())
            .await
            .unwrap()
            .unwrap();
        worker.runtime_event(answer).await;
        assert!(worker.archive.chat(PEER_LID).unwrap().is_none());
        for id in ["m100", "m200", "m300"] {
            assert!(worker.archive.message(PEER, id).unwrap().is_some());
        }
        assert!(worker.lid_lookups.waiting.is_empty());
        let mut merged = 0;
        while let Ok(event) = events.try_recv() {
            match event {
                Event::ChatMerged {
                    from, to, snapshot, ..
                } => {
                    assert_eq!(from, PEER_LID);
                    assert_eq!(to, PEER);
                    assert_eq!(snapshot.unwrap().id, PEER);
                    merged += 1;
                }
                Event::Chats(_) => panic!("reloaded the entire chat list"),
                _ => {}
            }
        }
        assert_eq!(merged, 1);
    }

    #[test]
    fn connection_repair_preserves_saved_names_and_moves_orphan_favorites() {
        let (mut worker, _, _, _) = receipt_tests::worker();
        worker.learn_lid(PEER_LID_USER, "4917663430455");
        for (id, name, push) in [
            (PEER, Some("Saved"), None),
            (PEER_LID, None, Some("Display")),
        ] {
            worker
                .archive
                .upsert_contact(&Contact {
                    id: id.into(),
                    full_name: name.map(str::to_owned),
                    first_name: None,
                    push_name: push.map(str::to_owned),
                    saved: name.is_some(),
                })
                .unwrap();
        }
        worker.archive.set_favorite(PEER_LID, true).unwrap();
        worker.repair_lid_chats();
        worker.repair_lid_chats();
        assert!(worker.archive.contact(PEER_LID).unwrap().is_none());
        let contact = worker.archive.contact(PEER).unwrap().unwrap();
        assert!(contact.saved);
        assert_eq!(contact.full_name.as_deref(), Some("Saved"));
        assert_eq!(contact.push_name.as_deref(), Some("Display"));
        let favorites = worker.archive.favorites().unwrap();
        assert_eq!(favorites.len(), 1);
        assert_eq!(favorites[0].chat, PEER);
        assert_eq!(favorites[0].jid, PEER);
    }

    #[tokio::test]
    async fn a_stale_answer_cannot_replace_a_new_connection_or_an_explicit_pair() {
        let (mut worker, _, _, _) = receipt_tests::worker();
        let jid = HOSTED_LID.parse().unwrap();
        worker.queue_lid(&jid);
        let lid = "100000000002";
        worker.lid_lookups.disconnect();
        worker.lid_lookups.active = Some(tokio::spawn(async {}));
        let answer = |serial| Answer {
            serial,
            pairs: vec![(lid.into(), "200".into())],
            asked: vec![lid.into()],
        };
        worker.finish_lids(answer(0));
        assert!(worker.lid_lookups.active.is_some());
        assert!(!worker.lid_to_pn.contains_key(lid));
        worker.learn_lid(lid, "300");
        worker.finish_lids(answer(1));
        assert_eq!(worker.canonical(&jid), "300@s.whatsapp.net");
        assert!(worker.lid_lookups.waiting.is_empty());
    }

    #[test]
    fn hosted_device_rows_join_the_owner_without_losing_messages() {
        let (mut worker, _, _, _) = receipt_tests::worker();
        worker.learn_lid("100000000002", "4917663430455");
        for (id, message) in [(HOSTED_LID, "a"), ("4917663430455:99@hosted", "b")] {
            worker.ensure_chat(id, None);
            worker
                .archive
                .insert_message(
                    &crate::archive::tests::message(id, message, 100, false),
                    None,
                )
                .unwrap();
        }
        worker.repair_lid_chats();
        assert!(worker.archive.privacy_chats().unwrap().is_empty());
        for id in ["a", "b"] {
            assert!(worker.archive.message(PEER, id).unwrap().is_some());
        }
    }

    #[test]
    fn merge_reports_combined_clear_boundary_and_source_stars() {
        let (mut worker, events, _, _) = receipt_tests::worker();
        for (chat, id, at) in [
            (PEER_LID, "old", 5),
            (PEER_LID, "starred", 5),
            (PEER_LID, "new", 15),
        ] {
            worker.ensure_chat(chat, None);
            worker
                .archive
                .insert_message(&crate::archive::tests::message(chat, id, at, false), None)
                .unwrap();
        }
        worker.archive.star(PEER_LID, "starred", 20).unwrap();
        worker.ensure_chat(PEER, None);
        worker.archive.clear_chat_through(PEER, 10, false).unwrap();

        worker.learn_lid(PEER_LID_USER, "4917663430455");

        let retention = events
            .try_iter()
            .find_map(|event| match event {
                Event::ChatMerged {
                    from,
                    to,
                    retention,
                    ..
                } if from == PEER_LID && to == PEER => Some(retention),
                _ => None,
            })
            .expect("merge event");
        assert_eq!(retention.through, Some(10));
        assert!(retention.starred.contains("starred"));
        assert!(!retention.starred.contains("old"));
        assert!(worker.archive.message(PEER, "old").unwrap().is_none());
        assert!(worker.archive.message(PEER, "starred").unwrap().is_some());
        assert!(worker.archive.message(PEER, "new").unwrap().is_some());
    }

    #[test]
    fn poll_history_failure_with_old_alias_retries_merged_request() {
        let (mut worker, _events, _, _) = receipt_tests::worker();
        let now = Instant::now();
        worker.ensure_chat(PEER_LID, None);
        worker.poll_history.request(PEER_LID, "poll1", now);
        assert_eq!(
            worker.poll_history.next(now),
            Some((PEER_LID.to_owned(), "poll1".to_owned()))
        );
        worker.learn_lid(PEER_LID_USER, "4917663430455");
        let chat = worker.canonical_str(PEER_LID);
        assert_eq!(chat, PEER);
        worker.poll_history.fail(&chat, "poll1", now, now);
        assert_eq!(worker.poll_history.state(PEER, "poll1"), (true, true, true));
        assert_eq!(
            worker.poll_history.next(now + Duration::from_secs(30)),
            Some((PEER.to_owned(), "poll1".to_owned()))
        );
    }

    #[test]
    fn withheld_merges_replay_before_chats_and_preserve_order() {
        let (mut worker, events, _, _) = receipt_tests::worker();
        const MID_LID: &str = "100000000002@lid";
        worker.privacy_ready = false;
        worker.privacy_confirmed = false;
        worker.ensure_chat(PEER_LID, None);
        worker
            .archive
            .insert_message(
                &crate::archive::tests::message(PEER_LID, "old", 5, false),
                None,
            )
            .unwrap();
        worker.ensure_chat(MID_LID, None);
        worker.archive.clear_chat_through(PEER, 10, false).unwrap();

        worker.merge_privacy_chat(PEER_LID, MID_LID, Some((PEER_LID_USER, "100000000002")));
        worker.merge_privacy_chat(MID_LID, PEER, Some(("100000000002", "4917663430455")));
        assert!(
            events.try_recv().is_err(),
            "merges wait for privacy recovery"
        );
        assert_eq!(worker.withheld_merges.len(), 2);

        worker.reveal_private_content();
        let emitted: Vec<_> = events.try_iter().collect();
        let first_merge = emitted
            .iter()
            .position(|event| matches!(event, Event::ChatMerged { from, to, snapshot: None, .. } if from == PEER_LID && to == MID_LID))
            .expect("first merge");
        let second_merge = emitted
            .iter()
            .position(|event| matches!(event, Event::ChatMerged { from, to, snapshot: None, retention, .. } if from == MID_LID && to == PEER && retention.through == Some(10)))
            .expect("second merge");
        let chats_pos = emitted
            .iter()
            .position(|event| matches!(event, Event::Chats(_)))
            .expect("replacement chats");
        assert!(first_merge < second_merge);
        assert!(second_merge < chats_pos);
        assert!(worker.withheld_merges.is_empty());
    }
}
