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

/// Developer and maintainer shown in About/Settings.
pub const DEVELOPER_NAME: &str = "Chandan";
/// Maintainer's GitHub handle.
pub const GITHUB_HANDLE: &str = "chandan0000001";
/// Maintainer's GitHub profile. Opened only when the user clicks a link.
pub const GITHUB_PROFILE_URL: &str = "https://github.com/chandan0000001";
/// This fork's repository web URL.
pub const REPOSITORY_URL: &str = "https://github.com/chandan0000001/whatsappRust";
/// Maintainer's Telegram handle.
pub const TELEGRAM_HANDLE: &str = "@coder_chandan";
/// Maintainer's Telegram URL. Opened only when the user clicks a link.
pub const TELEGRAM_URL: &str = "https://t.me/coder_chandan";
/// Original project this fork is based on.
pub const ORIGINAL_DISPLAY_NAME: &str = "ZapFast";
/// Original author, whose copyright is preserved.
pub const ORIGINAL_AUTHOR: &str = "Carmine Paolino";
/// Original author's GitHub handle.
pub const ORIGINAL_HANDLE: &str = "@crmne";
/// Original author's GitHub profile.
pub const ORIGINAL_PROFILE_URL: &str = "https://github.com/crmne";
/// Original project repository.
pub const ORIGINAL_REPOSITORY_URL: &str = "https://github.com/crmne/zapfast";
/// Licence name shown in About.
pub const LICENSE_NAME: &str = "MIT";
/// Third-party notices in this repository.
pub const THIRD_PARTY_NOTICES_URL: &str =
    "https://github.com/chandan0000001/whatsappRust/blob/main/THIRD-PARTY-NOTICES.md";
/// Running application version, from the crate version at build time.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Integrated upstream revision at build time, embedded by `build.rs`
/// from the `upstream` remote-tracking ref, falling back to the
/// documented fork base (`UPSTREAM.md`) when git is unavailable.
pub const UPSTREAM_REVISION: &str = match option_env!("WHATSAPPRUST_UPSTREAM_REVISION") {
    Some(revision) => revision,
    None => "1926cd8dfcf3c35707b6bdf7444ef3ffec6fb7a2",
};
/// Fork revision this binary was built from, embedded by `build.rs`.
pub const BUILD_REVISION: &str = match option_env!("WHATSAPPRUST_BUILD_REVISION") {
    Some(revision) => revision,
    None => "unknown",
};

/// Short display form of a full revision (first seven characters), or the
/// whole string when it is already short.
pub fn short_revision(revision: &str) -> &str {
    let mut chars = revision.char_indices();
    match chars.nth(7) {
        Some((at, _)) => &revision[..at],
        None => revision,
    }
}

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

    #[test]
    fn attribution_links_are_https_and_complete() {
        for url in [
            GITHUB_PROFILE_URL,
            REPOSITORY_URL,
            TELEGRAM_URL,
            ORIGINAL_PROFILE_URL,
            ORIGINAL_REPOSITORY_URL,
            THIRD_PARTY_NOTICES_URL,
        ] {
            assert!(url.starts_with("https://"), "{url}");
        }
        assert_eq!(DEVELOPER_NAME, "Chandan");
        assert_eq!(TELEGRAM_HANDLE, "@coder_chandan");
        assert_eq!(ORIGINAL_AUTHOR, "Carmine Paolino");
        assert!(!VERSION.is_empty());
        assert!(UPSTREAM_REVISION.len() >= 7);
        assert_eq!(short_revision(UPSTREAM_REVISION).len(), 7);
        assert_eq!(short_revision("abc"), "abc");
    }

    #[test]
    fn embedded_revisions_match_git_checkout() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let Ok(head) = std::process::Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(root)
            .output()
        else {
            return;
        };
        if head.status.success() && option_env!("WHATSAPPRUST_BUILD_REVISION").is_some() {
            let expected = String::from_utf8_lossy(&head.stdout).trim().to_owned();
            if !expected.is_empty() {
                assert_eq!(BUILD_REVISION, expected);
            }
        }
        let Ok(base) = std::process::Command::new("git")
            .args(["merge-base", "HEAD", "refs/remotes/upstream/main"])
            .current_dir(root)
            .output()
        else {
            return;
        };
        if base.status.success() {
            let expected = String::from_utf8_lossy(&base.stdout).trim().to_owned();
            if !expected.is_empty() {
                assert_eq!(UPSTREAM_REVISION, expected);
            }
        }
    }
}
