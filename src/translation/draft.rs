//! One explicit edit to the current draft. No history lookup, cache or send.
use super::{Languages, MAX_BYTES, Outcome, Receiver, Target, Waker, run};
use unicode_segmentation::UnicodeSegmentation;

impl Languages {
    /// Reverse the chat's reading direction. A fixed source wins over the
    /// incoming sample. The local translator needs an actual reverse model.
    pub fn reply_target(&self, reading: &Target, detected: Option<&str>) -> Option<&Target> {
        self.active_index(Some(reading))?;
        if reading.is_pair() {
            let from = reading.destination()?;
            let to = reading.id.split('-').next()?;
            return self.choices().iter().find(|t| {
                t.is_pair() && t.id.split('-').next() == Some(from) && t.destination() == Some(to)
            });
        }
        let index = if let Some(from) = &reading.from {
            self.index(from)?
        } else {
            let code = detected?;
            // Detection identifies Portuguese without a region.
            if code == "pt" {
                self.index("pt-PT").or_else(|| self.language(code))?
            } else {
                self.language(code)?
            }
        };
        let target = self.choices().get(index)?;
        (!reading.same_language(target)).then_some(target)
    }
}

pub fn eligible(text: &str) -> bool {
    text.len() <= MAX_BYTES && text.contains(char::is_alphabetic)
}

pub fn start(
    waker: &Waker,
    mut target: Target,
    reading: &Target,
    draft: String,
    mentions: Vec<String>,
) -> Receiver<Outcome> {
    // Short replies and individual phrases around links are too short for
    // reliable source detection. Use the chat's reading language.
    if !target.is_pair() {
        target.from = Some(reading.id.clone());
    }
    run(waker, move || {
        translate(&draft, &mentions, |parts| target.translate(parts))
    })
}

/// Translate the prose in one batch. Keep the original bytes between phrases
/// so URLs, mentions, emoji, formatting and line breaks stay intact even with
/// a translator that folds whitespace or rewrites placeholder tokens.
fn translate(
    text: &str,
    mentions: &[String],
    translate_parts: impl FnOnce(&[String]) -> Option<Vec<Outcome>>,
) -> Outcome {
    let mut keep = crate::markup::link_ranges(text);
    keep.extend(crate::markup::draft_literals(text));
    for (at, _) in text.match_indices('@') {
        let rest = &text[at + 1..];
        let name = mentions
            .iter()
            .filter(|name| rest.starts_with(name.as_str()))
            .map(String::len)
            .max()
            .unwrap_or_else(|| rest.find(char::is_whitespace).unwrap_or(rest.len()));
        keep.push(at..at + 1 + name);
    }
    for (at, part) in text.grapheme_indices(true) {
        if part.contains(['\n', '\r']) || crate::emoji::lookup(part).is_some() {
            keep.push(at..at + part.len());
        }
    }
    keep.sort_unstable_by_key(|r| r.start);
    // Include any prose after the last protected span.
    keep.push(text.len()..text.len());
    let mut ranges = Vec::new();
    let mut parts = Vec::new();
    let mut start = 0;
    for literal in keep {
        if start < literal.start {
            let gap = &text[start..literal.start];
            let phrase = gap.trim();
            if phrase.contains(char::is_alphabetic) {
                let left = start + gap.len() - gap.trim_start().len();
                ranges.push(left..left + phrase.len());
                parts.push(phrase.to_owned());
            }
        }
        start = start.max(literal.end);
    }
    if parts.is_empty() {
        return Outcome::Same;
    }
    if parts.len() > 64 {
        return Outcome::Failed;
    }
    let Some(rows) = translate_parts(&parts).filter(|rows| rows.len() == parts.len()) else {
        return Outcome::Failed;
    };
    let mut result = String::new();
    let mut at = 0;
    for (range, row) in ranges.into_iter().zip(rows) {
        result.push_str(&text[at..range.start]);
        match row {
            Outcome::Translated { text } if text.trim().is_empty() => return Outcome::Failed,
            Outcome::Translated { text } => result.push_str(text.trim()),
            Outcome::Same => result.push_str(&text[range.clone()]),
            error => return error,
        }
        at = range.end;
    }
    result.push_str(&text[at..]);
    if result == text {
        Outcome::Same
    } else if result.len() > MAX_BYTES {
        Outcome::Failed
    } else {
        Outcome::Translated { text: result }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::translation::sample_targets;

    #[test]
    fn translation_reply_target_prefers_explicit_source_and_portugal_for_detected_pt() {
        let languages = Languages::sample(sample_targets());
        let mut reading = languages.choices()[0].clone();
        let reply =
            |reading: &Target, code| languages.reply_target(reading, code).map(Target::code);
        assert_eq!(reply(&reading, Some("pt")), Some("pt-PT"));
        assert_eq!(reply(&reading, Some("fr")), Some("fr"));
        assert_eq!(reply(&reading, None), None);
        assert_eq!(reply(&reading, Some("en")), None);
        reading.from = Some("pt".into());
        assert_eq!(reply(&reading, Some("fr")), Some("pt"));
        reading.from = Some("missing".into());
        assert_eq!(reply(&reading, Some("pt")), None);
    }

    #[test]
    fn translation_reply_requires_an_installed_reverse_pair() {
        let pair = |id: &str| Target {
            id: id.into(),
            executable: Some("fixture".into()),
            ..sample_targets().remove(0)
        };
        let reading = pair("pt-en-tiny");
        let mut languages = Languages::sample(vec![reading.clone(), pair("en-de-tiny")]);
        assert!(languages.reply_target(&reading, None).is_none());
        languages
            .installed
            .as_mut()
            .unwrap()
            .push(pair("en-pt-base"));
        assert_eq!(
            languages.reply_target(&reading, None).unwrap().code(),
            "en-pt-base"
        );
    }

    #[test]
    fn translation_draft_keeps_bullets_indentation_and_quotes() {
        let draft = "* Hello\n  - Hello\n• Hello\n> ◦ Hello";
        let result = translate(draft, &[], |parts| {
            assert_eq!(parts, ["Hello"; 4]);
            Some(
                parts
                    .iter()
                    .map(|_| Outcome::Translated {
                        text: "Olá".into()
                    })
                    .collect(),
            )
        });
        let Outcome::Translated { text } = result else {
            panic!("no translation")
        };
        assert_eq!(text, "* Olá\n  - Olá\n• Olá\n> ◦ Olá");
    }

    #[test]
    fn translation_draft_keeps_mentions_links_emoji_formatting_and_code() {
        let draft = "  Hello @Ada Lovelace 👋🏾\n*Read* https://example.com/a?b=c\n`let x = 1`  ";
        let result = translate(draft, &["Ada Lovelace".into()], |parts| {
            assert_eq!(parts, ["Hello", "Read"]);
            Some(
                ["Olá", "Leia"]
                    .map(|v| Outcome::Translated { text: v.into() })
                    .into(),
            )
        });
        let Outcome::Translated { text } = result else {
            panic!("no translation")
        };
        assert_eq!(
            text,
            "  Olá @Ada Lovelace 👋🏾\n*Leia* https://example.com/a?b=c\n`let x = 1`  "
        );
    }

    #[test]
    fn translation_draft_rejects_missing_or_incomplete_results() {
        for rows in [
            vec![Outcome::Same],
            vec![Outcome::Same, Outcome::Missing],
            vec![Outcome::Same, Outcome::Translated { text: " ".into() }],
        ] {
            let result = translate("hello\nworld", &[], |_| Some(rows));
            assert!(matches!(result, Outcome::Failed | Outcome::Missing));
        }
        assert!(matches!(
            translate("https://example.com\n```\ncode\n```", &[], |_| panic!()),
            Outcome::Same
        ));
    }
}
