//! The search pane beside the open chat: a query, an optional day, and the
//! chat's matching messages, newest first. It docks at the right when the
//! window has room for it and a readable conversation, and lies over the
//! conversation otherwise.

use std::ops::Range;

use egui::{
    Align, Align2, Frame, Key, Layout, Margin, Modifiers, Rect, Sense, Stroke, UiBuilder, Vec2,
};
use egui::{pos2, vec2};
use jiff::civil::Date;

use crate::app::App;
use crate::model::{Action, ChatKind, Message};
use crate::theme::{self, Icon, Palette};
use crate::util;
use crate::{bidi, emoji};

use super::focus::{Stop, TabStop};
use super::widgets;

const CELL: f32 = 30.0;
const MIN_WIDTH: f32 = 300.0;
const MAX_WIDTH: f32 = 520.0;
/// The narrowest conversation a docked pane leaves beside it. Below this the
/// pane lies over the conversation instead of squeezing it.
const CONVERSATION_MIN: f32 = 360.0;
/// The info panel always takes a column of its own outside the narrow
/// window mode, so it may be narrower than the search pane, and the
/// conversation beside it too.
pub(super) const INFO_MIN: f32 = 260.0;
pub(super) const INFO_CONVERSATION_MIN: f32 = 280.0;
const ROW_HEIGHT: f32 = 60.0;
/// Characters of context kept before a match deep in a long line.
const LEAD: usize = 18;

fn field_id() -> egui::Id {
    egui::Id::unique("chat-message-search")
}

/// Smooth Fluent ease-out tween: fast initial motion, ultra-smooth gentle deceleration.
#[inline]
pub(super) fn ease_out_cubic(t: f32) -> f32 {
    let p = 1.0 - t.clamp(0.0, 1.0);
    let p2 = p * p;
    1.0 - p2 * p2
}

/// Docks the pane when there is room, before the conversation is laid out.
/// Otherwise returns the conversation's rect for [`show_overlay`], drawn
/// after the conversation so it lies on top.
pub fn show(app: &mut App, ui: &mut egui::Ui) -> Option<Rect> {
    let anim_id = egui::Id::new("chat-search-pane-anim");
    let is_open = app.chat_search_visible();
    let t = if cfg!(test) {
        if is_open { 1.0 } else { 0.0 }
    } else {
        ui.ctx().animate_bool_with_time(anim_id, is_open, 0.24)
    };
    if !is_open && t <= 0.001 {
        return None;
    }
    let wanted = app.settings.search_pane_width;
    match dock(app, ui, "chat-search-pane", wanted, t, |app, ui| {
        search(app, ui, false)
    }) {
        Docking::Docked { width, wanted } => {
            // Only a drag moves the edge off the width asked for.
            if t >= 0.999 && (width - wanted).abs() > 1.0 {
                app.settings.search_pane_width = width;
                app.actions.push(Action::SettingsChanged);
            }
            None
        }
        Docking::Overlay(region) => Some(region),
    }
}

/// The pane over the right of a conversation too narrow to share.
pub fn show_overlay(app: &mut App, ctx: &egui::Context, region: Rect) {
    let anim_id = egui::Id::new("chat-search-pane-anim");
    let is_open = app.chat_search_visible();
    let t = if cfg!(test) {
        if is_open { 1.0 } else { 0.0 }
    } else {
        ctx.animate_bool_with_time(anim_id, is_open, 0.24)
    };
    if !is_open && t <= 0.001 {
        return;
    }
    let width = app.settings.search_pane_width.clamp(MIN_WIDTH, MAX_WIDTH);
    overlay(
        app,
        ctx,
        "chat-search-overlay",
        width,
        region,
        t,
        |app, ui| search(app, ui, true),
    );
}

/// Where [`dock`] put a pane: docked at the right, at the width it took
/// and the width it was asked for, or left for an overlay over `region`.
pub(super) enum Docking {
    Docked { width: f32, wanted: f32 },
    Overlay(Rect),
}

/// Docks a right-hand pane beside the conversation when the window has room
/// for both, drawing `contents` in it. The info panel shares this with the
/// search pane, so the two dock and float the same way.
pub(super) fn dock(
    app: &mut App,
    ui: &mut egui::Ui,
    id: &str,
    wanted: f32,
    anim_t: f32,
    contents: impl FnOnce(&mut App, &mut egui::Ui),
) -> Docking {
    let region = ui.available_rect_before_wrap();
    if region.width() < MIN_WIDTH + CONVERSATION_MIN {
        return Docking::Overlay(region);
    }
    docked(
        app,
        ui,
        id,
        wanted,
        MIN_WIDTH,
        CONVERSATION_MIN,
        anim_t,
        contents,
    )
}

/// Docks a right-hand pane whatever the room, narrowing the conversation
/// down to `conversation_min` and the pane down to `min`.
#[allow(clippy::too_many_arguments)]
pub(super) fn docked(
    app: &mut App,
    ui: &mut egui::Ui,
    id: &str,
    wanted: f32,
    min: f32,
    conversation_min: f32,
    anim_t: f32,
    contents: impl FnOnce(&mut App, &mut egui::Ui),
) -> Docking {
    let region = ui.available_rect_before_wrap();
    let palette = app.palette;
    let max = (region.width() - conversation_min).clamp(min, MAX_WIDTH);
    let wanted = wanted.clamp(min, max);
    let ease = ease_out_cubic(anim_t);
    let is_animating = anim_t < 0.999;
    let animated_width = (wanted * ease).max(1.0);
    let panel_id = egui::Id::unique(id);
    // egui would remember a width a narrow window squeezed; the saved width
    // is the reader's, so it comes back when the window widens again.
    ui.ctx()
        .data_mut(|data| data.remove::<egui::PanelState>(panel_id));
    let panel = egui::Panel::right(panel_id)
        .show_separator_line(false)
        .frame(Frame::new().fill(palette.panel).inner_margin(Margin::ZERO));
    let panel = if is_animating {
        panel.resizable(false).exact_size(animated_width)
    } else {
        panel
            .resizable(true)
            .default_size(wanted)
            .size_range(min..=max)
    };

    let response = panel.show(ui, |ui| {
        let panel_rect = ui.max_rect();
        ui.set_clip_rect(panel_rect);
        if is_animating {
            ui.ctx().request_repaint();
            let content_rect = Rect::from_min_size(
                pos2(panel_rect.left(), panel_rect.top()),
                vec2(wanted, panel_rect.height()),
            );
            let mut child_ui = ui.new_child(
                UiBuilder::new()
                    .max_rect(content_rect)
                    .layout(Layout::top_down(Align::Min)),
            );
            child_ui.set_clip_rect(panel_rect.intersect(ui.clip_rect()));
            contents(app, &mut child_ui);
        } else {
            contents(app, ui);
        }
    });

    let rect = response.response.rect;
    if ease > 0.01 {
        ui.painter().vline(
            rect.left(),
            rect.y_range(),
            Stroke::new(1.0, palette.outline.gamma_multiply(ease)),
        );
    }
    Docking::Docked {
        width: rect.width(),
        wanted,
    }
}

/// A pane over the right of a conversation too narrow to share.
pub(super) fn overlay(
    app: &mut App,
    ctx: &egui::Context,
    id: &str,
    width: f32,
    region: Rect,
    anim_t: f32,
    contents: impl FnOnce(&mut App, &mut egui::Ui),
) {
    let palette = app.palette;
    let ease = ease_out_cubic(anim_t);
    let is_animating = anim_t < 0.999;
    let width = width.max(MIN_WIDTH).min(region.width());
    let current_width = (width * ease).max(1.0);
    let rect = Rect::from_min_max(
        pos2(region.right() - current_width, region.top()),
        region.max,
    );
    // Above the conversation's header too, which a vibrant window draws on
    // a layer of its own over the messages, so the header keeps its glass.
    egui::Area::new(egui::Id::unique(id))
        .order(egui::Order::Foreground)
        .fixed_pos(rect.min)
        .constrain(false)
        .show(ctx, |ui| {
            ui.set_clip_rect(rect.expand2(vec2(24.0, 0.0)));
            Frame::new()
                .fill(palette.panel)
                .shadow(egui::epaint::Shadow {
                    offset: [-4, 0],
                    blur: 16,
                    spread: 0,
                    color: palette.shadow.gamma_multiply(ease),
                })
                .show(ui, |ui| {
                    ui.set_min_size(rect.size());
                    ui.set_max_size(rect.size());
                    if is_animating {
                        ui.ctx().request_repaint();
                        let content_rect =
                            Rect::from_min_size(rect.min, vec2(width, rect.height()));
                        let mut child_ui = ui.new_child(
                            UiBuilder::new()
                                .max_rect(content_rect)
                                .layout(Layout::top_down(Align::Min)),
                        );
                        child_ui.set_clip_rect(rect.intersect(ui.clip_rect()));
                        contents(app, &mut child_ui);
                    } else {
                        contents(app, ui);
                    }
                });
            if ease > 0.01 {
                ui.painter().vline(
                    rect.left(),
                    rect.y_range(),
                    Stroke::new(1.0, palette.outline.gamma_multiply(ease)),
                );
            }
        });
}

/// What a pane's header row needs beside the caption buttons ZapFast draws:
/// its close button and title.
const HEADER_MIN_CONTENT: f32 = 240.0;

/// The top of a pane's header, inside its frame of `margin`: at the window's
/// top-right corner it drags the window and keeps clear of the caption
/// buttons ZapFast draws, moving the header's row under them when the pane
/// is too narrow to share it. Call it before the row, which leaves the
/// returned room at its left (a narrow window's page over the chat reaches
/// both corners).
pub(super) fn caption_header(ui: &mut egui::Ui, margin: Vec2) -> super::CaptionRoom {
    let rect = ui.max_rect();
    let room = super::caption_room(ui.ctx(), rect, HEADER_MIN_CONTENT);
    let top = Rect::from_min_max(
        rect.min - margin,
        pos2(
            rect.right() + margin.x,
            rect.top() + room.top + 32.0 + margin.y,
        ),
    );
    super::caption_drag(ui, top);
    ui.add_space(room.top);
    room
}

/// The pane's contents. Over a narrow conversation (`overlay`) a picked
/// result folds the pane away, so the message it jumps to can be seen;
/// the search comes back as it was with the header's Search.
fn search(app: &mut App, ui: &mut egui::Ui, overlay: bool) {
    let palette = app.palette;
    let (scroll_to, mut picked) = keyboard(app, ui);
    let mut calendar_button = Rect::NOTHING;
    Frame::new()
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, |ui| {
            let room = caption_header(ui, vec2(14.0, 10.0));
            ui.horizontal(|ui| {
                ui.set_min_height(32.0);
                ui.add_space(room.left);
                let close = crate::i18n::gettext(app.locale, "Close search");
                if theme::icon_button(ui, Icon::X, 18.0, palette.secondary, palette.text, &close)
                    .tab_stop(Stop::ChatSearchClose)
                    .clicked()
                {
                    app.actions.push(Action::CloseChatSearch);
                }
                ui.add_space(6.0);
                theme::text(
                    ui,
                    crate::i18n::gettext(app.locale, "Search messages"),
                    theme::semibold(16.0),
                    palette.text,
                );
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.set_min_height(36.0);
                let calendar = theme::icon_button(
                    ui,
                    Icon::Calendar,
                    18.0,
                    if app.chat_search_day.is_some() || app.chat_search_calendar {
                        palette.accent
                    } else {
                        palette.secondary
                    },
                    palette.text,
                    &crate::i18n::gettext(app.locale, "Filter by date"),
                )
                .tab_stop(Stop::ChatSearchDate);
                calendar_button = calendar.rect;
                if calendar.clicked() {
                    app.chat_search_calendar = !app.chat_search_calendar;
                    if app.chat_search_calendar {
                        app.chat_search_month = app.chat_search_day.unwrap_or_else(util::today);
                    }
                }
                ui.add_space(6.0);
                let width = ui.available_width();
                let mut text = app.chat_search.clone();
                let response = widgets::search_field(
                    ui,
                    &palette,
                    field_id(),
                    &mut text,
                    &crate::i18n::gettext(app.locale, "Search"),
                    width,
                )
                .tab_stop(Stop::ChatSearchField);
                if text != app.chat_search {
                    app.actions.push(Action::ChatSearch(text));
                }
                if app.focus_chat_search {
                    app.focus_chat_search = false;
                    response.request_focus();
                }
            });
            if let Some(day) = app.chat_search_day {
                ui.add_space(8.0);
                day_chip(app, ui, &palette, day);
            }
        });
    if app.chat_search_calendar {
        calendar_popup(app, ui, &palette, calendar_button);
    }
    ui.painter().hline(
        ui.max_rect().x_range(),
        ui.cursor().top(),
        Stroke::new(1.0, palette.outline),
    );
    if app.chat_search.trim().is_empty() && app.chat_search_day.is_none() {
        ui.add_space(24.0);
        ui.vertical_centered(|ui| {
            // The whole sentence is translated, with the chat's name filled
            // in: word order differs between languages.
            let title = app
                .current_chat()
                .map(|chat| app.chat_title(chat))
                .unwrap_or_default();
            let hint =
                crate::i18n::gettext(app.locale, "Search messages with {}").replace("{}", &title);
            let line = widgets::line(
                ui,
                &hint,
                theme::regular(13.5),
                palette.dim,
                ui.available_width() - 28.0,
                2,
            );
            let (rect, _) = ui.allocate_exact_size(line.size(), Sense::hover());
            line.paint(ui, rect.min, palette.dim);
        });
        return;
    }
    if app.chat_search_hits.is_empty() {
        if app.chat_search_pending {
            ui.add_space(32.0);
            ui.vertical_centered(|ui| theme::spinner(ui, 22.0, palette.secondary));
        } else {
            widgets::empty_state(
                ui,
                &palette,
                Icon::Search,
                &crate::i18n::gettext(app.locale, "No messages found"),
                &crate::i18n::gettext(app.locale, "Try another word or pick a different day."),
            );
        }
        return;
    }
    // Taken for the frame rather than cloned: the rows only push actions.
    let hits = std::mem::take(&mut app.chat_search_hits);
    let query = app.chat_search.trim().to_owned();
    egui::ScrollArea::vertical()
        .id_salt("chat-search-hits")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (index, hit) in hits.iter().enumerate() {
                let selected = app.chat_search_selected == Some(index);
                if hit_row(app, ui, hit, &query, selected, scroll_to == Some(index)) {
                    app.chat_search_selected = Some(index);
                    picked = true;
                }
            }
            if app.chat_search_truncated {
                // The list is capped, so say so rather than dropping the rest
                // without a word.
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.add_space(14.0);
                    let notice = crate::i18n::gettext(
                        app.locale,
                        "Only the newest {} matches are listed. Narrow the search or pick a day.",
                    )
                    .replace("{}", &hits.len().to_string());
                    let line = widgets::line(
                        ui,
                        &notice,
                        theme::regular(12.0),
                        palette.dim,
                        ui.available_width() - 14.0,
                        3,
                    );
                    let (rect, _) = ui.allocate_exact_size(line.size(), Sense::hover());
                    line.paint(ui, rect.min, palette.dim);
                });
            }
            ui.add_space(8.0);
        });
    app.chat_search_hits = hits;
    if picked && overlay {
        // Folded, not closed: the query, day and results wait for the
        // header's Search or Ctrl+F.
        app.chat_search_open = false;
        app.chat_search_calendar = false;
    }
}

/// Walks the results from the search field: the arrows move through them
/// and Enter opens the one reached, or the newest. Returns the row to bring
/// into view, and whether one was opened.
fn keyboard(app: &mut App, ui: &egui::Ui) -> (Option<usize>, bool) {
    let focused = ui.memory(|memory| memory.has_focus(field_id()));
    if !focused || app.chat_search_calendar {
        return (None, false);
    }
    // Taken before the field sees them: a single-line field would give up
    // its focus on Enter.
    let (down, up, enter) = ui.input_mut(|input| {
        (
            input.consume_key(Modifiers::NONE, Key::ArrowDown),
            input.consume_key(Modifiers::NONE, Key::ArrowUp),
            input.consume_key(Modifiers::NONE, Key::Enter),
        )
    });
    let count = app.chat_search_hits.len();
    if count == 0 {
        return (None, false);
    }
    let before = app.chat_search_selected;
    let mut selected = before;
    if down {
        selected = Some(selected.map_or(0, |index| (index + 1).min(count - 1)));
    }
    if up {
        selected = selected.map(|index| index.saturating_sub(1));
    }
    if enter {
        let index = selected.unwrap_or(0).min(count - 1);
        selected = Some(index);
        let hit = &app.chat_search_hits[index];
        app.actions.push(Action::OpenMessage {
            chat: hit.chat.clone(),
            message: hit.id.clone(),
        });
    }
    app.chat_search_selected = selected;
    (selected.filter(|_| selected != before), enter)
}

/// The picked day: clicking it opens the calendar on it, and the cross
/// beside it clears it.
fn day_chip(app: &mut App, ui: &mut egui::Ui, palette: &Palette, day: Date) {
    ui.horizontal(|ui| {
        let label = util::short_date(app.locale, day);
        let chip = widgets::filter_chip(ui, palette, &label, 0, true);
        let change = crate::i18n::gettext(app.locale, "Filter by date");
        chip.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                true,
                format!("{change}: {}", util::long_date(app.locale, day)),
            )
        });
        if chip
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
        {
            app.chat_search_month = day;
            app.chat_search_calendar = true;
        }
        let clear = crate::i18n::gettext(app.locale, "Clear the day filter");
        if theme::icon_button(ui, Icon::X, 14.0, palette.secondary, palette.text, &clear)
            .tab_stop(Stop::ChatSearchDay)
            .clicked()
        {
            app.actions.push(Action::SetChatSearchDay(None));
        }
    });
}

/// The day filter floats under its icon and closes on a click elsewhere.
fn calendar_popup(app: &mut App, ui: &egui::Ui, palette: &Palette, button: Rect) {
    let id = egui::Id::unique("chat-search-calendar");
    let width = CELL * 7.0 + 24.0;
    let screen = ui.ctx().content_rect();
    let x = button
        .left()
        .min(screen.right() - width - 8.0)
        .max(screen.left() + 8.0);
    let area = egui::Area::new(id)
        .order(egui::Order::Foreground)
        .fixed_pos(pos2(x, button.bottom() + 4.0))
        .show(ui.ctx(), |ui| {
            widgets::menu_frame(palette)
                .fill(palette.surface)
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    ui.set_width(CELL * 7.0);
                    month_header(app, ui, palette);
                    ui.add_space(6.0);
                    month_grid(app, ui, palette);
                });
        });
    let popup = area.response.rect;
    let clicked_outside = ui.ctx().input(|input| {
        input.pointer.button_clicked(egui::PointerButton::Primary)
            && input
                .pointer
                .interact_pos()
                .or(input.pointer.latest_pos())
                .is_some_and(|pos| !popup.contains(pos) && !button.contains(pos))
    });
    if clicked_outside {
        app.chat_search_calendar = false;
    }
}

fn month_header(app: &mut App, ui: &mut egui::Ui, palette: &Palette) {
    let month = app.chat_search_month;
    let current = util::today();
    let latest = (month.year(), month.month()) >= (current.year(), current.month());
    ui.horizontal(|ui| {
        theme::text(
            ui,
            util::month_heading(app.locale, month),
            theme::medium(14.5),
            palette.text,
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            // Nothing has been said in a month still to come.
            if !latest
                && theme::icon_button(
                    ui,
                    Icon::ChevronRight,
                    16.0,
                    palette.secondary,
                    palette.text,
                    &crate::i18n::gettext(app.locale, "Next month"),
                )
                .clicked()
            {
                app.chat_search_month = month_step(month, 1);
            }
            if theme::icon_button(
                ui,
                Icon::ChevronLeft,
                16.0,
                palette.secondary,
                palette.text,
                &crate::i18n::gettext(app.locale, "Previous month"),
            )
            .clicked()
            {
                app.chat_search_month = month_step(month, -1);
            }
        });
    });
}

fn month_grid(app: &mut App, ui: &mut egui::Ui, palette: &Palette) {
    let month = app.chat_search_month;
    let today = util::today();
    let block = CELL * 7.0;
    let head = 18.0;
    let height = head + 4.0 + CELL * 6.0;
    let (rect, _) = ui.allocate_exact_size(vec2(block, height), Sense::hover());
    let left = rect.left();
    let top = rect.top() + head + 4.0;
    for (offset, name) in util::weekday_headings(app.locale).iter().enumerate() {
        ui.painter().text(
            pos2(
                left + CELL * offset as f32 + CELL / 2.0,
                rect.top() + head / 2.0,
            ),
            Align2::CENTER_CENTER,
            name,
            theme::regular(11.0),
            palette.dim,
        );
    }
    let first = month.first_of_month();
    let lead = usize::try_from(first.weekday().to_monday_zero_offset()).unwrap_or(0);
    for day in 1..=first.days_in_month() {
        let Ok(date) = Date::new(month.year(), month.month(), day) else {
            continue;
        };
        let index = lead + usize::try_from(day - 1).unwrap_or(0);
        let cell = Rect::from_center_size(
            pos2(
                left + CELL * (index % 7) as f32 + CELL / 2.0,
                top + CELL * (index / 7) as f32 + CELL / 2.0,
            ),
            Vec2::splat(CELL),
        );
        let future = date > today;
        let response = ui.interact(
            cell,
            egui::Id::unique(("chat-search-day", month.year(), month.month(), day)),
            if future {
                Sense::hover()
            } else {
                Sense::click()
            },
        );
        let selected = app.chat_search_day == Some(date);
        // Reachable and announced like every other button: the keyboard walks
        // to each day and a screen reader reads the date it picks.
        theme::reveal_focus(&response);
        theme::focus_outline(ui, response.id, cell.shrink(1.0), CELL / 2.0);
        let label = util::long_date(app.locale, date);
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, !future, selected, &label)
        });
        let radius = CELL / 2.0 - 1.0;
        if selected {
            ui.painter()
                .circle_filled(cell.center(), radius, palette.accent);
        } else if response.hovered() && !future {
            ui.painter()
                .circle_filled(cell.center(), radius, palette.surface_hover);
        } else if date == today {
            ui.painter().circle_stroke(
                cell.center(),
                radius,
                Stroke::new(1.0, palette.surface_active),
            );
        }
        let colour = if selected {
            palette.on_accent
        } else if future {
            palette.dim
        } else {
            palette.text
        };
        ui.painter().text(
            cell.center(),
            Align2::CENTER_CENTER,
            day.to_string(),
            theme::regular(13.0),
            colour,
        );
        if response.clicked() {
            // A second click on the picked day clears it.
            let next = if selected { None } else { Some(date) };
            app.actions.push(Action::SetChatSearchDay(next));
        }
        if !future {
            response.on_hover_cursor(egui::CursorIcon::PointingHand);
        }
    }
}

fn month_step(month: Date, direction: i32) -> Date {
    let (year, number) = if direction < 0 {
        if month.month() == 1 {
            (month.year() - 1, 12)
        } else {
            (month.year(), month.month() - 1)
        }
    } else if month.month() == 12 {
        (month.year() + 1, 1)
    } else {
        (month.year(), month.month() + 1)
    };
    Date::new(year, number, 1).unwrap_or(month)
}

/// Where a search result's row keeps its widget id, by its message, for
/// scripted demos.
#[cfg(any(test, feature = "demo"))]
pub(crate) fn hit_row_id(message: &str) -> egui::Id {
    egui::Id::unique(("chat-search-hit", message))
}

/// One result: when it was said, and the line that matched, with who said
/// it in a group. Returns whether it was clicked.
fn hit_row(
    app: &mut App,
    ui: &mut egui::Ui,
    hit: &Message,
    query: &str,
    selected: bool,
    scroll_to: bool,
) -> bool {
    let palette = app.palette;
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::click());
    #[cfg(any(test, feature = "demo"))]
    ui.ctx()
        .data_mut(|data| data.insert_temp(hit_row_id(&hit.id), response.id));
    if scroll_to {
        response.scroll_to_me(None);
    }
    theme::reveal_focus(&response);
    theme::focus_outline(ui, response.id, rect.shrink(2.0), 6.0);
    let stamp = util::chat_stamp(app.locale, hit.timestamp);
    // The preview comes from the line the query matched: the archive searches
    // the whole text, so a hit on a later line would otherwise preview a first
    // line the query is nowhere in.
    let line = hit
        .text_matching(query)
        .unwrap_or_else(|| hit.summary_in(app.locale));
    let line = app.preview_line(&line, hit);
    let (snippet, found) = snippet(&line, query);
    let who = if hit.from_me {
        None
    } else if ChatKind::from_id(&hit.chat) == ChatKind::Group {
        let sender = app.display_name_or(&hit.sender, hit.sender_name.as_deref());
        Some(
            sender
                .split_whitespace()
                .next()
                .unwrap_or(&sender)
                .to_owned(),
        )
    } else {
        None
    };
    response.widget_info(|| {
        let text = match &who {
            Some(who) => format!("{stamp}, {who}: {line}"),
            None => format!("{stamp}, {line}"),
        };
        egui::WidgetInfo::selected(egui::Role::Button, true, selected, text)
    });
    if ui.is_rect_visible(rect) {
        // Highlighted like a chat-list row; the cards keep hits apart, so
        // no rule runs between them.
        if selected {
            super::widgets::row_highlight(ui, &palette, rect, palette.surface_active);
        } else if response.hovered() {
            super::widgets::row_highlight(ui, &palette, rect, palette.surface_hover);
        }
        let left = rect.left() + 16.0;
        let right = rect.right() - 16.0;
        ui.painter().text(
            pos2(left, rect.top() + 10.0),
            Align2::LEFT_TOP,
            &stamp,
            theme::regular(11.5),
            palette.dim,
        );
        let line_y = rect.top() + 30.0;
        let mut x = left;
        if hit.from_me {
            let ticks = Rect::from_center_size(pos2(x + 8.0, line_y + 9.0), Vec2::splat(16.0));
            widgets::ticks(ui, &palette, ticks, hit.status);
            x += 20.0;
        } else if let Some(who) = &who {
            let name = widgets::line(
                ui,
                &format!("{who}: "),
                theme::regular(13.5),
                palette.dim,
                (right - x) * 0.5,
                1,
            );
            name.paint(ui, pos2(x, line_y), palette.dim);
            x += name.size().x;
        }
        paint_snippet(
            ui,
            pos2(x, line_y),
            (right - x).max(0.0),
            &snippet,
            found,
            &palette,
        );
    }
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if response.clicked() {
        app.actions.push(Action::OpenMessage {
            chat: hit.chat.clone(),
            message: hit.id.clone(),
        });
        return true;
    }
    false
}

/// The part of `line` a one-line preview shows, and where `query` sits in
/// it. A match deep in a long line keeps a little context before it behind
/// an ellipsis, so it is not cut off at the end.
fn snippet(line: &str, query: &str) -> (String, Option<Range<usize>>) {
    let Some(found) = find_ignoring_case(line, query) else {
        return (line.to_owned(), None);
    };
    let before = line[..found.start].chars().count();
    if before <= LEAD {
        return (line.to_owned(), Some(found));
    }
    // Start at a word within the lead when there is one.
    let skip = before - LEAD;
    let mut start = line
        .char_indices()
        .nth(skip)
        .map_or(found.start, |(index, _)| index);
    if let Some(space) = line[start..found.start].find(char::is_whitespace) {
        start += space;
    }
    let kept = line[start..].trim_start();
    let start = line.len() - kept.len();
    let ellipsis = '…'.len_utf8();
    let found = found.start - start + ellipsis..found.end - start + ellipsis;
    (format!("…{kept}"), Some(found))
}

/// Where `needle` first appears in `text`, compared in lower case, as a
/// byte range of `text`. Lowercasing can change a letter's length, so the
/// comparison walks `text` instead of searching a lowercased copy. ß
/// compares as ss, as in `util::search_key`, so "WEISS" finds "Weiß".
fn find_ignoring_case(text: &str, needle: &str) -> Option<Range<usize>> {
    let needle = needle.trim().to_lowercase().replace('ß', "ss");
    if needle.is_empty() {
        return None;
    }
    for (start, first) in text.char_indices() {
        // A match can also begin on the second s of a ß: "se" in "Straße".
        let skips = if first.to_lowercase().any(|lower| lower == 'ß') {
            2
        } else {
            1
        };
        for skip in 0..skips {
            let mut lowered = String::new();
            for (offset, letter) in text[start..].char_indices() {
                for lower in letter.to_lowercase() {
                    if lower == 'ß' {
                        lowered.push_str("ss");
                    } else {
                        lowered.push(lower);
                    }
                }
                if offset == 0 {
                    lowered.drain(..skip);
                }
                // One letter can fold to two, so "weis" ends inside the ß of "Weiß".
                if lowered.starts_with(&needle) {
                    return Some(start..start + offset + letter.len_utf8());
                }
                if !needle.starts_with(&lowered) {
                    break;
                }
            }
        }
    }
    None
}

/// One line of preview with the match in bold, colour emoji, and
/// right-to-left runs in reading order.
fn paint_snippet(
    ui: &egui::Ui,
    pos: egui::Pos2,
    width: f32,
    text: &str,
    found: Option<Range<usize>>,
    palette: &Palette,
) {
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = width;
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('…');
    let plain = egui::TextFormat::simple(theme::regular(13.5), palette.secondary);
    let strong = egui::TextFormat::simple(theme::semibold(13.5), palette.text);
    let mut placements = Vec::new();
    match found {
        Some(found) => {
            for (part, format) in [
                (&text[..found.start], &plain),
                (&text[found.clone()], &strong),
                (&text[found.end..], &plain),
            ] {
                if !part.is_empty() {
                    emoji::append(ui, &mut job, &mut placements, part, format);
                }
            }
        }
        None => {
            emoji::append(ui, &mut job, &mut placements, text, &plain);
        }
    }
    let galley = bidi::layout_job(ui, job);
    ui.painter().galley(pos, galley.clone(), palette.secondary);
    emoji::paint(ui, &galley, pos, &placements);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn months_step_across_the_year_boundary() {
        let december = Date::new(2026, 12, 1).expect("a date");
        assert_eq!(month_step(december, 1).month(), 1);
        assert_eq!(month_step(december, 1).year(), 2027);
        let january = Date::new(2026, 1, 1).expect("a date");
        assert_eq!(month_step(january, -1).month(), 12);
        assert_eq!(month_step(january, -1).year(), 2025);
    }

    #[test]
    fn a_match_is_found_whatever_its_case_and_letters() {
        assert_eq!(find_ignoring_case("The Engine room", "engine"), Some(4..10));
        assert_eq!(find_ignoring_case("ÜBER alles", "über"), Some(0..5));
        assert_eq!(find_ignoring_case("Herr Weiß", "WEISS"), Some(5..10));
        assert_eq!(find_ignoring_case("Weiß", "weis"), Some(0..5));
        assert_eq!(find_ignoring_case("Straße", "se"), Some(4..7));
        assert_eq!(find_ignoring_case("STRASSE", "straße"), Some(0..7));
        // "İ" lowercases to two characters; the range still covers the
        // original letter.
        assert_eq!(find_ignoring_case("İstanbul", "i\u{307}s"), Some(0..3));
        assert_eq!(find_ignoring_case("مرحبا بالعالم", "بالعالم"), Some(11..25));
        assert_eq!(find_ignoring_case("nothing here", "engine"), None);
        assert_eq!(find_ignoring_case("anything", "  "), None);
    }

    #[test]
    fn a_match_deep_in_a_long_line_keeps_a_little_context() {
        let line = "We talked for a very long time about everything before the engine failed";
        let (shown, found) = snippet(line, "engine");
        let found = found.expect("a match");
        assert!(shown.starts_with('…'), "{shown}");
        assert_eq!(&shown[found.clone()], "engine");
        let lead = shown[..found.start].chars().count();
        assert!(lead <= LEAD + 1, "{lead} characters before the match");
        assert_eq!(shown, "…before the engine failed", "from a word");
        // A match near the start shows the line as it is.
        assert_eq!(
            snippet("The engine failed", "engine"),
            ("The engine failed".to_owned(), Some(4..10))
        );
        // Emoji and right-to-left text keep their characters whole.
        let (shown, found) = snippet("🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉 party 🎉", "party");
        assert_eq!(&shown[found.expect("a match")], "party");
        let (shown, found) = snippet("שלום לכולם, היום נדבר הרבה מאוד על המנוע החדש", "המנוע");
        assert_eq!(&shown[found.expect("a match")], "המנוע");
    }
}
