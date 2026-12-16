//! Self-update plumbing, through fastframe-update.
//!
//! whatsappRust disables automatic self-updating until this fork has its
//! own signed release pipeline and verification process (see
//! `docs/IDENTITY.md`). The configuration therefore points at this fork's
//! own repository with no publisher key, and [`updater`] refuses to run.
//! ZapFast's publisher keys and release repository are never trusted here.

pub use fastframe_update::{
    CHECK_INTERVAL, DownloadState, Installation, Kind, Prepared, Release, Source, Unsupported,
    Updater,
};
use fastframe_update::{MacConfig, ReqwestTransport, UpdateConfig};

/// whatsappRust's own (currently inactive) release configuration.
pub const CONFIG: UpdateConfig = UpdateConfig {
    legacy_names: &[],
    macos: MacConfig {
        bundle_ids: &[crate::identity::APP_ID],
        executable_names: &[crate::identity::EXECUTABLE],
        legacy_bundle_names: &[],
    },
    publisher_key: None,
    additional_publisher_keys: &[],
    ..UpdateConfig::new(
        crate::identity::REPOSITORY,
        crate::identity::DISPLAY_NAME,
        crate::identity::SLUG,
        env!("CARGO_PKG_VERSION"),
    )
};

/// An updater on the proxy-aware reqwest client, when updates are enabled.
pub fn updater() -> anyhow::Result<Updater> {
    anyhow::ensure!(
        crate::identity::UPDATES_ENABLED,
        "Self-updating is disabled in whatsappRust until its own signed release verification is ready"
    );
    crate::proxy::https_ready();
    let mut builder = reqwest::blocking::Client::builder();
    if let Some(proxy) = crate::proxy::reqwest_proxy() {
        builder = builder.proxy(proxy);
    }
    Ok(Updater::new(CONFIG, ReqwestTransport::new(builder)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_config_is_valid_and_points_at_this_fork() {
        CONFIG.validate().unwrap();
        assert_eq!(CONFIG.current_version, env!("CARGO_PKG_VERSION"));
        assert_eq!(CONFIG.repository, crate::identity::REPOSITORY);
        assert_eq!(CONFIG.slug, crate::identity::SLUG);
        assert!(CONFIG.publisher_key.is_none());
        assert!(CONFIG.legacy_names.is_empty());
    }

    #[test]
    fn the_updater_is_disabled_until_release_verification_is_ready() {
        const { assert!(!crate::identity::UPDATES_ENABLED) }
        assert!(updater().is_err());
    }
}
