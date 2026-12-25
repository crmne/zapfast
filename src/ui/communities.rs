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

/// Prefers the live renamed chat title over the cached subgroup snapshot name.
fn subgroup_title(app: &App, sg: &CommunitySubgroup) -> String {
    if !sg.is_default_sub_group
        && let Some(chat) = app.chat(&sg.id)
        && !chat.name.trim().is_empty()
        && (chat.group_subject_known || chat.name != "Group")
    {
        return chat.name.clone();
    }
    sg.name.clone()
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
                    .any(|sg| app.name_matches(&subgroup_title(app, sg), &needle))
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
        .filter(|sg| needle.is_empty() || app.name_matches(&subgroup_title(app, sg), needle))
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
        subgroup_title(app, sg)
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
    if app.is_connected() && !is_announcements && app.can_manage_community(&community.id) {
        let palette = app.palette;
        egui::Popup::context_menu(&response)
            .width(200.0)
            .frame(widgets::menu_frame(&palette))
            .show(|ui| {
                let label = gettext(locale, "Remove from community");
                if widgets::menu_item(ui, &palette, Some(Icon::Trash), label.as_ref()) {
                    app.actions.push(Action::ShowDialog(
                        crate::model::Dialog::ConfirmUnlinkCommunitySubgroup {
                            community: community.id.clone(),
                            subgroup: sg.id.clone(),
                        },
                    ));
                    ui.close();
                }
            });
    }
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
                        if app.can_manage_community(&community.id) {
                            let connected = app.is_connected();
                            let add_groups_btn = ui
                                .add_enabled_ui(connected, |ui| {
                                    theme::pill_button(
                                        ui,
                                        &palette,
                                        gettext(locale, "Add groups").as_ref(),
                                        false,
                                    )
                                })
                                .inner
                                .tab_stop(next_stop(&mut overview_stop, Stop::CommunityOverview));
                            if connected && add_groups_btn.clicked() {
                                app.actions.push(Action::ShowDialog(
                                    crate::model::Dialog::LinkCommunityGroups(community.id.clone()),
                                ));
                            }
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
    let unlinking = app.unlinking_subgroups.contains(&sg.id);
    let connected = app.is_connected();
    let can_remove = connected
        && !sg.is_default_sub_group
        && app.can_manage_community(&community.id)
        && !unlinking;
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
    // Mirrored, the controls sit, and answer, at the row's left, where the
    // flip leaves them.
    let rtl = super::mirror::rtl(ui.ctx());
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(super::mirror::place(ui, button_area))
            .layout(super::mirror::end_to_start(rtl, Align::Center)),
    );
    let can_join = connected && !joining && !unlinking;
    let mut leftmost_ltr = rect.right() - row_layout::RIGHT_INSET;
    let button = super::mirror::kept(ui, || {
        let btn = child
            .add_enabled_ui(can_join, |ui| {
                theme::pill_button(ui, &palette, label.as_ref(), true)
            })
            .inner
            .tab_stop(stop);
        theme::reveal_focus(&btn);
        btn.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, can_join, format!("{label} {}", sg.name))
        });
        leftmost_ltr = leftmost_ltr.min(super::mirror::place(ui, btn.rect).left());
        if can_remove {
            let remove_label = gettext(locale, "Remove");
            let remove_full = gettext(locale, "Remove from community");
            let remove_btn = theme::pill_button(&mut child, &palette, remove_label.as_ref(), false)
                .bidi_hover_text(remove_full.as_ref());
            theme::reveal_focus(&remove_btn);
            remove_btn.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::Role::Button,
                    true,
                    format!("{remove_full} {}", sg.name),
                )
            });
            if remove_btn.clicked() {
                app.actions.push(Action::ShowDialog(
                    crate::model::Dialog::ConfirmUnlinkCommunitySubgroup {
                        community: community.id.clone(),
                        subgroup: sg.id.clone(),
                    },
                ));
            }
            leftmost_ltr = leftmost_ltr.min(super::mirror::place(ui, remove_btn.rect).left());
        }
        btn
    });
    if can_join && button.clicked() {
        app.actions.push(Action::JoinCommunitySubgroup {
            community: community.id.clone(),
            subgroup: sg.id.clone(),
        });
    }
    let left = rect.left() + row_layout::TEXT_LEFT;
    let right = leftmost_ltr - 8.0;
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

/// Modal dialog for linking existing standalone groups into a community.
pub fn link_groups_dialog(app: &mut App, ui: &mut egui::Ui, community_id: &str) {
    let palette = app.palette;
    let locale = app.locale;
    let community_name = app
        .community(community_id)
        .map(|c| c.name.clone())
        .unwrap_or_else(|| gettext(locale, "Community").into_owned());
    modal_header(app, ui, gettext(locale, "Add existing groups").as_ref());

    let max_modal = (ui.ctx().content_rect().height() - 56.0).max(120.0);
    let footer_reserve = if app.subgroup_link.error.is_some() {
        92.0
    } else {
        52.0
    };
    let body_max = (max_modal - 36.0 - footer_reserve).max(48.0);
    let list_max = 280.0_f32.min((body_max - 110.0).max(68.0));

    let busy = app.subgroup_link.busy;
    let mut eligible_ids = std::collections::HashSet::new();
    egui::ScrollArea::vertical()
        .id_salt(("link-community-groups-body", community_id))
        .max_height(body_max)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            theme::paragraph(
                ui,
                gettext(locale, "Choose groups you administer to add to {name}.")
                    .replace("{name}", &community_name),
                theme::regular(13.0),
                palette.secondary,
            );

            let mut search = std::mem::take(&mut app.subgroup_link.search);
            widgets::search_field(
                ui,
                locale,
                &palette,
                egui::Id::unique(("link-community-groups-search", community_id)),
                &mut search,
                gettext(locale, "Search groups").as_ref(),
                ui.available_width(),
            );
            app.subgroup_link.search = search;

            let needle = crate::util::search_key(app.subgroup_link.search.trim());
            let linkable = app.linkable_groups_for_community();
            eligible_ids = linkable
                .iter()
                .filter(|chat| chat.can_manage_group())
                .map(|chat| chat.id.clone())
                .collect();
            let mut candidates: Vec<(String, String, usize, bool)> = linkable
                .into_iter()
                .filter_map(|chat| {
                    let title = app.chat_title(chat);
                    if !needle.is_empty() && !app.name_matches(&title, &needle) {
                        return None;
                    }
                    Some((
                        chat.id.clone(),
                        title,
                        chat.participants.len(),
                        chat.can_manage_group(),
                    ))
                })
                .collect();
            app.subgroup_link
                .selected
                .retain(|id| eligible_ids.contains(id));
            candidates.sort_by(|a, b| {
                let a_sel = a.3 && app.subgroup_link.selected.contains(&a.0);
                let b_sel = b.3 && app.subgroup_link.selected.contains(&b.0);
                b_sel
                    .cmp(&a_sel)
                    .then_with(|| b.3.cmp(&a.3))
                    .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
                    .then_with(|| a.0.cmp(&b.0))
            });

            if candidates.is_empty() {
                widgets::empty_state(
                    ui,
                    &palette,
                    Icon::Users,
                    gettext(locale, "No eligible groups").as_ref(),
                    gettext(
                        locale,
                        "Standalone groups that are not already in a community appear here.",
                    )
                    .as_ref(),
                );
            } else {
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    egui::ScrollArea::vertical()
                        .id_salt(("link-community-groups-list", community_id))
                        .max_height(list_max)
                        .auto_shrink([false, true])
                        .show_rows(ui, 42.0, candidates.len(), |ui, range| {
                            for (id, title, members, is_admin) in &candidates[range] {
                                let selectable = !busy && *is_admin;
                                let selected = *is_admin && app.subgroup_link.selected.contains(id);
                                let resp = super::mirror::row(ui, |ui| {
                                    let sense = if selectable {
                                        Sense::click()
                                    } else {
                                        Sense::hover()
                                    };
                                    let (rect, resp) = ui.allocate_exact_size(
                                        vec2(ui.available_width(), 42.0),
                                        sense,
                                    );
                                    let resp = if selectable {
                                        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
                                    } else {
                                        resp
                                    };
                                    resp.widget_info(|| {
                                        egui::WidgetInfo::selected(
                                            egui::Role::Button,
                                            selectable,
                                            selected,
                                            title,
                                        )
                                    });
                                    if ui.is_rect_visible(rect) {
                                        let fill = if selected {
                                            palette.surface_active
                                        } else if selectable && resp.hovered() {
                                            palette.surface_hover
                                        } else {
                                            Color32::TRANSPARENT
                                        };
                                        if fill != Color32::TRANSPARENT {
                                            ui.painter().rect_filled(rect, 8.0, fill);
                                        }
                                        let picture = app.avatar(id);
                                        let avatar_rect = Rect::from_center_size(
                                            pos2(rect.left() + 20.0, rect.center().y),
                                            Vec2::splat(30.0),
                                        );
                                        widgets::paint_avatar(
                                            ui,
                                            &palette,
                                            avatar_rect,
                                            title,
                                            id,
                                            picture.as_deref(),
                                        );
                                        let check_rect = Rect::from_center_size(
                                            pos2(rect.right() - 18.0, rect.center().y),
                                            Vec2::splat(18.0),
                                        );
                                        if selected {
                                            ui.painter().circle_filled(
                                                check_rect.center(),
                                                9.0,
                                                palette.accent,
                                            );
                                            theme::paint_icon(
                                                ui,
                                                Icon::Check,
                                                check_rect,
                                                12.0,
                                                palette.on_accent,
                                            );
                                        } else {
                                            let stroke_color = if *is_admin {
                                                palette.outline
                                            } else {
                                                palette.outline.gamma_multiply(0.45)
                                            };
                                            ui.painter().circle_stroke(
                                                check_rect.center(),
                                                8.5,
                                                Stroke::new(1.2, stroke_color),
                                            );
                                        }
                                        let left = rect.left() + 42.0;
                                        let right = check_rect.left() - 8.0;
                                        let title_color = if *is_admin {
                                            palette.text
                                        } else {
                                            palette.secondary
                                        };
                                        let title_line = widgets::line(
                                            ui,
                                            title,
                                            theme::medium(13.0),
                                            title_color,
                                            (right - left).max(20.0),
                                            1,
                                        );
                                        title_line.paint(
                                            ui,
                                            pos2(left, rect.top() + 5.0),
                                            title_color,
                                        );
                                        let members_label = members_count_label(locale, *members);
                                        let subtitle = if *is_admin {
                                            members_label
                                        } else {
                                            format!(
                                                "{members_label} · {}",
                                                gettext(locale, "Admin required")
                                            )
                                        };
                                        let sub_line = widgets::line(
                                            ui,
                                            &subtitle,
                                            theme::regular(11.5),
                                            palette.dim,
                                            (right - left).max(20.0),
                                            1,
                                        );
                                        sub_line.paint(
                                            ui,
                                            pos2(left, rect.top() + 23.0),
                                            palette.dim,
                                        );
                                    }
                                    resp
                                });
                                if selectable && resp.clicked() {
                                    if selected {
                                        app.subgroup_link.selected.remove(id);
                                    } else {
                                        app.subgroup_link.selected.insert(id.clone());
                                    }
                                }
                            }
                        });
                });
            }
        });

    if let Some(message) = app.subgroup_link.error.as_deref() {
        theme::paragraph(ui, message, theme::regular(12.5), palette.danger);
    }

    let selected_count = app.subgroup_link.selected.len();
    let can_submit = !busy && selected_count > 0;
    ui.add_space(6.0);
    ui.with_layout(super::mirror::from_end(ui, Align::Center), |ui| {
        let submit_label = if busy {
            gettext(locale, "Adding…").into_owned()
        } else if selected_count > 0 {
            format!("{} ({selected_count})", gettext(locale, "Add"))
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
            let mut subgroups: Vec<String> = app
                .subgroup_link
                .selected
                .iter()
                .filter(|id| eligible_ids.contains(*id))
                .cloned()
                .collect();
            subgroups.sort();
            app.actions.push(Action::LinkCommunitySubgroups {
                community: community_id.to_owned(),
                subgroups,
            });
        }
        if theme::pill_button(ui, &palette, gettext(locale, "Cancel").as_ref(), false).clicked() {
            app.actions.push(Action::CloseDialog);
        }
    });
}

/// Confirmation dialog for unlinking a subgroup from a community.
pub fn confirm_unlink_dialog(
    app: &mut App,
    ui: &mut egui::Ui,
    community_id: &str,
    subgroup_id: &str,
) {
    let palette = app.palette;
    let locale = app.locale;
    let group_name = app
        .chat(subgroup_id)
        .map(|chat| app.chat_title(chat))
        .or_else(|| {
            app.community(community_id)
                .and_then(|c| c.subgroups.iter().find(|sg| sg.id == subgroup_id))
                .map(|sg| sg.name.clone())
        })
        .unwrap_or_else(|| subgroup_id.to_owned());

    modal_header(
        app,
        ui,
        gettext(locale, "Remove group from community?").as_ref(),
    );
    theme::paragraph(
        ui,
        gettext(
            locale,
            "{group} will stay as a standalone group and will no longer be linked to this community.",
        )
        .replace("{group}", &group_name),
        theme::regular(13.0),
        palette.secondary,
    );
    let busy = app.subgroup_link.busy;
    ui.add_enabled_ui(!busy, |ui| {
        ui.checkbox(
            &mut app.subgroup_link.remove_orphans,
            egui::RichText::new(
                gettext(locale, "Remove members who are only in this group").as_ref(),
            )
            .font(theme::regular(13.0))
            .color(palette.text),
        );
    });
    if let Some(message) = app.subgroup_link.error.as_deref() {
        theme::paragraph(ui, message, theme::regular(12.5), palette.danger);
    }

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
            app.actions.push(Action::UnlinkCommunitySubgroup {
                community: community_id.to_owned(),
                subgroup: subgroup_id.to_owned(),
                remove_orphan_members: app.subgroup_link.remove_orphans,
            });
        }
        if theme::pill_button(ui, &palette, gettext(locale, "Cancel").as_ref(), false).clicked() {
            app.actions.push(Action::CloseDialog);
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
    fn subgroup_title_prefers_live_renamed_chat_name() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, _events) = App::headless(
            crate::paths::AppDirs::under(dir.path()),
            crate::settings::Settings::default(),
        );
        let mut chat = Chat::new("sub@g.us".into(), "Updated Group Name".into());
        chat.group_subject_known = true;
        app.chats.push(chat);
        let sg = CommunitySubgroup {
            id: "sub@g.us".into(),
            name: "Stale Snapshot Name".into(),
            participant_count: Some(4),
            is_default_sub_group: false,
            is_general_chat: false,
            is_hidden_group: false,
        };
        assert_eq!(subgroup_title(&app, &sg), "Updated Group Name");
    }

    #[test]
    fn pending_unlink_blocks_join_for_same_subgroup() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, _events) = App::headless(
            crate::paths::AppDirs::under(dir.path()),
            crate::settings::Settings::default(),
        );
        app.link = crate::backend::LinkStatus::Connected;
        app.unlinking_subgroups.insert("sub@g.us".into());
        let ctx = egui::Context::default();
        app.attach(&ctx);
        app.actions.push(Action::JoinCommunitySubgroup {
            community: "comm@g.us".into(),
            subgroup: "sub@g.us".into(),
        });
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 600.0))),
                ..Default::default()
            },
            |ui| app.frame_ui(ui),
        );
        out.textures_delta.clear();
        assert!(
            !app.joining_subgroups.contains("sub@g.us"),
            "joining a subgroup that is currently being unlinked must be blocked"
        );
    }
}
