//! HEIC and HEIF photos, the format iPhones shoot in. WhatsApp shows them only
//! as documents, so one that is attached becomes a picture it does show on its
//! way out. Nothing is written to disk for it.

use std::io::Read;
use std::path::{Path, PathBuf};

use tokio::sync::Semaphore;

use super::picture_edit::{self, Edited};

/// How many photos convert at once, over all accounts. Each is held in memory
/// at full size, so a large batch waits its turn.
static TURNS: Semaphore = Semaphore::const_new(2);

/// The largest file read. A phone's photo takes a fraction of it.
const MAX_BYTES: u64 = 64 * 1024 * 1024;

/// The photo at `path` as the picture it goes out as, or `None` when it
/// cannot be converted.
pub async fn convert(path: PathBuf) -> Option<Edited> {
    in_turn(&TURNS, move || converted(&path)).await
}

/// A small picture of the photo at `path` to review it by before it is sent, or
/// `None` when it cannot be read.
pub async fn preview(path: PathBuf) -> Option<egui::ColorImage> {
    in_turn(&TURNS, move || {
        let bytes = read(&path)?;
        let photo = match misnamed(&bytes) {
            Some(_) => crate::bounded_image::decode_photo(&bytes)?.into_rgba8(),
            None => crate::bounded_image::decode_heic(&bytes)?,
        };
        picture_edit::preview(photo.width() as usize, photo.height() as usize, &photo)
            .ok_or_else(|| "empty".to_owned())
    })
    .await
}

/// The photo at `path` for the editor, which works on it as it would be sent.
pub async fn inspect(path: PathBuf) -> Result<crate::model::InspectedPicture, String> {
    in_turn(&TURNS, move || {
        picture_edit::inspect(converted(&path)?.bytes)
    })
    .await
    .ok_or_else(|| "This picture could not be read".to_owned())
}

/// Runs `work` on a blocking thread once it is its turn. The thread holds the
/// turn, as it runs on when the account it works for closes. Only the reason of
/// a failure is logged, which names no file.
async fn in_turn<T: Send + 'static>(
    turns: &'static Semaphore,
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Option<T> {
    let turn = turns.acquire().await.ok()?;
    tokio::task::spawn_blocking(move || {
        let _turn = turn;
        work()
    })
    .await
    .unwrap_or_else(|error| Err(error.to_string()))
    .inspect_err(|error| log::warn!("could not convert a HEIC photo: {error}"))
    .ok()
}

/// The photo at `path` as the picture it goes out as.
fn converted(path: &Path) -> Result<Edited, String> {
    let bytes = read(path)?;
    if let Some(extension) = misnamed(&bytes) {
        // One that is broken cannot go as a picture either.
        crate::bounded_image::decode_photo(&bytes)?;
        return Ok(Edited { bytes, extension });
    }
    picture_edit::encode(&crate::bounded_image::decode_heic(&bytes)?)
}

/// The extension a picture should have had, when it is one WhatsApp shows
/// already and only its name says HEIC. Some apps export a JPEG like that.
fn misnamed(bytes: &[u8]) -> Option<&'static str> {
    match image::guess_format(bytes).ok()? {
        image::ImageFormat::Jpeg => Some("jpg"),
        image::ImageFormat::Png => Some("png"),
        image::ImageFormat::WebP => Some("webp"),
        _ => None,
    }
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    // Reading a pipe could wait forever, and hold a turn meanwhile.
    if !std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file()) {
        return Err("not a file".to_owned());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(MAX_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(format!("larger than {} MiB", MAX_BYTES / (1024 * 1024)));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageDecoder;

    const ROTATED: &[u8] = include_bytes!("../../tests/fixtures/heic/rotated.heic");
    const CLEAR: &[u8] = include_bytes!("../../tests/fixtures/heic/clear.heic");

    fn photo(root: &Path, bytes: &[u8]) -> PathBuf {
        let path = root.join("IMG_0001.HEIC");
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn a_photo_becomes_a_plain_upright_jpeg() {
        let root = tempfile::tempdir().unwrap();
        let picture = converted(&photo(root.path(), ROTATED)).unwrap();
        assert_eq!(picture.extension, "jpg");
        let bytes = std::io::Cursor::new(&picture.bytes);
        let mut decoder = image::codecs::jpeg::JpegDecoder::new(bytes).unwrap();
        assert_eq!(decoder.dimensions(), (64, 96), "turned upright");
        // No tag is left for a viewer to turn it again, or to say where it
        // was taken, and its colours need no profile.
        assert_eq!(decoder.exif_metadata().unwrap(), None);
        assert_eq!(decoder.icc_profile().unwrap(), None);
    }

    #[test]
    fn a_photo_with_a_see_through_part_becomes_a_png() {
        let root = tempfile::tempdir().unwrap();
        let picture = converted(&photo(root.path(), CLEAR)).unwrap();
        assert_eq!(picture.extension, "png");
        let picture = image::load_from_memory(&picture.bytes)
            .unwrap()
            .into_rgba8();
        assert_eq!(picture.get_pixel(16, 16)[3], 0);
    }

    /// It was shown and could be edited before HEIC photos were.
    #[tokio::test]
    async fn a_jpeg_named_heic_is_shown_edited_and_sent_as_it_is() {
        let root = tempfile::tempdir().unwrap();
        let mut jpeg = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(8, 4)
            .write_to(&mut jpeg, image::ImageFormat::Jpeg)
            .unwrap();
        let jpeg = jpeg.into_inner();
        let path = photo(root.path(), &jpeg);
        assert_eq!(preview(path.clone()).await.unwrap().resolution(), [8, 4]);
        assert_eq!(*inspect(path.clone()).await.unwrap().file.bytes, *jpeg);
        let sent = convert(path).await.unwrap();
        assert_eq!((sent.bytes, sent.extension), (jpeg, "jpg"));
    }

    #[test]
    fn a_file_too_large_for_a_photo_is_not_read_whole() {
        let root = tempfile::tempdir().unwrap();
        let path = photo(root.path(), b"");
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_len(MAX_BYTES + 1).unwrap();
        assert_eq!(converted(&path).unwrap_err(), "larger than 64 MiB");
    }

    /// A named pipe nobody writes to would hold a turn for ever.
    #[cfg(unix)]
    #[test]
    fn what_is_not_a_file_is_not_opened() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("pipe.heic");
        let made = std::process::Command::new("mkfifo").arg(&path).status();
        assert!(made.unwrap().success());
        assert_eq!(converted(&path).unwrap_err(), "not a file");
    }

    #[tokio::test]
    async fn a_conversion_nobody_waits_for_keeps_its_turn_until_it_ends() {
        static ONE: Semaphore = Semaphore::const_new(1);
        let (started, on_start) = tokio::sync::oneshot::channel();
        let (finish, on_finish) = std::sync::mpsc::channel::<()>();
        let waiting = tokio::spawn(in_turn(&ONE, move || {
            let _ = started.send(());
            let _ = on_finish.recv();
            Ok(())
        }));
        on_start.await.unwrap();
        waiting.abort();
        assert!(waiting.await.unwrap_err().is_cancelled());
        assert_eq!(ONE.available_permits(), 0, "still converting");
        drop(finish);
        let next = tokio::time::timeout(std::time::Duration::from_secs(30), ONE.acquire());
        assert!(next.await.is_ok(), "the turn is given back");
    }
}
