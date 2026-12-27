//! Favorite chats and their sync with the phone.
//!
//! The phone keeps one `favorites` app-state value (RegularHigh) holding the
//! whole ordered list. An update from the phone replaces ours, with changes
//! made here and not yet sent replayed on top (see `archive::favorites`). A
//! change made here sends the whole list back, one request at a time with a
//! capped backoff, and never before the phone's list is known: sending first
//! would overwrite favorites this computer has not seen yet.
//!
//! The phone's list may have arrived before ZapFast read it, and a phone that
//! never had favorites sends no update at all, so the first connection reads
//! RegularHigh once as a snapshot. Its completion travels on the same queue as
//! the replayed mutations: once it arrives, a list the phone had would already
//! have been applied, and a list still unknown means the phone has none.

use super::*;
use crate::archive::Favorite;
use whatsapp_rust::schemas;

/// One request at a time: the list is a single value, and a failure blocks
/// every later change as well.
#[derive(Default)]
pub(super) struct FavoriteChats {
    /// The snapshot that learns the phone's list is running.
    reading: bool,
    /// A list is on its way to the phone.
    sending: bool,
    /// The phone's list arrived while ours was being sent, so ours may lack
    /// its change: the queue is kept and the merged list goes out again.
    overtaken: bool,
    /// The phone's list came and could not be stored. Ours lacks it, so it is
    /// not sent, and one still unknown after a snapshot is not an empty one.
    unstored: bool,
    /// When the newest list that could not be stored was made. An older one
    /// that is stored does not make up for it.
    missed: Option<i64>,
    retry_at: Option<Instant>,
    failures: u32,
}

impl FavoriteChats {
    /// As ZapFast starts. A change still queued may come from before a list of
    /// the phone's that could not be stored then, so the phone's is read before
    /// ours goes out.
    pub(super) fn at_start(archive: &crate::archive::Archive) -> Self {
        Self {
            unstored: !matches!(archive.pending_favorites(), Ok(None)),
            ..Self::default()
        }
    }

    fn ready(&self, now: Instant) -> bool {
        !self.reading && !self.sending && self.retry_at.is_none_or(|retry| now >= retry)
    }

    fn settle(&mut self, success: bool, now: Instant) {
        if success {
            self.failures = 0;
            self.retry_at = None;
        } else {
            self.failures = self.failures.saturating_add(1);
            let seconds = (30 * (1_u64 << (self.failures - 1).min(5))).min(15 * 60);
            self.retry_at = Some(now + Duration::from_secs(seconds));
            log::warn!("favorite chats sync paused; retrying in {seconds} seconds");
        }
    }
}

/// The app-state value for a whole favorites list, made at `at` (ms).
pub(super) fn favorites_value(list: &[Favorite], at: i64) -> wa::SyncActionValue {
    {
        let mut proto = wa::SyncActionValue::default();
        proto.favorites_action = MessageField::some({
            let mut proto = wa::sync_action_value::FavoritesAction::default();
            proto.favorites = list
                .iter()
                .map(|favorite| {
                    let mut proto = wa::sync_action_value::favorites_action::Favorite::default();
                    proto.id = Some(favorite.jid.clone());
                    proto
                })
                .collect();
            proto
        });
        proto.timestamp = Some(at);
        proto
    }
}

/// Channels cannot be favorites, as on the phone.
fn is_channel(chat: &str) -> bool {
    chat.ends_with("@newsletter")
}

impl Worker {
    /// The phone's list, which replaces ours.
    pub(super) fn favorite_chats_update(&mut self, update: &wa_events::FavoritesUpdate) {
        let mut list = Vec::new();
        for favorite in &update.action.favorites {
            let Some(jid) = favorite.id.as_deref().and_then(|id| id.parse::<Jid>().ok()) else {
                continue;
            };
            // A privacy id learned later moves the favorite with its chat.
            let chat = self.canonical(&jid);
            if is_channel(&chat) {
                continue;
            }
            list.push(Favorite {
                chat,
                jid: jid.to_non_ad_string(),
            });
        }
        let at = update.timestamp.as_millis();
        match self.archive.apply_phone_favorites(&list, at) {
            Ok(Some(touched)) => {
                // It is the whole list: what was missed before it is in it.
                if self.favorite_chats.missed.is_none_or(|missed| at >= missed) {
                    self.favorite_chats.unstored = false;
                    self.favorite_chats.missed = None;
                }
                if self.favorite_chats.sending {
                    self.favorite_chats.overtaken = true;
                }
                for chat in touched {
                    self.emit_chat(&chat);
                }
                self.pump_favorite_chats();
            }
            Ok(None) => log::debug!("ignored an older favorites list"),
            Err(error) => {
                self.favorite_chats.unstored = true;
                self.favorite_chats.missed = self.favorite_chats.missed.max(Some(at));
                // The phone keeps its newer list, so ours is sent again on
                // top of it once it is known.
                if self.favorite_chats.sending {
                    self.favorite_chats.overtaken = true;
                }
                log::warn!("could not apply the phone's favorites: {error}");
            }
        }
    }

    /// Marks or unmarks a chat here and queues the change for the phone.
    pub(super) fn set_favorite_chat(&mut self, chat: &str, favorite: bool) {
        if is_channel(chat) {
            return;
        }
        match self.archive.set_favorite(chat, favorite) {
            Ok(true) => {
                // Every favorite's place may have shifted after a removal.
                for favorite in self.archive.favorites().unwrap_or_default() {
                    if favorite.chat != chat {
                        self.emit_chat(&favorite.chat);
                    }
                }
                self.emit_chat(chat);
                self.pump_favorite_chats();
            }
            Ok(false) => self.emit_chat(chat),
            Err(error) => self.emit(Event::Error(error.to_string())),
        }
    }

    /// The list to send and the newest queued change it holds, when the
    /// phone's list is known and something waits for it.
    pub(super) fn favorites_to_send(&self) -> Option<(i64, Vec<Favorite>)> {
        if self.favorite_chats.unstored {
            return None;
        }
        self.archive.favorites_synced_at().ok().flatten()?;
        let through = self.archive.pending_favorites().ok().flatten()?;
        Some((through, self.archive.favorites().ok()?))
    }

    /// Learns the phone's list once, then sends queued changes.
    pub(super) fn pump_favorite_chats(&mut self) {
        let now = Instant::now();
        if !matches!(self.status, LinkStatus::Connected) || !self.favorite_chats.ready(now) {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        let synced = match self.archive.favorites_synced_at() {
            Ok(synced) => synced,
            // Not knowing is not the same as knowing of none: a snapshot
            // replays every star, deletion and favorite the phone has, and
            // asking for one each time would never end.
            Err(error) => {
                log::warn!("could not read the favorites sync: {error}");
                self.favorite_chats.settle(false, now);
                return;
            }
        };
        if synced.is_none() || self.favorite_chats.unstored {
            self.favorite_chats.reading = true;
            self.favorite_chats.unstored = false;
            let sender = self.wa_sender.clone();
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
                        log::warn!("could not read favorite chats from the phone: {error}");
                        false
                    }
                };
                let _ = sender.send(RuntimeEvent::FavoriteChatsRead {
                    generation,
                    complete,
                });
            });
            return;
        }
        let Some((through, list)) = self.favorites_to_send() else {
            return;
        };
        self.favorite_chats.sending = true;
        self.favorite_chats.overtaken = false;
        let commands = self.commands.clone();
        tokio::spawn(async move {
            let at = jiff::Timestamp::now().as_millisecond();
            let value = favorites_value(&list, at);
            let result = client
                .send_app_state_action(&schemas::FAVORITES, &[], &value)
                .await;
            if let Err(error) = &result {
                log::debug!("favorite chats not synced: {error}");
            }
            let _ = commands.send(Command::FavoritesSent {
                through,
                at,
                success: result.is_ok(),
            });
        });
    }

    /// The snapshot finished. Every list the phone had is applied by now, so
    /// a list still unknown is an empty one.
    pub(super) fn favorite_chats_read(&mut self, generation: u64, complete: bool) {
        if generation != self.privacy_generation {
            return;
        }
        self.favorite_chats.reading = false;
        let stored = complete && !self.favorite_chats.unstored && self.settle_unknown_favorites();
        // Still missing, so still held back until one is read.
        self.favorite_chats.unstored = !stored;
        if stored {
            self.favorite_chats.missed = None;
        }
        self.favorite_chats.settle(stored, Instant::now());
        if stored {
            self.pump_favorite_chats();
        }
    }

    /// Records an empty list where the phone had none; false when the archive
    /// could not say or take it.
    fn settle_unknown_favorites(&mut self) -> bool {
        let settled = match self.archive.favorites_synced_at() {
            Ok(Some(_)) => return true,
            Ok(None) => self.archive.apply_phone_favorites(&[], 0),
            Err(error) => Err(error),
        };
        match settled {
            Ok(touched) => {
                for chat in touched.unwrap_or_default() {
                    self.emit_chat(&chat);
                }
                true
            }
            Err(error) => {
                log::warn!("could not record the favorites sync: {error}");
                false
            }
        }
    }

    pub(super) fn favorites_sent(&mut self, through: i64, at: i64, success: bool) {
        if !self.favorite_chats.sending {
            return;
        }
        self.favorite_chats.sending = false;
        self.favorite_chats.settle(success, Instant::now());
        if !success {
            return;
        }
        if std::mem::take(&mut self.favorite_chats.overtaken) {
            // The merged list still holds our changes; send it again.
            self.pump_favorite_chats();
            return;
        }
        if let Err(error) = self.archive.favorites_sent(through, at) {
            log::warn!("could not record the favorites sync: {error}");
        }
        self.pump_favorite_chats();
    }
}

#[cfg(test)]
mod tests {
    use super::super::receipt_tests::{PEER, worker};
    use super::*;

    const GROUP: &str = "120363000000000042@g.us";
    const CHANNEL: &str = "120363000000000099@newsletter";

    fn phone_list(worker: &mut Worker, ids: &[&str], at: i64) {
        let update = wa_events::FavoritesUpdate::builder()
            .timestamp(whatsapp_rust::wacore::time::from_millis_or_now(at))
            .action(Box::new({
                let mut proto = wa::sync_action_value::FavoritesAction::default();
                proto.favorites = ids
                    .iter()
                    .map(|id| {
                        let mut proto =
                            wa::sync_action_value::favorites_action::Favorite::default();
                        proto.id = Some((*id).into());
                        proto
                    })
                    .collect();
                proto
            }))
            .sync_origin(whatsapp_rust::types::events::AppStateSyncOrigin::from_full_sync(false))
            .build();
        worker.favorite_chats_update(&update);
    }

    fn chats(worker: &Worker) -> Vec<String> {
        let favorites = worker.archive.favorites().unwrap();
        favorites
            .into_iter()
            .map(|favorite| favorite.chat)
            .collect()
    }

    #[tokio::test]
    async fn a_list_that_overtakes_ours_unstored_keeps_our_change() {
        let (mut worker, _events, _, _) = worker();
        phone_list(&mut worker, &[], 1_000);
        worker.set_favorite_chat(PEER, true);
        let (through, _) = worker.favorites_to_send().unwrap();
        worker.favorite_chats.sending = true;
        worker.archive.execute_for_tests("PRAGMA query_only = ON");
        phone_list(&mut worker, &[GROUP], 3_000);
        worker.archive.execute_for_tests("PRAGMA query_only = OFF");
        worker.favorites_sent(through, 2_000, true);
        phone_list(&mut worker, &[GROUP], 3_000);
        assert_eq!(chats(&worker), [GROUP, PEER]);
    }

    #[tokio::test]
    async fn the_phone_list_replaces_ours_under_phone_numbers_and_in_order() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.learn_lid("167650256810092", "4917663430455");
        worker.archive.ensure_chat(PEER, "Ada").unwrap();
        worker.archive.ensure_chat(GROUP, "Plans").unwrap();
        phone_list(&mut worker, &["15550000002@s.whatsapp.net"], 1_000);
        phone_list(
            &mut worker,
            &[GROUP, "167650256810092@lid", CHANNEL, GROUP],
            2_000,
        );
        assert_eq!(chats(&worker), [GROUP, PEER]);
        let favorites = worker.archive.favorites().unwrap();
        assert_eq!(
            favorites[1].jid, "167650256810092@lid",
            "the phone's own name goes back to it"
        );
        let peer = worker.archive.chat(PEER).unwrap().unwrap();
        assert!(peer.favorite);
        assert_eq!(peer.favorite_position, 1);
        assert!(worker.favorites_to_send().is_none(), "nothing to send back");
    }

    #[tokio::test]
    async fn a_favorite_under_a_privacy_id_moves_to_the_phone_number() {
        let (mut worker, _events, _inbox, _wa) = worker();
        phone_list(&mut worker, &["167650256810092@lid"], 1_000);
        assert_eq!(chats(&worker), ["167650256810092@lid"]);
        worker.learn_lid("167650256810092", "4917663430455");
        assert_eq!(chats(&worker), [PEER]);
    }

    #[tokio::test]
    async fn an_older_list_from_the_phone_is_ignored() {
        let (mut worker, _events, _inbox, _wa) = worker();
        phone_list(&mut worker, &[GROUP], 2_000);
        phone_list(&mut worker, &[PEER], 1_000);
        assert_eq!(chats(&worker), [GROUP]);
    }

    #[tokio::test]
    async fn a_favorite_made_before_the_phone_list_waits_and_joins_it() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.archive.ensure_chat(PEER, "Ada").unwrap();
        worker.set_favorite_chat(PEER, true);
        assert!(worker.archive.chat(PEER).unwrap().unwrap().favorite);
        assert!(
            worker.favorites_to_send().is_none(),
            "the phone's list is unknown, so ours cannot replace it"
        );
        phone_list(&mut worker, &[GROUP], 1_000);
        assert_eq!(chats(&worker), [GROUP, PEER]);
        let (through, list) = worker.favorites_to_send().expect("the merged list");
        let value = favorites_value(&list, 5_000);
        let ids: Vec<_> = value
            .favorites_action
            .as_option()
            .expect("the action")
            .favorites
            .iter()
            .map(|favorite| favorite.id.clone().unwrap_or_default())
            .collect();
        assert_eq!(ids, [GROUP, PEER], "the whole list, in order");
        assert_eq!(value.timestamp, Some(5_000));
        worker.favorite_chats.sending = true;
        worker.favorites_sent(through, 5_000, true);
        assert!(worker.favorites_to_send().is_none());
        phone_list(&mut worker, &[], 4_000);
        assert_eq!(chats(&worker), [GROUP, PEER], "older than what we sent");
    }

    #[tokio::test]
    async fn a_phone_without_favorites_lets_ours_go_out() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.set_favorite_chat(PEER, true);
        worker.favorite_chats.reading = true;
        worker.favorite_chats_read(worker.privacy_generation, true);
        assert_eq!(worker.archive.favorites_synced_at().unwrap(), Some(0));
        let (_, list) = worker.favorites_to_send().expect("ours");
        assert_eq!(list.len(), 1);
    }

    #[tokio::test]
    async fn a_list_that_overtakes_ours_is_sent_again_merged() {
        let (mut worker, _events, _inbox, _wa) = worker();
        phone_list(&mut worker, &[], 1_000);
        worker.set_favorite_chat(PEER, true);
        let (through, _) = worker.favorites_to_send().expect("ours");
        worker.favorite_chats.sending = true;
        phone_list(&mut worker, &[GROUP], 3_000);
        worker.favorites_sent(through, 2_000, true);
        let (_, list) = worker.favorites_to_send().expect("still queued");
        let list: Vec<_> = list.into_iter().map(|favorite| favorite.chat).collect();
        assert_eq!(list, [GROUP, PEER]);
    }

    #[tokio::test]
    async fn channels_are_never_favorites() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.archive.ensure_chat(CHANNEL, "News").unwrap();
        worker.set_favorite_chat(CHANNEL, true);
        phone_list(&mut worker, &[CHANNEL], 1_000);
        assert!(chats(&worker).is_empty());
        assert!(worker.archive.pending_favorites().unwrap().is_none());
    }

    /// With the archive failing, each finished snapshot asked for the next at
    /// once, and every one replays all the phone's stars and deletions.
    #[tokio::test]
    async fn an_archive_that_fails_does_not_ask_for_the_snapshot_over_and_over() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker
            .archive
            .execute_for_tests("ALTER TABLE meta RENAME TO away");
        worker.favorite_chats.reading = true;
        worker.favorite_chats_read(worker.privacy_generation, true);
        assert!(!worker.favorite_chats.ready(Instant::now()), "it waits");
        assert!(
            worker
                .favorite_chats
                .ready(Instant::now() + Duration::from_secs(31))
        );
    }

    /// An archive that cannot say when the list was synced is not one that
    /// never had it, which is the only reason to ask for a snapshot.
    #[tokio::test]
    async fn an_unreadable_sync_time_waits_and_asks_for_no_snapshot() {
        let (mut worker, _events, _inbox, _wa) = worker();
        let directory = tempfile::tempdir().unwrap();
        worker.client = Some(super::super::tests::offline_client(&directory).await);
        worker.status = LinkStatus::Connected;
        worker.pump_favorite_chats();
        assert!(worker.favorite_chats.reading, "never synced, so it asks");

        worker.favorite_chats = FavoriteChats::default();
        worker
            .archive
            .execute_for_tests("ALTER TABLE meta RENAME TO away");
        worker.pump_favorite_chats();
        assert!(!worker.favorite_chats.reading, "it does not know");
        assert!(!worker.favorite_chats.ready(Instant::now()), "it waits");
        assert!(
            worker
                .favorite_chats
                .ready(Instant::now() + Duration::from_secs(31))
        );
    }

    /// A list that came and could not be stored is not an empty list.
    #[tokio::test]
    async fn favorites_that_could_not_be_stored_are_not_taken_for_none() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.archive.ensure_chat(PEER, "Ada").unwrap();
        worker
            .archive
            .execute_for_tests("ALTER TABLE favorites RENAME TO away");
        phone_list(&mut worker, &[PEER], 1_000);
        worker
            .archive
            .execute_for_tests("ALTER TABLE away RENAME TO favorites");
        worker.favorite_chats.reading = true;
        worker.favorite_chats_read(worker.privacy_generation, true);
        assert_eq!(worker.archive.favorites_synced_at().unwrap(), None);
        assert!(
            !worker.favorite_chats.ready(Instant::now()),
            "asked again later"
        );
    }

    /// Sending ours then would take away what the phone added.
    #[tokio::test]
    async fn a_list_that_could_not_be_stored_holds_ours_back() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.archive.ensure_chat(PEER, "Ada").unwrap();
        phone_list(&mut worker, &[PEER], 1_000);
        worker
            .archive
            .execute_for_tests("ALTER TABLE favorites RENAME TO away");
        phone_list(&mut worker, &[PEER, GROUP], 2_000);
        worker
            .archive
            .execute_for_tests("ALTER TABLE away RENAME TO favorites");
        worker.set_favorite_chat(PEER, false);
        assert!(worker.favorites_to_send().is_none());

        // The snapshot brings it again, and ours goes out on top of it.
        worker.favorite_chats.unstored = false;
        phone_list(&mut worker, &[PEER, GROUP], 2_000);
        let (_, list) = worker.favorites_to_send().expect("merged");
        let sent: Vec<&str> = list.iter().map(|favorite| favorite.chat.as_str()).collect();
        assert_eq!(sent, [GROUP]);
    }

    #[tokio::test]
    async fn a_change_queued_before_a_restart_waits_for_the_phones_list() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.archive.ensure_chat(PEER, "Ada").unwrap();
        phone_list(&mut worker, &[PEER], 1_000);
        worker.favorite_chats = FavoriteChats::at_start(&worker.archive);
        assert!(!worker.favorite_chats.unstored, "nothing is queued");

        worker.set_favorite_chat(PEER, false);
        worker.archive.execute_for_tests("PRAGMA query_only = ON");
        phone_list(&mut worker, &[PEER, GROUP], 3_000);
        worker.archive.execute_for_tests("PRAGMA query_only = OFF");
        worker.favorite_chats = FavoriteChats::at_start(&worker.archive);
        assert!(worker.favorites_to_send().is_none());

        phone_list(&mut worker, &[PEER, GROUP], 3_000);
        let (_, list) = worker.favorites_to_send().expect("merged");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].chat, GROUP);
    }

    /// It lacks what the newer one added.
    #[tokio::test]
    async fn an_older_list_that_is_stored_does_not_make_up_for_a_newer_one() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.archive.ensure_chat(PEER, "Ada").unwrap();
        phone_list(&mut worker, &[PEER], 1_000);
        worker.archive.execute_for_tests("PRAGMA query_only = ON");
        phone_list(&mut worker, &[PEER, GROUP], 3_000);
        worker.archive.execute_for_tests("PRAGMA query_only = OFF");
        phone_list(&mut worker, &[PEER], 2_000);
        worker.set_favorite_chat(PEER, false);
        assert!(worker.favorites_to_send().is_none());

        phone_list(&mut worker, &[PEER, GROUP], 3_000);
        let (_, list) = worker.favorites_to_send().expect("merged");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].chat, GROUP);
    }

    #[tokio::test]
    async fn a_newer_list_that_is_stored_makes_up_for_one_that_was_not() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.archive.ensure_chat(PEER, "Ada").unwrap();
        worker.favorite_chats.reading = true;
        worker
            .archive
            .execute_for_tests("ALTER TABLE favorites RENAME TO away");
        phone_list(&mut worker, &[PEER], 1_000);
        worker
            .archive
            .execute_for_tests("ALTER TABLE away RENAME TO favorites");
        phone_list(&mut worker, &[PEER], 2_000);
        worker.favorite_chats_read(worker.privacy_generation, true);
        assert!(worker.favorite_chats.ready(Instant::now()));
    }

    #[tokio::test]
    async fn a_snapshot_that_fails_keeps_ours_back() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.archive.ensure_chat(PEER, "Ada").unwrap();
        phone_list(&mut worker, &[PEER], 1_000);
        worker.set_favorite_chat(PEER, false);
        assert!(worker.favorites_to_send().is_some());
        worker.favorite_chats.reading = true;
        worker.favorite_chats_read(worker.privacy_generation, false);
        assert!(worker.favorites_to_send().is_none());
    }
}
