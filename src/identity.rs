//! The independent whatsappRust application identity.
//!
//! This module is the fork's single place for names that must not collide
//! with the upstream ZapFast application this client is based on. Keeping
//! them together makes the branding change easy to audit and limits future
//! upstream-sync conflicts to this file plus the call sites that read it.
//!
//! Based on ZapFast, copyright Carmine Paolino (@crmne), MIT licensed.
//! Maintained by chandan0000001. See `LICENSE`, `THIRD-PARTY-NOTICES.md`,
//! and `docs/IDENTITY.md` for the full audit.

/// User-visible application name.
pub const DISPLAY_NAME: &str = "whatsappRust";
/// Executable name. Also the icon/desktop stem base on some platforms.
pub const EXECUTABLE: &str = "whatsappRust";
/// Lowercase slug for release assets, staging folders and marker files.
/// Upstream's update validator requires lowercase command names.
pub const SLUG: &str = "whatsapprust";
/// Reverse-domain application identifier. Used as the Flatpak/desktop id
/// (`<id>.desktop`), the macOS bundle identifier, and the OS keyring service.
pub const APP_ID: &str = "io.github.chandan0000001.whatsappRust";
/// Maintainer handle, as shown in packaging metadata.
pub const MAINTAINER: &str = "chandan0000001";
/// GitHub repository (`owner/name`) for this fork's own releases.
pub const REPOSITORY: &str = "chandan0000001/whatsappRust";
/// Single-instance slot name. Deliberately different from upstream's
/// `fastsapp` slot so both apps can run side by side.
pub const INSTANCE_NAME: &str = "whatsapprust";
/// Single-instance wire prefix, derived from [`INSTANCE_NAME`].
pub const INSTANCE_PREFIX: &str = "whatsapprust:";
/// Log file name inside the (isolated) state directory.
pub const LOG_FILE_NAME: &str = "whatsappRust.log";
/// Whether the built-in self-updater may contact a release source or install
/// anything. Disabled until this fork has its own signed release pipeline
/// and verification process. Manual package updates are unaffected.
pub const UPDATES_ENABLED: bool = false;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_is_independent_from_upstream() {
        assert_eq!(DISPLAY_NAME, "whatsappRust");
        assert_eq!(APP_ID, "io.github.chandan0000001.whatsappRust");
        assert!(!APP_ID.contains("paolino"));
        assert!(!APP_ID.contains("zapfast"));
        assert_ne!(INSTANCE_NAME, "fastsapp");
        assert_ne!(EXECUTABLE, "zapfast");
        assert_ne!(SLUG, "zapfast");
        assert!(INSTANCE_PREFIX.starts_with(INSTANCE_NAME));
    }

    #[test]
    fn updates_stay_disabled_until_a_verified_release_pipeline_exists() {
        const { assert!(!UPDATES_ENABLED) }
    }
}
