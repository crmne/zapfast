//! Serialize and back off automatic phone-history requests for poll results.

use crate::model::ChatId;
use std::{
    collections::{HashMap, VecDeque},
    time::{Duration, Instant},
};

type Key = (ChatId, String);
#[derive(Default)]
pub(super) struct Requests {
    queue: VecDeque<(Key, Instant)>,
    active: Option<(Key, Instant)>,
    tried: HashMap<Key, u32>,
}

impl Requests {
    /// Pending, requested this session, and waiting after a failed attempt.
    pub fn state(&self, chat: &str, poll: &str) -> (bool, bool, bool) {
        let key = (chat.to_owned(), poll.to_owned());
        let queued = self.queue.iter().any(|(pending, _)| pending == &key);
        (
            queued
                || self
                    .active
                    .as_ref()
                    .is_some_and(|(active, _)| active == &key),
            self.tried.contains_key(&key),
            queued && self.tried.get(&key).is_some_and(|&failures| failures > 0),
        )
    }

    pub fn request(&mut self, chat: &str, poll: &str, now: Instant) {
        let key = (chat.to_owned(), poll.to_owned());
        if self.state(chat, poll).0 || self.queue.len() >= 64 {
            return;
        }
        self.tried.entry(key.clone()).or_insert(0);
        self.queue.push_back((key, now));
    }

    /// Whether a phone-history request is on its way right now. The phone
    /// answers one at a time, so anything else that asks for history has to
    /// wait for this one, not only for the ones the reader asked for.
    pub fn in_flight(&self) -> bool {
        self.active.is_some()
    }

    pub fn next(&mut self, now: Instant) -> Option<Key> {
        if self.active.is_some() {
            return None;
        }
        let index = self.queue.iter().position(|(_, due)| *due <= now)?;
        let (key, _) = self.queue.remove(index)?;
        self.active = Some((key.clone(), now));
        Some(key)
    }

    pub fn finish(&mut self, chat: &str, poll: &str) {
        let key = (chat.to_owned(), poll.to_owned());
        self.queue.retain(|(pending, _)| pending != &key);
        if self
            .active
            .as_ref()
            .is_some_and(|(active, _)| active == &key)
        {
            self.active = None;
        }
        self.tried.insert(key, 0);
    }

    pub fn fail(&mut self, chat: &str, poll: &str, requested: Instant, now: Instant) {
        if self
            .active
            .as_ref()
            .is_some_and(|((active_chat, active_poll), started)| {
                active_chat == chat && active_poll == poll && *started == requested
            })
        {
            self.defer(now);
        }
    }

    fn defer(&mut self, now: Instant) -> Option<Key> {
        let (key, _) = self.active.take()?;
        let failures = self.tried.entry(key.clone()).or_default();
        *failures = failures.saturating_add(1);
        let delay = (30 * (1_u64 << (*failures - 1).min(5))).min(900);
        self.queue
            .push_back((key.clone(), now + Duration::from_secs(delay)));
        Some(key)
    }

    /// Ends a request the phone left without usable votes. It reached the
    /// phone, and an iPhone shows a notification for every one, so it is asked
    /// again only when `retry` allows it (Fetch older history, #842).
    pub fn expire(&mut self, now: Instant, retry: bool) -> Option<Key> {
        if !self.active.as_ref().is_some_and(|(_, started)| {
            now.saturating_duration_since(*started) >= Duration::from_secs(30)
        }) {
            return None;
        }
        if retry {
            return self.defer(now);
        }
        self.active.take().map(|(key, _)| key)
    }

    pub fn reconnect(&mut self, now: Instant) {
        for (_, due) in &mut self.queue {
            *due = now;
        }
    }

    /// Moves a merged chat's vote-snapshot requests to the chat it joined, so
    /// a poll asked for under the privacy id is neither forgotten nor asked
    /// for a second time under the phone number.
    pub fn merge_chat(&mut self, from: &str, to: &str) {
        if from == to {
            return;
        }
        let mut queue: VecDeque<(Key, Instant)> = VecDeque::with_capacity(self.queue.len());
        for (key, due) in self.queue.drain(..) {
            let key = renamed(key, from, to);
            match queue.iter_mut().find(|(known, _)| *known == key) {
                Some((_, known_due)) => *known_due = (*known_due).min(due),
                None => queue.push_back((key, due)),
            }
        }
        self.queue = queue;
        if let Some((key, _)) = &mut self.active {
            *key = renamed(key.clone(), from, to);
            self.queue.retain(|(queued, _)| queued != key);
        }
        self.tried = std::mem::take(&mut self.tried)
            .into_iter()
            .map(|(key, failures)| (renamed(key, from, to), failures))
            .fold(HashMap::new(), |mut tried, (key, failures)| {
                let known = tried.entry(key).or_insert(0_u32);
                *known = (*known).max(failures);
                tried
            });
    }
}

/// The same key under the chat a privacy id merged into.
fn renamed((chat, poll): Key, from: &str, to: &str) -> Key {
    (if chat == from { to.to_owned() } else { chat }, poll)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A poll nobody voted in never gets a usable answer: retrying it for as
    /// long as ZapFast runs made an iPhone notify every few minutes (#842).
    #[test]
    fn an_unanswered_poll_is_asked_once_without_fetch_older_history() {
        let mut requests = Requests::default();
        let now = Instant::now();
        requests.request("chat", "one", now);
        assert!(requests.next(now).is_some());
        let expired = now + Duration::from_secs(30);
        assert_eq!(
            requests.expire(expired, false),
            Some(("chat".into(), "one".into()))
        );
        assert_eq!(requests.state("chat", "one"), (false, true, false));
        requests.reconnect(expired);
        assert!(requests.next(now + Duration::from_secs(3600)).is_none());

        // One that never reached the phone still goes out later.
        requests.request("chat", "two", expired);
        assert!(requests.next(expired).is_some());
        requests.fail("chat", "two", expired, expired);
        assert!(requests.next(expired + Duration::from_secs(30)).is_some());
    }

    #[test]
    fn poll_history_retries_automatically_without_spinning_or_parallel_requests() {
        let mut requests = Requests::default();
        let now = Instant::now();
        requests.request("chat", "one", now);
        requests.request("chat", "one", now);
        requests.request("chat", "two", now);
        assert_eq!(requests.next(now), Some(("chat".into(), "one".into())));
        assert!(requests.next(now).is_none());
        assert!(
            requests
                .expire(now + Duration::from_secs(29), true)
                .is_none()
        );
        assert_eq!(
            requests.expire(now + Duration::from_secs(30), true),
            Some(("chat".into(), "one".into()))
        );
        assert_eq!(requests.state("chat", "one"), (true, true, true));
        assert_eq!(
            requests.next(now + Duration::from_secs(30)),
            Some(("chat".into(), "two".into()))
        );
        requests.finish("chat", "two");
        assert!(requests.next(now + Duration::from_secs(59)).is_none());
        assert_eq!(
            requests.next(now + Duration::from_secs(60)),
            Some(("chat".into(), "one".into()))
        );
        // An error from the expired attempt must not cancel its replacement.
        requests.fail("chat", "one", now, now + Duration::from_secs(61));
        assert_eq!(requests.state("chat", "one"), (true, true, false));
        requests.fail(
            "chat",
            "one",
            now + Duration::from_secs(60),
            now + Duration::from_secs(61),
        );
        assert!(requests.next(now + Duration::from_secs(120)).is_none());
        assert_eq!(
            requests.next(now + Duration::from_secs(121)),
            Some(("chat".into(), "one".into()))
        );
        requests.finish("chat", "one");
        assert_eq!(requests.state("chat", "one"), (false, true, false));
        assert!(requests.next(now + Duration::from_secs(1000)).is_none());
    }

    /// A privacy-id chat merged after a vote snapshot was asked for leaves
    /// the request with the phone-number chat instead of asking again.
    #[test]
    fn merging_a_chat_moves_its_pending_requests_and_failures() {
        let mut requests = Requests::default();
        let now = Instant::now();
        requests.request("9@lid", "poll", now);
        requests.request("1@s.whatsapp.net", "poll", now);
        assert_eq!(requests.next(now), Some(("9@lid".into(), "poll".into())));
        requests.merge_chat("9@lid", "1@s.whatsapp.net");
        assert_eq!(requests.state("9@lid", "poll"), (false, false, false));
        assert_eq!(
            requests.state("1@s.whatsapp.net", "poll"),
            (true, true, false),
            "one pending request, not two"
        );
        requests.finish("1@s.whatsapp.net", "poll");
        assert_eq!(
            requests.state("1@s.whatsapp.net", "poll"),
            (false, true, false)
        );
    }
}
