//! WhatsApp Communities tab, overview pane, header switcher popup, and info card.

use egui::{
    Align, Color32, CornerRadius, Frame, Layout, Margin, Rect, Sense, Stroke, Vec2, pos2, vec2,
};

use crate::app::App;
use crate::bidi::{PainterExt as _, ResponseExt as _};
use crate::i18n::{Locale, gettext, ngettext};
use crate::model::{Action, Chat, CommunityInfo, CommunitySubgroup};
use crate::theme::{self, Icon, Palette};

use super::chats::row_layout;
use super::focus::{Stop, TabStop};
use super::widgets;

fn groups_count_label(locale: Locale, count: usize) -> String {
    ngettext(
        locale,
        "{} group",
        "{} groups",
        u32::try_from(count).unwrap_or(u32::MAX),
    )
    .replace("{}", &count.to_string())
}

fn members_count_label(locale: Locale, count: usize) -> String {
    ngettext(
        locale,
        "{} member",
        "{} members",
        u32::try_from(count).unwrap_or(u32::MAX),
    )
    .replace("{}", &count.to_string())
}

/// Accent tint for Announcements badges (emerald/teal).
pub const ANNOUNCEMENTS_COLOR: Color32 = Color32::from_rgb(20, 184, 166);
/// Accent tint for Community badges on chat cards (cyan-indigo).
pub const COMMUNITY_COLOR: Color32 = Color32::from_rgb(56, 189, 248);

/// Whether `id` belongs to a locked chat that must stay hidden outside the locked folder.
fn is_locked(app: &App, id: &str) -> bool {
    app.chat(id).is_some_and(|chat| chat.locked)
}

/// Returns the chat for `id` only when it is not locked.
fn visible_chat<'a>(app: &'a App, id: &str) -> Option<&'a Chat> {
    app.chat(id).filter(|chat| !chat.locked)
}

/// A subgroup counts as joined only while its chat exists, is not locked, and has not been left.
/// Does not use `can_send`, since read-only joined Announcements groups still count as joined.
fn is_joined(app: &App, id: &str) -> bool {
    visible_chat(app, id).is_some_and(|chat| !chat.left)
}

/// Returns the non-locked subgroups of `community` visible to the current user.
/// Hidden subgroups are shown only when the user is a current member.
fn visible_subgroups<'a>(app: &App, community: &'a CommunityInfo) -> Vec<&'a CommunitySubgroup> {
    community
        .subgroups
        .iter()
        .filter(|sg| !is_locked(app, &sg.id) && (!sg.is_hidden_group || is_joined(app, &sg.id)))
        .collect()
}

/// Returns the community's Announcements subgroup when it is not locked.
fn visible_announcements<'a>(
    app: &App,
    community: &'a CommunityInfo,
) -> Option<&'a CommunitySubgroup> {
    community
        .announcements()
        .filter(|sg| !is_locked(app, &sg.id))
}

/// Returns the community or Announcements badge to display on a chat card, if any.
pub fn chat_badge(app: &App, chat: &Chat) -> Option<(String, Color32)> {
    if !chat.is_group() {
        return None;
    }
    if app.is_community_announcements(chat) {
        Some((
            gettext(app.locale, "Announcements").into_owned(),
            ANNOUNCEMENTS_COLOR,
        ))
    } else {
        app.community_of_chat(chat)
            .map(|community| (community.name.clone(), COMMUNITY_COLOR))
    }
}

/// Paints a chat row's community badge: a small pill of `color` with the
/// community's name (or Announcements), at most `max_width` wide, ending at
/// `right` and centred on `center_y`. Returns its width, or 0 when there is
/// no room for it.
pub fn paint_card_badge(
    ui: &egui::Ui,
    palette: &Palette,
    name: &str,
    color: Color32,
    max_width: f32,
    right: f32,
    center_y: f32,
) -> f32 {
    const PILL_HEIGHT: f32 = 18.0;
    const PAD: f32 = 7.0;
    let max_text_width = max_width - 2.0 * PAD;
    if name.is_empty() || max_text_width < 24.0 {
        return 0.0;
    }
    let text = widgets::line(
        ui,
        name,
        theme::medium(10.5),
        palette.text,
        max_text_width,
        1,
    );
    let width = text.size().x + 2.0 * PAD;
    let pill = Rect::from_min_max(
        pos2(right - width, center_y - PILL_HEIGHT / 2.0),
        pos2(right, center_y + PILL_HEIGHT / 2.0),
    );
    let painter = ui.painter();
    painter.rect_filled(pill, PILL_HEIGHT / 2.0, color.gamma_multiply(0.16));
    painter.rect_stroke(
        pill,
        PILL_HEIGHT / 2.0,
        Stroke::new(1.0, color.gamma_multiply(0.38)),
        egui::StrokeKind::Inside,
    );
    text.paint(
        ui,
        pos2(pill.left() + PAD, pill.center().y - text.size().y / 2.0),
        palette.text,
    );
    if text.is_elided() {
        let id = ui.scope_id().with((
            "community-badge",
            pill.left().to_bits(),
            pill.top().to_bits(),
        ));
        // Hovered where a mirrored row shows it.
        ui.interact(super::mirror::place(ui, pill), id, Sense::hover())
            .bidi_hover_text(name);
    }
    width
}

/// Left-pane list of all participating communities and their key groups.
pub fn list(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let locale = app.locale;
    if app.communities.is_empty() {
        if app.communities_loading {
            widgets::empty_state(
                ui,
                &palette,
                Icon::Users,
                gettext(locale, "Loading communities").as_ref(),
                gettext(locale, "Fetching your WhatsApp Communities and subgroups…").as_ref(),
            );
        } else {
            widgets::empty_state(
                ui,
                &palette,
                Icon::Users,
                gettext(locale, "No communities yet").as_ref(),
                gettext(
                    locale,
                    "Communities you participate in on WhatsApp appear here.",
                )
                .as_ref(),
            );
        }
        return;
    }

    let needle = crate::util::search_key(app.communities_search.trim());
    let communities: Vec<CommunityInfo> = app
        .communities
        .iter()
        .filter(|community| {
            if needle.is_empty() {
                return true;
            }
            app.name_matches(&community.name, &needle)
                || visible_subgroups(app, community)
                    .into_iter()
                    .any(|sg| app.name_matches(&sg.name, &needle))
        })
        .cloned()
        .collect();

    if communities.is_empty() {
        widgets::empty_state(
            ui,
            &palette,
            Icon::Search,
            gettext(locale, "No matching communities").as_ref(),
            gettext(locale, "Try another community or group name.").as_ref(),
        );
        return;
    }

    egui::ScrollArea::vertical()
        .id_salt("communities-list")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // Rows touch, as the chat list's do.
            ui.spacing_mut().item_spacing.y = 0.0;
            let mut stop_index: u16 = 0;
            for (index, community) in communities.iter().enumerate() {
                if index > 0 {
                    // A hairline from the text's edge parts one community
                    // from the next.
                    let (rect, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 9.0), Sense::hover());
                    ui.painter().hline(
                        (rect.left() + row_layout::TEXT_LEFT)..=rect.right(),
                        rect.center().y,
                        Stroke::new(1.0, palette.outline),
                    );
                }
                community_rows(app, ui, community, &needle, &mut stop_index);
            }
        });
}

fn next_stop(counter: &mut u16, make: fn(u16) -> Stop) -> Stop {
    let idx = *counter;
    *counter = counter.saturating_add(1);
    make(idx)
}

/// Stable id of a community's own row in the list, for tests.
pub fn community_row_id(id: &str) -> egui::Id {
    egui::Id::unique(("community-row", id))
}

/// What a list row leads with: a picture, or the Announcements bell.
enum Lead<'a> {
    Avatar { name: &'a str, id: &'a str },
    Announcements,
}

/// A row laid out exactly as a chat row ([`row_layout`]): its lead at the
/// left, the name with the time beside it, the line under the name with an
/// unread badge or a chevron at its end.
struct Entry<'a> {
    id: egui::Id,
    lead: Lead<'a>,
    title: &'a str,
    line: &'a str,
    stamp: String,
    unread: Option<(u32, bool, bool)>,
    chevron: bool,
    selected: bool,
    stop: Stop,
}

fn entry_row(app: &mut App, ui: &mut egui::Ui, entry: Entry<'_>) -> egui::Response {
    super::mirror::row(ui, |ui| entry_row_ltr(app, ui, entry))
}

fn entry_row_ltr(app: &mut App, ui: &mut egui::Ui, entry: Entry<'_>) -> egui::Response {
    let palette = app.palette;
    let (rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), theme::ROW_HEIGHT),
        Sense::hover(),
    );
    let response = ui
        .interact(rect, entry.id, Sense::click())
        .tab_stop(entry.stop)
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    theme::reveal_focus(&response);
    let spoken = if entry.line.is_empty() {
        entry.title.to_owned()
    } else {
        format!("{}, {}", entry.title, entry.line)
    };
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Button,
            ui.is_enabled(),
            entry.selected,
            spoken.as_str(),
        )
    });
    if !ui.is_rect_visible(rect) {
        return response;
    }
    if entry.selected {
        widgets::row_highlight(ui, &palette, rect, palette.surface_active);
    } else if response.hovered() {
        widgets::row_highlight(ui, &palette, rect, palette.surface_hover);
    }
    let lead = Rect::from_center_size(
        pos2(rect.left() + row_layout::AVATAR_CENTER, rect.center().y),
        Vec2::splat(row_layout::AVATAR),
    );
    match entry.lead {
        Lead::Avatar { name, id } => {
            let picture = app.avatar(id);
            widgets::paint_avatar(ui, &palette, lead, name, id, picture.as_deref());
        }
        Lead::Announcements => {
            ui.painter().circle_filled(
                lead.center(),
                row_layout::AVATAR / 2.0,
                ANNOUNCEMENTS_COLOR.gamma_multiply(0.20),
            );
            Icon::Bell
                .image(ANNOUNCEMENTS_COLOR, 22.0)
                .paint_at(ui, Rect::from_center_size(lead.center(), Vec2::splat(22.0)));
        }
    }
    let left = rect.left() + row_layout::TEXT_LEFT;
    let right = rect.right() - row_layout::RIGHT_INSET;
    let unread = entry
        .unread
        .is_some_and(|(count, marked, _)| count > 0 || marked);
    let stamp_color = if unread { palette.accent } else { palette.dim };
    let stamp = ui.painter().bidi_layout_no_wrap(
        entry.stamp,
        theme::regular(row_layout::STAMP_SIZE),
        stamp_color,
    );
    let name_top = rect.top() + row_layout::NAME_TOP;
    ui.painter().galley(
        pos2(right - stamp.size().x, name_top + 1.0),
        stamp.clone(),
        stamp_color,
    );
    let name_font = if unread {
        theme::semibold(row_layout::NAME_SIZE)
    } else {
        theme::medium(row_layout::NAME_SIZE)
    };
    let name_width = (right - stamp.size().x - 8.0 - left).max(0.0);
    widgets::line(ui, entry.title, name_font, palette.text, name_width, 1).paint(
        ui,
        pos2(left, name_top),
        palette.text,
    );
    let line_y = rect.top() + row_layout::LINE_TOP;
    let mut line_right = right;
    if let Some((count, marked, muted)) = entry.unread.filter(|_| unread) {
        let width = widgets::unread_indicator(
            ui,
            &palette,
            pos2(line_right - 10.0, line_y + 8.0),
            count,
            marked,
            muted,
        );
        line_right -= width + 6.0;
    } else if entry.chevron {
        super::mirror::icon(Icon::ChevronRight, super::mirror::rtl(ui.ctx()))
            .image(palette.dim, 14.0)
            .paint_at(
                ui,
                Rect::from_center_size(pos2(line_right - 7.0, line_y + 8.0), Vec2::splat(14.0)),
            );
        line_right -= 20.0;
    }
    let line_color = if unread {
        palette.secondary
    } else {
        palette.dim
    };
    widgets::line(
        ui,
        entry.line,
        theme::regular(row_layout::LINE_SIZE),
        line_color,
        (line_right - left).max(0.0),
        1,
    )
    .paint(ui, pos2(left, line_y), line_color);
    response
}

/// What a community's own row says under its name.
fn community_meta(locale: Locale, groups: usize, members: Option<u32>) -> String {
    match (groups, members) {
        (g, Some(m)) if g > 0 => format!(
            "{} · {}",
            groups_count_label(locale, g),
            members_count_label(locale, m as usize)
        ),
        (g, None) if g > 0 => groups_count_label(locale, g),
        (_, Some(m)) => members_count_label(locale, m as usize),
        _ => gettext(locale, "Community").into_owned(),
    }
}

/// One community in the list: its own row, its Announcements, up to three
/// of its groups that were active last, and View all.
fn community_rows(
    app: &mut App,
    ui: &mut egui::Ui,
    community: &CommunityInfo,
    needle: &str,
    stop_index: &mut u16,
) {
    super::mirror::row(ui, |ui| {
        community_rows_ltr(app, ui, community, needle, stop_index)
    })
}

fn community_rows_ltr(
    app: &mut App,
    ui: &mut egui::Ui,
    community: &CommunityInfo,
    needle: &str,
    stop_index: &mut u16,
) {
    let palette = app.palette;
    let locale = app.locale;
    let visible_count = visible_subgroups(app, community).len();
    let unread = app.community_unread(community);
    let meta = community_meta(locale, visible_count, community.participant_count);
    let response = entry_row(
        app,
        ui,
        Entry {
            id: community_row_id(&community.id),
            lead: Lead::Avatar {
                name: &community.name,
                id: &community.id,
            },
            title: &community.name,
            line: &meta,
            stamp: String::new(),
            unread: (unread > 0).then(|| (u32::try_from(unread).unwrap_or(u32::MAX), false, false)),
            chevron: true,
            selected: app.selected_community.as_deref() == Some(community.id.as_str())
                && app.open_chat.is_none(),
            stop: next_stop(stop_index, Stop::CommunityList),
        },
    );
    if response.clicked() {
        app.actions
            .push(Action::OpenCommunity(community.id.clone()));
    }

    if let Some(announce) = visible_announcements(app, community) {
        let stop = next_stop(stop_index, Stop::CommunityList);
        subgroup_row(app, ui, community, announce, true, stop);
    }

    // Up to three joined groups, the latest active first (or those matching
    // the search), leaving out locked and left chats.
    let mut joined: Vec<&CommunitySubgroup> = community
        .subgroups
        .iter()
        .filter(|sg| !sg.is_default_sub_group)
        .filter(|sg| is_joined(app, &sg.id))
        .filter(|sg| needle.is_empty() || app.name_matches(&sg.name, needle))
        .collect();
    joined.sort_by_key(|sg| {
        std::cmp::Reverse(visible_chat(app, &sg.id).map_or(0, |chat| chat.last_activity))
    });
    for sg in joined.iter().take(3) {
        let stop = next_stop(stop_index, Stop::CommunityList);
        subgroup_row(app, ui, community, sg, false, stop);
    }

    if visible_count > 0 {
        // View all lines up with the rows' text.
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::hover());
        let view = ui
            .interact(
                rect,
                egui::Id::unique(("community-view-all", &community.id)),
                Sense::click(),
            )
            .tab_stop(next_stop(stop_index, Stop::CommunityList))
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        theme::reveal_focus(&view);
        let label = format!("{} ({visible_count})", gettext(locale, "View all"));
        view.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                ui.is_enabled(),
                format!("{label} · {}", community.name),
            )
        });
        if ui.is_rect_visible(rect) {
            if view.hovered() {
                widgets::row_highlight(ui, &palette, rect, palette.surface_hover);
            }
            let text = widgets::line(
                ui,
                &label,
                theme::medium(row_layout::LINE_SIZE),
                palette.accent,
                (rect.width() - row_layout::TEXT_LEFT - row_layout::RIGHT_INSET).max(0.0),
                1,
            );
            text.paint(
                ui,
                pos2(
                    rect.left() + row_layout::TEXT_LEFT,
                    rect.center().y - text.size().y / 2.0,
                ),
                palette.accent,
            );
        }
        if view.clicked() {
            app.actions
                .push(Action::OpenCommunity(community.id.clone()));
        }
    }
}

fn last_message_preview(app: &App, last: &crate::model::LastMessage) -> String {
    let text = crate::markup::plain(&app.resolve_mention_tokens(&last.full_in(app.locale)), &[]);
    super::chats::preview_words(app.locale, &text)
}

/// A subgroup's row: its chat's latest message when joined, its size and a
/// way in when not. A click opens its chat, or joins it.
fn subgroup_row(
    app: &mut App,
    ui: &mut egui::Ui,
    community: &CommunityInfo,
    sg: &CommunitySubgroup,
    is_announcements: bool,
    stop: Stop,
) {
    if is_locked(app, &sg.id) {
        return;
    }
    let locale = app.locale;
    let chat = visible_chat(app, &sg.id).filter(|c| !c.left).cloned();
    let title = if is_announcements {
        gettext(locale, "Announcements").into_owned()
    } else {
        sg.name.clone()
    };
    let line = match &chat {
        Some(chat) => chat
            .last
            .as_ref()
            .map(|last| last_message_preview(app, last))
            .unwrap_or_default(),
        None => match sg.participant_count {
            Some(count) => format!(
                "{} · {}",
                members_count_label(locale, count as usize),
                gettext(locale, "Not joined")
            ),
            None => gettext(locale, "Not joined").into_owned(),
        },
    };
    let stamp = chat
        .as_ref()
        .filter(|c| c.last_activity > 0)
        .map(|c| crate::util::chat_stamp(locale, c.last_activity))
        .unwrap_or_default();
    let response = entry_row(
        app,
        ui,
        Entry {
            // The same group is listed under its community and in the overview:
            // each place gives its row an id of its own.
            id: ui
                .scope_id()
                .with(("community-subgroup", &community.id, &sg.id)),
            lead: if is_announcements {
                Lead::Announcements
            } else {
                Lead::Avatar {
                    name: &sg.name,
                    id: &sg.id,
                }
            },
            title: &title,
            line: &line,
            stamp,
            unread: chat
                .as_ref()
                .map(|c| (c.unread, c.marked_unread, c.muted(crate::util::now()))),
            chevron: false,
            selected: app.open_chat.as_deref() == Some(sg.id.as_str()),
            stop,
        },
    );
    if response.clicked() {
        if chat.is_some() {
            app.actions.push(Action::OpenChat(sg.id.clone()));
        } else {
            app.actions.push(Action::JoinCommunitySubgroup {
                community: community.id.clone(),
                subgroup: sg.id.clone(),
            });
        }
    }
}

/// Where the overview's header was last laid out, for layout tests.
pub(crate) fn header_rect_id() -> egui::Id {
    egui::Id::unique("community-header")
}

/// Where the overview's contents were last laid out, inside its margins.
pub(crate) fn body_rect_id() -> egui::Id {
    egui::Id::unique("community-body")
}

/// The room around the overview's contents, the same on every side.
const PAD: f32 = 20.0;

/// The overview's header, as tall as the chat header and laid out as it is:
/// the community's picture, its name with a line under it, and Close at the
/// right, which goes back to the list. Returns whether Close was clicked.
fn header(app: &mut App, ui: &mut egui::Ui, community: &CommunityInfo, subtitle: &str) -> bool {
    let palette = app.palette;
    let mut close = false;
    let rect = Frame::new()
        .fill(palette.panel)
        .inner_margin(Margin::symmetric(14, 8))
        .show(ui, |ui| {
            let room = super::pane::caption_header(ui, vec2(14.0, 8.0));
            ui.horizontal(|ui| {
                ui.set_min_height(super::conversation::HEADER_ROW);
                // The window's caption buttons keep their corners, so the
                // room for them stays on its side when the row is mirrored.
                let rtl = super::mirror::rtl(ui.ctx());
                let (start, end) = if rtl {
                    (room.right, room.left)
                } else {
                    (room.left, room.right)
                };
                ui.add_space(start);
                ui.with_layout(super::mirror::from_end(ui, Align::Center), |ui| {
                    ui.add_space(end);
                    close = theme::icon_button(
                        ui,
                        Icon::X,
                        18.0,
                        palette.secondary,
                        palette.text,
                        gettext(app.locale, "Back to communities").as_ref(),
                    )
                    .tab_stop(Stop::CommunityBack)
                    .clicked();
                    ui.with_layout(super::mirror::from_start(ui, Align::Center), |ui| {
                        let picture = app.avatar(&community.id);
                        widgets::avatar(
                            ui,
                            &palette,
                            &community.name,
                            &community.id,
                            40.0,
                            picture.as_deref(),
                        );
                        ui.add_space(4.0);
                        let width = ui.available_width().max(1.0);
                        // The name and the line under it align with the
                        // picture's edges, as the chat header's.
                        ui.allocate_ui_with_layout(
                            vec2(width, 40.0),
                            super::mirror::down(ui),
                            |ui| {
                                widgets::rich_text(
                                    ui,
                                    &community.name,
                                    theme::semibold(15.0),
                                    palette.text,
                                );
                                let side = super::mirror::down(ui).horizontal_align();
                                ui.with_layout(Layout::bottom_up(side), |ui| {
                                    widgets::rich_text(
                                        ui,
                                        subtitle,
                                        theme::regular(12.5),
                                        palette.secondary,
                                    );
                                });
                            },
                        );
                    });
                });
            });
        })
        .response
        .rect;
    ui.ctx()
        .data_mut(|data| data.insert_temp(header_rect_id(), rect));
    // The hairline sits inside the header, as the chat header's does. A
    // vibrant chat header has none, so this one has none either.
    if !palette.vibrant() {
        ui.painter().rect_filled(
            Rect::from_x_y_ranges(rect.x_range(), (rect.bottom() - 1.0)..=rect.bottom()),
            0.0,
            palette.outline,
        );
    }
    close
}

/// Central-pane overview for the Communities tab when no chat is open.
pub fn show(app: &mut App, ui: &mut egui::Ui) {
    // Mirrored, the overview reads from the right.
    super::mirror::column(ui, |ui| overview(app, ui));
}

fn overview(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let locale = app.locale;
    let selected = app
        .selected_community
        .as_deref()
        .and_then(|id| app.community(id))
        .cloned();

    let Some(community) = selected else {
        widgets::empty_state(
            ui,
            &palette,
            Icon::Users,
            gettext(locale, "Communities").as_ref(),
            gettext(
                locale,
                "Choose a community on the left to inspect its announcements and groups.",
            )
            .as_ref(),
        );
        return;
    };

    let visible_count = visible_subgroups(app, &community).len();
    let mut meta = vec![gettext(locale, "Community").into_owned()];
    meta.push(groups_count_label(locale, visible_count));
    if let Some(members) = community.participant_count {
        meta.push(members_count_label(locale, members as usize));
    }
    // The overview's own margin is the only gap under the header.
    ui.spacing_mut().item_spacing.y = 0.0;
    if header(app, ui, &community, &meta.join(" · ")) {
        app.actions.push(Action::SelectCommunity(None));
    }
    let mut overview_stop: u16 = 0;

    egui::ScrollArea::vertical()
        .id_salt(("community-overview", &community.id))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            Frame::new()
                .inner_margin(Margin::same(PAD as i8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let body = ui.max_rect();
                    ui.ctx()
                        .data_mut(|data| data.insert_temp(body_rect_id(), body));
                    ui.spacing_mut().item_spacing.y = 0.0;

                    // Action bar
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        if let Some(announce) = visible_announcements(app, &community) {
                            let joined_announce = is_joined(app, &announce.id);
                            let btn = theme::pill_button(
                                ui,
                                &palette,
                                gettext(locale, "Open Announcements").as_ref(),
                                true,
                            )
                            .tab_stop(next_stop(&mut overview_stop, Stop::CommunityOverview));
                            if btn.clicked() {
                                if joined_announce {
                                    app.actions.push(Action::OpenChat(announce.id.clone()));
                                } else {
                                    app.actions.push(Action::JoinCommunitySubgroup {
                                        community: community.id.clone(),
                                        subgroup: announce.id.clone(),
                                    });
                                }
                            }
                        }
                        let refresh_label = if app.communities_loading {
                            gettext(locale, "Refreshing…")
                        } else {
                            gettext(locale, "Refresh")
                        };
                        let refresh_btn =
                            theme::pill_button(ui, &palette, refresh_label.as_ref(), false)
                                .tab_stop(next_stop(&mut overview_stop, Stop::CommunityOverview));
                        if refresh_btn.clicked() {
                            app.actions.push(Action::RefreshCommunities);
                        }
                        let members_btn = theme::pill_button(
                            ui,
                            &palette,
                            gettext(locale, "Members").as_ref(),
                            false,
                        )
                        .tab_stop(next_stop(&mut overview_stop, Stop::CommunityOverview));
                        if members_btn.clicked() {
                            app.actions.push(Action::ShowDialog(
                                crate::model::Dialog::CommunityMembers(community.id.clone()),
                            ));
                        }
                    });

                    if let Some(description) = community.description.as_deref() {
                        ui.add_space(SECTION_GAP);
                        Frame::new()
                            .fill(palette.surface)
                            .stroke(Stroke::new(1.0, palette.outline))
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(Margin::symmetric(14, 12))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                theme::paragraph(
                                    ui,
                                    description,
                                    theme::regular(13.5),
                                    palette.secondary,
                                );
                            });
                    }

                    // Joined and unjoined groups (locked subgroups excluded,
                    // left subgroups offered to join).
                    let joined: Vec<CommunitySubgroup> = community
                        .subgroups
                        .iter()
                        .filter(|sg| is_joined(app, &sg.id))
                        .cloned()
                        .collect();
                    let unjoined: Vec<CommunitySubgroup> = community
                        .subgroups
                        .iter()
                        .filter(|sg| {
                            !is_locked(app, &sg.id)
                                && !sg.is_hidden_group
                                && !is_joined(app, &sg.id)
                        })
                        .cloned()
                        .collect();

                    if !joined.is_empty() {
                        section(
                            ui,
                            &palette,
                            &format!("{} ({})", gettext(locale, "Groups you're in"), joined.len()),
                        );
                        for sg in &joined {
                            let stop = next_stop(&mut overview_stop, Stop::CommunityOverview);
                            subgroup_row(app, ui, &community, sg, sg.is_default_sub_group, stop);
                        }
                    }

                    if !unjoined.is_empty() {
                        section(
                            ui,
                            &palette,
                            &format!(
                                "{} ({})",
                                gettext(locale, "Groups you can join"),
                                unjoined.len()
                            ),
                        );
                        for sg in &unjoined {
                            let stop = next_stop(&mut overview_stop, Stop::CommunityOverview);
                            unjoined_subgroup_row(app, ui, &community, sg, stop);
                        }
                    }
                });
        });
}

/// The room between the overview's parts.
const SECTION_GAP: f32 = 16.0;

/// A section's title in the overview, its room above it.
fn section(ui: &mut egui::Ui, palette: &Palette, label: &str) {
    ui.add_space(SECTION_GAP);
    theme::text(ui, label, theme::semibold(13.5), palette.secondary);
    ui.add_space(4.0);
}

/// A group of the community not joined yet: a row laid out as a chat row,
/// with Join at its right.
fn unjoined_subgroup_row(
    app: &mut App,
    ui: &mut egui::Ui,
    community: &CommunityInfo,
    sg: &CommunitySubgroup,
    stop: Stop,
) {
    super::mirror::row(ui, |ui| {
        unjoined_subgroup_row_ltr(app, ui, community, sg, stop)
    })
}

fn unjoined_subgroup_row_ltr(
    app: &mut App,
    ui: &mut egui::Ui,
    community: &CommunityInfo,
    sg: &CommunitySubgroup,
    stop: Stop,
) {
    let palette = app.palette;
    let locale = app.locale;
    let joining = app.joining_subgroups.contains(&sg.id);
    let (rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), theme::ROW_HEIGHT),
        Sense::hover(),
    );
    let avatar = Rect::from_center_size(
        pos2(rect.left() + row_layout::AVATAR_CENTER, rect.center().y),
        Vec2::splat(row_layout::AVATAR),
    );
    let picture = app.avatar(&sg.id);
    widgets::paint_avatar(ui, &palette, avatar, &sg.name, &sg.id, picture.as_deref());
    let label = if joining {
        gettext(locale, "Joining…")
    } else {
        gettext(locale, "Join")
    };
    let button_area = Rect::from_min_max(
        pos2(rect.center().x, rect.top()),
        pos2(rect.right() - row_layout::RIGHT_INSET, rect.bottom()),
    );
    // Mirrored, the button sits, and answers, at the row's left, where the
    // flip leaves it.
    let rtl = super::mirror::rtl(ui.ctx());
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(super::mirror::place(ui, button_area))
            .layout(super::mirror::end_to_start(rtl, Align::Center)),
    );
    let button = super::mirror::kept(ui, || {
        theme::pill_button(&mut child, &palette, label.as_ref(), !joining)
    })
    .tab_stop(stop);
    theme::reveal_focus(&button);
    button.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, !joining, format!("{label} {}", sg.name))
    });
    if !joining && button.clicked() {
        app.actions.push(Action::JoinCommunitySubgroup {
            community: community.id.clone(),
            subgroup: sg.id.clone(),
        });
    }
    let left = rect.left() + row_layout::TEXT_LEFT;
    // Where the button is, in the row's own unmirrored layout.
    let right = super::mirror::place(ui, button.rect).left() - 8.0;
    widgets::line(
        ui,
        &sg.name,
        theme::medium(row_layout::NAME_SIZE),
        palette.text,
        (right - left).max(0.0),
        1,
    )
    .paint(
        ui,
        pos2(left, rect.top() + row_layout::NAME_TOP),
        palette.text,
    );
    if let Some(count) = sg.participant_count {
        widgets::line(
            ui,
            &members_count_label(locale, count as usize),
            theme::regular(row_layout::LINE_SIZE),
            palette.dim,
            (right - left).max(0.0),
            1,
        )
        .paint(
            ui,
            pos2(left, rect.top() + row_layout::LINE_TOP),
            palette.dim,
        );
    }
}

/// Quick switcher popup shown from the conversation header of any community group.
pub fn switcher_popup(
    app: &mut App,
    ui: &mut egui::Ui,
    community: &CommunityInfo,
    active_chat_id: &str,
) {
    let palette = app.palette;
    let locale = app.locale;
    let visible = visible_subgroups(app, community);
    ui.spacing_mut().item_spacing.y = 4.0;

    // Header
    ui.horizontal(|ui| {
        let picture = app.avatar(&community.id);
        widgets::avatar(
            ui,
            &palette,
            &community.name,
            &community.id,
            28.0,
            picture.as_deref(),
        );
        ui.add_space(6.0);
        super::mirror::vertical(ui, |ui| {
            let name = widgets::line(
                ui,
                &community.name,
                theme::semibold(13.0),
                palette.text,
                220.0,
                1,
            );
            let (rect, _) = ui.allocate_exact_size(name.size(), Sense::hover());
            name.paint(ui, rect.min, palette.text);
            theme::text(
                ui,
                format!(
                    "{} · {}",
                    gettext(locale, "Community"),
                    groups_count_label(locale, visible.len())
                ),
                theme::regular(11.0),
                palette.dim,
            );
        });
    });

    widgets::menu_separator(ui, &palette);

    egui::ScrollArea::vertical()
        .id_salt(("community-switcher", &community.id))
        .max_height(320.0)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for sg in &visible {
                let is_active = sg.id == active_chat_id;
                let joined = is_joined(app, &sg.id);
                let (rect, resp) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 42.0), Sense::click());
                theme::reveal_focus(&resp);
                let title_text = if sg.is_default_sub_group {
                    gettext(locale, "Announcements").into_owned()
                } else {
                    sg.name.clone()
                };
                resp.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::Role::Button,
                        ui.is_enabled(),
                        is_active,
                        &title_text,
                    )
                });
                if ui.is_rect_visible(rect) {
                    if is_active {
                        ui.painter().rect_filled(
                            rect,
                            CornerRadius::same(8),
                            palette.surface_active,
                        );
                    } else if resp.hovered() || resp.has_focus() {
                        ui.painter().rect_filled(
                            rect,
                            CornerRadius::same(8),
                            palette.surface_hover,
                        );
                    }
                    let center = pos2(rect.left() + 20.0, rect.center().y);
                    if sg.is_default_sub_group {
                        let badge = Rect::from_center_size(center, Vec2::splat(28.0));
                        ui.painter().rect_filled(
                            badge,
                            CornerRadius::same(7),
                            ANNOUNCEMENTS_COLOR.gamma_multiply(0.20),
                        );
                        Icon::Bell
                            .image(ANNOUNCEMENTS_COLOR, 14.0)
                            .paint_at(ui, Rect::from_center_size(center, Vec2::splat(14.0)));
                    } else {
                        let picture = app.avatar(&sg.id);
                        widgets::paint_avatar(
                            ui,
                            &palette,
                            Rect::from_center_size(center, Vec2::splat(28.0)),
                            &sg.name,
                            &sg.id,
                            picture.as_deref(),
                        );
                    }
                    let left = rect.left() + 42.0;
                    let right = rect.right() - 8.0;
                    let chat = visible_chat(app, &sg.id).filter(|c| !c.left);
                    let mut badge_right = right;
                    if let Some(c) = chat
                        && c.looks_unread()
                    {
                        let w = widgets::unread_indicator(
                            ui,
                            &palette,
                            pos2(badge_right - 10.0, rect.center().y),
                            c.unread,
                            c.marked_unread,
                            c.muted(crate::util::now()),
                        );
                        badge_right -= w + 6.0;
                    } else if !joined {
                        let tag = ui.painter().bidi_layout_no_wrap(
                            gettext(locale, "Join").into_owned(),
                            theme::medium(11.0),
                            palette.accent,
                        );
                        ui.painter().galley(
                            pos2(
                                badge_right - tag.size().x,
                                rect.center().y - tag.size().y / 2.0,
                            ),
                            tag.clone(),
                            palette.accent,
                        );
                        badge_right -= tag.size().x + 8.0;
                    }

                    let title = widgets::line(
                        ui,
                        &title_text,
                        theme::medium(12.5),
                        palette.text,
                        (badge_right - left).max(30.0),
                        1,
                    );
                    title.paint(ui, pos2(left, rect.top() + 5.0), palette.text);

                    let sub = if let Some(c) = chat {
                        c.last
                            .as_ref()
                            .map(|last| last_message_preview(app, last))
                            .unwrap_or_default()
                    } else {
                        sg.participant_count
                            .map(|n| members_count_label(locale, n as usize))
                            .unwrap_or_else(|| gettext(locale, "Not joined").into_owned())
                    };
                    if !sub.is_empty() {
                        let sub_line = widgets::line(
                            ui,
                            &sub,
                            theme::regular(11.0),
                            palette.dim,
                            (badge_right - left).max(30.0),
                            1,
                        );
                        sub_line.paint(ui, pos2(left, rect.top() + 22.0), palette.dim);
                    }
                }
                if resp
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    if joined {
                        app.actions.push(Action::OpenChat(sg.id.clone()));
                    } else {
                        app.actions.push(Action::JoinCommunitySubgroup {
                            community: community.id.clone(),
                            subgroup: sg.id.clone(),
                        });
                    }
                    ui.close();
                }
            }
        });

    widgets::menu_separator(ui, &palette);
    if widgets::menu_item(
        ui,
        &palette,
        Some(Icon::Users),
        gettext(locale, "View community").as_ref(),
    ) {
        app.actions
            .push(Action::OpenCommunity(community.id.clone()));
        ui.close();
    }
}

/// Community card rendered inside the Group Info / Community Info right panel.
pub fn info_section(
    app: &mut App,
    ui: &mut egui::Ui,
    community: &CommunityInfo,
    current_chat_id: &str,
    is_announcements: bool,
) {
    let palette = app.palette;
    let locale = app.locale;
    let visible = visible_subgroups(app, community);
    ui.add_space(6.0);
    theme::text(
        ui,
        gettext(locale, "Community").as_ref(),
        theme::medium(12.5),
        palette.secondary,
    );
    Frame::new()
        .fill(palette.surface)
        .stroke(Stroke::new(1.0, palette.outline))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(10, 10))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.horizontal(|ui| {
                let picture = app.avatar(&community.id);
                widgets::avatar(
                    ui,
                    &palette,
                    &community.name,
                    &community.id,
                    36.0,
                    picture.as_deref(),
                );
                ui.add_space(6.0);
                super::mirror::vertical(ui, |ui| {
                    theme::text(ui, &community.name, theme::semibold(13.5), palette.text);
                    let groups = groups_count_label(locale, visible.len());
                    let meta = match community.participant_count {
                        Some(m) => {
                            format!("{groups} · {}", members_count_label(locale, m as usize))
                        }
                        None => groups,
                    };
                    theme::text(ui, &meta, theme::regular(11.5), palette.dim);
                });
            });

            if let Some(desc) = community.description.as_deref() {
                theme::paragraph(ui, desc, theme::regular(12.0), palette.secondary);
            }

            if !is_announcements
                && let Some(announce) = visible_announcements(app, community)
                && widgets::menu_item(
                    ui,
                    &palette,
                    Some(Icon::Bell),
                    gettext(locale, "Open Announcements").as_ref(),
                )
            {
                if is_joined(app, &announce.id) {
                    app.actions.push(Action::OpenChat(announce.id.clone()));
                } else {
                    app.actions.push(Action::JoinCommunitySubgroup {
                        community: community.id.clone(),
                        subgroup: announce.id.clone(),
                    });
                }
            }

            // Show other non-locked groups in this community (up to 6 directly in info panel)
            let other_total = visible
                .iter()
                .filter(|sg| sg.id != current_chat_id && !sg.is_default_sub_group)
                .count();
            let others: Vec<&CommunitySubgroup> = visible
                .iter()
                .copied()
                .filter(|sg| sg.id != current_chat_id && !sg.is_default_sub_group)
                .take(6)
                .collect();
            if !others.is_empty() {
                widgets::menu_separator(ui, &palette);
                theme::text(
                    ui,
                    format!("{} ({other_total})", gettext(locale, "Other groups")),
                    theme::medium(11.5),
                    palette.dim,
                );
                for sg in others {
                    let joined = is_joined(app, &sg.id);
                    let label = if joined {
                        sg.name.clone()
                    } else {
                        format!("{} ({})", sg.name, gettext(locale, "Join"))
                    };
                    if widgets::menu_item(ui, &palette, Some(Icon::Users), &label) {
                        if joined {
                            app.actions.push(Action::OpenChat(sg.id.clone()));
                        } else {
                            app.actions.push(Action::JoinCommunitySubgroup {
                                community: community.id.clone(),
                                subgroup: sg.id.clone(),
                            });
                        }
                    }
                }
            }

            widgets::menu_separator(ui, &palette);
            if widgets::menu_item(
                ui,
                &palette,
                Some(Icon::ChevronRight),
                gettext(locale, "View community").as_ref(),
            ) {
                app.actions
                    .push(Action::OpenCommunity(community.id.clone()));
            }
        });
}

fn modal_header(app: &mut App, ui: &mut egui::Ui, heading: &str) {
    let palette = app.palette;
    ui.horizontal(|ui| {
        theme::text(ui, heading, theme::bold(18.0), palette.text);
        ui.with_layout(super::mirror::from_end(ui, Align::Center), |ui| {
            if theme::icon_button(
                ui,
                Icon::X,
                16.0,
                palette.secondary,
                palette.text,
                gettext(app.locale, "Close").as_ref(),
            )
            .clicked()
            {
                app.actions.push(Action::CloseDialog);
            }
        });
    });
    ui.add_space(2.0);
}

/// Modal dialog showing searchable community members with role badges and admin controls.
pub fn members_dialog(app: &mut App, ui: &mut egui::Ui, community_id: &str) {
    use crate::model::{CommunityMemberChange, Dialog};

    let palette = app.palette;
    let locale = app.locale;
    let can_manage = app.can_manage_community(community_id);
    let connected = app.is_connected();
    let busy = app.community_members.busy;
    let total = if app.community_members.list.is_empty() {
        app.community(community_id)
            .and_then(|c| c.participant_count)
            .map(|n| n as usize)
    } else {
        Some(app.community_members.list.len())
    };
    let heading = match total {
        Some(n) => format!("{} ({n})", gettext(locale, "Members")),
        None => gettext(locale, "Members").into_owned(),
    };
    modal_header(app, ui, &heading);

    if can_manage && connected {
        ui.horizontal(|ui| {
            let add_label = gettext(locale, "Add members");
            let add_width = ui
                .painter()
                .bidi_layout_no_wrap(
                    add_label.as_ref().to_owned(),
                    theme::medium(13.0),
                    palette.text,
                )
                .size()
                .x
                + 28.0;
            let search_width = (ui.available_width() - add_width - 8.0).max(120.0);
            let mut search = std::mem::take(&mut app.community_members.search);
            widgets::search_field(
                ui,
                locale,
                &palette,
                egui::Id::unique(("community-members-search", community_id)),
                &mut search,
                gettext(locale, "Search members").as_ref(),
                search_width,
            );
            app.community_members.search = search;
            if ui
                .add_enabled_ui(!busy, |ui| {
                    theme::pill_button(ui, &palette, add_label.as_ref(), true)
                })
                .inner
                .clicked()
                && !busy
            {
                app.actions
                    .push(Action::ShowDialog(Dialog::AddCommunityMembers(
                        community_id.to_owned(),
                    )));
            }
        });
    } else {
        let mut search = std::mem::take(&mut app.community_members.search);
        widgets::search_field(
            ui,
            locale,
            &palette,
            egui::Id::unique(("community-members-search", community_id)),
            &mut search,
            gettext(locale, "Search members").as_ref(),
            ui.available_width(),
        );
        app.community_members.search = search;
    }

    let action_error = app.community_members.error.clone();
    if let Some(message) = action_error.as_deref() {
        theme::paragraph(ui, message, theme::regular(12.5), palette.danger);
    }

    if app.community_members.loading && app.community_members.list.is_empty() {
        widgets::empty_state(
            ui,
            &palette,
            Icon::Users,
            gettext(locale, "Loading members").as_ref(),
            gettext(locale, "Fetching community members…").as_ref(),
        );
        return;
    }

    let refresh_error = if app.community_members.list.is_empty() {
        if let Some(error) = app.community_members.load_error.clone() {
            theme::paragraph(ui, &error, theme::regular(12.5), palette.danger);
            ui.add_space(6.0);
            ui.with_layout(super::mirror::from_end(ui, Align::Center), |ui| {
                if theme::pill_button(ui, &palette, gettext(locale, "Try again").as_ref(), true)
                    .clicked()
                {
                    app.actions
                        .push(Action::LoadCommunityMembers(community_id.to_owned()));
                }
                if theme::pill_button(ui, &palette, gettext(locale, "Close").as_ref(), false)
                    .clicked()
                {
                    app.actions.push(Action::CloseDialog);
                }
            });
            return;
        }
        None
    } else {
        app.community_members.load_error.clone()
    };

    if let Some(error) = refresh_error.as_deref() {
        theme::paragraph(ui, error, theme::regular(12.5), palette.danger);
        ui.with_layout(super::mirror::from_end(ui, Align::Center), |ui| {
            if theme::pill_button(ui, &palette, gettext(locale, "Try again").as_ref(), false)
                .clicked()
            {
                app.actions
                    .push(Action::LoadCommunityMembers(community_id.to_owned()));
            }
        });
        ui.add_space(4.0);
    }

    let needle = crate::util::search_key(app.community_members.search.trim());
    let ours = app.our_ids();
    let rows: Vec<(String, String, bool, bool, bool)> = app
        .community_members
        .list
        .iter()
        .filter_map(|member| {
            let is_me = ours.iter().any(|me| *me == member.id);
            let name = if is_me {
                gettext(locale, "You").into_owned()
            } else {
                app.display_name(&member.id)
            };
            if !needle.is_empty()
                && !app.name_matches(&name, &needle)
                && !member.id.to_ascii_lowercase().contains(&needle)
            {
                return None;
            }
            Some((
                member.id.clone(),
                name,
                member.is_owner,
                member.is_admin,
                is_me,
            ))
        })
        .collect();

    if rows.is_empty() {
        widgets::empty_state(
            ui,
            &palette,
            Icon::Search,
            gettext(locale, "No matching members").as_ref(),
            gettext(locale, "Try another name or number.").as_ref(),
        );
    } else {
        let mut start_chat: Option<(String, String)> = None;
        let mut member_action: Option<(String, CommunityMemberChange)> = None;
        let has_banner = refresh_error.is_some() || action_error.is_some();
        let list_max = 360.0_f32.min(
            (ui.ctx().content_rect().height() - if has_banner { 230.0 } else { 185.0 }).max(80.0),
        );
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            egui::ScrollArea::vertical()
                .id_salt(("community-members-list", community_id))
                .max_height(list_max)
                .auto_shrink([false, true])
                .show_rows(ui, 38.0, rows.len(), |ui, range| {
                    for (id, name, is_owner, is_admin, is_me) in &rows[range] {
                        let sense = if *is_me {
                            Sense::hover()
                        } else {
                            Sense::click()
                        };
                        let (rect, _) = ui
                            .allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::hover());
                        let can_act = can_manage && connected && !*is_me && !*is_owner && !busy;
                        let more = can_act.then(|| {
                            let spot_ltr = Rect::from_center_size(
                                pos2(rect.right() - 16.0, rect.center().y),
                                Vec2::splat(24.0),
                            );
                            let spot = super::mirror::place(ui, spot_ltr);
                            let btn = ui
                                .interact(
                                    spot,
                                    egui::Id::unique(("community-member-menu", community_id, id)),
                                    Sense::click(),
                                )
                                .on_hover_cursor(egui::CursorIcon::PointingHand);
                            let label =
                                gettext(locale, "Options for {name}").replace("{name}", name);
                            btn.widget_info(|| {
                                egui::WidgetInfo::labeled(egui::Role::Button, true, &label)
                            });
                            btn
                        });
                        let row_rect = match &more {
                            Some(btn) => {
                                let spot_ltr = super::mirror::place(ui, btn.rect);
                                super::mirror::place(
                                    ui,
                                    Rect::from_min_max(
                                        rect.min,
                                        pos2(spot_ltr.left() - 2.0, rect.max.y),
                                    ),
                                )
                            }
                            None => rect,
                        };
                        let row_id = egui::Id::unique(("community-member-row", community_id, id));
                        let resp = ui.interact(row_rect, row_id, sense);
                        theme::reveal_focus(&resp);
                        resp.widget_info(|| {
                            egui::WidgetInfo::labeled(egui::Role::Button, !*is_me, name)
                        });
                        if ui.is_rect_visible(rect) {
                            let row_hovered = resp.hovered()
                                || more.as_ref().is_some_and(egui::Response::hovered);
                            super::mirror::row(ui, |ui| {
                                if !*is_me && row_hovered {
                                    ui.painter().rect_filled(rect, 6.0, palette.surface_hover);
                                }
                                let picture = app.avatar(id);
                                let avatar_rect = Rect::from_center_size(
                                    pos2(rect.left() + 18.0, rect.center().y),
                                    Vec2::splat(28.0),
                                );
                                widgets::paint_avatar(
                                    ui,
                                    &palette,
                                    avatar_rect,
                                    name.trim_start_matches('~'),
                                    id,
                                    picture.as_deref(),
                                );
                                let mut right = rect.right() - 8.0;
                                if let Some(btn) = &more {
                                    let spot_ltr = super::mirror::place(ui, btn.rect);
                                    if btn.hovered() {
                                        ui.painter().circle_filled(
                                            spot_ltr.center(),
                                            11.0,
                                            palette.surface_active,
                                        );
                                    }
                                    theme::paint_icon(
                                        ui,
                                        Icon::Ellipsis,
                                        spot_ltr,
                                        14.0,
                                        if btn.hovered() {
                                            palette.text
                                        } else {
                                            palette.secondary
                                        },
                                    );
                                    right = spot_ltr.left() - 6.0;
                                }
                                let role_label = if *is_owner {
                                    Some(gettext(locale, "Owner"))
                                } else if *is_admin {
                                    Some(gettext(locale, "Admin"))
                                } else {
                                    None
                                };
                                if let Some(badge) = role_label {
                                    let galley = ui.painter().bidi_layout_no_wrap(
                                        badge.into_owned(),
                                        theme::medium(11.0),
                                        palette.accent,
                                    );
                                    let pill_w = galley.size().x + 14.0;
                                    let pill = Rect::from_min_size(
                                        pos2(right - pill_w, rect.center().y - 10.0),
                                        vec2(pill_w, 20.0),
                                    );
                                    ui.painter().rect_filled(
                                        pill,
                                        10.0,
                                        palette.accent.gamma_multiply(0.16),
                                    );
                                    ui.painter().galley(
                                        pos2(
                                            pill.left() + 7.0,
                                            pill.center().y - galley.size().y / 2.0,
                                        ),
                                        galley,
                                        palette.accent,
                                    );
                                    right = pill.left() - 8.0;
                                }
                                let left = rect.left() + 38.0;
                                let line = widgets::line(
                                    ui,
                                    name,
                                    theme::medium(13.0),
                                    palette.text,
                                    (right - left).max(20.0),
                                    1,
                                );
                                line.paint(
                                    ui,
                                    pos2(left, rect.center().y - line.size().y / 2.0),
                                    palette.text,
                                );
                            });
                        }
                        if !*is_me {
                            let msg_label = gettext(locale, "Message");
                            let promote_label = gettext(locale, "Make community admin");
                            let demote_label = gettext(locale, "Dismiss as admin");
                            let remove_label = gettext(locale, "Remove from community");
                            let menu_labels: Vec<&str> = if can_act {
                                vec![
                                    msg_label.as_ref(),
                                    if *is_admin {
                                        demote_label.as_ref()
                                    } else {
                                        promote_label.as_ref()
                                    },
                                    remove_label.as_ref(),
                                ]
                            } else {
                                vec![msg_label.as_ref()]
                            };
                            let menu_w = widgets::menu_width(ui, &menu_labels, true);
                            let mut show_member_menu = |ui: &mut egui::Ui| {
                                if widgets::menu_item(
                                    ui,
                                    &palette,
                                    Some(Icon::MessageCircle),
                                    msg_label.as_ref(),
                                ) {
                                    start_chat = Some((id.clone(), name.clone()));
                                    ui.close();
                                }
                                if can_act {
                                    widgets::menu_separator(ui, &palette);
                                    if *is_admin {
                                        if widgets::menu_item(
                                            ui,
                                            &palette,
                                            Some(Icon::ShieldOff),
                                            demote_label.as_ref(),
                                        ) {
                                            member_action =
                                                Some((id.clone(), CommunityMemberChange::Demote));
                                            ui.close();
                                        }
                                    } else if widgets::menu_item(
                                        ui,
                                        &palette,
                                        Some(Icon::Shield),
                                        promote_label.as_ref(),
                                    ) {
                                        member_action =
                                            Some((id.clone(), CommunityMemberChange::Promote));
                                        ui.close();
                                    }
                                    if widgets::menu_item(
                                        ui,
                                        &palette,
                                        Some(Icon::UserMinus),
                                        remove_label.as_ref(),
                                    ) {
                                        member_action =
                                            Some((id.clone(), CommunityMemberChange::Remove));
                                        ui.close();
                                    }
                                }
                            };
                            if let Some(btn) = &more {
                                egui::Popup::menu(btn)
                                    .width(menu_w)
                                    .frame(widgets::menu_frame(&palette))
                                    .show(|ui| show_member_menu(ui));
                            }
                            egui::Popup::context_menu(&resp)
                                .width(menu_w)
                                .frame(widgets::menu_frame(&palette))
                                .show(|ui| show_member_menu(ui));
                            if resp
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .clicked()
                            {
                                start_chat = Some((id.clone(), name.clone()));
                            }
                        }
                    }
                });
        });
        if let Some((member, change)) = member_action {
            match change {
                CommunityMemberChange::Remove => {
                    app.actions
                        .push(Action::ShowDialog(Dialog::ConfirmRemoveCommunityMember {
                            community: community_id.to_owned(),
                            member,
                        }));
                }
                CommunityMemberChange::Promote | CommunityMemberChange::Demote => {
                    app.actions.push(Action::ChangeCommunityMember {
                        community: community_id.to_owned(),
                        member,
                        change,
                    });
                }
            }
        } else if let Some((id, name)) = start_chat {
            app.actions.push(Action::StartChat {
                id,
                name,
                dismiss_dialog: true,
            });
        }
    }
}

/// Modal dialog for adding contacts directly to a community (via its Announcements subgroup).
pub fn add_members_dialog(app: &mut App, ui: &mut egui::Ui, community_id: &str) {
    let palette = app.palette;
    let locale = app.locale;
    modal_header(app, ui, gettext(locale, "Add members").as_ref());

    let max_modal = (ui.ctx().content_rect().height() - 56.0).max(120.0);
    let footer_reserve = if app.community_members.error.is_some() {
        92.0
    } else {
        52.0
    };
    let body_max = (max_modal - 36.0 - footer_reserve).max(48.0);
    let list_max = 260.0_f32.min((body_max - 86.0).max(68.0));

    let busy = app.community_members.busy;
    let mut eligible_ids = std::collections::HashSet::new();
    egui::ScrollArea::vertical()
        .id_salt(("add-community-members-body", community_id))
        .max_height(body_max)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            let mut search = std::mem::take(&mut app.community_members.add_search);
            widgets::search_field(
                ui,
                locale,
                &palette,
                egui::Id::unique(("add-community-members-search", community_id)),
                &mut search,
                gettext(locale, "Search contacts").as_ref(),
                ui.available_width(),
            );
            app.community_members.add_search = search;

            let needle = crate::util::search_key(app.community_members.add_search.trim());
            let ours = app.our_ids();
            let existing: std::collections::HashSet<&str> =
                if app.community_members.chat.as_deref() == Some(community_id) {
                    app.community_members
                        .list
                        .iter()
                        .map(|m| m.id.as_str())
                        .collect()
                } else {
                    std::collections::HashSet::new()
                };
            let mut contacts: Vec<(String, String)> = Vec::new();
            for id in app.contacts.keys() {
                if ours.iter().any(|me| me == id) || existing.contains(id.as_str()) {
                    continue;
                }
                eligible_ids.insert(id.clone());
                let display = app.display_name(id);
                if needle.is_empty()
                    || app.name_matches(&display, &needle)
                    || id.to_ascii_lowercase().contains(&needle)
                {
                    contacts.push((id.clone(), display));
                }
            }
            app.community_members
                .add_selected
                .retain(|id| eligible_ids.contains(id));
            contacts.sort_by(|a, b| {
                let a_sel = app.community_members.add_selected.contains(&a.0);
                let b_sel = app.community_members.add_selected.contains(&b.0);
                b_sel
                    .cmp(&a_sel)
                    .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
                    .then_with(|| a.0.cmp(&b.0))
            });

            if contacts.is_empty() {
                widgets::empty_state(
                    ui,
                    &palette,
                    Icon::Users,
                    gettext(locale, "No contacts to add").as_ref(),
                    gettext(
                        locale,
                        "Contacts who are not yet in this community appear here.",
                    )
                    .as_ref(),
                );
            } else {
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    egui::ScrollArea::vertical()
                        .id_salt(("add-community-members-contacts", community_id))
                        .max_height(list_max)
                        .auto_shrink([false, true])
                        .show_rows(ui, 34.0, contacts.len(), |ui, range| {
                            for (id, display) in &contacts[range] {
                                let selected = app.community_members.add_selected.contains(id);
                                let resp = super::mirror::row(ui, |ui| {
                                    let sense = if busy { Sense::hover() } else { Sense::click() };
                                    let (rect, resp) = ui.allocate_exact_size(
                                        vec2(ui.available_width(), 34.0),
                                        sense,
                                    );
                                    let resp = if busy {
                                        resp
                                    } else {
                                        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
                                    };
                                    resp.widget_info(|| {
                                        egui::WidgetInfo::selected(
                                            egui::Role::Button,
                                            !busy,
                                            selected,
                                            display,
                                        )
                                    });
                                    if ui.is_rect_visible(rect) {
                                        if selected {
                                            ui.painter().rect_filled(
                                                rect,
                                                6.0,
                                                palette.surface_active,
                                            );
                                        } else if !busy && resp.hovered() {
                                            ui.painter().rect_filled(
                                                rect,
                                                6.0,
                                                palette.surface_hover,
                                            );
                                        }
                                        let picture = app.avatar(id);
                                        let avatar_rect = Rect::from_center_size(
                                            pos2(rect.left() + 18.0, rect.center().y),
                                            Vec2::splat(24.0),
                                        );
                                        widgets::paint_avatar(
                                            ui,
                                            &palette,
                                            avatar_rect,
                                            display.trim_start_matches('~'),
                                            id,
                                            picture.as_deref(),
                                        );
                                        let check_rect = Rect::from_center_size(
                                            pos2(rect.right() - 16.0, rect.center().y),
                                            Vec2::splat(16.0),
                                        );
                                        if selected {
                                            ui.painter().circle_filled(
                                                check_rect.center(),
                                                8.0,
                                                palette.accent,
                                            );
                                            theme::paint_icon(
                                                ui,
                                                Icon::Check,
                                                check_rect,
                                                11.0,
                                                palette.on_accent,
                                            );
                                        } else {
                                            ui.painter().circle_stroke(
                                                check_rect.center(),
                                                7.5,
                                                Stroke::new(1.2, palette.outline),
                                            );
                                        }
                                        let line = widgets::line(
                                            ui,
                                            display,
                                            theme::regular(13.0),
                                            palette.text,
                                            (check_rect.left() - rect.left() - 42.0).max(20.0),
                                            1,
                                        );
                                        line.paint(
                                            ui,
                                            pos2(
                                                rect.left() + 36.0,
                                                rect.center().y - line.size().y / 2.0,
                                            ),
                                            palette.text,
                                        );
                                    }
                                    resp
                                });
                                if !busy && resp.clicked() {
                                    if selected {
                                        app.community_members.add_selected.remove(id);
                                    } else {
                                        app.community_members.add_selected.insert(id.clone());
                                    }
                                }
                            }
                        });
                });
            }
        });

    if let Some(message) = app.community_members.error.as_deref() {
        theme::paragraph(ui, message, theme::regular(12.5), palette.danger);
    }

    let count = app.community_members.add_selected.len();
    let can_submit = !busy && count > 0;
    ui.add_space(6.0);
    ui.with_layout(super::mirror::from_end(ui, Align::Center), |ui| {
        let submit_label = if busy {
            gettext(locale, "Adding…").into_owned()
        } else if count > 0 {
            format!("{} ({count})", gettext(locale, "Add"))
        } else {
            gettext(locale, "Add").into_owned()
        };
        if ui
            .add_enabled_ui(can_submit, |ui| {
                theme::pill_button(ui, &palette, &submit_label, true)
            })
            .inner
            .clicked()
            && can_submit
        {
            let mut members: Vec<String> = app
                .community_members
                .add_selected
                .iter()
                .filter(|id| eligible_ids.contains(*id))
                .cloned()
                .collect();
            members.sort();
            app.actions.push(Action::AddCommunityMembers {
                community: community_id.to_owned(),
                members,
            });
        }
        if theme::pill_button(ui, &palette, gettext(locale, "Cancel").as_ref(), false).clicked() {
            app.actions
                .push(Action::ShowDialog(crate::model::Dialog::CommunityMembers(
                    community_id.to_owned(),
                )));
        }
    });
}

/// Confirmation dialog for removing a member from a community and all its groups.
pub fn confirm_remove_member_dialog(
    app: &mut App,
    ui: &mut egui::Ui,
    community_id: &str,
    member_id: &str,
) {
    let palette = app.palette;
    let locale = app.locale;
    let member_name = app.display_name(member_id);
    let community_name = app
        .community(community_id)
        .map(|c| c.name.clone())
        .unwrap_or_else(|| gettext(locale, "this community").into_owned());
    modal_header(app, ui, gettext(locale, "Remove from community?").as_ref());
    theme::paragraph(
        ui,
        gettext(
            locale,
            "{member} will be removed from {community} and all of its groups.",
        )
        .replace("{member}", &member_name)
        .replace("{community}", &community_name),
        theme::regular(13.0),
        palette.secondary,
    );
    if let Some(message) = app.community_members.error.as_deref() {
        theme::paragraph(ui, message, theme::regular(12.5), palette.danger);
    }

    let busy = app.community_members.busy;
    ui.add_space(6.0);
    ui.with_layout(super::mirror::from_end(ui, Align::Center), |ui| {
        let label = if busy {
            gettext(locale, "Removing…")
        } else {
            gettext(locale, "Remove")
        };
        if ui
            .add_enabled_ui(!busy, |ui| {
                super::dialogs::danger_button(ui, app, label.as_ref())
            })
            .inner
            .clicked()
            && !busy
        {
            app.actions.push(Action::ChangeCommunityMember {
                community: community_id.to_owned(),
                member: member_id.to_owned(),
                change: crate::model::CommunityMemberChange::Remove,
            });
        }
        if theme::pill_button(ui, &palette, gettext(locale, "Cancel").as_ref(), false).clicked() {
            app.actions
                .push(Action::ShowDialog(crate::model::Dialog::CommunityMembers(
                    community_id.to_owned(),
                )));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Chat, Page};
    use crate::paths::AppDirs;
    use crate::settings::Settings;

    #[test]
    fn community_subgroups_get_card_badges_and_parent_is_hidden_from_chats() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, _events) =
            App::headless(AppDirs::under(directory.path()), Settings::default());

        app.communities = vec![CommunityInfo {
            id: "comm@g.us".into(),
            name: "Rust Berlin Community".into(),
            description: Some("Community description".into()),
            participant_count: Some(43),
            subgroups: vec![
                CommunitySubgroup {
                    id: "announce@g.us".into(),
                    name: "Rust Berlin Community".into(),
                    participant_count: Some(43),
                    is_default_sub_group: true,
                    is_general_chat: false,
                    is_hidden_group: false,
                },
                CommunitySubgroup {
                    id: "sub1@g.us".into(),
                    name: "Rust Berlin".into(),
                    participant_count: Some(12),
                    is_default_sub_group: false,
                    is_general_chat: false,
                    is_hidden_group: false,
                },
            ],
        }];

        let mut parent = Chat::new("comm@g.us".into(), "Rust Berlin Community".into());
        parent.is_parent_group = true;
        parent.last_activity = 300;

        let mut announce = Chat::new("announce@g.us".into(), "Rust Berlin Community".into());
        announce.parent_group_jid = Some("comm@g.us".into());
        announce.is_default_sub_group = true;
        announce.last_activity = 200;

        let mut sub1 = Chat::new("sub1@g.us".into(), "Rust Berlin".into());
        sub1.parent_group_jid = Some("comm@g.us".into());
        sub1.last_activity = 100;

        app.chats = vec![parent.clone(), announce.clone(), sub1.clone()];

        let visible_ids: Vec<&str> = app
            .visible_chats()
            .into_iter()
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(visible_ids, vec!["announce@g.us", "sub1@g.us"]);

        assert_eq!(
            chat_badge(&app, &announce).map(|(name, _)| name),
            Some("Announcements".to_owned())
        );
        assert_eq!(
            chat_badge(&app, &sub1).map(|(name, _)| name),
            Some("Rust Berlin Community".to_owned())
        );

        // Render Communities tab list & overview without panicking
        app.page = Page::Communities;
        app.selected_community = Some("comm@g.us".into());
        let ctx = egui::Context::default();
        app.attach(&ctx);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1000.0, 700.0))),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            crate::ui::show(&mut app, ui);
        });
        output.textures_delta.clear();
        // Verify community controls registered tab stops for keyboard navigation.
        let stops = crate::ui::focus::stops(&ctx);
        assert!(
            stops
                .iter()
                .any(|(stop, _)| matches!(stop, Stop::CommunityList(_))),
            "community list controls must register tab stops"
        );
        assert!(
            stops
                .iter()
                .any(|(stop, _)| matches!(stop, Stop::CommunityOverview(_))),
            "community overview controls must register tab stops"
        );
    }

    #[test]
    fn locked_and_left_subgroups_respect_privacy_and_membership() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, _events) =
            App::headless(AppDirs::under(directory.path()), Settings::default());

        let community = CommunityInfo {
            id: "comm@g.us".into(),
            name: "Community".into(),
            description: None,
            participant_count: Some(10),
            subgroups: vec![
                CommunitySubgroup {
                    id: "ann@g.us".into(),
                    name: "Announcements".into(),
                    participant_count: Some(10),
                    is_default_sub_group: true,
                    is_general_chat: false,
                    is_hidden_group: false,
                },
                CommunitySubgroup {
                    id: "locked@g.us".into(),
                    name: "Secret Subgroup".into(),
                    participant_count: Some(3),
                    is_default_sub_group: false,
                    is_general_chat: false,
                    is_hidden_group: false,
                },
                CommunitySubgroup {
                    id: "left@g.us".into(),
                    name: "Former Subgroup".into(),
                    participant_count: Some(5),
                    is_default_sub_group: false,
                    is_general_chat: false,
                    is_hidden_group: false,
                },
            ],
        };
        app.communities = vec![community.clone()];

        let mut ann = Chat::new("ann@g.us".into(), "Announcements".into());
        ann.is_default_sub_group = true;
        ann.read_only = true;

        let mut locked = Chat::new("locked@g.us".into(), "Secret Subgroup".into());
        locked.locked = true;
        locked.unread = 4;

        let mut left = Chat::new("left@g.us".into(), "Former Subgroup".into());
        left.left = true;
        left.unread = 2;

        app.chats = vec![ann, locked, left];

        // Read-only Announcements still counts as joined; locked and left do not.
        assert!(is_joined(&app, "ann@g.us"));
        assert!(!is_joined(&app, "locked@g.us"));
        assert!(!is_joined(&app, "left@g.us"));
        assert!(is_locked(&app, "locked@g.us"));
        assert_eq!(visible_subgroups(&app, &community).len(), 2);
        assert_eq!(app.community_unread(&community), 0);

        // Private chats have no badge; community groups do.
        let dm = Chat::new("15550001111@s.whatsapp.net".into(), "Ada".into());
        assert!(chat_badge(&app, &dm).is_none());
        assert!(chat_badge(&app, &app.chats[0]).is_some());

        // Disambiguates generic "Announcements" titles with the community name.
        assert_eq!(app.chat_title(&app.chats[0]), "Community · Announcements");

        // Community parent containers can never be sent to or opened as conversations.
        let mut parent = Chat::new("comm@g.us".into(), "Community".into());
        parent.is_parent_group = true;
        assert!(!parent.can_send());
        app.chats.push(parent);

        // Opening a community overview from an open chat preserves its draft.
        let ctx = egui::Context::default();
        app.attach(&ctx);
        let run_action = |app: &mut App, action: Action| {
            app.actions.push(action);
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1000.0, 700.0))),
                    ..Default::default()
                },
                |ui| {
                    app.frame_ui(ui);
                },
            );
            output.textures_delta.clear();
        };
        app.open_chat = Some("ann@g.us".into());
        app.composer = "Unsent draft".into();
        run_action(&mut app, Action::OpenChat("comm@g.us".into()));
        assert_eq!(
            app.open_chat.as_deref(),
            Some("ann@g.us"),
            "opening a community parent container is refused"
        );
        run_action(&mut app, Action::OpenCommunity("comm@g.us".into()));
        assert_eq!(app.open_chat, None);
        assert_eq!(
            app.drafts.get("ann@g.us").map(String::as_str),
            Some("Unsent draft")
        );
        assert_eq!(app.page, Page::Communities);

        // Opening a subgroup while on Communities keeps Page::Communities active.
        run_action(&mut app, Action::OpenChat("ann@g.us".into()));
        assert_eq!(app.page, Page::Communities);
        assert_eq!(app.open_chat.as_deref(), Some("ann@g.us"));

        // The overview's header offers a way back to the community list.
        run_action(&mut app, Action::CloseChat);
        app.selected_community = Some("comm@g.us".into());
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(520.0, 640.0))),
                ..Default::default()
            },
            |ui| {
                crate::ui::show(&mut app, ui);
            },
        );
        output.textures_delta.clear();
        assert!(
            crate::ui::focus::control(&ctx, Stop::CommunityBack).is_some(),
            "the community overview must offer a Back control"
        );
    }

    #[test]
    fn truncated_card_badge_registers_a_hover_target_for_ltr_and_rtl() {
        for (name, max_width, expect_hover) in [
            (
                "Koordinasi HMIF Institut Teknologi Bandung 2026",
                96.0,
                true,
            ),
            ("مجتمع مطوري التطبيقات العربية السريعة جداً", 96.0, true),
            ("Short", 160.0, false),
        ] {
            let ctx = egui::Context::default();
            crate::theme::install(&ctx);
            let palette = Palette::dark();
            let run = |pointer: Option<egui::Pos2>| {
                let events = pointer
                    .map(|pos| vec![egui::Event::PointerMoved(pos)])
                    .unwrap_or_default();
                let mut badge_width = 0.0;
                let mut badge_id = None;
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            egui::Pos2::ZERO,
                            vec2(320.0, 120.0),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        egui::CentralPanel::default().show(ui, |ui| {
                            badge_width = paint_card_badge(
                                ui,
                                &palette,
                                name,
                                palette.accent,
                                max_width,
                                280.0,
                                40.0,
                            );
                            let pill_left = 280.0 - badge_width;
                            let pill_top: f32 = 40.0 - 9.0;
                            badge_id = Some(ui.scope_id().with((
                                "community-badge",
                                pill_left.to_bits(),
                                pill_top.to_bits(),
                            )));
                        });
                    },
                );
                output.textures_delta.clear();
                (badge_width, badge_id.expect("badge id"))
            };
            let (badge_width, _) = run(None);
            let center = pos2(280.0 - badge_width / 2.0, 40.0);
            let (_, badge_id) = run(Some(center));
            let response = ctx.read_response(badge_id);
            assert_eq!(
                response.as_ref().is_some_and(egui::Response::hovered),
                expect_hover,
                "unexpected hover registration for {name:?}"
            );
        }
    }

    #[test]
    fn partial_add_members_refusal_keeps_refused_selected_and_refreshes_roster() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, events) = App::headless(
            crate::paths::AppDirs::under(dir.path()),
            crate::settings::Settings::default(),
        );
        app.link = crate::backend::LinkStatus::Connected;
        let ctx = egui::Context::default();
        app.attach(&ctx);

        let dialog = Some(crate::model::Dialog::AddCommunityMembers(
            "comm@g.us".into(),
        ));
        let req = app.community_members.start_request(dialog.clone());
        app.dialog = dialog;
        app.community_members
            .add_selected
            .insert("ok@s.whatsapp.net".into());
        app.community_members
            .add_selected
            .insert("refused@s.whatsapp.net".into());

        events
            .send(crate::backend::Event::CommunityMembersAdded {
                request: req,
                community: "comm@g.us".into(),
                added: 1,
                refused: vec!["refused@s.whatsapp.net".into()],
                error: None,
            })
            .unwrap();
        app.background_frame(&ctx);

        assert!(!app.community_members.busy);
        assert!(app.community_members.error.is_some());
        assert!(app.community_members.loading);
        assert_eq!(
            app.community_members.add_selected,
            std::collections::HashSet::from(["refused@s.whatsapp.net".to_owned()])
        );
        assert!(app.toasts.is_empty());
    }

    #[test]
    fn stale_members_load_response_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, events) = App::headless(
            crate::paths::AppDirs::under(dir.path()),
            crate::settings::Settings::default(),
        );
        let ctx = egui::Context::default();
        app.attach(&ctx);
        app.community_members.chat = Some("comm@g.us".into());
        let req1 = app.community_members.next_load_request();
        let req2 = app.community_members.next_load_request();
        app.community_members.loading = true;

        events
            .send(crate::backend::Event::CommunityMembersLoaded {
                request: req2,
                community: "comm@g.us".into(),
                members: Ok(vec![crate::model::CommunityMember {
                    id: "15550002@s.whatsapp.net".into(),
                    is_owner: false,
                    is_admin: true,
                }]),
            })
            .unwrap();
        app.background_frame(&ctx);
        assert!(!app.community_members.loading);
        assert_eq!(app.community_members.list.len(), 1);

        app.community_members.loading = true;
        events
            .send(crate::backend::Event::CommunityMembersLoaded {
                request: req1,
                community: "comm@g.us".into(),
                members: Ok(Vec::new()),
            })
            .unwrap();
        app.background_frame(&ctx);
        assert!(app.community_members.loading);
        assert_eq!(app.community_members.list.len(), 1);
    }
}
