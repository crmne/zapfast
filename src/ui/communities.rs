//! WhatsApp Communities tab, overview pane, header switcher popup, and info card.

use egui::{
    Align, Color32, CornerRadius, Frame, Layout, Margin, Rect, Sense, Stroke, Vec2, pos2, vec2,
};

use crate::app::App;
use crate::i18n::{Locale, gettext, ngettext};
use crate::model::{Action, Chat, CommunityInfo, CommunitySubgroup, Dialog};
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

/// Returns the live title for a community subgroup, preferring the synced chat
/// subject when available so group renames reflect immediately in Communities.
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
            if app.is_connected() {
                ui.add_space(12.0);
                ui.vertical_centered(|ui| {
                    let btn = theme::pill_button(
                        ui,
                        &palette,
                        gettext(locale, "New community").as_ref(),
                        true,
                    )
                    .tab_stop(Stop::CommunityList(0));
                    theme::reveal_focus(&btn);
                    if btn.clicked() {
                        app.actions
                            .push(Action::ShowDialog(Dialog::CreateCommunity));
                    }
                });
            }
        }
        return;
    }

    let needle = crate::util::search_key(app.communities_search.trim());
    let mut keyed: Vec<(CommunityInfo, Option<usize>, i64, String)> = app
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
        .map(|community| {
            let pin = app.pinned_community_index(&community.id);
            let activity = if pin.is_some() {
                0
            } else {
                app.community_last_activity(community)
            };
            let lower = community.name.to_lowercase();
            (community.clone(), pin, activity, lower)
        })
        .collect();
    keyed.sort_by(|a, b| match (a.1, b.1) {
        (Some(ai), Some(bi)) => ai.cmp(&bi),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => b.2.cmp(&a.2).then_with(|| a.3.cmp(&b.3)),
    });
    let communities: Vec<CommunityInfo> = keyed.into_iter().map(|(c, _, _, _)| c).collect();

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

    let pinned_count = communities
        .iter()
        .filter(|c| app.is_community_pinned(&c.id))
        .count();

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
                let can_move_up = needle.is_empty() && index < pinned_count && index > 0;
                let can_move_down =
                    needle.is_empty() && index < pinned_count && index + 1 < pinned_count;
                community_rows(
                    app,
                    ui,
                    community,
                    &needle,
                    can_move_up,
                    can_move_down,
                    &mut stop_index,
                );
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

/// Stable id of a community row's collapse/expand chevron toggle.
pub fn community_collapse_toggle_id(id: &str) -> egui::Id {
    egui::Id::unique(("community-collapse-toggle", id))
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
    collapse_toggle: Option<(egui::Id, bool)>,
    selected: bool,
    enabled: bool,
    stop: Stop,
}

fn entry_row(app: &mut App, ui: &mut egui::Ui, entry: Entry<'_>) -> (egui::Response, bool) {
    let palette = app.palette;
    let (rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), theme::ROW_HEIGHT),
        Sense::hover(),
    );
    let sense = if entry.enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, entry.id, sense);
    let response = if entry.enabled {
        let response = response
            .tab_stop(entry.stop)
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        theme::reveal_focus(&response);
        response
    } else {
        response
    };
    let spoken = if entry.line.is_empty() {
        entry.title.to_owned()
    } else {
        format!("{}, {}", entry.title, entry.line)
    };
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Button,
            ui.is_enabled() && entry.enabled,
            entry.selected,
            spoken.as_str(),
        )
    });
    if !ui.is_rect_visible(rect) {
        return (response, false);
    }
    if entry.selected {
        widgets::row_highlight(ui, &palette, rect, palette.surface_active);
    } else if entry.enabled && response.hovered() {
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
    let stamp = ui.painter().layout_no_wrap(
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
    let mut toggle_clicked = false;
    if let Some((toggle_id, collapsed)) = entry.collapse_toggle {
        let toggle_rect =
            Rect::from_center_size(pos2(line_right - 11.0, line_y + 8.0), Vec2::splat(22.0));
        ui.ctx()
            .data_mut(|data| data.insert_temp(toggle_id, Some(toggle_rect)));
        let toggle_response = ui
            .interact(toggle_rect, toggle_id, Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let toggle_label = if collapsed {
            gettext(app.locale, "Expand")
        } else {
            gettext(app.locale, "Collapse")
        };
        toggle_response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), toggle_label.as_ref())
        });
        if toggle_response.is_pointer_button_down_on() {
            ui.painter()
                .circle_filled(toggle_rect.center(), 11.0, palette.surface_active);
        } else if toggle_response.hovered() {
            ui.painter()
                .circle_filled(toggle_rect.center(), 11.0, palette.surface_hover);
        }
        let icon = if collapsed {
            Icon::ChevronRight
        } else {
            Icon::ChevronDown
        };
        let icon_color = if toggle_response.hovered() {
            palette.text
        } else {
            palette.dim
        };
        icon.image(icon_color, 14.0).paint_at(
            ui,
            Rect::from_center_size(toggle_rect.center(), Vec2::splat(14.0)),
        );
        toggle_clicked = toggle_response
            .on_hover_text(toggle_label.as_ref())
            .clicked();
        line_right -= 24.0;
    }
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
    (response, toggle_clicked)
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
#[allow(clippy::too_many_arguments)]
fn community_rows(
    app: &mut App,
    ui: &mut egui::Ui,
    community: &CommunityInfo,
    needle: &str,
    can_move_up: bool,
    can_move_down: bool,
    stop_index: &mut u16,
) {
    let palette = app.palette;
    let locale = app.locale;
    let visible_count = visible_subgroups(app, community).len();
    let unread = app.community_unread(community);
    let pinned = app.is_community_pinned(&community.id);
    let searching = !needle.is_empty();
    let collapsed = !searching && app.is_community_collapsed(&community.id);
    let last_activity = app.community_last_activity(community);
    let stamp = if last_activity > 0 {
        crate::util::chat_stamp(locale, last_activity)
    } else {
        String::new()
    };
    let mut meta = community_meta(locale, visible_count, community.participant_count);
    if pinned {
        meta = format!("{} · {meta}", gettext(locale, "Pinned"));
    }
    let (response, toggle_clicked) = entry_row(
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
            stamp,
            unread: (unread > 0).then(|| (u32::try_from(unread).unwrap_or(u32::MAX), false, false)),
            collapse_toggle: (!searching)
                .then_some((community_collapse_toggle_id(&community.id), collapsed)),
            selected: app.selected_community.as_deref() == Some(community.id.as_str())
                && app.open_chat.is_none(),
            enabled: true,
            stop: next_stop(stop_index, Stop::CommunityList),
        },
    );
    egui::Popup::context_menu(&response)
        .width(196.0)
        .frame(widgets::menu_frame(&palette))
        .show(|ui| {
            let (pin_icon, pin_label) = if pinned {
                (Icon::PinOff, gettext(locale, "Unpin community"))
            } else {
                (Icon::Pin, gettext(locale, "Pin community"))
            };
            if widgets::menu_item(ui, &palette, Some(pin_icon), pin_label.as_ref()) {
                app.actions
                    .push(Action::TogglePinCommunity(community.id.clone()));
                ui.close();
            }
            if can_move_up
                && widgets::menu_item(
                    ui,
                    &palette,
                    Some(Icon::ChevronUp),
                    gettext(locale, "Move up").as_ref(),
                )
            {
                app.actions.push(Action::MovePinnedCommunity {
                    community: community.id.clone(),
                    up: true,
                });
                ui.close();
            }
            if can_move_down
                && widgets::menu_item(
                    ui,
                    &palette,
                    Some(Icon::ChevronDown),
                    gettext(locale, "Move down").as_ref(),
                )
            {
                app.actions.push(Action::MovePinnedCommunity {
                    community: community.id.clone(),
                    up: false,
                });
                ui.close();
            }
            if !searching {
                let (fold_icon, fold_label) = if collapsed {
                    (Icon::ChevronDown, gettext(locale, "Expand"))
                } else {
                    (Icon::ChevronUp, gettext(locale, "Collapse"))
                };
                if widgets::menu_item(ui, &palette, Some(fold_icon), fold_label.as_ref()) {
                    app.actions
                        .push(Action::ToggleCollapseCommunity(community.id.clone()));
                    ui.close();
                }
            }
            widgets::menu_separator(ui, &palette);
            if widgets::menu_item(
                ui,
                &palette,
                Some(Icon::ChevronRight),
                gettext(locale, "Open overview").as_ref(),
            ) {
                app.actions
                    .push(Action::OpenCommunity(community.id.clone()));
                ui.close();
            }
        });
    if toggle_clicked {
        app.actions
            .push(Action::ToggleCollapseCommunity(community.id.clone()));
    } else if response.clicked() {
        app.actions
            .push(Action::OpenCommunity(community.id.clone()));
    }

    if collapsed {
        return;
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
    text.split_whitespace().collect::<Vec<_>>().join(" ")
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
    let palette = app.palette;
    let locale = app.locale;
    let chat = visible_chat(app, &sg.id).filter(|c| !c.left).cloned();
    let joined = chat.is_some();
    let connected = app.is_connected();
    let can_activate = joined || connected;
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
        None if !connected => gettext(locale, "Connect to join").into_owned(),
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
    let (response, _) = entry_row(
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
                    name: &title,
                    id: &sg.id,
                }
            },
            title: &title,
            line: &line,
            stamp,
            unread: chat
                .as_ref()
                .map(|c| (c.unread, c.marked_unread, c.muted(crate::util::now()))),
            collapse_toggle: None,
            selected: app.open_chat.as_deref() == Some(sg.id.as_str()),
            enabled: can_activate,
            stop,
        },
    );
    if connected && !is_announcements && app.can_manage_community(&community.id) {
        egui::Popup::context_menu(&response)
            .width(200.0)
            .frame(widgets::menu_frame(&palette))
            .show(|ui| {
                let label = gettext(locale, "Remove from community");
                if widgets::menu_item(ui, &palette, Some(Icon::Trash), label.as_ref()) {
                    app.actions
                        .push(Action::ShowDialog(Dialog::ConfirmUnlinkCommunitySubgroup {
                            community: community.id.clone(),
                            subgroup: sg.id.clone(),
                        }));
                    ui.close();
                }
            });
    }
    if can_activate && response.clicked() {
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
                ui.add_space(room.left);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_space(room.right);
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
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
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
                            Layout::top_down(Align::Min),
                            |ui| {
                                widgets::rich_text(
                                    ui,
                                    &community.name,
                                    theme::semibold(15.0),
                                    palette.text,
                                );
                                ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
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

                    let can_manage = app.can_manage_community(&community.id);
                    let connected = app.is_connected();
                    let pinned = app.is_community_pinned(&community.id);

                    // Primary action toolbar (single row; secondary & danger actions live in overflow menu)
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                        if let Some(announce) = visible_announcements(app, &community) {
                            let joined_announce = is_joined(app, &announce.id);
                            let can_open_announce = joined_announce || connected;
                            let announce_label = if joined_announce {
                                gettext(locale, "Open Announcements")
                            } else {
                                gettext(locale, "Join Announcements")
                            };
                            let btn = ui
                                .add_enabled_ui(can_open_announce, |ui| {
                                    theme::pill_button(ui, &palette, announce_label.as_ref(), true)
                                })
                                .inner
                                .tab_stop(next_stop(&mut overview_stop, Stop::CommunityOverview));
                            if can_open_announce && btn.clicked() {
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
                        let members_label = match community.participant_count {
                            Some(n) => format!("{} ({n})", gettext(locale, "Members")),
                            None => gettext(locale, "Members").into_owned(),
                        };
                        let members_btn = theme::pill_button(ui, &palette, &members_label, false)
                            .tab_stop(next_stop(&mut overview_stop, Stop::CommunityOverview));
                        if members_btn.clicked() {
                            app.actions
                                .push(Action::ShowDialog(Dialog::CommunityMembers(
                                    community.id.clone(),
                                )));
                        }
                        if connected {
                            let add_existing_btn = theme::pill_button(
                                ui,
                                &palette,
                                gettext(locale, "Add groups").as_ref(),
                                false,
                            )
                            .tab_stop(next_stop(&mut overview_stop, Stop::CommunityOverview));
                            if add_existing_btn.clicked() {
                                app.actions
                                    .push(Action::ShowDialog(Dialog::LinkCommunityGroups(
                                        community.id.clone(),
                                    )));
                            }
                            let new_group_btn = theme::pill_button(
                                ui,
                                &palette,
                                gettext(locale, "New group").as_ref(),
                                false,
                            )
                            .tab_stop(next_stop(&mut overview_stop, Stop::CommunityOverview));
                            if new_group_btn.clicked() {
                                app.actions.push(Action::ShowDialog(
                                    Dialog::CreateCommunitySubgroup(community.id.clone()),
                                ));
                            }
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let more_btn = theme::icon_button(
                                ui,
                                Icon::Ellipsis,
                                18.0,
                                palette.secondary,
                                palette.text,
                                gettext(locale, "Community options").as_ref(),
                            )
                            .tab_stop(next_stop(&mut overview_stop, Stop::CommunityOverview));
                            let edit_label = gettext(locale, "Edit community info");
                            let pin_label = if pinned {
                                gettext(locale, "Unpin community")
                            } else {
                                gettext(locale, "Pin community")
                            };
                            let refresh_label = if app.communities_loading {
                                gettext(locale, "Refreshing…")
                            } else {
                                gettext(locale, "Refresh")
                            };
                            let deactivate_label = gettext(locale, "Deactivate community");
                            let mut width_labels: Vec<&str> =
                                vec![pin_label.as_ref(), refresh_label.as_ref()];
                            if can_manage && connected {
                                width_labels.push(edit_label.as_ref());
                                width_labels.push(deactivate_label.as_ref());
                            }
                            let menu_w = widgets::menu_width(ui, &width_labels, true);
                            egui::Popup::menu(&more_btn)
                                .width(menu_w)
                                .frame(widgets::menu_frame(&palette))
                                .show(|ui| {
                                    if can_manage
                                        && connected
                                        && widgets::menu_item(
                                            ui,
                                            &palette,
                                            Some(Icon::Pencil),
                                            edit_label.as_ref(),
                                        )
                                    {
                                        app.actions.push(Action::ShowDialog(
                                            Dialog::EditCommunityInfo(community.id.clone()),
                                        ));
                                        ui.close();
                                    }
                                    let pin_icon = if pinned { Icon::PinOff } else { Icon::Pin };
                                    if widgets::menu_item(
                                        ui,
                                        &palette,
                                        Some(pin_icon),
                                        pin_label.as_ref(),
                                    ) {
                                        app.actions
                                            .push(Action::TogglePinCommunity(community.id.clone()));
                                        ui.close();
                                    }
                                    if widgets::menu_item_enabled(
                                        ui,
                                        &palette,
                                        Some(Icon::Refresh),
                                        refresh_label.as_ref(),
                                        connected && !app.communities_loading,
                                    ) {
                                        app.actions.push(Action::RefreshCommunities);
                                        ui.close();
                                    }
                                    if can_manage && connected {
                                        widgets::menu_separator(ui, &palette);
                                        if widgets::menu_item(
                                            ui,
                                            &palette,
                                            Some(Icon::Trash),
                                            deactivate_label.as_ref(),
                                        ) {
                                            app.actions.push(Action::ShowDialog(
                                                Dialog::ConfirmDeactivateCommunity(
                                                    community.id.clone(),
                                                ),
                                            ));
                                            ui.close();
                                        }
                                    }
                                });
                        });
                    });

                    // Description card (with inline edit affordance for community admins)
                    if let Some(description) = community
                        .description
                        .as_deref()
                        .filter(|d| !d.trim().is_empty())
                    {
                        ui.add_space(SECTION_GAP);
                        Frame::new()
                            .fill(palette.surface)
                            .stroke(Stroke::new(1.0, palette.outline))
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(Margin::symmetric(14, 12))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        theme::paragraph(
                                            ui,
                                            description,
                                            theme::regular(13.5),
                                            palette.secondary,
                                        );
                                    });
                                    if can_manage && connected {
                                        ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                                            if theme::icon_button(
                                                ui,
                                                Icon::Pencil,
                                                15.0,
                                                palette.dim,
                                                palette.text,
                                                gettext(locale, "Edit community info").as_ref(),
                                            )
                                            .tab_stop(next_stop(
                                                &mut overview_stop,
                                                Stop::CommunityOverview,
                                            ))
                                            .clicked()
                                            {
                                                app.actions.push(Action::ShowDialog(
                                                    Dialog::EditCommunityInfo(community.id.clone()),
                                                ));
                                            }
                                        });
                                    }
                                });
                            });
                    } else if can_manage && connected {
                        ui.add_space(SECTION_GAP);
                        Frame::new()
                            .fill(palette.surface)
                            .stroke(Stroke::new(1.0, palette.outline))
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(Margin::symmetric(14, 10))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    theme::text(
                                        ui,
                                        gettext(locale, "Add a community description").as_ref(),
                                        theme::regular(13.0),
                                        palette.dim,
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if theme::icon_button(
                                            ui,
                                            Icon::Pencil,
                                            15.0,
                                            palette.secondary,
                                            palette.text,
                                            gettext(locale, "Edit community info").as_ref(),
                                        )
                                        .tab_stop(next_stop(
                                            &mut overview_stop,
                                            Stop::CommunityOverview,
                                        ))
                                        .clicked()
                                        {
                                            app.actions.push(Action::ShowDialog(
                                                Dialog::EditCommunityInfo(community.id.clone()),
                                            ));
                                        }
                                    });
                                });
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
                            unjoined_subgroup_row(
                                app,
                                ui,
                                &community,
                                sg,
                                can_manage,
                                &mut overview_stop,
                            );
                        }
                    }

                    ui.add_space(20.0);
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
    can_manage: bool,
    overview_stop: &mut u16,
) {
    let palette = app.palette;
    let locale = app.locale;
    let joining = app.joining_subgroups.contains(&sg.id);
    let unlinking = app.unlinking_subgroups.contains(&sg.id);
    let connected = app.is_connected();
    let can_join = !joining && !unlinking && connected;
    let show_remove = can_manage && connected && !joining && !unlinking && !sg.is_default_sub_group;
    let remove_stop = show_remove.then(|| next_stop(overview_stop, Stop::CommunityOverview));
    let join_stop = next_stop(overview_stop, Stop::CommunityOverview);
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
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(button_area)
            .layout(Layout::right_to_left(Align::Center)),
    );
    child.spacing_mut().item_spacing.x = 8.0;
    let button = child
        .add_enabled_ui(can_join, |ui| {
            theme::pill_button(ui, &palette, label.as_ref(), can_join)
        })
        .inner
        .tab_stop(join_stop);
    theme::reveal_focus(&button);
    button.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, can_join, format!("{label} {}", sg.name))
    });
    if can_join && button.clicked() {
        app.actions.push(Action::JoinCommunitySubgroup {
            community: community.id.clone(),
            subgroup: sg.id.clone(),
        });
    }
    let mut text_right = button.rect.left() - 8.0;
    if let Some(stop) = remove_stop {
        let remove_label = gettext(locale, "Remove");
        let remove_full = gettext(locale, "Remove from community");
        let remove_button = theme::pill_button(&mut child, &palette, remove_label.as_ref(), false)
            .tab_stop(stop)
            .on_hover_text(remove_full.as_ref());
        theme::reveal_focus(&remove_button);
        remove_button.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                true,
                format!("{remove_full} {}", sg.name),
            )
        });
        if remove_button.clicked() {
            app.actions
                .push(Action::ShowDialog(Dialog::ConfirmUnlinkCommunitySubgroup {
                    community: community.id.clone(),
                    subgroup: sg.id.clone(),
                }));
        }
        text_right = remove_button.rect.left() - 8.0;
    }
    let left = rect.left() + row_layout::TEXT_LEFT;
    let right = text_right;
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
    let connected = app.is_connected();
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
        ui.vertical(|ui| {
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
                let can_activate = joined || connected;
                let sense = if can_activate {
                    Sense::click()
                } else {
                    Sense::hover()
                };
                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 42.0), sense);
                theme::reveal_focus(&resp);
                let title_text = if sg.is_default_sub_group {
                    gettext(locale, "Announcements").into_owned()
                } else {
                    sg.name.clone()
                };
                resp.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::Role::Button,
                        ui.is_enabled() && can_activate,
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
                    } else if can_activate && (resp.hovered() || resp.has_focus()) {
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
                        let tag_color = if connected {
                            palette.accent
                        } else {
                            palette.dim
                        };
                        let tag = ui.painter().layout_no_wrap(
                            gettext(locale, "Join").into_owned(),
                            theme::medium(11.0),
                            tag_color,
                        );
                        ui.painter().galley(
                            pos2(
                                badge_right - tag.size().x,
                                rect.center().y - tag.size().y / 2.0,
                            ),
                            tag.clone(),
                            tag_color,
                        );
                        badge_right -= tag.size().x + 8.0;
                    }

                    let title_color = if can_activate {
                        palette.text
                    } else {
                        palette.dim
                    };
                    let title = widgets::line(
                        ui,
                        &title_text,
                        theme::medium(12.5),
                        title_color,
                        (badge_right - left).max(30.0),
                        1,
                    );
                    title.paint(ui, pos2(left, rect.top() + 5.0), title_color);

                    let sub = if let Some(c) = chat {
                        c.last
                            .as_ref()
                            .map(|last| last_message_preview(app, last))
                            .unwrap_or_default()
                    } else if !connected {
                        gettext(locale, "Connect to join").into_owned()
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
                let resp = if can_activate {
                    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
                } else {
                    resp
                };
                if can_activate && resp.clicked() {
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
    let connected = app.is_connected();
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
                ui.vertical(|ui| {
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

            if !is_announcements && let Some(announce) = visible_announcements(app, community) {
                let joined_announce = is_joined(app, &announce.id);
                let can_activate = joined_announce || connected;
                let label = if joined_announce {
                    gettext(locale, "Open Announcements")
                } else {
                    gettext(locale, "Join Announcements")
                };
                if ui
                    .add_enabled_ui(can_activate, |ui| {
                        widgets::menu_item(ui, &palette, Some(Icon::Bell), label.as_ref())
                    })
                    .inner
                    && can_activate
                {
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
                    let can_activate = joined || connected;
                    let label = if joined {
                        sg.name.clone()
                    } else {
                        format!("{} ({})", sg.name, gettext(locale, "Join"))
                    };
                    if ui
                        .add_enabled_ui(can_activate, |ui| {
                            widgets::menu_item(ui, &palette, Some(Icon::Users), &label)
                        })
                        .inner
                        && can_activate
                    {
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
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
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

fn modal_error(ui: &mut egui::Ui, palette: &Palette, error: Option<&str>) {
    if let Some(message) = error {
        theme::paragraph(ui, message, theme::regular(12.5), palette.danger);
    }
}

/// Modal dialog for creating a new WhatsApp Community.
pub fn create_dialog(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let locale = app.locale;
    modal_header(app, ui, gettext(locale, "New community").as_ref());
    theme::paragraph(
        ui,
        gettext(
            locale,
            "Bring related groups together and send announcements to everyone at once.",
        )
        .as_ref(),
        theme::regular(13.0),
        palette.secondary,
    );

    let busy = app.community_ui.busy;
    ui.add_space(4.0);
    theme::text(
        ui,
        gettext(locale, "Community name").as_ref(),
        theme::medium(12.5),
        palette.secondary,
    );
    let mut name = std::mem::take(&mut app.community_ui.create_name);
    let name_frame = Frame::new()
        .fill(palette.surface)
        .stroke(Stroke::new(1.0, palette.outline))
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.add_enabled(
                !busy,
                egui::TextEdit::singleline(&mut name)
                    .id(egui::Id::unique("create-community-name"))
                    .hint_text(
                        egui::RichText::new(gettext(locale, "e.g. Product Team").as_ref())
                            .color(palette.dim)
                            .font(theme::regular(13.5)),
                    )
                    .font(theme::regular(13.5))
                    .text_color(palette.text)
                    .frame(Frame::NONE)
                    .char_limit(100)
                    .desired_width(f32::INFINITY),
            )
        });
    theme::focus_outline(
        ui,
        name_frame.inner.id,
        name_frame.response.rect,
        f32::from(theme::RADIUS),
    );
    app.community_ui.create_name = name;

    ui.add_space(4.0);
    theme::text(
        ui,
        gettext(locale, "Description (optional)").as_ref(),
        theme::medium(12.5),
        palette.secondary,
    );
    let mut description = std::mem::take(&mut app.community_ui.create_description);
    let max_modal = (ui.ctx().content_rect().height() - 56.0).max(160.0);
    let desc_max = (max_modal - 190.0).clamp(52.0, 96.0);
    let desc_frame = Frame::new()
        .fill(palette.surface)
        .stroke(Stroke::new(1.0, palette.outline))
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("create-community-description-scroll")
                .max_height(desc_max)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.add_enabled(
                        !busy,
                        egui::TextEdit::multiline(&mut description)
                            .id(egui::Id::unique("create-community-description"))
                            .hint_text(
                                egui::RichText::new(
                                    gettext(locale, "What is this community about?").as_ref(),
                                )
                                .color(palette.dim)
                                .font(theme::regular(13.5)),
                            )
                            .font(theme::regular(13.5))
                            .text_color(palette.text)
                            .frame(Frame::NONE)
                            .char_limit(crate::model::GROUP_DESCRIPTION_LIMIT)
                            .desired_rows(3)
                            .desired_width(f32::INFINITY),
                    )
                })
                .inner
        });
    theme::focus_outline(
        ui,
        desc_frame.inner.id,
        desc_frame.response.rect,
        f32::from(theme::RADIUS),
    );
    app.community_ui.create_description = description;

    ui.add_space(2.0);
    ui.add_enabled_ui(!busy, |ui| {
        ui.checkbox(
            &mut app.community_ui.create_general,
            egui::RichText::new(gettext(locale, "Create a General group").as_ref())
                .font(theme::regular(13.0))
                .color(palette.text),
        );
    });

    let err = app.community_ui.error.clone();
    modal_error(ui, &palette, err.as_deref());

    let can_submit = !busy && !app.community_ui.create_name.trim().is_empty();
    ui.add_space(6.0);
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let submit_label = if busy {
            gettext(locale, "Creating…")
        } else {
            gettext(locale, "Create")
        };
        if ui
            .add_enabled_ui(can_submit, |ui| {
                theme::pill_button(ui, &palette, submit_label.as_ref(), true)
            })
            .inner
            .clicked()
            && can_submit
        {
            app.actions.push(Action::CreateCommunity {
                name: app.community_ui.create_name.clone(),
                description: app.community_ui.create_description.clone(),
                create_general_chat: app.community_ui.create_general,
            });
        }
        if theme::pill_button(ui, &palette, gettext(locale, "Cancel").as_ref(), false).clicked() {
            app.actions.push(Action::CloseDialog);
        }
    });
}

/// Modal dialog for linking one or more existing groups to a community.
pub fn link_groups_dialog(app: &mut App, ui: &mut egui::Ui, community_id: &str) {
    let palette = app.palette;
    let locale = app.locale;
    let community_name = app
        .community(community_id)
        .map(|c| c.name.clone())
        .unwrap_or_else(|| gettext(locale, "Community").into_owned());
    modal_header(app, ui, gettext(locale, "Add existing groups").as_ref());

    let max_modal = (ui.ctx().content_rect().height() - 56.0).max(120.0);
    let footer_reserve = if app.community_ui.error.is_some() {
        92.0
    } else {
        52.0
    };
    let body_max = (max_modal - 36.0 - footer_reserve).max(48.0);
    let list_max = 280.0_f32.min((body_max - 110.0).max(68.0));

    let busy = app.community_ui.busy;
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

            let mut search = std::mem::take(&mut app.community_ui.link_search);
            widgets::search_field(
                ui,
                locale,
                &palette,
                egui::Id::unique(("link-community-groups-search", community_id)),
                &mut search,
                gettext(locale, "Search groups").as_ref(),
                ui.available_width(),
            );
            app.community_ui.link_search = search;

            let needle = crate::util::search_key(app.community_ui.link_search.trim());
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
            // Prune groups that ceased to be eligible while keeping search-hidden valid selections.
            app.community_ui
                .link_selected
                .retain(|id| eligible_ids.contains(id));
            candidates.sort_by(|a, b| {
                let a_sel = a.3 && app.community_ui.link_selected.contains(&a.0);
                let b_sel = b.3 && app.community_ui.link_selected.contains(&b.0);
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
                                let selected =
                                    *is_admin && app.community_ui.link_selected.contains(id);
                                let sense = if selectable {
                                    Sense::click()
                                } else {
                                    Sense::hover()
                                };
                                let (rect, resp) =
                                    ui.allocate_exact_size(vec2(ui.available_width(), 42.0), sense);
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
                                    title_line.paint(ui, pos2(left, rect.top() + 5.0), title_color);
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
                                    sub_line.paint(ui, pos2(left, rect.top() + 23.0), palette.dim);
                                }
                                if selectable && resp.clicked() {
                                    if selected {
                                        app.community_ui.link_selected.remove(id);
                                    } else {
                                        app.community_ui.link_selected.insert(id.clone());
                                    }
                                }
                            }
                        });
                });
            }
        });

    let err = app.community_ui.error.clone();
    modal_error(ui, &palette, err.as_deref());

    let selected_count = app.community_ui.link_selected.len();
    let can_submit = !busy && selected_count > 0;
    ui.add_space(6.0);
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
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
                .community_ui
                .link_selected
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

/// Modal dialog for creating a new group directly inside a community.
pub fn create_subgroup_dialog(app: &mut App, ui: &mut egui::Ui, community_id: &str) {
    let palette = app.palette;
    let locale = app.locale;
    modal_header(app, ui, gettext(locale, "New group in community").as_ref());

    let max_modal = (ui.ctx().content_rect().height() - 56.0).max(120.0);
    let footer_reserve = if app.community_ui.error.is_some() {
        92.0
    } else {
        52.0
    };
    let body_max = (max_modal - 36.0 - footer_reserve).max(48.0);
    let list_max = 210.0_f32.min((body_max - 120.0).max(68.0));

    let busy = app.community_ui.busy;
    egui::ScrollArea::vertical()
        .id_salt(("create-subgroup-body", community_id))
        .max_height(body_max)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            theme::text(
                ui,
                gettext(locale, "Group name").as_ref(),
                theme::medium(12.5),
                palette.secondary,
            );
            let mut name = std::mem::take(&mut app.community_ui.subgroup_name);
            let name_frame = Frame::new()
                .fill(palette.surface)
                .stroke(Stroke::new(1.0, palette.outline))
                .corner_radius(CornerRadius::same(theme::RADIUS))
                .inner_margin(Margin::symmetric(10, 7))
                .show(ui, |ui| {
                    ui.add_enabled(
                        !busy,
                        egui::TextEdit::singleline(&mut name)
                            .id(egui::Id::unique(("create-subgroup-name", community_id)))
                            .hint_text(
                                egui::RichText::new(gettext(locale, "Group subject").as_ref())
                                    .color(palette.dim)
                                    .font(theme::regular(13.5)),
                            )
                            .font(theme::regular(13.5))
                            .text_color(palette.text)
                            .frame(Frame::NONE)
                            .char_limit(100)
                            .desired_width(f32::INFINITY),
                    )
                });
            theme::focus_outline(
                ui,
                name_frame.inner.id,
                name_frame.response.rect,
                f32::from(theme::RADIUS),
            );
            app.community_ui.subgroup_name = name;

            ui.add_space(4.0);
            theme::text(
                ui,
                gettext(locale, "Members (optional)").as_ref(),
                theme::medium(12.5),
                palette.secondary,
            );
            let mut search = std::mem::take(&mut app.community_ui.subgroup_search);
            widgets::search_field(
                ui,
                locale,
                &palette,
                egui::Id::unique(("create-subgroup-search", community_id)),
                &mut search,
                gettext(locale, "Search contacts").as_ref(),
                ui.available_width(),
            );
            app.community_ui.subgroup_search = search;

            let needle = crate::util::search_key(app.community_ui.subgroup_search.trim());
            let ours = app.our_ids();
            let mut contacts: Vec<(String, String)> = app
                .contacts
                .keys()
                .filter(|id| !ours.iter().any(|me| me == id))
                .map(|id| (id.clone(), app.display_name(id)))
                .filter(|(id, display)| {
                    needle.is_empty()
                        || app.name_matches(display, &needle)
                        || id.to_ascii_lowercase().contains(&needle)
                })
                .collect();
            contacts.sort_by(|a, b| {
                let a_sel = app.community_ui.subgroup_selected.contains(&a.0);
                let b_sel = app.community_ui.subgroup_selected.contains(&b.0);
                b_sel
                    .cmp(&a_sel)
                    .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
                    .then_with(|| a.0.cmp(&b.0))
            });

            if !contacts.is_empty() {
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    egui::ScrollArea::vertical()
                        .id_salt(("create-subgroup-contacts", community_id))
                        .max_height(list_max)
                        .auto_shrink([false, true])
                        .show_rows(ui, 34.0, contacts.len(), |ui, range| {
                            for (id, display) in &contacts[range] {
                                let selected = app.community_ui.subgroup_selected.contains(id);
                                let sense = if busy { Sense::hover() } else { Sense::click() };
                                let (rect, resp) =
                                    ui.allocate_exact_size(vec2(ui.available_width(), 34.0), sense);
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
                                        ui.painter().rect_filled(rect, 6.0, palette.surface_active);
                                    } else if !busy && resp.hovered() {
                                        ui.painter().rect_filled(rect, 6.0, palette.surface_hover);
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
                                if !busy && resp.clicked() {
                                    if selected {
                                        app.community_ui.subgroup_selected.remove(id);
                                    } else {
                                        app.community_ui.subgroup_selected.insert(id.clone());
                                    }
                                }
                            }
                        });
                });
            }
        });

    let err = app.community_ui.error.clone();
    modal_error(ui, &palette, err.as_deref());

    let can_submit = !busy && !app.community_ui.subgroup_name.trim().is_empty();
    ui.add_space(6.0);
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let submit_label = if busy {
            gettext(locale, "Creating…")
        } else {
            gettext(locale, "Create group")
        };
        if ui
            .add_enabled_ui(can_submit, |ui| {
                theme::pill_button(ui, &palette, submit_label.as_ref(), true)
            })
            .inner
            .clicked()
            && can_submit
        {
            let mut participants: Vec<String> =
                app.community_ui.subgroup_selected.iter().cloned().collect();
            participants.sort();
            app.actions.push(Action::CreateCommunitySubgroup {
                community: community_id.to_owned(),
                name: app.community_ui.subgroup_name.clone(),
                participants,
            });
        }
        if theme::pill_button(ui, &palette, gettext(locale, "Cancel").as_ref(), false).clicked() {
            app.actions.push(Action::CloseDialog);
        }
    });
}

/// Confirmation dialog for unlinking a group from its community.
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
    let busy = app.community_ui.busy;
    ui.add_enabled_ui(!busy, |ui| {
        ui.checkbox(
            &mut app.community_ui.unlink_remove_orphans,
            egui::RichText::new(
                gettext(locale, "Remove members who are only in this group").as_ref(),
            )
            .font(theme::regular(13.0))
            .color(palette.text),
        );
    });
    let err = app.community_ui.error.clone();
    modal_error(ui, &palette, err.as_deref());

    ui.add_space(6.0);
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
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
                remove_orphan_members: app.community_ui.unlink_remove_orphans,
            });
        }
        if theme::pill_button(ui, &palette, gettext(locale, "Cancel").as_ref(), false).clicked() {
            app.actions.push(Action::CloseDialog);
        }
    });
}

/// Confirmation dialog for deactivating a community.
pub fn confirm_deactivate_dialog(app: &mut App, ui: &mut egui::Ui, community_id: &str) {
    let palette = app.palette;
    let locale = app.locale;
    let name = app
        .community(community_id)
        .map(|c| c.name.clone())
        .unwrap_or_else(|| community_id.to_owned());
    modal_header(app, ui, gettext(locale, "Deactivate community?").as_ref());
    theme::paragraph(
        ui,
        gettext(
            locale,
            "{name} will be permanently deactivated. Its subgroups will be unlinked and kept as standalone groups.",
        )
        .replace("{name}", &name),
        theme::regular(13.0),
        palette.secondary,
    );
    let err = app.community_ui.error.clone();
    modal_error(ui, &palette, err.as_deref());

    let busy = app.community_ui.busy;
    ui.add_space(6.0);
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let label = if busy {
            gettext(locale, "Deactivating…")
        } else {
            gettext(locale, "Deactivate")
        };
        if ui
            .add_enabled_ui(!busy, |ui| {
                super::dialogs::danger_button(ui, app, label.as_ref())
            })
            .inner
            .clicked()
            && !busy
        {
            app.actions
                .push(Action::DeactivateCommunity(community_id.to_owned()));
        }
        if theme::pill_button(ui, &palette, gettext(locale, "Cancel").as_ref(), false).clicked() {
            app.actions.push(Action::CloseDialog);
        }
    });
}

/// Modal dialog showing all members across a community's linked groups, with live search
/// and admin management actions (add members, promote/dismiss admin, remove from community).
pub fn members_dialog(app: &mut App, ui: &mut egui::Ui, community_id: &str) {
    use crate::model::CommunityMemberChange;

    let palette = app.palette;
    let locale = app.locale;
    let can_manage = app.can_manage_community(community_id);
    let connected = app.is_connected();
    let busy = app.community_ui.busy;
    let total = if app.community_ui.members.is_empty() {
        app.community(community_id)
            .and_then(|c| c.participant_count)
            .map(|n| n as usize)
    } else {
        Some(app.community_ui.members.len())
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
                .layout_no_wrap(
                    add_label.as_ref().to_owned(),
                    theme::medium(13.0),
                    palette.text,
                )
                .size()
                .x
                + 28.0;
            let search_width = (ui.available_width() - add_width - 8.0).max(120.0);
            let mut search = std::mem::take(&mut app.community_ui.members_search);
            widgets::search_field(
                ui,
                locale,
                &palette,
                egui::Id::unique(("community-members-search", community_id)),
                &mut search,
                gettext(locale, "Search members").as_ref(),
                search_width,
            );
            app.community_ui.members_search = search;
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
        let mut search = std::mem::take(&mut app.community_ui.members_search);
        widgets::search_field(
            ui,
            locale,
            &palette,
            egui::Id::unique(("community-members-search", community_id)),
            &mut search,
            gettext(locale, "Search members").as_ref(),
            ui.available_width(),
        );
        app.community_ui.members_search = search;
    }

    let action_error = app.community_ui.error.clone();
    modal_error(ui, &palette, action_error.as_deref());

    if app.community_ui.members_loading && app.community_ui.members.is_empty() {
        widgets::empty_state(
            ui,
            &palette,
            Icon::Users,
            gettext(locale, "Loading members").as_ref(),
            gettext(locale, "Fetching community members…").as_ref(),
        );
        return;
    }

    let refresh_error = if app.community_ui.members.is_empty() {
        if let Some(error) = app.community_ui.members_error.clone() {
            modal_error(ui, &palette, Some(&error));
            ui.add_space(6.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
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
        app.community_ui.members_error.clone()
    };

    if let Some(error) = refresh_error.as_deref() {
        modal_error(ui, &palette, Some(error));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if theme::pill_button(ui, &palette, gettext(locale, "Try again").as_ref(), false)
                .clicked()
            {
                app.actions
                    .push(Action::LoadCommunityMembers(community_id.to_owned()));
            }
        });
        ui.add_space(4.0);
    }

    let needle = crate::util::search_key(app.community_ui.members_search.trim());
    let ours = app.our_ids();
    let rows: Vec<(String, String, bool, bool, bool)> = app
        .community_ui
        .members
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
                            let spot = Rect::from_center_size(
                                pos2(rect.right() - 16.0, rect.center().y),
                                Vec2::splat(24.0),
                            );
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
                            Some(btn) => Rect::from_min_max(
                                rect.min,
                                pos2(btn.rect.left() - 2.0, rect.max.y),
                            ),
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
                            if !*is_me && row_hovered {
                                ui.painter().rect_filled(rect, 6.0, palette.surface_hover);
                            }
                            let picture = app.avatar(id);
                            let avatar_rect = Rect::from_center_size(
                                pos2(rect.left() + 18.0, rect.center().y),
                                Vec2::splat(26.0),
                            );
                            widgets::paint_avatar(
                                ui,
                                &palette,
                                avatar_rect,
                                name.trim_start_matches('~'),
                                id,
                                picture.as_deref(),
                            );
                            let mut right = rect.right() - 6.0;
                            if let Some(btn) = &more {
                                if btn.hovered() {
                                    ui.painter().circle_filled(
                                        btn.rect.center(),
                                        12.0,
                                        palette.surface_active,
                                    );
                                }
                                let icon_color = if btn.hovered() {
                                    palette.text
                                } else {
                                    palette.secondary
                                };
                                theme::paint_icon(ui, Icon::Ellipsis, btn.rect, 15.0, icon_color);
                                right = btn.rect.left() - 6.0;
                            }
                            let role_badge = if *is_owner {
                                Some(gettext(locale, "Owner"))
                            } else if *is_admin {
                                Some(gettext(locale, "Admin"))
                            } else {
                                None
                            };
                            if let Some(badge) = role_badge {
                                let tag = widgets::line(
                                    ui,
                                    badge.as_ref(),
                                    theme::regular(11.5),
                                    palette.accent,
                                    80.0,
                                    1,
                                );
                                let pill = Rect::from_min_size(
                                    pos2(
                                        right - tag.size().x - 12.0,
                                        rect.center().y - tag.size().y / 2.0 - 2.0,
                                    ),
                                    tag.size() + vec2(12.0, 4.0),
                                );
                                ui.painter().rect_filled(
                                    pill,
                                    6.0,
                                    palette.accent.gamma_multiply(0.14),
                                );
                                tag.paint(ui, pill.min + vec2(6.0, 2.0), palette.accent);
                                right = pill.left() - 6.0;
                            }
                            let line = widgets::line(
                                ui,
                                name,
                                theme::regular(13.0),
                                palette.text,
                                (right - rect.left() - 38.0).max(20.0),
                                1,
                            );
                            line.paint(
                                ui,
                                pos2(rect.left() + 38.0, rect.center().y - line.size().y / 2.0),
                                palette.text,
                            );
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

/// Modal dialog for editing a community's name and description.
pub fn edit_info_dialog(app: &mut App, ui: &mut egui::Ui, community_id: &str) {
    let palette = app.palette;
    let locale = app.locale;
    modal_header(app, ui, gettext(locale, "Edit community info").as_ref());

    let busy = app.community_ui.busy;
    ui.add_space(4.0);
    theme::text(
        ui,
        gettext(locale, "Community name").as_ref(),
        theme::medium(12.5),
        palette.secondary,
    );
    let mut name = std::mem::take(&mut app.community_ui.edit_name);
    let name_frame = Frame::new()
        .fill(palette.surface)
        .stroke(Stroke::new(1.0, palette.outline))
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.add_enabled(
                !busy,
                egui::TextEdit::singleline(&mut name)
                    .id(egui::Id::unique(("edit-community-name", community_id)))
                    .hint_text(
                        egui::RichText::new(gettext(locale, "Community name").as_ref())
                            .color(palette.dim)
                            .font(theme::regular(13.5)),
                    )
                    .font(theme::regular(13.5))
                    .text_color(palette.text)
                    .frame(Frame::NONE)
                    .char_limit(100)
                    .desired_width(f32::INFINITY),
            )
        });
    theme::focus_outline(
        ui,
        name_frame.inner.id,
        name_frame.response.rect,
        f32::from(theme::RADIUS),
    );
    app.community_ui.edit_name = name;

    ui.add_space(4.0);
    theme::text(
        ui,
        gettext(locale, "Description").as_ref(),
        theme::medium(12.5),
        palette.secondary,
    );
    let max_modal = (ui.ctx().content_rect().height() - 56.0).max(160.0);
    let desc_max = (max_modal - 166.0).clamp(52.0, 96.0);
    let mut description = std::mem::take(&mut app.community_ui.edit_description);
    let desc_frame = Frame::new()
        .fill(palette.surface)
        .stroke(Stroke::new(1.0, palette.outline))
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(("edit-community-description-scroll", community_id))
                .max_height(desc_max)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.add_enabled(
                        !busy,
                        egui::TextEdit::multiline(&mut description)
                            .id(egui::Id::unique((
                                "edit-community-description",
                                community_id,
                            )))
                            .hint_text(
                                egui::RichText::new(
                                    gettext(locale, "What is this community about?").as_ref(),
                                )
                                .color(palette.dim)
                                .font(theme::regular(13.5)),
                            )
                            .font(theme::regular(13.5))
                            .text_color(palette.text)
                            .frame(Frame::NONE)
                            .char_limit(crate::model::GROUP_DESCRIPTION_LIMIT)
                            .desired_rows(3)
                            .desired_width(f32::INFINITY),
                    )
                })
                .inner
        });
    theme::focus_outline(
        ui,
        desc_frame.inner.id,
        desc_frame.response.rect,
        f32::from(theme::RADIUS),
    );
    app.community_ui.edit_description = description;

    let err = app.community_ui.error.clone();
    modal_error(ui, &palette, err.as_deref());

    let can_submit = !busy && !app.community_ui.edit_name.trim().is_empty();
    ui.add_space(6.0);
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let submit_label = if busy {
            gettext(locale, "Saving…")
        } else {
            gettext(locale, "Save")
        };
        if ui
            .add_enabled_ui(can_submit, |ui| {
                theme::pill_button(ui, &palette, submit_label.as_ref(), true)
            })
            .inner
            .clicked()
            && can_submit
        {
            let trimmed_name = app.community_ui.edit_name.trim().to_owned();
            let trimmed_desc = app.community_ui.edit_description.trim().to_owned();
            let name =
                (trimmed_name != app.community_ui.edit_orig_name.trim()).then_some(trimmed_name);
            let description = (trimmed_desc != app.community_ui.edit_orig_description.trim())
                .then_some(trimmed_desc);
            app.actions.push(Action::UpdateCommunityInfo {
                community: community_id.to_owned(),
                name,
                description,
            });
        }
        if theme::pill_button(ui, &palette, gettext(locale, "Cancel").as_ref(), false).clicked() {
            app.actions.push(Action::CloseDialog);
        }
    });
}

/// Modal dialog for adding contacts directly to a community.
pub fn add_members_dialog(app: &mut App, ui: &mut egui::Ui, community_id: &str) {
    let palette = app.palette;
    let locale = app.locale;
    modal_header(app, ui, gettext(locale, "Add members").as_ref());

    let max_modal = (ui.ctx().content_rect().height() - 56.0).max(120.0);
    let footer_reserve = if app.community_ui.error.is_some() {
        92.0
    } else {
        52.0
    };
    let body_max = (max_modal - 36.0 - footer_reserve).max(48.0);
    let list_max = 280.0_f32.min((body_max - 80.0).max(68.0));

    let busy = app.community_ui.busy;
    egui::ScrollArea::vertical()
        .id_salt(("add-community-members-body", community_id))
        .max_height(body_max)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            let mut search = std::mem::take(&mut app.community_ui.add_members_search);
            widgets::search_field(
                ui,
                locale,
                &palette,
                egui::Id::unique(("add-community-members-search", community_id)),
                &mut search,
                gettext(locale, "Search contacts").as_ref(),
                ui.available_width(),
            );
            app.community_ui.add_members_search = search;

            let needle = crate::util::search_key(app.community_ui.add_members_search.trim());
            let ours = app.our_ids();
            let existing: std::collections::HashSet<&str> =
                if app.community_ui.members_chat.as_deref() == Some(community_id) {
                    app.community_ui
                        .members
                        .iter()
                        .map(|m| m.id.as_str())
                        .collect()
                } else {
                    std::collections::HashSet::new()
                };
            let eligible_ids: std::collections::HashSet<String> = app
                .contacts
                .keys()
                .filter(|id| !ours.iter().any(|me| me == id) && !existing.contains(id.as_str()))
                .cloned()
                .collect();
            app.community_ui
                .add_members_selected
                .retain(|id| eligible_ids.contains(id));
            let mut contacts: Vec<(String, String)> = eligible_ids
                .iter()
                .map(|id| (id.clone(), app.display_name(id)))
                .filter(|(id, display)| {
                    needle.is_empty()
                        || app.name_matches(display, &needle)
                        || id.to_ascii_lowercase().contains(&needle)
                })
                .collect();
            contacts.sort_by(|a, b| {
                let a_sel = app.community_ui.add_members_selected.contains(&a.0);
                let b_sel = app.community_ui.add_members_selected.contains(&b.0);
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
                    gettext(locale, "Try another search or add contacts first.").as_ref(),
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
                                let selected = app.community_ui.add_members_selected.contains(id);
                                let sense = if busy { Sense::hover() } else { Sense::click() };
                                let (rect, resp) =
                                    ui.allocate_exact_size(vec2(ui.available_width(), 34.0), sense);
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
                                        ui.painter().rect_filled(rect, 6.0, palette.surface_active);
                                    } else if !busy && resp.hovered() {
                                        ui.painter().rect_filled(rect, 6.0, palette.surface_hover);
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
                                if !busy && resp.clicked() {
                                    if selected {
                                        app.community_ui.add_members_selected.remove(id);
                                    } else {
                                        app.community_ui.add_members_selected.insert(id.clone());
                                    }
                                }
                            }
                        });
                });
            }
        });

    let err = app.community_ui.error.clone();
    modal_error(ui, &palette, err.as_deref());

    let selected_count = app.community_ui.add_members_selected.len();
    let can_submit = !busy && selected_count > 0;
    ui.add_space(6.0);
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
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
            let mut members: Vec<String> = app
                .community_ui
                .add_members_selected
                .iter()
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
                .push(Action::ShowDialog(Dialog::CommunityMembers(
                    community_id.to_owned(),
                )));
        }
    });
}

/// Confirmation dialog for removing a member from a community and all of its linked groups.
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
    let err = app.community_ui.error.clone();
    modal_error(ui, &palette, err.as_deref());

    let busy = app.community_ui.busy;
    ui.add_space(6.0);
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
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
                .push(Action::ShowDialog(Dialog::CommunityMembers(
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
    fn community_management_helpers_and_members_modal_filter_correctly() {
        use crate::model::{CommunityMember, Contact};

        let directory = tempfile::tempdir().unwrap();
        let (mut app, _events) =
            App::headless(AppDirs::under(directory.path()), Settings::default());

        app.communities = vec![CommunityInfo {
            id: "comm@g.us".into(),
            name: "Builders".into(),
            description: None,
            participant_count: Some(3),
            subgroups: vec![CommunitySubgroup {
                id: "ann@g.us".into(),
                name: "Announcements".into(),
                participant_count: Some(3),
                is_default_sub_group: true,
                is_general_chat: false,
                is_hidden_group: false,
            }],
        }];

        let mut ann = Chat::new("ann@g.us".into(), "Announcements".into());
        ann.parent_group_jid = Some("comm@g.us".into());
        ann.is_default_sub_group = true;
        ann.admin = true;

        let mut admin_group = Chat::new("admin@g.us".into(), "Core Eng".into());
        admin_group.admin = true;
        admin_group.last_activity = 50;

        let mut regular_group = Chat::new("regular@g.us".into(), "Random".into());
        regular_group.last_activity = 200;

        let mut locked_group = Chat::new("locked@g.us".into(), "Secret".into());
        locked_group.locked = true;

        let mut left_group = Chat::new("left@g.us".into(), "Old".into());
        left_group.left = true;

        let mut parent_group = Chat::new("comm@g.us".into(), "Builders".into());
        parent_group.is_parent_group = true;

        app.chats = vec![
            ann,
            regular_group,
            admin_group,
            locked_group,
            left_group,
            parent_group,
            Chat::new("15550001@s.whatsapp.net".into(), "Direct".into()),
        ];

        assert!(app.can_manage_community("comm@g.us"));
        let linkable: Vec<&str> = app
            .linkable_groups_for_community()
            .into_iter()
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(linkable, vec!["admin@g.us", "regular@g.us"]);

        // Community members modal filters accent-insensitively.
        app.contacts.insert(
            "15550001@s.whatsapp.net".into(),
            Contact {
                id: "15550001@s.whatsapp.net".into(),
                full_name: Some("José Silva".into()),
                first_name: None,
                push_name: None,
                saved: true,
            },
        );
        app.contacts.insert(
            "15550002@s.whatsapp.net".into(),
            Contact {
                id: "15550002@s.whatsapp.net".into(),
                full_name: Some("Ada Lovelace".into()),
                first_name: None,
                push_name: None,
                saved: true,
            },
        );
        app.community_ui.members_chat = Some("comm@g.us".into());
        app.community_ui.members = vec![
            CommunityMember {
                id: "15550001@s.whatsapp.net".into(),
                is_owner: true,
                is_admin: true,
            },
            CommunityMember {
                id: "15550002@s.whatsapp.net".into(),
                is_owner: false,
                is_admin: false,
            },
        ];
        app.community_ui.members_search = "jose".into();

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let draw_members = |app: &mut App| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(440.0, 520.0))),
                    ..Default::default()
                },
                |ui| {
                    members_dialog(app, ui, "comm@g.us");
                },
            );
            output.textures_delta.clear();
            output
        };
        let _ = draw_members(&mut app);
        let output = draw_members(&mut app);
        let labels: Vec<String> = output
            .platform_output
            .accesskit_update
            .map(|u| {
                u.nodes
                    .into_iter()
                    .filter_map(|(_, n)| n.label().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        assert!(labels.iter().any(|l| l == "José Silva"), "{labels:?}");
        assert!(!labels.iter().any(|l| l == "Ada Lovelace"), "{labels:?}");
    }

    #[test]
    fn communities_sort_pinned_then_newest_activity_and_support_collapse_expand() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, _events) =
            App::headless(AppDirs::under(directory.path()), Settings::default());

        let make_comm = |id: &str, name: &str, sub_id: &str| CommunityInfo {
            id: id.into(),
            name: name.into(),
            description: None,
            participant_count: Some(5),
            subgroups: vec![CommunitySubgroup {
                id: sub_id.into(),
                name: format!("{name} Chat"),
                participant_count: Some(5),
                is_default_sub_group: false,
                is_general_chat: false,
                is_hidden_group: false,
            }],
        };

        app.communities = vec![
            make_comm("alpha@g.us", "Alpha", "alpha-sub@g.us"),
            make_comm("beta@g.us", "Beta", "beta-sub@g.us"),
            make_comm("gamma@g.us", "Gamma", "gamma-sub@g.us"),
        ];

        let mut c_alpha = Chat::new("alpha-sub@g.us".into(), "Alpha Chat".into());
        c_alpha.last_activity = 100;
        let mut c_beta = Chat::new("beta-sub@g.us".into(), "Beta Chat".into());
        c_beta.last_activity = 500;
        let mut c_gamma = Chat::new("gamma-sub@g.us".into(), "Gamma Chat".into());
        c_gamma.last_activity = 300;
        app.chats = vec![c_alpha, c_beta, c_gamma];

        // Pin Alpha even though it has the oldest activity; order must be Alpha, Beta, Gamma.
        app.account_mut()
            .settings
            .pinned_communities
            .push("alpha@g.us".into());
        // Collapse Beta so its subgroup row is hidden unless searching.
        app.account_mut()
            .settings
            .collapsed_communities
            .push("beta@g.us".into());

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let draw_list = |app: &mut App| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(360.0, 720.0))),
                    ..Default::default()
                },
                |ui| {
                    list(app, ui);
                },
            );
            output.textures_delta.clear();
            output
        };

        let _ = draw_list(&mut app);
        let output = draw_list(&mut app);
        let nodes = output
            .platform_output
            .accesskit_update
            .expect("accessibility tree")
            .nodes;
        let header_y = |label: &str| {
            nodes
                .iter()
                .find(|(_, node)| node.label() == Some(label))
                .and_then(|(_, node)| node.bounds().map(|b| b.y0))
                .unwrap_or_else(|| panic!("missing header {label}"))
        };
        assert!(
            header_y("Alpha, Pinned · 1 group · 5 members") < header_y("Beta, 1 group · 5 members")
        );
        assert!(header_y("Beta, 1 group · 5 members") < header_y("Gamma, 1 group · 5 members"));

        // Collapsed Beta hides its subgroup row when not searching.
        assert!(
            !nodes
                .iter()
                .any(|(_, node)| node.label() == Some("Beta Chat")),
            "collapsed community hides subgroup rows"
        );
        // Expanded Alpha and Gamma show their subgroup rows.
        assert!(
            nodes
                .iter()
                .any(|(_, node)| node.label() == Some("Alpha Chat"))
        );
        assert!(
            nodes
                .iter()
                .any(|(_, node)| node.label() == Some("Gamma Chat"))
        );

        // Pin Gamma too: pinned communities keep their manual order (Alpha then Gamma),
        // ahead of unpinned Beta even though Beta has the newest chat activity.
        app.account_mut()
            .settings
            .pinned_communities
            .push("gamma@g.us".into());
        app.actions.push(Action::MovePinnedCommunity {
            community: "gamma@g.us".into(),
            up: true,
        });
        let mut frame_out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(360.0, 720.0))),
                ..Default::default()
            },
            |ui| {
                app.frame_ui(ui);
            },
        );
        frame_out.textures_delta.clear();
        assert_eq!(
            app.account().settings.pinned_communities,
            vec!["gamma@g.us", "alpha@g.us"],
            "MovePinnedCommunity swaps pinned communities in manual order"
        );
        assert!(
            app.account().settings_dirty,
            "reordering pinned communities marks account settings dirty"
        );
        let _ = draw_list(&mut app);
        let reordered = draw_list(&mut app);
        let reordered_nodes = reordered
            .platform_output
            .accesskit_update
            .expect("reordered tree")
            .nodes;
        let reordered_y = |label: &str| {
            reordered_nodes
                .iter()
                .find(|(_, node)| node.label() == Some(label))
                .and_then(|(_, node)| node.bounds().map(|b| b.y0))
                .unwrap_or_else(|| panic!("missing header {label}"))
        };
        assert!(
            reordered_y("Gamma, Pinned · 1 group · 5 members")
                < reordered_y("Alpha, Pinned · 1 group · 5 members")
        );
        assert!(
            reordered_y("Alpha, Pinned · 1 group · 5 members")
                < reordered_y("Beta, 1 group · 5 members")
        );

        // Searching temporarily expands matching collapsed communities and hides collapse buttons.
        app.communities_search = "Beta Chat".into();
        let _ = draw_list(&mut app);
        let search_out = draw_list(&mut app);
        let search_nodes = search_out
            .platform_output
            .accesskit_update
            .expect("search tree")
            .nodes;
        assert!(
            search_nodes
                .iter()
                .any(|(_, node)| node.label() == Some("Beta Chat")),
            "search reveals subgroup inside collapsed community"
        );
        assert!(
            !search_nodes
                .iter()
                .any(|(_, node)| node.label() == Some("Expand Beta")
                    || node.label() == Some("Collapse Beta")),
            "collapse toggle is hidden while searching"
        );
    }

    #[test]
    fn community_request_ownership_and_subgroup_index_work() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, _events) =
            App::headless(AppDirs::under(directory.path()), Settings::default());

        // Start a request for CreateCommunity, then close and open a different dialog.
        let req1 = app
            .community_ui
            .start_request(Some(Dialog::CreateCommunity));
        assert!(app.community_ui.busy);
        app.community_ui.reset_forms();
        assert!(
            app.community_ui.busy,
            "closing the modal keeps busy set until the in-flight request completes"
        );
        let newer = Dialog::LinkCommunityGroups("comm@g.us".into());
        assert!(
            !app.community_ui.finish_request(req1, Some(&newer)),
            "finishing an earlier request must not close a newer dialog"
        );
        assert!(!app.community_ui.busy);

        // When the same dialog stays open, finish_request claims ownership.
        let req2 = app
            .community_ui
            .start_request(Some(Dialog::CreateCommunity));
        assert!(
            app.community_ui
                .finish_request(req2, Some(&Dialog::CreateCommunity))
        );

        // Rebuilding the subgroup index serves O(1) community and announcement lookups.
        app.communities = vec![CommunityInfo {
            id: "comm@g.us".into(),
            name: "Builders".into(),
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
                    id: "sub@g.us".into(),
                    name: "General".into(),
                    participant_count: Some(5),
                    is_default_sub_group: false,
                    is_general_chat: true,
                    is_hidden_group: false,
                },
            ],
        }];
        app.rebuild_community_subgroup_index();
        let ann = Chat::new("ann@g.us".into(), "Announcements".into());
        let sub = Chat::new("sub@g.us".into(), "General".into());
        let other = Chat::new("standalone@g.us".into(), "Standalone".into());
        assert_eq!(
            app.community_of_chat(&ann).map(|c| c.id.as_str()),
            Some("comm@g.us")
        );
        assert!(app.is_community_announcements(&ann));
        assert_eq!(
            app.community_of_chat(&sub).map(|c| c.id.as_str()),
            Some("comm@g.us")
        );
        assert!(!app.is_community_announcements(&sub));
        assert!(app.community_of_chat(&other).is_none());
        assert!(!app.is_community_announcements(&other));
    }

    #[test]
    fn open_community_discards_voice_recording_and_communities_unread_matches_sum() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, _events) =
            App::headless(AppDirs::under(directory.path()), Settings::default());
        app.communities = vec![
            CommunityInfo {
                id: "comm-1@g.us".into(),
                name: "One".into(),
                description: None,
                participant_count: Some(5),
                subgroups: vec![
                    CommunitySubgroup {
                        id: "sg-1@g.us".into(),
                        name: "Unread".into(),
                        participant_count: Some(5),
                        is_default_sub_group: false,
                        is_general_chat: false,
                        is_hidden_group: false,
                    },
                    CommunitySubgroup {
                        id: "sg-arch@g.us".into(),
                        name: "Archived".into(),
                        participant_count: Some(5),
                        is_default_sub_group: false,
                        is_general_chat: false,
                        is_hidden_group: false,
                    },
                ],
            },
            CommunityInfo {
                id: "comm-2@g.us".into(),
                name: "Two".into(),
                description: None,
                participant_count: Some(5),
                subgroups: vec![CommunitySubgroup {
                    id: "sg-2@g.us".into(),
                    name: "Marked".into(),
                    participant_count: Some(5),
                    is_default_sub_group: true,
                    is_general_chat: false,
                    is_hidden_group: false,
                }],
            },
        ];
        let mut sg1 = Chat::new("sg-1@g.us".into(), "Unread".into());
        sg1.unread = 2;
        let mut arch = Chat::new("sg-arch@g.us".into(), "Archived".into());
        arch.archived = true;
        arch.unread = 3;
        let mut sg2 = Chat::new("sg-2@g.us".into(), "Marked".into());
        sg2.marked_unread = true;
        app.chats = vec![sg1, arch, sg2];

        let expected: usize = app
            .communities
            .iter()
            .map(|c| app.community_unread(c))
            .sum();
        assert_eq!(expected, 2);
        assert_eq!(app.communities_unread(), expected);

        let ctx = egui::Context::default();
        app.attach(&ctx);
        let run_action = |app: &mut App, action: Action| {
            app.actions.push(action);
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1000.0, 700.0))),
                    ..Default::default()
                },
                |ui| app.frame_ui(ui),
            );
            output.textures_delta.clear();
        };
        app.open_chat = Some("sg-1@g.us".into());
        app.composer = "Keep me".into();
        run_action(&mut app, Action::StartRecording);
        assert!(app.recording.is_some());

        run_action(&mut app, Action::OpenCommunity("comm-1@g.us".into()));
        assert!(
            app.recording.is_none(),
            "closing conversation must discard active recording"
        );
        assert_eq!(app.open_chat, None);
        assert_eq!(
            app.drafts.get("sg-1@g.us").map(String::as_str),
            Some("Keep me")
        );
    }

    #[test]
    fn members_modal_shows_refresh_error_with_cached_rows_and_keys_rows_by_member_id() {
        use crate::model::{CommunityMember, Contact};

        let directory = tempfile::tempdir().unwrap();
        let (mut app, _events) =
            App::headless(AppDirs::under(directory.path()), Settings::default());
        app.community_ui.members_chat = Some("comm@g.us".into());
        app.contacts.insert(
            "15550002@s.whatsapp.net".into(),
            Contact {
                id: "15550002@s.whatsapp.net".into(),
                full_name: Some("José Silva".into()),
                first_name: None,
                push_name: None,
                saved: true,
            },
        );
        app.community_ui.members = vec![CommunityMember {
            id: "15550002@s.whatsapp.net".into(),
            is_owner: false,
            is_admin: true,
        }];
        app.community_ui.members_loading = false;
        app.community_ui.members_error = Some("Refresh failed".into());
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let draw = |app: &mut App| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(440.0, 520.0))),
                    ..Default::default()
                },
                |ui| members_dialog(app, ui, "comm@g.us"),
            );
            out.textures_delta.clear();
            out
        };
        let _ = draw(&mut app);
        let out = draw(&mut app);
        let labels: Vec<String> = out
            .platform_output
            .accesskit_update
            .map(|u| {
                u.nodes
                    .into_iter()
                    .filter_map(|(_, n)| n.label().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        assert!(labels.iter().any(|l| l == "José Silva"), "{labels:?}");
        assert!(labels.iter().any(|l| l == "Try again"), "{labels:?}");

        // Member focus follows the member ID even when another row is inserted ahead.
        let jose_id = egui::Id::unique((
            "community-member-row",
            "comm@g.us",
            "15550002@s.whatsapp.net",
        ));
        ctx.memory_mut(|mem| mem.request_focus(jose_id));
        app.community_ui.members.insert(
            0,
            CommunityMember {
                id: "15550001@s.whatsapp.net".into(),
                is_owner: false,
                is_admin: false,
            },
        );
        let _ = draw(&mut app);
        assert!(
            ctx.memory(|mem| mem.has_focus(jose_id)),
            "keyboard focus must stay bound to the member ID when earlier rows shift"
        );
    }

    #[test]
    fn link_groups_dialog_blocks_non_admin_prunes_stale_and_fits_short_windows() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, _events) =
            App::headless(AppDirs::under(directory.path()), Settings::default());
        app.communities = vec![CommunityInfo {
            id: "comm@g.us".into(),
            name: "Builders".into(),
            description: None,
            participant_count: Some(5),
            subgroups: Vec::new(),
        }];
        let mut eligible = Chat::new("admin@g.us".into(), "Core Eng".into());
        eligible.admin = true;
        eligible.last_activity = 200;
        let mut hidden = Chat::new("hidden@g.us".into(), "Design".into());
        hidden.admin = true;
        hidden.last_activity = 150;
        let mut non_admin = Chat::new("regular@g.us".into(), "Random".into());
        non_admin.admin = false;
        non_admin.last_activity = 100;
        app.chats = vec![eligible, hidden, non_admin];

        // Search hides `Design` (`hidden@g.us`); `stale@g.us` is no longer eligible.
        app.community_ui.link_search = "Random".into();
        app.community_ui.link_selected.insert("hidden@g.us".into());
        app.community_ui.link_selected.insert("stale@g.us".into());

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        app.attach(&ctx);

        let draw_modal = |app: &mut App, events: Vec<egui::Event>, height: f32| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, height))),
                    events,
                    ..Default::default()
                },
                |ui| super::super::dialogs::show(app, ui.ctx()),
            );
            out.textures_delta.clear();
            out
        };

        app.dialog = Some(Dialog::LinkCommunityGroups("comm@g.us".into()));
        let _ = draw_modal(&mut app, vec![], 600.0);
        assert!(app.community_ui.link_selected.contains("hidden@g.us"));
        assert!(!app.community_ui.link_selected.contains("stale@g.us"));

        // Clicking the non-admin row must not select it.
        let out = draw_modal(&mut app, vec![], 600.0);
        let regular_bounds = out
            .platform_output
            .accesskit_update
            .as_ref()
            .and_then(|u| {
                u.nodes
                    .iter()
                    .find_map(|(_, n)| (n.label() == Some("Random")).then(|| n.bounds()).flatten())
            })
            .expect("Random row bounds");
        let click_pos = pos2(
            ((regular_bounds.x0 + regular_bounds.x1) * 0.5) as f32,
            ((regular_bounds.y0 + regular_bounds.y1) * 0.5) as f32,
        );
        for pressed in [true, false] {
            let _ = draw_modal(
                &mut app,
                vec![
                    egui::Event::PointerMoved(click_pos),
                    egui::Event::PointerButton {
                        pos: click_pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                600.0,
            );
        }
        assert!(
            !app.community_ui.link_selected.contains("regular@g.us"),
            "non-admin group marked Admin required must not be selectable"
        );

        // Populate enough groups and contacts so both pickers overflow a 300pt window.
        for i in 0..10 {
            let mut extra = Chat::new(format!("extra-{i}@g.us"), format!("Team {i:02}"));
            extra.admin = true;
            extra.last_activity = 50 + i as i64;
            app.chats.push(extra);
            let cid = format!("1555010{i:02}@s.whatsapp.net");
            app.contacts.insert(
                cid.clone(),
                crate::model::Contact {
                    id: cid,
                    full_name: Some(format!("Member {i:02}")),
                    first_name: None,
                    push_name: None,
                    saved: true,
                },
            );
        }

        // Short 300pt window keeps LinkCommunityGroups footer reachable inside content_rect.
        app.community_ui.link_search.clear();
        let _ = draw_modal(&mut app, vec![], 300.0);
        let short_link = draw_modal(&mut app, vec![], 300.0);
        let link_nodes = short_link.platform_output.accesskit_update.unwrap().nodes;
        for target in ["Cancel", "Add (1)"] {
            let bounds = link_nodes
                .iter()
                .find_map(|(_, n)| (n.label() == Some(target)).then(|| n.bounds()).flatten())
                .unwrap_or_else(|| panic!("missing footer button {target} in link_groups_dialog"));
            assert!(
                bounds.y1 <= 300.0 && bounds.y0 >= 0.0,
                "{target} clipped in 300pt window: {bounds:?}"
            );
        }

        // Short 300pt window keeps CreateCommunitySubgroup footer reachable too.
        app.dialog = Some(Dialog::CreateCommunitySubgroup("comm@g.us".into()));
        let _ = draw_modal(&mut app, vec![], 300.0);
        let short_sub = draw_modal(&mut app, vec![], 300.0);
        let sub_nodes = short_sub.platform_output.accesskit_update.unwrap().nodes;
        for target in ["Cancel", "Create group"] {
            let bounds = sub_nodes
                .iter()
                .find_map(|(_, n)| (n.label() == Some(target)).then(|| n.bounds()).flatten())
                .unwrap_or_else(|| {
                    panic!("missing footer button {target} in create_subgroup_dialog")
                });
            assert!(
                bounds.y1 <= 300.0 && bounds.y0 >= 0.0,
                "{target} clipped in 300pt window: {bounds:?}"
            );
        }
    }

    #[test]
    fn unjoined_subgroup_row_exposes_remove_to_admins_only_for_non_announcements() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, _events) =
            App::headless(AppDirs::under(directory.path()), Settings::default());
        app.link = crate::backend::LinkStatus::Connected;
        app.page = Page::Communities;
        app.selected_community = Some("comm@g.us".into());
        app.communities = vec![CommunityInfo {
            id: "comm@g.us".into(),
            name: "Builders".into(),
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
                    id: "unjoined@g.us".into(),
                    name: "Topic Chat".into(),
                    participant_count: Some(4),
                    is_default_sub_group: false,
                    is_general_chat: false,
                    is_hidden_group: false,
                },
            ],
        }];
        let mut parent = Chat::new("comm@g.us".into(), "Builders".into());
        parent.is_parent_group = true;
        parent.admin = true;
        app.chats = vec![parent];

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        app.attach(&ctx);
        let draw = |app: &mut App| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1000.0, 700.0))),
                    ..Default::default()
                },
                |ui| app.frame_ui(ui),
            );
            out.textures_delta.clear();
            out
        };
        let _ = draw(&mut app);
        let out = draw(&mut app);
        let labels: Vec<String> = out
            .platform_output
            .accesskit_update
            .map(|u| {
                u.nodes
                    .into_iter()
                    .filter_map(|(_, n)| n.label().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        assert!(
            labels
                .iter()
                .any(|l| l == "Remove from community Topic Chat"),
            "{labels:?}"
        );
        assert!(
            !labels
                .iter()
                .any(|l| l == "Remove from community Announcements"),
            "{labels:?}"
        );

        // While joining the subgroup, Remove is hidden and an unlink request is rejected.
        app.joining_subgroups.insert("unjoined@g.us".into());
        let _ = draw(&mut app);
        let joining_out = draw(&mut app);
        let joining_labels: Vec<String> = joining_out
            .platform_output
            .accesskit_update
            .map(|u| {
                u.nodes
                    .into_iter()
                    .filter_map(|(_, n)| n.label().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        assert!(
            !joining_labels
                .iter()
                .any(|l| l == "Remove from community Topic Chat"),
            "Remove must stay hidden while joining: {joining_labels:?}"
        );

        app.actions.push(Action::UnlinkCommunitySubgroup {
            community: "comm@g.us".into(),
            subgroup: "unjoined@g.us".into(),
            remove_orphan_members: false,
        });
        let _ = draw(&mut app);
        assert!(!app.community_ui.busy);
        assert!(app.community_ui.error.is_some());
    }

    #[test]
    fn overview_uses_overflow_menu_and_edit_info_dialog_prefills_fields() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, _events) =
            App::headless(AppDirs::under(directory.path()), Settings::default());
        app.link = crate::backend::LinkStatus::Connected;
        app.page = Page::Communities;
        app.communities = vec![CommunityInfo {
            id: "comm@g.us".into(),
            name: "Builders".into(),
            description: Some("Original mission".into()),
            participant_count: Some(12),
            subgroups: vec![CommunitySubgroup {
                id: "ann@g.us".into(),
                name: "Announcements".into(),
                participant_count: Some(12),
                is_default_sub_group: true,
                is_general_chat: false,
                is_hidden_group: false,
            }],
        }];
        let mut parent = Chat::new("comm@g.us".into(), "Builders".into());
        parent.admin = true;
        let mut ann = Chat::new("ann@g.us".into(), "Announcements".into());
        ann.admin = true;
        app.chats = vec![parent, ann];
        app.selected_community = Some("comm@g.us".into());

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        app.attach(&ctx);
        let draw = |app: &mut App| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1000.0, 700.0))),
                    ..Default::default()
                },
                |ui| app.frame_ui(ui),
            );
            out.textures_delta.clear();
            out
        };
        let _ = draw(&mut app);
        let out = draw(&mut app);
        let labels: Vec<String> = out
            .platform_output
            .accesskit_update
            .map(|u| {
                u.nodes
                    .into_iter()
                    .filter_map(|(_, n)| n.label().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        assert!(
            labels.iter().any(|l| l == "Community options"),
            "{labels:?}"
        );
        assert!(labels.iter().any(|l| l == "Add groups"), "{labels:?}");
        assert!(
            !labels.iter().any(|l| l == "Deactivate community"),
            "Deactivate community should live inside the overflow menu: {labels:?}"
        );

        app.actions
            .push(Action::ShowDialog(Dialog::EditCommunityInfo(
                "comm@g.us".into(),
            )));
        let _ = draw(&mut app);
        assert_eq!(app.community_ui.edit_name, "Builders");
        assert_eq!(app.community_ui.edit_description, "Original mission");
    }

    #[test]
    fn members_dialog_exposes_add_and_admin_controls_except_for_owner() {
        use crate::model::{CommunityMember, Contact};

        let directory = tempfile::tempdir().unwrap();
        let (mut app, _events) =
            App::headless(AppDirs::under(directory.path()), Settings::default());
        app.link = crate::backend::LinkStatus::Connected;
        app.me = Some("15550000@s.whatsapp.net".into());
        app.communities = vec![CommunityInfo {
            id: "comm@g.us".into(),
            name: "Builders".into(),
            description: None,
            participant_count: Some(3),
            subgroups: Vec::new(),
        }];
        let mut parent = Chat::new("comm@g.us".into(), "Builders".into());
        parent.admin = true;
        app.chats = vec![parent];
        for (id, name) in [
            ("15550001@s.whatsapp.net", "Owner User"),
            ("15550002@s.whatsapp.net", "Regular Member"),
            ("15550003@s.whatsapp.net", "New Contact"),
        ] {
            app.contacts.insert(
                id.into(),
                Contact {
                    id: id.into(),
                    full_name: Some(name.into()),
                    first_name: None,
                    push_name: None,
                    saved: true,
                },
            );
        }
        app.community_ui.members_chat = Some("comm@g.us".into());
        app.community_ui.members = vec![
            CommunityMember {
                id: "15550001@s.whatsapp.net".into(),
                is_owner: true,
                is_admin: true,
            },
            CommunityMember {
                id: "15550002@s.whatsapp.net".into(),
                is_owner: false,
                is_admin: false,
            },
        ];

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let draw_members = |app: &mut App| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(440.0, 520.0))),
                    ..Default::default()
                },
                |ui| members_dialog(app, ui, "comm@g.us"),
            );
            out.textures_delta.clear();
            out
        };
        let _ = draw_members(&mut app);
        let out = draw_members(&mut app);
        let labels: Vec<String> = out
            .platform_output
            .accesskit_update
            .map(|u| {
                u.nodes
                    .into_iter()
                    .filter_map(|(_, n)| n.label().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        assert!(labels.iter().any(|l| l == "Add members"), "{labels:?}");
        assert!(
            labels.iter().any(|l| l == "Options for Regular Member"),
            "non-owner member should have admin menu button: {labels:?}"
        );
        assert!(
            !labels.iter().any(|l| l == "Options for Owner User"),
            "owner must not show admin demote/remove menu button: {labels:?}"
        );

        // Add members modal only lists non-member contacts.
        let mut add_out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(440.0, 520.0))),
                ..Default::default()
            },
            |ui| add_members_dialog(&mut app, ui, "comm@g.us"),
        );
        add_out.textures_delta.clear();
        let add_labels: Vec<String> = add_out
            .platform_output
            .accesskit_update
            .map(|u| {
                u.nodes
                    .into_iter()
                    .filter_map(|(_, n)| n.label().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        assert!(
            add_labels.iter().any(|l| l == "New Contact"),
            "{add_labels:?}"
        );
        assert!(
            !add_labels.iter().any(|l| l == "Regular Member"),
            "existing members should be excluded from add-members picker: {add_labels:?}"
        );

        // Remove confirmation dialog renders cleanly.
        let mut remove_out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(440.0, 320.0))),
                ..Default::default()
            },
            |ui| confirm_remove_member_dialog(&mut app, ui, "comm@g.us", "15550002@s.whatsapp.net"),
        );
        remove_out.textures_delta.clear();
    }

    #[test]
    fn pending_created_community_survives_stale_snapshot_and_clears_on_arrival() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, events) =
            App::headless(AppDirs::under(directory.path()), Settings::default());
        app.link = crate::backend::LinkStatus::Connected;
        let ctx = egui::Context::default();
        app.attach(&ctx);

        let request = app
            .community_ui
            .start_request(Some(Dialog::CreateCommunity));
        app.dialog = Some(Dialog::CreateCommunity);
        events
            .send(crate::backend::Event::CommunityCreated {
                request,
                community: Some("newcomm@g.us".into()),
                error: None,
            })
            .unwrap();
        // A stale snapshot arrives before the new community is saved.
        events
            .send(crate::backend::Event::Communities(vec![CommunityInfo {
                id: "oldcomm@g.us".into(),
                name: "Old".into(),
                description: None,
                participant_count: None,
                subgroups: Vec::new(),
            }]))
            .unwrap();
        app.background_frame(&ctx);
        assert_eq!(app.selected_community.as_deref(), Some("newcomm@g.us"));
        assert_eq!(
            app.community_ui.pending_created_community.as_deref(),
            Some("newcomm@g.us")
        );

        // Once the new community appears in a snapshot, the pending guard clears.
        events
            .send(crate::backend::Event::Communities(vec![
                CommunityInfo {
                    id: "oldcomm@g.us".into(),
                    name: "Old".into(),
                    description: None,
                    participant_count: None,
                    subgroups: Vec::new(),
                },
                CommunityInfo {
                    id: "newcomm@g.us".into(),
                    name: "New".into(),
                    description: None,
                    participant_count: None,
                    subgroups: Vec::new(),
                },
            ]))
            .unwrap();
        app.background_frame(&ctx);
        assert_eq!(app.selected_community.as_deref(), Some("newcomm@g.us"));
        assert_eq!(app.community_ui.pending_created_community, None);

        // If the user cancelled Create and opened another community before WhatsApp replied,
        // creation must not replace the newer selection.
        let req2 = app
            .community_ui
            .start_request(Some(Dialog::CreateCommunity));
        app.dialog = None;
        app.selected_community = Some("oldcomm@g.us".into());
        events
            .send(crate::backend::Event::CommunityCreated {
                request: req2,
                community: Some("latercomm@g.us".into()),
                error: None,
            })
            .unwrap();
        app.background_frame(&ctx);
        assert_eq!(app.selected_community.as_deref(), Some("oldcomm@g.us"));
        assert_eq!(app.community_ui.pending_created_community, None);
    }

    #[test]
    fn closed_subgroup_create_dialog_does_not_steal_open_chat() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, events) =
            App::headless(AppDirs::under(directory.path()), Settings::default());
        app.link = crate::backend::LinkStatus::Connected;
        app.chats = vec![
            Chat::new("active@s.whatsapp.net".into(), "Active".into()),
            Chat::new("created@g.us".into(), "Created".into()),
        ];
        app.open_chat = Some("active@s.whatsapp.net".into());
        let ctx = egui::Context::default();
        app.attach(&ctx);

        let request = app
            .community_ui
            .start_request(Some(Dialog::CreateCommunitySubgroup("comm@g.us".into())));
        // User closes the dialog before WhatsApp replies.
        app.dialog = None;
        events
            .send(crate::backend::Event::CommunitySubgroupCreated {
                request,
                community: "comm@g.us".into(),
                subgroup: Some("created@g.us".into()),
                error: None,
            })
            .unwrap();
        app.background_frame(&ctx);
        assert_eq!(
            app.open_chat.as_deref(),
            Some("active@s.whatsapp.net"),
            "closing the dialog before reply must not switch the open chat"
        );
    }

    #[test]
    fn partial_add_members_refusal_keeps_refused_selected_and_refreshes_roster() {
        use crate::model::Contact;

        let directory = tempfile::tempdir().unwrap();
        let (mut app, events) =
            App::headless(AppDirs::under(directory.path()), Settings::default());
        app.link = crate::backend::LinkStatus::Connected;
        app.contacts.insert(
            "15550002@s.whatsapp.net".into(),
            Contact {
                id: "15550002@s.whatsapp.net".into(),
                full_name: Some("Bob Refused".into()),
                first_name: None,
                push_name: None,
                saved: true,
            },
        );
        let ctx = egui::Context::default();
        app.attach(&ctx);

        let dialog = Dialog::AddCommunityMembers("comm@g.us".into());
        app.dialog = Some(dialog.clone());
        app.community_ui
            .add_members_selected
            .insert("15550001@s.whatsapp.net".into());
        app.community_ui
            .add_members_selected
            .insert("15550002@s.whatsapp.net".into());
        let request = app.community_ui.start_request(Some(dialog.clone()));
        let prev_members_req = app.community_ui.members_request;

        events
            .send(crate::backend::Event::CommunityMembersAdded {
                request,
                community: "comm@g.us".into(),
                added: 1,
                refused: vec!["15550002@s.whatsapp.net".into()],
                error: None,
            })
            .unwrap();
        app.background_frame(&ctx);

        assert_eq!(app.dialog, Some(dialog));
        assert_eq!(app.community_ui.add_members_selected.len(), 1);
        assert!(
            app.community_ui
                .add_members_selected
                .contains("15550002@s.whatsapp.net")
        );
        assert!(
            app.community_ui
                .error
                .as_deref()
                .is_some_and(|e| e.contains("Bob Refused")),
            "error should name the refused contact: {:?}",
            app.community_ui.error
        );
        assert!(
            app.community_ui.members_request > prev_members_req,
            "partial addition should refresh the roster"
        );
    }

    #[test]
    fn reopened_members_dialog_detaches_old_mutation_error_while_keeping_busy() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, events) =
            App::headless(AppDirs::under(directory.path()), Settings::default());
        app.link = crate::backend::LinkStatus::Connected;
        let ctx = egui::Context::default();
        app.attach(&ctx);

        let dialog = Dialog::CommunityMembers("comm@g.us".into());
        app.dialog = Some(dialog.clone());
        let request = app.community_ui.start_request(Some(dialog.clone()));

        // Close and reopen Members before WhatsApp replies.
        app.actions.push(Action::CloseDialog);
        app.actions.push(Action::ShowDialog(dialog));
        app.background_frame(&ctx);
        assert!(app.community_ui.busy);
        assert_eq!(app.community_ui.pending_dialog, None);

        events
            .send(crate::backend::Event::CommunityMemberChanged {
                request,
                community: "comm@g.us".into(),
                member: "15550002@s.whatsapp.net".into(),
                change: crate::model::CommunityMemberChange::Promote,
                error: Some("Refused".into()),
            })
            .unwrap();
        app.background_frame(&ctx);
        assert!(!app.community_ui.busy);
        assert_eq!(
            app.community_ui.error, None,
            "stale member refusal must not leak into reopened dialog"
        );
    }

    #[test]
    fn pending_unlink_blocks_join_for_same_subgroup() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, _events) =
            App::headless(AppDirs::under(directory.path()), Settings::default());
        app.link = crate::backend::LinkStatus::Connected;
        let ctx = egui::Context::default();
        app.attach(&ctx);

        app.actions.push(Action::UnlinkCommunitySubgroup {
            community: "comm@g.us".into(),
            subgroup: "sg@g.us".into(),
            remove_orphan_members: false,
        });
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| app.frame_ui(ui));
        out.textures_delta.clear();
        assert!(app.unlinking_subgroups.contains("sg@g.us"));

        app.actions.push(Action::JoinCommunitySubgroup {
            community: "comm@g.us".into(),
            subgroup: "sg@g.us".into(),
        });
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| app.frame_ui(ui));
        out.textures_delta.clear();
        assert!(
            !app.joining_subgroups.contains("sg@g.us"),
            "join must be refused while unlink is pending"
        );
    }

    #[test]
    fn edit_info_sends_patch_only_and_keeps_footer_visible_on_short_window() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, _events) =
            App::headless(AppDirs::under(directory.path()), Settings::default());
        app.link = crate::backend::LinkStatus::Connected;
        app.communities = vec![CommunityInfo {
            id: "comm@g.us".into(),
            name: "Old Name".into(),
            description: Some("Original desc".into()),
            participant_count: None,
            subgroups: Vec::new(),
        }];
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        app.attach(&ctx);

        app.actions
            .push(Action::ShowDialog(Dialog::EditCommunityInfo(
                "comm@g.us".into(),
            )));
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(520.0, 300.0))),
                ..Default::default()
            },
            |ui| app.frame_ui(ui),
        );
        out.textures_delta.clear();
        assert_eq!(app.community_ui.edit_orig_name, "Old Name");
        assert_eq!(app.community_ui.edit_orig_description, "Original desc");

        // Another admin updates the description while our dialog is open.
        app.communities[0].description = Some("Other admin update".into());
        // User edits only the name.
        app.community_ui.edit_name = "New Name".into();
        let trimmed_name = app.community_ui.edit_name.trim().to_owned();
        let trimmed_desc = app.community_ui.edit_description.trim().to_owned();
        let name_patch =
            (trimmed_name != app.community_ui.edit_orig_name.trim()).then_some(trimmed_name);
        let desc_patch =
            (trimmed_desc != app.community_ui.edit_orig_description.trim()).then_some(trimmed_desc);
        assert_eq!(name_patch.as_deref(), Some("New Name"));
        assert_eq!(desc_patch, None);

        // Long 30-line description still fits inside a 300pt window without hiding Save.
        app.community_ui.edit_description = (0..30)
            .map(|i| format!("Line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(440.0, 300.0))),
                ..Default::default()
            },
            |ui| edit_info_dialog(&mut app, ui, "comm@g.us"),
        );
        out.textures_delta.clear();
        let save_rect = out.platform_output.accesskit_update.and_then(|u| {
            u.nodes
                .into_iter()
                .find_map(|(_, n)| (n.label() == Some("Save")).then(|| n.bounds()).flatten())
        });
        let bounds = save_rect.expect("Save button should be present");
        assert!(
            bounds.y1 <= 300.0,
            "Save button must stay reachable inside 300pt window, got y1={}",
            bounds.y1
        );

        // Partial save (name accepted, description failed) advances only edit_orig_name.
        let (mut app2, events2) =
            App::headless(AppDirs::under(directory.path()), Settings::default());
        app2.link = crate::backend::LinkStatus::Connected;
        app2.attach(&ctx);
        let edit_dialog = Dialog::EditCommunityInfo("comm@g.us".into());
        app2.dialog = Some(edit_dialog.clone());
        app2.community_ui.edit_orig_name = "Old Name".into();
        app2.community_ui.edit_orig_description = "Old Desc".into();
        app2.community_ui.edit_name = "New Name".into();
        app2.community_ui.edit_description = "New Desc".into();
        let req = app2.community_ui.start_request(Some(edit_dialog.clone()));
        events2
            .send(crate::backend::Event::CommunityInfoUpdated {
                request: req,
                community: "comm@g.us".into(),
                accepted_name: Some("New Name".into()),
                accepted_description: None,
                error: Some("Name updated, but description could not be saved: timeout".into()),
            })
            .unwrap();
        app2.background_frame(&ctx);
        assert_eq!(app2.dialog, Some(edit_dialog));
        assert_eq!(app2.community_ui.edit_orig_name, "New Name");
        assert_eq!(app2.community_ui.edit_orig_description, "Old Desc");
        assert_eq!(app2.community_ui.edit_description, "New Desc");
    }

    #[test]
    fn add_members_prunes_newly_ineligible_but_keeps_search_hidden_selection() {
        use crate::model::{CommunityMember, Contact};

        let directory = tempfile::tempdir().unwrap();
        let (mut app, _events) =
            App::headless(AppDirs::under(directory.path()), Settings::default());
        app.link = crate::backend::LinkStatus::Connected;
        for (id, name) in [
            ("15550001@s.whatsapp.net", "Ada"),
            ("15550002@s.whatsapp.net", "Grace"),
        ] {
            app.contacts.insert(
                id.into(),
                Contact {
                    id: id.into(),
                    full_name: Some(name.into()),
                    first_name: None,
                    push_name: None,
                    saved: true,
                },
            );
        }
        app.community_ui
            .add_members_selected
            .insert("15550001@s.whatsapp.net".into());
        app.community_ui
            .add_members_selected
            .insert("15550002@s.whatsapp.net".into());
        // Roster loads and Ada is already a member; search hides Grace.
        app.community_ui.members_chat = Some("comm@g.us".into());
        app.community_ui.members = vec![CommunityMember {
            id: "15550001@s.whatsapp.net".into(),
            is_owner: false,
            is_admin: false,
        }];
        app.community_ui.add_members_search = "zz-no-match".into();

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(440.0, 520.0))),
                ..Default::default()
            },
            |ui| add_members_dialog(&mut app, ui, "comm@g.us"),
        );
        out.textures_delta.clear();

        assert!(
            !app.community_ui
                .add_members_selected
                .contains("15550001@s.whatsapp.net"),
            "existing member Ada must be pruned from selection"
        );
        assert!(
            app.community_ui
                .add_members_selected
                .contains("15550002@s.whatsapp.net"),
            "eligible contact Grace hidden only by search must stay selected"
        );
    }

    #[test]
    fn offline_unjoined_announcements_row_is_non_interactive_and_empty_cta_has_tab_stop() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, _events) =
            App::headless(AppDirs::under(directory.path()), Settings::default());
        app.link = crate::backend::LinkStatus::Connected;
        app.page = Page::Communities;
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        app.attach(&ctx);

        // Empty state New community button registers Stop::CommunityList(0).
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1000.0, 700.0))),
                ..Default::default()
            },
            |ui| app.frame_ui(ui),
        );
        out.textures_delta.clear();
        assert!(
            crate::ui::focus::control(&ctx, Stop::CommunityList(0)).is_some(),
            "empty-state New community button must register a tab stop"
        );

        // Disconnected with an unjoined Announcements row: no tab stop for that row.
        app.link = crate::backend::LinkStatus::Disconnected {
            reason: "offline".into(),
        };
        app.communities = vec![CommunityInfo {
            id: "comm@g.us".into(),
            name: "Builders".into(),
            description: None,
            participant_count: Some(5),
            subgroups: vec![CommunitySubgroup {
                id: "ann@g.us".into(),
                name: "Announcements".into(),
                participant_count: Some(5),
                is_default_sub_group: true,
                is_general_chat: false,
                is_hidden_group: false,
            }],
        }];
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1000.0, 700.0))),
                ..Default::default()
            },
            |ui| app.frame_ui(ui),
        );
        out.textures_delta.clear();
        // Community row is Stop::CommunityList(0), View all is Stop::CommunityList(2)
        // because Stop::CommunityList(1) (the offline unjoined Announcements row) was skipped.
        assert!(crate::ui::focus::control(&ctx, Stop::CommunityList(0)).is_some());
        assert!(
            crate::ui::focus::control(&ctx, Stop::CommunityList(1)).is_none(),
            "offline unjoined Announcements row must not register a tab stop"
        );
        let ann_disabled = out.platform_output.accesskit_update.is_some_and(|u| {
            u.nodes.into_iter().any(|(_, n)| {
                n.label()
                    .is_some_and(|l| l.contains("Announcements") && l.contains("Connect to join"))
                    && n.is_disabled()
            })
        });
        assert!(
            ann_disabled,
            "offline unjoined Announcements row should report disabled in AccessKit"
        );
    }

    #[test]
    fn community_chevron_toggles_collapse_without_opening_overview() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, _events) = App::headless(
            crate::paths::AppDirs::under(dir.path()),
            crate::settings::Settings::default(),
        );
        app.page = crate::model::Page::Communities;
        let mut general = Chat::new("gen@g.us".into(), "General".into());
        general.parent_group_jid = Some("comm@g.us".into());
        general.unread = 3;
        app.chats.push(general);
        app.communities = vec![CommunityInfo {
            id: "comm@g.us".into(),
            name: "Builders".into(),
            description: None,
            participant_count: Some(12),
            subgroups: vec![CommunitySubgroup {
                id: "gen@g.us".into(),
                name: "General".into(),
                participant_count: Some(12),
                is_default_sub_group: false,
                is_general_chat: true,
                is_hidden_group: false,
            }],
        }];
        let ctx = egui::Context::default();
        app.attach(&ctx);

        let click = |pos: egui::Pos2| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        let frame = |app: &mut App, events| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(320.0, 400.0))),
                    events,
                    ..Default::default()
                },
                |ui| list(app, ui),
            );
            out.textures_delta.clear();
        };

        // Even with an unread badge on the community, the collapse chevron is present and clickable.
        frame(&mut app, vec![]);
        let toggle_rect = ctx
            .data(|data| {
                data.get_temp::<Option<Rect>>(community_collapse_toggle_id("comm@g.us"))
                    .flatten()
            })
            .expect("collapse chevron rendered even when unread badge is shown");

        frame(&mut app, click(toggle_rect.center()));
        assert_eq!(
            app.actions,
            vec![Action::ToggleCollapseCommunity("comm@g.us".into())],
            "clicking chevron must toggle collapse without opening the community overview"
        );

        // Clicking the rest of the row opens the community overview without toggling collapse.
        app.actions.clear();
        let row_click = pos2(toggle_rect.left() - 80.0, toggle_rect.center().y);
        frame(&mut app, click(row_click));
        assert_eq!(
            app.actions,
            vec![Action::OpenCommunity("comm@g.us".into())],
            "clicking the community row outside the chevron must open its overview"
        );
    }

    #[test]
    fn created_community_subgroup_skips_phone_history_sync_and_modal_error_avoids_duplicate_toast()
    {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, events) =
            App::headless(AppDirs::under(directory.path()), Settings::default());
        let dialog = Some(Dialog::CreateCommunitySubgroup("comm@g.us".into()));
        let request = app.community_ui.start_request(dialog.clone());
        app.dialog = dialog;

        events
            .send(crate::backend::Event::CommunitySubgroupCreated {
                request,
                community: "comm@g.us".into(),
                subgroup: Some("new-sub@g.us".into()),
                error: None,
            })
            .unwrap();
        let ctx = egui::Context::default();
        app.attach(&ctx);
        app.background_frame(&ctx);
        assert!(
            app.conversations
                .get("new-sub@g.us")
                .is_some_and(|conv| conv.phone_exhausted),
            "newly created subgroup must mark phone_exhausted so it does not fetch older history"
        );
        app.open_chat = Some("new-sub@g.us".into());
        events
            .send(crate::backend::Event::Messages {
                chat: "new-sub@g.us".into(),
                messages: Vec::new(),
                older: false,
                complete: true,
            })
            .unwrap();
        app.background_frame(&ctx);
        assert!(
            app.conversations
                .get("new-sub@g.us")
                .is_some_and(|conv| !conv.fetching_phone),
            "newly created empty subgroup must not start fetching older messages from phone"
        );

        // Open AddCommunityMembers modal: an error must appear inline without duplicating a toast.
        app.toasts.clear();
        let add_dialog = Some(Dialog::AddCommunityMembers("comm@g.us".into()));
        let add_req = app.community_ui.start_request(add_dialog.clone());
        app.dialog = add_dialog;
        events
            .send(crate::backend::Event::CommunityMembersAdded {
                request: add_req,
                community: "comm@g.us".into(),
                added: 0,
                refused: Vec::new(),
                error: Some("server rejected request".into()),
            })
            .unwrap();
        app.background_frame(&ctx);
        assert_eq!(
            app.community_ui.error.as_deref(),
            Some("server rejected request")
        );
        assert!(
            app.toasts.is_empty(),
            "inline modal error must not also spawn a duplicate toast"
        );
    }

    #[test]
    fn community_member_pickers_sort_selected_contacts_to_top() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, _events) =
            App::headless(AppDirs::under(directory.path()), Settings::default());
        for (id, name) in [
            ("1@s.whatsapp.net", "Alice"),
            ("2@s.whatsapp.net", "Bob"),
            ("3@s.whatsapp.net", "Zara"),
        ] {
            app.contacts.insert(
                id.into(),
                crate::model::Contact {
                    id: id.into(),
                    full_name: Some(name.into()),
                    first_name: None,
                    push_name: None,
                    saved: true,
                },
            );
        }
        app.community_ui
            .add_members_selected
            .insert("3@s.whatsapp.net".into());
        let ctx = egui::Context::default();
        app.attach(&ctx);
        let mut labels = Vec::new();
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(440.0, 500.0))),
                ..Default::default()
            },
            |ui| {
                add_members_dialog(&mut app, ui, "comm@g.us");
            },
        );
        out.textures_delta.clear();
        for shape in out.shapes {
            if let egui::epaint::Shape::Text(text) = shape.shape {
                let s = text.galley.text().to_owned();
                if matches!(s.as_str(), "Alice" | "Bob" | "Zara") {
                    labels.push(s);
                }
            }
        }
        assert_eq!(
            labels,
            vec!["Zara", "Alice", "Bob"],
            "selected contact Zara must be sorted to the top of Add members list"
        );
    }

    #[test]
    fn subgroup_title_prefers_live_renamed_chat_name() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, _events) =
            App::headless(AppDirs::under(directory.path()), Settings::default());
        let mut chat = Chat::new("sub@g.us".into(), "[DEV] QC/BUG REPORT".into());
        chat.group_subject_known = true;
        app.chats.push(chat);
        let sg = CommunitySubgroup {
            id: "sub@g.us".into(),
            name: "[Testing] Grup Matkul 2".into(),
            participant_count: Some(2),
            is_default_sub_group: false,
            is_general_chat: false,
            is_hidden_group: false,
        };
        assert_eq!(subgroup_title(&app, &sg), "[DEV] QC/BUG REPORT");
    }
}
