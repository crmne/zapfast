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
    /// The ones the reader asked for. Each goes out once and ends with an
    /// answer or an error, whatever the automatic ones do. True where an
    /// automatic one was waiting, which goes on after an error.
    asked: HashMap<Key, bool>,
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

    /// Queues a request; `asked` when the reader made it.
    pub fn request(&mut self, chat: &str, poll: &str, asked: bool, now: Instant) {
        let key = (chat.to_owned(), poll.to_owned());
        if asked {
            // It goes out next, ahead of the automatic ones and whatever
            // their number.
            let waiting = self.state(chat, poll).0;
            self.queue.retain(|(queued, _)| *queued != key);
            self.tried.insert(key.clone(), 0);
            self.asked.entry(key.clone()).or_insert(waiting);
            if !self.state(chat, poll).0 {
                self.queue.push_front((key, now));
            }
            return;
        }
        // The reader's stands for both, and this one goes on after an error.
        if let Some(automatic) = self.asked.get_mut(&key) {
            *automatic = true;
        }
        if self.state(chat, poll).0 || self.queue.len() >= 64 {
            return;
        }
        self.tried.entry(key.clone()).or_insert(0);
        self.queue.push_back((key, now));
    }

    /// Whether the reader waits for this poll's votes.
    #[cfg(test)]
    pub fn asked(&self, chat: &str, poll: &str) -> bool {
        self.asked.contains_key(&(chat.to_owned(), poll.to_owned()))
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
        self.asked.remove(&key);
        self.tried.insert(key, 0);
    }

    /// The phone answered the reader, with votes that could not all be read.
    /// Their wait ends. An automatic recovery goes on where `retry` allows it.
    pub fn answered(&mut self, chat: &str, poll: &str, retry: bool, now: Instant) {
        let key = (chat.to_owned(), poll.to_owned());
        if self
            .active
            .as_ref()
            .is_none_or(|(active, _)| *active != key)
        {
            return;
        }
        match self.asked.get(&key) {
            Some(true) if retry => {
                self.asked.remove(&key);
                self.defer(now);
            }
            Some(_) => self.finish(chat, poll),
            None => {}
        }
    }

    /// A request that could not be sent waits to go out later, unless only the
    /// reader asked for it. True for the reader's.
    pub fn fail(&mut self, chat: &str, poll: &str, requested: Instant, now: Instant) -> bool {
        let Some((key, _)) =
            self.active
                .as_ref()
                .filter(|((active_chat, active_poll), started)| {
                    active_chat == chat && active_poll == poll && *started == requested
                })
        else {
            return false;
        };
        let asked = self.asked.remove(key);
        if asked == Some(false) {
            self.active = None;
        } else {
            self.defer(now);
        }
        asked.is_some()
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
    /// again only when `retry` allows it (Fetch older history, #842). One only
    /// the reader asked for is never asked again. True for the reader's.
    pub fn expire(&mut self, now: Instant, retry: bool) -> Option<(Key, bool)> {
        if !self.active.as_ref().is_some_and(|(_, started)| {
            now.saturating_duration_since(*started) >= Duration::from_secs(30)
        }) {
            return None;
        }
        let (key, _) = self.active.as_ref()?;
        let asked = self.asked.remove(key);
        let key = if retry && asked != Some(false) {
            self.defer(now)
        } else {
            self.active.take().map(|(key, _)| key)
        };
        key.map(|key| (key, asked.is_some()))
    }

    /// Makes the request on its way `by` older, for tests of its timeout.
    #[cfg(test)]
    pub fn backdate(&mut self, by: Duration) {
        if let Some((_, started)) = &mut self.active {
            *started -= by;
        }
    }

    pub fn reconnect(&mut self, now: Instant) {
        for (_, due) in &mut self.queue {
            *due = now;
        }
    }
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
        requests.request("chat", "one", false, now);
        assert!(requests.next(now).is_some());
        let expired = now + Duration::from_secs(30);
        assert_eq!(
            requests.expire(expired, false),
            Some((("chat".into(), "one".into()), false))
        );
        assert_eq!(requests.state("chat", "one"), (false, true, false));
        requests.reconnect(expired);
        assert!(requests.next(now + Duration::from_secs(3600)).is_none());

        // One that never reached the phone still goes out later.
        requests.request("chat", "two", false, expired);
        assert!(requests.next(expired).is_some());
        requests.fail("chat", "two", expired, expired);
        assert!(requests.next(expired + Duration::from_secs(30)).is_some());
    }

    /// The reader hears of the failure, and the poll still recovers on its own.
    #[test]
    fn asking_for_a_poll_that_recovers_on_its_own_does_not_end_that() {
        let now = Instant::now();
        let later = now + Duration::from_secs(60);
        for (sent, reader_first) in [(false, false), (true, false), (true, true)] {
            let mut requests = Requests::default();
            requests.request("chat", "one", reader_first, now);
            requests.request("chat", "one", !reader_first, now);
            assert!(requests.next(now).is_some());
            if sent {
                let expired = requests.expire(now + Duration::from_secs(30), true);
                assert_eq!(expired, Some((("chat".into(), "one".into()), true)));
            } else {
                assert!(requests.fail("chat", "one", now, now));
            }
            assert!(!requests.asked("chat", "one"));
            assert!(requests.next(later).is_some(), "sent {sent}");
        }
    }

    #[test]
    fn an_incomplete_answer_ends_only_the_readers_wait() {
        let now = Instant::now();
        let later = now + Duration::from_secs(60);
        for (automatic, retry) in [(false, true), (true, false), (true, true)] {
            let mut requests = Requests::default();
            if automatic {
                requests.request("chat", "one", false, now);
            }
            requests.request("chat", "one", true, now);
            requests.answered("chat", "one", retry, now);
            assert!(requests.asked("chat", "one"), "it has not gone out yet");
            assert!(requests.next(now).is_some());
            requests.answered("chat", "one", retry, now);
            assert!(!requests.asked("chat", "one"));
            assert!(!requests.in_flight());
            assert_eq!(requests.next(later).is_some(), automatic && retry);
        }
    }

    #[test]
    fn a_request_the_reader_made_goes_before_a_full_queue() {
        let mut requests = Requests::default();
        let now = Instant::now();
        for n in 0..70 {
            requests.request("chat", &n.to_string(), false, now);
        }
        assert!(!requests.state("chat", "69").0, "there is no room for it");
        for poll in ["69", "3"] {
            requests.request("chat", poll, true, now);
            assert_eq!(requests.next(now), Some(("chat".into(), poll.into())));
            requests.finish("chat", poll);
        }
        assert_eq!(requests.next(now), Some(("chat".into(), "0".into())));
    }

    /// The reader hears how it went, and asks again if they want to.
    #[test]
    fn a_request_the_reader_made_goes_out_once() {
        let mut requests = Requests::default();
        let now = Instant::now();
        let late = now + Duration::from_secs(30);
        let poll = || ("chat".to_owned(), "one".to_owned());
        requests.request("chat", "one", true, now);
        assert_eq!(requests.next(now), Some(poll()));
        assert_eq!(requests.expire(late, true), Some((poll(), true)));
        assert!(!requests.state("chat", "one").0);

        requests.request("chat", "one", true, late);
        assert_eq!(requests.next(late), Some(poll()));
        assert!(requests.fail("chat", "one", late, late));
        assert!(!requests.state("chat", "one").0);

        // An automatic one that waits after a failure goes out at once.
        requests.request("chat", "one", false, late);
        assert_eq!(requests.next(late), Some(poll()));
        assert!(!requests.fail("chat", "one", late, late));
        assert!(requests.next(late).is_none());
        requests.request("chat", "one", true, late);
        assert_eq!(requests.next(late), Some(poll()));
        assert_eq!(
            requests.expire(late + Duration::from_secs(30), true),
            Some((poll(), true))
        );
    }

    #[test]
    fn poll_history_retries_automatically_without_spinning_or_parallel_requests() {
        let mut requests = Requests::default();
        let now = Instant::now();
        requests.request("chat", "one", false, now);
        requests.request("chat", "one", false, now);
        requests.request("chat", "two", false, now);
        assert_eq!(requests.next(now), Some(("chat".into(), "one".into())));
        assert!(requests.next(now).is_none());
        assert!(
            requests
                .expire(now + Duration::from_secs(29), true)
                .is_none()
        );
        assert_eq!(
            requests.expire(now + Duration::from_secs(30), true),
            Some((("chat".into(), "one".into()), false))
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
}
