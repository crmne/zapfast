//! Floating `<Cmd+P>` Fuzzy Quick-Switcher palette.
//!
//! Draws over any view (including a hidden sidebar or open photo viewer) and
//! pushes [`Action`]s without mutating application state directly.

use std::ops::Range;

use egui::{
    Align, Align2, Color32, CornerRadius, Frame, Layout, Margin, Order, Rect, Sense, Stroke,
    UiBuilder, Vec2, pos2, vec2,
};

use crate::app::App;
use crate::i18n::gettext;
use crate::model::Action;
use crate::quick_switcher::{Candidate, MatchItem};
use crate::theme::{self, Icon, Palette};

use super::widgets;

/// Card width on desktop viewports; clamps cleanly on narrow windows.
const MAX_WIDTH: f32 = 520.0;
/// Outer horizontal margin kept around the card on narrow windows.
const EDGE_MARGIN: f32 = 16.0;
/// Corner radius of the floating palette card.
const CARD_RADIUS: u8 = 14;
/// Fixed height of each chat row inside the virtualized scroll area.
const ROW_HEIGHT: f32 = 54.0;
/// Circular chat avatar diameter inside each row.
const AVATAR_SIZE: f32 = 32.0;
/// Maximum number of full rows visible before scrolling.
const MAX_VISIBLE_ROWS: f32 = 8.25;

/// Floating layer id for the palette card.
pub(crate) fn area_id() -> egui::Id {
    egui::Id::unique("quick-switcher")
}

/// Backdrop layer id behind the palette card.
fn backdrop_id() -> egui::Id {
    egui::Id::unique("quick-switcher-backdrop")
}

/// Search field id inside the palette.
pub(crate) fn search_id() -> egui::Id {
    egui::Id::unique("quick-switcher-search")
}

/// Scroll area id for keyboard reveal offsets.
fn scroll_id() -> egui::Id {
    egui::Id::unique("quick-switcher-scroll")
}

/// Draws the floating Quick-Switcher when open.
pub fn show(app: &mut App, ctx: &egui::Context) {
    if !app.quick_switcher.open || app.app_lock.is_locked() || !app.is_linked() {
        return;
    }
    if app.quick_switcher.dirty {
        app.refresh_quick_switcher();
    }

    let palette = app.palette;
    let viewport = ctx.content_rect();
    let card_width = palette_width(viewport.width());
    let top_offset = (viewport.height() * 0.14).clamp(28.0, 116.0);

    // Subtle dim backdrop; clicking anywhere outside the card dismisses it.
    let dim = if palette.dark {
        Color32::from_black_alpha(120)
    } else {
        Color32::from_black_alpha(64)
    };
    egui::Area::new(backdrop_id())
        .order(Order::Foreground)
        .fixed_pos(viewport.min)
        .interactable(true)
        .show(ctx, |ui| {
            let (rect, response) = ui.allocate_exact_size(viewport.size(), Sense::click());
            ui.painter().rect_filled(rect, CornerRadius::ZERO, dim);
            if response.clicked() {
                app.actions.push(Action::CloseQuickSwitcher);
            }
        });

    let border_color = if palette.dark {
        Color32::from_white_alpha(26)
    } else {
        palette.outline
    };
    let card_frame = Frame::new()
        .fill(palette.overlay)
        .stroke(Stroke::new(1.0, border_color))
        .corner_radius(CornerRadius::same(CARD_RADIUS))
        .inner_margin(Margin::ZERO)
        .shadow(palette.modal_shadow());

    egui::Area::new(area_id())
        .order(Order::Foreground)
        .anchor(Align2::CENTER_TOP, vec2(0.0, top_offset))
        .interactable(true)
        .show(ctx, |ui| {
            if ui.is_sizing_pass() && ui.ctx().current_pass_index() == 0 {
                ui.ctx().request_discard("quick-switcher initial layout");
            }
            card_frame.show(ui, |ui| {
                ui.set_width(card_width);
                ui.spacing_mut().item_spacing = Vec2::ZERO;

                draw_search_bar(app, ui, &palette, card_width);
                paint_divider(ui, &palette, card_width);
                draw_results(
                    app,
                    ui,
                    &palette,
                    card_width,
                    viewport.height() - top_offset,
                );
                paint_divider(ui, &palette, card_width);
                draw_footer(app, ui, &palette, card_width);
            });
        });
}

/// Computes the clamped palette width for a viewport of `viewport_width` points.
pub(crate) fn palette_width(viewport_width: f32) -> f32 {
    MAX_WIDTH.min((viewport_width - EDGE_MARGIN * 2.0).max(240.0))
}

fn paint_divider(ui: &mut egui::Ui, palette: &Palette, width: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 1.0), Sense::hover());
    let color = if palette.dark {
        Color32::from_white_alpha(18)
    } else {
        palette.outline
    };
    ui.painter().rect_filled(rect, CornerRadius::ZERO, color);
}

fn draw_search_bar(app: &mut App, ui: &mut egui::Ui, palette: &Palette, width: f32) {
    let locale = app.locale;
    let bar_height = 52.0;
    let (rect, _) = ui.allocate_exact_size(vec2(width, bar_height), Sense::hover());

    // Left magnifier icon.
    let icon_rect =
        Rect::from_center_size(pos2(rect.left() + 26.0, rect.center().y), Vec2::splat(17.0));
    Icon::Search
        .image(palette.secondary, 17.0)
        .paint_at(ui, icon_rect);

    // Right keycap hint ("Esc" while typing, "⌘P" / "Ctrl+P" when empty).
    let hint_text = if !app.quick_switcher.query.is_empty() {
        "Esc".to_owned()
    } else if cfg!(target_os = "macos") {
        "⌘P".to_owned()
    } else {
        "Ctrl+P".to_owned()
    };
    let keycap_w = paint_keycap(
        ui,
        palette,
        pos2(rect.right() - 14.0, rect.center().y),
        &hint_text,
        Align::Max,
    );

    let mut field_right = rect.right() - 14.0 - keycap_w - 8.0;
    let has_query = !app.quick_switcher.query.is_empty();
    if has_query {
        let clear_center = pos2(field_right - 12.0, rect.center().y);
        let clear_rect = Rect::from_center_size(clear_center, Vec2::splat(22.0));
        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(clear_rect)
                .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
        );
        if theme::icon_button(
            &mut child,
            Icon::X,
            14.0,
            palette.secondary,
            palette.text,
            gettext(locale, "Clear").as_ref(),
        )
        .clicked()
        {
            app.quick_switcher.set_query(String::new());
            app.quick_switcher.focus_input = true;
        }
        field_right -= 28.0;
    }

    let field_left = rect.left() + 46.0;
    let field_height = 20.0;
    let field_rect = Rect::from_min_max(
        pos2(field_left, rect.center().y - field_height / 2.0 + 0.5),
        pos2(
            field_right.max(field_left + 40.0),
            rect.center().y + field_height / 2.0 + 0.5,
        ),
    );

    if app.quick_switcher.focus_input && !ui.is_sizing_pass() {
        ui.ctx()
            .memory_mut(|memory| memory.request_focus(search_id()));
        app.quick_switcher.focus_input = false;
    }

    let mut query = app.quick_switcher.query.clone();
    let placeholder = gettext(locale, "Jump to a chat…");
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(field_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let output = egui::TextEdit::singleline(&mut query)
        .id(search_id())
        .hint_text(
            egui::RichText::new(placeholder.as_ref())
                .color(palette.dim)
                .font(theme::regular(15.5)),
        )
        .font(theme::regular(15.5))
        .text_color(palette.text)
        .frame(Frame::NONE)
        .margin(Margin::ZERO)
        .desired_width(field_rect.width())
        .show(&mut child);

    let response = output.response;
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_label(placeholder.as_ref()));

    if query != app.quick_switcher.query {
        app.quick_switcher.set_query(query);
    }

    if !ui.is_sizing_pass()
        && std::mem::take(&mut app.quick_switcher.pending_confirm)
        && let Some(cand) = app.quick_switcher.selected_candidate()
    {
        app.actions.push(Action::QuickSwitch {
            account: cand.account.clone(),
            chat: cand.chat_id.clone(),
        });
    }
}

fn draw_results(
    app: &mut App,
    ui: &mut egui::Ui,
    palette: &Palette,
    width: f32,
    space_below_top: f32,
) {
    let locale = app.locale;
    let count = app.quick_switcher.results.len();

    if count == 0 {
        let (rect, _) = ui.allocate_exact_size(vec2(width, 136.0), Sense::hover());
        let icon_rect =
            Rect::from_center_size(pos2(rect.center().x, rect.top() + 44.0), Vec2::splat(24.0));
        Icon::Search
            .image(palette.dim.gamma_multiply(0.75), 24.0)
            .paint_at(ui, icon_rect);
        ui.painter().text(
            pos2(rect.center().x, rect.top() + 78.0),
            Align2::CENTER_CENTER,
            gettext(locale, "No matching chats"),
            theme::medium(14.0),
            palette.secondary,
        );
        ui.painter().text(
            pos2(rect.center().x, rect.top() + 100.0),
            Align2::CENTER_CENTER,
            gettext(locale, "Try a name, initials, or phone number."),
            theme::regular(12.5),
            palette.dim,
        );
        return;
    }

    let empty_query = app.quick_switcher.query.trim().is_empty();
    let header_height = if empty_query { 26.0 } else { 6.0 };
    if empty_query {
        let (rect, _) = ui.allocate_exact_size(vec2(width, header_height), Sense::hover());
        ui.painter().text(
            pos2(rect.left() + 16.0, rect.top() + 14.0),
            Align2::LEFT_CENTER,
            gettext(locale, "Recent & unread"),
            theme::semibold(11.5),
            palette.dim,
        );
    } else {
        ui.add_space(6.0);
    }

    // Reserve room for search bar (52), footer (30), dividers (2), bottom padding (24).
    let max_list_height = (space_below_top - 52.0 - header_height - 38.0 - 24.0)
        .clamp(ROW_HEIGHT * 2.0, ROW_HEIGHT * MAX_VISIBLE_ROWS);
    let content_height = count as f32 * ROW_HEIGHT + 6.0;
    let viewport_height = content_height.min(max_list_height);

    let selected = app.quick_switcher.selected.min(count.saturating_sub(1));
    let mut scroll = egui::ScrollArea::vertical()
        .id_salt(scroll_id())
        .max_height(viewport_height)
        .auto_shrink([false, true]);

    if app.quick_switcher.scroll_to_selected {
        let state_id = ui.make_persistent_id(scroll_id());
        let current = egui::scroll_area::State::load(ui.ctx(), state_id)
            .unwrap_or_default()
            .clamped_offset()
            .y;
        let offset = reveal_row_offset(current, viewport_height, selected, ROW_HEIGHT);
        scroll = scroll.vertical_scroll_offset(offset);
        app.quick_switcher.scroll_to_selected = false;
    }

    // Clone only the visible window of rows so we can borrow `app` for avatars.
    let mut chosen: Option<(crate::model::AccountId, crate::model::ChatId)> = None;
    let mut hovered_row: Option<usize> = None;

    scroll.show_rows(ui, ROW_HEIGHT, count, |ui, range| {
        let visible: Vec<(usize, MatchItem, Candidate)> = range
            .clone()
            .filter_map(|row_idx| {
                let item = app.quick_switcher.results.get(row_idx)?.clone();
                let cand = app
                    .quick_switcher
                    .candidates
                    .get(item.candidate_index)?
                    .clone();
                Some((row_idx, item, cand))
            })
            .collect();

        for (row_idx, item, cand) in visible {
            let is_selected = row_idx == selected;
            let picture = app.avatar_in(&cand.account, &cand.chat_id);
            let response = draw_row(
                ui,
                palette,
                locale,
                width,
                &cand,
                &item.title_highlights,
                picture.as_deref(),
                is_selected,
            );
            if response.clicked() {
                chosen = Some((cand.account.clone(), cand.chat_id.clone()));
            } else if response.hovered() && ui.input(|input| input.pointer.delta() != Vec2::ZERO) {
                hovered_row = Some(row_idx);
            }
        }
    });

    ui.add_space(6.0);

    if let Some(row_idx) = hovered_row {
        app.quick_switcher.selected = row_idx;
    }
    if let Some((account, chat)) = chosen {
        app.actions.push(Action::QuickSwitch { account, chat });
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_row(
    ui: &mut egui::Ui,
    palette: &Palette,
    locale: crate::i18n::Locale,
    width: f32,
    cand: &Candidate,
    highlights: &[Range<usize>],
    picture: Option<&std::path::Path>,
    selected: bool,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(width, ROW_HEIGHT), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, true, selected, &cand.title)
    });

    if ui.is_rect_visible(rect) {
        let card = rect.shrink2(vec2(8.0, 2.0));
        if selected {
            ui.painter()
                .rect_filled(card, CornerRadius::same(10), palette.surface_active);
            // Subtle accent indicator bar on the left edge of the selected row.
            let bar = Rect::from_min_size(
                pos2(card.left() + 2.0, card.top() + 10.0),
                vec2(3.0, (card.height() - 20.0).max(8.0)),
            );
            ui.painter()
                .rect_filled(bar, CornerRadius::same(2), palette.accent);
        } else if response.hovered() {
            ui.painter()
                .rect_filled(card, CornerRadius::same(10), palette.surface_hover);
        }

        // Left avatar (32 px).
        let avatar_rect = Rect::from_center_size(
            pos2(card.left() + 28.0, card.center().y),
            Vec2::splat(AVATAR_SIZE),
        );
        widgets::paint_avatar(
            ui,
            palette,
            avatar_rect,
            &cand.title,
            &cand.chat_id,
            picture,
        );

        let text_left = card.left() + 54.0;
        let right_edge = card.right() - 12.0;

        // Top-right relative timestamp.
        let unread = cand.looks_unread();
        let stamp_color = if unread && !cand.muted {
            palette.accent
        } else {
            palette.dim
        };
        let stamp = if cand.last_activity > 0 {
            crate::util::chat_stamp(locale, cand.last_activity)
        } else {
            String::new()
        };
        let stamp_galley = ui
            .painter()
            .layout_no_wrap(stamp, theme::regular(11.5), stamp_color);
        let title_y = card.top() + 8.0;
        if !stamp_galley.is_empty() {
            ui.painter().galley(
                pos2(right_edge - stamp_galley.size().x, title_y + 2.0),
                stamp_galley.clone(),
                stamp_color,
            );
        }

        // Bottom-right badges: return keycap on selected row, unread pill,
        // muted icon, pinned icon.
        let subtitle_y = card.top() + 28.0;
        let mut badge_right = right_edge;

        if selected {
            let w = paint_return_hint(ui, palette, pos2(badge_right, subtitle_y + 7.5));
            badge_right -= w + 6.0;
        }
        if unread {
            let half_w = if cand.unread >= 100 {
                16.0
            } else if cand.unread >= 10 {
                13.0
            } else {
                10.0
            };
            let w = widgets::unread_indicator(
                ui,
                palette,
                pos2(badge_right - half_w, subtitle_y + 7.5),
                cand.unread,
                cand.marked_unread,
                cand.muted,
            );
            badge_right -= w.max(half_w * 2.0) + 6.0;
        }
        if cand.muted {
            let icon_rect = Rect::from_center_size(
                pos2(badge_right - 7.0, subtitle_y + 7.5),
                Vec2::splat(13.5),
            );
            Icon::VolumeX
                .image(palette.dim, 13.5)
                .paint_at(ui, icon_rect);
            badge_right -= 18.0;
        }
        if cand.pinned {
            let icon_rect = Rect::from_center_size(
                pos2(badge_right - 7.0, subtitle_y + 7.5),
                Vec2::splat(13.0),
            );
            Icon::Pin.image(palette.dim, 13.0).paint_at(ui, icon_rect);
            badge_right -= 18.0;
        }

        // Optional inline pills on the title line (Archived, Account tag, Lock).
        let mut title_right = if stamp_galley.is_empty() {
            right_edge
        } else {
            right_edge - stamp_galley.size().x - 8.0
        };
        if let Some(account_label) = &cand.account_label {
            let pill_w = paint_tag_pill(
                ui,
                palette,
                pos2(title_right, title_y + 8.5),
                account_label,
                palette.secondary,
            );
            title_right -= pill_w + 6.0;
        }
        if cand.archived {
            let label = gettext(locale, "Archived");
            let pill_w = paint_tag_pill(
                ui,
                palette,
                pos2(title_right, title_y + 8.5),
                label.as_ref(),
                palette.dim,
            );
            title_right -= pill_w + 6.0;
        }
        if cand.locked {
            let lock_rect =
                Rect::from_center_size(pos2(title_right - 6.0, title_y + 8.5), Vec2::splat(12.0));
            Icon::Lock.image(palette.dim, 12.0).paint_at(ui, lock_rect);
            title_right -= 16.0;
        }

        // Chat title with bold + accent-tinted matched characters.
        let title_width = (title_right - text_left).max(24.0);
        let highlight_color = if palette.dark {
            palette.accent_hover
        } else {
            palette.accent
        };
        paint_highlighted_title(
            ui,
            pos2(text_left, title_y),
            title_width,
            &cand.title,
            highlights,
            if unread {
                theme::semibold(14.0)
            } else {
                theme::medium(14.0)
            },
            theme::bold(14.0),
            palette.text,
            highlight_color,
        );

        // Secondary snippet (draft, last message, phone number, or member count).
        let sub_width = (badge_right - text_left).max(24.0);
        if !cand.subtitle.is_empty() {
            if cand.is_draft {
                let prefix = format!("{} ", gettext(locale, "Draft:"));
                let prefix_line = widgets::line(
                    ui,
                    &prefix,
                    theme::medium(12.5),
                    palette.accent,
                    sub_width * 0.45,
                    1,
                );
                let pw = prefix_line.size().x;
                prefix_line.paint(ui, pos2(text_left, subtitle_y), palette.accent);
                let body = widgets::line(
                    ui,
                    &cand.subtitle,
                    theme::regular(12.5),
                    palette.dim,
                    (sub_width - pw).max(0.0),
                    1,
                );
                body.paint(ui, pos2(text_left + pw, subtitle_y), palette.dim);
            } else {
                let sub_color = if unread && !cand.muted {
                    palette.secondary
                } else {
                    palette.dim
                };
                let sub = widgets::line(
                    ui,
                    &cand.subtitle,
                    theme::regular(12.5),
                    sub_color,
                    sub_width,
                    1,
                );
                sub.paint(ui, pos2(text_left, subtitle_y), sub_color);
            }
        }
    }

    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn draw_footer(app: &App, ui: &mut egui::Ui, palette: &Palette, width: f32) {
    let locale = app.locale;
    let footer_h = 32.0;
    let (rect, _) = ui.allocate_exact_size(vec2(width, footer_h), Sense::hover());

    // Subtle tinted footer band with matching bottom corners.
    let footer_fill = if palette.dark {
        Color32::from_black_alpha(36)
    } else {
        palette.surface.gamma_multiply(0.65)
    };
    ui.painter().rect_filled(
        rect,
        CornerRadius {
            nw: 0,
            ne: 0,
            sw: CARD_RADIUS,
            se: CARD_RADIUS,
        },
        footer_fill,
    );

    let cy = rect.center().y;
    let mut x = rect.left() + 14.0;
    let nav_label = gettext(locale, "Navigate");
    let open_label = gettext(locale, "Open");
    let close_label = gettext(locale, "Close");

    let pairs = [
        ("↑↓", nav_label.as_ref()),
        ("↵", open_label.as_ref()),
        ("Esc", close_label.as_ref()),
    ];
    for (cap, desc) in pairs {
        let cw = paint_keycap(ui, palette, pos2(x, cy), cap, Align::Min);
        x += cw + 5.0;
        let galley =
            ui.painter()
                .layout_no_wrap(desc.to_owned(), theme::regular(11.5), palette.dim);
        let gw = galley.size().x;
        let gh = galley.size().y;
        ui.painter()
            .galley(pos2(x, cy - gh / 2.0), galley, palette.dim);
        x += gw + 12.0;
        if x > rect.right() - 90.0 {
            break;
        }
    }

    // Right side: match count while searching, or Ctrl+Tab keycap hint when empty.
    if !app.quick_switcher.query.trim().is_empty() {
        let n = app.quick_switcher.results.len();
        let right_text = if n == 1 {
            gettext(locale, "1 match").into_owned()
        } else {
            gettext(locale, "{count} matches").replace("{count}", &n.to_string())
        };
        let right_galley =
            ui.painter()
                .layout_no_wrap(right_text, theme::regular(11.5), palette.dim);
        if rect.right() - 14.0 - right_galley.size().x > x {
            ui.painter().galley(
                pos2(
                    rect.right() - 14.0 - right_galley.size().x,
                    cy - right_galley.size().y / 2.0,
                ),
                right_galley,
                palette.dim,
            );
        }
    } else {
        let recent_label = gettext(locale, "Recent");
        let recent_galley = ui.painter().layout_no_wrap(
            recent_label.into_owned(),
            theme::regular(11.5),
            palette.dim,
        );
        let cap = if cfg!(target_os = "macos") {
            "⌃Tab"
        } else {
            "Ctrl+Tab"
        };
        let label_left = rect.right() - 14.0 - recent_galley.size().x;
        let cap_right = label_left - 5.0;
        if cap_right - 46.0 > x {
            ui.painter().galley(
                pos2(label_left, cy - recent_galley.size().y / 2.0),
                recent_galley,
                palette.dim,
            );
            paint_keycap(ui, palette, pos2(cap_right, cy), cap, Align::Max);
        }
    }
}

/// Paints a subtle keyboard keycap badge aligned at `anchor` (`Min` = left edge,
/// `Max` = right edge) and returns its width.
fn paint_keycap(
    ui: &egui::Ui,
    palette: &Palette,
    anchor: egui::Pos2,
    text: &str,
    align: Align,
) -> f32 {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), theme::medium(10.5), palette.dim);
    let pad_x = 5.5;
    let w = (galley.size().x + pad_x * 2.0).max(18.0);
    let h = 18.0;
    let left = match align {
        Align::Max => anchor.x - w,
        Align::Center => anchor.x - w / 2.0,
        Align::Min => anchor.x,
    };
    let rect = Rect::from_min_size(pos2(left, anchor.y - h / 2.0), vec2(w, h));
    let fill = if palette.dark {
        Color32::from_white_alpha(14)
    } else {
        palette.surface
    };
    let stroke = if palette.dark {
        Color32::from_white_alpha(24)
    } else {
        palette.outline
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(5),
        fill,
        Stroke::new(1.0, stroke),
        egui::StrokeKind::Inside,
    );
    ui.painter().galley(
        pos2(
            rect.center().x - galley.size().x / 2.0,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        palette.dim,
    );
    w
}

/// Paints the subtle `↵` indicator on the right edge of the selected row.
fn paint_return_hint(ui: &egui::Ui, palette: &Palette, right_center: egui::Pos2) -> f32 {
    paint_keycap(ui, palette, right_center, "↵", Align::Max)
}

/// Paints a compact inline tag pill (e.g. "Archived" or multi-account label),
/// right-aligned at `right_center`, returning its width.
fn paint_tag_pill(
    ui: &egui::Ui,
    palette: &Palette,
    right_center: egui::Pos2,
    label: &str,
    text_color: Color32,
) -> f32 {
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), theme::medium(10.5), text_color);
    let max_text_w = 92.0_f32;
    let text_w = galley.size().x.min(max_text_w);
    let w = text_w + 10.0;
    let h = 17.0;
    let rect = Rect::from_min_size(
        pos2(right_center.x - w, right_center.y - h / 2.0),
        vec2(w, h),
    );
    let fill = if palette.dark {
        Color32::from_white_alpha(16)
    } else {
        palette.surface
    };
    ui.painter().rect_filled(rect, CornerRadius::same(5), fill);
    let painter = ui.painter().with_clip_rect(rect.shrink2(vec2(4.0, 0.0)));
    painter.galley(
        pos2(rect.left() + 5.0, rect.center().y - galley.size().y / 2.0),
        galley,
        text_color,
    );
    w
}

/// Expands byte highlight ranges onto extended grapheme cluster boundaries of
/// `text` and merges touching or overlapping ranges so emoji skin tones, ZWJ
/// sequences, and combining marks are never split across `emoji::append` calls.
fn align_highlights_to_graphemes(text: &str, highlights: &[Range<usize>]) -> Vec<Range<usize>> {
    use unicode_segmentation::UnicodeSegmentation;

    if text.is_empty() || highlights.is_empty() {
        return Vec::new();
    }
    let graphemes: Vec<Range<usize>> = text
        .grapheme_indices(true)
        .map(|(start, grapheme)| start..(start + grapheme.len()))
        .collect();
    if graphemes.is_empty() {
        return Vec::new();
    }

    let mut aligned: Vec<Range<usize>> = Vec::with_capacity(highlights.len());
    for range in highlights {
        if range.start >= range.end || range.end > text.len() {
            continue;
        }
        let first_idx = graphemes.partition_point(|g| g.end <= range.start);
        let end_idx = graphemes.partition_point(|g| g.start < range.end);
        if first_idx < end_idx {
            let start = graphemes[first_idx].start;
            let end = graphemes[end_idx - 1].end;
            aligned.push(start..end);
        }
    }
    if aligned.len() <= 1 {
        return aligned;
    }
    aligned.sort_unstable_by_key(|r| (r.start, r.end));
    let mut write = 0usize;
    for read in 1..aligned.len() {
        if aligned[read].start <= aligned[write].end {
            aligned[write].end = aligned[write].end.max(aligned[read].end);
        } else {
            write += 1;
            aligned[write] = aligned[read].clone();
        }
    }
    aligned.truncate(write + 1);
    aligned
}

/// Paints a single-line chat title with bold + accent-tinted highlight spans.
/// Safe on all UTF-8 inputs (multi-byte, emoji, combining marks, CJK, RTL).
#[allow(clippy::too_many_arguments)]
fn paint_highlighted_title(
    ui: &egui::Ui,
    pos: egui::Pos2,
    max_width: f32,
    title: &str,
    highlights: &[Range<usize>],
    normal_font: egui::FontId,
    bold_font: egui::FontId,
    normal_color: Color32,
    highlight_color: Color32,
) {
    let single = title.lines().next().unwrap_or_default();
    let aligned = align_highlights_to_graphemes(single, highlights);
    if aligned.is_empty() {
        let line = widgets::line(ui, single, normal_font, normal_color, max_width, 1);
        line.paint(ui, pos, normal_color);
        return;
    }

    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = max_width;
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('…');

    let normal_fmt = egui::TextFormat::simple(normal_font, normal_color);
    let bold_fmt = egui::TextFormat::simple(bold_font, highlight_color);
    let mut placements = Vec::new();
    let mut cursor = 0usize;

    for range in &aligned {
        let start = range.start;
        let end = range.end;
        if start < cursor
            || start >= end
            || end > single.len()
            || !single.is_char_boundary(start)
            || !single.is_char_boundary(end)
        {
            continue;
        }
        if start > cursor {
            crate::emoji::append(
                ui,
                &mut job,
                &mut placements,
                &single[cursor..start],
                &normal_fmt,
            );
        }
        crate::emoji::append(
            ui,
            &mut job,
            &mut placements,
            &single[start..end],
            &bold_fmt,
        );
        cursor = end;
    }
    if cursor < single.len() {
        crate::emoji::append(
            ui,
            &mut job,
            &mut placements,
            &single[cursor..],
            &normal_fmt,
        );
    }

    let galley = crate::bidi::layout_job(ui, job);
    let clip = Rect::from_min_size(pos, vec2(max_width, galley.size().y.max(20.0)));
    let painter = ui.painter().with_clip_rect(clip);
    painter.galley(pos, galley.clone(), normal_color);
    crate::emoji::paint(ui, &galley, pos, &placements);
}

/// Returns the smallest vertical scroll offset that keeps `row` fully visible.
fn reveal_row_offset(current: f32, viewport_height: f32, row: usize, row_height: f32) -> f32 {
    let top = row as f32 * row_height;
    let bottom = top + row_height;
    if top < current {
        top
    } else if bottom > current + viewport_height {
        (bottom - viewport_height).max(0.0)
    } else {
        current
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_viewport_clamps_palette_width_cleanly() {
        assert_eq!(palette_width(1200.0), 520.0);
        assert_eq!(palette_width(480.0), 448.0);
        assert_eq!(palette_width(360.0), 328.0);
        assert_eq!(palette_width(200.0), 240.0);
    }

    #[test]
    fn reveal_row_offset_keeps_selected_row_in_viewport() {
        assert_eq!(reveal_row_offset(0.0, 200.0, 0, 50.0), 0.0);
        assert_eq!(reveal_row_offset(0.0, 200.0, 3, 50.0), 0.0);
        assert_eq!(reveal_row_offset(0.0, 200.0, 4, 50.0), 50.0);
        assert_eq!(reveal_row_offset(200.0, 200.0, 1, 50.0), 50.0);
    }

    #[test]
    fn renders_narrow_and_unicode_rtl_emoji_titles_without_panicking() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        app.link = crate::backend::LinkStatus::Connected;
        app.chats = vec![
            crate::model::Chat::new("1@s.whatsapp.net".into(), "Café Zürich ☕️".into()),
            crate::model::Chat::new("2@s.whatsapp.net".into(), "مرحبا بالعالم".into()),
            crate::model::Chat::new("3@s.whatsapp.net".into(), "🚀 Rocket Team 👨‍👩‍👧‍👦".into()),
            crate::model::Chat::new("4@s.whatsapp.net".into(), "Locked Secret".into()),
        ];
        app.chats[3].locked = true;
        app.quick_switcher.open();
        app.refresh_quick_switcher();
        app.quick_switcher.set_query("cafe".into());

        // Locked chat must not be in candidates when locked folder is closed.
        assert_eq!(app.quick_switcher.candidates.len(), 3);
        assert_eq!(app.quick_switcher.results.len(), 1);

        let ctx = egui::Context::default();
        for width in [480.0_f32, 1200.0_f32] {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 720.0))),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                show(&mut app, ui.ctx());
            });
            output.textures_delta.clear();
        }
        // Test Arabic RTL + emoji query rendering too.
        app.quick_switcher.set_query("مرحبا".into());
        assert_eq!(app.quick_switcher.results.len(), 1);
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(480.0, 720.0))),
                ..Default::default()
            },
            |ui| {
                show(&mut app, ui.ctx());
            },
        );
        output.textures_delta.clear();
    }

    #[test]
    fn highlight_ranges_preserve_skin_tone_and_zwj_emoji_clusters() {
        let thumbs = "👍🏽 Team";
        let thumbs_match = crate::quick_switcher::fuzzy_match(thumbs, "👍").unwrap();
        let aligned = align_highlights_to_graphemes(thumbs, &thumbs_match.ranges);
        assert_eq!(aligned, vec![0.."👍🏽".len()]);
        assert_eq!(&thumbs[aligned[0].clone()], "👍🏽");

        let thumbs_and_t = crate::quick_switcher::fuzzy_match(thumbs, "👍 t").unwrap();
        let aligned_multi = align_highlights_to_graphemes(thumbs, &thumbs_and_t.ranges);
        let slices: Vec<&str> = aligned_multi.iter().map(|r| &thumbs[r.clone()]).collect();
        assert_eq!(slices, vec!["👍🏽", "T"]);

        let family = "👨‍👩‍👧‍👦 Family";
        let fam_first = crate::quick_switcher::fuzzy_match(family, "👨").unwrap();
        let aligned_first = align_highlights_to_graphemes(family, &fam_first.ranges);
        assert_eq!(aligned_first, vec![0.."👨‍👩‍👧‍👦".len()]);
        assert_eq!(&family[aligned_first[0].clone()], "👨‍👩‍👧‍👦");

        // Two code points matched inside the same ZWJ cluster merge into one span.
        let fam_two = crate::quick_switcher::fuzzy_match(family, "👨👧").unwrap();
        let aligned_two = align_highlights_to_graphemes(family, &fam_two.ranges);
        assert_eq!(aligned_two, vec![0.."👨‍👩‍👧‍👦".len()]);
        assert_eq!(&family[aligned_two[0].clone()], "👨‍👩‍👧‍👦");
    }
}
