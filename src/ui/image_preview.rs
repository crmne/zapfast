//! The media viewer: a full-window photo and video view with the chat's
//! album along the bottom, in the shape WhatsApp's own viewer uses, and the
//! card a sticker is shown on by itself.

use egui::{
    Align, CornerRadius, Frame, Layout, Margin, Rect, Sense, Stroke, UiBuilder, Vec2, pos2, vec2,
};

use std::path::Path;

use crate::app::App;
use crate::bidi::{PainterExt as _, ResponseExt as _};
use crate::image_preview::PreviewState;
use crate::model::MediaItem;
use crate::model::{Action, Dialog};
use crate::theme::{self, Icon};

use super::conversation::thumbnail_uri;

/// Height of the header across the top.
const HEADER: f32 = 56.0;
/// The space between the header's own buttons and what stands beside them: the
/// window's edge, or the line that sets them apart from the window's buttons.
const CAPTION_GAP: f32 = 14.0;
/// Height of the album strip along the bottom.
const STRIP: f32 = 78.0;
const THUMB: f32 = 56.0;
const STRIP_GAP: f32 = 6.0;
const STRIP_PAD: f32 = 4.0;

/// Viewer textures use trilinear mipmaps so downscaled high-resolution photos
/// stay sharp without shimmering when fitted to the window or zoomed out.
pub(crate) const VIEWER_TEXTURE_OPTIONS: egui::TextureOptions =
    egui::TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear));

/// The viewer's `Modal`, the layer it is drawn on.
pub(crate) fn modal_id() -> egui::Id {
    egui::Id::unique("image-preview")
}

/// Separate from inline animation clocks, so hovering the strip cannot
/// interrupt the animation in the stage.
fn gif_scope() -> egui::Id {
    egui::Id::unique("viewer-gif-frames")
}

/// Draws the open viewer, the album strip and its controls.
pub fn show(app: &mut App, ctx: &egui::Context) {
    // The album carries every thumbnail of the chat, so it is moved out for
    // the frame and put back at the end instead of being copied: a copy per
    // repaint is megabytes of bytes nobody reads. The preview holds two ids and
    // two strings, and it is moved the same way so the drawing functions can
    // borrow it mutably while `app` is borrowed too.
    let Some(mut preview) = app.image_preview.take() else {
        crate::animation::release(ctx, gif_scope());
        ctx.data_mut(|data| data.remove::<std::path::PathBuf>(gif_scope()));
        // Nothing on screen: the strip centres on the current item again the
        // next time the viewer opens, whatever it was left on.
        ctx.data_mut(|data| {
            data.remove::<(String, String, Option<usize>)>(egui::Id::unique("viewer-strip-centred"))
        });
        return;
    };
    let album = std::mem::take(&mut app.viewer_media);
    let palette = app.palette;
    // The album the viewer browses, and where this picture sits in it.
    let position = preview.position(&album);
    let item = position.and_then(|index| album.get(index));
    let message = preview.message().to_owned();
    let chat = preview.chat().to_owned();
    let thumbnail = item.and_then(|item| item.thumbnail.as_deref());
    // When the picture on screen was sent, to name a saved copy by: the album
    // item's time, or the chat's own copy before the album arrives.
    let sent = item.map(|item| item.timestamp).or_else(|| {
        app.conversations
            .get(chat.as_str())
            .and_then(|conversation| conversation.message(&message))
            .map(|row| row.timestamp)
    });
    // With no album item yet, the file's own name still says whether this is a
    // clip, so a clip is never handed to the image decoder.
    let clip = preview.shows_video(&album);
    let animation = preview.shows_animation(&album);
    let animation_path = preview.path().filter(|_| animation).map(Path::to_path_buf);
    let previous_path = ctx.data(|data| data.get_temp::<std::path::PathBuf>(gif_scope()));
    if animation_path != previous_path || animation_path.is_none() {
        crate::animation::release(ctx, gif_scope());
        ctx.data_mut(|data| {
            data.remove::<std::path::PathBuf>(gif_scope());
            if let Some(path) = animation_path.clone() {
                data.insert_temp(gif_scope(), path);
            }
        });
    }
    let strip = album.len() > 1;
    let mut actions: Vec<Action> = Vec::new();

    let mut backdrop_clicked = false;
    // The viewer fills the window instead of floating a dialog over the chat:
    // the header across the top, the picture on the field, and the album along
    // the bottom, which is the shape WhatsApp's own viewer uses. It stays a
    // modal, so it keeps the keyboard: Tab walks its own controls and Enter
    // cannot reach the chat behind it. The field and every control over it come
    // from the palette, so the light theme reads as well as the dark one.
    let screen = ctx.content_rect();
    let area = egui::Area::new(modal_id())
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min);
    let response = egui::Modal::new(modal_id())
        .area(area)
        .frame(egui::Frame::new().fill(palette.overlay))
        .backdrop_color(palette.shadow)
        .show(ctx, |ui| {
            // Sized to the window with no margin around it, so the field runs
            // edge to edge.
            ui.set_min_size(screen.size());
            let window = Rect::from_min_size(screen.min, screen.size());
            ui.painter().rect_filled(window, 0.0, palette.overlay);
            // Claimed first, so every control drawn over it wins the click.
            // What reaches this is a click on the empty field, which closes the
            // viewer, as it does on the phone. It only takes clicks: focusable,
            // it would be a nameless first stop, before Close.
            let (_, backdrop) = ui.allocate_exact_size(window.size(), Sense::CLICK);
            let (header_rect, stage, strip_rect) = panes(window, strip);

            // Inset from the window's edges, so the title clears the left
            // chrome (including macOS's traffic lights) and the close button
            // keeps clear of the right. The header drags the window whenever
            // chrome sits inside headers.
            if theme::chrome_in_headers(ui.ctx()) {
                super::titlebar_drag(ui, header_rect);
            }
            let room = super::caption_room(ui.ctx(), header_rect, 0.0);
            let beside = |room: f32| if room > 0.0 { room + CAPTION_GAP } else { 0.0 };
            let left_inset = if theme::macos_chrome(ui.ctx()) {
                theme::traffic_light_inset(ui.ctx()).max(14.0)
            } else {
                CAPTION_GAP + beside(room.left)
            };
            let right_inset = CAPTION_GAP + beside(room.right);
            let min_x = header_rect.min.x + left_inset;
            let max_x = (header_rect.max.x - right_inset).max(min_x);
            // Level with the window's own buttons, and a line apart from
            // them: they are two groups, not one uneven row.
            let middle = if room.left > 0.0 || room.right > 0.0 {
                super::caption_middle(ui.ctx())
            } else {
                None
            }
            .unwrap_or(header_rect.center().y);
            for (room, x) in [
                (room.left, header_rect.min.x + room.left + CAPTION_GAP),
                (room.right, header_rect.max.x - room.right - CAPTION_GAP),
            ] {
                if room > 0.0 {
                    ui.painter().vline(
                        x,
                        egui::Rangef::new(middle - 10.0, middle + 10.0),
                        egui::Stroke::new(1.0, palette.dim.gamma_multiply(0.6)),
                    );
                }
            }
            let inset = Rect::from_x_y_ranges(
                min_x..=max_x,
                egui::Rangef::new(middle, middle).expand(header_rect.height() / 2.0),
            );
            let mut head = ui.new_child(
                UiBuilder::new()
                    .max_rect(inset)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            head.set_clip_rect(header_rect);
            header(
                app,
                &mut head,
                &preview,
                item,
                chat.as_str(),
                clip,
                &mut actions,
            );

            let mut body = ui.new_child(UiBuilder::new().max_rect(stage));
            body.set_clip_rect(stage);
            // The file on screen is the preview's, not the album item's: a clip
            // opened from the message menu is shown before the album arrives,
            // and the album may never hold that message at all.
            // A motion photo's clip plays over its photo, which stays the item.
            let shown = if clip {
                preview.clip_path()
            } else {
                preview.path()
            }
            .map(Path::to_path_buf);
            // The picture on screen, and the part of the stage a click beside
            // it closes the viewer from.
            let drawn = if clip {
                preview.clear_held_photo();
                video(
                    app,
                    &mut body,
                    shown.as_deref(),
                    thumbnail,
                    stage,
                    &chat,
                    &message,
                    &mut actions,
                )
                .map(|drawn| (drawn, stage))
            } else {
                let still_draw = still(
                    app,
                    &mut body,
                    &mut preview,
                    shown.as_deref(),
                    thumbnail,
                    animation,
                    sent,
                    &chat,
                    &message,
                    stage,
                    &mut actions,
                );
                if still_draw.ready && !animation {
                    prefetch_neighbors(ui.ctx(), &mut preview, &album, position);
                }
                still_draw.drawn
            };
            if let Some((drawn, field)) = drawn {
                field_click(ui, field, drawn, &mut actions);
            }
            if strip {
                navigation_overlay(ui, stage, &palette, app.locale, clip, &mut actions);
                let mut bar = ui.new_child(UiBuilder::new().max_rect(strip_rect));
                bar.set_clip_rect(strip_rect);
                strip_bar(
                    app,
                    &mut bar,
                    &album,
                    &chat,
                    (&message, preview.card()),
                    strip_rect,
                    &mut actions,
                );
            }
            backdrop_clicked = backdrop.clicked();
        });
    if response.should_close() || backdrop_clicked {
        actions.push(Action::CloseImagePreview);
    }
    app.image_preview = Some(preview);
    app.viewer_media = album;
    app.actions.extend(actions);
}

/// Header, stage and album strip across the window, top to bottom. Without an
/// album the strip is empty and the stage runs to the bottom edge.
fn panes(window: Rect, strip: bool) -> (Rect, Rect, Rect) {
    let header = Rect::from_min_max(window.min, pos2(window.max.x, window.min.y + HEADER));
    let strip_rect = if strip {
        Rect::from_min_max(pos2(window.min.x, window.max.y - STRIP), window.max)
    } else {
        Rect::from_min_max(pos2(window.max.x, window.max.y), window.max)
    };
    let stage = Rect::from_min_max(
        pos2(window.min.x, header.max.y),
        pos2(window.max.x, strip_rect.min.y),
    );
    (header, stage, strip_rect)
}

/// Closes the viewer on a click on the field the picture leaves uncovered:
/// the pan area under it holds the whole stage, so the strip beside a picture
/// would otherwise swallow the click. The controls laid over the picture are
/// added after this, so they keep their own clicks. `field` is the stage less
/// the scroll bars a zoomed picture shows, which keep theirs (#1268); the
/// panels only take clicks, so a drag on them still pans the picture.
fn field_click(ui: &mut egui::Ui, field: Rect, drawn: Rect, actions: &mut Vec<Action>) {
    for (index, panel) in field_panels(field, drawn).into_iter().enumerate() {
        if ui
            .interact(
                panel,
                egui::Id::unique(("image-preview-field", index)),
                // Not a stop in the modal's Tab order.
                Sense::CLICK,
            )
            .clicked()
        {
            actions.push(Action::CloseImagePreview);
        }
    }
}

/// The stage less the strips along its right and bottom edges where the
/// scroll area draws a bar: one for each axis its content overflows.
fn without_scroll_bars(
    stage: Rect,
    overflows: [bool; 2],
    style: &egui::style::ScrollStyle,
) -> Rect {
    let bar = style.bar_width + style.bar_outer_margin;
    let mut field = stage;
    if overflows[0] {
        field.max.y = (field.max.y - bar).max(field.min.y);
    }
    if overflows[1] {
        field.max.x = (field.max.x - bar).max(field.min.x);
    }
    field
}

/// The four parts of the stage around the picture, empty where it covers them.
fn field_panels(stage: Rect, drawn: Rect) -> [Rect; 4] {
    let drawn = drawn.intersect(stage);
    [
        Rect::from_x_y_ranges(stage.x_range(), stage.min.y..=drawn.min.y),
        Rect::from_x_y_ranges(stage.x_range(), drawn.max.y..=stage.max.y),
        Rect::from_x_y_ranges(stage.min.x..=drawn.min.x, drawn.y_range()),
        Rect::from_x_y_ranges(drawn.max.x..=stage.max.x, drawn.y_range()),
    ]
}

fn viewer_title(chat_title: String, sender: Option<&str>, group: bool) -> String {
    match sender.filter(|name| !name.is_empty()) {
        Some(name) if group => format!("{name} · {chat_title}"),
        _ => chat_title,
    }
}

/// Title, the actions that reach the message, and the zoom controls.
fn header(
    app: &mut App,
    ui: &mut egui::Ui,
    preview: &PreviewState,
    item: Option<&MediaItem>,
    chat: &str,
    clip: bool,
    actions: &mut Vec<Action>,
) {
    let palette = app.palette;
    // The chat's name is the useful title once the viewer browses an album;
    // the file name is all there is for a picture opened on its own.
    let title = app
        .chat(chat)
        .map(|known| app.chat_title(known))
        .unwrap_or_else(|| {
            preview
                .path()
                .and_then(Path::file_name)
                .and_then(|name| name.to_str())
                .map_or_else(
                    || crate::i18n::gettext(app.locale, "Image").into_owned(),
                    str::to_owned,
                )
        });
    // Prefer the sender carried by the album item, which is available even
    // when the message is no longer loaded in memory; fall back to the live
    // conversation row, then to nothing. Our own id resolves to the localized
    // "You" label instead of relying on display_name_or's hardcoded one.
    let sender = item
        .map(|item| {
            if app.me.as_deref() == Some(item.sender.as_str()) {
                crate::i18n::gettext(app.locale, "You").into_owned()
            } else {
                app.display_name_or(&item.sender, item.sender_name.as_deref())
            }
        })
        .or_else(|| {
            app.conversations
                .get(chat)
                .and_then(|conversation| conversation.message(preview.message()))
                .map(|row| {
                    if app.me.as_deref() == Some(row.sender.as_str()) {
                        crate::i18n::gettext(app.locale, "You").into_owned()
                    } else {
                        app.display_name_or(&row.sender, row.sender_name.as_deref())
                    }
                })
        });
    let title = viewer_title(
        title,
        sender.as_deref(),
        app.chat(chat).is_some_and(|known| known.is_group()),
    );
    let message = preview.message().to_owned();
    // The file already on the computer, when the item has one: the header
    // offers Save as for it, as the message menu does, instead of fetching it
    // again and leaving the viewer.
    let saved = item.and_then(|item| item.path.clone());
    let has_message = item.is_some();
    // A message the viewer does not hold in memory is left to the worker's check.
    let forwardable = app
        .conversations
        .get(chat)
        .and_then(|conversation| conversation.message(&message))
        .is_none_or(crate::app::can_forward);
    // A motion photo's clip, when the photo on screen has one.
    let motion = app
        .conversations
        .get(chat)
        .and_then(|conversation| conversation.message(&message))
        .and_then(|row| match &row.content {
            crate::model::Content::Image {
                motion: Some(motion),
                ..
            } => Some(motion.clone()),
            _ => None,
        });
    // The actions are laid out from the end first, and the title
    // takes what is left of the row, truncated: a long chat name used to
    // run under the icons.
    ui.allocate_ui_with_layout(
        ui.available_size(),
        super::mirror::end_to_start(app.locale.rtl(), Align::Center),
        |ui| {
            if theme::icon_button(
                ui,
                Icon::X,
                18.0,
                palette.secondary,
                palette.text,
                crate::i18n::gettext(app.locale, "Close preview (Esc)").as_ref(),
            )
            .clicked()
            {
                actions.push(Action::CloseImagePreview);
            }
            if let Some(path) = preview.path() {
                if theme::icon_button(
                    ui,
                    Icon::ExternalLink,
                    18.0,
                    palette.secondary,
                    palette.text,
                    crate::i18n::gettext(app.locale, "Open in another app").as_ref(),
                )
                .clicked()
                {
                    actions.push(Action::OpenFile(path.to_owned()));
                }
                let animation =
                    item.is_some_and(|item| item.animation) || preview.shows_animation(&[]);
                let copy_label = if animation {
                    crate::i18n::gettext(app.locale, "Copy GIF")
                } else if clip {
                    crate::i18n::gettext(app.locale, "Copy video")
                } else {
                    crate::i18n::gettext(app.locale, "Copy image")
                };
                let copy_hint = format!("{} ({})", copy_label, super::keys::label("Ctrl+C"));
                if theme::icon_button(
                    ui,
                    Icon::Copy,
                    18.0,
                    palette.secondary,
                    palette.text,
                    &copy_hint,
                )
                .clicked()
                {
                    actions.push(if clip || animation {
                        Action::CopyFile(preview.clip_path().unwrap_or(path).to_owned())
                    } else {
                        Action::CopyImage(path.to_owned())
                    });
                }
            }
            if let Some(motion) = &motion {
                motion_button(app, ui, preview, motion, chat, &message, actions);
            }
            // Zoom is for a picture: a clip fills the stage at its own shape,
            // so the controls are left out while one is on screen.
            if !clip {
                ui.add_space(8.0);
                // Right to left: zoom in, the current scale, zoom out.
                if theme::icon_button(
                    ui,
                    Icon::Plus,
                    18.0,
                    palette.secondary,
                    palette.text,
                    crate::i18n::gettext(app.locale, "Zoom in").as_ref(),
                )
                .clicked()
                {
                    actions.push(Action::ZoomImageIn);
                }
                // One control shows the scale and switches between fitting the
                // window and the original size.
                let (label, hint, action) = if preview.is_fit() {
                    (
                        crate::i18n::gettext(app.locale, "Fit").into_owned(),
                        crate::i18n::gettext(app.locale, "Show at original size"),
                        Action::ImageActualSize,
                    )
                } else {
                    (
                        format!("{:.0}%", preview.zoom() * 100.0),
                        crate::i18n::gettext(app.locale, "Fit to the window (0)"),
                        Action::FitImage,
                    )
                };
                if theme::soft_button(ui, &palette, None, &label, false)
                    .bidi_hover_text(hint)
                    .clicked()
                {
                    actions.push(action);
                }
                if theme::icon_button(
                    ui,
                    Icon::Minus,
                    18.0,
                    palette.secondary,
                    palette.text,
                    crate::i18n::gettext(app.locale, "Zoom out").as_ref(),
                )
                .clicked()
                {
                    actions.push(Action::ZoomImageOut);
                }
            }
            // What the message itself can do, when the viewer knows which one
            // it is. A picture opened on its own has nothing to act on.
            if has_message {
                ui.add_space(8.0);
                if theme::icon_button(
                    ui,
                    Icon::Reply,
                    18.0,
                    palette.secondary,
                    palette.text,
                    crate::i18n::gettext(app.locale, "Reply").as_ref(),
                )
                .clicked()
                {
                    actions.push(Action::CloseImagePreview);
                    actions.push(Action::Reply(message.clone()));
                }
                if theme::icon_button(
                    ui,
                    Icon::Smile,
                    18.0,
                    palette.secondary,
                    palette.text,
                    crate::i18n::gettext(app.locale, "React").as_ref(),
                )
                .clicked()
                {
                    // The viewer draws after the picker, so it has to go first:
                    // otherwise the picker opens behind it and cannot be used.
                    actions.push(Action::CloseImagePreview);
                    actions.push(Action::OpenReactionPicker {
                        chat: chat.to_owned(),
                        message: message.clone(),
                        beside_menu: false,
                        from_list: false,
                    });
                }
                if forwardable
                    && theme::icon_button(
                        ui,
                        Icon::ForwardAll,
                        18.0,
                        palette.secondary,
                        palette.text,
                        crate::i18n::gettext(app.locale, "Forward").as_ref(),
                    )
                    .clicked()
                {
                    actions.push(Action::CloseImagePreview);
                    actions.push(Action::ShowDialog(Dialog::Forward {
                        chat: chat.to_owned(),
                        messages: vec![message.clone()],
                    }));
                }
                match saved {
                    // Already on the computer: hand it to the save dialog, the
                    // way the message menu does.
                    Some(path) => {
                        let name = save_name(
                            &path,
                            item.is_some_and(|item| item.video),
                            item.map(|item| item.timestamp),
                            "attachment",
                        );
                        if theme::icon_button(
                            ui,
                            Icon::Download,
                            18.0,
                            palette.secondary,
                            palette.text,
                            crate::i18n::gettext(app.locale, "Save as…").as_ref(),
                        )
                        .clicked()
                        {
                            actions.push(Action::CloseImagePreview);
                            actions.push(Action::SaveAttachmentAs { path, name });
                        }
                    }
                    // Not here yet: fetch it, and return to the chat with it.
                    None => {
                        if theme::icon_button(
                            ui,
                            Icon::Download,
                            18.0,
                            palette.secondary,
                            palette.text,
                            crate::i18n::gettext(app.locale, "Download").as_ref(),
                        )
                        .clicked()
                        {
                            actions.push(Action::CloseImagePreview);
                            actions.push(Action::Download {
                                // Asked for in the viewer.
                                manual: true,
                                card: None,
                                chat: chat.to_owned(),
                                message: message.clone(),
                            });
                        }
                    }
                }
                if theme::icon_button(
                    ui,
                    Icon::MessageCircle,
                    18.0,
                    palette.secondary,
                    palette.text,
                    crate::i18n::gettext(app.locale, "Show in the chat").as_ref(),
                )
                .clicked()
                {
                    // Closing leaves the chat where it was, so the message the
                    // viewer was showing is brought into view. `ScrollTo` also
                    // pages older archive history toward it when it is not in
                    // the transcript yet, which is the usual case after
                    // stepping back through the album.
                    actions.push(Action::CloseImagePreview);
                    actions.push(Action::ScrollTo(message.clone()));
                }
                ui.add_space(8.0);
            }
            // Last, so it takes what the actions left, scrolling if it needs
            // more rather than drawn under them.
            ui.with_layout(super::mirror::from_start(ui, Align::Center), |ui| {
                crate::ui::widgets::scrolling_text(
                    ui,
                    &title,
                    theme::semibold(14.0),
                    palette.text,
                    palette.overlay,
                );
            });
        },
    );
}

/// Plays a motion photo's clip over the photo, or goes back to the photo
/// while it plays. A clip not downloaded yet is fetched first, and a failed
/// download says why; a click tries again.
fn motion_button(
    app: &App,
    ui: &mut egui::Ui,
    preview: &PreviewState,
    motion: &crate::model::Motion,
    chat: &str,
    message: &str,
    actions: &mut Vec<Action>,
) {
    let palette = app.palette;
    if matches!(motion.state, crate::model::MediaState::Downloading) {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::hover());
        theme::paint_spinner(ui, rect, 18.0, palette.secondary);
        return;
    }
    let playing = preview.motion().is_some();
    let (icon, hint) = match &motion.state {
        crate::model::MediaState::Failed(error) if !playing => (
            Icon::CircleAlert,
            std::borrow::Cow::Borrowed(error.as_str()),
        ),
        _ if playing => (
            Icon::Image,
            crate::i18n::gettext(app.locale, "Show the photo"),
        ),
        _ => (
            Icon::Play,
            crate::i18n::gettext(app.locale, "Play motion photo"),
        ),
    };
    if !theme::icon_button(ui, icon, 18.0, palette.secondary, palette.text, &hint).clicked() {
        return;
    }
    actions.push(match (playing, &motion.path) {
        (true, _) => Action::ViewImage {
            message: message.to_owned(),
            card: None,
        },
        (false, Some(path)) => Action::ExpandVideo {
            message: message.to_owned(),
            path: path.clone(),
        },
        (false, None) => Action::DownloadMotion {
            chat: chat.to_owned(),
            message: message.to_owned(),
        },
    });
}

/// The name Save as offers for the file on screen: its kind and send time, as
/// the message menu names it, else the file's own name.
fn save_name(path: &Path, video: bool, sent: Option<i64>, fallback: &str) -> String {
    let kind = if video { "Video" } else { "Image" };
    sent.and_then(|sent| crate::util::saved_file_name(kind, sent, path))
        .unwrap_or_else(|| {
            path.file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(fallback)
                .to_owned()
        })
}

/// Maximum decoded RGBA bytes allowed for unseen album neighbors prefetched
/// ahead of time: half of [`crate::image_cache::BUDGET`] so prefetching never
/// crowds out active textures.
const PREFETCH_BUDGET: usize = crate::image_cache::BUDGET / 2;

/// Maximum number of cached neighbor dimension probes kept per egui context.
const DIMENSION_CACHE_CAP: usize = 256;

/// Result of drawing a still photo on the viewer stage.
struct StillDraw {
    /// The visible photo (or placeholder) rectangle and the surrounding field
    /// where a click closes the viewer.
    drawn: Option<(Rect, Rect)>,
    /// Whether the full-resolution photo itself finished uploading.
    ready: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DimensionProbe {
    Pending(u64),
    Ready(Option<(u32, u32)>),
}

#[derive(Default)]
struct DimensionCacheState {
    next_id: u64,
    entries: std::collections::HashMap<std::path::PathBuf, DimensionProbe>,
}

#[derive(Clone, Default)]
struct DimensionCache(std::sync::Arc<std::sync::Mutex<DimensionCacheState>>);

fn dimension_cache(ctx: &egui::Context) -> DimensionCache {
    ctx.data_mut(|data| {
        data.get_temp_mut_or_default::<DimensionCache>(egui::Id::unique("viewer-dimension-cache"))
            .clone()
    })
}

/// Reads an image's header dimensions from disk without decoding its pixels.
fn read_image_dimensions(path: &Path) -> Option<(u32, u32)> {
    let (width, height) = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()?;
    (width > 0 && height > 0).then_some((width, height))
}

/// Returns the cached header dimensions for `path`, or launches a background
/// probe off the UI thread and returns [`DimensionProbe::Pending`] until ready.
///
/// When `allow_cached_ready` is false (starting a new prefetch plan for a
/// neighbor whose texture is not currently resident), any stale `Ready` entry
/// is re-probed off the UI thread so a file replaced at the same path is
/// budgeted against its current dimensions.
fn probe_dimensions(ctx: &egui::Context, path: &Path, allow_cached_ready: bool) -> DimensionProbe {
    let cache = dimension_cache(ctx);
    let probe_id = {
        let mut state = cache.0.lock().unwrap_or_else(|poison| poison.into_inner());
        if let Some(&entry) = state.entries.get(path) {
            match entry {
                DimensionProbe::Pending(_) => return entry,
                DimensionProbe::Ready(_) if allow_cached_ready => return entry,
                DimensionProbe::Ready(_) => {}
            }
        }
        if state.entries.len() >= DIMENSION_CACHE_CAP {
            state
                .entries
                .retain(|_, entry| matches!(entry, DimensionProbe::Pending(_)));
        }
        state.next_id = state.next_id.wrapping_add(1);
        let id = state.next_id;
        state
            .entries
            .insert(path.to_path_buf(), DimensionProbe::Pending(id));
        id
    };

    let file = path.to_path_buf();
    let cache_for_thread = cache.clone();
    let ctx_for_thread = ctx.clone();
    let spawned = std::thread::Builder::new()
        .name("viewer-dims".into())
        .spawn(move || {
            let dimensions = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                read_image_dimensions(&file)
            }))
            .unwrap_or(None);
            let mut state = cache_for_thread
                .0
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if state.entries.get(&file) == Some(&DimensionProbe::Pending(probe_id)) {
                state
                    .entries
                    .insert(file, DimensionProbe::Ready(dimensions));
            }
            drop(state);
            ctx_for_thread.request_repaint();
        });
    if spawned.is_err() {
        let mut state = cache.0.lock().unwrap_or_else(|poison| poison.into_inner());
        if state.entries.get(path) == Some(&DimensionProbe::Pending(probe_id)) {
            state
                .entries
                .insert(path.to_path_buf(), DimensionProbe::Ready(None));
        }
        return DimensionProbe::Ready(None);
    }
    DimensionProbe::Pending(probe_id)
}

/// Decoded RGBA byte size for validated image header dimensions, or `None` on
/// invalid or overflowing dimensions.
fn decoded_rgba_bytes(width: u32, height: u32) -> Option<usize> {
    if width == 0 || height == 0 {
        return None;
    }
    usize::try_from(width)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?
        .checked_mul(4)
}

/// Pre-uploads the `[next, prev]` downloaded photo neighbors in the album so
/// stepping with the arrow keys renders immediately without waiting on disk,
/// decoding, or mipmap generation.
///
/// Neighbor dimensions are probed off the UI thread from the actual file
/// headers (never trusting untrusted message-declared dimensions to bypass
/// [`PREFETCH_BUDGET`]). Initiates prefetching and touches neighbors only once
/// per active photo so subsequent frames never re-pin unseen neighbors against
/// [`crate::image_cache::sweep`].
fn prefetch_neighbors(
    ctx: &egui::Context,
    preview: &mut PreviewState,
    album: &[MediaItem],
    position: Option<usize>,
) {
    let starting_plan = match preview.prefetch_state_mut() {
        crate::image_preview::PrefetchState::Planned(pending) => {
            if pending.is_empty() {
                return;
            }
            pending.retain(|uri| {
                // If `image_cache::sweep` already evicted a still-pending prefetch
                // under memory pressure, drop it instead of restarting the decode.
                if !crate::image_cache::is_resident(ctx, uri) {
                    return false;
                }
                match egui::Image::new(uri.clone())
                    .texture_options(VIEWER_TEXTURE_OPTIONS)
                    .load_for_size(ctx, Vec2::INFINITY)
                {
                    Ok(egui::load::TexturePoll::Ready { .. }) => false,
                    Ok(egui::load::TexturePoll::Pending { .. }) => true,
                    Err(_) => {
                        crate::image_cache::untrack(ctx, uri);
                        false
                    }
                }
            });
            return;
        }
        crate::image_preview::PrefetchState::Unplanned => true,
        crate::image_preview::PrefetchState::Probing => false,
    };

    let Some(index) = position else {
        return;
    };

    // Launch off-thread header probes for `[next, prev]` in parallel and wait
    // until all candidate probes resolve so budget priority stays strictly
    // `[next, prev]`.
    let mut candidates = Vec::with_capacity(2);
    let mut probing = false;
    for neighbor_index in neighbor_indices(index, album.len()) {
        let Some(neighbor) = album.get(neighbor_index) else {
            continue;
        };
        if neighbor.video {
            continue;
        }
        let Some(path) = neighbor.path.as_deref() else {
            continue;
        };
        if crate::model::gallery_kind_for_path(path) != Some(crate::model::GalleryKind::Photo) {
            continue;
        }
        let uri = crate::util::image_uri(path);
        // When starting a fresh prefetch plan, only reuse cached dimensions if
        // the neighbor's texture is still resident; otherwise re-probe off the
        // UI thread in case the file at that path was replaced or redownloaded.
        let allow_cached_ready = !starting_plan || crate::image_cache::is_resident(ctx, &uri);
        match probe_dimensions(ctx, path, allow_cached_ready) {
            DimensionProbe::Pending(_) => probing = true,
            DimensionProbe::Ready(dims) => {
                let bytes = dims.and_then(|(w, h)| decoded_rgba_bytes(w, h));
                candidates.push((uri, bytes));
            }
        }
    }
    if probing {
        *preview.prefetch_state_mut() = crate::image_preview::PrefetchState::Probing;
        return;
    }

    // A phone's full photo fills the image budget alone: anything loaded
    // beside it would be decoded only for the next sweep to throw it away.
    let shown = preview
        .path()
        .and_then(|path| crate::image_cache::resident_bytes(ctx, &crate::util::image_uri(path)))
        .unwrap_or(0);
    let budget = PREFETCH_BUDGET.min(crate::image_cache::BUDGET.saturating_sub(shown));
    let mut planned_bytes = 0usize;
    let mut pending = Vec::new();
    for (uri, bytes) in candidates {
        let Some(bytes) = bytes else {
            continue;
        };
        let Some(next_total) = planned_bytes.checked_add(bytes) else {
            continue;
        };
        if next_total > budget {
            continue;
        }
        planned_bytes = next_total;

        // Touch once before loading so `BoundedImageLoader`'s
        // `image_cache::sized` callback records the decoded byte size; load
        // via `egui::Image` so `.webp` URIs use the same `#0` frame key as
        // `still()`. On failure, untrack the URI so broken or missing
        // neighbors are never pinned.
        crate::image_cache::touch_with_options(ctx, &uri, VIEWER_TEXTURE_OPTIONS);
        match egui::Image::new(uri.clone())
            .texture_options(VIEWER_TEXTURE_OPTIONS)
            .load_for_size(ctx, Vec2::INFINITY)
        {
            Ok(egui::load::TexturePoll::Ready { .. }) => {}
            Ok(egui::load::TexturePoll::Pending { .. }) => pending.push(uri),
            Err(_) => crate::image_cache::untrack(ctx, &uri),
        }
    }
    *preview.prefetch_state_mut() = crate::image_preview::PrefetchState::Planned(pending);
}

/// Neighbor album indices in prefetch order (`[next, prev]`).
fn neighbor_indices(index: usize, len: usize) -> Vec<usize> {
    if index >= len {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(2);
    if let Some(next) = index.checked_add(1)
        && next < len
    {
        out.push(next);
    }
    if let Some(prev) = index.checked_sub(1) {
        out.push(prev);
    }
    out
}

/// Known pixel dimensions of `message` (or one of its carousel cards) from the
/// loaded conversation, when available, so an inline thumbnail placeholder
/// never upscales past a small original photo's 1:1 size.
fn declared_dimensions(app: &App, chat: &str, message: &str, card: Option<usize>) -> Option<Vec2> {
    let content = &app.conversations.get(chat)?.message(message)?.content;
    let media = match card {
        None => content.media()?,
        Some(index) => match content {
            crate::model::Content::Interactive {
                card: Some(card), ..
            } => card.carousel.get(index)?.image.as_ref()?,
            _ => return None,
        },
    };
    let (width, height) = (media.width?, media.height?);
    (width > 0 && height > 0).then_some(vec2(width as f32, height as f32))
}

/// Snaps the photo rectangle to physical device pixels when fitted or shown at
/// 1:1 original size so pixels do not blur across subpixel boundaries.
fn snap_preview_rect(rect: Rect, preview: &PreviewState, ppp: f32) -> Rect {
    if !ppp.is_finite() || ppp <= 0.0 {
        return rect;
    }
    let snap = |v: f32| (v * ppp).round() / ppp;
    if preview.is_fit() {
        let min = pos2(snap(rect.min.x), snap(rect.min.y));
        let size = vec2(
            if rect.width() > 0.0 {
                snap(rect.width()).max(1.0 / ppp)
            } else {
                rect.width()
            },
            if rect.height() > 0.0 {
                snap(rect.height()).max(1.0 / ppp)
            } else {
                rect.height()
            },
        );
        Rect::from_min_size(min, size)
    } else if (preview.zoom() - 1.0).abs() < 1e-4 {
        let min = pos2(snap(rect.min.x), snap(rect.min.y));
        Rect::from_min_size(min, rect.size())
    } else {
        rect
    }
}

/// Paints the best already-resident preview while a full-resolution photo is
/// still decoding: first any already-resident scaled copy of the file (chat
/// bubble, carousel card, or album tile, drawn at the exact final display
/// size), then an already-resident inline thumbnail (capped to known original
/// dimensions so a small photo never pops), then the previous viewer photo
/// from this session, falling back to a spinner only when none is ready.
/// Returns the painted placeholder rectangle when one was drawn.
#[allow(clippy::too_many_arguments)]
fn paint_loading_placeholder(
    ui: &egui::Ui,
    preview: &PreviewState,
    path: &Path,
    thumbnail: Option<&[u8]>,
    declared_size: Option<Vec2>,
    chat: &str,
    message: &str,
    stage: Rect,
    palette: &theme::Palette,
) -> Option<Rect> {
    let canvas = stage.size();
    let ppp = ui.ctx().pixels_per_point();
    let full_uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    let current_uri = crate::util::image_uri(path);

    let placeholder_uri =
        crate::image_cache::resident_scaled(ui.ctx(), &current_uri).or_else(|| {
            crate::image_cache::is_default_resident(ui.ctx(), &current_uri)
                .then(|| current_uri.clone())
        });
    if let Some(scaled_uri) = placeholder_uri
        && let Ok(egui::load::TexturePoll::Ready { texture }) =
            egui::Image::new(scaled_uri.clone()).load_for_size(ui.ctx(), canvas)
    {
        crate::image_cache::touch(ui.ctx(), &scaled_uri);
        let size = display_size(texture.size, canvas, preview.is_fit(), preview.zoom());
        let rect = snap_preview_rect(Rect::from_center_size(stage.center(), size), preview, ppp);
        ui.painter()
            .image(texture.id, rect, full_uv, egui::Color32::WHITE);
        return Some(rect);
    }

    if thumbnail.is_some() {
        let key = match preview.card() {
            Some(card) => super::conversation::carousel_thumbnail_key(message, card),
            None => message.to_owned(),
        };
        let uri = super::conversation::thumbnail_uri_key(chat, &key);
        if crate::image_cache::is_resident(ui.ctx(), &uri)
            && let Ok(egui::load::TexturePoll::Ready { texture }) =
                egui::Image::new(uri.clone()).load_for_size(ui.ctx(), canvas)
        {
            crate::image_cache::touch(ui.ctx(), &uri);
            let rect = match declared_size {
                Some(original) => {
                    let size = display_size(original, canvas, preview.is_fit(), preview.zoom());
                    Rect::from_center_size(stage.center(), size)
                }
                None => fit_within(texture.size, stage),
            };
            let rect = snap_preview_rect(rect, preview, ppp);
            ui.painter()
                .image(texture.id, rect, full_uv, egui::Color32::WHITE);
            return Some(rect);
        }
    }

    if let Some(prev_uri) = preview.held_photo()
        && prev_uri != current_uri
        && crate::image_cache::is_resident(ui.ctx(), prev_uri)
        && let Ok(egui::load::TexturePoll::Ready { texture }) =
            egui::Image::new(prev_uri.to_owned())
                .texture_options(VIEWER_TEXTURE_OPTIONS)
                .load_for_size(ui.ctx(), canvas)
    {
        crate::image_cache::touch_with_options(ui.ctx(), prev_uri, VIEWER_TEXTURE_OPTIONS);
        let size = display_size(texture.size, canvas, true, 1.0);
        let rect = snap_preview_rect(Rect::from_center_size(stage.center(), size), preview, ppp);
        ui.painter()
            .image(texture.id, rect, full_uv, egui::Color32::WHITE);
        return Some(rect);
    }

    theme::paint_spinner(ui, stage, 28.0, palette.accent);
    None
}

/// The picture itself, zoomed and panned exactly as before.
#[allow(clippy::too_many_arguments)]
fn still(
    app: &mut App,
    ui: &mut egui::Ui,
    preview: &mut PreviewState,
    path: Option<&Path>,
    thumbnail: Option<&[u8]>,
    animation: bool,
    // When the picture on screen was sent, to name a saved copy by.
    sent: Option<i64>,
    chat: &str,
    message: &str,
    stage: Rect,
    actions: &mut Vec<Action>,
) -> StillDraw {
    let palette = app.palette;
    let canvas = stage.size();
    // An item whose attachment is not here yet is shown for what it is, with
    // its thumbnail and a way to fetch it, instead of standing in for another
    // picture.
    let Some(path) = path else {
        preview.clear_held_photo();
        let idle = crate::model::MediaState::Idle;
        let state = app.viewer_media_state.get(message).unwrap_or(&idle);
        pending(
            app, ui, thumbnail, animation, message, chat, stage, state, actions,
        );
        return StillDraw {
            drawn: None,
            ready: false,
        };
    };
    // Registered with the image cache like every other draw site, so a sweep
    // never releases the picture while it is on screen, without marking it as
    // resident under default texture options.
    let loaded = if animation {
        preview.clear_held_photo();
        match crate::animation::frame_with_cache(ui, path, stage, app.window_focused, gif_scope()) {
            crate::animation::Frame::Ready(texture) => Ok(egui::load::TexturePoll::Ready {
                texture: egui::load::SizedTexture {
                    id: texture.id(),
                    size: texture.resolution_vec2(),
                },
            }),
            crate::animation::Frame::Pending => Ok(egui::load::TexturePoll::Pending { size: None }),
            crate::animation::Frame::Unavailable => Err(egui::load::LoadError::Loading(
                "animation unavailable".into(),
            )),
        }
    } else {
        crate::ui::widgets::file_image_with_options(ui, path, VIEWER_TEXTURE_OPTIONS)
            .load_for_size(ui.ctx(), canvas)
    };
    match loaded {
        Ok(egui::load::TexturePoll::Ready { texture }) => {
            if !animation {
                preview.set_held_photo(crate::util::image_uri(path));
            }
            if texture.size.x > 0.0 {
                let fitted = display_size(texture.size, canvas, true, 1.0);
                preview.set_fit_scale(fitted.x / texture.size.x);
            }
            let size = display_size(texture.size, canvas, preview.is_fit(), preview.zoom());
            let scroll_id = ui.make_persistent_id(egui::IdSalt::new("image-preview-scroll"));
            let trackpad = app.scrolling.from_trackpad();
            // Read before the scroll area, which would otherwise take the
            // wheel. The zoom lands on the preview the viewer will put back,
            // so the next frame lays out the new size.
            let zoom = zoom_input(ui, stage, trackpad).map(|(factor, pointer)| {
                preview.zoom_by(factor);
                let zoomed = display_size(texture.size, canvas, preview.is_fit(), preview.zoom());
                (pointer, zoomed)
            });
            let area = egui::ScrollArea::both()
                .id_salt("image-preview-scroll")
                .auto_shrink([false, false])
                // egui drags only on touch screens by default.
                .scroll_source(egui::scroll_area::ScrollSource {
                    drag: egui::scroll_area::DragScroll::Always,
                    ..Default::default()
                })
                .on_hover_cursor(egui::CursorIcon::Grab)
                .on_drag_cursor(egui::CursorIcon::Grabbing);
            // A zoom or double click last frame keeps its point in place.
            let area = match crate::ui::widgets::take_scroll_offset(ui.ctx(), scroll_id) {
                Some(anchored) => area.scroll_offset(anchored),
                None => area,
            };
            let output = area.show(ui, |ui| {
                ui.allocate_ui_with_layout(
                    canvas.max(size),
                    Layout::centered_and_justified(egui::Direction::TopDown),
                    |ui| {
                        let (allocated, image_response) =
                            ui.allocate_exact_size(size, egui::Sense::click());
                        image_response.widget_info(|| egui::WidgetInfo::new(egui::Role::Image));
                        let photo_rect =
                            snap_preview_rect(allocated, preview, ui.ctx().pixels_per_point());
                        if ui.is_rect_visible(photo_rect) {
                            ui.painter().image(
                                texture.id,
                                photo_rect,
                                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                egui::Color32::WHITE,
                            );
                        }
                        // The same three actions the header offers, on the
                        // picture itself: copy it, save it, or hand it to
                        // another app.
                        let copy_label = if animation {
                            crate::i18n::gettext(app.locale, "Copy GIF")
                        } else {
                            crate::i18n::gettext(app.locale, "Copy image")
                        };
                        let save_label = crate::i18n::gettext(app.locale, "Save as…");
                        let open_label = crate::i18n::gettext(app.locale, "Open in another app");
                        fastframe_ui::Menu::new().min_width(180.0).show_context(
                            &image_response,
                            |ui| {
                                if crate::ui::menu::item(ui, Some(Icon::Copy), &copy_label) {
                                    app.actions.push(if animation {
                                        Action::CopyFile(path.to_owned())
                                    } else {
                                        Action::CopyImage(path.to_owned())
                                    });
                                }
                                if crate::ui::menu::item(ui, Some(Icon::Download), &save_label) {
                                    app.actions.push(Action::SaveAttachmentAs {
                                        path: path.to_owned(),
                                        name: save_name(path, false, sent, "image.png"),
                                    });
                                }
                                if crate::ui::menu::item(ui, Some(Icon::ExternalLink), &open_label)
                                {
                                    app.actions.push(Action::OpenFile(path.to_owned()));
                                }
                            },
                        );
                        (
                            photo_rect,
                            image_response
                                .interact_pointer_pos()
                                .filter(|_| image_response.double_clicked()),
                        )
                    },
                )
                .inner
            });
            let (picture, double_clicked) = output.inner;
            // Handed to the next frame's scroll area, which lays out the
            // zoomed size with the pointed-at pixel still under the pointer.
            if let Some((pointer, zoomed)) = zoom {
                let anchored = crate::image_preview::anchored_offset(
                    canvas,
                    size,
                    zoomed,
                    output.state.clamped_offset(),
                    pointer,
                    pointer,
                );
                crate::ui::widgets::scroll_offset_later(ui.ctx(), scroll_id, anchored);
            }
            // A double click switches between fitting the window and the
            // original size. The original size opens with the clicked point in
            // the middle: the offset is stored for the next frame, which lays
            // out the new size.
            if let Some(pos) = double_clicked {
                if preview.is_fit() {
                    let anchored = crate::image_preview::anchored_offset(
                        canvas,
                        size,
                        texture.size,
                        output.state.clamped_offset(),
                        pos - stage.min,
                        canvas / 2.0,
                    );
                    crate::ui::widgets::scroll_offset_later(ui.ctx(), scroll_id, anchored);
                    preview.actual_size();
                } else {
                    preview.fit();
                }
            }
            // The part of the picture the scroll area leaves on screen, and the
            // field around it that is not a scroll bar.
            let overflows = [
                output.content_size.x > output.inner_rect.width(),
                output.content_size.y > output.inner_rect.height(),
            ];
            let field = without_scroll_bars(stage, overflows, &ui.spacing().scroll);
            StillDraw {
                drawn: Some((picture.intersect(output.inner_rect), field)),
                ready: true,
            }
        }
        Ok(egui::load::TexturePoll::Pending { .. }) => {
            let declared = declared_dimensions(app, chat, message, preview.card());
            let drawn = paint_loading_placeholder(
                ui, preview, path, thumbnail, declared, chat, message, stage, &palette,
            )
            .map(|rect| {
                let visible = rect.intersect(stage);
                // Claim clicks on the visible loading photo so they do not
                // fall through to the modal backdrop and close the viewer.
                ui.interact(
                    visible,
                    egui::Id::unique("image-preview-placeholder"),
                    Sense::CLICK,
                );
                (visible, stage)
            });
            StillDraw {
                drawn,
                ready: false,
            }
        }
        Err(_) => {
            preview.clear_held_photo();
            let path = path.to_owned();
            ui.allocate_ui_with_layout(
                canvas,
                Layout::centered_and_justified(egui::Direction::TopDown),
                |ui| {
                    crate::bidi::label(
                        ui,
                        crate::i18n::gettext(
                            app.locale,
                            "This image could not be displayed in ZapFast.",
                        ),
                    );
                    let open = crate::i18n::gettext(app.locale, "Open externally");
                    if ui
                        .button(crate::bidi::atom(&*open))
                        .bidi_name(&open)
                        .clicked()
                    {
                        app.actions.push(Action::OpenFile(path.clone()));
                    }
                },
            );
            StillDraw {
                drawn: None,
                ready: false,
            }
        }
    }
}

/// An item whose attachment has not been downloaded: its own thumbnail, the
/// clip or picture it is, and the button that fetches it. Nothing here stands
/// in for another file.
#[allow(clippy::too_many_arguments)]
fn pending(
    app: &App,
    ui: &mut egui::Ui,
    thumbnail: Option<&[u8]>,
    video: bool,
    message: &str,
    chat: &str,
    stage: Rect,
    state: &crate::model::MediaState,
    actions: &mut Vec<Action>,
) {
    let palette = app.palette;
    let disc = Rect::from_center_size(stage.center(), Vec2::splat(220.0));
    if let Some(bytes) = thumbnail {
        egui::Image::new(thumbnail_uri(ui.ctx(), chat, message, bytes))
            .fit_to_exact_size(disc.size())
            .corner_radius(8.0)
            .paint_at(ui, disc);
    } else {
        theme::paint_icon(
            ui,
            if video { Icon::Video } else { Icon::Image },
            disc,
            48.0,
            palette.secondary,
        );
    }
    // A download that is running says so, and one that failed shows the
    // worker's own message, the way the chat bubble does: a button that
    // looks dead is what the review asked to avoid.
    if matches!(state, crate::model::MediaState::Downloading) {
        theme::paint_spinner(ui, disc, 28.0, palette.text);
        return;
    }
    let button = Rect::from_center_size(
        pos2(stage.center().x, disc.bottom() + 34.0),
        vec2(160.0, 32.0),
    );
    if let crate::model::MediaState::Failed(error) = state {
        ui.painter().bidi_text(
            pos2(stage.center().x, disc.bottom() + 12.0),
            egui::Align2::CENTER_CENTER,
            error,
            theme::regular(12.5),
            palette.danger,
        );
    }
    let response = ui
        .interact(
            button,
            egui::Id::unique("viewer-pending-download"),
            Sense::click(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    ui.painter().rect_filled(button, 6.0, palette.surface_hover);
    ui.painter().bidi_text(
        button.center(),
        egui::Align2::CENTER_CENTER,
        crate::i18n::gettext(app.locale, "Download"),
        theme::regular(13.5),
        palette.text,
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Button,
            ui.is_enabled(),
            crate::i18n::gettext(app.locale, "Download").as_ref(),
        )
    });
    theme::reveal_focus(&response);
    if response.clicked() {
        actions.push(Action::Download {
            // Asked for in the viewer.
            manual: true,
            card: None,
            chat: chat.to_owned(),
            message: message.to_owned(),
        });
    }
}

/// A video plays in place, through the same player the chat bubble uses, so it
/// carries sound and its position is the one the player reports.
#[allow(clippy::too_many_arguments)]
fn video(
    app: &mut App,
    ui: &mut egui::Ui,
    path: Option<&Path>,
    thumbnail: Option<&[u8]>,
    stage: Rect,
    chat: &str,
    message: &str,
    actions: &mut Vec<Action>,
) -> Option<Rect> {
    let palette = app.palette;
    // A clip keeps its own shape: the decoded frame knows it, and 16:9 is only
    // what an undecoded poster falls back to.
    let status = app.video.status(message);
    let aspect = status
        .as_ref()
        .and_then(|status| status.frame.as_ref())
        .map(|frame| frame.resolution())
        .filter(|size| size[0] > 0 && size[1] > 0)
        .map_or_else(
            || vec2(16.0, 9.0),
            |size| vec2(size[0] as f32, size[1] as f32),
        );
    let size = fit(aspect, stage.size());
    let media = Rect::from_center_size(stage.center(), size);
    // The player pauses a clip it has not been told about for 1.5 s, so the
    // viewer has to say it is still on screen, as the chat renderer does.
    app.video.saw(message);
    match status.as_ref().and_then(|status| status.frame.clone()) {
        Some(frame) => {
            ui.painter().image(
                frame.id(),
                media,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                egui::Color32::WHITE,
            );
        }
        None => {
            ui.painter().rect_filled(media, 8.0, palette.shadow);
            if let Some(bytes) = thumbnail {
                egui::Image::new(thumbnail_uri(ui.ctx(), chat, message, bytes))
                    .fit_to_exact_size(media.size())
                    .corner_radius(8.0)
                    .paint_at(ui, media);
            }
        }
    }
    // Clicking the frame plays or pauses, as in the bubble. A clip that is not
    // here yet is offered for download instead.
    let response = ui
        .interact(media, egui::Id::unique("viewer-video"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let downloading = path.is_none()
        && matches!(
            app.viewer_media_state.get(message),
            Some(crate::model::MediaState::Downloading)
        );
    let failed = match (path, app.viewer_media_state.get(message)) {
        (None, Some(crate::model::MediaState::Failed(error))) => Some(error.as_str()),
        _ => None,
    };
    let label = if path.is_some() {
        crate::i18n::gettext(app.locale, "Play or pause the video")
    } else {
        crate::i18n::gettext(app.locale, "Download")
    };
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label.as_ref())
    });
    theme::reveal_focus(&response);
    if response.clicked() && !downloading {
        match path {
            Some(path) => actions.push(Action::PlayVideo {
                message: message.to_owned(),
                path: path.to_owned(),
            }),
            None => actions.push(Action::Download {
                // Asked for in the viewer.
                manual: true,
                card: None,
                chat: chat.to_owned(),
                message: message.to_owned(),
            }),
        }
    }
    // A double click puts a video back in its message, as it did when it
    // covered the window on its own.
    if response.double_clicked() && path.is_some() {
        actions.push(Action::CloseImagePreview);
    }
    if let (Some(status), Some(path)) = (status.as_ref(), path) {
        // Loaded in the player: the bubble's own controls, along the bottom of
        // the frame (play, the time, the seek bar, the sound, and back to the
        // message), inside the frame, since the body is clipped to the stage.
        if status.frame.is_none() {
            let disc = Rect::from_center_size(media.center(), Vec2::splat(64.0));
            theme::paint_spinner(ui, disc, 28.0, palette.text);
        }
        super::conversation::video_controls(
            ui,
            &super::conversation::VideoControls {
                player: &app.video,
                locale: app.locale,
                accent: palette.accent,
                expanded: true,
                window: true,
            },
            message,
            path,
            media,
            status,
            actions,
        );
    } else if downloading {
        let disc = Rect::from_center_size(media.center(), Vec2::splat(64.0));
        ui.painter()
            .circle_filled(disc.center(), 32.0, palette.shadow);
        theme::paint_spinner(ui, disc, 28.0, palette.text);
    } else {
        let disc = Rect::from_center_size(media.center(), Vec2::splat(64.0));
        ui.painter()
            .circle_filled(disc.center(), 32.0, palette.shadow);
        // A control painted over a picture, so it stays light on its own scrim
        // in either theme, exactly as the bubble paints the same button.
        theme::paint_icon(ui, Icon::Play, disc, 28.0, palette.text);
        if let Some(error) = failed {
            // Inside the frame. A wide window makes the 16:9 rectangle as
            // tall as the stage, and the body is clipped to the stage, so a
            // line below the frame is never seen.
            ui.painter().bidi_text(
                pos2(media.center().x, media.bottom() - 18.0),
                egui::Align2::CENTER_CENTER,
                error,
                theme::regular(12.5),
                palette.danger,
            );
        }
    }
    Some(media)
}

/// The album along the bottom: a thumbnail per item, the current one ringed.
#[allow(clippy::too_many_arguments)]
fn strip_bar(
    app: &App,
    ui: &mut egui::Ui,
    album: &[MediaItem],
    chat: &str,
    current: (&str, Option<usize>),
    rect: Rect,
    actions: &mut Vec<Action>,
) {
    let palette = app.palette;
    let is_current = |item: &MediaItem| (item.id.as_str(), item.card) == current;
    ui.painter().rect_filled(rect, 0.0, palette.shadow);
    let inner = rect.shrink2(vec2(STRIP_PAD, STRIP_PAD));
    // Only the room the row cannot fill becomes padding. Adding half the width
    // on each side whatever the row needs made the content wider than the
    // strip, so the bar showed even for three items.
    let row = album.len() as f32 * THUMB + album.len().saturating_sub(1) as f32 * STRIP_GAP;
    let pad = ((inner.width() - row) * 0.5).max(0.0);
    // The strip is centred on the current item once, when the viewer moves to
    // another one. Asking for it every frame fights the wheel and the bar: egui
    // pulls the strip back to the current thumbnail as soon as the user scrolls
    // it by hand, so the album could never be browsed with the mouse.
    // The key carries the chat as well as the message: ids are scoped to a
    // chat, so the same id in another chat is another item and has to be
    // centred on its own.
    let centred = egui::Id::unique("viewer-strip-centred");
    let last: Option<(String, String, Option<usize>)> =
        ui.ctx().data(|data| data.get_temp(centred));
    let key = (chat.to_owned(), current.0.to_owned(), current.1);
    let moved = last.as_ref() != Some(&key);
    if moved {
        ui.ctx().data_mut(|data| data.insert_temp(centred, key));
    }
    let mut child = ui.new_child(UiBuilder::new().max_rect(inner));
    // The app style floats scrollbars over content. This strip needs the bar
    // under the thumbs, with a handle that is not the same colour as its rail.
    {
        let scroll = &mut child.spacing_mut().scroll;
        scroll.floating = false;
        scroll.bar_width = 6.0;
        scroll.bar_inner_margin = 3.0;
        scroll.bar_outer_margin = 2.0;
        scroll.foreground_color = true;
    }
    egui::ScrollArea::horizontal()
        .id_salt("viewer-strip")
        .auto_shrink([false, false])
        .show(&mut child, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.set_min_height(THUMB);
                ui.add_space(pad);
                for (index, item) in album.iter().enumerate() {
                    if index > 0 {
                        ui.add_space(STRIP_GAP);
                    }
                    let (thumb_rect, response) =
                        ui.allocate_exact_size(Vec2::splat(THUMB), Sense::click());
                    if moved && is_current(item) {
                        // Keep the picture being looked at in the middle of the
                        // strip as the album is stepped through.
                        ui.scroll_to_rect_animation(
                            thumb_rect,
                            Some(egui::Align::Center),
                            egui::style::ScrollAnimation::none(),
                        );
                    }
                    if ui.is_rect_visible(thumb_rect) {
                        thumb(ui, &palette, chat, item, thumb_rect, is_current(item));
                    }
                    // Custom-painted and clickable, so it needs the same focus
                    // reveal and label every other custom control registers.
                    // The kind is looked up on its own so both literals stay
                    // direct arguments of `gettext` and the extractor emits
                    // them; picking between them inside the call hides both.
                    let kind = if item.animation {
                        "GIF".into()
                    } else if item.video {
                        crate::i18n::gettext(app.locale, "Video")
                    } else {
                        crate::i18n::gettext(app.locale, "Photo")
                    };
                    let label = format!("{} {}", kind, index + 1);
                    response.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::Role::Button,
                            ui.is_enabled(),
                            is_current(item),
                            &label,
                        )
                    });
                    theme::reveal_focus(&response);
                    if response
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        actions.push(Action::ViewImage {
                            message: item.id.clone(),
                            card: item.card,
                        });
                    }
                }
                ui.add_space(pad);
            });
        });
}

/// Where a strip tile's picture comes from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tile {
    /// The thumbnail the archive stored with the message: already the 56 px the
    /// strip wants.
    Stored,
    /// A small poster generated from the downloaded file off the UI thread.
    Downloaded,
    /// The message's kind icon while neither a stored preview nor a file is available.
    Icon,
}

fn tile_of(item: &MediaItem) -> Tile {
    if item.thumbnail.is_some() {
        Tile::Stored
    } else if item.path.is_some() {
        Tile::Downloaded
    } else {
        Tile::Icon
    }
}

#[cfg(test)]
mod title_tests {
    use super::viewer_title;

    #[test]
    fn a_group_names_the_sender_before_its_own_name() {
        assert_eq!(
            viewer_title("Studio".into(), Some("Ada"), true),
            "Ada · Studio"
        );
    }

    #[test]
    fn a_one_to_one_chat_keeps_its_own_name() {
        assert_eq!(viewer_title("Ada".into(), Some("Ada"), false), "Ada");
    }

    #[test]
    fn an_unknown_sender_keeps_the_chat_name() {
        assert_eq!(viewer_title("Studio".into(), None, true), "Studio");
        assert_eq!(viewer_title("Studio".into(), Some(""), true), "Studio");
    }
}

#[cfg(test)]
mod tile_tests {
    use super::*;
    use crate::model::MediaItem;
    use std::path::PathBuf;

    #[test]
    fn strip_thumbnails_crop_the_longer_side_without_stretching() {
        for (width, height, uv) in [
            (
                120,
                40,
                Rect::from_min_max(pos2(1.0 / 3.0, 0.0), pos2(2.0 / 3.0, 1.0)),
            ),
            (
                40,
                120,
                Rect::from_min_max(pos2(0.0, 1.0 / 3.0), pos2(1.0, 2.0 / 3.0)),
            ),
            (
                400,
                40,
                Rect::from_min_max(pos2(0.45, 0.0), pos2(0.55, 1.0)),
            ),
            (
                40,
                400,
                Rect::from_min_max(pos2(0.0, 0.45), pos2(1.0, 0.55)),
            ),
            (40, 40, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))),
        ] {
            for video in [false, true] {
                let ctx = egui::Context::default();
                egui_extras::install_image_loaders(&ctx);
                let mut png = std::io::Cursor::new(Vec::new());
                image::RgbImage::from_pixel(width, height, image::Rgb([60, 120, 180]))
                    .write_to(&mut png, image::ImageFormat::Png)
                    .unwrap();
                let item = MediaItem {
                    card: None,
                    id: "crop-fixture".into(),
                    timestamp: 0,
                    video,
                    animation: false,
                    path: None,
                    thumbnail: Some(png.into_inner()),
                    sender: String::new(),
                    sender_name: None,
                };
                let rect = Rect::from_min_size(pos2(16.0, 16.0), Vec2::splat(THUMB));
                let uri =
                    thumbnail_uri(&ctx, "fixture", &item.id, item.thumbnail.as_ref().unwrap());
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
                loop {
                    match egui::Image::new(uri.clone())
                        .load_for_size(&ctx, rect.size())
                        .unwrap()
                    {
                        egui::load::TexturePoll::Ready { texture } => {
                            assert_eq!(texture.size, vec2(width as f32, height as f32));
                            break;
                        }
                        egui::load::TexturePoll::Pending { .. } => {
                            assert!(
                                std::time::Instant::now() < deadline,
                                "thumbnail did not load"
                            );
                            std::thread::sleep(std::time::Duration::from_millis(1));
                        }
                    }
                }
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            egui::Pos2::ZERO,
                            Vec2::splat(200.0),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        thumb(
                            ui,
                            &crate::theme::Palette::dark(),
                            "fixture",
                            &item,
                            rect,
                            false,
                        );
                    },
                );
                output.textures_delta.clear();
                let painted = output
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::Shape::Rect(shape) if shape.brush.is_some() => Some(shape),
                        _ => None,
                    })
                    .expect("the stored thumbnail is painted");
                assert_eq!(painted.rect, rect);
                assert_eq!(painted.corner_radius, CornerRadius::same(6));
                let crop = painted.brush.as_ref().unwrap().uv;
                assert!(
                    (crop.min - uv.min).length() < 0.00001,
                    "{width}x{height}: {crop:?}"
                );
                assert!(
                    (crop.max - uv.max).length() < 0.00001,
                    "{width}x{height}: {crop:?}"
                );
            }
        }
    }

    /// Exercise the generated tile's actual painted mesh, for both source orientations.
    #[test]
    fn downloaded_thumbnail_paint_preserves_aspect_ratio() {
        let dir = tempfile::tempdir().unwrap();
        for (width, height, expected) in [(160, 80, vec2(56.0, 28.0)), (80, 160, vec2(28.0, 56.0))]
        {
            let path = dir.path().join(format!("{width}x{height}.png"));
            image::RgbImage::from_pixel(width, height, image::Rgb([80, 120, 180]))
                .save(&path)
                .unwrap();
            let item = MediaItem {
                id: "test".into(),
                card: None,
                timestamp: 0,
                video: false,
                animation: false,
                path: Some(path.clone()),
                thumbnail: None,
                sender: String::new(),
                sender_name: None,
            };
            let ctx = egui::Context::default();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                let mut texture = None;
                let rect = Rect::from_min_size(pos2(20.0, 20.0), Vec2::splat(THUMB));
                let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    if let crate::animation::Frame::Ready(ready) =
                        crate::animation::frame(ui, &path, rect, false)
                    {
                        texture = Some(ready.id());
                    }
                    thumb(
                        ui,
                        &crate::theme::Palette::dark(),
                        "chat",
                        &item,
                        rect,
                        false,
                    );
                });
                if let Some(texture) = texture {
                    let painted = output
                        .shapes
                        .iter()
                        .find(|shape| shape.shape.texture_id() == texture)
                        .expect("the generated thumbnail is painted")
                        .shape
                        .visual_bounding_rect();
                    assert!(
                        (painted.width() - expected.x).abs() < 0.1
                            && (painted.height() - expected.y).abs() < 0.1,
                        "{painted:?}"
                    );
                    assert_eq!(painted.center(), rect.center());
                    output.textures_delta.clear();
                    break;
                }
                output.textures_delta.clear();
                assert!(
                    std::time::Instant::now() < deadline,
                    "poster did not arrive"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
    }

    /// Missing stored previews use downloaded photos and videos before falling back to icons.
    #[test]
    fn a_tile_prefers_the_stored_thumbnail_then_the_downloaded_file() {
        let stored = MediaItem {
            card: None,
            id: "m1".into(),
            timestamp: 0,
            video: false,
            animation: false,
            path: Some(PathBuf::from("/photos/a.jpg")),
            thumbnail: Some(vec![1, 2, 3]),
            sender: String::new(),
            sender_name: None,
        };
        assert_eq!(tile_of(&stored), Tile::Stored);
        let file_only = MediaItem {
            thumbnail: None,
            ..stored.clone()
        };
        assert_eq!(tile_of(&file_only), Tile::Downloaded);
        let clip = MediaItem {
            video: true,
            ..file_only
        };
        assert_eq!(tile_of(&clip), Tile::Downloaded);
        let missing = MediaItem { path: None, ..clip };
        assert_eq!(tile_of(&missing), Tile::Icon);
    }
}

fn thumb(
    ui: &egui::Ui,
    palette: &crate::theme::Palette,
    chat: &str,
    item: &MediaItem,
    rect: Rect,
    current: bool,
) {
    ui.painter().rect_filled(rect, 6.0, palette.surface_hover);
    let generated = if tile_of(item) == Tile::Downloaded {
        item.path.as_deref().and_then(
            |path| match crate::animation::frame(ui, path, rect, false) {
                crate::animation::Frame::Ready(texture) => Some(texture),
                _ => None,
            },
        )
    } else {
        None
    };
    match (tile_of(item), item.thumbnail.as_deref(), generated.as_ref()) {
        // A message id is only unique inside its chat, and the image cache
        // keeps the first bytes for a URI, so the chat has to be part of it.
        (Tile::Stored, Some(bytes), _) => {
            // A carousel's cards share their message's id, and each has its
            // own preview, so the card is part of the key too.
            let key = match item.card {
                Some(card) => super::conversation::carousel_thumbnail_key(&item.id, card),
                None => item.id.clone(),
            };
            let image = egui::Image::new(thumbnail_uri(ui.ctx(), chat, &key, bytes));
            if let Ok(egui::load::TexturePoll::Ready { texture }) =
                image.load_for_size(ui.ctx(), rect.size())
            {
                // Match the info panel's square thumbnails: crop the longer
                // side instead of stretching the whole picture into the tile.
                let size = texture.size.max(Vec2::splat(1.0));
                let uv = Vec2::splat(size.min_elem()) / size;
                image
                    .uv(Rect::from_center_size(pos2(0.5, 0.5), uv))
                    .corner_radius(6.0)
                    .paint_at(ui, rect);
            }
        }
        (_, _, Some(texture)) => {
            let fitted = fit_within(texture.resolution_vec2(), rect);
            egui::Image::from_texture(texture)
                .corner_radius(6.0)
                .paint_at(ui, fitted);
        }
        _ => {
            theme::paint_icon(
                ui,
                if item.video { Icon::Video } else { Icon::Image },
                rect,
                22.0,
                palette.secondary,
            );
        }
    }
    if item.video {
        let disc = Rect::from_center_size(rect.center(), Vec2::splat(18.0));
        ui.painter()
            .circle_filled(disc.center(), 9.0, palette.shadow);
        // Over the thumbnail, so it stays light in either theme.
        theme::paint_icon(ui, Icon::Play, disc, 12.0, palette.text);
    }
    if current {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(6),
            Stroke::new(2.0, palette.accent),
            egui::StrokeKind::Inside,
        );
    }
}

/// Previous and next buttons stay at the viewer stage edges while the pointer
/// is over the stage. Over a clip the arrow keys seek, so its tooltips name no key.
fn navigation_overlay(
    ui: &mut egui::Ui,
    area: Rect,
    palette: &theme::Palette,
    locale: crate::i18n::Locale,
    clip: bool,
    actions: &mut Vec<Action>,
) {
    const DIAMETER: f32 = 40.0;
    const INSET: f32 = 12.0;
    let band = area;
    if band.height() < DIAMETER || band.width() < 2.0 * DIAMETER {
        return;
    }
    if ui.input(|input| input.pointer.hover_pos()).is_none() || !ui.rect_contains_pointer(band) {
        return;
    }
    let inset = INSET.min((band.width() - 2.0 * DIAMETER) / 2.0);
    let (previous, next) = if clip {
        ("Previous", "Next")
    } else {
        ("Previous (Left arrow)", "Next (Right arrow)")
    };
    for (right, icon, hint, step) in [
        (false, Icon::ChevronLeft, previous, -1i8),
        (true, Icon::ChevronRight, next, 1i8),
    ] {
        let x = if right {
            band.right() - inset - DIAMETER / 2.0
        } else {
            band.left() + inset + DIAMETER / 2.0
        };
        let rect = Rect::from_center_size(pos2(x, band.center().y), Vec2::splat(DIAMETER));
        ui.scope_builder(
            UiBuilder::new()
                .id_salt(("image-preview-navigation", right))
                .max_rect(rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                if theme::circle_button(
                    ui,
                    icon,
                    DIAMETER,
                    palette.overlay.gamma_multiply(0.85),
                    palette.surface_hover,
                    palette.text,
                    crate::i18n::gettext(locale, hint).as_ref(),
                )
                .clicked()
                {
                    actions.push(Action::ViewerStep(step));
                }
            },
        );
    }
}

/// Height kept below a sticker for its favorite button and the card margins.
const STICKER_BUTTON_ROOM: f32 = 110.0;
/// Height kept for each line naming the sticker's pack or publisher, the gap
/// after them included.
const STICKER_LINE_ROOM: f32 = 26.0;
/// The smallest side a sticker is shrunk to on a short window.
const STICKER_MIN_SIDE: f32 = 64.0;
/// Space between the pack's lines and the favorite button.
const STICKER_LABEL_GAP: f32 = 12.0;
/// A sticker's side in the viewer, as in WhatsApp's: a card, not the window.
/// Animated frames are decoded at most 320 pixels wide, so this stays sharp.
const STICKER_VIEW_SIDE: f32 = 300.0;

/// Shows a sticker on a square card over the chat. A click on the sticker,
/// the backdrop, or Escape closes it.
pub fn show_sticker(app: &mut App, ctx: &egui::Context) {
    let Some(preview) = app.sticker_view.clone() else {
        return;
    };
    let palette = app.palette;
    let favorite = preview.favorite(&app.stickers_saved).cloned();
    // The pack's name and publisher, as WhatsApp shows them under a sticker.
    let mut labels: Vec<_> = [
        preview
            .pack_name()
            .map(|text| (text, theme::medium(14.5), palette.text)),
        preview
            .publisher()
            .map(|text| (text, theme::regular(13.0), palette.secondary)),
    ]
    .into_iter()
    .flatten()
    .collect();
    let viewport = ctx.content_rect().size();
    // The publisher goes first, then the name, before the button would leave
    // a very short window.
    labels.truncate(sticker_lines(viewport, labels.len()));
    let side = sticker_side(viewport, labels.len());
    let card = Frame::new()
        .fill(palette.overlay)
        .stroke(Stroke::new(1.0, palette.outline))
        .corner_radius(CornerRadius::same(theme::RADIUS + 4))
        .inner_margin(Margin::same(20))
        .shadow(palette.modal_shadow());
    let response = egui::Modal::new(sticker_modal_id())
        .frame(card)
        .backdrop_color(palette.shadow)
        .show(ctx, |ui| {
            ui.set_width(side);
            ui.vertical_centered(|ui| {
                // A click on the sticker closes the card, as Escape does. It
                // only takes clicks: focusable, it would be a nameless first
                // stop, before the favorite button.
                let (rect, response) =
                    ui.allocate_exact_size(Vec2::splat(side), egui::Sense::CLICK);
                if let Some(message) = &preview.sound {
                    super::conversation::sound_in_step(
                        ui.ctx(),
                        sticker_modal_id().with("sound-step"),
                        preview.path(),
                        app.player.status(message).state,
                    );
                }
                paint_sticker(ui, &preview, rect, &palette);
                if let Some(message) = &preview.sound {
                    sticker_sound_badge(ui, app, message, rect);
                }
                if response
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    app.actions.push(Action::CloseStickerPreview);
                }
                ui.add_space(16.0);
                for (text, font, color) in &labels {
                    let line = crate::ui::widgets::line(ui, text, font.clone(), *color, side, 1);
                    let (_, rect) = ui.allocate_space(line.size());
                    line.paint(ui, rect.min, *color);
                }
                if !labels.is_empty() {
                    ui.add_space(STICKER_LABEL_GAP);
                }
                // Favorites sync still assumes WebP media. Never advertise
                // it for native .was stickers until that protocol path exists.
                if preview
                    .path()
                    .extension()
                    .is_some_and(|extension| extension == "was")
                {
                    return;
                }
                let (icon, label, action) = match favorite {
                    Some(saved) => (
                        Icon::StarOff,
                        "Remove from favorites",
                        Action::ForgetSticker(saved),
                    ),
                    None => (
                        Icon::Star,
                        "Add to favorites",
                        Action::SaveSticker(preview.path().to_owned()),
                    ),
                };
                let label = crate::i18n::gettext(app.locale, label);
                let button = theme::soft_button(ui, &palette, Some(icon), &label, false);
                ui.ctx()
                    .data_mut(|data| data.insert_temp(sticker_favorite_id(), button.rect));
                if button.clicked() {
                    app.actions.push(action);
                }
            });
        });
    if response.should_close() {
        app.actions.push(Action::CloseStickerPreview);
    }
}

/// The speaker over an audio sticker's large view, as on its bubble.
fn sticker_sound_badge(ui: &mut egui::Ui, app: &mut App, message: &str, rect: egui::Rect) {
    let Some(chat) = app.open_chat.clone() else {
        return;
    };
    let Some(audio) = app
        .conversations
        .get(&chat)
        .and_then(|conversation| conversation.message(message))
        .and_then(|row| row.content.sticker_audio())
    else {
        return;
    };
    let state = app.player.status(message).state;
    let id = sticker_modal_id().with("sound");
    let badge = super::conversation::sound_badge(ui, id, rect, state, audio, app.locale);
    if badge.clicked() {
        let action = super::conversation::sound_action(&chat, message, audio, state);
        app.actions.push(action);
    }
}

/// The sticker view's `Modal`, the layer it is drawn on.
pub(crate) fn sticker_modal_id() -> egui::Id {
    egui::Id::unique("sticker-preview")
}

/// Where the sticker preview's favorite button was drawn, for tests.
pub fn sticker_favorite_id() -> egui::Id {
    egui::Id::unique("sticker-preview-favorite")
}

/// Side of the square a sticker is shown in, shrunk only when the window
/// cannot fit the card.
fn sticker_side(viewport: Vec2, lines: usize) -> f32 {
    let room = STICKER_BUTTON_ROOM + lines as f32 * STICKER_LINE_ROOM;
    ((viewport.y - room).min(viewport.x - 48.0)).clamp(STICKER_MIN_SIDE, STICKER_VIEW_SIDE)
}

/// How many of `wanted` lines naming the pack fit above the favorite button
/// while the sticker keeps its smallest side. A small window at a large
/// interface zoom leaves too little height for all of them, and the card
/// cannot scroll, so lines go rather than the button.
fn sticker_lines(viewport: Vec2, wanted: usize) -> usize {
    (0..=wanted)
        .rev()
        .find(|&lines| {
            viewport.y >= STICKER_MIN_SIDE + STICKER_BUTTON_ROOM + lines as f32 * STICKER_LINE_ROOM
        })
        .unwrap_or(0)
}

fn paint_sticker(
    ui: &mut egui::Ui,
    preview: &crate::image_preview::StickerPreview,
    rect: Rect,
    palette: &crate::theme::Palette,
) {
    let full = Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0));
    let loaded = if preview.animated() {
        match crate::animation::frame(ui, preview.path(), rect, true) {
            crate::animation::Frame::Ready(texture) => {
                ui.painter().image(
                    texture.id(),
                    fit_within(texture.resolution_vec2(), rect),
                    full,
                    egui::Color32::WHITE,
                );
                Some(true)
            }
            crate::animation::Frame::Pending => None,
            crate::animation::Frame::Unavailable => Some(false),
        }
    } else {
        let image = crate::ui::widgets::file_image(ui, preview.path());
        match image.load_for_size(ui.ctx(), rect.size()) {
            Ok(egui::load::TexturePoll::Ready { texture }) => {
                image.paint_at(ui, fit_within(texture.size, rect));
                Some(true)
            }
            Ok(egui::load::TexturePoll::Pending { .. }) => None,
            Err(_) => Some(false),
        }
    };
    match loaded {
        Some(true) => {}
        Some(false) => theme::paint_icon(ui, Icon::Sticker, rect, 64.0, palette.secondary),
        None => theme::paint_spinner(ui, rect, 28.0, palette.accent),
    }
}

/// Fit a poster or sticker into its available rectangle without changing its aspect ratio.
fn fit_within(size: Vec2, rect: Rect) -> Rect {
    if size.x <= 0.0 || size.y <= 0.0 {
        return rect;
    }
    let scale = (rect.width() / size.x).min(rect.height() / size.y);
    Rect::from_center_size(rect.center(), size * scale)
}

/// Zoom factor the wheel or a pinch asks for over the preview area, with the
/// anchor point relative to the picture area. Each wheel notch is one header
/// zoom step. A plain mouse wheel zooms instead of scrolling, so its delta is
/// taken from the scroll area. Windows and X11 report touchpads as wheel
/// lines, so two fingers zoom there; only scrolling reported in points
/// (macOS, Wayland) keeps moving the picture.
fn zoom_input(ui: &mut egui::Ui, area: Rect, trackpad: bool) -> Option<(f32, Vec2)> {
    let (touch, hover) = ui.input(|input| {
        (
            input.multi_touch().map(|touch| touch.center_pos),
            input.pointer.hover_pos(),
        )
    });
    let anchor = touch.or(hover)?;
    if !area.contains(anchor) || touch.is_none() && !ui.rect_contains_pointer(area) {
        return None;
    }
    let (zoom_speed, line_speed) = ui.ctx().options(|options| {
        let input = &options.input_options;
        (input.scroll_zoom_speed, input.line_scroll_speed)
    });
    let step = crate::image_preview::PreviewState::ZOOM_STEP;
    let factor = ui.input_mut(|input| {
        let pinch = input.multi_touch().is_some()
            || input
                .events
                .iter()
                .any(|event| matches!(event, egui::Event::Zoom(_)));
        let mut factor = input.zoom_delta();
        if !pinch {
            // Without a pinch the zoom came from Ctrl/Cmd+wheel (Windows
            // touchpad pinches included), to which egui applies its own curve,
            // exp(scroll_zoom_speed * points). It keeps the modifiers from the
            // start of the gesture, so this checks the source, not the keys.
            factor = factor.powf(step.ln() / (zoom_speed * line_speed));
        }
        // Shift and Alt turn the wheel sideways; Ctrl pressed during a plain
        // notch must not hand the rest of it to the scroll area.
        if !trackpad
            && !input.modifiers.shift
            && !input.modifiers.alt
            && input.smooth_scroll_delta.y != 0.0
        {
            factor *= step.powf(input.smooth_scroll_delta.y / line_speed);
            input.smooth_scroll_delta.y = 0.0;
        }
        factor
    });
    (factor != 1.0).then_some((factor, anchor - area.min))
}

/// Size the image is drawn at from the texture's intrinsic pixel dimensions:
/// fitted into the canvas, or scaled by the preview's zoom factor. Zoom is
/// applied here only. The size hint passed when loading does not change the
/// texture: egui decodes raster formats (all the preview accepts) once at full
/// resolution and reports the source size, whatever size is asked for.
fn display_size(original: Vec2, canvas: Vec2, fit: bool, zoom: f32) -> Vec2 {
    let (width, height) = if fit {
        crate::image_preview::fit_size(original.x, original.y, canvas.x, canvas.y)
    } else {
        crate::image_preview::zoomed_size(original.x, original.y, zoom)
    };
    vec2(width, height)
}

/// Scales `size` to fit inside `max`, keeping its aspect ratio.
fn fit(size: Vec2, max: Vec2) -> Vec2 {
    if size.x <= 0.0 || size.y <= 0.0 {
        return max;
    }
    let scale = (max.x / size.x).min(max.y / size.y);
    size * scale
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The viewer's Save as names a photo or clip by its kind and send time, as
    /// the message menu does, and keeps the file's own name only when it has
    /// no time to go by (#801).
    #[test]
    fn the_viewer_names_a_saved_copy_by_kind_and_send_time() {
        let _clock = crate::util::fixed_clock::set(crate::util::fixed_clock::Clock {
            now: 0,
            zone: jiff::tz::TimeZone::UTC,
            twelve_hour: false,
        });
        let sent = 1_786_046_869; // 2026-08-06 at 20.07.49 UTC
        let photo = Path::new("/cache/media/15550101234_s_whatsapp_net-AB1C23.jpg");
        assert_eq!(
            save_name(photo, false, Some(sent), "image.png"),
            "WhatsApp Image 2026-08-06 at 20.07.49.jpg"
        );
        let clip = Path::new("/cache/media/15550101234_s_whatsapp_net-AB1C23.mp4");
        assert_eq!(
            save_name(clip, true, Some(sent), "attachment"),
            "WhatsApp Video 2026-08-06 at 20.07.49.mp4"
        );
        assert_eq!(
            save_name(photo, false, None, "image.png"),
            "15550101234_s_whatsapp_net-AB1C23.jpg"
        );
        assert_eq!(
            save_name(Path::new("/"), false, None, "image.png"),
            "image.png"
        );
    }

    #[test]
    fn stickers_show_on_a_card_that_fits_small_windows() {
        assert_eq!(sticker_side(vec2(1180.0, 780.0), 0), STICKER_VIEW_SIDE);
        assert_eq!(sticker_side(vec2(1180.0, 780.0), 2), STICKER_VIEW_SIDE);
        assert_eq!(
            sticker_side(vec2(1180.0, 300.0), 0),
            300.0 - STICKER_BUTTON_ROOM
        );
        // The pack's name and publisher take their room from the sticker.
        assert_eq!(
            sticker_side(vec2(1180.0, 300.0), 2),
            300.0 - STICKER_BUTTON_ROOM - 2.0 * STICKER_LINE_ROOM
        );
        assert_eq!(sticker_side(vec2(10.0, 10.0), 2), 64.0);
        // A window too short for every line (the smallest window at a large
        // interface zoom) drops the publisher, then the name, so the card
        // never grows past what fitted without them.
        assert_eq!(sticker_lines(vec2(1180.0, 780.0), 2), 2);
        assert_eq!(sticker_lines(vec2(1180.0, 226.0), 2), 2);
        assert_eq!(sticker_lines(vec2(1180.0, 225.0), 2), 1);
        assert_eq!(sticker_lines(vec2(1180.0, 200.0), 2), 1);
        assert_eq!(sticker_lines(vec2(1180.0, 199.0), 2), 0);
        assert_eq!(sticker_lines(vec2(1180.0, 174.0), 1), 0);
        assert_eq!(sticker_lines(vec2(1180.0, 100.0), 2), 0);
        for height in [150.0, 174.0, 180.0, 200.0, 226.0, 300.0] {
            let viewport = vec2(1180.0, height);
            let lines = sticker_lines(viewport, 2);
            let card = sticker_side(viewport, lines)
                + STICKER_BUTTON_ROOM
                + lines as f32 * STICKER_LINE_ROOM;
            let without = sticker_side(viewport, 0) + STICKER_BUTTON_ROOM;
            assert!(card <= height.max(without), "{height}: {card}");
        }
        let square = Rect::from_min_size(egui::Pos2::ZERO, Vec2::splat(600.0));
        assert_eq!(fit_within(vec2(512.0, 512.0), square), square);
        assert_eq!(
            fit_within(vec2(512.0, 256.0), square),
            Rect::from_min_max(egui::pos2(0.0, 150.0), egui::pos2(600.0, 450.0))
        );
        assert_eq!(fit_within(Vec2::ZERO, square), square);
    }

    #[test]
    fn fitted_images_keep_aspect_ratio_inside_the_canvas() {
        assert_eq!(
            display_size(vec2(1600.0, 1200.0), vec2(800.0, 700.0), true, 1.0),
            vec2(800.0, 600.0)
        );
        assert_eq!(
            display_size(vec2(320.0, 240.0), vec2(800.0, 700.0), true, 1.0),
            vec2(320.0, 240.0)
        );
        assert_eq!(
            display_size(vec2(320.0, 240.0), vec2(800.0, 700.0), false, 2.0),
            vec2(640.0, 480.0)
        );
    }

    #[test]
    fn the_panes_fill_the_window_top_to_bottom() {
        let window = Rect::from_min_size(pos2(0.0, 0.0), vec2(1400.0, 900.0));
        let (header, stage, strip) = panes(window, true);
        assert_eq!(header.min, window.min, "the header starts at the top edge");
        assert_eq!(header.height(), HEADER);
        assert_eq!(strip.max, window.max, "the strip ends at the bottom edge");
        assert_eq!(strip.height(), STRIP);
        assert_eq!(stage.min.y, header.max.y, "no gap under the header");
        assert_eq!(stage.max.y, strip.min.y, "no gap over the strip");
        assert_eq!(stage.width(), window.width(), "the stage is full width");
        // Without an album the stage keeps the room the strip would have taken.
        let (_, stage, strip) = panes(window, false);
        assert!(strip.height() < f32::EPSILON);
        assert_eq!(stage.max.y, window.max.y);
    }

    #[test]
    fn a_video_frame_keeps_its_aspect_ratio_inside_the_stage() {
        assert_eq!(
            fit(vec2(1920.0, 1080.0), vec2(800.0, 600.0)),
            vec2(800.0, 450.0)
        );
        assert_eq!(fit(vec2(0.0, 0.0), vec2(800.0, 600.0)), vec2(800.0, 600.0));
    }

    /// The row of thumbnails never asks for more room than it has, so the strip
    /// keeps its bar for an album that overflows and not for one that fits.
    #[test]
    fn the_strip_pads_only_the_room_the_row_does_not_use() {
        let inner = Rect::from_min_size(pos2(0.0, 0.0), vec2(600.0, 70.0));
        let row = |count: usize| count as f32 * THUMB + count.saturating_sub(1) as f32 * STRIP_GAP;
        let pad = |count: usize| ((inner.width() - row(count)) * 0.5).max(0.0);
        // Three thumbnails fit, so the padding centres them and the content is
        // exactly the width of the strip.
        assert_eq!(row(3) + 2.0 * pad(3), inner.width());
        // More than the strip holds: no padding at all, and the bar appears
        // because the row is wider than the strip.
        assert_eq!(pad(40), 0.0);
        assert!(row(40) > inner.width());
    }

    /// A zoomed picture's scroll bars keep their clicks: the field stops
    /// short of the edge each overflowing axis draws its bar along.
    #[test]
    fn the_field_leaves_the_scroll_bars_their_clicks() {
        let stage = Rect::from_min_size(pos2(0.0, 56.0), vec2(800.0, 400.0));
        let style = egui::style::ScrollStyle::default();
        let bar = style.bar_width + style.bar_outer_margin;
        assert_eq!(without_scroll_bars(stage, [false, false], &style), stage);
        let tall = without_scroll_bars(stage, [false, true], &style);
        assert_eq!(tall.max, pos2(800.0 - bar, 456.0));
        let wide = without_scroll_bars(stage, [true, false], &style);
        assert_eq!(wide.max, pos2(800.0, 456.0 - bar));
        assert_eq!(tall.min, stage.min);
    }

    /// The parts of the stage the picture leaves uncovered are the viewer's:
    /// one click there closes it, and none of them covers the picture.
    #[test]
    fn the_field_beside_the_picture_takes_the_click_that_closes_it() {
        let stage = Rect::from_min_size(pos2(0.0, 56.0), vec2(800.0, 400.0));
        let picture = Rect::from_min_size(pos2(300.0, 156.0), vec2(200.0, 200.0));
        let panels = field_panels(stage, picture);
        for panel in panels {
            assert_eq!(
                panel.intersect(picture).area(),
                0.0,
                "{panel:?} covers the picture"
            );
            assert!(stage.contains_rect(panel), "{panel:?} leaves the stage");
        }
        let in_field = |pos: egui::Pos2| panels.iter().any(|panel| panel.contains(pos));
        assert!(in_field(pos2(100.0, 200.0)), "the margin beside it");
        assert!(!in_field(picture.center()), "the picture keeps its clicks");
        // A picture as big as the stage leaves no field at all.
        assert!(
            field_panels(stage, stage)
                .iter()
                .all(|panel| panel.area() == 0.0)
        );
    }

    #[test]
    fn still_uploads_viewer_texture_with_trilinear_mipmaps() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("photo.png");
        image::RgbImage::from_pixel(64, 48, image::Rgb([40, 120, 200]))
            .save(&path)
            .unwrap();

        let (mut app, _) = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        );
        let ctx = egui::Context::default();
        crate::bounded_image::install(&ctx);
        ctx.options_mut(|options| options.reduce_texture_memory = true);

        let stage = Rect::from_min_size(pos2(0.0, 56.0), vec2(600.0, 400.0));
        let mut preview = PreviewState::new(Some(path.clone()), "chat".into(), "m1".into());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut uploaded_options = Vec::new();
        let mut ready = false;
        loop {
            let mut actions = Vec::new();
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(600.0, 500.0))),
                    ..Default::default()
                },
                |ui| {
                    let result = still(
                        &mut app,
                        ui,
                        &mut preview,
                        Some(&path),
                        None,
                        false,
                        None,
                        "chat",
                        "m1",
                        stage,
                        &mut actions,
                    );
                    ready = result.ready;
                },
            );
            for deltas in output.textures_delta.set.values() {
                for delta in deltas {
                    uploaded_options.push(delta.options);
                }
            }
            output.textures_delta.clear();
            if ready {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "viewer photo did not finish uploading"
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }

        assert!(
            uploaded_options.contains(&VIEWER_TEXTURE_OPTIONS),
            "viewer texture must upload with trilinear mipmaps, saw {uploaded_options:?}"
        );
        assert_eq!(
            preview.held_photo(),
            Some(crate::util::image_uri(&path).as_str())
        );
    }

    #[test]
    fn viewer_loads_gifs_and_releases_its_animation_scope() {
        let root = tempfile::tempdir().unwrap();
        let (mut app, _) = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        );
        let ctx = egui::Context::default();
        crate::bounded_image::install(&ctx);
        app.window_focused = true;
        let stage = Rect::from_min_size(pos2(0.0, 56.0), vec2(600.0, 400.0));
        for frames in [1, 2] {
            let path = root.path().join(format!("{frames}.gif"));
            let file = std::fs::File::create(&path).unwrap();
            let mut encoder = image::codecs::gif::GifEncoder::new(file);
            for index in 0..frames {
                encoder
                    .encode_frame(image::Frame::from_parts(
                        image::RgbaImage::from_pixel(
                            24,
                            16,
                            image::Rgba([40 + index * 100, 120, 200, 255]),
                        ),
                        0,
                        0,
                        image::Delay::from_numer_denom_ms(20_000, 1),
                    ))
                    .unwrap();
            }
            drop(encoder);
            let mut preview = PreviewState::new(Some(path.clone()), "chat".into(), "gif".into());
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            let mut ready = false;
            let mut selected = 0;
            loop {
                let mut actions = Vec::new();
                let expected = crate::animation::test_frame_at(&ctx, gif_scope(), &path, selected);
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(600.0, 500.0))),
                        ..Default::default()
                    },
                    |ui| {
                        let result = still(
                            &mut app,
                            ui,
                            &mut preview,
                            Some(&path),
                            None,
                            true,
                            None,
                            "chat",
                            "gif",
                            stage,
                            &mut actions,
                        );
                        ready = result.ready;
                    },
                );
                // A headless test has no renderer to consume texture uploads.
                output.textures_delta.clear();
                assert!(
                    actions.is_empty(),
                    "no external player or audio is requested"
                );
                if let Some(texture) = expected {
                    fn draws(shape: &egui::Shape, texture: egui::TextureId) -> bool {
                        match shape {
                            egui::Shape::Mesh(mesh) => mesh.texture_id == texture,
                            egui::Shape::Vec(shapes) => {
                                shapes.iter().any(|shape| draws(shape, texture))
                            }
                            _ => false,
                        }
                    }
                    assert!(ready);
                    assert!(
                        output
                            .shapes
                            .iter()
                            .any(|shape| draws(&shape.shape, texture)),
                        "the stage draws the selected decoded frame, not just the poster"
                    );
                    selected += 1;
                    if selected == frames as usize {
                        break;
                    }
                }
                assert!(std::time::Instant::now() < deadline, "GIF did not decode");
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            assert!(preview.held_photo().is_none());
            assert!(crate::animation::resident(&ctx, gif_scope(), None) > 0);
            show(&mut app, &ctx);
            assert_eq!(crate::animation::resident(&ctx, gif_scope(), None), 0);
        }
    }

    #[test]
    fn a_corrupt_gif_does_not_launch_the_system_player() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("corrupt.gif");
        std::fs::write(&path, b"GIF89a broken data").unwrap();
        let (mut app, _) = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        );
        let ctx = egui::Context::default();
        crate::bounded_image::install(&ctx);
        let stage = Rect::from_min_size(pos2(0.0, 56.0), vec2(600.0, 400.0));
        let mut preview = PreviewState::new(Some(path.clone()), "chat".into(), "gif".into());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let mut actions = Vec::new();
            let mut unavailable = false;
            let mut ready = false;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(600.0, 500.0))),
                    ..Default::default()
                },
                |ui| {
                    let result = still(
                        &mut app,
                        ui,
                        &mut preview,
                        Some(&path),
                        None,
                        true,
                        None,
                        "chat",
                        "gif",
                        stage,
                        &mut actions,
                    );
                    ready = result.ready;
                    unavailable = matches!(
                        crate::animation::frame_with_cache(ui, &path, stage, false, gif_scope()),
                        crate::animation::Frame::Unavailable
                    );
                },
            );
            output.textures_delta.clear();
            assert!(!ready);
            assert!(actions.is_empty(), "external playback requires a click");
            if unavailable {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "bad GIF did not fail");
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        show(&mut app, &ctx);
        assert_eq!(crate::animation::resident(&ctx, gif_scope(), None), 0);
    }

    #[test]
    fn neighbor_prefetch_picks_next_then_previous() {
        assert_eq!(neighbor_indices(0, 0), Vec::<usize>::new());
        assert_eq!(neighbor_indices(0, 1), Vec::<usize>::new());
        assert_eq!(neighbor_indices(5, 3), Vec::<usize>::new());
        assert_eq!(neighbor_indices(0, 3), vec![1]);
        assert_eq!(neighbor_indices(1, 3), vec![2, 0]);
        assert_eq!(neighbor_indices(2, 3), vec![1]);
    }

    fn test_media(
        path: Option<std::path::PathBuf>,
        width: u32,
        height: u32,
    ) -> crate::model::Media {
        crate::model::Media {
            mime: "image/png".into(),
            size: 0,
            width: Some(width),
            height: Some(height),
            album: None,
            path,
            state: crate::model::MediaState::Idle,
        }
    }

    fn test_message(chat: &str, id: &str, content: crate::model::Content) -> crate::model::Message {
        crate::model::Message {
            id: id.into(),
            chat: chat.into(),
            sender: "sender".into(),
            sender_name: None,
            from_me: false,
            timestamp: 1,
            history_order: None,
            content,
            status: crate::model::Delivery::Read,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        }
    }

    #[test]
    fn neighbor_prefetch_preloads_textures_skips_videos_and_does_not_pin_failures() {
        let dir = tempfile::tempdir().unwrap();
        let make_png = |name: &str, rgb: [u8; 3]| {
            let path = dir.path().join(name);
            image::RgbImage::from_pixel(32, 24, image::Rgb(rgb))
                .save(&path)
                .unwrap();
            path
        };
        // Encode a valid 32x24 PNG (with valid IHDR CRC and IDAT header), then
        // truncate inside its IDAT chunk so `into_dimensions()` succeeds while
        // full pixel decoding fails.
        let make_truncated_png = |name: &str, width: u32, height: u32| {
            let path = dir.path().join(name);
            let mut bytes = std::io::Cursor::new(Vec::new());
            image::RgbImage::from_pixel(width, height, image::Rgb([15, 25, 35]))
                .write_to(&mut bytes, image::ImageFormat::Png)
                .unwrap();
            let mut bytes = bytes.into_inner();
            let idat = bytes
                .windows(4)
                .position(|w| w == b"IDAT")
                .expect("valid PNG contains an IDAT chunk");
            // Keep through the IDAT type and one payload byte, dropping the rest.
            bytes.truncate(idat + 5);
            std::fs::write(&path, bytes).unwrap();
            path
        };
        let p0 = make_png("p0.png", [10, 20, 30]);
        let p1 = dir.path().join("p1.webp");
        image::RgbImage::from_pixel(32, 24, image::Rgb([40, 50, 60]))
            .save_with_format(&p1, image::ImageFormat::WebP)
            .unwrap();
        let p2 = make_png("p2.png", [70, 80, 90]);
        let v3 = dir.path().join("v3.mp4");
        std::fs::write(&v3, b"not-a-photo").unwrap();
        let p4 = make_png("p4.png", [100, 110, 120]);
        let missing = dir.path().join("missing.png");
        let truncated = make_truncated_png("truncated.png", 32, 24);
        assert_eq!(
            read_image_dimensions(&truncated),
            Some((32, 24)),
            "truncated fixture must pass header dimension probing"
        );
        assert!(
            image::ImageReader::open(&truncated)
                .unwrap()
                .with_guessed_format()
                .unwrap()
                .decode()
                .is_err(),
            "truncated fixture must fail full pixel decode"
        );
        let item = |id: &str, video: bool, path: Option<std::path::PathBuf>| MediaItem {
            id: id.into(),
            card: None,
            timestamp: 0,
            video,
            animation: false,
            path,
            thumbnail: None,
            sender: String::new(),
            sender_name: None,
        };
        // Include a video path even with `video: false` to ensure path gating
        // rejects clips, a missing file, and a truncated PNG whose decode fails
        // after dimension probing to verify failed URIs are untracked.
        let album = vec![
            item("m0", false, Some(p0.clone())),
            item("m1", false, Some(p1.clone())),
            item("m2", false, Some(p2.clone())),
            item("m3", false, Some(v3.clone())),
            item("m4", false, Some(p4.clone())),
            item("m5", false, Some(missing.clone())),
            item("m6", false, Some(truncated.clone())),
        ];

        let ctx = egui::Context::default();
        crate::bounded_image::install(&ctx);
        ctx.options_mut(|options| options.reduce_texture_memory = true);
        let uri0 = crate::util::image_uri(&p0);
        let uri1 = crate::util::image_uri(&p1);
        let uri2 = crate::util::image_uri(&p2);
        let uri3 = crate::util::image_uri(&v3);
        let uri4 = crate::util::image_uri(&p4);
        let uri_missing = crate::util::image_uri(&missing);
        let uri_truncated = crate::util::image_uri(&truncated);

        let drain_prefetch = |preview: &mut PreviewState, pos: usize| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                prefetch_neighbors(&ctx, preview, &album, Some(pos));
                if preview.prefetch_state().is_done() {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out draining prefetch at {pos}"
                );
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        };

        // At index 2: next (3) is an mp4 clip so skipped; only prev (1, .webp) prefetches.
        let mut preview = PreviewState::new(Some(p2.clone()), "chat".into(), "m2".into());
        drain_prefetch(&mut preview, 2);
        assert!(crate::image_cache::is_resident(&ctx, &uri1));
        assert!(!crate::image_cache::is_resident(&ctx, &uri0));
        assert!(!crate::image_cache::is_resident(&ctx, &uri2));
        assert!(!crate::image_cache::is_resident(&ctx, &uri3));
        assert!(!crate::image_cache::is_resident(&ctx, &uri4));

        // Under `reduce_texture_memory = true`, delete `p1.webp` from disk after
        // upload: prefetching it again and loading it as `still()` does via
        // `egui::Image::load_for_size` must hit the `#0` GPU texture cache in O(1)
        // without touching disk or re-decoding.
        std::fs::remove_file(&p1).unwrap();
        prefetch_neighbors(&ctx, &mut preview, &album, Some(2));
        assert!(matches!(
            egui::Image::new(uri1.clone())
                .texture_options(VIEWER_TEXTURE_OPTIONS)
                .load_for_size(&ctx, Vec2::INFINITY),
            Ok(egui::load::TexturePoll::Ready { .. })
        ));

        // At index 1: immediate neighbors [2, 0] prefetch; index 4 stays untouched.
        preview.show_album_item(Some(p1.clone()), "m1".into(), None);
        drain_prefetch(&mut preview, 1);
        assert!(crate::image_cache::is_resident(&ctx, &uri0));
        assert!(crate::image_cache::is_resident(&ctx, &uri2));
        assert!(!crate::image_cache::is_resident(&ctx, &uri4));

        // At index 4: next (5) is missing on disk; its header probe fails cleanly
        // and never pins it in `image_cache`.
        preview.show_album_item(Some(p4.clone()), "m4".into(), None);
        drain_prefetch(&mut preview, 4);
        assert!(
            !crate::image_cache::is_resident(&ctx, &uri_missing),
            "missing neighbor URI must not remain pinned in image_cache"
        );

        // At index 5: next (6) has a valid header and passes dimension probing,
        // then fails pixel decode; once its async decode fails, its URI must be
        // untracked from `image_cache`.
        preview.show_album_item(Some(missing.clone()), "m5".into(), None);
        drain_prefetch(&mut preview, 5);
        assert!(
            !crate::image_cache::is_resident(&ctx, &uri_truncated),
            "broken neighbor URI must not remain pinned in image_cache"
        );
    }

    #[test]
    fn neighbor_prefetch_respects_budget_and_allows_sweep_eviction() {
        let dir = tempfile::tempdir().unwrap();
        // Fast valid PNG encoder so large solid-color fixtures pass real
        // header probing and full pixel decoding quickly in tests.
        let make_valid_png = |name: &str, width: u32, height: u32, luma: u8| {
            let path = dir.path().join(name);
            let file = std::fs::File::create(&path).unwrap();
            let pixels = vec![luma; (width as usize) * (height as usize)];
            let encoder = image::codecs::png::PngEncoder::new_with_quality(
                std::io::BufWriter::new(file),
                image::codecs::png::CompressionType::Fast,
                image::codecs::png::FilterType::NoFilter,
            );
            image::ImageEncoder::write_image(
                encoder,
                &pixels,
                width,
                height,
                image::ExtendedColorType::L8,
            )
            .unwrap();
            path
        };
        let active = make_valid_png("active.png", 32, 24, 40);
        let huge_spoofed = make_valid_png("huge-spoofed.png", 4096, 3072, 50);
        let huge_header = make_valid_png("huge-header.png", 4096, 3072, 60);
        // 1800x1800 = 12.36 MiB RGBA each -> 1 fits in 24 MiB PREFETCH_BUDGET,
        // 2 together (24.72 MiB) exceed it.
        let mid_next = make_valid_png("mid-next.png", 1800, 1800, 70);
        let mid_prev = make_valid_png("mid-prev.png", 1800, 1800, 80);
        let small = make_valid_png("small.png", 32, 24, 130);

        // Verify every budget fixture actually passes header probing so the
        // assertions below test budget enforcement rather than probe errors.
        assert_eq!(read_image_dimensions(&huge_spoofed), Some((4096, 3072)));
        assert_eq!(read_image_dimensions(&huge_header), Some((4096, 3072)));
        assert_eq!(read_image_dimensions(&mid_next), Some((1800, 1800)));
        assert_eq!(read_image_dimensions(&mid_prev), Some((1800, 1800)));

        let item = |id: &str, path: &Path| MediaItem {
            id: id.into(),
            card: None,
            timestamp: 0,
            video: false,
            animation: false,
            path: Some(path.to_path_buf()),
            thumbnail: None,
            sender: String::new(),
            sender_name: None,
        };

        let ctx = egui::Context::default();
        crate::bounded_image::install(&ctx);

        let drain_prefetch = |preview: &mut PreviewState, album: &[MediaItem], pos: usize| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                prefetch_neighbors(&ctx, preview, album, Some(pos));
                if preview.prefetch_state().is_done() {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out draining prefetch at {pos}"
                );
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        };

        // 1. Two 4096x3072 (48 MiB each) neighbors are both skipped based on
        //    probed file headers, even if a message claimed tiny dimensions.
        let huge_album = vec![
            item("m-huge-spoofed", &huge_spoofed),
            item("m-active", &active),
            item("m-huge-header", &huge_header),
        ];
        let mut preview = PreviewState::new(Some(active.clone()), "chat".into(), "m-active".into());
        drain_prefetch(&mut preview, &huge_album, 1);
        assert!(!crate::image_cache::is_resident(
            &ctx,
            &crate::util::image_uri(&huge_spoofed)
        ));
        assert!(!crate::image_cache::is_resident(
            &ctx,
            &crate::util::image_uri(&huge_header)
        ));

        // 2. Cumulative budget: two ~12.4 MiB neighbors exceed 24 MiB together,
        //    so only `next` prefetches and `prev` is skipped.
        let mid_album = vec![
            item("m-mid-prev", &mid_prev),
            item("m-active", &active),
            item("m-mid-next", &mid_next),
        ];
        preview.show_album_item(Some(active.clone()), "m-active".into(), None);
        drain_prefetch(&mut preview, &mid_album, 1);
        assert!(crate::image_cache::is_resident(
            &ctx,
            &crate::util::image_uri(&mid_next)
        ));
        assert!(!crate::image_cache::is_resident(
            &ctx,
            &crate::util::image_uri(&mid_prev)
        ));

        // 3. While a neighbor's async dimension probe is still Pending,
        //    `prefetch_neighbors` neither blocks nor finalizes the plan, and
        //    re-checks once the probe finishes.
        let small_album = vec![item("m-active", &active), item("m-small", &small)];
        let small_uri = crate::util::image_uri(&small);
        dimension_cache(&ctx)
            .0
            .lock()
            .unwrap()
            .entries
            .insert(small.clone(), DimensionProbe::Pending(0));
        preview.show_album_item(Some(active.clone()), "m-active".into(), None);
        prefetch_neighbors(&ctx, &mut preview, &small_album, Some(0));
        assert_eq!(
            preview.prefetch_state(),
            &crate::image_preview::PrefetchState::Probing,
            "pending dimension probe must defer prefetch planning"
        );
        assert!(
            !crate::image_cache::is_resident(&ctx, &small_uri),
            "neighbor must not be touched before its dimensions are validated"
        );
        // Removing the synthetic Pending entry lets the real off-thread probe
        // run and complete prefetch on subsequent calls.
        dimension_cache(&ctx)
            .0
            .lock()
            .unwrap()
            .entries
            .remove(&small);
        drain_prefetch(&mut preview, &small_album, 0);
        assert!(crate::image_cache::is_resident(&ctx, &small_uri));

        // 4. Subsequent frames on the same active photo must NOT re-touch the
        //    already-prefetched neighbor, so `image_cache::sweep` can evict it
        //    when memory pressure rises past `image_cache::BUDGET`.
        let mut advance = ctx.run_ui(egui::RawInput::default(), |_| {});
        advance.textures_delta.clear();
        let mut output = ctx.run_ui(egui::RawInput::default(), |_| {
            prefetch_neighbors(&ctx, &mut preview, &small_album, Some(0));
            crate::image_cache::include(&ctx, "bytes://active-heavy", b"heavy");
            crate::image_cache::sized(&ctx, "bytes://active-heavy", crate::image_cache::BUDGET);
            crate::image_cache::sweep(&ctx);
        });
        output.textures_delta.clear();
        assert!(
            !crate::image_cache::is_resident(&ctx, &small_uri),
            "prefetched neighbor must be evictable on later frames instead of pinned"
        );

        // 5. Replacing a non-resident file at a previously probed path must
        //    refresh its cached dimensions on the next prefetch plan:
        //    (a) evicted `small` replaced with a huge 4096x3072 PNG is rejected.
        let _ = make_valid_png("small.png", 4096, 3072, 140);
        assert_eq!(read_image_dimensions(&small), Some((4096, 3072)));
        preview.show_album_item(Some(active.clone()), "m-active".into(), None);
        drain_prefetch(&mut preview, &small_album, 0);
        assert!(
            !crate::image_cache::is_resident(&ctx, &small_uri),
            "re-probing replaced file must reject oversized replacement"
        );

        //    (b) previously rejected `huge_header` replaced with a small PNG
        //        is re-probed and admitted.
        let _ = make_valid_png("huge-header.png", 32, 24, 150);
        assert_eq!(read_image_dimensions(&huge_header), Some((32, 24)));
        let refreshed_album = vec![
            item("m-active", &active),
            item("m-huge-header", &huge_header),
        ];
        preview.show_album_item(Some(active.clone()), "m-active".into(), None);
        drain_prefetch(&mut preview, &refreshed_album, 0);
        assert!(
            crate::image_cache::is_resident(&ctx, &crate::util::image_uri(&huge_header)),
            "re-probing replaced file must admit newly small replacement"
        );
    }

    /// Beside a photo that takes the whole image budget itself, a neighbour is
    /// not decoded: the next sweep would only throw it away again.
    #[test]
    fn neighbor_prefetch_leaves_room_for_the_photo_on_screen() {
        let dir = tempfile::tempdir().unwrap();
        let shown = dir.path().join("shown.png");
        let next = dir.path().join("next.png");
        for path in [&shown, &next] {
            image::RgbImage::from_pixel(32, 24, image::Rgb([10, 20, 30]))
                .save(path)
                .unwrap();
        }
        let item = |id: &str, path: &Path| MediaItem {
            id: id.into(),
            card: None,
            timestamp: 0,
            video: false,
            animation: false,
            path: Some(path.to_path_buf()),
            thumbnail: None,
            sender: String::new(),
            sender_name: None,
        };
        let album = [item("m-shown", &shown), item("m-next", &next)];
        for (bytes, prefetched) in [
            (crate::image_cache::BUDGET, false),
            (crate::image_cache::BUDGET / 2, true),
        ] {
            let ctx = egui::Context::default();
            crate::bounded_image::install(&ctx);
            let uri = crate::util::image_uri(&shown);
            crate::image_cache::touch_with_options(&ctx, &uri, VIEWER_TEXTURE_OPTIONS);
            crate::image_cache::sized(&ctx, &uri, bytes);
            let mut preview =
                PreviewState::new(Some(shown.clone()), "chat".into(), "m-shown".into());
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !preview.prefetch_state().is_done() {
                assert!(std::time::Instant::now() < deadline, "prefetch never ended");
                prefetch_neighbors(&ctx, &mut preview, &album, Some(0));
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            assert_eq!(
                crate::image_cache::is_resident(&ctx, &crate::util::image_uri(&next)),
                prefetched
            );
        }
    }

    #[test]
    fn preview_rect_snaps_to_physical_pixels_when_fitted_or_one_to_one() {
        let mut preview = PreviewState::new(None, "chat".into(), "m1".into());
        let rect = Rect::from_min_size(pos2(10.3, 20.7), vec2(100.3, 80.7));

        // Fitted preview snaps both origin and size to physical pixels.
        assert_eq!(
            snap_preview_rect(rect, &preview, 2.0),
            Rect::from_min_size(pos2(10.5, 20.5), vec2(100.5, 80.5))
        );
        assert_eq!(
            snap_preview_rect(rect, &preview, 1.0),
            Rect::from_min_size(pos2(10.0, 21.0), vec2(100.0, 81.0))
        );

        // 1:1 original size snaps origin to physical pixels while keeping exact size.
        preview.actual_size();
        let exact = Rect::from_min_size(pos2(10.3, 20.7), vec2(100.0, 80.0));
        assert_eq!(
            snap_preview_rect(exact, &preview, 2.0),
            Rect::from_min_size(pos2(10.5, 20.5), vec2(100.0, 80.0))
        );

        // Zoomed away from 1:1 is not snapped.
        preview.zoom_in();
        assert_eq!(snap_preview_rect(exact, &preview, 2.0), exact);

        // Non-positive or non-finite pixel scales leave the rect untouched.
        preview.fit();
        for bad in [0.0, -2.0, f32::NAN, f32::INFINITY] {
            assert_eq!(snap_preview_rect(rect, &preview, bad), rect);
        }
    }

    #[test]
    fn loading_placeholder_holds_resident_textures_under_reduce_texture_memory() {
        let dir = tempfile::tempdir().unwrap();
        let encode_png = |w: u32, h: u32, rgb: [u8; 3]| {
            let mut bytes = std::io::Cursor::new(Vec::new());
            image::RgbImage::from_pixel(w, h, image::Rgb(rgb))
                .write_to(&mut bytes, image::ImageFormat::Png)
                .unwrap();
            bytes.into_inner()
        };
        let target = dir.path().join("target.png");
        let prev = dir.path().join("prev.png");
        std::fs::write(&target, encode_png(800, 400, [20, 80, 140])).unwrap();
        std::fs::write(&prev, encode_png(400, 300, [140, 80, 20])).unwrap();
        let thumb_bytes = encode_png(40, 20, [50, 150, 90]);

        let ctx = egui::Context::default();
        crate::bounded_image::install(&ctx);
        // Match production (`theme::install`), which drops CPU pixels and bytes
        // immediately after uploading a GPU texture.
        ctx.options_mut(|options| options.reduce_texture_memory = true);
        let stage = Rect::from_min_size(pos2(0.0, 56.0), vec2(600.0, 400.0));
        let mut preview = PreviewState::new(Some(target.clone()), "chat".into(), "m-target".into());
        let palette = crate::theme::Palette::dark();

        let upload_texture = |uri: &str, options: egui::TextureOptions| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                match ctx.try_load_texture(uri, options, egui::load::SizeHint::default()) {
                    Ok(egui::load::TexturePoll::Ready { .. }) => break,
                    Ok(egui::load::TexturePoll::Pending { .. })
                        if std::time::Instant::now() < deadline =>
                    {
                        std::thread::sleep(std::time::Duration::from_millis(2));
                    }
                    Ok(egui::load::TexturePoll::Pending { .. }) => {
                        panic!("timed out uploading {uri}");
                    }
                    Err(err) => panic!("unexpected texture error for {uri}: {err}"),
                }
            }
        };

        let run_placeholder = |preview: &PreviewState,
                               thumbnail: Option<&[u8]>,
                               declared: Option<Vec2>|
         -> (Option<Rect>, Vec<egui::epaint::ClippedShape>) {
            let mut painted = None;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(600.0, 500.0))),
                    ..Default::default()
                },
                |ui| {
                    painted = paint_loading_placeholder(
                        ui, preview, &target, thumbnail, declared, "chat", "m-target", stage,
                        &palette,
                    );
                },
            );
            output.textures_delta.clear();
            (painted, output.shapes)
        };

        // 1. Nothing resident yet: falls back to the spinner and must not start
        //    a fresh thumbnail decode when the thumbnail is not already cached.
        let (painted, _) = run_placeholder(&preview, Some(&thumb_bytes), None);
        assert!(
            painted.is_none(),
            "falls back to spinner when nothing is resident"
        );
        let thumb_key = crate::ui::conversation::thumbnail_uri_key("chat", "m-target");
        assert!(
            !crate::image_cache::is_resident(&ctx, &thumb_key),
            "non-resident thumbnail must not be included or decoded"
        );

        // 2. Previous viewer photo held on `PreviewState`: works even after
        //    `reduce_texture_memory` drops CPU copies and the file is removed.
        let prev_uri = crate::util::image_uri(&prev);
        crate::image_cache::touch(&ctx, &prev_uri);
        upload_texture(&prev_uri, VIEWER_TEXTURE_OPTIONS);
        std::fs::remove_file(&prev).unwrap();
        preview.set_held_photo(prev_uri);
        let (painted, shapes) = run_placeholder(&preview, None, None);
        assert!(
            painted.is_some(),
            "holds previous GPU texture while stepping"
        );
        assert!(
            shapes
                .iter()
                .any(|s| s.shape.texture_id() != egui::TextureId::default()),
            "paints a textured rect for the held photo"
        );
        // A fresh viewer session starts with no held photo (no cross-session leak).
        let fresh = PreviewState::new(Some(target.clone()), "other-chat".into(), "m-other".into());
        let (painted, _) = run_placeholder(&fresh, None, None);
        assert!(
            painted.is_none(),
            "fresh PreviewState must not reuse prior photo"
        );
        preview.clear_held_photo();

        // 3. Already-resident inline thumbnail: painted while full photo decodes,
        //    and capped to known original dimensions so small photos never pop.
        let thumb_uri = thumbnail_uri(&ctx, "chat", "m-target", &thumb_bytes);
        upload_texture(&thumb_uri, egui::TextureOptions::default());
        let (painted, shapes) =
            run_placeholder(&preview, Some(&thumb_bytes), Some(vec2(320.0, 240.0)));
        assert_eq!(
            painted.map(|rect| rect.size()),
            Some(vec2(320.0, 240.0)),
            "paints already-resident inline thumbnail"
        );
        let thumb_rect = shapes
            .iter()
            .find(|s| s.shape.texture_id() != egui::TextureId::default())
            .expect("thumbnail textured rect")
            .shape
            .visual_bounding_rect();
        assert_eq!(thumb_rect.size(), vec2(320.0, 240.0));

        // 4. Already-resident chat bubble scaled texture: works under
        //    `reduce_texture_memory = true` even after the file is removed, and
        //    paints at exact fitted size (800x400 inside 600x400 -> 600x300).
        let bubble_uri = crate::bounded_image::scaled_uri(
            &target,
            vec2(
                crate::ui::conversation::PICTURE_WIDTH,
                crate::ui::conversation::PICTURE_HEIGHT,
            ),
            ctx.pixels_per_point(),
        );
        crate::image_cache::touch(&ctx, &bubble_uri);
        upload_texture(&bubble_uri, egui::TextureOptions::default());
        std::fs::remove_file(&target).unwrap();
        let (painted, shapes) = run_placeholder(&preview, None, None);
        assert_eq!(
            painted.map(|rect| rect.size()),
            Some(vec2(600.0, 300.0)),
            "paints resident chat bubble GPU texture"
        );
        let rect = shapes
            .iter()
            .find(|s| s.shape.texture_id() != egui::TextureId::default())
            .expect("textured rect")
            .shape
            .visual_bounding_rect();
        assert_eq!(rect.size(), vec2(600.0, 300.0));
    }

    #[test]
    fn carousel_card_loading_placeholder_finds_scaled_and_thumbnail_textures() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, _) = App::headless(
            crate::paths::AppDirs::under(dir.path()),
            crate::settings::Settings::default(),
        );
        let encode_png = |w: u32, h: u32, rgb: [u8; 3]| {
            let mut bytes = std::io::Cursor::new(Vec::new());
            image::RgbImage::from_pixel(w, h, image::Rgb(rgb))
                .write_to(&mut bytes, image::ImageFormat::Png)
                .unwrap();
            bytes.into_inner()
        };
        let card_path = dir.path().join("card-1.png");
        std::fs::write(&card_path, encode_png(800, 400, [30, 90, 150])).unwrap();
        let thumb_bytes = encode_png(40, 20, [90, 150, 30]);

        let row = test_message(
            "chat",
            "m-carousel",
            crate::model::Content::Interactive {
                text: String::new(),
                card: Some(Box::new(crate::model::InteractiveCard {
                    carousel: vec![
                        crate::model::InteractiveCard::default(),
                        crate::model::InteractiveCard {
                            image: Some(test_media(Some(card_path.clone()), 320, 240)),
                            thumbnail: Some(thumb_bytes.clone()),
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                })),
            },
        );
        app.conversations.insert(
            "chat".into(),
            crate::app::Conversation {
                messages: vec![row],
                ..Default::default()
            },
        );
        assert_eq!(
            declared_dimensions(&app, "chat", "m-carousel", Some(1)),
            Some(vec2(320.0, 240.0))
        );

        let ctx = egui::Context::default();
        crate::bounded_image::install(&ctx);
        ctx.options_mut(|options| options.reduce_texture_memory = true);
        let stage = Rect::from_min_size(pos2(0.0, 56.0), vec2(600.0, 400.0));
        let preview =
            PreviewState::new(Some(card_path.clone()), "chat".into(), "m-carousel".into())
                .with_card(Some(1));
        let palette = crate::theme::Palette::dark();

        let upload = |uri: &str| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                match ctx.try_load_texture(
                    uri,
                    egui::TextureOptions::default(),
                    egui::load::SizeHint::default(),
                ) {
                    Ok(egui::load::TexturePoll::Ready { .. }) => break,
                    Ok(egui::load::TexturePoll::Pending { .. })
                        if std::time::Instant::now() < deadline =>
                    {
                        std::thread::sleep(std::time::Duration::from_millis(2));
                    }
                    Ok(egui::load::TexturePoll::Pending { .. }) => {
                        panic!("timed out uploading {uri}");
                    }
                    Err(err) => panic!("failed uploading {uri}: {err}"),
                }
            }
        };

        // 1. Resident carousel inline thumbnail (`{message}-card-{index}`) is
        //    found and sized to the card's declared dimensions.
        let card_thumb_key = super::super::conversation::carousel_thumbnail_key("m-carousel", 1);
        let thumb_uri = thumbnail_uri(&ctx, "chat", &card_thumb_key, &thumb_bytes);
        upload(&thumb_uri);
        let declared = declared_dimensions(&app, "chat", "m-carousel", preview.card());
        let mut painted = None;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(600.0, 500.0))),
                ..Default::default()
            },
            |ui| {
                painted = paint_loading_placeholder(
                    ui,
                    &preview,
                    &card_path,
                    Some(&thumb_bytes),
                    declared,
                    "chat",
                    "m-carousel",
                    stage,
                    &palette,
                );
            },
        );
        output.textures_delta.clear();
        assert_eq!(painted.map(|rect| rect.size()), Some(vec2(320.0, 240.0)));

        // 2. Resident carousel scaled texture (`vec2(width, width * 0.56)` even
        //    on a narrow card width) is found before falling back to thumbnail.
        let card_width = 180.0;
        let carousel_uri = crate::bounded_image::scaled_uri(
            &card_path,
            vec2(card_width, card_width * 0.56),
            ctx.pixels_per_point(),
        );
        crate::image_cache::touch(&ctx, &carousel_uri);
        upload(&carousel_uri);
        let mut painted = None;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(600.0, 500.0))),
                ..Default::default()
            },
            |ui| {
                painted = paint_loading_placeholder(
                    ui,
                    &preview,
                    &card_path,
                    Some(&thumb_bytes),
                    declared,
                    "chat",
                    "m-carousel",
                    stage,
                    &palette,
                );
            },
        );
        output.textures_delta.clear();
        assert_eq!(
            painted.map(|rect| rect.size()),
            Some(vec2(600.0, 300.0)),
            "resident carousel scaled texture paints at fitted full aspect"
        );
    }

    #[test]
    fn clicking_loading_placeholder_does_not_close_viewer() {
        /// Holds one target URI permanently `Pending` so the test can click on
        /// the visible loading placeholder deterministically without racing a
        /// background decode thread.
        struct HoldPendingLoader {
            hold_uri: String,
        }

        impl egui::load::ImageLoader for HoldPendingLoader {
            fn id(&self) -> &str {
                "zapfast::ui::image_preview::tests::HoldPendingLoader"
            }

            fn load(
                &self,
                _ctx: &egui::Context,
                uri: &str,
                _size_hint: egui::load::SizeHint,
            ) -> egui::load::ImageLoadResult {
                if uri == self.hold_uri {
                    Ok(egui::load::ImagePoll::Pending { size: None })
                } else {
                    Err(egui::load::LoadError::NotSupported)
                }
            }

            fn forget(&self, _uri: &str) {}
            fn forget_all(&self) {}
            fn byte_size(&self) -> usize {
                0
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let (mut app, _) = App::headless(
            crate::paths::AppDirs::under(dir.path()),
            crate::settings::Settings::default(),
        );
        let target = dir.path().join("target.png");
        image::RgbImage::from_pixel(300, 200, image::Rgb([30, 80, 140]))
            .save(&target)
            .unwrap();

        let ctx = egui::Context::default();
        crate::bounded_image::install(&ctx);
        let target_uri = crate::util::image_uri(&target);
        // Pre-upload the chat bubble scaled texture before installing the
        // pending-holder for the full-resolution URI.
        let bubble_uri = crate::bounded_image::scaled_uri(
            &target,
            vec2(
                crate::ui::conversation::PICTURE_WIDTH,
                crate::ui::conversation::PICTURE_HEIGHT,
            ),
            ctx.pixels_per_point(),
        );
        crate::image_cache::touch(&ctx, &bubble_uri);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            match ctx.try_load_texture(
                &bubble_uri,
                egui::TextureOptions::default(),
                egui::load::SizeHint::default(),
            ) {
                Ok(egui::load::TexturePoll::Ready { .. }) => break,
                Ok(egui::load::TexturePoll::Pending { .. })
                    if std::time::Instant::now() < deadline =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                Ok(egui::load::TexturePoll::Pending { .. }) => {
                    panic!("timed out uploading bubble placeholder");
                }
                Err(err) => panic!("failed uploading bubble placeholder: {err}"),
            }
        }
        ctx.add_image_loader(std::sync::Arc::new(HoldPendingLoader {
            hold_uri: target_uri,
        }));

        app.image_preview = Some(PreviewState::new(
            Some(target.clone()),
            "chat".into(),
            "m1".into(),
        ));
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
        let (_, stage, _) = panes(screen, false);

        let click_at = |app: &mut App, pos: egui::Pos2| {
            app.actions.clear();
            for pressed in [true, false] {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        events: vec![
                            egui::Event::PointerMoved(pos),
                            egui::Event::PointerButton {
                                pos,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ],
                        ..Default::default()
                    },
                    |ui| show(app, ui.ctx()),
                );
                output.textures_delta.clear();
            }
        };

        // First frame draws the modal and registers widget rects.
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| show(&mut app, ui.ctx()),
        );
        output.textures_delta.clear();

        // Clicking on the visible 300x200 loading placeholder in the center of
        // the stage must NOT close the viewer.
        click_at(&mut app, stage.center());
        assert!(
            !app.actions
                .iter()
                .any(|action| matches!(action, Action::CloseImagePreview)),
            "clicking the loading placeholder must not close the viewer, got {:?}",
            app.actions
        );

        // Clicking on the empty stage margin outside the placeholder closes it.
        click_at(&mut app, pos2(stage.left() + 20.0, stage.center().y));
        assert!(
            app.actions
                .iter()
                .any(|action| matches!(action, Action::CloseImagePreview)),
            "clicking the empty stage beside the loading placeholder must close the viewer"
        );
    }

    #[test]
    fn loading_placeholder_reuses_resident_webp_bubble_texture() {
        let dir = tempfile::tempdir().unwrap();
        let webp = dir.path().join("photo.webp");
        image::RgbImage::from_pixel(800, 400, image::Rgb([40, 120, 180]))
            .save_with_format(&webp, image::ImageFormat::WebP)
            .unwrap();

        let ctx = egui::Context::default();
        crate::bounded_image::install(&ctx);
        ctx.options_mut(|options| options.reduce_texture_memory = true);

        // Chat bubbles draw `.webp` photos under their plain file URI with
        // default texture options (`bounded_image::scaled_uri` keeps the plain
        // URI for `.webp`).
        let bubble_uri = crate::bounded_image::scaled_uri(
            &webp,
            vec2(
                crate::ui::conversation::PICTURE_WIDTH,
                crate::ui::conversation::PICTURE_HEIGHT,
            ),
            ctx.pixels_per_point(),
        );
        assert_eq!(bubble_uri, crate::util::image_uri(&webp));
        crate::image_cache::touch(&ctx, &bubble_uri);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            match egui::Image::new(bubble_uri.clone()).load_for_size(&ctx, vec2(320.0, 200.0)) {
                Ok(egui::load::TexturePoll::Ready { .. }) => break,
                Ok(egui::load::TexturePoll::Pending { .. })
                    if std::time::Instant::now() < deadline =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                Ok(egui::load::TexturePoll::Pending { .. }) => {
                    panic!("timed out uploading webp bubble texture");
                }
                Err(err) => panic!("failed uploading webp bubble texture: {err}"),
            }
        }
        // Delete the file from disk so any disk re-read would fail; the
        // placeholder must come strictly from the already-resident GPU texture.
        std::fs::remove_file(&webp).unwrap();

        let stage = Rect::from_min_size(pos2(0.0, 56.0), vec2(600.0, 400.0));
        let preview = PreviewState::new(Some(webp.clone()), "chat".into(), "m-webp".into());
        let palette = crate::theme::Palette::dark();
        let mut painted = None;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(600.0, 500.0))),
                ..Default::default()
            },
            |ui| {
                painted = paint_loading_placeholder(
                    ui, &preview, &webp, None, None, "chat", "m-webp", stage, &palette,
                );
            },
        );
        output.textures_delta.clear();
        assert_eq!(
            painted.map(|rect| rect.size()),
            Some(vec2(600.0, 300.0)),
            "resident .webp bubble texture must be reused at fitted full aspect"
        );
    }

    #[test]
    fn pending_still_does_not_request_duplicate_default_options_texture() {
        /// Records every `(uri, TextureOptions)` request sent to texture
        /// loaders while holding target URIs `Pending`.
        struct SpyTextureLoader {
            requests: std::sync::Arc<std::sync::Mutex<Vec<(String, egui::TextureOptions)>>>,
        }

        impl egui::load::TextureLoader for SpyTextureLoader {
            fn id(&self) -> &str {
                "zapfast::ui::image_preview::tests::SpyTextureLoader"
            }

            fn load(
                &self,
                _ctx: &egui::Context,
                uri: &str,
                texture_options: egui::TextureOptions,
                _size_hint: egui::load::SizeHint,
            ) -> egui::load::TextureLoadResult {
                self.requests
                    .lock()
                    .unwrap()
                    .push((uri.to_owned(), texture_options));
                Ok(egui::load::TexturePoll::Pending { size: None })
            }

            fn forget(&self, _uri: &str) {}
            fn forget_all(&self) {}
            fn end_pass(&self, _pass_index: u64) {}
            fn byte_size(&self) -> usize {
                0
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let (mut app, _) = App::headless(
            crate::paths::AppDirs::under(dir.path()),
            crate::settings::Settings::default(),
        );
        let png = dir.path().join("fresh.png");
        let webp = dir.path().join("fresh.webp");
        image::RgbImage::from_pixel(64, 48, image::Rgb([40, 80, 120]))
            .save(&png)
            .unwrap();
        image::RgbImage::from_pixel(64, 48, image::Rgb([120, 80, 40]))
            .save_with_format(&webp, image::ImageFormat::WebP)
            .unwrap();

        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let ctx = egui::Context::default();
        crate::bounded_image::install(&ctx);
        ctx.add_texture_loader(std::sync::Arc::new(SpyTextureLoader {
            requests: std::sync::Arc::clone(&requests),
        }));

        let stage = Rect::from_min_size(pos2(0.0, 56.0), vec2(600.0, 400.0));
        for (path, id) in [(&png, "m-png"), (&webp, "m-webp")] {
            requests.lock().unwrap().clear();
            let mut preview = PreviewState::new(Some(path.clone()), "chat".into(), id.into());
            let mut actions = Vec::new();
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(600.0, 500.0))),
                    ..Default::default()
                },
                |ui| {
                    let result = still(
                        &mut app,
                        ui,
                        &mut preview,
                        Some(path),
                        None,
                        false,
                        None,
                        "chat",
                        id,
                        stage,
                        &mut actions,
                    );
                    assert!(!result.ready);
                },
            );
            output.textures_delta.clear();

            let seen = requests.lock().unwrap().clone();
            assert_eq!(
                seen.len(),
                1,
                "pending still() for {path:?} must issue only the viewer texture request, saw {seen:?}"
            );
            assert_eq!(
                seen[0].1, VIEWER_TEXTURE_OPTIONS,
                "pending still() for {path:?} must not request TextureOptions::default()"
            );
        }
    }

    #[test]
    fn viewer_header_clears_macos_traffic_lights_and_centers_vertically() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, _) = App::headless(
            crate::paths::AppDirs::under(dir.path()),
            crate::settings::Settings::default(),
        );
        let photo = dir.path().join("sunset.png");
        image::RgbImage::from_pixel(64, 48, image::Rgb([80, 120, 160]))
            .save(&photo)
            .unwrap();
        app.image_preview = Some(PreviewState::new(Some(photo), String::new(), "m1".into()));

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::theme::install(&ctx);
        app.attach(&ctx);
        crate::theme::preview_macos(&ctx);
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 600.0));
        let (header_rect, _, _) = panes(screen, false);

        let node_rect = |output: &egui::FullOutput, label: &str| -> Rect {
            let tree = output
                .platform_output
                .accesskit_update
                .as_ref()
                .expect("accessibility tree");
            let bounds = tree
                .nodes
                .iter()
                .find_map(|(_, node)| {
                    (node.label() == Some(label) || node.value() == Some(label))
                        .then(|| node.bounds())
                        .flatten()
                })
                .unwrap_or_else(|| panic!("missing accessible node {label:?}"));
            Rect::from_min_max(
                pos2(bounds.x0 as f32, bounds.y0 as f32),
                pos2(bounds.x1 as f32, bounds.y1 as f32),
            )
        };

        // Run an initial frame so the modal completes its sizing pass.
        let mut warmup = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| show(&mut app, ui.ctx()),
        );
        warmup.textures_delta.clear();
        // Out of fullscreen: title clears macOS traffic lights and both title
        // and buttons are vertically centered inside the 56 pt header.
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| show(&mut app, ui.ctx()),
        );
        output.textures_delta.clear();
        let lights = crate::theme::traffic_light_inset(&ctx);
        assert!(
            lights > 14.0,
            "expected macOS traffic-light inset, got {lights}"
        );

        let title_rect = node_rect(&output, "sunset.png");
        assert!(
            title_rect.left() >= lights - 0.5,
            "header title ({title_rect:?}) must clear traffic lights ({lights})"
        );
        assert!(
            (title_rect.center().y - header_rect.center().y).abs() <= 2.0,
            "header title ({title_rect:?}) must be vertically centered in header ({header_rect:?})"
        );

        let close_rect = node_rect(&output, "Close preview (Esc)");
        assert!(
            (close_rect.center().y - header_rect.center().y).abs() <= 2.0,
            "header close button ({close_rect:?}) must be vertically centered in header ({header_rect:?})"
        );

        // In fullscreen: traffic-light inset drops to 0 so left inset falls
        // back to 14 pt while staying vertically centered.
        let mut fullscreen_input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        fullscreen_input
            .viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .fullscreen = Some(true);
        let mut output = ctx.run_ui(fullscreen_input, |ui| show(&mut app, ui.ctx()));
        output.textures_delta.clear();
        let fs_title = node_rect(&output, "sunset.png");
        assert!(
            fs_title.left() >= 13.5 && fs_title.left() < lights - 10.0,
            "fullscreen title ({fs_title:?}) should use 14 pt left inset instead of traffic-light inset ({lights})"
        );
        assert!(
            (fs_title.center().y - header_rect.center().y).abs() <= 2.0,
            "fullscreen header title ({fs_title:?}) must stay vertically centered in header ({header_rect:?})"
        );
        let fs_close = node_rect(&output, "Close preview (Esc)");
        assert!(
            (fs_close.center().y - header_rect.center().y).abs() <= 2.0,
            "fullscreen close button ({fs_close:?}) must stay vertically centered in header ({header_rect:?})"
        );
    }
}
