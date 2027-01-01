//! Browse and remove individual cached attachments for the active account.
use crate::{app::App, backend::Command, model::StorageStats, util::bytes};
use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::{Component, Path, PathBuf},
};

use crate::bidi::{self, PainterExt as _, ResponseExt as _, TextEditExt as _};
use crate::i18n::{Locale, gettext};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
#[cfg(target_os = "linux")]
use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};

fn kind_label(locale: Locale, id: usize) -> String {
    match id {
        0 => gettext(locale, "All").into_owned(),
        1 => gettext(locale, "Images").into_owned(),
        2 => gettext(locale, "Video & GIF").into_owned(),
        3 => gettext(locale, "Audio").into_owned(),
        4 => gettext(locale, "Documents").into_owned(),
        5 => gettext(locale, "Stickers").into_owned(),
        _ => gettext(locale, "Other").into_owned(),
    }
}
fn kind(p: &Path) -> usize {
    match p
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase()
        .as_str()
    {
        "jpg" | "jpeg" | "png" | "bmp" | "heic" | "heif" | "avif" | "tif" | "tiff" => 1,
        "mp4" | "webm" | "mov" | "mkv" | "3gp" | "3gpp" | "gif" | "m4v" | "avi" => 2,
        "opus" | "ogg" | "oga" | "aac" | "mp3" | "m4a" | "wav" | "flac" | "amr" | "weba" => 3,
        "pdf" | "doc" | "docx" | "xls" | "xlsx" | "txt" | "csv" | "ppt" | "pptx" | "odt"
        | "rtf" => 4,
        "webp" => 5,
        _ => 6,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub(crate) path: PathBuf,
    size: u64,
    modified: Option<std::time::SystemTime>,
    created: Option<std::time::SystemTime>,
    #[cfg(unix)]
    changed: (i64, i64),
    #[cfg(unix)]
    identity: (u64, u64),
    group: usize,
}
impl Entry {
    fn new(path: PathBuf, m: &fs::Metadata) -> Self {
        Self {
            size: m.len(),
            modified: m.modified().ok(),
            created: m.created().ok(),
            #[cfg(unix)]
            changed: (m.ctime(), m.ctime_nsec()),
            #[cfg(unix)]
            identity: (m.dev(), m.ino()),
            group: kind(&path),
            path,
        }
    }
}
#[derive(Debug, Default)]
pub struct Report {
    pub rows: Vec<Entry>,
    pub previews_ready: bool,
    pub removed: HashSet<PathBuf>,
    pub skipped: usize,
    pub incomplete: bool,
    pub stats: StorageStats,
    pub chats: HashMap<PathBuf, String>,
}

impl Report {
    pub(crate) fn restrict_to_visible(&mut self, visible: impl Fn(&str) -> bool) {
        self.chats
            .retain(|_, id| self.previews_ready && !id.is_empty() && visible(id));
        self.rows.retain(|row| self.chats.contains_key(&row.path));
        self.stats = StorageStats::default();
        for row in &self.rows {
            self.stats.add(&row.path, row.size);
        }
    }
}

// Pin each directory while resolving the next component. Never follow a
// symlink in a cache subdirectory or accept arbitrary paths from the UI.
#[cfg(target_os = "linux")]
fn directory(p: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(p)
}
#[cfg(target_os = "linux")]
fn pinned(f: &fs::File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", f.as_raw_fd()))
}
fn finished(p: &Path) -> bool {
    let name = p.file_name().unwrap_or_default().to_string_lossy();
    !name.is_empty() && !name.ends_with(".part")
}
fn remove(root: &Path, entry: &Entry) -> io::Result<()> {
    let relative = entry
        .path
        .strip_prefix(root)
        .map_err(|_| io::ErrorKind::InvalidInput)?;
    if !finished(relative)
        || !relative
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    #[cfg(target_os = "linux")]
    let parent = {
        let mut parent = directory(root)?;
        for sub in relative.parent().ok_or(io::ErrorKind::InvalidInput)?.iter() {
            parent = directory(&pinned(&parent).join(sub))?;
        }
        parent
    };
    #[cfg(target_os = "linux")]
    let path = pinned(&parent).join(relative.file_name().ok_or(io::ErrorKind::InvalidInput)?);
    #[cfg(not(target_os = "linux"))]
    let path = {
        let mut dir = root.to_owned();
        check_folder(&dir)?;
        for sub in relative.parent().ok_or(io::ErrorKind::InvalidInput)?.iter() {
            dir.push(sub);
            check_folder(&dir)?;
        }
        dir.join(relative.file_name().ok_or(io::ErrorKind::InvalidInput)?)
    };
    let m = fs::symlink_metadata(&path)?;
    if !m.is_file() || Entry::new(entry.path.clone(), &m) != *entry {
        return Err(io::ErrorKind::InvalidData.into());
    }
    fs::remove_file(path)
}

fn check_folder(dir: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(dir)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
    }
    if !metadata.is_dir() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(())
}
fn scan(base: &Path, report: &mut Report, depth: usize) -> io::Result<()> {
    if depth > 64 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    check_folder(base)?;
    for item in fs::read_dir(base)? {
        let Ok(item) = item else {
            report.incomplete = true;
            continue;
        };
        let Ok(m) = item.metadata() else {
            report.incomplete = true;
            continue;
        };
        let path = base.join(item.file_name());
        if m.is_dir() {
            if scan(&path, report, depth + 1).is_err() {
                report.incomplete = true;
            }
        } else if m.is_file() && finished(&path) {
            report.stats.add(&path, m.len());
            report.rows.push(Entry::new(path, &m));
        }
    }
    Ok(())
}
pub(crate) fn run(root: &Path, selected: Vec<Entry>) -> Report {
    let mut report = Report::default();
    for entry in selected {
        if remove(root, &entry).is_ok() {
            report.removed.insert(entry.path);
        } else {
            report.skipped += 1;
        }
    }
    if let Err(err) = scan(root, &mut report, 0) {
        report.incomplete = err.kind() != io::ErrorKind::NotFound;
    }
    report
        .rows
        .sort_unstable_by(|a, b| b.size.cmp(&a.size).then(a.path.cmp(&b.path)));
    report
}

#[derive(Default)]
pub(crate) struct Manager {
    list_mode: bool,
    big_tiles: bool,
    report: Report,
    selected: HashSet<usize>,
    search: String,
    group: usize,
    order: usize,
    large: bool,
    confirm: bool,
    busy: bool,
    notice: Option<(usize, usize)>,
    visible: Vec<usize>,
    dirty: bool,

    preview: Option<usize>,
    shown_bytes: u64,
}
pub(crate) fn removal_notice(locale: Locale, removed: usize, skipped: usize) -> String {
    format!(
        "{} {}   ·   {} {}",
        gettext(locale, "Deleted"),
        removed,
        gettext(locale, "Skipped"),
        skipped
    )
}

impl Manager {
    pub(crate) fn lists_chat(&self, id: &str) -> bool {
        self.report.chats.values().any(|chat| chat == id)
    }

    pub(crate) fn preview_open(&self) -> bool {
        self.preview.is_some()
    }

    pub(crate) fn reset_preview(&mut self) {
        self.preview = None;
    }
    pub(crate) fn finish(&mut self, mut result: Report) {
        self.notice = (!result.removed.is_empty() || result.skipped != 0)
            .then_some((result.removed.len(), result.skipped));
        result.removed = HashSet::new();
        self.reset_preview();
        self.report = result;
        self.selected.clear();
        self.busy = false;
        self.confirm = false;
        self.dirty = true;
    }
    fn filter(&mut self, root: &Path) {
        let q = self.search.trim().to_lowercase();
        let rows = &self.report.rows;
        self.visible = (0..rows.len())
            .filter(|&i| {
                let r = &rows[i];
                (self.group == 0 || r.group == self.group)
                    && (!self.large || r.size >= 10 * 1024 * 1024)
                    && (q.is_empty()
                        || r.path
                            .strip_prefix(root)
                            .unwrap_or(&r.path)
                            .to_string_lossy()
                            .to_lowercase()
                            .contains(&q))
            })
            .collect();
        match self.order {
            1 => self.visible.reverse(),
            2 => self
                .visible
                .sort_unstable_by_key(|&i| std::cmp::Reverse(rows[i].modified)),
            3 => self
                .visible
                .sort_by_cached_key(|&i| display_name(&rows[i].path).to_lowercase()),
            _ => {}
        }
        self.shown_bytes = self.visible.iter().map(|&i| rows[i].size).sum();
        self.dirty = false;
    }
}
pub(crate) fn start(app: &mut App, selected: Vec<Entry>) {
    app.focus_settings_search = false;
    let a = app.account_mut();
    a.storage_token += 1;
    let token = a.storage_token;
    let state = a.manager.get_or_insert_with(Default::default);
    state.busy = true;
    state.confirm = false;
    if !selected.is_empty() {
        a.storage_clearing = true;
    }
    a.backend.send(Command::BrowseCache { token, selected });
}

use egui::{Align, Align2, Button, Color32, FontId, Layout, Rect, RichText, Sense, Ui, pos2, vec2};

fn display_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if let Some((id, title)) = name.split_once('-')
        && id.len() >= 16
        && id.bytes().all(|b| b.is_ascii_hexdigit())
        && !title.trim().is_empty()
    {
        return title.to_string();
    }
    name.into_owned()
}

// Use the existing bounded image and video caches, never start playback.
fn visual(entry: &Entry, ui: &mut Ui, rect: Rect) {
    // The generic image loader animates WebP. Request only the poster for
    // videos, GIFs and stickers in the grid, list and enlarged preview.
    if matches!(entry.group, 2 | 5) {
        match crate::animation::frame(ui, &entry.path, rect, false) {
            crate::animation::Frame::Ready(texture) => {
                let size = texture.resolution_vec2();
                let scale = (rect.width() / size.x).min(rect.height() / size.y);
                egui::Image::from_texture(&texture)
                    .corner_radius(5)
                    .paint_at(ui, Rect::from_center_size(rect.center(), size * scale));
            }
            frame => {
                let label = if matches!(frame, crate::animation::Frame::Pending) {
                    "…"
                } else if entry.group == 5 {
                    "WEBP"
                } else {
                    "▶"
                };
                ui.painter().bidi_text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    label,
                    FontId::proportional(16.),
                    ui.visuals().text_color(),
                );
            }
        }
    } else {
        let image = crate::ui::widgets::scaled_image(ui, &entry.path, rect.size());
        if let Some(size) = image.load_and_calc_size(ui, rect.size()) {
            let scale = (rect.width() / size.x.max(1.)).min(rect.height() / size.y.max(1.));
            image
                .corner_radius(6)
                .paint_at(ui, Rect::from_center_size(rect.center(), size * scale));
        } else {
            image.paint_at(ui, rect);
        }
    }
}
fn permitted(app: &App, report: &Report, r: &Entry) -> bool {
    report.previews_ready
        && report
            .chats
            .get(&r.path)
            .is_some_and(|id| app.chat(id).is_some_and(|chat| !chat.locked))
}
fn columns(width: f32, large: bool) -> usize {
    (((width + 10.) / if large { 226. } else { 163. }).floor() as usize).clamp(1, 10)
}

fn caption(ui: &Ui, pos: egui::Pos2, width: f32, value: String, size: f32, color: Color32) {
    let mut job =
        egui::text::LayoutJob::simple_singleline(value, FontId::proportional(size), color);
    job.wrap.max_rows = 1;
    job.wrap.max_width = width.max(1.);
    job.wrap.break_anywhere = true;
    let line = ui.painter().bidi_layout_job(job);
    ui.painter().galley(pos, line, color);
}

fn selector_info(response: &egui::Response, name: &str, chat: &str, size: u64, selected: bool) {
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::CheckBox,
            response.enabled(),
            selected,
            format!("{name} · {chat} · {}", bytes(size)),
        )
    });
}

fn media_grid(app: &App, ui: &mut Ui, s: &mut Manager, root: &Path, reset: bool) {
    let p = app.palette;
    let gap = 10.;
    let width = (ui.available_width() - 14.).max(1.);
    let cols = columns(width, s.big_tiles);
    let tile_width = ((width + gap) / cols as f32 - gap).floor().max(1.);
    let height = (tile_width * 0.585)
        .round()
        .min(if s.big_tiles { 165. } else { 115. });
    let row_h = height + 52.;
    ui.spacing_mut().item_spacing.y = gap;
    let mut area = egui::ScrollArea::vertical()
        .id_salt(("storage-grid", cols))
        .auto_shrink([false, false]);
    if reset {
        area = area.vertical_scroll_offset(0.);
    }
    area.show_rows(ui, row_h, s.visible.len().div_ceil(cols), |ui, range| {
        for n in range {
            let (line, _) = ui.allocate_exact_size(vec2(width, row_h), Sense::hover());
            for (col, &i) in s.visible.iter().skip(n * cols).take(cols).enumerate() {
                let origin = line.min + vec2(col as f32 * (tile_width + gap), 0.);
                let card = Rect::from_min_size(origin, vec2(tile_width, row_h));
                if !ui.is_rect_visible(card) {
                    continue;
                }
                let item = &s.report.rows[i];
                let file = item.path.strip_prefix(root).unwrap_or(&item.path);
                let enabled = permitted(app, &s.report, item) && matches!(item.group, 1 | 2 | 5);
                let chat = s
                    .report
                    .chats
                    .get(&item.path)
                    .and_then(|id| app.chat(id))
                    .filter(|chat| !chat.locked);
                let source = chat
                    .map(|c| app.chat_title(c))
                    .unwrap_or_else(|| kind_label(app.locale, item.group));

                let cover = Rect::from_min_size(origin, vec2(tile_width, height));
                let id = ui.scope_id().with(("storage-card", i));
                let action = ui
                    .interact(card, id, Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .bidi_hover_text(format!(
                        "{}\n{}  ·  {} {}",
                        file.display(),
                        source,
                        item.size,
                        gettext(app.locale, "bytes")
                    ));
                let check = Rect::from_min_size(origin + vec2(6., 6.), vec2(24., 24.));
                let toggle = ui
                    .interact(check.expand(3.), id.with("select"), Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .bidi_hover_text(gettext(app.locale, "Select file").into_owned());
                if toggle.clicked() || (action.clicked() && !enabled) {
                    if !s.selected.remove(&i) {
                        s.selected.insert(i);
                    }
                } else if action.clicked() {
                    s.preview = Some(i);
                }
                let selected = s.selected.contains(&i);
                let name = display_name(&item.path);
                selector_info(&toggle, &name, &source, item.size, selected);
                let paint = ui.painter().clone();
                let fill = if selected {
                    p.surface_active
                } else if action.hovered() {
                    p.surface_hover
                } else {
                    p.surface
                };
                paint.rect_filled(card, 10, fill);
                let accent = match item.group {
                    2 => Color32::from_rgb(140, 142, 230),
                    3 => Color32::from_rgb(219, 150, 62),
                    4 => Color32::from_rgb(66, 153, 210),
                    6 => Color32::from_rgb(111, 148, 174),
                    _ => p.accent,
                };
                paint.rect_filled(
                    cover.shrink(2.),
                    8,
                    if enabled {
                        Color32::from_black_alpha(55)
                    } else {
                        accent.gamma_multiply(0.14)
                    },
                );
                if enabled {
                    visual(item, ui, cover.shrink(2.));
                } else {
                    let ext = item
                        .path
                        .extension()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .chars()
                        .take(7)
                        .collect::<String>()
                        .to_ascii_uppercase();
                    let c = cover.center() - vec2(0., 4.);
                    let page = Rect::from_center_size(c, vec2(46., 49.));
                    paint.rect_filled(page, 6, accent.gamma_multiply(0.32));
                    paint.rect_filled(
                        Rect::from_center_size(c + vec2(0., -12.), vec2(25., 2.)),
                        1,
                        accent,
                    );
                    paint.rect_filled(
                        Rect::from_center_size(c + vec2(-4., -6.), vec2(17., 2.)),
                        1,
                        accent,
                    );
                    paint.bidi_text(
                        c + vec2(0., 9.),
                        Align2::CENTER_CENTER,
                        if ext.is_empty() { "FILE" } else { &ext },
                        FontId::proportional(12.),
                        p.text,
                    );
                }
                paint.rect_filled(
                    check,
                    7,
                    if selected {
                        p.accent
                    } else {
                        Color32::from_black_alpha(155)
                    },
                );
                if selected {
                    let c = check.center();
                    paint.line_segment([c + vec2(-6., 0.), c + vec2(-2., 4.)], (2., p.on_accent));
                    paint.line_segment([c + vec2(-2., 4.), c + vec2(6., -5.)], (2., p.on_accent));
                    paint.rect_stroke(card, 10, (2., p.accent), egui::StrokeKind::Inside);
                } else {
                    paint.rect_stroke(
                        check.shrink(4.),
                        4,
                        (1.4, Color32::WHITE),
                        egui::StrokeKind::Inside,
                    );
                }
                let label = bytes(item.size);
                let galley =
                    paint.bidi_layout_no_wrap(label, FontId::proportional(12.), Color32::WHITE);
                let badge = Rect::from_min_size(
                    cover.right_bottom() - galley.size() - vec2(19., 13.),
                    galley.size() + vec2(12., 6.),
                );
                paint.rect_filled(badge, 6, Color32::from_black_alpha(190));
                paint.galley(badge.min + vec2(6., 3.), galley, Color32::WHITE);
                if item.group == 2 {
                    let c = cover.left_bottom() + vec2(18., -18.);
                    paint.circle_filled(c, 11., Color32::from_black_alpha(175));
                    paint.add(egui::Shape::convex_polygon(
                        vec![c + vec2(-3., -5.), c + vec2(5., 0.), c + vec2(-3., 5.)],
                        Color32::WHITE,
                        egui::Stroke::NONE,
                    ));
                }
                caption(
                    ui,
                    cover.left_bottom() + vec2(9., 6.),
                    tile_width - 18.,
                    name,
                    14.,
                    p.text,
                );
                caption(
                    ui,
                    cover.left_bottom() + vec2(9., 26.),
                    tile_width - 18.,
                    source,
                    12.,
                    p.secondary,
                );
            }
        }
    });
}

fn content(app: &mut App, ui: &mut Ui) {
    let Some(mut s) = app.account_mut().manager.take() else {
        return;
    };
    // Consume Ctrl+F even when loading or confirming hides the search field.
    let focus_search = std::mem::take(&mut app.focus_settings_search);
    let root = app.account().dirs.media_cache_dir();
    let mut request = None;
    let mut close = false;
    let narrow = ui.available_width() < 610.;
    let p = app.palette;
    ui.spacing_mut().item_spacing = vec2(8., 5.);
    ui.spacing_mut().button_padding = vec2(10., 6.);
    let header = ui.available_rect_before_wrap();
    let room = crate::ui::caption_room(ui.ctx(), header, 480.);
    ui.add_space(room.top);
    ui.horizontal(|ui| {
        ui.add_space(room.left);
        let settings = gettext(app.locale, "‹  Settings");
        if ui
            .add(Button::new(bidi::atom(&*settings)).frame_when_inactive(false))
            .bidi_name(&settings)
            .clicked()
        {
            close = true;
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(room.right);
            if !s.busy && !s.confirm {
                let list = gettext(app.locale, "List");
                if ui
                    .selectable_label(s.list_mode, bidi::atom(&*list))
                    .bidi_name(&list)
                    .clicked()
                {
                    s.list_mode = true;
                }
                let grid = gettext(app.locale, "Grid");
                if ui
                    .selectable_label(!s.list_mode, bidi::atom(&*grid))
                    .bidi_name(&grid)
                    .clicked()
                {
                    s.list_mode = false;
                }
                if !s.list_mode && ui.available_width() > 176. {
                    let large_tiles = gettext(app.locale, "Large tiles");
                    ui.checkbox(&mut s.big_tiles, bidi::atom(&*large_tiles))
                        .bidi_name(&large_tiles);
                }
            }
            let refresh = gettext(app.locale, "Refresh");
            if ui
                .add_enabled(!s.busy, Button::new(bidi::atom(&*refresh)).corner_radius(9))
                .bidi_name(&refresh)
                .clicked()
            {
                request = Some(vec![]);
            }
        });
    });
    ui.add_space(6.);
    ui.horizontal_wrapped(|ui| {
        bidi::label(
            ui,
            RichText::new(gettext(app.locale, "Storage manager").into_owned())
                .size(if narrow { 20. } else { 24. })
                .strong(),
        );
        if !s.busy && !narrow {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                bidi::label(
                    ui,
                    RichText::new(format!(
                        "{}  ·  {} {}",
                        bytes(s.report.stats.bytes_total()),
                        s.report.rows.len(),
                        gettext(app.locale, "files")
                    ))
                    .size(15.)
                    .strong(),
                );
            });
        }
    });
    ui.add(bidi::label_widget(
        ui,
        RichText::new(format!(
            "{}  ·  {}",
            app.account().display_label(app.locale),
            gettext(app.locale, "Local copies on this computer")
        ))
        .color(p.secondary),
        egui::TextWrapMode::Truncate,
    ));
    ui.add_space(10.);

    if s.busy {
        ui.horizontal(|ui| {
            ui.spinner();
            bidi::label(
                ui,
                gettext(app.locale, "Updating local media…").into_owned(),
            );
        });
    } else {
        let rows = &s.report.rows;
        if !s.report.previews_ready {
            bidi::label(ui,
                gettext(
                    app.locale,
                    "Files are hidden until chat privacy and attachment details are available. Try Refresh.",
                )
                .into_owned(),
            );
        }
        if s.report.incomplete {
            ui.colored_label(
                p.warning,
                gettext(
                    app.locale,
                    "Some folders could not be read. Totals may be incomplete.",
                )
                .into_owned(),
            );
        }
        if let Some((removed, skipped)) = s.notice {
            bidi::label(ui, removal_notice(app.locale, removed, skipped));
        }
        if s.confirm {
            let size = s.selected.iter().map(|&i| rows[i].size).sum::<u64>();
            ui.heading(format!(
                "{} {} ({})?",
                gettext(app.locale, "Delete local copies"),
                s.selected.len(),
                bytes(size)
            ));
            bidi::label(ui, gettext(app.locale,"Messages and separately saved files stay. Removed files may no longer be available to download again.").into_owned());
            let chosen: Vec<_> = rows
                .iter()
                .enumerate()
                .filter(|(i, _)| s.selected.contains(i))
                .collect();
            egui::ScrollArea::vertical()
                .id_salt("delete-review")
                .max_height(ui.available_height() * 0.62)
                .show_rows(ui, 32., chosen.len(), |ui, range| {
                    for i in range {
                        let (_, r) = chosen[i];
                        ui.add_sized(
                            [ui.available_width(), 32.],
                            bidi::label_widget(
                                ui,
                                format!(
                                    "{}    {}",
                                    bytes(r.size),
                                    r.path.strip_prefix(&root).unwrap_or(&r.path).display()
                                ),
                                egui::TextWrapMode::Truncate,
                            )
                            .halign(Align::Min),
                        );
                    }
                });
            ui.horizontal_wrapped(|ui| {
                let cancel = gettext(app.locale, "Cancel");
                if ui.button(bidi::atom(&*cancel)).bidi_name(&cancel).clicked() {
                    s.confirm = false;
                }
                let delete = gettext(app.locale, "Delete local copies");
                if ui
                    .button(bidi::atom(RichText::new(&*delete).color(p.danger)))
                    .bidi_name(&delete)
                    .clicked()
                {
                    request = Some(s.selected.iter().map(|&i| rows[i].clone()).collect());
                }
            });
        } else {
            let w = ui.available_width();
            ui.horizontal_wrapped(|ui| {
                let search_width = if narrow { w - 26. } else { w - 317. };
                let search = ui.add(
                    egui::TextEdit::singleline(&mut s.search)
                        .margin(egui::Margin::symmetric(11, 8))
                        .bidi_hint_text(
                            ui,
                            gettext(app.locale, "Search files or extensions").into_owned(),
                            egui::TextStyle::Body,
                        )
                        .desired_width(search_width.max(60.)),
                );
                s.dirty |= search.changed();
                if focus_search {
                    search.request_focus();
                }
                let orders = [
                    gettext(app.locale, "Largest first"),
                    gettext(app.locale, "Smallest first"),
                    gettext(app.locale, "Newest first"),
                    gettext(app.locale, "Name"),
                ];
                egui::ComboBox::from_id_salt("storage-sort")
                    .width(140.)
                    .selected_text(bidi::atom(&*orders[s.order]))
                    .show_ui(ui, |ui| {
                        for (i, label) in orders.iter().enumerate() {
                            if ui
                                .selectable_label(i == s.order, bidi::atom(label.as_ref()))
                                .bidi_name(label)
                                .clicked()
                            {
                                s.order = i;
                                s.dirty = true;
                            }
                        }
                    })
                    .response
                    .bidi_selected(&orders[s.order]);
                let large_files = gettext(app.locale, "10 MiB or larger");
                s.dirty |= ui
                    .checkbox(&mut s.large, bidi::atom(&*large_files))
                    .bidi_name(&large_files)
                    .changed();
            });
            ui.add_space(3.);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.;
                for i in 0..7 {
                    let label = kind_label(app.locale, i);
                    let tab = Button::selectable(i == s.group, bidi::atom(label.as_str()))
                        .corner_radius(12);
                    if ui.add(tab).bidi_name(&label).clicked() {
                        s.group = i;
                        s.dirty = true;
                    }
                }
            });
            let reset = s.dirty;
            if reset {
                s.filter(&root);
            }
            let rows = &s.report.rows;
            let selected = s.selected.len();
            let marked = s.visible.iter().filter(|i| s.selected.contains(*i)).count();
            let mut all = marked > 0 && marked == s.visible.len();
            ui.add_space(3.);
            ui.horizontal_wrapped(|ui| {
                ui.set_min_height(32.);
                ui.add_space(6.);
                if ui
                    .add_enabled(
                        !s.visible.is_empty(),
                        egui::Checkbox::without_text(&mut all)
                            .indeterminate(marked > 0 && marked < s.visible.len()),
                    )
                    .bidi_hover_text(
                        gettext(app.locale, "Select or deselect all visible results").into_owned(),
                    )
                    .changed()
                {
                    if all {
                        s.selected.extend(s.visible.iter().copied());
                    } else {
                        for i in &s.visible {
                            s.selected.remove(i);
                        }
                    }
                }
                if selected == 0 {
                    let caption = if !narrow && s.visible.len() == s.report.rows.len() {
                        gettext(app.locale, "Select all").into_owned()
                    } else {
                        format!(
                            "{} {}  ·  {}",
                            s.visible.len(),
                            gettext(app.locale, "files"),
                            bytes(s.shown_bytes)
                        )
                    };
                    bidi::label(ui, RichText::new(caption).color(p.secondary));
                } else {
                    let total = s.selected.iter().map(|&i| rows[i].size).sum::<u64>();
                    ui.strong(format!(
                        "{} {}  ·  {}",
                        selected,
                        gettext(app.locale, "selected"),
                        bytes(total)
                    ));
                    let deselect = gettext(app.locale, "Deselect all");
                    if ui
                        .add(Button::new(bidi::atom(&*deselect)).frame_when_inactive(false))
                        .bidi_name(&deselect)
                        .clicked()
                    {
                        s.selected.clear();
                    }
                    let review = gettext(app.locale, "Review deletion…");
                    if ui
                        .add_enabled(
                            !s.selected.is_empty(),
                            Button::new(bidi::atom(RichText::new(&*review).color(p.danger))),
                        )
                        .bidi_name(&review)
                        .clicked()
                    {
                        s.confirm = true;
                    }
                }
            });
            ui.separator();
            if s.visible.is_empty() {
                bidi::label(
                    ui,
                    gettext(app.locale, "No matching local files.").into_owned(),
                );
            }
            if !s.list_mode {
                media_grid(app, ui, &mut s, &root, reset);
            } else {
                let mut scroll = egui::ScrollArea::vertical()
                    .id_salt("storage-list")
                    .auto_shrink([false, false]);
                if reset {
                    scroll = scroll.vertical_scroll_offset(0.);
                }
                scroll.show_rows(ui, 70., s.visible.len(), |ui, range| {
                    for n in range {
                        let i = s.visible[n];
                        let r = &rows[i];
                        let chat = s
                            .report
                            .chats
                            .get(&r.path)
                            .and_then(|id| app.chat(id))
                            .filter(|chat| !chat.locked);
                        let enabled = permitted(app, &s.report, r) && matches!(r.group, 1 | 2 | 5);
                        let (row, _) =
                            ui.allocate_exact_size(vec2(ui.available_width(), 70.), Sense::hover());
                        if !ui.is_rect_visible(row) {
                            continue;
                        }
                        let mut checked = s.selected.contains(&i);
                        let y = row.center().y;
                        let x = row.left();
                        let wh = if row.width() < 395. { 52. } else { 84. };
                        let tile =
                            Rect::from_center_size(pos2(x + 38. + wh / 2., y), vec2(wh, 56.));
                        let name = display_name(&r.path);
                        let full = r
                            .path
                            .strip_prefix(&root)
                            .unwrap_or(&r.path)
                            .to_string_lossy();
                        let title = chat
                            .map(|chat| app.chat_title(chat))
                            .unwrap_or_else(|| kind_label(app.locale, r.group));
                        let hit = ui
                            .interact(
                                Rect::from_min_max(
                                    pos2(tile.right() + 5., row.top()),
                                    row.right_bottom(),
                                ),
                                ui.scope_id().with(("media-name", i)),
                                Sense::click(),
                            )
                            .bidi_hover_text(&*full);
                        if checked || hit.hovered() {
                            ui.painter().rect_filled(
                                row,
                                9,
                                if checked {
                                    p.surface_active
                                } else {
                                    p.surface_hover
                                },
                            );
                        }
                        let tick = ui
                            .place(
                                Rect::from_center_size(pos2(x + 15., y), vec2(26., 32.)),
                                egui::Checkbox::without_text(&mut checked),
                            )
                            .bidi_hover_text(gettext(app.locale, "Select file").into_owned());
                        if tick.changed() {
                            if checked {
                                s.selected.insert(i);
                            } else {
                                s.selected.remove(&i);
                            }
                        }
                        let tint = match r.group {
                            2 => Color32::from_rgb(128, 142, 235),
                            3 => Color32::from_rgb(210, 143, 74),
                            4 => Color32::from_rgb(86, 153, 222),
                            _ => p.accent,
                        };
                        ui.painter().rect_filled(tile, 7, tint.gamma_multiply(0.12));
                        let tile_hit = ui.interact(
                            tile,
                            ui.scope_id().with(("media-tile", i)),
                            Sense::click(),
                        );
                        let ext = r
                            .path
                            .extension()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .to_ascii_uppercase();
                        if enabled {
                            visual(r, ui, tile);
                            if tile_hit.clicked() || hit.clicked() {
                                s.preview = Some(i);
                            }
                            tile_hit
                                .bidi_hover_text(gettext(app.locale, "Open preview").into_owned());
                        } else {
                            ui.painter().bidi_text(
                                tile.center(),
                                Align2::CENTER_CENTER,
                                ext.chars().take(5).collect::<String>(),
                                FontId::proportional(12.),
                                p.text,
                            );
                            if (tile_hit.clicked() || hit.clicked()) && !s.selected.remove(&i) {
                                s.selected.insert(i);
                            }
                        }
                        selector_info(&tick, &name, &title, r.size, s.selected.contains(&i));
                        let left = tile.right() + 14.;
                        let right = row.right() - 14.;
                        let text = ui.painter().with_clip_rect(Rect::from_min_max(
                            pos2(left, row.top()),
                            pos2((right - 88.).max(left), row.bottom()),
                        ));
                        text.bidi_text(
                            pos2(left, y - 11.),
                            Align2::LEFT_CENTER,
                            &name,
                            FontId::proportional(15.),
                            p.text,
                        );
                        let sub = if ext.is_empty() {
                            title
                        } else {
                            format!("{ext}  ·  {title}")
                        };
                        text.bidi_text(
                            pos2(left, y + 12.),
                            Align2::LEFT_CENTER,
                            sub,
                            FontId::proportional(12.),
                            p.secondary,
                        );
                        ui.painter().bidi_text(
                            pos2(right, y),
                            Align2::RIGHT_CENTER,
                            bytes(r.size),
                            FontId::proportional(14.),
                            p.text,
                        );
                        ui.painter().hline(
                            left..=right,
                            row.bottom() + 2.,
                            (1., p.outline.gamma_multiply(0.42)),
                        );
                    }
                });
            }
            let rows = &s.report.rows;
            if let Some(i) = s.preview {
                let r = &rows[i];
                if !permitted(app, &s.report, r) {
                    s.preview = None;
                } else {
                    let screen = ui.ctx().content_rect().size();
                    let wh = vec2((screen.x * 0.78).min(1024.), (screen.y * 0.65).min(690.));
                    let dialog = egui::Modal::new(ui.scope_id().with("storage-preview")).show(
                        ui.ctx(),
                        |ui| {
                            ui.set_width(wh.x);
                            ui.add(bidi::label_widget(
                                ui,
                                RichText::new(display_name(&r.path)).strong().size(16.),
                                egui::TextWrapMode::Truncate,
                            ));
                            let (rect, _) = ui.allocate_exact_size(wh, Sense::hover());
                            visual(r, ui, rect);
                            ui.horizontal_wrapped(|ui| {
                                bidi::label(
                                    ui,
                                    format!(
                                        "{}  ·  {}",
                                        if r.group == 2 {
                                            gettext(app.locale, "Video still").into_owned()
                                        } else {
                                            kind_label(app.locale, r.group)
                                        },
                                        bytes(r.size)
                                    ),
                                );
                                let close_preview = gettext(app.locale, "Close preview");
                                if ui
                                    .button(bidi::atom(&*close_preview))
                                    .bidi_name(&close_preview)
                                    .clicked()
                                {
                                    s.preview = None;
                                }
                            });
                        },
                    );
                    if dialog.should_close() {
                        s.preview = None;
                    }
                }
            }
        }
    }

    if !close {
        app.account_mut().manager = Some(s);
        if let Some(files) = request {
            let id = app.account().id.clone();
            app.actions
                .push(crate::model::Action::BrowseMediaCache(id, files));
        }
    }
}
pub(crate) fn show(app: &mut App, ui: &mut Ui) {
    let room = ui.available_rect_before_wrap();
    let pad = if room.width() < 560. { 10. } else { 30. };
    let limit = if app
        .manager
        .as_ref()
        .is_some_and(|s| s.list_mode || s.confirm)
    {
        880.
    } else {
        1640.
    };
    let width = (room.width() - pad * 2.).clamp(1., limit);
    let rect = Rect::from_center_size(room.center(), vec2(width, (room.height() - 36.).max(1.)));
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::top_down(Align::Min)),
        |ui| {
            content(app, ui);
        },
    );
}
#[cfg(test)]
mod storage_manager_tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::symlink;

    #[test]
    fn storage_search_focus_stays_with_the_visible_field() {
        let root = tempfile::tempdir().unwrap();
        let (mut app, _) = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        );
        app.page = crate::model::Page::Settings;
        app.focus_settings_search = true;
        start(&mut app, vec![]);
        assert!(!app.focus_settings_search);

        let ctx = egui::Context::default();
        for (busy, confirm) in [(true, false), (false, true), (false, false)] {
            let manager = app.manager.as_mut().unwrap();
            manager.busy = busy;
            manager.confirm = confirm;
            app.focus_settings_search = true;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| show(&mut app, ui));
            output.textures_delta.clear();
            assert!(!app.focus_settings_search);
            assert_eq!(ctx.memory(|m| m.focused().is_some()), !busy && !confirm);
        }
    }

    #[test]
    fn storage_preview_keeps_window_shortcuts() {
        use crate::model::{Action, Page};
        use egui::{Key, Modifiers};

        let root = tempfile::tempdir().unwrap();
        let (mut app, _) = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        );
        app.page = Page::Settings;
        app.settings.app_lock_hash = Some(crate::app_lock::verifier("fixture"));
        app.manager = Some(Box::new(Manager {
            preview: Some(0),
            ..Default::default()
        }));
        let ctx = egui::Context::default();
        let cmd = Modifiers::COMMAND;
        for (key, modifiers, expected) in [
            (Key::L, cmd | Modifiers::SHIFT, Action::LockApp),
            (Key::W, cmd, Action::CloseWindow),
            (Key::Plus, cmd, Action::ZoomBy(0.1)),
            (Key::Equals, cmd, Action::ZoomBy(0.1)),
            (Key::Minus, cmd, Action::ZoomBy(-0.1)),
            (Key::Num0, cmd, Action::ResetZoom),
        ] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events: vec![
                        egui::Event::ModifiersChanged(modifiers),
                        egui::Event::Key {
                            key,
                            physical_key: None,
                            pressed: true,
                            repeat: false,
                            modifiers,
                        },
                    ],
                    ..Default::default()
                },
                |ui| crate::ui::keys::handle(&mut app, ui.ctx()),
            );
            output.textures_delta.clear();
            assert_eq!(app.actions, [expected]);
            app.actions.clear();
        }
    }

    #[test]
    fn escape_closes_only_the_storage_preview() {
        use crate::model::{Chat, Page};
        let root = tempfile::tempdir().unwrap();
        let (mut app, _) = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        );
        app.page = Page::Settings;
        let chat = "fixture@s.whatsapp.net";
        app.chats.push(Chat::new(chat.into(), "Ada".into()));
        let dir = root.path().join("media");
        fs::create_dir(&dir).unwrap();
        let path = dir.join("sticker.webp");
        fs::write(&path, crate::demo::stock::ANIMATED_STICKER).unwrap();
        let mut report = run(&dir, vec![]);
        report.previews_ready = true;
        report.chats.insert(path, chat.into());
        let mut manager = Manager::default();
        manager.finish(report);
        manager.selected.insert(0);
        manager.preview = Some(0);
        app.manager = Some(Box::new(manager));

        let ctx = egui::Context::default();
        // Render the modal once so egui knows it is topmost on Escape.
        for escape in [false, true] {
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1100., 740.))),
                ..Default::default()
            };
            if escape {
                input.events.push(egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let mut output = ctx.run_ui(input, |ui| {
                crate::ui::keys::handle(&mut app, ui.ctx());
                show(&mut app, ui);
            });
            output.textures_delta.clear();
            let manager = app.manager.as_ref().unwrap();
            assert_eq!(manager.preview_open(), !escape);
            assert!(manager.selected.contains(&0));
            assert!(app.actions.is_empty());
        }
    }

    #[test]
    fn hidden_files_do_not_contribute_to_visible_totals() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        for name in ["private", "visible", "unknown", "shared"] {
            fs::write(root.join(name), [0; 10]).unwrap();
        }
        let mut report = run(root, vec![]);
        report.chats.insert(root.join("visible"), "ok".into());
        report.chats.insert(root.join("private"), "locked".into());
        report.chats.insert(root.join("shared"), String::new());
        report.previews_ready = true;
        report.restrict_to_visible(|id| id != "locked");
        assert_eq!(report.rows.len(), 1);
        assert_eq!(report.stats.bytes_total(), 10);
        let mut manager = Manager::default();
        manager.finish(report);
        assert!(manager.lists_chat("ok"));
        assert!(!manager.lists_chat("locked"));
        let mut report = manager.report;
        report.previews_ready = false;
        report.restrict_to_visible(|_| true);
        assert!(report.rows.is_empty());
    }

    #[test]
    fn inventory_and_selection() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir(root.join("images")).unwrap();
        fs::write(root.join("images/demo.JPG"), [0; 12]).unwrap();
        fs::write(root.join("clip.mp4"), [0; 123]).unwrap();
        fs::write(root.join(".clip.part"), [0; 23]).unwrap();
        fs::write(root.join("note.ogg"), [0; 3]).unwrap();
        #[cfg(unix)]
        symlink(root, root.join("loop")).unwrap();
        let all = run(root, vec![]);
        assert!(!all.incomplete);
        assert_eq!(all.rows.len(), 3);
        assert_eq!(all.stats.bytes_total(), 138);
        assert_eq!(all.rows[0].group, 2);
        let mut manager = Manager::default();
        manager.finish(all);
        manager.search = "Demo".into();
        manager.group = 1;
        manager.filter(root);
        assert_eq!(manager.visible, [1]);
        let one = manager.report.rows[1].clone();
        let left = run(root, vec![one]);
        assert_eq!(left.removed.len(), 1);
        assert_eq!(left.stats.bytes_total(), 126);
        assert!(root.join(".clip.part").exists());
        assert!(root.join("clip.mp4").exists());
        assert!(!root.join("images/demo.JPG").exists());
    }
    #[test]
    fn stale_and_external_files_are_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("media");
        fs::create_dir(&root).unwrap();
        let outside = tmp.path().join("keep.txt");
        fs::write(&outside, b"keep").unwrap();
        let inside = root.join("demo.pdf");
        fs::write(&inside, b"1").unwrap();
        let mut files = run(&root, vec![]).rows;
        fs::write(&inside, b"changed").unwrap();
        files.push(Entry::new(
            outside.clone(),
            &fs::metadata(&outside).unwrap(),
        ));
        files.push(Entry::new(
            root.join("../keep.txt"),
            &fs::metadata(&outside).unwrap(),
        ));
        let result = run(&root, files);
        assert_eq!(result.skipped, 3);
        assert!(result.removed.is_empty());
        assert!(outside.exists() && inside.exists());
    }
    #[test]
    #[cfg(unix)]
    fn replaced_subdirectory_is_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("media");
        let sub = root.join("nested");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("a.jpg"), b"keep").unwrap();
        let selected = run(&root, vec![]).rows;
        let old = tmp.path().join("other");
        fs::rename(&sub, &old).unwrap();
        symlink(&old, &sub).unwrap();
        let result = run(&root, selected);
        assert_eq!(result.skipped, 1);
        assert!(old.join("a.jpg").exists());
    }
    #[test]
    fn refresh_forgets_selection_and_multiple_deletions_are_exact() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for name in ["test.webp", "demo.pdf", "video.mkv", "other.xyz"] {
            fs::write(root.join(name), [1; 32]).unwrap();
        }
        let mut m = Manager::default();
        m.finish(run(root, vec![]));
        m.selected.extend([0, 2]);
        let list = m
            .selected
            .iter()
            .map(|&i| m.report.rows[i].clone())
            .collect();
        let result = run(root, list);
        assert_eq!(result.removed.len(), 2);
        m.finish(result);
        assert_eq!(m.report.rows.len(), 2);
        assert!(m.selected.is_empty());
    }
}

#[cfg(test)]
mod storage_manager_layout_tests {
    use super::*;
    #[test]
    fn responsive_grid_widths() {
        assert_eq!(columns(1350., false), 8);
        assert_eq!(columns(1350., true), 6);
        for width in 1..2000 {
            let n = columns(width as f32, false);
            assert!((1..=10).contains(&n));
            assert!(
                (0..1841usize.div_ceil(n))
                    .flat_map(|r| r * n..((r + 1) * n).min(1841))
                    .eq(0..1841)
            );
        }
    }
    #[test]
    fn readable_cache_names() {
        assert_eq!(
            display_name(Path::new("3EB0AC12DE09125D9B0123-holiday-video.mp4")),
            "holiday-video.mp4"
        );
        assert_eq!(display_name(Path::new("2026-12-31.jpg")), "2026-12-31.jpg");
    }
}
