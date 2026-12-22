//! Pure-Rust fuzzy matcher, candidate ranking, and MRU state for the `<Cmd+P>`
//! Quick-Switcher.
//!
//! Zero external crates beyond ZapFast's existing ICU normalizer. All highlight
//! ranges are byte offsets guaranteed to fall on valid UTF-8 `char` boundaries
//! in the original display title (safe for multi-byte UTF-8, emojis, CJK,
//! combining marks, and RTL scripts).

use std::cmp::Ordering;
use std::ops::Range;

use icu_normalizer::DecomposingNormalizerBorrowed;
use icu_properties::{CodePointMapData, CodePointMapDataBorrowed, props::GeneralCategory};

use crate::model::{AccountId, ChatId};

/// Maximum number of recently visited chats remembered per account.
pub const MAX_MRU: usize = 64;

/// Maximum query length for exact optimal DP alignment; longer queries fall
/// back to linear boundary-preferring matching so pathological input stays
/// bounded.
const MAX_DP_QUERY: usize = 48;
/// Maximum haystack length (in folded chars) for exact optimal DP alignment.
const MAX_DP_HAYSTACK: usize = 256;

const NEG_INF: i32 = i32::MIN / 4;

// Match tier offsets keep title matches strictly ahead of phone/JID matches
// and phone/JID matches ahead of group-member/subtitle matches.
const TIER_TITLE: i32 = 10_000;
const TIER_PHONE: i32 = 2_000;
const TIER_SUBTITLE: i32 = 0;

// Scoring weights tuned for chat names (prefix > initials/word-boundary >
// consecutive run > scattered).
const BASE_CHAR: i32 = 16;
const FIRST_CHAR_BONUS: i32 = 48;
const BOUNDARY_BONUS: i32 = 36;
const CONSECUTIVE_BONUS: i32 = 28;
const CONSECUTIVE_BOUNDARY_BONUS: i32 = 12;
const EXACT_FULL_BONUS: i32 = 500;
const EXACT_PREFIX_BONUS: i32 = 120;
const ALL_BOUNDARY_BONUS: i32 = 24;
const GAP_OPEN_PENALTY: i32 = 3;
const GAP_CHAR_PENALTY: i32 = 1;
const MAX_GAP_PENALTY: i32 = 24;
const MAX_LEADING_PENALTY: i32 = 16;
const MULTI_TOKEN_OUT_OF_ORDER_PENALTY: i32 = 40;

/// One folded character mapped back to its exact UTF-8 byte span in the
/// original display string.
#[derive(Clone, Copy, Debug)]
struct FoldedChar {
    ch: char,
    byte_start: usize,
    byte_end: usize,
    is_boundary: bool,
    is_separator: bool,
}

/// Pre-folded haystack text for sub-millisecond repeated queries across
/// thousands of chats.
#[derive(Clone, Debug, Default)]
pub struct FoldedText {
    chars: Vec<FoldedChar>,
}

impl FoldedText {
    /// Folds `text` once into lowercase, diacritic-stripped characters mapped
    /// to valid UTF-8 byte ranges in `text`.
    pub fn new(text: &str) -> Self {
        let mut chars = Vec::with_capacity(text.len().min(MAX_DP_HAYSTACK));
        if text.is_ascii() {
            let mut prev: Option<u8> = None;
            for (index, byte) in text.bytes().enumerate() {
                let is_sep = is_ascii_separator(byte);
                let is_boundary = match prev {
                    None => !is_sep,
                    Some(previous) => is_ascii_boundary(previous, byte),
                };
                chars.push(FoldedChar {
                    ch: byte.to_ascii_lowercase() as char,
                    byte_start: index,
                    byte_end: index + 1,
                    is_boundary,
                    is_separator: is_sep,
                });
                prev = Some(byte);
            }
            return Self { chars };
        }

        let marks = nonspacing_marks();
        let nfd = DecomposingNormalizerBorrowed::new_nfd();
        let mut prev: Option<char> = None;
        let mut buf = [0u8; 4];

        for (byte_start, raw) in text.char_indices() {
            let byte_end = byte_start + raw.len_utf8();
            if raw.is_ascii() {
                let byte = raw as u8;
                let is_sep = is_ascii_separator(byte);
                let is_boundary = match prev {
                    None => !is_sep,
                    Some(previous) => is_unicode_boundary(previous, raw),
                };
                chars.push(FoldedChar {
                    ch: byte.to_ascii_lowercase() as char,
                    byte_start,
                    byte_end,
                    is_boundary,
                    is_separator: is_sep,
                });
                prev = Some(raw);
                continue;
            }

            // Combining marks in NFD input attach to the preceding base char's
            // highlight byte range so slicing never splits a grapheme cluster
            // or drops an accent.
            if marks.get(raw) == GeneralCategory::NonspacingMark {
                if let Some(last) = chars.last_mut() {
                    last.byte_end = byte_end;
                }
                continue;
            }

            let is_sep = is_unicode_separator(raw);
            let is_boundary = match prev {
                None => !is_sep,
                Some(previous) => is_unicode_boundary(previous, raw),
            };
            let encoded = raw.encode_utf8(&mut buf);
            let decomposed = nfd.normalize(encoded);
            let mut first_emitted = true;
            for part in decomposed.chars() {
                if marks.get(part) == GeneralCategory::NonspacingMark {
                    continue;
                }
                for folded in fold_single_char(part) {
                    chars.push(FoldedChar {
                        ch: folded,
                        byte_start,
                        byte_end,
                        is_boundary: first_emitted && is_boundary,
                        is_separator: is_sep,
                    });
                    first_emitted = false;
                }
            }
            prev = Some(raw);
        }
        Self { chars }
    }

    pub fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }
}

fn nonspacing_marks() -> CodePointMapDataBorrowed<'static, GeneralCategory> {
    static MARKS: std::sync::OnceLock<CodePointMapDataBorrowed<'static, GeneralCategory>> =
        std::sync::OnceLock::new();
    *MARKS.get_or_init(CodePointMapData::<GeneralCategory>::new)
}

fn fold_single_char(ch: char) -> impl Iterator<Item = char> {
    // Handle full case-folding exceptions matching `util::search_key`.
    // Lowercasing first maps both `'ß'` and uppercase `'ẞ'` (U+1E9E) to `'ß'`,
    // which then expands to `"ss"`.
    let mut out = ['\0'; 4];
    let mut len = 0;
    for lower in ch.to_lowercase() {
        if lower == 'ß' {
            if len + 2 <= out.len() {
                out[len] = 's';
                out[len + 1] = 's';
                len += 2;
            }
        } else {
            let mapped = match lower {
                'ς' => 'σ',
                'ı' => 'i',
                other => other,
            };
            if len < out.len() {
                out[len] = mapped;
                len += 1;
            }
        }
    }
    out.into_iter().take(len)
}

fn is_ascii_separator(byte: u8) -> bool {
    matches!(
        byte,
        b' ' | b'\t'
            | b'\n'
            | b'\r'
            | b'-'
            | b'_'
            | b'.'
            | b'/'
            | b':'
            | b','
            | b'('
            | b')'
            | b'['
            | b']'
            | b'+'
            | b'|'
            | b'&'
    )
}

fn is_unicode_separator(ch: char) -> bool {
    if ch.is_ascii() {
        return is_ascii_separator(ch as u8);
    }
    ch.is_whitespace() || matches!(ch, '·' | '•' | '–' | '—' | '・' | '　')
}

fn is_ascii_boundary(prev: u8, curr: u8) -> bool {
    if is_ascii_separator(curr) {
        return false;
    }
    if is_ascii_separator(prev) || !prev.is_ascii_alphanumeric() {
        return true;
    }
    // camelCase or letter<->digit transition (e.g. "fooBar", "s8", "v2a").
    (prev.is_ascii_lowercase() && curr.is_ascii_uppercase())
        || (prev.is_ascii_alphabetic() && curr.is_ascii_digit())
        || (prev.is_ascii_digit() && curr.is_ascii_alphabetic())
}

fn is_unicode_boundary(prev: char, curr: char) -> bool {
    if is_unicode_separator(curr) {
        return false;
    }
    if is_unicode_separator(prev) || !prev.is_alphanumeric() {
        return true;
    }
    (prev.is_lowercase() && curr.is_uppercase())
        || (prev.is_alphabetic() && curr.is_numeric())
        || (prev.is_numeric() && curr.is_alphabetic())
}

/// Folds a search query, trimming outer whitespace and collapsing inner runs
/// of whitespace to a single ASCII space.
fn fold_query(query: &str) -> Vec<char> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(trimmed.len());
    let mut last_space = false;
    if trimmed.is_ascii() {
        for byte in trimmed.bytes() {
            if byte.is_ascii_whitespace() {
                if !last_space {
                    out.push(' ');
                    last_space = true;
                }
            } else {
                out.push(byte.to_ascii_lowercase() as char);
                last_space = false;
            }
        }
        return out;
    }

    let marks = nonspacing_marks();
    let nfd = DecomposingNormalizerBorrowed::new_nfd();
    let mut buf = [0u8; 4];
    for raw in trimmed.chars() {
        if raw.is_whitespace() {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
            continue;
        }
        last_space = false;
        if raw.is_ascii() {
            out.push(raw.to_ascii_lowercase());
            continue;
        }
        if marks.get(raw) == GeneralCategory::NonspacingMark {
            continue;
        }
        let decomposed = nfd.normalize(raw.encode_utf8(&mut buf));
        for part in decomposed.chars() {
            if marks.get(part) == GeneralCategory::NonspacingMark {
                continue;
            }
            out.extend(fold_single_char(part));
        }
    }
    out
}

/// Reusable DP scratch buffers so scoring thousands of chats allocates almost
/// nothing per chat.
#[derive(Default)]
pub struct MatchScratch {
    match_score: Vec<i32>,
    best_score: Vec<i32>,
    best_pos: Vec<u16>,
    prev_pos: Vec<u16>,
    positions: Vec<usize>,
}

/// Result of matching a query against a string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FuzzyMatch {
    pub score: i32,
    /// Sorted, non-overlapping, valid UTF-8 byte ranges in the original string.
    pub ranges: Vec<Range<usize>>,
}

/// Matches `query` against `haystack`, returning a relevance score and exact
/// UTF-8 byte highlight ranges on `haystack`.
///
/// Returns `None` for an empty/whitespace-only query or when `haystack` does
/// not match.
pub fn fuzzy_match(haystack: &str, query: &str) -> Option<FuzzyMatch> {
    let folded_query = fold_query(query);
    if folded_query.is_empty() {
        return None;
    }
    let folded_haystack = FoldedText::new(haystack);
    let mut scratch = MatchScratch::default();
    fuzzy_match_folded(&folded_haystack, &folded_query, &mut scratch)
}

fn char_matches(query_ch: char, hay: FoldedChar) -> bool {
    if query_ch == ' ' {
        hay.is_separator
    } else {
        hay.ch == query_ch
    }
}

/// Fast O(n) subsequence pre-check that eliminates non-matching chats without
/// touching the DP table.
fn is_subsequence(haystack: &[FoldedChar], query: &[char]) -> bool {
    let mut qi = 0;
    for &hc in haystack {
        if char_matches(query[qi], hc) {
            qi += 1;
            if qi == query.len() {
                return true;
            }
        }
    }
    false
}

/// Matches pre-folded `query` against pre-folded `haystack`.
fn fuzzy_match_folded(
    haystack: &FoldedText,
    query: &[char],
    scratch: &mut MatchScratch,
) -> Option<FuzzyMatch> {
    if query.is_empty() || haystack.chars.is_empty() {
        return None;
    }
    if let Some(found) = fuzzy_match_single(&haystack.chars, query, scratch) {
        return Some(found);
    }
    // Multi-word fallback: allow words typed out of order (e.g. "lovelace ada"
    // matching "Ada Lovelace") or separated by whitespace where the title has
    // none (e.g. "s 8" or "foo bar" against "FooBar").
    if query.contains(&' ') {
        let mut total_score = -MULTI_TOKEN_OUT_OF_ORDER_PENALTY;
        let mut ranges = Vec::new();
        for token in query.split(|&ch| ch == ' ') {
            if token.is_empty() {
                continue;
            }
            let part = fuzzy_match_single(&haystack.chars, token, scratch)?;
            total_score += part.score;
            ranges.extend(part.ranges);
        }
        merge_ranges(&mut ranges);
        return Some(FuzzyMatch {
            score: total_score,
            ranges,
        });
    }
    None
}

fn fuzzy_match_single(
    hay: &[FoldedChar],
    query: &[char],
    scratch: &mut MatchScratch,
) -> Option<FuzzyMatch> {
    if query.is_empty() || query.len() > hay.len() {
        return None;
    }
    if !is_subsequence(hay, query) {
        return None;
    }
    let m = query.len();
    let n = hay.len();
    if m > MAX_DP_QUERY || n > MAX_DP_HAYSTACK {
        return greedy_match(hay, query);
    }

    let size = m * n;
    scratch.match_score.clear();
    scratch.match_score.resize(size, NEG_INF);
    scratch.best_score.clear();
    scratch.best_score.resize(size, NEG_INF);
    scratch.best_pos.clear();
    scratch.best_pos.resize(size, 0);
    scratch.prev_pos.clear();
    scratch.prev_pos.resize(size, 0);

    // Row 0: match query[0] anywhere in hay[0..n].
    let mut row_best = NEG_INF;
    let mut row_best_j = 0u16;
    for (j, &hc) in hay.iter().enumerate() {
        if char_matches(query[0], hc) {
            let mut score = BASE_CHAR - (j as i32).min(MAX_LEADING_PENALTY);
            if j == 0 {
                score += FIRST_CHAR_BONUS;
            } else if hc.is_boundary {
                score += BOUNDARY_BONUS;
            }
            scratch.match_score[j] = score;
            if score > row_best {
                row_best = score;
                row_best_j = j as u16;
            }
        }
        scratch.best_score[j] = row_best;
        scratch.best_pos[j] = row_best_j;
    }

    // Rows 1..m
    for (i, &qch) in query.iter().enumerate().skip(1) {
        let row = i * n;
        let prev_row = (i - 1) * n;
        let mut best = NEG_INF;
        let mut best_j = 0u16;
        for (j, &hc) in hay.iter().enumerate().skip(i) {
            if char_matches(qch, hc) {
                let mut cell_score = NEG_INF;
                let mut came_from = 0u16;

                // Consecutive continuation from (i - 1, j - 1).
                let consec_prev = scratch.match_score[prev_row + j - 1];
                if consec_prev > NEG_INF {
                    let mut s = consec_prev + BASE_CHAR + CONSECUTIVE_BONUS;
                    if hc.is_boundary {
                        s += CONSECUTIVE_BOUNDARY_BONUS;
                    }
                    cell_score = s;
                    came_from = (j - 1) as u16;
                }

                // Gapped jump from best match of query[0..i] before j.
                let gap_prev = scratch.best_score[prev_row + j - 1];
                if gap_prev > NEG_INF {
                    let prev_j = scratch.best_pos[prev_row + j - 1] as usize;
                    let skipped = (j - 1 - prev_j) as i32;
                    let mut s = gap_prev + BASE_CHAR
                        - GAP_OPEN_PENALTY
                        - (skipped * GAP_CHAR_PENALTY).min(MAX_GAP_PENALTY);
                    if hc.is_boundary {
                        s += BOUNDARY_BONUS;
                    }
                    if s > cell_score {
                        cell_score = s;
                        came_from = prev_j as u16;
                    }
                }

                scratch.match_score[row + j] = cell_score;
                scratch.prev_pos[row + j] = came_from;
                if cell_score > best {
                    best = cell_score;
                    best_j = j as u16;
                }
            }
            scratch.best_score[row + j] = best;
            scratch.best_pos[row + j] = best_j;
        }
        if best <= NEG_INF {
            return None;
        }
    }

    let last_row = (m - 1) * n;
    let mut end_j = 0usize;
    let mut score = NEG_INF;
    for j in (m - 1)..n {
        let s = scratch.match_score[last_row + j];
        if s > score {
            score = s;
            end_j = j;
        }
    }
    if score <= NEG_INF {
        return None;
    }

    // Backtrack exact matched indices.
    scratch.positions.clear();
    scratch.positions.resize(m, 0);
    let mut cur_j = end_j;
    for i in (0..m).rev() {
        scratch.positions[i] = cur_j;
        if i > 0 {
            cur_j = scratch.prev_pos[i * n + cur_j] as usize;
        }
    }

    // Post-match structural bonuses.
    let exact_prefix = scratch.positions[0] == 0 && scratch.positions[m - 1] == m - 1;
    if exact_prefix {
        score += EXACT_PREFIX_BONUS;
        if m == n {
            score += EXACT_FULL_BONUS;
        }
    }
    if m >= 2
        && !exact_prefix
        && scratch
            .positions
            .iter()
            .zip(query.iter())
            .filter(|(_, ch)| **ch != ' ')
            .all(|(&pos, _)| pos == 0 || hay[pos].is_boundary)
    {
        score += ALL_BOUNDARY_BONUS;
    }
    // Slight preference for shorter titles on otherwise identical matches.
    score -= ((n as i32) / 4).min(12);

    let mut ranges = Vec::with_capacity(m);
    for (&pos, &qch) in scratch.positions.iter().zip(query.iter()) {
        if qch == ' ' {
            continue;
        }
        let hc = hay[pos];
        if hc.byte_start < hc.byte_end {
            ranges.push(hc.byte_start..hc.byte_end);
        }
    }
    merge_ranges(&mut ranges);

    Some(FuzzyMatch { score, ranges })
}

fn greedy_match(hay: &[FoldedChar], query: &[char]) -> Option<FuzzyMatch> {
    let mut ranges = Vec::new();
    let mut qi = 0usize;
    let mut score = 0i32;
    let mut prev_pos: Option<usize> = None;
    for (j, &hc) in hay.iter().enumerate() {
        if char_matches(query[qi], hc) {
            score += BASE_CHAR;
            if j == 0 {
                score += FIRST_CHAR_BONUS;
            } else if hc.is_boundary {
                score += BOUNDARY_BONUS;
            }
            if prev_pos.is_some_and(|p| p + 1 == j) {
                score += CONSECUTIVE_BONUS;
            }
            if query[qi] != ' ' && hc.byte_start < hc.byte_end {
                ranges.push(hc.byte_start..hc.byte_end);
            }
            prev_pos = Some(j);
            qi += 1;
            if qi == query.len() {
                break;
            }
        }
    }
    if qi < query.len() {
        return None;
    }
    merge_ranges(&mut ranges);
    Some(FuzzyMatch { score, ranges })
}

fn merge_ranges(ranges: &mut Vec<Range<usize>>) {
    if ranges.len() <= 1 {
        return;
    }
    ranges.sort_unstable_by_key(|r| (r.start, r.end));
    let mut write = 0usize;
    for read in 1..ranges.len() {
        if ranges[read].start <= ranges[write].end {
            ranges[write].end = ranges[write].end.max(ranges[read].end);
        } else {
            write += 1;
            ranges[write] = ranges[read].clone();
        }
    }
    ranges.truncate(write + 1);
}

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

/// Scores a digit-only phone query against a chat's raw phone digits.
fn match_phone_digits(phone_digits: &str, query_digits: &str) -> Option<i32> {
    if phone_digits.is_empty() || query_digits.is_empty() {
        return None;
    }
    if let Some(pos) = phone_digits.find(query_digits) {
        let bonus = if pos == 0 {
            160
        } else if pos + query_digits.len() == phone_digits.len() {
            120
        } else {
            80
        };
        return Some(TIER_PHONE + bonus - (pos as i32).min(20));
    }
    // Fall back to ordered digit subsequence.
    let mut qi = 0;
    let qbytes = query_digits.as_bytes();
    for &b in phone_digits.as_bytes() {
        if b == qbytes[qi] {
            qi += 1;
            if qi == qbytes.len() {
                return Some(TIER_PHONE + 20);
            }
        }
    }
    None
}

/// One searchable chat snapshot across linked accounts.
#[derive(Clone, Debug)]
pub struct Candidate {
    pub account: AccountId,
    /// Shown as a subtle pill when more than one linked account exists.
    pub account_label: Option<String>,
    pub chat_id: ChatId,
    pub title: String,
    /// Single-line secondary text shown under the title (draft, last message,
    /// group member summary, or formatted phone number).
    pub subtitle: String,
    /// True when `subtitle` begins with a draft label and should be accented.
    pub is_draft: bool,
    /// Raw digits from the chat's JID / phone number for phone search.
    pub phone_digits: String,
    pub last_activity: i64,
    pub unread: u32,
    pub marked_unread: bool,
    pub muted: bool,
    pub pinned: bool,
    pub archived: bool,
    pub locked: bool,
    pub is_group: bool,
    /// True for the chat currently open on screen in the active account.
    pub is_current: bool,
    /// Position in MRU history (`0` = most recently visited), if visited.
    pub mru_rank: Option<usize>,
    folded_title: FoldedText,
    folded_secondary: FoldedText,
}

impl Candidate {
    /// Builds a candidate with pre-folded search keys for fast re-ranking.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        account: AccountId,
        account_label: Option<String>,
        chat_id: ChatId,
        title: String,
        subtitle: String,
        is_draft: bool,
        phone_digits: String,
        secondary_search: &str,
        last_activity: i64,
        unread: u32,
        marked_unread: bool,
        muted: bool,
        pinned: bool,
        archived: bool,
        locked: bool,
        is_group: bool,
        is_current: bool,
        mru_rank: Option<usize>,
    ) -> Self {
        let folded_title = FoldedText::new(&title);
        let folded_secondary = if secondary_search.is_empty() {
            FoldedText::default()
        } else {
            FoldedText::new(secondary_search)
        };
        Self {
            account,
            account_label,
            chat_id,
            title,
            subtitle,
            is_draft,
            phone_digits,
            last_activity,
            unread,
            marked_unread,
            muted,
            pinned,
            archived,
            locked,
            is_group,
            is_current,
            mru_rank,
            folded_title,
            folded_secondary,
        }
    }

    pub fn looks_unread(&self) -> bool {
        self.unread > 0 || self.marked_unread
    }
}

/// Which field produced a match.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchSource {
    Empty,
    Title,
    Phone,
    Subtitle,
}

/// One ranked search hit referencing an entry in `candidates`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchItem {
    pub candidate_index: usize,
    pub score: i32,
    pub title_highlights: Vec<Range<usize>>,
    pub source: MatchSource,
}

/// Ranks `candidates` for `query`.
///
/// - When `query` is empty/whitespace: shows MRU chats (with the *previous*
///   chat at index 0 when a chat is already open!), then unread chats, then
///   pinned/recent chats, with the currently open chat placed last so
///   `Cmd+P` + `Enter` bounces straight back to the previous chat. Archived
///   chats stay out unless recently opened (in MRU or currently open).
/// - When `query` is non-empty: runs Unicode fuzzy matching across title,
///   phone/JID digits, and group members/subtitle, including archived chats.
/// - Locked chats are ALWAYS excluded unless `allow_locked` is `true`.
pub fn rank_candidates(
    candidates: &[Candidate],
    query: &str,
    allow_locked: bool,
    scratch: &mut MatchScratch,
) -> Vec<MatchItem> {
    let folded_query = fold_query(query);
    if folded_query.is_empty() {
        let mut items: Vec<MatchItem> = candidates
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                if c.locked && !allow_locked {
                    return false;
                }
                if c.archived && c.mru_rank.is_none() && !c.is_current {
                    return false;
                }
                true
            })
            .map(|(idx, _)| MatchItem {
                candidate_index: idx,
                score: 0,
                title_highlights: Vec::new(),
                source: MatchSource::Empty,
            })
            .collect();

        items.sort_by(|a, b| {
            compare_empty(
                &candidates[a.candidate_index],
                &candidates[b.candidate_index],
            )
        });
        return items;
    }

    let phone_query = query_phone_digits(query);
    let mut items = Vec::new();
    for (idx, c) in candidates.iter().enumerate() {
        if c.locked && !allow_locked {
            continue;
        }
        if let Some(m) = fuzzy_match_folded(&c.folded_title, &folded_query, scratch) {
            items.push(MatchItem {
                candidate_index: idx,
                score: TIER_TITLE + m.score,
                title_highlights: m.ranges,
                source: MatchSource::Title,
            });
            continue;
        }
        if let Some(digits) = &phone_query
            && let Some(phone_score) = match_phone_digits(&c.phone_digits, digits)
        {
            items.push(MatchItem {
                candidate_index: idx,
                score: phone_score,
                title_highlights: Vec::new(),
                source: MatchSource::Phone,
            });
            continue;
        }
        if !c.folded_secondary.is_empty()
            && let Some(m) = fuzzy_match_folded(&c.folded_secondary, &folded_query, scratch)
        {
            items.push(MatchItem {
                candidate_index: idx,
                score: TIER_SUBTITLE + m.score,
                title_highlights: Vec::new(),
                source: MatchSource::Subtitle,
            });
        }
    }

    items.sort_by(|a, b| {
        b.score.cmp(&a.score).then_with(|| {
            compare_tie_breakers(
                &candidates[a.candidate_index],
                &candidates[b.candidate_index],
            )
        })
    });
    items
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
    let ba = empty_bucket(a);
    let bb = empty_bucket(b);
    ba.cmp(&bb)
        .then_with(|| match ba {
            0 => a.mru_rank.cmp(&b.mru_rank),
            1 => (!a.muted)
                .cmp(&(!b.muted))
                .reverse()
                .then_with(|| b.last_activity.cmp(&a.last_activity)),
            _ => b
                .pinned
                .cmp(&a.pinned)
                .then_with(|| b.last_activity.cmp(&a.last_activity)),
        })
        .then_with(|| a.title.cmp(&b.title))
}

/// Tie-breakers for equal fuzzy scores:
/// unread chats boost > MRU recency > pinned > last message timestamp.
fn compare_tie_breakers(a: &Candidate, b: &Candidate) -> Ordering {
    let unread_rank = |c: &Candidate| -> u8 {
        if c.looks_unread() && !c.muted {
            0
        } else if c.looks_unread() {
            1
        } else {
            2
        }
    };
    unread_rank(a)
        .cmp(&unread_rank(b))
        .then_with(|| {
            a.mru_rank
                .unwrap_or(usize::MAX)
                .cmp(&b.mru_rank.unwrap_or(usize::MAX))
        })
        .then_with(|| b.pinned.cmp(&a.pinned))
        .then_with(|| b.last_activity.cmp(&a.last_activity))
        .then_with(|| a.title.cmp(&b.title))
}

/// Active `Ctrl+Tab` / `Ctrl+Shift+Tab` MRU cycle while `Ctrl` is held.
#[derive(Clone, Debug)]
pub struct MruCycle {
    pub account: AccountId,
    /// Chat that was open when the cycle began, so committing the first cycle
    /// after startup still retains an initial restored `open_chat` in MRU.
    pub started_from: Option<ChatId>,
    pub order: Vec<ChatId>,
    pub index: usize,
}

/// Process-level state for the floating Quick-Switcher modal and MRU cycling.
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
    pub results: Vec<MatchItem>,
    pub mru_cycle: Option<MruCycle>,
    scratch: MatchScratch,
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
        self.mru_cycle = None;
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
        if let Some((account, chat_id)) = selected_key
            && let Some(new_idx) = self.results.iter().position(|item| {
                self.candidates
                    .get(item.candidate_index)
                    .is_some_and(|c| c.account == account && c.chat_id == chat_id)
            })
        {
            self.selected = new_idx;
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
        self.results = rank_candidates(
            &self.candidates,
            &self.query,
            self.allow_locked,
            &mut self.scratch,
        );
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
        let item = self.results.get(self.selected)?;
        self.candidates.get(item.candidate_index)
    }
}

/// Records `chat` as most recently visited at the front of `mru`, capping its
/// length at [`MAX_MRU`].
pub fn record_mru(mru: &mut Vec<ChatId>, chat: &str) {
    if let Some(pos) = mru.iter().position(|id| id == chat) {
        if pos == 0 {
            return;
        }
        mru.remove(pos);
    }
    mru.insert(0, chat.to_owned());
    if mru.len() > MAX_MRU {
        mru.truncate(MAX_MRU);
    }
}

/// Removes `chat` from `mru` (e.g. when a chat is deleted).
pub fn forget_mru(mru: &mut Vec<ChatId>, chat: &str) {
    mru.retain(|id| id != chat);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(id: &str, title: &str) -> Candidate {
        Candidate::new(
            AccountId::first(),
            None,
            id.into(),
            title.into(),
            String::new(),
            false,
            digits_only(id),
            "",
            1_000,
            0,
            false,
            false,
            false,
            false,
            false,
            id.ends_with("@g.us"),
            false,
            None,
        )
    }

    fn assert_valid_highlights(text: &str, ranges: &[Range<usize>]) {
        let mut prev_end = 0;
        for r in ranges {
            assert!(
                r.start < r.end && r.end <= text.len(),
                "invalid range {r:?} for {text:?} (len {})",
                text.len()
            );
            assert!(
                text.is_char_boundary(r.start) && text.is_char_boundary(r.end),
                "range {r:?} splits UTF-8 char in {text:?}"
            );
            assert!(
                r.start >= prev_end,
                "ranges not sorted/merged: {ranges:?} for {text:?}"
            );
            prev_end = r.end;
        }
    }

    #[test]
    fn initials_prefix_and_consecutive_scoring() {
        let al_ada = fuzzy_match("Ada Lovelace", "al").expect("initials match");
        assert_valid_highlights("Ada Lovelace", &al_ada.ranges);
        assert_eq!(al_ada.ranges, vec![0..1, 4..5]);

        let al_prefix = fuzzy_match("Alibaba Berlin", "al").expect("prefix match");
        assert_eq!(al_prefix.ranges, vec![0..2]);

        let al_mid = fuzzy_match("Maltese", "al").expect("mid-word match");
        // Prefix > initials > scattered/mid-word.
        assert!(al_prefix.score > al_ada.score);
        assert!(al_ada.score > al_mid.score);

        // Word-boundary initials: rb -> Rust Berlin, s8 -> Section 8 Berlin.
        let rb = fuzzy_match("Rust Berlin", "rb").expect("rb initials");
        assert_eq!(rb.ranges, vec![0..1, 5..6]);
        let rb_scattered = fuzzy_match("Barbara", "rb").expect("scattered rb");
        assert!(rb.score > rb_scattered.score);

        let s8 = fuzzy_match("Section 8 Berlin", "s8").expect("s8 initials");
        assert_eq!(s8.ranges, vec![0..1, 8..9]);

        // camelCase boundary hit.
        let cc = fuzzy_match("fastFrameUI", "ffu").expect("camelCase");
        assert_valid_highlights("fastFrameUI", &cc.ranges);
        assert_eq!(cc.ranges, vec![0..1, 4..5, 9..10]);

        // Consecutive run beats scattered letters.
        let consec = fuzzy_match("Rust Berlin", "rust").unwrap();
        let scattered = fuzzy_match("R u s t Berlin", "rust").unwrap();
        assert!(consec.score > scattered.score);
    }

    #[test]
    fn multi_word_in_order_and_reversed_queries() {
        let forward = fuzzy_match("Ada Lovelace", "ada lov").expect("forward words");
        assert_valid_highlights("Ada Lovelace", &forward.ranges);
        assert_eq!(forward.ranges, vec![0..3, 4..7]);

        let forward_full = fuzzy_match("Ada Lovelace", "ada lovelace").expect("forward full");
        let reversed = fuzzy_match("Ada Lovelace", "lovelace ada").expect("reversed words");
        assert_valid_highlights("Ada Lovelace", &reversed.ranges);
        assert_eq!(reversed.ranges, vec![0..3, 4..12]);
        assert!(
            forward_full.score > reversed.score,
            "in-order full match ({}) should beat out-of-order ({})",
            forward_full.score,
            reversed.score
        );
    }

    #[test]
    fn unicode_emoji_cjk_rtl_and_combining_marks_never_panic() {
        let cases = [
            ("Café Zürich ☕️", "cafe"),
            ("Café Zürich ☕️", "zur"),
            ("Weiß Straße", "weiss"),
            ("Aydın İstanbul", "aydin"),
            ("Aydın İstanbul", "istanbul"),
            ("🚀 Rocket Team 👨‍👩‍👧‍👦", "rt"),
            ("🚀 Rocket Team 👨‍👩‍👧‍👦", "🚀"),
            ("東京 Rust ミートアップ", "東京"),
            ("東京 Rust ミートアップ", "rust"),
            ("مرحبا بالعالم", "مرحبا"),
            ("שלום עולם", "שלום"),
            // NFD decomposed combining accent: e + U+0301
            ("Cafe\u{0301} Berlin", "cafe"),
            ("Σοφία / φίλος", "σφ"),
        ];
        for (title, query) in cases {
            let m = fuzzy_match(title, query)
                .unwrap_or_else(|| panic!("expected {query:?} to match {title:?}"));
            assert_valid_highlights(title, &m.ranges);
            // Verify slicing every highlight range actually succeeds.
            for r in &m.ranges {
                let _slice = &title[r.clone()];
            }
        }
        // Combining accent stays attached to its base 'e'.
        let nfd_title = "Cafe\u{0301} Berlin";
        let m = fuzzy_match(nfd_title, "cafe").unwrap();
        assert_eq!(&nfd_title[m.ranges[0].clone()], "Cafe\u{0301}");
    }

    #[test]
    fn empty_query_puts_previous_chat_first_and_hides_unvisited_archived() {
        let mut current = cand("current@s.whatsapp.net", "Current Chat");
        current.is_current = true;
        current.mru_rank = Some(0);
        current.last_activity = 5_000;

        let mut previous = cand("prev@s.whatsapp.net", "Previous Chat");
        previous.mru_rank = Some(1);
        previous.last_activity = 2_000;

        let mut older_mru = cand("older@s.whatsapp.net", "Older MRU");
        older_mru.mru_rank = Some(2);
        older_mru.last_activity = 1_500;

        let mut unread = cand("unread@s.whatsapp.net", "Unread Friend");
        unread.unread = 3;
        unread.last_activity = 4_000;

        let mut archived_unvisited = cand("arch@s.whatsapp.net", "Dentist");
        archived_unvisited.archived = true;
        archived_unvisited.last_activity = 3_000;

        let mut archived_mru = cand("arch-mru@s.whatsapp.net", "Recently Opened Archive");
        archived_mru.archived = true;
        archived_mru.mru_rank = Some(3);

        let mut pinned = cand("pin@s.whatsapp.net", "Pinned Chat");
        pinned.pinned = true;
        pinned.last_activity = 1_000;

        let list = vec![
            current,
            archived_unvisited,
            pinned,
            unread,
            older_mru,
            previous,
            archived_mru,
        ];
        let mut scratch = MatchScratch::default();
        let ranked = rank_candidates(&list, "", false, &mut scratch);
        let ids: Vec<&str> = ranked
            .iter()
            .map(|r| list[r.candidate_index].chat_id.as_str())
            .collect();
        assert_eq!(
            ids,
            vec![
                "prev@s.whatsapp.net",
                "older@s.whatsapp.net",
                "arch-mru@s.whatsapp.net",
                "unread@s.whatsapp.net",
                "pin@s.whatsapp.net",
                "current@s.whatsapp.net",
            ]
        );

        // Non-empty query DOES surface unvisited archived chats!
        let dentist = rank_candidates(&list, "dent", false, &mut scratch);
        assert_eq!(dentist.len(), 1);
        assert_eq!(
            list[dentist[0].candidate_index].chat_id,
            "arch@s.whatsapp.net"
        );
    }

    #[test]
    fn tie_breakers_follow_unread_mru_pinned_recency() {
        // Same title length & exact prefix "al" -> identical fuzzy score.
        let mut unread = cand("1@s.whatsapp.net", "Alex");
        unread.unread = 1;
        unread.last_activity = 100;

        let mut mru = cand("2@s.whatsapp.net", "Alan");
        mru.mru_rank = Some(0);
        mru.last_activity = 100;

        let mut pinned = cand("3@s.whatsapp.net", "Alec");
        pinned.pinned = true;
        pinned.last_activity = 100;

        let mut newer = cand("4@s.whatsapp.net", "Alma");
        newer.last_activity = 900;

        let mut older = cand("5@s.whatsapp.net", "Alva");
        older.last_activity = 50;

        let list = vec![older, newer, pinned, mru, unread];
        let mut scratch = MatchScratch::default();
        let ranked = rank_candidates(&list, "al", false, &mut scratch);
        let names: Vec<&str> = ranked
            .iter()
            .map(|r| list[r.candidate_index].title.as_str())
            .collect();
        assert_eq!(names, vec!["Alex", "Alan", "Alec", "Alma", "Alva"]);
    }

    #[test]
    fn phone_and_subtitle_fallback_rank_below_title_matches() {
        let title_hit = cand("111@s.whatsapp.net", "4915 Team");
        let phone_hit = cand("4915112345678@s.whatsapp.net", "Katherine Johnson");
        let mut member_hit = cand("group@g.us", "Family");
        member_hit.folded_secondary = FoldedText::new("Jonas Dorothy");

        let list = vec![phone_hit, title_hit, member_hit];
        let mut scratch = MatchScratch::default();

        let by_digits = rank_candidates(&list, "4915", false, &mut scratch);
        assert_eq!(by_digits.len(), 2);
        assert_eq!(by_digits[0].source, MatchSource::Title);
        assert_eq!(by_digits[1].source, MatchSource::Phone);
        assert!(by_digits[1].title_highlights.is_empty());

        let by_member = rank_candidates(&list, "jonas", false, &mut scratch);
        assert_eq!(by_member.len(), 1);
        assert_eq!(by_member[0].source, MatchSource::Subtitle);
        assert_eq!(list[by_member[0].candidate_index].title, "Family");
    }

    #[test]
    fn locked_chats_never_leak_when_folder_closed() {
        let open = cand("1@s.whatsapp.net", "Ada Lovelace");
        let mut locked = cand("2@s.whatsapp.net", "Ada Secret");
        locked.locked = true;
        locked.unread = 5;
        locked.mru_rank = Some(0);

        let list = vec![open, locked];
        let mut scratch = MatchScratch::default();

        // Empty query with locked folder closed: locked chat excluded.
        let empty_closed = rank_candidates(&list, "", false, &mut scratch);
        assert_eq!(empty_closed.len(), 1);
        assert_eq!(list[empty_closed[0].candidate_index].title, "Ada Lovelace");

        // Search query with locked folder closed: locked chat excluded.
        let query_closed = rank_candidates(&list, "secret", false, &mut scratch);
        assert!(query_closed.is_empty());

        // With locked folder unlocked: locked chat becomes searchable.
        let query_open = rank_candidates(&list, "secret", true, &mut scratch);
        assert_eq!(query_open.len(), 1);
        assert_eq!(list[query_open[0].candidate_index].title, "Ada Secret");
    }

    #[test]
    fn mru_record_and_forget_behavior() {
        let mut mru = Vec::new();
        record_mru(&mut mru, "a");
        record_mru(&mut mru, "b");
        record_mru(&mut mru, "c");
        assert_eq!(mru, vec!["c", "b", "a"]);

        record_mru(&mut mru, "a");
        assert_eq!(mru, vec!["a", "c", "b"]);

        forget_mru(&mut mru, "c");
        assert_eq!(mru, vec!["a", "b"]);

        for i in 0..(MAX_MRU + 20) {
            record_mru(&mut mru, &format!("chat-{i}"));
        }
        assert_eq!(mru.len(), MAX_MRU);
    }

    #[test]
    fn two_thousand_chats_rank_fast() {
        let candidates: Vec<Candidate> = (0..2_000)
            .map(|i| {
                let title = match i % 5 {
                    0 => format!("Ada Lovelace {i}"),
                    1 => format!("Rust Berlin Meetup #{i}"),
                    2 => format!("Section 8 Crew {i}"),
                    3 => format!("Grace Hopper Lab {i}"),
                    _ => format!("Café Zürich Team {i}"),
                };
                cand(&format!("4915000{i:05}@s.whatsapp.net"), &title)
            })
            .collect();
        let mut scratch = MatchScratch::default();
        let start = std::time::Instant::now();
        let hits = rank_candidates(&candidates, "rb", false, &mut scratch);
        let elapsed = start.elapsed();
        // 400 "Rust Berlin Meetup" (initials R+B) + 400 "Grace Hopper Lab" (r..b).
        assert_eq!(hits.len(), 800);
        // Every "Rust Berlin Meetup" initials match must outrank every scattered "Grace Hopper Lab".
        assert!(hits[..400].iter().all(|h| {
            candidates[h.candidate_index]
                .title
                .starts_with("Rust Berlin")
        }));
        // Generous ceiling even in debug/unoptimized builds.
        assert!(
            elapsed.as_millis() < 250,
            "ranking 2,000 chats took {elapsed:?}"
        );
    }

    #[test]
    fn uppercase_sharp_s_matches_ss_both_ways() {
        for (title, query) in [
            ("STRAẞE", "strasse"),
            ("Strasse", "STRAẞE"),
            ("STRAẞE", "straße"),
            ("Straße", "STRAẞE"),
        ] {
            let m = fuzzy_match(title, query)
                .unwrap_or_else(|| panic!("expected {query:?} to match {title:?}"));
            assert_valid_highlights(title, &m.ranges);
            assert_eq!(m.ranges, vec![0..title.len()]);
            assert_eq!(&title[m.ranges[0].clone()], title);
        }
    }

    #[test]
    fn set_candidates_preserves_selected_chat_and_set_query_resets_to_zero() {
        let mut state = QuickSwitcherState::default();
        state.open();

        let mut a = cand("a@s.whatsapp.net", "Ada");
        a.last_activity = 300;
        let mut b = cand("b@s.whatsapp.net", "Bob");
        b.last_activity = 200;
        let mut c = cand("c@s.whatsapp.net", "Cara");
        c.last_activity = 100;

        state.set_candidates(vec![a.clone(), b.clone(), c.clone()], false);
        assert_eq!(state.selected, 0);
        state.step(1);
        assert_eq!(
            state.selected_candidate().map(|cand| cand.chat_id.as_str()),
            Some("b@s.whatsapp.net")
        );

        // A new unread chat arrives and ranks at the top, shifting Bob from 1 -> 2.
        state.scroll_to_selected = false;
        let mut d = cand("d@s.whatsapp.net", "Dana");
        d.unread = 2;
        d.last_activity = 400;
        state.set_candidates(vec![a, b, c, d], false);
        assert_eq!(state.selected, 2);
        assert!(
            state.scroll_to_selected,
            "moving the selected chat to a new row index must scroll it into view"
        );
        assert_eq!(
            state.selected_candidate().map(|cand| cand.chat_id.as_str()),
            Some("b@s.whatsapp.net")
        );

        // Changing the query text resets selection back to row 0.
        state.set_query("c".into());
        assert_eq!(state.selected, 0);
        assert_eq!(
            state.selected_candidate().map(|cand| cand.chat_id.as_str()),
            Some("c@s.whatsapp.net")
        );
    }
}
