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

/// A subgroup's name: its chat's own while we are in it, which follows a
/// rename at once, else the one the community lists.
fn subgroup_title(app: &App, sg: &CommunitySubgroup) -> String {
    if !sg.is_default_sub_group
        && let Some(chat) = visible_chat(app, &sg.id).filter(|chat| !chat.left)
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
            let activity = community
                .subgroups
                .iter()
                .filter_map(|sg| visible_chat(app, &sg.id))
                .filter(|chat| !chat.left)
                .map(|chat| chat.last_activity)
                .max()
                .unwrap_or(0);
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

/// Stable id of a community row's context menu.
pub fn community_menu_id(id: &str) -> egui::Id {
    egui::Id::unique(("community-menu", id))
}

/// What a list row leads with: a picture, or the Announcements bell.
enum Lead<'a> {
    Avatar { name: &'a str, id: &'a str },
    Announcements,
}

/// A row laid out exactly as a chat row ([`row_layout`]): its lead at the
/// left, the name with the time beside it, the line under the name with its
/// pin, unread badge and collapse toggle at its end.
struct Entry<'a> {
    id: egui::Id,
    lead: Lead<'a>,
    title: &'a str,
    line: &'a str,
    stamp: String,
    pinned: bool,
    unread: Option<(u32, bool, bool)>,
    collapse_toggle: Option<(egui::Id, bool, Stop)>,
    selected: bool,
    stop: Stop,
}

/// The row's response, and its collapse toggle's when it has one.
type EntryResponse = (egui::Response, Option<egui::Response>);

fn entry_row(app: &mut App, ui: &mut egui::Ui, entry: Entry<'_>) -> EntryResponse {
    super::mirror::row(ui, |ui| entry_row_ltr(app, ui, entry))
}

/// The side of a collapse toggle's icon, and of the plate that answers.
const TOGGLE_ICON: f32 = 14.0;
const TOGGLE: f32 = 22.0;

fn entry_row_ltr(app: &mut App, ui: &mut egui::Ui, entry: Entry<'_>) -> EntryResponse {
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
    let mut spoken = if entry.line.is_empty() {
        entry.title.to_owned()
    } else {
        format!("{}, {}", entry.title, entry.line)
    };
    if entry.pinned {
        // The pin says so only to the eye.
        spoken = format!("{spoken}, {}", gettext(app.locale, "Pinned"));
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Button,
            ui.is_enabled(),
            entry.selected,
            spoken.as_str(),
        )
    });
    let line_y = rect.top() + row_layout::LINE_TOP;
    let right = rect.right() - row_layout::RIGHT_INSET;
    // As the row does, its toggle answers Tab and a screen reader while it
    // is scrolled out of sight.
    let toggle = entry.collapse_toggle.map(|(id, collapsed, stop)| {
        // Its icon ends where the time above it does. Mirrored, it sits and
        // answers at the row's left.
        let rect = super::mirror::place(
            ui,
            Rect::from_center_size(
                pos2(right - TOGGLE_ICON / 2.0, line_y + 8.0),
                Vec2::splat(TOGGLE),
            ),
        );
        let label = if collapsed {
            gettext(app.locale, "Expand")
        } else {
            gettext(app.locale, "Collapse")
        };
        let toggle = ui
            .interact(rect, id, Sense::click())
            .tab_stop(stop)
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .bidi_hover_text(label.as_ref());
        theme::reveal_focus(&toggle);
        toggle.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                ui.is_enabled(),
                format!("{label} · {}", entry.title),
            )
        });
        (toggle, collapsed)
    });
    if !ui.is_rect_visible(rect) {
        return (response, toggle.map(|(toggle, _)| toggle));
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
    let mut line_right = right;
    if let Some((toggle, collapsed)) = &toggle {
        super::mirror::kept(ui, || {
            let center = toggle.rect.center();
            if toggle.is_pointer_button_down_on() {
                ui.painter()
                    .circle_filled(center, TOGGLE / 2.0, palette.surface_active);
            } else if toggle.hovered() {
                ui.painter()
                    .circle_filled(center, TOGGLE / 2.0, palette.surface_hover);
            }
            let icon = if *collapsed {
                super::mirror::icon(Icon::ChevronRight, super::mirror::rtl(ui.ctx()))
            } else {
                Icon::ChevronDown
            };
            let color = if toggle.hovered() {
                palette.text
            } else {
                palette.dim
            };
            icon.image(color, TOGGLE_ICON)
                .paint_at(ui, Rect::from_center_size(center, Vec2::splat(TOGGLE_ICON)));
        });
        line_right -= TOGGLE_ICON + row_layout::BADGE_GAP;
    }
    if let Some((count, marked, muted)) = entry.unread.filter(|_| unread) {
        let width = widgets::unread_indicator_right(
            ui,
            &palette,
            pos2(line_right, line_y + 8.0),
            count,
            marked,
            muted,
        );
        line_right -= width + row_layout::BADGE_GAP;
    }
    if entry.pinned {
        line_right = super::chats::pin_mark(ui, &palette, pos2(line_right, line_y + 8.0));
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
    (response, toggle.map(|(toggle, _)| toggle))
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
    can_move_up: bool,
    can_move_down: bool,
    stop_index: &mut u16,
) {
    super::mirror::row(ui, |ui| {
        community_rows_ltr(
            app,
            ui,
            community,
            needle,
            can_move_up,
            can_move_down,
            stop_index,
        )
    })
}

fn community_rows_ltr(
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
    let meta = community_meta(locale, visible_count, community.participant_count);
    let pinned = app.is_community_pinned(&community.id);
    let searching = !needle.is_empty();
    let collapsed = !searching && app.is_community_collapsed(&community.id);
    let row_stop = next_stop(stop_index, Stop::CommunityList);
    let toggle_stop = (!searching).then(|| next_stop(stop_index, Stop::CommunityList));
    let (response, toggle) = entry_row(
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
            pinned,
            unread: (unread > 0).then(|| (u32::try_from(unread).unwrap_or(u32::MAX), false, false)),
            collapse_toggle: toggle_stop
                .map(|stop| (community_collapse_toggle_id(&community.id), collapsed, stop)),
            selected: app.selected_community.as_deref() == Some(community.id.as_str())
                && app.open_chat.is_none(),
            stop: row_stop,
        },
    );
    let toggle_clicked = toggle.as_ref().is_some_and(egui::Response::clicked);
    // The menu opens anywhere on the row, its toggle too.
    let menu_area = toggle.map_or_else(|| response.clone(), |toggle| response.union(toggle));
    fastframe_ui::Menu::new()
        .id(community_menu_id(&community.id))
        .min_width(196.0)
        .show_context(&menu_area, |menu| {
            let (pin_icon, pin_label) = if pinned {
                (Icon::PinOff, gettext(locale, "Unpin community"))
            } else {
                (Icon::Pin, gettext(locale, "Pin community"))
            };
            if super::menu::item(menu, Some(pin_icon), pin_label.as_ref()) {
                app.actions
                    .push(Action::TogglePinCommunity(community.id.clone()));
            }
            if can_move_up
                && super::menu::item(
                    menu,
                    Some(Icon::ChevronUp),
                    gettext(locale, "Move up").as_ref(),
                )
            {
                app.actions.push(Action::MovePinnedCommunity {
                    community: community.id.clone(),
                    up: true,
                });
            }
            if can_move_down
                && super::menu::item(
                    menu,
                    Some(Icon::ChevronDown),
                    gettext(locale, "Move down").as_ref(),
                )
            {
                app.actions.push(Action::MovePinnedCommunity {
                    community: community.id.clone(),
                    up: false,
                });
            }
            if !searching {
                let (fold_icon, fold_label) = if collapsed {
                    (Icon::ChevronDown, gettext(locale, "Expand"))
                } else {
                    (Icon::ChevronUp, gettext(locale, "Collapse"))
                };
                if super::menu::item(menu, Some(fold_icon), fold_label.as_ref()) {
                    app.actions
                        .push(Action::ToggleCollapseCommunity(community.id.clone()));
                }
            }
            menu.separator();
            if super::menu::item(
                menu,
                Some(Icon::ChevronRight),
                gettext(locale, "Open overview").as_ref(),
            ) {
                app.actions
                    .push(Action::OpenCommunity(community.id.clone()));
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
            pinned: false,
            unread: chat
                .as_ref()
                .map(|c| (c.unread, c.marked_unread, c.muted(crate::util::now()))),
            collapse_toggle: None,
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
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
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
                        if app.can_manage_community(&community.id) {
                            let connected = app.is_connected();
                            let new_group_btn = ui
                                .add_enabled_ui(connected, |ui| {
                                    theme::pill_button(
                                        ui,
                                        &palette,
                                        gettext(locale, "New group").as_ref(),
                                        false,
                                    )
                                    .bidi_disabled_hover_text(
                                        gettext(locale, "Connect to WhatsApp to create a group."),
                                    )
                                })
                                .inner
                                .tab_stop(next_stop(&mut overview_stop, Stop::CommunityOverview));
                            theme::reveal_focus(&new_group_btn);
                            if connected && new_group_btn.clicked() {
                                app.actions.push(Action::ShowDialog(
                                    crate::model::Dialog::NewCommunityGroup(community.id.clone()),
                                ));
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
                    subgroup_title(app, sg)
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
                            &title_text,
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
                        subgroup_title(app, sg)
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
    fn communities_sort_pinned_then_newest_activity_and_support_collapse_expand() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, _events) = App::headless(
            crate::paths::AppDirs::under(dir.path()),
            crate::settings::Settings::default(),
        );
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

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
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

        // Pin Alpha even though it has the oldest activity; order must be Alpha, Beta, Gamma.
        run_action(&mut app, Action::TogglePinCommunity("alpha@g.us".into()));
        // Collapse Beta so its subgroup row is hidden unless searching.
        run_action(
            &mut app,
            Action::ToggleCollapseCommunity("beta@g.us".into()),
        );

        let draw_list = |app: &mut App| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(360.0, 720.0))),
                    ..Default::default()
                },
                |ui| list(app, ui),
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
                .find_map(|(_, node)| {
                    node.label()
                        .filter(|l| l.starts_with(label))
                        .and_then(|_| node.bounds())
                        .map(|b| b.y0)
                })
                .unwrap_or_else(|| panic!("missing row starting with {label:?}"))
        };
        assert!(header_y("Alpha,") < header_y("Beta,"));
        assert!(header_y("Beta,") < header_y("Gamma,"));
        assert!(
            !nodes
                .iter()
                .any(|(_, n)| n.label().is_some_and(|l| l.starts_with("Beta Chat"))),
            "collapsed community hides its subgroup rows"
        );

        // Searching temporarily expands collapsed communities to show matches.
        app.communities_search = "Beta Chat".into();
        let output = draw_list(&mut app);
        let nodes = output
            .platform_output
            .accesskit_update
            .expect("accessibility tree")
            .nodes;
        assert!(
            nodes
                .iter()
                .any(|(_, n)| n.label().is_some_and(|l| l.starts_with("Beta Chat"))),
            "searching reveals matching subgroup rows inside collapsed communities"
        );

        // Reordering two pinned communities swaps their display order.
        app.communities_search.clear();
        run_action(&mut app, Action::TogglePinCommunity("gamma@g.us".into()));
        assert_eq!(
            app.account().settings.pinned_communities,
            vec!["alpha@g.us", "gamma@g.us"]
        );
        run_action(
            &mut app,
            Action::MovePinnedCommunity {
                community: "gamma@g.us".into(),
                up: true,
            },
        );
        assert_eq!(
            app.account().settings.pinned_communities,
            vec!["gamma@g.us", "alpha@g.us"]
        );
    }

    #[test]
    fn community_chevron_toggles_collapse_without_opening_overview_in_ltr_and_rtl() {
        for rtl in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let (mut app, _events) = App::headless(
                crate::paths::AppDirs::under(dir.path()),
                crate::settings::Settings::default(),
            );
            app.page = Page::Communities;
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
                        screen_rect: Some(Rect::from_min_size(
                            egui::Pos2::ZERO,
                            vec2(320.0, 400.0),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        crate::ui::mirror::set_rtl(ui.ctx(), rtl);
                        list(app, ui);
                    },
                );
                out.textures_delta.clear();
            };

            frame(&mut app, vec![]);
            let toggle_rect = ctx
                .read_response(community_collapse_toggle_id("comm@g.us"))
                .expect("collapse chevron rendered even when unread badge is shown")
                .rect;
            if rtl {
                assert!(
                    toggle_rect.center().x < 160.0,
                    "RTL collapse chevron must sit on the left side: {toggle_rect:?}"
                );
            } else {
                assert!(
                    toggle_rect.center().x > 160.0,
                    "LTR collapse chevron must sit on the right side: {toggle_rect:?}"
                );
            }

            frame(&mut app, click(toggle_rect.center()));
            assert_eq!(
                app.actions,
                vec![Action::ToggleCollapseCommunity("comm@g.us".into())],
                "clicking chevron must toggle collapse without opening overview (rtl={rtl})"
            );
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1000.0, 700.0))),
                    ..Default::default()
                },
                |ui| app.frame_ui(ui),
            );
            out.textures_delta.clear();
            assert!(app.is_community_collapsed("comm@g.us"));
            assert!(app.selected_community.is_none());
        }
    }

    #[test]
    fn community_chevron_and_context_menu_are_keyboard_accessible() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, _events) = App::headless(
            crate::paths::AppDirs::under(dir.path()),
            crate::settings::Settings::default(),
        );
        app.page = Page::Communities;
        let mut general = Chat::new("gen@g.us".into(), "General".into());
        general.parent_group_jid = Some("comm@g.us".into());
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
        // Subgroup open beside the Communities list exercises the custom focus engine.
        app.open_chat = Some("gen@g.us".into());
        let ctx = egui::Context::default();
        app.attach(&ctx);

        let key_press = |key: egui::Key, modifiers: egui::Modifiers| {
            vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }]
        };
        let frame = |app: &mut App, events| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1000.0, 700.0))),
                    events,
                    ..Default::default()
                },
                |ui| app.frame_ui(ui),
            );
            out.textures_delta.clear();
        };

        // Prime layout and focus the community row.
        frame(&mut app, vec![]);
        let row_id = community_row_id("comm@g.us");
        let toggle_id = community_collapse_toggle_id("comm@g.us");
        ctx.memory_mut(|m| m.request_focus(row_id));
        frame(&mut app, vec![]);
        assert_eq!(ctx.memory(|m| m.focused()), Some(row_id));

        // Tab from the community row must land on the collapse chevron toggle.
        frame(&mut app, key_press(egui::Key::Tab, egui::Modifiers::NONE));
        assert_eq!(
            ctx.memory(|m| m.focused()),
            Some(toggle_id),
            "Tab from community row must reach the collapse chevron"
        );

        // Space on the focused chevron toggles collapse.
        frame(&mut app, key_press(egui::Key::Space, egui::Modifiers::NONE));
        frame(&mut app, vec![]);
        assert!(app.is_community_collapsed("comm@g.us"));

        // Shift+F10 on the focused community row opens the context menu and
        // lets keyboard users pin the community.
        ctx.memory_mut(|m| m.request_focus(row_id));
        frame(&mut app, vec![]);
        frame(&mut app, key_press(egui::Key::F10, egui::Modifiers::SHIFT));
        frame(&mut app, vec![]);
        assert!(
            egui::Popup::is_id_open(&ctx, community_menu_id("comm@g.us")),
            "Shift+F10 on a focused community row must open its context menu"
        );
        frame(&mut app, key_press(egui::Key::Enter, egui::Modifiers::NONE));
        frame(&mut app, vec![]);
        assert!(
            app.is_community_pinned("comm@g.us"),
            "activating the first menu item via keyboard must pin the community"
        );
    }

    /// An account in `count` communities ("Community 0" and on) of one group
    /// each, the first one's active last.
    fn in_communities(directory: &std::path::Path, count: usize) -> App {
        let (mut app, _events) = App::headless(AppDirs::under(directory), Settings::default());
        app.page = Page::Communities;
        for index in 0..count {
            let group = format!("group-{index}@g.us");
            let mut chat = Chat::new(group.clone(), format!("Group {index}"));
            chat.last_activity = 1_000 - index as i64;
            app.chats.push(chat);
            app.communities.push(CommunityInfo {
                id: community_id(index),
                name: format!("Community {index}"),
                description: None,
                participant_count: Some(5),
                subgroups: vec![CommunitySubgroup {
                    id: group,
                    name: format!("Group {index}"),
                    participant_count: Some(5),
                    is_default_sub_group: false,
                    is_general_chat: false,
                    is_hidden_group: false,
                }],
            });
        }
        app
    }

    fn community_id(index: usize) -> String {
        format!("community-{index}@g.us")
    }

    /// Draws the list alone and returns the names a screen reader hears, top
    /// to bottom.
    fn spoken(app: &mut App, ctx: &egui::Context) -> Vec<String> {
        let mut names = Vec::new();
        for _ in 0..2 {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(360.0, 720.0))),
                    ..Default::default()
                },
                |ui| list(app, ui),
            );
            output.textures_delta.clear();
            let nodes = output
                .platform_output
                .accesskit_update
                .expect("accessibility tree")
                .nodes;
            let mut placed: Vec<(f64, f64, String)> = nodes
                .iter()
                .filter_map(|(_, node)| {
                    let bounds = node.bounds()?;
                    Some((bounds.y0, bounds.x0, node.label()?.to_owned()))
                })
                .collect();
            placed.sort_by(|a, b| a.partial_cmp(b).expect("finite places"));
            names = placed.into_iter().map(|(_, _, name)| name).collect();
        }
        names
    }

    /// A pin is a picture and the arrow says nothing of whose it is, so both
    /// are said, for the rows scrolled out of sight too.
    #[test]
    fn a_screen_reader_hears_the_pin_and_whose_groups_the_arrow_folds() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = in_communities(dir.path(), 9);
        let settings = &mut app.account_mut().settings;
        settings.pinned_communities = vec![community_id(3)];
        settings.collapsed_communities = vec![community_id(8)];
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        app.attach(&ctx);
        let names = spoken(&mut app, &ctx);
        let says = |name: &str| names.iter().any(|spoken| spoken == name);
        assert!(
            says("Community 3, 1 group · 5 members, Pinned"),
            "{names:?}"
        );
        assert!(says("Community 0, 1 group · 5 members"), "{names:?}");
        assert!(says("Collapse · Community 0"), "{names:?}");
        assert!(says("Expand · Community 8"), "{names:?}");
        let last = ctx
            .read_response(community_collapse_toggle_id(&community_id(8)))
            .expect("the last row's toggle");
        assert!(last.rect.top() > 720.0, "it is out of sight: {last:?}");
    }

    /// A pinned community that is gone, because we left it, keeps its place
    /// for when it returns, but takes no step of the others'.
    #[test]
    fn a_pinned_community_that_is_gone_takes_no_step_in_the_order() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = in_communities(dir.path(), 3);
        app.account_mut().settings.pinned_communities =
            vec![community_id(1), "left@g.us".into(), community_id(2)];
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        app.attach(&ctx);
        let move_last = |app: &mut App, up: bool| {
            app.actions.push(Action::MovePinnedCommunity {
                community: community_id(2),
                up,
            });
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| app.frame_ui(ui));
            output.textures_delta.clear();
        };
        let order = |app: &mut App| -> Vec<String> {
            spoken(app, &ctx)
                .into_iter()
                .filter(|name| name.starts_with("Community "))
                .map(|name| name.chars().take("Community 0".len()).collect())
                .collect()
        };
        assert_eq!(
            order(&mut app),
            ["Community 1", "Community 2", "Community 0"]
        );
        move_last(&mut app, true);
        assert_eq!(
            order(&mut app),
            ["Community 2", "Community 1", "Community 0"]
        );
        move_last(&mut app, false);
        assert_eq!(
            order(&mut app),
            ["Community 1", "Community 2", "Community 0"]
        );
    }

    /// A group we left does not move its community up the list.
    #[test]
    fn a_group_we_left_does_not_count_as_activity() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = in_communities(dir.path(), 2);
        app.chats[0].left = true;
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        app.attach(&ctx);
        let names = spoken(&mut app, &ctx);
        let place = |name: &str| {
            names
                .iter()
                .position(|spoken| spoken.starts_with(name))
                .unwrap_or_else(|| panic!("{name} in {names:?}"))
        };
        assert!(place("Community 1") < place("Community 0"));
    }

    #[test]
    fn subgroup_title_prefers_live_renamed_chat_name() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, _events) = App::headless(AppDirs::under(dir.path()), Settings::default());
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
        // A group we left keeps the name it had then, so the community's is
        // the newer one.
        app.chats[0].left = true;
        assert_eq!(subgroup_title(&app, &sg), "Stale Snapshot Name");
    }

    #[test]
    fn community_new_group_uses_new_group_draft_and_handles_back_and_unadded() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, _events) = App::headless(AppDirs::under(dir.path()), Settings::default());
        let (backend, mut commands) = crate::backend::Backend::recording();
        app.backend = backend;
        app.link = crate::backend::LinkStatus::Connected;
        app.communities = vec![CommunityInfo {
            id: "comm@g.us".into(),
            name: "Builders".into(),
            description: None,
            participant_count: Some(2),
            subgroups: vec![CommunitySubgroup {
                id: "ann@g.us".into(),
                name: "Announcements".into(),
                participant_count: Some(2),
                is_default_sub_group: true,
                is_general_chat: false,
                is_hidden_group: false,
            }],
        }];
        let mut ann = Chat::new("ann@g.us".into(), "Announcements".into());
        ann.parent_group_jid = Some("comm@g.us".into());
        ann.is_default_sub_group = true;
        app.chats.push(ann);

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

        // Non-admin cannot open the dialog.
        assert!(!app.can_manage_community("comm@g.us"));
        run_action(
            &mut app,
            Action::ShowDialog(crate::model::Dialog::NewCommunityGroup("comm@g.us".into())),
        );
        assert!(app.dialog.is_none());
        assert!(app.new_group.is_none());

        // Admin opens NewCommunityGroup with Draft::in_community and can advance with 0 members.
        app.chats[0].admin = true;
        assert!(app.can_manage_community("comm@g.us"));
        run_action(
            &mut app,
            Action::ShowDialog(crate::model::Dialog::NewCommunityGroup("comm@g.us".into())),
        );
        assert_eq!(
            app.dialog,
            Some(crate::model::Dialog::NewCommunityGroup("comm@g.us".into()))
        );
        assert_eq!(
            app.new_group.as_ref().and_then(|d| d.community.as_deref()),
            Some("comm@g.us")
        );

        run_action(&mut app, Action::NewGroupNext);
        assert_eq!(
            app.new_group.as_ref().map(|d| d.stage),
            Some(crate::new_group::Stage::Naming)
        );
        // Back returns to Choosing, then closes the standalone dialog.
        run_action(&mut app, Action::NewGroupBack);
        assert_eq!(
            app.new_group.as_ref().map(|d| d.stage),
            Some(crate::new_group::Stage::Choosing)
        );
        run_action(&mut app, Action::NewGroupBack);
        assert!(app.new_group.is_none());
        // Run one more frame to drain Action::CloseDialog queued by NewGroupBack.
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| app.frame_ui(ui));
        output.textures_delta.clear();
        assert!(app.dialog.is_none());

        // Creating with zero members sends Command::CreateGroup with community set.
        run_action(
            &mut app,
            Action::ShowDialog(crate::model::Dialog::NewCommunityGroup("comm@g.us".into())),
        );
        run_action(&mut app, Action::NewGroupNext);
        app.new_group.as_mut().unwrap().name = "Backend".into();
        run_action(&mut app, Action::CreateGroup);
        let request = std::iter::from_fn(|| commands.try_recv().ok())
            .find_map(|command| match command {
                crate::backend::Command::CreateGroup {
                    request,
                    subject,
                    members,
                    picture: None,
                    community,
                } => {
                    assert_eq!(subject, "Backend");
                    assert!(members.is_empty());
                    assert_eq!(community.as_deref(), Some("comm@g.us"));
                    Some(request)
                }
                _ => None,
            })
            .expect("expected CreateGroup command");

        app.apply_backend_event(
            crate::backend::Event::GroupCreated {
                request,
                result: Ok(crate::new_group::Created {
                    chat: "sub@g.us".into(),
                    unadded: vec!["15550000001@s.whatsapp.net".into()],
                    community: Some("comm@g.us".into()),
                }),
            },
            true,
        );
        assert!(app.dialog.is_none());
        assert!(app.new_group.is_none());
        assert!(app.actions.contains(&Action::OpenChat("sub@g.us".into())));
        assert!(
            app.conversations
                .get("sub@g.us")
                .is_some_and(|conv| conv.phone_exhausted),
            "new community subgroup should mark phone history exhausted"
        );

        // Closing a subgroup dialog invalidates ownership so a late completion
        // does not clobber a replacement dialog or steal focus, while still
        // marking phone_exhausted and reporting unadded members when live.
        app.actions.clear();
        app.toasts.clear();
        run_action(
            &mut app,
            Action::ShowDialog(crate::model::Dialog::NewCommunityGroup("comm@g.us".into())),
        );
        run_action(&mut app, Action::NewGroupNext);
        app.new_group.as_mut().unwrap().name = "First".into();
        run_action(&mut app, Action::CreateGroup);
        let dismissed_request = std::iter::from_fn(|| commands.try_recv().ok())
            .find_map(|command| match command {
                crate::backend::Command::CreateGroup { request, .. } => Some(request),
                _ => None,
            })
            .expect("expected CreateGroup command");
        run_action(&mut app, Action::CloseDialog);
        run_action(
            &mut app,
            Action::ShowDialog(crate::model::Dialog::NewCommunityGroup("comm@g.us".into())),
        );
        app.apply_backend_event(
            crate::backend::Event::GroupCreated {
                request: dismissed_request,
                result: Ok(crate::new_group::Created {
                    chat: "sub2@g.us".into(),
                    unadded: vec!["15550000001@s.whatsapp.net".into()],
                    community: Some("comm@g.us".into()),
                }),
            },
            true,
        );
        assert!(matches!(
            app.dialog,
            Some(crate::model::Dialog::NewCommunityGroup(_))
        ));
        assert!(app.new_group.is_some());
        assert!(!app.actions.contains(&Action::OpenChat("sub2@g.us".into())));
        assert!(
            app.toasts
                .iter()
                .any(|toast| toast.message.contains("could not be added")),
            "dismissed live subgroup completion should still report unadded members"
        );
        assert!(
            app.conversations
                .get("sub2@g.us")
                .is_some_and(|conv| conv.phone_exhausted),
            "dismissed subgroup completion should still mark phone history exhausted"
        );

        // Inactive-account completion still marks phone_exhausted without touching UI.
        app.toasts.clear();
        app.apply_backend_event(
            crate::backend::Event::GroupCreated {
                request: dismissed_request.wrapping_add(99),
                result: Ok(crate::new_group::Created {
                    chat: "sub3@g.us".into(),
                    unadded: vec!["15550000001@s.whatsapp.net".into()],
                    community: Some("comm@g.us".into()),
                }),
            },
            false,
        );
        assert!(app.toasts.is_empty());
        assert!(
            app.conversations
                .get("sub3@g.us")
                .is_some_and(|conv| conv.phone_exhausted),
            "inactive-account subgroup completion should still mark phone history exhausted"
        );
    }
}
