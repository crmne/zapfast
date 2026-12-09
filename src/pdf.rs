//! Bounded, off-thread rendering of downloaded PDF attachments.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::sync::Condvar;
use std::sync::Mutex;
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::thread;

use egui::ColorImage;
use hayro::hayro_interpret::font::{Glyph, GlyphRun};
use hayro::hayro_interpret::hayro_cmap::{BfString, WritingMode};
use hayro::hayro_interpret::{
    BlendMode, ClipPath, Context, DrawMode, DrawProps, Image, ImageDrawProps, InterpreterCache,
    InterpreterSettings, SoftMask, TransformExt, interpret_page,
};
use hayro::hayro_syntax::object::dict::Dict;
use hayro::hayro_syntax::object::dict::keys::{CONTENTS, PREV, TYPE, XREF_STM};
use hayro::hayro_syntax::object::{MaybeRef, Name, Object, ObjectIdentifier, Stream};
use hayro::hayro_syntax::page::Page;
use hayro::hayro_syntax::reader::{Reader, ReaderContext, ReaderExt};
use hayro::hayro_syntax::{Filter, Pdf};
use hayro::kurbo::{Point, Rect as KurboRect};
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings, render};

pub const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// Hayro inflates Flate streams into memory without a size setting. Refuse a
/// stream that would expand past this bound before it reaches the interpreter.
pub const MAX_DECODED_STREAM_BYTES: u64 = 256 * 1024 * 1024;
/// Total decoded bytes checked across all streams before sending `Ready`.
const MAX_TOTAL_STREAM_BYTES: u64 = MAX_DECODED_STREAM_BYTES;
/// Hayro caches decoded page contents on `Pdf` for its lifetime. Stop indexing
/// and reset `Pdf` before retained page buffers pass this budget.
const MAX_RETAINED_PAGE_BYTES: u64 = MAX_DECODED_STREAM_BYTES;
pub const MAX_PAGES: usize = 2_000;
pub const MAX_OBJECTS: usize = 100_000;
pub const MAX_RENDER_SIDE: f32 = 4096.0;
pub const MAX_RENDER_PIXELS: f32 = 8_000_000.0;
pub const WORKER_THREAD_NAME: &str = "zapfast-pdf-preview";

const MAX_RENDER_SCALE: f32 = 4.0;
const MAX_PAGE_POINTS: f32 = 100_000.0;
const MAX_GLYPHS_PER_PAGE: usize = 4_000;
const MAX_GLYPHS_TOTAL: usize = 20_000;
const TEXT_BATCH: usize = 8;
/// Hayro follows at most this many chained xref sections before giving up.
const MAX_XREF_CHAIN_DEPTH: usize = 256;
const UNITS_PER_EM: f64 = 1000.0;
const GLYPH_TOP_UNITS: f64 = 820.0;
const GLYPH_BOTTOM_UNITS: f64 = -180.0;

/// One positioned Unicode run from a PDF, in render-space document points.
#[derive(Clone, Debug, PartialEq)]
pub struct TextGlyph {
    pub page: usize,
    pub order: usize,
    pub text: String,
    pub origin: (f32, f32),
    /// Unit vector along the text's forward advance in render-space document
    /// points, not merely the glyph transform's horizontal axis.
    pub baseline: (f32, f32),
    pub rect: egui::Rect,
    /// The gap before this painted glyph is a word boundary. It has no glyph
    /// slot or rectangle of its own, even when this is the last indexed glyph.
    pub inferred_space: bool,
}

#[derive(Debug)]
pub enum Event {
    Ready(Vec<(f32, f32)>),
    Text {
        first_page: usize,
        pages: Vec<Vec<TextGlyph>>,
        complete: bool,
        partial: bool,
    },
    Rendered {
        request: u64,
        page: usize,
        image: ColorImage,
    },
    Failed {
        request: Option<u64>,
        message: &'static str,
    },
}

#[derive(Debug)]
pub struct Request {
    pub id: u64,
    pub page: usize,
    pub scale: f32,
}

/// The context a worker wakes. A window can be replaced while the document
/// stays loaded, so the target is shared rather than captured once at spawn.
type SharedContext = Arc<RwLock<egui::Context>>;

/// Only dismissed workers that have not exited yet. A new worker takes a
/// snapshot before it starts, so it can never wait for its own completion.
static RETIRED_WORKERS: Mutex<Vec<Arc<AtomicBool>>> = Mutex::new(Vec::new());
static CLEANUP_DONE: Condvar = Condvar::new();

fn retired_workers() -> std::sync::MutexGuard<'static, Vec<Arc<AtomicBool>>> {
    RETIRED_WORKERS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Held by the decoding thread itself, including while `run` unwinds. No
/// second thread needs to be created to announce its exit.
#[derive(Default)]
struct SignalOnExit {
    finished: Arc<AtomicBool>,
    context: Option<SharedContext>,
}

impl SignalOnExit {
    fn with_context(context: SharedContext) -> Self {
        Self {
            finished: Arc::new(AtomicBool::new(false)),
            context: Some(context),
        }
    }
}

impl Drop for SignalOnExit {
    fn drop(&mut self) {
        {
            let mut retired = retired_workers();
            self.finished.store(true, Ordering::Relaxed);
            retired.retain(|done| !Arc::ptr_eq(done, &self.finished));
            CLEANUP_DONE.notify_all();
        }
        if let Some(context) = &self.context {
            repaint(context);
        }
    }
}

fn wait_for_previous_cleanups(predecessors: &[Arc<AtomicBool>], cancelled: &AtomicBool) {
    drop(
        CLEANUP_DONE
            .wait_while(retired_workers(), |_| {
                !stopped(cancelled)
                    && predecessors
                        .iter()
                        .any(|done| !done.load(Ordering::Relaxed))
            })
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
    );
}

pub struct Worker {
    requests: SyncSender<Request>,
    events: Receiver<Event>,
    cancelled: Arc<AtomicBool>,
    context: SharedContext,
    finished: Arc<AtomicBool>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        // Dropping the endpoints releases either channel wait. A render already
        // in progress owns its completion signal until it returns.
        self.cancelled.store(true, Ordering::Relaxed);
        let mut retired = retired_workers();
        if !self.finished.load(Ordering::Relaxed) {
            retired.push(Arc::clone(&self.finished));
        }
        CLEANUP_DONE.notify_all();
    }
}

impl Worker {
    pub fn spawn(path: &Path, ctx: egui::Context) -> Result<Self, std::io::Error> {
        let (request_tx, request_rx) = sync_channel(1);
        let (event_tx, event_rx) = sync_channel(1);
        let path = path.to_owned();
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancelled);
        let context = Arc::new(RwLock::new(ctx));
        let worker_context = Arc::clone(&context);
        let predecessors = retired_workers().clone();
        let signal = SignalOnExit::with_context(Arc::clone(&context));
        let finished = Arc::clone(&signal.finished);
        let _worker = thread::Builder::new()
            .name(WORKER_THREAD_NAME.into())
            .spawn(move || {
                // `_signal` must outlive `event_tx` moved into `run`, so its
                // exit repaint runs only after the event channel disconnects.
                let _signal = signal;
                run(
                    path,
                    request_rx,
                    event_tx,
                    worker_context,
                    worker_cancel,
                    predecessors,
                );
            })?;
        Ok(Self {
            requests: request_tx,
            events: event_rx,
            cancelled,
            context,
            finished,
        })
    }

    /// Sends later completion repaints to a recreated window without stopping
    /// the worker or losing its document.
    pub fn set_context(&self, ctx: egui::Context) {
        *self
            .context
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = ctx;
    }

    pub fn request(&self, request: Request) -> bool {
        self.requests.try_send(request).is_ok()
    }

    pub fn next_event(&self) -> Result<Event, TryRecvError> {
        self.events.try_recv()
    }
}

fn stopped(cancelled: &AtomicBool) -> bool {
    cancelled.load(Ordering::Relaxed)
}

/// Wakes whichever window currently owns the preview.
fn repaint(context: &SharedContext) {
    context
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .request_repaint();
}

/// Projections along different baselines are different coordinate systems.
/// Only runs pointing the same way can share a word gap.
fn same_baseline(previous: (f32, f32), current: (f64, f64)) -> bool {
    let (x, y) = previous;
    f64::from(x) * current.0 + f64::from(y) * current.1 > 0.98
}

/// Advance from one glyph origin to the next, measured on the previous
/// baseline. Both this displacement and `extent` are relative to that origin,
/// so a small difference in baseline direction cannot turn a line's own Y
/// coordinate into a word gap.
fn word_gap(previous: &TextGlyph, extent: f32, origin: (f64, f64)) -> f32 {
    let (bx, by) = previous.baseline;
    let advance =
        (origin.0 as f32 - previous.origin.0) * bx + (origin.1 as f32 - previous.origin.1) * by;
    advance - extent
}

struct RetainedPageBudget {
    retained: Vec<bool>,
    bytes: u64,
    limit: u64,
}

impl RetainedPageBudget {
    fn new(pages: usize, limit: u64) -> Self {
        Self {
            retained: vec![false; pages],
            bytes: 0,
            limit,
        }
    }

    fn can_retain(&self, page: usize, page_bytes: &[u64]) -> bool {
        let Some(&already) = self.retained.get(page) else {
            return false;
        };
        already
            || page_bytes
                .get(page)
                .is_some_and(|&size| self.bytes.saturating_add(size) <= self.limit)
    }

    fn mark(&mut self, page: usize, page_bytes: &[u64]) {
        if let Some(slot) = self.retained.get_mut(page)
            && !*slot
        {
            *slot = true;
            self.bytes = self
                .bytes
                .saturating_add(page_bytes.get(page).copied().unwrap_or(0));
        }
    }

    fn clear(&mut self) {
        self.retained.fill(false);
        self.bytes = 0;
    }
}

struct WorkerTarget<'a> {
    events: &'a SyncSender<Event>,
    context: &'a SharedContext,
    cancelled: &'a AtomicBool,
}

struct WorkerDocument {
    pdf: Pdf,
    retained: RetainedPageBudget,
    page_bytes: Vec<u64>,
}

impl WorkerDocument {
    fn new(pdf: Pdf, page_bytes: Vec<u64>, limit: u64) -> Self {
        let retained = RetainedPageBudget::new(page_bytes.len(), limit);
        Self {
            pdf,
            retained,
            page_bytes,
        }
    }

    fn extract_page_within_budget(
        &mut self,
        page: usize,
        remaining: usize,
    ) -> (Vec<TextGlyph>, bool) {
        if !self.retained.can_retain(page, &self.page_bytes) {
            return (Vec::new(), true);
        }
        self.retained.mark(page, &self.page_bytes);
        extraction_outcome(guarded(|| {
            extract_page(&self.pdf.pages()[page], page, remaining)
        }))
    }

    fn serve_request(
        &mut self,
        request: Request,
        interpreter: &InterpreterSettings,
        settings: &RenderSettings,
        target: &WorkerTarget<'_>,
    ) -> bool {
        if stopped(target.cancelled) {
            return false;
        }
        if request.page >= self.page_bytes.len() {
            return true;
        }
        if !self.retained.can_retain(request.page, &self.page_bytes) {
            let Ok(fresh) = Pdf::new(self.pdf.data().clone()) else {
                let outcome = target.events.send(Event::Failed {
                    request: Some(request.id),
                    message: "This PDF page could not be rendered.",
                });
                if outcome.is_err() {
                    return false;
                }
                repaint(target.context);
                return true;
            };
            self.pdf = fresh;
            self.retained.clear();
        }
        self.retained.mark(request.page, &self.page_bytes);
        let rendered = guarded(|| {
            self.pdf.pages().get(request.page).and_then(|page| {
                render_page(
                    page,
                    // Hayro cannot clear its cache. Don't retain resources from every page read.
                    &RenderCache::new(),
                    interpreter,
                    settings,
                    request.scale,
                )
            })
        });
        let outcome = match rendered {
            Ok(Some(image)) => target.events.send(Event::Rendered {
                request: request.id,
                page: request.page,
                image,
            }),
            Ok(None) | Err(_) => target.events.send(Event::Failed {
                request: Some(request.id),
                message: "This PDF page could not be rendered.",
            }),
        };
        if outcome.is_err() {
            return false;
        }
        repaint(target.context);
        true
    }

    fn drain_requests(
        &mut self,
        requests: &Receiver<Request>,
        interpreter: &InterpreterSettings,
        settings: &RenderSettings,
        target: &WorkerTarget<'_>,
    ) -> bool {
        while let Ok(request) = requests.try_recv() {
            if !self.serve_request(request, interpreter, settings, target) {
                return false;
            }
        }
        true
    }
}

fn run(
    path: std::path::PathBuf,
    requests: Receiver<Request>,
    events: SyncSender<Event>,
    context: SharedContext,
    cancelled: Arc<AtomicBool>,
    predecessors: Vec<Arc<AtomicBool>>,
) {
    wait_for_previous_cleanups(&predecessors, &cancelled);
    if stopped(&cancelled) {
        return;
    }
    let loaded = guarded(|| load_with_page_bounds(&path, &cancelled));
    let (pdf, page_bytes) = match loaded {
        Ok(Ok(loaded)) => loaded,
        Ok(Err(message)) => {
            let _ = events.send(Event::Failed {
                request: None,
                message,
            });
            repaint(&context);
            return;
        }
        Err(_) => {
            let _ = events.send(Event::Failed {
                request: None,
                message: "This PDF could not be read.",
            });
            repaint(&context);
            return;
        }
    };
    if stopped(&cancelled) {
        return;
    }

    let dimensions: Vec<_> = pdf
        .pages()
        .iter()
        .map(|page| page.render_dimensions())
        .collect();
    if dimensions.is_empty() {
        let _ = events.send(Event::Failed {
            request: None,
            message: "This PDF has no pages.",
        });
        repaint(&context);
        return;
    }
    if dimensions.len() > MAX_PAGES {
        let _ = events.send(Event::Failed {
            request: None,
            message: "This PDF has too many pages to preview.",
        });
        repaint(&context);
        return;
    }
    if dimensions
        .iter()
        .any(|&(width, height)| !valid_dimensions(width, height))
    {
        let _ = events.send(Event::Failed {
            request: None,
            message: "This PDF has an invalid page size.",
        });
        repaint(&context);
        return;
    }
    if events.send(Event::Ready(dimensions)).is_err() {
        return;
    }
    repaint(&context);

    let interpreter = InterpreterSettings::default();
    let settings = RenderSettings::default();
    let target = WorkerTarget {
        events: &events,
        context: &context,
        cancelled: &cancelled,
    };
    let page_count = page_bytes.len();
    let mut doc = WorkerDocument::new(pdf, page_bytes, MAX_RETAINED_PAGE_BYTES);
    // Index in short runs. A visible page can render between them, so a long
    // appendix never holds the cover on "Rendering page". Search gets each
    // run as it arrives, with `complete` telling the viewer if it may finish.
    let mut first = 0usize;
    let mut remaining = MAX_GLYPHS_TOTAL;
    let mut partial = false;
    while first < page_count {
        if stopped(&cancelled) {
            return;
        }
        if !doc.drain_requests(&requests, &interpreter, &settings, &target) {
            return;
        }
        let end = (first + TEXT_BATCH).min(page_count);
        let mut batch = Vec::with_capacity(end - first);
        for page in first..end {
            if stopped(&cancelled) {
                return;
            }
            // A visible page can be requested while a slow page is being
            // indexed. Serve it before starting the next one, without sending
            // a separate text event for every page in the batch.
            if !doc.drain_requests(&requests, &interpreter, &settings, &target) {
                return;
            }
            if remaining == 0 {
                partial = true;
                batch.push(Vec::new());
                continue;
            }
            let (extracted, incomplete) = doc.extract_page_within_budget(page, remaining);
            // A panic or retained-buffer cap is not an empty page. Keep
            // indexing the rest, but do not present the result as complete.
            partial |= incomplete;
            remaining = remaining.saturating_sub(extracted.len());
            batch.push(extracted);
        }
        let complete = end == page_count;
        if events
            .send(Event::Text {
                first_page: first,
                pages: batch,
                complete,
                partial,
            })
            .is_err()
        {
            return;
        }
        repaint(&context);
        first = end;
    }
    while let Ok(request) = requests.recv() {
        if !doc.serve_request(request, &interpreter, &settings, &target) {
            return;
        }
    }
}

#[cfg(test)]
fn load(path: &Path, cancelled: &AtomicBool) -> Result<Pdf, &'static str> {
    load_with_page_bounds(path, cancelled).map(|(pdf, _)| pdf)
}

fn load_with_page_bounds(
    path: &Path,
    cancelled: &AtomicBool,
) -> Result<(Pdf, Vec<u64>), &'static str> {
    if stopped(cancelled) {
        return Err("This PDF is no longer available.");
    }
    let mut file = std::fs::File::open(path).map_err(|_| "This PDF is no longer available.")?;
    if file
        .metadata()
        .map_err(|_| "This PDF could not be read.")?
        .len()
        > MAX_FILE_BYTES
    {
        return Err("This PDF is too large to preview.");
    }
    let mut bytes = Vec::new();
    Read::take(&mut file, MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "This PDF could not be read.")?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err("This PDF is too large to preview.");
    }
    if stopped(cancelled) {
        return Err("This PDF is no longer available.");
    }
    preflight_with_limits(
        bytes,
        MAX_DECODED_STREAM_BYTES,
        MAX_TOTAL_STREAM_BYTES,
        cancelled,
    )
}

fn preflight_with_limits(
    bytes: Vec<u8>,
    stream_limit: u64,
    total_limit: u64,
    cancelled: &AtomicBool,
) -> Result<(Pdf, Vec<u64>), &'static str> {
    let data = Arc::new(bytes);
    let mut remaining = total_limit;
    let mut checked = HashSet::new();
    // `Pdf::new` decodes the cross-reference and object streams before it
    // exposes any object bounds, so share the startup budget across them first.
    cross_reference_streams_with_budget(
        &data,
        stream_limit,
        &mut remaining,
        &mut checked,
        cancelled,
    )?;
    object_streams_with_budget(&data, stream_limit, &mut remaining, &mut checked, cancelled)?;
    let pdf = Pdf::new(Arc::clone(&data)).map_err(|_| "This file is not a readable PDF.")?;
    if pdf.len() > MAX_OBJECTS {
        return Err("This PDF is too complex to preview.");
    }
    streams_within_budget(&pdf, stream_limit, &mut remaining, &checked, cancelled)?;
    let page_bytes = page_contents_within_bounds(&pdf, stream_limit, cancelled)?;
    Ok((pdf, page_bytes))
}

enum FlateError {
    TooLarge,
    Unsupported,
}

fn bounded_flate_count(reader: impl Read, limit: u64) -> Result<u64, FlateError> {
    let copied = std::io::copy(&mut reader.take(limit + 1), &mut std::io::sink())
        .map_err(|_| FlateError::Unsupported)?;
    if copied > limit {
        Err(FlateError::TooLarge)
    } else {
        Ok(copied)
    }
}

/// Hayro's default Flate decoder grows a `Vec` without a size setting. Count
/// the inflated bytes through `take` first, so a compressed bomb is refused
/// before the interpreter asks for the whole stream.
fn flate_size(data: &[u8], limit: u64) -> Result<u64, FlateError> {
    use flate2::read::{DeflateDecoder, ZlibDecoder};

    match bounded_flate_count(ZlibDecoder::new(data), limit) {
        Err(FlateError::Unsupported) => bounded_flate_count(DeflateDecoder::new(data), limit),
        sized_or_large => sized_or_large,
    }
}

fn last_xref_offset(data: &[u8]) -> Option<usize> {
    let needle = b"startxref";
    let position = data
        .windows(needle.len())
        .rposition(|window| window == &needle[..])?;
    let mut reader = Reader::new(data);
    reader.jump(position);
    reader.forward_tag(needle)?;
    reader.skip_white_spaces_and_comments();
    usize::try_from(reader.read_without_context::<i32>()?).ok()
}

fn xref_predecessors(dict: &Dict<'_>) -> Vec<usize> {
    let mut offsets = Vec::new();
    for key in [PREV, XREF_STM] {
        if let Some(offset) = dict
            .get::<i32>(key)
            .and_then(|value| usize::try_from(value).ok())
        {
            offsets.push(offset);
        }
    }
    offsets
}

/// Reads a classic xref table's trailer without decoding anything, only to
/// reach the sections Hayro will follow before the object budget exists.
fn xref_table_trailer<'a>(
    reader: &mut Reader<'a>,
    context: &ReaderContext<'a>,
) -> Option<Dict<'a>> {
    reader.skip_white_spaces();
    reader.forward_tag(b"xref")?;
    loop {
        reader.skip_white_spaces();
        let Some(_start) = reader.read_without_context::<u32>() else {
            break;
        };
        reader.skip_white_spaces();
        let count = reader.read_without_context::<u32>()?;
        reader.skip_white_spaces();
        let bytes = 20usize.checked_mul(count as usize)?;
        reader.jump(reader.offset().checked_add(bytes)?);
    }
    reader.skip_white_spaces();
    reader.forward_tag(b"trailer")?;
    reader.skip_white_spaces();
    reader.read_with_context::<Dict<'_>>(context)
}

/// `Pdf::new` follows the xref chain and decodes an xref stream before it
/// exposes the document's objects. Count those streams first, following the
/// same `/Prev` and `/XRefStm` links, so a small compressed bomb cannot allocate
/// before the preview's bounds apply.
#[cfg(test)]
fn cross_reference_streams_within_bounds(
    data: &[u8],
    limit: u64,
    cancelled: &AtomicBool,
) -> Result<(), &'static str> {
    let mut remaining = u64::MAX;
    let mut checked = HashSet::new();
    cross_reference_streams_with_budget(data, limit, &mut remaining, &mut checked, cancelled)
}

fn cross_reference_streams_with_budget(
    data: &[u8],
    stream_limit: u64,
    remaining: &mut u64,
    checked: &mut HashSet<(usize, usize)>,
    cancelled: &AtomicBool,
) -> Result<(), &'static str> {
    // Without `startxref`, Hayro builds its own table by scanning objects.
    // There is no xref chain to preflight in that case.
    let Some(start) = last_xref_offset(data) else {
        return Ok(());
    };
    let context = ReaderContext::dummy();
    let mut visited = Vec::new();
    let mut pending = vec![start];
    while let Some(offset) = pending.pop() {
        if stopped(cancelled) {
            return Err("This PDF is no longer available.");
        }
        if offset >= data.len() || visited.contains(&offset) {
            continue;
        }
        if visited.len() >= MAX_XREF_CHAIN_DEPTH {
            return Err("This PDF is too complex to preview.");
        }
        visited.push(offset);
        let mut reader = Reader::new(data);
        reader.jump(offset);
        reader.skip_white_spaces_and_comments();
        let mut header = reader.clone();
        if header.read_without_context::<ObjectIdentifier>().is_some() {
            header.skip_white_spaces_and_comments();
            let Some(Object::Stream(stream)) = header.read_with_context::<Object<'_>>(&context)
            else {
                continue;
            };
            check_structural_stream(data, &stream, stream_limit, remaining, checked)?;
            pending.extend(xref_predecessors(stream.dict()));
        } else if let Some(trailer) = xref_table_trailer(&mut reader, &context) {
            pending.extend(xref_predecessors(&trailer));
        }
    }
    Ok(())
}

/// Hayro decodes every `/ObjStm` it finds while scanning for a fallback xref,
/// and again when it resolves an object stored in one. Bound those streams in
/// the raw bytes before construction, since the object budget only exists
/// after `Pdf::new` returns.
#[cfg(test)]
fn object_streams_within_bounds(
    data: &[u8],
    limit: u64,
    cancelled: &AtomicBool,
) -> Result<(), &'static str> {
    let mut remaining = u64::MAX;
    let mut checked = HashSet::new();
    object_streams_with_budget(data, limit, &mut remaining, &mut checked, cancelled)
}

fn object_streams_with_budget(
    data: &[u8],
    stream_limit: u64,
    remaining: &mut u64,
    checked: &mut HashSet<(usize, usize)>,
    cancelled: &AtomicBool,
) -> Result<(), &'static str> {
    let context = ReaderContext::dummy();
    let mut pos = 0usize;
    while pos + 1 < data.len() {
        if stopped(cancelled) {
            return Err("This PDF is no longer available.");
        }
        let Some(relative) = data[pos..].windows(2).position(|window| window == b"<<") else {
            break;
        };
        let start = pos + relative;
        let mut reader = Reader::new(data);
        reader.jump(start);
        if let Some(dict) = reader.read_with_context::<Dict<'_>>(&context)
            && dict.get::<Name<'_>>(TYPE).as_deref() == Some(b"ObjStm")
        {
            let mut stream_reader = Reader::new(data);
            stream_reader.jump(start);
            if let Some(stream) = stream_reader.read_with_context::<Stream<'_>>(&context) {
                check_structural_stream(data, &stream, stream_limit, remaining, checked)?;
            }
            // Advance past the dictionary only, not past `endstream`: Hayro's
            // fallback scanner resumes right after `>>` and scans the payload.
            pos = reader.offset().max(start + 2);
        } else {
            pos = start + 2;
        }
    }
    Ok(())
}

fn dict_span(base: &[u8], dict: &Dict<'_>) -> Option<(usize, usize)> {
    let slice = dict.data();
    let ptr = slice.as_ptr();
    if !base.as_ptr_range().contains(&ptr) {
        return None;
    }
    let offset = (ptr as usize).checked_sub(base.as_ptr() as usize)?;
    (offset.checked_add(slice.len())? <= base.len()).then_some((offset, slice.len()))
}

fn check_structural_stream(
    base: &[u8],
    stream: &Stream<'_>,
    stream_limit: u64,
    remaining: &mut u64,
    checked: &mut HashSet<(usize, usize)>,
) -> Result<(), &'static str> {
    let span = dict_span(base, stream.dict());
    if span.is_some_and(|key| checked.contains(&key)) {
        return Ok(());
    }
    check_stream_within_budget(stream, &stream.filters(), stream_limit, remaining)?;
    if let Some(key) = span {
        checked.insert(key);
    }
    Ok(())
}

fn check_stream_within_budget(
    stream: &Stream<'_>,
    filters: &[Filter],
    stream_limit: u64,
    remaining: &mut u64,
) -> Result<(), &'static str> {
    let limit = (*remaining).min(stream_limit);
    let size = match data_stream_within_bounds(stream, filters, limit) {
        Ok(size) => size,
        Err("This PDF has a stream that expands too far.") if *remaining < stream_limit => {
            return Err("This PDF is too complex to preview.");
        }
        Err(message) => return Err(message),
    };
    *remaining = remaining.saturating_sub(size);
    Ok(())
}

fn is_image_only_filter(filters: &[Filter]) -> bool {
    matches!(
        filters,
        [Filter::DctDecode | Filter::JpxDecode | Filter::Jbig2Decode | Filter::CcittFaxDecode]
    )
}

/// Check data filters before Hayro can apply them. Reject chains: bounding one
/// stage does not bound the next buffer Hayro allocates. Leave unsupported
/// encodings to the system viewer instead of asking Hayro to try them.
fn data_stream_within_bounds(
    stream: &Stream<'_>,
    filters: &[Filter],
    limit: u64,
) -> Result<u64, &'static str> {
    let too_large = "This PDF has a stream that expands too far.";
    let unsupported = "This PDF is too complex to preview.";
    let max_size = match filters {
        [] | [Filter::AsciiHexDecode] => stream.raw_data().len() as u64,
        // One ASCII85 `z` expands to four bytes. Other groups expand less.
        [Filter::Ascii85Decode] => (stream.raw_data().len() as u64).saturating_mul(4),
        [Filter::FlateDecode] => {
            flate_size(stream.raw_data().as_ref(), limit).map_err(|err| match err {
                FlateError::TooLarge => too_large,
                FlateError::Unsupported => unsupported,
            })?
        }
        _ => return Err(unsupported),
    };
    if max_size > limit {
        Err(too_large)
    } else {
        Ok(max_size)
    }
}

#[cfg(test)]
fn streams_within_bounds(pdf: &Pdf, cancelled: &AtomicBool) -> Result<(), &'static str> {
    streams_within_limits(
        pdf,
        MAX_DECODED_STREAM_BYTES,
        MAX_TOTAL_STREAM_BYTES,
        cancelled,
    )
}

#[cfg(test)]
fn streams_within_limits(
    pdf: &Pdf,
    stream_limit: u64,
    total_limit: u64,
    cancelled: &AtomicBool,
) -> Result<(), &'static str> {
    let mut remaining = total_limit;
    streams_within_budget(
        pdf,
        stream_limit,
        &mut remaining,
        &HashSet::new(),
        cancelled,
    )
}

fn streams_within_budget(
    pdf: &Pdf,
    stream_limit: u64,
    remaining: &mut u64,
    already_checked: &HashSet<(usize, usize)>,
    cancelled: &AtomicBool,
) -> Result<(), &'static str> {
    let base = pdf.data().as_ref();
    for object in pdf.objects() {
        if stopped(cancelled) {
            return Err("This PDF is no longer available.");
        }
        let Some(stream) = object.into_stream() else {
            continue;
        };
        if dict_span(base, stream.dict()).is_some_and(|span| already_checked.contains(&span)) {
            continue;
        }
        let filters = stream.filters();
        // Hayro will not use an image codec to decode a data stream. Keep
        // ordinary photos on its image path, but never skip a filter chain.
        if is_image_only_filter(&filters) {
            continue;
        }
        check_stream_within_budget(&stream, &filters, stream_limit, remaining)?;
    }
    Ok(())
}

fn stream_content_bytes(stream: &Stream<'_>, limit: u64) -> Result<u64, &'static str> {
    let filters = stream.filters();
    if is_image_only_filter(&filters) {
        return Ok(0);
    }
    data_stream_within_bounds(stream, &filters, limit)
}

fn page_content_bytes(
    page: &Page<'_>,
    limit: u64,
    stream_sizes: &mut HashMap<(u32, i32), u64>,
    cancelled: &AtomicBool,
) -> Result<u64, &'static str> {
    let too_large = "This PDF has a stream that expands too far.";
    let Some(raw) = page.raw().get_raw::<Object<'_>>(CONTENTS) else {
        return Ok(0);
    };
    let array = match raw {
        MaybeRef::Ref(obj_ref) => {
            let key = (obj_ref.obj_number, obj_ref.gen_number);
            if let Some(&cached) = stream_sizes.get(&key) {
                return Ok(cached);
            }
            let Some(object) = page.xref().get::<Object<'_>>(obj_ref.into()) else {
                return Ok(0);
            };
            match object {
                Object::Stream(stream) => {
                    let size = stream_content_bytes(&stream, limit)?;
                    stream_sizes.insert(key, size);
                    return Ok(size);
                }
                Object::Array(array) => array,
                _ => return Ok(0),
            }
        }
        MaybeRef::NotRef(Object::Stream(stream)) => return stream_content_bytes(&stream, limit),
        MaybeRef::NotRef(Object::Array(array)) => array,
        MaybeRef::NotRef(_) => return Ok(0),
    };
    let mut total = 0u64;
    for item in array.raw_iter() {
        if stopped(cancelled) {
            return Err("This PDF is no longer available.");
        }
        let size = match item {
            MaybeRef::Ref(obj_ref) => {
                let key = (obj_ref.obj_number, obj_ref.gen_number);
                if let Some(&cached) = stream_sizes.get(&key) {
                    cached
                } else if let Some(stream) = page.xref().get::<Stream<'_>>(obj_ref.into()) {
                    let size = stream_content_bytes(&stream, limit)?;
                    stream_sizes.insert(key, size);
                    size
                } else {
                    continue;
                }
            }
            MaybeRef::NotRef(object) => {
                let Some(stream) = object.into_stream() else {
                    continue;
                };
                stream_content_bytes(&stream, limit)?
            }
        };
        // Hayro inserts one separator byte between concatenated page streams.
        total = total.saturating_add(size).saturating_add(1);
        if total > limit {
            return Err(too_large);
        }
    }
    Ok(total)
}

fn page_contents_within_bounds(
    pdf: &Pdf,
    limit: u64,
    cancelled: &AtomicBool,
) -> Result<Vec<u64>, &'static str> {
    let pages = pdf.pages();
    if pages.len() > MAX_PAGES {
        return Err("This PDF has too many pages to preview.");
    }
    let mut stream_sizes = HashMap::new();
    let mut per_page = Vec::with_capacity(pages.len());
    for page in pages.iter() {
        if stopped(cancelled) {
            return Err("This PDF is no longer available.");
        }
        per_page.push(page_content_bytes(
            page,
            limit,
            &mut stream_sizes,
            cancelled,
        )?);
    }
    Ok(per_page)
}

fn valid_dimensions(width: f32, height: f32) -> bool {
    width.is_finite()
        && height.is_finite()
        && width > 0.0
        && height > 0.0
        && width <= MAX_PAGE_POINTS
        && height <= MAX_PAGE_POINTS
}

pub fn render_scale(width: f32, height: f32, requested: f32) -> Option<f32> {
    render_scale_with_side(width, height, requested, MAX_RENDER_SIDE as usize)
}

/// The same bounds as `render_scale`, with the viewport's texture limit added.
/// egui debug-asserts that an uploaded texture fits this side on every axis.
pub fn render_scale_with_side(
    width: f32,
    height: f32,
    requested: f32,
    max_texture_side: usize,
) -> Option<f32> {
    if !valid_dimensions(width, height) || !requested.is_finite() || requested <= 0.0 {
        return None;
    }
    if max_texture_side == 0 {
        return None;
    }
    let area = f64::from(width) * f64::from(height);
    let area_scale = (f64::from(MAX_RENDER_PIXELS) / area).sqrt() as f32;
    let side = max_texture_side as f32;
    let scale = requested
        .min(MAX_RENDER_SCALE)
        .min(MAX_RENDER_SIDE / width.max(height))
        .min(area_scale)
        .min(side / width.max(height));
    (scale.is_finite() && scale > 0.0).then_some(scale)
}

fn render_page<'a>(
    page: &'a hayro::hayro_syntax::page::Page<'a>,
    cache: &RenderCache<'a>,
    interpreter: &InterpreterSettings,
    settings: &RenderSettings,
    requested_scale: f32,
) -> Option<ColorImage> {
    let (width, height) = page.render_dimensions();
    let scale = render_scale(width, height, requested_scale)?;
    let pixmap = render(
        page,
        cache,
        interpreter,
        settings,
        &PixmapSettings {
            x_scale: scale,
            y_scale: scale,
            bg_color: WHITE,
        },
    );
    let (width, height) = (usize::from(pixmap.width()), usize::from(pixmap.height()));
    if width == 0
        || height == 0
        || width.max(height) as f32 > MAX_RENDER_SIDE
        || (width * height) as f32 > MAX_RENDER_PIXELS
    {
        return None;
    }
    Some(ColorImage::from_rgba_premultiplied(
        [width, height],
        pixmap.data_as_u8_slice(),
    ))
}

/// Extracts Unicode runs in the same document coordinates the page is drawn
/// in. Text that cannot be mapped is skipped: a search must not claim a match
/// on a glyph it cannot name.
#[cfg(any(test, feature = "demo"))]
fn extract_text(pages: &[hayro::hayro_syntax::page::Page<'_>]) -> Vec<Vec<TextGlyph>> {
    let mut remaining = MAX_GLYPHS_TOTAL;
    pages
        .iter()
        .enumerate()
        .map(|(page, page_ref)| {
            let (extracted, _) = extract_page(page_ref, page, remaining);
            remaining = remaining.saturating_sub(extracted.len());
            extracted
        })
        .collect()
}

fn extract_page(
    page_ref: &hayro::hayro_syntax::page::Page<'_>,
    page: usize,
    limit: usize,
) -> (Vec<TextGlyph>, bool) {
    if limit == 0 {
        return (Vec::new(), true);
    }
    let (width, height) = page_ref.render_dimensions();
    if !valid_dimensions(width, height) {
        return (Vec::new(), false);
    }
    let cache = InterpreterCache::new();
    let mut context = Context::new(
        page_ref.initial_transform(true).to_kurbo(),
        KurboRect::new(0.0, 0.0, f64::from(width), f64::from(height)),
        &cache,
        page_ref.xref(),
        InterpreterSettings::default(),
    );
    let mut extractor = TextExtractor {
        page,
        order: 0,
        glyphs: Vec::new(),
        limit: limit.min(MAX_GLYPHS_PER_PAGE),
        truncated: false,
        last_fill: None,
        dropped_fill: None,
        last_extent: None,
    };
    interpret_page(page_ref, &mut context, &mut extractor);
    (extractor.glyphs, extractor.truncated)
}

/// Keeps a panic from a malformed PDF on the worker instead of ending the app.
/// Releases keep `panic = "unwind"` so this boundary can return an error.
fn guarded<T>(operation: impl FnOnce() -> T) -> Result<T, ()> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(operation)).map_err(|_| ())
}

/// Turns one page extraction into glyphs and whether the index is incomplete.
/// A panic must not look like a successfully empty page.
fn extraction_outcome<E>(result: Result<(Vec<TextGlyph>, bool), E>) -> (Vec<TextGlyph>, bool) {
    match result {
        Ok((glyphs, truncated)) => (glyphs, truncated),
        Err(_) => (Vec::new(), true),
    }
}

/// The visible contents and positioned geometry of one run, enough to
/// recognize Hayro's fill and stroke callbacks for the same text without
/// merging independent runs that share only an origin.
type RunSignature = Vec<(String, [u64; 6])>;

/// A fixed-size identity used once a page has no index capacity left. It walks
/// the whole run, so an independent stroke that differs in the middle cannot
/// masquerade as the paired stroke of a fill, without retaining its signature.
#[derive(Clone, Copy, PartialEq)]
struct RunMarker {
    glyphs: usize,
    hash: u128,
}

fn run_marker(glyph_run: &GlyphRun<'_, '_>, props: &DrawProps<'_>) -> RunMarker {
    const OFFSET: u128 = 0x6a09_e667_f3bc_cc90_8bb2_1366_ea95_7d3e;
    const PRIME: u128 = 0x100_0000_01b3;
    fn mix(hash: &mut u128, value: u64) {
        *hash ^= u128::from(value);
        *hash = hash.wrapping_mul(PRIME);
    }
    fn mix_unicode(hash: &mut u128, unicode: BfString) {
        match unicode {
            BfString::Char(ch) => mix(hash, u64::from(ch)),
            BfString::String(text) => {
                mix(hash, text.len() as u64);
                for byte in text.as_bytes() {
                    mix(hash, u64::from(*byte));
                }
            }
        }
    }
    let glyphs = glyph_run.glyphs();
    let mut hash = OFFSET;
    mix(&mut hash, glyphs.len() as u64);
    for glyph in glyphs.iter() {
        let [a, b, c, d, e, f] = (props.transform * glyph.transform()).as_coeffs();
        for value in [a, b, c, d, e, f] {
            mix(&mut hash, value.to_bits());
        }
        if let Some(unicode) = glyph.as_unicode() {
            mix_unicode(&mut hash, unicode);
        }
    }
    RunMarker {
        glyphs: glyphs.len(),
        hash,
    }
}

fn run_signature(glyph_run: &GlyphRun<'_, '_>, props: &DrawProps<'_>) -> RunSignature {
    glyph_run
        .glyphs()
        .iter()
        .filter_map(|glyph| {
            let text = match glyph.as_unicode()? {
                BfString::Char(c) => c.to_string(),
                BfString::String(text) => text,
            };
            let transform = props.transform * glyph.transform();
            let [a, b, c, d, e, f] = transform.as_coeffs();
            Some((
                text,
                [
                    a.to_bits(),
                    b.to_bits(),
                    c.to_bits(),
                    d.to_bits(),
                    e.to_bits(),
                    f.to_bits(),
                ],
            ))
        })
        .collect()
}

struct TextExtractor {
    page: usize,
    order: usize,
    glyphs: Vec<TextGlyph>,
    limit: usize,
    truncated: bool,
    last_fill: Option<RunSignature>,
    /// Identity of a fill that had no room left to index its text. Its paired
    /// stroke still arrives, but needs no full signature to be recognized.
    dropped_fill: Option<RunMarker>,
    /// Furthest point of the last emitted glyph along its own baseline,
    /// measured from that glyph's origin. Kept out of `TextGlyph` because only
    /// extraction needs it.
    last_extent: Option<f32>,
}

impl hayro::hayro_interpret::Device<'_> for TextExtractor {
    fn draw_path(&mut self, _: &hayro::kurbo::BezPath, _: DrawProps<'_>, _: &DrawMode) {}

    fn push_clip_path(&mut self, _: &ClipPath) {}

    fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'_>>, _: BlendMode) {}

    fn draw_glyph_run(
        &mut self,
        glyph_run: &GlyphRun<'_, '_>,
        props: DrawProps<'_>,
        draw_mode: &DrawMode,
    ) {
        let marker = run_marker(glyph_run, &props);
        if self.glyphs.len() >= self.limit {
            // A compact marker still consumes the stroke paired with a fill
            // that ended at the cap, so the next unrelated run cannot inherit
            // its identity and the complete page stays complete.
            if matches!(draw_mode, DrawMode::Stroke(_)) && self.dropped_fill == Some(marker) {
                self.dropped_fill = None;
                self.last_fill = None;
                return;
            }
            // No run can be stored now. A distinct eligible run loses text.
            self.truncated = true;
            self.dropped_fill = if matches!(draw_mode, DrawMode::Fill(_)) {
                Some(marker)
            } else {
                None
            };
            self.last_fill = None;
            return;
        }
        let signature = run_signature(glyph_run, &props);
        // Fill-and-stroke text arrives as a fill callback followed by a
        // stroke callback for the same run. Index that pair once, while a
        // stroke-only run remains searchable.
        if matches!(draw_mode, DrawMode::Stroke(_)) && self.last_fill.as_ref() == Some(&signature) {
            self.last_fill = None;
            return;
        }
        self.last_fill = if matches!(draw_mode, DrawMode::Fill(_)) {
            Some(signature)
        } else {
            None
        };
        self.dropped_fill = None;
        let glyphs = glyph_run.glyphs();
        for (index, glyph) in glyphs.iter().enumerate() {
            let text = match glyph.as_unicode() {
                Some(BfString::Char(c)) => c.to_string(),
                Some(BfString::String(text)) => text,
                None => continue,
            };
            // Reaching the cap is not loss: only another glyph that needs a
            // slot is. Checking here also leaves a marker for this fill's
            // paired stroke callback.
            if self.glyphs.len() >= self.limit {
                self.truncated = true;
                if matches!(draw_mode, DrawMode::Fill(_)) {
                    self.dropped_fill = Some(marker);
                    self.last_fill = None;
                }
                return;
            }
            // Hayro scales glyph transforms by 1 / UNITS_PER_EM (1000), so
            // the corners below are in the font's own coordinate space. A
            // vertical-writing font advances upright outlines along Y, so
            // the glyph transform's X axis is not its text baseline.
            let transform = props.transform * glyph.transform();
            let origin = transform * Point::ZERO;
            let [a, b, c, d, _, _] = transform.as_coeffs();
            let x_scale = a.hypot(b);
            let y_scale = c.hypot(d);
            let vertical = matches!(glyph_run.writing_mode(), WritingMode::Vertical);
            let transform_axis = if vertical { (c, d) } else { (a, b) };
            let advance_scale = transform_axis.0.hypot(transform_axis.1);
            // An upright vertical font advances against the outline transform's
            // Y axis. The baseline used for gaps must point where the next
            // glyph actually goes, not along the transform axis.
            let forward_sign = if vertical { -1.0 } else { 1.0 };
            let baseline_units = (
                forward_sign * transform_axis.0 / advance_scale,
                forward_sign * transform_axis.1 / advance_scale,
            );
            let baseline = (baseline_units.0 as f32, baseline_units.1 as f32);
            let em_x = (x_scale * UNITS_PER_EM) as f32;
            let em_y = (y_scale * UNITS_PER_EM) as f32;
            let height = em_y.max(em_x * 0.25);
            if !height.is_finite() || height <= 0.0 || advance_scale <= 0.0 {
                continue;
            }
            let font_advance = if vertical {
                // `advance_width` is the horizontal metric and is zero for an
                // upright vertical font. Use the em's nominal vertical step:
                // W2/DW2 is not exposed here, and the next origin's distance
                // would fold a TJ gap into the preceding glyph's extent.
                Some(UNITS_PER_EM)
            } else {
                match &**glyph {
                    Glyph::Outline(g) => g.advance_width(),
                    Glyph::Type3(g) => g.advance_width(),
                }
                .map(f64::from)
                .filter(|units| units.is_finite() && *units > 0.0 && *units < UNITS_PER_EM * 4.0)
            };
            let next_advance = glyphs
                .get(index + 1)
                .map(|next| {
                    ((props.transform * next.transform() * Point::ZERO) - origin).hypot()
                        / advance_scale
                })
                .filter(|units| units.is_finite() && *units > 0.0 && *units < UNITS_PER_EM * 1.8);
            let advance_units = font_advance
                .or(next_advance)
                .unwrap_or(UNITS_PER_EM * 0.55 * text.chars().count().max(1) as f64);
            let forward_units = forward_sign * advance_units;
            let corners = if vertical {
                [
                    Point::new(GLYPH_BOTTOM_UNITS, 0.0),
                    Point::new(GLYPH_TOP_UNITS, 0.0),
                    Point::new(GLYPH_TOP_UNITS, forward_units),
                    Point::new(GLYPH_BOTTOM_UNITS, forward_units),
                ]
            } else {
                [
                    Point::new(0.0, GLYPH_BOTTOM_UNITS),
                    Point::new(0.0, GLYPH_TOP_UNITS),
                    Point::new(advance_units, GLYPH_TOP_UNITS),
                    Point::new(advance_units, GLYPH_BOTTOM_UNITS),
                ]
            };
            let mut min_x = f64::INFINITY;
            let mut min_y = f64::INFINITY;
            let mut max_x = f64::NEG_INFINITY;
            let mut max_y = f64::NEG_INFINITY;
            let origin_projection = origin.x * baseline_units.0 + origin.y * baseline_units.1;
            let mut extent = f64::NEG_INFINITY;
            for corner in corners {
                let point = transform * corner;
                min_x = min_x.min(point.x);
                min_y = min_y.min(point.y);
                max_x = max_x.max(point.x);
                max_y = max_y.max(point.y);
                extent = extent.max(
                    point.x * baseline_units.0 + point.y * baseline_units.1 - origin_projection,
                );
            }
            if ![min_x, min_y, max_x, max_y]
                .iter()
                .all(|value| value.is_finite())
                || !extent.is_finite()
            {
                continue;
            }
            // Transforming every corner keeps the box over the painted letter
            // when the page turns the text 90 degrees.
            let rect = egui::Rect::from_min_max(
                egui::pos2(min_x as f32, min_y as f32),
                egui::pos2(max_x as f32, max_y as f32),
            );
            let extent = extent as f32;
            let inferred_space =
                self.glyphs
                    .last()
                    .zip(self.last_extent)
                    .is_some_and(|(prev, prev_extent)| {
                        let (bx, by) = baseline;
                        let dx = origin.x as f32 - prev.origin.0;
                        let dy = origin.y as f32 - prev.origin.1;
                        // Text advances along its baseline; a new line moves across
                        // it. Device X and Y only coincide with those for upright text.
                        let aligned = (dx * by - dy * bx).abs() < height * 0.4;
                        prev.page == self.page
                            && aligned
                            && same_baseline(prev.baseline, baseline_units)
                            && word_gap(prev, prev_extent, (origin.x, origin.y)) > height * 0.22
                            && !prev.text.chars().last().is_some_and(char::is_whitespace)
                            && !text.chars().next().is_some_and(char::is_whitespace)
                    });
            self.glyphs.push(TextGlyph {
                page: self.page,
                order: self.order,
                text,
                origin: (origin.x as f32, origin.y as f32),
                baseline,
                rect,
                inferred_space,
            });
            self.last_extent = Some(extent);
            self.order += 1;
        }
        if self.glyphs.len() >= self.limit && matches!(draw_mode, DrawMode::Fill(_)) {
            // The last glyph filled the index. Remember this run so its
            // fill-and-stroke duplicate is not mistaken for lost text.
            self.dropped_fill = Some(marker);
            self.last_fill = None;
        }
    }

    fn pop_clip(&mut self) {}

    fn pop_transparency_group(&mut self) {}

    fn draw_image(&mut self, _: Image<'_, '_>, _: ImageDrawProps<'_>) {}
}

#[cfg(any(test, feature = "demo"))]
pub fn demo_pdf() -> Vec<u8> {
    let first = b"0.16 0.25 0.45 rg 20 270 160 12 re f\nBT /F1 12 Tf 0.95 0.97 1 rg 24 273 Td (Find me in the report) Tj ET\n0.72 0.75 0.80 rg 20 250 120 4 re f\n0.82 0.84 0.87 rg 20 235 156 3 re f\nBT /F1 10 Tf 0.16 0.25 0.45 rg 20 213 Td (Aurora notes) Tj ET\n0.82 0.84 0.87 rg 20 224 148 3 re f\n0.82 0.84 0.87 rg 20 213 155 3 re f\n0.82 0.84 0.87 rg 20 202 103 3 re f\n0.16 0.56 0.62 rg 20 105 74 68 re f\n0.88 0.25 0.28 rg 106 105 74 68 re f\n0.82 0.84 0.87 rg 20 86 160 3 re f\n0.82 0.84 0.87 rg 20 75 140 3 re f\n";
    let second = b"0.16 0.25 0.45 rg 20 270 160 12 re f\nBT /F1 12 Tf 0.95 0.97 1 rg 24 273 Td (Search the second page) Tj ET\n0.82 0.84 0.87 rg 20 248 156 4 re f\n0.82 0.84 0.87 rg 20 235 144 3 re f\n0.25 0.35 0.8 rg 20 80 160 112 re f\n0.18 0.58 0.55 rg 34 94 25 48 re f\n0.88 0.48 0.24 rg 72 94 25 78 re f\n0.5 0.38 0.72 rg 110 94 25 60 re f\n0.19 0.62 0.48 rg 148 94 20 92 re f\nBT /F1 10 Tf 0.95 0.97 1 rg 34 104 Td (Caf\\351 resume) Tj ET\n";
    let bodies = [
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Contents 4 0 R /Resources << /Font << /F1 7 0 R >> >> >>".to_vec(),
        stream(first),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Contents 6 0 R /Resources << /Font << /F1 7 0 R >> >> >>".to_vec(),
        stream(second),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec(),
    ];
    serialize_pdf(&bodies)
}

#[cfg(any(test, feature = "demo"))]
pub fn demo_text() -> Vec<Vec<TextGlyph>> {
    let pdf = Pdf::new(demo_pdf()).expect("the synthetic PDF parses");
    let pages = pdf.pages();
    extract_text(pages)
}

#[cfg(any(test, feature = "demo"))]
fn serialize_pdf(bodies: &[Vec<u8>]) -> Vec<u8> {
    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut offsets = vec![0usize];
    for (index, body) in bodies.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        bytes.extend_from_slice(body);
        bytes.extend_from_slice(b"\nendobj\n");
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n", offsets.len()).as_bytes());
    bytes.extend_from_slice(b"0000000000 65535 f \n");
    for offset in offsets.iter().skip(1) {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            offsets.len()
        )
        .as_bytes(),
    );
    bytes
}

#[cfg(any(test, feature = "demo"))]
fn stream(contents: &[u8]) -> Vec<u8> {
    let mut bytes = format!("<< /Length {} >>\nstream\n", contents.len()).into_bytes();
    bytes.extend_from_slice(contents);
    bytes.extend_from_slice(b"endstream");
    bytes
}

#[cfg(test)]
fn filtered_stream(filter: &str, contents: &[u8]) -> Vec<u8> {
    let mut bytes = format!(
        "<< /Length {} /Filter {filter} >>\nstream\n",
        contents.len()
    )
    .into_bytes();
    bytes.extend_from_slice(contents);
    bytes.extend_from_slice(b"endstream");
    bytes
}

#[cfg(test)]
fn pdf_with_filtered_stream(filter: &str, contents: &[u8]) -> Vec<u8> {
    let bodies = [
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Contents 4 0 R /Resources << >> >>"
            .to_vec(),
        filtered_stream(filter, contents),
    ];
    serialize_pdf(&bodies)
}

#[cfg(test)]
fn xref_stream_with_filter(filter: &str, contents: &[u8]) -> Vec<u8> {
    let mut bytes = b"%PDF-1.5\n".to_vec();
    let offset = bytes.len();
    bytes.extend_from_slice(
        format!(
            "1 0 obj\n<< /Type /XRef /Size 2 /W [1 2 1] /Filter {filter} /Length {} >>\nstream\n",
            contents.len()
        )
        .as_bytes(),
    );
    bytes.extend_from_slice(contents);
    bytes.extend_from_slice(b"\nendstream\nendobj\n");
    bytes.extend_from_slice(format!("startxref\n{offset}\n%%EOF\n").as_bytes());
    bytes
}

#[cfg(test)]
fn zlib(data: &[u8]) -> Vec<u8> {
    use std::io::Write;

    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf_preview::{PageGeometry, PreviewState};
    use std::path::PathBuf;

    fn assert_find_and_copy(text: &[Vec<TextGlyph>], query: &str, expected: &str) {
        let mut state = PreviewState::new(PathBuf::new(), "test".into());
        state.set_text(text.to_vec());
        state.set_query(query.into());
        assert_eq!(state.match_count(), 1, "Find must see {query:?}");
        let geometry = [PageGeometry {
            page: 0,
            rect: egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(200.0, 300.0)),
            size: egui::vec2(200.0, 300.0),
        }];
        // Rotated glyphs have overlapping axis-aligned boxes, so the centre of
        // the first box can fall inside a later one. Pick a corner that maps
        // back to the first glyph before sweeping to the last.
        let first = text[0].first().unwrap().rect;
        let last = text[0].last().unwrap().rect.center();
        let corners = [
            (0.05, 0.05),
            (0.95, 0.05),
            (0.05, 0.95),
            (0.95, 0.95),
            (0.5, 0.5),
        ];
        let copied = corners.iter().find_map(|(x, y)| {
            let pointer = egui::pos2(
                first.min.x + first.width() * x,
                first.min.y + first.height() * y,
            );
            state.clear_selection();
            (state.select(pointer, &geometry, false) && state.select(last, &geometry, true))
                .then(|| state.selection_text())
                .filter(|text| text.as_deref() == Some(expected))
        });
        assert!(
            copied.is_some(),
            "Find must copy {expected:?} from its text"
        );
    }

    #[test]
    fn pdf_work_panics_are_caught_on_the_worker() {
        assert!(guarded(|| panic!("malformed PDF")).is_err());
    }

    #[test]
    fn dropping_a_worker_does_not_join_on_the_caller() {
        let (request_tx, _request_rx) = sync_channel(1);
        let (_event_tx, event_rx) = sync_channel(1);
        let (release_tx, release_rx) = sync_channel::<()>(0);
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancelled);
        let signal = SignalOnExit::default();
        let finished = Arc::clone(&signal.finished);
        let join = thread::spawn(move || {
            let _signal = signal;
            release_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
            assert!(stopped(&worker_cancel), "dropping cancels the worker");
        });
        let worker = Worker {
            requests: request_tx,
            events: event_rx,
            cancelled,
            context: Arc::new(RwLock::new(egui::Context::default())),
            finished: Arc::clone(&finished),
        };
        drop(worker);
        assert!(
            retired_workers()
                .iter()
                .any(|done| Arc::ptr_eq(done, &finished))
        );
        let (started_tx, started_rx) = sync_channel(0);
        let (resumed_tx, resumed_rx) = sync_channel(1);
        let previous = Arc::clone(&finished);
        let successor = thread::spawn(move || {
            started_tx.send(()).unwrap();
            wait_for_previous_cleanups(&[previous], &AtomicBool::new(false));
            resumed_tx.send(()).unwrap();
        });
        started_rx.recv().unwrap();
        assert_eq!(
            resumed_rx.recv_timeout(std::time::Duration::from_millis(50)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        );
        release_tx.send(()).unwrap();
        resumed_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        join.join().unwrap();
        successor.join().unwrap();
        assert!(finished.load(Ordering::Relaxed));
        assert!(
            !retired_workers()
                .iter()
                .any(|done| Arc::ptr_eq(done, &finished))
        );
    }

    #[test]
    fn a_worker_does_not_wait_for_its_own_cleanup() {
        let own = SignalOnExit::default();
        retired_workers().push(Arc::clone(&own.finished));
        wait_for_previous_cleanups(&[], &AtomicBool::new(false));
    }

    #[test]
    fn a_cancelled_worker_leaves_the_predecessor_wait() {
        let previous = SignalOnExit::default();
        let predecessor = Arc::clone(&previous.finished);
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancelled);
        let join =
            thread::spawn(move || wait_for_previous_cleanups(&[predecessor], &worker_cancel));
        {
            let _guard = retired_workers();
            cancelled.store(true, Ordering::Relaxed);
            CLEANUP_DONE.notify_all();
        }
        join.join().unwrap();
        assert!(!previous.finished.load(Ordering::Relaxed));
    }

    #[test]
    fn flate_size_stops_at_the_bound_without_collecting_the_stream() {
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
        std::io::Write::write_all(&mut encoder, &vec![b'x'; 4_096]).unwrap();
        let encoded = encoder.finish().unwrap();
        assert!(matches!(
            flate_size(&encoded, 64),
            Err(FlateError::TooLarge)
        ));

        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
        std::io::Write::write_all(&mut encoder, b"tiny").unwrap();
        let encoded = encoder.finish().unwrap();
        assert!(matches!(flate_size(&encoded, 64), Ok(4)));
    }

    #[test]
    fn cross_reference_stream_decode_is_bounded_before_pdf_new() {
        use std::io::Write;
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
        encoder.write_all(&vec![b'x'; 4_096]).unwrap();
        let compressed = encoder.finish().unwrap();
        let mut bytes = b"%PDF-1.5\n".to_vec();
        let offset = bytes.len();
        bytes.extend_from_slice(
            format!(
                "1 0 obj\n<< /Type /XRef /Size 2 /W [1 2 1] /Filter /FlateDecode /Length {} >>\nstream\n",
                compressed.len()
            )
            .as_bytes(),
        );
        bytes.extend_from_slice(&compressed);
        bytes.extend_from_slice(b"\nendstream\nendobj\n");
        bytes.extend_from_slice(format!("startxref\n{offset}\n%%EOF\n").as_bytes());
        let cancelled = AtomicBool::new(false);
        assert!(
            cross_reference_streams_within_bounds(&bytes, 64, &cancelled).is_err(),
            "the xref bomb must be refused before `Pdf::new` decodes it"
        );
    }

    #[test]
    fn xref_preflight_refuses_unvisited_sections_at_the_chain_cap() {
        let mut bytes = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for index in 0..=MAX_XREF_CHAIN_DEPTH {
            offsets.push(bytes.len());
            let previous = index
                .checked_sub(1)
                .map(|earlier| format!(" /Prev {}", offsets[earlier]))
                .unwrap_or_default();
            bytes.extend_from_slice(
                format!(
                    "xref\n0 1\n0000000000 65535 f \ntrailer\n<< /Size 1 /Root 1 0 R{previous} >>\n"
                )
                .as_bytes(),
            );
        }
        bytes.extend_from_slice(
            format!("startxref\n{}\n%%EOF\n", offsets[MAX_XREF_CHAIN_DEPTH]).as_bytes(),
        );
        let cancelled = AtomicBool::new(false);
        assert_eq!(
            cross_reference_streams_within_bounds(&bytes, 64, &cancelled),
            Err("This PDF is too complex to preview."),
            "a chain past the cap must not succeed with unchecked sections"
        );
    }

    #[test]
    fn object_stream_decode_is_bounded_before_pdf_new() {
        use std::io::Write;
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
        encoder.write_all(&vec![b'x'; 4_096]).unwrap();
        let compressed = encoder.finish().unwrap();
        let mut bytes = b"%PDF-1.5\n".to_vec();
        bytes.extend_from_slice(
            format!(
                "1 0 obj\n<< /Type /ObjStm /N 1 /First 8 /Length {} /Filter /FlateDecode >>\nstream\n",
                compressed.len()
            )
            .as_bytes(),
        );
        bytes.extend_from_slice(&compressed);
        bytes.extend_from_slice(b"\nendstream\nendobj\n");
        let cancelled = AtomicBool::new(false);
        assert_eq!(
            object_streams_within_bounds(&bytes, 64, &cancelled),
            Err("This PDF has a stream that expands too far."),
            "the fallback scan must not inflate an object stream past the bound"
        );
    }

    #[test]
    fn nested_object_stream_inside_another_object_stream_is_bounded() {
        let compressed = zlib(&vec![b'x'; 4_096]);
        let mut inner = format!(
            "2 0 obj\n<< /Type /ObjStm /N 1 /First 8 /Length {} /Filter /FlateDecode >>\nstream\n",
            compressed.len()
        )
        .into_bytes();
        inner.extend_from_slice(&compressed);
        inner.extend_from_slice(b"\nendstream\nendobj\n");

        let mut bytes = b"%PDF-1.5\n".to_vec();
        bytes.extend_from_slice(
            format!(
                "1 0 obj\n<< /Type /ObjStm /N 1 /First 0 /Length {} >>\nstream\n",
                inner.len()
            )
            .as_bytes(),
        );
        bytes.extend_from_slice(&inner);
        bytes.extend_from_slice(b"\nendstream\nendobj\n");
        let cancelled = AtomicBool::new(false);
        let limit = (inner.len() + 64) as u64;
        assert_eq!(
            object_streams_within_bounds(&bytes, limit, &cancelled),
            Err("This PDF has a stream that expands too far."),
            "nested object streams inside an outer stream payload must still be bounded"
        );
    }

    #[test]
    fn data_stream_preflight_accepts_single_filters_and_rejects_chains() {
        let compressed = zlib(b"tiny");
        let cancelled = AtomicBool::new(false);
        for (filter, contents) in [
            ("/FlateDecode", compressed.as_slice()),
            ("[/FlateDecode]", compressed.as_slice()),
            ("/ASCIIHexDecode", b"4142".as_slice()),
            ("/DCTDecode", b"4142".as_slice()),
        ] {
            let pdf = Pdf::new(pdf_with_filtered_stream(filter, contents)).unwrap();
            assert_eq!(
                streams_within_bounds(&pdf, &cancelled),
                Ok(()),
                "{filter} has one bounded stage"
            );
        }
        for filter in [
            "[/FlateDecode /ASCIIHexDecode]",
            "[/DCTDecode /FlateDecode]",
        ] {
            let pdf = Pdf::new(pdf_with_filtered_stream(filter, &compressed)).unwrap();
            assert_eq!(
                streams_within_bounds(&pdf, &cancelled),
                Err("This PDF is too complex to preview."),
                "{filter} must not reach Hayro's decoder"
            );
        }
    }

    #[test]
    fn xref_preflight_accepts_single_filters_and_rejects_chains() {
        let compressed = zlib(b"tiny");
        let cancelled = AtomicBool::new(false);
        for (filter, contents) in [
            ("/FlateDecode", compressed.as_slice()),
            ("[/FlateDecode]", compressed.as_slice()),
            ("/ASCIIHexDecode", b"4142".as_slice()),
        ] {
            let bytes = xref_stream_with_filter(filter, contents);
            assert_eq!(
                cross_reference_streams_within_bounds(&bytes, 64, &cancelled),
                Ok(()),
                "{filter} has one bounded stage"
            );
        }
        let bytes = xref_stream_with_filter("[/FlateDecode /ASCIIHexDecode]", &compressed);
        assert_eq!(
            cross_reference_streams_within_bounds(&bytes, 64, &cancelled),
            Err("This PDF is too complex to preview."),
            "an xref filter chain must not reach Hayro's decoder"
        );
    }

    #[test]
    fn preflight_leaves_startxref_free_pdfs_to_hayro_fallback() {
        let bytes = demo_pdf();
        let xref = bytes
            .windows(5)
            .position(|window| window == b"xref\n")
            .unwrap();
        let trailer = bytes
            .windows(8)
            .position(|window| window == b"trailer\n")
            .unwrap();
        let tail = &bytes[trailer..];
        let startxref = trailer
            + tail
                .windows(9)
                .position(|window| window == b"startxref")
                .unwrap();
        let mut fallback = bytes[..xref].to_vec();
        fallback.extend_from_slice(&bytes[trailer..startxref]);
        fallback.extend_from_slice(b"%%EOF\n");
        assert!(!fallback.windows(9).any(|window| window == b"startxref"));
        let cancelled = AtomicBool::new(false);
        assert_eq!(
            cross_reference_streams_within_bounds(&fallback, 64, &cancelled),
            Ok(())
        );
        assert!(Pdf::new(fallback).is_ok(), "Hayro can rebuild this table");
    }

    #[test]
    fn preflight_leaves_a_stale_startxref_to_hayro_fallback() {
        let bytes = demo_pdf();
        let startxref = bytes
            .windows(9)
            .rposition(|window| window == b"startxref")
            .unwrap();
        let mut fallback = bytes[..startxref].to_vec();
        fallback.extend_from_slice(b"startxref\n9999\n%%EOF\n");
        let cancelled = AtomicBool::new(false);
        assert_eq!(
            cross_reference_streams_within_bounds(&fallback, 64, &cancelled),
            Ok(())
        );
        assert!(
            Pdf::new(fallback).is_ok(),
            "Hayro can ignore a stale offset"
        );
    }

    #[test]
    fn render_bounds_reject_invalid_geometry_and_cap_large_pages() {
        assert_eq!(render_scale(f32::NAN, 100.0, 1.0), None);
        assert_eq!(render_scale(100.0, f32::INFINITY, 1.0), None);
        assert_eq!(render_scale(100.0, 100.0, f32::NAN), None);
        let scale = render_scale(20_000.0, 20_000.0, 2.0).unwrap();
        assert!(scale * 20_000.0 <= MAX_RENDER_SIDE + 1.0);
        assert!(scale * scale * 20_000.0 * 20_000.0 <= MAX_RENDER_PIXELS + 1_000.0);
        assert_eq!(render_scale(100.0, 200.0, 1.0), Some(1.0));
    }

    #[test]
    fn synthetic_multipage_pdf_parses_and_renders_locally() {
        let pdf = Pdf::new(demo_pdf()).unwrap();
        assert_eq!(pdf.pages().len(), 2);
        let page = &pdf.pages()[0];
        let image = render_page(
            page,
            &RenderCache::new(),
            &InterpreterSettings::default(),
            &RenderSettings::default(),
            1.0,
        )
        .unwrap();
        assert_eq!(image.size(), [200, 300]);
        assert!(
            image
                .pixels()
                .iter()
                .any(|pixel| *pixel != egui::Color32::WHITE)
        );
    }

    #[test]
    fn synthetic_pdf_text_is_extracted_in_document_coordinates() {
        let pdf = Pdf::new(demo_pdf()).unwrap();
        let pages = pdf.pages();
        let text = extract_text(pages);
        assert_eq!(text.len(), 2);
        let joined: String = text
            .iter()
            .flatten()
            .map(|glyph| glyph.text.as_str())
            .collect();
        let lower = joined.to_lowercase();
        assert!(lower.contains("find me in the report"), "{joined}");
        assert!(lower.contains("search the second page"), "{joined}");
        assert!(lower.contains("café"), "{joined}");
        let find = text[0]
            .iter()
            .find(|glyph| glyph.text == "F")
            .expect("the first glyph of Find me");
        assert_eq!(find.page, 0);
        assert_eq!(find.order, 0);
        assert!(find.rect.min.x >= 0.0 && find.rect.max.x <= 200.0);
        assert!(find.rect.min.y >= 0.0 && find.rect.max.y <= 300.0);
        assert!(
            find.rect.width() >= 4.0 && find.rect.width() <= 20.0,
            "unexpected glyph width: {:?}",
            find.rect
        );
        assert!(
            find.rect.height() >= 8.0 && find.rect.height() <= 20.0,
            "unexpected glyph height: {:?}",
            find.rect
        );
    }

    fn tj_gap_pdf(matrix: &[u8]) -> Pdf {
        let mut content = b"BT /F1 12 Tf ".to_vec();
        content.extend_from_slice(matrix);
        content.extend_from_slice(b" [(Hello) -400 (world)] TJ ET\n");
        let bodies = [
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_vec(),
            stream(&content),
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec(),
        ];
        Pdf::new(serialize_pdf(&bodies)).unwrap()
    }

    fn wide_gap_pdf(second_x: u32) -> Pdf {
        let content = format!(
            "BT /F1 12 Tf 20 260 Td (cat) Tj ET\nBT /F1 12 Tf {second_x} 260 Td (dog) Tj ET\n"
        );
        let bodies = [
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_vec(),
            stream(content.as_bytes()),
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec(),
        ];
        Pdf::new(serialize_pdf(&bodies)).unwrap()
    }

    fn vertical_gap_pdf() -> Pdf {
        // No space is encoded. The word boundary must come from the gap
        // adjustment between the two runs of letters.
        let codes: [u16; 10] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        let hex = |slice: &[u16]| {
            format!(
                "<{}>",
                slice
                    .iter()
                    .map(|code| format!("{code:04X}"))
                    .collect::<String>()
            )
        };
        let content = format!(
            "BT /F1 12 Tf 1 0 0 1 100 270 Tm [{} 400 {}] TJ ET\n",
            hex(&codes[..5]),
            hex(&codes[5..])
        );
        let bfchar = b"Helloworld"
            .iter()
            .zip(codes.iter())
            .map(|(byte, code)| format!("<{:04X}> <{:04X}>", code, u16::from(*byte)))
            .collect::<Vec<_>>()
            .join("\n");
        let to_unicode = format!(
            "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n{} beginbfchar\n{}\nendbfchar\nendcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n",
            codes.len(),
            bfchar
        );
        let bodies = [
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_vec(),
            stream(content.as_bytes()),
            b"<< /Type /Font /Subtype /Type0 /BaseFont /Courier /Encoding /Identity-V /DescendantFonts [6 0 R] /ToUnicode 7 0 R >>".to_vec(),
            b"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Courier /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /DW 600 /DW2 [600 -1000] /CIDToGIDMap /Identity >>".to_vec(),
            stream(to_unicode.as_bytes()),
        ];
        Pdf::new(serialize_pdf(&bodies)).unwrap()
    }

    #[test]
    fn tj_word_gaps_separate_words() {
        let pdf = tj_gap_pdf(b"1 0 0 1 20 260 Tm");
        let text = extract_text(pdf.pages());
        assert_find_and_copy(&text, "Hello world", "Hello world");
    }

    #[test]
    fn rotated_tj_word_gaps_follow_the_baseline() {
        let pdf = tj_gap_pdf(b"0 1 -1 0 100 100 Tm");
        let text = extract_text(pdf.pages());
        assert_find_and_copy(&text, "Hello world", "Hello world");
    }

    #[test]
    fn separate_runs_with_a_wide_gap_infer_a_word_boundary() {
        let pdf = wide_gap_pdf(140);
        let text = extract_text(pdf.pages());
        assert_find_and_copy(&text, "cat dog", "cat dog");
        assert!(
            text[0].iter().any(|glyph| glyph.inferred_space),
            "the wide same-baseline gap must still separate the words"
        );
    }

    #[test]
    fn a_very_wide_gap_still_infers_a_word_boundary() {
        let pdf = wide_gap_pdf(170);
        let text = extract_text(pdf.pages());
        assert_find_and_copy(&text, "cat dog", "cat dog");
        assert!(text[0].iter().any(|glyph| glyph.inferred_space));
    }

    #[test]
    fn vertical_tj_word_gaps_follow_the_advance_direction() {
        let pdf = vertical_gap_pdf();
        let text = extract_text(pdf.pages());
        assert_find_and_copy(&text, "Hello world", "Hello world");
        assert_eq!(text[0][0].baseline, (0.0, 1.0));
        // The fixture's negative vertical metric moves the next origin down
        // the page in device coordinates, whatever sign the outline uses.
        let first = &text[0][0];
        let later = text[0]
            .iter()
            .find(|glyph| glyph.text == "w")
            .expect("the second word is indexed");
        assert!(
            later.origin.1 > first.origin.1,
            "an upright vertical run advances down the page: {:?} -> {:?}",
            first.origin,
            later.origin
        );
        assert!(
            text[0].iter().any(|glyph| glyph.inferred_space),
            "the gap must supply the word boundary"
        );
    }

    #[test]
    fn oblique_tj_word_gaps_keep_the_space() {
        let pdf = tj_gap_pdf(b"0.7071 0.7071 -0.7071 0.7071 20 160 Tm");
        let text = extract_text(pdf.pages());
        assert_find_and_copy(&text, "Hello world", "Hello world");
    }

    #[test]
    fn word_gap_inference_needs_compatible_baselines() {
        assert!(same_baseline((1.0, 0.0), (1.0, 0.0)));
        assert!(same_baseline((0.0, -1.0), (0.0, -1.0)));
        assert!(!same_baseline((1.0, 0.0), (0.0, -1.0)));
        assert!(!same_baseline((1.0, 0.0), (-1.0, 0.0)));
    }

    #[test]
    fn word_gap_is_measured_from_the_previous_origin() {
        let previous = TextGlyph {
            page: 0,
            order: 0,
            text: "A".into(),
            origin: (0.0, 1_000.0),
            baseline: (1.0, 0.0),
            rect: egui::Rect::from_min_max(egui::pos2(0.0, 990.0), egui::pos2(8.0, 1_010.0)),
            inferred_space: false,
        };
        assert!((word_gap(&previous, 8.0, (8.0, 1_000.0))).abs() < 0.001);
        assert!((word_gap(&previous, 8.0, (8.0, 100.0))).abs() < 0.001);
        assert!((word_gap(&previous, 8.0, (14.0, 1_000.0)) - 6.0).abs() < 0.001);
    }

    fn text_mode_pdf(mode: u8) -> Pdf {
        let content = format!("BT /F1 12 Tf {mode} Tr 20 260 Td (TOKEN) Tj ET\n");
        let bodies = [
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_vec(),
            stream(content.as_bytes()),
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec(),
        ];
        Pdf::new(serialize_pdf(&bodies)).unwrap()
    }

    #[test]
    fn fill_and_stroke_text_is_indexed_once_but_stroke_only_is_indexed() {
        for (mode, expected) in [(2, "TOKEN"), (1, "TOKEN")] {
            let pdf = text_mode_pdf(mode);
            let (glyphs, _) = extract_page(&pdf.pages()[0], 0, MAX_GLYPHS_PER_PAGE);
            let joined: String = glyphs.iter().map(|glyph| glyph.text.as_str()).collect();
            assert_eq!(joined, expected, "text rendering mode {mode}");
        }
    }

    #[test]
    fn independent_fill_and_stroke_runs_with_different_geometry_are_both_indexed() {
        let content =
            b"BT /F1 8 Tf 0 Tr 20 260 Td (A) Tj ET\nBT /F1 24 Tf 1 Tr 20 260 Td (A) Tj ET\n";
        let bodies = [
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_vec(),
            stream(content),
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec(),
        ];
        let pdf = Pdf::new(serialize_pdf(&bodies)).unwrap();
        let (glyphs, _) = extract_page(&pdf.pages()[0], 0, MAX_GLYPHS_PER_PAGE);
        let joined: String = glyphs.iter().map(|glyph| glyph.text.as_str()).collect();
        assert_eq!(joined, "AA");
        assert_eq!(glyphs.len(), 2);
        assert!(glyphs[0].rect.width() < glyphs[1].rect.width());
    }

    #[test]
    fn texture_side_cap_keeps_rasters_uploadable() {
        assert_eq!(render_scale_with_side(100.0, 200.0, 1.0, 0), None);
        assert_eq!(render_scale_with_side(100.0, 200.0, 1.0, 4096), Some(1.0));
        let scale = render_scale_with_side(3_000.0, 1_000.0, 1.0, 2_048).unwrap();
        assert!(scale * 3_000.0 <= 2_048.0 + 0.01);
        assert!(scale * 1_000.0 <= 2_048.0 + 0.01);
    }

    #[test]
    fn rotated_glyph_boxes_follow_the_transform() {
        let fixture = |matrix: &[u8]| {
            let mut content = b"BT /F1 12 Tf ".to_vec();
            content.extend_from_slice(matrix);
            content.extend_from_slice(b" (A) Tj ET\n");
            let bodies = [
                b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
                b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
                b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_vec(),
                stream(&content),
                b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec(),
            ];
            let pdf = Pdf::new(serialize_pdf(&bodies)).unwrap();
            let (glyphs, _) = extract_page(&pdf.pages()[0], 0, MAX_GLYPHS_PER_PAGE);
            glyphs.into_iter().next().expect("the glyph is extracted")
        };
        let upright = fixture(b"1 0 0 1 100 100 Tm");
        let rotated = fixture(b"0 1 -1 0 100 100 Tm");
        assert!(upright.rect.height() > upright.rect.width(), "{upright:?}");
        assert_eq!(upright.baseline, (1.0, 0.0));
        assert!(
            rotated.rect.width() > rotated.rect.height() * 1.2,
            "rotated box should turn with the glyph: {rotated:?}"
        );
        assert_eq!(rotated.baseline, (0.0, -1.0));
    }

    #[test]
    fn a_panicking_page_marks_the_index_partial() {
        let (glyphs, incomplete) = extraction_outcome(Err(()));
        assert!(glyphs.is_empty());
        assert!(incomplete, "a panic is not an empty page");
        let (glyphs, incomplete) = extraction_outcome::<()>(Ok((Vec::new(), false)));
        assert!(glyphs.is_empty());
        assert!(!incomplete, "an empty page can be complete");
    }

    #[test]
    fn a_page_glyph_cap_marks_the_index_partial() {
        let pdf = Pdf::new(demo_pdf()).expect("the synthetic PDF parses");
        let (glyphs, truncated) = extract_page(&pdf.pages()[0], 0, 1);
        assert_eq!(glyphs.len(), 1);
        assert!(truncated, "the next glyph was kept out of the index");
        let (_, truncated) = extract_page(&pdf.pages()[0], 0, MAX_GLYPHS_PER_PAGE);
        assert!(!truncated, "a page under the cap is complete");
    }

    fn text_runs_pdf(content: &str) -> Pdf {
        let bodies = [
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_vec(),
            stream(content.as_bytes()),
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec(),
        ];
        Pdf::new(serialize_pdf(&bodies)).expect("the text-run PDF parses")
    }

    fn one_run_pdf_with_mode(text: &str, mode: u8) -> Pdf {
        text_runs_pdf(&format!(
            "BT /F1 12 Tf {mode} Tr 20 260 Td ({text}) Tj ET\n"
        ))
    }

    fn one_run_pdf(text: &str) -> Pdf {
        one_run_pdf_with_mode(text, 0)
    }

    #[test]
    fn a_single_run_cap_marks_partial_but_an_exact_fill_is_complete() {
        let overflow = one_run_pdf("ABC");
        let (glyphs, truncated) = extract_page(&overflow.pages()[0], 0, 2);
        let joined: String = glyphs.iter().map(|glyph| glyph.text.as_str()).collect();
        assert_eq!(joined, "AB");
        assert!(truncated, "the next glyph in the same run was left out");

        let exact = one_run_pdf("AB");
        let (glyphs, truncated) = extract_page(&exact.pages()[0], 0, 2);
        assert_eq!(glyphs.len(), 2);
        assert!(!truncated, "a run ending at the cap did not lose a glyph");

        // Mode 2 asks Hayro for a fill then a stroke of the same glyphs. The
        // second callback arrives when the index is already full.
        let exact_fill_stroke = one_run_pdf_with_mode("AB", 2);
        let (glyphs, truncated) = extract_page(&exact_fill_stroke.pages()[0], 0, 2);
        assert_eq!(glyphs.len(), 2);
        assert!(
            !truncated,
            "the paired stroke of an exact fill did not lose a glyph"
        );
    }

    #[test]
    fn a_different_middle_glyph_is_not_taken_for_a_paired_stroke() {
        // A fill-only first run leaves its marker at the cap. Courier keeps
        // every sampled glyph and position identical while the middle glyph
        // differs, so a marker that samples only the ends would consume the
        // independent stroke and lose it. The full-run marker must not.
        let content = b"BT /F1 12 Tf 0 Tr 20 260 Td (ABCDEFGHIJKLMNOPQ) Tj ET\n\
              BT /F1 12 Tf 1 Tr 20 260 Td (ABCDEFGHXJKLMNOPQ) Tj ET\n";
        let bodies = [
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_vec(),
            stream(content),
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Courier /Encoding /WinAnsiEncoding >>".to_vec(),
        ];
        let pdf = Pdf::new(serialize_pdf(&bodies)).unwrap();
        let (glyphs, truncated) = extract_page(&pdf.pages()[0], 0, 17);
        assert_eq!(glyphs.len(), 17);
        assert!(truncated, "the second run at the cap was silently dropped");
    }

    #[test]
    fn a_stroke_only_run_at_the_cap_marks_partial() {
        let pdf = text_runs_pdf(
            "BT /F1 12 Tf 0 Tr 20 260 Td (AB) Tj ET\nBT /F1 12 Tf 1 Tr 100 100 Td (AB) Tj ET\n",
        );
        let (glyphs, truncated) = extract_page(&pdf.pages()[0], 0, 2);
        assert_eq!(glyphs.len(), 2);
        assert!(
            truncated,
            "a stroke at another position was silently dropped"
        );
    }

    #[test]
    fn an_inferred_space_does_not_push_past_the_cap() {
        let pdf = text_runs_pdf(
            "BT /F1 12 Tf 0 Tr 20 260 Td (A) Tj ET\nBT /F1 12 Tf 0 Tr 100 260 Td (B) Tj ET\n",
        );
        let (glyphs, truncated) = extract_page(&pdf.pages()[0], 0, 2);
        assert_eq!(glyphs.len(), 2);
        assert!(!truncated, "the last slot held the actual glyph");
        assert!(glyphs[1].inferred_space);
        let (a, b) = (glyphs[0].rect, glyphs[1].rect);
        let text = vec![glyphs];
        assert_find_and_copy(&text, "A B", "A B");
        let mut state = PreviewState::new(PathBuf::new(), "test".into());
        state.set_text(text);
        state.set_query("A B".into());
        assert_eq!(state.match_rects(0), [(a, true), (b, true)]);
        state.set_query("A ".into());
        assert_eq!(state.match_rects(0), [(a, true)]);
        state.set_query("AB".into());
        assert_eq!(state.match_count(), 0, "the words must not run together");
    }

    #[test]
    fn dropping_idle_worker_releases_its_blocked_receive() {
        let file = tempfile::Builder::new().suffix(".pdf").tempfile().unwrap();
        std::fs::write(file.path(), demo_pdf()).unwrap();
        let worker = Worker::spawn(file.path(), egui::Context::default()).unwrap();
        let cancelled = Arc::clone(&worker.cancelled);
        assert!(!stopped(&cancelled));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            match worker.next_event() {
                Ok(Event::Text { complete: true, .. }) => break,
                Ok(_) => {}
                Err(TryRecvError::Empty) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(error) => panic!("the worker stopped before indexing finished: {error:?}"),
            }
        }
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let finished = Arc::clone(&worker.finished);
        std::thread::spawn(move || {
            drop(worker);
            wait_for_previous_cleanups(&[finished], &AtomicBool::new(false));
            let _ = done_tx.send(());
        });
        assert!(
            done_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .is_ok(),
            "dropping the worker must not wait on its blocked receive"
        );
        assert!(stopped(&cancelled));
    }

    #[test]
    fn invalid_pdf_is_rejected_without_exposing_its_contents() {
        let path = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(path.path(), b"private fixture text, not a PDF").unwrap();
        assert!(matches!(
            load(path.path(), &AtomicBool::new(false)),
            Err("This file is not a readable PDF.")
        ));
    }

    #[test]
    fn page_contents_preflight_bounds_combined_and_repeated_streams() {
        let padding = "% ".to_string() + &"a".repeat(80) + "\n";
        let part = format!("{padding}BT /F1 12 Tf 20 260 Td (Hi) Tj ET\n");
        let part_len = part.len() as u64;
        let part_stream = stream(part.as_bytes());
        let repeated = serialize_pdf(&[
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Contents [4 0 R 4 0 R 4 0 R] /Resources << /Font << /F1 5 0 R >> >> >>".to_vec(),
            part_stream.clone(),
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec(),
        ]);
        let pdf_repeated = Pdf::new(repeated).unwrap();
        let cancelled = AtomicBool::new(false);
        let two_stream_limit = (part_len + 1) * 2 + 10;
        assert!(two_stream_limit > part_len);
        assert_eq!(
            page_contents_within_bounds(&pdf_repeated, two_stream_limit, &cancelled),
            Err("This PDF has a stream that expands too far."),
            "repeated /Contents references must still count toward the page budget"
        );

        let pair = serialize_pdf(&[
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Contents [4 0 R 5 0 R] /Resources << /Font << /F1 6 0 R >> >> >>".to_vec(),
            part_stream.clone(),
            part_stream,
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec(),
        ]);
        let pdf_pair = Pdf::new(pair).unwrap();
        assert_eq!(
            page_contents_within_bounds(&pdf_pair, two_stream_limit, &cancelled),
            Ok(vec![(part_len + 1) * 2]),
            "multi-stream pages within the combined budget remain previewable"
        );
    }

    #[test]
    fn retained_page_budget_bounds_document_buffers_across_pages() {
        let padding = "% ".to_string() + &"a".repeat(120) + "\n";
        let page_one = format!("{padding}BT /F1 12 Tf 20 260 Td (First) Tj ET\n");
        let page_two = format!("{padding}BT /F1 12 Tf 20 260 Td (Second) Tj ET\n");
        let bytes = serialize_pdf(&[
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Contents 5 0 R /Resources << /Font << /F1 7 0 R >> >> >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Contents 6 0 R /Resources << /Font << /F1 7 0 R >> >> >>".to_vec(),
            stream(page_one.as_bytes()),
            stream(page_two.as_bytes()),
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec(),
        ]);
        let pdf = Pdf::new(bytes).unwrap();
        let cancelled = AtomicBool::new(false);
        let single_page_limit = (page_one.len().max(page_two.len()) + 16) as u64;
        let page_bytes = page_contents_within_bounds(&pdf, single_page_limit, &cancelled).unwrap();
        assert!(page_bytes[0] + page_bytes[1] > single_page_limit);

        let mut doc = WorkerDocument::new(pdf, page_bytes.clone(), single_page_limit);
        let (first_glyphs, first_incomplete) =
            doc.extract_page_within_budget(0, MAX_GLYPHS_PER_PAGE);
        assert!(!first_glyphs.is_empty());
        assert!(!first_incomplete);
        assert_eq!(doc.retained.bytes, page_bytes[0]);

        let (second_glyphs, second_incomplete) =
            doc.extract_page_within_budget(1, MAX_GLYPHS_PER_PAGE);
        assert!(second_glyphs.is_empty());
        assert!(second_incomplete);
        assert!(doc.retained.bytes <= single_page_limit);

        let (event_tx, event_rx) = sync_channel(1);
        let context = Arc::new(RwLock::new(egui::Context::default()));
        let target = WorkerTarget {
            events: &event_tx,
            context: &context,
            cancelled: &cancelled,
        };
        assert!(doc.serve_request(
            Request {
                id: 7,
                page: 1,
                scale: 1.0,
            },
            &InterpreterSettings::default(),
            &RenderSettings::default(),
            &target,
        ));
        assert_eq!(doc.retained.bytes, page_bytes[1]);
        assert!(doc.retained.bytes <= single_page_limit);
        assert!(matches!(
            event_rx.try_recv(),
            Ok(Event::Rendered {
                request: 7,
                page: 1,
                ..
            })
        ));
    }

    #[test]
    fn shared_single_stream_contents_reuses_cached_decoded_size() {
        let content = b"BT /F1 12 Tf 20 260 Td (Shared) Tj ET\n";
        let compressed = zlib(content);
        let bytes = serialize_pdf(&[
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Contents 5 0 R /Resources << /Font << /F1 6 0 R >> >> >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Contents 5 0 R /Resources << /Font << /F1 6 0 R >> >> >>".to_vec(),
            filtered_stream("/FlateDecode", &compressed),
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec(),
        ]);
        let pdf = Pdf::new(bytes).unwrap();
        let pages = pdf.pages();
        let cancelled = AtomicBool::new(false);
        let mut stream_sizes = HashMap::new();
        let expected = content.len() as u64;
        assert_eq!(
            page_content_bytes(&pages[0], 1_024, &mut stream_sizes, &cancelled),
            Ok(expected)
        );
        assert_eq!(stream_sizes.get(&(5, 0)), Some(&expected));
        // Overwrite the cache entry to confirm page 1 reads the cached size
        // without inflating the shared stream a second time.
        stream_sizes.insert((5, 0), expected + 1);
        assert_eq!(
            page_content_bytes(&pages[1], 1_024, &mut stream_sizes, &cancelled),
            Ok(expected + 1)
        );
    }

    #[test]
    fn worker_exit_wakes_rebound_window_after_channel_disconnects() {
        let (event_tx, event_rx) = sync_channel::<Event>(1);
        let events = Arc::new(Mutex::new(event_rx));
        let context = Arc::new(RwLock::new(egui::Context::default()));
        let new_ctx = egui::Context::default();
        let disconnected_on_wake = Arc::new(AtomicBool::new(false));
        let observed = Arc::clone(&disconnected_on_wake);
        let rx_on_wake = Arc::clone(&events);
        new_ctx.set_request_repaint_callback(move |_| {
            let disconnected = matches!(
                rx_on_wake.lock().unwrap().try_recv(),
                Err(TryRecvError::Disconnected)
            );
            observed.store(disconnected, Ordering::SeqCst);
        });
        *context.write().unwrap() = new_ctx;

        let signal = SignalOnExit::with_context(Arc::clone(&context));
        let join = thread::spawn(move || {
            let _signal = signal;
            let _sender = event_tx;
            panic!("unexpected worker unwind");
        });
        assert!(join.join().is_err());
        assert!(
            disconnected_on_wake.load(Ordering::SeqCst),
            "exit wakeup must fire after the event sender disconnects"
        );
    }

    #[test]
    fn streams_within_bounds_stops_at_the_cumulative_startup_budget() {
        let compressed = zlib(b"thirty-byte-flate-stream-chunk");
        let bytes = serialize_pdf(&[
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Contents 4 0 R /Resources << /XObject << /X1 5 0 R >> >> >>".to_vec(),
            filtered_stream("/FlateDecode", &compressed),
            filtered_stream("/FlateDecode", &compressed),
        ]);
        let pdf = Pdf::new(bytes).unwrap();
        let cancelled = AtomicBool::new(false);
        assert_eq!(streams_within_limits(&pdf, 40, 60, &cancelled), Ok(()));
        assert_eq!(
            streams_within_limits(&pdf, 40, 50, &cancelled),
            Err("This PDF is too complex to preview."),
            "distinct streams under the per-stream cap still stop at the cumulative budget"
        );
        assert_eq!(
            streams_within_limits(&pdf, 20, 100, &cancelled),
            Err("This PDF has a stream that expands too far.")
        );
    }

    #[test]
    fn startup_budget_spans_xref_objstm_and_objects_without_double_counting() {
        let content_raw = b"BT /F1 12 Tf 20 260 Td (Hi) Tj ET\n";
        let content_compressed = zlib(content_raw);
        let objstm_raw = b"6 0  << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>";
        let objstm_compressed = zlib(objstm_raw);

        let objects: Vec<Vec<u8>> = vec![
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Contents 4 0 R /Resources << /Font << /F1 6 0 R >> >> >>".to_vec(),
            filtered_stream("/FlateDecode", &content_compressed),
            {
                let mut body = format!(
                    "<< /Type /ObjStm /N 1 /First 5 /Filter /FlateDecode /Length {} >>\nstream\n",
                    objstm_compressed.len()
                )
                .into_bytes();
                body.extend_from_slice(&objstm_compressed);
                body.extend_from_slice(b"\nendstream");
                body
            },
        ];

        let mut bytes = b"%PDF-1.5\n".to_vec();
        let mut offsets = Vec::new();
        for (index, body) in objects.iter().enumerate() {
            offsets.push(bytes.len());
            bytes.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
            bytes.extend_from_slice(body);
            bytes.extend_from_slice(b"\nendobj\n");
        }
        let xref_offset = bytes.len();
        let mut xref_raw = Vec::new();
        xref_raw.extend_from_slice(&[0, 0, 0, 255]);
        for offset in &offsets {
            xref_raw.extend_from_slice(&[1, (*offset >> 8) as u8, (*offset & 0xff) as u8, 0]);
        }
        xref_raw.extend_from_slice(&[2, 0, 5, 0]);
        xref_raw.extend_from_slice(&[1, (xref_offset >> 8) as u8, (xref_offset & 0xff) as u8, 0]);
        let xref_compressed = zlib(&xref_raw);
        bytes.extend_from_slice(
            format!(
                "7 0 obj\n<< /Type /XRef /Size 8 /W [1 2 1] /Root 1 0 R /Filter /FlateDecode /Length {} >>\nstream\n",
                xref_compressed.len()
            )
            .as_bytes(),
        );
        bytes.extend_from_slice(&xref_compressed);
        bytes.extend_from_slice(b"\nendstream\nendobj\n");
        bytes.extend_from_slice(format!("startxref\n{xref_offset}\n%%EOF\n").as_bytes());

        let xref_len = xref_raw.len() as u64;
        let objstm_len = objstm_raw.len() as u64;
        let content_len = content_raw.len() as u64;
        let total = xref_len + objstm_len + content_len;
        let stream_limit = xref_len.max(objstm_len).max(content_len);
        let cancelled = AtomicBool::new(false);

        assert!(
            preflight_with_limits(bytes.clone(), stream_limit, total, &cancelled).is_ok(),
            "structural and page streams within both limits must pass without double counting"
        );
        assert_eq!(
            preflight_with_limits(bytes.clone(), stream_limit, total - 1, &cancelled).err(),
            Some("This PDF is too complex to preview."),
            "combined structural and page streams past the shared budget must fail"
        );
        assert_eq!(
            preflight_with_limits(bytes, stream_limit, xref_len + objstm_len - 1, &cancelled).err(),
            Some("This PDF is too complex to preview."),
            "structural streams exceeding the shared budget must fail before Pdf::new"
        );
    }
}
