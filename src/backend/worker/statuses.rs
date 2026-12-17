//! The worker side of the account status ("story") updates.
//!
//! Incoming posts are filed in the archive `statuses` table, with their own
//! protobuf so their media can be downloaded again. Pictures download into
//! the media cache on arrival, like any attachment; a video once the viewer
//! shows its post. Outgoing posts go through the
//! protocol library status API, to the audience the phone's privacy setting
//! names, and never to a wider one.

use super::*;

use crate::model::{STATUS_LIFE_SECS, StatusUpdate};

/// Why a status has nobody to go to.
#[derive(Debug, PartialEq, Eq)]
enum NoAudience {
    /// The audience resolves to nobody, or its mode is unknown.
    Nobody,
    /// The deny list names a privacy id whose number this account does not
    /// know, so the saved contact it is cannot be left out.
    Unmatched,
}

/// What a status post downloads: its picture or its video.
enum StatusMedia {
    Image(wa::message::ImageMessage),
    Video(wa::message::VideoMessage),
}

impl StatusMedia {
    /// The post's picture or video, if it has one. A round video (PTV) is a
    /// video too, as the worker classifies it.
    fn of(base: &wa::Message) -> Option<Self> {
        if let Some(image) = base.image_message.as_option() {
            Some(Self::Image(image.clone()))
        } else {
            base.video_message
                .as_option()
                .or(base.ptv_message.as_option())
                .map(|video| Self::Video(video.clone()))
        }
    }

    fn downloadable(&self) -> &dyn Downloadable {
        match self {
            Self::Image(image) => image,
            Self::Video(video) => video,
        }
    }

    fn mime(&self) -> String {
        match self {
            Self::Image(image) => image.mimetype.clone(),
            Self::Video(video) => video.mimetype.clone(),
        }
        .unwrap_or_default()
    }

    /// A picture downloads on its own, under the automatic limit; a video
    /// only once the person opens the post, like a clip clicked in a chat.
    fn limit(&self) -> u64 {
        match self {
            Self::Image(_) => ATTACHMENT_DOWNLOAD_LIMIT,
            Self::Video(_) => u64::MAX,
        }
    }

    fn media_key(&self) -> &[u8] {
        match self {
            Self::Image(image) => image.media_key.as_deref().unwrap_or_default(),
            Self::Video(video) => video.media_key.as_deref().unwrap_or_default(),
        }
    }

    fn set_direct_path(&mut self, path: String) {
        match self {
            Self::Image(image) => image.direct_path = Some(path),
            Self::Video(video) => video.direct_path = Some(path),
        }
    }
}

/// Bounded backoff schedule (in seconds) for transient status media download errors.
const STATUS_RETRY_DELAYS: [u64; 3] = [2, 6, 15];

fn is_permanent_status_error(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    error == ATTACHMENT_LIMIT_ERROR
        || error.contains("No longer available on WhatsApp's servers")
        || lower.contains("decrypt")
        || lower.contains("hmac")
        || lower.contains("mac mismatch")
        || lower.contains("bad mac")
        || lower.contains("invalid media key")
}

/// The people a status goes to for one known audience mode: a restricted
/// audience that names no member is never widened to everyone. `canonical`
/// names a person as this account files them, so a privacy id and a phone
/// number compare equal.
fn status_audience(
    mode: wa::sync_action_value::status_privacy_action::StatusDistributionMode,
    saved: &[Jid],
    allowed: &[Jid],
    selected: &[Jid],
    canonical: impl Fn(&Jid) -> String,
) -> Result<Vec<Jid>, NoAudience> {
    use wa::sync_action_value::status_privacy_action::StatusDistributionMode as Mode;
    let mut recipients = match mode {
        Mode::CONTACTS => saved.to_vec(),
        Mode::ALLOW_LIST => allowed.to_vec(),
        Mode::DENY_LIST => {
            if allowed
                .iter()
                .any(|jid| jid.is_lid() && canonical(jid).ends_with("@lid"))
            {
                return Err(NoAudience::Unmatched);
            }
            let excluded: Vec<String> = allowed.iter().map(&canonical).collect();
            saved
                .iter()
                .filter(|jid| !excluded.contains(&canonical(jid)))
                .cloned()
                .collect()
        }
        Mode::CLOSE_FRIENDS | Mode::CUSTOM_LIST => selected.to_vec(),
        _ => return Err(NoAudience::Nobody),
    };
    recipients.sort_by_key(|jid| canonical(jid));
    recipients.dedup_by(|left, right| canonical(left) == canonical(right));
    if recipients.is_empty() {
        Err(NoAudience::Nobody)
    } else {
        Ok(recipients)
    }
}

impl Worker {
    /// Reads the live statuses from the archive and hands them to the
    /// Updates page. Statuses older than their 24 hours are forgotten first.
    pub(super) fn emit_statuses(&mut self) {
        let before = crate::util::now() - STATUS_LIFE_SECS;
        if let Err(error) = self.archive.prune_statuses(before) {
            log::warn!("could not prune old statuses: {error}");
        }
        let statuses = self.archive.statuses().unwrap_or_default();
        let live: HashSet<String> = statuses.iter().map(|s| s.id.clone()).collect();
        self.status_retries.retain(|id, _| live.contains(id));
        self.status_deferred.retain(|id| live.contains(id));
        self.emit(Event::Statuses(statuses));
    }

    /// Files one incoming (or phone-sent) status post.
    pub(super) fn ingest_status(&mut self, message: &Arc<wa::Message>, info: &MessageInfo) {
        let sender = if info.source.is_from_me {
            self.me()
        } else {
            self.canonical(&info.source.sender)
        };
        let from_me = info.source.is_from_me || self.is_me(&sender);
        let base = message.get_base_message();
        // A revoke takes the post back; a reaction is not part of the feed.
        if let Some(protocol) = base.protocol_message.as_option() {
            if protocol.r#type == Some(wa::message::protocol_message::Type::REVOKE)
                && let Some(target) = protocol.key.as_option().and_then(|key| key.id.clone())
            {
                self.status_retries.remove(&target);
                self.status_deferred.remove(&target);
                let _ = self.archive.remove_status(&target);
                self.emit_statuses();
            }
            return;
        }
        if base.reaction_message.is_set() || base.enc_reaction_message.is_set() {
            return;
        }
        let background = base
            .extended_text_message
            .as_option()
            .and_then(|text| text.background_argb);
        let Some(content) = classify(message) else {
            return;
        };
        // The feed shows text, pictures and clips; anything else WhatsApp
        // adds later is kept as its user-facing description.
        let content = match content {
            Content::Text { text, .. } => Content::Text {
                text,
                preview: None,
            },
            other => other,
        };
        // The picture already in the archive stays, however this copy came.
        let already_downloaded = self
            .archive
            .status(&info.id)
            .ok()
            .flatten()
            .and_then(|stored| stored.content.media().and_then(|media| media.path.clone()))
            .is_some();
        if !from_me && !info.push_name.is_empty() {
            self.remember_push_name(&sender, &info.push_name);
        }
        let push = (!info.push_name.is_empty()).then(|| info.push_name.to_string());
        let sender_name = self
            .contacts
            .get(&sender)
            .and_then(|c| c.full_name.clone().filter(|n| !n.is_empty()))
            .or(push)
            .or_else(|| self.name_for(&sender));
        let status = StatusUpdate {
            id: info.id.to_string(),
            sender: sender.clone(),
            sender_name,
            timestamp: info.timestamp.as_secs(),
            from_me,
            content,
            background,
            viewed: from_me,
            download_failed: false,
        };
        if let Err(error) = self.archive.put_status(&status) {
            log::warn!("could not store a status update: {error}");
            return;
        }
        if let Err(error) = self
            .archive
            .set_status_raw(&status.id, &message.encode_to_vec())
        {
            log::warn!("could not store a status update's raw message: {error}");
        }
        // A status picture downloads like any attachment, into the cache. A
        // video waits until the viewer reaches it: clips are larger, and most
        // are never opened.
        if !already_downloaded && let Some(image) = base.image_message.as_option() {
            self.download_status_media(
                &status.id,
                &sender,
                from_me,
                StatusMedia::Image(image.clone()),
            );
        }
        self.emit_statuses();
    }

    /// Downloads a status picture or video into the media cache, once at a
    /// time per status, refreshing expired CDN paths when the server rejects
    /// the original URL.
    fn download_status_media(
        &mut self,
        id: &str,
        sender: &str,
        from_me: bool,
        mut media: StatusMedia,
    ) {
        if self.status_downloads.contains(id) {
            return;
        }
        let Some(client) = self.connected_client() else {
            // Offline or still connecting: keep in loading state and fetch once connected.
            self.status_deferred.insert(id.to_owned());
            let _ = self.archive.set_status_download_failed(id, false);
            return;
        };
        self.status_downloads.insert(id.to_owned());
        self.status_deferred.remove(id);
        let dir = self.dirs.media_cache_dir();
        let commands = self.commands.clone();
        let id = id.to_owned();
        let sender_str = sender.to_owned();
        let sender_jid = Self::jid_of(sender);
        let status_jid = Self::jid_of("status@broadcast");
        let session = self.account_session;
        tokio::spawn(async move {
            let path = media_path(&dir, &sender_str, &id, &media.mime(), None);
            let deadline = attachment_deadline(media.downloadable().file_length());
            let result = with_attachment_deadline(deadline, async {
                let first =
                    download_attachment(&client, media.downloadable(), &dir, &path, media.limit())
                        .await;
                let err = match first {
                    Ok(path) => return Ok(path),
                    Err(err) => err,
                };
                let media_key = media.media_key().to_vec();
                let Some(chat) = status_jid.as_ref() else {
                    return Err(err);
                };
                match request_reupload(
                    &client,
                    chat,
                    &id,
                    sender_jid.as_ref(),
                    from_me,
                    &media_key,
                    err,
                )
                .await
                {
                    Ok(fresh_path) => {
                        media.set_direct_path(fresh_path);
                        download_attachment(
                            &client,
                            media.downloadable(),
                            &dir,
                            &path,
                            media.limit(),
                        )
                        .await
                    }
                    Err(reupload_err) => Err(reupload_err),
                }
            })
            .await;
            let permanent = match &result {
                Ok(_) => false,
                Err(err) => is_permanent_status_error(err),
            };
            let _ = commands.send(Command::StatusDownloaded {
                session,
                id,
                result,
                permanent,
            });
        });
    }

    /// Downloads a status's picture or video from the post's stored
    /// protobuf: a video once the viewer shows it, and either one again after
    /// a failed download or one the media cache has lost. User-triggered fetches
    /// bypass pending backoff timers.
    pub(super) fn fetch_status_media(&mut self, id: String) {
        self.status_retries.remove(&id);
        self.status_deferred.remove(&id);
        let Some(status) = self.archive.status(&id).ok().flatten() else {
            return;
        };
        let media = self
            .archive
            .status_raw(&id)
            .ok()
            .flatten()
            .and_then(|raw| wa::Message::decode_from_slice(&raw).ok())
            .and_then(|message| StatusMedia::of(message.get_base_message()));
        let Some(media) = media else {
            // A post whose media cannot be read now offers Try again rather
            // than waiting on a download that never started.
            let _ = self.archive.set_status_download_failed(&id, true);
            self.emit_statuses();
            return;
        };
        let _ = self.archive.set_status_download_failed(&id, false);
        let sender = status.sender.clone();
        self.download_status_media(&id, &sender, status.from_me, media);
        self.emit_statuses();
    }

    /// Files a downloaded status picture or video, schedules a bounded retry for
    /// transient failures, or marks the post failed for permanent unavailability.
    pub(super) fn status_downloaded(
        &mut self,
        id: String,
        result: Result<PathBuf, String>,
        permanent: bool,
    ) {
        self.status_downloads.remove(&id);
        match result {
            Ok(path) => {
                self.status_retries.remove(&id);
                self.status_deferred.remove(&id);
                // A file the archive does not name is not downloaded: the viewer
                // would wait on it forever, so it offers Try again instead.
                let filed = self.archive.set_status_media_path(&id, &path).is_ok();
                let _ = self.archive.set_status_download_failed(&id, !filed);
            }
            Err(error) => {
                log::debug!("status media not downloaded (permanent={permanent}): {error}");
                let attempts = self
                    .status_retries
                    .get(&id)
                    .map(|(attempts, _)| *attempts)
                    .unwrap_or(0);
                let live = self
                    .archive
                    .status(&id)
                    .ok()
                    .flatten()
                    .is_some_and(|s| s.is_live(crate::util::now()));
                if !permanent
                    && live
                    && let Some(&delay) = STATUS_RETRY_DELAYS.get(attempts as usize)
                {
                    self.status_retries.insert(
                        id.clone(),
                        (attempts + 1, Instant::now() + Duration::from_secs(delay)),
                    );
                    let _ = self.archive.set_status_download_failed(&id, false);
                } else {
                    self.status_retries.remove(&id);
                    let _ = self.archive.set_status_download_failed(&id, true);
                }
            }
        }
        self.emit_statuses();
    }

    /// Starts deferred status downloads (from startup/offline) and due bounded
    /// retries once connected.
    pub(super) fn pump_status_downloads(&mut self) {
        if self.connected_client().is_none() {
            return;
        }
        let now = Instant::now();
        let mut due: Vec<String> = Vec::new();
        for id in self.status_deferred.iter() {
            if !self.status_downloads.contains(id) {
                due.push(id.clone());
            }
        }
        for (id, (_, next_at)) in &self.status_retries {
            if *next_at <= now && !self.status_downloads.contains(id) && !due.contains(id) {
                due.push(id.clone());
            }
        }
        for id in due {
            self.status_deferred.remove(&id);
            let Some(status) = self
                .archive
                .status(&id)
                .ok()
                .flatten()
                .filter(|s| s.is_live(crate::util::now()))
            else {
                self.status_retries.remove(&id);
                continue;
            };
            let media = self
                .archive
                .status_raw(&id)
                .ok()
                .flatten()
                .and_then(|raw| wa::Message::decode_from_slice(&raw).ok())
                .and_then(|message| StatusMedia::of(message.get_base_message()));
            if let Some(media) = media {
                let sender = status.sender.clone();
                self.download_status_media(&id, &sender, status.from_me, media);
            } else {
                self.status_retries.remove(&id);
                let _ = self.archive.set_status_download_failed(&id, true);
                self.emit_statuses();
            }
        }
    }

    /// The saved contacts a status goes to, from the phone's audience
    /// setting, and the privacy setting that names that audience. A
    /// restricted audience that resolves to nobody is an error, never a
    /// reason to send to everyone.
    fn status_recipients(
        &self,
        client: &Client,
    ) -> Result<(Vec<Jid>, whatsapp_rust::StatusPrivacySetting), String> {
        use wa::sync_action_value::status_privacy_action::StatusDistributionMode as Mode;
        use whatsapp_rust::StatusPrivacySetting;
        let locale = self.locale;
        let unsynced = || {
            crate::i18n::gettext(
                locale,
                "Your status audience has not reached this device yet",
            )
            .into_owned()
        };
        let none =
            || crate::i18n::gettext(locale, "No contacts to share the status with").into_owned();
        let Some(audience) = client.status().audience() else {
            return Err(unsynced());
        };
        // An unknown mode is not permission to use everyone.
        let Some(mode) = audience.mode.and_then(|mode| mode.as_known()) else {
            return Err(unsynced());
        };
        let user = |id: &str| {
            id.parse::<Jid>()
                .ok()
                .filter(|jid| jid.is_pn() || jid.is_lid())
        };
        let listed = |ids: &[String]| ids.iter().filter_map(|id| user(id)).collect::<Vec<_>>();
        let saved: Vec<Jid> = self
            .contacts
            .values()
            .filter(|contact| contact.saved)
            .filter_map(|contact| user(&contact.id))
            .collect();
        let selected = |lists: &[wa::sync_action_value::status_privacy_action::CustomList]| {
            lists
                .iter()
                .filter(|list| list.is_selected == Some(true))
                .flat_map(|list| listed(&list.user_jid))
                .collect::<Vec<_>>()
        };
        let recipients = status_audience(
            mode,
            &saved,
            &listed(&audience.user_jid),
            &selected(&audience.custom_lists),
            |jid| self.canonical(jid),
        )
        .map_err(|reason| match reason {
            NoAudience::Nobody => none(),
            // A person the phone excludes by privacy id could still receive
            // the post, so it waits until their number is known.
            NoAudience::Unmatched => crate::i18n::gettext(
                locale,
                "Your status audience names someone this device does not know yet",
            )
            .into_owned(),
        })?;
        let privacy = match mode {
            Mode::CONTACTS => StatusPrivacySetting::Contacts,
            Mode::DENY_LIST => StatusPrivacySetting::DenyList,
            _ => StatusPrivacySetting::AllowList,
        };
        Ok((recipients, privacy))
    }

    /// The client and audience for a post, or the post's failure told to
    /// the window.
    fn status_send_target(
        &mut self,
        attempt: u64,
    ) -> Option<(Arc<Client>, Vec<Jid>, whatsapp_rust::StatusPrivacySetting)> {
        let target = match self.client.clone() {
            Some(client) => self
                .status_recipients(&client)
                .map(|(recipients, privacy)| (client, recipients, privacy)),
            None => {
                Err(crate::i18n::gettext(self.locale, "Not connected to WhatsApp").into_owned())
            }
        };
        match target {
            Ok(target) => Some(target),
            Err(error) => {
                self.emit(Event::StatusFailed { attempt, error });
                None
            }
        }
    }

    pub(super) fn send_status_text(&mut self, attempt: u64, text: String, background: u32) {
        let Some((client, recipients, privacy)) = self.status_send_target(attempt) else {
            return;
        };
        let options = whatsapp_rust::StatusSendOptions::default().with_privacy(privacy);
        let session = self.account_session;
        let commands = self.commands.clone();
        let text_for_file = text.clone();
        tokio::spawn(async move {
            let result = client
                .status()
                .send_text(
                    &text,
                    background,
                    wa::message::extended_text_message::FontType::SYSTEM,
                    &recipients,
                    options,
                )
                .await;
            let command = match result {
                Ok(sent) => Command::StatusPosted {
                    session,
                    attempt,
                    id: sent.message_id.to_string(),
                    content: Content::Text {
                        text: text_for_file,
                        preview: None,
                    },
                    background: Some(background),
                },
                Err(error) => Command::StatusFailed {
                    session,
                    attempt,
                    error: error.to_string(),
                },
            };
            let _ = commands.send(command);
        });
    }

    pub(super) fn send_status_image(
        &mut self,
        attempt: u64,
        path: PathBuf,
        caption: Option<String>,
    ) {
        let Some((client, recipients, privacy)) = self.status_send_target(attempt) else {
            return;
        };
        let options = whatsapp_rust::StatusSendOptions::default().with_privacy(privacy);
        let session = self.account_session;
        let commands = self.commands.clone();
        let locale = self.locale;
        tokio::spawn(async move {
            let send = async {
                let data = crate::upload_limits::read_file_bounded_async(
                    &path,
                    crate::upload_limits::UploadLimit::Attachment,
                )
                .await
                .map_err(|error| match error {
                    crate::upload_limits::ReadBoundedError::TooLarge(rejection) => {
                        crate::util::format_upload_limit_rejection(locale, &rejection)
                    }
                    crate::upload_limits::ReadBoundedError::Io(detail) => detail,
                })?;
                let picture = image::load_from_memory(&data).map_err(|error| error.to_string())?;
                let thumbnail = encode_jpeg(&picture.thumbnail(320, 320), 70)?;
                // The wire declares image/jpeg, so the upload is a JPEG
                // whatever the picked file was.
                let jpeg = encode_jpeg(&picture, 90)?;
                let jpeg_len = jpeg.len() as u64;
                if let Err(rejection) = crate::upload_limits::validate_len(
                    jpeg_len,
                    None,
                    crate::upload_limits::UploadLimit::Attachment,
                ) {
                    return Err(crate::util::format_upload_limit_rejection(
                        locale, &rejection,
                    ));
                }
                let (width, height) = (picture.width(), picture.height());
                let upload = client
                    .upload(jpeg, MediaType::Image, UploadOptions::default())
                    .await
                    .map_err(|error| {
                        let failure = crate::upload_limits::classify_client_upload_error(
                            &error,
                            Some(jpeg_len),
                        );
                        crate::util::format_upload_failure(locale, &failure).0
                    })?;
                let sent = client
                    .status()
                    .send_image(upload, thumbnail, caption.as_deref(), &recipients, options)
                    .await
                    .map_err(|error| error.to_string())?;
                Ok::<_, String>((sent, width, height))
            }
            .await;
            let command = match send {
                Ok((sent, width, height)) => {
                    let size = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
                    Command::StatusPosted {
                        session,
                        attempt,
                        id: sent.message_id.to_string(),
                        content: Content::Image {
                            caption,
                            media: Media {
                                mime: "image/jpeg".to_owned(),
                                size,
                                width: Some(width),
                                height: Some(height),
                                album: None,
                                path: Some(path),
                                state: Default::default(),
                            },
                            motion: None,
                        },
                        background: None,
                    }
                }
                Err(error) => Command::StatusFailed {
                    session,
                    attempt,
                    error,
                },
            };
            let _ = commands.send(command);
        });
    }

    /// Files a status we posted, so it shows among our own updates.
    pub(super) fn status_posted(
        &mut self,
        attempt: u64,
        id: String,
        content: Content,
        background: Option<u32>,
    ) {
        let status = StatusUpdate {
            id,
            sender: self.me(),
            sender_name: self.me_name.clone(),
            timestamp: crate::util::now(),
            from_me: true,
            content,
            background,
            viewed: true,
            download_failed: false,
        };
        if let Err(error) = self.archive.put_status(&status) {
            log::warn!("could not store our status update: {error}");
        }
        self.emit(Event::StatusPosted { attempt });
        self.emit_statuses();
    }

    /// Marks one status viewed here and, when read receipts are on and the
    /// account privacy allows them, tells WhatsApp so its poster sees it.
    pub(super) fn mark_status_viewed(&mut self, id: String, sender: String, receipts: bool) {
        let _ = self.archive.mark_status_viewed(&id);
        if let (Some(client), Ok(jid)) = (self.client.clone(), sender.parse::<Jid>()) {
            let commands = self.commands.clone();
            tokio::spawn(async move {
                let status = Jid::status_broadcast();
                if !receipts || !receipts_allowed(&client, &status, &commands).await {
                    return;
                }
                let ids = [id.as_str()];
                if let Err(error) = client.mark_as_read(&status, Some(&jid), &ids).await {
                    log::debug!("status read receipt not sent: {error}");
                }
            });
        }
        self.emit_statuses();
    }

    /// Picks a picture for a status post with the desktop picker.
    pub(super) fn pick_status_image(&self, token: u64) {
        let events = self.events.clone();
        let waker = self.waker.clone();
        let locale = self.locale;
        tokio::task::spawn_blocking(move || {
            let path = rfd::FileDialog::new()
                .set_title(crate::i18n::gettext(
                    locale,
                    "Choose a picture for your status",
                ))
                .add_filter(
                    crate::i18n::gettext(locale, "Images"),
                    &["jpg", "jpeg", "png", "webp", "gif"],
                )
                .pick_file();
            let _ = events.send(Event::StatusImagePicked { token, path });
            waker.wake();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A post's picture downloads under the automatic limit and its video
    /// as one the person asked for; a text post has nothing to download.
    #[test]
    fn a_status_downloads_its_picture_or_video() {
        let mut image = wa::message::ImageMessage::default();
        image.mimetype = Some("image/jpeg".into());
        let mut picture = wa::Message::default();
        picture.image_message = MessageField::some(image);
        let media = StatusMedia::of(&picture).expect("a picture");
        assert_eq!(media.mime(), "image/jpeg");
        assert_eq!(media.limit(), ATTACHMENT_DOWNLOAD_LIMIT);

        let mut clip = wa::message::VideoMessage::default();
        clip.mimetype = Some("video/mp4".into());
        let mut video = wa::Message::default();
        video.video_message = MessageField::some(clip);
        let media = StatusMedia::of(&video).expect("a video");
        assert_eq!(media.mime(), "video/mp4");
        assert_eq!(media.limit(), u64::MAX);

        // A round video is classified as a video, so it downloads as one.
        let mut round = wa::message::VideoMessage::default();
        round.mimetype = Some("video/mp4".into());
        let mut note = wa::Message::default();
        note.ptv_message = MessageField::some(round);
        let media = StatusMedia::of(&note).expect("a round video");
        assert!(matches!(media, StatusMedia::Video(_)));

        assert!(StatusMedia::of(&wa::Message::default()).is_none());
    }

    /// A post whose stored protobuf cannot be read offers Try again, instead
    /// of leaving the viewer on a download that never started.
    #[test]
    fn a_status_whose_media_cannot_be_read_offers_try_again() {
        let (mut worker, events, _commands, _wa) = super::super::receipt_tests::worker();
        let status = StatusUpdate {
            id: "status-video".into(),
            sender: "1@s.whatsapp.net".into(),
            sender_name: None,
            timestamp: crate::util::now(),
            from_me: false,
            content: crate::model::Content::Video {
                caption: None,
                media: crate::model::Media {
                    mime: "video/mp4".into(),
                    size: 10,
                    width: None,
                    height: None,
                    album: None,
                    path: None,
                    state: Default::default(),
                },
                seconds: Some(4),
                gif: false,
                note: false,
            },
            background: None,
            viewed: false,
            download_failed: false,
        };
        // Filed without its protobuf, so there is nothing to download from.
        worker.archive.put_status(&status).expect("stored");
        worker.fetch_status_media("status-video".into());
        let stored = worker
            .archive
            .status("status-video")
            .expect("read")
            .expect("there");
        assert!(stored.download_failed, "the viewer offers Try again");
        let told = events.try_iter().any(|event| {
            matches!(&event, Event::Statuses(statuses)
                if statuses.iter().any(|status| status.id == "status-video" && status.download_failed))
        });
        assert!(told, "the window hears it");
        assert!(worker.status_downloads.is_empty(), "nothing is in flight");
    }

    fn jid(id: &str) -> Jid {
        id.parse().expect("a jid")
    }

    #[test]
    fn a_restricted_audience_never_widens_to_everyone() {
        use wa::sync_action_value::status_privacy_action::StatusDistributionMode as Mode;
        let saved = [
            jid("15550000001@s.whatsapp.net"),
            jid("15550000002@s.whatsapp.net"),
        ];
        let same = |jid: &Jid| jid.user.to_string();
        // A restricted list that selects nobody is nobody, not everyone.
        for mode in [Mode::CLOSE_FRIENDS, Mode::CUSTOM_LIST] {
            assert_eq!(
                status_audience(mode, &saved, &[], &[], same),
                Err(NoAudience::Nobody)
            );
        }
        // An allow list with no entry is nobody either.
        assert_eq!(
            status_audience(Mode::ALLOW_LIST, &saved, &[], &[], same),
            Err(NoAudience::Nobody)
        );
        // Contacts with nothing saved is nobody.
        assert_eq!(
            status_audience(Mode::CONTACTS, &[], &[], &[], same),
            Err(NoAudience::Nobody)
        );
        // A selected list keeps exactly its members.
        let selected = [jid("15550000003@s.whatsapp.net")];
        assert_eq!(
            status_audience(Mode::CUSTOM_LIST, &saved, &[], &selected, same).unwrap(),
            selected
        );
    }

    #[test]
    fn a_deny_list_excludes_by_canonical_identity() {
        use wa::sync_action_value::status_privacy_action::StatusDistributionMode as Mode;
        let saved = [
            jid("15550000001@s.whatsapp.net"),
            jid("15550000002@s.whatsapp.net"),
        ];
        // The excluded entry is the privacy id of the second saved contact.
        let excluded = [jid("42@lid")];
        let canonical = |jid: &Jid| match jid.user.as_str() {
            "42" => "15550000002".to_owned(),
            user => user.to_owned(),
        };
        let recipients =
            status_audience(Mode::DENY_LIST, &saved, &excluded, &[], canonical).unwrap();
        assert_eq!(recipients, [jid("15550000001@s.whatsapp.net")]);
    }

    /// A deny list naming a privacy id with no known number refuses the
    /// post: the saved contact it is could otherwise receive it.
    #[test]
    fn a_deny_list_with_an_unknown_privacy_id_refuses() {
        use wa::sync_action_value::status_privacy_action::StatusDistributionMode as Mode;
        let saved = [jid("15550000002@s.whatsapp.net")];
        let excluded = [jid("42@lid")];
        let unmapped = |jid: &Jid| jid.to_string();
        assert_eq!(
            status_audience(Mode::DENY_LIST, &saved, &excluded, &[], unmapped),
            Err(NoAudience::Unmatched)
        );
    }

    #[test]
    fn offline_status_fetch_defers_without_permanent_failure() {
        let (mut worker, events, _commands, _wa) = super::super::receipt_tests::worker();
        let mut image = wa::message::ImageMessage::default();
        image.mimetype = Some("image/jpeg".into());
        image.url = Some("https://mmg.whatsapp.net/status.enc".into());
        image.media_key = Some(vec![7; 32]);
        let mut proto = wa::Message::default();
        proto.image_message = MessageField::some(image);
        let status = StatusUpdate {
            id: "offline-img".into(),
            sender: "1@s.whatsapp.net".into(),
            sender_name: None,
            timestamp: crate::util::now(),
            from_me: false,
            content: crate::model::Content::Image {
                caption: None,
                media: crate::model::Media {
                    mime: "image/jpeg".into(),
                    size: 100,
                    width: None,
                    height: None,
                    album: None,
                    path: None,
                    state: Default::default(),
                },
                motion: None,
            },
            background: None,
            viewed: false,
            download_failed: false,
        };
        let raw = proto.encode_to_vec();
        worker.archive.put_status(&status).expect("stored");
        worker
            .archive
            .set_status_raw("offline-img", &raw)
            .expect("raw stored");

        // Disconnected client defers instead of flipping download_failed.
        worker.fetch_status_media("offline-img".into());
        let stored = worker.archive.status("offline-img").unwrap().unwrap();
        assert!(
            !stored.download_failed,
            "offline fetch must keep loading state rather than showing error"
        );
        assert!(worker.status_deferred.contains("offline-img"));
        assert!(!events.try_iter().any(|e| matches!(
            e,
            Event::Statuses(list) if list.iter().any(|s| s.id == "offline-img" && s.download_failed)
        )));
    }

    #[test]
    fn transient_status_failure_schedules_bounded_retry_while_permanent_marks_failed() {
        let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
        let status = StatusUpdate {
            id: "retry-img".into(),
            sender: "1@s.whatsapp.net".into(),
            sender_name: None,
            timestamp: crate::util::now(),
            from_me: false,
            content: crate::model::Content::Image {
                caption: None,
                media: crate::model::Media {
                    mime: "image/jpeg".into(),
                    size: 100,
                    width: None,
                    height: None,
                    album: None,
                    path: None,
                    state: Default::default(),
                },
                motion: None,
            },
            background: None,
            viewed: false,
            download_failed: false,
        };
        worker.archive.put_status(&status).expect("stored");

        // First transient failure stays loading and schedules attempt 1.
        worker.status_downloaded("retry-img".into(), Err("timeout".into()), false);
        assert!(
            !worker
                .archive
                .status("retry-img")
                .unwrap()
                .unwrap()
                .download_failed
        );
        assert_eq!(worker.status_retries.get("retry-img").map(|r| r.0), Some(1));

        // Permanent failure immediately marks download_failed and clears retry state.
        worker.status_downloaded("retry-img".into(), Err("HTTP 410 Gone".into()), true);
        assert!(
            worker
                .archive
                .status("retry-img")
                .unwrap()
                .unwrap()
                .download_failed
        );
        assert!(!worker.status_retries.contains_key("retry-img"));
    }
}
