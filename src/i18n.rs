//! Bundled gettext localization.
//!
//! Catalogs are compiled from `assets/i18n/*.po` into Rust modules at build
//! time, so there is no libintl, no runtime PO parsing, and no network access.
//! English is both the source language and the fallback for any untranslated
//! message. Only languages with a catalog are offered.

pub use fastframe_i18n::{gettext, ngettext, pgettext};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

include!(concat!(env!("OUT_DIR"), "/catalogs.rs"));

/// The interface languages ZapFast knows about.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Locale {
    #[default]
    #[serde(rename = "en")]
    English,
    #[serde(rename = "pt-BR")]
    PortugueseBrazil,
    #[serde(rename = "pt-PT")]
    PortuguesePortugal,
    #[serde(rename = "de")]
    German,
    #[serde(rename = "es")]
    Spanish,
    #[serde(rename = "it")]
    Italian,
    #[serde(rename = "fr")]
    French,
    #[serde(rename = "ru")]
    Russian,
    #[serde(rename = "uk")]
    Ukrainian,
    #[serde(rename = "zh-Hans")]
    ChineseSimplified,
    #[serde(rename = "zh-Hant")]
    ChineseTraditional,
    #[serde(rename = "tr")]
    Turkish,
    #[serde(rename = "az")]
    Azerbaijani,
    #[serde(rename = "id")]
    Indonesian,
    #[serde(rename = "jv")]
    Javanese,
    #[serde(rename = "su")]
    Sundanese,
    #[serde(rename = "nl")]
    Dutch,
    #[serde(rename = "pl")]
    Polish,
    #[serde(rename = "cs")]
    Czech,
    #[serde(rename = "ar")]
    Arabic,
    #[serde(rename = "he")]
    Hebrew,
}

impl Locale {
    /// Every locale shown in the language picker, in a stable order.
    pub const ALL: [Locale; 21] = [
        Self::English,
        Self::PortugueseBrazil,
        Self::PortuguesePortugal,
        Self::German,
        Self::Spanish,
        Self::Italian,
        Self::French,
        Self::Russian,
        Self::Ukrainian,
        Self::ChineseSimplified,
        Self::ChineseTraditional,
        Self::Turkish,
        Self::Azerbaijani,
        Self::Indonesian,
        Self::Javanese,
        Self::Sundanese,
        Self::Dutch,
        Self::Polish,
        Self::Czech,
        Self::Arabic,
        Self::Hebrew,
    ];

    /// Whether the language reads right to left, so the interface is laid
    /// out mirrored: what sits on the left for English sits on the right.
    pub fn rtl(self) -> bool {
        matches!(self, Self::Arabic | Self::Hebrew)
    }

    /// The language's own name, for the picker.
    pub fn label(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::PortugueseBrazil => "Português (Brasil)",
            Self::PortuguesePortugal => "Português (Portugal)",
            Self::German => "Deutsch",
            Self::Spanish => "Español",
            Self::Italian => "Italiano",
            Self::French => "Français",
            Self::Russian => "Русский",
            Self::Ukrainian => "Українська",
            Self::ChineseSimplified => "简体中文",
            Self::ChineseTraditional => "繁體中文",
            Self::Turkish => "Türkçe",
            Self::Azerbaijani => "Azərbaycanca",
            Self::Indonesian => "Bahasa Indonesia",
            Self::Javanese => "Basa Jawa",
            Self::Sundanese => "Basa Sunda",
            Self::Dutch => "Nederlands",
            Self::Polish => "Polski",
            Self::Czech => "Čeština",
            Self::Arabic => "العربية",
            Self::Hebrew => "עברית",
        }
    }

    /// Maps a system language tag (BCP 47 or POSIX) to a supported locale by
    /// its language subtag. Portuguese and Chinese are the exceptions. For
    /// Portuguese the region decides: Brazil gets Brazilian Portuguese, and
    /// every other tag, a bare `pt` included, European Portuguese, the norm
    /// Portugal and the African and Asian Portuguese-speaking countries
    /// follow. For Chinese the script decides, so a reader who asked for
    /// Traditional does not get Simplified characters and the other way round.
    pub fn from_system(identifier: &str) -> Option<Locale> {
        fastframe_i18n::LanguageTag::parse(identifier).and_then(|tag| Self::from_tag(&tag))
    }

    /// Maps a parsed language tag to a supported locale, or `None` when the
    /// language has no catalog. For Chinese, the script subtag decides first
    /// and the region only for tags that name no script.
    fn from_tag(tag: &fastframe_i18n::LanguageTag) -> Option<Locale> {
        Some(match tag.language.as_str() {
            "en" => Self::English,
            "pt" => match tag.region.as_deref() {
                Some("br") => Self::PortugueseBrazil,
                _ => Self::PortuguesePortugal,
            },
            "de" => Self::German,
            "es" => Self::Spanish,
            "it" => Self::Italian,
            "fr" => Self::French,
            "ru" => Self::Russian,
            "uk" => Self::Ukrainian,
            "tr" => Self::Turkish,
            "az" => Self::Azerbaijani,
            "id" => Self::Indonesian,
            "jv" => Self::Javanese,
            "su" => Self::Sundanese,
            "nl" => Self::Dutch,
            "pl" => Self::Polish,
            "cs" => Self::Czech,
            "ar" => Self::Arabic,
            "he" | "iw" => Self::Hebrew,
            "zh" => match (tag.script.as_deref(), tag.region.as_deref()) {
                // An explicit script decides on its own: a tag that asks for
                // Simplified and names a region where Traditional is the
                // default, such as `zh-Hans-HK`, is still Simplified. The
                // region only speaks for the tags that name no script.
                (Some("hans"), _) => Self::ChineseSimplified,
                (Some("hant"), _) => Self::ChineseTraditional,
                // Windows writes the legacy `zh-CHT` region, macOS and Linux
                // the region subtag.
                (_, Some("tw" | "hk" | "mo" | "cht")) => Self::ChineseTraditional,
                _ => Self::ChineseSimplified,
            },
            _ => return None,
        })
    }
}

impl fastframe_i18n::Locale for Locale {
    /// The compiled message catalog for this locale. English has none: the
    /// source strings are already English.
    fn catalog(self) -> Option<&'static dyn fastframe_i18n::Translator> {
        match self {
            Self::PortugueseBrazil => Some(&pt_br::Translator),
            Self::PortuguesePortugal => Some(&pt_pt::Translator),
            Self::German => Some(&de::Translator),
            Self::Spanish => Some(&es::Translator),
            Self::French => Some(&fr::Translator),
            Self::Italian => Some(&it::Translator),
            Self::Russian => Some(&ru::Translator),
            Self::Ukrainian => Some(&uk::Translator),
            Self::ChineseSimplified => Some(&zh_hans::Translator),
            Self::ChineseTraditional => Some(&zh_hant::Translator),
            Self::Turkish => Some(&tr::Translator),
            Self::Azerbaijani => Some(&az::Translator),
            Self::Indonesian => Some(&id::Translator),
            Self::Javanese => Some(&jv::Translator),
            Self::Sundanese => Some(&su::Translator),
            Self::Dutch => Some(&nl::Translator),
            Self::Polish => Some(&pl::Translator),
            Self::Czech => Some(&cs::Translator),
            Self::Arabic => Some(&ar::Translator),
            Self::Hebrew => Some(&he::Translator),
            Self::English => None,
        }
    }
}

/// Uses the general translation until a locale has translated the new context.
pub(crate) fn pgettext_with_fallback(
    locale: Locale,
    context: &'static str,
    source: &'static str,
) -> Cow<'static, str> {
    let Some(catalog) = fastframe_i18n::Locale::catalog(locale) else {
        return Cow::Borrowed(source);
    };
    let translated = catalog.translate(source, Some(context));
    if translated == source {
        catalog.translate(source, None)
    } else {
        translated
    }
}

/// Puts the values in place of the `{key}`s of a translated text, all at
/// once: a name that itself holds `{group}` is not filled in again.
pub(crate) fn fill(text: &str, values: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        rest = &rest[open..];
        let known = values.iter().find_map(|(key, value)| {
            let after = rest[1..].strip_prefix(*key)?.strip_prefix('}')?;
            Some((*value, after))
        });
        match known {
            Some((value, after)) => {
                out.push_str(value);
                rest = after;
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The first supported language the operating system prefers, falling back
/// to English.
///
/// Unit tests assert the English source strings, so the machine the suite runs
/// on must not decide their outcome: a developer with a Portuguese Brazil
/// system would otherwise see failures that the continuous integration, running
/// in English, does not.
pub fn detect() -> Locale {
    if cfg!(test) {
        return Locale::English;
    }
    fastframe_i18n::detect(Locale::from_tag).unwrap_or_default()
}

/// Resolves a stored preference: an explicit choice wins, otherwise detect.
pub fn resolve(interface_language: Option<Locale>) -> Locale {
    interface_language.unwrap_or_else(detect)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_filled_in_value_is_not_filled_in_again() {
        assert_eq!(
            fill(
                "{name} left {group}, {other} {",
                &[("name", "{group}"), ("group", "{name}")]
            ),
            "{group} left {name}, {other} {"
        );
    }

    /// A translation into a right-to-left language that opens with a Latin
    /// word, such as a key's name, needs a right-to-left mark before it, or
    /// the whole line is laid out left to right.
    #[test]
    fn right_to_left_translations_read_right_to_left() {
        for (name, catalog) in [
            ("ar", include_str!("../assets/i18n/ar.po")),
            ("he", include_str!("../assets/i18n/he.po")),
        ] {
            for entry in catalog.split("\n\n").skip(1) {
                if entry
                    .lines()
                    .any(|line| line.starts_with("#,") && line.contains("fuzzy"))
                {
                    continue;
                }
                let Some(at) = entry.find("msgstr") else {
                    continue;
                };
                for text in entry[at..].split("msgstr").skip(1) {
                    let text = text
                        .lines()
                        .filter_map(|line| Some(line.split_once('"')?.1.rsplit_once('"')?.0))
                        .collect::<String>()
                        .replace("\\n", "\n");
                    if text.contains(crate::bidi::is_rtl) {
                        // What fills a placeholder brings its own direction.
                        let words: String = text
                            .split('{')
                            .map(|part| part.split_once('}').map_or(part, |(_, after)| after))
                            .collect();
                        assert!(!crate::bidi::starts_left_to_right(&words), "{name}: {text}");
                    }
                }
            }
        }
    }

    #[test]
    fn hebrew_is_detected_and_preserved_as_a_language_choice() {
        for identifier in ["he", "he-IL", "he_IL.UTF-8", "iw", "iw-IL"] {
            assert_eq!(Locale::from_system(identifier), Some(Locale::Hebrew));
        }
        assert!(Locale::ALL.contains(&Locale::Hebrew));
        assert_eq!(Locale::Hebrew.label(), "עברית");
        assert_eq!(serde_json::to_string(&Locale::Hebrew).unwrap(), "\"he\"");
        assert_eq!(
            serde_json::from_str::<Locale>("\"he\"").unwrap(),
            Locale::Hebrew
        );
        assert_eq!(resolve(Some(Locale::Hebrew)), Locale::Hebrew);
    }

    #[test]
    fn hebrew_distinguishes_message_fields_actions_and_statuses() {
        let he = Locale::Hebrew;
        assert_eq!(gettext(he, "Message"), "שליחת הודעה");
        assert_eq!(
            pgettext_with_fallback(he, "composer field", "Message"),
            "הודעה"
        );
        assert_eq!(gettext(he, "Unread"), "לא נקראו");
        assert_eq!(
            pgettext_with_fallback(he, "message status", "Unread"),
            "לא נקראה"
        );
        assert_eq!(gettext(he, "Starred"), "מסומנות בכוכב");
        assert_eq!(
            pgettext_with_fallback(he, "message status", "Starred"),
            "ההודעה סומנה בכוכב"
        );
        assert_eq!(
            pgettext_with_fallback(Locale::German, "message status", "Unread"),
            "Ungelesen"
        );
    }

    #[test]
    fn dutch_is_detected_and_preserved_as_a_language_choice() {
        for identifier in ["nl", "nl-NL", "nl-BE", "nl_NL.UTF-8", "nl_BE.UTF-8"] {
            assert_eq!(Locale::from_system(identifier), Some(Locale::Dutch));
        }
        assert!(Locale::ALL.contains(&Locale::Dutch));
        assert_eq!(Locale::Dutch.label(), "Nederlands");
        assert_eq!(serde_json::to_string(&Locale::Dutch).unwrap(), "\"nl\"");
        assert_eq!(
            serde_json::from_str::<Locale>("\"nl\"").unwrap(),
            Locale::Dutch
        );
        assert_eq!(resolve(Some(Locale::Dutch)), Locale::Dutch);
    }

    #[test]
    fn dutch_catalog_translates_plain_contextual_and_plural_messages() {
        assert_eq!(gettext(Locale::Dutch, "Search"), "Zoeken");
        assert_eq!(gettext(Locale::Dutch, "Settings"), "Instellingen");
        assert_eq!(gettext(Locale::Dutch, "About"), "Over");
        assert_eq!(pgettext(Locale::Dutch, "profile", "About"), "Info");
        assert_eq!(pgettext(Locale::Dutch, "mention", "all"), "iedereen");
        let missing = "A string nobody has translated";
        assert_eq!(gettext(Locale::Dutch, missing), missing);
        for (count, expected) in [
            (0, "{} leden"),
            (1, "{} lid"),
            (2, "{} leden"),
            (21, "{} leden"),
        ] {
            assert_eq!(
                ngettext(Locale::Dutch, "{} member", "{} members", count),
                expected
            );
        }
    }

    #[test]
    fn polish_is_detected_and_preserved_as_a_language_choice() {
        for identifier in ["pl", "pl-PL", "pl_PL.UTF-8"] {
            assert_eq!(Locale::from_system(identifier), Some(Locale::Polish));
        }
        assert!(Locale::ALL.contains(&Locale::Polish));
        assert_eq!(Locale::Polish.label(), "Polski");
        assert_eq!(serde_json::to_string(&Locale::Polish).unwrap(), "\"pl\"");
        assert_eq!(
            serde_json::from_str::<Locale>("\"pl\"").unwrap(),
            Locale::Polish
        );
        assert_eq!(resolve(Some(Locale::Polish)), Locale::Polish);
    }

    /// Polish has three plural forms: one, a few (2 to 4, but not 12 to 14),
    /// and many.
    #[test]
    fn polish_catalog_translates_plain_contextual_and_plural_messages() {
        assert_eq!(gettext(Locale::Polish, "Search"), "Szukaj");
        assert_eq!(gettext(Locale::Polish, "Settings"), "Ustawienia");
        assert_eq!(gettext(Locale::Polish, "About"), "O programie");
        assert_eq!(pgettext(Locale::Polish, "profile", "About"), "Info");
        assert_eq!(pgettext(Locale::Polish, "mention", "all"), "wszyscy");
        let missing = "A string nobody has translated";
        assert_eq!(gettext(Locale::Polish, missing), missing);
        for (count, expected) in [
            (0, "{} członków"),
            (1, "{} członek"),
            (2, "{} członków"),
            (5, "{} członków"),
        ] {
            assert_eq!(
                ngettext(Locale::Polish, "{} member", "{} members", count),
                expected
            );
        }
        // The few and the many form of "czat" differ, so the edges of the
        // rule show.
        for (count, expected) in [
            (0, "{} czatów"),
            (1, "{} czat"),
            (2, "{} czaty"),
            (4, "{} czaty"),
            (5, "{} czatów"),
            (12, "{} czatów"),
            (14, "{} czatów"),
            (22, "{} czaty"),
            (112, "{} czatów"),
        ] {
            assert_eq!(
                ngettext(Locale::Polish, "{} chat", "{} chats", count),
                expected
            );
        }
    }

    #[test]
    fn arabic_is_detected_and_preserved_as_a_language_choice() {
        for identifier in ["ar", "ar-SA", "ar-EG", "ar_SA.UTF-8", "ar_AE.UTF-8"] {
            assert_eq!(Locale::from_system(identifier), Some(Locale::Arabic));
        }
        assert!(Locale::ALL.contains(&Locale::Arabic));
        assert_eq!(Locale::Arabic.label(), "العربية");
        assert_eq!(serde_json::to_string(&Locale::Arabic).unwrap(), "\"ar\"");
        assert_eq!(
            serde_json::from_str::<Locale>("\"ar\"").unwrap(),
            Locale::Arabic
        );
        assert_eq!(resolve(Some(Locale::Arabic)), Locale::Arabic);
    }

    /// Arabic has six plural forms: zero, one, two, a few (3 to 10 in the
    /// last two digits), many (11 to 99 in the last two digits), and the
    /// rest, such as 100 to 102.
    #[test]
    fn arabic_catalog_translates_plain_contextual_and_plural_messages() {
        assert_eq!(gettext(Locale::Arabic, "Search"), "بحث");
        assert_eq!(gettext(Locale::Arabic, "Settings"), "الإعدادات");
        assert_eq!(gettext(Locale::Arabic, "About"), "حول");
        assert_eq!(pgettext(Locale::Arabic, "profile", "About"), "النبذة");
        assert_eq!(pgettext(Locale::Arabic, "mention", "all"), "الجميع");
        let missing = "A string nobody has translated";
        assert_eq!(gettext(Locale::Arabic, missing), missing);
        for (count, expected) in [
            (0, "لا أعضاء"),
            (1, "عضو واحد"),
            (2, "عضوان"),
            (3, "{} أعضاء"),
            (10, "{} أعضاء"),
            (11, "{} عضوًا"),
            (99, "{} عضوًا"),
            (100, "{} عضو"),
            (102, "{} عضو"),
            (103, "{} أعضاء"),
            (111, "{} عضوًا"),
        ] {
            assert_eq!(
                ngettext(Locale::Arabic, "{} member", "{} members", count),
                expected
            );
        }
    }

    #[test]
    fn system_locales_map_to_the_right_catalog() {
        assert_eq!(Locale::from_system("pt-BR"), Some(Locale::PortugueseBrazil));
        assert_eq!(
            Locale::from_system("pt_BR.UTF-8"),
            Some(Locale::PortugueseBrazil)
        );
        for identifier in [
            "pt",
            "pt-PT",
            "pt_PT",
            "pt_PT.UTF-8",
            "pt-AO",
            "pt-MZ",
            "pt-CV",
            "pt-GW",
            "pt-ST",
            "pt-TL",
            "pt-MO",
        ] {
            assert_eq!(
                Locale::from_system(identifier),
                Some(Locale::PortuguesePortugal),
                "{identifier}"
            );
        }
        assert_eq!(Locale::from_system("de-DE"), Some(Locale::German));
        assert_eq!(Locale::from_system("es"), Some(Locale::Spanish));
        assert_eq!(Locale::from_system("it-IT"), Some(Locale::Italian));
        assert_eq!(Locale::from_system("fr-FR"), Some(Locale::French));
        assert_eq!(Locale::from_system("ru-RU"), Some(Locale::Russian));
        assert_eq!(Locale::from_system("uk-UA"), Some(Locale::Ukrainian));
        assert_eq!(
            Locale::from_system("zh-Hans"),
            Some(Locale::ChineseSimplified)
        );
        assert_eq!(Locale::from_system("zh"), Some(Locale::ChineseSimplified));
        assert_eq!(
            Locale::from_system("zh_CN.GB2312"),
            Some(Locale::ChineseSimplified)
        );
        // A script the tag names itself decides, even beside a region whose own
        // default is the other one.
        assert_eq!(
            Locale::from_system("zh-Hans-TW"),
            Some(Locale::ChineseSimplified)
        );
        assert_eq!(
            Locale::from_system("zh-Hans-HK"),
            Some(Locale::ChineseSimplified)
        );
        assert_eq!(
            Locale::from_system("zh-Hans-CN"),
            Some(Locale::ChineseSimplified)
        );
        assert_eq!(
            Locale::from_system("zh-Hant-CN"),
            Some(Locale::ChineseTraditional)
        );
        assert_eq!(
            Locale::from_system("zh-TW"),
            Some(Locale::ChineseTraditional)
        );
        assert_eq!(
            Locale::from_system("zh-Hant"),
            Some(Locale::ChineseTraditional)
        );
        assert_eq!(
            Locale::from_system("zh-HK"),
            Some(Locale::ChineseTraditional)
        );
        assert_eq!(
            Locale::from_system("zh-MO"),
            Some(Locale::ChineseTraditional)
        );
        assert_eq!(
            Locale::from_system("zh-CHT"),
            Some(Locale::ChineseTraditional)
        );
        // The POSIX form macOS and Linux report for a Traditional system.
        assert_eq!(
            Locale::from_system("zh_TW.UTF-8"),
            Some(Locale::ChineseTraditional)
        );
        assert_eq!(Locale::from_system("tr-TR"), Some(Locale::Turkish));
        assert_eq!(Locale::from_system("tr"), Some(Locale::Turkish));
        assert_eq!(Locale::from_system("az-AZ"), Some(Locale::Azerbaijani));
        assert_eq!(Locale::from_system("az"), Some(Locale::Azerbaijani));
        assert_eq!(Locale::from_system("id-ID"), Some(Locale::Indonesian));
        assert_eq!(Locale::from_system("id"), Some(Locale::Indonesian));
        assert_eq!(Locale::from_system("jv-ID"), Some(Locale::Javanese));
        assert_eq!(Locale::from_system("jv"), Some(Locale::Javanese));
        assert_eq!(Locale::from_system("su-ID"), Some(Locale::Sundanese));
        assert_eq!(Locale::from_system("su"), Some(Locale::Sundanese));
        assert_eq!(Locale::from_system("cs-CZ"), Some(Locale::Czech));
        assert_eq!(Locale::from_system("cs_CZ.UTF-8"), Some(Locale::Czech));
        assert_eq!(Locale::from_system("cs"), Some(Locale::Czech));
        assert_eq!(Locale::from_system("en-US"), Some(Locale::English));
        assert_eq!(Locale::from_system("ja-JP"), None);
        assert_eq!(Locale::default(), Locale::English);
    }

    /// Every preferred language is tried in order, not only the first: a
    /// desktop that lists an unsupported language first still gets the next.
    #[test]
    fn the_first_supported_preferred_language_wins() {
        assert_eq!(
            fastframe_i18n::first_supported(["nb-NO", "de-DE", "fr-FR"], Locale::from_tag),
            Some(Locale::German)
        );
        assert_eq!(
            Locale::from_system("pt_BR.UTF-8"),
            Some(Locale::PortugueseBrazil)
        );
        assert_eq!(Locale::from_system("tr_TR.UTF-8"), Some(Locale::Turkish));
    }

    /// The suite asserts the English source strings, so the language of the
    /// machine that runs it must not decide whether it passes, while an
    /// explicit choice still wins over the detection.
    #[test]
    fn detection_is_english_under_test_and_a_choice_still_wins() {
        assert_eq!(detect(), Locale::English);
        assert_eq!(
            resolve(Some(Locale::PortugueseBrazil)),
            Locale::PortugueseBrazil
        );
        assert_eq!(resolve(None), Locale::English);
    }

    #[test]
    fn unknown_keys_fall_back_to_the_english_source() {
        assert_eq!(gettext(Locale::PortugueseBrazil, "Chats"), "Conversas");
        assert_eq!(gettext(Locale::English, "Chats"), "Chats");
        let missing = "A string nobody has translated";
        assert_eq!(gettext(Locale::PortugueseBrazil, missing), missing);
        assert_eq!(gettext(Locale::German, missing), missing);
    }

    #[test]
    fn theme_choices_use_the_ukrainian_catalog() {
        assert_eq!(gettext(Locale::Ukrainian, "Follow system"), "Як у системі");
        assert_eq!(gettext(Locale::Ukrainian, "Light"), "Світла");
        assert_eq!(gettext(Locale::Ukrainian, "Dark"), "Темна");
        assert_eq!(
            crate::settings::ThemeChoice::Messages.said(Locale::Ukrainian),
            "Messages"
        );
        assert_eq!(gettext(Locale::Ukrainian, "Messages"), "Повідомлення");
    }

    #[test]
    fn typing_activity_uses_the_ukrainian_catalog() {
        assert_eq!(gettext(Locale::Ukrainian, "typing…"), "друкує…");
        assert_eq!(
            gettext(Locale::Ukrainian, "{name} is typing…"),
            "{name} друкує…"
        );
        assert_eq!(
            gettext(Locale::Ukrainian, "{names} and {last} are typing…"),
            "{names} і {last} друкують…"
        );
    }

    #[test]
    fn presence_and_group_statuses_use_the_ukrainian_catalog() {
        assert_eq!(gettext(Locale::Ukrainian, "online"), "у мережі");
        assert_eq!(gettext(Locale::Ukrainian, "Group"), "Група");
        assert_eq!(gettext(Locale::Ukrainian, "Muted"), "Без звуку");
        assert_eq!(
            gettext(Locale::Ukrainian, "Muted until {}"),
            "Без звуку до {}"
        );
        assert_eq!(gettext(Locale::Ukrainian, "admins"), "адміни");
        assert_eq!(
            gettext(Locale::Ukrainian, "Only {admins} can send messages"),
            "Лише {admins} можуть писати"
        );
    }

    /// Checks that private reply controls use dedicated translated catalog entries.
    #[test]
    fn private_reply_labels_use_their_own_catalog_entries() {
        for (locale, reply, unavailable) in [
            (
                Locale::German,
                "Privat antworten",
                "Die ursprüngliche Gruppennachricht ist nicht verfügbar",
            ),
            (
                Locale::Spanish,
                "Responder en privado",
                "El mensaje original del grupo no está disponible",
            ),
            (
                Locale::French,
                "Répondre en privé",
                "Le message original du groupe est indisponible",
            ),
            (
                Locale::Italian,
                "Rispondi in privato",
                "Il messaggio originale del gruppo non è disponibile",
            ),
            (
                Locale::PortugueseBrazil,
                "Responder em particular",
                "Mensagem original do grupo indisponível",
            ),
            (
                Locale::Russian,
                "Ответить лично",
                "Исходное сообщение группы недоступно",
            ),
            (Locale::ChineseSimplified, "私下回复", "原始群组消息不可用"),
            (
                Locale::ChineseTraditional,
                "私下回覆",
                "無法取得原始群組訊息",
            ),
            (
                Locale::Indonesian,
                "Balas secara pribadi",
                "Pesan grup asli tidak tersedia",
            ),
            (
                Locale::Javanese,
                "Wangsuli kanthi pribadi",
                "Pesen grup asli ora kasedhiya",
            ),
            (
                Locale::Sundanese,
                "Waler sacara pribadi",
                "Pesen grup asli teu sadia",
            ),
            (
                Locale::Czech,
                "Odpovědět soukromě",
                "Původní zpráva ze skupiny není k dispozici",
            ),
            (
                Locale::Turkish,
                "Özel olarak yanıtla",
                "Orijinal grup mesajı kullanılamıyor",
            ),
            (
                Locale::Dutch,
                "Privé beantwoorden",
                "Oorspronkelijk groepsbericht niet beschikbaar",
            ),
            (
                Locale::Polish,
                "Odpowiedz prywatnie",
                "Oryginalna wiadomość z grupy jest niedostępna",
            ),
        ] {
            assert_eq!(gettext(locale, "Reply privately"), reply, "{locale:?}");
            assert_eq!(
                gettext(locale, "Original group message unavailable"),
                unavailable,
                "{locale:?}"
            );
        }
    }

    #[test]
    fn message_selection_labels_use_the_portuguese_catalog() {
        assert_eq!(
            gettext(Locale::PortugueseBrazil, "Select messages"),
            "Selecionar mensagens"
        );
        assert_eq!(
            gettext(
                Locale::PortugueseBrazil,
                "Select message from {sender}, {time}: {summary}"
            ),
            "Selecionar mensagem de {sender} ({time}): {summary}"
        );
    }

    #[test]
    fn european_portuguese_is_its_own_catalog() {
        assert!(Locale::ALL.contains(&Locale::PortuguesePortugal));
        assert_eq!(Locale::PortuguesePortugal.label(), "Português (Portugal)");
        assert_eq!(
            serde_json::to_string(&Locale::PortuguesePortugal).unwrap(),
            "\"pt-PT\""
        );
        assert_eq!(
            serde_json::from_str::<Locale>("\"pt-PT\"").unwrap(),
            Locale::PortuguesePortugal
        );
        // A stored Brazilian choice stays Brazilian.
        assert_eq!(
            serde_json::from_str::<Locale>("\"pt-BR\"").unwrap(),
            Locale::PortugueseBrazil
        );
        let pt = Locale::PortuguesePortugal;
        assert_eq!(gettext(pt, "Chats"), "Conversas");
        assert_eq!(gettext(pt, "Settings"), "Definições");
        assert_eq!(gettext(pt, "Search"), "Pesquisar");
        assert_eq!(gettext(pt, "Type a message"), "Escreva uma mensagem");
        assert_eq!(gettext(pt, "Stickers"), "Autocolantes");
        assert_ne!(
            gettext(pt, "Settings"),
            gettext(Locale::PortugueseBrazil, "Settings")
        );
        let missing = "A string nobody has translated";
        assert_eq!(gettext(pt, missing), missing);
    }

    /// Portugal counts zero as plural, unlike Brazil.
    #[test]
    fn european_portuguese_plural_rules_treat_zero_as_plural() {
        for (count, expected) in [
            (0, "{} membros"),
            (1, "{} membro"),
            (2, "{} membros"),
            (21, "{} membros"),
        ] {
            assert_eq!(
                ngettext(Locale::PortuguesePortugal, "{} member", "{} members", count),
                expected
            );
        }
    }

    #[test]
    fn czech_catalog_translates_common_interface_text_and_plural_forms() {
        assert_eq!(gettext(Locale::Czech, "Chats"), "Chaty");
        assert_eq!(gettext(Locale::Czech, "Search"), "Hledat");
        assert_eq!(gettext(Locale::Czech, "Settings"), "Nastavení");
        assert_eq!(gettext(Locale::Czech, "Type a message"), "Napište zprávu");
        assert_eq!(gettext(Locale::Czech, "Today"), "Dnes");
        assert_eq!(
            ngettext(Locale::Czech, "{} member", "{} members", 1),
            "{} člen"
        );
        assert_eq!(
            ngettext(Locale::Czech, "{} member", "{} members", 3),
            "{} členové"
        );
        assert_eq!(
            ngettext(Locale::Czech, "{} member", "{} members", 5),
            "{} členů"
        );
    }

    #[test]
    fn german_catalog_translates_the_pilot() {
        assert_eq!(gettext(Locale::German, "Chats"), "Chats");
        assert_eq!(gettext(Locale::German, "Search"), "Suchen");
        assert_eq!(gettext(Locale::German, "Unread"), "Ungelesen");
        assert_eq!(
            gettext(Locale::German, "Type a message"),
            "Nachricht eingeben"
        );
        assert_eq!(gettext(Locale::German, "Settings"), "Einstellungen");
        assert_eq!(gettext(Locale::German, "Monday"), "Montag");
    }

    #[test]
    fn german_plural_rules_cover_singular_and_plural() {
        assert_eq!(
            ngettext(Locale::German, "{} member", "{} members", 1),
            "{} Mitglied"
        );
        assert_eq!(
            ngettext(Locale::German, "{} member", "{} members", 2),
            "{} Mitglieder"
        );
        // German treats zero as plural, unlike English.
        assert_eq!(
            ngettext(Locale::German, "{} member", "{} members", 0),
            "{} Mitglieder"
        );
    }

    #[test]
    fn remaining_pilot_catalogs_translate() {
        assert_eq!(gettext(Locale::Spanish, "Search"), "Buscar");
        assert_eq!(gettext(Locale::French, "Search"), "Rechercher");
        assert_eq!(gettext(Locale::Italian, "Search"), "Cerca");
        assert_eq!(gettext(Locale::Russian, "Search"), "Поиск");
        assert_eq!(gettext(Locale::Spanish, "Unread"), "No leídos");
        assert_eq!(gettext(Locale::French, "Settings"), "Paramètres");
        assert_eq!(
            gettext(Locale::Italian, "Type a message"),
            "Scrivi un messaggio"
        );
        // The empty-chat prompt was English in Italian until #1432.
        assert_eq!(
            gettext(Locale::Italian, "Select a chat on the left."),
            "Seleziona una delle chat a sinistra."
        );
        assert_eq!(gettext(Locale::Russian, "Today"), "Сегодня");
    }

    #[test]
    fn russian_plural_rules_select_three_forms() {
        assert_eq!(
            ngettext(Locale::Russian, "{} member", "{} members", 1),
            "{} участник"
        );
        assert_eq!(
            ngettext(Locale::Russian, "{} member", "{} members", 3),
            "{} участника"
        );
        assert_eq!(
            ngettext(Locale::Russian, "{} member", "{} members", 5),
            "{} участников"
        );
        assert_eq!(
            ngettext(Locale::Russian, "{} member", "{} members", 21),
            "{} участник"
        );
    }

    #[test]
    fn contextual_lookups_stay_separate_from_plain_ones() {
        // An unknown context is distinct from gettext and still falls back to
        // the source. The mention-everyone word uses its own context.
        assert_eq!(pgettext(Locale::PortugueseBrazil, "verb", "Chats"), "Chats");
        assert_eq!(pgettext(Locale::English, "verb", "Chats"), "Chats");
        assert_eq!(gettext(Locale::PortugueseBrazil, "Chats"), "Conversas");
    }

    #[test]
    fn chinese_simplified_catalog_translates() {
        assert_eq!(gettext(Locale::ChineseSimplified, "Chats"), "聊天");
        assert_eq!(gettext(Locale::ChineseSimplified, "Search"), "搜索");
        assert_eq!(gettext(Locale::ChineseSimplified, "Settings"), "设置");
        assert_eq!(
            gettext(Locale::ChineseSimplified, "Type a message"),
            "输入消息"
        );
        assert_eq!(gettext(Locale::ChineseSimplified, "Monday"), "周一");
        assert_eq!(gettext(Locale::ChineseSimplified, "Yesterday"), "昨天");
    }

    /// Chinese has a single plural form, so one text covers every count.
    #[test]
    fn chinese_plural_rules_use_one_form() {
        for count in [0, 1, 2, 21] {
            assert_eq!(
                ngettext(Locale::ChineseSimplified, "{} member", "{} members", count),
                "{} 位成员"
            );
        }
    }

    /// The same English word with two meanings stays two different strings.
    #[test]
    fn chinese_contexts_stay_separate_from_plain_lookups() {
        assert_eq!(gettext(Locale::ChineseSimplified, "About"), "关于");
        assert_eq!(
            pgettext(Locale::ChineseSimplified, "privacy", "About"),
            "个人简介"
        );
        assert_eq!(
            pgettext(Locale::ChineseSimplified, "profile", "About"),
            "个人简介"
        );
        assert_eq!(gettext(Locale::ChineseSimplified, "Groups"), "群组");
        assert_eq!(pgettext(Locale::ChineseSimplified, "sound", "None"), "无");
    }

    #[test]
    fn chinese_traditional_catalog_translates() {
        assert_eq!(gettext(Locale::ChineseTraditional, "Chats"), "對話");
        assert_eq!(gettext(Locale::ChineseTraditional, "Search"), "搜尋");
        assert_eq!(gettext(Locale::ChineseTraditional, "Settings"), "設定");
        assert_eq!(
            gettext(Locale::ChineseTraditional, "Type a message"),
            "輸入訊息"
        );
        assert_eq!(gettext(Locale::ChineseTraditional, "Monday"), "週一");
        assert_eq!(gettext(Locale::ChineseTraditional, "Yesterday"), "昨天");
    }

    /// Chinese has a single plural form, so one text covers every count.
    #[test]
    fn traditional_chinese_plural_rules_use_one_form() {
        for count in [0, 1, 2, 21] {
            assert_eq!(
                ngettext(Locale::ChineseTraditional, "{} member", "{} members", count),
                "{} 位成員"
            );
        }
    }

    /// The same English word with two meanings stays two different strings.
    #[test]
    fn traditional_chinese_contexts_stay_separate_from_plain_lookups() {
        assert_eq!(gettext(Locale::ChineseTraditional, "About"), "關於");
        assert_eq!(
            pgettext(Locale::ChineseTraditional, "privacy", "About"),
            "個人簡介"
        );
        assert_eq!(gettext(Locale::ChineseTraditional, "Groups"), "群組");
        assert_eq!(pgettext(Locale::ChineseTraditional, "sound", "None"), "無");
        // The wallpaper section's "Theme" is a colour choice, not the
        // interface theme.
        assert_eq!(gettext(Locale::ChineseTraditional, "Theme"), "主題");
        assert_eq!(
            pgettext(Locale::ChineseTraditional, "wallpaper colour", "Theme"),
            "桌布主題"
        );
    }

    #[test]
    fn portuguese_plural_rules_cover_singular_and_plural() {
        for (count, expected) in [(1, "{} membro"), (2, "{} membros"), (5, "{} membros")] {
            assert_eq!(
                ngettext(Locale::PortugueseBrazil, "{} member", "{} members", count),
                expected
            );
        }
        // Without a catalog the bare English count rule applies.
        assert_eq!(
            ngettext(Locale::English, "{} member", "{} members", 1),
            "{} member"
        );
        assert_eq!(
            ngettext(Locale::English, "{} member", "{} members", 2),
            "{} members"
        );
    }

    #[test]
    fn turkish_catalog_translates() {
        assert_eq!(gettext(Locale::Turkish, "Chats"), "Sohbetler");
        assert_eq!(gettext(Locale::Turkish, "Search"), "Ara");
        assert_eq!(gettext(Locale::Turkish, "Settings"), "Ayarlar");
        assert_eq!(
            gettext(Locale::Turkish, "Type a message"),
            "Bir mesaj yazın"
        );
        assert_eq!(gettext(Locale::Turkish, "Monday"), "Pazartesi");
        assert_eq!(gettext(Locale::Turkish, "Yesterday"), "Dün");
    }

    #[test]
    fn turkish_plural_rules_cover_singular_and_plural() {
        for (count, expected) in [(1, "{} üye"), (2, "{} üye"), (5, "{} üye")] {
            assert_eq!(
                ngettext(Locale::Turkish, "{} member", "{} members", count),
                expected
            );
        }
    }

    #[test]
    fn azerbaijani_catalog_translates() {
        assert_eq!(Locale::Azerbaijani.label(), "Azərbaycanca");
        assert_eq!(gettext(Locale::Azerbaijani, "Chats"), "Söhbətlər");
        assert_eq!(gettext(Locale::Azerbaijani, "Search"), "Axtar");
        assert_eq!(gettext(Locale::Azerbaijani, "Settings"), "Parametrlər");
        assert_eq!(gettext(Locale::Azerbaijani, "Type a message"), "Mesaj yaz");
        assert_eq!(gettext(Locale::Azerbaijani, "Today"), "Bu gün");
    }

    #[test]
    fn azerbaijani_plural_rules_cover_singular_and_plural() {
        for (count, expected) in [(1, "{} üzv"), (2, "{} üzv"), (5, "{} üzv")] {
            assert_eq!(
                ngettext(Locale::Azerbaijani, "{} member", "{} members", count),
                expected
            );
        }
    }

    #[test]
    fn indonesian_catalog_translates() {
        assert_eq!(gettext(Locale::Indonesian, "Chats"), "Pesan");
        assert_eq!(gettext(Locale::Indonesian, "Search"), "Cari");
        assert_eq!(gettext(Locale::Indonesian, "Settings"), "Pengaturan");
        assert_eq!(gettext(Locale::Indonesian, "Type a message"), "Ketik pesan");
        assert_eq!(gettext(Locale::Indonesian, "Monday"), "Senin");
        assert_eq!(gettext(Locale::Indonesian, "Yesterday"), "Kemarin");
    }

    #[test]
    fn indonesian_plural_rules_cover_singular_and_plural() {
        for (count, expected) in [(1, "{} anggota"), (2, "{} anggota"), (5, "{} anggota")] {
            assert_eq!(
                ngettext(Locale::Indonesian, "{} member", "{} members", count),
                expected
            );
        }
    }

    #[test]
    fn javanese_catalog_translates() {
        assert_eq!(gettext(Locale::Javanese, "Chats"), "Obrolan");
        assert_eq!(gettext(Locale::Javanese, "Search"), "Goleki");
        assert_eq!(gettext(Locale::Javanese, "Settings"), "Setelan");
        assert_eq!(gettext(Locale::Javanese, "Type a message"), "Ketik pesen");
        assert_eq!(gettext(Locale::Javanese, "Monday"), "Senen");
        assert_eq!(gettext(Locale::Javanese, "Yesterday"), "Wingi");
    }

    #[test]
    fn javanese_plural_rules_cover_singular_and_plural() {
        for (count, expected) in [(1, "{} anggota"), (2, "{} anggota"), (5, "{} anggota")] {
            assert_eq!(
                ngettext(Locale::Javanese, "{} member", "{} members", count),
                expected
            );
        }
    }

    #[test]
    fn sundanese_catalog_translates() {
        assert_eq!(gettext(Locale::Sundanese, "Chats"), "Obrolan");
        assert_eq!(gettext(Locale::Sundanese, "Search"), "Teangan");
        assert_eq!(gettext(Locale::Sundanese, "Settings"), "Setelan");
        assert_eq!(gettext(Locale::Sundanese, "Type a message"), "Ketik pesen");
        assert_eq!(gettext(Locale::Sundanese, "Monday"), "Senen");
        assert_eq!(gettext(Locale::Sundanese, "Yesterday"), "Kamari");
    }

    #[test]
    fn sundanese_plural_rules_cover_singular_and_plural() {
        for (count, expected) in [(1, "{} anggota"), (2, "{} anggota"), (5, "{} anggota")] {
            assert_eq!(
                ngettext(Locale::Sundanese, "{} member", "{} members", count),
                expected
            );
        }
    }

    #[test]
    fn turkish_contexts_stay_separate_from_plain_lookups() {
        assert_eq!(gettext(Locale::Turkish, "About"), "Hakkımda");
        assert_eq!(pgettext(Locale::Turkish, "privacy", "About"), "Hakkımda");
        assert_eq!(gettext(Locale::Turkish, "Groups"), "Gruplar");
        assert_eq!(pgettext(Locale::Turkish, "sound", "None"), "Yok");
        assert_eq!(gettext(Locale::Turkish, "None"), "None");
    }
}
