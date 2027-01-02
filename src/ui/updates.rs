//! The Updates page: the account's status ("story") updates, newest first,
//! and the viewer and composer beside them.
//!
//! Statuses live for 24 hours. The worker files them in the archive and the
//! page reads one list per poster: a ring marks a poster with something new,
//! and opening one marks their posts viewed here and on WhatsApp.

use egui::{Align, Color32, Frame, Key, Layout, Margin, Rect, RichText, Sense, Vec2, pos2, vec2};

use crate::app::App;
use crate::bidi::{PainterExt as _, ResponseExt as _, TextEditExt as _};
use crate::i18n::{Locale, gettext};
use crate::model::{Action, ChatId, Content, Dialog, PickerTab, STATUS_LIFE_SECS, StatusUpdate};
use crate::theme::{self, Icon, Palette};
use crate::ui::widgets;

/// The backgrounds a text status can be posted on, as 0xAARRGGBB.
pub const BACKGROUNDS: [u32; 6] = [
    0xFF1E6E4F, 0xFF1F3A5F, 0xFF5B2A6E, 0xFF7A2E1D, 0xFF2E4A2E, 0xFF3A3A3A,
];

/// The name of a background, in the reader's language, for the swatches'
/// accessible names. Each name is its own literal, so extraction finds it.
fn background_name(locale: Locale, background: u32) -> std::borrow::Cow<'static, str> {
    match BACKGROUNDS.iter().position(|known| *known == background) {
        Some(0) => gettext(locale, "Green"),
        Some(1) => gettext(locale, "Blue"),
        Some(2) => gettext(locale, "Purple"),
        Some(3) => gettext(locale, "Red"),
        Some(4) => gettext(locale, "Olive"),
        Some(5) => gettext(locale, "Gray"),
        _ => gettext(locale, "Color"),
    }
}

/// A background as a colour.
fn background_color(background: u32) -> Color32 {
    let [alpha, red, green, blue] = background.to_be_bytes();
    Color32::from_rgba_unmultiplied(red, green, blue, alpha)
}

/// The room around a pane's contents, the same on every side.
const PAD: f32 = 20.0;
/// The gap between a pane's parts.
const GAP: f32 = 12.0;
/// The height of the composer's row of controls under its card.
const CONTROLS: f32 = 36.0;

/// How tall the caption row is: one line of controls, plus a line for each
/// line of caption he has typed, up to the same four the reply field keeps.
const CAPTION_LINE: f32 = 18.0;
const CAPTION_LINES: usize = 4;

fn caption_row_height(app: &App) -> f32 {
    let lines = app.status_caption.lines().count().clamp(1, CAPTION_LINES);
    CONTROLS + (lines - 1) as f32 * CAPTION_LINE
}
/// A post's card's corners.
const CARD_RADIUS: u8 = 10;

/// Asks for a repaint when the next status reaches its 24 hours, so an open
/// Updates page drops it without waiting for another event.
fn schedule_expiry(ctx: &egui::Context, statuses: &[StatusUpdate]) {
    let now = crate::util::now();
    if let Some(next) = statuses
        .iter()
        .filter(|status| status.is_live(now))
        .map(|status| status.timestamp + STATUS_LIFE_SECS)
        .min()
    {
        ctx.request_repaint_after(std::time::Duration::from_secs((next - now).max(1) as u64));
    }
}

/// One poster's run of statuses, oldest first, with their newest time.
#[derive(Clone, Debug)]
pub struct Group {
    pub sender: ChatId,
    pub name: String,
    pub statuses: Vec<StatusUpdate>,
}

impl Group {
    /// The newest time in the run.
    pub fn latest(&self) -> i64 {
        self.statuses
            .last()
            .map(|status| status.timestamp)
            .unwrap_or(0)
    }

    /// Whether these are our own posts.
    pub fn ours(&self) -> bool {
        self.statuses.iter().any(|status| status.from_me)
    }

    /// The name the list and the viewer give the poster: ours are "My
    /// status", as on the phone.
    pub fn title(&self, locale: Locale) -> String {
        if self.ours() {
            gettext(locale, "My status").into_owned()
        } else {
            self.name.clone()
        }
    }

    /// How many posts this device has not shown yet.
    pub fn unseen(&self) -> usize {
        let now = crate::util::now();
        self.statuses
            .iter()
            .filter(|status| !status.viewed && status.deleted_at.is_none() && status.is_live(now))
            .count()
    }
}

/// Groups the statuses still inside their 24 hours by poster: ours first,
/// then the rest by their newest post, each run oldest first so the viewer
/// plays them in order.
pub fn grouped(statuses: &[StatusUpdate]) -> Vec<Group> {
    let now = crate::util::now();
    let mut groups: Vec<Group> = Vec::new();
    for status in statuses
        .iter()
        .filter(|status| status.is_live(now) && status.deleted_at.is_none())
    {
        match groups
            .iter_mut()
            .find(|group| group.sender == status.sender)
        {
            Some(group) => group.statuses.push(status.clone()),
            None => groups.push(Group {
                sender: status.sender.clone(),
                name: status.display_name(),
                statuses: vec![status.clone()],
            }),
        }
    }
    for group in &mut groups {
        group.statuses.sort_by_key(|status| status.timestamp);
    }
    groups.sort_by(|left, right| {
        right
            .ours()
            .cmp(&left.ours())
            .then_with(|| right.latest().cmp(&left.latest()))
    });
    groups
}

/// The posters the list shows, in the order it shows them: the live runs
/// first, then the kept ones. One poster appears once, wherever their first
/// run is.
pub fn senders(statuses: &[StatusUpdate], keep: bool) -> Vec<ChatId> {
    let mut senders: Vec<ChatId> = Vec::new();
    for group in grouped(statuses) {
        if !senders.contains(&group.sender) {
            senders.push(group.sender);
        }
    }
    if keep {
        for group in past(statuses) {
            if !senders.contains(&group.sender) {
                senders.push(group.sender);
            }
        }
    }
    senders
}

/// Names are resolved when drawn, so contact changes also reach posts that
/// were filed earlier. Keep the archived label when there is no saved name.
fn groups_for_app(app: &App) -> Vec<Group> {
    let mut groups = grouped(&app.statuses);
    for group in &mut groups {
        if !group.ours()
            && let Some(name) = app
                .contacts
                .get(&group.sender)
                .and_then(|contact| contact.full_name.as_ref())
                .filter(|name| !name.trim().is_empty())
        {
            group.name.clone_from(name);
        }
    }
    groups
}

/// Stable id of a poster's row, for tests.
/// The kept posts that are no longer live, or that their poster took back,
/// grouped by poster for the Past updates section: the newest run first, and
/// oldest post first inside a run so the viewer plays them in order.
pub fn past(statuses: &[StatusUpdate]) -> Vec<Group> {
    let now = crate::util::now();
    let mut groups: Vec<Group> = Vec::new();
    for status in statuses
        .iter()
        .filter(|status| !status.is_live(now) || status.deleted_at.is_some())
    {
        match groups
            .iter_mut()
            .find(|group| group.sender == status.sender)
        {
            Some(group) => group.statuses.push(status.clone()),
            None => groups.push(Group {
                sender: status.sender.clone(),
                name: status.display_name(),
                statuses: vec![status.clone()],
            }),
        }
    }
    for group in &mut groups {
        group.statuses.sort_by_key(|status| status.timestamp);
    }
    groups.sort_by_key(|group| std::cmp::Reverse(group.latest()));
    groups
}

/// The run of one poster's posts the viewer shows: their live ones, or with
/// keeping on the kept ones they had before.
pub fn run(statuses: &[StatusUpdate], sender: &str, keep: bool) -> Vec<StatusUpdate> {
    let live = grouped(statuses)
        .into_iter()
        .find(|group| group.sender == sender)
        .map(|group| group.statuses)
        .filter(|posts| !posts.is_empty());
    if live.is_some() || !keep {
        return live.unwrap_or_default();
    }
    past(statuses)
        .into_iter()
        .find(|group| group.sender == sender)
        .map(|group| group.statuses)
        .unwrap_or_default()
}

/// The heading that separates the kept posts from the live ones.
fn heading(ui: &mut egui::Ui, palette: &Palette, text: &str) {
    Frame::new()
        .inner_margin(Margin::symmetric(24, 10))
        .show(ui, |ui| {
            theme::text(ui, text, theme::regular(13.0), palette.secondary);
        });
}

pub fn row_id(sender: &str) -> egui::Id {
    egui::Id::unique(("status-row", sender))
}

/// A row's id within its section. One poster can hold both a live post and a
/// kept one, which puts them in both lists; a shared id would leave the live
/// row without a click of its own, since egui keeps one response per id and
/// the later row would take it.
fn row_id_in(sender: &str, kept: bool) -> egui::Id {
    if kept {
        row_id(sender).with("past")
    } else {
        row_id(sender)
    }
}

/// The name a poster is shown by: the one saved for them in contacts, as the
/// chat list shows it, and their own status name only when no contact is
/// known.
fn poster_name(app: &App, group: &Group) -> String {
    let hint = group
        .statuses
        .iter()
        .find_map(|status| status.sender_name.clone());
    app.display_name_or(&group.sender, hint.as_deref())
}

/// A poster's title: their own run reads as "My status", as the phone shows
/// it, and everyone else by the name their row carries.
fn poster_title(app: &App, group: &Group, person: &str) -> String {
    if group.ours() {
        gettext(app.locale, "My status").into_owned()
    } else {
        person.to_owned()
    }
}

/// The list pane under the header: one row per poster.
pub fn list(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    schedule_expiry(ui.ctx(), &app.statuses);
    let groups = groups_for_app(app);
    let kept = if app.settings.keep_statuses {
        past(&app.statuses)
    } else {
        Vec::new()
    };
    let mut actions = Vec::new();
    // The rows start right under the header, as the chat header's line.
    ui.spacing_mut().item_spacing.y = 0.0;
    egui::ScrollArea::vertical()
        .id_salt("status-list")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if groups.is_empty() && kept.is_empty() {
                let (title, body) = if app.statuses_loaded {
                    (
                        gettext(app.locale, "No updates"),
                        gettext(
                            app.locale,
                            "Status updates from your contacts, and the ones you post, appear here for 24 hours.",
                        ),
                    )
                } else {
                    (
                        gettext(app.locale, "Loading…"),
                        gettext(app.locale, "Reading this account's status updates."),
                    )
                };
                Frame::new()
                    .inner_margin(Margin::symmetric(24, 0))
                    .show(ui, |ui| {
                        widgets::empty_state(
                            ui,
                            &palette,
                            Icon::CircleDashed,
                            title.as_ref(),
                            body.as_ref(),
                        );
                    });
                return;
            }
            for group in &groups {
                row(app, ui, group, &mut actions, false);
            }
            if !kept.is_empty() {
                heading(ui, &palette, gettext(app.locale, "Past updates").as_ref());
                for group in &kept {
                    row(app, ui, group, &mut actions, true);
                }
            }
        });
    app.actions.extend(actions);
}

/// What a poster's row says under their name: how many posts, and how many
/// of them are new.
fn row_summary(locale: Locale, group: &Group) -> String {
    let count = group.statuses.len();
    let summary = if count == 1 {
        gettext(locale, "1 update").into_owned()
    } else {
        gettext(locale, "{count} updates").replace("{count}", &count.to_string())
    };
    match group.unseen() {
        0 => summary,
        unseen => format!(
            "{summary} · {}",
            gettext(locale, "{count} new").replace("{count}", &unseen.to_string())
        ),
    }
}

/// One poster's row, laid out as a chat row is: their picture with a ring
/// (the accent's while something is unseen), their name, what they posted,
/// and when.
fn row(app: &mut App, ui: &mut egui::Ui, group: &Group, actions: &mut Vec<Action>, kept: bool) {
    super::mirror::row(ui, |ui| row_ltr(app, ui, group, actions, kept))
}

fn row_ltr(app: &mut App, ui: &mut egui::Ui, group: &Group, actions: &mut Vec<Action>, kept: bool) {
    use super::chats::row_layout as layout;
    let palette = app.palette;
    let locale = app.locale;
    let selected =
        app.status_viewer.as_deref() == Some(group.sender.as_str()) && !app.status_composing;
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, theme::ROW_HEIGHT), Sense::hover());
    let response = ui
        .interact(rect, row_id_in(&group.sender, kept), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    theme::reveal_focus(&response);
    let unseen = group.unseen() > 0;
    let stamp = crate::util::chat_stamp(locale, group.latest());
    let summary = row_summary(locale, group);
    let person = poster_name(app, group);
    let name = poster_title(app, group, &person);
    let spoken = format!("{name}, {summary}, {stamp}");
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Button,
            ui.is_enabled(),
            selected,
            spoken.as_str(),
        )
    });
    if response.clicked() {
        actions.push(Action::OpenStatusSender(group.sender.clone()));
    }
    if !ui.is_rect_visible(rect) {
        return;
    }
    if selected {
        widgets::row_highlight(ui, &palette, rect, palette.surface_active);
    } else if response.hovered() {
        widgets::row_highlight(ui, &palette, rect, palette.surface_hover);
    }
    let avatar_rect = Rect::from_center_size(
        pos2(rect.left() + layout::AVATAR_CENTER, rect.center().y),
        Vec2::splat(layout::AVATAR),
    );
    let picture = app.avatar(&group.sender);
    widgets::paint_avatar(
        ui,
        &palette,
        avatar_rect,
        &person,
        &group.sender,
        picture.as_deref(),
    );
    // The ring stands clear of the picture, inside the row's highlight, in
    // one segment per post, so a glance shows how many there are.
    let mut arcs: Vec<bool> = group.statuses.iter().map(|post| !post.viewed).collect();
    // Oldest first, so the ring fills clockwise as he works through the run.
    arcs.reverse();
    ring(
        ui,
        &palette,
        avatar_rect.center(),
        layout::AVATAR / 2.0 + RING_GAP + RING_WIDTH / 2.0,
        &arcs,
    );
    let left = rect.left() + layout::TEXT_LEFT;
    let right = rect.right() - layout::RIGHT_INSET;
    let (stamp_color, line_color) = if unseen {
        (palette.accent, palette.secondary)
    } else {
        (palette.dim, palette.dim)
    };
    let stamp =
        ui.painter()
            .bidi_layout_no_wrap(stamp, theme::regular(layout::STAMP_SIZE), stamp_color);
    let name_top = rect.top() + layout::NAME_TOP;
    ui.painter().galley(
        pos2(right - stamp.size().x, name_top + 1.0),
        stamp.clone(),
        stamp_color,
    );
    let name_font = if unseen {
        theme::semibold(layout::NAME_SIZE)
    } else {
        theme::medium(layout::NAME_SIZE)
    };
    let name_width = (right - stamp.size().x - 8.0 - left).max(0.0);
    widgets::line(ui, &name, name_font, palette.text, name_width, 1).paint(
        ui,
        pos2(left, name_top),
        palette.text,
    );
    widgets::line(
        ui,
        &summary,
        theme::regular(layout::LINE_SIZE),
        line_color,
        (right - left).max(0.0),
        1,
    )
    .paint(ui, pos2(left, rect.top() + layout::LINE_TOP), line_color);
}

/// The ring around a poster's picture: its width, and its gap to the picture.
pub(crate) const RING_WIDTH: f32 = 2.0;
pub(crate) const RING_GAP: f32 = 2.0;

/// Draws the ring around a poster's picture as one arc per post, starting at
/// the top and going clockwise, with a gap between them. One post keeps the
/// whole circle it always had. Each arc carries its own post's colour, so a
/// ring shows how far through the run he has got rather than all or nothing.
pub(crate) fn ring(
    ui: &egui::Ui,
    palette: &Palette,
    center: egui::Pos2,
    radius: f32,
    unseen: &[bool],
) {
    let colour_of = |unseen: bool| {
        if unseen {
            palette.accent
        } else {
            palette.outline
        }
    };
    let Some((&first, rest)) = unseen.split_first() else {
        return;
    };
    if rest.is_empty() {
        ui.painter()
            .circle_stroke(center, radius, (RING_WIDTH, colour_of(first)));
        return;
    }
    let count = unseen.len() as f32;
    let full = std::f32::consts::TAU;
    let span = full / count;
    // A visible break without eating the segment: never more than a quarter
    // of it, and never more than a comfortable eighth of a radian.
    let gap = (span * 0.25).min(0.18);
    for (post, unseen) in unseen.iter().enumerate() {
        let start = -std::f32::consts::FRAC_PI_2 + post as f32 * span + gap / 2.0;
        let end = start + span - gap;
        let steps = (((end - start) * 10.0).ceil() as usize).max(2);
        let points: Vec<egui::Pos2> = (0..=steps)
            .map(|step| {
                let angle = start + (end - start) * (step as f32 / steps as f32);
                center + vec2(angle.cos(), angle.sin()) * radius
            })
            .collect();
        ui.painter().add(egui::Shape::line(
            points,
            egui::Stroke::new(RING_WIDTH, colour_of(*unseen)),
        ));
    }
}

/// What a chat's avatar ring shows: how many live posts its poster has, and
/// whether any of them is unseen. None when they have no status at all, so a
/// chat without one keeps a plain picture.
pub(crate) fn ring_for(app: &App, chat: &str) -> Option<Vec<bool>> {
    let keep = app.settings.keep_statuses;
    let mut unseen: Vec<bool> = app
        .statuses
        .iter()
        .filter(|status| !status.from_me && status.sender == chat)
        .filter(|status| keep || status.is_live(crate::util::now()))
        .map(|status| !status.viewed)
        .collect();
    if unseen.is_empty() {
        return None;
    }
    // Oldest first, so the ring fills clockwise as he works through the run.
    unseen.reverse();
    Some(unseen)
}

/// The pane beside the list: the viewer, the composer, or what Updates is.
pub fn show(app: &mut App, ui: &mut egui::Ui) {
    schedule_expiry(ui.ctx(), &app.statuses);
    // The header and the body meet with no gap: the body keeps its own room.
    ui.spacing_mut().item_spacing.y = 0.0;
    if app.status_composing {
        composer(app, ui);
    } else if let Some(sender) = app.status_viewer.clone() {
        viewer(app, ui, &sender);
    } else {
        let palette = app.palette;
        widgets::empty_state(
            ui,
            &palette,
            Icon::CircleDashed,
            gettext(app.locale, "Updates").as_ref(),
            gettext(
                app.locale,
                "Click a person to see their status. Updates disappear after 24 hours.",
            )
            .as_ref(),
        );
    }
}

/// Where the pane's header was last laid out, for layout tests.
pub(crate) fn header_rect_id() -> egui::Id {
    egui::Id::unique("updates-header")
}

/// The pane's header, as tall as the chat header and laid out as it is: a
/// picture when the pane shows a person's posts, the title with a line
/// under it, and Close at the right. Returns whether Close was clicked.
/// What the buttons in a header asked for.
#[derive(Default)]
struct HeaderButtons {
    close: bool,
    /// Deleting the shown post, offered only on our own.
    delete: bool,
}

fn header(
    app: &mut App,
    ui: &mut egui::Ui,
    person: Option<(&str, &str)>,
    title: &str,
    subtitle: Option<&str>,
    deletable: bool,
) -> HeaderButtons {
    let palette = app.palette;
    let mut buttons = HeaderButtons::default();
    let rect = Frame::new()
        .fill(palette.panel)
        .inner_margin(Margin::symmetric(14, 8))
        .show(ui, |ui| {
            let room = super::pane::caption_header(ui, vec2(14.0, 8.0));
            // The window's caption buttons keep their corners, so the room
            // for them stays on its side when the row is mirrored.
            let rtl = super::mirror::rtl(ui.ctx());
            super::mirror::horizontal(ui, rtl, |ui| {
                ui.set_min_height(super::conversation::HEADER_ROW);
                let (start, end) = if rtl {
                    (room.right, room.left)
                } else {
                    (room.left, room.right)
                };
                ui.add_space(start);
                ui.with_layout(super::mirror::from_end(ui, Align::Center), |ui| {
                    ui.add_space(end);
                    buttons.close = theme::icon_button(
                        ui,
                        Icon::X,
                        18.0,
                        palette.secondary,
                        palette.text,
                        gettext(app.locale, "Close").as_ref(),
                    )
                    .clicked();
                    if deletable {
                        ui.add_space(2.0);
                        buttons.delete = theme::icon_button(
                            ui,
                            Icon::Trash,
                            18.0,
                            palette.secondary,
                            palette.text,
                            gettext(app.locale, "Delete status").as_ref(),
                        )
                        .clicked();
                    }
                    ui.with_layout(super::mirror::from_start(ui, Align::Center), |ui| {
                        if let Some((name, id)) = person {
                            let picture = app.avatar(id);
                            widgets::avatar(ui, &palette, name, id, 40.0, picture.as_deref());
                            ui.add_space(4.0);
                        }
                        let width = ui.available_width().max(1.0);
                        let start = if rtl { Align::Max } else { Align::Min };
                        ui.allocate_ui_with_layout(
                            vec2(width, 40.0),
                            match subtitle {
                                // The name and the line under it align with
                                // the picture's edges, as the chat header's.
                                Some(_) => super::mirror::down(ui),
                                None => super::mirror::from_start(ui, Align::Center),
                            },
                            |ui| match subtitle {
                                Some(subtitle) => {
                                    widgets::rich_text(
                                        ui,
                                        title,
                                        theme::semibold(15.0),
                                        palette.text,
                                    );
                                    ui.with_layout(Layout::bottom_up(start), |ui| {
                                        widgets::rich_text(
                                            ui,
                                            subtitle,
                                            theme::regular(12.5),
                                            palette.secondary,
                                        );
                                    });
                                }
                                None => {
                                    widgets::rich_text(
                                        ui,
                                        title,
                                        theme::semibold(17.0),
                                        palette.text,
                                    );
                                }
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
    buttons
}

/// The pane's body under its header, with [`PAD`] on every side.
fn body(palette: &Palette, ui: &mut egui::Ui, contents: impl FnOnce(&mut egui::Ui)) {
    Frame::new()
        .fill(palette.panel)
        .inner_margin(Margin::same(PAD as i8))
        .show(ui, |ui| {
            let size = ui.available_size();
            ui.set_min_size(size);
            ui.set_max_size(size);
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            contents(ui);
        });
}

/// Where the shown post's card was last laid out, for layout tests.
pub(crate) fn card_rect_id() -> egui::Id {
    egui::Id::unique("updates-card")
}

/// The poster's run of statuses, one at a time, with a bar for each.
fn viewer(app: &mut App, ui: &mut egui::Ui, sender: &str) {
    let palette = app.palette;
    let locale = app.locale;
    let posts = run(&app.statuses, sender, app.settings.keep_statuses);
    let Some(group) = posts.first().map(|first| Group {
        sender: sender.to_owned(),
        // The name is the contact's, when there is one: a contact renamed
        // since the post was filed still reads right.
        name: app
            .contacts
            .get(sender)
            .and_then(|contact| contact.full_name.as_ref())
            .filter(|name| !name.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| first.display_name()),
        statuses: posts.clone(),
    }) else {
        // The poster's statuses expired or were revoked: the page closes the
        // viewer after drawing, as it applies every action.
        app.actions.push(Action::CloseStatusViewer);
        return;
    };
    // A local clamp keeps the drawing safe; the stored position is
    // normalized where actions are applied.
    let index = app.status_index.min(group.statuses.len() - 1);
    let status = group.statuses[index].clone();
    // What is drawn is seen: the app marks it, when the window shows it.
    if !status.viewed && status.is_live(crate::util::now()) {
        app.actions.push(Action::MarkStatusViewed {
            id: status.id.clone(),
            sender: group.sender.clone(),
        });
    }
    let stamp = crate::util::chat_stamp(locale, status.timestamp);
    let person = poster_name(app, &group);
    let title = poster_title(app, &group, &person);
    let buttons = header(
        app,
        ui,
        Some((&person, &group.sender)),
        &title,
        Some(&stamp),
        status.from_me,
    );
    if buttons.close {
        app.actions.push(Action::CloseStatusViewer);
    }
    if buttons.delete {
        app.actions
            .push(Action::ShowDialog(Dialog::ConfirmDeleteStatus(
                status.id.clone(),
            )));
    }
    // A live post from someone else can be answered while it is shown.
    let replyable = !status.from_me && status.is_live(crate::util::now());
    let mut actions = Vec::new();
    body(&palette, ui, |ui| {
        progress(ui, &palette, group.statuses.len(), index);
        ui.add_space(GAP);
        // A reply can run to a few lines: the bar grows upwards over the
        // post's bottom edge, so the card keeps the room the pane gives it.
        let reply_height = if replyable {
            let lines = app.status_reply.lines().count().clamp(1, REPLY_LINES);
            REPLY + (lines.saturating_sub(1) as f32) * REPLY_LINE
        } else {
            0.0
        };
        let size = vec2(ui.available_width(), ui.available_height().max(1.0));
        let (card, _) = ui.allocate_exact_size(size, Sense::hover());
        ui.ctx()
            .data_mut(|data| data.insert_temp(card_rect_id(), card));
        post(app, ui, card, &status, &mut actions);
        // Previous and Next ride on the card's edges, as on the phone.
        let arrow = |ui: &mut egui::Ui, center: egui::Pos2, icon: Icon, label: &str| {
            let rect = Rect::from_center_size(center, Vec2::splat(ARROW));
            ui.painter()
                .circle_filled(center, ARROW / 2.0, Color32::from_black_alpha(90));
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(rect)
                    .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
            );
            theme::icon_button(
                &mut child,
                icon,
                18.0,
                Color32::WHITE,
                Color32::WHITE,
                label,
            )
            .clicked()
        };
        let inset = GAP + ARROW / 2.0;
        if index > 0
            && arrow(
                ui,
                pos2(card.left() + inset, card.center().y),
                Icon::ChevronLeft,
                gettext(locale, "Previous").as_ref(),
            )
        {
            actions.push(Action::PreviousStatus);
        }
        if index + 1 < group.statuses.len()
            && arrow(
                ui,
                pos2(card.right() - inset, card.center().y),
                Icon::ChevronRight,
                gettext(locale, "Next").as_ref(),
            )
        {
            actions.push(Action::NextStatus);
        }
        // Up and down step between people, as the phone's do: left and right
        // stay inside one person's posts.
        let people = senders(&app.statuses, app.settings.keep_statuses);
        if let Some(here) = people.iter().position(|sender| sender == &group.sender) {
            if here > 0
                && arrow(
                    ui,
                    pos2(card.center().x, card.top() + inset),
                    Icon::ChevronUp,
                    gettext(locale, "Previous person").as_ref(),
                )
            {
                actions.push(Action::PreviousStatusSender);
            }
            if here + 1 < people.len()
                && arrow(
                    ui,
                    pos2(card.center().x, card.bottom() - inset),
                    Icon::ChevronDown,
                    gettext(locale, "Next person").as_ref(),
                )
            {
                actions.push(Action::NextStatusSender);
            }
        }
        if replyable {
            let bar = Rect::from_min_max(
                pos2(card.left() + GAP, card.bottom() - GAP - reply_height),
                pos2(card.right() - GAP, card.bottom() - GAP),
            );
            let mut bar_ui = ui.new_child(egui::UiBuilder::new().max_rect(bar));
            reply_bar(app, &mut bar_ui, &status);
        }
    });
    // Arrow keys step through the run while no field holds the keyboard.
    if !ui.memory(|memory| memory.focused().is_some()) {
        if ui.input(|input| input.key_pressed(Key::ArrowRight)) && index + 1 < group.statuses.len()
        {
            actions.push(Action::NextStatus);
        }
        if ui.input(|input| input.key_pressed(Key::ArrowLeft)) && index > 0 {
            actions.push(Action::PreviousStatus);
        }
        if ui.input(|input| input.key_pressed(Key::ArrowDown)) {
            actions.push(Action::NextStatusSender);
        }
        if ui.input(|input| input.key_pressed(Key::ArrowUp)) {
            actions.push(Action::PreviousStatusSender);
        }
    }
    app.actions.extend(actions);
}

/// The height the viewer keeps for the reply bar under a post.
const REPLY: f32 = 40.0;

/// The most lines the reply field grows to before it scrolls, and the room
/// each line past the first takes under the post.
const REPLY_LINES: usize = 4;
const REPLY_LINE: f32 = 18.0;

/// The field under a post that replies to its poster. A reply leaves only
/// when the person writes it and sends it: Enter in the field, or the button.
fn reply_bar(app: &mut App, ui: &mut egui::Ui, status: &StatusUpdate) {
    let palette = app.palette;
    let locale = app.locale;
    let hint = gettext(locale, "Reply to this status").into_owned();
    let send = gettext(locale, "Send").into_owned();
    let mut go = false;
    let field = Frame::new()
        .fill(palette.panel)
        .corner_radius(egui::CornerRadius::same(theme::RADIUS))
        .inner_margin(Margin::symmetric(12, 6))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.set_min_height(REPLY - 12.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    go = theme::icon_button(
                        ui,
                        Icon::Send,
                        18.0,
                        palette.secondary,
                        palette.text,
                        send.as_str(),
                    )
                    .clicked();
                    // A post with a picture can be posted again as his own:
                    // the composer opens with it and he decides.
                    if matches!(status.content, Content::Image { .. } | Content::Text { .. }) {
                        let repost = gettext(locale, "Repost to my status").into_owned();
                        if theme::icon_button(
                            ui,
                            Icon::Forward,
                            18.0,
                            palette.secondary,
                            palette.text,
                            repost.as_str(),
                        )
                        .clicked()
                        {
                            app.actions.push(Action::RepostStatus {
                                id: status.id.clone(),
                                sender: status.sender.clone(),
                            });
                        }
                    }
                    // The heart fills only once WhatsApp has acknowledged the
                    // like itself, so a tap that went nowhere does not look
                    // like one that landed.
                    let liked = app.status_likes.get(&status.id).cloned();
                    let heart = gettext(locale, "Like this status").into_owned();
                    if let Some(emoji) = liked {
                        // What the status carries: the emoji he reacted with,
                        // or the whole red heart for WhatsApp's own, which the
                        // outline icon cannot draw filled. Tapping takes the
                        // reaction back, as a second tap does on the phone.
                        let unlike = gettext(locale, "Take the like back").into_owned();
                        let (rect, response) =
                            ui.allocate_exact_size(Vec2::splat(HEART_SIZE), Sense::click());
                        if emoji.is_empty() {
                            filled_heart(ui.painter(), rect.center(), HEART_SIZE, palette.accent);
                        } else {
                            crate::emoji::paint_cluster(ui, &emoji, rect);
                        }
                        if response.bidi_hover_text(unlike.as_str()).clicked() {
                            app.actions.push(Action::LikeStatus {
                                id: status.id.clone(),
                                sender: status.sender.clone(),
                                liking: false,
                                emoji,
                            });
                        }
                    } else if theme::icon_button(
                        ui,
                        Icon::Heart,
                        18.0,
                        palette.secondary,
                        palette.accent,
                        heart.as_str(),
                    )
                    .clicked()
                    {
                        app.actions.push(Action::LikeStatus {
                            id: status.id.clone(),
                            sender: status.sender.clone(),
                            liking: true,
                            emoji: app.settings.status_like.clone(),
                        });
                    }
                    // Beside the heart, a way to react with any emoji: the one
                    // tap stays the quick like, this opens the picker for this
                    // status alone. Settings only decides what the tap sends.
                    let reacting = app
                        .status_like_picker
                        .as_ref()
                        .is_some_and(|(_, id)| *id == status.id);
                    let react = gettext(locale, "React with any emoji").into_owned();
                    let react_button = theme::icon_button(
                        ui,
                        Icon::Smile,
                        18.0,
                        if reacting {
                            palette.accent
                        } else {
                            palette.secondary
                        },
                        palette.text,
                        react.as_str(),
                    );
                    if react_button.clicked() {
                        app.picker_anchor = Some(react_button.rect);
                        // The reply bar's name for this status is kept too, so
                        // a sticker or a GIF picked from the same panel still
                        // answers this status instead of the chat behind it.
                        app.status_reply_picker = Some(status.sender.clone());
                        app.status_like_picker = Some((status.sender.clone(), status.id.clone()));
                        app.actions.push(Action::TogglePicker(PickerTab::Emoji));
                    }
                    // The picture and the smile sit to the left of the field, where a
                    // hand looks for them, and the field takes the room that is left.
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        // Tapping the paperclip with a picture already picked
                        // drops it; the field then shows the reply's own hint.
                        let attached = app.status_reply_media.is_some();
                        let attach = gettext(locale, "Send a picture with this reply").into_owned();
                        if theme::icon_button(
                            ui,
                            Icon::Paperclip,
                            18.0,
                            if attached {
                                palette.accent
                            } else {
                                palette.secondary
                            },
                            palette.text,
                            attach.as_str(),
                        )
                        .clicked()
                        {
                            app.actions.push(Action::AttachToStatus {
                                sender: status.sender.clone(),
                            });
                        }
                        // A reply can carry a picture or a sticker too, through
                        // the composer's own pickers: the paperclip picks a
                        // picture, the smile opens emoji, GIFs and stickers.
                        let picker_here =
                            app.status_reply_picker.is_some() && app.status_like_picker.is_none();
                        let smile = gettext(locale, "Emoji, GIFs, and stickers").into_owned();
                        let smile_button = theme::icon_button(
                            ui,
                            Icon::Smile,
                            18.0,
                            if picker_here {
                                palette.accent
                            } else {
                                palette.secondary
                            },
                            palette.text,
                            smile.as_str(),
                        );
                        if smile_button.clicked() {
                            app.picker_anchor = Some(smile_button.rect);
                            app.status_like_picker = None;
                            app.status_reply_picker = Some(status.sender.clone());
                            app.status_reply_id = Some(status.id.clone());
                            app.actions.push(Action::TogglePicker(PickerTab::Emoji));
                        }
                        // A sticker button beside the smile, opening the same
                        // picker on its sticker tab.
                        let sticker_button = theme::icon_button(
                            ui,
                            Icon::Sticker,
                            18.0,
                            if picker_here {
                                palette.accent
                            } else {
                                palette.secondary
                            },
                            palette.text,
                            gettext(locale, "Stickers").as_ref(),
                        );
                        if sticker_button.clicked() {
                            app.picker_anchor = Some(sticker_button.rect);
                            app.status_reply_picker = Some(status.sender.clone());
                            app.status_reply_id = Some(status.id.clone());
                            app.actions.push(Action::TogglePicker(PickerTab::Stickers));
                        }
                        // A picture picked for the reply shows as its name, so he
                        // sees what will go with his words before sending it.
                        let hint = app
                            .status_reply_media
                            .as_ref()
                            .and_then(|path| path.file_name())
                            .map_or_else(
                                || hint.clone(),
                                |name| name.to_string_lossy().into_owned(),
                            );
                        // A reply can hold paragraphs: Shift+Enter starts a new
                        // line, and Enter on its own sends, as the phone does.
                        // `consume_key(NONE, Enter)` also takes Shift+Enter, so
                        // the press is matched on its own modifiers: a shifted
                        // one is left to the field, which starts the line.
                        let reply_id = egui::Id::unique("status-reply");
                        let typing = ui.memory(|memory| memory.has_focus(reply_id));
                        let sent_by_key = typing
                            && ui.input_mut(|input| super::keys::take_plain(input, Key::Enter));
                        if sent_by_key {
                            go = true;
                        }
                        ui.add(
                            egui::TextEdit::multiline(&mut app.status_reply)
                                .id(reply_id)
                                .desired_rows(1)
                                .bidi_hint_text(
                                    ui,
                                    egui::RichText::new(&hint).color(palette.dim),
                                    theme::regular(15.0),
                                )
                                .font(theme::regular(15.0))
                                .text_color(palette.text)
                                .frame(egui::Frame::NONE)
                                .desired_width(ui.available_width()),
                        )
                    })
                    .inner
                })
                .inner
            })
            .inner
        });
    theme::focus_outline(
        ui,
        field.inner.id,
        field.response.rect,
        f32::from(theme::RADIUS),
    );
    // The field keeps Enter for itself, so the send is read from the key
    // press that took the focus away.
    let entered = field.inner.lost_focus()
        && ui.input(|input| input.key_pressed(Key::Enter) && !input.modifiers.shift);
    if go || entered {
        app.actions.push(Action::ReplyToStatus {
            id: status.id.clone(),
            sender: status.sender.clone(),
            text: app.status_reply.clone(),
        });
    }
}

/// The side of the like's heart, taken or not.
const HEART_SIZE: f32 = 22.0;

/// A heart filled with `colour`: two lobes and a point, drawn rather than
/// tinted, because the outline icon cannot show a fill.
fn filled_heart(painter: &egui::Painter, center: egui::Pos2, size: f32, colour: Color32) {
    let half = size / 2.0;
    let lobe = half * 0.52;
    let top = center.y - half * 0.42;
    painter.circle_filled(pos2(center.x - lobe * 0.72, top), lobe, colour);
    painter.circle_filled(pos2(center.x + lobe * 0.72, top), lobe, colour);
    painter.add(egui::Shape::convex_polygon(
        vec![
            pos2(center.x - lobe * 1.72, top + lobe * 0.35),
            pos2(center.x + lobe * 1.72, top + lobe * 0.35),
            pos2(center.x, center.y + half * 0.92),
        ],
        colour,
        egui::Stroke::NONE,
    ));
}

/// The round buttons on a card's edges that step through a run.
const ARROW: f32 = 36.0;

/// One post on its card filling `card`: text on its background, a picture
/// or video with its caption, or what WhatsApp sent that this page does not
/// show.
fn post(
    app: &App,
    ui: &mut egui::Ui,
    card: Rect,
    status: &StatusUpdate,
    actions: &mut Vec<Action>,
) {
    let palette = app.palette;
    let locale = app.locale;
    let radius = egui::CornerRadius::same(CARD_RADIUS);
    // Room for the arrows on both sides of whatever the card holds.
    let inner = card.shrink2(vec2(GAP * 2.0 + ARROW, PAD));
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::top_down(Align::Center)),
    );
    let ui = &mut child;
    match &status.content {
        Content::Text { text, .. } => {
            ui.painter().rect_filled(
                card,
                radius,
                background_color(status.background.unwrap_or(BACKGROUNDS[0])),
            );
            // Laid out as a message body is, so Arabic and Hebrew read
            // right to left (#1409), with each row centred on the card.
            let laid = widgets::paragraph(
                ui,
                text,
                theme::semibold(22.0),
                Color32::WHITE,
                inner.width(),
                Align::Center,
            );
            let height = laid.size().y;
            // Long statuses scroll inside the card instead of leaving it.
            egui::ScrollArea::vertical()
                .id_salt(("status-text", &status.id))
                .max_height(inner.height())
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space(((inner.height() - height) / 2.0).max(0.0));
                        laid.show(ui, Color32::WHITE);
                    });
                });
        }
        Content::Image { caption, media, .. } => {
            ui.painter().rect_filled(card, radius, palette.surface);
            let caption_height = caption
                .as_ref()
                .map_or(0.0, |caption| caption_height(ui, &palette, inner, caption));
            let path = media.path.as_deref().filter(|path| path.is_file());
            let room = vec2(inner.width(), (inner.height() - caption_height).max(0.0));
            // A picture and its caption sit together in the card's middle;
            // a picture of unknown size fills the room.
            let picture = match (path, media.width, media.height) {
                (Some(_), Some(width), Some(height)) if width > 0 && height > 0 => {
                    let size = vec2(width as f32, height as f32);
                    let scale = (room.x / size.x).min(room.y / size.y);
                    size * scale
                }
                _ => room,
            };
            let top = inner.top() + ((inner.height() - picture.y - caption_height) / 2.0).max(0.0);
            let picture_area =
                Rect::from_center_size(pos2(inner.center().x, top + picture.y / 2.0), picture);
            match path {
                Some(path) => {
                    ui.put(
                        picture_area,
                        widgets::file_image(ui, path).fit_to_exact_size(picture_area.size()),
                    );
                    save_button(app, ui, picture_area, status, path, actions);
                }
                None => missing(
                    ui,
                    &palette,
                    picture_area,
                    MissingMedia {
                        failed: media.path.is_some() || status.download_failed,
                        downloading: gettext(locale, "Downloading the picture…"),
                        could_not: gettext(locale, "Could not download the picture"),
                        try_again: gettext(locale, "Try again"),
                    },
                    &status.id,
                    actions,
                ),
            }
            if let Some(caption) = caption {
                caption_below(ui, &palette, inner, picture_area, caption);
            }
        }
        Content::Video { caption, media, .. } => {
            ui.painter().rect_filled(card, radius, palette.surface);
            let caption_height = caption
                .as_ref()
                .map_or(0.0, |caption| caption_height(ui, &palette, inner, caption));
            let path = media.path.as_deref().filter(|path| path.is_file());
            let room = vec2(inner.width(), (inner.height() - caption_height).max(0.0));
            let playing = path.and_then(|_| app.video.status(&status.id));
            // The decoded frame knows the clip's shape; until then the size
            // WhatsApp sent, and a clip of unknown size fills the room.
            let shape = playing
                .as_ref()
                .and_then(|playing| playing.frame.as_ref())
                .map(|frame| frame.resolution_vec2())
                .or_else(|| match (media.width, media.height) {
                    (Some(width), Some(height)) if width > 0 && height > 0 => {
                        Some(vec2(width as f32, height as f32))
                    }
                    _ => None,
                })
                .filter(|shape| shape.x > 0.0 && shape.y > 0.0);
            let picture = shape.map_or(room, |shape| {
                shape * (room.x / shape.x).min(room.y / shape.y)
            });
            let top = inner.top() + ((inner.height() - picture.y - caption_height) / 2.0).max(0.0);
            let picture_area =
                Rect::from_center_size(pos2(inner.center().x, top + picture.y / 2.0), picture);
            match path {
                Some(path) => {
                    clip(
                        app,
                        ui,
                        ClipArea {
                            picture: picture_area,
                            controls: controls_area(picture_area, inner),
                        },
                        status,
                        path,
                        playing,
                        actions,
                    );
                    save_button(app, ui, picture_area, status, path, actions);
                }
                None => {
                    let failed = media.path.is_some() || status.download_failed;
                    // A clip downloads once its post is on screen.
                    if !failed {
                        actions.push(Action::FetchStatusVideo {
                            id: status.id.clone(),
                        });
                    }
                    missing(
                        ui,
                        &palette,
                        picture_area,
                        MissingMedia {
                            failed,
                            downloading: gettext(locale, "Downloading the video…"),
                            could_not: gettext(locale, "Could not download the video"),
                            try_again: gettext(locale, "Try again"),
                        },
                        &status.id,
                        actions,
                    );
                }
            }
            if let Some(caption) = caption {
                caption_below(ui, &palette, inner, picture_area, caption);
            }
        }
        other => {
            ui.painter().rect_filled(card, radius, palette.surface);
            ui.add_space(((inner.height() - 20.0) / 2.0).max(0.0));
            theme::text(
                ui,
                other.summary_in(locale).as_str(),
                theme::regular(14.0),
                palette.secondary,
            );
        }
    }
}

/// A Save button over a post's picture or clip: a copy of the media as a
/// file, through the dialog and copy a chat attachment uses. It sits inside
/// the picture's bottom right corner, out of the caption's way.
fn save_button(
    app: &App,
    ui: &mut egui::Ui,
    area: Rect,
    status: &StatusUpdate,
    path: &std::path::Path,
    actions: &mut Vec<Action>,
) {
    if !app.settings.save_statuses {
        return;
    }
    let size = Vec2::splat(34.0);
    let rect = Rect::from_min_size(
        pos2(area.right() - size.x - 10.0, area.bottom() - size.y - 10.0),
        size,
    );
    if !area.contains_rect(rect) {
        return;
    }
    ui.painter()
        .circle_filled(rect.center(), size.x / 2.0, Color32::from_black_alpha(96));
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
    );
    let label = gettext(app.locale, "Save");
    if theme::icon_button(
        &mut child,
        Icon::Download,
        18.0,
        Color32::WHITE,
        Color32::WHITE,
        label.as_ref(),
    )
    .clicked()
    {
        actions.push(Action::SaveAttachmentAs {
            path: path.to_owned(),
            name: crate::ui::conversation::attachment_name(&status.content, status.timestamp, path),
        });
    }
}

/// A caption laid out as a message body is, so right-to-left text reads in
/// its order (#1409), each row centred under the picture.
fn caption_text(ui: &egui::Ui, palette: &Palette, inner: Rect, caption: &str) -> widgets::Line {
    widgets::paragraph(
        ui,
        caption,
        theme::regular(14.0),
        palette.text,
        inner.width(),
        Align::Center,
    )
}

/// The room a caption takes under a post's picture or video.
fn caption_height(ui: &egui::Ui, palette: &Palette, inner: Rect, caption: &str) -> f32 {
    GAP + caption_text(ui, palette, inner, caption).size().y
}

/// A caption under the picture or video it describes.
fn caption_below(ui: &mut egui::Ui, palette: &Palette, inner: Rect, above: Rect, caption: &str) {
    let mut below = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(Rect::from_min_max(
                pos2(inner.left(), above.bottom() + GAP),
                inner.max,
            ))
            .layout(Layout::top_down(Align::Center)),
    );
    caption_text(&below, palette, inner, caption).show(&mut below, palette.text);
}

/// What a post says while its picture or video is not here.
struct MissingMedia<'a> {
    failed: bool,
    downloading: std::borrow::Cow<'a, str>,
    could_not: std::borrow::Cow<'a, str>,
    try_again: std::borrow::Cow<'a, str>,
}

/// A picture or video still downloading, or one that could not, with Try
/// again while the post is live.
fn missing(
    ui: &mut egui::Ui,
    palette: &Palette,
    area: Rect,
    texts: MissingMedia<'_>,
    id: &str,
    actions: &mut Vec<Action>,
) {
    let message = if texts.failed {
        texts.could_not
    } else {
        texts.downloading
    };
    let mut middle = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(area)
            .layout(Layout::top_down(Align::Center)),
    );
    let height = if texts.failed { 64.0 } else { 20.0 };
    middle.add_space(((area.height() - height) / 2.0).max(0.0));
    theme::text(
        &mut middle,
        message.as_ref(),
        theme::regular(14.0),
        palette.secondary,
    );
    if texts.failed {
        middle.add_space(8.0);
    }
    if texts.failed
        && theme::icon_button(
            &mut middle,
            Icon::Refresh,
            18.0,
            palette.secondary,
            palette.text,
            texts.try_again.as_ref(),
        )
        .clicked()
    {
        actions.push(Action::RetryStatusMedia { id: id.to_owned() });
    }
}

/// The narrowest bar that holds the video's play button, time, seek track,
/// speed and sound without overlapping.
const CONTROLS_MIN_WIDTH: f32 = 240.0;

/// Where a status clip's controls go: along the clip's foot, but at least
/// [`CONTROLS_MIN_WIDTH`] wide (as far as the card allows), so a tall clip in
/// a short window keeps its seek track and buttons apart.
fn controls_area(picture: Rect, room: Rect) -> Rect {
    let width = picture
        .width()
        .max(CONTROLS_MIN_WIDTH)
        .min(room.width().max(picture.width()));
    let left = (picture.center().x - width / 2.0)
        .max(room.left())
        .min(room.right() - width);
    Rect::from_min_max(
        pos2(left, picture.top()),
        pos2(left + width, picture.bottom()),
    )
}

/// Where a status clip draws: the picture, and the bar under its controls.
struct ClipArea {
    picture: Rect,
    controls: Rect,
}

/// A downloaded video status, played by the chats' video player: it starts
/// on its own when its post is reached, a click on it pauses or plays it,
/// and the chats' controls run along its bottom.
fn clip(
    app: &App,
    ui: &mut egui::Ui,
    ClipArea {
        picture: area,
        controls,
    }: ClipArea,
    status: &StatusUpdate,
    path: &std::path::Path,
    playing: Option<crate::video::Status>,
    actions: &mut Vec<Action>,
) {
    let palette = app.palette;
    let play = || Action::PlayVideo {
        message: status.id.clone(),
        path: path.to_owned(),
    };
    // Once per visit: a clip that ended, or that the system player took,
    // waits for a click instead of starting over.
    if app.video_status.as_deref() != Some(status.id.as_str()) {
        actions.push(play());
    }
    // The player pauses a clip it is not told is on screen.
    app.video.saw(&status.id);
    let frame = playing.as_ref().and_then(|playing| playing.frame.clone());
    match &frame {
        Some(frame) => {
            ui.painter().image(
                frame.id(),
                area,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        None => {
            ui.painter().rect_filled(area, 8.0, palette.shadow);
        }
    }
    let response = ui
        .interact(
            area,
            ui.scope_id().with(("status-video", &status.id)),
            Sense::click(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let label = gettext(app.locale, "Play or pause the video");
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label.as_ref())
    });
    theme::reveal_focus(&response);
    if response.clicked() {
        actions.push(play());
    }
    let disc = Rect::from_center_size(area.center(), Vec2::splat(64.0));
    match playing {
        Some(playing) => {
            if frame.is_none() {
                theme::paint_spinner(ui, disc, 28.0, palette.text);
            }
            crate::ui::conversation::video_controls(
                ui,
                &crate::ui::conversation::VideoControls {
                    player: &app.video,
                    locale: app.locale,
                    accent: palette.accent,
                    expanded: false,
                    window: false,
                },
                &status.id,
                path,
                controls,
                &playing,
                actions,
            );
        }
        None => {
            ui.painter()
                .circle_filled(disc.center(), 32.0, palette.shadow);
            theme::paint_icon(ui, Icon::Play, disc, 28.0, palette.text);
        }
    }
}

/// One bar per post in the run: filled for what has been shown.
fn progress(ui: &mut egui::Ui, palette: &Palette, count: usize, index: usize) {
    let count = count.max(1);
    let spacing = 4.0;
    let (strip, _) = ui.allocate_exact_size(vec2(ui.available_width(), 3.0), Sense::hover());
    let width = (strip.width() - spacing * (count - 1) as f32) / count as f32;
    for position in 0..count {
        let left = strip.left() + position as f32 * (width + spacing);
        let bar = Rect::from_min_size(pos2(left, strip.top()), vec2(width, strip.height()));
        let fill = if position <= index {
            palette.accent
        } else {
            palette.outline
        };
        ui.painter().rect_filled(bar, 1.5, fill);
    }
}

/// Where a new status is written: text on a background, or a picture with a
/// caption, and the button that posts it.
fn composer(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let locale = app.locale;
    if header(
        app,
        ui,
        None,
        gettext(locale, "New status").as_ref(),
        None,
        false,
    )
    .close
    {
        app.actions.push(Action::ComposeStatus);
    }
    let posting = app.status_posting.is_some();
    let mut actions = Vec::new();
    body(&palette, ui, |ui| {
        // A caption of more than one line needs a taller row, or the line he
        // just started is cut off under it.
        let controls = caption_row_height(app);
        let card_height = (ui.available_height() - GAP - controls).max(0.0);
        let (card, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), card_height), Sense::hover());
        ui.ctx()
            .data_mut(|data| data.insert_temp(card_rect_id(), card));
        ui.add_space(GAP);
        let radius = egui::CornerRadius::same(CARD_RADIUS);
        if let Some(path) = app.status_video.clone() {
            ui.painter().rect_filled(card, radius, palette.surface);
            let area = card.shrink(PAD);
            // The clip's own frame, with the play mark and the length a phone
            // shows before it downloads the clip.
            if let Some(thumbnail) = app.status_video_thumbnail.clone() {
                let uri = "status-draft-video";
                crate::image_cache::include(ui.ctx(), uri, &thumbnail);
                ui.put(area, egui::Image::new(uri).max_size(area.size()));
            } else {
                theme::paint_icon(ui, Icon::Video, area, 28.0, palette.dim);
            }
            let disc = Rect::from_center_size(area.center(), Vec2::splat(48.0));
            ui.painter()
                .circle_filled(disc.center(), 24.0, palette.shadow);
            theme::paint_icon(ui, Icon::Play, disc, 22.0, palette.text);
            if let Some(seconds) = app.status_video_seconds {
                let galley = ui.painter().bidi_layout_no_wrap(
                    crate::util::duration(seconds),
                    theme::medium(12.0),
                    Color32::WHITE,
                );
                let pad = vec2(5.0, 2.0);
                let label = Rect::from_min_max(
                    area.max - galley.size() - pad * 2.0 - Vec2::splat(6.0),
                    area.max - Vec2::splat(6.0),
                );
                ui.painter()
                    .rect_filled(label, 4.0, Color32::from_black_alpha(150));
                ui.painter().galley(label.min + pad, galley, Color32::WHITE);
            }
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), controls),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = GAP;
                    if theme::icon_button(
                        ui,
                        Icon::Trash,
                        18.0,
                        palette.secondary,
                        palette.text,
                        gettext(locale, "Remove the video").as_ref(),
                    )
                    .clicked()
                    {
                        app.status_video = None;
                        app.status_video_thumbnail = None;
                        app.status_video_seconds = None;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = GAP;
                        let caption_id = egui::Id::unique("status-caption");
                        let typing = ui.memory(|memory| memory.has_focus(caption_id));
                        let sent_by_key = !posting
                            && typing
                            && ui.input_mut(|input| super::keys::take_plain(input, Key::Enter));
                        let post = ui.add_enabled_ui(!posting, |ui| {
                            theme::icon_button(
                                ui,
                                Icon::Send,
                                18.0,
                                palette.accent,
                                palette.accent,
                                gettext(locale, "Post").as_ref(),
                            )
                        });
                        if post.inner.clicked() || sent_by_key {
                            let caption = (!app.status_caption.trim().is_empty())
                                .then(|| app.status_caption.trim().to_owned());
                            actions.push(Action::PostStatusVideo {
                                path: path.clone(),
                                caption,
                                repost: app.status_repost,
                            });
                        }
                        ui.add(
                            egui::TextEdit::multiline(&mut app.status_caption)
                                .id(caption_id)
                                .desired_rows(1)
                                .bidi_hint_text(
                                    ui,
                                    gettext(locale, "Caption"),
                                    egui::FontSelection::Default,
                                )
                                .desired_width(ui.available_width()),
                        );
                    });
                },
            );
            return;
        }
        if let Some(path) = app.status_image.clone() {
            ui.painter().rect_filled(card, radius, palette.surface);
            let area = card.shrink(PAD);
            ui.put(area, widgets::file_image(ui, &path).max_size(area.size()));
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), CONTROLS),
                super::mirror::from_start(ui, Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = GAP;
                    if theme::icon_button(
                        ui,
                        Icon::Trash,
                        18.0,
                        palette.secondary,
                        palette.text,
                        gettext(locale, "Remove the picture").as_ref(),
                    )
                    .clicked()
                    {
                        app.status_image = None;
                    }
                    ui.with_layout(super::mirror::from_end(ui, Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = GAP;
                        // A caption can hold paragraphs: Shift+Enter starts a
                        // new line, and Enter on its own posts, as the phone
                        // does. The press is matched on its own modifiers, so a
                        // shifted one is left to the field.
                        let caption_id = egui::Id::unique("status-caption");
                        let typing = ui.memory(|memory| memory.has_focus(caption_id));
                        let sent_by_key = !posting
                            && typing
                            && ui.input_mut(|input| super::keys::take_plain(input, Key::Enter));
                        let post = ui.add_enabled_ui(!posting, |ui| {
                            theme::icon_button(
                                ui,
                                Icon::Send,
                                18.0,
                                palette.accent,
                                palette.accent,
                                gettext(locale, "Post").as_ref(),
                            )
                        });
                        if post.inner.clicked() || sent_by_key {
                            let caption = (!app.status_caption.trim().is_empty())
                                .then(|| app.status_caption.trim().to_owned());
                            actions.push(Action::PostStatusImage {
                                path: path.clone(),
                                caption,
                                repost: app.status_repost,
                            });
                        }
                        let hint = gettext(locale, "Caption");
                        ui.add(
                            egui::TextEdit::multiline(&mut app.status_caption)
                                .id(caption_id)
                                .desired_rows(1)
                                .bidi_hint_text(ui, hint.as_ref(), egui::FontSelection::Default)
                                .desired_width(ui.available_width()),
                        )
                        .bidi_hint(&hint);
                    });
                },
            );
            return;
        }
        ui.painter()
            .rect_filled(card, radius, background_color(app.status_background));
        let mut field = ui.new_child(egui::UiBuilder::new().max_rect(card.shrink(PAD)));
        let hint = gettext(locale, "Type a status");
        field
            .add(
                egui::TextEdit::multiline(&mut app.status_text)
                    .bidi_hint_text(
                        ui,
                        RichText::new(&*hint).color(Color32::from_white_alpha(160)),
                        theme::semibold(18.0),
                    )
                    .text_color(Color32::WHITE)
                    .font(theme::semibold(18.0))
                    .align(egui::Align2::CENTER_TOP)
                    .min_size(card.shrink(PAD).size())
                    .desired_width(f32::INFINITY)
                    .frame(egui::Frame::NONE),
            )
            .bidi_hint(&hint);
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), CONTROLS),
            super::mirror::from_start(ui, Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for background in BACKGROUNDS {
                    swatch(app, ui, background);
                }
                ui.with_layout(super::mirror::from_end(ui, Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = GAP;
                    let ready = !posting && !app.status_text.trim().is_empty();
                    let post = ui.add_enabled_ui(ready, |ui| {
                        theme::icon_button(
                            ui,
                            Icon::Send,
                            18.0,
                            palette.accent,
                            palette.accent,
                            gettext(locale, "Post").as_ref(),
                        )
                    });
                    if post.inner.clicked() {
                        actions.push(Action::PostStatusText {
                            text: app.status_text.trim().to_owned(),
                            background: app.status_background,
                            repost: app.status_repost,
                        });
                    }
                    if theme::icon_button(
                        ui,
                        Icon::Image,
                        18.0,
                        palette.secondary,
                        palette.text,
                        gettext(locale, "Add a picture").as_ref(),
                    )
                    .clicked()
                    {
                        actions.push(Action::PickStatusImage);
                    }
                    if theme::icon_button(
                        ui,
                        Icon::Video,
                        18.0,
                        palette.secondary,
                        palette.text,
                        gettext(locale, "Add a video").as_ref(),
                    )
                    .clicked()
                    {
                        actions.push(Action::PickStatusVideo);
                    }
                });
            },
        );
    });
    app.actions.extend(actions);
}

/// One background to pick for a text status.
fn swatch(app: &mut App, ui: &mut egui::Ui, background: u32) {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::click());
    let selected = app.status_background == background;
    let name = background_name(app.locale, background);
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::RadioButton,
            ui.is_enabled(),
            selected,
            name.as_ref(),
        )
    });
    let response = response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .bidi_hover_text(name.as_ref());
    ui.painter()
        .circle_filled(rect.center(), 11.0, background_color(background));
    if selected {
        ui.painter()
            .circle_stroke(rect.center(), 14.0, (2.0, app.palette.accent));
    }
    if response.clicked() {
        app.status_background = background;
    }
}

#[cfg(test)]
mod tests {
    /// A tall clip in a short window keeps controls wide enough to use,
    /// centred on it and inside the card; a wide clip keeps its own width.
    #[test]
    fn a_tall_clip_keeps_room_for_its_controls() {
        use super::{CONTROLS_MIN_WIDTH, controls_area};
        use egui::{Rect, pos2, vec2};
        let room = Rect::from_min_size(pos2(10.0, 0.0), vec2(360.0, 240.0));
        // 9:16 at 240 points tall is 135 wide.
        let picture = Rect::from_center_size(room.center(), vec2(135.0, 240.0));
        let controls = controls_area(picture, room);
        assert_eq!(controls.width(), CONTROLS_MIN_WIDTH);
        assert_eq!(controls.center().x, picture.center().x);
        assert_eq!(controls.bottom(), picture.bottom());
        assert!(room.contains_rect(controls));
        // A card narrower than the minimum gives the controls all of it.
        let narrow = Rect::from_min_size(pos2(0.0, 0.0), vec2(180.0, 240.0));
        let picture = Rect::from_center_size(narrow.center(), vec2(60.0, 240.0));
        assert_eq!(controls_area(picture, narrow), narrow);
        // A wide clip's controls are its own width.
        let picture = Rect::from_center_size(room.center(), vec2(320.0, 180.0));
        assert_eq!(controls_area(picture, room), picture);
    }

    use super::*;

    fn status(id: &str, sender: &str, timestamp: i64, viewed: bool) -> StatusUpdate {
        StatusUpdate {
            id: id.into(),
            sender: sender.into(),
            sender_name: None,
            timestamp,
            from_me: sender == "me@s.whatsapp.net",
            content: Content::text(format!("post {id}")),
            background: None,
            viewed,
            download_failed: false,
            deleted_at: None,
        }
    }

    #[test]
    fn groups_put_ours_first_and_play_oldest_first() {
        let now = crate::util::now();
        let statuses = vec![
            status("a-new", "ada@s.whatsapp.net", now - 100, false),
            status("mine", "me@s.whatsapp.net", now - 300, true),
            status("a-old", "ada@s.whatsapp.net", now - 200, true),
            status("b", "bob@s.whatsapp.net", now - 50, false),
        ];
        let groups = grouped(&statuses);
        assert_eq!(
            groups
                .iter()
                .map(|group| group.sender.as_str())
                .collect::<Vec<_>>(),
            [
                "me@s.whatsapp.net",
                "bob@s.whatsapp.net",
                "ada@s.whatsapp.net"
            ]
        );
        let ada = groups.last().unwrap();
        assert_eq!(
            ada.statuses
                .iter()
                .map(|status| status.id.as_str())
                .collect::<Vec<_>>(),
            ["a-old", "a-new"]
        );
        assert_eq!(ada.unseen(), 1);
        assert_eq!(ada.latest(), now - 100);
    }

    #[test]
    fn updates_prefer_current_saved_names_without_changing_the_posts() {
        use crate::model::Contact;

        let directory = tempfile::tempdir().unwrap();
        let (mut app, _commands) = App::headless(
            crate::paths::AppDirs::under(directory.path()),
            crate::settings::Settings::default(),
        );
        let now = crate::util::now();
        let saved = "12025550101@s.whatsapp.net";
        let unsaved = "12025550102@s.whatsapp.net";
        let unnamed = "12025550103@s.whatsapp.net";
        let own = "me@s.whatsapp.net";
        let post = |sender, name: Option<&str>| {
            let mut post = status(sender, sender, now, false);
            post.sender_name = name.map(str::to_owned);
            post
        };
        app.statuses = vec![
            post(saved, Some("Profile name")),
            post(unsaved, Some("Visitor")),
            post(unnamed, None),
            post(own, Some("My profile")),
        ];
        let contact = |id: &str, name: Option<&str>| Contact {
            id: id.into(),
            full_name: name.map(str::to_owned),
            push_name: Some("Profile name".into()),
            saved: name.is_some(),
            ..Contact::default()
        };
        for entry in [
            contact(saved, Some("Saved name")),
            contact(unsaved, None),
            contact(unnamed, Some("   ")),
            contact(own, Some("Own address-book name")),
        ] {
            app.contacts.insert(entry.id.clone(), entry);
        }

        let title = |app: &App, sender| {
            groups_for_app(app)
                .into_iter()
                .find(|group| group.sender == sender)
                .unwrap()
                .title(Locale::English)
        };
        assert_eq!(title(&app, saved), "Saved name");
        assert_eq!(title(&app, unsaved), "Visitor");
        assert_eq!(title(&app, unnamed), "12025550103");
        assert_eq!(title(&app, own), "My status");

        app.contacts
            .insert(saved.into(), contact(saved, Some("New name")));
        assert_eq!(title(&app, saved), "New name");
        assert_eq!(app.statuses[0].sender_name.as_deref(), Some("Profile name"));
    }

    #[test]
    fn groups_drop_posts_past_their_24_hours() {
        let now = crate::util::now();
        let statuses = vec![
            status("fresh", "ada@s.whatsapp.net", now - 60, false),
            status(
                "expired",
                "bob@s.whatsapp.net",
                now - STATUS_LIFE_SECS - 1,
                false,
            ),
        ];
        let groups = grouped(&statuses);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].statuses[0].id, "fresh");
    }
}
