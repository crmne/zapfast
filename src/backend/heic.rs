//! HEIC and HEIF photos, the format iPhones shoot in. WhatsApp shows them only
//! as documents, so one that is attached becomes a picture it does show,
//! before it is reviewed and sent.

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

/// Converts a staged photo and writes the result in `dir`, answering with the
/// file to stage in its place, or `None` when it cannot be converted. `dir`
/// must exist: unlinking the account removes it, and nothing is written then.
pub async fn convert_into(path: PathBuf, dir: PathBuf) -> Option<PathBuf> {
    in_turn(&TURNS, move || write(&path, &dir)).await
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

fn converted(path: &Path) -> Result<Edited, String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(MAX_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(format!("larger than {} MB", MAX_BYTES / (1024 * 1024)));
    }
    picture_edit::encode(&crate::bounded_image::decode_heic(&bytes)?)
}

/// The name comes from the picture's own bytes, so a file already there is
/// this one, whole, and may be in use by another attachment.
fn write(path: &Path, dir: &Path) -> Result<PathBuf, String> {
    let picture = converted(path)?;
    if !dir.is_dir() {
        return Err("the account's media cache is gone".to_owned());
    }
    let name = super::sticker_store::content_hash(&picture.bytes);
    let target = dir.join(format!("{name}.{}", picture.extension));
    if !target.is_file() {
        fastframe_file::write(&target, picture.bytes).map_err(|error| error.to_string())?;
    }
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageDecoder;

    const ROTATED: &[u8] = include_bytes!("../../tests/fixtures/heic/rotated.heic");
    const CLEAR: &[u8] = include_bytes!("../../tests/fixtures/heic/clear.heic");

    /// Writes `bytes` as a photo, answering with its path and a folder for
    /// what comes out of it.
    fn photo(root: &Path, bytes: &[u8]) -> (PathBuf, PathBuf) {
        let path = root.join("IMG_0001.HEIC");
        std::fs::write(&path, bytes).unwrap();
        let dir = root.join("edited");
        std::fs::create_dir_all(&dir).unwrap();
        (path, dir)
    }

    #[test]
    fn a_photo_becomes_a_plain_upright_jpeg_named_by_its_content() {
        let root = tempfile::tempdir().unwrap();
        let (path, dir) = photo(root.path(), ROTATED);
        let written = write(&path, &dir).unwrap();
        let bytes = std::fs::read(&written).unwrap();
        let name = crate::backend::sticker_store::content_hash(&bytes);
        assert_eq!(written, dir.join(format!("{name}.jpg")));
        let mut decoder =
            image::codecs::jpeg::JpegDecoder::new(std::io::Cursor::new(&bytes)).unwrap();
        assert_eq!(decoder.dimensions(), (64, 96), "turned upright");
        // No tag is left for a viewer to turn it again, or to say where it
        // was taken, and its colours need no profile.
        assert_eq!(decoder.exif_metadata().unwrap(), None);
        assert_eq!(decoder.icc_profile().unwrap(), None);
        // Attached again, it is the same file, and nothing else is left.
        assert_eq!(write(&path, &dir).unwrap(), written);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    }

    #[test]
    fn a_photo_with_a_see_through_part_becomes_a_png() {
        let root = tempfile::tempdir().unwrap();
        let (path, dir) = photo(root.path(), CLEAR);
        let written = write(&path, &dir).unwrap();
        assert_eq!(written.extension().unwrap(), "png");
        let picture = image::open(written).unwrap().into_rgba8();
        assert_eq!(picture.get_pixel(16, 16)[3], 0);
    }

    #[test]
    fn a_photo_that_cannot_be_read_leaves_nothing_behind() {
        let root = tempfile::tempdir().unwrap();
        for bytes in [&ROTATED[..ROTATED.len() / 2], b"not a photo", b""] {
            let (path, dir) = photo(root.path(), bytes);
            assert!(write(&path, &dir).is_err());
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        }
    }

    #[test]
    fn a_file_too_large_for_a_photo_is_not_read_whole() {
        let root = tempfile::tempdir().unwrap();
        let (path, _) = photo(root.path(), b"");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(MAX_BYTES + 1).unwrap();
        assert_eq!(converted(&path).unwrap_err(), "larger than 64 MB");
    }

    #[test]
    fn a_photo_of_an_account_unlinked_meanwhile_is_not_written() {
        let root = tempfile::tempdir().unwrap();
        let (path, dir) = photo(root.path(), ROTATED);
        std::fs::remove_dir(&dir).unwrap();
        assert!(write(&path, &dir).is_err());
        assert!(!dir.exists());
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
