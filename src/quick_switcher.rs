//! Candidates and ranking for the `Cmd/Ctrl+P` quick switcher.

use std::cmp::Ordering;

use crate::model::{AccountId, ChatId};
use crate::util::{search_key, search_matches};

/// Extracts only ASCII digits from `text` (for matching phone numbers / JIDs).
pub fn digits_only(text: &str) -> String {
    text.bytes()
        .filter(u8::is_ascii_digit)
        .map(char::from)
        .collect()
}

/// Returns whether a query looks like it could match a phone number or JID
/// digits (at least 2 digits, no alphabetic characters).
fn query_phone_digits(query: &str) -> Option<String> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut digits = String::new();
    for ch in trimmed.chars() {
        if ch.is_ascii_digit() {
            digits.push(ch);
        } else if matches!(ch, '+' | ' ' | '-' | '(' | ')' | '.') {
            continue;
        } else {
            return None;
        }
    }
    (digits.len() >= 2).then_some(digits)
}

/// One chat of the account on screen.
#[derive(Clone, Debug)]
pub struct Candidate {
    /// The account the chat belongs to.
    pub account: AccountId,
    /// The chat's id, unique only inside its account.
    pub chat_id: ChatId,
    /// The chat's name.
    pub title: String,
    /// Single line under the name: draft, last message, members or number.
    pub subtitle: String,
    /// Whether `subtitle` is a draft and should be accented.
    pub is_draft: bool,
    /// Digits of the chat's phone number, for phone search.
    pub phone_digits: String,
    /// When the last message arrived.
    pub last_activity: i64,
    /// Unread messages.
    pub unread: u32,
    /// Whether the reader marked the chat unread.
    pub marked_unread: bool,
    /// Whether the chat is muted now.
    pub muted: bool,
    /// Whether the chat is pinned.
    pub pinned: bool,
    /// Whether the chat is archived.
    pub archived: bool,
    /// Whether the chat is locked.
    pub locked: bool,
    /// Whether this is the chat open on screen.
    pub is_current: bool,
    /// How recently the reader left the chat, `0` being the last one.
    pub mru_rank: Option<usize>,
    /// [`search_key`] of the title.
    pub title_key: String,
    /// [`search_key`] of the other names to search, such as group members.
    pub secondary_key: String,
}

impl Candidate {
    /// Whether the chat shows an unread badge.
    pub fn looks_unread(&self) -> bool {
        self.unread > 0 || self.marked_unread
    }
}

/// The indices of the `candidates` to list for `query`, best first.
///
/// With no query, the chats the reader left come first, so `Cmd/Ctrl+P` and
/// `Enter` goes back to the last one; then unread chats, then the rest, with
/// the open chat last. Archived chats show only if recently open. A query
/// matches names as the chat list does, then phone numbers, then group
/// members. Locked chats are listed only with `allow_locked`.
pub fn rank_candidates(candidates: &[Candidate], query: &str, allow_locked: bool) -> Vec<usize> {
    let key = search_key(query.trim());
    let phone = query_phone_digits(query);
    let mut hits: Vec<(u8, usize)> = candidates
        .iter()
        .enumerate()
        .filter(|(_, c)| allow_locked || !c.locked)
        .filter_map(|(index, c)| {
            let tier = if key.is_empty() {
                (!c.archived || c.mru_rank.is_some() || c.is_current).then_some(0)
            } else if search_matches(&c.title_key, &key) {
                Some(0)
            } else if phone
                .as_ref()
                .is_some_and(|digits| c.phone_digits.contains(digits))
            {
                Some(1)
            } else {
                search_matches(&c.secondary_key, &key).then_some(2)
            };
            tier.map(|tier| (tier, index))
        })
        .collect();
    hits.sort_by(|&(tier_a, a), &(tier_b, b)| {
        let (a, b) = (&candidates[a], &candidates[b]);
        if key.is_empty() {
            compare_empty(a, b)
        } else {
            tier_a.cmp(&tier_b).then_with(|| compare_matches(a, b))
        }
    });
    hits.into_iter().map(|(_, index)| index).collect()
}

fn empty_bucket(c: &Candidate) -> u8 {
    if c.is_current {
        3
    } else if c.mru_rank.is_some() {
        0
    } else if c.looks_unread() {
        1
    } else {
        2
    }
}

fn compare_empty(a: &Candidate, b: &Candidate) -> Ordering {
    let bucket = empty_bucket(a);
    bucket
        .cmp(&empty_bucket(b))
        .then_with(|| match bucket {
            0 => a.mru_rank.cmp(&b.mru_rank),
            1 => a
                .muted
                .cmp(&b.muted)
                .then_with(|| b.last_activity.cmp(&a.last_activity)),
            _ => b
                .pinned
                .cmp(&a.pinned)
                .then_with(|| b.last_activity.cmp(&a.last_activity)),
        })
        .then_with(|| a.title.cmp(&b.title))
}

/// Order among matches of one tier: unread, recently open, pinned, newest.
fn compare_matches(a: &Candidate, b: &Candidate) -> Ordering {
    let unread = |c: &Candidate| match (c.looks_unread(), c.muted) {
        (true, false) => 0u8,
        (true, true) => 1,
        (false, _) => 2,
    };
    let recent = |c: &Candidate| c.mru_rank.unwrap_or(usize::MAX);
    unread(a)
        .cmp(&unread(b))
        .then_with(|| recent(a).cmp(&recent(b)))
        .then_with(|| b.pinned.cmp(&a.pinned))
        .then_with(|| b.last_activity.cmp(&a.last_activity))
        .then_with(|| a.title.cmp(&b.title))
}

/// State of the quick switcher.
#[derive(Default)]
pub struct QuickSwitcherState {
    pub open: bool,
    pub query: String,
    pub selected: usize,
    pub focus_input: bool,
    pub scroll_to_selected: bool,
    /// Set by `quick_switcher_keys` on `Enter` and resolved inside
    /// `ui::quick_switcher::show` after the search field processes this
    /// frame's text/paste events and re-ranks candidates.
    pub pending_confirm: bool,
    pub dirty: bool,
    pub allow_locked: bool,
    pub candidates: Vec<Candidate>,
    /// Indices into `candidates`, best first.
    pub results: Vec<usize>,
}

impl QuickSwitcherState {
    /// Opens the palette fresh with an empty query and row 0 pre-selected.
    pub fn open(&mut self) {
        self.open = true;
        self.query.clear();
        self.selected = 0;
        self.focus_input = true;
        self.scroll_to_selected = true;
        self.pending_confirm = false;
        self.dirty = true;
        self.results.clear();
    }

    /// Closes the palette and clears transient search state.
    pub fn close(&mut self) {
        self.open = false;
        self.query.clear();
        self.selected = 0;
        self.focus_input = false;
        self.scroll_to_selected = false;
        self.pending_confirm = false;
        self.dirty = false;
        self.candidates.clear();
        self.results.clear();
    }

    /// Replaces the candidate list and re-ranks against the current query,
    /// preserving the currently selected `(AccountId, ChatId)` when it still
    /// appears in the ranked results.
    pub fn set_candidates(&mut self, candidates: Vec<Candidate>, allow_locked: bool) {
        let previous_selected = self.selected;
        let selected_key = self
            .selected_candidate()
            .map(|c| (c.account.clone(), c.chat_id.clone()));
        self.candidates = candidates;
        self.allow_locked = allow_locked;
        self.dirty = false;
        self.rerank();
        if let Some((account, chat_id)) = selected_key {
            match self.results.iter().position(|&index| {
                let c = &self.candidates[index];
                c.account == account && c.chat_id == chat_id
            }) {
                Some(new_idx) => self.selected = new_idx,
                // Enter was meant for the chat that left, not its neighbour.
                None => self.pending_confirm = false,
            }
        }
        if self.selected != previous_selected {
            self.scroll_to_selected = true;
        }
    }

    /// Updates the query, re-ranks results, and resets selection to row 0.
    pub fn set_query(&mut self, query: String) {
        if self.query != query {
            self.query = query;
            self.selected = 0;
            self.scroll_to_selected = true;
            self.rerank();
        }
    }

    /// Re-runs the matcher with the current query and candidates.
    pub fn rerank(&mut self) {
        self.results = rank_candidates(&self.candidates, &self.query, self.allow_locked);
        if self.results.is_empty() || self.selected >= self.results.len() {
            self.selected = 0;
        }
    }

    /// Moves selection by `delta` (`-1` up, `+1` down), wrapping cleanly.
    pub fn step(&mut self, delta: isize) {
        if self.results.is_empty() {
            self.selected = 0;
            return;
        }
        let len = self.results.len() as isize;
        self.selected = (self.selected as isize + delta).rem_euclid(len) as usize;
        self.scroll_to_selected = true;
    }

    /// Returns the currently selected candidate, if any.
    pub fn selected_candidate(&self) -> Option<&Candidate> {
        self.candidates.get(*self.results.get(self.selected)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(id: &str, title: &str) -> Candidate {
        Candidate {
            account: AccountId::first(),
            chat_id: id.into(),
            title: title.into(),
            subtitle: String::new(),
            is_draft: false,
            phone_digits: digits_only(id),
            last_activity: 0,
            unread: 0,
            marked_unread: false,
            muted: false,
            pinned: false,
            archived: false,
            locked: false,
            is_current: false,
            mru_rank: None,
            title_key: search_key(title),
            secondary_key: String::new(),
        }
    }

    fn titles<'a>(candidates: &'a [Candidate], query: &str) -> Vec<&'a str> {
        rank_candidates(candidates, query, false)
            .into_iter()
            .map(|index| candidates[index].title.as_str())
            .collect()
    }

    #[test]
    fn a_vanished_selection_cancels_a_pending_enter() {
        let mut state = QuickSwitcherState::default();
        state.open();
        state.set_candidates(vec![cand("1", "Ada"), cand("2", "Bob")], false);
        state.pending_confirm = true;
        state.set_candidates(vec![cand("2", "Bob")], false);
        assert!(
            !state.pending_confirm,
            "Enter must not open the replacement"
        );
    }

    #[test]
    fn empty_query_puts_previous_chat_first_and_hides_unvisited_archived() {
        let mut current = cand("1", "Current");
        current.is_current = true;
        let mut previous = cand("2", "Previous");
        previous.mru_rank = Some(0);
        let mut unread = cand("3", "Unread");
        unread.unread = 2;
        let other = cand("4", "Other");
        let mut archived = cand("5", "Archived");
        archived.archived = true;
        let all = [current, other, archived, unread, previous];
        assert_eq!(titles(&all, ""), ["Previous", "Unread", "Other", "Current"]);
        assert_eq!(titles(&all, "arch"), ["Archived"]);
    }

    #[test]
    fn matches_follow_unread_recency_of_use_pinned_and_activity() {
        let mut unread = cand("1", "Alex");
        unread.unread = 1;
        let mut recent = cand("2", "Alan");
        recent.mru_rank = Some(0);
        let mut pinned = cand("3", "Alec");
        pinned.pinned = true;
        let mut newer = cand("4", "Alma");
        newer.last_activity = 10;
        let older = cand("5", "Alva");
        let all = [older, newer, pinned, recent, unread];
        assert_eq!(titles(&all, "al"), ["Alex", "Alan", "Alec", "Alma", "Alva"]);
    }

    #[test]
    fn names_match_without_case_or_accents() {
        let all = [cand("1", "José Weiß"), cand("2", "STRAẞE")];
        assert_eq!(titles(&all, "jose weiss"), ["José Weiß"]);
        assert_eq!(titles(&all, "straße"), ["STRAẞE"]);
    }

    #[test]
    fn phone_and_member_matches_rank_below_names() {
        let mut group = cand("1", "Hikers");
        group.secondary_key = search_key("Ada Lovelace");
        let named = cand("2", "Ada");
        let number = cand("15550104477@s.whatsapp.net", "Grace");
        let all = [group, number, named];
        assert_eq!(titles(&all, "ada"), ["Ada", "Hikers"]);
        assert_eq!(titles(&all, "+1 (555) 010-4477"), ["Grace"]);
    }

    #[test]
    fn locked_chats_never_leak_when_folder_closed() {
        let mut locked = cand("1", "Secret");
        locked.locked = true;
        locked.mru_rank = Some(0);
        let all = [locked];
        assert!(rank_candidates(&all, "", false).is_empty());
        assert!(rank_candidates(&all, "secret", false).is_empty());
        assert_eq!(rank_candidates(&all, "secret", true), [0]);
    }

    #[test]
    fn a_refresh_keeps_the_selected_chat_and_a_new_query_starts_over() {
        let mut state = QuickSwitcherState::default();
        state.open();
        state.set_candidates(vec![cand("1", "Ada"), cand("2", "Bea")], false);
        state.step(1);
        let selected = state.selected_candidate().map(|c| c.chat_id.clone());
        let mut newer = cand("3", "Cal");
        newer.unread = 1;
        state.set_candidates(vec![newer, cand("1", "Ada"), cand("2", "Bea")], false);
        assert_eq!(
            state.selected_candidate().map(|c| c.chat_id.clone()),
            selected
        );
        state.set_query("a".into());
        assert_eq!(state.selected, 0);
    }
}
