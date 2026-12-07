//! Colour emoji in the platform's own style, from fastframe-emoji: Apple
//! Color Emoji on macOS, Segoe UI Emoji on Windows, the desktop's emoji font
//! on Linux, and the bundled Noto Color Emoji for whatever they lack (the
//! country flags Segoe UI Emoji has none of, or a desktop without an emoji
//! font).
//!
//! Layout replaces each emoji sequence with a transparent placeholder, and
//! its picture is painted over it. New pictures are drawn on a worker
//! thread, so a picker full of unseen emoji never stalls a frame; tests and
//! demo builds draw them inside the frame so every screenshot shows them.
//! These wrappers install ZapFast's choice before the first use.

use egui::text::LayoutJob;
use egui::{Pos2, Rect, TextFormat};

pub use fastframe_emoji::{PLACEHOLDER, only_emoji};

/// Noto Color Emoji, behind the platform's font.
const BUNDLED: &[u8] = include_bytes!("../assets/fonts/NotoColorEmoji.ttf");

/// The newest emoji version the bundled font draws in full (Noto Color
/// Emoji 2.057 has Emoji 18.0). Raise it with the font: a test checks that
/// the font draws every emoji up to it.
const BUNDLED_VERSION: emojis::EmojiVersion = emojis::EmojiVersion::new(18, 0);

/// Whether ZapFast offers this emoji in its pickers and completions. The
/// bundled font is asked last on every platform, so an emoji it draws has a
/// picture everywhere; one the `emojis` list knows before the font does
/// would show as an empty box, so it is left out.
pub fn offered(emoji: &emojis::Emoji) -> bool {
    emoji.emoji_version() <= BUNDLED_VERSION
}

/// Every emoji ZapFast offers, in the `emojis` list's order.
pub fn catalogue() -> impl Iterator<Item = &'static emojis::Emoji> + Clone {
    emojis::iter().filter(|emoji| offered(emoji))
}

/// The emoji `text` names, when ZapFast offers it: what a saved recent or
/// frequent emoji is checked against before a picker shows it.
pub fn lookup(text: &str) -> Option<&'static emojis::Emoji> {
    emojis::get(text).filter(|emoji| offered(emoji))
}

fn setup() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        fastframe_emoji::EmojiSetup::default()
            .bundled(BUNDLED)
            .synchronous(cfg!(any(test, feature = "demo")))
            .install();
    });
}

/// Whether a colour emoji font is available.
pub fn available() -> bool {
    setup();
    fastframe_emoji::available()
}

/// Finds and maps the emoji fonts before the first frame needs them.
pub fn warm_up() {
    setup();
    fastframe_emoji::warm_up();
}

/// The egui plugin that colours the emoji in every other text: labels,
/// buttons, menus, tooltips and text fields. It leaves the placeholders
/// `append` lays out and the glyphs `editor_job` hides to the paint calls
/// below, so message bodies keep their selectable, copyable placeholders.
pub fn plugin() -> fastframe_emoji::EmojiPlugin {
    setup();
    fastframe_emoji::EmojiPlugin::default()
}

/// Queues pictures to be drawn off the interface thread before a frame shows
/// them: the first page of a picker as it opens.
pub fn prewarm<'a>(ctx: &egui::Context, clusters: impl IntoIterator<Item = &'a str>) {
    setup();
    fastframe_emoji::prewarm(ctx, clusters);
}

/// Appends text with placeholders and records their emoji sequences.
pub fn append(
    ui: &egui::Ui,
    job: &mut LayoutJob,
    placements: &mut Vec<String>,
    text: &str,
    format: &TextFormat,
) -> usize {
    setup();
    fastframe_emoji::append(ui, job, placements, text, format)
}

/// Paints one emoji over `rect`, or its text when no font draws it.
pub fn paint_cluster(ui: &egui::Ui, cluster: &str, rect: Rect) {
    setup();
    fastframe_emoji::paint_cluster(ui, cluster, rect);
}

/// Builds an editor layout without changing character offsets. Emoji glyphs
/// are transparent and returned for painting over.
pub fn editor_job(
    text: &str,
    format: &egui::TextFormat,
) -> (egui::text::LayoutJob, Vec<(usize, usize, String)>) {
    setup();
    fastframe_emoji::editor_job(text, format)
}

/// Paints the emoji over a galley's placeholders.
pub fn paint(ui: &egui::Ui, galley: &egui::Galley, origin: Pos2, placements: &[String]) {
    setup();
    fastframe_emoji::paint(ui, galley, origin, placements);
}

/// Common ASCII emoticons converted to emoji on a word boundary (#1276).
const EMOTICONS: &[(&str, &str)] = &[
    ("</3", "💔"),
    ("<3", "❤️"),
    (":-)", "🙂"),
    (":)", "🙂"),
    (";-)", "😉"),
    (";)", "😉"),
    (":-D", "😄"),
    (":D", "😄"),
    ("XD", "😆"),
    (":-(", "🙁"),
    (":(", "🙁"),
    (":'(", "😢"),
    (":-P", "😛"),
    (":P", "😛"),
    (":-p", "😛"),
    (":p", "😛"),
    (":-O", "😮"),
    (":O", "😮"),
    (":-/", "😕"),
    (":/", "😕"),
    (":-*", "😘"),
    (":*", "😘"),
    ("^_^", "😊"),
    ("-_-", "😑"),
    ("o_O", "🤨"),
    ("O_o", "🤨"),
];

fn emoticon_emoji(token: &str) -> Option<&'static str> {
    EMOTICONS
        .iter()
        .find_map(|&(pattern, emoji)| (pattern == token).then_some(emoji))
}

/// Converts an ASCII emoticon immediately before the just-typed whitespace
/// at `cursor_chars` (character index in `text`).
///
/// Converting only after a boundary character avoids mutating unfinished
/// tokens such as `<3` before `0` (`<30`) or URLs such as `https://`.
pub fn convert_emoticons_on_boundary(text: &mut String, cursor_chars: &mut usize) -> bool {
    let Some((byte_end, _)) = text.char_indices().nth(*cursor_chars) else {
        // Cursor is at the end of the string.
        return convert_before_byte(text, text.len(), cursor_chars);
    };
    convert_before_byte(text, byte_end, cursor_chars)
}

fn convert_before_byte(text: &mut String, byte_end: usize, cursor_chars: &mut usize) -> bool {
    let before = &text[..byte_end];
    let Some(boundary) = before.chars().next_back() else {
        return false;
    };
    if !matches!(boundary, ' ' | '\n' | '\r' | '\t') {
        return false;
    }
    let token_end = byte_end - boundary.len_utf8();
    let prefix = &text[..token_end];
    let token_start = prefix
        .char_indices()
        .rfind(|&(_, c)| c.is_whitespace())
        .map_or(0, |(idx, c)| idx + c.len_utf8());
    let token = &text[token_start..token_end];
    let Some(emoji) = emoticon_emoji(token) else {
        return false;
    };
    let old_chars = token.chars().count();
    let new_chars = emoji.chars().count();
    text.replace_range(token_start..token_end, emoji);
    *cursor_chars = cursor_chars.saturating_sub(old_chars) + new_chars;
    true
}

/// Converts a trailing ASCII emoticon at the end of `text` (e.g. on send).
pub fn convert_trailing_emoticons(text: &mut String) -> bool {
    let trimmed_end = text.trim_end_matches([' ', '\n', '\r', '\t']).len();
    if trimmed_end == 0 {
        return false;
    }
    let prefix = &text[..trimmed_end];
    let token_start = prefix
        .char_indices()
        .rfind(|&(_, c)| c.is_whitespace())
        .map_or(0, |(idx, c)| idx + c.len_utf8());
    let token = &text[token_start..trimmed_end];
    let Some(emoji) = emoticon_emoji(token) else {
        return false;
    };
    text.replace_range(token_start..trimmed_end, emoji);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bundled font alone, as a Mac or Windows machine falls back to it.
    fn bundled() -> fastframe_emoji::Emoji {
        fastframe_emoji::EmojiSetup::default()
            .system(false)
            .bundled(BUNDLED)
            .load()
    }

    #[test]
    fn the_bundled_font_renders_colour_emoji() {
        let picture = bundled().render("\u{1F600}", 72).expect("grinning face");
        assert_eq!(picture.size[1], 72);
        assert!(picture.has_colour());
    }

    #[test]
    fn the_bundled_font_joins_sequences() {
        let emoji = bundled();
        for sequence in ["🇩🇪", "👍🏽", "👨‍👩‍👧", "#️⃣", "🏳️‍🌈"]
        {
            let joined = emoji.render(sequence, 72).expect("a picture");
            let first: String = sequence.chars().take(1).collect();
            assert_ne!(
                Some(joined),
                emoji.render(&first, 72),
                "{sequence} fell back to its first part"
            );
        }
    }

    /// Every emoji a picker offers has the bundled font's own picture: not
    /// nothing, and not the first part of a sequence the font can't join.
    #[test]
    fn the_bundled_font_draws_every_offered_emoji() {
        let emoji = bundled();
        let mut missing = Vec::new();
        for offered in catalogue() {
            let text = offered.as_str();
            let picture = emoji.render(text, 16);
            let parts = text.chars().filter(|c| *c != '\u{FE0F}').count();
            let first: String = text.chars().take(1).collect();
            if picture.is_none() || (parts > 1 && picture == emoji.render(&first, 16)) {
                missing.push(format!("{text} {}", offered.name()));
            }
        }
        assert!(missing.is_empty(), "the bundled font lacks {missing:?}");
    }

    #[test]
    fn the_newest_emoji_are_offered() {
        let newest = lookup("\u{1FAEB}").expect("an Emoji 18.0 face is offered");
        assert_eq!(newest.emoji_version(), BUNDLED_VERSION);
        assert!(lookup("not an emoji").is_none());
    }

    #[test]
    fn placeholders_line_up_with_placements() {
        let mut job = LayoutJob::default();
        let mut placements = Vec::new();
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            append(
                ui,
                &mut job,
                &mut placements,
                "a 😀 b",
                &TextFormat::default(),
            );
        });
        output.textures_delta.clear();
        assert!(available(), "the bundled font is always there");
        assert_eq!(placements, vec!["😀".to_owned()]);
        assert_eq!(job.text.matches(PLACEHOLDER).count(), 1);
    }

    #[test]
    fn an_editor_job_keeps_the_text_and_places_the_emoji() {
        let format =
            egui::TextFormat::simple(egui::FontId::proportional(14.0), egui::Color32::WHITE);
        let text = "hi 😊 and 👍🏽!";
        let (job, clusters) = editor_job(text, &format);
        assert_eq!(job.text, text, "the galley must mirror the buffer");
        assert_eq!(clusters.len(), 2);
        for (start, length, cluster) in &clusters {
            assert_eq!(
                text.chars().skip(*start).take(*length).collect::<String>(),
                *cluster
            );
        }
    }

    #[test]
    fn emoji_only_messages_are_counted() {
        assert_eq!(only_emoji("😂"), Some(1));
        assert_eq!(only_emoji("😂 🙏"), Some(2));
        assert_eq!(only_emoji("ok 😂"), None);
    }

    #[test]
    fn emoticons_convert_on_boundary_without_corrupting_unfinished_tokens() {
        let mut text = String::from("<3 ");
        let mut cursor = text.chars().count();
        assert!(convert_emoticons_on_boundary(&mut text, &mut cursor));
        assert_eq!(text, "❤️ ");
        assert_eq!(cursor, text.chars().count());

        let mut unfinished = String::from("<30 ");
        let mut cursor = unfinished.chars().count();
        assert!(!convert_emoticons_on_boundary(&mut unfinished, &mut cursor));
        assert_eq!(unfinished, "<30 ");

        let mut url = String::from("https://example.com ");
        let mut cursor = url.chars().count();
        assert!(!convert_emoticons_on_boundary(&mut url, &mut cursor));
        assert_eq!(url, "https://example.com ");

        let mut mid = String::from("hi ;-) there");
        let mut cursor = 7; // right after "hi ;-) "
        assert!(convert_emoticons_on_boundary(&mut mid, &mut cursor));
        assert_eq!(mid, "hi 😉 there");
        assert_eq!(cursor, 5);

        let mut trailing = String::from("thanks <3");
        assert!(convert_trailing_emoticons(&mut trailing));
        assert_eq!(trailing, "thanks ❤️");
    }
}
