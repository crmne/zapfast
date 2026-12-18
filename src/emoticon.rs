//! A typed emoticon such as `<3` or `;-)` becomes its emoji once it is
//! finished, as WhatsApp's own apps do.
//!
//! "Finished" is what keeps ordinary text alone. An emoticon converts only
//! when it is a word of its own: whitespace or the start of the message
//! before it, and a space or new line typed right after it (or the end of
//! a message being sent). So `<30` stays `<30`, `https://` and `x<3` keep
//! their `:/` and `<3`, `7) and 8)` gains nothing, and text inside a
//! monospace span is never touched. Pasted text is never converted.
//!
//! Backspace right after a conversion puts the emoticon back, and that
//! emoticon then stays text for the rest of the draft, so a person who
//! meant the characters never needs a setting to keep them.
//!
//! The table keeps to spellings that read as one face and nothing else,
//! mapped to the emoji people mean by them. Spellings that ordinary text
//! uses (`:3`, `8)`, `=3`, `o/`, `DX`, `D:`, `x_x`) are left out on purpose.

/// Emoticon spellings and the emoji they stand for.
pub const TABLE: &[(&str, &str)] = &[
    // Smiling.
    (":)", "🙂"),
    (":-)", "🙂"),
    ("^_^", "😊"),
    // Grinning and laughing.
    (":D", "😃"),
    (":-D", "😃"),
    ("xD", "😆"),
    ("XD", "😆"),
    (":')", "😂"),
    // Winking.
    (";)", "😉"),
    (";-)", "😉"),
    // Tongue.
    (":P", "😛"),
    (":-P", "😛"),
    (":p", "😛"),
    (":-p", "😛"),
    (";P", "😜"),
    (";p", "😜"),
    // Kissing.
    (":*", "😘"),
    (":-*", "😘"),
    // Sad and crying.
    (":(", "🙁"),
    (":-(", "🙁"),
    (":'(", "😢"),
    // Neutral, unsure, expressionless.
    (":|", "😐"),
    (":-|", "😐"),
    (":/", "😕"),
    (":-/", "😕"),
    ("-_-", "😑"),
    // Surprised.
    (":O", "😮"),
    (":-O", "😮"),
    (":o", "😮"),
    (":-o", "😮"),
    // Others.
    (":$", "😳"),
    ("B-)", "😎"),
    (">:(", "😠"),
    (">:-(", "😠"),
    (">:)", "😈"),
    ("O:)", "😇"),
    // Hearts.
    ("<3", "❤️"),
    ("</3", "💔"),
];

/// The emoji a whole word spells, if it is a known emoticon.
pub fn emoji_for(word: &str) -> Option<&'static str> {
    TABLE
        .iter()
        .find(|(spelling, _)| *spelling == word)
        .map(|(_, emoji)| *emoji)
}

/// An emoticon ready to become its emoji: `text[start..end]` is the
/// emoticon, a whole word.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finished {
    pub start: usize,
    pub end: usize,
    pub emoticon: &'static str,
    pub emoji: &'static str,
}

/// The emoticon finished by the whitespace just before `cursor` (a
/// character offset, the unit the composer reports), if any.
///
/// The character before the cursor must be whitespace and the word before
/// that a known emoticon standing on its own, outside any monospace span.
pub fn finished_before(text: &str, cursor: usize) -> Option<Finished> {
    let cursor = byte_at(text, cursor);
    let typed = text.get(..cursor)?;
    let (space, separator) = typed.char_indices().next_back()?;
    if !separator.is_whitespace() {
        return None;
    }
    word_ending_at(text, space)
}

/// The message to send with its last word converted when that word is an
/// emoticon typed by hand: sending finishes it as a typed space would.
/// `typed` is the emoticon last typed into this draft; a pasted one never
/// matches it, so pasted text is sent as it is. `declined` are the
/// emoticons Backspace turned back into text in this draft, which stay text.
pub fn finish_message(text: &str, typed: Option<&Spot>, declined: &[Spot]) -> Option<String> {
    let end = text.trim_end().len();
    let found = word_ending_at(text, end)?;
    if !typed.is_some_and(|typed| typed.covers(text, &found))
        || declined.iter().any(|spot| spot.covers(text, &found))
    {
        return None;
    }
    let mut converted = text.to_owned();
    converted.replace_range(found.start..found.end, found.emoji);
    Some(converted)
}

/// The emoticon whose last character was just typed at `cursor` (a
/// character offset): a whole word ending there, outside monospace.
pub fn typed_at(text: &str, cursor: usize) -> Option<Spot> {
    let end = byte_at(text, cursor);
    if text[end..]
        .chars()
        .next()
        .is_some_and(|next| !next.is_whitespace())
    {
        return None;
    }
    let found = word_ending_at(text, end)?;
    Some(Spot::of(text, &found))
}

/// An emoticon at one place in a draft: the draft's text before it, the
/// emoticon itself, and the text after it. It stays the same emoticon while
/// the text before it does not change; [`Spot::reanchor`] follows it when
/// the text before it is edited by hand.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Spot {
    pub before: String,
    pub emoticon: String,
    pub after: String,
}

impl Spot {
    pub fn of(text: &str, found: &Finished) -> Self {
        Self {
            before: text[..found.start].to_owned(),
            emoticon: found.emoticon.to_owned(),
            after: text[found.end..].to_owned(),
        }
    }

    /// Whether `found` in `text` is this same emoticon, still in place.
    pub fn covers(&self, text: &str, found: &Finished) -> bool {
        text.get(..found.start) == Some(self.before.as_str()) && found.emoticon == self.emoticon
    }

    /// This emoticon in `text` after an edit before it: the text after it is
    /// unchanged, it is still a whole word there, outside monospace, and the
    /// edit ended at or before it. `cursor` (a character offset) is where the
    /// edit left the caret; past the emoticon's start, the edit removed this
    /// occurrence and the one found is another, perhaps pasted.
    pub fn reanchor(&self, text: &str, cursor: usize) -> Option<Spot> {
        let end = text.strip_suffix(self.after.as_str())?.len();
        let found = word_ending_at(text, end)?;
        (found.emoticon == self.emoticon && byte_at(text, cursor) <= found.start)
            .then(|| Spot::of(text, &found))
    }
}

/// The known emoticon that is the whole word ending at byte `end`.
fn word_ending_at(text: &str, end: usize) -> Option<Finished> {
    let head = text.get(..end)?;
    let start = head
        .char_indices()
        .rev()
        .find(|(_, character)| character.is_whitespace())
        .map_or(0, |(at, character)| at + character.len_utf8());
    let word = &head[start..];
    let (emoticon, emoji) = TABLE.iter().find(|(spelling, _)| *spelling == word)?;
    if in_monospace(&text[..start]) {
        return None;
    }
    Some(Finished {
        start,
        end,
        emoticon,
        emoji,
    })
}

/// Whether text continuing after `before` sits inside monospace, by the
/// rules `markup::parse` draws with: a line holding only ```` ``` ```` opens
/// or closes a block, and on the current line an unclosed ```` ``` ```` or
/// `` ` `` opens a span.
fn in_monospace(before: &str) -> bool {
    let mut lines = before.split('\n');
    let line = lines.next_back().unwrap_or("");
    let in_block = lines.fold(false, |open, line| open ^ (line.trim() == "```"));
    if in_block {
        return true;
    }
    let triples = line.matches("```").count();
    let ticks = line.replace("```", "").matches('`').count();
    triples % 2 == 1 || ticks % 2 == 1
}

/// Whether this frame's `typed` text went into the draft as one run that
/// ends at `cursor`: `before` with its selection `selected` (character
/// offsets, `None` for the end) replaced by `typed` is `after`. Only then is
/// the end of `typed` the text just before the cursor; with the caret moved
/// after typing, or another edit in between, it may be somewhere else.
pub fn typed_up_to(
    before: &str,
    selected: Option<(usize, usize)>,
    typed: &str,
    after: &str,
    cursor: usize,
) -> bool {
    let end = before.chars().count();
    let (from, to) = selected.unwrap_or((end, end));
    let (from, to) = (from.min(to), from.max(to));
    cursor == from + typed.chars().count()
        && after.len() == before.len() - (byte_at(before, to) - byte_at(before, from)) + typed.len()
        && after.starts_with(&before[..byte_at(before, from)])
        && after[byte_at(before, from)..].starts_with(typed)
        && after.ends_with(&before[byte_at(before, to)..])
}

fn byte_at(text: &str, cursor: usize) -> usize {
    text.char_indices()
        .nth(cursor)
        .map_or(text.len(), |(at, _)| at)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn converts(text: &str) -> Option<&'static str> {
        finished_before(text, text.chars().count()).map(|found| found.emoji)
    }

    #[test]
    fn a_space_after_an_emoticon_converts_it() {
        assert_eq!(converts("<3 "), Some("❤️"));
        assert_eq!(converts("love you <3 "), Some("❤️"));
        assert_eq!(converts(";-) "), Some("😉"));
        assert_eq!(converts(":) "), Some("🙂"));
        assert_eq!(converts("</3 "), Some("💔"));
        assert_eq!(converts("haha xD\n"), Some("😆"));
    }

    #[test]
    fn an_emoticon_still_being_typed_stays_text() {
        // The maintainer's example on #442: `<3` then `0` is a number.
        for text in ["<3", "<30", "<30 ", ":-", ":- ", ":", "<", " "] {
            assert_eq!(converts(text), None, "{text:?} should stay text");
        }
    }

    #[test]
    fn an_emoticon_inside_a_word_stays_text() {
        // The examples from #230.
        for text in [
            "https:// ",
            "see https://example.com/ ",
            "x<3 ",
            "7) and 8) ",
            "12:30 ",
            "a<3b ",
            "(:) ",
            "<3) ",
            "e-mail: ",
        ] {
            assert_eq!(converts(text), None, "{text:?} should stay text");
        }
    }

    #[test]
    fn monospace_text_is_left_alone() {
        for text in ["`<3 ", "say `a <3 ", "```\n<3 ", "```\ncode\nx :) "] {
            assert_eq!(converts(text), None, "{text:?} should stay text");
        }
        assert_eq!(converts("`code` <3 "), Some("❤️"));
        assert_eq!(converts("```a```\n<3 "), Some("❤️"));
        assert_eq!(
            converts("`one\n<3 "),
            Some("❤️"),
            "inline code ends with its line"
        );
    }

    #[test]
    fn the_range_covers_exactly_the_emoticon() {
        let text = "oi ;-) tudo bem";
        let found = finished_before(text, 7).expect("converts");
        assert_eq!(&text[found.start..found.end], ";-)");
        assert_eq!(found.emoji, "😉");
        assert_eq!(finished_before(text, 6), None, "no space typed yet");
    }

    #[test]
    fn the_range_is_in_bytes_after_wider_characters() {
        let text = "olá 😀 <3 x";
        let cursor = "olá 😀 <3 ".chars().count();
        let found = finished_before(text, cursor).expect("converts");
        assert_eq!(&text[found.start..found.end], "<3");
    }

    #[test]
    fn sending_finishes_the_last_word() {
        // Each draft's last word typed by hand, as the composer records it.
        let send = |text: &str| {
            let typed = typed_at(text.trim_end(), text.trim_end().chars().count());
            finish_message(text, typed.as_ref(), &[])
        };
        assert_eq!(send("<3").as_deref(), Some("❤️"));
        assert_eq!(send("see you :)").as_deref(), Some("see you 🙂"));
        assert_eq!(send("night <3  ").as_deref(), Some("night ❤️  "));
        assert_eq!(send("<30"), None);
        assert_eq!(send("x<3"), None);
        assert_eq!(send("https://"), None);
        assert_eq!(send("`<3"), None);
        assert_eq!(send(":) hi"), None, "only the last word");
    }

    #[test]
    fn a_pasted_last_word_is_sent_as_it_is() {
        // Nothing was typed at the end of this draft: it was pasted.
        assert_eq!(finish_message("hello <3", None, &[]), None);
        // Typed elsewhere, at another place, is not this one either.
        let typed = typed_at("<3", 2);
        assert_eq!(finish_message("<3 hello <3", typed.as_ref(), &[]), None);
    }

    #[test]
    fn typed_at_needs_the_whole_word_to_end_at_the_cursor() {
        assert!(typed_at("hi <3", 5).is_some());
        assert!(typed_at("hi <3 x", 5).is_some(), "a space follows");
        assert_eq!(typed_at("hi <3x", 5), None, "the word goes on");
        assert_eq!(typed_at("hi <", 4), None);
        assert_eq!(typed_at("`<3", 3), None);
    }

    #[test]
    fn a_spot_follows_hand_edits_before_it() {
        let spot = typed_at("hi <3", 5).expect("typed");
        let moved = spot.reanchor("hoi <3", 2).expect("found again");
        assert_eq!(moved.before, "hoi ");
        assert!(spot.reanchor("<3 hi", 0).is_none(), "text after it changed");
        assert!(
            spot.reanchor("hi x<3", 4).is_none(),
            "no longer a whole word"
        );
        assert!(spot.reanchor("`hi <3", 1).is_none(), "now inside monospace");
        let middle = typed_at("a <3 b", 4).expect("typed with text after");
        assert_eq!(
            middle.reanchor("xa <3 b", 1).map(|spot| spot.before),
            Some("xa ".into())
        );
    }

    #[test]
    fn a_deleted_typed_emoticon_does_not_pass_to_a_pasted_one() {
        // `pasted <3` pasted, ` typed <3` typed, then ` typed <3` deleted:
        // the caret sits after the pasted `<3`, which stays pasted.
        let typed = typed_at("pasted <3 typed <3", 18).expect("typed");
        assert_eq!(typed.reanchor("pasted <3", 9), None);
        // Deleting `<3 typed ` instead keeps the typed one, the caret before it.
        assert_eq!(
            typed.reanchor("pasted <3", 7).map(|spot| spot.before),
            Some("pasted ".into())
        );
    }

    #[test]
    fn typed_text_counts_only_where_it_went_in() {
        assert!(typed_up_to("", None, "<3 ", "<3 ", 3));
        assert!(typed_up_to("<", Some((1, 1)), "3 ", "<3 ", 3));
        assert!(typed_up_to("a <x b", Some((4, 3)), "3 ", "a <3  b", 5));
        assert!(typed_up_to("olá <", None, "3 ", "olá <3 ", 7));
        // `<3 ` pasted, then `3 ` typed and the caret moved back two places.
        assert!(!typed_up_to("<3 ", Some((3, 3)), "3 ", "<3 3 ", 3));
        // Another edit (Backspace) in the same frame.
        assert!(!typed_up_to("<3x", None, "3 ", "<33 ", 4));
    }

    #[test]
    fn declined_emoticons_stay_text_when_sent() {
        let typed = typed_at("hi <3", 5);
        let declined = [Spot {
            before: "hi ".into(),
            emoticon: "<3".into(),
            ..Spot::default()
        }];
        assert_eq!(finish_message("hi <3", typed.as_ref(), &declined), None);
        assert_eq!(finish_message("hi <3 ", typed.as_ref(), &declined), None);
        let typed = typed_at("hey <3", 6);
        assert_eq!(
            finish_message("hey <3", typed.as_ref(), &declined).as_deref(),
            Some("hey ❤️"),
            "another draft's text is not the declined one"
        );
    }

    #[test]
    fn every_declined_emoticon_in_a_draft_is_kept() {
        let declined = [
            Spot {
                before: "".into(),
                emoticon: "<3".into(),
                ..Spot::default()
            },
            Spot {
                before: "<3 ".into(),
                emoticon: ":)".into(),
                ..Spot::default()
            },
        ];
        let text = "<3 :)";
        let typed = typed_at(text, 5);
        assert_eq!(finish_message(text, typed.as_ref(), &declined), None);
        // With `:)` deleted, `<3` is the last word, and still declined.
        let typed = typed_at("<3", 2);
        assert_eq!(finish_message("<3", typed.as_ref(), &declined), None);
    }

    #[test]
    fn every_entry_is_an_emoji_the_bundled_font_draws() {
        for (spelling, emoji) in TABLE {
            assert!(
                crate::emoji::lookup(emoji).is_some(),
                "{spelling} maps to {emoji}, which the picker does not offer"
            );
            assert!(!spelling.is_empty());
            assert!(!spelling.contains(char::is_whitespace));
            assert_eq!(emoji_for(spelling), Some(*emoji));
        }
    }

    #[test]
    fn the_table_has_no_duplicate_spellings() {
        let mut seen: Vec<&str> = TABLE.iter().map(|(spelling, _)| *spelling).collect();
        seen.sort_unstable();
        let count = seen.len();
        seen.dedup();
        assert_eq!(seen.len(), count, "the table repeats a spelling");
    }

    #[test]
    fn spellings_that_ordinary_text_uses_are_absent() {
        for spelling in [":3", "8)", "=3", "o/", "DX", "D:", "x_x", ":S"] {
            assert_eq!(
                emoji_for(spelling),
                None,
                "{spelling} reads as text too often"
            );
        }
    }
}
