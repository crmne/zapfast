//! Sticker search: by emoji, by words that name an emoji, and by pack name.
//!
//! Stickers carry the emojis they express in their metadata. Typing 😂 finds
//! stickers tagged 😂, typing "laugh" finds them through the emoji's name, and
//! typing part of a pack's name lists that pack.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use crate::model::StickerPack;

/// The same emoji with or without its presentation selector compares equal.
pub(crate) fn plain(emoji: &str) -> String {
    emoji.chars().filter(|c| *c != '\u{fe0f}').collect()
}

/// Emojis a search term names: the emoji itself, or every emoji whose name
/// or shortcode contains the word.
fn named_emojis(word: &str) -> HashSet<String> {
    let mut found = HashSet::new();
    if let Some(emoji) = emojis::get(word) {
        found.insert(plain(emoji.as_str()));
        return found;
    }
    let word = word.to_lowercase();
    if word.chars().count() < 2 {
        return found;
    }
    for emoji in emojis::iter() {
        let named = emoji.name().to_lowercase().contains(&word)
            || emoji.shortcodes().any(|code| code.contains(&word));
        if named {
            found.insert(plain(emoji.as_str()));
        }
    }
    found
}

/// Where a search looks: the picker's lists and each sticker's emojis.
pub struct Library<'a> {
    pub recent: &'a [PathBuf],
    pub favorites: &'a [PathBuf],
    pub packs: &'a [StickerPack],
    pub received: &'a [PathBuf],
    pub emojis: &'a HashMap<PathBuf, Vec<String>>,
}

/// Keep just the current query's result while the library is unchanged.
/// Its owner clears it whenever the displayed account or library changes.
#[derive(Default)]
pub(crate) struct Cache {
    entry: Option<(String, Vec<PathBuf>)>,
}

impl Cache {
    pub(crate) fn clear(&mut self) {
        self.entry = None;
    }

    pub(crate) fn results(&mut self, library: &Library<'_>, query: &str) -> &[PathBuf] {
        let query = query.trim();
        if query.is_empty() {
            self.clear();
            return &[];
        }
        if self
            .entry
            .as_ref()
            .is_none_or(|(previous, _)| previous != query)
        {
            self.entry = Some((query.to_owned(), search(library, query)));
        }
        &self
            .entry
            .as_ref()
            .expect("a nonempty query has an entry")
            .1
    }
}

/// Stickers matching `query`, favorites and recent ones first, received ones
/// last, each once.
pub fn search(library: &Library<'_>, query: &str) -> Vec<PathBuf> {
    let query = query.trim();
    if query.is_empty() {
        return Vec::new();
    }
    use unicode_segmentation::UnicodeSegmentation;
    // Every word or emoji in the query must be matched by the sticker.
    let terms: Vec<HashSet<String>> = query
        .split_whitespace()
        .flat_map(|word| {
            if emojis::get(word).is_some() || word.chars().all(|c| !c.is_alphanumeric()) {
                word.graphemes(true).map(named_emojis).collect::<Vec<_>>()
            } else {
                vec![named_emojis(word)]
            }
        })
        .collect();
    let tagged = |path: &PathBuf| {
        let emojis: HashSet<String> = library
            .emojis
            .get(path)
            .into_iter()
            .flatten()
            .map(|emoji| plain(emoji))
            .collect();
        !emojis.is_empty()
            && !terms.is_empty()
            && terms
                .iter()
                .all(|term| term.iter().any(|emoji| emojis.contains(emoji)))
    };
    let needle = crate::util::search_key(query);
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    let everything = library
        .favorites
        .iter()
        .chain(library.recent)
        .chain(library.packs.iter().flat_map(|pack| &pack.stickers))
        .chain(library.received);
    for path in everything {
        if tagged(path) && seen.insert(path.clone()) {
            found.push(path.clone());
        }
    }
    for pack in library.packs {
        if crate::util::search_key(&pack.name).contains(&needle) {
            for path in &pack.stickers {
                if seen.insert(path.clone()) {
                    found.push(path.clone());
                }
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack(name: &str, stickers: &[&str]) -> StickerPack {
        StickerPack {
            name: name.into(),
            dir: PathBuf::from(format!("/packs/{name}")),
            stickers: stickers.iter().map(PathBuf::from).collect(),
            local: false,
        }
    }

    fn library_search(query: &str) -> Vec<String> {
        let emojis: HashMap<PathBuf, Vec<String>> = [
            ("/fav/laugh.webp", vec!["😂"]),
            ("/fav/love.webp", vec!["❤️", "😍"]),
            ("/packs/Ducks/1.webp", vec!["🦆", "😂"]),
            ("/recent/frog.webp", vec!["🐸"]),
            ("/received/cat.webp", vec!["🐱"]),
        ]
        .into_iter()
        .map(|(path, emojis)| {
            (
                PathBuf::from(path),
                emojis.into_iter().map(str::to_owned).collect(),
            )
        })
        .collect();
        let favorites = [
            PathBuf::from("/fav/laugh.webp"),
            PathBuf::from("/fav/love.webp"),
        ];
        let recent = [
            PathBuf::from("/recent/frog.webp"),
            PathBuf::from("/fav/laugh.webp"),
        ];
        let packs = [
            pack("Ducks", &["/packs/Ducks/1.webp", "/packs/Ducks/2.webp"]),
            pack("Bom dia", &["/packs/Bom dia/1.webp"]),
            pack("Café", &["/packs/Café/1.webp"]),
        ];
        let received = [PathBuf::from("/received/cat.webp")];
        search(
            &Library {
                recent: &recent,
                favorites: &favorites,
                packs: &packs,
                received: &received,
                emojis: &emojis,
            },
            query,
        )
        .into_iter()
        .map(|path| path.display().to_string())
        .collect()
    }

    #[test]
    fn an_emoji_finds_the_stickers_tagged_with_it_once() {
        assert_eq!(
            library_search("😂"),
            vec!["/fav/laugh.webp", "/packs/Ducks/1.webp"]
        );
        // The heart matches with or without its presentation selector.
        assert_eq!(library_search("❤"), vec!["/fav/love.webp"]);
    }

    #[test]
    fn a_word_finds_stickers_through_the_emoji_it_names() {
        assert_eq!(library_search("frog"), vec!["/recent/frog.webp"]);
        assert_eq!(
            library_search("DUCK"),
            vec!["/packs/Ducks/1.webp", "/packs/Ducks/2.webp"]
        );
    }

    #[test]
    fn a_pack_name_lists_the_whole_pack() {
        assert_eq!(library_search("bom"), vec!["/packs/Bom dia/1.webp"]);
        assert!(library_search("   ").is_empty());
        assert!(library_search("zzzz").is_empty());
    }

    #[test]
    fn a_pack_name_ignores_accents() {
        assert_eq!(library_search("cafe"), vec!["/packs/Café/1.webp"]);
        assert_eq!(library_search("CAFÉ"), vec!["/packs/Café/1.webp"]);
    }

    #[test]
    fn a_sticker_only_in_received_is_found() {
        assert_eq!(library_search("🐱"), vec!["/received/cat.webp"]);
    }

    #[test]
    fn a_cached_query_preserves_order_and_deduplication_until_invalidated() {
        let first = PathBuf::from("first.webp");
        let second = PathBuf::from("second.webp");
        let tags = [
            (first.clone(), vec!["🐸".to_owned()]),
            (second.clone(), vec!["🐸".to_owned()]),
        ]
        .into();
        let mut cache = Cache::default();
        let favorites = [first.clone(), second.clone()];
        let recent = [second.clone(), first.clone()];
        let library = Library {
            recent: &recent,
            favorites: &favorites,
            packs: &[],
            received: &[],
            emojis: &tags,
        };
        assert_eq!(cache.results(&library, "frog"), search(&library, "frog"));
        let empty_tags = HashMap::new();
        let updated = Library {
            emojis: &empty_tags,
            ..library
        };
        assert_eq!(cache.results(&updated, "frog"), favorites);
        cache.clear();
        assert!(cache.results(&updated, "frog").is_empty());
        assert!(cache.results(&updated, " ").is_empty());
        assert!(cache.entry.is_none());
    }

    #[test]
    #[ignore = "manual timing benchmark"]
    fn repeated_redraw_search_bench() {
        use std::hint::black_box;
        use std::time::Instant;

        for count in [100, 1_000, 5_000] {
            let paths: Vec<_> = (0..count)
                .map(|i| PathBuf::from(format!("{i}.webp")))
                .collect();
            let emojis = paths
                .iter()
                .enumerate()
                .map(|(i, path)| {
                    (
                        path.clone(),
                        vec![if i % 2 == 0 { "🐸" } else { "😂" }.to_owned()],
                    )
                })
                .collect();
            let library = Library {
                recent: &paths,
                favorites: &paths[..count / 4],
                received: &[],
                packs: &[],
                emojis: &emojis,
            };
            let expected = search(&library, "frog");
            let start = Instant::now();
            for _ in 0..120 {
                black_box(search(black_box(&library), black_box("frog")));
            }
            let uncached = start.elapsed();
            let mut cache = Cache::default();
            let start = Instant::now();
            for _ in 0..120 {
                black_box(cache.results(black_box(&library), black_box("frog")));
            }
            let cached = start.elapsed();
            assert_eq!(cache.results(&library, "frog"), expected);
            println!("{count} stickers; 120 redraws: uncached {uncached:?}, cached {cached:?}");
        }
    }
}
