//! The worker side of the account status ("story") updates.
//!
//! Incoming posts are filed in the archive `statuses` table and their
//! pictures download into the media cache, like any attachment. Outgoing
//! posts go through the protocol library status API.

use super::*;

use crate::model::{STATUS_LIFE_SECS, StatusUpdate};

/// The unix time now, in seconds.
fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default()
}

impl Worker {
    /// Reads the live statuses from the archive and hands them to the
    /// Updates page. Statuses older than their 24 hours are forgotten first.
    pub(super) fn emit_statuses(&mut self) {
        let before = now_secs() - STATUS_LIFE_SECS;
        if let Err(error) = self.archive.prune_statuses(before) {
            log::warn!("could not prune old statuses: {error}");
        }
        let statuses = self.archive.statuses().unwrap_or_default();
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
            Content::Image {
                caption,
                media,
                motion,
            } => Content::Image {
                caption,
                media,
                motion,
            },
            Content::Video {
                caption,
                media,
                seconds,
                gif,
                note,
            } => Content::Video {
                caption,
                media,
                seconds,
                gif,
                note,
            },
            other => other,
        };
        let sender_name = (!info.push_name.is_empty())
            .then(|| info.push_name.to_string())
            .or_else(|| self.name_for(&sender));
        let status = StatusUpdate {
            id: info.id.to_string(),
            sender: sender.clone(),
            sender_name,
            timestamp: info.timestamp.timestamp(),
            from_me,
            content,
            background,
            viewed: from_me,
        };
        if let Err(error) = self.archive.put_status(&status) {
            log::warn!("could not store a status update: {error}");
            return;
        }
        // A status picture downloads like any attachment, into the cache.
        if let Content::Image { media, .. } = &status.content
            && media.path.is_none()
            && let Some(image) = base.image_message.as_option()
        {
            self.download_status_image(&status.id, &sender, image.clone());
        }
        self.emit_statuses();
    }

    /// Downloads a status picture into the media cache and files its path.
    fn download_status_image(&self, id: &str, sender: &str, image: wa::message::ImageMessage) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let dir = self.dirs.media_cache_dir();
        let commands = self.commands.clone();
        let id = id.to_owned();
        let sender = sender.to_owned();
        tokio::spawn(async move {
            let mime = image.mimetype.clone().unwrap_or_default();
            let path = media_path(&dir, &sender, &id, &mime, None);
            let result = with_attachment_deadline(
                attachment_deadline(image.file_length),
                download_attachment(&client, &image, &dir, &path, ATTACHMENT_DOWNLOAD_LIMIT),
            )
            .await;
            let _ = commands.send(Command::StatusDownloaded { id, result });
        });
    }

    /// Files a downloaded status picture, keeping its place in the feed.
    pub(super) fn status_downloaded(&mut self, id: String, result: Result<PathBuf, String>) {
        let Ok(path) = result else {
            return;
        };
        let Ok(Some(mut status)) = self.archive.status(&id) else {
            return;
        };
        if let Content::Image { media, .. } = &mut status.content {
            media.path = Some(path);
        }
        if let Err(error) = self.archive.put_status(&status) {
            log::warn!("could not store a downloaded status picture: {error}");
        }
        self.emit_statuses();
    }

    /// The people a status post goes to, from the phone's audience setting.
    fn status_recipients(&self, client: &Client) -> Result<Vec<Jid>, String> {
        use wa::sync_action_value::status_privacy_action::StatusDistributionMode as Mode;
        let locale = self.locale;
        let Some(audience) = client.status().audience() else {
            return Err(crate::i18n::gettext(
                locale,
                "Your status audience has not reached this device yet",
            )
            .into_owned());
        };
        let user = |id: &str| {
            id.parse::<Jid>()
                .ok()
                .filter(|jid| jid.is_pn() || jid.is_lid())
        };
        let listed = |ids: &[String]| ids.iter().filter_map(|id| user(id)).collect::<Vec<_>>();
        let contacts: Vec<Jid> = self
            .contacts
            .values()
            .filter_map(|contact| user(&contact.id))
            .collect();
        let mode = audience.mode.and_then(|mode| mode.as_known());
        let mut recipients = match mode {
            Some(Mode::ALLOW_LIST) => listed(&audience.user_jid),
            Some(Mode::DENY_LIST) => contacts
                .into_iter()
                .filter(|jid| {
                    !audience
                        .user_jid
                        .iter()
                        .filter_map(|id| user(id))
                        .any(|blocked| blocked.user == jid.user)
                })
                .collect(),
            Some(Mode::CLOSE_FRIENDS) | Some(Mode::CUSTOM_LIST) => {
                let selected: Vec<Jid> = audience
                    .custom_lists
                    .iter()
                    .filter(|list| list.is_selected == Some(true))
                    .flat_map(|list| listed(&list.user_jid))
                    .collect();
                if selected.is_empty() {
                    contacts
                } else {
                    selected
                }
            }
            _ => contacts,
        };
        recipients.sort_by(|left, right| left.user.cmp(&right.user));
        recipients.dedup_by(|left, right| left.user == right.user);
        if recipients.is_empty() {
            return Err(
                crate::i18n::gettext(locale, "No contacts to share the status with").into_owned(),
            );
        }
        Ok(recipients)
    }

    /// The privacy setting to stamp on a status stanza, matching the
    /// audience the recipients were computed from.
    fn status_privacy(client: &Client) -> whatsapp_rust::StatusPrivacySetting {
        use wa::sync_action_value::status_privacy_action::StatusDistributionMode as Mode;
        use whatsapp_rust::StatusPrivacySetting;
        match client
            .status()
            .audience()
            .and_then(|audience| audience.mode)
            .and_then(|mode| mode.as_known())
        {
            Some(Mode::ALLOW_LIST) => StatusPrivacySetting::AllowList,
            Some(Mode::DENY_LIST) => StatusPrivacySetting::DenyList,
            _ => StatusPrivacySetting::Contacts,
        }
    }

    pub(super) fn send_status_text(&mut self, text: String, background: u32) {
        let Some(client) = self.client.clone() else {
            self.emit(Event::Error(
                crate::i18n::gettext(self.locale, "Not connected to WhatsApp").into_owned(),
            ));
            return;
        };
        let recipients = match self.status_recipients(&client) {
            Ok(recipients) => recipients,
            Err(error) => {
                self.emit(Event::Error(error));
                return;
            }
        };
        let privacy = Self::status_privacy(&client);
        let options = whatsapp_rust::StatusSendOptions::default().with_privacy(privacy);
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
            match result {
                Ok(sent) => {
                    let _ = commands.send(Command::StatusPosted {
                        id: sent.message_id.to_string(),
                        content: Content::Text {
                            text: text_for_file,
                            preview: None,
                        },
                        background: Some(background),
                    });
                }
                Err(error) => {
                    let _ = commands.send(Command::StatusFailed {
                        error: error.to_string(),
                    });
                }
            }
        });
    }

    pub(super) fn send_status_image(&mut self, path: PathBuf, caption: Option<String>) {
        let Some(client) = self.client.clone() else {
            self.emit(Event::Error(
                crate::i18n::gettext(self.locale, "Not connected to WhatsApp").into_owned(),
            ));
            return;
        };
        let recipients = match self.status_recipients(&client) {
            Ok(recipients) => recipients,
            Err(error) => {
                self.emit(Event::Error(error));
                return;
            }
        };
        let privacy = Self::status_privacy(&client);
        let options = whatsapp_rust::StatusSendOptions::default().with_privacy(privacy);
        let commands = self.commands.clone();
        tokio::spawn(async move {
            let send = async {
                let data = tokio::fs::read(&path)
                    .await
                    .map_err(|error| error.to_string())?;
                let picture = image::load_from_memory(&data).map_err(|error| error.to_string())?;
                let thumbnail = encode_jpeg(&picture.thumbnail(320, 320), 70)?;
                let mime = match path
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .map(str::to_ascii_lowercase)
                    .as_deref()
                {
                    Some("png") => "image/png",
                    Some("webp") => "image/webp",
                    Some("gif") => "image/gif",
                    _ => "image/jpeg",
                };
                let (width, height) = (picture.width(), picture.height());
                let upload = client
                    .upload(data, MediaType::Image, UploadOptions::default())
                    .await
                    .map_err(|error| error.to_string())?;
                let sent = client
                    .status()
                    .send_image(upload, thumbnail, caption.as_deref(), &recipients, options)
                    .await
                    .map_err(|error| error.to_string())?;
                Ok::<_, String>((sent, mime, width, height))
            }
            .await;
            match send {
                Ok((sent, mime, width, height)) => {
                    let size = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
                    let _ = commands.send(Command::StatusPosted {
                        id: sent.message_id.to_string(),
                        content: Content::Image {
                            caption,
                            media: Media {
                                mime: mime.to_owned(),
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
                    });
                }
                Err(error) => {
                    let _ = commands.send(Command::StatusFailed { error });
                }
            }
        });
    }

    /// Files a status we posted, so it shows among our own updates.
    pub(super) fn status_posted(&mut self, id: String, content: Content, background: Option<u32>) {
        let status = StatusUpdate {
            id,
            sender: self.me(),
            sender_name: self.me_name.clone(),
            timestamp: now_secs(),
            from_me: true,
            content,
            background,
            viewed: true,
        };
        if let Err(error) = self.archive.put_status(&status) {
            log::warn!("could not store our status update: {error}");
        }
        self.emit_statuses();
    }

    /// Marks one status viewed here and tells WhatsApp, so its poster sees
    /// the reader.
    pub(super) fn mark_status_viewed(&mut self, id: String, sender: String) {
        let _ = self.archive.mark_status_viewed(&id);
        if let (Some(client), Ok(jid)) = (self.client.clone(), sender.parse::<Jid>()) {
            tokio::spawn(async move {
                let ids = [id.as_str()];
                if let Err(error) = client
                    .mark_as_read(&Jid::status_broadcast(), Some(&jid), &ids)
                    .await
                {
                    log::debug!("status read receipt not sent: {error}");
                }
            });
        }
        self.emit_statuses();
    }

    /// Picks a picture for a status post with the desktop picker.
    pub(super) fn pick_status_image(&self) {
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
            let _ = events.send(Event::StatusImagePicked(path));
            waker.wake();
        });
    }
}
