//! State for the native PDF viewer. Rendering stays on its own worker.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};

use egui::{Key, Modifiers, TextureHandle};
use icu_casemap::CaseMapper;
use icu_normalizer::DecomposingNormalizerBorrowed;
use icu_normalizer::properties::CanonicalCombiningClassMapBorrowed;

use crate::model::ChatId;
use crate::pdf::{self, Event, Request, TextGlyph, Worker};

const CACHED_PAGES: usize = 6;
const PAGE_GAP: f32 = 16.0;
/// Searchable text inserted between glyphs has no painted glyph of its own.
const NO_GLYPH: usize = usize::MAX;

/// A glyph in document order. The page comes first, so derived `Ord` is
/// reading order for a document whose glyphs arrived in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TextCursor {
    page: usize,
    glyph: usize,
}

/// One contiguous, non-overlapping result of the current query. `start` is
/// its byte offset in the folded page text, so two occurrences in one glyph
/// stay distinct when a later batch rebuilds the matches. Canonical ordering
/// can move a mark across a glyph boundary, so `owners` need not be ordered or
/// contiguous even though the folded bytes are.
#[derive(Clone, Debug)]
struct SearchMatch {
    page: usize,
    start: usize,
    owners: Vec<usize>,
}

/// The reading position observed after a frame, used when a later layout has
/// a different viewport and egui would otherwise keep an absolute offset.
#[derive(Clone, Copy, Debug)]
struct ReadingPosition {
    viewport: egui::Vec2,
    page: usize,
    /// Fraction of the drawn page height below its top edge.
    fraction: f32,
    /// Horizontal viewport centre relative to the drawn page width.
    horizontal: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum JumpTarget {
    Opening,
    Page,
    Search,
    Zoom { vertical: f32, horizontal: f32 },
}

pub fn page_horizontal_offset(page_width: f32, anchor: f32, view_width: f32, width: f32) -> f32 {
    let page_left = (width - page_width) / 2.0;
    let max_x = (width - view_width).max(0.0);
    (page_left + anchor.clamp(0.0, 1.0) * page_width - view_width * 0.5).clamp(0.0, max_x)
}

/// Where a page was painted, so a pointer can be mapped back to its document.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageGeometry {
    pub page: usize,
    pub rect: egui::Rect,
    pub size: egui::Vec2,
}

impl PageGeometry {
    pub fn document_point(self, pointer: egui::Pos2) -> Option<egui::Pos2> {
        if !self.rect.contains(pointer) || !self.size.x.is_finite() || !self.size.y.is_finite() {
            return None;
        }
        let scale = self.rect.size() / self.size;
        if scale.x <= 0.0 || scale.y <= 0.0 {
            return None;
        }
        Some(egui::pos2(
            (pointer.x - self.rect.min.x) / scale.x,
            (pointer.y - self.rect.min.y) / scale.y,
        ))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Loading,
    Ready,
    Failed(&'static str),
}

#[derive(Clone, Copy, Debug)]
struct PageError {
    raster: [usize; 2],
    message: &'static str,
    display_limit: Option<usize>,
}

pub struct PreviewState {
    path: PathBuf,
    chat: ChatId,
    worker: Option<Worker>,
    started: bool,
    status: Status,
    pages: Vec<(f32, f32)>,
    page: usize,
    zoom: f32,
    jump: Option<(usize, JumpTarget)>,
    jump_generation: u64,
    /// An automatic first-match jump awaits acknowledgement but must not shift
    /// the current page if the reader steps manually before that frame draws.
    auto_search_jump: bool,
    /// Zoom queued before this frame's scroll observation should anchor to the
    /// scrolled position once `observe_scroll` arrives.
    zoom_from_reading: bool,
    reading: Option<ReadingPosition>,
    requested: Option<(u64, usize, f32)>,
    /// Pages the current viewport may cache. A completion outside this set is
    /// stale and must not evict a page still on screen.
    candidates: Vec<usize>,
    rendered: VecDeque<(usize, f32, TextureHandle)>,
    cache_limit: usize,
    /// A render error belongs to the raster it produced. A narrower viewport
    /// can round a page down to zero rows within a 5% scale step, so the
    /// failed raster size must decide whether a retry is the same attempt.
    page_errors: HashMap<usize, PageError>,
    next_request: u64,
    text: Vec<Vec<TextGlyph>>,
    index_complete: bool,
    index_partial: bool,
    search_open: bool,
    query: String,
    matches: Vec<SearchMatch>,
    active_match: usize,
    selection: Option<(TextCursor, TextCursor)>,
    selection_visible: bool,
}

impl PreviewState {
    pub fn new(path: PathBuf, chat: ChatId) -> Self {
        let mut state = Self {
            worker: None,
            started: false,
            path,
            chat,
            status: Status::Loading,
            pages: Vec::new(),
            page: 0,
            zoom: 1.0,
            jump: None,
            jump_generation: 0,
            auto_search_jump: false,
            zoom_from_reading: false,
            reading: None,
            requested: None,
            candidates: Vec::new(),
            rendered: VecDeque::new(),
            cache_limit: CACHED_PAGES,
            page_errors: HashMap::new(),
            next_request: 0,
            text: Vec::new(),
            index_complete: false,
            index_partial: false,
            search_open: false,
            query: String::new(),
            matches: Vec::new(),
            active_match: 0,
            selection: None,
            selection_visible: false,
        };
        state.set_jump(0, JumpTarget::Opening);
        state
    }

    fn set_jump(&mut self, page: usize, target: JumpTarget) {
        self.jump_generation = self.jump_generation.wrapping_add(1);
        self.jump = Some((page, target));
        self.auto_search_jump = false;
        self.zoom_from_reading = false;
    }

    /// A page or zoom chosen by the reader takes priority over a first match
    /// discovered or typed in the same frame. The opening jump does not.
    fn jump_to_first_match(&mut self) {
        if !matches!(
            self.jump,
            Some((_, JumpTarget::Page | JumpTarget::Zoom { .. }))
        ) && let Some(first) = self.matches.first()
        {
            self.set_jump(first.page, JumpTarget::Search);
            self.auto_search_jump = true;
        }
    }

    pub fn search_id() -> egui::Id {
        egui::Id::unique("pdf-search")
    }

    /// The document canvas. Enter belongs to the viewer when this has focus.
    pub fn document_id() -> egui::Id {
        egui::Id::unique("pdf-document-canvas")
    }

    pub fn start(&mut self, ctx: &egui::Context) {
        if self.started {
            return;
        }
        self.started = true;
        match Worker::spawn(&self.path, ctx.clone()) {
            Ok(worker) => self.worker = Some(worker),
            Err(_) => self.status = Status::Failed("The PDF viewer could not be started."),
        }
    }

    pub fn poll(&mut self, ctx: &egui::Context) {
        self.start(ctx);
        loop {
            let event = match self.worker.as_ref().map(Worker::next_event) {
                Some(Ok(event)) => event,
                Some(Err(std::sync::mpsc::TryRecvError::Empty)) | None => break,
                Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                    self.worker = None;
                    self.status = Status::Failed("The PDF preview stopped unexpectedly.");
                    break;
                }
            };
            if !self.handle_event(ctx, event) {
                break;
            }
        }
    }

    /// Applies one worker event. Returns false when the preview worker must be dropped.
    fn handle_event(&mut self, ctx: &egui::Context, event: Event) -> bool {
        match event {
            Event::Ready(pages) => {
                self.pages = pages;
                self.status = Status::Ready;
            }
            Event::Text {
                first_page,
                pages,
                complete,
                partial,
            } => self.add_text(first_page, pages, complete, partial),
            Event::Rendered {
                request,
                page,
                image,
            } => {
                let Some((id, requested, scale)) = self.requested else {
                    return true;
                };
                if id != request {
                    return true;
                }
                self.requested = None;
                if requested != page || self.candidates.binary_search(&page).is_err() {
                    return true;
                }
                let max_side = ctx.input(|input| input.max_texture_side);
                if image.size[0] == 0
                    || image.size[1] == 0
                    || image.size[0] > max_side
                    || image.size[1] > max_side
                {
                    let raster = self
                        .pages
                        .get(page)
                        .copied()
                        .map_or([0, 0], |page| raster_size(page, scale));
                    let display_limit =
                        (image.size[0] > max_side || image.size[1] > max_side).then_some(max_side);
                    self.page_errors.insert(
                        page,
                        PageError {
                            raster,
                            message: "This PDF page is too large for this display.",
                            display_limit,
                        },
                    );
                    return true;
                }
                self.rendered.retain(|(cached, _, _)| *cached != page);
                self.rendered.push_back((
                    page,
                    scale,
                    ctx.load_texture(
                        format!("pdf-page-{request}"),
                        image,
                        egui::TextureOptions::LINEAR,
                    ),
                ));
                while self.rendered.len() > self.cache_limit {
                    self.rendered.pop_front();
                }
            }
            Event::Failed {
                request: None,
                message,
            } => {
                self.worker = None;
                self.status = Status::Failed(message);
                return false;
            }
            Event::Failed {
                request: Some(id),
                message,
            } => {
                if let Some((request_id, page, scale)) = self.requested
                    && request_id == id
                {
                    self.requested = None;
                    let raster = self
                        .pages
                        .get(page)
                        .copied()
                        .map_or([0, 0], |page| raster_size(page, scale));
                    self.page_errors.insert(
                        page,
                        PageError {
                            raster,
                            message,
                            display_limit: None,
                        },
                    );
                }
            }
        }
        true
    }

    pub fn request_visible(
        &mut self,
        viewport: egui::Vec2,
        pixels_per_point: f32,
        max_texture_side: usize,
        visible: std::ops::Range<usize>,
    ) {
        // Every sheet the paint loop draws is a candidate. The resident cache
        // grows with the visible range so these pages cannot evict one another
        // before their raster arrives. Trim it even when every candidate
        // already has a texture, so a shorter viewport frees its old sheets.
        self.cache_limit = cache_limit(&visible);
        let nearby = [visible.end, visible.start.saturating_sub(1)];
        // Keep the visible pages first in request order. Only one raster can
        // be pending, so an offscreen neighbor must not delay what is on screen.
        let request_order: Vec<_> = visible
            .clone()
            .chain(nearby)
            .filter(|&page| page < self.pages.len())
            .collect();
        let mut candidates = request_order.clone();
        candidates.sort_unstable();
        candidates.dedup();
        self.candidates = candidates.clone();
        self.rendered
            .retain(|(page, _, _)| candidates.binary_search(page).is_ok());
        if self.requested.is_some() {
            return;
        }
        let Some((page, scale)) = request_order.iter().find_map(|&page| {
            let (width, height) = self.pages[page];
            let scale = pdf::render_scale_with_side(
                width,
                height,
                fit_scale((width, height), viewport) * self.zoom * pixels_per_point,
                max_texture_side,
            )?;
            let same_error = self.page_errors.get(&page).is_some_and(|error| {
                error.raster == raster_size((width, height), scale)
                    && error
                        .display_limit
                        .is_none_or(|limit| max_texture_side <= limit)
            });
            (!same_error
                && !self.rendered.iter().any(|(cached, rendered_scale, _)| {
                    *cached == page && (scale - rendered_scale).abs() < scale * 0.05
                }))
            .then_some((page, scale))
        }) else {
            return;
        };
        // Keep visible pages ahead of old pages in the eviction order.
        self.rendered
            .make_contiguous()
            .sort_by_key(|(page, _, _)| candidates.binary_search(page).is_ok());
        self.next_request = self.next_request.wrapping_add(1);
        let request = Request {
            id: self.next_request,
            page,
            scale,
        };
        if self
            .worker
            .as_ref()
            .is_some_and(|worker| worker.request(request))
        {
            self.requested = Some((self.next_request, page, scale));
            // A retry at another raster has started. Its own failure will be
            // recorded; the old failure must not show while it renders.
            self.page_errors.remove(&page);
        }
    }

    pub fn move_page(&mut self, step: i8) {
        let from = if self.auto_search_jump {
            self.page
        } else {
            self.jump.map_or(self.page, |(page, _)| page)
        };
        let Some(next) = from.checked_add_signed(isize::from(step)) else {
            return;
        };
        if next < self.pages.len() {
            self.page = next;
            self.set_jump(next, JumpTarget::Page);
        }
    }

    pub fn zoom_by(&mut self, factor: f32) {
        if factor.is_finite() && factor > 0.0 {
            self.set_zoom((self.zoom * factor).clamp(0.25, 4.0));
        }
    }

    pub fn fit(&mut self) {
        self.set_zoom(1.0);
    }

    fn set_zoom(&mut self, zoom: f32) {
        // A clamped zoom is not a navigation. Requeueing a jump would pull a
        // reader partway down the page back to its top without a new scale.
        if zoom == self.zoom {
            return;
        }
        self.zoom = zoom;
        let active_jump = (!self.auto_search_jump).then_some(self.jump).flatten();
        let from_reading = active_jump.is_none() || self.zoom_from_reading;
        let (page, vertical, horizontal) = match active_jump {
            Some((
                page,
                JumpTarget::Zoom {
                    vertical,
                    horizontal,
                },
            )) => (page, vertical, horizontal),
            Some((page, _)) => (page, 0.0, 0.5),
            None => self
                .reading
                .filter(|r| r.page == self.page)
                .map_or((self.page, 0.0, 0.5), |r| {
                    (self.page, r.fraction, r.horizontal)
                }),
        };
        self.set_jump(
            page,
            JumpTarget::Zoom {
                vertical,
                horizontal,
            },
        );
        self.zoom_from_reading = from_reading;
        self.page_errors.clear();
        // A raster still in flight belongs to the old size. Dropping its id
        // makes the matching failure or image arrive as stale.
        self.requested = None;
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn chat(&self) -> &str {
        &self.chat
    }

    pub fn page(&self) -> usize {
        self.page
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    pub fn page_dimensions(&self, page: usize) -> egui::Vec2 {
        self.pages
            .get(page)
            .map_or(egui::Vec2::ZERO, |&(width, height)| {
                egui::vec2(width, height)
            })
    }

    pub fn layout(&self, viewport: egui::Vec2) -> Vec<egui::Rect> {
        let mut top = 0.0;
        self.pages
            .iter()
            .map(|&(width, height)| {
                let size =
                    egui::vec2(width, height) * (fit_scale((width, height), viewport) * self.zoom);
                let rect = egui::Rect::from_min_size(egui::pos2(0.0, top), size);
                top += size.y + PAGE_GAP;
                rect
            })
            .collect()
    }

    /// Returns the page, its scroll target, and the
    /// generation the view drew. The view reads this without consuming it;
    /// `App` acknowledges that generation after the frame, once the view has
    /// used it for the scroll offset. A newer jump queued in the same frame
    /// has a different generation and must survive the older acknowledgement.
    /// Page buttons must land at the top even when a match is active on that
    /// page.
    pub fn pending_jump(&self) -> Option<(usize, JumpTarget, u64)> {
        self.jump
            .map(|(page, target)| (page, target, self.jump_generation))
    }

    pub fn acknowledge_jump(&mut self, generation: u64) {
        if self.jump_generation == generation
            && let Some((page, _)) = self.jump.take()
        {
            self.page = page;
            self.auto_search_jump = false;
            self.zoom_from_reading = false;
        }
    }

    /// Records the position observed after drawing. Returns whether the page
    /// changed, so the window can wake for the next frame.
    pub fn observe_scroll(
        &mut self,
        viewport: egui::Vec2,
        page: usize,
        fraction: f32,
        horizontal: f32,
        selection_visible: bool,
    ) -> bool {
        let fraction = fraction.clamp(0.0, 1.0);
        let horizontal = horizontal.clamp(0.0, 1.0);
        self.selection_visible = selection_visible;
        self.reading = Some(ReadingPosition {
            viewport,
            page,
            fraction,
            horizontal,
        });
        if self.zoom_from_reading
            && let Some((
                jump_page,
                JumpTarget::Zoom {
                    vertical: jump_fraction,
                    horizontal: jump_horizontal,
                },
            )) = &mut self.jump
        {
            *jump_page = page;
            *jump_fraction = fraction;
            *jump_horizontal = horizontal;
            self.zoom_from_reading = false;
            let changed = self.page != page;
            self.page = page;
            return changed;
        }
        // An older observation from this same frame must not undo a page the
        // reader just asked for. Keep the reading position for reflow.
        if self.jump.is_some() {
            return false;
        }
        let changed = self.page != page;
        self.page = page;
        changed
    }

    /// Where to put the scroll offset when the viewport changed and there was
    /// no explicit jump. The position is kept on the same page at the same
    /// horizontal anchor and vertical fraction, rather than centering or using
    /// the old absolute offset.
    pub fn restored_offset(
        &self,
        pages: &[egui::Rect],
        viewport: egui::Vec2,
        width: f32,
    ) -> Option<egui::Vec2> {
        let reading = self.reading?;
        if reading.viewport == viewport {
            return None;
        }
        let page = pages.get(reading.page)?;
        Some(egui::vec2(
            page_horizontal_offset(page.width(), reading.horizontal, viewport.x, width),
            page.top() + page.height() * reading.fraction,
        ))
    }

    pub fn zoom(&self) -> f32 {
        self.zoom
    }

    pub fn status(&self) -> Status {
        self.status
    }

    pub fn page_error(&self, page: usize) -> Option<&'static str> {
        self.page_errors.get(&page).map(|error| error.message)
    }

    /// Rebinds a surviving preview to a newly created window. Its document and
    /// search state stay, while textures belong to the old egui context and
    /// the worker must wake the live one when a page finishes.
    pub fn attach(&mut self, ctx: &egui::Context) {
        self.clear_textures();
        self.page_errors
            .retain(|_, error| error.display_limit.is_none());
        if let Some(worker) = &self.worker {
            worker.set_context(ctx.clone());
        }
    }

    /// Drops textures tied to a previous egui context. The preview and its
    /// search state stay; the visible pages are rastered again in the new one.
    pub fn clear_textures(&mut self) {
        self.rendered.clear();
        self.requested = None;
    }

    pub fn texture(&self, page: usize) -> Option<&TextureHandle> {
        self.rendered
            .iter()
            .find(|(cached, _, _)| *cached == page)
            .map(|(_, _, texture)| texture)
    }

    pub fn set_text(&mut self, text: Vec<Vec<TextGlyph>>) {
        if self.text == text && self.index_complete && !self.index_partial {
            return;
        }
        self.text = text;
        self.index_complete = true;
        self.index_partial = false;
        self.selection = None;
        self.selection_visible = false;
        self.recompute_matches();
    }

    /// Merges one worker batch. Search stays usable while indexing continues,
    /// and a query typed before the first batch gets its jump as soon as it
    /// finds a match.
    fn add_text(
        &mut self,
        first_page: usize,
        pages: Vec<Vec<TextGlyph>>,
        complete: bool,
        partial: bool,
    ) {
        // A later batch often only appends pages the reader has not selected.
        // Remember what the endpoints pointed at, so an untouched selection
        // survives while one whose glyphs are replaced does not.
        let selection_glyphs = self.selection.map(|(first, second)| {
            let at = |cursor: TextCursor| {
                self.text
                    .get(cursor.page)
                    .and_then(|page| page.get(cursor.glyph))
                    .cloned()
            };
            (first, at(first), second, at(second))
        });
        let active = self.matches.get(self.active_match).cloned();
        let had_matches = !self.matches.is_empty();
        // A worker batch of empty pages only lengthens the page list. No
        // glyph changed, so rebuilding would discard matches from earlier
        // pages and their active result for no reason.
        let empty_append =
            first_page > 0 && first_page >= self.text.len() && pages.iter().all(Vec::is_empty);
        let text_changed = if empty_append {
            false
        } else if first_page == 0 {
            self.text.len() != pages.len()
                || self.text.iter().zip(&pages).any(|(old, new)| old != new)
        } else {
            self.text.len() < first_page + pages.len()
                || pages
                    .iter()
                    .enumerate()
                    .any(|(offset, page)| self.text.get(first_page + offset) != Some(page))
        };
        if first_page == 0 {
            self.text = pages;
        } else {
            let end = first_page + pages.len();
            if self.text.len() < end {
                self.text.resize_with(end, Vec::new);
            }
            for (offset, page) in pages.into_iter().enumerate() {
                self.text[first_page + offset] = page;
            }
        }
        // `complete` means the whole document was walked. `partial` says the
        // glyph budget cut some pages short, so search can be finished yet
        // still incomplete.
        self.index_complete = complete;
        self.index_partial = partial;
        if let Some((first, first_glyph, second, second_glyph)) = selection_glyphs {
            let holds = |cursor: TextCursor, old: Option<TextGlyph>| {
                old.is_some_and(|old| {
                    self.text
                        .get(cursor.page)
                        .and_then(|page| page.get(cursor.glyph))
                        == Some(&old)
                })
            };
            if !holds(first, first_glyph) || !holds(second, second_glyph) {
                self.selection = None;
                self.selection_visible = false;
            }
        }
        if text_changed {
            self.recompute_matches();
            if let Some(active) = active
                && let Some(index) = self.matches.iter().position(|found| {
                    found.page == active.page
                        && found.start == active.start
                        && found.owners == active.owners
                })
            {
                self.active_match = index;
            }
            if !had_matches {
                self.jump_to_first_match();
            }
        }
    }

    pub fn index_complete(&self) -> bool {
        self.index_complete
    }

    pub fn index_partial(&self) -> bool {
        self.index_partial
    }

    pub fn search_open(&self) -> bool {
        self.search_open
    }

    pub fn open_search(&mut self) {
        self.search_open = true;
    }

    pub fn close_search(&mut self) {
        self.search_open = false;
        self.query.clear();
        self.clear_search_jump();
        self.recompute_matches();
    }

    fn clear_search_jump(&mut self) {
        if matches!(self.jump, Some((_, JumpTarget::Search))) {
            self.jump = None;
            self.auto_search_jump = false;
        }
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn set_query(&mut self, query: String) {
        if query != self.query {
            self.clear_search_jump();
        }
        if !query.is_empty() {
            self.search_open = true;
        }
        self.query = query;
        self.recompute_matches();
        self.jump_to_first_match();
    }

    pub fn match_count(&self) -> usize {
        self.matches.len()
    }

    /// One-based for display. Zero means no matches.
    pub fn active_match(&self) -> usize {
        if self.matches.is_empty() {
            0
        } else {
            self.active_match + 1
        }
    }

    pub fn step_match(&mut self, step: i8) {
        if self.matches.is_empty() {
            return;
        }
        let count = self.matches.len() as i64;
        let next = (self.active_match as i64 + i64::from(step)).rem_euclid(count);
        self.active_match = next as usize;
        self.set_jump(self.matches[next as usize].page, JumpTarget::Search);
    }

    pub fn has_selection(&self) -> bool {
        self.selection.is_some()
    }

    pub fn selection_visible(&self) -> bool {
        self.selection_visible
    }

    pub fn clear_selection(&mut self) {
        self.selection = None;
        self.selection_visible = false;
    }

    pub fn selection_text(&self) -> Option<String> {
        let (start, end) = self.normalized_selection()?;
        let mut text = String::new();
        for page in start.page..=end.page {
            let glyphs = self.text.get(page)?;
            if glyphs.is_empty() {
                continue;
            }
            if page > start.page && !text.is_empty() {
                text.push('\n');
            }
            let first = if page == start.page { start.glyph } else { 0 };
            let last = if page == end.page {
                end.glyph.min(glyphs.len().saturating_sub(1))
            } else {
                glyphs.len().saturating_sub(1)
            };
            if first > last {
                continue;
            }
            let mut prev: Option<&TextGlyph> = None;
            for glyph in glyphs[first..=last].iter() {
                if let Some(previous) = prev {
                    if line_changed(previous, glyph) && !text.ends_with('\n') {
                        text.push('\n');
                    } else if glyph.inferred_space {
                        text.push(' ');
                    }
                }
                text.push_str(&glyph.text);
                prev = Some(glyph);
            }
        }
        Some(text)
    }

    pub fn hits_text(&self, pointer: egui::Pos2, pages: &[PageGeometry]) -> bool {
        self.exact_cursor(pointer, pages).is_some()
    }

    fn exact_cursor(&self, pointer: egui::Pos2, pages: &[PageGeometry]) -> Option<TextCursor> {
        pages.iter().find_map(|geometry| {
            let document = geometry.document_point(pointer)?;
            let glyphs = self.text.get(geometry.page)?;
            glyphs
                .iter()
                .enumerate()
                .rev()
                .find(|(_, glyph)| glyph.rect.contains(document))
                .map(|(glyph, _)| TextCursor {
                    page: geometry.page,
                    glyph,
                })
        })
    }

    fn nearest_cursor(&self, pointer: egui::Pos2, pages: &[PageGeometry]) -> Option<TextCursor> {
        pages.iter().find_map(|geometry| {
            let document = geometry.document_point(pointer)?;
            let glyphs = self.text.get(geometry.page)?;
            glyphs
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| {
                    glyph_distance(a, document).total_cmp(&glyph_distance(b, document))
                })
                .map(|(glyph, _)| TextCursor {
                    page: geometry.page,
                    glyph,
                })
        })
    }

    /// Starts or extends a selection from a screen pointer. Returns whether
    /// the pointer landed on extractable text, so the UI can claim the drag.
    pub fn select(&mut self, pointer: egui::Pos2, pages: &[PageGeometry], extend: bool) -> bool {
        let cursor = self.exact_cursor(pointer, pages).or_else(|| {
            (extend && self.selection.is_some())
                .then(|| self.nearest_cursor(pointer, pages))
                .flatten()
        });
        let Some(cursor) = cursor else {
            // A fresh press on empty paper ends the old selection; extending
            // past the last glyph keeps it.
            if !extend {
                self.selection = None;
            }
            return false;
        };
        if extend && let Some((anchor, _)) = self.selection {
            self.selection = Some((anchor, cursor));
        } else {
            self.selection = Some((cursor, cursor));
        }
        true
    }

    pub fn active_match_rect(&self, page: usize) -> Option<egui::Rect> {
        let found = self.matches.get(self.active_match)?;
        if found.page != page {
            return None;
        }
        union_owned_rects(self.text.get(page)?, &found.owners)
    }

    /// Inactive first, active last, so the UI paints the current result over
    /// the others. A result spanning lines is one highlight per line, so the
    /// gap between baselines is not painted as if it were matched text.
    pub fn match_rects(&self, page: usize) -> Vec<(egui::Rect, bool)> {
        let Some(glyphs) = self.text.get(page) else {
            return Vec::new();
        };
        let mut inactive = Vec::new();
        let mut active = None;
        for (index, found) in self.matches.iter().enumerate() {
            if found.page != page {
                continue;
            }
            let rects = match_line_rects(glyphs, &found.owners);
            if index == self.active_match {
                active = Some(rects);
            } else {
                inactive.extend(rects.into_iter().map(|rect| (rect, false)));
            }
        }
        if let Some(rects) = active {
            inactive.extend(rects.into_iter().map(|rect| (rect, true)));
        }
        inactive
    }

    pub fn selection_rects(&self, page: usize) -> Vec<egui::Rect> {
        let Some((start, end)) = self.normalized_selection() else {
            return Vec::new();
        };
        if page < start.page || page > end.page {
            return Vec::new();
        }
        let Some(glyphs) = self.text.get(page) else {
            return Vec::new();
        };
        if glyphs.is_empty() {
            return Vec::new();
        }
        let first = if page == start.page {
            start.glyph.min(glyphs.len() - 1)
        } else {
            0
        };
        let last = if page == end.page {
            end.glyph.min(glyphs.len() - 1)
        } else {
            glyphs.len() - 1
        };
        if first > last {
            return Vec::new();
        }
        glyphs[first..=last]
            .iter()
            .map(|glyph| glyph.rect)
            .collect()
    }

    fn normalized_selection(&self) -> Option<(TextCursor, TextCursor)> {
        self.selection.map(|(first, second)| {
            if first <= second {
                (first, second)
            } else {
                (second, first)
            }
        })
    }

    fn recompute_matches(&mut self) {
        self.matches.clear();
        self.active_match = 0;
        let mapper = CaseMapper::new();
        let normalizer = DecomposingNormalizerBorrowed::new_nfd();
        let classes = CanonicalCombiningClassMapBorrowed::new();
        // Canonical caseless matching is NFD(fold(NFD(text))). A folded mark
        // can become a starter, so both normalizations have to see the whole
        // page: each character carries its glyph through both reorderings.
        let nfd_query = normalizer.normalize(&self.query);
        let folded_query = mapper.fold_string(&nfd_query);
        let needle = normalizer.normalize(&folded_query).into_owned();
        if needle.is_empty() {
            return;
        }
        for (page, glyphs) in self.text.iter().enumerate() {
            let mut decomposed = Vec::new();
            let mut previous: Option<&TextGlyph> = None;
            for (index, glyph) in glyphs.iter().enumerate() {
                if glyph.inferred_space
                    || previous.is_some_and(|prev| {
                        line_changed(prev, glyph)
                            && !prev.text.chars().last().is_some_and(char::is_whitespace)
                            && !glyph.text.chars().next().is_some_and(char::is_whitespace)
                    })
                {
                    // Inferred word and line boundaries are both searchable,
                    // but neither owns part of the next painted glyph.
                    decomposed.push((' ', NO_GLYPH));
                }
                for c in normalizer.normalize(&glyph.text).chars() {
                    decomposed.push((c, index));
                }
                previous = Some(glyph);
            }
            let nfd = canonical_order(decomposed, &classes);
            let mut folded_chars = Vec::new();
            for (c, owner) in nfd {
                let original = c.to_string();
                let folded = mapper.fold_string(&original);
                for folded_char in folded.chars() {
                    let case_folded = folded_char.to_string();
                    let refolded = normalizer.normalize(&case_folded);
                    for c in refolded.chars() {
                        folded_chars.push((c, owner));
                    }
                }
            }
            let ordered = canonical_order(folded_chars, &classes);

            let mut folded = String::new();
            let mut owners = Vec::with_capacity(ordered.len());
            for (c, owner) in ordered {
                // `String::find` returns a byte offset, so every UTF-8 byte of
                // a decomposed char needs the glyph that produced it.
                let mut encoded = [0; 4];
                for _ in c.encode_utf8(&mut encoded).as_bytes() {
                    owners.push(owner);
                }
                folded.push(c);
            }
            let mut from = 0;
            while let Some(offset) = folded[from..].find(&needle) {
                let start = from + offset;
                let end = start + needle.len();
                let Some(matched) = owners.get(start..end) else {
                    break;
                };
                if matched.iter().any(|&owner| owner != NO_GLYPH) {
                    self.matches.push(SearchMatch {
                        page,
                        start,
                        owners: matched.to_vec(),
                    });
                }
                from = end;
            }
        }
    }
}

/// NFD order for already decomposed characters, keeping the glyph that
/// produced each one. Stable sorting leaves equal combining classes in the
/// order the PDF wrote them.
fn canonical_order(
    chars: Vec<(char, usize)>,
    classes: &CanonicalCombiningClassMapBorrowed,
) -> Vec<(char, usize)> {
    let mut ordered = Vec::with_capacity(chars.len());
    let mut marks = Vec::new();
    for (c, owner) in chars {
        let class = classes.get_u8(c);
        if class == 0 {
            marks.sort_by_key(|&(_, _, class)| class);
            ordered.extend(marks.drain(..).map(|(c, owner, _)| (c, owner)));
            ordered.push((c, owner));
        } else {
            marks.push((c, owner, class));
        }
    }
    marks.sort_by_key(|&(_, _, class)| class);
    ordered.extend(marks.into_iter().map(|(c, owner, _)| (c, owner)));
    ordered
}

/// Whether two adjacent glyphs sit on different text baselines. Measure
/// perpendicular to the baseline so a rotated run still advances along it,
/// but compare both directions first: a horizontal run and a vertical run can
/// begin at the same device point with zero perpendicular displacement.
fn line_changed(previous: &TextGlyph, glyph: &TextGlyph) -> bool {
    let direction = |text: &TextGlyph| {
        let (x, y) = text.baseline;
        let length = x.hypot(y);
        if length > 0.0 {
            (x / length, y / length)
        } else {
            (1.0, 0.0)
        }
    };
    let (px, py) = direction(previous);
    let (gx, gy) = direction(glyph);
    if px * gx + py * gy < 0.98 {
        return true;
    }
    let (bx, by) = (px, py);
    let line_height = if bx.abs() >= by.abs() {
        previous.rect.height().max(glyph.rect.height())
    } else {
        previous.rect.width().max(glyph.rect.width())
    };
    if line_height <= 0.0 {
        return false;
    }
    let dx = glyph.origin.0 - previous.origin.0;
    let dy = glyph.origin.1 - previous.origin.1;
    (dx * by - dy * bx).abs() > line_height * 0.55
}

fn glyph_distance(glyph: &TextGlyph, point: egui::Pos2) -> f32 {
    let rect = glyph.rect;
    // Displacement from the closest point keeps the side of the glyph the
    // pointer is on. An unsigned distance would make a point across the line
    // look like it advanced along it for diagonal baselines.
    let dx = point.x - point.x.clamp(rect.min.x, rect.max.x);
    let dy = point.y - point.y.clamp(rect.min.y, rect.max.y);
    let (bx, by) = glyph.baseline;
    let length = bx.hypot(by);
    let (bx, by) = if length > 0.0 {
        (bx / length, by / length)
    } else {
        (1.0, 0.0)
    };
    // Weight the distance across the text line more than the distance along
    // it, so a rotated run keeps a drag on its own line.
    let along = (dx * bx + dy * by).abs();
    let across = (dy * bx - dx * by).abs();
    across * 4.0 + along
}

fn union_owned_rects(glyphs: &[TextGlyph], owners: &[usize]) -> Option<egui::Rect> {
    owners
        .iter()
        .filter_map(|&index| glyphs.get(index).map(|g| g.rect))
        .reduce(egui::Rect::union)
}

/// One rectangle per contiguous run on one baseline in a match. Canonical
/// reordering can make the owners non-contiguous, so an unmatched glyph between
/// two matched ones must stay unpainted. The synthetic space at a line change
/// owns no painted glyph, so splitting there keeps whole lines together.
fn match_line_rects(glyphs: &[TextGlyph], owners: &[usize]) -> Vec<egui::Rect> {
    let mut indices: Vec<usize> = owners
        .iter()
        .copied()
        .filter(|&index| index < glyphs.len())
        .collect();
    indices.sort_unstable();
    indices.dedup();
    let mut rects: Vec<egui::Rect> = Vec::new();
    let mut previous: Option<usize> = None;
    for index in indices {
        let glyph = &glyphs[index];
        if let Some(last) = previous
            && index == last + 1
            && !glyph.inferred_space
            && !line_changed(&glyphs[last], glyph)
            && let Some(rect) = rects.last_mut()
        {
            *rect = rect.union(glyph.rect);
        } else {
            rects.push(glyph.rect);
        }
        previous = Some(index);
    }
    rects
}

fn cache_limit(visible: &std::ops::Range<usize>) -> usize {
    (visible.end.saturating_sub(visible.start) + 2).max(CACHED_PAGES)
}

/// Hayro truncates `render_dimensions * scale` to integer pixels. Failed
/// requests must be keyed by those pixels, not by the floating scale.
fn raster_size(page: (f32, f32), scale: f32) -> [usize; 2] {
    [(page.0 * scale) as usize, (page.1 * scale) as usize]
}

fn fit_scale(page: (f32, f32), viewport: egui::Vec2) -> f32 {
    (viewport.x / page.0)
        .min(viewport.y / page.1)
        .clamp(0.0001, 2.0)
}

pub fn key_action(key: Key, modifiers: Modifiers) -> Option<crate::model::Action> {
    let command = modifiers.command || modifiers.ctrl;
    match (command, key) {
        (true, Key::F) if !modifiers.alt && !modifiers.shift => Some(crate::model::Action::PdfFind),
        (true, Key::C) if !modifiers.alt && !modifiers.shift => {
            Some(crate::model::Action::PdfCopySelection)
        }
        (true, Key::Minus) if !modifiers.alt => Some(crate::model::Action::ZoomPdfBy(0.8)),
        (true, Key::Plus | Key::Equals) if !modifiers.alt => {
            Some(crate::model::Action::ZoomPdfBy(1.25))
        }
        (true, Key::Num0) if !modifiers.alt && !modifiers.shift => {
            Some(crate::model::Action::FitPdf)
        }
        (false, Key::Enter) if !modifiers.any() => Some(crate::model::Action::PdfMatch(1)),
        (false, Key::Enter) if modifiers.shift && !modifiers.alt && !command => {
            Some(crate::model::Action::PdfMatch(-1))
        }
        (false, Key::F3) if !modifiers.alt && !command && !modifiers.shift => {
            Some(crate::model::Action::PdfMatch(1))
        }
        (false, Key::F3) if modifiers.shift && !modifiers.alt && !command => {
            Some(crate::model::Action::PdfMatch(-1))
        }
        // A US `+` arrives as Plus with Shift held; the unshifted key is
        // Equals. Neither may carry Ctrl, Command or Alt here.
        (false, Key::Plus) | (false, Key::Equals) if !command && !modifiers.alt => {
            Some(crate::model::Action::ZoomPdfBy(1.25))
        }
        (false, Key::Minus) if !modifiers.any() => Some(crate::model::Action::ZoomPdfBy(0.8)),
        (false, Key::Num0) if !modifiers.any() => Some(crate::model::Action::FitPdf),
        (false, Key::ArrowLeft | Key::PageUp) if !modifiers.any() => {
            Some(crate::model::Action::PdfPage(-1))
        }
        (false, Key::ArrowRight | Key::PageDown) if !modifiers.any() => {
            Some(crate::model::Action::PdfPage(1))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::vec2;

    #[test]
    fn navigation_and_zoom_stay_in_bounds() {
        let path = PathBuf::from("fixture.pdf");
        let mut state = PreviewState {
            path,
            chat: "chat".into(),
            worker: None,
            started: true,
            status: Status::Ready,
            pages: vec![(200.0, 300.0), (300.0, 200.0)],
            page: 0,
            zoom: 1.0,
            jump: None,
            jump_generation: 0,
            auto_search_jump: false,
            zoom_from_reading: false,
            reading: None,
            requested: None,
            candidates: Vec::new(),
            rendered: VecDeque::new(),
            cache_limit: CACHED_PAGES,
            page_errors: HashMap::new(),
            next_request: 0,
            text: Vec::new(),
            index_complete: false,
            index_partial: false,
            search_open: false,
            query: String::new(),
            matches: Vec::new(),
            active_match: 0,
            selection: None,
            selection_visible: false,
        };
        state.move_page(-1);
        assert_eq!(state.page(), 0);
        state.move_page(1);
        assert_eq!(state.page(), 1);
        assert_eq!(take_jump(&mut state), Some((1, false)));
        state.move_page(1);
        assert_eq!(state.page(), 1);
        state.zoom_by(2.0);
        assert_eq!(state.zoom(), 2.0);
        let zoom_jump = state
            .pending_jump()
            .expect("zoom restores a reading position");
        state.acknowledge_jump(zoom_jump.2);
        state.zoom_by(4.0);
        assert_eq!(state.zoom(), 4.0);
        let max_jump = state
            .pending_jump()
            .expect("the new zoom restores a reading position");
        state.acknowledge_jump(max_jump.2);
        state.zoom_by(2.0);
        assert_eq!(state.zoom(), 4.0);
        assert_eq!(
            state.pending_jump(),
            None,
            "a clamped zoom does not move the reading position"
        );
        state.fit();
        assert_eq!(state.zoom(), 1.0);
        let fit_jump = state
            .pending_jump()
            .expect("fit restores a reading position");
        assert_ne!(
            zoom_jump.2, fit_jump.2,
            "each navigation gets a fresh generation"
        );
    }

    #[test]
    fn reflow_restores_the_top_page_and_its_offset_fraction() {
        let mut state = test_state();
        state.pages = vec![(600.0, 800.0); 30];
        let before = vec2(600.0, 712.0);
        let after = vec2(600.0, 672.0);
        acknowledge_pending(&mut state);
        assert!(state.observe_scroll(before, 19, 0.25, 0.5, false));
        assert_eq!(state.page(), 19);
        let pages = state.layout(after);
        let width = pages
            .iter()
            .map(|page| page.width())
            .fold(after.x, f32::max);
        assert_eq!(
            state.restored_offset(&pages, after, width),
            Some(vec2(
                (width - after.x) / 2.0,
                pages[19].top() + pages[19].height() * 0.25
            ))
        );
        assert_eq!(state.restored_offset(&pages, before, width), None);

        // Panning to 70% of a zoomed page preserves that horizontal anchor when narrowing.
        state.zoom_by(2.0);
        acknowledge_pending(&mut state);
        let wide_before = vec2(600.0, 712.0);
        let narrow_after = vec2(400.0, 712.0);
        assert!(!state.observe_scroll(wide_before, 19, 0.25, 0.7, false));
        let zoomed_pages = state.layout(narrow_after);
        let zoomed_width = zoomed_pages
            .iter()
            .map(|page| page.width())
            .fold(narrow_after.x, f32::max);
        assert_eq!(
            state.restored_offset(&zoomed_pages, narrow_after, zoomed_width),
            Some(vec2(
                page_horizontal_offset(zoomed_pages[19].width(), 0.7, narrow_after.x, zoomed_width),
                zoomed_pages[19].top() + zoomed_pages[19].height() * 0.25
            ))
        );
    }

    #[test]
    fn plus_zooms_with_shift_but_not_with_alt() {
        let shift = Modifiers {
            shift: true,
            ..Modifiers::NONE
        };
        let alt = Modifiers {
            alt: true,
            ..Modifiers::NONE
        };
        assert_eq!(
            key_action(Key::Plus, shift),
            Some(crate::model::Action::ZoomPdfBy(1.25))
        );
        assert_eq!(
            key_action(Key::Equals, shift),
            Some(crate::model::Action::ZoomPdfBy(1.25))
        );
        assert_eq!(key_action(Key::Plus, alt), None);
        assert_eq!(key_action(Key::Equals, alt), None);
    }

    #[test]
    fn ctrl_zoom_shortcuts_have_matching_inverse_keys() {
        let command = Modifiers::COMMAND;
        assert_eq!(
            key_action(Key::Minus, command),
            Some(crate::model::Action::ZoomPdfBy(0.8))
        );
        assert_eq!(
            key_action(Key::Equals, command),
            Some(crate::model::Action::ZoomPdfBy(1.25))
        );
        assert_eq!(
            key_action(Key::Plus, command),
            Some(crate::model::Action::ZoomPdfBy(1.25))
        );
        assert_eq!(
            key_action(Key::Num0, command),
            Some(crate::model::Action::FitPdf)
        );
        let alt = Modifiers {
            alt: true,
            ..command
        };
        assert_eq!(key_action(Key::Minus, alt), None);
        assert_eq!(key_action(Key::Equals, alt), None);
        assert_eq!(key_action(Key::Num0, alt), None);
    }

    #[test]
    fn preview_keys_only_map_navigation_and_zoom() {
        assert_eq!(
            key_action(Key::ArrowRight, Modifiers::NONE),
            Some(crate::model::Action::PdfPage(1))
        );
        assert_eq!(
            key_action(Key::PageUp, Modifiers::NONE),
            Some(crate::model::Action::PdfPage(-1))
        );
        assert_eq!(
            key_action(Key::Num0, Modifiers::NONE),
            Some(crate::model::Action::FitPdf)
        );
        assert_eq!(key_action(Key::ArrowRight, Modifiers::SHIFT), None);
    }

    fn test_state() -> PreviewState {
        let mut state = PreviewState::new(PathBuf::from("fixture.pdf"), "chat".into());
        state.started = true;
        state.status = Status::Ready;
        state
    }

    fn take_jump(state: &mut PreviewState) -> Option<(usize, bool)> {
        let (page, target, generation) = state.pending_jump()?;
        state.acknowledge_jump(generation);
        Some((page, target == JumpTarget::Search))
    }

    fn acknowledge_pending(state: &mut PreviewState) {
        if let Some((_, _, generation)) = state.pending_jump() {
            state.acknowledge_jump(generation);
        }
    }

    fn glyph(page: usize, order: usize, text: &str, x: f32) -> TextGlyph {
        TextGlyph {
            page,
            order,
            text: text.into(),
            origin: (x, 16.0),
            baseline: (1.0, 0.0),
            rect: egui::Rect::from_min_max(egui::pos2(x, 0.0), egui::pos2(x + 10.0, 20.0)),
            inferred_space: false,
        }
    }

    #[test]
    fn partial_index_batches_merge_and_keep_search_live() {
        let mut state = test_state();
        acknowledge_pending(&mut state);
        state.set_query("later".into());
        state.add_text(0, vec![vec![glyph(0, 0, "early", 0.0)]], false, false);
        assert!(!state.index_complete());
        assert!(!state.index_partial());
        assert_eq!(state.match_count(), 0);
        state.add_text(1, vec![vec![glyph(1, 0, "later", 0.0)]], false, false);
        assert_eq!(state.match_count(), 1);
        assert_eq!(
            take_jump(&mut state),
            Some((1, true)),
            "a late match gets the first jump"
        );
        state.add_text(2, vec![Vec::new()], true, true);
        assert!(state.index_complete());
        assert!(state.index_partial());
        assert_eq!(state.match_count(), 1);
    }

    #[test]
    fn the_first_search_result_overrides_the_opening_jump() {
        let mut state = test_state();
        state.set_query("later".into());
        state.add_text(0, vec![vec![glyph(0, 0, "early", 0.0)]], false, false);
        state.add_text(1, vec![vec![glyph(1, 0, "later", 0.0)]], false, false);
        assert_eq!(
            take_jump(&mut state),
            Some((1, true)),
            "the default opening jump must not hide the first match"
        );
    }

    #[test]
    fn an_explicit_page_button_keeps_priority_over_search() {
        let mut state = test_state();
        state.pages = vec![(200.0, 300.0); 2];
        acknowledge_pending(&mut state);
        state.move_page(1);
        state.set_query("later".into());
        state.add_text(0, vec![vec![glyph(0, 0, "later", 0.0)]], false, false);
        assert_eq!(
            take_jump(&mut state),
            Some((1, false)),
            "a page button is not replaced by a match on another page"
        );
    }

    #[test]
    fn an_empty_batch_does_not_rebuild_matches() {
        let mut state = test_state();
        state.set_text(vec![vec![glyph(0, 0, "cat", 0.0)]]);
        state.set_query("cat".into());
        state.matches.push(SearchMatch {
            page: 0,
            start: 0,
            owners: vec![0],
        });
        assert_eq!(state.match_count(), 2);

        state.add_text(1, vec![Vec::new()], false, true);

        assert_eq!(
            state.match_count(),
            2,
            "an empty append keeps the built matches"
        );
        assert!(!state.index_complete());
        assert!(state.index_partial());
    }

    #[test]
    fn changing_the_query_cancels_only_search_jumps() {
        let mut state = test_state();
        state.set_text(vec![
            vec![glyph(0, 0, "needle", 0.0)],
            vec![glyph(1, 0, "other", 0.0)],
        ]);

        state.set_query("needle".into());
        state.set_query(String::new());
        assert_eq!(
            take_jump(&mut state),
            None,
            "a cleared query drops its pending search jump"
        );

        state.pages = vec![(200.0, 300.0), (200.0, 300.0)];
        state.move_page(1);
        state.set_query("missing".into());
        assert_eq!(
            take_jump(&mut state),
            Some((1, false)),
            "navigation jumps survive query changes"
        );

        state.set_query("needle".into());
        state.step_match(1);
        state.set_query("missing".into());
        assert_eq!(
            take_jump(&mut state),
            None,
            "step-match jumps are search jumps too"
        );

        state.set_query("later".into());
        state.add_text(2, vec![vec![glyph(2, 0, "later", 0.0)]], false, false);
        state.set_query(String::new());
        assert_eq!(
            take_jump(&mut state),
            None,
            "late-match jumps are search jumps too"
        );
    }

    #[test]
    fn page_buttons_keep_navigation_jumps_out_of_search_mode() {
        let mut state = test_state();
        state.pages = vec![(200.0, 300.0); 2];
        state.set_text(vec![
            vec![glyph(0, 0, "needle", 0.0)],
            vec![glyph(1, 0, "other", 0.0)],
        ]);
        state.set_query("needle".into());
        assert_eq!(take_jump(&mut state), Some((0, true)));
        state.step_match(0);
        state.move_page(1);
        assert_eq!(take_jump(&mut state), Some((1, false)));
        state.move_page(-1);
        assert_eq!(take_jump(&mut state), Some((0, false)));
    }

    #[test]
    fn a_page_jump_survives_a_match_found_in_the_same_frame() {
        for query_first in [false, true] {
            let mut state = test_state();
            state.pages = vec![(200.0, 300.0); 3];
            acknowledge_pending(&mut state);
            state.set_text(vec![vec![glyph(0, 0, "needle", 0.0)]]);
            if query_first {
                state.set_query("needle".into());
                state.move_page(2);
            } else {
                state.move_page(2);
                state.set_query("needle".into());
            }
            assert_eq!(
                state.pending_jump().map(|(page, target, _)| (page, target)),
                Some((2, JumpTarget::Page)),
                "an explicit page click must win in either action order"
            );
            assert!(state.active_match_rect(0).is_some());
        }
    }

    #[test]
    fn a_page_step_continues_from_the_page_reached_by_search() {
        let mut state = test_state();
        state.pages = vec![(200.0, 300.0); 5];
        acknowledge_pending(&mut state);
        state.set_text(vec![
            Vec::new(),
            Vec::new(),
            vec![glyph(2, 0, "needle", 0.0)],
        ]);
        state.set_query("needle".into());
        let (page, target, generation) = state.pending_jump().expect("the search jump is pending");
        assert_eq!((page, target), (2, JumpTarget::Search));
        // The view queues its scroll observation before the acknowledgement.
        assert!(!state.observe_scroll(vec2(200.0, 300.0), 0, 0.0, 0.5, false));
        state.acknowledge_jump(generation);
        assert_eq!(
            state.page(),
            2,
            "the acknowledged search jump sets the page"
        );
        state.move_page(1);
        assert_eq!(
            state.pending_jump().map(|(page, target, _)| (page, target)),
            Some((3, JumpTarget::Page)),
            "Page Down follows the match, not the page left behind"
        );
    }

    #[test]
    fn zoom_keeps_the_reading_fraction_but_page_jumps_start_at_the_top() {
        let mut state = test_state();
        state.pages = vec![(600.0, 800.0); 3];
        acknowledge_pending(&mut state);
        state.observe_scroll(vec2(600.0, 300.0), 1, 0.25, 0.8, false);
        state.zoom_by(1.25);
        state.zoom_by(1.25);
        assert_eq!(
            state.pending_jump().map(|(page, target, _)| (page, target)),
            Some((
                1,
                JumpTarget::Zoom {
                    vertical: 0.25,
                    horizontal: 0.8,
                }
            )),
            "a second zoom in the same frame keeps the same reading anchor"
        );
        let zoom = state.pending_jump().expect("the zoom jump is pending").2;
        state.acknowledge_jump(zoom);
        state.move_page(1);
        assert_eq!(
            state.pending_jump().map(|(page, target, _)| (page, target)),
            Some((2, JumpTarget::Page)),
            "a page button still lands at the top"
        );
    }

    #[test]
    fn a_scroll_observation_keeps_a_pending_jump() {
        let mut state = test_state();
        state.pages = vec![(200.0, 300.0); 2];
        state.move_page(1);
        assert!(!state.observe_scroll(vec2(200.0, 300.0), 0, 0.5, 0.5, false));
        let drawn = match state.pending_jump() {
            Some((1, JumpTarget::Page, generation)) => generation,
            other => panic!("unexpected jump: {other:?}"),
        };
        assert_eq!(state.page(), 1);
        state.acknowledge_jump(drawn);
        assert_eq!(state.pending_jump(), None);
    }

    #[test]
    fn acknowledging_a_drawn_jump_keeps_newer_navigation() {
        let mut state = test_state();
        state.pages = vec![(200.0, 300.0); 3];
        let drawn = state.pending_jump().expect("the opening jump is pending").2;
        state.move_page(2);
        let newer = state.pending_jump().expect("the page button jumps").2;
        assert_ne!(drawn, newer);
        state.page = 0;
        state.acknowledge_jump(drawn);
        assert_eq!(
            state.pending_jump(),
            Some((2, JumpTarget::Page, newer)),
            "an older acknowledgement must not discard the newer jump"
        );
        assert_eq!(state.page(), 0, "a stale acknowledgement must not move");
        state.acknowledge_jump(newer);
        assert_eq!(state.page(), 2, "the drawn jump becomes the current page");
        assert_eq!(state.pending_jump(), None);
    }

    #[test]
    fn search_does_not_join_words_on_separate_baselines() {
        let mut state = test_state();
        let first = glyph(0, 0, "cat", 0.0);
        let second = TextGlyph {
            page: 0,
            order: 1,
            text: "dog".into(),
            origin: (0.0, 60.0),
            baseline: (1.0, 0.0),
            rect: egui::Rect::from_min_max(egui::pos2(0.0, 44.0), egui::pos2(30.0, 64.0)),
            inferred_space: false,
        };
        state.set_text(vec![vec![first, second]]);
        state.set_query("catdog".into());
        assert_eq!(state.match_count(), 0);
        state.set_query("dog".into());
        assert_eq!(state.match_count(), 1);
    }

    #[test]
    fn rotated_baseline_does_not_insert_spaces_between_glyphs() {
        let mut state = test_state();
        let first = TextGlyph {
            page: 0,
            order: 0,
            text: "a".into(),
            origin: (100.0, 0.0),
            baseline: (0.0, 1.0),
            rect: egui::Rect::from_min_max(egui::pos2(80.0, 0.0), egui::pos2(100.0, 10.0)),
            inferred_space: false,
        };
        let second = TextGlyph {
            page: 0,
            order: 1,
            text: "a".into(),
            origin: (100.0, 10.0),
            baseline: (0.0, 1.0),
            rect: egui::Rect::from_min_max(egui::pos2(80.0, 10.0), egui::pos2(100.0, 20.0)),
            inferred_space: false,
        };
        state.set_text(vec![vec![first, second]]);
        state.set_query("aa".into());
        assert_eq!(
            state.match_count(),
            1,
            "advancing along the baseline is not a line break"
        );
        state.set_query("a a".into());
        assert_eq!(state.match_count(), 0);
    }

    #[test]
    fn perpendicular_writing_directions_break_a_word() {
        let mut state = test_state();
        let horizontal = TextGlyph {
            page: 0,
            order: 0,
            text: "cat".into(),
            origin: (0.0, 0.0),
            baseline: (1.0, 0.0),
            rect: egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(30.0, 12.0)),
            inferred_space: false,
        };
        let vertical = TextGlyph {
            page: 0,
            order: 1,
            text: "dog".into(),
            origin: (30.0, 0.0),
            baseline: (0.0, 1.0),
            rect: egui::Rect::from_min_max(egui::pos2(20.0, 0.0), egui::pos2(30.0, 30.0)),
            inferred_space: false,
        };
        state.set_text(vec![vec![horizontal, vertical]]);
        state.set_query("catdog".into());
        assert_eq!(state.match_count(), 0);
        state.set_query("dog".into());
        assert_eq!(state.match_count(), 1);
    }

    #[test]
    fn a_wide_gutter_is_not_painted_as_matched_text() {
        let mut state = test_state();
        let cat = glyph(0, 0, "cat", 0.0);
        let dog = TextGlyph {
            inferred_space: true,
            ..glyph(0, 1, "dog", 120.0)
        };
        state.set_text(vec![vec![cat, dog]]);
        state.set_query("cat dog".into());
        assert_eq!(state.match_count(), 1);
        let rects = state.match_rects(0);
        assert_eq!(rects.len(), 2, "one highlight for each word: {rects:?}");
        assert!(rects[0].0.max.x <= 30.0, "the gutter must stay unpainted");
        assert!(rects[1].0.min.x >= 120.0);
    }

    #[test]
    fn a_synthetic_line_break_does_not_highlight_the_following_word() {
        let mut state = test_state();
        let first = TextGlyph {
            page: 0,
            order: 0,
            text: "cat".into(),
            origin: (0.0, 10.0),
            baseline: (1.0, 0.0),
            rect: egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(30.0, 12.0)),
            inferred_space: false,
        };
        let second = TextGlyph {
            page: 0,
            order: 1,
            text: "dog".into(),
            origin: (0.0, 40.0),
            baseline: (1.0, 0.0),
            rect: egui::Rect::from_min_max(egui::pos2(0.0, 30.0), egui::pos2(30.0, 42.0)),
            inferred_space: false,
        };
        state.set_text(vec![vec![first, second]]);
        state.set_query("cat ".into());
        assert_eq!(state.match_count(), 1);
        let rects = state.match_rects(0);
        assert_eq!(rects.len(), 1, "the trailing space must not hide 'cat'");
        assert!(
            rects[0].0.max.x <= 30.0,
            "the trailing space must not highlight the next line"
        );
        state.set_query("cat dog".into());
        assert_eq!(state.match_count(), 1);
        assert_eq!(state.match_rects(0).len(), 2);
    }

    #[test]
    fn inferred_spaces_are_not_selection_endpoints() {
        let mut state = test_state();
        let dog = TextGlyph {
            inferred_space: true,
            ..glyph(0, 1, "dog", 60.0)
        };
        state.set_text(vec![vec![glyph(0, 0, "cat", 0.0), dog]]);
        let pages = [PageGeometry {
            page: 0,
            rect: egui::Rect::from_min_size(egui::pos2(0.0, 0.0), vec2(200.0, 300.0)),
            size: vec2(200.0, 300.0),
        }];
        assert!(state.select(egui::pos2(10.0, 20.0), &pages, false));
        assert_eq!(
            state.selection_text().as_deref(),
            Some("cat"),
            "the separator's rect must not become an endpoint"
        );
        assert!(
            state.select(egui::pos2(100.0, 20.0), &pages, true),
            "the nearest fallback finds the dog glyph"
        );
        assert_eq!(state.selection_text().as_deref(), Some("cat dog"));
        assert!(state.select(egui::pos2(65.0, 10.0), &pages, false));
        assert_eq!(state.selection_text().as_deref(), Some("dog"));
    }

    #[test]
    fn appended_batches_keep_selection_and_active_result() {
        let mut state = test_state();
        state.set_text(vec![
            vec![glyph(0, 0, "cat", 0.0)],
            vec![glyph(1, 0, "cat", 0.0)],
        ]);
        state.selection = Some((
            TextCursor { page: 0, glyph: 0 },
            TextCursor { page: 0, glyph: 0 },
        ));
        state.set_query("cat".into());
        state.step_match(1);
        assert_eq!(state.active_match(), 2);

        state.add_text(2, vec![vec![glyph(2, 0, "cat", 0.0)]], false, false);
        assert_eq!(state.selection_text().as_deref(), Some("cat"));
        assert_eq!(
            state.active_match(),
            2,
            "a later match must not move the active result"
        );

        state.add_text(0, vec![vec![glyph(0, 0, "dog", 0.0)]], false, false);
        assert!(
            !state.has_selection(),
            "replacing a selected glyph clears it"
        );
    }

    #[test]
    fn appended_batches_keep_the_active_occurrence_in_one_glyph() {
        let mut state = test_state();
        state.set_text(vec![vec![glyph(0, 0, "ff", 0.0)]]);
        state.set_query("f".into());
        assert_eq!(state.match_count(), 2);
        state.step_match(1);
        assert_eq!(state.active_match(), 2);

        state.add_text(1, vec![vec![glyph(1, 0, "f", 0.0)]], false, false);
        assert_eq!(
            state.active_match(),
            2,
            "the second occurrence stays active when matches are rebuilt"
        );
    }

    #[test]
    fn zoom_invalidates_a_raster_still_in_flight() {
        let mut state = test_state();
        state.requested = Some((7, 0, 1.0));
        state.zoom_by(1.25);
        assert_eq!(state.requested, None);
        state.requested = Some((8, 0, 1.25));
        state.fit();
        assert_eq!(state.requested, None);
    }

    #[test]
    fn cache_grows_to_hold_every_visible_sheet() {
        assert_eq!(cache_limit(&(0..2)), CACHED_PAGES);
        assert!(cache_limit(&(0..10)) >= 10 + 2);
    }

    #[test]
    fn reattaching_drops_page_textures_but_keeps_the_worker_and_search() {
        let ctx = egui::Context::default();
        let mut state = test_state();
        state.rendered.push_back((
            0,
            1.0,
            ctx.load_texture(
                "old-pdf-page",
                egui::ColorImage::example(),
                egui::TextureOptions::LINEAR,
            ),
        ));
        state.requested = Some((1, 0, 1.0));
        state.set_query("notes".into());
        let file = tempfile::Builder::new().suffix(".pdf").tempfile().unwrap();
        std::fs::write(file.path(), crate::pdf::demo_pdf()).unwrap();
        state.worker = Some(Worker::spawn(file.path(), egui::Context::default()).unwrap());
        state.attach(&ctx);
        assert!(state.rendered.is_empty());
        assert!(state.requested.is_none());
        assert!(state.worker.is_some(), "the loaded document stays open");
        assert_eq!(state.query(), "notes");
    }

    #[test]
    fn request_visible_trims_sheets_outside_the_viewport() {
        let ctx = egui::Context::default();
        let image = egui::ColorImage::example();
        let mut state = test_state();
        state.pages = vec![(200.0, 300.0); 4];
        for page in 0..4 {
            state.rendered.push_back((
                page,
                1.0,
                ctx.load_texture(
                    format!("old-page-{page}"),
                    image.clone(),
                    egui::TextureOptions::LINEAR,
                ),
            ));
        }
        state.request_visible(vec2(200.0, 300.0), 1.0, 4_096, 0..1);
        let pages: Vec<_> = state.rendered.iter().map(|(page, _, _)| *page).collect();
        assert_eq!(pages, [0, 1], "only the visible and nearby sheets stay");
    }

    #[test]
    fn a_visible_page_is_requested_before_its_offscreen_neighbor() {
        let file = tempfile::Builder::new().suffix(".pdf").tempfile().unwrap();
        std::fs::write(file.path(), crate::pdf::demo_pdf()).unwrap();
        let mut state = test_state();
        state.pages = vec![(200.0, 300.0); 4];
        state.worker = Some(Worker::spawn(file.path(), egui::Context::default()).unwrap());
        state.request_visible(vec2(200.0, 300.0), 1.0, 4_096, 2..3);
        let (_, page, _) = state.requested.expect("a page is requested");
        assert_eq!(page, 2, "the sheet on screen comes before page 1");
    }

    #[test]
    fn a_render_error_does_not_block_another_scale() {
        let file = tempfile::Builder::new().suffix(".pdf").tempfile().unwrap();
        std::fs::write(file.path(), crate::pdf::demo_pdf()).unwrap();
        let mut state = test_state();
        state.pages = vec![(200.0, 300.0)];
        state.worker = Some(Worker::spawn(file.path(), egui::Context::default()).unwrap());
        state.page_errors.insert(
            0,
            PageError {
                raster: raster_size((200.0, 300.0), 1.0),
                message: "too small",
                display_limit: None,
            },
        );
        state.request_visible(vec2(400.0, 600.0), 1.0, 4_096, 0..1);
        assert!(state.requested.is_some(), "the larger viewport is tried");
        assert_eq!(
            state.page_error(0),
            None,
            "the retry hides the old raster's error"
        );

        let mut blocked = test_state();
        blocked.pages = vec![(200.0, 300.0)];
        blocked.worker = Some(Worker::spawn(file.path(), egui::Context::default()).unwrap());
        blocked.page_errors.insert(
            0,
            PageError {
                raster: raster_size((200.0, 300.0), 2.0),
                message: "too small",
                display_limit: None,
            },
        );
        blocked.request_visible(vec2(400.0, 600.0), 1.0, 4_096, 0..1);
        assert!(blocked.requested.is_none(), "the same retry stays blocked");
    }

    #[test]
    fn a_zero_height_raster_retry_is_allowed_when_the_new_raster_has_a_row() {
        let file = tempfile::Builder::new().suffix(".pdf").tempfile().unwrap();
        std::fs::write(file.path(), crate::pdf::demo_pdf()).unwrap();
        let mut state = test_state();
        state.pages = vec![(2_000.0, 2.0)];
        state.worker = Some(Worker::spawn(file.path(), egui::Context::default()).unwrap());
        state.page_errors.insert(
            0,
            PageError {
                raster: [990, 0],
                message: "too small",
                display_limit: None,
            },
        );
        state.request_visible(vec2(1_010.0, 1_010.0), 1.0, 4_096, 0..1);
        let (_, page, scale) = state.requested.expect("the taller raster is retried");
        assert_eq!(page, 0);
        assert_eq!(raster_size(state.pages[page], scale)[1], 1);
    }

    #[test]
    fn a_stale_render_outside_the_candidate_set_does_not_evict_visible_pages() {
        let ctx = egui::Context::default();
        let image = egui::ColorImage::example();
        let mut state = test_state();
        state.pages = vec![(200.0, 300.0); 7];
        state.candidates = (1..7).collect();
        state.cache_limit = 6;
        for page in 1..7 {
            state.rendered.push_back((
                page,
                1.0,
                ctx.load_texture(
                    format!("visible-page-{page}"),
                    image.clone(),
                    egui::TextureOptions::LINEAR,
                ),
            ));
        }
        state.requested = Some((42, 0, 1.0));

        state.handle_event(
            &ctx,
            Event::Rendered {
                request: 42,
                page: 0,
                image,
            },
        );

        assert!(state.requested.is_none());
        let pages: Vec<_> = state.rendered.iter().map(|(page, _, _)| *page).collect();
        assert_eq!(pages, (1..7).collect::<Vec<_>>());
    }

    #[test]
    fn request_visible_caps_the_raster_to_the_texture_limit() {
        let file = tempfile::Builder::new().suffix(".pdf").tempfile().unwrap();
        std::fs::write(file.path(), crate::pdf::demo_pdf()).unwrap();
        let mut state = test_state();
        state.pages = vec![(3_000.0, 1_000.0)];
        state.worker = Some(Worker::spawn(file.path(), egui::Context::default()).unwrap());
        state.request_visible(vec2(3_000.0, 1_000.0), 1.0, 2_048, 0..1);
        let (_, page, scale) = state.requested.expect("the visible page is requested");
        assert_eq!(page, 0);
        assert!(scale * 3_000.0 <= 2_048.0 + 0.01);
        assert!(scale * 1_000.0 <= 2_048.0 + 0.01);
    }

    #[test]
    fn unicode_search_finds_every_match_in_reading_order() {
        let mut state = test_state();
        state.set_text(vec![
            vec![glyph(0, 0, "Café", 0.0), glyph(0, 1, " notes", 10.0)],
            vec![glyph(1, 0, "CAFÉ", 0.0)],
        ]);
        state.set_query("café".into());
        assert_eq!(state.match_count(), 2);
        assert_eq!(state.active_match(), 1);
        assert_eq!(state.match_rects(0).len(), 1);
        assert_eq!(state.match_rects(1).len(), 1);
        state.step_match(1);
        assert_eq!(state.active_match(), 2);
        assert_eq!(take_jump(&mut state), Some((1, true)));
        state.step_match(1);
        assert_eq!(state.active_match(), 1);
        assert_eq!(take_jump(&mut state), Some((0, true)));
        state.step_match(-1);
        assert_eq!(state.active_match(), 2);
        assert_eq!(take_jump(&mut state), Some((1, true)));
        state.set_query(String::new());
        assert_eq!(state.match_count(), 0);
        assert!(state.match_rects(0).is_empty());
    }

    #[test]
    fn canonical_equivalence_matches_glyphs_that_split_an_accent() {
        let mut state = test_state();
        let accent = TextGlyph {
            page: 0,
            order: 1,
            text: "\u{301}".into(),
            origin: (3.0, 16.0),
            baseline: (1.0, 0.0),
            rect: egui::Rect::from_min_max(egui::pos2(3.0, 0.0), egui::pos2(12.0, 20.0)),
            inferred_space: false,
        };
        state.set_text(vec![vec![glyph(0, 0, "Cafe", 0.0), accent]]);
        state.set_query("Caf\u{e9}".into());
        assert_eq!(state.match_count(), 1);
        let rects = state.match_rects(0);
        assert_eq!(rects.len(), 1);
        assert!(
            rects[0].0.max.x >= 12.0,
            "the accent's own glyph must stay in the highlight"
        );
    }

    #[test]
    fn canonical_ordering_matches_marks_from_separate_glyphs() {
        let mut state = test_state();
        state.set_text(vec![vec![
            glyph(0, 0, "e", 0.0),
            glyph(0, 1, "\u{301}", 10.0),
            glyph(0, 2, "\u{323}", 20.0),
        ]]);
        state.set_query("\u{1eb9}\u{301}".into());
        assert_eq!(state.match_count(), 1);
        assert_eq!(
            state.matches[0].owners,
            vec![0, 2, 2, 1, 1],
            "canonical order swaps the marks and keeps one owner per UTF-8 byte"
        );
        let rect = state.active_match_rect(0).unwrap();
        assert_eq!(rect.min.x, 0.0);
        assert_eq!(rect.max.x, 30.0, "both mark glyphs stay in the highlight");
        assert_eq!(state.match_rects(0).len(), 1);
    }

    #[test]
    fn canonical_caseless_matching_normalizes_across_glyphs_before_folding() {
        let mut state = test_state();
        state.set_text(vec![vec![
            glyph(0, 0, "\u{3b1}", 0.0),
            glyph(0, 1, "\u{345}", 10.0),
            glyph(0, 2, "\u{301}", 20.0),
        ]]);
        // NFD puts the acute before the iota subscript. Folding first would
        // turn the subscript into a starter and freeze the wrong order.
        state.set_query("\u{3b1}\u{301}\u{345}".into());
        assert_eq!(state.match_count(), 1);
    }

    #[test]
    fn unmatched_marks_between_owned_glyphs_stay_unpainted() {
        let mut state = test_state();
        state.set_text(vec![vec![
            glyph(0, 0, "e", 0.0),
            glyph(0, 1, "\u{301}", 10.0),
            glyph(0, 2, "\u{323}", 20.0),
        ]]);
        state.set_query("e\u{323}".into());
        assert_eq!(state.match_count(), 1);
        let highlights = state.match_rects(0);
        assert_eq!(highlights.len(), 2, "the acute glyph is not painted");
        assert!(
            highlights
                .iter()
                .all(|(rect, _)| rect.width() <= 10.0 + 0.01)
        );
        assert_eq!(
            state.active_match_rect(0),
            Some(egui::Rect::from_min_max(
                egui::pos2(0.0, 0.0),
                egui::pos2(30.0, 20.0)
            )),
            "jumping still uses the enclosing rectangle"
        );
    }

    #[test]
    fn a_match_across_two_lines_paints_two_highlights_but_jumps_to_both() {
        let mut state = test_state();
        let first = TextGlyph {
            page: 0,
            order: 0,
            text: "line one".into(),
            origin: (0.0, 10.0),
            baseline: (1.0, 0.0),
            rect: egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(40.0, 12.0)),
            inferred_space: false,
        };
        let second = TextGlyph {
            page: 0,
            order: 1,
            text: "line two".into(),
            origin: (0.0, 40.0),
            baseline: (1.0, 0.0),
            rect: egui::Rect::from_min_max(egui::pos2(0.0, 30.0), egui::pos2(40.0, 42.0)),
            inferred_space: false,
        };
        state.set_text(vec![vec![first, second]]);
        state.set_query("line one line two".into());
        assert_eq!(state.match_count(), 1);

        let highlights = state.match_rects(0);
        assert_eq!(
            highlights.len(),
            2,
            "each baseline is highlighted on its own"
        );
        assert!(highlights.iter().all(|(_, active)| *active));
        assert!(
            highlights
                .iter()
                .all(|(rect, _)| rect.height() <= 12.0 + 0.01),
            "the gap between lines is not painted"
        );
        assert_eq!(
            state.active_match_rect(0),
            Some(egui::Rect::from_min_max(
                egui::pos2(0.0, 0.0),
                egui::pos2(40.0, 42.0)
            )),
            "jumping still uses the enclosing rectangle"
        );
    }

    #[test]
    fn case_fold_matches_the_greek_final_sigma() {
        let mut state = test_state();
        state.set_text(vec![vec![glyph(0, 0, "ος", 0.0)]]);
        state.set_query("ΟΣ".into());
        assert_eq!(state.match_count(), 1);
    }

    #[test]
    fn full_case_folding_matches_an_expanded_glyph_and_owns_its_bytes() {
        let mut state = test_state();
        state.set_text(vec![vec![
            glyph(0, 0, "Stra", 0.0),
            glyph(0, 1, "ß", 20.0),
            glyph(0, 2, "e", 40.0),
        ]]);
        state.set_query("STRASSE".into());
        assert_eq!(state.match_count(), 1);
        assert_eq!(
            state.matches[0].owners,
            vec![0, 0, 0, 0, 1, 1, 2],
            "each folded byte stays owned by the glyph that produced it"
        );
        assert_eq!(state.match_rects(0).len(), 1);
    }

    #[test]
    fn full_case_folding_matches_the_georgian_asomtavruli_letter_an() {
        let mut state = test_state();
        state.set_text(vec![vec![glyph(0, 0, "\u{1C90}\u{1C91}", 0.0)]]);
        state.set_query("\u{10D0}\u{10D1}".into());
        assert_eq!(
            state.match_count(),
            1,
            "current Unicode data folds U+1C90 to U+10D0"
        );
    }

    #[test]
    fn drag_selection_copies_text_and_survives_reverse_drag() {
        let mut state = test_state();
        state.set_text(vec![
            vec![glyph(0, 0, "Find", 0.0), glyph(0, 1, " me", 10.0)],
            vec![glyph(1, 0, " next", 0.0)],
        ]);
        let pages = [PageGeometry {
            page: 0,
            rect: egui::Rect::from_min_size(egui::pos2(0.0, 0.0), vec2(200.0, 300.0)),
            size: vec2(200.0, 300.0),
        }];
        assert!(state.select(egui::pos2(5.0, 5.0), &pages, false));
        assert!(state.select(egui::pos2(15.0, 5.0), &pages, true));
        assert_eq!(state.selection_text().as_deref(), Some("Find me"));
        assert_eq!(state.selection_rects(0).len(), 2);
        assert!(state.has_selection());
        assert!(state.select(egui::pos2(15.0, 5.0), &pages, false));
        assert!(state.select(egui::pos2(5.0, 5.0), &pages, true));
        assert_eq!(state.selection_text().as_deref(), Some("Find me"));
        assert_eq!(state.selection_rects(0).len(), 2);
        assert!(!state.select(egui::pos2(150.0, 150.0), &pages, false));
        assert!(!state.has_selection());
        state.clear_selection();
        assert!(!state.has_selection());
    }

    #[test]
    fn selection_across_an_empty_page_skips_it() {
        let mut state = test_state();
        state.set_text(vec![
            vec![glyph(0, 0, "A", 0.0)],
            Vec::new(),
            vec![glyph(2, 0, "B", 0.0)],
        ]);
        let pages = [
            PageGeometry {
                page: 0,
                rect: egui::Rect::from_min_size(egui::pos2(0.0, 0.0), vec2(200.0, 300.0)),
                size: vec2(200.0, 300.0),
            },
            PageGeometry {
                page: 2,
                rect: egui::Rect::from_min_size(egui::pos2(0.0, 0.0), vec2(200.0, 300.0)),
                size: vec2(200.0, 300.0),
            },
        ];
        assert!(state.select(egui::pos2(5.0, 5.0), &pages, false));
        assert!(state.select(egui::pos2(5.0, 5.0), &pages[1..], true));
        assert_eq!(state.selection_text().as_deref(), Some("A\nB"));
    }

    #[test]
    fn pdf_keys_map_find_navigation_and_copy() {
        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::NONE
        };
        let shift = Modifiers {
            shift: true,
            ..Modifiers::NONE
        };
        assert_eq!(
            key_action(Key::F, ctrl),
            Some(crate::model::Action::PdfFind)
        );
        assert_eq!(
            key_action(Key::C, ctrl),
            Some(crate::model::Action::PdfCopySelection)
        );
        assert_eq!(
            key_action(Key::F3, Modifiers::NONE),
            Some(crate::model::Action::PdfMatch(1))
        );
        assert_eq!(
            key_action(Key::F3, shift),
            Some(crate::model::Action::PdfMatch(-1))
        );
        assert_eq!(key_action(Key::F, Modifiers::NONE), None);
    }

    #[test]
    fn scaled_geometry_maps_screen_points_and_multiline_selection() {
        let mut state = test_state();
        state.pages = vec![(200.0, 300.0)];
        let line_two = TextGlyph {
            page: 0,
            order: 1,
            text: "Second".into(),
            origin: (10.0, 46.0),
            baseline: (1.0, 0.0),
            rect: egui::Rect::from_min_max(egui::pos2(10.0, 30.0), egui::pos2(50.0, 50.0)),
            inferred_space: false,
        };
        state.set_text(vec![vec![glyph(0, 0, "First", 10.0), line_two]]);
        let pages = [PageGeometry {
            page: 0,
            rect: egui::Rect::from_min_size(egui::pos2(50.0, 20.0), vec2(400.0, 600.0)),
            size: state.page_dimensions(0),
        }];
        // Screen point (80, 30) maps to document (15, 5), inside "First".
        assert!(state.hits_text(egui::pos2(80.0, 30.0), &pages));
        assert!(state.select(egui::pos2(80.0, 30.0), &pages, false));
        // Extending into whitespace past the end of line 2 picks "Second".
        assert!(state.select(egui::pos2(300.0, 100.0), &pages, true));
        assert_eq!(state.selection_text().as_deref(), Some("First\nSecond"));
    }

    #[test]
    fn a_drag_on_rotated_text_stays_on_the_same_line() {
        let mut state = test_state();
        let first = TextGlyph {
            page: 0,
            order: 0,
            text: "First".into(),
            origin: (10.0, 10.0),
            baseline: (0.0, 1.0),
            rect: egui::Rect::from_min_max(egui::pos2(10.0, 10.0), egui::pos2(30.0, 50.0)),
            inferred_space: false,
        };
        let same_line = TextGlyph {
            page: 0,
            order: 1,
            text: "down".into(),
            origin: (10.0, 65.0),
            baseline: (0.0, 1.0),
            rect: egui::Rect::from_min_max(egui::pos2(10.0, 65.0), egui::pos2(30.0, 105.0)),
            inferred_space: false,
        };
        let next_line = TextGlyph {
            page: 0,
            order: 2,
            text: "aside".into(),
            origin: (31.0, 55.0),
            baseline: (0.0, 1.0),
            rect: egui::Rect::from_min_max(egui::pos2(31.0, 55.0), egui::pos2(51.0, 95.0)),
            inferred_space: false,
        };
        state.set_text(vec![vec![first, same_line, next_line]]);
        let pages = [PageGeometry {
            page: 0,
            rect: egui::Rect::from_min_size(egui::pos2(0.0, 0.0), vec2(200.0, 300.0)),
            size: vec2(200.0, 300.0),
        }];
        assert!(state.select(egui::pos2(20.0, 20.0), &pages, false));
        assert!(state.select(egui::pos2(20.0, 60.0), &pages, true));
        assert_eq!(
            state.selection_text().as_deref(),
            Some("Firstdown"),
            "the nearer glyph along the vertical baseline wins"
        );
    }

    #[test]
    fn diagonal_glyph_distance_keeps_the_pointer_side() {
        let diagonal = std::f32::consts::FRAC_1_SQRT_2;
        let pointer = egui::pos2(35.0, 5.0);
        let other_line = TextGlyph {
            page: 0,
            order: 0,
            text: "A".into(),
            origin: (10.0, 10.0),
            baseline: (diagonal, diagonal),
            rect: egui::Rect::from_min_max(egui::pos2(10.0, 10.0), egui::pos2(30.0, 30.0)),
            inferred_space: false,
        };
        let same_line = TextGlyph {
            page: 0,
            order: 1,
            text: "A".into(),
            origin: (43.0, 13.0),
            baseline: (diagonal, diagonal),
            rect: egui::Rect::from_min_max(egui::pos2(43.0, 13.0), egui::pos2(63.0, 33.0)),
            inferred_space: false,
        };
        assert!(
            glyph_distance(&same_line, pointer) < glyph_distance(&other_line, pointer),
            "the pointer lies across the first baseline, not along it"
        );
    }

    #[test]
    fn zoom_in_the_same_frame_as_scroll_anchors_to_the_new_scroll_position() {
        let mut state = test_state();
        state.pages = vec![(600.0, 800.0); 3];
        acknowledge_pending(&mut state);
        state.observe_scroll(vec2(600.0, 300.0), 0, 0.2, 0.25, false);

        state.zoom_by(1.25);
        state.observe_scroll(vec2(600.0, 300.0), 1, 0.65, 0.85, false);
        assert_eq!(
            state.pending_jump().map(|(page, target, _)| (page, target)),
            Some((
                1,
                JumpTarget::Zoom {
                    vertical: 0.65,
                    horizontal: 0.85,
                }
            )),
            "same-frame scroll must update the zoom anchor instead of pulling back"
        );
        assert_eq!(state.page(), 1);

        // Explicit page jumps still outrank a stale same-frame scroll.
        let drawn = state.pending_jump().unwrap().2;
        state.acknowledge_jump(drawn);
        state.move_page(1);
        state.zoom_by(1.25);
        assert!(!state.observe_scroll(vec2(600.0, 300.0), 0, 0.1, 0.1, false));
        assert_eq!(
            state.pending_jump().map(|(page, target, _)| (page, target)),
            Some((
                2,
                JumpTarget::Zoom {
                    vertical: 0.0,
                    horizontal: 0.5,
                }
            ))
        );
    }

    #[test]
    fn space_search_ignores_ownerless_inferred_gaps() {
        let mut state = test_state();
        let mut dog = glyph(0, 1, "dog", 40.0);
        dog.inferred_space = true;
        state.set_text(vec![vec![glyph(0, 0, "cat", 10.0), dog]]);
        state.set_query(" ".into());
        assert_eq!(
            state.match_count(),
            0,
            "an inferred gap alone has no glyph rectangle to highlight"
        );
        state.set_query("cat dog".into());
        assert_eq!(
            state.match_count(),
            1,
            "inferred spaces inside real text matches remain searchable"
        );
    }

    #[test]
    fn a_page_step_ignores_an_undrawn_automatic_search_jump_in_either_order() {
        for query_first in [false, true] {
            let mut state = test_state();
            state.pages = vec![(200.0, 300.0); 4];
            acknowledge_pending(&mut state);
            state.set_text(vec![
                Vec::new(),
                Vec::new(),
                vec![glyph(2, 0, "needle", 0.0)],
                Vec::new(),
            ]);
            if query_first {
                state.set_query("needle".into());
                state.move_page(1);
            } else {
                state.move_page(1);
                state.set_query("needle".into());
            }
            assert_eq!(
                state.pending_jump().map(|(page, target, _)| (page, target)),
                Some((1, JumpTarget::Page)),
                "stepping from page 1 must land on page 2 regardless of action order"
            );
            state.move_page(1);
            assert_eq!(
                state.pending_jump().map(|(page, target, _)| (page, target)),
                Some((2, JumpTarget::Page)),
                "explicit page steps continue to chain"
            );
        }
    }

    #[test]
    fn attaching_to_a_larger_display_retries_display_rejected_rasters_only() {
        let file = tempfile::Builder::new().suffix(".pdf").tempfile().unwrap();
        std::fs::write(file.path(), crate::pdf::demo_pdf()).unwrap();
        let mut state = test_state();
        state.pages = vec![(3_000.0, 1_000.0), (200.0, 300.0)];
        state.worker = Some(Worker::spawn(file.path(), egui::Context::default()).unwrap());
        state.page_errors.insert(
            1,
            PageError {
                raster: raster_size((200.0, 300.0), 1.0),
                message: "This PDF page could not be rendered.",
                display_limit: None,
            },
        );
        state.candidates = vec![0];
        state.requested = Some((1, 0, 1.0));
        let request_id = 1;

        let restricted = egui::Context::default();
        let mut output = restricted.run_ui(
            egui::RawInput {
                max_texture_side: Some(2_048),
                ..Default::default()
            },
            |_| {},
        );
        output.textures_delta.clear();
        let oversized =
            egui::ColorImage::new([3_000, 1_000], vec![egui::Color32::WHITE; 3_000 * 1_000]);
        assert!(state.handle_event(
            &restricted,
            Event::Rendered {
                request: request_id,
                page: 0,
                image: oversized,
            },
        ));
        assert!(state.page_error(0).is_some());

        // Reattaching to a new window clears the display-specific rejection so
        // the original size retries, while worker failures stay suppressed.
        let new_ctx = egui::Context::default();
        state.attach(&new_ctx);
        assert_eq!(state.page_error(0), None);
        assert!(state.page_error(1).is_some());
        state.request_visible(vec2(3_000.0, 1_000.0), 1.0, 4_096, 0..1);
        assert!(state.requested.is_some());

        state.requested = None;
        state.request_visible(vec2(200.0, 300.0), 1.0, 4_096, 1..2);
        assert!(
            state.requested.is_none(),
            "worker render failure stays suppressed after attach"
        );
    }
}
