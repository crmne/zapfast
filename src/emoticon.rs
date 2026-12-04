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
/// emoticon: sending finishes it as a typed space would. `declined` is an
/// emoticon the person turned back into text with Backspace, as
/// [`Declined`] records it, which stays text.
pub fn finish_message(text: &str, declined: Option<&Declined>) -> Option<String> {
    let end = text.trim_end().len();
    let found = word_ending_at(text, end)?;
    if declined.is_some_and(|declined| declined.covers(text, &found)) {
        return None;
    }
    let mut converted = text.to_owned();
    converted.replace_range(found.start..found.end, found.emoji);
    Some(converted)
}

/// An emoticon the person kept as text by pressing Backspace right after
/// it converted: the draft's text before it and the emoticon itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Declined {
    pub before: String,
    pub emoticon: String,
}

impl Declined {
    /// Whether `found` in `text` is that same emoticon, still in place.
    pub fn covers(&self, text: &str, found: &Finished) -> bool {
        text.get(..found.start) == Some(self.before.as_str()) && found.emoticon == self.emoticon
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

/// Whether text continuing after `before` sits inside a monospace span:
/// an open ```` ``` ```` block, or an open inline `` ` `` on the same line.
fn in_monospace(before: &str) -> bool {
    let fences = before.matches("```").count();
    if fences % 2 == 1 {
        return true;
    }
    let line = before.rsplit('\n').next().unwrap_or(before);
    let ticks = line.replace("```", "").matches('`').count();
    ticks % 2 == 1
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
        for text in ["`<3 ", "say `a <3 ", "```\n<3 ", "```code\nx :) "] {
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
        assert_eq!(finish_message("<3", None).as_deref(), Some("❤️"));
        assert_eq!(
            finish_message("see you :)", None).as_deref(),
            Some("see you 🙂")
        );
        assert_eq!(
            finish_message("night <3  ", None).as_deref(),
            Some("night ❤️  ")
        );
        assert_eq!(finish_message("<30", None), None);
        assert_eq!(finish_message("x<3", None), None);
        assert_eq!(finish_message("https://", None), None);
        assert_eq!(finish_message("`<3", None), None);
        assert_eq!(finish_message(":) hi", None), None, "only the last word");
    }

    #[test]
    fn a_declined_emoticon_stays_text_when_sent() {
        let declined = Declined {
            before: "hi ".into(),
            emoticon: "<3".into(),
        };
        assert_eq!(finish_message("hi <3", Some(&declined)), None);
        assert_eq!(finish_message("hi <3 ", Some(&declined)), None);
        assert_eq!(
            finish_message("hey <3", Some(&declined)).as_deref(),
            Some("hey ❤️"),
            "another draft's text is not the declined one"
        );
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
