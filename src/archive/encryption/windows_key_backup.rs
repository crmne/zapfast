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
pub(crate) const ARCHIVE_KEY_BACKUP_SUFFIX: &str = ".key";

fn backup_path(archive: &Path) -> PathBuf {
    let mut path = archive.as_os_str().to_os_string();
    path.push(ARCHIVE_KEY_BACKUP_SUFFIX);
    path.into()
}

/// Reads the current Windows user's protected copy, bound to the archive's
/// folder. A missing backup returns None. An unreadable backup is an error.
pub(super) fn load(archive: &Path) -> Result<Option<Zeroizing<[u8; 32]>>> {
    let protected_key = match fs::read(backup_path(archive)) {
        Ok(protected_key) => protected_key,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).context("Could not read the Windows archive key backup"),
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
        Err(error) => log::warn!("replacing an unreadable Windows archive key backup: {error:#}"),
        Ok(_) => {}
    }

    let archive_identity = super::archive_key_identity(archive)?;
    let protected_key = apply_dpapi(
        archive_key,
        archive_identity.as_bytes(),
        DpapiOperation::Protect,
    )
    .context("Could not encrypt the Windows archive key backup")?;
    let parent = archive
        .parent()
        .context("Archive has no parent directory")?;
    let mut staging = tempfile::NamedTempFile::new_in(parent)?;
    staging.write_all(protected_key.as_slice())?;
    staging.as_file().sync_all()?;
    staging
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
