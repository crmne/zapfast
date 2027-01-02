//! The formatting bar over the composer's selection, as in WhatsApp Web. It sits
//! above the whole draft, so no line of it is covered.
//!
//! It offers what the composer's context menu does under the text, and never
//! takes the keyboard: the composer keeps focus and its selection throughout.

use std::sync::Arc;

use egui::{Align2, Context, Galley, Id, LayerId, Order, Pos2, SurrenderFocusOn, Ui, pos2, vec2};

use crate::app::App;
use crate::i18n::gettext;
use crate::model::{AccountId, Action, ChatId, ComposerFormat};
use crate::theme::{self, Icon};

use super::{mirror, widgets};

const ICON: f32 = 16.0;
const SPACING: f32 = 2.0;
/// The room between the bar and the draft.
const GAP: f32 = 6.0;

fn layer() -> LayerId {
    LayerId::new(Order::Foreground, Id::unique("composer-format-bar"))
}

/// Where the bar is, for tests to hold against the draft.
#[cfg(test)]
pub fn rect(ctx: &Context) -> Option<egui::Rect> {
    shown(ctx)
        .then(|| ctx.memory(|memory| memory.area_rect(layer().id)))
        .flatten()
}

/// Whether the last frame showed the bar.
pub fn shown(ctx: &Context) -> bool {
    ctx.memory(|memory| memory.areas().visible_last_frame(&layer()))
}

/// The composer's selected characters, in reading order, if any are.
pub fn selection(ctx: &Context) -> Option<(usize, usize)> {
    let range = egui::TextEdit::load_state(ctx, Id::unique("composer-text"))?
        .cursor
        .char_range()?
        .as_sorted_char_range();
    (range.start < range.end).then_some((range.start.0, range.end.0))
}

/// What the bar was put away for. Every chat's draft shares one field, whose
/// selection outlives a change of chat, so the draft's owner counts too.
#[derive(PartialEq, Eq)]
pub struct Closed {
    account: AccountId,
    chat: Option<ChatId>,
    editing: Option<String>,
    draft: String,
    selection: (usize, usize),
}

impl Closed {
    /// The draft and selection on screen, if any of it is selected.
    pub fn now(app: &App, ctx: &Context) -> Option<Self> {
        Some(Self {
            account: app.account().id.clone(),
            chat: app.open_chat.clone(),
            editing: app.editing.clone(),
            draft: app.composer.clone(),
            selection: selection(ctx)?,
        })
    }
}

/// Whether the pointer is on the bar, or was when its button went down.
fn pointer_on_bar(ctx: &Context) -> bool {
    shown(ctx)
        && ctx
            .input(|input| {
                input
                    .pointer
                    .press_origin()
                    .or_else(|| input.pointer.interact_pos())
            })
            .and_then(|at| ctx.layer_id_at(at))
            == Some(layer())
}

/// A press on the bar leaves the composer focused, where egui would let go of
/// a field on a press anywhere else. Call before showing the composer, and
/// hand what this returns to [`restore_focus`] after.
pub fn keep_focus(ctx: &Context) -> SurrenderFocusOn {
    let before = ctx.options(|options| options.input_options.surrender_focus_on);
    if pointer_on_bar(ctx) {
        restore_focus(ctx, SurrenderFocusOn::Never);
    }
    before
}

pub fn restore_focus(ctx: &Context, before: SurrenderFocusOn) {
    ctx.options_mut(|options| options.input_options.surrender_focus_on = before);
}

/// Shows the bar over the composer's selection. Call inside the composer's
/// scroll area, whose clip tells which of the selected lines are in view.
pub fn show(app: &mut App, ui: &Ui, galley: &Arc<Galley>, galley_pos: Pos2) {
    let ctx = ui.ctx();
    let selected = selection(ctx);
    if app.format_bar_closed.is_some() && app.format_bar_closed != Closed::now(app, ctx) {
        app.format_bar_closed = None;
    }
    let Some((start, end)) = selected else {
        return;
    };
    // While the mouse is still selecting there is nothing to format yet.
    let selecting = ctx.input(|input| input.pointer.primary_down()) && !pointer_on_bar(ctx);
    let focused = ctx.memory(|memory| memory.has_focus(Id::unique("composer-text")));
    let covered = egui::Popup::is_any_open(ctx)
        || app.dialog.is_some()
        || app.show_update
        // The call screen, a ringing one included, covers the whole window.
        || (app.call.is_some() && !app.call_surface_hidden)
        || app.picker.is_some()
        || app.reaction_target.is_some()
        || app.emoji_suggestions_open()
        || app.mention_start.is_some();
    if !focused
        || selecting
        || covered
        || app.format_bar_closed.is_some()
        // A sent draft leaves its selection behind until the next frame.
        || end > app.composer.chars().count()
    {
        return;
    }
    let Some(bounds) = crate::bidi::char_bounds(galley, start, end) else {
        return;
    };
    let bounds = bounds
        .translate(galley_pos.to_vec2())
        .intersect(ui.clip_rect());
    if !bounds.is_positive() {
        return;
    }
    // Over the selection, but clear of the lines above it too.
    let draft_top = galley_pos.y.max(ui.clip_rect().top());

    let palette = app.palette;
    let items = [
        (
            ComposerFormat::Bold,
            Icon::Bold,
            format!(
                "{} ({})",
                gettext(app.locale, "Bold"),
                super::keys::label("Ctrl+B")
            ),
        ),
        (
            ComposerFormat::Italic,
            Icon::Italic,
            format!(
                "{} ({})",
                gettext(app.locale, "Italic"),
                super::keys::label("Ctrl+I")
            ),
        ),
        (
            ComposerFormat::Strikethrough,
            Icon::Strikethrough,
            gettext(app.locale, "Strikethrough").into_owned(),
        ),
        (
            ComposerFormat::Monospace,
            Icon::Code,
            gettext(app.locale, "Monospace").into_owned(),
        ),
    ];
    let button = ICON + theme::ICON_BUTTON_PAD;
    let count = items.len() as f32;
    let size = vec2(button * count + SPACING * (count - 1.0), button);
    egui::Area::new(layer().id)
        .order(layer().order)
        .pivot(Align2::CENTER_BOTTOM)
        .fixed_pos(pos2(bounds.center().x, draft_top - GAP))
        .show(ctx, |ui| {
            widgets::menu_frame(&palette)
                .inner_margin(egui::Margin::same(4))
                .show(ui, |ui| {
                    let row = mirror::start_to_end(app.locale.rtl(), egui::Align::Center);
                    ui.allocate_ui_with_layout(size, row, |ui| {
                        ui.spacing_mut().item_spacing.x = SPACING;
                        for (format, icon, name) in items {
                            if theme::icon_button(
                                ui,
                                icon,
                                ICON,
                                palette.secondary,
                                palette.text,
                                &name,
                            )
                            .clicked()
                            {
                                app.actions
                                    .push(Action::FormatComposer { format, start, end });
                            }
                        }
                    });
                });
        });
}
