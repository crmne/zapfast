//! Paces sticker downloads so a burst of them never trips WhatsApp's rate
//! limit. Fetching every missing favorite at once on connecting (126 for one
//! reader) answered `429 rate-overlimit` and left the account throttled, so
//! the next picture or sticker the reader sent failed too (#298, #307).
//! Opening the picker did the same with the chat stickers it fetches (#405).

use std::collections::{HashSet, VecDeque};
use std::time::{Duration, Instant};

/// Favorites started per tick of the worker's five-second clock.
const PER_TICK: usize = 2;
/// Favorite downloads, and picker downloads (recent and chat stickers
/// together), allowed in flight at once.
pub(super) const IN_FLIGHT: usize = 2;
/// The first pause after the server says to slow down, doubled each time
/// it says so again, up to [`LONGEST`].
const FIRST: Duration = Duration::from_secs(30);
const LONGEST: Duration = Duration::from_secs(15 * 60);
/// How long a favorite whose file is gone from the servers rests before it
/// is asked for again.
pub(super) const GONE_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);

#[derive(Default)]
pub(super) struct Pace {
    queue: VecDeque<String>,
    queued: HashSet<String>,
    until: Option<Instant>,
    pause: Duration,
}

impl Pace {
    /// Queues a favorite for fetching, once.
    pub(super) fn push(&mut self, hash: String) {
        if self.queued.insert(hash.clone()) {
            self.queue.push_back(hash);
        }
    }

    /// Whether downloads may start now, or the server asked to wait.
    pub(super) fn open(&self, now: Instant) -> bool {
        self.until.is_none_or(|until| now >= until)
    }

    /// The favorites to start now, given how many are already in flight.
    pub(super) fn take(&mut self, now: Instant, in_flight: usize) -> Vec<String> {
        if !self.open(now) {
            return Vec::new();
        }
        let room = PER_TICK.min(IN_FLIGHT.saturating_sub(in_flight));
        let taken: Vec<String> = (0..room).map_while(|_| self.queue.pop_front()).collect();
        for hash in &taken {
            self.queued.remove(hash);
        }
        taken
    }

    /// The server said to slow down: pause every sticker download, longer
    /// each time it says so again before a pause has passed.
    pub(super) fn limited(&mut self, now: Instant) {
        let again = self.until.is_some_and(|until| now < until + self.pause);
        self.pause = if again {
            (self.pause * 2).min(LONGEST)
        } else {
            FIRST
        };
        self.until = Some(now + self.pause);
    }

    pub(super) fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }
}

/// Whether a download error names this HTTP status, in either of the
/// library's spellings: `status: 403` in a plain message, or
/// `http_status: Some(403)` in its `MediaFailure` diagnostic (#888).
fn names_status(error: &str, code: u16) -> bool {
    error.contains(&format!("status: {code}"))
        || error.contains(&format!("http_status: Some({code})"))
}

/// Whether a download error is the server's rate limit. A media session the
/// server refuses carries the code as `iq_code`, with no HTTP status.
pub(super) fn rate_limited(error: &str) -> bool {
    error.contains("rate-overlimit")
        || error.contains("code=429")
        || error.contains("iq_code: Some(429)")
        || names_status(error, 429)
}

/// Whether a download error means the file is gone from the servers, so
/// asking again soon cannot help.
pub(super) fn gone(error: &str) -> bool {
    [403, 404, 410]
        .iter()
        .any(|&code| names_status(error, code))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn favorites_start_two_at_a_time_and_only_once_each() {
        let mut pace = Pace::default();
        let now = Instant::now();
        for hash in ["a", "b", "c", "a"] {
            pace.push(hash.to_owned());
        }
        assert_eq!(pace.take(now, 0), ["a", "b"]);
        assert_eq!(pace.take(now, 2), Vec::<String>::new(), "two in flight");
        assert_eq!(pace.take(now, 1), ["c"]);
        assert!(pace.is_empty());
    }

    #[test]
    fn a_rate_limit_pauses_and_a_second_one_pauses_longer() {
        let mut pace = Pace::default();
        pace.push("a".to_owned());
        let now = Instant::now();
        pace.limited(now);
        assert!(!pace.open(now + Duration::from_secs(29)));
        assert!(pace.take(now + Duration::from_secs(29), 0).is_empty());
        let later = now + Duration::from_secs(30);
        assert!(pace.open(later));
        pace.limited(later);
        assert!(!pace.open(later + Duration::from_secs(59)));
        assert!(pace.open(later + Duration::from_secs(60)));
        // Long after the last pause, the next one starts short again.
        let much_later = later + Duration::from_secs(3600);
        pace.limited(much_later);
        assert!(pace.open(much_later + FIRST));
    }

    #[test]
    fn errors_are_read_the_way_the_library_writes_them() {
        assert!(rate_limited(
            "received a server error response: code=429, text='rate-overlimit'"
        ));
        assert!(gone("Download failed with status: 403"));
        assert!(gone("Download media not found/expired with status: 410"));
        assert!(!gone(
            "received a server error response: code=429, text='rate-overlimit'"
        ));
        assert!(!rate_limited("Download failed with status: 403"));
    }

    /// A media failure prints its status the way the library's
    /// `MediaFailure` diagnostic does, which once read as neither gone nor
    /// rate limited, so a favorite every host refused was asked for again
    /// on every connection (#888).
    #[test]
    fn media_failure_diagnostics_are_read_too() {
        let failure = |status: &str| {
            format!(
                "the CDN rejected the media reference: MediaFailure {{ preparation: None, \
                 iq_kind: None, iq_code: None, http_status: {status}, io_kind: None, \
                 media_validation: false, .. }}"
            )
        };
        for code in ["403", "404", "410"] {
            let error = failure(&format!("Some({code})"));
            assert!(gone(&error), "{code} is gone");
            assert!(!rate_limited(&error), "{code} is not a rate limit");
        }
        let limited = format!("every media host failed: {}", failure("Some(429)"));
        assert!(rate_limited(&limited));
        assert!(!gone(&limited));
        assert!(!gone(&failure("Some(500)")));
        assert!(!gone(&failure("Some(4030)")));
        assert!(!gone(&failure("None")));
        assert!(!rate_limited(&failure("None")));
    }

    /// A rate limit on the media session, asked for before any download,
    /// reaches the log without an HTTP status.
    #[test]
    fn a_refused_media_session_is_a_rate_limit() {
        let refused = |code: &str| {
            format!(
                "failed to obtain media session (forced refresh: false): MediaFailure {{ \
                 preparation: None, iq_kind: Some(\"server_rejection\"), iq_code: {code}, \
                 http_status: None, io_kind: None, media_validation: false, .. }}"
            )
        };
        assert!(rate_limited(&refused("Some(429)")));
        assert!(!gone(&refused("Some(429)")));
        assert!(!rate_limited(&refused("Some(500)")));
    }
}
