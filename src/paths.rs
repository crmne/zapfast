//! Where ZapFast keeps its files.
//!
//! Configuration, session state, and caches use separate standard platform
//! directories. Clearing a cache does not remove device keys.

use std::path::{Path, PathBuf};

use directories::ProjectDirs;

use crate::model::AccountId;

#[derive(Clone, Debug)]
pub struct AppDirs {
    pub config: PathBuf,
    pub state: PathBuf,
    pub cache: PathBuf,
    /// Per-user directory for the single-instance lock and control socket.
    pub runtime: PathBuf,
    // Account IDs start at 1 in each state tree. Keep their files separate
    // when a custom state tree still uses the standard config or cache root.
    roster_name: Option<String>,
    cache_namespace: Option<String>,
}

// Resolve the existing prefix even before the first launch creates the leaf.
// An alias of a default must participate in the same legacy migration.
fn destination(path: &Path) -> PathBuf {
    for parent in path.ancestors() {
        if let Ok(mut real) = parent.canonicalize() {
            // A missing component can be cancelled by ".." before the
            // directory exists. Resolve any links we reach again afterwards.
            for part in path.strip_prefix(parent).unwrap().components() {
                if part == std::path::Component::ParentDir {
                    real.pop();
                } else {
                    real.push(part);
                    if let Ok(resolved) = real.canonicalize() {
                        real = resolved;
                    }
                }
            }
            return real;
        }
    }
    path.to_owned()
}

impl AppDirs {
    pub fn discover() -> Self {
        Self::platform_dirs().with_overrides(|key| std::env::var_os(key))
    }

    fn platform_dirs() -> Self {
        match Self::of("zapfast") {
            Some(dirs) => dirs,
            None => {
                let fallback = std::env::current_dir().unwrap_or_default();
                Self {
                    config: fallback.join("zapfast-config"),
                    state: fallback.join("zapfast-state"),
                    cache: fallback.join("zapfast-cache"),
                    runtime: fallback.join("zapfast-run"),
                    roster_name: None,
                    cache_namespace: None,
                }
            }
        }
    }

    fn with_overrides(mut self, lookup: impl Fn(&str) -> Option<std::ffi::OsString>) -> Self {
        let defaults = self.clone();
        // Apply overrides only to the current app, never to migration sources.
        for (key, dir) in [
            ("ZAPFAST_CONFIG_DIR", &mut self.config),
            ("ZAPFAST_STATE_DIR", &mut self.state),
            ("ZAPFAST_CACHE_DIR", &mut self.cache),
        ] {
            if let Some(path) = lookup(key).map(PathBuf::from).filter(|p| p.is_absolute())
                && destination(&path) != destination(dir)
            {
                *dir = path;
            }
        }
        if self.state != defaults.state {
            use sha2::{Digest, Sha256};
            let state = destination(&self.state);
            let hash = Sha256::digest(state.as_os_str().as_encoded_bytes());
            let key: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
            if self.config == defaults.config {
                self.roster_name = Some(format!("accounts-{key}.json"));
            }
            if self.cache == defaults.cache {
                self.cache_namespace = Some(format!("state-{key}"));
            }
        }
        if self.cache_namespace.is_none()
            && (self.cache != defaults.cache || self.state != defaults.state)
            && destination(&self.cache) == destination(&self.state)
        {
            // Saved stickers and cached phone stickers both use "stickers".
            self.cache_namespace = Some("zapfast-cache".into());
        }
        self
    }

    fn cache_root(&self) -> PathBuf {
        match &self.cache_namespace {
            Some(name) => self.cache.join(name),
            None => self.cache.clone(),
        }
    }

    /// Standard platform directories for the app.
    fn of(name: &str) -> Option<Self> {
        let project = ProjectDirs::from("me", "paolino", name)?;
        let state = project
            .state_dir()
            .map(|path| path.to_path_buf())
            .unwrap_or_else(|| project.data_local_dir().to_path_buf());
        Some(Self {
            config: project.config_dir().to_path_buf(),
            runtime: runtime_dir(&project, &state),
            roster_name: None,
            cache_namespace: None,
            state,
            cache: project.cache_dir().to_path_buf(),
        })
    }

    /// Adopts earlier names, newest first, without replacing existing data.
    /// Call only after acquiring the instance guard, and never for demo runs.
    pub fn adopt_previous_names(&self) -> std::io::Result<()> {
        // Only the app's own directories move. eframe's `app.ron` stays where
        // it is: ZapFast keeps its window in the settings and builds no eframe
        // storage to read that file (#874).
        let defaults = Self::platform_dirs();
        for name in ["fastsapp", "fastwhatsapp"] {
            if let Some(old) = Self::of(name) {
                self.adopt(&old, &defaults)?;
            }
        }
        Ok(())
    }

    fn adopt(&self, old: &Self, defaults: &Self) -> std::io::Result<()> {
        // Overrides select independent locations. Never move a legacy profile
        // onto another volume or split a shared macOS folder between them.
        // If either shared path still uses the default, the whole directory
        // stays together at that default, just as on an ordinary upgrade.
        for (from, default, selected) in [
            (&old.config, &defaults.config, &self.config),
            (&old.state, &defaults.state, &self.state),
            (&old.cache, &defaults.cache, &self.cache),
        ] {
            if selected == default {
                adopt_directory(from, default)?;
            }
        }
        Ok(())
    }

    fn skips_single_account(&self, defaults: &Self) -> bool {
        self.state != defaults.state
            && (defaults.session_db().is_file() || defaults.archive_db().is_file())
            && !defaults.account(&AccountId::first()).session_db().exists()
            && !self.session_db().exists()
            && !self.archive_db().exists()
            && !self.state.join("accounts").exists()
    }

    /// Places all data under one directory for tests and temporary runs.
    pub fn under(root: &std::path::Path) -> Self {
        Self {
            config: root.join("config"),
            state: root.join("state"),
            cache: root.join("cache"),
            runtime: root.join("run"),
            roster_name: None,
            cache_namespace: None,
        }
    }

    pub fn settings_file(&self) -> PathBuf {
        self.config.join("settings.json")
    }

    /// Ordered list of account ids and the active one.
    pub fn accounts_file(&self) -> PathBuf {
        self.config
            .join(self.roster_name.as_deref().unwrap_or("accounts.json"))
    }

    pub fn account(&self, id: &AccountId) -> AccountDirs {
        assert!(
            AccountId::is_safe(id.as_str()),
            "account id is not a safe folder name"
        );
        AccountDirs {
            id: id.clone(),
            state: self.state.join("accounts").join(id.as_str()),
            cache: self.cache_root().join("accounts").join(id.as_str()),
        }
    }

    /// Session files at the app root, used by tests that have not moved into
    /// `accounts/<id>/`.
    pub fn as_account(&self) -> AccountDirs {
        AccountDirs {
            id: AccountId::first(),
            state: self.state.clone(),
            cache: self.cache_root(),
        }
    }

    /// Moves a single-account layout (databases at the root of the state
    /// directory) into `accounts/1/`.
    ///
    /// The archive is the only copy of the history, so nothing moves unless
    /// all of it can: a file already waiting at the destination stops the
    /// move before anything changes, and an encrypted archive moves only once
    /// its keyring key has been copied to the new folder's identity and read
    /// back. SQLite's side files move before their database, so an
    /// interrupted move is finished by the next start rather than leaving a
    /// write-ahead log behind.
    ///
    /// When the account folder already holds a linked session, the files at
    /// the root are not a setup waiting to move: nothing here writes there,
    /// so a build from before 0.19 made them after the move (#620). Both stay
    /// as they are and the account folder is the one used.
    pub fn adopt_single_account(&self) -> std::io::Result<()> {
        if self.skips_single_account(&Self::platform_dirs()) {
            log::warn!(
                "ZAPFAST_STATE_DIR selects a new profile. The single-account setup in the default \
                 location is untouched. Unset ZAPFAST_STATE_DIR and restart to upgrade it."
            );
        }
        self.adopt_single_account_with(|from, to| {
            crate::archive::copy_archive_key(from, to)
                .map_err(|error| std::io::Error::other(format!("{error:#}")))
        })
    }

    fn adopt_single_account_with(
        &self,
        copy_key: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        // Side files first: a database is only moved after its log.
        const DATABASES: [&str; 8] = [
            "session.db-wal",
            "session.db-shm",
            "session.db-journal",
            "session.db",
            "archive.db-wal",
            "archive.db-shm",
            "archive.db-journal",
            "archive.db",
        ];
        let pending: Vec<&str> = DATABASES
            .into_iter()
            .filter(|name| self.state.join(name).exists())
            .collect();
        let dest = self.account(&AccountId::first());
        if !pending.is_empty() && dest.session_db().exists() {
            log::warn!(
                "single-account files beside a linked account folder are left alone: an older \
                 ZapFast may still be installed"
            );
            return Ok(());
        }
        if !pending.is_empty() {
            self.adopt_databases(&dest, &pending, copy_key)?;
        }
        // Caches and pictures carry no key; an interrupted move finishes here.
        adopt_directory(&self.state.join("stickers"), &dest.saved_sticker_dir())?;
        adopt_directory(&self.cache_root().join("media"), &dest.media_cache_dir())?;
        adopt_directory(&self.cache_root().join("avatars"), &dest.avatar_cache_dir())?;
        adopt_directory(
            &self.cache_root().join("stickers"),
            &dest.sticker_cache_dir(),
        )?;
        for extension in ["jpg", "png", "webp", "gif"] {
            move_file(
                &self.state.join(format!("wallpaper.{extension}")),
                &dest.wallpaper_file(extension),
            )?;
        }
        Ok(())
    }

    fn adopt_databases(
        &self,
        dest: &AccountDirs,
        pending: &[&str],
        copy_key: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        dest.ensure()?;
        // Refuse to mix two setups. Only an unrelated earlier file can be in
        // the way: a rename leaves nothing behind at its source.
        let mut blocked: Vec<PathBuf> = pending
            .iter()
            .map(|name| dest.state.join(name))
            .filter(|to| to.exists())
            .collect();
        if self.state.join("stickers").is_dir() && dest.saved_sticker_dir().exists() {
            blocked.push(dest.saved_sticker_dir());
        }
        if !blocked.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!(
                    "{} holds a single-account setup, but {} already exists. Nothing was moved; move one of them away and start ZapFast again",
                    self.state.display(),
                    blocked[0].display()
                ),
            ));
        }
        let legacy_archive = self.state.join("archive.db");
        if legacy_archive.exists() {
            copy_key(&legacy_archive, &dest.archive_db()).map_err(|error| {
                std::io::Error::other(format!(
                    "Could not move the archive's key to the new account folder, so the archive was left where it is: {error}"
                ))
            })?;
        }
        for name in pending {
            std::fs::rename(self.state.join(name), dest.state.join(name))?;
        }
        // Make the renames durable before anything opens the databases.
        #[cfg(unix)]
        for dir in [&self.state, &dest.state] {
            std::fs::File::open(dir)?.sync_all()?;
        }
        Ok(())
    }

    /// whatsapp-rust device identity, Signal sessions, and state keys.
    /// Deleting this database unlinks the computer.
    pub fn session_db(&self) -> PathBuf {
        self.state.join("session.db")
    }

    /// Local message archive.
    pub fn archive_db(&self) -> PathBuf {
        self.state.join("archive.db")
    }

    /// Current-run log, replaced at startup.
    pub fn log_file(&self) -> PathBuf {
        self.state.join("zapfast.log")
    }

    /// Panic log written before process exit.
    pub fn panic_log(&self) -> PathBuf {
        self.state.join("panic.log")
    }

    /// Downloaded attachments keyed by message id.
    pub fn media_cache_dir(&self) -> PathBuf {
        self.cache_root().join("media")
    }

    /// Profile pictures keyed by chat.
    pub fn avatar_cache_dir(&self) -> PathBuf {
        self.cache_root().join("avatars")
    }

    /// Recent phone stickers keyed by file hash.
    pub fn sticker_cache_dir(&self) -> PathBuf {
        self.cache_root().join("stickers")
    }

    /// Saved stickers keyed by content hash. These are user data, not cache.
    pub fn saved_sticker_dir(&self) -> PathBuf {
        self.state.join("stickers")
    }

    /// ZapFast's copy of the chosen chat wallpaper image. User data, so it
    /// sits beside saved stickers rather than in the cache.
    pub fn wallpaper_file(&self, extension: &str) -> PathBuf {
        self.state.join(format!("wallpaper.{extension}"))
    }

    /// Cached profile-picture path. `full` selects the info-dialog size.
    pub fn avatar_file(&self, id: &str, full: bool) -> PathBuf {
        let stem: String = id
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        self.avatar_cache_dir()
            .join(format!("{stem}{}.jpg", if full { "-full" } else { "" }))
    }

    pub fn ensure(&self) -> std::io::Result<()> {
        for dir in [&self.config, &self.state, &self.cache] {
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true);
            // Create new directories privately, even with a permissive umask.
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(dir)?;
            restrict_directory(dir)?;
        }
        Ok(())
    }
}

/// Per-account session, archive, stickers, and caches.
#[derive(Clone, Debug)]
pub struct AccountDirs {
    pub id: AccountId,
    pub state: PathBuf,
    pub cache: PathBuf,
}

impl AccountDirs {
    pub fn ensure(&self) -> std::io::Result<()> {
        for dir in [&self.state, &self.cache] {
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(dir)?;
            restrict_directory(dir)?;
        }
        Ok(())
    }

    /// whatsapp-rust device identity. Deleting this database unlinks the account.
    pub fn session_db(&self) -> PathBuf {
        self.state.join("session.db")
    }

    pub fn archive_db(&self) -> PathBuf {
        self.state.join("archive.db")
    }

    pub fn settings_file(&self) -> PathBuf {
        self.state.join("settings.json")
    }

    pub fn media_cache_dir(&self) -> PathBuf {
        self.cache.join("media")
    }

    pub fn avatar_cache_dir(&self) -> PathBuf {
        self.cache.join("avatars")
    }

    pub fn sticker_cache_dir(&self) -> PathBuf {
        self.cache.join("stickers")
    }

    pub fn saved_sticker_dir(&self) -> PathBuf {
        self.state.join("stickers")
    }

    /// ZapFast's copy of the chosen chat wallpaper image for this account.
    pub fn wallpaper_file(&self, extension: &str) -> PathBuf {
        self.state.join(format!("wallpaper.{extension}"))
    }

    pub fn avatar_file(&self, id: &str, full: bool) -> PathBuf {
        let stem: String = id
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        self.avatar_cache_dir()
            .join(format!("{stem}{}.jpg", if full { "-full" } else { "" }))
    }
}

fn move_file(from: &Path, to: &Path) -> std::io::Result<()> {
    if from.exists() && !to.try_exists()? {
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::rename(from, to)?;
    }
    Ok(())
}

#[cfg(unix)]
fn restrict_directory(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn restrict_directory(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Private directory for the instance lock and control channel. Uses
/// `$XDG_RUNTIME_DIR` where there is one. Elsewhere the directory sits
/// beside the state directory rather than inside it, because the state
/// directory must not exist before an earlier name's data is adopted.
fn runtime_dir(project: &ProjectDirs, state: &Path) -> PathBuf {
    // Flatpak gives each sandbox a private runtime directory and shares only
    // this one between instances of the app.
    #[cfg(target_os = "linux")]
    if let (Some(runtime), Some(id)) = (
        project.runtime_dir().and_then(Path::parent),
        std::env::var_os("FLATPAK_ID"),
    ) {
        return runtime.join("app").join(id);
    }
    if let Some(runtime) = project.runtime_dir() {
        return runtime.to_path_buf();
    }
    let mut name = state.file_name().unwrap_or_default().to_os_string();
    name.push(".run");
    state.with_file_name(name)
}

/// Rename whole directories so SQLite databases travel with their WAL files.
/// A failed move stops startup before empty replacement directories are made.
fn adopt_directory(from: &Path, to: &Path) -> std::io::Result<()> {
    if from.is_dir() && !to.try_exists()? {
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::rename(from, to)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_overrides_are_independent_and_leave_runtime_alone() {
        let root = tempfile::tempdir().unwrap();
        let defaults = AppDirs::under(root.path());
        let base = root.path().join("zapfast overrides");
        for key in [
            "ZAPFAST_CONFIG_DIR",
            "ZAPFAST_STATE_DIR",
            "ZAPFAST_CACHE_DIR",
        ] {
            let dirs = defaults
                .clone()
                .with_overrides(|name| (key == name).then(|| base.clone().into()));
            assert_eq!(dirs.runtime, defaults.runtime);
            for (name, actual, default) in [
                ("ZAPFAST_CONFIG_DIR", &dirs.config, &defaults.config),
                ("ZAPFAST_STATE_DIR", &dirs.state, &defaults.state),
                ("ZAPFAST_CACHE_DIR", &dirs.cache, &defaults.cache),
            ] {
                assert_eq!(actual, if name == key { &base } else { default });
            }
        }
    }

    #[test]
    fn independent_state_trees_do_not_share_rosters_or_default_media() {
        let root = tempfile::tempdir().unwrap();
        let defaults = AppDirs::under(root.path());
        let profile = |name: &str| {
            defaults.clone().with_overrides(|key| {
                (key == "ZAPFAST_STATE_DIR").then(|| root.path().join(name).into())
            })
        };
        let one = profile("one");
        let two = profile("two");
        let id = AccountId::first();
        assert_eq!(
            one.accounts_file().parent(),
            Some(defaults.config.as_path())
        );
        for other in [&defaults, &two] {
            assert_ne!(one.accounts_file(), other.accounts_file());
            assert_ne!(
                one.account(&id).media_cache_dir(),
                other.account(&id).media_cache_dir()
            );
        }
        one.ensure().unwrap();
        assert_eq!(one.accounts_file(), profile("one").accounts_file());
        assert_eq!(one.account(&id).cache, profile("one").account(&id).cache);
    }

    #[test]
    fn state_identity_survives_creation_of_a_missing_parent_before_dot_dot() {
        let root = tempfile::tempdir().unwrap();
        let defaults = AppDirs::under(root.path());
        let discover = |path: &str| {
            defaults.clone().with_overrides(|key| {
                (key == "ZAPFAST_STATE_DIR").then(|| root.path().join(path).into())
            })
        };
        let before = discover("missing/../profile");
        let direct = discover("profile");
        let id = AccountId::first();
        assert_eq!(before.accounts_file(), direct.accounts_file());
        assert_eq!(before.account(&id).cache, direct.account(&id).cache);
        before.ensure().unwrap();
        let after = discover("missing/../profile");
        assert_eq!(before.accounts_file(), after.accounts_file());
        assert_eq!(before.account(&id).cache, after.account(&id).cache);
    }

    #[test]
    fn coincident_cache_and_state_keep_phone_stickers_out_of_favourites() {
        let root = tempfile::tempdir().unwrap();
        let defaults = AppDirs::under(root.path());
        for shared in [
            &defaults.state,
            &defaults.cache,
            &root.path().join("shared"),
        ] {
            let dirs = defaults.clone().with_overrides(|key| {
                matches!(key, "ZAPFAST_STATE_DIR" | "ZAPFAST_CACHE_DIR")
                    .then(|| shared.clone().into())
            });
            let account = dirs.account(&AccountId::first());
            assert_ne!(dirs.saved_sticker_dir(), dirs.sticker_cache_dir());
            assert_ne!(account.saved_sticker_dir(), account.sticker_cache_dir());
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_alias_of_a_missing_default_still_adopts_the_previous_state() {
        let root = tempfile::tempdir().unwrap();
        let defaults = AppDirs::under(&root.path().join("default"));
        std::fs::create_dir_all(root.path().join("default")).unwrap();
        let alias = root.path().join("alias");
        std::os::unix::fs::symlink(root.path().join("default"), &alias).unwrap();
        let dirs = defaults
            .clone()
            .with_overrides(|key| (key == "ZAPFAST_STATE_DIR").then(|| alias.join("state").into()));
        let old = AppDirs::under(&root.path().join("old"));
        old.ensure().unwrap();
        std::fs::write(old.session_db(), b"session").unwrap();
        dirs.adopt(&old, &defaults).unwrap();
        assert_eq!(std::fs::read(defaults.session_db()).unwrap(), b"session");
        assert_eq!(dirs.accounts_file(), defaults.accounts_file());
    }

    #[test]
    fn empty_and_relative_directory_overrides_keep_platform_defaults() {
        let root = tempfile::tempdir().unwrap();
        let defaults = AppDirs::under(root.path());
        for value in ["", "relative"] {
            let dirs = defaults.clone().with_overrides(|_| Some(value.into()));
            assert_eq!(dirs.config, defaults.config);
            assert_eq!(dirs.state, defaults.state);
            assert_eq!(dirs.cache, defaults.cache);
        }
    }

    #[test]
    fn combined_overrides_route_settings_logs_and_account_files() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("preferences");
        let state = root.path().join("data");
        let cache = root.path().join("downloads");
        let defaults = AppDirs::under(root.path());
        let dirs = defaults.clone().with_overrides(|name| match name {
            "ZAPFAST_CONFIG_DIR" => Some(config.clone().into()),
            "ZAPFAST_STATE_DIR" => Some(state.clone().into()),
            "ZAPFAST_CACHE_DIR" => Some(cache.clone().into()),
            _ => None,
        });

        assert_eq!(dirs.runtime, defaults.runtime);
        assert_eq!(dirs.settings_file(), config.join("settings.json"));
        assert_eq!(dirs.accounts_file(), config.join("accounts.json"));
        assert_eq!(dirs.log_file(), state.join("zapfast.log"));
        let account = dirs.account(&AccountId::first());
        assert_eq!(account.session_db(), state.join("accounts/1/session.db"));
        assert_eq!(account.archive_db(), state.join("accounts/1/archive.db"));
        assert_eq!(account.media_cache_dir(), cache.join("accounts/1/media"));
    }

    fn root(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("zapfast-paths-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[cfg(unix)]
    #[test]
    fn ensure_restricts_base_directories() {
        use std::os::unix::fs::PermissionsExt;

        let root = root("permissions");
        let dirs = AppDirs::under(&root);
        dirs.ensure().unwrap();
        for path in [&dirs.config, &dirs.state, &dirs.cache] {
            assert_eq!(
                std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn ensure_repairs_existing_directory_permissions_without_changing_data() {
        use std::os::unix::fs::PermissionsExt;

        let root = root("existing-permissions");
        let dirs = AppDirs::under(&root);
        for path in [&dirs.config, &dirs.state, &dirs.cache] {
            std::fs::create_dir_all(path).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::write(path.join("fixture"), b"preserved").unwrap();
        }
        dirs.ensure().unwrap();
        for path in [&dirs.config, &dirs.state, &dirs.cache] {
            assert_eq!(
                std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert_eq!(std::fs::read(path.join("fixture")).unwrap(), b"preserved");
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn ensure_stops_when_an_application_directory_cannot_be_created() {
        let root = root("blocked-directory");
        let dirs = AppDirs::under(&root);
        std::fs::write(&dirs.state, b"existing file").unwrap();
        assert!(dirs.ensure().is_err());
        assert!(!dirs.cache.exists());
        assert_eq!(std::fs::read(&dirs.state).unwrap(), b"existing file");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rename_preserves_session_archive_settings_and_cached_files() {
        for name in ["fastsapp", "fastwhatsapp"] {
            let root = root(name);
            let old = AppDirs::under(&root.join(name));
            let new = AppDirs::under(&root.join("zapfast"));
            old.ensure().unwrap();
            for path in [
                old.settings_file(),
                old.session_db(),
                old.state.join("session.db-wal"),
                old.archive_db(),
                old.state.join("archive.db-wal"),
                old.saved_sticker_dir().join("pack/sticker.webp"),
                old.media_cache_dir().join("photo.jpg"),
            ] {
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, b"preserved").unwrap();
            }
            new.adopt(&old, &new).unwrap();
            new.adopt(&old, &new).unwrap(); // A second launch is a no-op.
            for path in [
                new.settings_file(),
                new.session_db(),
                new.state.join("session.db-wal"),
                new.archive_db(),
                new.state.join("archive.db-wal"),
                new.saved_sticker_dir().join("pack/sticker.webp"),
                new.media_cache_dir().join("photo.jpg"),
            ] {
                assert_eq!(std::fs::read(path).unwrap(), b"preserved");
            }
            assert!(!old.config.exists());
            assert!(!old.state.exists());
            assert!(!old.cache.exists());
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn newest_data_wins_without_merging_archives() {
        let root = root("precedence");
        let new = AppDirs::under(&root.join("zapfast"));
        let recent = AppDirs::under(&root.join("fastsapp"));
        let oldest = AppDirs::under(&root.join("fastwhatsapp"));
        recent.ensure().unwrap();
        oldest.ensure().unwrap();
        std::fs::create_dir_all(&new.config).unwrap();
        std::fs::write(new.settings_file(), b"new settings").unwrap();
        std::fs::write(recent.settings_file(), b"old settings").unwrap();
        std::fs::write(recent.archive_db(), b"recent archive").unwrap();
        std::fs::write(oldest.archive_db(), b"oldest archive").unwrap();
        new.adopt(&recent, &new).unwrap();
        new.adopt(&oldest, &new).unwrap();
        assert_eq!(std::fs::read(new.settings_file()).unwrap(), b"new settings");
        assert_eq!(
            std::fs::read(recent.settings_file()).unwrap(),
            b"old settings"
        );
        assert_eq!(std::fs::read(new.archive_db()).unwrap(), b"recent archive");
        assert_eq!(
            std::fs::read(oldest.archive_db()).unwrap(),
            b"oldest archive"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn shared_config_and_state_directory_moves_once() {
        let root = root("shared");
        let old = AppDirs {
            config: root.join("old/data"),
            state: root.join("old/data"),
            cache: root.join("old/cache"),
            runtime: root.join("old/run"),
            roster_name: None,
            cache_namespace: None,
        };
        let new = AppDirs {
            config: root.join("new/data"),
            state: root.join("new/data"),
            cache: root.join("new/cache"),
            runtime: root.join("new/run"),
            roster_name: None,
            cache_namespace: None,
        };
        old.ensure().unwrap();
        std::fs::write(old.session_db(), b"session").unwrap();
        new.adopt(&old, &new).unwrap();
        assert_eq!(std::fs::read(new.session_db()).unwrap(), b"session");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn overrides_never_receive_legacy_directories() {
        let tmp = tempfile::tempdir().unwrap();
        let old = AppDirs::under(&tmp.path().join("fastsapp"));
        let defaults = AppDirs::under(&tmp.path().join("zapfast"));
        let selected = AppDirs::under(&tmp.path().join("other-volume"));
        old.ensure().unwrap();
        std::fs::write(old.session_db(), b"session").unwrap();
        selected.adopt(&old, &defaults).unwrap();
        assert_eq!(std::fs::read(old.session_db()).unwrap(), b"session");
        assert!(old.config.exists() && old.cache.exists());
        assert!(!tmp.path().join("other-volume").exists());

        let mut mixed = selected;
        mixed.config = defaults.config.clone();
        mixed.adopt(&old, &defaults).unwrap();
        assert!(defaults.config.exists());
        assert!(old.session_db().exists() && old.cache.exists());
    }

    #[test]
    fn splitting_shared_paths_keeps_the_legacy_profile_together_at_the_default() {
        for override_config in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            let mut old = AppDirs::under(&tmp.path().join("fastsapp"));
            old.config = old.state.clone();
            let mut defaults = AppDirs::under(&tmp.path().join("zapfast"));
            defaults.config = defaults.state.clone();
            old.ensure().unwrap();
            std::fs::write(old.settings_file(), b"settings").unwrap();
            let session = old.account(&AccountId::first()).session_db();
            std::fs::create_dir_all(session.parent().unwrap()).unwrap();
            std::fs::write(session, b"session").unwrap();
            let mut selected = defaults.clone();
            let custom = tmp.path().join("custom");
            if override_config {
                selected.config = custom.clone();
            } else {
                selected.state = custom.clone();
            }
            selected.adopt(&old, &defaults).unwrap();
            assert!(!custom.exists());
            assert_eq!(
                std::fs::read(defaults.settings_file()).unwrap(),
                b"settings"
            );
            assert_eq!(
                std::fs::read(defaults.account(&AccountId::first()).session_db()).unwrap(),
                b"session"
            );
        }
    }

    #[test]
    fn fresh_state_override_reports_an_unmigrated_default_account() {
        let tmp = tempfile::tempdir().unwrap();
        let defaults = AppDirs::under(&tmp.path().join("zapfast"));
        let selected = AppDirs::under(&tmp.path().join("custom"));
        defaults.ensure().unwrap();
        selected.ensure().unwrap();
        assert!(!selected.skips_single_account(&defaults));
        std::fs::write(defaults.archive_db(), b"archive").unwrap();
        assert!(selected.skips_single_account(&defaults));
        assert!(!defaults.skips_single_account(&defaults));
        std::fs::write(selected.session_db(), b"new").unwrap();
        assert!(!selected.skips_single_account(&defaults));
    }

    #[test]
    fn failed_migration_leaves_source_available_for_retry() {
        let root = root("failure");
        let old = AppDirs::under(&root.join("old"));
        let new = AppDirs::under(&root.join("blocked/new"));
        old.ensure().unwrap();
        std::fs::write(old.session_db(), b"session").unwrap();
        std::fs::write(root.join("blocked"), b"not a directory").unwrap();
        assert!(new.adopt(&old, &new).is_err());
        assert_eq!(std::fs::read(old.session_db()).unwrap(), b"session");
        std::fs::remove_file(root.join("blocked")).unwrap();
        new.adopt(&old, &new).unwrap();
        assert_eq!(std::fs::read(new.session_db()).unwrap(), b"session");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_legacy_session_moves_into_the_first_account_folder() {
        let root = root("single-account");
        let dirs = AppDirs::under(&root);
        dirs.ensure().unwrap();
        std::fs::write(dirs.session_db(), b"session").unwrap();
        std::fs::write(dirs.archive_db(), b"SQLite format 3\0").unwrap();
        std::fs::create_dir_all(dirs.media_cache_dir()).unwrap();
        std::fs::write(dirs.media_cache_dir().join("photo.jpg"), b"photo").unwrap();
        std::fs::write(dirs.state.join("wallpaper.png"), b"wall").unwrap();
        dirs.adopt_single_account().unwrap();
        let account = dirs.account(&AccountId::first());
        assert_eq!(std::fs::read(account.session_db()).unwrap(), b"session");
        assert_eq!(
            std::fs::read(account.archive_db()).unwrap(),
            b"SQLite format 3\0"
        );
        assert_eq!(
            std::fs::read(account.media_cache_dir().join("photo.jpg")).unwrap(),
            b"photo"
        );
        assert!(!dirs.session_db().exists());
        assert!(!dirs.archive_db().exists());
        assert_eq!(
            std::fs::read(account.wallpaper_file("png")).unwrap(),
            b"wall"
        );
        assert!(!dirs.state.join("wallpaper.png").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A single-account setup with an encrypted-looking archive and its log.
    fn legacy(name: &str) -> (PathBuf, AppDirs) {
        let root = root(name);
        let dirs = AppDirs::under(&root);
        dirs.ensure().unwrap();
        std::fs::write(dirs.session_db(), b"session").unwrap();
        std::fs::write(dirs.archive_db(), b"encrypted pages").unwrap();
        std::fs::write(dirs.state.join("archive.db-wal"), b"committed").unwrap();
        (root, dirs)
    }

    #[test]
    fn an_archive_whose_key_cannot_move_stays_where_it_is() {
        let (root, dirs) = legacy("key-refused");
        let error = dirs
            .adopt_single_account_with(|_, _| Err(std::io::Error::other("keyring locked")))
            .unwrap_err();
        assert!(error.to_string().contains("keyring locked"), "{error}");
        assert_eq!(
            std::fs::read(dirs.archive_db()).unwrap(),
            b"encrypted pages"
        );
        assert_eq!(
            std::fs::read(dirs.state.join("archive.db-wal")).unwrap(),
            b"committed"
        );
        assert_eq!(std::fs::read(dirs.session_db()).unwrap(), b"session");
        let account = dirs.account(&AccountId::first());
        assert!(!account.archive_db().exists());
        assert!(!account.session_db().exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_key_is_copied_before_the_archive_moves() {
        let (root, dirs) = legacy("key-first");
        let account = dirs.account(&AccountId::first());
        let mut seen = None;
        dirs.adopt_single_account_with(|from, to| {
            // The archive is still at its old place while its key is copied.
            assert!(from.exists() && !to.exists());
            seen = Some((from.to_path_buf(), to.to_path_buf()));
            Ok(())
        })
        .unwrap();
        assert_eq!(seen, Some((dirs.archive_db(), account.archive_db())));
        assert_eq!(
            std::fs::read(account.archive_db()).unwrap(),
            b"encrypted pages"
        );
        assert_eq!(
            std::fs::read(account.state.join("archive.db-wal")).unwrap(),
            b"committed"
        );
        // A second start finds nothing left to move and asks for no key.
        dirs.adopt_single_account_with(|_, _| panic!("nothing to copy"))
            .unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_interrupted_move_finishes_with_its_log() {
        let (root, dirs) = legacy("interrupted");
        let account = dirs.account(&AccountId::first());
        account.ensure().unwrap();
        // The log went first, then the process stopped.
        std::fs::rename(
            dirs.state.join("archive.db-wal"),
            account.state.join("archive.db-wal"),
        )
        .unwrap();
        dirs.adopt_single_account_with(|_, _| Ok(())).unwrap();
        assert_eq!(
            std::fs::read(account.archive_db()).unwrap(),
            b"encrypted pages"
        );
        assert_eq!(
            std::fs::read(account.state.join("archive.db-wal")).unwrap(),
            b"committed"
        );
        assert!(!dirs.archive_db().exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_linked_account_folder_wins_and_leaves_the_older_files_alone() {
        let (root, dirs) = legacy("linked-already");
        let account = dirs.account(&AccountId::first());
        account.ensure().unwrap();
        std::fs::write(account.session_db(), b"linked").unwrap();
        std::fs::write(account.archive_db(), b"another history").unwrap();
        dirs.adopt_single_account_with(|_, _| panic!("no key is copied"))
            .unwrap();
        assert_eq!(std::fs::read(dirs.session_db()).unwrap(), b"session");
        assert_eq!(
            std::fs::read(dirs.archive_db()).unwrap(),
            b"encrypted pages"
        );
        assert_eq!(std::fs::read(account.session_db()).unwrap(), b"linked");
        assert_eq!(
            std::fs::read(account.archive_db()).unwrap(),
            b"another history"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_account_folder_in_the_way_stops_the_move_before_anything_changes() {
        let (root, dirs) = legacy("in-the-way");
        let account = dirs.account(&AccountId::first());
        account.ensure().unwrap();
        std::fs::write(account.archive_db(), b"another history").unwrap();
        let error = dirs
            .adopt_single_account_with(|_, _| panic!("no key is copied"))
            .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(
            std::fs::read(dirs.archive_db()).unwrap(),
            b"encrypted pages"
        );
        assert_eq!(std::fs::read(dirs.session_db()).unwrap(), b"session");
        assert_eq!(
            std::fs::read(account.archive_db()).unwrap(),
            b"another history"
        );
        assert!(!account.session_db().exists());
        std::fs::remove_dir_all(root).unwrap();
    }
}
