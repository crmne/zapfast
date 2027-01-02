//! Marks a file saved from a chat as downloaded from the internet, as
//! browsers do, so the system can warn before it runs something a stranger
//! sent (#923): the `com.apple.quarantine` attribute on macOS and the Mark of
//! the Web (the `Zone.Identifier` stream) on Windows. Linux has no equivalent.
//!
//! What the reader saves is marked, and so is every download, also in the
//! cache: **Open in another app**, and a video ZapFast cannot play, hand
//! cached files to the system. The mark names ZapFast and the time on macOS
//! and only the zone on Windows, never the chat, a number or an address. The
//! file's contents stay as they are, so ZapFast reads it as before.

use std::path::Path;

/// Marks the saved file at `path`. Best effort: a file system without a
/// place for the mark (FAT, some network shares) keeps the file unmarked,
/// and the save has still succeeded.
pub fn mark(path: &Path) {
    #[cfg(test)]
    MARKED.with_borrow_mut(|marked| marked.push(path.to_owned()));
    if let Err(error) = write_mark(path) {
        // The kind alone: the error's text could name the file.
        log::debug!(
            "could not mark a saved file as downloaded: {:?}",
            error.kind()
        );
    }
}

#[cfg(test)]
thread_local! {
    /// The files this test's thread marked, on every platform.
    static MARKED: std::cell::RefCell<Vec<std::path::PathBuf>> = const {
        std::cell::RefCell::new(Vec::new())
    };
}

/// Takes the files marked on this thread so far.
#[cfg(test)]
pub fn take_marked() -> Vec<std::path::PathBuf> {
    MARKED.take()
}

/// The attribute macOS reads: flags (downloaded, not yet approved), when, and
/// by which app, as browsers write it, without an entry in the system's list
/// of downloads.
#[cfg(any(target_os = "macos", test))]
fn quarantine(unix_seconds: u64) -> String {
    format!("0081;{unix_seconds:08x};ZapFast;")
}

#[cfg(target_os = "macos")]
fn write_mark(path: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let value = quarantine(now);
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: the path and the name end in NUL, and `value` holds the length
    // given, for the duration of the call.
    let status = unsafe {
        libc::setxattr(
            path.as_ptr(),
            c"com.apple.quarantine".as_ptr(),
            value.as_ptr().cast(),
            value.len(),
            0,
            0,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Zone 3 is the internet.
#[cfg(windows)]
const ZONE: &str = "[ZoneTransfer]\r\nZoneId=3\r\n";

/// The stream beside the file's contents that Windows keeps the mark in.
#[cfg(windows)]
fn zone_stream(path: &Path) -> std::path::PathBuf {
    let mut stream = path.as_os_str().to_owned();
    stream.push(":Zone.Identifier");
    stream.into()
}

#[cfg(windows)]
fn write_mark(path: &Path) -> std::io::Result<()> {
    std::fs::write(zone_stream(path), ZONE)
}

#[cfg(not(any(target_os = "macos", windows)))]
fn write_mark(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_cannot_be_marked_is_no_error() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("missing").join("report.pdf");
        mark(&path);
        assert!(!path.exists(), "marking makes no file");
        assert_eq!(take_marked(), [path]);
    }

    #[test]
    fn the_quarantine_names_only_the_app_and_the_time() {
        assert_eq!(quarantine(0x6500_0000), "0081;65000000;ZapFast;");
    }

    /// The system's own mark is on the file, and its contents are untouched.
    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn a_marked_picture_carries_the_mark_and_still_opens() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("photo.png");
        image::RgbImage::from_pixel(4, 4, image::Rgb([1, 2, 3]))
            .save(&path)
            .unwrap();
        let bytes = std::fs::read(&path).unwrap();
        mark(&path);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert!(image::open(&path).is_ok());
        #[cfg(windows)]
        assert_eq!(std::fs::read_to_string(zone_stream(&path)).unwrap(), ZONE);
        #[cfg(target_os = "macos")]
        {
            let shown = std::process::Command::new("/usr/bin/xattr")
                .args(["-p", "com.apple.quarantine"])
                .arg(&path)
                .output()
                .unwrap();
            let shown = String::from_utf8(shown.stdout).unwrap();
            assert!(shown.starts_with("0081;"), "{shown}");
            assert!(shown.trim_end().ends_with(";ZapFast;"), "{shown}");
        }
    }
}
