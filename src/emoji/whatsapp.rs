//! Optional local WhatsApp artwork. Keep the platform and Noto renderers
//! available for sequences the local font cannot draw. No font is fetched.

use std::io::Read;
use std::path::Path;
use std::sync::{OnceLock, mpsc};

use egui::{Color32, ColorImage, Context, Id, Pos2, Rect, TextureHandle, TextureOptions};
use fastframe_emoji::{Emoji, EmojiSetup, Picture};

type Job = (Context, &'static str);
static BYTES: OnceLock<Vec<u8>> = OnceLock::new();

/// Skip the extra context lookup entirely when no local font was supplied.
pub(super) fn loaded() -> bool {
    BYTES.get().is_some_and(|bytes| !bytes.is_empty())
}

fn worker_id() -> Id {
    Id::unique("whatsapp-emoji")
}

/// Runs on the font warm-up thread. Each window owns its sender and textures.
/// Only queued work retains the context, so closing the window ends the loop.
pub(super) fn start(ctx: Context, config: &Path) {
    // Fastframe needs the font bytes for the lifetime of the process. A
    // reopened window reuses them. Never read a device or an unbounded file.
    const LIMIT: u64 = 64 * 1024 * 1024;
    let path = config.join("WhatsAppEmoji.ttf");
    if !path.is_file() {
        return;
    }
    let bytes = BYTES.get_or_init(|| {
        let mut bytes = Vec::new();
        if let Ok(file) = std::fs::File::open(path)
            && file.take(LIMIT + 1).read_to_end(&mut bytes).is_ok()
            && bytes.len() <= LIMIT as usize
        {
            return bytes;
        }
        Vec::new()
    });
    if bytes.is_empty() {
        return;
    }
    let font = EmojiSetup::default().system(false).bundled(bytes).load();
    if font.is_empty() {
        return;
    }
    let (sender, receiver) = mpsc::channel::<Job>();
    ctx.data_mut(|data| data.insert_temp(worker_id(), sender));
    ctx.request_repaint();
    drop(ctx);
    for (ctx, cluster) in receiver {
        if let Some(picture) = picture(&font, cluster) {
            let image = ColorImage::from_rgba_premultiplied(picture.size, &picture.rgba);
            let handle = ctx.load_texture("whatsapp-emoji", image, TextureOptions::LINEAR);
            ctx.data_mut(|data| data.insert_temp(worker_id().with(cluster), Some(handle)));
            ctx.request_repaint();
        }
    }
}

fn picture(font: &Emoji, cluster: &str) -> Option<Picture> {
    let picture = font.render(cluster, 72)?;
    // Fastframe can shorten an unsupported sequence until it finds a picture.
    // Prefer the normal renderer's complete sequence to a partial match.
    let plain = cluster.trim_end_matches('\u{fe0f}');
    let (last, _) = plain.char_indices().next_back()?;
    if last > 0
        && font
            .render(plain[..last].trim_end_matches('\u{200d}'), 72)
            .as_ref()
            == Some(&picture)
    {
        return None;
    }
    Some(picture)
}

/// Only queue known emoji, once per window. A pending or missing picture
/// leaves the usual font visible.
pub(super) fn paint(ui: &egui::Ui, cluster: &str, rect: Rect) -> bool {
    if !loaded() {
        return false;
    }
    let ctx = ui.ctx();
    let Some(sender) = ctx.data(|data| data.get_temp::<mpsc::Sender<Job>>(worker_id())) else {
        return false;
    };
    let Some(emoji) = super::lookup(cluster) else {
        return false;
    };
    let id = worker_id().with(emoji.as_str());
    let texture = ctx.data_mut(|data| {
        data.get_temp_mut_or_insert_with::<Option<TextureHandle>>(id, || {
            let _ = sender.send((ctx.clone(), emoji.as_str()));
            None
        })
        .clone()
    });
    let Some(texture) = texture else {
        return false;
    };
    let size = texture.resolution_vec2();
    let scale = (rect.width() / size.x).min(rect.height() / size.y);
    ui.painter().image(
        texture.id(),
        Rect::from_center_size(rect.center(), size * scale),
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        Color32::WHITE,
    );
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_sequence_never_loses_its_tone_or_trailing_character() {
        let font = EmojiSetup::default()
            .system(false)
            .bundled(super::super::BUNDLED)
            .load();
        let thumb = picture(&font, "👍").unwrap();
        let toned = picture(&font, "👍🏽").unwrap();
        assert_ne!(thumb, toned);
        assert!(picture(&font, "👍🏽\u{200d}👍").is_none());
    }
}
