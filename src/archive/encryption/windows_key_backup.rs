//! Windows DPAPI backup of a verified SQLCipher archive key.

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    ptr::{NonNull, null, null_mut},
    slice,
};

use anyhow::{Context, Result};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    },
};
use zeroize::{Zeroize, Zeroizing};

/// Appended to the archive's filename so Start over can keep the protected key
/// beside the renamed archive.
const ARCHIVE_KEY_BACKUP_SUFFIX: &str = ".key";

fn backup_path(archive: &Path) -> PathBuf {
    let mut path = archive.as_os_str().to_os_string();
    path.push(ARCHIVE_KEY_BACKUP_SUFFIX);
    path.into()
}

/// Reads the encrypted backup bytes without interpreting them. Start over must
/// preserve even a backup that Windows cannot decrypt in the current profile.
fn read_protected_key(backup: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(backup) {
        Ok(protected_key) => Ok(Some(protected_key)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Stages and flushes a backup in the destination folder for an atomic save.
/// The caller chooses whether it owns an existing file at the destination.
fn stage_protected_key(
    archive: &Path,
    protected_key: &[u8],
) -> io::Result<tempfile::NamedTempFile> {
    let parent = archive
        .parent()
        .ok_or_else(|| io::Error::other("Archive has no parent directory"))?;
    let mut staging = tempfile::NamedTempFile::new_in(parent)?;
    staging.write_all(protected_key)?;
    staging.as_file().sync_all()?;
    Ok(staging)
}

/// Gives the old archive a protected key copy before its database is renamed.
/// Retaining the live backup until then keeps both sides recoverable if ZapFast
/// exits during Start over. The renamed archive remains in the same folder,
/// where DPAPI can still use the original archive folder identity.
fn copy_backup_for_renamed_archive(
    active_backup: &Path,
    renamed_archive: &Path,
) -> io::Result<Option<PathBuf>> {
    let Some(protected_key) = read_protected_key(active_backup)? else {
        return Ok(None);
    };
    let renamed_backup = backup_path(renamed_archive);
    stage_protected_key(renamed_archive, &protected_key)?
        .persist_noclobber(&renamed_backup)
        .map_err(|error| error.error)?;
    Ok(Some(renamed_backup))
}

/// Moves the archive database during Start over. The old key copy is flushed
/// before the database moves. A failed move leaves the active archive and its
/// backup in place.
pub(crate) fn move_archive_with_key_backup(
    archive: &Path,
    renamed_archive: &Path,
) -> io::Result<()> {
    let active_backup = backup_path(archive);
    let renamed_backup = copy_backup_for_renamed_archive(&active_backup, renamed_archive)?;
    let database_move = fs::rename(archive, renamed_archive);
    if let Some(renamed_backup) = renamed_backup {
        let duplicate_backup = if database_move.is_ok() {
            active_backup
        } else {
            renamed_backup
        };
        if let Err(error) = fs::remove_file(duplicate_backup)
            && error.kind() != io::ErrorKind::NotFound
        {
            log::warn!("could not remove a duplicate Windows archive key backup: {error}");
        }
    }
    database_move
}

/// Reads the current Windows user's protected copy, bound to the archive's
/// folder. A missing backup returns None. An unreadable backup is an error.
pub(super) fn load(archive: &Path) -> Result<Option<Zeroizing<[u8; 32]>>> {
    let Some(protected_key) = read_protected_key(&backup_path(archive))
        .context("Could not read the Windows archive key backup")?
    else {
        return Ok(None);
    };
    let archive_identity = super::archive_key_identity(archive)?;
    let decrypted = apply_dpapi(
        &protected_key,
        archive_identity.as_bytes(),
        DpapiOperation::Unprotect,
    )
    .context("Could not decrypt the Windows archive key backup")?;
    let mut archive_key = Zeroizing::new([0; 32]);
    anyhow::ensure!(
        decrypted.as_slice().len() == archive_key.len(),
        "The Windows archive key backup is invalid"
    );
    archive_key.copy_from_slice(decrypted.as_slice());
    Ok(Some(archive_key))
}

/// Saves the verified archive key as a current-user DPAPI blob. The existing
/// backup stays in place until its replacement is written and flushed.
pub(super) fn save(archive: &Path, archive_key: &[u8; 32]) -> Result<()> {
    match load(archive) {
        Ok(Some(saved_key)) if saved_key.as_ref() == archive_key => return Ok(()),
        Err(error) => {
            log::warn!("the existing Windows archive key backup is unreadable: {error:#}")
        }
        Ok(_) => {}
    }

    let archive_identity = super::archive_key_identity(archive)?;
    let protected_key = apply_dpapi(
        archive_key,
        archive_identity.as_bytes(),
        DpapiOperation::Protect,
    )
    .context("Could not encrypt the Windows archive key backup")?;
    stage_protected_key(archive, protected_key.as_slice())?
        .persist(backup_path(archive))
        .map_err(|error| error.error)?;
    Ok(())
}

enum DpapiOperation {
    Protect,
    Unprotect,
}

/// Owns an output buffer allocated by DPAPI. Unprotected key bytes are
/// cleared before returning their allocation to Windows.
struct DpapiOutput {
    bytes: NonNull<u8>,
    len: usize,
}

impl DpapiOutput {
    /// Borrows the Windows allocation for as long as its owner is alive.
    fn as_slice(&self) -> &[u8] {
        // SAFETY: DPAPI returned this buffer with its byte count.
        unsafe { slice::from_raw_parts(self.bytes.as_ptr(), self.len) }
    }
}

impl Drop for DpapiOutput {
    fn drop(&mut self) {
        // SAFETY: The buffer is still owned here and DPAPI allocated it with LocalAlloc.
        unsafe {
            slice::from_raw_parts_mut(self.bytes.as_ptr(), self.len).zeroize();
            LocalFree(self.bytes.as_ptr().cast());
        }
    }
}

/// Borrows an input slice for DPAPI's C interface, which uses a mutable
/// pointer for both readonly inputs and Windows-allocated outputs.
fn borrow_dpapi_input(bytes: &[u8]) -> Result<CRYPT_INTEGER_BLOB> {
    Ok(CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(bytes.len())?,
        pbData: bytes.as_ptr().cast_mut(),
    })
}

/// Runs DPAPI without UI. Default protection is tied to the Windows user,
/// and the extra entropy binds the protected bytes to the archive folder.
fn apply_dpapi(bytes: &[u8], entropy: &[u8], operation: DpapiOperation) -> Result<DpapiOutput> {
    let input = borrow_dpapi_input(bytes)?;
    let entropy = borrow_dpapi_input(entropy)?;
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: Both input slices outlive the call and DPAPI only reads them.
    // The output pointer is writable and optional parameters are null.
    let succeeded = unsafe {
        match operation {
            DpapiOperation::Protect => CryptProtectData(
                &input,
                null(),
                &entropy,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            ),
            DpapiOperation::Unprotect => CryptUnprotectData(
                &input,
                null_mut(),
                &entropy,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            ),
        }
    };
    if succeeded == 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(DpapiOutput {
        bytes: NonNull::new(output.pbData).context("Windows returned an empty DPAPI buffer")?,
        len: output.cbData as usize,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_old_backup_survives_interruption_after_the_database_move() {
        let folder = tempfile::tempdir().unwrap();
        let archive = folder.path().join("archive.db");
        let renamed_archive = folder.path().join("archive-unreadable.db");
        fs::write(&archive, b"archive fixture").unwrap();
        save(&archive, &[7; 32]).unwrap();

        copy_backup_for_renamed_archive(&backup_path(&archive), &renamed_archive).unwrap();
        assert!(load(&archive).unwrap().unwrap().as_ref() == [7; 32]);
        fs::rename(&archive, &renamed_archive).unwrap();

        // A restart can reuse archive.db before the duplicate backup is removed.
        save(&archive, &[8; 32]).unwrap();
        assert!(load(&renamed_archive).unwrap().unwrap().as_ref() == [7; 32]);
        assert!(load(&archive).unwrap().unwrap().as_ref() == [8; 32]);
    }

    #[test]
    fn a_failed_database_rename_leaves_the_original_backup_retryable() {
        use std::os::windows::fs::OpenOptionsExt;

        let folder = tempfile::tempdir().unwrap();
        let archive = folder.path().join("archive.db");
        let renamed_archive = folder.path().join("archive-unreadable.db");
        fs::write(&archive, b"archive fixture").unwrap();
        save(&archive, &[7; 32]).unwrap();
        let busy_archive = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&archive)
            .unwrap();
        assert!(move_archive_with_key_backup(&archive, &renamed_archive).is_err());
        assert!(load(&archive).unwrap().unwrap().as_ref() == [7; 32]);
        assert!(!backup_path(&renamed_archive).exists());
        drop(busy_archive);

        move_archive_with_key_backup(&archive, &renamed_archive).unwrap();
        assert_eq!(fs::read(&renamed_archive).unwrap(), b"archive fixture");
        assert!(load(&renamed_archive).unwrap().unwrap().as_ref() == [7; 32]);
        assert!(!backup_path(&archive).exists());
    }
}
