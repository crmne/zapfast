//! The sticker picker's lists and their sync with the phone.
//!
//! WhatsApp names a sticker in app-state sync by its `filehash`: the base64
//! SHA-256 of the decrypted file. ZapFast names it by the same digest in hex,
//! which is also the name of every saved or packed copy, so both sides agree
//! on which sticker a change is about.

use super::*;
use crate::backend::{PreparedSticker, StickerPick};
use sha2::Digest;
use whatsapp_rust::schemas;

/// The hex content hash for a WhatsApp `filehash`. WhatsApp writes standard
/// padded base64, but an unpadded or URL-safe digest names the same file.
pub(super) fn hash_of_filehash(filehash: &str) -> Option<String> {
    use base64::Engine;
    use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
    let filehash = filehash.trim();
    let bytes = [STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD]
        .iter()
        .find_map(|engine| engine.decode(filehash).ok())?;
    (bytes.len() == 32).then(|| bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// The raw SHA-256 behind a hex content hash.
fn digest_of_hash(hash: &str) -> Option<Vec<u8>> {
    if hash.len() != 64 {
        return None;
    }
    (0..32)
        .map(|index| u8::from_str_radix(hash.get(index * 2..index * 2 + 2)?, 16).ok())
        .collect()
}

/// Whether an action carries enough to fetch the sticker from the CDN.
fn fetchable(action: &wa::sync_action_value::StickerAction) -> bool {
    action
        .direct_path
        .as_deref()
        .is_some_and(|path| !path.is_empty())
        || (action.media_key.is_none() && action.url.as_deref().is_some_and(|url| !url.is_empty()))
}

/// A download error without the CDN paths and tokens it may quote.
fn redacted(error: &str) -> String {
    use fastframe_log::redact;
    redact::words(error, |word| {
        redact::is_link(word) || word.contains("/v/") || word.contains("oh=")
    })
}

/// The WhatsApp `filehash` for a hex content hash.
pub(super) fn filehash_of_hash(hash: &str) -> Option<String> {
    use base64::Engine;
    Some(base64::engine::general_purpose::STANDARD.encode(digest_of_hash(hash)?))
}

/// How a WhatsApp sticker pack message reads in a chat.
pub(super) fn sticker_pack_content(pack: &wa::message::StickerPackMessage) -> Content {
    Content::StickerPack {
        name: pack.name.clone().unwrap_or_default(),
        publisher: pack.publisher.clone().unwrap_or_default(),
        count: pack.stickers.len() as u32,
        caption: pack
            .caption
            .clone()
            .filter(|caption| !caption.trim().is_empty()),
    }
}

/// WhatsApp accepts at most this many stickers in one pack.
const PACK_LIMIT: usize = 60;

/// Zips, uploads, and builds a sticker pack message from a pack's files.
async fn prepare_sticker_pack(
    locale: crate::i18n::Locale,
    client: &Client,
    name: String,
    publisher: String,
    files: Vec<PathBuf>,
) -> Result<Prepared, String> {
    use whatsapp_rust::sticker_pack::{
        StickerInput, StickerPackMetadata, build_sticker_pack_message, create_sticker_pack_zip,
    };
    let mut stickers = Vec::new();
    for path in files.into_iter().take(PACK_LIMIT) {
        let bytes = tokio::fs::read(&path)
            .await
            .map_err(|error| error.to_string())?;
        let emojis = crate::sticker_meta::emojis(&bytes);
        stickers.push((bytes, emojis));
    }
    let first = stickers
        .first()
        .ok_or_else(|| crate::i18n::gettext(locale, "This pack has no stickers").into_owned())?
        .0
        .clone();
    let (cover, thumbnail) =
        tokio::task::spawn_blocking(move || super::super::sticker_import::pack_art(&first))
            .await
            .map_err(|error| error.to_string())?
            .ok_or_else(|| {
                crate::i18n::gettext(locale, "Could not draw the pack's cover").into_owned()
            })?;
    let pack_id: String = rand::random::<[u8; 16]>()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let inputs: Vec<StickerInput<'_>> = stickers
        .iter()
        .map(|(bytes, emojis)| StickerInput::new(bytes).with_emojis(emojis.clone()))
        .collect();
    let zip =
        create_sticker_pack_zip(&pack_id, &inputs, &cover).map_err(|error| error.to_string())?;
    // The zip and its thumbnail share one media key, so upload both together.
    let key = whatsapp_rust::download::MediaKey::from_bytes(rand::random());
    let (zip_upload, thumbnail_upload) = tokio::try_join!(
        client.upload(
            zip.zip_bytes.clone(),
            MediaType::StickerPack,
            UploadOptions::new().with_media_key(key),
        ),
        client.upload(
            thumbnail,
            MediaType::StickerPackThumbnail,
            UploadOptions::new().with_media_key(key),
        ),
    )
    .map_err(|error| error.to_string())?;
    let metadata = StickerPackMetadata::new(pack_id, name, publisher);
    let message =
        build_sticker_pack_message(&zip, &zip_upload.into(), &thumbnail_upload.into(), metadata)
            .map_err(|error| error.to_string())?;
    let content = message
        .sticker_pack_message
        .as_option()
        .map(sticker_pack_content)
        .ok_or_else(|| {
            crate::i18n::gettext(locale, "Could not build the pack message").into_owned()
        })?;
    Ok(Prepared {
        message,
        content,
        thumbnail: None,
        bytes: zip.zip_bytes,
        mime: "application/zip".to_owned(),
        file_name: None,
    })
}

/// Milliseconds since the epoch, as app-state actions carry them.
fn now_millis() -> i64 {
    crate::util::now().saturating_mul(1000)
}

/// How many recent sticker messages to search for a sticker's references.
const REFERENCE_SEARCH: usize = 2000;

/// How many stickers others sent the Received shelf holds.
const RECEIVED_SHELF: usize = 200;

/// Archive marker: favorites the phone synced before ZapFast followed them
/// have been replayed.
pub(super) const FAVORITES_RECOVERED: &str = "favorite_stickers_recovered_v1";

/// The phone's "Keep chats archived" lives in RegularLow too, and syncs
/// from before ZapFast followed it consumed it, so it needs the same replay.
pub(super) const UNARCHIVE_SETTING_RECOVERED: &str = "unarchive_setting_recovered_v1";

/// A staging file for a favorite's download, in its folder, closed so the
/// download can replace it by rename. Creates the folder on a first sync.
fn staged_favorite(dir: &Path) -> std::io::Result<tempfile::TempPath> {
    std::fs::create_dir_all(dir)?;
    tempfile::NamedTempFile::new_in(dir).map(tempfile::NamedTempFile::into_temp_path)
}

/// A favorite sticker the phone told us about, fetched by its references.
/// The filehash is the plaintext SHA-256, which an unencrypted sticker (one
/// the phone has no media key for) needs to be fetched at all.
struct FavoriteDownload {
    action: wa::sync_action_value::StickerAction,
    file_sha256: Vec<u8>,
}

impl Downloadable for FavoriteDownload {
    fn direct_path(&self) -> Option<&str> {
        self.action
            .direct_path
            .as_deref()
            .filter(|path| !path.is_empty())
    }

    fn media_key(&self) -> Option<&[u8]> {
        self.action.media_key.as_deref()
    }

    fn file_enc_sha256(&self) -> Option<&[u8]> {
        self.action.file_enc_sha256.as_deref()
    }

    fn file_sha256(&self) -> Option<&[u8]> {
        Some(&self.file_sha256)
    }

    fn file_length(&self) -> Option<u64> {
        self.action.file_length
    }

    fn app_info(&self) -> MediaType {
        MediaType::Sticker
    }

    fn static_url(&self) -> Option<&str> {
        // Only a plain CDN file without a direct path is fetched by its URL.
        if self.media_key().is_some() || self.direct_path().is_some() {
            return None;
        }
        self.action.url.as_deref().filter(|url| !url.is_empty())
    }
}

/// A favorite change on its way to the phone.
pub(super) struct FavoritePush {
    hash: String,
    favorite: bool,
    updated_at: i64,
    /// Known CDN references, or none when the file must be uploaded first.
    action: Option<wa::sync_action_value::StickerAction>,
    /// The favorite's file, uploaded when no references are known.
    file: PathBuf,
}

/// What the message a sticker came from says about its sound.
enum FavoriteSound {
    /// The sound is already on this computer.
    Saved(super::super::sticker_store::SavedSound),
    Download {
        chat: ChatId,
        id: String,
        mime: String,
        seconds: Option<u32>,
    },
}

/// References from a sticker message, as a favorite action carries them.
fn action_of_message(
    sticker: &wa::message::StickerMessage,
) -> wa::sync_action_value::StickerAction {
    {
        let mut proto = wa::sync_action_value::StickerAction::default();
        proto.url = sticker.url.clone();
        proto.file_enc_sha256 = sticker.file_enc_sha256.clone();
        proto.media_key = sticker.media_key.clone();
        proto.mimetype = sticker.mimetype.clone();
        proto.height = sticker.height;
        proto.width = sticker.width;
        proto.direct_path = sticker.direct_path.clone();
        proto.file_length = sticker.file_length;
        proto.is_lottie = sticker.is_lottie;
        proto.is_avatar_sticker = sticker.is_avatar;
        proto
    }
}

/// References from the phone's recent-sticker list.
fn action_of_metadata(sticker: &wa::StickerMetadata) -> wa::sync_action_value::StickerAction {
    {
        let mut proto = wa::sync_action_value::StickerAction::default();
        proto.url = sticker.url.clone();
        proto.file_enc_sha256 = sticker.file_enc_sha256.clone();
        proto.media_key = sticker.media_key.clone();
        proto.mimetype = sticker.mimetype.clone();
        proto.height = sticker.height;
        proto.width = sticker.width;
        proto.direct_path = sticker.direct_path.clone();
        proto.file_length = sticker.file_length;
        proto.is_lottie = sticker.is_lottie;
        proto.is_avatar_sticker = sticker.is_avatar_sticker;
        proto
    }
}

/// Tells the phone about one favorite change, uploading the sticker first
/// when the phone could not fetch it otherwise. Returns the references sent.
async fn push_favorite(client: &Client, push: FavoritePush) -> Result<Vec<u8>, String> {
    let filehash = filehash_of_hash(&push.hash).ok_or("not a sticker hash")?;
    let mut action = push.action.unwrap_or_default();
    if push.favorite && action.direct_path.is_none() {
        let bytes = tokio::fs::read(&push.file)
            .await
            .map_err(|error| error.to_string())?;
        let size = image::ImageReader::new(std::io::Cursor::new(&bytes))
            .with_guessed_format()
            .ok()
            .and_then(|reader| reader.into_dimensions().ok());
        let upload = with_upload_deadline(
            bytes.len(),
            client.upload(bytes, MediaType::Sticker, UploadOptions::default()),
        )
        .await?;
        action = {
            let mut proto = wa::sync_action_value::StickerAction::default();
            proto.url = Some(upload.url);
            proto.file_enc_sha256 = Some(upload.file_enc_sha256.as_bytes().to_vec());
            proto.media_key = Some(upload.media_key.as_bytes().to_vec());
            proto.mimetype = Some("image/webp".to_owned());
            proto.width = size.map(|(width, _)| width);
            proto.height = size.map(|(_, height)| height);
            proto.direct_path = Some(upload.direct_path);
            proto.file_length = Some(upload.file_length);
            proto
        };
    }
    action.is_favorite = Some(push.favorite);
    let encoded = action.encode_to_vec();
    let value = {
        let mut proto = wa::SyncActionValue::default();
        proto.sticker_action = MessageField::some(action);
        proto.timestamp = Some(push.updated_at);
        proto
    };
    client
        .send_app_state_action(&schemas::FAVORITE_STICKER, &[&filehash], &value)
        .await
        .map_err(|error| error.to_string())?;
    Ok(encoded)
}

/// A chat sticker's content hash, so copies from different messages count
/// once, or its path when the message carries no hash.
fn archived_hash(sticker: &crate::archive::ArchivedSticker) -> String {
    sticker
        .raw
        .as_deref()
        .and_then(|raw| wa::Message::decode_from_slice(raw).ok())
        .and_then(|message| {
            let sticker = sticker_of(message.base_message())?;
            sticker_hash(
                sticker.file_sha256.as_deref(),
                sticker.file_enc_sha256.as_deref(),
            )
        })
        .unwrap_or_else(|| sticker.path.display().to_string())
}

impl Worker {
    /// Sends the picker its lists: saved stickers, packs, Recent, which holds
    /// the phone's recent stickers and the ones we sent, newest first, minus
    /// those removed from Recent since their last use, and Received, the
    /// stickers others sent that are neither in Recent nor in Favorites.
    pub(super) fn emit_stickers(&mut self) {
        let removed = self.archive.removed_recent_stickers().unwrap_or_default();
        let hidden = |hash: &str, used: i64| removed.get(hash).is_some_and(|at| *at >= used);
        let mut seen = HashSet::new();
        let mut list: Vec<(i64, PathBuf, String)> = Vec::new();
        // Where each sticker is in `list`, so a later use of one already
        // listed moves it up instead of leaving it at the phone's older time.
        let mut listed: HashMap<String, usize> = HashMap::new();
        if let Ok(phone) = self.archive.phone_stickers() {
            for sticker in phone {
                if let Some(path) = sticker.path
                    && path.exists()
                    && !hidden(&sticker.hash, sticker.last_used)
                    && seen.insert(sticker.hash.clone())
                {
                    listed.insert(sticker.hash.clone(), list.len());
                    list.push((sticker.last_used, path, sticker.hash));
                }
            }
        }
        match self.archive.recent_stickers(80, true) {
            Ok(rows) => {
                for sticker in rows {
                    let hash = archived_hash(&sticker);
                    // Audio and Lottie stickers were once known by their file
                    // here, and removed from Recent under it.
                    let file = sticker.path.display().to_string();
                    if hidden(&file, sticker.last_used) {
                        continue;
                    }
                    if let Some(&index) = listed.get(&hash) {
                        list[index].0 = list[index].0.max(sticker.last_used);
                    } else if !hidden(&hash, sticker.last_used) && seen.insert(hash.clone()) {
                        listed.insert(hash.clone(), list.len());
                        list.push((sticker.last_used, sticker.path, hash));
                    }
                }
            }
            Err(error) => log::warn!("could not list stickers: {error}"),
        }
        list.sort_by_key(|(when, _, _)| std::cmp::Reverse(*when));
        self.recent_hashes = list
            .iter()
            .map(|(_, path, hash)| (path.clone(), hash.clone()))
            .collect();
        let (favorites, with_sound) = self.saved_stickers();
        let packs = self.sticker_packs();
        let recent: Vec<PathBuf> = list.into_iter().map(|(_, path, _)| path).collect();
        // Favorites are named after their content hash.
        seen.extend(
            favorites
                .iter()
                .filter_map(|path| Some(path.file_stem()?.to_string_lossy().into_owned())),
        );
        // Lock state is unreliable until the authenticated replay completes.
        let received: Vec<PathBuf> = if !self.privacy_ready {
            Vec::new()
        } else {
            // ponytail: a fixed 4x headroom for duplicates and exclusions; page
            // the query if an archive ever repeats more than that.
            match self.archive.recent_stickers(RECEIVED_SHELF * 4, false) {
                Ok(rows) => rows
                    .into_iter()
                    .filter(|sticker| seen.insert(archived_hash(sticker)))
                    .map(|sticker| sticker.path)
                    .take(RECEIVED_SHELF)
                    .collect(),
                Err(error) => {
                    log::warn!("could not list received stickers: {error}");
                    Vec::new()
                }
            }
        };
        let listed: Vec<PathBuf> = favorites
            .iter()
            .chain(&recent)
            .chain(&received)
            .chain(packs.iter().flat_map(|pack| &pack.stickers))
            .cloned()
            .collect();
        let emojis = self.sticker_emojis(&listed);
        self.emit(Event::Stickers {
            favorites,
            with_sound,
            packs,
            recent,
            received,
            emojis,
        });
    }

    /// The emojis each sticker file is tagged with, read from its metadata
    /// once per file version.
    fn sticker_emojis(&mut self, paths: &[PathBuf]) -> HashMap<PathBuf, Vec<String>> {
        let mut found = HashMap::new();
        for path in paths {
            let Ok(metadata) = std::fs::metadata(path) else {
                continue;
            };
            let stamp = (metadata.len(), metadata.modified().ok());
            let emojis = match self.emoji_cache.get(path) {
                Some((seen, emojis)) if *seen == stamp => emojis.clone(),
                _ => {
                    let emojis = std::fs::read(path)
                        .map(|bytes| crate::sticker_meta::emojis(&bytes))
                        .unwrap_or_default();
                    self.emoji_cache
                        .insert(path.clone(), (stamp, emojis.clone()));
                    emojis
                }
            };
            if !emojis.is_empty() {
                found.insert(path.clone(), emojis);
            }
        }
        found
    }

    /// Takes a sticker out of Recent here and on the phone.
    pub(super) fn remove_recent_sticker(&mut self, path: &Path) {
        let Some(hash) = self.recent_hashes.get(path).cloned() else {
            return;
        };
        let now = crate::util::now();
        if let Err(error) = self.archive.remove_recent_sticker(&hash, now) {
            log::warn!("could not remove a recent sticker: {error}");
        }
        self.emit_stickers();
        let (Some(client), Some(filehash)) = (self.client.clone(), filehash_of_hash(&hash)) else {
            return;
        };
        tokio::spawn(async move {
            let value = {
                let mut proto = wa::SyncActionValue::default();
                proto.remove_recent_sticker_action = MessageField::some({
                    let mut proto = wa::sync_action_value::RemoveRecentStickerAction::default();
                    proto.last_sticker_sent_ts = Some(now_millis());
                    proto
                });
                proto.timestamp = Some(now_millis());
                proto
            };
            if let Err(error) = client
                .send_app_state_action(&schemas::REMOVE_RECENT_STICKER, &[&filehash], &value)
                .await
            {
                log::warn!("could not remove a recent sticker on the phone: {error}");
            }
        });
    }

    /// Makes a sticker a favorite here and on the phone, with the sound an
    /// audio sticker arrived with. A sound not played yet downloads first,
    /// and the favorite is saved only once it is here, so it never keeps a
    /// silent copy by mistake.
    pub(super) fn favorite_sticker(&mut self, path: &Path) {
        // Search can return the favorite itself. That file has no source
        // message, so saving it again as a silent picture would erase its sound.
        if path.parent() == Some(self.dirs.saved_sticker_dir().as_path()) {
            return;
        }
        match self.archived_sticker_sound(path) {
            Err(error) => self.favorite_failed(None, &error),
            Ok(None) => self.save_favorite(path, None, None),
            Ok(Some(FavoriteSound::Saved(sound))) => self.save_favorite(path, Some(sound), None),
            Ok(Some(FavoriteSound::Download {
                chat,
                id,
                mime,
                seconds,
            })) => {
                let hash = match std::fs::read(path) {
                    Ok(bytes) => super::super::sticker_store::content_hash(&bytes),
                    Err(error) => {
                        self.favorite_failed(None, &error.to_string());
                        return;
                    }
                };
                let token = Arc::new(());
                self.favorite_pending.insert(hash.clone(), token.clone());
                let pending = PendingFavorite {
                    source: path.to_owned(),
                    hash: hash.clone(),
                    token,
                    mime,
                    seconds,
                    requested_at: now_millis(),
                };
                if let Err(error) = self.start_motion_download(chat, id, false, Some(pending)) {
                    self.favorite_pending.remove(&hash);
                    self.favorite_failed(None, &error);
                }
            }
        }
    }

    /// Removes a favorite here and on the phone. The picture is read first, so
    /// one that cannot be read keeps its sound, and removed before the sound,
    /// so a sound that cannot go puts the picture back and nothing changes.
    pub(super) fn unfavorite_sticker(&mut self, path: &Path) {
        // Restrict deletion to files in the favorites directory.
        if !path.starts_with(self.dirs.saved_sticker_dir()) {
            return;
        }
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) => {
                self.favorite_removal_failed(&error.to_string());
                return;
            }
        };
        let hash = super::super::sticker_store::content_hash(&bytes);
        if let Err(error) = std::fs::remove_file(path) {
            self.favorite_removal_failed(&error.to_string());
            return;
        }
        if let Err(error) =
            super::super::sticker_store::remove_sound(&self.dirs.saved_sticker_dir(), &hash)
        {
            // Put the picture back unless another file took its name, so the
            // favorite stays whole instead of silent. It is staged beside the
            // favorites first, so a failed write never leaves half a picture.
            let restore = tempfile::NamedTempFile::new_in(self.dirs.saved_sticker_dir()).and_then(
                |mut file| {
                    std::io::Write::write_all(&mut file, &bytes)?;
                    file.persist_noclobber(path)
                        .map(|_| ())
                        .map_err(|error| error.error)
                },
            );
            self.favorite_removal_failed(&match restore {
                Ok(()) => format!("its sound could not be removed: {error}"),
                Err(restore) => format!(
                    "its sound could not be removed: {error}, and its picture could not be put back: {restore}"
                ),
            });
            return;
        }
        self.favorite_changed_here(hash, false, now_millis());
    }

    /// Saves a sticker as a favorite, with its sound when it has one. A
    /// pending favorite whose sound took a while gives way to any later
    /// change, such as a phone unfavorite or a newer request.
    fn save_favorite(
        &mut self,
        path: &Path,
        sound: Option<super::super::sticker_store::SavedSound>,
        pending: Option<&PendingFavorite>,
    ) {
        let dir = self.dirs.saved_sticker_dir();
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) => {
                self.favorite_failed(pending, &error.to_string());
                return;
            }
        };
        let hash = super::super::sticker_store::content_hash(&bytes);
        let existed = dir.join(format!("{hash}.webp")).exists();
        let hash = match super::super::sticker_store::save(&dir, path) {
            Ok(hash) => hash,
            Err(error) => {
                self.favorite_failed(pending, &error);
                return;
            }
        };
        match sound {
            Some(sound) => {
                if let Err(error) = super::super::sticker_store::save_sound(&dir, &hash, &sound) {
                    // An image just written for this favorite must not stay
                    // behind as a silent favorite when its sound cannot.
                    if !existed {
                        let _ = std::fs::remove_file(dir.join(format!("{hash}.webp")));
                    }
                    self.favorite_failed(pending, &error);
                    return;
                }
            }
            // An identical picture sent without a sound keeps none.
            None => {
                if let Err(error) = super::super::sticker_store::remove_sound(&dir, &hash) {
                    if !existed {
                        let _ = std::fs::remove_file(dir.join(format!("{hash}.webp")));
                    }
                    self.favorite_failed(pending, &error);
                    return;
                }
            }
        }
        let at = pending.map_or_else(now_millis, |pending| pending.requested_at);
        if pending.is_some()
            && let Ok(Some(known)) = self.archive.favorite_sticker(&hash)
            && known.favorite
            && known.pushed
        {
            if let Some(pending) = pending {
                self.favorite_pending.remove(&pending.hash);
            }
            // The phone already added it, with its own references: keep them
            // and send no redundant change.
            self.emit_stickers();
            return;
        }
        self.favorite_changed_here(hash, true, at);
    }

    /// Whether this download still serves the favorite, rather than one a
    /// later phone update, local change or request has replaced.
    fn pending_favorite_current(&self, pending: &PendingFavorite) -> bool {
        self.favorite_pending
            .get(&pending.hash)
            .is_some_and(|token| Arc::ptr_eq(token, &pending.token))
    }

    /// Drops this download's claim, unless something newer replaced it.
    fn forget_pending(&mut self, pending: &PendingFavorite) {
        if self.pending_favorite_current(pending) {
            self.favorite_pending.remove(&pending.hash);
        }
    }

    /// A favorite's sound arrived: keep it with the picture and save. Its
    /// clip and cache cleanup already happened once for the transfer.
    pub(super) fn favorite_sound_downloaded(
        &mut self,
        pending: PendingFavorite,
        result: Result<PathBuf, String>,
    ) {
        // A later phone change or request replaced this download, so even its
        // failure is stale. A reader who asked to play it is still answered.
        if !self.pending_favorite_current(&pending) {
            return;
        }
        match result {
            Ok(path) => match std::fs::read(&path) {
                Ok(bytes) => {
                    let sound = super::super::sticker_store::SavedSound {
                        bytes,
                        mime: pending.mime.clone(),
                        seconds: pending.seconds,
                    };
                    self.save_favorite(&pending.source, Some(sound), Some(&pending));
                }
                Err(error) => self.favorite_failed(Some(&pending), &error.to_string()),
            },
            Err(error) => self.favorite_failed(Some(&pending), &error),
        }
    }

    /// The sound archived with the sticker whose picture is exactly `path`.
    /// A query or read failure is an error, never a silent favorite.
    fn archived_sticker_sound(&self, path: &Path) -> Result<Option<FavoriteSound>, String> {
        let Some(source) = self
            .archive
            .sticker_source_by_path(path)
            .map_err(|error| error.to_string())?
        else {
            return Ok(None);
        };
        let sound = source
            .raw
            .and_then(|raw| wa::Message::decode_from_slice(&raw).ok())
            .and_then(|message| sticker_audio_of(message.base_message()).cloned());
        let Some(audio) = sound else {
            return match source.has_audio {
                true => Err("could not read its sound".to_owned()),
                false => Ok(None),
            };
        };
        let mime = audio
            .mimetype
            .filter(|mime| !mime.is_empty())
            .unwrap_or_else(|| "audio/ogg".to_owned());
        let seconds = audio.seconds;
        let Some(cached) = source.audio_path else {
            return Ok(Some(FavoriteSound::Download {
                chat: source.chat,
                id: source.id,
                mime,
                seconds,
            }));
        };
        match std::fs::read(&cached) {
            Ok(bytes) => Ok(Some(FavoriteSound::Saved(
                super::super::sticker_store::SavedSound {
                    bytes,
                    mime,
                    seconds,
                },
            ))),
            // Gone from the cache: fetch it again as if it were never played.
            Err(_) if !cached.exists() => Ok(Some(FavoriteSound::Download {
                chat: source.chat,
                id: source.id,
                mime,
                seconds,
            })),
            Err(error) => Err(format!("could not read its sound: {error}")),
        }
    }

    /// Shows a favorite failure, which must never leave a silent favorite, and
    /// lets go of the pending request it belongs to. A phone favorite whose
    /// sound failed still gets its picture back as the phone's own copy, and a
    /// removal made meanwhile is not undone.
    fn favorite_failed(&mut self, pending: Option<&PendingFavorite>, error: &str) {
        let restore = pending
            .filter(|pending| self.pending_favorite_current(pending))
            .map(|pending| pending.hash.clone())
            .filter(|hash| {
                self.archive
                    .favorite_sticker(hash)
                    .ok()
                    .flatten()
                    .is_some_and(|known| known.favorite && known.pushed)
            });
        if let Some(pending) = pending {
            self.forget_pending(pending);
        }
        if let Some(hash) = restore {
            self.restore_favorite(&hash);
        }
        self.emit(Event::Error(
            crate::i18n::gettext(self.locale, "Could not add to favorites: {error}")
                .replace("{error}", &redacted(error)),
        ));
    }

    /// Whether a phone favorite's picture may be restored here: it is not here
    /// yet, no download will save it, and any sound a failed removal left is
    /// gone. A sound that cannot go is reported and stops the restore.
    fn favorite_restorable(&mut self, hash: &str) -> bool {
        let dir = self.dirs.saved_sticker_dir();
        if dir.join(format!("{hash}.webp")).exists() || self.favorite_pending.contains_key(hash) {
            return false;
        }
        match super::super::sticker_store::remove_sound(&dir, hash) {
            Ok(()) => true,
            Err(error) => {
                self.favorite_removal_failed(&format!("its sound could not be cleared: {error}"));
                false
            }
        }
    }

    /// Puts a phone favorite's picture back, from a copy on this computer or
    /// from the servers, through the queue.
    fn restore_favorite(&mut self, hash: &str) {
        if !self.favorite_restorable(hash) {
            return;
        }
        if !self.copy_local_favorite(hash) {
            self.sticker_pace.push(hash.to_owned());
            self.pump_favorite_stickers();
        }
    }

    /// Shows a failed removal, so a picture that stayed does not look removed.
    fn favorite_removal_failed(&mut self, error: &str) {
        self.emit(Event::Error(
            crate::i18n::gettext(self.locale, "Could not remove from favorites: {error}")
                .replace("{error}", &redacted(error)),
        ));
    }

    fn favorite_changed_here(&mut self, hash: String, favorite: bool, at: i64) {
        self.favorite_pending.remove(&hash);
        if let Err(error) = self
            .archive
            .set_favorite_sticker(&hash, favorite, at, None, false)
        {
            log::warn!("could not record a favorite sticker: {error}");
        }
        self.emit_stickers();
        self.push_favorites();
    }

    /// Sends every favorite change the phone has not seen, one at a time.
    /// Favorites saved before sync existed, or while offline, count too, so
    /// they reach the phone once after linking.
    pub(super) fn push_favorites(&mut self) {
        let Some(client) = self.client.clone() else {
            return;
        };
        if self.favorites_pushing {
            self.favorites_again = true;
            return;
        }
        let dir = self.dirs.saved_sticker_dir();
        // Saved files the sync table has never seen are favorites to send.
        for path in super::super::sticker_store::saved(&dir).0 {
            let Some(hash) = path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
            else {
                continue;
            };
            if filehash_of_hash(&hash).is_some()
                && matches!(self.archive.favorite_sticker(&hash), Ok(None))
            {
                let when = std::fs::metadata(&path)
                    .and_then(|metadata| metadata.modified())
                    .ok()
                    .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or_else(now_millis, |age| age.as_millis() as i64);
                let _ = self
                    .archive
                    .set_favorite_sticker(&hash, true, when, None, false);
            }
        }
        let waiting = match self.archive.unpushed_favorite_stickers() {
            Ok(waiting) => waiting,
            Err(error) => {
                log::warn!("could not list favorite stickers to sync: {error}");
                return;
            }
        };
        if waiting.is_empty() {
            return;
        }
        let pushes: Vec<FavoritePush> = waiting
            .into_iter()
            .map(|(hash, state)| {
                let action = state
                    .action
                    .and_then(|raw| {
                        wa::sync_action_value::StickerAction::decode_from_slice(&raw).ok()
                    })
                    .or_else(|| self.sticker_references(&hash));
                FavoritePush {
                    file: dir.join(format!("{hash}.webp")),
                    hash,
                    favorite: state.favorite,
                    updated_at: state.updated_at,
                    action,
                }
            })
            .collect();
        self.favorites_pushing = true;
        let commands = self.commands.clone();
        tokio::spawn(async move {
            for push in pushes {
                let (hash, updated_at) = (push.hash.clone(), push.updated_at);
                let result = push_favorite(&client, push).await;
                let _ = commands.send(Command::FavoritePushed {
                    hash,
                    updated_at,
                    result,
                });
            }
            let _ = commands.send(Command::FavoritesPushed);
        });
    }

    /// CDN references for a sticker we have seen in a chat or on the phone's
    /// recent list, so a favorite need not be uploaded again.
    fn sticker_references(&self, hash: &str) -> Option<wa::sync_action_value::StickerAction> {
        if let Ok(phone) = self.archive.phone_stickers()
            && let Some(sticker) = phone.into_iter().find(|sticker| sticker.hash == hash)
            && let Ok(meta) = wa::StickerMetadata::decode_from_slice(&sticker.raw)
            && meta.direct_path.is_some()
        {
            return Some(action_of_metadata(&meta));
        }
        self.archive
            .sticker_message_raws(REFERENCE_SEARCH)
            .ok()?
            .into_iter()
            .filter_map(|raw| wa::Message::decode_from_slice(&raw).ok())
            .find_map(|message| {
                let sticker = message.base_message().sticker_message.as_option()?;
                let matches =
                    sticker_hash(sticker.file_sha256.as_deref(), None).as_deref() == Some(hash);
                (matches && sticker.direct_path.is_some()).then(|| action_of_message(sticker))
            })
    }

    /// Records the phone's copy of a favorite change.
    pub(super) fn favorite_pushed(
        &mut self,
        hash: &str,
        updated_at: i64,
        result: Result<Vec<u8>, String>,
    ) {
        match result {
            Ok(action) => {
                let _ = self
                    .archive
                    .favorite_sticker_pushed(hash, updated_at, Some(&action));
            }
            // Left unpushed, so the next connection tries again.
            Err(error) => log::warn!("could not sync a favorite sticker: {error}"),
        }
    }

    /// The push task finished; start another if changes arrived meanwhile.
    pub(super) fn favorites_pushed(&mut self) {
        self.favorites_pushing = false;
        if std::mem::take(&mut self.favorites_again) {
            self.push_favorites();
        }
    }

    /// Applies a favorite added or removed on the phone. The phone's change
    /// comes later in the sync order than anything it already had from us, so
    /// it wins unless a change made here is still on its way to the phone and
    /// is newer. A new favorite is copied from a local copy of the same sticker
    /// or fetched into the favorites folder, and fetched again on the next
    /// connection until its file arrives.
    pub(super) fn favorite_sticker_update(&mut self, update: &wa_events::FavoriteStickerUpdate) {
        let source = if update.sync_origin.is_full_sync() {
            "phone (full sync)"
        } else {
            "phone"
        };
        let Some(hash) = hash_of_filehash(&update.filehash) else {
            log::warn!(
                "ignored a favorite sticker change from the {source}: unreadable file hash ({} characters)",
                update.filehash.len()
            );
            return;
        };
        let Some(favorite) = update.action.is_favorite else {
            log::warn!("ignored a favorite sticker change from the {source}: no favorite flag");
            return;
        };
        // Syncd timestamps are milliseconds; a missing one reads as the epoch.
        let stamped = update.timestamp.as_millis();
        if let Ok(Some(known)) = self.archive.favorite_sticker(&hash)
            && !known.pushed
            && known.updated_at > stamped
        {
            log::info!("kept a newer favorite sticker change made here over one from the {source}");
            return;
        }
        // A sound still downloading must give way only to the phone's removal.
        // An addition keeps the request alive so its sound is saved.
        if !favorite {
            self.favorite_pending.remove(&hash);
        }
        let at = if stamped > 0 { stamped } else { now_millis() };
        // Removing a favorite carries no references; keep the ones we know.
        let action = fetchable(&update.action).then(|| update.action.encode_to_vec());
        if let Err(error) =
            self.archive
                .set_favorite_sticker(&hash, favorite, at, action.as_deref(), true)
        {
            log::warn!("could not record a favorite sticker: {error}");
        }
        log::info!(
            "favorite sticker {} on the {source}",
            if favorite { "added" } else { "removed" }
        );
        if !favorite {
            // Clear the sound first: a picture that stays keeps no stale one.
            let dir = self.dirs.saved_sticker_dir();
            if let Err(error) = super::super::sticker_store::remove_sound(&dir, &hash) {
                self.favorite_removal_failed(&format!("its sound could not be removed: {error}"));
            }
            let path = dir.join(format!("{hash}.webp"));
            if std::fs::remove_file(&path).is_ok() {
                self.emit_stickers();
            }
            return;
        }
        // A sound still downloading saves the picture and sound together, and
        // a sound a failed removal left must not come back with it.
        self.restore_favorite(&hash);
    }

    /// Whether the archive still has this sticker as a favorite, so work
    /// queued before a removal stays off.
    fn is_favorite(&self, hash: &str) -> bool {
        self.archive
            .favorite_sticker(hash)
            .ok()
            .flatten()
            .is_some_and(|known| known.favorite)
    }

    /// Brings a favorite's file into the favorites folder: from a copy of the
    /// same sticker already on this computer, otherwise from the CDN.
    fn fetch_favorite(&mut self, hash: String) {
        // A removal while it waited in line must not bring the picture back.
        if self.favorite_fetches.contains_key(&hash)
            || !self.is_favorite(&hash)
            || !self.favorite_restorable(&hash)
            || self.copy_local_favorite(&hash)
        {
            return;
        }
        let dir = self.dirs.saved_sticker_dir();
        let Some(file_sha256) = digest_of_hash(&hash) else {
            return;
        };
        let stored = self
            .archive
            .favorite_sticker(&hash)
            .ok()
            .flatten()
            .and_then(|known| known.action)
            .and_then(|raw| wa::sync_action_value::StickerAction::decode_from_slice(&raw).ok());
        let candidates: Vec<FavoriteDownload> = stored
            .into_iter()
            .chain(self.sticker_references(&hash))
            .filter(fetchable)
            .map(|action| FavoriteDownload {
                action,
                file_sha256: file_sha256.clone(),
            })
            .collect();
        if candidates.is_empty() {
            log::warn!(
                "could not fetch a favorite sticker: no download references and no local copy"
            );
            return;
        }
        let Some(client) = self.client.clone() else {
            log::info!("a favorite sticker will be fetched once connected");
            return;
        };
        // The bytes land beside the favorite, never on its final name, so a
        // removal during the transfer cannot bring the picture back.
        let staging = match staged_favorite(&dir) {
            Ok(staging) => staging,
            Err(error) => {
                log::warn!("could not fetch a favorite sticker: {error}");
                return;
            }
        };
        let staging_path = staging.to_path_buf();
        let session = self.star_session;
        let key = hash.clone();
        let commands = self.commands.clone();
        let task = tokio::spawn(async move {
            let mut result = Err("no download references".to_owned());
            for download in &candidates {
                result = download_attachment(
                    &client,
                    download,
                    &dir,
                    &staging_path,
                    ATTACHMENT_DOWNLOAD_LIMIT,
                )
                .await;
                if result.is_ok() {
                    break;
                }
            }
            let _ = commands.send(Command::FavoriteFetched {
                hash,
                session,
                result,
            });
        });
        self.favorite_fetches.insert(
            key,
            FavoriteFetch {
                staging,
                task: Some(task),
            },
        );
    }

    /// Saves a favorite from a copy of the same sticker already on this
    /// computer, which costs the servers nothing. Whether it did.
    fn copy_local_favorite(&mut self, hash: &str) -> bool {
        let Some(source) = self.local_sticker_copy(hash) else {
            return false;
        };
        match super::super::sticker_store::save(&self.dirs.saved_sticker_dir(), &source) {
            Ok(_) => {
                log::info!("favorite sticker copied from a local copy");
                self.emit_stickers();
                true
            }
            Err(error) => {
                log::warn!("could not copy a favorite sticker: {error}");
                false
            }
        }
    }

    /// A file on this computer holding the sticker with this content hash: in
    /// the phone's recent stickers, stickers from chats, or a pack.
    fn local_sticker_copy(&self, hash: &str) -> Option<PathBuf> {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Ok(phone) = self.archive.phone_stickers() {
            candidates.extend(
                phone
                    .into_iter()
                    .filter(|sticker| sticker.hash == hash)
                    .filter_map(|sticker| sticker.path),
            );
        }
        if let Ok(rows) = self.archive.recent_stickers(REFERENCE_SEARCH, true) {
            candidates.extend(rows.into_iter().filter_map(|sticker| {
                let raw = sticker.raw.as_deref()?;
                let message = wa::Message::decode_from_slice(raw).ok()?;
                let found = message.base_message().sticker_message.as_option()?;
                (sticker_hash(found.file_sha256.as_deref(), None).as_deref() == Some(hash))
                    .then_some(sticker.path)
            }));
        }
        candidates.extend(
            self.sticker_packs()
                .into_iter()
                .flat_map(|pack| pack.stickers)
                .filter(|path| {
                    path.file_stem()
                        .is_some_and(|stem| stem.to_string_lossy() == hash)
                }),
        );
        candidates.into_iter().find(|path| {
            std::fs::read(path)
                .is_ok_and(|bytes| super::super::sticker_store::content_hash(&bytes) == hash)
        })
    }

    /// Fetches favorites the phone named whose files never arrived, such as
    /// one whose download failed or that came while offline.
    pub(super) fn fetch_missing_favorites(&mut self) {
        let dir = self.dirs.saved_sticker_dir();
        let missing: Vec<String> = match self.archive.favorite_stickers_from_phone() {
            Ok(hashes) => hashes
                .into_iter()
                .filter(|hash| !dir.join(format!("{hash}.webp")).exists())
                .collect(),
            Err(error) => {
                log::warn!("could not list favorite stickers to fetch: {error}");
                return;
            }
        };
        // Copies already on this computer first; only the rest need the servers.
        let mut owed = Vec::new();
        for hash in missing {
            if !self.favorite_restorable(&hash) {
                continue;
            }
            if !self.copy_local_favorite(&hash) && !self.favorite_recently_gone(&hash) {
                owed.push(hash);
            }
        }
        let missing = owed;
        if !missing.is_empty() {
            log::info!(
                "fetching {} favorite stickers from the phone, a few at a time",
                missing.len()
            );
        }
        for hash in missing {
            self.sticker_pace.push(hash);
        }
        self.pump_favorite_stickers();
    }

    /// Starts the next favorites in line, unless the server asked to wait.
    pub(super) fn pump_favorite_stickers(&mut self) {
        if self.client.is_none() || self.sticker_pace.is_empty() {
            return;
        }
        for hash in self
            .sticker_pace
            .take(Instant::now(), self.favorite_fetches.len())
        {
            self.fetch_favorite(hash);
        }
    }

    /// Whether this favorite's file was gone from the servers not long ago,
    /// so asking again on this connection would only spend the rate limit.
    fn favorite_recently_gone(&self, hash: &str) -> bool {
        self.archive
            .meta(&format!("favorite_sticker_gone:{hash}"))
            .ok()
            .flatten()
            .and_then(|at| at.parse::<u64>().ok())
            .is_some_and(|at| {
                (crate::util::now().max(0) as u64).saturating_sub(at)
                    < super::sticker_pace::GONE_FOR.as_secs()
            })
    }

    /// Keeps a fetched favorite only when it is the sticker the phone named and
    /// is still wanted, publishing it under its final name.
    pub(super) fn favorite_fetched(
        &mut self,
        hash: &str,
        session: u64,
        result: Result<PathBuf, String>,
    ) {
        // A transfer from the account that left must not touch the next
        // account's transfer for the same sticker.
        if self.star_session != session {
            return;
        }
        let Some(fetch) = self.favorite_fetches.remove(hash) else {
            return;
        };
        match result {
            Ok(path) => {
                let matches = std::fs::read(&path)
                    .is_ok_and(|bytes| super::super::sticker_store::content_hash(&bytes) == hash);
                if !matches {
                    log::warn!("a favorite sticker did not match its hash");
                    return;
                }
                // The phone may have removed it while it downloaded.
                if !self.is_favorite(hash) {
                    log::info!("a removed favorite sticker is not kept");
                    return;
                }
                let target = self.dirs.saved_sticker_dir().join(format!("{hash}.webp"));
                match fetch.staging.persist_noclobber(&target) {
                    Ok(_) => {
                        log::info!("favorite sticker fetched from the phone");
                        self.emit_stickers();
                    }
                    Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
                        self.emit_stickers();
                    }
                    Err(error) => log::warn!(
                        "could not save a fetched favorite sticker: {}",
                        redacted(&error.error.to_string())
                    ),
                }
            }
            Err(error) if super::sticker_pace::rate_limited(&error) => {
                log::warn!("favorite sticker downloads paused: the server asked to slow down");
                self.sticker_pace.limited(Instant::now());
                self.sticker_pace.push(hash.to_owned());
            }
            // Gone from the servers: rest a week rather than ask each time.
            Err(error) if super::sticker_pace::gone(&error) => {
                log::warn!(
                    "a favorite sticker is no longer on WhatsApp's servers; asking again in a week"
                );
                let _ = self.archive.set_meta(
                    &format!("favorite_sticker_gone:{hash}"),
                    &crate::util::now().to_string(),
                );
            }
            // The phone's record stays, so the next connection tries again.
            Err(error) => log::warn!(
                "could not fetch a favorite sticker; retrying on the next connection: {}",
                redacted(&error)
            ),
        }
    }

    /// Favorites saved on the phone before ZapFast followed them, and the
    /// phone's "Keep chats archived", were already consumed by earlier syncs,
    /// and incremental syncs never repeat them. Rebuilds the collection
    /// holding them once, so they replay.
    pub(super) fn recover_favorites(&mut self) {
        if self.favorites_recovered
            || self.favorites_recovering
            || !matches!(self.status, LinkStatus::Connected)
        {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        self.favorites_recovering = true;
        log::info!("reading favorite stickers and chat settings from the phone");
        let commands = self.commands.clone();
        tokio::spawn(async move {
            use whatsapp_rust::WAPatchName;
            let complete = match client
                .resync_app_state(
                    [WAPatchName::RegularLow],
                    whatsapp_rust::AppStateResyncMode::Snapshot,
                )
                .await
            {
                Ok(report) => report.synced.contains(&WAPatchName::RegularLow),
                Err(error) => {
                    log::warn!(
                        "could not read favorite stickers and chat settings from the phone: {error}"
                    );
                    false
                }
            };
            let _ = commands.send(Command::FavoritesRecovered { complete });
        });
    }

    /// The one-time favorites replay finished, or waits for the next
    /// connection.
    pub(super) fn favorites_recovered(&mut self, complete: bool) {
        self.favorites_recovering = false;
        if !complete {
            log::warn!(
                "favorite stickers and chat settings from the phone not read yet; retrying on the next connection"
            );
            return;
        }
        self.favorites_recovered = true;
        for key in [FAVORITES_RECOVERED, UNARCHIVE_SETTING_RECOVERED] {
            if let Err(error) = self.archive.set_meta(key, "complete") {
                log::warn!("could not record the chat settings replay: {error}");
            }
        }
    }

    /// Downloads a pack shared in a chat into the cache and shows it. A pack
    /// opened before shows again without downloading.
    pub(super) fn view_sticker_pack(&mut self, chat: &str, message: &str) {
        let pack = self
            .archive
            .raw(chat, message)
            .ok()
            .flatten()
            .and_then(|raw| wa::Message::decode_from_slice(&raw).ok())
            .and_then(|message| {
                message
                    .base_message()
                    .sticker_pack_message
                    .as_option()
                    .cloned()
            });
        let Some(pack) = pack else {
            self.emit(Event::StickerPackPreview(Err(crate::i18n::gettext(
                self.locale,
                "This sticker pack is no longer available",
            )
            .into_owned())));
            return;
        };
        let name = pack.name.clone().unwrap_or_default();
        let publisher = pack.publisher.clone().unwrap_or_default();
        let id = pack
            .sticker_pack_id
            .clone()
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| message.to_owned());
        let dir = self
            .dirs
            .sticker_cache_dir()
            .join("shared")
            .join(sanitize(&id));
        let cached = dir
            .parent()
            .map(super::super::sticker_store::packs)
            .unwrap_or_default()
            .into_iter()
            .find(|listed| listed.dir == dir);
        if let Some(mut cached) = cached {
            cached.name = name;
            self.emit(Event::StickerPackPreview(Ok((cached, publisher))));
            return;
        }
        let Some(client) = self.client.clone() else {
            self.emit(Event::StickerPackPreview(Err(crate::i18n::gettext(
                self.locale,
                "Connect to WhatsApp to open this sticker pack",
            )
            .into_owned())));
            return;
        };
        if attachment_is_too_large(pack.file_length) {
            self.emit(Event::StickerPackPreview(Err(attachment_limit_text(
                self.locale,
            ))));
            return;
        }
        let commands = self.commands.clone();
        let locale = self.locale;

        tokio::spawn(async move {
            let result = async {
                let zip = client
                    .download(&pack, Default::default())
                    .await
                    .map_err(|error| {
                        crate::i18n::gettext(locale, "Could not download the sticker pack: {error}")
                            .replace("{error}", &error.to_string())
                    })?;
                let stickers: Vec<(String, Vec<String>)> = pack
                    .stickers
                    .iter()
                    .filter_map(|sticker| {
                        Some((sticker.file_name.clone()?, sticker.emojis.clone()))
                    })
                    .collect();
                let tray = pack.tray_icon_file_name.clone();
                let target = dir.clone();
                let label = name.clone();
                let stickers = tokio::task::spawn_blocking(move || {
                    super::super::sticker_import::extract_whatsapp_pack(
                        &zip,
                        &stickers,
                        tray.as_deref(),
                        &label,
                        &target,
                    )
                })
                .await
                .map_err(|error| error.to_string())??;
                Ok((
                    crate::model::StickerPack {
                        name,
                        dir,
                        stickers,
                        local: false,
                    },
                    publisher,
                ))
            }
            .await;
            let _ = commands.send(Command::StickerPackViewed { result });
        });
    }

    /// Copies a viewed pack into the packs here, under its own name.
    pub(super) fn add_sticker_pack(&mut self, dir: &Path, name: &str) {
        let root = self.dirs.sticker_cache_dir();
        if !dir.starts_with(&root) {
            return;
        }
        match super::super::sticker_import::copy_pack(dir, &self.packs_dir(), name) {
            Ok(name) => {
                self.emit_stickers();
                self.emit(Event::Info(
                    crate::i18n::gettext(self.locale, "Added sticker pack \"{name}\"")
                        .replace("{name}", &name.to_string()),
                ));
            }
            Err(error) => self.emit(Event::Error(
                crate::i18n::gettext(self.locale, "Could not add sticker pack: {error}")
                    .replace("{error}", &sticker_failure(self.locale, &error)),
            )),
        }
    }

    /// Sends one of our packs to a chat as a WhatsApp sticker pack.
    pub(super) fn send_sticker_pack(&mut self, chat: ChatId, dir: PathBuf) {
        let Some(client) = self.client.clone() else {
            self.emit(Event::Error(
                crate::i18n::gettext(self.locale, "Not connected to WhatsApp").into_owned(),
            ));
            return;
        };
        let Some(pack) = self
            .sticker_packs()
            .into_iter()
            .find(|pack| pack.dir == dir)
        else {
            return;
        };
        let publisher = self.me_name.clone().unwrap_or_default();
        let commands = self.commands.clone();
        let media = self.dirs.media_cache_dir();
        let me = self.me();
        let locale = self.locale;

        tokio::spawn(async move {
            let outcome = async {
                let prepared =
                    prepare_sticker_pack(locale, &client, pack.name, publisher, pack.stickers)
                        .await?;
                file_outbound(&client, &chat, &me, &media, prepared, None, Vec::new()).await
            }
            .await;
            match outcome {
                Ok((row, raw)) => {
                    let _ = commands.send(Command::Outbound {
                        chat,
                        row: Box::new(row),
                        raw,
                        turn: None,
                    });
                }
                Err(error) => {
                    let _ = commands.send(Command::Sent {
                        chat,
                        id: String::new(),
                        error: Some(
                            crate::i18n::gettext(
                                locale,
                                "Could not send the sticker pack: {error}",
                            )
                            .replace("{error}", &error.to_string()),
                        ),
                    });
                }
            }
        });
    }

    /// Applies a sticker the phone took out of Recent. Without a time the
    /// phone drops it unconditionally, so every earlier use goes.
    pub(super) fn recent_sticker_removed(&mut self, update: &wa_events::RemoveRecentStickerUpdate) {
        let Some(hash) = hash_of_filehash(&update.filehash) else {
            return;
        };
        let at = update
            .action
            .last_sticker_sent_ts
            .map(seconds)
            .unwrap_or_else(|| update.timestamp.as_secs());
        if let Err(error) = self.archive.remove_recent_sticker(&hash, at) {
            log::warn!("could not remove a recent sticker: {error}");
        }
        self.emit_stickers();
    }
}

/// Reads and checks a sticker and copies it to `file` in the media cache.
/// Runs off the worker: a sticker from an imported pack may be any size.
fn prepare_sticker(source: &Path, file: &Path, saved: &Path) -> Result<PreparedSticker, String> {
    let bytes = std::fs::read(source).map_err(|error| error.to_string())?;
    // A favorite carries its sound; an identical picture from a pack or
    // Recent stays silent.
    let sound = super::super::sticker_store::sound_for(source, saved, &bytes)?;
    let decoder = image::codecs::webp::WebPDecoder::new(std::io::Cursor::new(&bytes))
        .map_err(|error| error.to_string())?;
    let animated = decoder.has_animation();
    let (width, height) = image::ImageDecoder::dimensions(&decoder);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    }
    if let Err(error) = std::fs::write(file, &bytes) {
        // A full disk leaves the part that fitted, which no row refers to.
        let _ = std::fs::remove_file(file);
        return Err(error.to_string());
    }
    Ok(PreparedSticker {
        sha256: sha2::Sha256::digest(&bytes).to_vec(),
        bytes,
        file: file.to_owned(),
        animated,
        width,
        height,
        sound,
    })
}

/// Prepares a sticker off the worker, then waits for the sticker picked
/// before it to be filed, so bubbles show in click order.
async fn prepare_in_order(
    path: PathBuf,
    file: PathBuf,
    saved: PathBuf,
    filed_before: Option<tokio::sync::oneshot::Receiver<()>>,
) -> Result<PreparedSticker, String> {
    let sticker = tokio::task::spawn_blocking(move || prepare_sticker(&path, &file, &saved))
        .await
        .unwrap_or_else(|error| Err(error.to_string()));
    if let Some(filed_before) = filed_before {
        let _ = filed_before.await;
    }
    sticker
}

impl Worker {
    /// Dispatches a sticker with its explicit quote and returns both on refusal.
    pub(super) fn send_sticker(
        &mut self,
        chat: ChatId,
        path: PathBuf,
        quoting: Option<crate::model::ReplyTarget>,
    ) {
        let quote = match self.quote_target(&chat, quoting.as_ref()) {
            Ok(quote) => quote,
            Err(reason) => {
                self.refuse(chat, quoting, Unsent::Sticker, reason);
                return;
            }
        };
        let Some(client) = self.connected_client() else {
            self.refuse(chat, quoting, Unsent::Sticker, Refusal::Offline);
            return;
        };
        let id = client.generate_message_id().into_string();
        let file = media_path(&self.dirs.media_cache_dir(), &chat, &id, "image/webp", None);
        // Its place in line and its time are the click's, so stickers show
        // and go out in the order they were picked.
        let (previous, turn) = take_turn(&mut self.sticker_turns, self.privacy_generation, &chat);
        let pick = Box::new(StickerPick {
            chat,
            id,
            timestamp: crate::util::now(),
            quote,
            turn,
            previous,
        });
        let (filed_before, filed) = join_line(&mut self.sticker_filings, &pick.chat);
        let saved = self.dirs.saved_sticker_dir();
        let commands = self.commands.clone();
        tokio::spawn(async move {
            let sticker = prepare_in_order(path, file, saved, filed_before).await;
            let _ = commands.send(Command::StickerFiled { pick, sticker });
            drop(filed);
        });
    }

    /// Shows a prepared sticker in its chat, then uploads it and sends it
    /// after the sticker picked before it.
    pub(super) fn sticker_filed(
        &mut self,
        pick: StickerPick,
        sticker: Result<PreparedSticker, String>,
    ) {
        let StickerPick {
            chat,
            id,
            timestamp,
            quote,
            turn,
            previous,
        } = pick;
        // Picked before a sign-out: dropping the turn lets the next one go.
        if turn.generation != self.privacy_generation {
            if let Ok(sticker) = &sticker {
                let _ = std::fs::remove_file(&sticker.file);
            }
            return;
        }
        let sticker = match sticker {
            Ok(sticker) => sticker,
            Err(error) => return self.refuse_sticker(&error, turn, previous),
        };
        let filed = match self.connected_client() {
            Some(client) => self
                .file_sticker(&chat, &id, timestamp, quote, &sticker)
                .map(|(row, message)| (client, row, message)),
            None => Err("Not connected to WhatsApp".to_owned()),
        };
        let (client, row, message) = match filed {
            Ok(filed) => filed,
            Err(error) => {
                // Refused before a row refers to it, the cached copy is no one's.
                let _ = std::fs::remove_file(&sticker.file);
                return self.refuse_sticker(&error, turn, previous);
            }
        };
        self.sticker_uploads
            .insert(row.id.clone(), row.chat.clone());
        let bytes = sticker.bytes;
        let sound = sticker.sound;
        let commands = self.commands.clone();
        tokio::spawn(async move {
            let uploaded = within_deadline(
                UPLOAD_DEADLINE,
                upload_sticker(&client, bytes, message, sound),
            )
            .await;
            if let Some(previous) = previous {
                let _ = previous.await;
            }
            let _ = commands.send(match uploaded {
                Ok(message) => Command::Outbound {
                    chat: row.chat.clone(),
                    row: Box::new(row),
                    raw: message.encode_to_vec(),
                    turn: Some(turn),
                },
                Err(error) => Command::StickerUploadFailed {
                    chat: row.chat,
                    id: row.id,
                    turn,
                    error,
                },
            });
        });
    }

    /// Marks a sticker whose upload failed as not sent, unless the account it
    /// was sent from has signed out since.
    pub(super) fn sticker_upload_failed(
        &mut self,
        chat: &str,
        id: &str,
        turn: &SendTurn,
        error: &str,
    ) {
        if turn.generation != self.privacy_generation {
            return;
        }
        self.sticker_uploads.remove(id);
        // Its chat may have moved to its phone number while it uploaded.
        let chat = self.canonical_str(chat);
        self.settle_unsent(&chat, id);
        self.emit(Event::Error(
            crate::i18n::gettext(self.locale, "Message not sent: {error}")
                .replace("{error}", &failure_text(self.locale, error)),
        ));
    }

    /// Marks the stickers still uploading as not sent. ZapFast is quitting,
    /// and nothing sends them after it starts again.
    pub(super) fn settle_sticker_uploads(&mut self) {
        for (id, chat) in std::mem::take(&mut self.sticker_uploads) {
            let chat = self.canonical_str(&chat);
            self.settle_unsent(&chat, &id);
        }
    }

    /// Says why a picked sticker was not sent, and holds its place in line
    /// until the one before it is out, so the one after cannot pass that one.
    fn refuse_sticker(
        &self,
        error: &str,
        turn: SendTurn,
        previous: Option<tokio::sync::oneshot::Receiver<()>>,
    ) {
        self.emit(Event::Error(
            crate::i18n::gettext(self.locale, "Could not send the sticker: {error}")
                .replace("{error}", &failure_text(self.locale, error)),
        ));
        tokio::spawn(async move {
            if let Some(previous) = previous {
                let _ = previous.await;
            }
            drop(turn);
        });
    }

    /// Stores a prepared sticker's row, so its bubble shows with the clock
    /// before its upload.
    fn file_sticker(
        &mut self,
        chat: &str,
        id: &str,
        timestamp: i64,
        quote: Option<(wa::ContextInfo, Quoted)>,
        sticker: &PreparedSticker,
    ) -> Result<(Message, wa::Message), String> {
        // The chat may have moved to its phone number since the click.
        let chat = self.canonical_str(chat);
        let mut message = sticker_message(sticker);
        let quoted = attach_quote(&mut message, quote)?;
        let mut media = media(
            Some(&"image/webp".to_owned()),
            Some(sticker.bytes.len() as u64),
            Some(sticker.width),
            Some(sticker.height),
        );
        media.path = Some(sticker.file.clone());
        let row = Message {
            id: id.to_owned(),
            chat,
            sender: self.me(),
            sender_name: None,
            from_me: true,
            timestamp,
            content: Content::Sticker {
                media,
                animated: sticker.animated,
                // The raw message carries the sound's keys, so playback
                // downloads it as a received sticker's does.
                audio: sticker.sound.is_some().then(crate::model::Motion::default),
            },
            status: Delivery::Pending,
            delivered_at: None,
            read_at: None,
            quoted,
            reactions: Vec::new(),
            history_order: None,
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        };
        if !self.store_message(row.clone(), Some(message.encode_to_vec()), None) {
            return Err("The message could not be saved".to_owned());
        }
        Ok((row, message))
    }
}

/// A sticker body as it stands before its upload. Its hash is set already,
/// so Recent knows it by the same hash before and after the upload.
fn sticker_message(sticker: &PreparedSticker) -> wa::Message {
    let mut message = wa::Message::default();
    message.sticker_message = MessageField::some({
        let mut proto = wa::message::StickerMessage::default();
        proto.mimetype = Some("image/webp".to_owned());
        proto.file_sha256 = Some(sticker.sha256.clone());
        proto.is_animated = Some(sticker.animated);
        proto.width = Some(sticker.width);
        proto.height = Some(sticker.height);
        proto
    });
    message
}

/// A proxied upload has no HTTP timeout, and the next sticker in its chat
/// waits for this one to settle.
const UPLOAD_DEADLINE: std::time::Duration = std::time::Duration::from_secs(60);

/// Fails `work` that has not finished by `deadline`.
async fn within_deadline<T>(
    deadline: std::time::Duration,
    work: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    tokio::time::timeout(deadline, work)
        .await
        .map_err(|_| "The sticker upload timed out".to_owned())?
}

/// Uploads a sticker and adds to its message where to fetch it.
async fn upload_sticker(
    client: &Client,
    bytes: Vec<u8>,
    mut message: wa::Message,
    sound: Option<super::super::sticker_store::SavedSound>,
) -> Result<wa::Message, String> {
    let upload = client
        .upload(bytes, MediaType::Sticker, UploadOptions::default())
        .await
        .map_err(|error| error.to_string())?;
    let sticker = message
        .sticker_message
        .as_option_mut()
        .ok_or_else(|| "Sticker message is missing".to_owned())?;
    sticker.url = Some(upload.url);
    sticker.direct_path = Some(upload.direct_path);
    sticker.media_key = Some(upload.media_key.as_bytes().to_vec());
    sticker.file_enc_sha256 = Some(upload.file_enc_sha256.as_bytes().to_vec());
    sticker.file_sha256 = Some(upload.file_sha256.as_bytes().to_vec());
    sticker.file_length = Some(upload.file_length);
    sticker.media_key_timestamp = Some(upload.media_key_timestamp);
    if let Some(sound) = sound {
        let audio_upload = client
            .upload(sound.bytes, MediaType::Audio, UploadOptions::default())
            .await
            .map_err(|error| error.to_string())?;
        let mut options = AudioOptions::default().with_mimetype(sound.mime);
        if let Some(seconds) = sound.seconds {
            options = options.with_duration_seconds(seconds);
        }
        let audio = audio_message(audio_upload, options)
            .audio_message
            .into_option();
        attach_sticker_audio(&mut message, audio);
    }
    Ok(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHAT: &str = "15550000001@s.whatsapp.net";

    #[tokio::test]
    async fn a_stalled_upload_fails_at_its_deadline() {
        let stalled = std::future::pending::<Result<(), String>>();
        let outcome = within_deadline(std::time::Duration::from_millis(10), stalled).await;
        assert_eq!(outcome, Err("The sticker upload timed out".to_owned()));
    }

    /// Prepares and files a one-pixel sticker the way a send does, before
    /// any upload.
    fn filed_sticker(worker: &mut Worker) -> (Message, wa::Message) {
        let sticker = prepared_sticker(worker);
        worker
            .file_sticker(CHAT, "sticker", crate::util::now(), None, &sticker)
            .expect("filed")
    }

    fn one_pixel_webp() -> Vec<u8> {
        let mut bytes = Vec::new();
        image::codecs::webp::WebPEncoder::new_lossless(&mut bytes)
            .encode(&[0; 4], 1, 1, image::ExtendedColorType::Rgba8)
            .expect("webp");
        bytes
    }

    /// A one-pixel sticker read and cached as a click does.
    fn prepared_sticker(worker: &Worker) -> PreparedSticker {
        let dir = worker.dirs.media_cache_dir();
        std::fs::create_dir_all(&dir).expect("cache");
        let source = dir.join("source.webp");
        std::fs::write(&source, one_pixel_webp()).expect("sticker");
        prepare_sticker(
            &source,
            &dir.join("cached.webp"),
            &worker.dirs.saved_sticker_dir(),
        )
        .expect("prepared")
    }

    fn pick(
        worker: &mut Worker,
        previous: Option<tokio::sync::oneshot::Receiver<()>>,
    ) -> StickerPick {
        let (_, turn) = take_turn(
            &mut worker.sticker_turns,
            worker.privacy_generation,
            &CHAT.into(),
        );
        StickerPick {
            chat: CHAT.into(),
            id: "sticker".into(),
            timestamp: crate::util::now(),
            quote: None,
            turn,
            previous,
        }
    }

    fn status(worker: &Worker) -> Option<Delivery> {
        let row = worker.archive.message(CHAT, "sticker").expect("archive");
        row.map(|row| row.status)
    }

    /// Whether `outbound` reached the send: offline, it then says so.
    fn tried_to_send(events: &std::sync::mpsc::Receiver<Event>) -> bool {
        events
            .try_iter()
            .any(|event| matches!(event, Event::Error(_)))
    }

    #[test]
    fn a_file_that_is_not_a_sticker_is_not_cached() {
        let root = tempfile::tempdir().expect("temp");
        let source = root.path().join("not-a-sticker.webp");
        std::fs::write(&source, b"plain text").expect("write");
        let cached = root.path().join("cache/copy.webp");
        assert!(prepare_sticker(&source, &cached, &root.path().join("saved")).is_err());
        assert!(!cached.exists());
    }

    #[test]
    fn a_sticker_shows_before_its_upload() {
        let (mut worker, _root, _events, mut commands) = sticker_worker();
        filed_sticker(&mut worker);

        let row = worker
            .archive
            .message(CHAT, "sticker")
            .expect("archive")
            .expect("row");
        assert_eq!(row.status, Delivery::Pending);
        let Content::Sticker { media, .. } = &row.content else {
            panic!("not a sticker: {:?}", row.content);
        };
        assert!(media.path.as_ref().is_some_and(|path| path.exists()));
        assert!(commands.try_recv().is_err());
    }

    #[tokio::test]
    async fn a_sticker_deleted_while_uploading_is_not_sent() {
        let (mut worker, _root, events, _commands) = sticker_worker();
        let (row, message) = filed_sticker(&mut worker);
        worker
            .handle_command(Command::DeleteLocal {
                chat: CHAT.into(),
                id: "sticker".into(),
            })
            .await;
        worker
            .handle_command(Command::MessageDeletedForMe {
                generation: worker.privacy_generation,
                chat: CHAT.into(),
                id: "sticker".into(),
                outcome: MessageRemovalOutcome::Accepted,
            })
            .await;
        assert!(
            worker
                .archive
                .message(CHAT, "sticker")
                .expect("archive")
                .is_none()
        );
        events.try_iter().for_each(drop);

        worker.outbound(CHAT.into(), row, message.encode_to_vec(), None);
        assert!(!tried_to_send(&events));
    }

    /// A deletion the phone has not confirmed keeps the row, so the dropped
    /// send must not leave its clock waiting.
    #[test]
    fn a_sticker_whose_deletion_is_pending_fails_instead_of_waiting() {
        let (mut worker, _root, events, _commands) = sticker_worker();
        let (row, message) = filed_sticker(&mut worker);
        worker
            .message_removals_in_flight
            .insert((CHAT.into(), "sticker".into()));
        events.try_iter().for_each(drop);

        worker.outbound(CHAT.into(), row, message.encode_to_vec(), None);
        let events: Vec<Event> = events.try_iter().collect();
        assert!(!events.iter().any(|event| matches!(event, Event::Error(_))));
        assert_eq!(status(&worker), Some(Delivery::Failed));
        assert!(
            events
                .iter()
                .any(|event| matches!(event, Event::ChatUpdated(chat) if chat.id == CHAT)),
            "the chat list drops its clock too"
        );
    }

    #[test]
    fn a_sticker_files_under_the_chat_it_moved_to() {
        let (mut worker, _root, _events, _commands) = sticker_worker();
        let sticker = prepared_sticker(&worker);
        worker
            .lid_to_pn
            .insert("99".into(), CHAT.trim_end_matches("@s.whatsapp.net").into());

        let (row, _) = worker
            .file_sticker("99@lid", "sticker", crate::util::now(), None, &sticker)
            .expect("filed");
        assert_eq!(row.chat, CHAT);
        assert_eq!(status(&worker), Some(Delivery::Pending));
    }

    /// Recent knows a sticker by its hash, so it must not change at upload.
    #[test]
    fn a_filed_sticker_carries_its_hash_before_upload() {
        let (mut worker, _root, _events, _commands) = sticker_worker();
        let (_, message) = filed_sticker(&mut worker);
        let bytes =
            std::fs::read(worker.dirs.media_cache_dir().join("cached.webp")).expect("cached");
        let hash = sha2::Sha256::digest(&bytes).to_vec();
        assert_eq!(
            message.sticker_message.file_sha256.as_deref(),
            Some(&hash[..])
        );
    }

    #[tokio::test]
    async fn a_sticker_refused_before_filing_leaves_no_cached_file() {
        let (mut worker, _root, _events, _commands) = sticker_worker();
        let sticker = prepared_sticker(&worker);
        let file = sticker.file.clone();
        let pick = pick(&mut worker, None);

        // Offline: no client to upload with.
        worker.sticker_filed(pick, Ok(sticker));
        assert!(!file.exists());
        assert_eq!(status(&worker), None);
    }

    /// A, B, C picked in turn: B failing must not let C go before A.
    #[tokio::test]
    async fn a_sticker_that_fails_keeps_its_place_in_line() {
        let (mut worker, _root, _events, _commands) = sticker_worker();
        let (a_done, a) = tokio::sync::oneshot::channel::<()>();
        let b = pick(&mut worker, Some(a));
        let mut c_waits = worker.sticker_turns.remove(CHAT).expect("line");

        worker.sticker_filed(b, Err("unreadable".into()));
        tokio::task::yield_now().await;
        assert!(matches!(
            c_waits.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ));
        drop(a_done);
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(1), c_waits)
                .await
                .is_ok(),
            "C may go once A is out"
        );
    }

    /// B read before A still waits for A to be filed, so A's bubble is first.
    #[tokio::test]
    async fn a_sticker_read_early_waits_for_the_one_picked_before() {
        let (worker, _root, _events, _commands) = sticker_worker();
        let source = prepared_sticker(&worker).file;
        let (a_filed, filed_before) = tokio::sync::oneshot::channel::<()>();
        let b = tokio::spawn(prepare_in_order(
            source,
            worker.dirs.media_cache_dir().join("b.webp"),
            worker.dirs.saved_sticker_dir(),
            Some(filed_before),
        ));
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(!b.is_finished());
        drop(a_filed);
        assert!(b.await.expect("task").is_ok());
    }

    /// An unconfirmed deletion is retried later, but the sticker must not go
    /// out meanwhile.
    #[test]
    fn a_sticker_whose_deletion_is_unconfirmed_is_not_sent() {
        let (mut worker, _root, events, _commands) = sticker_worker();
        let (row, message) = filed_sticker(&mut worker);
        // What an Uncertain answer leaves: the deletion queued, unconfirmed.
        let account = worker.me_pn.clone().expect("account");
        worker
            .archive
            .queue_message_removal(&account, CHAT, "sticker")
            .expect("queued");
        assert_eq!(status(&worker), Some(Delivery::Pending), "the row stays");
        events.try_iter().for_each(drop);

        worker.outbound(CHAT.into(), row, message.encode_to_vec(), None);
        assert!(!tried_to_send(&events));
        assert_eq!(status(&worker), Some(Delivery::Failed));
    }

    /// Offline when the upload is done: the clock gives way to failed.
    #[test]
    fn a_sticker_uploaded_while_offline_fails_instead_of_waiting() {
        let (mut worker, _root, _events, _commands) = sticker_worker();
        let (row, message) = filed_sticker(&mut worker);

        worker.outbound(CHAT.into(), row, message.encode_to_vec(), None);
        assert_eq!(status(&worker), Some(Delivery::Failed));
    }

    /// The upload's download keys are kept only by the final write, so a
    /// sticker whose write fails is not sent.
    #[tokio::test]
    async fn a_sticker_whose_final_write_fails_is_not_sent() {
        let (mut worker, _root, _bot, _commands, events) = picker_worker().await;
        let (row, message) = filed_sticker(&mut worker);
        worker.archive.execute_for_tests(
            "CREATE TRIGGER refuse_write BEFORE UPDATE OF raw ON messages
             BEGIN SELECT RAISE(ABORT, 'fixture failure'); END;",
        );
        events.try_iter().for_each(drop);

        worker.outbound(CHAT.into(), row, message.encode_to_vec(), None);
        let errors: Vec<String> = events
            .try_iter()
            .filter_map(|event| match event {
                Event::Error(error) => Some(error),
                _ => None,
            })
            .collect();
        assert_eq!(errors, ["Could not save the message, so it was not sent"]);
    }

    #[test]
    fn a_sticker_in_a_chat_cleared_while_uploading_is_not_sent() {
        let (mut worker, _root, events, _commands) = sticker_worker();
        let (row, message) = filed_sticker(&mut worker);
        worker.remove_chat(CHAT, row.timestamp, false);
        assert_eq!(status(&worker), None);
        events.try_iter().for_each(drop);

        worker.outbound(CHAT.into(), row, message.encode_to_vec(), None);
        assert!(!tried_to_send(&events));
    }

    /// The chat may move to its phone number while the sticker uploads: a
    /// failed upload still settles the row where it now lives.
    #[tokio::test]
    async fn a_failed_sticker_settles_in_the_chat_it_moved_to() {
        let (mut worker, _root, _events, _commands) = sticker_worker();
        filed_sticker(&mut worker);
        worker
            .lid_to_pn
            .insert("99".into(), CHAT.trim_end_matches("@s.whatsapp.net").into());

        let turn = pick(&mut worker, None).turn;
        worker
            .handle_command(Command::StickerUploadFailed {
                chat: "99@lid".into(),
                id: "sticker".into(),
                turn,
                error: "refused".into(),
            })
            .await;
        assert_eq!(status(&worker), Some(Delivery::Failed));
    }

    /// The account that sent it is gone: its error is not the next one's.
    #[tokio::test]
    async fn an_upload_failing_after_a_sign_out_says_nothing() {
        let (mut worker, _root, events, _commands) = sticker_worker();
        let turn = pick(&mut worker, None).turn;
        worker.privacy_generation += 1;
        events.try_iter().for_each(drop);

        worker
            .handle_command(Command::StickerUploadFailed {
                chat: CHAT.into(),
                id: "sticker".into(),
                turn,
                error: "refused".into(),
            })
            .await;
        assert_eq!(events.try_iter().count(), 0);
    }

    /// Without a row there is no bubble to follow, so it is refused, not sent.
    #[test]
    fn a_sticker_whose_row_cannot_be_saved_is_refused() {
        let (mut worker, _root, _events, _commands) = sticker_worker();
        worker.archive.execute_for_tests(
            "CREATE TRIGGER refuse_insert BEFORE INSERT ON messages
             BEGIN SELECT RAISE(ABORT, 'fixture failure'); END;",
        );
        let sticker = prepared_sticker(&worker);
        let filed = worker.file_sticker(CHAT, "sticker", crate::util::now(), None, &sticker);
        assert_eq!(
            filed.err().as_deref(),
            Some("The message could not be saved")
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_sticker_that_does_not_fit_on_the_disk_leaves_no_file() {
        let (worker, root, _events, _commands) = sticker_worker();
        let source = prepared_sticker(&worker).file;
        // Every write to /dev/full fails as on a full disk.
        let cached = root.path().join("full.webp");
        std::os::unix::fs::symlink("/dev/full", &cached).expect("link");
        assert!(prepare_sticker(&source, &cached, &worker.dirs.saved_sticker_dir()).is_err());
        assert!(cached.symlink_metadata().is_err());
    }

    /// Nothing sends it after a restart, so its clock must not wait for that.
    #[test]
    fn a_sticker_still_uploading_when_zapfast_quits_is_marked_failed() {
        let (mut worker, _root, _events, _commands) = sticker_worker();
        filed_sticker(&mut worker);
        worker.sticker_uploads.insert("sticker".into(), CHAT.into());
        worker.settle_sticker_uploads();
        assert_eq!(status(&worker), Some(Delivery::Failed));
    }

    #[test]
    fn a_chat_that_moves_to_its_number_keeps_its_lines() {
        let (mut worker, _root, _events, _commands) = sticker_worker();
        let lid: ChatId = "99@lid".into();
        let (_, _file) = worker.send_turn(&lid);
        let (_, _sticker) = take_turn(&mut worker.sticker_turns, 0, &lid);
        let (_, _filed) = join_line(&mut worker.sticker_filings, &lid);
        worker.learn_lid("99", CHAT.trim_end_matches("@s.whatsapp.net"));
        for line in [
            &worker.send_turns,
            &worker.sticker_turns,
            &worker.sticker_filings,
        ] {
            assert!(line.contains_key(CHAT) && !line.contains_key(&lid));
        }
    }

    /// Before its upload a sticker has no download references, so a forward
    /// would send one nobody can open.
    #[test]
    fn an_unsent_sticker_is_not_forwarded() {
        let (mut worker, _root, events, _commands) = sticker_worker();
        filed_sticker(&mut worker);
        events.try_iter().for_each(drop);

        let to = "15550000002@s.whatsapp.net".to_owned();
        assert!(worker.forward_job(&CHAT.into(), "sticker", &to).is_none());
        assert!(tried_to_send(&events));
    }

    #[test]
    fn a_shared_sticker_pack_reads_as_a_pack_in_the_chat() {
        let message = {
            let mut proto = wa::Message::default();
            proto.sticker_pack_message = MessageField::some({
                let mut proto = wa::message::StickerPackMessage::default();
                proto.name = Some("Ducks".into());
                proto.publisher = Some("Ada".into());
                proto.caption = Some("  ".into());
                proto.stickers = vec![Default::default(); 3];
                proto
            });
            proto
        };
        assert_eq!(
            classify(&message),
            Some(Content::StickerPack {
                name: "Ducks".into(),
                publisher: "Ada".into(),
                count: 3,
                caption: None,
            })
        );
    }

    #[test]
    fn filehashes_and_content_hashes_name_the_same_sticker() {
        let hash = crate::backend::sticker_store::content_hash(b"sticker");
        let filehash = filehash_of_hash(&hash).expect("encodes");
        assert_eq!(filehash.len(), 44, "base64 of 32 bytes");
        assert_eq!(hash_of_filehash(&filehash).as_deref(), Some(hash.as_str()));
        assert!(hash_of_filehash("not base64!").is_none());
        assert!(hash_of_filehash("c2hvcnQ=").is_none(), "too short");
        assert!(filehash_of_hash("abc").is_none());
        // The same digest written without padding or URL-safe still names it.
        use base64::Engine;
        let digest = digest_of_hash(&hash).expect("digest");
        for engine in [
            base64::engine::general_purpose::STANDARD_NO_PAD,
            base64::engine::general_purpose::URL_SAFE,
            base64::engine::general_purpose::URL_SAFE_NO_PAD,
        ] {
            assert_eq!(
                hash_of_filehash(&engine.encode(&digest)).as_deref(),
                Some(hash.as_str())
            );
        }
    }

    /// Bytes standing in for a WebP sticker file, distinct per test.
    fn sticker_bytes(tag: &str) -> Vec<u8> {
        format!("RIFF....WEBPVP8L sticker {tag}").into_bytes()
    }

    /// A `favoriteSticker` change as the phone syncs it, in upstream's test
    /// format: indexed by the standard base64 SHA-256 of the sticker file,
    /// carrying the CDN references a companion fetches it by, stamped in
    /// milliseconds (`0` when the phone sent no timestamp, which upstream
    /// turns into the epoch).
    fn phone_favorite(
        bytes: &[u8],
        favorite: bool,
        at_ms: i64,
    ) -> wa_events::FavoriteStickerUpdate {
        use base64::Engine;
        use sha2::{Digest, Sha256};
        let filehash = base64::engine::general_purpose::STANDARD.encode(Sha256::digest(bytes));
        let action = {
            let mut proto = wa::sync_action_value::StickerAction::default();
            proto.url =
                Some("https://mmg.whatsapp.net/v/t62.15575-24/sticker.enc?oh=x&oe=y".into());
            proto.file_enc_sha256 = Some(vec![9; 32]);
            proto.media_key = Some(vec![7; 32]);
            proto.mimetype = Some("image/webp".into());
            proto.height = Some(512);
            proto.width = Some(512);
            proto.direct_path = Some("/v/t62.15575-24/sticker.enc?oh=x&oe=y".into());
            proto.file_length = Some(bytes.len() as u64);
            proto.is_favorite = Some(favorite);
            proto.device_id_hint = Some(0);
            proto
        };
        wa_events::FavoriteStickerUpdate::builder()
            .filehash(filehash)
            .timestamp(whatsapp_rust::wacore::time::from_millis_or_now(at_ms))
            .action(Box::new(action))
            .sync_origin(whatsapp_rust::types::events::AppStateSyncOrigin::from_full_sync(false))
            .build()
    }

    fn sticker_worker() -> (
        Worker,
        tempfile::TempDir,
        std::sync::mpsc::Receiver<Event>,
        mpsc::UnboundedReceiver<Command>,
    ) {
        let (mut worker, events, commands, _wa) = super::super::receipt_tests::worker();
        let root = tempfile::tempdir().expect("temp");
        worker.dirs = crate::paths::AppDirs::under(root.path()).as_account();
        (worker, root, events, commands)
    }

    fn favorites_listed(events: &std::sync::mpsc::Receiver<Event>) -> Option<Vec<PathBuf>> {
        events
            .try_iter()
            .filter_map(|event| match event {
                Event::Stickers { favorites, .. } => Some(favorites),
                _ => None,
            })
            .last()
    }

    /// Starts a favorite fetch as the worker does, without a connection: its
    /// bytes wait in a staging file in the favorites folder.
    fn fetching(worker: &mut Worker, hash: &str) -> PathBuf {
        let dir = worker.dirs.saved_sticker_dir();
        let staging = staged_favorite(&dir).expect("staging");
        let path = staging.to_path_buf();
        worker.favorite_fetches.insert(
            hash.to_owned(),
            FavoriteFetch {
                staging,
                task: None,
            },
        );
        path
    }

    #[tokio::test]
    async fn the_recent_shelf_updates_once_its_batch_of_fetches_is_in() {
        let (mut worker, _root, events, _commands) = sticker_worker();
        worker.sticker_fetches = ["first", "second"].map(str::to_owned).into();
        let listed = |events: &std::sync::mpsc::Receiver<Event>| {
            events
                .try_iter()
                .filter(|event| matches!(event, Event::Stickers { .. }))
                .count()
        };
        worker
            .handle_command(Command::StickerFetched {
                hash: "first".into(),
                result: Err("offline".into()),
            })
            .await;
        assert_eq!(
            listed(&events),
            0,
            "the open grid is not reshuffled mid-batch"
        );
        worker
            .handle_command(Command::StickerFetched {
                hash: "second".into(),
                result: Err("offline".into()),
            })
            .await;
        assert_eq!(listed(&events), 1);
    }

    /// Opening the picker downloads many chat stickers at once; the shelves
    /// are listed once the batch is in, not once per sticker.
    #[tokio::test]
    async fn the_shelves_update_once_their_batch_of_downloads_is_in() {
        let (mut worker, _root, events, _commands) = sticker_worker();
        let chat = "a@s.whatsapp.net".to_owned();
        worker.sticker_downloads = [(chat.clone(), "1".into()), (chat.clone(), "2".into())].into();
        let listed = |events: &std::sync::mpsc::Receiver<Event>| {
            events
                .try_iter()
                .filter(|event| matches!(event, Event::Stickers { .. }))
                .count()
        };
        for (id, expected) in [("1", 0), ("2", 1)] {
            worker
                .handle_command(Command::Downloaded {
                    card: None,
                    chat: chat.clone(),
                    id: id.into(),
                    result: Err("offline".into()),
                })
                .await;
            assert_eq!(listed(&events), expected, "after download {id}");
        }
    }

    /// Archives a sticker we sent in `chat` whose file was never fetched,
    /// with the references a download needs.
    fn sent_sticker_without_file(worker: &Worker, chat: &str, id: &str, at: i64) {
        sent_sticker(worker, chat, id, at, None);
    }

    fn sent_sticker(worker: &Worker, chat: &str, id: &str, at: i64, path: Option<PathBuf>) {
        use crate::model::{Content, Media, MediaState};
        let mut message = crate::archive::tests::message(chat, id, at, true);
        message.content = Content::Sticker {
            media: Media {
                mime: "image/webp".into(),
                size: 100,
                width: Some(512),
                height: Some(512),
                album: None,
                path,
                state: MediaState::Idle,
            },
            animated: false,
            audio: None,
        };
        let mut sticker = wa::message::StickerMessage::default();
        sticker.direct_path = Some(format!("/v/t62.15575-24/{id}.enc"));
        sticker.media_key = Some(vec![1; 32]);
        sticker.file_enc_sha256 = Some(vec![2; 32]);
        sticker.file_sha256 = Some(vec![3; 32]);
        sticker.file_length = Some(100);
        sticker.mimetype = Some("image/webp".into());
        let mut raw = wa::Message::default();
        raw.sticker_message = MessageField::some(sticker);
        let raw = raw.encode_to_vec();
        worker
            .archive
            .insert_message(&message, Some(&raw))
            .expect("inserted");
    }

    /// A worker with a client that is built but never connected, so the
    /// downloads it starts never reach the network.
    async fn picker_worker() -> (
        Worker,
        tempfile::TempDir,
        Bot,
        mpsc::UnboundedReceiver<Command>,
        std::sync::mpsc::Receiver<Event>,
    ) {
        let (mut worker, root, events, commands) = sticker_worker();
        let store = whatsapp_rust::store::SqliteStore::open(
            &root.path().join("session.db").to_string_lossy(),
        )
        .await
        .expect("store");
        let bot = Bot::builder()
            .with_backend(store)
            .build()
            .await
            .expect("bot");
        worker.client = Some(bot.client());
        let chat = "a@s.whatsapp.net";
        worker.archive.ensure_chat(chat, "A").expect("chat");
        (worker, root, bot, commands, events)
    }

    /// A sticker the phone listed long ago and we just sent goes to the top
    /// of Recent: the newer use wins, not the phone's older one.
    #[tokio::test]
    async fn a_sticker_sent_again_moves_to_the_top_of_recent() {
        let (mut worker, root, _bot, _commands, events) = picker_worker().await;
        let file = |name: &str| {
            let path = root.path().join(name);
            std::fs::write(&path, b"webp").unwrap();
            path
        };
        // The phone's: ours (the hash a sent copy has) long ago, another later.
        let ours = super::super::sticker_hash(Some(&[3; 32]), Some(&[2; 32])).unwrap();
        let ours_path = file("ours.webp");
        let other_path = file("other.webp");
        for (hash, path, used) in [(ours.as_str(), &ours_path, 10), ("other", &other_path, 500)] {
            worker
                .archive
                .upsert_phone_sticker(hash, b"", used, 0.5)
                .expect("stored");
            worker.archive.set_sticker_path(hash, path).expect("path");
        }
        sent_sticker(
            &worker,
            "a@s.whatsapp.net",
            "s1",
            1_000,
            Some(ours_path.clone()),
        );
        worker.emit_stickers();
        let recent = events
            .try_iter()
            .find_map(|event| match event {
                Event::Stickers { recent, .. } => Some(recent),
                _ => None,
            })
            .expect("stickers");
        assert_eq!(recent, [ours_path, other_path]);
    }

    /// An audio sticker removed from Recent while it was known by its file
    /// stays removed now that it is known by its picture, until it is used
    /// again.
    #[tokio::test]
    async fn a_wrapped_sticker_removed_by_its_file_stays_removed() {
        let (mut worker, root, _bot, _commands, events) = picker_worker().await;
        let path = root.path().join("loud.webp");
        std::fs::write(&path, b"webp").unwrap();
        let send = |worker: &Worker, id: &str, at: i64| {
            sent_sticker(worker, "a@s.whatsapp.net", id, at, Some(path.clone()));
            let raw = worker.archive.raw("a@s.whatsapp.net", id).unwrap().unwrap();
            let mut wrapper = wa::message::FutureProofMessage::default();
            wrapper.message = MessageField::some(wa::Message::decode_from_slice(&raw).unwrap());
            let mut wrapped = wa::Message::default();
            wrapped.audio_sticker_message = MessageField::some(wrapper);
            let row = worker
                .archive
                .message("a@s.whatsapp.net", id)
                .unwrap()
                .unwrap();
            worker
                .archive
                .insert_message(&row, Some(&wrapped.encode_to_vec()))
                .unwrap();
        };
        let recent = |worker: &mut Worker| {
            worker.emit_stickers();
            events
                .try_iter()
                .filter_map(|event| match event {
                    Event::Stickers { recent, .. } => Some(recent),
                    _ => None,
                })
                .last()
                .expect("stickers")
        };
        send(&worker, "s1", 100);
        assert_eq!(recent(&mut worker), std::slice::from_ref(&path));
        worker
            .archive
            .remove_recent_sticker(&path.display().to_string(), 200)
            .unwrap();
        assert!(recent(&mut worker).is_empty());
        send(&worker, "s2", 300);
        assert_eq!(recent(&mut worker), std::slice::from_ref(&path));
    }

    /// Opening the picker once started every missing chat sticker at once,
    /// and the burst tripped the server's rate limit (#405).
    #[tokio::test]
    async fn the_picker_downloads_chat_stickers_a_few_at_a_time() {
        let (mut worker, _root, _bot, _commands, _events) = picker_worker().await;
        for (index, id) in ["s1", "s2", "s3", "s4", "s5"].iter().enumerate() {
            sent_sticker_without_file(&worker, "a@s.whatsapp.net", id, index as i64);
        }
        worker.fetch_missing_stickers();
        assert_eq!(
            worker.sticker_downloads.len(),
            super::super::sticker_pace::IN_FLIGHT
        );
    }

    #[tokio::test]
    async fn a_rate_limited_chat_sticker_pauses_every_sticker_download() {
        let (mut worker, _root, _bot, _commands, _events) = picker_worker().await;
        let chat = "a@s.whatsapp.net".to_owned();
        for (index, id) in ["s1", "s2", "s3"].iter().enumerate() {
            sent_sticker_without_file(&worker, &chat, id, index as i64);
        }
        worker.sticker_downloads = [(chat.clone(), "s3".to_owned())].into();
        worker
            .handle_command(Command::Downloaded {
                card: None,
                chat: chat.clone(),
                id: "s3".into(),
                result: Err(
                    "received a server error response: code=429, text='rate-overlimit'".into(),
                ),
            })
            .await;
        assert!(!worker.sticker_pace.open(Instant::now()));
        assert!(
            worker.sticker_downloads.is_empty(),
            "none start while paused"
        );
        assert!(
            worker.sticker_download_failed.is_empty(),
            "a rate-limited sticker is asked for again later"
        );
    }

    #[tokio::test]
    async fn a_failed_chat_sticker_is_not_asked_again_and_the_next_takes_its_place() {
        let (mut worker, _root, _bot, _commands, _events) = picker_worker().await;
        let chat = "a@s.whatsapp.net".to_owned();
        // The newest comes first, so a retry would pick it again.
        for (at, id) in [(30, "s1"), (20, "s2"), (10, "s3")] {
            sent_sticker_without_file(&worker, &chat, id, at);
        }
        worker.sticker_downloads = [(chat.clone(), "s1".to_owned())].into();
        worker
            .handle_command(Command::Downloaded {
                card: None,
                chat: chat.clone(),
                id: "s1".into(),
                result: Err("Download failed with status: 403".into()),
            })
            .await;
        assert!(
            worker
                .sticker_download_failed
                .contains(&(chat.clone(), "s1".to_owned()))
        );
        let started: HashSet<_> = worker
            .sticker_downloads
            .iter()
            .map(|(_, id)| id.as_str())
            .collect();
        assert_eq!(started, HashSet::from(["s2", "s3"]));
    }

    #[tokio::test]
    async fn picker_downloads_resume_once_the_rate_limit_pause_is_over() {
        let (mut worker, _root, _bot, _commands, _events) = picker_worker().await;
        let chat = "a@s.whatsapp.net".to_owned();
        for (at, id) in [(30, "s1"), (20, "s2"), (10, "s3")] {
            sent_sticker_without_file(&worker, &chat, id, at);
        }
        worker.sticker_downloads = [(chat.clone(), "s1".to_owned())].into();
        worker
            .handle_command(Command::Downloaded {
                card: None,
                chat: chat.clone(),
                id: "s1".into(),
                result: Err(
                    "received a server error response: code=429, text='rate-overlimit'".into(),
                ),
            })
            .await;
        assert!(worker.sticker_resume, "the rest waits for the pause");
        worker.resume_sticker_fetches();
        assert!(
            worker.sticker_downloads.is_empty(),
            "nothing starts while paused"
        );
        // The pause is over.
        worker.sticker_pace = Default::default();
        worker.resume_sticker_fetches();
        assert!(!worker.sticker_resume);
        assert_eq!(
            worker.sticker_downloads.len(),
            super::super::sticker_pace::IN_FLIGHT
        );
    }

    #[tokio::test]
    async fn failed_chat_stickers_do_not_hide_the_ones_after_them() {
        let (mut worker, _root, _bot, _commands, _events) = picker_worker().await;
        let chat = "a@s.whatsapp.net".to_owned();
        let failed = super::super::STICKER_FETCH_LIMIT;
        // The newest ones all failed earlier this session.
        for index in 0..failed + 3 {
            let id = format!("s{index}");
            sent_sticker_without_file(&worker, &chat, &id, 1000 - index as i64);
            if index < failed {
                worker.sticker_download_failed.insert((chat.clone(), id));
            }
        }
        worker.fetch_missing_stickers();
        assert_eq!(
            worker.sticker_downloads.len(),
            super::super::sticker_pace::IN_FLIGHT
        );
        assert!(
            worker
                .sticker_downloads
                .iter()
                .all(|key| !worker.sticker_download_failed.contains(key))
        );
    }

    /// Recent and chat stickers share one limit: the picker never has more
    /// than `IN_FLIGHT` downloads going between the two.
    #[tokio::test]
    async fn recent_and_chat_stickers_share_one_limit() {
        let (mut worker, _root, _bot, _commands, _events) = picker_worker().await;
        for (index, hash) in ["r1", "r2", "r3"].iter().enumerate() {
            let mut raw = wa::StickerMetadata::default();
            raw.direct_path = Some(format!("/v/t62.15575-24/{hash}.enc"));
            raw.media_key = Some(vec![1; 32]);
            raw.file_enc_sha256 = Some(vec![2; 32]);
            raw.file_sha256 = Some(vec![3; 32]);
            raw.file_length = Some(100);
            raw.mimetype = Some("image/webp".into());
            let raw = raw.encode_to_vec();
            worker
                .archive
                .upsert_phone_sticker(hash, &raw, index as i64, 0.5)
                .expect("stored");
        }
        for (index, id) in ["s1", "s2", "s3"].iter().enumerate() {
            sent_sticker_without_file(&worker, "a@s.whatsapp.net", id, index as i64);
        }
        worker.fetch_missing_stickers();
        assert_eq!(
            worker.sticker_fetches.len() + worker.sticker_downloads.len(),
            super::super::sticker_pace::IN_FLIGHT
        );
    }

    /// A click on a sticker the picker is already fetching is not lost: if
    /// the picker's download fails, the sticker downloads again as the
    /// click, which may ask the phone to re-upload it.
    #[tokio::test]
    async fn a_click_during_a_picker_download_retries_it_with_a_re_upload() {
        let (mut worker, _root, _bot, _commands, _events) = picker_worker().await;
        let chat = "a@s.whatsapp.net".to_owned();
        sent_sticker_without_file(&worker, &chat, "s1", 1);
        worker.fetch_missing_stickers();
        let key = (chat.clone(), "s1".to_owned());
        assert!(worker.sticker_downloads.contains(&key));
        worker
            .handle_command(Command::Download {
                manual: true,
                card: None,
                chat: chat.clone(),
                message: "s1".into(),
            })
            .await;
        worker
            .handle_command(Command::Downloaded {
                card: None,
                chat: chat.clone(),
                id: "s1".into(),
                result: Err("Download failed with status: 403".into()),
            })
            .await;
        assert!(
            worker
                .downloads
                .contains(&(chat.clone(), "s1".to_owned(), None)),
            "it downloads again"
        );
        assert!(
            !worker.sticker_downloads.contains(&key),
            "as the click, so it may ask for a re-upload"
        );
        assert!(!worker.sticker_download_failed.contains(&key));
    }

    /// A clicked sticker that arrives on its second try refreshes the
    /// picker's shelves, as a picker download would.
    #[tokio::test]
    async fn a_clicked_retry_that_arrives_refreshes_the_shelves() {
        let (mut worker, root, _bot, _commands, events) = picker_worker().await;
        let chat = "a@s.whatsapp.net".to_owned();
        sent_sticker_without_file(&worker, &chat, "s1", 1);
        worker.fetch_missing_stickers();
        worker
            .handle_command(Command::Download {
                manual: true,
                card: None,
                chat: chat.clone(),
                message: "s1".into(),
            })
            .await;
        worker
            .handle_command(Command::Downloaded {
                card: None,
                chat: chat.clone(),
                id: "s1".into(),
                result: Err("Download failed with status: 403".into()),
            })
            .await;
        let listed = |events: &std::sync::mpsc::Receiver<Event>| {
            events
                .try_iter()
                .filter(|event| matches!(event, Event::Stickers { .. }))
                .count()
        };
        listed(&events);
        let file = root.path().join("s1.webp");
        std::fs::write(&file, b"webp").unwrap();
        worker
            .handle_command(Command::Downloaded {
                card: None,
                chat: chat.clone(),
                id: "s1".into(),
                result: Ok(file),
            })
            .await;
        assert_eq!(listed(&events), 1);
    }

    /// The paced backlog takes a while to come in, so the shelves refresh
    /// every few arrivals instead of only once it is all in, and once more
    /// when the last one lands.
    #[tokio::test]
    async fn the_shelves_refresh_every_few_picker_arrivals() {
        let (mut worker, root, _bot, _commands, events) = picker_worker().await;
        let chat = "a@s.whatsapp.net".to_owned();
        for index in 0..10 {
            sent_sticker_without_file(&worker, &chat, &format!("s{index}"), index);
        }
        worker.fetch_missing_stickers();
        let mut refreshed = Vec::new();
        let mut arrivals = 0;
        while let Some((chat, id)) = worker.sticker_downloads.iter().next().cloned() {
            let file = root.path().join(format!("{id}.webp"));
            std::fs::write(&file, b"webp").unwrap();
            events.try_iter().for_each(drop);
            worker
                .handle_command(Command::Downloaded {
                    card: None,
                    chat,
                    id,
                    result: Ok(file),
                })
                .await;
            arrivals += 1;
            if events
                .try_iter()
                .any(|event| matches!(event, Event::Stickers { .. }))
            {
                refreshed.push(arrivals);
            }
        }
        assert_eq!(arrivals, 10);
        assert_eq!(
            refreshed,
            vec![SHELF_REFRESH_EVERY, 2 * SHELF_REFRESH_EVERY, 10],
            "every {SHELF_REFRESH_EVERY} arrivals, and when the last lands"
        );
    }

    #[tokio::test]
    async fn logging_out_forgets_the_chat_stickers_that_failed() {
        let (mut worker, _root, _events, _commands) = sticker_worker();
        worker
            .sticker_download_failed
            .insert(("a@s.whatsapp.net".to_owned(), "s1".to_owned()));
        worker.on_logged_out().await;
        assert!(worker.sticker_download_failed.is_empty());
    }

    /// Sounds and favorites still transferring are cancelled with the account
    /// they belong to, never left to land in the next one.
    #[tokio::test]
    async fn logging_out_cancels_sound_and_favorite_downloads() {
        let (mut worker, _root, _events, _commands) = sticker_worker();
        let chat = "a@s.whatsapp.net";
        worker.motion_downloads.insert(
            (chat.to_owned(), "sound-1".to_owned()),
            MotionDownload {
                playback: true,
                favorite: None,
                task: Some(tokio::spawn(std::future::pending::<()>())),
            },
        );
        let staging = fetching(&mut worker, "abcd");
        worker
            .favorite_fetches
            .get_mut("abcd")
            .expect("inserted")
            .task = Some(tokio::spawn(std::future::pending::<()>()));

        tokio::time::timeout(std::time::Duration::from_secs(10), worker.on_logged_out())
            .await
            .expect("logout cancels the transfers instead of waiting on them");

        assert!(worker.motion_downloads.is_empty());
        assert!(worker.favorite_fetches.is_empty());
        assert!(
            !staging.exists(),
            "the staged favorite leaves with the account"
        );
    }

    /// Archives a sticker someone sent in `chat`, with its file on disk.
    fn receive_sticker(
        worker: &Worker,
        root: &Path,
        chat: &str,
        id: &str,
        at: i64,
        bytes: &[u8],
    ) -> PathBuf {
        use crate::model::{Content, Media, MediaState};
        use sha2::{Digest, Sha256};
        let path = root.join(format!("{id}.webp"));
        std::fs::write(&path, bytes).expect("writes");
        let mut message = crate::archive::tests::message(chat, id, at, false);
        message.content = Content::Sticker {
            media: Media {
                mime: "image/webp".into(),
                size: bytes.len() as u64,
                width: Some(512),
                height: Some(512),
                album: None,
                path: Some(path.clone()),
                state: MediaState::Idle,
            },
            animated: false,
            audio: None,
        };
        let raw = {
            let mut proto = wa::Message::default();
            proto.sticker_message = MessageField::some({
                let mut proto = wa::message::StickerMessage::default();
                proto.file_sha256 = Some(Sha256::digest(bytes).to_vec());
                proto
            });
            proto
        }
        .encode_to_vec();
        worker
            .archive
            .insert_message(&message, Some(&raw))
            .expect("inserted");
        path
    }

    fn received_listed(events: &std::sync::mpsc::Receiver<Event>) -> Option<Vec<PathBuf>> {
        events
            .try_iter()
            .filter_map(|event| match event {
                Event::Stickers { received, .. } => Some(received),
                _ => None,
            })
            .last()
    }

    #[test]
    fn a_received_sticker_is_listed_once_and_not_when_it_is_a_favorite() {
        let (mut worker, root, events, _commands) = sticker_worker();
        let chat = "a@s.whatsapp.net";
        worker.archive.ensure_chat(chat, "A").expect("chat");
        let duck = sticker_bytes("a duck sent twice");
        let newest = receive_sticker(&worker, root.path(), chat, "duck-2", 20, &duck);
        receive_sticker(&worker, root.path(), chat, "duck-1", 10, &duck);
        let star = sticker_bytes("already a favorite");
        let starred = receive_sticker(&worker, root.path(), chat, "star", 30, &star);
        crate::backend::sticker_store::save(&worker.dirs.saved_sticker_dir(), &starred)
            .expect("saves");

        worker.emit_stickers();

        assert_eq!(received_listed(&events), Some(vec![newest]));
    }

    /// A picker opened while lock state was unknown got an empty Received
    /// shelf; it fills once private content is shown, without reopening.
    #[test]
    fn received_stickers_arrive_once_private_content_is_shown() {
        let (mut worker, root, events, _commands) = sticker_worker();
        let chat = "a@s.whatsapp.net";
        worker.archive.ensure_chat(chat, "A").expect("chat");
        let duck = receive_sticker(
            &worker,
            root.path(),
            chat,
            "duck",
            10,
            &sticker_bytes("duck"),
        );
        worker.privacy_ready = false;
        worker.emit_stickers();
        assert_eq!(received_listed(&events), Some(Vec::new()));

        worker.reveal_private_content();

        assert_eq!(received_listed(&events), Some(vec![duck]));
    }

    /// Carmine's test: a sticker favorited on the phone never showed up. The
    /// phone favorites a sticker from its own tray, which ZapFast already has
    /// as one of the phone's recent stickers.
    #[test]
    fn a_sticker_favorited_on_the_phone_appears_in_favorites() {
        let (mut worker, _root, events, _commands) = sticker_worker();
        let bytes = sticker_bytes("from the phone's tray");
        let hash = crate::backend::sticker_store::content_hash(&bytes);
        let cache = worker.dirs.sticker_cache_dir();
        std::fs::create_dir_all(&cache).expect("cache");
        let cached = cache.join("recent.webp");
        std::fs::write(&cached, &bytes).expect("writes");
        worker
            .archive
            .upsert_phone_sticker(&hash, b"meta", 100, 1.0)
            .expect("stores");
        worker
            .archive
            .set_sticker_path(&hash, &cached)
            .expect("stores");

        worker.favorite_sticker_update(&phone_favorite(&bytes, true, now_millis()));

        let saved = worker.dirs.saved_sticker_dir().join(format!("{hash}.webp"));
        assert_eq!(
            std::fs::read(&saved).ok(),
            Some(bytes),
            "saved as a favorite"
        );
        assert_eq!(favorites_listed(&events), Some(vec![saved]));
        let known = worker
            .archive
            .favorite_sticker(&hash)
            .expect("reads")
            .expect("row");
        assert!(known.favorite && known.pushed, "the phone already has it");
    }

    /// A favorite the phone names but that cannot be fetched now stays owed:
    /// the next connection fetches it instead of forgetting it.
    #[test]
    fn a_favorite_that_could_not_be_fetched_is_fetched_again() {
        let (mut worker, _root, _events, _commands) = sticker_worker();
        let bytes = sticker_bytes("not on this computer yet");
        let hash = crate::backend::sticker_store::content_hash(&bytes);
        worker.favorite_sticker_update(&phone_favorite(&bytes, true, now_millis()));
        fetching(&mut worker, &hash);
        let session = worker.star_session;
        worker.favorite_fetched(
            &hash,
            session,
            Err("HTTP 410 https://mmg.example/v/x".to_owned()),
        );
        assert_eq!(
            worker
                .archive
                .favorite_stickers_from_phone()
                .expect("lists"),
            vec![hash.clone()]
        );
        let stored = worker
            .archive
            .favorite_sticker(&hash)
            .expect("reads")
            .and_then(|known| known.action)
            .expect("the phone's references are kept for the retry");
        let action =
            wa::sync_action_value::StickerAction::decode_from_slice(&stored).expect("decodes");
        assert!(fetchable(&action));

        // By the next connection the sticker arrived in a pack.
        let pack = worker.packs_dir().join("Ducks");
        std::fs::create_dir_all(&pack).expect("pack");
        std::fs::write(pack.join(format!("{hash}.webp")), &bytes).expect("writes");
        worker.fetch_missing_favorites();
        let saved = worker.dirs.saved_sticker_dir().join(format!("{hash}.webp"));
        assert_eq!(std::fs::read(saved).ok(), Some(bytes));
    }

    /// Favorites with no copy here wait their turn instead of all going to
    /// the servers at once, and one whose file was gone from the servers is
    /// not asked for again on the next connection (#298, #307).
    #[test]
    fn missing_favorites_queue_and_a_gone_one_rests() {
        let (mut worker, _root, _events, _commands) = sticker_worker();
        let hashes: Vec<String> = (0..5)
            .map(|index| {
                let bytes = sticker_bytes(&format!("favorite {index}"));
                worker.favorite_sticker_update(&phone_favorite(&bytes, true, now_millis()));
                crate::backend::sticker_store::content_hash(&bytes)
            })
            .collect();
        fetching(&mut worker, &hashes[0]);
        let session = worker.star_session;
        worker.favorite_fetched(
            &hashes[0],
            session,
            Err("Download media not found/expired with status: 410".to_owned()),
        );
        worker.sticker_pace = Default::default();
        worker.fetch_missing_favorites();
        let queued = worker.sticker_pace.take(Instant::now(), 0);
        assert_eq!(queued.len(), 2, "two at a time");
        assert!(!queued.contains(&hashes[0]), "the gone one rests");
        let rest = worker.sticker_pace.take(Instant::now(), 0);
        let rest2 = worker.sticker_pace.take(Instant::now(), 0);
        assert_eq!(queued.len() + rest.len() + rest2.len(), 4);
        assert!(worker.sticker_pace.is_empty());
    }

    /// The phone's clock need not agree with this computer's. A change the
    /// phone makes after it received ours comes later in the sync, so it
    /// wins even when its timestamp reads earlier, or is missing.
    #[test]
    fn a_phone_change_wins_over_one_the_phone_already_has() {
        for phone_at in [now_millis() - 60_000, 0] {
            let (mut worker, root, _events, _commands) = sticker_worker();
            let bytes = sticker_bytes("favorited here first");
            let file = root.path().join("picked.webp");
            std::fs::write(&file, &bytes).expect("writes");
            worker.favorite_sticker(&file);
            let hash = crate::backend::sticker_store::content_hash(&bytes);
            let saved = worker.dirs.saved_sticker_dir().join(format!("{hash}.webp"));
            assert!(saved.exists());
            let here = worker
                .archive
                .favorite_sticker(&hash)
                .expect("reads")
                .expect("row");
            worker
                .archive
                .favorite_sticker_pushed(&hash, here.updated_at, Some(b"refs"))
                .expect("pushed");

            worker.favorite_sticker_update(&phone_favorite(&bytes, false, phone_at));

            assert!(
                !saved.exists(),
                "removed on the phone (timestamp {phone_at})"
            );
            let known = worker
                .archive
                .favorite_sticker(&hash)
                .expect("reads")
                .expect("row");
            assert!(!known.favorite && known.pushed);
            assert!(known.updated_at > 0, "a missing timestamp is stored as now");
        }
    }

    /// A change made here that the phone has not received yet is newer than
    /// the phone's, so it is kept and still sent.
    #[test]
    fn a_newer_change_on_its_way_to_the_phone_is_kept() {
        let (mut worker, root, _events, _commands) = sticker_worker();
        let bytes = sticker_bytes("favorited here while offline");
        let file = root.path().join("picked.webp");
        std::fs::write(&file, &bytes).expect("writes");
        worker.favorite_sticker(&file);
        let hash = crate::backend::sticker_store::content_hash(&bytes);
        worker.favorite_sticker_update(&phone_favorite(&bytes, false, now_millis() - 60_000));
        let saved = worker.dirs.saved_sticker_dir().join(format!("{hash}.webp"));
        assert!(saved.exists());
        let known = worker
            .archive
            .favorite_sticker(&hash)
            .expect("reads")
            .expect("row");
        assert!(known.favorite && !known.pushed, "still to be sent");
    }

    fn receive_audio_sticker(
        worker: &Worker,
        root: &Path,
        chat: &str,
        id: &str,
        at: i64,
        image: &[u8],
        sound: &[u8],
    ) -> (PathBuf, PathBuf) {
        use crate::model::{Content, Media, MediaState, Motion};
        use sha2::{Digest, Sha256};
        let image_path = root.join(format!("{id}.webp"));
        let sound_path = root.join(format!("{id}.ogg"));
        std::fs::write(&image_path, image).expect("writes");
        std::fs::write(&sound_path, sound).expect("writes");
        let mut message = crate::archive::tests::message(chat, id, at, false);
        message.content = Content::Sticker {
            media: Media {
                mime: "image/webp".into(),
                size: image.len() as u64,
                width: Some(512),
                height: Some(512),
                album: None,
                path: Some(image_path.clone()),
                state: MediaState::Idle,
            },
            animated: false,
            audio: Some(Motion {
                path: Some(sound_path.clone()),
                state: MediaState::Idle,
            }),
        };
        let mut audio = wa::message::AudioMessage::default();
        audio.mimetype = Some("audio/ogg; codecs=opus".into());
        audio.seconds = Some(2);
        audio.file_length = Some(sound.len() as u64);
        let mut raw = wa::Message::default();
        let mut sticker = wa::message::StickerMessage::default();
        sticker.file_sha256 = Some(Sha256::digest(image).to_vec());
        sticker.mimetype = Some("image/webp".into());
        raw.sticker_message = MessageField::some(sticker);
        attach_sticker_audio(&mut raw, Some(audio));
        worker
            .archive
            .insert_message(&message, Some(&raw.encode_to_vec()))
            .expect("inserted");
        (image_path, sound_path)
    }

    #[test]
    fn a_favorite_keeps_its_audio_stickers_sound() {
        let (mut worker, root, _events, _commands) = sticker_worker();
        let chat = "a@s.whatsapp.net";
        worker.archive.ensure_chat(chat, "A").expect("chat");
        let image = sticker_bytes("audio sticker picture");
        let sound = b"an audio sticker's sound".to_vec();
        let (image_path, sound_path) =
            receive_audio_sticker(&worker, root.path(), chat, "sound-1", 10, &image, &sound);
        let hash = crate::backend::sticker_store::content_hash(&image);

        worker.favorite_sticker(&image_path);
        std::fs::remove_file(&sound_path).expect("the original cache copy goes");
        std::fs::remove_file(&image_path).expect("the original cache copy goes");

        let saved = crate::backend::sticker_store::sound(&worker.dirs.saved_sticker_dir(), &hash)
            .expect("reads")
            .expect("the favorite keeps its sound");
        assert_eq!(saved.bytes, sound, "the favorite keeps the sound");
        assert_eq!(saved.mime, "audio/ogg; codecs=opus");
        assert_eq!(saved.seconds, Some(2));
    }

    #[test]
    fn saving_the_original_restores_sound_and_saving_the_favorite_keeps_it() {
        use crate::backend::sticker_store;
        let (mut worker, root, _events, _commands) = sticker_worker();
        worker.archive.ensure_chat(CHAT, "A").expect("chat");
        let (original, _) = receive_audio_sticker(
            &worker,
            root.path(),
            CHAT,
            "original",
            10,
            &one_pixel_webp(),
            b"its sound",
        );
        let dir = worker.dirs.saved_sticker_dir();
        let hash = sticker_store::save(&dir, &original).expect("picture-only favorite");
        let favorite = dir.join(format!("{hash}.webp"));

        worker.favorite_sticker(&original);
        worker.favorite_sticker(&favorite);
        let sticker = prepare_sticker(&favorite, &root.path().join("send.webp"), &dir)
            .expect("prepare for sending");
        let sound = sticker.sound.expect("the favorite still sends with sound");
        assert_eq!(sound.bytes, b"its sound");
        assert_eq!(sound.mime, "audio/ogg; codecs=opus");
        assert_eq!(sound.seconds, Some(2));
    }

    #[test]
    fn sending_a_favorite_takes_its_sound_along() {
        use crate::backend::sticker_store;
        let (mut worker, root, _events, _commands) = sticker_worker();
        worker.archive.ensure_chat(CHAT, "A").expect("chat");
        let pack = root.path().join("pack.webp");
        std::fs::write(&pack, one_pixel_webp()).expect("sticker");
        let saved = worker.dirs.saved_sticker_dir();
        let hash = sticker_store::save(&saved, &pack).expect("saves");
        let sound = sticker_store::SavedSound {
            bytes: b"its sound".to_vec(),
            mime: "audio/ogg; codecs=opus".into(),
            seconds: Some(2),
        };
        sticker_store::save_sound(&saved, &hash, &sound).expect("saves");
        let cache = worker.dirs.media_cache_dir();
        std::fs::create_dir_all(&cache).expect("cache");
        let mut send = |id: &str, source: &Path| {
            let sticker = prepare_sticker(source, &cache.join(format!("{id}.webp")), &saved)
                .expect("prepared");
            let (row, _) = worker
                .file_sticker(CHAT, id, crate::util::now(), None, &sticker)
                .expect("filed");
            let Content::Sticker { audio, .. } = row.content else {
                panic!("a sticker is filed as one");
            };
            (sticker.sound, audio.is_some())
        };

        let favorite = saved.join(format!("{hash}.webp"));
        assert_eq!(send("favorite", &favorite), (Some(sound), true));
        // The same picture sent from its pack stays silent.
        assert_eq!(send("pack", &pack), (None, false));
    }

    #[test]
    fn a_favorite_forgets_a_sound_its_picture_no_longer_has() {
        let (mut worker, root, events, _commands) = sticker_worker();
        let listed_with_sound = || {
            events
                .try_iter()
                .filter_map(|event| match event {
                    Event::Stickers { with_sound, .. } => Some(with_sound),
                    _ => None,
                })
                .last()
                .expect("the picker is refreshed")
        };
        let chat = "a@s.whatsapp.net";
        worker.archive.ensure_chat(chat, "A").expect("chat");
        let image = sticker_bytes("a picture used twice");
        let sound = b"its first sound".to_vec();
        let (image_path, _sound_path) =
            receive_audio_sticker(&worker, root.path(), chat, "sound-1", 10, &image, &sound);
        worker.favorite_sticker(&image_path);
        let hash = crate::backend::sticker_store::content_hash(&image);
        let saved_image = worker.dirs.saved_sticker_dir().join(format!("{hash}.webp"));
        assert_eq!(listed_with_sound(), HashSet::from([saved_image.clone()]));
        assert!(
            worker
                .dirs
                .saved_sticker_dir()
                .join(format!("{hash}.audio"))
                .exists()
        );

        let silent = root.path().join("silent.webp");
        std::fs::write(&silent, &image).expect("writes");
        worker.favorite_sticker(&silent);
        assert!(listed_with_sound().is_empty(), "the speaker goes away");
        assert!(
            !worker
                .dirs
                .saved_sticker_dir()
                .join(format!("{hash}.audio"))
                .exists(),
            "the silent copy keeps no stale sound"
        );

        worker.unfavorite_sticker(&saved_image);
        assert!(!saved_image.exists());
        assert!(
            !worker
                .dirs
                .saved_sticker_dir()
                .join(format!("{hash}.audio"))
                .exists()
        );
    }

    #[test]
    fn a_silent_copy_that_cannot_drop_a_stale_sound_is_not_saved() {
        let (mut worker, root, events, _commands) = sticker_worker();
        let chat = "a@s.whatsapp.net";
        worker.archive.ensure_chat(chat, "A").expect("chat");
        let image = sticker_bytes("a silent copy whose stale sound cannot go");
        let hash = crate::backend::sticker_store::content_hash(&image);
        let dir = worker.dirs.saved_sticker_dir();
        std::fs::create_dir_all(&dir).expect("dirs");
        // A directory at the sound's path makes its removal fail whatever the user.
        std::fs::create_dir(dir.join(format!("{hash}.audio"))).expect("dir");

        let silent = root.path().join("silent.webp");
        std::fs::write(&silent, &image).expect("writes");
        worker.favorite_sticker(&silent);

        assert!(
            !dir.join(format!("{hash}.webp")).exists(),
            "the picture written for it does not stay"
        );
        assert!(
            worker
                .archive
                .favorite_sticker(&hash)
                .expect("reads")
                .is_none(),
            "nothing is recorded"
        );
        assert!(
            events.try_iter().any(
                |event| matches!(event, Event::Error(text) if text.contains("Could not add to favorites"))
            ),
            "the failure is shown"
        );
    }

    #[test]
    fn an_unplayed_sound_is_not_saved_silently() {
        let (mut worker, root, events, _commands) = sticker_worker();
        let chat = "a@s.whatsapp.net";
        worker.archive.ensure_chat(chat, "A").expect("chat");
        let image = sticker_bytes("an audio sticker never played");
        let sound = b"never cached".to_vec();
        let (image_path, sound_path) =
            receive_audio_sticker(&worker, root.path(), chat, "sound-1", 10, &image, &sound);
        std::fs::remove_file(&sound_path).expect("never played");
        let hash = crate::backend::sticker_store::content_hash(&image);

        worker.favorite_sticker(&image_path);

        let dir = worker.dirs.saved_sticker_dir();
        assert!(!dir.join(format!("{hash}.webp")).exists());
        assert!(!dir.join(format!("{hash}.audio")).exists());
        assert!(
            events
                .try_iter()
                .any(|event| matches!(event, Event::Error(text) if text.contains("Not connected"))),
            "the failure is shown"
        );
    }

    /// A pending favorite claimed exactly as `favorite_sticker` claims one.
    fn pending_favorite(
        worker: &mut Worker,
        source: PathBuf,
        hash: &str,
        requested_at: i64,
    ) -> PendingFavorite {
        let token = Arc::new(());
        worker
            .favorite_pending
            .insert(hash.to_owned(), token.clone());
        PendingFavorite {
            source,
            hash: hash.to_owned(),
            token,
            mime: "audio/ogg; codecs=opus".into(),
            seconds: Some(2),
            requested_at,
        }
    }

    /// Completes a favorite's sound through the worker's own completion path,
    /// which files the clip and then saves the favorite.
    fn finish_favorite(
        worker: &mut Worker,
        chat: &str,
        id: &str,
        pending: PendingFavorite,
        result: Result<PathBuf, String>,
    ) {
        worker.motion_downloads.insert(
            (chat.to_owned(), id.to_owned()),
            MotionDownload {
                playback: false,
                favorite: Some(pending),
                task: None,
            },
        );
        let session = worker.star_session;
        worker.motion_downloaded(chat.into(), id.into(), session, result);
    }

    #[test]
    fn a_pending_sound_completes_the_favorite() {
        let (mut worker, root, events, _commands) = sticker_worker();
        let chat = "a@s.whatsapp.net";
        worker.archive.ensure_chat(chat, "A").expect("chat");
        let image = sticker_bytes("a sound that arrives later");
        let sound = b"the downloaded sound".to_vec();
        let (image_path, sound_path) =
            receive_audio_sticker(&worker, root.path(), chat, "sound-1", 10, &image, &sound);
        std::fs::remove_file(&sound_path).expect("never played");
        let hash = crate::backend::sticker_store::content_hash(&image);

        worker.favorite_sticker(&image_path);
        let dir = worker.dirs.saved_sticker_dir();
        assert!(!dir.join(format!("{hash}.webp")).exists());
        let requested_at = now_millis();
        let pending = pending_favorite(&mut worker, image_path, &hash, requested_at);

        std::fs::write(&sound_path, &sound).expect("fetched");
        finish_favorite(
            &mut worker,
            chat,
            "sound-1",
            pending,
            Ok(sound_path.clone()),
        );

        let updated = events
            .try_iter()
            .find_map(|event| match event {
                Event::MessageUpdated(message) => Some(message),
                _ => None,
            })
            .expect("the chat's message updates with its cached sound");
        let crate::model::Content::Sticker {
            audio: Some(audio), ..
        } = &updated.content
        else {
            panic!("the updated message is still the sticker");
        };
        assert_eq!(
            audio.path.as_deref(),
            Some(sound_path.as_path()),
            "the transcript has the sound without a play"
        );

        let saved = crate::backend::sticker_store::sound(&dir, &hash)
            .expect("reads")
            .expect("the completed favorite keeps its sound");
        assert_eq!(saved.bytes, sound);
        let known = worker
            .archive
            .favorite_sticker(&hash)
            .expect("reads")
            .expect("the favorite is recorded");
        assert!(known.favorite);
        assert_eq!(
            known.updated_at, requested_at,
            "the change keeps the time the person asked"
        );
        assert!(
            !worker.favorite_pending.contains_key(&hash),
            "the completed request lets go"
        );
    }

    #[test]
    fn a_phone_unfavorite_wins_over_a_pending_sound() {
        let (mut worker, root, _events, _commands) = sticker_worker();
        let chat = "a@s.whatsapp.net";
        worker.archive.ensure_chat(chat, "A").expect("chat");
        let image = sticker_bytes("a favorite removed while its sound downloads");
        let sound = b"the downloaded sound".to_vec();
        let (image_path, sound_path) =
            receive_audio_sticker(&worker, root.path(), chat, "sound-1", 10, &image, &sound);
        std::fs::remove_file(&sound_path).expect("never played");
        let hash = crate::backend::sticker_store::content_hash(&image);

        worker.favorite_sticker(&image_path);
        let requested_at = now_millis();
        let pending = pending_favorite(&mut worker, image_path, &hash, requested_at);
        worker.favorite_sticker_update(&phone_favorite(&image, false, requested_at + 1_000));

        std::fs::write(&sound_path, &sound).expect("fetched");
        finish_favorite(&mut worker, chat, "sound-1", pending, Ok(sound_path));

        let dir = worker.dirs.saved_sticker_dir();
        assert!(
            !dir.join(format!("{hash}.webp")).exists(),
            "the late download does not bring the picture back"
        );
        assert!(!dir.join(format!("{hash}.audio")).exists(), "nor its sound");
        let known = worker
            .archive
            .favorite_sticker(&hash)
            .expect("reads")
            .expect("the phone's change is recorded");
        assert!(!known.favorite, "the phone's unfavorite stays");
        assert!(known.pushed, "the phone made it");
    }

    /// The phone's clock may read earlier than ours. Its change arrives later
    /// in the sync, so it still wins over a sound downloading here.
    #[test]
    fn a_phone_unfavorite_stamped_early_wins_over_a_pending_sound() {
        let (mut worker, root, _events, _commands) = sticker_worker();
        let chat = "a@s.whatsapp.net";
        worker.archive.ensure_chat(chat, "A").expect("chat");
        let image = sticker_bytes("a favorite removed with an early stamp");
        let sound = b"the downloaded sound".to_vec();
        let (image_path, sound_path) =
            receive_audio_sticker(&worker, root.path(), chat, "sound-1", 10, &image, &sound);
        std::fs::remove_file(&sound_path).expect("never played");
        let hash = crate::backend::sticker_store::content_hash(&image);

        worker.favorite_sticker(&image_path);
        let requested_at = now_millis();
        let pending = pending_favorite(&mut worker, image_path, &hash, requested_at);
        worker.favorite_sticker_update(&phone_favorite(&image, false, requested_at - 1_000));

        std::fs::write(&sound_path, &sound).expect("fetched");
        finish_favorite(&mut worker, chat, "sound-1", pending, Ok(sound_path));

        let dir = worker.dirs.saved_sticker_dir();
        assert!(
            !dir.join(format!("{hash}.webp")).exists(),
            "the early stamp does not let the late download win"
        );
        assert!(!dir.join(format!("{hash}.audio")).exists(), "nor its sound");
        let known = worker
            .archive
            .favorite_sticker(&hash)
            .expect("reads")
            .expect("the phone's change is recorded");
        assert!(!known.favorite, "the phone's unfavorite stays");
        assert!(known.pushed, "the phone made it");
    }

    #[test]
    fn unfavoriting_removes_the_sound_too() {
        let (mut worker, root, _events, _commands) = sticker_worker();
        let chat = "a@s.whatsapp.net";
        worker.archive.ensure_chat(chat, "A").expect("chat");
        let image = sticker_bytes("a favorite with a sound");
        let sound = b"its sound".to_vec();
        let (image_path, _sound_path) =
            receive_audio_sticker(&worker, root.path(), chat, "sound-1", 10, &image, &sound);
        let hash = crate::backend::sticker_store::content_hash(&image);
        worker.favorite_sticker(&image_path);
        let dir = worker.dirs.saved_sticker_dir();
        let saved_image = dir.join(format!("{hash}.webp"));
        assert!(dir.join(format!("{hash}.audio")).exists());

        worker.unfavorite_sticker(&saved_image);
        assert!(!saved_image.exists());
        assert!(
            !dir.join(format!("{hash}.audio")).exists(),
            "the sound goes with the favorite"
        );
    }

    #[test]
    fn playback_and_a_favorite_share_one_sound_download() {
        let (mut worker, _root, _events, _commands) = sticker_worker();
        let chat = "a@s.whatsapp.net".to_owned();
        // Playback first, favorite second.
        let key = (chat.clone(), "sound-1".to_owned());
        worker.motion_downloads.insert(
            key.clone(),
            MotionDownload {
                playback: true,
                favorite: None,
                task: None,
            },
        );
        let pending = pending_favorite(&mut worker, PathBuf::from("a.webp"), "aa", 1);
        worker
            .start_motion_download(chat.clone(), "sound-1".into(), false, Some(pending))
            .expect("joins the running playback");
        // Favorite first, playback second.
        let key = (chat.clone(), "sound-2".to_owned());
        let pending = pending_favorite(&mut worker, PathBuf::from("b.webp"), "bb", 2);
        worker.motion_downloads.insert(
            key.clone(),
            MotionDownload {
                playback: false,
                favorite: Some(pending),
                task: None,
            },
        );
        worker
            .start_motion_download(chat.clone(), "sound-2".into(), true, None)
            .expect("joins the running favorite");
        assert_eq!(worker.motion_downloads.len(), 2, "one transfer per sound");
        assert!(
            worker
                .motion_downloads
                .values()
                .all(|download| download.playback && download.favorite.is_some())
        );
    }

    #[test]
    fn a_phone_addition_keeps_a_pending_sound_and_its_references() {
        let (mut worker, root, _events, _commands) = sticker_worker();
        let chat = "a@s.whatsapp.net";
        worker.archive.ensure_chat(chat, "A").expect("chat");
        let image = sticker_bytes("a favorite added on the phone mid download");
        let sound = b"the downloaded sound".to_vec();
        let (image_path, sound_path) =
            receive_audio_sticker(&worker, root.path(), chat, "sound-1", 10, &image, &sound);
        std::fs::remove_file(&sound_path).expect("never played");
        let hash = crate::backend::sticker_store::content_hash(&image);
        let requested_at = now_millis();
        let pending = pending_favorite(&mut worker, image_path, &hash, requested_at);

        let stamped = requested_at + 1_000;
        worker.favorite_sticker_update(&phone_favorite(&image, true, stamped));
        assert!(
            worker.favorite_pending.contains_key(&hash),
            "the phone's addition keeps the local request alive"
        );

        std::fs::write(&sound_path, &sound).expect("fetched");
        finish_favorite(&mut worker, chat, "sound-1", pending, Ok(sound_path));

        let dir = worker.dirs.saved_sticker_dir();
        let saved = crate::backend::sticker_store::sound(&dir, &hash)
            .expect("reads")
            .expect("the completed favorite keeps its sound");
        assert_eq!(saved.bytes, sound);
        assert!(dir.join(format!("{hash}.webp")).exists());
        let known = worker
            .archive
            .favorite_sticker(&hash)
            .expect("reads")
            .expect("the phone's addition is recorded");
        assert!(known.favorite && known.pushed);
        assert_eq!(
            known.updated_at, stamped,
            "the completion keeps the phone's newer metadata"
        );
        assert!(
            !worker.favorite_pending.contains_key(&hash),
            "the completed request lets go"
        );
    }

    #[test]
    fn a_download_for_a_deleted_message_leaves_no_file_or_favorite() {
        let (mut worker, _root, events, _commands) = sticker_worker();
        let chat = "a@s.whatsapp.net";
        let cache = worker.dirs.media_cache_dir();
        std::fs::create_dir_all(&cache).expect("cache");
        let sound_path = cache.join("sound-1-audio.ogg");
        std::fs::write(&sound_path, b"sound").expect("writes");
        let hash = crate::backend::sticker_store::content_hash(&sticker_bytes("gone"));
        let pending =
            pending_favorite(&mut worker, PathBuf::from("gone.webp"), &hash, now_millis());

        finish_favorite(
            &mut worker,
            chat,
            "sound-1",
            pending,
            Ok(sound_path.clone()),
        );

        assert!(!sound_path.exists(), "the orphan leaves the media cache");
        let dir = worker.dirs.saved_sticker_dir();
        assert!(!dir.join(format!("{hash}.webp")).exists());
        assert!(!dir.join(format!("{hash}.audio")).exists());
        assert!(
            worker
                .archive
                .favorite_sticker(&hash)
                .expect("reads")
                .is_none(),
            "nothing is recorded"
        );
        assert!(
            events
                .try_iter()
                .any(|event| matches!(event, Event::Error(text) if text.contains("Could not add to favorites"))),
            "the failure is shown"
        );
    }

    #[test]
    fn a_local_unfavorite_keeps_the_picture_it_cannot_read() {
        let (mut worker, _root, events, _commands) = sticker_worker();
        let dir = worker.dirs.saved_sticker_dir();
        std::fs::create_dir_all(&dir).expect("dirs");
        let path = dir.join("unreadable.webp");
        std::fs::create_dir(&path).expect("a directory cannot be read as a sticker");

        worker.unfavorite_sticker(&path);

        assert!(path.exists(), "the picture that could not be read stays");
        assert!(
            events
                .try_iter()
                .any(|event| matches!(event, Event::Error(text) if text.contains("Could not remove from favorites"))),
            "the failure is shown"
        );
    }

    #[test]
    fn a_favorite_whose_sound_cannot_go_is_not_removed() {
        let (mut worker, root, events, _commands) = sticker_worker();
        let chat = "a@s.whatsapp.net";
        worker.archive.ensure_chat(chat, "A").expect("chat");
        let image = sticker_bytes("a favorite whose sound is stuck");
        let sound = b"its sound".to_vec();
        let (image_path, _sound_path) =
            receive_audio_sticker(&worker, root.path(), chat, "sound-1", 10, &image, &sound);
        let hash = crate::backend::sticker_store::content_hash(&image);
        worker.favorite_sticker(&image_path);
        let dir = worker.dirs.saved_sticker_dir();
        let saved_image = dir.join(format!("{hash}.webp"));
        let sound_file = dir.join(format!("{hash}.audio"));
        std::fs::remove_file(&sound_file).expect("removes");
        std::fs::create_dir(&sound_file).expect("a directory at the sound's path");

        worker.unfavorite_sticker(&saved_image);

        assert!(saved_image.exists(), "the picture stays with its sound");
        assert!(
            events
                .try_iter()
                .any(|event| matches!(event, Event::Error(text) if text.contains("Could not remove from favorites"))),
            "the failure is shown"
        );
        let known = worker
            .archive
            .favorite_sticker(&hash)
            .expect("reads")
            .expect("still a favorite");
        assert!(known.favorite, "the removal did not finish");
    }

    #[test]
    fn a_phone_removal_that_cannot_clear_the_sound_reports_it_and_blocks_a_restore() {
        let (mut worker, root, events, _commands) = sticker_worker();
        let chat = "a@s.whatsapp.net";
        worker.archive.ensure_chat(chat, "A").expect("chat");
        let image = sticker_bytes("a phone favorite whose sound is stuck");
        let sound = b"its sound".to_vec();
        let (image_path, _sound_path) =
            receive_audio_sticker(&worker, root.path(), chat, "sound-1", 10, &image, &sound);
        let hash = crate::backend::sticker_store::content_hash(&image);
        worker.favorite_sticker(&image_path);
        let dir = worker.dirs.saved_sticker_dir();
        let saved_image = dir.join(format!("{hash}.webp"));
        let sound_file = dir.join(format!("{hash}.audio"));
        std::fs::remove_file(&sound_file).expect("removes");
        std::fs::create_dir(&sound_file).expect("a directory at the sound's path");

        worker.favorite_sticker_update(&phone_favorite(&image, false, now_millis()));
        assert!(!saved_image.exists(), "the phone's removal finishes");
        assert!(
            events
                .try_iter()
                .any(|event| matches!(event, Event::Error(text) if text.contains("Could not remove from favorites"))),
            "the sound failure is shown"
        );

        worker.favorite_sticker_update(&phone_favorite(&image, true, now_millis() + 1_000));
        assert!(
            !saved_image.exists(),
            "a stale sound blocks restoring the picture"
        );
    }

    /// The phone favorited it while its sound downloaded here and the sound
    /// failed: the picture still comes back, as the phone's own copy.
    #[test]
    fn a_phone_favorite_keeps_its_picture_when_its_sound_fails() {
        let (mut worker, root, events, _commands) = sticker_worker();
        let chat = "a@s.whatsapp.net";
        worker.archive.ensure_chat(chat, "A").expect("chat");
        let image = sticker_bytes("a phone favorite whose sound fails");
        let sound = b"never arrives".to_vec();
        let (image_path, sound_path) =
            receive_audio_sticker(&worker, root.path(), chat, "sound-1", 10, &image, &sound);
        std::fs::remove_file(&sound_path).expect("never played");
        let hash = crate::backend::sticker_store::content_hash(&image);
        let requested_at = now_millis();
        let pending = pending_favorite(&mut worker, image_path, &hash, requested_at);
        let stamped = requested_at + 1_000;
        worker.favorite_sticker_update(&phone_favorite(&image, true, stamped));
        let pack = worker.packs_dir().join("Ducks");
        std::fs::create_dir_all(&pack).expect("pack");
        std::fs::write(pack.join(format!("{hash}.webp")), &image).expect("writes");

        finish_favorite(
            &mut worker,
            chat,
            "sound-1",
            pending,
            Err("gone".to_owned()),
        );

        let dir = worker.dirs.saved_sticker_dir();
        assert!(
            dir.join(format!("{hash}.webp")).exists(),
            "the phone's picture comes back"
        );
        assert!(
            !dir.join(format!("{hash}.audio")).exists(),
            "without a sound"
        );
        assert!(
            events.try_iter().any(
                |event| matches!(event, Event::Error(text) if text.contains("Could not add to favorites"))
            ),
            "the failed sound is shown"
        );
        let known = worker
            .archive
            .favorite_sticker(&hash)
            .expect("reads")
            .expect("the phone's change is recorded");
        assert!(known.favorite && known.pushed, "the phone already has it");
        assert_eq!(
            known.updated_at, stamped,
            "no redundant sync of the phone's own change"
        );
        assert!(!worker.favorite_pending.contains_key(&hash));
    }

    /// A download replaced by a later change reports nothing, even its failure.
    #[test]
    fn a_superseded_sound_download_reports_nothing() {
        let (mut worker, _root, events, _commands) = sticker_worker();
        let chat = "a@s.whatsapp.net";
        let image = sticker_bytes("replaced while downloading");
        let hash = crate::backend::sticker_store::content_hash(&image);
        let pending = pending_favorite(
            &mut worker,
            PathBuf::from("replaced.webp"),
            &hash,
            now_millis(),
        );
        worker.favorite_sticker_update(&phone_favorite(&image, false, now_millis() + 1_000));

        finish_favorite(
            &mut worker,
            chat,
            "sound-1",
            pending,
            Err("gone".to_owned()),
        );

        assert!(
            !events
                .try_iter()
                .any(|event| matches!(event, Event::Error(_))),
            "the stale failure is not shown"
        );
    }

    /// The next connection restores a favorite whose picture never arrived,
    /// after clearing the sound a failed removal left behind.
    #[test]
    fn a_reconnect_clears_a_stale_sound_before_restoring_a_favorite() {
        let (mut worker, _root, _events, _commands) = sticker_worker();
        let image = sticker_bytes("a favorite restored on the next connection");
        let hash = crate::backend::sticker_store::content_hash(&image);
        worker
            .archive
            .set_favorite_sticker(&hash, true, now_millis(), None, true)
            .expect("the phone's favorite");
        let dir = worker.dirs.saved_sticker_dir();
        std::fs::create_dir_all(&dir).expect("dirs");
        let stale = dir.join(format!("{hash}.audio"));
        std::fs::write(&stale, b"stale").expect("writes");
        let pack = worker.packs_dir().join("Ducks");
        std::fs::create_dir_all(&pack).expect("pack");
        std::fs::write(pack.join(format!("{hash}.webp")), &image).expect("writes");

        worker.fetch_missing_favorites();

        assert_eq!(
            std::fs::read(dir.join(format!("{hash}.webp"))).ok(),
            Some(image),
            "the local copy becomes the favorite"
        );
        assert!(
            !stale.exists(),
            "the stale sound does not come back with it"
        );
    }

    /// Work queued before the phone removed the favorite restores nothing,
    /// and a fetch that was already on its way is dropped when it lands.
    #[test]
    fn a_removal_while_a_favorite_waits_in_line_is_not_undone() {
        let (mut worker, _root, _events, _commands) = sticker_worker();
        let image = sticker_bytes("queued then removed");
        let hash = crate::backend::sticker_store::content_hash(&image);
        worker.favorite_sticker_update(&phone_favorite(&image, true, now_millis()));
        // The fetch is already on its way when the phone removes it.
        let staging = fetching(&mut worker, &hash);
        std::fs::write(&staging, &image).expect("staged");
        let session = worker.star_session;
        worker.favorite_sticker_update(&phone_favorite(&image, false, now_millis() + 1_000));
        let pack = worker.packs_dir().join("Ducks");
        std::fs::create_dir_all(&pack).expect("pack");
        std::fs::write(pack.join(format!("{hash}.webp")), &image).expect("writes");

        worker.fetch_favorite(hash.clone());

        let saved = worker.dirs.saved_sticker_dir().join(format!("{hash}.webp"));
        assert!(!saved.exists(), "the removal stands");

        // Its bytes arrive after the removal: they are dropped, not published.
        worker.favorite_fetched(&hash, session, Ok(staging.clone()));
        assert!(
            !saved.exists(),
            "the late fetch does not bring the picture back"
        );
        assert!(!staging.exists(), "and leaves no staging file");
    }

    /// A first sync has no favorites folder yet: the fetch creates it, the
    /// download publishes onto the staging name by rename, and the bytes land
    /// under the favorite's final name.
    #[tokio::test]
    async fn a_first_sync_creates_the_folder_and_keeps_the_favorite() {
        let (mut worker, _root, _events, _commands) = sticker_worker();
        let image = sticker_bytes("first sync favorite");
        let hash = crate::backend::sticker_store::content_hash(&image);
        worker.favorite_sticker_update(&phone_favorite(&image, true, now_millis()));
        let dir = worker.dirs.saved_sticker_dir();
        assert!(!dir.exists(), "the folder is absent on a first sync");

        let staging = fetching(&mut worker, &hash);
        let downloaded = dir.join("downloaded.webp");
        std::fs::write(&downloaded, &image).expect("downloads");
        super::super::publish_attachment(&downloaded, &staging)
            .await
            .expect("publishes onto the staging name");
        let session = worker.star_session;
        worker.favorite_fetched(&hash, session, Ok(staging));

        assert_eq!(
            std::fs::read(dir.join(format!("{hash}.webp"))).ok(),
            Some(image),
            "the favorite is kept under its final name"
        );
    }

    fn sticker_with_picture() -> wa::Message {
        let mut sticker = wa::message::StickerMessage::default();
        sticker.url = Some("https://media.example/picture".into());
        sticker.mimetype = Some("image/webp".into());
        let mut message = wa::Message::default();
        message.sticker_message = MessageField::some(sticker);
        message
    }

    #[test]
    fn attaching_a_sound_wraps_the_sticker_and_takes_a_quote() {
        let mut message = sticker_with_picture();
        let mut audio = wa::message::AudioMessage::default();
        audio.url = Some("https://media.example/sound".into());
        audio.mimetype = Some("audio/ogg; codecs=opus".into());
        audio.seconds = Some(2);
        attach_sticker_audio(&mut message, Some(audio));
        assert!(
            !message.sticker_message.is_set(),
            "the picture lives in the wrapper"
        );
        let sound = sticker_audio_of(message.base_message()).expect("sound");
        assert_eq!(sound.url.as_deref(), Some("https://media.example/sound"));
        assert_eq!(sound.mimetype.as_deref(), Some("audio/ogg; codecs=opus"));
        assert_eq!(sound.seconds, Some(2));
        assert!(matches!(
            classify(&message),
            Some(Content::Sticker { audio: Some(_), .. })
        ));

        // A reply's quote has to land inside the wrapper with the sticker.
        let mut context = wa::ContextInfo::default();
        context.stanza_id = Some("quoted".into());
        let quote = Quoted {
            chat: None,
            id: "quoted".into(),
            sender: String::new(),
            sender_name: None,
            summary: String::new(),
            labelled: None,
            mentions: Vec::new(),
        };
        attach_quote(&mut message, Some((context, quote))).expect("quote attached");
        // The disappearing timer lands in the same inner message.
        assert_eq!(
            apply_ephemeral_expiration(&mut message, Some(86_400)),
            Some(86_400)
        );
        let sticker = message
            .audio_sticker_message
            .as_option()
            .and_then(|wrapper| wrapper.message.as_option())
            .and_then(|inner| inner.sticker_message.as_option())
            .expect("wrapped sticker");
        let context = sticker.context_info.as_option().expect("wrapped context");
        assert_eq!(context.stanza_id.as_deref(), Some("quoted"));
        assert_eq!(context.expiration, Some(86_400));
    }

    #[test]
    fn a_sticker_without_a_sound_stays_unwrapped() {
        let mut message = sticker_with_picture();
        attach_sticker_audio(&mut message, None);
        assert!(message.sticker_message.is_set());
        assert!(!message.audio_sticker_message.is_set());
        assert!(matches!(
            classify(&message),
            Some(Content::Sticker { audio: None, .. })
        ));
    }

    /// The filehash is the plaintext SHA-256, which a sticker the phone holds
    /// no media key for needs to be fetched and checked by.
    #[test]
    fn a_favorite_download_carries_the_file_hash() {
        let bytes = sticker_bytes("plain");
        let update = phone_favorite(&bytes, true, 1);
        let hash = hash_of_filehash(&update.filehash).expect("hash");
        let mut action = (*update.action).clone();
        action.media_key = None;
        action.direct_path = None;
        action.url = Some("https://static.whatsapp.net/sticker?id=1".into());
        assert!(fetchable(&action));
        let download = FavoriteDownload {
            action,
            file_sha256: digest_of_hash(&hash).expect("digest"),
        };
        use sha2::{Digest, Sha256};
        assert_eq!(download.file_sha256(), Some(&Sha256::digest(&bytes)[..]));
        assert_eq!(
            download.static_url(),
            Some("https://static.whatsapp.net/sticker?id=1")
        );
        assert!(!download.is_encrypted());
        assert_eq!(
            redacted("HTTP 410 for https://mmg.whatsapp.net/v/t62/x?oh=1"),
            "HTTP 410 for <link>"
        );
    }

    /// An audio sticker wraps its picture; each copy sent is named after the
    /// picture's hash, so Recent lists it once.
    #[test]
    fn an_audio_sticker_is_known_by_its_picture() {
        let mut sticker = wa::message::StickerMessage::default();
        sticker.file_sha256 = Some(vec![0xab; 32]);
        let mut nested = wa::Message::default();
        nested.sticker_message = MessageField::some(sticker);
        let mut wrapper = wa::message::FutureProofMessage::default();
        wrapper.message = MessageField::some(nested);
        let mut message = wa::Message::default();
        message.audio_sticker_message = MessageField::some(wrapper);
        let raw = Some(message.encode_to_vec());
        let copies = ["one.webp", "two.webp"].map(|path| crate::archive::ArchivedSticker {
            last_used: 0,
            path: PathBuf::from(path),
            raw: raw.clone(),
        });
        assert_eq!(archived_hash(&copies[0]), "ab".repeat(32));
        assert_eq!(archived_hash(&copies[0]), archived_hash(&copies[1]));
    }
}
