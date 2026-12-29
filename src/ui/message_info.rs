//! "Message info": who has received, read, or played one of our messages.

use egui::{Align, Frame, Margin, Sense, vec2};
use fastframe_ui::MessageStatus;

use super::widgets;
use crate::app::App;
use crate::bidi::PainterExt as _;
use crate::i18n::{gettext, ngettext};
use crate::model::{Action, Content, Delivery, Message, MessageReceipts, Recipient};
use crate::theme::{self, Icon, Palette};

pub fn show(app: &mut App, ui: &mut egui::Ui, chat: &str, id: &str) {
    let palette = app.palette;
    let locale = app.locale;
    ui.horizontal(|ui| {
        theme::text(
            ui,
            gettext(locale, "Message info"),
            theme::semibold(18.0),
            palette.text,
        );
        ui.with_layout(super::mirror::from_end(ui, Align::Center), |ui| {
            if theme::icon_button(
                ui,
                Icon::X,
                16.0,
                palette.secondary,
                palette.text,
                &gettext(locale, "Close"),
            )
            .clicked()
            {
                app.actions.push(Action::CloseDialog);
            }
        });
    });
    let Some(message) = app
        .conversations
        .get(chat)
        .and_then(|c| c.message(id))
        .cloned()
    else {
        widgets::rich_text(
            ui,
            &gettext(locale, "This message is no longer available."),
            theme::regular(14.0),
            palette.secondary,
        );
        return;
    };
    // Everything below the title scrolls together, and only once the dialog
    // is as tall as poll results can grow, so a short list shows in full.
    let height = widgets::dialog_scroll_height(ui);
    let area = egui::ScrollArea::vertical()
        .id_salt(("message-info", chat, id))
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
        .max_height(height)
        .min_scrolled_height(height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.add_space(8.0);
            receipts(app, ui, chat, id, &message);
            // The list ends clear of the dialog's edge rather than on it.
            ui.add_space(8.0);
        });
    let bubble = super::conversation::bubble_id(chat, id);
    ui.ctx().data_mut(|data| {
        data.insert_temp(bubble.with("message-info-viewport"), area.inner_rect);
        data.insert_temp(bubble.with("message-info-content"), area.content_size);
    });
}

/// The message, then who received, read, or played it.
fn receipts(app: &mut App, ui: &mut egui::Ui, chat: &str, id: &str, message: &Message) {
    let palette = app.palette;
    let delivery = super::conversation::display_delivery(
        message.status,
        message.from_me,
        crate::model::ChatKind::from_id(chat),
        app.account_receipts_off,
    );
    let summary = message.content.summary_in(app.locale);
    // Only text and captions carry mentions and formatting: a file's name is
    // shown as it is.
    let text = match &message.content {
        Content::Text { .. }
        | Content::Interactive { .. }
        | Content::Image { .. }
        | Content::Video { .. } => {
            crate::markup::plain_by(&summary, message.author(), &app.mention_list(message))
        }
        _ => summary,
    };
    preview(ui, &palette, message, &text, delivery);
    if crate::model::ChatKind::from_id(chat) != crate::model::ChatKind::Group {
        direct(app, ui, message);
        return;
    }
    let Some(receipts) = app
        .message_receipts
        .clone()
        .filter(|receipts| receipts.chat == chat && receipts.message == id)
    else {
        widgets::rich_text(
            ui,
            &gettext(app.locale, "Loading…"),
            theme::regular(13.0),
            palette.secondary,
        );
        return;
    };
    group(app, ui, &receipts);
}

/// The message as its bubble shows it, with `text` (its summary, mentions
/// named) shortened to a few lines.
fn preview(
    ui: &mut egui::Ui,
    palette: &Palette,
    message: &Message,
    text: &str,
    delivery: Delivery,
) {
    let text = widgets::line(
        ui,
        text,
        theme::regular(14.0),
        palette.text,
        (ui.available_width() * 0.85 - 24.0).max(1.0),
        4,
    );
    // Our bubbles sit at the end, as wide as their text: the right, or the
    // left when the interface is mirrored, as in the chat.
    let width = text.size().x.max(90.0);
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), 0.0),
        super::mirror::from_end(ui, Align::Min),
        |ui| {
            // Room for the tail, which reaches out past the bubble's side.
            ui.add_space(widgets::TAIL_WIDTH);
            bubble(ui, palette, message, text, width, delivery);
        },
    );
}

fn bubble(
    ui: &mut egui::Ui,
    palette: &Palette,
    message: &Message,
    text: widgets::Line,
    width: f32,
    delivery: Delivery,
) {
    // Drawn as the chat draws our own messages: shadow, raised edge, tail.
    let backdrop = ui.painter().add(egui::Shape::Noop);
    let shown = Frame::new()
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            let clock = ui.painter().bidi_layout_no_wrap(
                crate::util::clock(message.timestamp),
                theme::regular(11.5),
                palette.secondary,
            );
            let (rect, _) =
                ui.allocate_exact_size(vec2(width, text.size().y + 18.0), Sense::hover());
            text.paint(ui, rect.min, palette.text);
            let ticks = egui::Rect::from_min_size(
                egui::pos2(rect.right() - 16.0, rect.bottom() - 16.0),
                vec2(16.0, 16.0),
            );
            widgets::ticks(ui, palette, ticks, delivery);
            ui.painter().galley(
                egui::pos2(
                    ticks.left() - 4.0 - clock.size().x,
                    ticks.center().y - clock.size().y / 2.0,
                ),
                clock,
                palette.secondary,
            );
        });
    ui.painter().set(
        backdrop,
        widgets::bubble_shape(
            palette,
            shown.response.rect,
            palette.bubble_out,
            Some(if super::mirror::rtl(ui.ctx()) {
                widgets::Side::Left
            } else {
                widgets::Side::Right
            }),
            ui.ctx().pixels_per_point(),
            ui.clip_rect().y_range(),
        ),
    );
}

/// A direct chat's single recipient: the times its ticks turned.
fn direct(app: &App, ui: &mut egui::Ui, message: &Message) {
    let palette = app.palette;
    let locale = app.locale;
    let delivery = super::conversation::display_delivery(
        message.status,
        message.from_me,
        crate::model::ChatKind::from_id(&message.chat),
        app.account_receipts_off,
    );
    let read = matches!(delivery, Delivery::Read | Delivery::Played);
    let delivered = read || delivery == Delivery::Delivered;
    let label = if delivery == Delivery::Played {
        gettext(locale, "Played")
    } else {
        gettext(locale, "Read")
    };
    let stages = [
        (
            label,
            read,
            message.read_at,
            if read {
                palette.read
            } else {
                palette.secondary
            },
        ),
        (
            gettext(locale, "Delivered"),
            delivered,
            message.delivered_at,
            palette.secondary,
        ),
    ];
    for (label, reached, at, color) in stages {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
            fastframe_ui::paint::message_status(
                ui.painter(),
                rect,
                MessageStatus::Delivered,
                color,
            );
            super::mirror::vertical(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                theme::text(ui, label, theme::medium(14.0), palette.text);
                let when = match (reached, known_time(at)) {
                    (true, Some(at)) => crate::util::moment_stamp(locale, at),
                    (true, None) => gettext(locale, "Time not recorded").into_owned(),
                    (false, _) => "—".to_owned(),
                };
                theme::text(ui, when, theme::regular(12.0), palette.secondary);
            });
        });
    }
}

fn group(app: &mut App, ui: &mut egui::Ui, receipts: &MessageReceipts) {
    let palette = app.palette;
    let locale = app.locale;
    let known = receipts.audience_known();
    // Receipts were not kept before this dialog existed, and a message sent
    // before then has no saved audience. Say so instead of implying that
    // nobody has read it.
    if receipts.recipients.is_empty() {
        ui.add_space(8.0);
        note(
            ui,
            &gettext(
                locale,
                "No receipts were recorded for this message. Details are available for messages sent from now on.",
            ),
            &palette,
        );
        return;
    }
    if !known {
        ui.add_space(8.0);
        note(
            ui,
            &gettext(
                locale,
                "Some receipts for this message were not recorded. Details are complete for messages sent from now on.",
            ),
            &palette,
        );
    }
    let played = receipts.played();
    if !played.is_empty() {
        section(
            app,
            ui,
            &gettext(locale, "Played by"),
            palette.read,
            &played,
            |recipient| recipient.played_at,
        );
    }
    section(
        app,
        ui,
        &gettext(locale, "Read by"),
        palette.read,
        &receipts.read(),
        |recipient| recipient.read_at,
    );
    section(
        app,
        ui,
        &gettext(locale, "Delivered to"),
        palette.secondary,
        &receipts.delivered(),
        |recipient| recipient.delivered_at,
    );
    let remaining = receipts.remaining();
    if remaining > 0 {
        ui.add_space(12.0);
        theme::text(
            ui,
            ngettext(locale, "{} remaining", "{} remaining", remaining as u32)
                .replace("{}", &remaining.to_string()),
            theme::regular(13.0),
            palette.secondary,
        );
    }
}

fn section(
    app: &mut App,
    ui: &mut egui::Ui,
    title: &str,
    color: egui::Color32,
    recipients: &[&Recipient],
    at: impl Fn(&Recipient) -> Option<i64>,
) {
    let palette = app.palette;
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
        fastframe_ui::paint::message_status(ui.painter(), rect, MessageStatus::Delivered, color);
        theme::text(ui, title, theme::semibold(14.0), palette.text);
    });
    if recipients.is_empty() {
        ui.add_space(2.0);
        theme::text(
            ui,
            gettext(app.locale, "No one yet"),
            theme::regular(12.5),
            palette.secondary,
        );
        return;
    }
    for recipient in recipients {
        ui.add_space(6.0);
        let name = app.display_name(&recipient.id);
        let picture = app.avatar(&recipient.id);
        ui.horizontal(|ui| {
            widgets::avatar(ui, &palette, &name, &recipient.id, 34.0, picture.as_deref());
            super::mirror::vertical(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                widgets::rich_text(ui, &name, theme::regular(14.0), palette.text);
                if let Some(at) = known_time(at(recipient)) {
                    theme::text(
                        ui,
                        crate::util::moment_stamp(app.locale, at),
                        theme::regular(12.0),
                        palette.secondary,
                    );
                }
            });
        });
    }
}

/// A receipt time of zero or less is unknown, not the Unix epoch. Archives
/// filed before history receipts dropped it still hold a zero.
fn known_time(at: Option<i64>) -> Option<i64> {
    at.filter(|&at| at > 0)
}

/// Secondary text wrapped over as many lines as it needs.
fn note(ui: &mut egui::Ui, text: &str, palette: &Palette) {
    let width = ui.available_width().max(1.0);
    let line = widgets::line(
        ui,
        text,
        theme::regular(13.0),
        palette.secondary,
        width,
        usize::MAX,
    );
    let (rect, _) = ui.allocate_exact_size(vec2(width, line.size().y), Sense::hover());
    line.paint(ui, rect.min, palette.secondary);
}

#[cfg(test)]
mod tests {
    use super::known_time;

    #[test]
    fn a_zero_receipt_time_is_unknown() {
        assert_eq!(known_time(Some(0)), None);
        assert_eq!(known_time(Some(-1)), None);
        assert_eq!(known_time(None), None);
        assert_eq!(known_time(Some(1_700_000_000)), Some(1_700_000_000));
    }
}
