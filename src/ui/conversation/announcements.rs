//! Community announcement replies, collapsed under their original posts.

use std::collections::{HashMap, HashSet};

use egui::{Align, Sense};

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

pub(crate) fn scroll_on_open_id() -> egui::Id {
    egui::Id::unique("announcement-replies-scroll-on-open")
}

pub(super) fn open(chat: &str, post: &str, target_reply: Option<&str>) -> Action {
    Action::ShowDialog(crate::model::Dialog::AnnouncementReplies {
        chat: chat.into(),
        message: post.into(),
        target_reply: target_reply.map(str::to_owned),
    })
}

pub(super) fn replies_button(
    ui: &mut egui::Ui,
    view: &View<'_>,
    post: &str,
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
    // Keep the button's focus when an earlier thread appears or its post loads.
    let id = super::bubble_id(&view.chat.id, post).with("announcement-replies");
    let response = ui
        .scope_builder(egui::UiBuilder::new().scope_id(id), |ui| {
            theme::soft_button(ui, &view.palette, Some(Icon::MessageCircle), &label, false)
        })
        .inner
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    crate::ui::focus::announcement_replies(response)
}

pub(in crate::ui) fn show(
    app: &mut App,
    ui: &mut egui::Ui,
    chat_id: &str,
    post_id: &str,
    target_reply: Option<&str>,
) {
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
    let quoted = |quote: &crate::model::Quoted| {
        conversation
            .message(&quote.id)
            .filter(|_| quote.chat.is_none())
    };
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
            &quoted,
            &avatars,
        )
    };
    let palette = view.palette;
    let locale = view.locale;
    let mut actions = Vec::new();
    ui.horizontal(|ui| {
        crate::bidi::label(
            ui,
            egui::RichText::new(crate::i18n::gettext(locale, "Replies").as_ref())
                .font(theme::semibold(18.0)),
        );
        ui.with_layout(crate::ui::mirror::from_end(ui, Align::Center), |ui| {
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
        crate::bidi::label(ui, crate::i18n::gettext(locale, "No replies").as_ref());
    }
    let opening = ui
        .ctx()
        .data_mut(|data| data.remove_temp::<()>(scroll_on_open_id()))
        .is_some();
    let reveal = opening
        .then(|| target_reply.or_else(|| replies.last().map(|reply| reply.id.as_str())))
        .flatten();
    egui::ScrollArea::vertical()
        .id_salt((
            "announcement-replies",
            chat_id,
            post_id,
            target_reply.is_some(),
        ))
        .stick_to_bottom(target_reply.is_none())
        .animated(!opening)
        .max_height((ui.ctx().content_rect().height() * 0.54).min(480.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 10.0;
            #[cfg(test)]
            ui.ctx().data_mut(|data| {
                data.insert_temp(
                    egui::Id::unique("announcement-replies-viewport"),
                    ui.clip_rect(),
                );
            });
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
            if let Some(reply) = reveal {
                // Use the painted bounds. A widget response can also include
                // interaction space from the previous layout.
                let id = super::bubble_id(chat_id, reply).with("rect");
                if let Some(rect) = ui.ctx().data(|data| data.get_temp::<egui::Rect>(id)) {
                    let align = if target_reply.is_some() {
                        Align::Center
                    } else {
                        Align::Max
                    };
                    ui.scroll_to_rect_animation(
                        rect,
                        Some(align),
                        egui::style::ScrollAnimation::none(),
                    );
                    ui.ctx().request_repaint();
                }
            }
        });
    app.actions.extend(actions);
}
