//! The Updates page: the account's status ("story") updates, newest first,
//! and the viewer and composer beside them.
//!
//! Statuses live for 24 hours. The worker files them in the archive and the
//! page reads one list per poster: a ring marks a poster with something new,
//! and opening one marks their posts viewed here and on WhatsApp.

use egui::{Align, Color32, Frame, Key, Layout, Margin, Rect, RichText, Sense, Vec2, pos2, vec2};

use crate::app::App;
use crate::i18n::{Locale, gettext};
use crate::model::{Action, ChatId, Content, STATUS_LIFE_SECS, StatusUpdate};
use crate::theme::{self, Icon, Palette};
use crate::ui::widgets;

/// The backgrounds a text status can be posted on, as 0xAARRGGBB.
pub const BACKGROUNDS: [u32; 6] = [
    0xFF1E6E4F, 0xFF1F3A5F, 0xFF5B2A6E, 0xFF7A2E1D, 0xFF2E4A2E, 0xFF3A3A3A,
];

/// What each background is called, in [`BACKGROUNDS`] order, for the color
/// swatches' accessible names.
const BACKGROUND_NAMES: [&str; 6] = ["Green", "Blue", "Purple", "Red", "Olive", "Gray"];

/// The name of a background, in the reader's language.
fn background_name(locale: Locale, background: u32) -> std::borrow::Cow<'static, str> {
    let name = BACKGROUNDS
        .iter()
        .position(|known| *known == background)
        .map(|position| BACKGROUND_NAMES[position])
        .unwrap_or("Color");
    gettext(locale, name)
}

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

    /// How many posts this device has not shown yet.
    pub fn unseen(&self) -> usize {
        self.statuses.iter().filter(|status| !status.viewed).count()
    }
}

/// Groups the statuses still inside their 24 hours by poster: ours first,
/// then the rest by their newest post, each run oldest first so the viewer
/// plays them in order.
pub fn grouped(statuses: &[StatusUpdate]) -> Vec<Group> {
    let now = crate::util::now();
    let mut groups: Vec<Group> = Vec::new();
    for status in statuses.iter().filter(|status| status.is_live(now)) {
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
        let ours = |group: &Group| group.statuses.iter().any(|status| status.from_me);
        ours(right)
            .cmp(&ours(left))
            .then_with(|| right.latest().cmp(&left.latest()))
    });
    groups
}

/// Stable id of a poster's row, for tests.
pub fn row_id(sender: &str) -> egui::Id {
    egui::Id::unique(("status-row", sender))
}

/// A one-line summary cut to a row's width, with an ellipsis.
fn short(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_owned()
    } else {
        format!("{}…", text.chars().take(max).collect::<String>())
    }
}

/// The list pane under the header: one row per poster.
pub fn list(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    schedule_expiry(ui.ctx(), &app.statuses);
    let groups = grouped(&app.statuses);
    let mut actions = Vec::new();
    egui::ScrollArea::vertical()
        .id_salt("status-list")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if groups.is_empty() {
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
                row(app, ui, group, &mut actions);
            }
            ui.add_space(12.0);
        });
    app.actions.extend(actions);
}

/// One poster's row: their picture with a ring while something is unseen,
/// their name, what they posted, and when.
fn row(app: &mut App, ui: &mut egui::Ui, group: &Group, actions: &mut Vec<Action>) {
    let palette = app.palette;
    let locale = app.locale;
    let selected =
        app.status_viewer.as_deref() == Some(group.sender.as_str()) && !app.status_composing;
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, theme::ROW_HEIGHT), Sense::hover());
    let response = ui
        .interact(rect, row_id(&group.sender), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    theme::reveal_focus(&response);
    let unseen = group.unseen();
    let stamp = crate::util::chat_stamp(locale, group.latest());
    let unseen_text = (unseen > 0)
        .then(|| gettext(locale, "{count} new").replace("{count}", &unseen.to_string()));
    let spoken = match &unseen_text {
        Some(new) => format!("{}, {new}, {stamp}", group.name),
        None => format!("{}, {stamp}", group.name),
    };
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
    let avatar_rect =
        Rect::from_center_size(pos2(rect.left() + 38.0, rect.center().y), Vec2::splat(46.0));
    let picture = app.avatar(&group.sender);
    widgets::paint_avatar(
        ui,
        &palette,
        avatar_rect,
        &group.name,
        &group.sender,
        picture.as_deref(),
    );
    if unseen > 0 {
        ui.painter()
            .circle_stroke(avatar_rect.center(), 25.0, (2.0, palette.accent));
    }
    let text_left = rect.left() + 70.0;
    let name_rect = Rect::from_min_max(
        pos2(text_left, rect.top() + 14.0),
        pos2(rect.right() - 56.0, rect.top() + 36.0),
    );
    ui.painter().text(
        name_rect.left_center(),
        egui::Align2::LEFT_CENTER,
        &group.name,
        theme::semibold(15.0),
        palette.text,
    );
    let summary = if group.statuses.len() == 1 {
        gettext(locale, "1 update").into_owned()
    } else {
        gettext(locale, "{count} updates").replace("{count}", &group.statuses.len().to_string())
    };
    let summary = if unseen > 0 {
        format!("{summary} · {}", unseen_text.as_deref().unwrap_or_default())
    } else {
        summary
    };
    ui.painter().text(
        pos2(text_left, rect.top() + 36.0),
        egui::Align2::LEFT_CENTER,
        short(&summary, 42),
        theme::regular(13.0),
        palette.secondary,
    );
    ui.painter().text(
        pos2(rect.right() - 16.0, rect.center().y),
        egui::Align2::RIGHT_CENTER,
        stamp,
        theme::regular(12.0),
        if unseen > 0 {
            palette.accent
        } else {
            palette.secondary
        },
    );
}

/// The pane beside the list: the viewer, the composer, or what Updates is.
pub fn show(app: &mut App, ui: &mut egui::Ui) {
    schedule_expiry(ui.ctx(), &app.statuses);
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

/// The poster's run of statuses, one at a time, with a bar for each.
fn viewer(app: &mut App, ui: &mut egui::Ui, sender: &str) {
    let palette = app.palette;
    let locale = app.locale;
    let groups = grouped(&app.statuses);
    let Some(group) = groups.iter().find(|group| group.sender == sender) else {
        // The poster's statuses expired or were revoked: the page closes the
        // viewer after drawing, as it applies every action.
        app.actions.push(Action::CloseStatusViewer);
        return;
    };
    if group.statuses.is_empty() {
        app.actions.push(Action::CloseStatusViewer);
        return;
    }
    // A local clamp keeps the drawing safe; the stored position is
    // normalized where actions are applied.
    let index = app.status_index.min(group.statuses.len() - 1);
    let status = group.statuses[index].clone();
    Frame::new()
        .fill(palette.panel)
        .inner_margin(Margin::symmetric(20, 14))
        .show(ui, |ui| {
            // The poster and the way out.
            ui.horizontal(|ui| {
                let picture = app.avatar(&group.sender);
                widgets::avatar(
                    ui,
                    &palette,
                    &group.name,
                    &group.sender,
                    36.0,
                    picture.as_deref(),
                );
                ui.add_space(4.0);
                ui.vertical(|ui| {
                    theme::text(ui, &group.name, theme::semibold(15.0), palette.text);
                    theme::text(
                        ui,
                        crate::util::chat_stamp(locale, status.timestamp).as_str(),
                        theme::regular(12.0),
                        palette.secondary,
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::icon_button(
                        ui,
                        Icon::X,
                        18.0,
                        palette.secondary,
                        palette.text,
                        gettext(locale, "Close").as_ref(),
                    )
                    .clicked()
                    {
                        app.actions.push(Action::CloseStatusViewer);
                    }
                });
            });
            ui.add_space(10.0);
            progress(ui, &palette, &group.statuses, index);
            ui.add_space(10.0);
            let height = (ui.available_height() - 56.0).max(120.0);
            match &status.content {
                Content::Text { text, .. } => {
                    let fill = Color32::from_rgba_unmultiplied(
                        ((status.background.unwrap_or(BACKGROUNDS[0])) >> 16) as u8,
                        ((status.background.unwrap_or(BACKGROUNDS[0])) >> 8) as u8,
                        (status.background.unwrap_or(BACKGROUNDS[0])) as u8,
                        ((status.background.unwrap_or(BACKGROUNDS[0])) >> 24) as u8,
                    );
                    Frame::new()
                        .fill(fill)
                        .corner_radius(10.0)
                        .inner_margin(Margin::symmetric(24, 20))
                        .show(ui, |ui| {
                            // Long statuses scroll inside the frame instead
                            // of pushing the buttons below the pane.
                            egui::ScrollArea::vertical()
                                .id_salt(("status-text", &status.id))
                                .max_height(height)
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    ui.set_min_height(height);
                                    ui.vertical_centered(|ui| {
                                        ui.add_space(height / 3.0);
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(text)
                                                    .font(theme::semibold(22.0))
                                                    .color(Color32::WHITE),
                                            )
                                            .wrap()
                                            .selectable(false),
                                        );
                                    });
                                });
                        });
                }
                Content::Image { caption, media, .. } => {
                    let picture = media.path.as_deref().filter(|path| path.is_file());
                    let can_retry = media.path.is_some() || status.download_failed;
                    Frame::new()
                        .fill(palette.surface)
                        .corner_radius(10.0)
                        .inner_margin(Margin::symmetric(24, 20))
                        .show(ui, |ui| {
                            ui.set_min_height(height);
                            ui.vertical_centered(|ui| match picture {
                                Some(path) => {
                                    ui.add(widgets::file_image(ui, path).max_height(height - 40.0));
                                }
                                None if can_retry => {
                                    ui.add_space(height / 3.0);
                                    theme::text(
                                        ui,
                                        gettext(locale, "Could not download the picture").as_ref(),
                                        theme::regular(14.0),
                                        palette.secondary,
                                    );
                                    if theme::icon_button(
                                        ui,
                                        Icon::Refresh,
                                        18.0,
                                        palette.secondary,
                                        palette.text,
                                        gettext(locale, "Try again").as_ref(),
                                    )
                                    .clicked()
                                    {
                                        app.actions.push(Action::RetryStatusImage {
                                            id: status.id.clone(),
                                        });
                                    }
                                }
                                None => {
                                    ui.add_space(height / 3.0);
                                    theme::text(
                                        ui,
                                        gettext(locale, "Downloading the picture…").as_ref(),
                                        theme::regular(14.0),
                                        palette.secondary,
                                    );
                                }
                            });
                            if let Some(caption) = caption {
                                ui.add_space(8.0);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(caption)
                                            .font(theme::regular(14.0))
                                            .color(palette.text),
                                    )
                                    .wrap()
                                    .selectable(false),
                                );
                            }
                        });
                }
                other => {
                    let summary = other.summary_in(locale);
                    Frame::new()
                        .fill(palette.surface)
                        .corner_radius(10.0)
                        .inner_margin(Margin::symmetric(24, 20))
                        .show(ui, |ui| {
                            ui.set_min_height(height);
                            ui.vertical_centered(|ui| {
                                ui.add_space(height / 3.0);
                                theme::text(
                                    ui,
                                    summary.as_str(),
                                    theme::regular(14.0),
                                    palette.secondary,
                                );
                            });
                        });
                }
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if index > 0
                    && theme::icon_button(
                        ui,
                        Icon::ChevronLeft,
                        18.0,
                        palette.secondary,
                        palette.text,
                        gettext(locale, "Previous").as_ref(),
                    )
                    .clicked()
                {
                    app.actions.push(Action::PreviousStatus);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if index + 1 < group.statuses.len()
                        && theme::icon_button(
                            ui,
                            Icon::ChevronRight,
                            18.0,
                            palette.secondary,
                            palette.text,
                            gettext(locale, "Next").as_ref(),
                        )
                        .clicked()
                    {
                        app.actions.push(Action::NextStatus);
                    }
                });
            });
        });
    // Arrow keys step through the run while no field holds the keyboard.
    if !ui.memory(|memory| memory.focused().is_some()) {
        if ui.input(|input| input.key_pressed(Key::ArrowRight)) && index + 1 < group.statuses.len()
        {
            app.actions.push(Action::NextStatus);
        }
        if ui.input(|input| input.key_pressed(Key::ArrowLeft)) && index > 0 {
            app.actions.push(Action::PreviousStatus);
        }
    }
}

/// One bar per post in the run: filled for what has been shown.
fn progress(ui: &mut egui::Ui, palette: &Palette, statuses: &[StatusUpdate], index: usize) {
    let count = statuses.len().max(1);
    let spacing = 4.0;
    let width = (ui.available_width() - spacing * (count - 1) as f32) / count as f32;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = spacing;
        for (position, _) in statuses.iter().enumerate() {
            let (rect, _) = ui.allocate_exact_size(vec2(width, 3.0), Sense::hover());
            let fill = if position <= index {
                palette.accent
            } else {
                palette.outline
            };
            ui.painter().rect_filled(rect, 1.5, fill);
        }
    });
}

/// Where a new status is written: text on a background, or a picture with a
/// caption, and the button that posts it.
fn composer(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let locale = app.locale;
    let mut close = false;
    Frame::new()
        .fill(palette.panel)
        .inner_margin(Margin::symmetric(20, 14))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                theme::text(
                    ui,
                    gettext(locale, "New status").as_ref(),
                    theme::bold(17.0),
                    palette.text,
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::icon_button(
                        ui,
                        Icon::X,
                        18.0,
                        palette.secondary,
                        palette.text,
                        gettext(locale, "Close").as_ref(),
                    )
                    .clicked()
                    {
                        close = true;
                    }
                });
            });
            ui.add_space(10.0);
            if let Some(path) = app.status_image.clone() {
                let height = (ui.available_height() - 110.0).max(120.0);
                ui.vertical_centered(|ui| {
                    ui.add(widgets::file_image(ui, &path).max_height(height));
                });
                ui.add_space(8.0);
                let mut caption = app.status_caption.clone();
                ui.add(
                    egui::TextEdit::singleline(&mut caption)
                        .hint_text(gettext(locale, "Caption").as_ref())
                        .desired_width(f32::INFINITY),
                );
                app.status_caption = caption;
                ui.add_space(8.0);
                ui.horizontal(|ui| {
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
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if theme::icon_button(
                            ui,
                            Icon::Send,
                            18.0,
                            palette.accent,
                            palette.accent,
                            gettext(locale, "Post").as_ref(),
                        )
                        .clicked()
                        {
                            let caption = (!app.status_caption.trim().is_empty())
                                .then(|| app.status_caption.trim().to_owned());
                            app.actions.push(Action::PostStatusImage {
                                path: path.clone(),
                                caption,
                            });
                        }
                    });
                });
                return;
            }
            let fill = Color32::from_rgba_unmultiplied(
                (app.status_background >> 16) as u8,
                (app.status_background >> 8) as u8,
                app.status_background as u8,
                (app.status_background >> 24) as u8,
            );
            Frame::new()
                .fill(fill)
                .corner_radius(10.0)
                .inner_margin(Margin::symmetric(18, 14))
                .show(ui, |ui| {
                    let mut text = app.status_text.clone();
                    ui.add(
                        egui::TextEdit::multiline(&mut text)
                            .hint_text(
                                RichText::new(gettext(locale, "Type a status").as_ref())
                                    .color(Color32::from_white_alpha(160)),
                            )
                            .text_color(Color32::WHITE)
                            .font(theme::semibold(18.0))
                            .desired_width(f32::INFINITY)
                            .desired_rows(5)
                            .frame(egui::Frame::NONE),
                    );
                    app.status_text = text;
                });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                for background in BACKGROUNDS {
                    let (rect, response) =
                        ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
                    let fill = Color32::from_rgba_unmultiplied(
                        (background >> 16) as u8,
                        (background >> 8) as u8,
                        background as u8,
                        (background >> 24) as u8,
                    );
                    let selected = app.status_background == background;
                    let name = background_name(locale, background);
                    response.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::Role::RadioButton,
                            ui.is_enabled(),
                            selected,
                            name.as_ref(),
                        )
                    });
                    let response = response.on_hover_text(name.as_ref());
                    ui.painter().circle_filled(rect.center(), 11.0, fill);
                    if selected {
                        ui.painter()
                            .circle_stroke(rect.center(), 13.0, (2.0, palette.accent));
                    }
                    if response.clicked() {
                        app.status_background = background;
                    }
                }
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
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
                    app.actions.push(Action::PickStatusImage);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if !app.status_text.trim().is_empty()
                        && theme::icon_button(
                            ui,
                            Icon::Send,
                            18.0,
                            palette.accent,
                            palette.accent,
                            gettext(locale, "Post").as_ref(),
                        )
                        .clicked()
                    {
                        app.actions.push(Action::PostStatusText {
                            text: app.status_text.trim().to_owned(),
                            background: app.status_background,
                        });
                    }
                });
            });
        });
    if close {
        app.actions.push(Action::ComposeStatus);
    }
}

#[cfg(test)]
mod tests {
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
