//! A durable, account-scoped desktop unlink. No account is shown or linked
//! while there is unfinished cleanup.

use std::{fs, io, io::Read as _, path::Path};

use anyhow::{Context as _, Result};

use crate::{archive::Archive, paths::AccountDirs};

/// A replacement session must not inherit a cleanup decision made for the old
/// one, even if it was linked with an older ZapFast in the same account slot.
fn file_generation(path: &Path) -> io::Result<String> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok("missing".into()),
        Err(error) => return Err(error),
    };
    if meta.is_symlink() {
        return Err(io::Error::other("unexpected link in account storage"));
    }
    let created = meta
        .created()
        .ok()
        .and_then(|value| value.duration_since(std::time::UNIX_EPOCH).ok());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        Ok(format!("{}:{}:{created:?}", meta.dev(), meta.ino()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::{fs::OpenOptionsExt as _, io::AsRawHandle as _};
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            GetFileInformationByHandle,
        };

        // Windows may reuse creation times after a delete and recreate.
        // Use the native volume/file identity, not the timestamp alone.
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let mut info = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
        // The handle remains open through the call and the buffer matches the ABI.
        let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        // A successful call initializes the entire result.
        let info = unsafe { info.assume_init() };
        Ok(format!(
            "{}:{}:{}:{created:?}",
            info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow
        ))
    }
    #[cfg(not(any(unix, windows)))]
    Err(io::Error::other("cannot identify this device store"))
}

fn sync_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        absent_ok(fs::File::open(path).and_then(|dir| dir.sync_all()))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

fn absent_ok(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// The file is a fallback when the database cannot record a phone-initiated
/// logout. It names both physical stores and is synced before it is relied on.
fn write_fallback(dirs: &AccountDirs, session: &str) -> Result<()> {
    use std::io::Write as _;

    let archive = file_generation(&dirs.archive_db())?;
    anyhow::ensure!(archive != "missing", "cannot identify this archive");
    let mut file = tempfile::NamedTempFile::new_in(&dirs.state)?;
    writeln!(file, "{archive}\n{session}")?;
    file.as_file().sync_all()?;
    file.persist(dirs.state.join("unlink.pending"))?;
    sync_dir(&dirs.state)?;
    Ok(())
}

fn fallback(dirs: &AccountDirs) -> Result<Option<String>> {
    let path = dirs.state.join("unlink.pending");
    match fs::symlink_metadata(&path) {
        Ok(meta) => anyhow::ensure!(meta.is_file(), "invalid pending unlink file"),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    let file = fs::File::open(path)?;
    let mut value = String::new();
    file.take(512).read_to_string(&mut value)?;
    let mut lines = value.lines();
    let archive = file_generation(&dirs.archive_db())?;
    anyhow::ensure!(
        Some(archive.as_str()) == lines.next(),
        "cannot verify which archive belongs to the pending unlink"
    );
    let session = lines
        .next()
        .filter(|value| !value.is_empty())
        .context("missing device store identity in pending unlink")?;
    anyhow::ensure!(lines.next().is_none(), "invalid pending unlink record");
    Ok(Some(session.to_owned()))
}

pub(super) fn has_intent(dirs: &AccountDirs, archive: &Archive) -> Result<bool> {
    Ok(dirs.state.join("unlink.pending").try_exists()? || archive.unlink_state()?.is_some())
}

/// Start a new unlink only after recording the identity of this link. Use a
/// different durable location if writing the primary record fails.
pub(super) fn record(dirs: &AccountDirs, archive: &Archive) -> Result<()> {
    let session = file_generation(&dirs.session_db())?;
    if let Err(error) = archive.record_unlink(&format!("requested:{session}")) {
        log::warn!("could not record pending unlink in archive: {error}");
        write_fallback(dirs, &session).context("could not record pending unlink")
    } else {
        Ok(())
    }
}

/// If both records failed after an external logout, still attempt the wipe
/// while this process knows it is pending; a failed marker must not block it.
pub(super) fn finish(dirs: &AccountDirs, archive: &Archive, in_memory: bool) -> Result<bool> {
    let read_fallback = || match fallback(dirs) {
        Ok(value) => Ok(value.map(|session| format!("requested:{session}"))),
        Err(error) if in_memory => {
            log::warn!("could not read fallback unlink state: {error:#}");
            Ok(None)
        }
        Err(error) => Err(error),
    };
    let intended = match archive.unlink_state() {
        Ok(Some(value)) => Some(value),
        Ok(None) => read_fallback()?,
        Err(error) => match read_fallback()? {
            Some(value) => Some(value),
            None if in_memory => {
                log::warn!("could not read archive unlink state: {error}");
                None
            }
            None => return Err(error.into()),
        },
    };
    if intended.is_none() && !in_memory {
        return Ok(false);
    }
    let current = file_generation(&dirs.session_db())?;
    let (stage, intended) = match intended.as_deref() {
        Some(value) => value
            .split_once(':')
            .context("invalid archive unlink record")?,
        None => ("requested", current.as_str()),
    };
    anyhow::ensure!(
        matches!(stage, "requested" | "wiped"),
        "invalid archive unlink stage"
    );
    let marker = dirs.state.join("unlink.pending");
    if current != "missing" && current != intended {
        // After the atomic wipe, a different session is a replacement, not
        // data that this unlink is authorized to delete. An older ZapFast may
        // have linked it before our second phase finished.
        anyhow::ensure!(
            stage == "wiped" && !in_memory,
            "device store does not match the pending unlink; refusing to erase it"
        );
        absent_ok(fs::remove_file(&marker))?;
        sync_dir(&dirs.state)?;
        archive.complete_unlink()?;
        return Ok(false);
    }

    // This clears the old archive even for readers that predate the marker.
    // Keep the record until all filesystem cleanup succeeds too.
    archive.clear_for_unlink(&format!("wiped:{intended}"))?;
    let session = dirs.session_db();
    for suffix in ["-wal", "-shm", "-journal", ""] {
        let mut path = session.clone().into_os_string();
        path.push(suffix);
        absent_ok(fs::remove_file(path)).context("could not remove the unlinked device store")?;
    }
    sync_dir(&dirs.state)?;
    for path in [
        dirs.avatar_cache_dir(),
        dirs.media_cache_dir(),
        dirs.sticker_cache_dir(),
    ] {
        absent_ok(fs::remove_dir_all(path))
            .context("could not clear the unlinked account cache")?;
    }
    sync_dir(&dirs.cache)?;
    absent_ok(fs::remove_file(&marker))?;
    sync_dir(&dirs.state)?;
    archive.complete_unlink()?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stores() -> (tempfile::TempDir, AccountDirs, Archive) {
        let root = tempfile::tempdir().unwrap();
        let dirs = AccountDirs {
            id: crate::model::AccountId("unlink-fixture".into()),
            state: root.path().join("state"),
            cache: root.path().join("cache"),
        };
        dirs.ensure().unwrap();
        let archive = Archive::open_encrypted_for_test(&dirs.archive_db(), &[62; 32]).unwrap();
        fs::write(dirs.session_db(), b"old session").unwrap();
        archive.set_meta("me_pn", "old").unwrap();
        (root, dirs, archive)
    }

    #[test]
    fn durable_unlink_fallback_is_used_after_reopening_archive() {
        let (_root, dirs, archive) = stores();
        let session = file_generation(&dirs.session_db()).unwrap();
        write_fallback(&dirs, &session).unwrap();
        assert!(archive.unlink_state().unwrap().is_none());
        drop(archive);

        let archive = Archive::open_encrypted_for_test(&dirs.archive_db(), &[62; 32]).unwrap();
        assert!(finish(&dirs, &archive, false).unwrap());
        assert!(!dirs.session_db().exists());
        assert!(!dirs.state.join("unlink.pending").exists());
        assert!(archive.meta("me_pn").unwrap().is_none());
    }

    #[test]
    fn completed_archive_wipe_will_not_wipe_a_replacement_link() {
        let (_root, dirs, archive) = stores();
        let old = file_generation(&dirs.session_db()).unwrap();
        archive.clear_for_unlink(&format!("wiped:{old}")).unwrap();
        fs::rename(dirs.session_db(), dirs.state.join("session.old")).unwrap();
        fs::write(dirs.session_db(), b"replacement").unwrap();
        archive.set_meta("me_pn", "replacement").unwrap();

        assert!(!finish(&dirs, &archive, false).unwrap());
        assert_eq!(fs::read(dirs.session_db()).unwrap(), b"replacement");
        assert_eq!(
            archive.meta("me_pn").unwrap().as_deref(),
            Some("replacement")
        );
        assert!(archive.unlink_state().unwrap().is_none());
    }
}
