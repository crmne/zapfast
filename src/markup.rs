//! WhatsApp message markup for egui.
//!
//! `*bold*`, `_italic_`, `~struck~`, `` `mono` ``, fenced blocks, `> `
//! quotes, `* ` lists, links, phone numbers, email addresses, and named
//! `@mentions`. An AI bot's replies also write links as `[label](address)`.
//! Emoji go through [`crate::emoji`].

use std::cell::RefCell;
use std::collections::HashSet;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use egui::epaint::text::ByteRangeExt;
use egui::text::{ByteIndex, LayoutJob, LayoutSection};
use egui::{Color32, FontId, Galley, Pos2, Stroke, TextFormat};
use fastframe_text::snap_to_pixels;

use crate::bidi;
use crate::emoji;
use crate::theme;

/// WhatsApp mention id and display name.
#[derive(Clone, Debug, PartialEq)]
pub struct Mention {
    pub user: String,
    pub name: String,
}

#[derive(Clone, Copy, Debug)]
pub struct Style {
    pub size: f32,
    pub color: Color32,
    pub secondary: Color32,
    pub link: Color32,
    pub mention: Color32,
}

/// Whose text it is, which decides the markup it is read with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Author {
    /// WhatsApp shows a person's `[label](address)` as it was typed.
    #[default]
    Person,
    /// An AI bot, whose `[label](address)` WhatsApp shows as a link.
    Bot,
}

/// Message text prepared for painting.
pub struct Text {
    pub galley: Arc<Galley>,
    placements: Vec<String>,
    /// Character ranges linked to web addresses.
    pub links: Vec<(Range<usize>, String)>,
    /// Character ranges linked to a person's mention token.
    pub mentions: Vec<(Range<usize>, String)>,
    /// Whether the message is emoji-only and should use a larger size.
    pub big: bool,
    accessible_text: String,
}

impl Text {
    /// Emoji sequences represented by placeholder glyphs.
    pub fn placements(&self) -> &[String] {
        &self.placements
    }

    /// Returns the link at a character index.
    pub fn link_at(&self, character: usize) -> Option<&str> {
        self.links
            .iter()
            .find(|(range, _)| range.contains(&character))
            .map(|(_, url)| url.as_str())
    }

    /// The link at a character index when the text there is not its address.
    pub fn named_link_at(&self, character: usize) -> Option<&str> {
        let (range, url) = self
            .links
            .iter()
            .find(|(range, _)| range.contains(&character))?;
        let shown = self.galley.text().chars();
        let shown = shown.skip(range.start).take(range.len());
        (!shown.eq(url.chars())).then_some(url)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Span {
    text: String,
    bold: bool,
    italic: bool,
    strike: bool,
    mono: bool,
    link: Option<String>,
    mention: Option<String>,
    /// Paints a quoted line's bar and indent.
    quote: bool,
    /// Markup itself, such as a `*` around bold: a draft shows it, a
    /// message leaves it out.
    marker: bool,
}

impl Span {
    fn marker(text: impl Into<String>) -> Self {
        Span {
            text: text.into(),
            marker: true,
            ..Default::default()
        }
    }
}

/// Lays text out within `max_width`.
pub fn layout(
    ui: &egui::Ui,
    text: &str,
    mentions: &[Mention],
    style: &Style,
    max_width: f32,
) -> Text {
    layout_by(ui, text, Author::Person, mentions, style, max_width)
}

/// Lays `author`'s text out within `max_width`.
pub fn layout_by(
    ui: &egui::Ui,
    text: &str,
    author: Author,
    mentions: &[Mention],
    style: &Style,
    max_width: f32,
) -> Text {
    let prepared = prepared(ui, text, author, mentions, style);
    let mut job = prepared.job.clone();
    job.wrap.max_width = max_width;
    // egui keeps the galley for a job it laid out last frame, and lays it out
    // again when its fonts change, so only the parse above is cached here.
    let galley = bidi::layout_job(ui, job);
    Text {
        galley,
        placements: prepared.placements.clone(),
        links: prepared.links.clone(),
        mentions: prepared.mentions.clone(),
        big: prepared.big,
        accessible_text: prepared.accessible_text.clone(),
    }
}

/// A message's text parsed into styled runs, before it is wrapped to a width.
struct Prepared {
    job: LayoutJob,
    placements: Vec<String>,
    links: Vec<(Range<usize>, String)>,
    mentions: Vec<(Range<usize>, String)>,
    big: bool,
    accessible_text: String,
}

/// Parsed texts kept between frames. Scrolling a chat of long messages spent
/// a third of each frame parsing markup, links and emoji it had parsed the
/// frame before.
#[derive(Default)]
struct Cache {
    entries: std::collections::HashMap<u64, (Arc<Prepared>, u64)>,
}

/// Parsed texts kept before the ones not drawn in the last two frames go.
const CACHE_ENTRIES: usize = 2048;

fn cache(ctx: &egui::Context) -> Arc<std::sync::Mutex<Cache>> {
    ctx.data_mut(|data| {
        data.get_temp_mut_or_default::<Arc<std::sync::Mutex<Cache>>>(egui::Id::unique(
            "zapfast-markup-cache",
        ))
        .clone()
    })
}

/// Drops every parsed text: the emoji placeholders were measured with the
/// fonts in place when they were parsed.
pub fn fonts_changed(ctx: &egui::Context) {
    cache(ctx)
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .entries
        .clear();
}

/// What a parse depends on: everything but the width it is wrapped to.
fn cache_key(
    ui: &egui::Ui,
    text: &str,
    author: Author,
    mentions: &[Mention],
    style: &Style,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    author.hash(&mut hasher);
    for mention in mentions {
        mention.user.hash(&mut hasher);
        mention.name.hash(&mut hasher);
    }
    mentions.len().hash(&mut hasher);
    style.size.to_bits().hash(&mut hasher);
    for color in [style.color, style.secondary, style.link, style.mention] {
        color.to_array().hash(&mut hasher);
    }
    ui.pixels_per_point().to_bits().hash(&mut hasher);
    hasher.finish()
}

fn prepared(
    ui: &egui::Ui,
    text: &str,
    author: Author,
    mentions: &[Mention],
    style: &Style,
) -> Arc<Prepared> {
    let key = cache_key(ui, text, author, mentions, style);
    let frame = ui.ctx().cumulative_frame_nr();
    let cache = cache(ui.ctx());
    if let Some((prepared, used)) = cache
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .entries
        .get_mut(&key)
    {
        *used = frame;
        return Arc::clone(prepared);
    }
    let prepared = Arc::new(prepare(ui, text, author, mentions, style));
    let mut cache = cache.lock().unwrap_or_else(|poison| poison.into_inner());
    if cache.entries.len() >= CACHE_ENTRIES {
        cache
            .entries
            .retain(|_, (_, used)| used.saturating_add(1) >= frame);
    }
    cache.entries.insert(key, (Arc::clone(&prepared), frame));
    prepared
}

fn prepare(
    ui: &egui::Ui,
    text: &str,
    author: Author,
    mentions: &[Mention],
    style: &Style,
) -> Prepared {
    let big = emoji::only_emoji(text).is_some_and(|count| count <= 3);
    let size = if big { style.size * 2.4 } else { style.size };
    let mut job = LayoutJob::default();
    let mut placements = Vec::new();
    let mut links = Vec::new();
    let mut mention_ranges = Vec::new();
    let mut characters = 0;
    for span in parse_by(text, author, mentions) {
        let font_id = if span.mono {
            FontId::monospace(size * 0.95)
        } else if span.bold || span.mention.is_some() {
            theme::bold(size)
        } else {
            theme::regular(size)
        };
        let color = if span.link.is_some() {
            style.link
        } else if span.mention.is_some() {
            style.mention
        } else if span.quote && span.text.starts_with('▎') {
            style.secondary
        } else {
            style.color
        };
        let format = TextFormat {
            font_id,
            color,
            italics: span.italic,
            underline: if span.link.is_some() {
                Stroke::new(1.0, style.link)
            } else {
                Stroke::NONE
            },
            strikethrough: if span.strike {
                Stroke::new(1.0, color)
            } else {
                Stroke::NONE
            },
            ..Default::default()
        };
        let before = characters;
        let after = before + emoji::append(ui, &mut job, &mut placements, &span.text, &format);
        if let Some(url) = span.link {
            links.push((before..after, url));
        }
        if let Some(user) = span.mention
            && user != crate::mentions::ALL_USER
        {
            mention_ranges.push((before..after, user));
        }
        characters = after;
    }
    if job.text.is_empty() {
        job.append(
            " ",
            0.0,
            TextFormat::simple(theme::regular(size), style.color),
        );
    }
    Prepared {
        job,
        placements,
        links,
        mentions: mention_ranges,
        big,
        accessible_text: plain_by(text, author, mentions),
    }
}

/// Paints laid-out text at `pos`.
pub fn paint(ui: &egui::Ui, text: &Text, pos: Pos2, fallback: Color32) {
    ui.painter().galley(pos, text.galley.clone(), fallback);
    emoji::paint(ui, &text.galley, pos, &text.placements);
}

/// Paints selectable text. The response must sense clicks and drags. Set
/// `visible` false for off-screen galleys kept only for selection state.
pub fn paint_selectable(
    ui: &egui::Ui,
    text: &Text,
    response: &egui::Response,
    pos: Pos2,
    fallback: Color32,
    visible: bool,
) {
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), &text.accessible_text)
    });
    // egui treats non-overlapping text bounds as separate columns. Incoming
    // and outgoing bubbles are one transcript even when both contain short
    // text. Give selection a shared column while keeping every glyph in its
    // original screen position; layout, hit targets, and link offsets stay put.
    let mut galley = (*text.galley).clone();
    let column = ui.clip_rect().x_range();
    // Both ends on whole physical pixels: egui rounds where it paints the
    // galley, not this shift, so a fractional offset left every glyph of a
    // bubble between pixels and blurred it (0.21 px at 133%).
    let ppp = ui.pixels_per_point();
    let pos = Pos2::new(snap_to_pixels(pos.x, ppp), pos.y);
    let offset = pos.x - snap_to_pixels(column.min, ppp);
    for row in &mut galley.rows {
        row.pos.x += offset;
    }
    galley.rect.min.x = 0.0;
    galley.rect.max.x = column.span();
    galley.mesh_bounds = galley.mesh_bounds.translate(egui::vec2(offset, 0.0));
    let selection_pos = Pos2::new(snap_to_pixels(column.min, ppp), pos.y);
    egui::text_selection::LabelSelectionState::label_text_selection(
        ui,
        response,
        selection_pos,
        Arc::new(galley),
        fallback,
        egui::Stroke::NONE,
    );
    if visible {
        emoji::paint(ui, &text.galley, pos, &text.placements);
    }
}

/// Paints `text` as [`paint_selectable`] does, but without letting it be
/// selected.
pub fn paint_unselectable(
    ui: &egui::Ui,
    text: &Text,
    response: &egui::Response,
    pos: Pos2,
    fallback: Color32,
    visible: bool,
) {
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), &text.accessible_text)
    });
    if visible {
        let pos = Pos2::new(snap_to_pixels(pos.x, ui.pixels_per_point()), pos.y);
        paint(ui, text, pos, fallback);
    }
}

/// The web addresses in `text`, each once, in reading order, found the way
/// a bubble underlines them. Mail addresses and phone numbers are left out:
/// they do not open in a browser.
pub fn links(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for span in parse(text, &[]) {
        if let Some(link) = span.link
            && !link.starts_with("mailto:")
            && !link.starts_with("tel:")
            && !found.contains(&link)
        {
            found.push(link);
        }
    }
    found
}

/// Where the web and mail addresses in `text` stand, in order, found the way
/// a bubble underlines them.
pub fn link_ranges(text: &str) -> Vec<Range<usize>> {
    let whole = Span {
        text: text.to_owned(),
        ..Default::default()
    };
    // Without mentions to name, the spans hold every character of the text.
    let mut end = 0;
    link_and_mention(whole, &[])
        .into_iter()
        .filter_map(|span| {
            let start = end;
            end += span.text.len();
            span.link.map(|_| start..end)
        })
        .collect()
}

/// The label and address of a bot's reply that is one named link and nothing
/// else, which the phone shows as a card.
pub fn lone_link(text: &str) -> Option<(String, String)> {
    // Asked in every frame. Most replies are told apart by their first
    // character, and one this long stays text, whose layout is kept.
    if text.len() > 4096 || !text.trim_start().starts_with('[') {
        return None;
    }
    let text = without_repeated_links(text);
    let text = text.trim();
    if text.contains('\n') {
        return None;
    }
    let link = named_links(text).pop()?;
    if link.range != (0..text.len()) || link.is_bare() {
        return None;
    }
    Some((plain(link.label, &[]), link.url.to_owned()))
}

/// Plain text with resolved mentions, used in previews.
pub fn plain(text: &str, mentions: &[Mention]) -> String {
    plain_by(text, Author::Person, mentions)
}

/// `author`'s text as [`plain`] gives a person's.
pub fn plain_by(text: &str, author: Author, mentions: &[Mention]) -> String {
    parse_by(text, author, mentions)
        .into_iter()
        .map(|span| span.text)
        .collect()
}

/// `text` as it was written, its marks (`*bold*`, `- item`) kept and only
/// its mentions named: what a copied message pastes with its formatting.
pub fn source(text: &str, mentions: &[Mention]) -> String {
    if mentions.is_empty() {
        return text.to_owned();
    }
    let whole = Span {
        text: text.to_owned(),
        ..Default::default()
    };
    link_and_mention(whole, mentions)
        .into_iter()
        .map(|span| span.text)
        .collect()
}

/// Replaces mention ids with names without parsing other markup.
pub fn name_mentions(text: &str, mentions: &[Mention]) -> String {
    if mentions.is_empty() {
        return text.to_owned();
    }
    plain(text, mentions)
}

// Characters the scans have read. The tests count them, to keep the work
// per character of a message fixed (#1177).
#[cfg(test)]
thread_local! {
    static READS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Counts what a scan read.
#[inline]
fn tally(read: usize) {
    #[cfg(test)]
    READS.with(|reads| reads.set(reads.get() + read as u64));
    let _ = read;
}

/// How a stretch of a draft looks while it is typed.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Look {
    marker: bool,
    bold: bool,
    italic: bool,
    strike: bool,
    mono: bool,
}

/// Shows a draft's markup in its editor layout while it is typed: bold,
/// italic, strikethrough and monospace (in `mono`) as a sent message shows
/// them, with the markers kept in place in `markers`. Every character keeps
/// its place, so carets and selections still match the buffer. Emoji, which
/// the editor paints over transparent glyphs, are left whole.
pub fn style_draft(job: &mut LayoutJob, markers: Color32, mono: &FontId) {
    type Looks = Rc<[(Range<usize>, Look)]>;
    thread_local! {
        // The composer lays its draft out several times a frame and again on
        // every repaint, so each draft is parsed once.
        static LAST: RefCell<(String, Looks)> = RefCell::default();
    }
    let looks = LAST.with_borrow_mut(|(text, looks)| {
        if *text != job.text {
            *looks = draft_looks(&job.text).into();
            text.clone_from(&job.text);
        }
        Rc::clone(looks)
    });
    if looks.is_empty() {
        return;
    }
    let old = std::mem::take(&mut job.sections);
    let mut sections = Vec::with_capacity(old.len() + 2 * looks.len());
    let mut next = 0;
    for section in old {
        let Range { start, end } = section.byte_range.as_usize();
        while looks.get(next).is_some_and(|(range, _)| range.end <= start) {
            next += 1;
        }
        // Splitting an emoji would shape its parts apart.
        if section.format.color == Color32::TRANSPARENT {
            sections.push(section);
            continue;
        }
        let piece = |range: Range<usize>, format: TextFormat| LayoutSection {
            leading_space: if range.start == start {
                section.leading_space
            } else {
                0.0
            },
            wrap_indent: section.wrap_indent,
            byte_range: ByteIndex(range.start)..ByteIndex(range.end),
            format,
        };
        let mut at = start;
        for (range, look) in &looks[next..] {
            if range.start >= end {
                break;
            }
            if range.start > at {
                sections.push(piece(at..range.start, section.format.clone()));
                at = range.start;
            }
            let stop = range.end.min(end);
            sections.push(piece(
                at..stop,
                draft_format(&section.format, *look, markers, mono),
            ));
            at = stop;
        }
        if at < end {
            sections.push(piece(at..end, section.format.clone()));
        }
    }
    job.sections = sections;
}

/// The byte ranges of a draft that do not look like plain text.
fn draft_looks(text: &str) -> Vec<(Range<usize>, Look)> {
    let mut looks = Vec::new();
    let mut at = 0;
    for span in draft(text) {
        let end = at + span.text.len();
        let look = Look {
            marker: span.marker,
            bold: span.bold,
            italic: span.italic,
            strike: span.strike,
            mono: span.mono,
        };
        if end > at && look != Look::default() {
            looks.push((at..end, look));
        }
        at = end;
    }
    debug_assert_eq!(at, text.len(), "a draft's spans cover its text");
    if at != text.len() {
        looks.clear();
    }
    looks
}

fn draft_format(base: &TextFormat, look: Look, markers: Color32, mono: &FontId) -> TextFormat {
    let mut format = base.clone();
    if look.marker {
        format.color = markers;
    } else if look.mono {
        format.font_id = mono.clone();
    } else if look.bold {
        format.font_id = theme::bold(format.font_id.size);
    }
    format.italics |= look.italic;
    if look.strike {
        format.strikethrough = Stroke::new(1.0, format.color);
    }
    format
}

fn parse(text: &str, mentions: &[Mention]) -> Vec<Span> {
    parse_by(text, Author::Person, mentions)
}

fn parse_by(text: &str, author: Author, mentions: &[Mention]) -> Vec<Span> {
    match author {
        Author::Person => spans(text, author, mentions, false),
        Author::Bot => spans(&without_repeated_links(text), author, mentions, false),
    }
}

/// A draft as typed: its spans hold every character of `text`, markers
/// included, and quote and list markers stay as they were typed.
fn draft(text: &str) -> Vec<Span> {
    spans(text, Author::Person, &[], true)
}

fn spans(text: &str, author: Author, mentions: &[Mention], typed: bool) -> Vec<Span> {
    let mut spans = Vec::new();
    let mut in_block = false;
    let mut first = true;
    for line in text.split('\n') {
        if !first {
            spans.push(Span {
                text: "\n".to_owned(),
                ..Default::default()
            });
        }
        first = false;
        let trimmed = line.trim_end();
        // A standalone ``` toggles a block. Inline ``` is handled below.
        if trimmed.trim() == "```" {
            in_block = !in_block;
            if typed {
                spans.push(Span::marker(line));
            }
            continue;
        }
        if in_block {
            spans.push(Span {
                text: line.to_owned(),
                mono: true,
                ..Default::default()
            });
            continue;
        }
        let mut quote = false;
        let mut content = line;
        if let Some(rest) = content.strip_prefix("> ") {
            quote = true;
            content = rest;
            spans.push(Span {
                text: if typed { "> " } else { "▎ " }.to_owned(),
                quote: true,
                marker: typed,
                ..Default::default()
            });
        }
        let indent = content.len() - content.trim_start().len();
        let body = &content[indent..];
        let bullet = ["* ", "- ", "• ", "◦ "]
            .into_iter()
            .find_map(|marker| body.strip_prefix(marker));
        if let Some(rest) = bullet {
            spans.push(Span {
                text: if typed {
                    content[..content.len() - rest.len()].to_owned()
                } else {
                    format!("{}•  ", &content[..indent])
                },
                quote,
                ..Default::default()
            });
            content = rest;
        }
        let named = match author {
            Author::Person => Vec::new(),
            Author::Bot => named_links(content),
        };
        for mut span in inline(content, &named) {
            span.quote = quote;
            if span.marker && !typed {
                continue;
            }
            if typed || span.mono || span.link.is_some() {
                spans.push(span);
            } else {
                spans.extend(link_and_mention(span, mentions));
            }
        }
    }
    spans
}

/// A link written as `[label](address)`, the way AI bots write them.
#[derive(Debug, PartialEq)]
struct NamedLink<'t> {
    /// The bytes it takes, brackets included.
    range: Range<usize>,
    label: &'t str,
    url: &'t str,
}

impl NamedLink<'_> {
    /// Whether its label is only its address again.
    fn is_bare(&self) -> bool {
        self.label == self.url
    }
}

/// The `[label](address)` links in `line`, in order. Only web addresses
/// count, and a label that names another site than the address is left as it
/// was written: hiding where such a link leads would mislead the reader.
fn named_links(line: &str) -> Vec<NamedLink<'_>> {
    let bytes = line.as_bytes();
    let mut found = Vec::new();
    // Brackets still open: a label may hold a pair of its own, as in `[[1]]`.
    let mut open = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'[' => open.push(i),
            b']' => {
                if let Some(start) = open.pop()
                    && bytes.get(i + 1) == Some(&b'(')
                    && let Some(end) = named_address_end(line, i + 2)
                {
                    let label = line[start + 1..i].trim();
                    let url = &line[i + 2..end];
                    if names_its_address(label, url) {
                        found.push(NamedLink {
                            range: start..end + 1,
                            label,
                            url,
                        });
                    }
                    // A label turned down is not read again inside a longer
                    // one, so many of them cost no more than their length.
                    open.clear();
                    i = end + 1;
                    continue;
                }
            }
            _ => {}
        }
        i += 1;
    }
    found
}

/// Where the bracket after the web address at `at` closes. The address may
/// hold brackets in pairs, but no spaces. It stops at the next link's `](`, so
/// a line of links that never close is not read again from each of them.
fn named_address_end(line: &str, at: usize) -> Option<usize> {
    let address = &line[at..];
    let starts = |scheme: &str| {
        address
            .get(..scheme.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(scheme))
    };
    if !starts("https://") && !starts("http://") {
        return None;
    }
    let mut depth = 0_usize;
    for (offset, c) in address.char_indices() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => return Some(at + offset),
            ')' => depth -= 1,
            ']' if address[offset + 1..].starts_with('(') => return None,
            c if c.is_whitespace() => return None,
            _ => {}
        }
    }
    None
}

/// Whether `label` can stand for `url`: it says something, and any address it
/// shows, whatever its marks, is on the site the link opens. An address with a
/// user in it, as `https://bank.com@other.org`, passes for another site by
/// itself.
fn names_its_address(label: &str, url: &str) -> bool {
    let host = |address: &str| {
        let address = reqwest::Url::parse(&crate::safety::preview_url(address)?).ok()?;
        if !address.username().is_empty() || address.password().is_some() {
            return None;
        }
        address.host_str().map(str::to_owned)
    };
    let Some(site) = host(url) else {
        return false;
    };
    if label == url {
        return true;
    }
    // The label as it is read, its characters mapped as a browser maps those
    // of a host: `example．com` is `example.com`. Marks, code, quotes, or
    // invisible characters at an address must not keep it from being seen.
    let shown = plain(label, &[]);
    let shown = shown
        .chars()
        .filter(|&c| !crate::safety::disguises(c) && !matches!(c, '\u{200C}' | '\u{200D}'));
    let shown: String = icu_normalizer::uts46::Uts46MapperBorrowed::new()
        .map_normalize(shown)
        .collect();
    let in_address = |c: char| c.is_alphanumeric() || "-._~%:/@?#".contains(c);
    !shown.trim().is_empty()
        // An IPv6 host, whose brackets would split it below.
        && !shown.contains("://[")
        && shown
            .split(|c| !in_address(c))
            .map(|word| word.trim_matches(|c: char| !c.is_alphanumeric()))
            .flat_map(|word| {
                let word = Span {
                    text: word.to_owned(),
                    ..Default::default()
                };
                link_and_mention(word, &[])
            })
            .filter_map(|span| span.link)
            .filter(|link| !link.starts_with("tel:"))
            .all(|link| {
                // A mail address names the site after its `@`.
                let address = match link.strip_prefix("mailto:") {
                    Some(mail) => mail.rsplit('@').next().unwrap_or(mail),
                    None => &link,
                };
                host(address).as_ref() == Some(&site)
            })
}

/// A bot's text without the lines that only repeat, as `[address](address)`, a
/// link named above them: the phone shows such a link once.
fn without_repeated_links(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains("](") {
        return text.into();
    }
    let mut kept: Vec<&str> = Vec::new();
    let mut named: HashSet<String> = HashSet::new();
    let mut in_block = false;
    let mut dropped = false;
    for line in text.split('\n') {
        if line.trim() == "```" {
            in_block = !in_block;
        } else if !in_block {
            let content = line.trim();
            let links = named_links(content);
            if let [link] = links.as_slice()
                && link.is_bare()
                && link.range == (0..content.len())
                && named.contains(link.url)
            {
                while kept.last().is_some_and(|line| line.trim().is_empty()) {
                    kept.pop();
                }
                dropped = true;
                continue;
            }
            // Only links that open: one inside code is just text.
            if !links.is_empty() {
                named.extend(
                    inline(content, &links)
                        .into_iter()
                        .filter_map(|span| span.link),
                );
            }
        }
        kept.push(line);
    }
    if dropped {
        kept.join("\n").into()
    } else {
        text.into()
    }
}

/// Inline markers within one line, and the `named` links in it.
fn inline(line: &str, named: &[NamedLink<'_>]) -> Vec<Span> {
    let chars: Vec<char> = line.chars().collect();
    let mut spans = Vec::new();
    let mut run = String::new();
    // bold, italic, strike
    let mut flags = [false; 3];
    let flush = |run: &mut String, spans: &mut Vec<Span>, flags: [bool; 3]| {
        if !run.is_empty() {
            spans.push(Span {
                text: std::mem::take(run),
                bold: flags[0],
                italic: flags[1],
                strike: flags[2],
                ..Default::default()
            });
        }
    };
    let mut literal = in_links(line);
    // Character ranges, as this scan counts them.
    let mut at = (0, 0);
    let mut named = named
        .iter()
        .map(|link| {
            let mut character = |byte: usize| {
                at = (byte, at.1 + line[at.0..byte].chars().count());
                at.1
            };
            let range = character(link.range.start)..character(link.range.end);
            // Markers inside a link neither open nor close outside it.
            literal[range.clone()].fill(true);
            (range, link)
        })
        .collect::<Vec<_>>()
        .into_iter()
        .peekable();
    let last_closer = last_closers(&chars, &literal);
    let mut i = 0;
    let triple = |at: usize| {
        at + 2 < chars.len() && chars[at] == '`' && chars[at + 1] == '`' && chars[at + 2] == '`'
    };
    while i < chars.len() {
        let c = chars[i];
        // Links inside monospace were stepped over with it.
        while named.next_if(|(range, _)| range.start < i).is_some() {}
        if let Some((range, link)) = named.next_if(|(range, _)| range.start == i) {
            flush(&mut run, &mut spans, flags);
            for mut span in inline(link.label, &[]) {
                if span.marker {
                    continue;
                }
                span.bold |= flags[0];
                span.italic |= flags[1];
                span.strike |= flags[2];
                span.link = Some(link.url.to_owned());
                spans.push(span);
            }
            i = range.end;
            continue;
        }
        // WhatsApp inline monospace: ```text```.
        if triple(i)
            && let Some(close) = (i + 3..chars.len()).find(|&at| triple(at))
            && close > i + 3
        {
            flush(&mut run, &mut spans, flags);
            spans.push(Span::marker("```"));
            spans.push(Span {
                text: chars[i + 3..close].iter().collect(),
                mono: true,
                ..Default::default()
            });
            spans.push(Span::marker("```"));
            i = close + 3;
            continue;
        }
        if c == '`'
            && let Some(close) = chars[i + 1..].iter().position(|c| *c == '`')
        {
            let close = i + 1 + close;
            if close > i + 1 {
                flush(&mut run, &mut spans, flags);
                spans.push(Span::marker("`"));
                spans.push(Span {
                    text: chars[i + 1..close].iter().collect(),
                    mono: true,
                    ..Default::default()
                });
                spans.push(Span::marker("`"));
                i = close + 1;
                continue;
            }
        }
        if matches!(c, '*' | '_' | '~') && !literal[i] {
            let index = match c {
                '*' => 0,
                '_' => 1,
                _ => 2,
            };
            if flags[index] {
                if is_closer(&chars, i) {
                    flush(&mut run, &mut spans, flags);
                    spans.push(Span::marker(c));
                    flags[index] = false;
                    i += 1;
                    continue;
                }
            } else if is_opener(&chars, i) && last_closer[index].is_some_and(|close| close > i) {
                flush(&mut run, &mut spans, flags);
                spans.push(Span::marker(c));
                flags[index] = true;
                i += 1;
                continue;
            }
        }
        run.push(c);
        i += 1;
    }
    flush(&mut run, &mut spans, flags);
    spans
}

/// Where `*`, `_` and `~` last close in the line, in that order. An opener
/// has a closer after it exactly when that one lies past it; searching ahead
/// from every opener took quadratic time on a long line of openers that never
/// close (#1177). Markers inside a web address (`literal`) close nothing.
fn last_closers(chars: &[char], literal: &[bool]) -> [Option<usize>; 3] {
    ['*', '_', '~'].map(|marker| {
        (0..chars.len()).rfind(|&j| chars[j] == marker && !literal[j] && is_closer(chars, j))
    })
}

/// Which characters of `line` belong to a web address, so the markers in
/// `https://example.com/test~~/token~/` stay part of it (#810). Only words
/// holding a marker are looked at, each from its first letter or digit and
/// from its `http`, so a long line stays linear.
fn in_links(line: &str) -> Vec<bool> {
    let mut literal = Vec::with_capacity(line.len());
    let mut word_start = None;
    let mark = |literal: &mut Vec<bool>, start: usize, end: usize| {
        let word = &line[start..end];
        literal.extend(std::iter::repeat_n(false, word.chars().count()));
        if !word.contains(['*', '_', '~']) {
            return;
        }
        let first = word.find(|c: char| c.is_ascii_alphanumeric());
        let http = word.to_ascii_lowercase().find("http");
        let base = literal.len() - word.chars().count();
        // A scan of this word, its two candidates coming in order.
        let mut scan = LinkScan::default();
        let mut covered = 0;
        for offset in [first, http].into_iter().flatten() {
            if offset < covered {
                continue;
            }
            let before = word[..offset].chars().next_back();
            if before.is_some_and(char::is_alphanumeric) {
                continue;
            }
            if let Some((end, _)) = scan.link_at(word, offset) {
                let from = base + word[..offset].chars().count();
                let to = base + word[..end].chars().count();
                literal[from..to].fill(true);
                covered = end;
            }
        }
    };
    for (at, c) in line.char_indices() {
        if c.is_whitespace() {
            if let Some(start) = word_start.take() {
                mark(&mut literal, start, at);
            }
            literal.push(false);
        } else if word_start.is_none() {
            word_start = Some(at);
        }
    }
    if let Some(start) = word_start {
        mark(&mut literal, start, line.len());
    }
    literal
}

fn is_opener(chars: &[char], i: usize) -> bool {
    let before_ok = i == 0 || !chars[i - 1].is_alphanumeric();
    let after_ok = chars
        .get(i + 1)
        .is_some_and(|next| !next.is_whitespace() && *next != chars[i]);
    before_ok && after_ok
}

fn is_closer(chars: &[char], i: usize) -> bool {
    let before_ok = i > 0 && !chars[i - 1].is_whitespace() && chars[i - 1] != chars[i];
    let after_ok = chars.get(i + 1).is_none_or(|next| !next.is_alphanumeric());
    before_ok && after_ok
}

/// Splits a plain span around web addresses and mentions.
fn link_and_mention(span: Span, mentions: &[Mention]) -> Vec<Span> {
    let mut out = Vec::new();
    let text = span.text.as_str();
    let mut plain_start = 0;
    let mut i = 0;
    let bytes = text.as_bytes();
    let mut scan = LinkScan::default();
    // A number's run is probed once. A probe that finds no number in it has
    // said so for each of its later digits too: they end where it ended, with
    // fewer digits, or with the same character after them that made it no
    // number. An oversized number that ends in `@` is not stepped over, since
    // the mail address in it is looked for from each of its digits.
    let mut number_read_until = 0;
    while i < text.len() {
        if !text.is_char_boundary(i) {
            i += 1;
            continue;
        }
        let at_boundary = i == 0
            || !text[..i]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric());
        if at_boundary {
            if bytes[i].is_ascii_digit() || matches!(bytes[i], b'+' | b'(') {
                // A date is stepped over, wherever in a number's run it starts.
                if let Some(end) = date_end(text, i) {
                    i = end;
                    continue;
                }
                if i >= number_read_until {
                    let (end, digits, valid) = phone_at(text, i);
                    if valid {
                        push_plain(&mut out, &span, &text[plain_start..i]);
                        out.push(Span {
                            text: text[i..end].to_owned(),
                            link: Some(format!("tel:{digits}")),
                            bold: span.bold,
                            italic: span.italic,
                            strike: span.strike,
                            quote: span.quote,
                            ..Default::default()
                        });
                        plain_start = end;
                        i = end;
                        continue;
                    }
                    // A run of brackets and dashes with no number in it is
                    // stepped over: reading it again from each bracket would cost
                    // the rest of the line.
                    if digits.is_empty() {
                        i = end.max(i + 1);
                        continue;
                    }
                    // Don't retry a suffix of an oversized number as a new link.
                    // Let the email parser inspect the whole token when it ends in @.
                    if digits.len() > 15 && !text[end..].starts_with('@') {
                        i = end;
                        continue;
                    }
                    // Not a number: its run is not probed again.
                    number_read_until = end;
                    // The brackets and spaces before its digits would each read
                    // the same number again, and none of them starts a link.
                    if bytes[i] == b'('
                        && end > i
                        && let Some(digits_at) = text[i + 1..end]
                            .bytes()
                            .position(|byte| byte.is_ascii_digit())
                    {
                        i += 1 + digits_at;
                        continue;
                    }
                }
            }
            if bytes[i] == b'@'
                && let Some((end, mention)) = mention_at(text, i, mentions)
            {
                push_plain(&mut out, &span, &text[plain_start..i]);
                out.push(Span {
                    text: format!("@{}", mention.name),
                    mention: Some(mention.user.clone()),
                    quote: span.quote,
                    ..Default::default()
                });
                plain_start = end;
                i = end;
                continue;
            }
            // Links start with a letter or digit. Skip punctuation runs.
            if bytes[i].is_ascii_alphanumeric()
                && let Some((end, url)) = scan.link_at(text, i)
            {
                push_plain(&mut out, &span, &text[plain_start..i]);
                out.push(Span {
                    text: text[i..end].to_owned(),
                    link: Some(url),
                    bold: span.bold,
                    italic: span.italic,
                    strike: span.strike,
                    quote: span.quote,
                    ..Default::default()
                });
                plain_start = end;
                i = end;
                continue;
            }
        }
        i += 1;
    }
    push_plain(&mut out, &span, &text[plain_start..]);
    out
}

/// Where an ISO date that starts at `at` ends, as `2026-10-01` or
/// `(2026-10-01)`: the token after it may be a time or a separate phone
/// number.
fn date_end(text: &str, at: usize) -> Option<usize> {
    let date_at = at + usize::from(text[at..].starts_with('('));
    let date = text.as_bytes().get(date_at..date_at + 10)?;
    (date[4] == b'-'
        && date[7] == b'-'
        && date[..4].iter().all(u8::is_ascii_digit)
        && date[5..7].iter().all(u8::is_ascii_digit)
        && date[8..].iter().all(u8::is_ascii_digit))
    .then_some(date_at + 10)
}

/// Finds a phone candidate with optional spaces, hyphens, and parentheses.
/// Dots are excluded so formatted tax IDs such as XXX.XXX.XXX-XX stay plain.
/// The validity flag lets the caller skip an oversized number as one token.
/// Without digits the end is where the run of brackets, dashes and spaces
/// from `at` ends, so the caller can step over it instead of reading it
/// again from each bracket in it.
fn phone_at(text: &str, at: usize) -> (usize, String, bool) {
    if let Some(end) = date_end(text, at) {
        return (end, String::new(), false);
    }
    let mut end = at;
    let mut digits = String::new();
    for (offset, c) in text[at..].char_indices() {
        if c.is_ascii_digit() {
            digits.push(c);
        } else if matches!(c, '+' | ' ' | '-' | '(' | ')') {
            if c == '+' && offset != 0 {
                break;
            }
        } else {
            break;
        }
        end = at + offset + c.len_utf8();
    }
    let run_end = end;
    tally(end - at);
    while end > at && text[..end].ends_with([' ', '-', '(']) {
        end -= text[..end].chars().next_back().map_or(0, char::len_utf8);
    }
    let following = text[end..].chars().next();
    let valid = digits.len() >= 7
        && digits.len() <= 15
        && following.is_none_or(|c| !c.is_ascii_alphanumeric() && c != '@');
    (
        if digits.is_empty() { run_end } else { end },
        if text[at..].starts_with('+') {
            format!("+{digits}")
        } else {
            digits
        },
        valid,
    )
}

fn push_plain(out: &mut Vec<Span>, template: &Span, text: &str) {
    if !text.is_empty() {
        out.push(Span {
            text: text.to_owned(),
            link: None,
            mention: None,
            ..template.clone()
        });
    }
}

fn mention_at<'m>(text: &str, at: usize, mentions: &'m [Mention]) -> Option<(usize, &'m Mention)> {
    if let Some(end) = crate::mentions::everyone_token_end(text, at)
        && let Some(mention) = mentions
            .iter()
            .find(|mention| mention.user == crate::mentions::ALL_USER)
    {
        return Some((end, mention));
    }
    let rest = &text[at + 1..];
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    tally(digits.len());
    if digits.len() < 5 {
        return None;
    }
    let mention = mentions.iter().find(|mention| mention.user == digits)?;
    Some((at + 1 + digits.len(), mention))
}

/// What [`link_and_mention`] has read of the text so far. Its candidates
/// come in order, and what one has read holds for those after it, so a long
/// token is read once rather than again from each of its letters (#1177).
#[derive(Default)]
struct LinkScan {
    tokens: Tokens,
    /// The last search for `@`, and for `/`: where it started and what it
    /// found from there on.
    at_sign: Option<(usize, Option<usize>)>,
    slash: Option<(usize, Option<usize>)>,
    /// Whether the address after a `@` is a host, asked once for the `@`,
    /// the token's end and the answer.
    host: Option<(usize, usize, bool)>,
    /// Where the address after a `@` ceases to be a host's characters,
    /// asked once for the `@`.
    host_stop: Option<(usize, usize)>,
    /// Whether the name before a port is a host, asked once for the `@`:
    /// every candidate that runs past the port has the same name.
    host_name: Option<(usize, usize, bool)>,
    /// Nothing that starts before this position is a host.
    not_a_host_before: usize,
}

impl LinkScan {
    /// A mail address or a site at `at`, a letter or digit, as a scan from
    /// `at` alone would read it.
    fn link_at(&mut self, text: &str, at: usize) -> Option<(usize, String)> {
        let end = self.tokens.stripped_end(text, at);
        let token = &text[at..end];
        if token.len() < 4 {
            return None;
        }
        let starts = |scheme: &str| {
            token
                .get(..scheme.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(scheme))
        };
        if starts("http://") || starts("https://") {
            return (token.len() > 8).then(|| (end, token.to_owned()));
        }
        if starts("www.") {
            return Some((end, format!("https://{token}")));
        }
        if starts("mailto:") {
            return Some((end, token.to_owned()));
        }
        // A mail address: its user is what stands before the first `@` of
        // the token, and cannot contain a `/`.
        let at_sign = next_byte(text, at, b'@', &mut self.at_sign).filter(|at_sign| *at_sign < end);
        let slash = next_byte(text, at, b'/', &mut self.slash);
        if let Some(at_sign) = at_sign
            && slash.is_none_or(|slash| slash > at_sign)
            && self.host_is(text, at_sign + 1, end)
        {
            return Some((end, format!("mailto:{token}")));
        }
        // A host without its scheme, up to a `/`.
        if at >= self.not_a_host_before {
            let host_end = slash.filter(|slash| *slash < end).unwrap_or(end);
            match host_from(text, at, host_end) {
                Ok(()) => return Some((end, format!("https://{token}"))),
                Err(until) => self.not_a_host_before = self.not_a_host_before.max(until),
            }
        }
        None
    }

    /// Whether `text[from..end]` is a host, asked once for each `@`: every
    /// candidate before the same `@` has the same address after it. Where
    /// that address ceases to be a host's characters is asked once for the
    /// `@` too, whatever end each candidate's token has: candidates inside
    /// one another's brackets end at different places, and one with such a
    /// character in it is answered without being read. Where that character
    /// is the colon of a port, the name before it is judged once for the `@`.
    fn host_is(&mut self, text: &str, from: usize, end: usize) -> bool {
        if let Some((asked_from, asked_end, is_host)) = self.host
            && asked_from == from
            && asked_end == end
        {
            return is_host;
        }
        let stop = match self.host_stop {
            Some((asked_from, stop)) if asked_from == from => stop,
            _ => {
                let stop = host_stops_at(text, from);
                self.host_stop = Some((from, stop));
                stop
            }
        };
        let is_host = if stop < end {
            // A character that is not a host's ends the address there. The
            // colon of a port ends only the name, which may still be a host.
            text.as_bytes()[stop] == b':' && self.host_name_is(text, from, stop)
        } else {
            host_from(text, from, end).is_ok()
        };
        self.host = Some((from, end, is_host));
        is_host
    }

    /// Whether `text[from..colon]`, a name that ends at its port, is a host,
    /// asked once for the `@` it follows: every candidate that runs past the
    /// port has the same name, and reading it again for each of them is what
    /// the candidates inside one another's brackets used to do.
    fn host_name_is(&mut self, text: &str, from: usize, colon: usize) -> bool {
        if let Some((asked_from, asked_colon, is_host)) = self.host_name
            && asked_from == from
            && asked_colon == colon
        {
            return is_host;
        }
        let is_host = host_from(text, from, colon).is_ok();
        self.host_name = Some((from, colon, is_host));
        is_host
    }
}

/// The next `byte` at or after `at`. `last` is where the search before this
/// one started and what it found, which still holds from there on.
fn next_byte(
    text: &str,
    at: usize,
    byte: u8,
    last: &mut Option<(usize, Option<usize>)>,
) -> Option<usize> {
    if last.is_none_or(|(from, found)| at < from || found.is_some_and(|found| found < at)) {
        let found = text.as_bytes()[at..]
            .iter()
            .position(|found| *found == byte)
            .map(|found| found + at);
        tally(found.unwrap_or(text.len()) - at);
        *last = Some((at, found));
    }
    last.as_ref().and_then(|(_, found)| *found)
}

/// Whether `text[start..end]` is a host, as [`is_domain`] says of it. When
/// it is not, the error is a position up to which nothing that starts
/// earlier is a host either: everything the scan found wrong comes before
/// it, and is wrong for a host that starts earlier too, so the candidates in
/// between need not be read (#1177). That holds when `start` is a letter or
/// a digit.
fn host_from(text: &str, start: usize, end: usize) -> Result<(), usize> {
    let bytes = text.as_bytes();
    if start == end {
        return Err(start + 1);
    }
    // The name ends at a port, where `is_domain` cuts the host. The colon is
    // looked for among the name's own characters, not ahead of them: looked
    // for first, every candidate read to the end of its token before the
    // first character that is not a host's turned it away (#1177).
    let mut at = start;
    while at < end {
        match bytes[at] {
            b':' => break,
            // The label that ends here may not end with `-`, and the next
            // one may not be empty or start with one.
            b'.' => {
                if at + 1 < end && matches!(bytes[at + 1], b'.' | b'-') {
                    tally(at + 2 - start);
                    return Err(at + 2);
                }
                if at > start && bytes[at - 1] == b'-' {
                    tally(at + 1 - start);
                    return Err(at + 1);
                }
            }
            b'-' if at == start => {
                tally(1);
                return Err(start + 1);
            }
            byte if byte.is_ascii_alphanumeric() || byte == b'-' => {}
            _ => {
                tally(at + 1 - start);
                return Err(at + 1);
            }
        }
        at += 1;
    }
    let name = at;
    // Read once here and again by `is_domain`.
    tally(2 * (name - start));
    // `is_domain` cuts a host at its port: the name alone is the same
    // question, without reading what follows the port.
    if is_domain(&text[start..name]) {
        Ok(())
    } else if bytes[start].is_ascii_alphanumeric() {
        Err(name)
    } else {
        Err(start + 1)
    }
}

/// The first character at or after `from` that is not a host's, where an
/// address that starts there ceases to be a host's characters, or the end
/// of the text.
fn host_stops_at(text: &str, from: usize) -> usize {
    let stop = text.as_bytes()[from..]
        .iter()
        .position(|byte| !(byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.')))
        .map_or(text.len(), |stop| from + stop);
    tally(stop - from);
    stop
}

/// The token of the last candidate: from where to where it was read, and
/// where the token starting at each byte of it ends, which differs inside
/// its brackets.
#[derive(Default)]
struct Tokens {
    from: usize,
    end: usize,
    read: bool,
    /// `None` while no bracket closes inside the range: then every token in
    /// it ends where the range does.
    ends: Option<Vec<u32>>,
    /// Each end a token in the range can have, in order, and the same
    /// without the punctuation that closes a sentence.
    stripped: Vec<(usize, usize)>,
    closers: Vec<usize>,
}

impl Tokens {
    /// Where the token starting at `at` ends, without its closing punctuation.
    fn stripped_end(&mut self, text: &str, at: usize) -> usize {
        if !self.read || at < self.from || at >= self.end {
            self.read_token(text, at);
        }
        let end = match &self.ends {
            Some(ends) => ends[at - self.from] as usize,
            None => self.end,
        };
        let found = self
            .stripped
            .binary_search_by_key(&end, |&(raw, _)| raw)
            .expect("each end of the range is listed");
        self.stripped[found].1
    }

    /// Reads the token from `at` to its end, as a scan from `at` alone
    /// would, and notes where the tokens starting inside it end.
    fn read_token(&mut self, text: &str, at: usize) {
        // Brackets opened inside the address belong to it, as in
        // `https://en.wikipedia.org/wiki/Rust_(programming_language)`; a closing
        // one without its opener closes the text around it: `(see example.com)`.
        let (mut parens, mut squares) = (0usize, 0usize);
        self.closers.clear();
        let mut end = text.len();
        for (offset, c) in text[at..].char_indices() {
            let depth = match c {
                '(' | ')' => &mut parens,
                '[' | ']' => &mut squares,
                _ => {
                    if c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | '{' | '}') {
                        end = at + offset;
                        break;
                    }
                    continue;
                }
            };
            if matches!(c, '(' | '[') {
                *depth += 1;
            } else if *depth > 0 {
                *depth -= 1;
                self.closers.push(at + offset);
            } else {
                end = at + offset;
                break;
            }
        }
        tally(end - at);
        self.from = at;
        self.end = end;
        self.read = true;
        if self.closers.is_empty() {
            self.ends = None;
        } else {
            // A token starting inside a pair of brackets ends at the bracket
            // that closes it, each kind of bracket counted as the scan above
            // counts it.
            let ends = self.ends.get_or_insert_with(Vec::new);
            ends.clear();
            ends.resize(end - at, end as u32);
            for (open, close) in [(b'(', b')'), (b'[', b']')] {
                let (mut enclosing, mut outer) = (end, Vec::new());
                for position in (at..end).rev() {
                    match text.as_bytes()[position] {
                        byte if byte == close => {
                            outer.push(enclosing);
                            enclosing = position;
                        }
                        byte if byte == open => enclosing = outer.pop().unwrap_or(enclosing),
                        _ => {}
                    }
                    ends[position - at] = ends[position - at].min(enclosing as u32);
                }
                tally(end - at);
            }
        }
        self.stripped.clear();
        for raw in self.closers.iter().copied().chain([end]) {
            let mut stripped = raw;
            while stripped > at
                && matches!(
                    text.as_bytes()[stripped - 1],
                    b'.' | b',' | b';' | b':' | b'!' | b'?' | b'*' | b'_' | b'~'
                )
            {
                stripped -= 1;
            }
            self.stripped.push((raw, stripped));
            tally(raw - stripped);
        }
    }
}

/// Whether a token is a hostname without a scheme.
fn is_domain(host: &str) -> bool {
    let host = host.split_once(':').map_or(host, |(name, _)| name);
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 || labels.iter().any(|label| label.is_empty()) {
        return false;
    }
    if !labels.iter().all(|label| {
        label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    }) {
        return false;
    }
    let tld = labels[labels.len() - 1].to_ascii_lowercase();
    if !tld.chars().all(|c| c.is_ascii_alphabetic()) {
        return false;
    }
    match tld.len() {
        0..=1 => false,
        2 => !matches!(
            tld.as_str(),
            "js" | "rs"
                | "py"
                | "ts"
                | "md"
                | "sh"
                | "go"
                | "rb"
                | "cs"
                | "cc"
                | "hs"
                | "ml"
                | "so"
        ),
        _ => KNOWN_TLDS.contains(&tld.as_str()),
    }
}

const KNOWN_TLDS: &[&str] = &[
    "com",
    "net",
    "org",
    "edu",
    "gov",
    "mil",
    "int",
    "info",
    "biz",
    "name",
    "pro",
    "app",
    "dev",
    "io",
    "ai",
    "xyz",
    "site",
    "online",
    "tech",
    "cloud",
    "page",
    "shop",
    "store",
    "blog",
    "news",
    "berlin",
    "rocks",
    "world",
    "live",
    "life",
    "media",
    "email",
    "digital",
    "design",
    "studio",
    "agency",
    "club",
    "social",
    "space",
    "wiki",
    "zone",
    "today",
    "art",
    "fun",
    "one",
    "top",
    "link",
    "lol",
    "eu",
    "asia",
    "travel",
    "museum",
    "coop",
    "jobs",
    "mobi",
    "tel",
    "aero",
    "photos",
    "pics",
    "video",
    "music",
    "games",
    "team",
    "run",
    "ninja",
    "guru",
    "expert",
    "chat",
    "codes",
    "cool",
    "events",
    "health",
    "house",
    "land",
    "law",
    "money",
    "network",
    "party",
    "pub",
    "rest",
    "school",
    "science",
    "software",
    "solutions",
    "systems",
    "tools",
    "toys",
    "works",
    "academy",
    "bar",
    "beer",
    "bio",
    "cafe",
    "camp",
    "care",
    "center",
    "city",
    "coffee",
    "company",
    "fit",
    "fitness",
    "gallery",
    "group",
    "help",
    "host",
    "kitchen",
    "love",
    "market",
    "pizza",
    "press",
    "recipes",
    "review",
    "sale",
    "style",
    "tips",
    "vision",
    "watch",
    "wine",
    "yoga",
];

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(text: &str) -> Vec<(String, bool, bool, bool, bool)> {
        parse(text, &[])
            .into_iter()
            .map(|span| (span.text, span.bold, span.italic, span.strike, span.mono))
            .collect()
    }

    /// A copied message keeps its marks; only its mentions are named.
    #[test]
    fn a_source_keeps_marks_and_names_mentions() {
        let mentions = [Mention {
            user: "12345".into(),
            name: "Ada".into(),
        }];
        let text = "*Hi @12345*, see https://example.com/a_b_c\n- _one_\n> `two` 🎉";
        assert_eq!(source(text, &[]), text);
        assert_eq!(source(text, &mentions), text.replace("12345", "Ada"));
    }

    #[test]
    fn inline_markers_pair_up() {
        assert_eq!(
            kinds("a *bold* and _it_ and ~no~ and `code`"),
            vec![
                ("a ".into(), false, false, false, false),
                ("bold".into(), true, false, false, false),
                (" and ".into(), false, false, false, false),
                ("it".into(), false, true, false, false),
                (" and ".into(), false, false, false, false),
                ("no".into(), false, false, true, false),
                (" and ".into(), false, false, false, false),
                ("code".into(), false, false, false, true),
            ]
        );
    }

    fn draft_kinds(text: &str) -> Vec<(String, bool, bool, bool, bool, bool)> {
        draft(text)
            .into_iter()
            .map(|span| {
                let Span {
                    text,
                    marker,
                    bold,
                    italic,
                    strike,
                    mono,
                    ..
                } = span;
                (text, marker, bold, italic, strike, mono)
            })
            .collect()
    }

    #[test]
    fn a_draft_keeps_every_character() {
        for text in [
            "a *bold* and _it_ and ~no~ and `code`",
            "inline ```mono``` text",
            "*_both_* ~*nested*~",
            "```\nlet x = 1;\n  ```  \nafter",
            "```\nunclosed block",
            "> *quoted*\n- one\n  * two\n• three",
            "2 * 3 = 6, snake_case_name, *unclosed, a**b*",
            "café *crème* ~مرحبا~ 👍🏽 *שלום*",
            "visit https://example.com/a_b_c and mail me@example.com",
            "",
            "\n\n",
        ] {
            let spans = draft(text);
            let kept: String = spans.iter().map(|span| span.text.as_str()).collect();
            assert_eq!(kept, text);
        }
    }

    #[test]
    fn a_draft_styles_what_its_message_styles() {
        // Quotes and lists are left out: a message redraws their markers.
        for text in [
            "a *bold* and _it_ and ~no~ and `code`",
            "inline ```mono``` text",
            "*_both_* ~*nested*~",
            "```\nlet x = 1;\n```\nafter",
            "2 * 3 = 6, snake_case_name, *unclosed, a**b*",
            "café *crème* ~مرحبا~ 👍🏽",
        ] {
            let shown: Vec<_> = parse(text, &[])
                .into_iter()
                .flat_map(|span| {
                    let style = (span.bold, span.italic, span.strike, span.mono);
                    span.text
                        .chars()
                        .map(move |c| (c, style))
                        .collect::<Vec<_>>()
                })
                .collect();
            let typed: Vec<_> = draft(text)
                .into_iter()
                .filter(|span| !span.marker)
                .flat_map(|span| {
                    let style = (span.bold, span.italic, span.strike, span.mono);
                    span.text
                        .chars()
                        .map(move |c| (c, style))
                        .collect::<Vec<_>>()
                })
                .collect();
            assert_eq!(typed, shown, "{text}");
        }
    }

    #[test]
    fn a_draft_marks_its_markers() {
        assert_eq!(
            draft_kinds("a *b* ~c~ `d`"),
            vec![
                ("a ".into(), false, false, false, false, false),
                ("*".into(), true, false, false, false, false),
                ("b".into(), false, true, false, false, false),
                ("*".into(), true, false, false, false, false),
                (" ".into(), false, false, false, false, false),
                ("~".into(), true, false, false, false, false),
                ("c".into(), false, false, false, true, false),
                ("~".into(), true, false, false, false, false),
                (" ".into(), false, false, false, false, false),
                ("`".into(), true, false, false, false, false),
                ("d".into(), false, false, false, false, true),
                ("`".into(), true, false, false, false, false),
            ]
        );
        // A closing marker followed by the same character as text.
        assert_eq!(
            draft_kinds("*a**"),
            vec![
                ("*".into(), true, false, false, false, false),
                ("a".into(), false, true, false, false, false),
                ("*".into(), true, false, false, false, false),
                ("*".into(), false, false, false, false, false),
            ]
        );
        // A quote's marker is markup; a list's bullet is text.
        let quoted = draft_kinds("> - item");
        assert_eq!(quoted[0], ("> ".into(), true, false, false, false, false));
        assert_eq!(quoted[1], ("- ".into(), false, false, false, false, false));
        // Fences are markup; the block between them is monospace.
        let block = draft_kinds("```\ncode\n```");
        assert_eq!(block[0], ("```".into(), true, false, false, false, false));
        assert_eq!(block[2], ("code".into(), false, false, false, false, true));
        assert_eq!(block[4], ("```".into(), true, false, false, false, false));
    }

    #[test]
    fn styling_a_draft_keeps_its_text_and_leaves_emoji_alone() {
        let format = TextFormat::simple(theme::regular(15.0), Color32::WHITE);
        let hidden = TextFormat {
            color: Color32::TRANSPARENT,
            ..format.clone()
        };
        let markers = Color32::GRAY;
        // As the editor job lays it out: emoji in their own transparent sections.
        let mut job = LayoutJob::default();
        job.append("x *b", 0.0, format.clone());
        job.append("👍", 0.0, hidden.clone());
        job.append("ld* ~gone~ _it_ `m`", 0.0, format.clone());
        let text = job.text.clone();
        let mono = FontId::monospace(16.0);
        style_draft(&mut job, markers, &mono);
        assert_eq!(job.text, text);
        let mut at = 0;
        for section in &job.sections {
            assert_eq!(section.byte_range.start.0, at, "sections tile the text");
            assert!(section.byte_range.end.0 > at, "no empty sections here");
            at = section.byte_range.end.0;
        }
        assert_eq!(at, text.len());
        let format_at = |needle: &str| {
            let start = text.find(needle).unwrap();
            job.sections
                .iter()
                .find(|section| section.byte_range.as_usize().contains(&start))
                .unwrap()
                .format
                .clone()
        };
        assert_eq!(format_at("x ").font_id, theme::regular(15.0));
        assert_eq!(format_at("x ").color, Color32::WHITE);
        assert_eq!(format_at("*b").color, markers);
        assert_eq!(format_at("b👍").font_id, theme::bold(15.0));
        assert_eq!(format_at("👍"), hidden);
        assert_eq!(format_at("ld*").font_id, theme::bold(15.0));
        assert_eq!(format_at("* ~").color, markers);
        assert_eq!(
            format_at("gone").strikethrough,
            Stroke::new(1.0, Color32::WHITE)
        );
        assert!(format_at("it_").italics);
        assert_eq!(format_at("m`").font_id, mono);
        assert_eq!(format_at("`m").color, markers);
    }

    #[test]
    fn a_draft_without_markup_keeps_its_sections() {
        let format = TextFormat::simple(theme::regular(15.0), Color32::WHITE);
        let mut job = LayoutJob::single_section("2 * 3 = 6".to_owned(), format);
        let before = job.sections.clone();
        style_draft(&mut job, Color32::GRAY, &FontId::monospace(15.0));
        assert_eq!(job.sections, before);
    }

    #[test]
    fn a_keycap_emoji_stays_whole() {
        // The keycap's own asterisk reads as an opener, as it does in a message.
        let format = TextFormat::simple(theme::regular(15.0), Color32::WHITE);
        let hidden = TextFormat {
            color: Color32::TRANSPARENT,
            ..format.clone()
        };
        let keycap = "*\u{fe0f}\u{20e3}";
        let mut job = LayoutJob::default();
        job.append(keycap, 0.0, hidden.clone());
        job.append(" call me*", 0.0, format);
        style_draft(&mut job, Color32::GRAY, &FontId::monospace(15.0));
        assert_eq!(job.sections[0].byte_range.as_usize(), 0..keycap.len());
        assert_eq!(job.sections[0].format, hidden);
    }

    #[test]
    fn each_draft_is_styled_by_its_own_text() {
        let format = TextFormat::simple(theme::regular(15.0), Color32::WHITE);
        let mono = FontId::monospace(15.0);
        let styled = |text: &str| {
            let mut job = LayoutJob::single_section(text.to_owned(), format.clone());
            style_draft(&mut job, Color32::GRAY, &mono);
            job.sections.len()
        };
        assert_eq!(styled("a *b* c"), 5);
        assert_eq!(styled("a *b* c"), 5);
        assert_eq!(styled("plain"), 1);
        assert_eq!(styled("a *b* c"), 5);
    }

    /// A long line of markers that never close stays literal in a draft as
    /// in a message, without a search ahead from each marker (#1177).
    #[test]
    fn a_long_line_of_unclosed_markers_stays_literal_in_a_draft() {
        let text = "_a ".repeat(20_000);
        assert_eq!(plain(&text, &[]), text);
        assert!(draft(&text).iter().all(|span| !span.marker));
    }

    #[test]
    fn the_last_closer_answers_what_a_search_ahead_did() {
        // The search each opener used to run, to check the shortcut against.
        fn closer_after(chars: &[char], from: usize, marker: char) -> bool {
            (from..chars.len()).any(|j| chars[j] == marker && is_closer(chars, j))
        }
        let alphabet = ['*', '_', '~', 'a', ' ', '1', '.'];
        let mut seed = 12_345_u32;
        let mut next = || {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) as usize
        };
        for _ in 0..3000 {
            let len = next() % 14;
            let line: Vec<char> = (0..len)
                .map(|_| alphabet[next() % alphabet.len()])
                .collect();
            let last = last_closers(&line, &vec![false; line.len()]);
            for (index, marker) in ['*', '_', '~'].into_iter().enumerate() {
                for i in 0..line.len() {
                    assert_eq!(
                        last[index].is_some_and(|close| close > i),
                        closer_after(&line, i + 1, marker),
                        "{line:?} at {i}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_long_line_of_openers_that_never_close_parses_quickly() {
        // 270,000 characters: searching ahead from each opener checked about
        // 10^10 of them, so this took minutes; it now takes milliseconds.
        let line = "*a _a ~a ".repeat(30_000);
        let started = std::time::Instant::now();
        assert_eq!(plain(&line, &[]), line);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn stray_markers_stay_literal() {
        assert_eq!(plain("2 * 3 = 6", &[]), "2 * 3 = 6");
        assert_eq!(plain("snake_case_name", &[]), "snake_case_name");
        assert_eq!(plain("*unclosed", &[]), "*unclosed");
        assert_eq!(plain("* Guestlist", &[]), "•  Guestlist");
    }

    #[test]
    fn markers_inside_addresses_stay_in_them() {
        let url = "https://example.com/test~~/token~/example";
        assert_eq!(links(&format!("see {url} now")), vec![url]);
        assert_eq!(plain(url, &[]), url);
        assert_eq!(
            links("example.com/_a/b_ and www.x.org/*c*/d"),
            vec!["https://example.com/_a/b", "https://www.x.org/*c*/d"]
        );
        // Markup around an address still applies, and one inside it closes nothing.
        assert_eq!(
            kinds("~https://a.com/x~y~ gone~"),
            vec![
                ("https://a.com/x~y".into(), false, false, true, false),
                (" gone~".into(), false, false, false, false),
            ]
        );
        assert_eq!(
            kinds("~x https://a.com/a~/b"),
            vec![
                ("~x ".into(), false, false, false, false),
                ("https://a.com/a~/b".into(), false, false, false, false),
            ]
        );
    }

    #[test]
    fn blocks_and_lists() {
        let spans = parse("> quoted\n- one\n```\nlet x = 1;\n```", &[]);
        assert_eq!(spans[0].text, "▎ ");
        assert!(spans[0].quote);
        assert_eq!(spans[1].text, "quoted");
        assert!(spans.iter().any(|span| span.text == "•  "));
        assert!(
            spans
                .iter()
                .any(|span| span.mono && span.text == "let x = 1;")
        );
    }

    #[test]
    fn greater_than_without_a_space_stays_literal() {
        for text in [">.<", ">", ">quoted", ">= 3", ">\ttext", "hello\n>.<"] {
            assert_eq!(plain(text, &[]), text);
            assert!(parse(text, &[]).iter().all(|span| !span.quote));
        }
    }

    #[test]
    fn a_quote_requires_a_greater_than_and_space_at_line_start() {
        let spans = parse("> *quoted*\n> >.<\n> ", &[]);
        assert_eq!(plain("> *quoted*\n> >.<\n> ", &[]), "▎ quoted\n▎ >.<\n▎ ");
        assert!(
            spans
                .iter()
                .any(|span| span.quote && span.bold && span.text == "quoted")
        );
        assert!(spans.iter().any(|span| span.quote && span.text == ">.<"));
        for text in ["text > quoted", " > quoted"] {
            assert_eq!(plain(text, &[]), text);
            assert!(parse(text, &[]).iter().all(|span| !span.quote));
        }
    }

    #[test]
    fn addresses_are_found_with_and_without_a_scheme() {
        let links = |text: &str| -> Vec<String> {
            parse(text, &[])
                .into_iter()
                .filter_map(|span| span.link)
                .collect()
        };
        assert_eq!(links("see https://a.b/c?d=1."), vec!["https://a.b/c?d=1"]);
        assert_eq!(
            links("go to spotifast.rocks!"),
            vec!["https://spotifast.rocks"]
        );
        assert_eq!(
            links("mail hello@section8berlin.com or dm"),
            vec!["mailto:hello@section8berlin.com"]
        );
        assert_eq!(
            links("(www.rust-lang.org)"),
            vec!["https://www.rust-lang.org"]
        );
        assert!(links("version 0.3.0 of main.rs and e.g. this").is_empty());
        assert!(links("abchttp://x").is_empty());
    }

    #[test]
    fn addresses_keep_the_brackets_they_open() {
        let links = |text: &str| -> Vec<String> {
            parse(text, &[])
                .into_iter()
                .filter_map(|span| span.link)
                .collect()
        };
        assert_eq!(
            links("https://example.com/testing(testing)"),
            vec!["https://example.com/testing(testing)"]
        );
        assert_eq!(
            links("read https://en.wikipedia.org/wiki/Foo_(bar)."),
            vec!["https://en.wikipedia.org/wiki/Foo_(bar)"]
        );
        assert_eq!(
            links("(see https://en.wikipedia.org/wiki/Foo_(bar))"),
            vec!["https://en.wikipedia.org/wiki/Foo_(bar)"]
        );
        assert_eq!(
            links("(see https://example.com)"),
            vec!["https://example.com"]
        );
        assert_eq!(
            links("[https://example.com/a[1]]"),
            vec!["https://example.com/a[1]"]
        );
        assert_eq!(
            links("example.com/a(b)c, then"),
            vec!["https://example.com/a(b)c"]
        );
        let spans = parse("(see https://example.com)", &[]);
        assert_eq!(spans.last().map(|span| span.text.as_str()), Some(")"));
    }

    #[test]
    fn phone_numbers_become_links_without_linking_tax_ids() {
        let links = |text: &str| -> Vec<String> {
            parse(text, &[])
                .into_iter()
                .filter_map(|span| span.link)
                .collect()
        };
        assert_eq!(
            links("CPF 000.000.000-00; call 000 0000-0000 or +00 (00) 00000-0000."),
            vec!["tel:00000000000", "tel:+0000000000000"]
        );
        assert_eq!(links("Call (212) 555-1212"), vec!["tel:2125551212"]);
        assert_eq!(
            parse("Call (212) 555-1212", &[])
                .into_iter()
                .find(|span| span.link.is_some())
                .unwrap()
                .text,
            "(212) 555-1212"
        );
        assert_eq!(links("Call +1 (212) 555-1212"), vec!["tel:+12125551212"]);
        let spans = parse("Call +1 (212) 555-1212", &[]);
        assert_eq!(
            spans.iter().find(|span| span.link.is_some()).unwrap().text,
            "+1 (212) 555-1212"
        );
        assert!(links("Date 2026-10-01").is_empty());
        assert!(links("Date (2026-10-01)").is_empty());
        assert!(links("Date 2026-10-01 12:30").is_empty());
        assert_eq!(links("Date 2026-10-01 1234567"), vec!["tel:1234567"]);
        assert!(links("Reference 12345678-90123456").is_empty());
        assert_eq!(
            links("1234567@example.com"),
            vec!["mailto:1234567@example.com"]
        );
        assert_eq!(
            links("1234567890123456@example.com"),
            vec!["mailto:1234567890123456@example.com"]
        );
        assert!(links("id 000000; long id 0000000000000000").is_empty());
        assert!(links("abc00000000000").is_empty());
    }

    #[test]
    fn mentions_become_names() {
        let mentions = [Mention {
            user: "174057861464188".into(),
            name: "+49 176 31141665".into(),
        }];
        let spans = parse("20:00 @174057861464188 (no pronouns)", &mentions);
        let mention = spans
            .iter()
            .find(|span| span.mention.is_some())
            .expect("mention");
        assert_eq!(mention.text, "@+49 176 31141665");
        assert_eq!(
            plain("hi @174057861464188", &mentions),
            "hi @+49 176 31141665"
        );
        assert_eq!(plain("hi @123", &mentions), "hi @123");
    }

    #[test]
    fn everyone_is_highlighted_only_with_its_mention() {
        let everyone = [Mention {
            user: "all".into(),
            name: "all".into(),
        }];
        let spans = parse("heading over @all tonight", &everyone);
        let mention = spans
            .iter()
            .find(|span| span.mention.is_some())
            .expect("mention");
        assert_eq!(mention.text, "@all");
        assert!(
            parse("heading over @all tonight", &[])
                .iter()
                .all(|span| span.mention.is_none())
        );
        assert!(
            parse("mail@all.com and @alligator", &everyone)
                .iter()
                .all(|span| span.mention.is_none())
        );
        assert_eq!(plain("ping @all", &everyone), "ping @all");
    }

    /// The links in `text`: where each starts and ends, and where it goes.
    fn links_in(text: &str) -> Vec<(usize, usize, String)> {
        let mut at = 0;
        parse(text, &[])
            .into_iter()
            .filter_map(|span| {
                let found = span.link.map(|target| (at, at + span.text.len(), target));
                at += span.text.len();
                found
            })
            .collect()
    }

    /// A mail address or a site at `at`, read from `at` alone.
    fn address_at(text: &str, at: usize) -> Option<(usize, String)> {
        let rest = &text[at..];
        let (mut parens, mut squares) = (0usize, 0usize);
        let token_end = rest
            .find(|c: char| {
                let depth = match c {
                    '(' | ')' => &mut parens,
                    '[' | ']' => &mut squares,
                    _ => {
                        return c.is_whitespace()
                            || matches!(c, '<' | '>' | '"' | '\'' | '{' | '}');
                    }
                };
                if matches!(c, '(' | '[') {
                    *depth += 1;
                    false
                } else if *depth > 0 {
                    *depth -= 1;
                    false
                } else {
                    true
                }
            })
            .unwrap_or(rest.len());
        let mut token = &rest[..token_end];
        while let Some(stripped) = token.strip_suffix(['.', ',', ';', ':', '!', '?', '*', '_', '~'])
        {
            token = stripped;
        }
        if token.len() < 4 {
            return None;
        }
        let lower = token.to_ascii_lowercase();
        let end = at + token.len();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            return (token.len() > 8).then(|| (end, token.to_owned()));
        }
        if lower.starts_with("www.") {
            return Some((end, format!("https://{token}")));
        }
        if lower.starts_with("mailto:") {
            return Some((end, token.to_owned()));
        }
        if let Some((user, host)) = token.split_once('@')
            && !user.is_empty()
            && !user.contains('/')
            && is_domain(host)
        {
            return Some((end, format!("mailto:{token}")));
        }
        let (host, _) = token.split_once('/').unwrap_or((token, ""));
        is_domain(host).then(|| (end, format!("https://{token}")))
    }

    /// The links of a scan that reads the whole token from every candidate
    /// it stops at, which is how `link_and_mention` read a span before
    /// #1177.
    fn links_read_from_every_candidate(text: &str) -> Vec<(usize, usize, String)> {
        let bytes = text.as_bytes();
        let mut found = Vec::new();
        let mut i = 0;
        while i < text.len() {
            if !text.is_char_boundary(i) {
                i += 1;
                continue;
            }
            let at_boundary = i == 0
                || !text[..i]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_alphanumeric());
            if at_boundary {
                if bytes[i].is_ascii_digit() || matches!(bytes[i], b'+' | b'(') {
                    if let Some(end) = date_end(text, i) {
                        i = end;
                        continue;
                    }
                    let (end, digits, valid) = phone_at(text, i);
                    // Without digits the scan had nothing to say about `i`.
                    if !digits.is_empty() {
                        if valid {
                            found.push((i, end, format!("tel:{digits}")));
                            i = end;
                            continue;
                        }
                        if digits.len() > 15 && !text[end..].starts_with('@') {
                            i = end;
                            continue;
                        }
                    }
                }
                if bytes[i].is_ascii_alphanumeric()
                    && let Some((end, url)) = address_at(text, i)
                {
                    found.push((i, end, url));
                    i = end;
                    continue;
                }
            }
            i += 1;
        }
        found
    }

    /// Text made of the characters the scanner decides by, from a seed, so
    /// that a failure repeats.
    fn decided_text(seed: u64, length: usize) -> String {
        let marks = "ab1é.-@/:()[]<>\"{} ,;!?htpswmoc";
        let marks: Vec<char> = marks.chars().collect();
        let mut state = seed;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as usize
        };
        (0..length).map(|_| marks[next() % marks.len()]).collect()
    }

    /// #1177: the scanner reads a long token once, and finds what a scan
    /// from every candidate found: the same links, in the same places.
    #[test]
    fn links_are_what_a_scan_from_every_candidate_finds() {
        let mut texts: Vec<String> = [
            "see https://a.b/c?d=1.",
            "go to spotifast.rocks!",
            "mail hello@section8berlin.com or dm",
            "(www.rust-lang.org)",
            "version 0.3.0 of main.rs and e.g. this",
            "abchttp://x",
            "https://example.com/testing(testing)",
            "read https://en.wikipedia.org/wiki/Foo_(bar).",
            "(see https://en.wikipedia.org/wiki/Foo_(bar))",
            "(see https://example.com)",
            "[https://example.com/a[1]]",
            "example.com/a(b)c, then",
            "CPF 000.000.000-00; call 000 0000-0000 or +00 (00) 00000-0000.",
            "Call (212) 555-1212",
            "Call +1 (212) 555-1212",
            "Date 2026-10-01",
            "Date (2026-10-01)",
            "Date 2026-10-01 12:30",
            "Date 2026-10-01 1234567",
            "Reference 12345678-90123456",
            "1234567@example.com",
            "1234567890123456@example.com",
            "id 000000; long id 0000000000000000",
            "abc00000000000",
            "HTTP://EXAMPLE.COM",
            "Https://x.y",
            "http://x",
            "www.x",
            "mailto:a@b.co",
            "a.b:8080/x",
            "a-.b.com",
            "a.-b.com",
            "a..b.com",
            "-a.b.com",
            "a_b.com",
            "a(b.c)d",
            "a[b.c]d",
            "a(b.c",
            "a((b.c))",
            "a([b.c)]",
            "see(https://x.com/a)",
            "12345678901234567890@b.com",
            "( ( 5551234x",
            "((",
            "a)b.com",
            "x.com)",
            "x.com.",
            "x.com/.",
            "a@b.com.",
            "a@b.com/x",
            "a/b.com",
            "ab.cd)e.fg",
            "ab.cd-.e)f",
            "a(a(a(x)y)y)y)y)",
            "a([a)]a)",
            "aa.bb:cc.dd)e.fg",
            "x_y@a.b",
            "x.y@z@w.com",
            "a@-b.com",
            "a@.b.com",
            "a@b.c:80",
            "see.https://x.com",
            "cp1-c.pb",
            "a-b.com",
            "x-y.z-w.com/p-q",
            "a@b-c.com",
            "a.b-c",
            "ab-.cd.com",
        ]
        .iter()
        .map(|text| (*text).to_owned())
        .collect();
        for unit in [
            "a.a",
            "a_a.",
            "a@b.",
            "( ",
            "- ",
            "a(a",
            "a(a)",
            "a.a)",
            "a-",
            "https://",
            "a(.....",
            "(a.b.c)",
            "x@aa.bb(",
            "12 34 ",
            "( 5551234x ",
            "a)b",
            "a[",
            "]{",
            "a,.",
            "mail:",
            "wa.me/",
            "a@b.c:80",
            "ab.cd-.e)f",
            "a([a)]",
            "a.a.aaaa",
            "12:34.56.78",
            "((",
            "))",
            "+ + ",
            "@1.",
            "a@1.2.3.4",
        ] {
            texts.push(unit.repeat(40));
        }
        // Read again from every candidate before, each of these.
        for text in [
            format!("{}b.com", "a_".repeat(40)),
            format!(
                "{}a@{}b.com{}",
                "a(".repeat(30),
                "b".repeat(30),
                ")".repeat(30)
            ),
            format!("{}1234567890123456@example.com", "1 ".repeat(30)),
            format!("{}1234567890123456@example.com", "( ".repeat(30)),
            // A date inside an oversized number's run, a port that every
            // candidate shares, and a short number's run before a `@`.
            "1234567890123456 2026-10-01@example.com".to_owned(),
            format!(
                "{}a@{}b.invalid:80{}",
                "a(".repeat(30),
                "b".repeat(30),
                ")".repeat(30)
            ),
            format!("{}{}@example.com", "1-".repeat(8), " ".repeat(40)),
        ] {
            texts.push(text);
        }
        for seed in 1..=20_000 {
            let text = decided_text(seed, seed as usize * 7 % 61);
            // A line that starts with `- ` is a list item and one that
            // starts with `> ` a quote: `parse` replaces either beginning
            // with a sign of its own, which is not what this test is about.
            if !text.starts_with("- ") && !text.starts_with("> ") {
                texts.push(text);
            }
        }
        for text in &texts {
            assert_eq!(
                links_in(text),
                links_read_from_every_candidate(text),
                "{text:?}"
            );
        }
        // A date inside an oversized number's run is stepped over, as before:
        // the date is no address, and the address after it is found.
        assert_eq!(
            links_in("1234567890123456 2026-10-01@example.com")
                .iter()
                .map(|(.., target)| target.as_str())
                .collect::<Vec<_>>(),
            vec!["https://example.com"]
        );
        // The mail address an oversized number runs into is still found.
        for before in ["1 ".repeat(30), "( ".repeat(30), String::new()] {
            let text = format!("{before}1234567890123456@example.com");
            assert_eq!(
                links_in(&text).last().map(|(.., target)| target),
                Some(&"mailto:1234567890123456@example.com".to_owned()),
                "{text:?}"
            );
        }
    }

    /// #1177: a long line is read a fixed number of times over, whatever it
    /// is made of, not once per letter, bracket or marker in it.
    #[test]
    fn a_long_line_is_read_a_fixed_number_of_times() {
        let mut lines: Vec<String> = [
            "*a ",
            "_a ~b ",
            "a.",
            "a_a.",
            "a@b.",
            "( ",
            "- ",
            "a(a",
            "a(a)",
            "a.a)",
            "a-",
            "https://",
            "a`.",
            "a(.....",
            "a@b.c@d.e",
            "(a.b.c)",
            "x@aa.bb(",
            "12 34 ",
            "( 5551234x ",
            "a)b",
            "a[",
            "]{",
            "mail:",
            "wa.me/",
            "a@b.c:80",
            "ab.cd-.e)f",
            "a([a)]",
            "a.a.aaaa",
            "12:34.56.78",
            "((",
            "))",
            "+ + ",
            "```a",
            "a`b`c`d`e`f`g`h`i`j`k`l`m`n`o`p`",
            "2 * 3 = 6 * 7 = 42 * 11 = 121 * ",
        ]
        .iter()
        .map(|unit| unit.repeat(2_000))
        .collect();
        lines.push(format!("{}x_y.zzz.{}", "a.".repeat(4_000), "com"));
        lines.push(format!("({}.com)", "a.".repeat(6_000)));
        lines.push(format!("{}zz.com", "@b.".repeat(6_000)));
        lines.push(format!("({}.com)", "@b.".repeat(6_000)));
        lines.push(format!("{}a-.com", "a.a".repeat(6_000)));
        // Each of these had something read again from every candidate in
        // it: the rest of the token, for its colon; the address after one
        // `@`, for each candidate inside another's brackets; an oversized
        // number before a `@`.
        lines.push("a@b.".repeat(6_000));
        lines.push(format!("{}b.com", "a_".repeat(24_000)));
        lines.push(format!(
            "{}a@{}b.com{}",
            "a(".repeat(2_000),
            "b".repeat(6_000),
            ")".repeat(2_000)
        ));
        lines.push(format!(
            "{}1234567890123456@example.com",
            "1 ".repeat(12_000)
        ));
        // A short number's run before a `@`, probed again from each of its
        // digits; a port that every candidate inside another's brackets
        // shares; a date inside an oversized number's run.
        lines.push(format!(
            "{}{}@example.com",
            "1-".repeat(15),
            " ".repeat(10_000)
        ));
        lines.push(format!(
            "{}a@{}b.invalid:80{}",
            "a(".repeat(2_000),
            "b".repeat(6_000),
            ")".repeat(2_000)
        ));
        lines.push(format!(
            "{}2026-10-01@example.com",
            "1234567890123456 ".repeat(2_000)
        ));
        for seed in 1..=12 {
            lines.push(decided_text(seed, 3_000));
        }
        for seed in 1..=4 {
            lines.push(decided_text(seed, 9_000));
        }
        for line in &lines {
            READS.with(|reads| reads.set(0));
            parse(line, &[]);
            let reads = READS.with(std::cell::Cell::get);
            let characters = line.chars().count() as u64;
            let head: String = line.chars().take(24).collect();
            assert!(
                reads <= 16 * characters,
                "{reads} characters read in a line of {characters}: {head:?}"
            );
        }
    }

    /// #1177: a long line full of candidates parses quickly, whatever work
    /// the scans leave uncounted. Each of these had something read again from
    /// every candidate in it, which took a long time where the read counter
    /// saw none of it: the rest of the token, for its colon; the address
    /// after one `@`, for each candidate inside another's brackets, and the
    /// name before its port for each of them again.
    #[test]
    fn a_long_line_of_candidates_parses_quickly() {
        let brackets =
            |host: &str| format!("{}a@{}{}", "a(".repeat(20_000), host, ")".repeat(20_000));
        for line in [
            "a@b.".repeat(200_000),
            format!("{}b.com", "a_".repeat(400_000)),
            brackets("b".repeat(40_000).as_str()),
            brackets(&format!("{}b.invalid:80", "b".repeat(40_000))),
        ] {
            let started = std::time::Instant::now();
            parse(&line, &[]);
            assert!(
                started.elapsed() < std::time::Duration::from_secs(5),
                "{:?} in a line of {} characters",
                started.elapsed(),
                line.len()
            );
        }
    }
}

#[cfg(test)]
mod monospace_tests {
    use super::*;

    fn mono(text: &str) -> Vec<(String, bool)> {
        parse(text, &[])
            .into_iter()
            .map(|span| (span.text, span.mono))
            .collect()
    }

    #[test]
    fn triple_backticks_mark_monospace_on_a_line() {
        assert_eq!(
            mono("say ```hello``` now"),
            vec![
                ("say ".into(), false),
                ("hello".into(), true),
                (" now".into(), false),
            ]
        );
        assert_eq!(mono("```hello```"), vec![("hello".into(), true)]);
        // Preserve all text after an unmatched marker.
        assert_eq!(
            mono("```a```\nb"),
            vec![
                ("a".into(), true),
                ("\n".into(), false),
                ("b".into(), false)
            ]
        );
    }

    #[test]
    fn a_fence_line_still_opens_a_block() {
        let spans = mono("```\ncode\n```\nafter");
        assert!(spans.iter().any(|(text, mono)| text == "code" && *mono));
        assert!(spans.iter().any(|(text, mono)| text == "after" && !*mono));
    }

    /// What a bot's text shows, each piece with the address it opens.
    fn bot(text: &str) -> Vec<(String, Option<String>)> {
        parse_by(text, Author::Bot, &[])
            .into_iter()
            .map(|span| (span.text, span.link))
            .collect()
    }

    #[test]
    fn a_bots_named_link_shows_its_label() {
        let url = "https://app.example.com/threads/a_b_c/mcp%3Alaunch";
        assert_eq!(
            bot(&format!("Open: [the *thread*]({url}).")),
            vec![
                ("Open: ".into(), None),
                ("the ".into(), Some(url.into())),
                ("thread".into(), Some(url.into())),
                (".".into(), None),
            ]
        );
        // Brackets in pairs belong to the label or the address.
        assert_eq!(
            bot("[[1]](https://en.example.org/wiki/Rust_(language))"),
            vec![(
                "[1]".into(),
                Some("https://en.example.org/wiki/Rust_(language)".into())
            )]
        );
        // Bold around a link reaches its label.
        let spans = parse_by("*see [docs](https://a.example/b) now*", Author::Bot, &[]);
        assert!(spans.iter().all(|span| span.bold), "{spans:?}");
        assert_eq!(
            plain_by("📎 [Ação](https://a.example/b) *já*", Author::Bot, &[]),
            "📎 Ação já"
        );
    }

    #[test]
    fn a_persons_named_link_stays_as_typed() {
        let text = "[docs](https://a.example/b)";
        assert_eq!(plain(text, &[]), text);
        assert_eq!(links(text), vec!["https://a.example/b"]);
    }

    #[test]
    fn a_label_never_hides_another_site() {
        for text in [
            "[https://example.com](https://example.org/login)",
            "[example.com](https://example.org/login)",
            "[Pay](https://example.com@example.org/)",
            "[Pay](javascript:alert)",
            "[Pay](file:///etc/passwd)",
            "[](https://a.example)",
            "[a](https://a.example/with space)",
            "[a](https://a.example/unclosed",
        ] {
            assert_eq!(plain_by(text, Author::Bot, &[]), text);
        }
        // Marks and code in the label do not hide the address it shows.
        for label in [
            "`example.com`",
            "```example.com```",
            "``example.com``",
            "example.*com*",
            "__example.com__",
            "“example.com”",
            "docs|example.com|docs",
            "example.com,example.org",
            "exam\u{200b}ple.com",
            "example\u{FF0E}com",
            "example\u{3002}com",
            "example\u{FF61}com",
            "ｅｘａｍｐｌｅ.com",
            "help@example.com",
            "https://[::1]",
        ] {
            let shown = plain_by(
                &format!("[{label}](https://example.org/login)"),
                Author::Bot,
                &[],
            );
            assert!(shown.ends_with("](https://example.org/login)"), "{shown}");
        }
        for label in [
            "example.com",
            "docs (example.com/a_readme.md)",
            "help@example.com",
            "v1.2, *new*",
            "Ação… 请看。更多",
        ] {
            assert_eq!(
                plain_by(
                    &format!("[{label}](https://example.com/long)"),
                    Author::Bot,
                    &[]
                ),
                plain(label, &[])
            );
        }
    }

    #[test]
    fn a_named_link_in_code_stays_as_written() {
        let link = "[a](https://a.example)";
        assert_eq!(plain_by(&format!("`{link}`"), Author::Bot, &[]), link);
        assert_eq!(
            bot(&format!("`{link}` {link}")).last(),
            Some(&("a".into(), Some("https://a.example".into())))
        );
        assert!(plain_by(&format!("```\n{link}\n```"), Author::Bot, &[]).contains(link));
    }

    #[test]
    fn a_link_repeated_under_its_name_shows_once() {
        let url = "https://app.example.com/threads/1";
        let text = format!("[Thread]({url})\n\n[{url}]({url})");
        assert_eq!(plain_by(&text, Author::Bot, &[]), "Thread");
        assert_eq!(lone_link(&text), Some(("Thread".into(), url.into())));
        // An address nothing named, and one with words beside it, stay.
        let bare = format!("[{url}]({url})");
        assert_eq!(plain_by(&bare, Author::Bot, &[]), url);
        assert_eq!(lone_link(&bare), None);
        let text = format!("[Thread]({url})\nor {bare}");
        assert_eq!(
            plain_by(&text, Author::Bot, &[]),
            format!("Thread\nor {url}")
        );
        assert_eq!(lone_link(&text), None);
        assert_eq!(lone_link(&format!("See [Thread]({url})")), None);
        // One in code opens nothing, so the link below it is still needed.
        let text = format!("`[Thread]({url})`\n{bare}");
        assert_eq!(
            plain_by(&text, Author::Bot, &[]),
            format!("[Thread]({url})\n{url}")
        );
    }

    #[test]
    fn a_long_line_of_named_links_that_never_close_parses_quickly() {
        for piece in [
            "[a](https://a.example/",
            "[",
            "[a](",
            "[a](https://a.example/(",
        ] {
            let text = piece.repeat(20_000);
            let start = std::time::Instant::now();
            parse_by(&text, Author::Bot, &[]);
            assert!(start.elapsed().as_secs() < 5, "{piece}");
        }
        // Labels turned down, each inside the next, as long as a message gets.
        let text = "[".repeat(2_000) + &"example.com](https://example.org)".repeat(2_000);
        let start = std::time::Instant::now();
        assert_eq!(plain_by(&text, Author::Bot, &[]), text);
        assert!(start.elapsed().as_secs() < 5);
    }

    #[test]
    fn web_links_are_listed_once_without_mail_addresses_or_numbers() {
        assert_eq!(
            links("see https://a.b/c, then spotifast.rocks and https://a.b/c again"),
            vec!["https://a.b/c", "https://spotifast.rocks"]
        );
        assert!(links("mail hello@section8berlin.com or nothing").is_empty());
        assert!(links("version 0.3.0 of main.rs").is_empty());
        assert_eq!(
            links("call +1 555 123 4567 or see https://example.com"),
            vec!["https://example.com"]
        );
    }

    fn style() -> Style {
        Style {
            size: 14.0,
            color: Color32::WHITE,
            secondary: Color32::GRAY,
            link: Color32::LIGHT_BLUE,
            mention: Color32::GREEN,
        }
    }

    fn cached(ctx: &egui::Context) -> usize {
        cache(ctx).lock().unwrap().entries.len()
    }

    /// A text drawn frame after frame is parsed once, at any width, and lays
    /// out the same as a fresh parse; another text, style or mention list is
    /// a parse of its own.
    #[test]
    fn a_drawn_text_is_parsed_once_and_laid_out_the_same() {
        let ctx = egui::Context::default();
        let text = "*bold* and https://example.com with @Ada 😀";
        let mentions = [Mention {
            user: "ada".into(),
            name: "Ada".into(),
        }];
        let mut laid = Vec::new();
        for width in [300.0, 300.0, 120.0] {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let text = layout(ui, text, &mentions, &style(), width);
                laid.push((
                    text.galley.text().to_owned(),
                    text.galley.rows.len(),
                    text.links.clone(),
                    text.placements.clone(),
                    text.accessible_text.clone(),
                ));
            });
            output.textures_delta.clear();
        }
        assert_eq!(cached(&ctx), 1, "one parse for one text");
        assert_eq!(laid[0], laid[1]);
        assert!(laid[2].1 > laid[0].1, "the narrower width wraps more");
        let fresh = {
            let mut fresh = None;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let prepared = prepare(ui, text, Author::Person, &mentions, &style());
                fresh = Some((prepared.job.text, prepared.links, prepared.placements));
            });
            output.textures_delta.clear();
            fresh.unwrap()
        };
        assert_eq!(
            fresh,
            (laid[0].0.clone(), laid[0].2.clone(), laid[0].3.clone())
        );

        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            layout(ui, "another text", &mentions, &style(), 300.0);
            layout(ui, text, &[], &style(), 300.0);
            let bigger = Style {
                size: 20.0,
                ..style()
            };
            layout(ui, text, &mentions, &bigger, 300.0);
        });
        output.textures_delta.clear();
        assert_eq!(cached(&ctx), 4);
        fonts_changed(&ctx);
        assert_eq!(cached(&ctx), 0, "new fonts parse again");
    }

    /// The cache stays bounded: past its size, texts not drawn in the last
    /// two frames go, and the ones on screen stay.
    #[test]
    fn the_parse_cache_keeps_only_what_is_drawn_once_full() {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            for index in 0..CACHE_ENTRIES {
                layout(ui, &format!("old {index}"), &[], &style(), 300.0);
            }
        });
        output.textures_delta.clear();
        assert_eq!(cached(&ctx), CACHE_ENTRIES);
        for _ in 0..2 {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                layout(ui, "on screen", &[], &style(), 300.0);
            });
            output.textures_delta.clear();
        }
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            layout(ui, "on screen", &[], &style(), 300.0);
            layout(ui, "new", &[], &style(), 300.0);
        });
        output.textures_delta.clear();
        assert_eq!(cached(&ctx), 2, "only what the last frames drew stays");
    }
}
