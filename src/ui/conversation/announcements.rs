//! Community announcement replies, collapsed under their original posts.

use std::collections::{HashMap, HashSet};

use egui::{Align, Layout, Sense};

use super::{RunPlace, View, bubble, widgets};
use crate::app::App;
use crate::model::{Action, Message};
use crate::theme::{self, Icon};

/// Indexes the replies in the loaded conversation by their post.
#[derive(Default)]
pub(crate) struct AnnouncementReplies<'a> {
    by_post: HashMap<&'a str, Vec<&'a Message>>,
    missing_posts: Vec<&'a str>,
}

impl<'a> AnnouncementReplies<'a> {
    pub(crate) fn new(messages: &'a [Message]) -> Self {
        let mut replies: HashMap<&str, Vec<&Message>> = HashMap::new();
        for message in messages {
            if let Some(parent) = message.announcement_parent() {
                replies.entry(parent).or_default().push(message);
            }
        }
        if replies.is_empty() {
            return Self::default();
        }
        let posts: HashSet<&str> = messages
            .iter()
            .filter(|message| message.announcement_parent().is_none())
            .map(|message| message.id.as_str())
            .collect();
        let mut missing_posts: Vec<&str> = replies
            .keys()
            .copied()
            .filter(|id| !posts.contains(id))
            .collect();
        missing_posts.sort_unstable_by_key(|id| (replies[id][0].timestamp, *id));
        Self {
            by_post: replies,
            missing_posts,
        }
    }

    pub(crate) fn parent<'m>(&self, message: &'m Message) -> Option<&'m str> {
        message
            .announcement_parent()
            .filter(|id| self.by_post.contains_key(id))
    }

    pub(super) fn for_post(&self, id: &str) -> &[&'a Message] {
        self.by_post.get(id).map_or(&[], Vec::as_slice)
    }

    pub(super) fn missing_posts(&self) -> &[&'a str] {
        &self.missing_posts
    }
}

pub(super) fn open(chat: &str, post: &str) -> Action {
    Action::ShowDialog(crate::model::Dialog::AnnouncementReplies {
        chat: chat.into(),
        message: post.into(),
    })
}

pub(super) fn replies_button(
    ui: &mut egui::Ui,
    view: &View<'_>,
    count: usize,
    earlier: bool,
) -> egui::Response {
    let count_label = crate::i18n::ngettext(view.locale, "{} reply", "{} replies", count as u32)
        .replace("{}", &count.to_string());
    let label = if earlier {
        format!(
            "{} · {count_label}",
            crate::i18n::gettext(view.locale, "Earlier announcement")
        )
    } else {
        count_label
    };
    theme::soft_button(ui, &view.palette, Some(Icon::MessageCircle), &label, false)
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub(in crate::ui) fn show(app: &mut App, ui: &mut egui::Ui, chat_id: &str, post_id: &str) {
    let Some(chat) = app
        .current_chat()
        .filter(|chat| chat.id == chat_id && app.is_community_announcements(chat))
    else {
        app.actions.push(Action::CloseDialog);
        return;
    };
    let Some(conversation) = app.conversations.get(chat_id) else {
        app.actions.push(Action::CloseDialog);
        return;
    };
    let replies = AnnouncementReplies::new(&conversation.messages);
    let replies = replies.for_post(post_id);
    let avatars = replies
        .iter()
        .map(|reply| {
            (
                reply.sender.clone(),
                app.avatars.get(&reply.sender).cloned().flatten(),
            )
        })
        .collect();
    let names_or = |id: &str, hint: Option<&str>| app.display_name_or(id, hint);
    let mention_names = |id: &str| app.mention_name(id);
    let keyboard_navigation = std::cell::Cell::new(false);
    let view = View {
        reply_popup: true,
        selecting: false,
        copy_rows: None,
        ..View::new(
            app,
            chat,
            &keyboard_navigation,
            &names_or,
            &mention_names,
            &avatars,
        )
    };
    let palette = view.palette;
    let locale = view.locale;
    let mut actions = Vec::new();
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(crate::i18n::gettext(locale, "Replies").as_ref())
                .font(theme::semibold(18.0)),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if theme::icon_button(
                ui,
                Icon::X,
                16.0,
                palette.secondary,
                palette.text,
                crate::i18n::gettext(locale, "Close").as_ref(),
            )
            .clicked()
            {
                actions.push(Action::CloseDialog);
            }
        });
    });
    let summary = conversation
        .message(post_id)
        .map(|post| std::borrow::Cow::Owned(post.summary_in(locale)))
        .unwrap_or_else(|| crate::i18n::gettext(locale, "Earlier announcement"));
    let summary = crate::markup::plain(&summary, &[]);
    let summary = widgets::line(
        ui,
        &summary,
        egui::FontId::proportional(13.0),
        palette.secondary,
        ui.available_width(),
        2,
    );
    let (rect, _) = ui.allocate_exact_size(summary.size(), Sense::hover());
    summary.paint(ui, rect.min, palette.secondary);
    ui.separator();
    if replies.is_empty() {
        ui.label(crate::i18n::gettext(locale, "No replies").as_ref());
    }
    egui::ScrollArea::vertical()
        .id_salt(("announcement-replies", chat_id, post_id))
        .stick_to_bottom(true)
        .max_height((ui.ctx().content_rect().height() * 0.54).min(480.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 10.0;
            for reply in replies {
                bubble(
                    ui,
                    &view,
                    reply,
                    None,
                    RunPlace {
                        show_sender: true,
                        show_avatar: true,
                        tailed: false,
                    },
                    &mut actions,
                );
            }
        });
    app.actions.extend(actions);
}
