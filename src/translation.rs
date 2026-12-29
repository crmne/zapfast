//! Display-only translations. Each conversation owns both its
//! results and the receiving end of its work, so nothing can land in another
//! account, a different chat, or a previous choice of language.
#[cfg(zapfast_apple_translation)]
mod apple;
pub(crate) mod draft;
mod local;

use crate::backend::{Command, Waker};
use crate::model::{CachedTranslation, ChatTranslation, Content, MentionRef, Message};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};

// Check a full viewport for cache hits before starting a smaller, slower
// translation batch. The next frame asks only for misses still in view.
pub(crate) const LOOKUP_LIMIT: usize = 32;
const BATCH: usize = 8;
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

    pub fn choice(&self) -> ChatTranslation {
        if self.is_pair() {
            ChatTranslation::TranslateLocally {
                model: self.id.clone(),
            }
        } else {
            ChatTranslation::Apple {
                from: self.from.clone(),
                to: self.id.clone(),
            }
        }
    }

    fn translate(&self, texts: &[String]) -> Option<Vec<Outcome>> {
        if let Some(exe) = &self.executable {
            return local::translate(exe, &self.id, texts);
        }
        #[cfg(zapfast_apple_translation)]
        return apple::translate(self.from.as_deref(), &self.id, texts);
        #[cfg(not(zapfast_apple_translation))]
        None
    }
}

fn targets() -> Option<Vec<Target>> {
    #[cfg(zapfast_apple_translation)]
    if let Some(targets) = apple::targets().filter(|languages| !languages.is_empty()) {
        return Some(targets);
    }
    local::targets()
}

// Discovery and translation are bounded jobs. There is no periodic scan, and
// only the active view asks for another batch.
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

/// The computer's translation capabilities, shared by every account. Only
/// TranslateLocally can be available with an empty list of installed pairs.
#[derive(Default)]
pub(crate) struct Languages {
    installed: Option<Vec<Target>>,
    loading: Option<Receiver<Option<Vec<Target>>>>,
}

impl Languages {
    #[cfg(any(test, feature = "demo"))]
    pub fn sample(targets: Vec<Target>) -> Self {
        Self {
            installed: Some(targets),
            loading: None,
        }
    }

    pub fn discover(waker: &Waker) -> Self {
        Self {
            installed: None,
            loading: Some(run(waker, targets)),
        }
    }

    pub fn available(&self) -> bool {
        self.installed.is_some()
    }

    pub fn choices(&self) -> &[Target] {
        self.installed.as_deref().unwrap_or_default()
    }

    /// A pair can disappear when the reader removes a downloaded model.
    pub fn active_index(&self, current: Option<&Target>) -> Option<usize> {
        let current = current?;
        self.choices().iter().position(|t| current.same_target(t))
    }

    /// The menus use the startup result. Only opening the picker needs a
    /// fresh list of pairs the reader may have downloaded in TranslateLocally.
    pub fn refresh_pairs(&mut self, waker: &Waker) {
        if !self.loading() && self.available() && self.choices().first().is_none_or(Target::is_pair)
        {
            self.loading = Some(run(waker, local::targets));
        }
    }

    /// Resolve saved identifiers against the installed translator. Never
    /// substitute a different region, model or provider on restart.
    pub fn restore(&self, choice: &ChatTranslation) -> Option<Target> {
        let target = |id: &str| self.choices().get(self.index(id)?);
        match choice {
            ChatTranslation::Apple { from, to } => {
                let mut to = target(to)?.clone();
                if to.is_pair() {
                    return None;
                }
                if let Some(from) = from {
                    let from = target(from)?;
                    if from.is_pair() || from.same_language(&to) {
                        return None;
                    }
                    to.from = Some(from.id.clone());
                }
                Some(to)
            }
            ChatTranslation::TranslateLocally { model } => self
                .choices()
                .iter()
                .find(|t| t.is_pair() && t.id == *model)
                .cloned(),
        }
    }

    pub fn index(&self, code: &str) -> Option<usize> {
        self.choices()
            .iter()
            .position(|t| t.id.eq_ignore_ascii_case(code))
    }

    pub fn language(&self, code: &str) -> Option<usize> {
        self.index(code).or_else(|| {
            let base = code.split(['-', '_']).next()?;
            self.index(base).or_else(|| {
                self.choices().iter().position(|t| {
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
            if self.choices().first()?.is_pair() {
                let base = tag.split(['-', '_']).next()?;
                let mut matches = self
                    .choices()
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
            && self.choices()[from].same_language(&self.choices()[recent])
        {
            return self.reading_language(None).or(Some(recent));
        }
        Some(recent)
    }

    pub fn loading(&self) -> bool {
        self.loading.is_some()
    }

    pub fn poll(&mut self) {
        if let Some(rx) = &self.loading {
            match rx.try_recv() {
                Ok(choices) => self.installed = choices,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => self.installed = None,
            }
            self.loading = None;
        }
    }
}

/// The open picker owns the sample for a chat or single message. Changing
/// the sample or opening another picker drops the previous receiver.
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
                    #[cfg(zapfast_apple_translation)]
                    return apple::detect(&text);
                    #[cfg(not(zapfast_apple_translation))]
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
    /// Both the token's identity and the name the translator saw can change.
    mentions: Vec<(MentionRef, String)>,
    key: [u8; 32],
}

impl Source {
    fn matches(&self, message: &Message) -> bool {
        self.id == message.id
            && body(message) == Some(self.body.as_str())
            && self
                .mentions
                .iter()
                .map(|(mention, _)| mention)
                .eq(&message.mentions)
    }

    fn names_match(&self, name: &dyn Fn(&str) -> String) -> bool {
        self.mentions
            .iter()
            .all(|(mention, seen)| name(&mention.id) == *seen)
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

/// One visible batch looks up its results first. Replies are consumed only
/// when this conversation is on screen, even after an account switch.
struct Lookup {
    request: u64,
    inputs: Vec<Input>,
    target: Target,
    manual: bool,
    hits: Option<Vec<(String, Option<String>)>>,
}

struct Batch {
    sources: Vec<Source>,
    manual: bool,
    results: Receiver<Option<Vec<Outcome>>>,
}

#[derive(Default)]
pub(crate) struct Translations {
    pub automatic: Option<Target>,
    /// Only incoming messages are sampled for the composer's destination.
    pub reply_language: Detection,
    /// Once the reader chooses or turns off a language, a queued chat
    /// snapshot from before that change must not restore the old choice.
    pub initialized: bool,
    rows: VecDeque<Row>,
    /// A reader's choice survives row eviction for the same input and target.
    originals: HashMap<String, [u8; 32]>,
    lookup: Option<Lookup>,
    batch: Option<Batch>,
}

impl Translations {
    pub fn row(&self, message: &Message) -> Option<&Row> {
        self.rows
            .iter()
            .rev()
            .find(|row| row.source.matches(message))
    }

    pub fn pending(&self, message: &Message) -> bool {
        self.lookup.as_ref().is_some_and(|lookup| {
            lookup.manual
                && lookup
                    .inputs
                    .iter()
                    .any(|input| input.source.matches(message))
        }) || self.batch.as_ref().is_some_and(|batch| {
            batch.manual && batch.sources.iter().any(|source| source.matches(message))
        })
    }

    pub fn needs(&self, message: &Message) -> bool {
        self.lookup.is_none()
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
            if row.original {
                self.originals.insert(id.to_owned(), row.source.key);
            } else {
                self.originals.remove(id);
            }
        }
    }

    pub fn forget(&mut self, id: &str) {
        self.originals.remove(id);
        self.rows.retain(|row| row.source.id != id);
    }

    pub fn set_target(&mut self, automatic: Option<Target>) {
        *self = Self {
            automatic,
            initialized: true,
            ..Self::default()
        };
    }

    pub fn input(
        &self,
        message: &Message,
        once: Option<&Target>,
        mentions: impl FnOnce() -> Vec<crate::markup::Mention>,
    ) -> Option<Input> {
        if once.is_none() && !self.needs(message) {
            return None;
        }
        let target = once.or(self.automatic.as_ref())?;
        let body = body(message)?;
        let mentions = mentions();
        let plain = crate::markup::plain(body, &mentions);
        // Include both the original and the text the translator sees, so a
        // change to a resolved mention also misses the cache. Bump the version
        // if the input format changes.
        let bytes = serde_json::to_vec(&(1, target.choice(), body, &plain)).ok()?;
        let source = Source {
            id: message.id.clone(),
            body: body.to_owned(),
            mentions: message
                .mentions
                .iter()
                .cloned()
                .zip(mentions.into_iter().map(|m| m.name))
                .collect(),
            key: Sha256::digest(bytes).into(),
        };
        Some(Input { source, plain })
    }

    pub fn start(
        &mut self,
        chat: &str,
        inputs: Vec<Input>,
        once: Option<Target>,
    ) -> Option<Command> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let manual = once.is_some();
        let target = once.or_else(|| self.automatic.clone())?;
        if inputs.is_empty() {
            return None;
        }
        let request = NEXT.fetch_add(1, Ordering::Relaxed);
        let keys = inputs
            .iter()
            .map(|input| {
                // Automatic lookups only request missing rows. An explicit
                // Translate action replaces any previous display choice.
                if manual {
                    self.forget(&input.source.id);
                }
                (input.source.id.clone(), input.source.key)
            })
            .collect();
        self.batch = None;
        self.lookup = Some(Lookup {
            request,
            inputs,
            target,
            manual,
            hits: None,
        });
        Some(Command::LoadTranslations {
            chat: chat.to_owned(),
            request,
            keys,
        })
    }

    pub fn cached(&mut self, request: u64, hits: Vec<(String, Option<String>)>) {
        if let Some(lookup) = &mut self.lookup
            && lookup.request == request
        {
            lookup.hits = Some(hits);
        }
    }

    fn finish_lookup(
        &mut self,
        messages: &[Message],
        waker: &Waker,
        name: &dyn Fn(&str) -> String,
    ) {
        let Some(hits) = self.lookup.as_mut().and_then(|lookup| lookup.hits.take()) else {
            return;
        };
        let Some(Lookup {
            inputs,
            target,
            manual,
            ..
        }) = self.lookup.take()
        else {
            return;
        };
        let mut sources = Vec::new();
        let mut texts = Vec::new();
        for Input { source, plain } in inputs {
            if !source.names_match(name) || !messages.iter().any(|m| source.matches(m)) {
                continue;
            }
            if let Some((_, text)) = hits.iter().find(|(id, _)| *id == source.id) {
                let outcome = match text {
                    Some(text) => Outcome::Translated { text: text.clone() },
                    None => Outcome::Same,
                };
                self.push(source, outcome, manual);
            } else if sources.len() < BATCH {
                sources.push(source);
                texts.push(plain);
            }
        }
        // Paint cache hits immediately, even when the same screen also
        // contains messages the translator has never seen.
        if !sources.is_empty() {
            self.batch = Some(Batch {
                sources,
                manual,
                results: run(waker, move || target.translate(&texts)),
            });
        }
    }

    fn push(&mut self, source: Source, outcome: Outcome, manual: bool) {
        if self.rows.len() == MAX_RESULTS {
            self.rows.pop_front();
        }
        let original = self.originals.get(&source.id) == Some(&source.key);
        self.rows.push_back(Row {
            source,
            outcome,
            original,
            manual,
        });
    }

    pub fn poll(
        &mut self,
        messages: &[Message],
        waker: &Waker,
        name: &dyn Fn(&str) -> String,
    ) -> Vec<CachedTranslation> {
        // A contact can be renamed without a message update. Check only
        // resolved names, never reparse or hash the message on each frame.
        self.rows.retain(|row| row.source.names_match(name));
        self.finish_lookup(messages, waker, name);
        let mut cache = Vec::new();
        let Some(batch) = &self.batch else {
            return cache;
        };
        let results = match batch.results.try_recv() {
            Err(TryRecvError::Empty) => return cache,
            Err(TryRecvError::Disconnected) => None,
            Ok(results) => results.filter(|rows| rows.len() == batch.sources.len()),
        };
        let Some(batch) = self.batch.take() else {
            return cache;
        };
        let mut results = results.into_iter().flatten();
        for source in batch.sources {
            let outcome = results.next().unwrap_or(Outcome::Failed);
            // An edit, expiry or deletion while the job was running wins.
            if !source.names_match(name) || !messages.iter().any(|message| source.matches(message))
            {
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
            let text = match &outcome {
                Outcome::Translated { text } => Some(Some(text.clone())),
                Outcome::Same => Some(None),
                _ => None,
            };
            if let Some(text) = text {
                cache.push(CachedTranslation {
                    id: source.id.clone(),
                    body: source.body.clone(),
                    key: source.key,
                    text,
                });
            }
            self.push(source, outcome, batch.manual);
        }
        cache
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
                mentions: Vec::new(),
                key: [0; 32],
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
    fn translation_discovery_distinguishes_no_engine_from_no_downloads() {
        for result in [None, Some(Vec::new()), Some(sample_targets())] {
            let (send, receive) = mpsc::channel();
            let mut languages = Languages {
                loading: Some(receive),
                ..Default::default()
            };
            languages.poll();
            assert!(languages.loading());
            assert!(!languages.available());
            let available = result.is_some();
            let count = result.as_ref().map_or(0, Vec::len);
            assert!(send.send(result).is_ok());
            languages.poll();
            assert!(!languages.loading());
            assert_eq!(languages.available(), available);
            assert_eq!(languages.choices().len(), count);
        }
    }

    #[test]
    fn translation_picker_respects_region_history_and_detected_language() {
        let languages = Languages::sample(sample_targets());
        let en = languages.index("en").unwrap();
        let pt = languages.index("pt").unwrap();
        let portugal = languages.index("pt-PT").unwrap();
        assert_eq!(languages.default_to(Some("pt_PT"), None), Some(portugal));
        assert_eq!(languages.default_to(Some("missing"), None), Some(en));
        assert_eq!(languages.default_to(Some("pt-PT"), Some(pt)), Some(en));
        assert_eq!(
            languages.default_to(Some("pt-PT"), Some(en)),
            Some(portugal)
        );
        assert!(languages.choices()[pt].same_language(&languages.choices()[portugal]));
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

    fn mentioned(text: &str) -> Message {
        let mut m = message("a", text);
        m.mentions.push(MentionRef {
            user: "12345".into(),
            id: "first".into(),
        });
        m
    }

    fn names(m: &Message, name: &str) -> Vec<crate::markup::Mention> {
        m.mentions
            .iter()
            .map(|mention| crate::markup::Mention {
                user: mention.user.clone(),
                name: name.into(),
            })
            .collect()
    }

    fn queued(messages: &[Message]) -> (Translations, mpsc::Sender<Option<Vec<Outcome>>>) {
        let (send, results) = mpsc::channel();
        let mut state = Translations::default();
        state.set_target(sample_targets().into_iter().next());
        let sources = messages
            .iter()
            .map(|m| state.input(m, None, || names(m, "Ada")).unwrap().source)
            .collect();
        state.batch = Some(Batch {
            sources,
            manual: false,
            results,
        });
        (state, send)
    }

    #[test]
    fn translation_cache_keys_follow_the_exact_input_and_direction() {
        let state = Translations::default();
        let languages = sample_targets();
        let pt = languages.iter().find(|t| t.id == "pt-PT").unwrap();
        let key = |target: &Target, original: &str, name: &str| {
            let m = mentioned(original);
            state
                .input(&m, Some(target), || names(&m, name))
                .unwrap()
                .source
                .key
        };
        let saved = key(pt, "Hi @12345", "Ada");
        assert_eq!(saved, key(pt, "Hi @12345", "Ada"));
        assert_ne!(saved, key(pt, "Hi @12345", "Grace"));
        assert_ne!(saved, key(pt, "*Hi* @12345", "Ada"));
        assert_ne!(saved, key(&languages[4], "Hi @12345", "Ada"));
        let mut fixed = pt.clone();
        fixed.from = Some("en".into());
        assert_ne!(saved, key(&fixed, "Hi @12345", "Ada"));
        let mut local = pt.clone();
        local.executable = Some("translateLocally".into());
        assert_ne!(saved, key(&local, "Hi @12345", "Ada"));
    }

    fn cache_hit(state: &mut Translations, m: &Message) {
        let input = state.input(m, None, || names(m, "Ada")).unwrap();
        let Some(Command::LoadTranslations { request, .. }) =
            state.start("sample", vec![input], None)
        else {
            panic!("no cache lookup")
        };
        state.cached(request, vec![(m.id.clone(), Some("Hello".into()))]);
    }

    #[test]
    fn translation_rechecks_mention_identity_and_names_in_flight_and_on_screen() {
        let waker = Waker::default();
        let mut m = mentioned("Bonjour @12345");
        let mut state = Translations::default();
        state.set_target(sample_targets().into_iter().next());
        let poll = |state: &mut Translations, m: &Message, name: &str| {
            state.poll(std::slice::from_ref(m), &waker, &|_| name.into())
        };
        cache_hit(&mut state, &m);
        poll(&mut state, &m, "Grace");
        assert!(state.needs(&m));
        cache_hit(&mut state, &m);
        poll(&mut state, &m, "Ada");
        assert!(state.row(&m).is_some());
        poll(&mut state, &m, "Grace");
        assert!(state.needs(&m));

        for name in ["Grace", "Ada"] {
            let (mut state, send) = queued(std::slice::from_ref(&m));
            if name == "Ada" {
                m.mentions[0].id = "second".into();
            }
            assert!(
                send.send(Some(vec![Outcome::Translated {
                    text: "Hello @Ada".into()
                }]))
                .is_ok()
            );
            assert!(poll(&mut state, &m, name).is_empty());
            assert!(state.needs(&m));
        }
    }

    #[test]
    fn translation_original_choice_survives_eviction_until_an_edit_or_language_change() {
        let mut state = Translations::default();
        state.set_target(sample_targets().into_iter().next());
        let m = message("first", "Bonjour");
        let load = |state: &mut Translations, msg: &Message| {
            cache_hit(state, msg);
            state.poll(std::slice::from_ref(msg), &Waker::default(), &str::to_owned);
        };
        load(&mut state, &m);
        state.toggle(&m.id);
        for id in 0..MAX_RESULTS {
            load(&mut state, &message(&id.to_string(), "Salut"));
        }
        assert!(state.row(&m).is_none());
        load(&mut state, &m);
        assert!(state.row(&m).unwrap().original);
        state.toggle(&m.id);
        assert!(state.originals.is_empty());
        state.toggle(&m.id);
        state.forget(&m.id);
        load(&mut state, &m);
        assert!(!state.row(&m).unwrap().original);
        state.toggle(&m.id);
        state.set_target(sample_targets().pop());
        assert!(state.originals.is_empty());
    }

    #[test]
    fn translation_cache_hits_show_before_misses_and_old_lookups_are_ignored() {
        let mut state = Translations::default();
        // An absent fixture path keeps the miss away from real translators.
        let mut target = sample_targets().remove(0);
        target.executable = Some("missing-fixture/translateLocally".into());
        state.set_target(Some(target));
        let messages: Vec<_> = (0..BATCH + 3)
            .map(|i| message(&i.to_string(), "Bonjour"))
            .collect();
        let lookup = |state: &mut Translations| {
            let inputs = messages
                .iter()
                .filter_map(|m| state.input(m, None, Vec::new))
                .collect();
            let Some(Command::LoadTranslations { request, .. }) =
                state.start("sample", inputs, None)
            else {
                panic!("expected cache lookup");
            };
            request
        };
        let old = lookup(&mut state);
        state.set_target(state.automatic.clone());
        let current = lookup(&mut state);
        state.cached(old, vec![("0".into(), Some("Stale".into()))]);
        state.finish_lookup(&messages, &Waker::default(), &str::to_owned);
        assert!(state.row(&messages[0]).is_none());
        let last = messages.last().unwrap();
        state.cached(
            current,
            vec![("0".into(), None), (last.id.clone(), Some("Hello".into()))],
        );
        state.finish_lookup(&messages, &Waker::default(), &str::to_owned);
        assert!(state.row(&messages[0]).unwrap().silent());
        assert_eq!(state.row(last).unwrap().shown(), Some("Hello"));
        let batch = state.batch.as_ref().unwrap();
        assert_eq!(batch.sources.len(), BATCH);
        assert!(batch.sources.iter().all(|s| s.id != "0" && s.id != last.id));
    }

    #[test]
    fn translation_restore_requires_the_saved_region_source_and_provider() {
        let mut languages = Languages::sample(sample_targets());
        let choice = ChatTranslation::Apple {
            from: None,
            to: "pt-PT".into(),
        };
        assert_eq!(languages.restore(&choice).unwrap().choice(), choice);
        languages
            .installed
            .as_mut()
            .unwrap()
            .retain(|t| t.id != "pt-PT");
        assert!(languages.restore(&choice).is_none());
        let missing = ChatTranslation::Apple {
            from: Some("missing".into()),
            to: "en".into(),
        };
        assert!(languages.restore(&missing).is_none());
        let model = ChatTranslation::TranslateLocally { model: "en".into() };
        assert!(languages.restore(&model).is_none());
        languages.installed.as_mut().unwrap()[0].executable = Some("fixture".into());
        assert_eq!(languages.restore(&model).unwrap().choice(), model);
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
        let cached = state.poll(&messages, &Waker::default(), &str::to_owned);
        assert_eq!(cached.len(), 1);
        assert_eq!(cached[0].id, "c");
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
        assert!(
            state
                .poll(&messages, &Waker::default(), &str::to_owned)
                .is_empty()
        );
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
