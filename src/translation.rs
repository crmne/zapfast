//! Transient, display-only translations. Each conversation owns both its
//! results and the receiving end of its work, so nothing can land in another
//! account, a different chat, or a previous choice of language.
#[cfg(target_os = "macos")]
mod apple;
mod local;

use crate::backend::Waker;
use crate::model::{Content, Message};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};

pub(crate) const BATCH: usize = 8;
const MAX_RESULTS: usize = 128;
const MAX_BYTES: usize = 16 * 1024;

#[derive(Clone, serde::Deserialize)]
pub(crate) struct Target {
    id: String,
    pub name: String,
    #[serde(default)]
    native: String,
    #[serde(skip)]
    executable: Option<PathBuf>,
    /// None keeps per-message detection, including in mixed-language groups.
    #[serde(skip)]
    pub from: Option<String>,
}

impl Target {
    pub fn code(&self) -> &str {
        &self.id
    }

    /// The local command names pairs as de-en-tiny. Only the destination
    /// code belongs in reading history, never a model path or source.
    pub fn destination(&self) -> Option<&str> {
        if self.is_pair() {
            self.id.split('-').nth(1).filter(|code| {
                (2..=3).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_alphabetic())
            })
        } else {
            Some(&self.id)
        }
    }

    pub fn same_language(&self, other: &Self) -> bool {
        self.id.split('-').next() == other.id.split('-').next()
    }

    pub fn same_target(&self, other: &Self) -> bool {
        self.id == other.id && self.executable == other.executable
    }

    /// Accept the displayed name, the language's own name or a code like pt-PT.
    pub fn matches(&self, needle: &str) -> bool {
        needle.is_empty()
            || [&self.name, &self.native, &self.id]
                .iter()
                .any(|name| crate::util::search_matches(&crate::util::search_key(name), needle))
    }

    pub fn is_pair(&self) -> bool {
        self.executable.is_some()
    }

    fn translate(&self, texts: &[String]) -> Option<Vec<Outcome>> {
        if let Some(exe) = &self.executable {
            return local::translate(exe, &self.id, texts);
        }
        #[cfg(target_os = "macos")]
        return apple::translate(self.from.as_deref(), &self.id, texts);
        #[cfg(not(target_os = "macos"))]
        None
    }
}

fn targets() -> Vec<Target> {
    #[cfg(target_os = "macos")]
    if let Some(targets) = apple::targets() {
        return targets;
    }
    local::targets()
}

// Discovery and translation are occasional, bounded jobs. There is no
// background scan or timer, and only the active view asks for another batch.
fn run<T: Send + 'static>(wake: &Waker, work: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
    let (tx, rx) = mpsc::channel();
    let waker = wake.clone();
    if std::thread::Builder::new()
        .name("translation".into())
        .spawn(move || {
            let _ = tx.send(work());
            waker.wake();
        })
        .is_err()
    {
        wake.wake();
    }
    rx
}

#[derive(Default)]
pub(crate) struct Languages {
    pub choices: Vec<Target>,
    loading: Option<Receiver<Vec<Target>>>,
    checked: bool,
    pub single: Detection,
}

impl Languages {
    /// Discover Apple's installed service once. Never launch an external
    /// translator just because a chat was opened.
    pub fn discover(&mut self, waker: &Waker) {
        if !self.checked {
            self.checked = true;
            #[cfg(target_os = "macos")]
            {
                self.loading = Some(run(waker, || apple::targets().unwrap_or_default()));
            }
            #[cfg(not(target_os = "macos"))]
            let _ = waker;
        }
    }

    pub fn refresh(&mut self, waker: &Waker) {
        self.checked = true;
        if self.choices.first().is_none_or(Target::is_pair) {
            self.loading = Some(run(waker, targets));
        }
    }

    pub fn index(&self, code: &str) -> Option<usize> {
        self.choices
            .iter()
            .position(|t| t.id.eq_ignore_ascii_case(code))
    }

    pub fn language(&self, code: &str) -> Option<usize> {
        self.index(code).or_else(|| {
            let base = code.split(['-', '_']).next()?;
            self.index(base).or_else(|| {
                self.choices.iter().position(|t| {
                    t.id.split('-')
                        .next()
                        .is_some_and(|s| s.eq_ignore_ascii_case(base))
                })
            })
        })
    }

    /// Prefer an exact regional variant, then a supported form of that
    /// language. Never silently substitute a different installed local pair.
    fn reading_language(&self, last: Option<&str>) -> Option<usize> {
        let find = |tag: &str| {
            if self.choices.first()?.is_pair() {
                let base = tag.split(['-', '_']).next()?;
                let mut matches = self
                    .choices
                    .iter()
                    .enumerate()
                    .filter(|(_, t)| t.destination() == Some(base));
                let (i, _) = matches.next()?;
                return matches.next().is_none().then_some(i);
            }
            self.language(&tag.replace('_', "-"))
        };
        last.and_then(find).or_else(|| {
            if cfg!(test) {
                find("en")
            } else {
                fastframe_i18n::system_languages()
                    .iter()
                    .find_map(|s| find(s))
            }
        })
    }

    pub fn default_to(&self, last: Option<&str>, detected: Option<usize>) -> Option<usize> {
        let recent = self.reading_language(last)?;
        if let Some(from) = detected
            && self.choices[from].same_language(&self.choices[recent])
        {
            return self.reading_language(None).or(Some(recent));
        }
        Some(recent)
    }

    pub fn suggestion(&self, state: &Translations, last: Option<&str>) -> Option<(usize, usize)> {
        if state.dismissed || state.automatic.is_some() {
            return None;
        }
        let from = self.language(state.detected.code.as_ref()?)?;
        let to = self.default_to(last, Some(from))?;
        (!self.choices[from].same_language(&self.choices[to])).then_some((from, to))
    }

    pub fn loading(&self) -> bool {
        self.loading.is_some()
    }

    pub fn poll(&mut self) {
        if let Some(rx) = &self.loading {
            match rx.try_recv() {
                Ok(choices) => self.choices = choices,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => self.choices.clear(),
            }
            self.loading = None;
        }
    }
}

/// Only the active conversation or selected message is sampled. A different
/// sample drops the previous receiver, so stale results cannot change a bar.
#[derive(Default)]
pub(crate) struct Detection {
    pub code: Option<String>,
    key: Option<u64>,
    pending: Option<Receiver<Option<String>>>,
}

impl Detection {
    pub fn pending(&self) -> bool {
        self.pending.is_some()
    }

    pub fn update(&mut self, messages: &[Message], single: Option<&str>, waker: &Waker) {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let sample = || {
            messages
                .iter()
                .rev()
                .take(if single.is_some() { messages.len() } else { 24 })
                .filter(|m| single.map_or(!m.from_me, |id| m.id == id))
                .filter_map(body)
                .take(if single.is_some() { 1 } else { 6 })
                .map(|s| &s[..s.floor_char_boundary(512)])
        };
        let mut hash = DefaultHasher::new();
        for text in sample() {
            text.hash(&mut hash);
        }
        let key = hash.finish();
        if self.key != Some(key) {
            self.key = Some(key);
            self.code = None;
            let text = sample().collect::<Vec<_>>().join("\n");
            self.pending = (!text.is_empty()).then(|| {
                run(waker, move || {
                    #[cfg(target_os = "macos")]
                    return apple::detect(&text);
                    #[cfg(not(target_os = "macos"))]
                    None
                })
            });
        }
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(language) => self.code = language,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {}
            }
            self.pending = None;
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub(crate) enum Outcome {
    Translated { text: String },
    Same,
    Unclear,
    Missing,
    Failed,
}

/// Keep the exact version for matching. Only the reader-visible text, with
/// formatting removed and mentions resolved, is passed to the translator.
pub(crate) struct Input {
    source: Source,
    plain: String,
}

struct Source {
    id: String,
    body: String,
}

impl Source {
    fn matches(&self, message: &Message) -> bool {
        self.id == message.id && body(message) == Some(self.body.as_str())
    }
}

pub(crate) fn body(message: &Message) -> Option<&str> {
    if let Content::Text { text, .. } = &message.content
        && text.len() <= MAX_BYTES
        && text.contains(char::is_alphabetic)
    {
        return Some(text);
    }
    None
}

pub(crate) struct Row {
    source: Source,
    pub outcome: Outcome,
    pub original: bool,
    pub manual: bool,
}

impl Row {
    pub fn silent(&self) -> bool {
        !self.manual && matches!(self.outcome, Outcome::Same | Outcome::Unclear)
    }

    pub fn shown(&self) -> Option<&str> {
        match &self.outcome {
            Outcome::Translated { text } if !self.original => Some(text),
            _ => None,
        }
    }
}

struct Batch {
    sources: Vec<Source>,
    manual: bool,
    results: Receiver<Option<Vec<Outcome>>>,
}

#[derive(Default)]
pub(crate) struct Translations {
    pub automatic: Option<Target>,
    pub detected: Detection,
    pub dismissed: bool,
    pub originals: bool,
    rows: VecDeque<Row>,
    batch: Option<Batch>,
}

impl Translations {
    pub fn row(&self, message: &Message) -> Option<&Row> {
        self.rows
            .iter()
            .rev()
            .find(|row| (!self.originals || row.manual) && row.source.matches(message))
    }

    pub fn pending(&self, message: &Message) -> bool {
        self.batch.as_ref().is_some_and(|batch| {
            batch.manual && batch.sources.iter().any(|source| source.matches(message))
        })
    }

    pub fn needs(&self, message: &Message) -> bool {
        !self.originals
            && self.batch.is_none()
            && self.automatic.as_ref().is_some_and(|target| {
                ((!target.is_pair() && target.from.is_none()) || !message.from_me)
                    && body(message).is_some()
                    && self.row(message).is_none()
            })
    }

    pub fn toggle(&mut self, id: &str) {
        if let Some(row) = self.rows.iter_mut().find(|row| row.source.id == id) {
            row.original = !row.original;
        }
    }

    pub fn forget(&mut self, id: &str) {
        self.rows.retain(|row| row.source.id != id);
    }

    pub fn set_target(&mut self, automatic: Option<Target>) {
        *self = Self {
            dismissed: automatic.is_none(),
            detected: std::mem::take(&mut self.detected),
            automatic,
            ..Self::default()
        };
    }

    pub fn input(
        &self,
        message: &Message,
        manual: bool,
        plain: impl FnOnce() -> String,
    ) -> Option<Input> {
        if !manual && !self.needs(message) {
            return None;
        }
        let source = Source {
            id: message.id.clone(),
            body: body(message)?.to_owned(),
        };
        Some(Input {
            source,
            plain: plain(),
        })
    }

    pub fn start(&mut self, inputs: Vec<Input>, once: Option<Target>, waker: &Waker) {
        let manual = once.is_some();
        let Some(target) = once.or_else(|| self.automatic.clone()) else {
            return;
        };
        if inputs.is_empty() {
            return;
        }
        let (sources, texts): (Vec<_>, Vec<_>) = inputs
            .into_iter()
            .map(|input| (input.source, input.plain))
            .unzip();
        for source in &sources {
            self.forget(&source.id);
        }
        self.batch = Some(Batch {
            sources,
            manual,
            results: run(waker, move || target.translate(&texts)),
        });
    }

    pub fn poll(&mut self, messages: &[Message]) {
        let Some(batch) = &self.batch else { return };
        let results = match batch.results.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => None,
            Ok(results) => results.filter(|rows| rows.len() == batch.sources.len()),
        };
        let Some(batch) = self.batch.take() else {
            return;
        };
        let mut results = results.into_iter().flatten();
        for source in batch.sources {
            let outcome = results.next().unwrap_or(Outcome::Failed);
            // An edit, expiry or deletion while the job was running wins.
            if !messages.iter().any(|message| source.matches(message)) {
                continue;
            }
            let outcome = match outcome {
                Outcome::Translated { text }
                    if text.trim().is_empty() || text.len() > MAX_BYTES * 4 =>
                {
                    Outcome::Failed
                }
                Outcome::Translated { text } if text == source.body => Outcome::Same,
                other => other,
            };
            if self.rows.len() == MAX_RESULTS {
                self.rows.pop_front();
            }
            self.rows.push_back(Row {
                source,
                outcome,
                original: false,
                manual: batch.manual,
            });
        }
    }
}

#[cfg(any(test, feature = "demo"))]
pub(crate) fn sample_targets() -> Vec<Target> {
    [
        ("en", "English"),
        ("fr", "French"),
        ("de", "German"),
        ("it", "Italian"),
        ("pt", "Portuguese"),
        ("pt-PT", "Portuguese (Portugal)"),
        ("es", "Spanish"),
    ]
    .into_iter()
    .map(|(id, name)| Target {
        id: id.into(),
        name: name.into(),
        native: match id {
            "pt-PT" => "português (Portugal)",
            "pt" => "português",
            _ => "",
        }
        .into(),
        executable: None,
        from: None,
    })
    .collect()
}

#[cfg(any(test, feature = "demo"))]
impl Translations {
    pub fn sample(&mut self, message: &Message, text: &str) {
        self.rows.push_back(Row {
            source: Source {
                id: message.id.clone(),
                body: body(message).unwrap().to_owned(),
            },
            outcome: if text.is_empty() {
                Outcome::Same
            } else {
                Outcome::Translated { text: text.into() }
            },
            original: false,
            manual: self.automatic.is_none(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translation_suggestions_respect_region_history_and_chat_dismissal() {
        let languages = Languages {
            choices: sample_targets(),
            ..Default::default()
        };
        let mut state = Translations::default();
        let en = languages.index("en").unwrap();
        let pt = languages.index("pt").unwrap();
        let portugal = languages.index("pt-PT").unwrap();
        assert_eq!(languages.default_to(Some("pt_PT"), None), Some(portugal));
        assert_eq!(languages.default_to(Some("missing"), None), Some(en));
        assert!(languages.suggestion(&state, None).is_none());
        state.detected.code = Some("pt".into());
        assert_eq!(languages.suggestion(&state, Some("pt-PT")), Some((pt, en)));
        state.detected.code = Some("en".into());
        assert!(languages.suggestion(&state, None).is_none());
        assert_eq!(
            languages.suggestion(&state, Some("pt-PT")),
            Some((en, portugal))
        );
        state.dismissed = true;
        assert!(languages.suggestion(&state, Some("pt-PT")).is_none());
    }

    #[test]
    fn translation_history_stores_only_the_confirmed_language_code() {
        let account = crate::settings::AccountSettings {
            last_translation_language: Some("pt-PT".to_string()),
            ..Default::default()
        };
        let json = serde_json::to_string(&account).unwrap();
        let after: crate::settings::AccountSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(after.last_translation_language.as_deref(), Some("pt-PT"));
        let other: crate::settings::AccountSettings = serde_json::from_str("{}").unwrap();
        assert!(other.last_translation_language.is_none());
    }

    #[test]
    fn language_search_matches_display_names_native_names_and_codes() {
        let targets = sample_targets();
        let matching = |query: &str| {
            let needle = crate::util::search_key(query);
            targets
                .iter()
                .filter(|t| t.matches(&needle))
                .map(|t| t.id.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(matching("PORTUGAL"), ["pt-PT"]);
        assert_eq!(matching("pt-pt"), ["pt-PT"]);
        assert_eq!(matching("português"), ["pt", "pt-PT"]);
        assert_eq!(matching("portugues port"), ["pt-PT"]);
        assert!(matching("unknown").is_empty());
    }

    fn message(id: &str, body: &str) -> Message {
        crate::demo::message("sample", id, false, 1, Content::text(body))
    }

    fn queued(messages: &[Message]) -> (Translations, mpsc::Sender<Option<Vec<Outcome>>>) {
        let (send, results) = mpsc::channel();
        let sources = messages
            .iter()
            .map(|message| Source {
                id: message.id.clone(),
                body: body(message).unwrap().to_owned(),
            })
            .collect();
        let state = Translations {
            automatic: sample_targets().into_iter().next(),
            batch: Some(Batch {
                sources,
                manual: false,
                results,
            }),
            ..Default::default()
        };
        (state, send)
    }

    #[test]
    fn translation_ignores_edits_and_deletions_in_flight() {
        let mut messages = vec![
            message("a", "Bonjour"),
            message("b", "Salut"),
            message("c", "Merci"),
        ];
        let (mut state, send) = queued(&messages);
        messages[0].content = Content::text("Bonsoir");
        messages.remove(1);
        send.send(Some(
            ["Hello", "Hi", "Thanks"]
                .map(|s| Outcome::Translated { text: s.into() })
                .into(),
        ))
        .ok()
        .unwrap();
        state.poll(&messages);
        assert!(state.needs(&messages[0]));
        assert_eq!(state.rows.len(), 1);
        assert_eq!(state.row(&messages[1]).unwrap().shown(), Some("Thanks"));
        state.toggle("c");
        assert!(state.row(&messages[1]).unwrap().shown().is_none());
        assert!(!state.needs(&messages[1]));
        messages[1].content = Content::text("Merci beaucoup");
        assert!(state.needs(&messages[1]));
    }

    #[test]
    fn changing_languages_discards_the_old_batch_and_stopping_restores_originals() {
        let messages = [message("a", "Bonjour")];
        let (mut state, send) = queued(&messages);
        assert!(!state.needs(&messages[0]));
        state.set_target(sample_targets().pop());
        assert!(send.send(Some(vec![Outcome::Same])).is_err());
        assert!(state.needs(&messages[0]));
        state.sample(&messages[0], "Hola");
        state.set_target(None);
        assert!(state.row(&messages[0]).is_none());
        assert!(!state.needs(&messages[0]));
    }

    #[test]
    fn incomplete_batch_does_not_misattribute_results_or_spin() {
        let messages = [message("a", "Bonjour"), message("b", "Salut")];
        let (mut state, send) = queued(&messages);
        assert!(
            send.send(Some(vec![Outcome::Translated { text: "Hi".into() }]))
                .is_ok()
        );
        state.poll(&messages);
        for message in &messages {
            assert!(matches!(
                state.row(message).unwrap().outcome,
                Outcome::Failed
            ));
            assert!(!state.needs(message));
        }
    }

    #[test]
    fn only_eligible_visible_text_needs_work() {
        let mut state = Translations::default();
        let mut text = message("a", "Bonjour");
        assert!(!state.needs(&text));
        state.set_target(sample_targets().pop());
        assert!(state.needs(&text));
        assert!(!state.needs(&message("b", "123 🎉")));
        assert!(!state.needs(&message("c", &"x".repeat(MAX_BYTES + 1))));
        text.from_me = true;
        state.automatic.as_mut().unwrap().executable = Some("translateLocally".into());
        assert!(!state.needs(&text));
        text.content = Content::DisappearingTimer { seconds: 60 };
        assert!(body(&text).is_none());
    }
}
