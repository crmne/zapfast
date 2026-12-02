//! Full-window native PDF reader for downloaded chat documents.

use egui::{Align, Frame, Layout, Margin, Rect, Sense, UiBuilder, vec2};

use crate::app::App;
use crate::model::Action;
use crate::pdf_preview::{JumpTarget, PageGeometry, PreviewState, Status};
use crate::theme::{self, Icon};

const HEADER: f32 = 56.0;
const COMPACT_HEADER: f32 = 96.0;
const WIDE_HEADER_MIN: f32 = 880.0;
const SEARCH_BAR_WIDTH: f32 = 320.0;

pub(crate) fn modal_id() -> egui::Id {
    egui::Id::unique("pdf-preview")
}

/// A flag the global conversation selection hook reads before the frame.
pub(crate) fn modal_active_id() -> egui::Id {
    egui::Id::unique("pdf-preview-active")
}

pub(crate) fn set_modal_active(ctx: &egui::Context, active: bool) {
    ctx.data_mut(|data| data.insert_temp(modal_active_id(), active));
}

fn header_height(width: f32, search_open: bool) -> f32 {
    if search_open && width < WIDE_HEADER_MIN {
        COMPACT_HEADER
    } else {
        HEADER
    }
}

/// The header's usable rect. The modal reaches the window's left edge, so it
/// must also clear macOS's traffic lights, which [`super::caption_room`] does
/// not measure.
fn caption_inset(ctx: &egui::Context, rect: Rect) -> Rect {
    let room = super::caption_room(ctx, rect, 0.0);
    let left = room.left.max(theme::traffic_light_inset(ctx));
    Rect::from_min_max(rect.min + vec2(left, 0.0), rect.max - vec2(room.right, 0.0))
}

pub fn show(app: &mut App, ctx: &egui::Context) {
    let Some(preview) = app.pdf_preview.as_mut() else {
        return;
    };
    let palette = app.palette;
    let locale = app.locale;
    let screen = ctx.content_rect();
    let height = header_height(screen.width(), preview.search_open());
    let header_rect = Rect::from_min_size(screen.min, vec2(screen.width(), height));
    let stage = Rect::from_min_max(egui::pos2(screen.left(), header_rect.bottom()), screen.max);

    let mut actions = Vec::new();
    let id = modal_id();
    let area = egui::Area::new(id)
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min);
    let response = egui::Modal::new(id)
        .area(area)
        .frame(Frame::new().fill(palette.overlay))
        .backdrop_color(palette.shadow)
        .show(ctx, |ui| {
            ui.set_min_size(screen.size());
            ui.painter().rect_filled(screen, 0.0, palette.overlay);
            ui.painter().rect_filled(stage, 0.0, palette.surface);

            let mut head = ui.new_child(UiBuilder::new().max_rect(header_rect));
            head.set_clip_rect(header_rect);
            header(&mut head, preview, &palette, locale, &mut actions, height);

            let mut body = ui.new_child(UiBuilder::new().max_rect(stage));
            body.set_clip_rect(stage);
            page(&mut body, preview, stage, &palette, locale, &mut actions);
        });
    if response.should_close() {
        actions.push(Action::ClosePdfPreview);
    }
    app.actions.extend(actions);
}

fn header(
    ui: &mut egui::Ui,
    preview: &mut PreviewState,
    palette: &theme::Palette,
    locale: crate::i18n::Locale,
    actions: &mut Vec<Action>,
    height: f32,
) {
    let rect = ui.max_rect();
    super::caption_drag(ui, rect);
    let inset = caption_inset(ui.ctx(), rect);
    let mut header = ui.new_child(UiBuilder::new().max_rect(inset));
    header.set_clip_rect(rect);
    Frame::new()
        .fill(palette.panel)
        .inner_margin(Margin::symmetric(12, 6))
        .show(&mut header, |ui| {
            if height > HEADER {
                let content = height - 12.0;
                let main = (content * 0.5).floor().max(36.0).min(content - 32.0);
                ui.allocate_ui_with_layout(
                    vec2(ui.available_width(), main),
                    Layout::left_to_right(Align::Center),
                    |ui| main_row(ui, preview, palette, locale, actions, false),
                );
                ui.allocate_ui_with_layout(
                    vec2(ui.available_width(), content - main),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        search_widgets(
                            ui,
                            preview,
                            palette,
                            locale,
                            actions,
                            ui.available_width(),
                            preview.has_selection(),
                        )
                    },
                );
            } else {
                ui.allocate_ui_with_layout(
                    vec2(ui.available_width(), height - 12.0),
                    Layout::left_to_right(Align::Center),
                    |ui| main_row(ui, preview, palette, locale, actions, true),
                );
            }
        });
}

/// The document controls. A narrow window leaves search and Copy for the row
/// below, where they have room beside the field.
fn main_row(
    ui: &mut egui::Ui,
    preview: &mut PreviewState,
    palette: &theme::Palette,
    locale: crate::i18n::Locale,
    actions: &mut Vec<Action>,
    wide: bool,
) {
    let search_t = if wide {
        ui.ctx().animate_bool_with_time(
            egui::Id::unique("pdf-search-bar"),
            preview.search_open(),
            0.16,
        )
    } else {
        0.0
    };
    let zoom = format!("{:.0}%", preview.zoom() * 100.0);
    let page = format!("{} / {}", preview.page() + 1, preview.page_count());
    let copy = crate::i18n::gettext(locale, "Copy");
    let icon = 18.0 + theme::ICON_BUTTON_PAD;
    let zoom_width = theme::soft_button_width(ui, &zoom, false);
    let page_width = ui
        .painter()
        .layout_no_wrap(page.clone(), theme::regular(13.0), palette.text)
        .size()
        .x
        + 8.0;
    let copy_width = if wide && preview.has_selection() {
        theme::soft_button_width(ui, &copy, false) + 8.0
    } else {
        0.0
    };
    let search_width = if wide && search_t > 0.0 {
        (SEARCH_BAR_WIDTH + 8.0) * search_t
    } else {
        0.0
    };
    // Six document buttons, the zoom and page labels, and their two gaps.
    let controls_width = icon * 6.0 + zoom_width + page_width + 20.0 + copy_width + search_width;
    let name_width = (ui.available_width() - icon - 8.0 - controls_width - 8.0).max(0.0);
    if theme::icon_button(
        ui,
        Icon::X,
        18.0,
        palette.secondary,
        palette.text,
        crate::i18n::gettext(locale, "Close PDF preview (Esc)").as_ref(),
    )
    .clicked()
    {
        actions.push(Action::ClosePdfPreview);
    }
    ui.add_space(8.0);
    let name = preview
        .path()
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| crate::i18n::gettext(locale, "PDF document").into_owned());
    ui.allocate_ui_with_layout(
        vec2(name_width, 36.0),
        Layout::left_to_right(Align::Center),
        |ui| theme::text(ui, name, theme::medium(14.0), palette.text),
    );
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if theme::icon_button(
            ui,
            Icon::ExternalLink,
            18.0,
            palette.secondary,
            palette.text,
            crate::i18n::gettext(locale, "Open in another app").as_ref(),
        )
        .clicked()
        {
            actions.push(Action::ClosePdfPreview);
            actions.push(Action::OpenFile(preview.path().to_owned()));
        }
        if theme::icon_button(
            ui,
            Icon::Plus,
            18.0,
            palette.secondary,
            palette.text,
            crate::i18n::gettext(locale, "Zoom in").as_ref(),
        )
        .clicked()
        {
            actions.push(Action::ZoomPdfBy(1.25));
        }
        if theme::soft_button(ui, palette, None, &zoom, false)
            .on_hover_text(crate::i18n::gettext(locale, "Fit page to window (0)"))
            .clicked()
        {
            actions.push(Action::FitPdf);
        }
        if theme::icon_button(
            ui,
            Icon::Minus,
            18.0,
            palette.secondary,
            palette.text,
            crate::i18n::gettext(locale, "Zoom out").as_ref(),
        )
        .clicked()
        {
            actions.push(Action::ZoomPdfBy(0.8));
        }
        ui.add_space(8.0);
        if theme::icon_button(
            ui,
            Icon::ChevronRight,
            18.0,
            palette.secondary,
            palette.text,
            crate::i18n::gettext(locale, "Next page").as_ref(),
        )
        .clicked()
        {
            actions.push(Action::PdfPage(1));
        }
        theme::text(ui, page, theme::regular(13.0), palette.secondary);
        if theme::icon_button(
            ui,
            Icon::ChevronLeft,
            18.0,
            palette.secondary,
            palette.text,
            crate::i18n::gettext(locale, "Previous page").as_ref(),
        )
        .clicked()
        {
            actions.push(Action::PdfPage(-1));
        }
        ui.add_space(12.0);
        let search_tip = format!(
            "{} ({})",
            crate::i18n::gettext(locale, "Find in PDF"),
            super::keys::label("Ctrl+F")
        );
        if theme::icon_button(
            ui,
            Icon::Search,
            18.0,
            if preview.search_open() {
                palette.accent
            } else {
                palette.secondary
            },
            palette.text,
            &search_tip,
        )
        .clicked()
        {
            actions.push(if preview.search_open() {
                Action::ClosePdfSearch
            } else {
                Action::PdfFind
            });
        }
        if wide && search_t > 0.0 {
            ui.add_space(8.0);
            search_widgets(
                ui,
                preview,
                palette,
                locale,
                actions,
                (SEARCH_BAR_WIDTH * search_t).round(),
                false,
            );
        }
        if wide && preview.has_selection() {
            ui.add_space(8.0);
            if theme::soft_button(ui, palette, None, &copy, false).clicked() {
                actions.push(Action::PdfCopySelection);
            }
        }
    });
}

/// Search field and its controls, either inside a wide header or on the
/// second row of a narrow one.
fn search_widgets(
    ui: &mut egui::Ui,
    preview: &mut PreviewState,
    palette: &theme::Palette,
    locale: crate::i18n::Locale,
    actions: &mut Vec<Action>,
    width: f32,
    copy: bool,
) {
    ui.allocate_ui_with_layout(
        vec2(width.max(72.0), 32.0),
        Layout::right_to_left(Align::Center),
        |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(ui.max_rect()));
            if theme::icon_button(
                ui,
                Icon::X,
                16.0,
                palette.secondary,
                palette.text,
                crate::i18n::gettext(locale, "Close search").as_ref(),
            )
            .clicked()
            {
                actions.push(Action::ClosePdfSearch);
            }
            if theme::icon_button(
                ui,
                Icon::ChevronRight,
                16.0,
                palette.secondary,
                palette.text,
                crate::i18n::gettext(locale, "Next match").as_ref(),
            )
            .clicked()
            {
                actions.push(Action::PdfMatch(1));
            }
            if theme::icon_button(
                ui,
                Icon::ChevronLeft,
                16.0,
                palette.secondary,
                palette.text,
                crate::i18n::gettext(locale, "Previous match").as_ref(),
            )
            .clicked()
            {
                actions.push(Action::PdfMatch(-1));
            }
            let status = if preview.index_partial() {
                crate::i18n::gettext(locale, "Partial results").into_owned()
            } else if !preview.index_complete() {
                crate::i18n::gettext(locale, "Indexing…").into_owned()
            } else {
                format!("{} / {}", preview.active_match(), preview.match_count())
            };
            theme::text(ui, status, theme::regular(13.0), palette.secondary);
            if copy {
                ui.add_space(8.0);
                if theme::soft_button(
                    ui,
                    palette,
                    None,
                    crate::i18n::gettext(locale, "Copy").as_ref(),
                    false,
                )
                .clicked()
                {
                    actions.push(Action::PdfCopySelection);
                }
            }
            ui.add_space(8.0);
            // The field holds its own draft until the action is applied after
            // the frame. Search text is a view field, not app state mid-draw.
            let mut query = preview.query().to_owned();
            let search = egui::TextEdit::singleline(&mut query)
                .id(PreviewState::search_id())
                // Closed, the field is a fading picture: keep it from taking
                // focus or clicks until the animation is done.
                .interactive(preview.search_open())
                .hint_text(crate::i18n::gettext(locale, "Find in PDF"))
                .desired_width(ui.available_width().max(72.0))
                .show(ui)
                .response;
            if search.changed() {
                actions.push(Action::SetPdfQuery(query));
            }
        },
    );
}

fn translate_pdf_message(
    locale: crate::i18n::Locale,
    message: &str,
) -> std::borrow::Cow<'static, str> {
    match message {
        "This PDF could not be read." => {
            crate::i18n::gettext(locale, "This PDF could not be read.")
        }
        "This PDF has no pages." => crate::i18n::gettext(locale, "This PDF has no pages."),
        "This PDF has too many pages to preview." => {
            crate::i18n::gettext(locale, "This PDF has too many pages to preview.")
        }
        "This PDF has an invalid page size." => {
            crate::i18n::gettext(locale, "This PDF has an invalid page size.")
        }
        "This PDF page could not be rendered." => {
            crate::i18n::gettext(locale, "This PDF page could not be rendered.")
        }
        "This PDF is no longer available." => {
            crate::i18n::gettext(locale, "This PDF is no longer available.")
        }
        "This PDF is too large to preview." => {
            crate::i18n::gettext(locale, "This PDF is too large to preview.")
        }
        "This file is not a readable PDF." => {
            crate::i18n::gettext(locale, "This file is not a readable PDF.")
        }
        "This PDF is too complex to preview." => {
            crate::i18n::gettext(locale, "This PDF is too complex to preview.")
        }
        "This PDF has a stream that expands too far." => {
            crate::i18n::gettext(locale, "This PDF has a stream that expands too far.")
        }
        "The PDF viewer could not be started." => {
            crate::i18n::gettext(locale, "The PDF viewer could not be started.")
        }
        "The PDF preview stopped unexpectedly." => {
            crate::i18n::gettext(locale, "The PDF preview stopped unexpectedly.")
        }
        "This PDF page is too large for this display." => {
            crate::i18n::gettext(locale, "This PDF page is too large for this display.")
        }
        _ => crate::i18n::gettext(locale, "This PDF could not be read."),
    }
}

fn page(
    ui: &mut egui::Ui,
    preview: &mut PreviewState,
    stage: Rect,
    palette: &theme::Palette,
    locale: crate::i18n::Locale,
    actions: &mut Vec<Action>,
) {
    let view = stage.shrink(16.0);
    if !view.is_positive() {
        return;
    }
    let message = match preview.status() {
        Status::Loading => Some(crate::i18n::gettext(locale, "Opening PDF…").into_owned()),
        Status::Failed(message) => Some(translate_pdf_message(locale, message).into_owned()),
        Status::Ready => None,
    };
    if let Some(message) = message {
        ui.scope_builder(UiBuilder::new().max_rect(view), |ui| {
            ui.vertical_centered_justified(|ui| {
                ui.add_space((view.height() * 0.35).max(16.0));
                if preview.status() == Status::Loading {
                    ui.spinner();
                }
                theme::text(ui, message, theme::regular(14.0), palette.secondary);
                if matches!(preview.status(), Status::Failed(_))
                    && theme::soft_button(
                        ui,
                        palette,
                        Some(Icon::ExternalLink),
                        crate::i18n::gettext(locale, "Open in another app").as_ref(),
                        false,
                    )
                    .clicked()
                {
                    actions.push(Action::ClosePdfPreview);
                    actions.push(Action::OpenFile(preview.path().to_owned()));
                }
            });
        });
        return;
    }

    let pages = preview.layout(view.size());
    let Some(last) = pages.last() else {
        return;
    };
    let width = pages.iter().map(Rect::width).fold(view.width(), f32::max);
    let height = if pages.len() == 1 {
        last.bottom().max(view.height())
    } else {
        last.bottom().max(last.top() + view.height())
    };
    let mut scroll = egui::ScrollArea::both()
        .id_salt(("pdf-document", preview.path()))
        .auto_shrink(false);
    let jump = preview.pending_jump();
    if let Some((page, target, _)) = jump {
        let doc_size = preview.page_dimensions(page);
        let matched = (target == JumpTarget::Search)
            .then(|| preview.active_match_rect(page))
            .flatten()
            .map(|found| document_rect(found, pages[page], doc_size));
        scroll = scroll.scroll_offset(jump_scroll_offset(
            pages[page],
            target,
            matched,
            view.size(),
            width,
        ));
    } else if let Some(offset) = preview.restored_offset(&pages, view.size(), width) {
        // The header reflow changed the viewport. Keep the reader on the same
        // sheet instead of letting the old absolute offset show the next one.
        scroll = scroll.scroll_offset(offset);
    }
    ui.scope_builder(UiBuilder::new().max_rect(view), |ui| {
        let output = scroll.show_viewport(ui, |ui, viewport| {
            // An explicit id lets the key handler tell the document canvas
            // from a header button that owns Enter.
            let (_, content_rect) = ui.allocate_space(vec2(width, height));
            let content = ui.interact(
                content_rect,
                PreviewState::document_id(),
                Sense::click_and_drag(),
            );
            let mut geometry = Vec::new();
            for index in visible_pages(&pages, viewport.top(), viewport.height()) {
                let page = pages[index];
                let image = page.translate(
                    content_rect.min.to_vec2() + vec2((width - page.width()) / 2.0, 0.0),
                );
                let doc_size = preview.page_dimensions(index);
                let size = if doc_size.x > 0.0 && doc_size.y > 0.0 {
                    doc_size
                } else {
                    vec2(page.width(), page.height())
                };
                geometry.push(PageGeometry {
                    page: index,
                    rect: image,
                    size,
                });
                let painter = ui.painter().with_clip_rect(image);
                painter.rect_filled(image, 0.0, egui::Color32::WHITE);
                if let Some(texture) = preview.texture(index) {
                    egui::Image::from_texture(texture).paint_at(ui, image);
                } else {
                    let message = match preview.page_error(index) {
                        Some(error) => translate_pdf_message(locale, error),
                        None => crate::i18n::gettext(locale, "Rendering page…"),
                    };
                    painter.text(
                        image.center(),
                        egui::Align2::CENTER_CENTER,
                        message,
                        theme::regular(14.0),
                        egui::Color32::DARK_GRAY,
                    );
                }
                for (found, active) in preview.match_rects(index) {
                    let screen = document_rect(found, image, size);
                    painter.rect_filled(
                        screen,
                        2.0,
                        if active {
                            egui::Color32::from_rgba_unmultiplied(0xff, 0x98, 0x00, 145)
                        } else {
                            egui::Color32::from_rgba_unmultiplied(0xff, 0xd5, 0x4f, 115)
                        },
                    );
                    if active {
                        painter.rect_stroke(
                            screen,
                            2.0,
                            egui::Stroke::new(1.5, egui::Color32::from_rgb(0xe6, 0x51, 0x00)),
                            egui::StrokeKind::Outside,
                        );
                    }
                }
                let selection_fill = if palette.dark {
                    egui::Color32::from_rgba_unmultiplied(0x3b, 0x82, 0xf6, 86)
                } else {
                    alpha(palette.accent, 86)
                };
                for found in preview.selection_rects(index) {
                    painter.rect_filled(document_rect(found, image, size), 1.0, selection_fill);
                }
                painter.rect_stroke(
                    image,
                    0.0,
                    egui::Stroke::new(1.0, palette.outline),
                    egui::StrokeKind::Inside,
                );
            }
            if content.clicked_by(egui::PointerButton::Primary) || content.drag_started() {
                ui.memory_mut(|memory| memory.request_focus(PreviewState::document_id()));
            }
            if content.drag_started() {
                if let Some(origin) = ui.input(|input| input.pointer.press_origin()) {
                    actions.push(Action::PdfSelectText {
                        pointer: (origin.x, origin.y),
                        geometry: geometry.clone(),
                        extend: false,
                    });
                    if let Some(pointer) = content.interact_pointer_pos() {
                        actions.push(Action::PdfSelectText {
                            pointer: (pointer.x, pointer.y),
                            geometry: geometry.clone(),
                            extend: true,
                        });
                    }
                } else if let Some(pointer) = content.interact_pointer_pos() {
                    actions.push(Action::PdfSelectText {
                        pointer: (pointer.x, pointer.y),
                        geometry: geometry.clone(),
                        extend: false,
                    });
                }
            } else if (content.dragged() || content.drag_stopped())
                && let Some(pointer) = ui.ctx().pointer_latest_pos()
            {
                actions.push(Action::PdfSelectText {
                    pointer: (pointer.x, pointer.y),
                    geometry: geometry.clone(),
                    extend: true,
                });
            } else if primary_canvas_clicked(&content) {
                actions.push(Action::PdfClearSelection);
            }
            if content.hovered()
                && let Some(pointer) = ui.ctx().pointer_latest_pos()
                && preview.hits_text(pointer, &geometry)
            {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
            }
        });
        let scroll = output.state.clamped_offset();
        let top = scroll.y;
        let height = output.inner_rect.height();
        let visible = visible_pages(&pages, top, height);
        // Use the page at the reading edge, so a jump to a short sheet
        // doesn't immediately skip it in favor of a taller sheet below it.
        let current = visible.start.min(pages.len() - 1);
        let offset = (top - pages[current].top()).clamp(0.0, pages[current].height());
        let fraction = if pages[current].height() > 0.0 {
            offset / pages[current].height()
        } else {
            0.0
        };
        let horizontal =
            horizontal_reading_anchor(scroll.x, pages[current].width(), view.width(), width);
        actions.push(Action::PdfScrolled {
            page: current,
            fraction,
            horizontal,
            viewport: (view.width(), view.height()),
        });
        let pixels_per_point = ui.ctx().pixels_per_point();
        let max_texture_side = ui.ctx().input(|input| input.max_texture_side);
        actions.push(Action::PdfRequestVisible {
            viewport: (view.width(), view.height()),
            pixels_per_point,
            max_texture_side,
            visible: (visible.start, visible.end),
        });
    });
    // Acknowledge last: the scroll observation queued inside the viewport
    // must still see the pending jump and leave the page it chose alone.
    if let Some((_, _, generation)) = jump {
        actions.push(Action::PdfJumpApplied(generation));
    }
}

fn visible_pages(pages: &[Rect], top: f32, height: f32) -> std::ops::Range<usize> {
    pages.partition_point(|page| page.bottom() <= top)
        ..pages.partition_point(|page| page.top() < top + height)
}

fn document_rect(document: Rect, image: Rect, size: egui::Vec2) -> Rect {
    let scale = image.size() / size;
    Rect::from_min_max(
        egui::pos2(
            image.min.x + document.min.x * scale.x,
            image.min.y + document.min.y * scale.y,
        ),
        egui::pos2(
            image.min.x + document.max.x * scale.x,
            image.min.y + document.max.y * scale.y,
        ),
    )
}

fn horizontal_reading_anchor(scroll_x: f32, page_width: f32, view_width: f32, width: f32) -> f32 {
    if page_width <= 0.0 {
        return 0.5;
    }
    let page_left = (width - page_width) / 2.0;
    ((scroll_x + view_width * 0.5 - page_left) / page_width).clamp(0.0, 1.0)
}

fn page_horizontal_offset(page_width: f32, anchor: f32, view_width: f32, width: f32) -> f32 {
    let page_left = (width - page_width) / 2.0;
    let max_x = (width - view_width).max(0.0);
    (page_left + anchor.clamp(0.0, 1.0) * page_width - view_width * 0.5).clamp(0.0, max_x)
}

/// Where a page jump lands. Without a match the page stays centred; zoom jumps
/// keep the reader's horizontal and vertical place on the page; with a match
/// the match is brought into view, accounting for the page's own centring in
/// the document's content rectangle.
fn jump_scroll_offset(
    page: Rect,
    target: JumpTarget,
    matched: Option<Rect>,
    view: egui::Vec2,
    width: f32,
) -> egui::Vec2 {
    let (horizontal, vertical) = match target {
        JumpTarget::Zoom {
            vertical,
            horizontal,
        } => (
            page_horizontal_offset(page.width(), horizontal, view.x, width),
            vertical,
        ),
        _ => ((width - view.x) / 2.0, 0.0),
    };
    let mut offset = vec2(horizontal, page.top() + vertical * page.height());
    let Some(matched) = matched else {
        return offset;
    };
    let max_y = (page.bottom() - view.y).max(page.top());
    offset.y = (matched.center().y - view.y * 0.35).clamp(page.top(), max_y);
    let centring = (width - page.width()) / 2.0;
    let max_x = (width - view.x).max(0.0);
    offset.x = (matched.center().x + centring - view.x * 0.35).clamp(0.0, max_x);
    offset
}

fn primary_canvas_clicked(content: &egui::Response) -> bool {
    content.clicked_by(egui::PointerButton::Primary)
}

fn alpha(color: egui::Color32, opacity: u8) -> egui::Color32 {
    let [red, green, blue, _] = color.to_array();
    egui::Color32::from_rgba_unmultiplied(red, green, blue, opacity)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_search_uses_a_second_header_row() {
        assert_eq!(header_height(400.0, true), COMPACT_HEADER);
        assert_eq!(header_height(620.0, true), COMPACT_HEADER);
        assert_eq!(header_height(900.0, true), HEADER);
        assert_eq!(header_height(400.0, false), HEADER);
    }

    #[test]
    fn modal_header_clears_macos_traffic_lights() {
        let ctx = egui::Context::default();
        crate::theme::preview_macos(&ctx);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(900.0, 600.0))),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            let rect = Rect::from_min_size(egui::Pos2::ZERO, vec2(900.0, HEADER));
            let inset = caption_inset(ui.ctx(), rect);
            assert!(
                (inset.min.x - crate::theme::traffic_light_inset(ui.ctx())).abs() < 0.01,
                "the header starts at {} but the lights need {}",
                inset.min.x,
                crate::theme::traffic_light_inset(ui.ctx())
            );
        });
        output.textures_delta.clear();
    }

    #[test]
    fn visible_range_handles_page_edges_and_gaps() {
        let pages = [
            Rect::from_min_size(egui::pos2(0.0, 0.0), vec2(200.0, 300.0)),
            Rect::from_min_size(egui::pos2(0.0, 316.0), vec2(300.0, 200.0)),
            Rect::from_min_size(egui::pos2(0.0, 532.0), vec2(200.0, 300.0)),
        ];
        assert_eq!(visible_pages(&pages, 0.0, 300.0), 0..1);
        assert_eq!(visible_pages(&pages, 290.0, 300.0), 0..3);
        assert_eq!(visible_pages(&pages, 300.0, 16.0), 1..1);
        assert_eq!(visible_pages(&pages, 316.0, 200.0), 1..2);
        assert_eq!(visible_pages(&pages, 532.0, 600.0), 2..3);
    }

    #[test]
    fn document_rect_follows_the_painted_page() {
        let image = Rect::from_min_size(egui::pos2(50.0, 70.0), vec2(400.0, 600.0));
        let document = Rect::from_min_size(egui::pos2(5.0, 10.0), vec2(2.0, 3.0));
        assert_eq!(
            document_rect(document, image, vec2(200.0, 300.0)),
            Rect::from_min_size(egui::pos2(60.0, 90.0), vec2(4.0, 6.0))
        );
    }

    #[test]
    fn a_page_jump_without_a_match_keeps_the_page_centred() {
        let page = Rect::from_min_size(egui::pos2(0.0, 0.0), vec2(400.0, 600.0));
        assert_eq!(
            jump_scroll_offset(page, JumpTarget::Page, None, vec2(800.0, 500.0), 1_000.0),
            vec2(100.0, 0.0)
        );
        assert_eq!(
            jump_scroll_offset(
                page,
                JumpTarget::Zoom {
                    vertical: 0.5,
                    horizontal: 0.5,
                },
                None,
                vec2(800.0, 500.0),
                1_000.0
            ),
            vec2(100.0, 300.0)
        );
    }

    #[test]
    fn a_zoom_jump_preserves_and_clamps_the_horizontal_reading_position() {
        let view = vec2(500.0, 400.0);
        // Wide page panned to the right margin: 500..1000 of 1000.
        let anchor = horizontal_reading_anchor(500.0, 1_000.0, view.x, 1_000.0);
        assert!((anchor - 0.75).abs() < 0.001);

        // Zooming 2x keeps the same spot centred rather than jumping to (2000 - 500) / 2.
        let zoomed_page = Rect::from_min_size(egui::pos2(0.0, 0.0), vec2(2_000.0, 1_600.0));
        let offset = jump_scroll_offset(
            zoomed_page,
            JumpTarget::Zoom {
                vertical: 0.25,
                horizontal: anchor,
            },
            None,
            view,
            2_000.0,
        );
        assert_eq!(offset, vec2(1_250.0, 400.0));

        // Clamping stops at the document bounds if the anchor nears the edge.
        assert_eq!(
            jump_scroll_offset(
                zoomed_page,
                JumpTarget::Zoom {
                    vertical: 0.0,
                    horizontal: 1.0,
                },
                None,
                view,
                2_000.0,
            )
            .x,
            1_500.0
        );
        assert_eq!(
            jump_scroll_offset(
                zoomed_page,
                JumpTarget::Zoom {
                    vertical: 0.0,
                    horizontal: 0.0,
                },
                None,
                view,
                2_000.0,
            )
            .x,
            0.0
        );
        // Ordinary page jumps still centre horizontally.
        assert_eq!(
            jump_scroll_offset(zoomed_page, JumpTarget::Page, None, view, 2_000.0).x,
            750.0
        );
    }

    #[test]
    fn a_match_reveal_uses_the_page_centring_and_stays_in_the_document() {
        let page = Rect::from_min_size(egui::pos2(0.0, 0.0), vec2(1_000.0, 800.0));
        let near_left = Rect::from_min_size(egui::pos2(150.0, 300.0), vec2(20.0, 20.0));
        assert_eq!(
            jump_scroll_offset(
                page,
                JumpTarget::Search,
                Some(near_left),
                vec2(600.0, 500.0),
                1_200.0
            ),
            // (160 centre + 100 page centring - 35% of 600) by (310 - 35% of 500)
            vec2(50.0, 135.0)
        );
        let near_right = Rect::from_min_size(egui::pos2(950.0, 0.0), vec2(20.0, 20.0));
        assert_eq!(
            jump_scroll_offset(
                page,
                JumpTarget::Search,
                Some(near_right),
                vec2(600.0, 500.0),
                1_200.0
            )
            .x,
            600.0,
            "the scroll stops at the document's right edge"
        );
    }

    #[test]
    fn pdf_failure_and_loading_messages_are_literal_gettext_calls() {
        const SOURCE: &str = include_str!("pdf_preview.rs");
        let locale = crate::i18n::Locale::German;
        for message in [
            "This PDF could not be read.",
            "This PDF has no pages.",
            "This PDF has too many pages to preview.",
            "This PDF has an invalid page size.",
            "This PDF page could not be rendered.",
            "This PDF is no longer available.",
            "This PDF is too large to preview.",
            "This file is not a readable PDF.",
            "This PDF is too complex to preview.",
            "This PDF has a stream that expands too far.",
            "The PDF viewer could not be started.",
            "The PDF preview stopped unexpectedly.",
            "This PDF page is too large for this display.",
        ] {
            assert_eq!(
                translate_pdf_message(locale, message),
                crate::i18n::gettext(locale, message)
            );
            assert!(
                SOURCE.contains(&format!("gettext(locale, \"{message}\")")),
                "{message:?} must reach gettext as a literal"
            );
        }
        assert!(SOURCE.contains("gettext(locale, \"Rendering page…\")"));
    }

    #[test]
    fn keyboard_activation_on_focused_canvas_does_not_clear_selection() {
        let ctx = egui::Context::default();
        let rect = Rect::from_min_size(egui::pos2(0.0, 0.0), vec2(200.0, 200.0));
        let run_canvas = |events: Vec<egui::Event>, focus: bool| -> (bool, bool) {
            let input = egui::RawInput {
                screen_rect: Some(rect),
                events,
                ..Default::default()
            };
            let mut clicked = false;
            let mut primary = false;
            let mut output = ctx.run_ui(input, |ui| {
                let response =
                    ui.interact(rect, PreviewState::document_id(), Sense::click_and_drag());
                if focus {
                    ui.memory_mut(|memory| memory.request_focus(PreviewState::document_id()));
                }
                clicked = response.clicked();
                primary = primary_canvas_clicked(&response);
            });
            output.textures_delta.clear();
            (clicked, primary)
        };
        let _ = run_canvas(Vec::new(), true);

        for key in [egui::Key::Space, egui::Key::Enter] {
            let (clicked, primary) = run_canvas(
                vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                false,
            );
            assert!(clicked, "{key:?} activates the focused canvas");
            assert!(!primary, "{key:?} must not clear the text selection");
        }

        let pos = egui::pos2(40.0, 40.0);
        let (_, _) = run_canvas(
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            false,
        );
        let (_, primary) = run_canvas(
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            false,
        );
        assert!(primary, "primary mouse click clears the selection");
    }
}
