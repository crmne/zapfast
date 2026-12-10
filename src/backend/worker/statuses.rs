//! The worker side of the account status ("story") updates.
//!
//! Incoming posts are filed in the archive `statuses` table, with their own
//! protobuf so pictures can be downloaded again, and their pictures download
//! into the media cache, like any attachment. Outgoing posts go through the
//! protocol library status API, to the audience the phone's privacy setting
//! names, and never to a wider one.

use super::*;

use whatsapp_rust::schemas;

use crate::model::{STATUS_LIFE_SECS, StatusAudience, StatusAudienceMode, StatusUpdate};

type Mode = wa::sync_action_value::status_privacy_action::StatusDistributionMode;

/// A status privacy saved here, and the library's as it was before.
pub(super) type StatusPrivacySent = (
    Option<Arc<wa::sync_action_value::StatusPrivacyAction>>,
    Arc<wa::sync_action_value::StatusPrivacyAction>,
);

/// Why a status has nobody to go to.
#[derive(Debug, PartialEq, Eq)]
enum NoAudience {
    /// The audience resolves to nobody, or its mode is unknown.
    Nobody,
    /// The deny list names a privacy id whose number this account does not
    /// know, and no saved contact could be told apart from it.
    Unmatched,
}

/// The people a status goes to for one known audience mode: a restricted
/// audience that names no member is never widened to everyone. `canonical`
/// names a person as this account files them, so a privacy id and a phone
/// number compare equal. `paired` says whether a saved contact's own privacy
/// id is known: one that is cannot be a deny-list privacy id whose number is
/// unknown.
fn status_audience(
    mode: Mode,
    saved: &[Jid],
    allowed: &[Jid],
    selected: &[Jid],
    canonical: impl Fn(&Jid) -> String,
    paired: impl Fn(&Jid) -> bool,
) -> Result<Vec<Jid>, NoAudience> {
    let mut unmatched = false;
    let mut recipients = match mode {
        Mode::CONTACTS => saved.to_vec(),
        Mode::ALLOW_LIST => allowed.to_vec(),
        Mode::DENY_LIST => {
            let excluded: Vec<String> = allowed.iter().map(&canonical).collect();
            // A privacy id with no known number could be any saved contact
            // whose own privacy id is unknown, so those are left out.
            unmatched = excluded.iter().any(|id| id.ends_with("@lid"));
            saved
                .iter()
                .filter(|jid| !excluded.contains(&canonical(jid)))
                .filter(|jid| !unmatched || paired(jid))
                .cloned()
                .collect()
        }
        Mode::CLOSE_FRIENDS | Mode::CUSTOM_LIST => selected.to_vec(),
        _ => return Err(NoAudience::Nobody),
    };
    recipients.sort_by_key(|jid| canonical(jid));
    recipients.dedup_by(|left, right| canonical(left) == canonical(right));
    if recipients.is_empty() {
        Err(if unmatched {
            NoAudience::Unmatched
        } else {
            NoAudience::Nobody
        })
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
        let sender_name = (!info.push_name.is_empty())
            .then(|| info.push_name.to_string())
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
        // A status picture downloads like any attachment, into the cache.
        if !already_downloaded && let Some(image) = base.image_message.as_option() {
            self.download_status_image(&status.id, &sender, image.clone());
        }
        self.emit_statuses();
    }

    /// Downloads a status picture into the media cache, once at a time per
    /// status.
    pub(super) fn download_status_image(
        &mut self,
        id: &str,
        sender: &str,
        image: wa::message::ImageMessage,
    ) {
        if !self.status_downloads.insert(id.to_owned()) {
            return;
        }
        let Some(client) = self.client.clone() else {
            // Offline: the viewer offers Try again, as for a failed download.
            self.status_downloads.remove(id);
            let _ = self.archive.set_status_download_failed(id, true);
            return;
        };
        let dir = self.dirs.media_cache_dir();
        let commands = self.commands.clone();
        let id = id.to_owned();
        let sender = sender.to_owned();
        let session = self.account_session;
        tokio::spawn(async move {
            let mime = image.mimetype.clone().unwrap_or_default();
            let path = media_path(&dir, &sender, &id, &mime, None);
            let result = with_attachment_deadline(
                attachment_deadline(image.file_length),
                download_attachment(&client, &image, &dir, &path, ATTACHMENT_DOWNLOAD_LIMIT),
            )
            .await;
            let _ = commands.send(Command::StatusDownloaded {
                session,
                id,
                result,
            });
        });
    }

    /// Downloads a status picture again from the post's stored protobuf, for
    /// a failed download or one the media cache has lost.
    pub(super) fn retry_status_image(&mut self, id: String) {
        let Some(status) = self.archive.status(&id).ok().flatten() else {
            return;
        };
        let image = self
            .archive
            .status_raw(&id)
            .ok()
            .flatten()
            .and_then(|raw| wa::Message::decode_from_slice(&raw).ok())
            .and_then(|message| {
                message
                    .get_base_message()
                    .image_message
                    .as_option()
                    .cloned()
            });
        let Some(image) = image else {
            return;
        };
        let sender = status.sender.clone();
        self.download_status_image(&id, &sender, image);
    }

    /// Files a downloaded status picture, or records that it failed.
    pub(super) fn status_downloaded(&mut self, id: String, result: Result<PathBuf, String>) {
        self.status_downloads.remove(&id);
        match result {
            Ok(path) => {
                let _ = self.archive.set_status_media_path(&id, &path);
                let _ = self.archive.set_status_download_failed(&id, false);
            }
            Err(error) => {
                log::debug!("status picture not downloaded: {error}");
                let _ = self.archive.set_status_download_failed(&id, true);
            }
        }
        self.emit_statuses();
    }

    /// The saved contacts a status goes to, from the phone's audience
    /// setting, and the privacy setting that names that audience. A
    /// restricted audience that resolves to nobody is an error, never a
    /// reason to send to everyone.
    fn status_recipients(
        &self,
        client: &Client,
    ) -> Result<(Vec<Jid>, whatsapp_rust::StatusPrivacySetting), String> {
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
        let Some(audience) = self.status_privacy(client) else {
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
            |jid| self.lid_to_pn.values().any(|pn| pn == jid.user_base()),
        )
        .map_err(|reason| match reason {
            NoAudience::Nobody => none(),
            // A person the phone excludes by privacy id could still receive
            // the post, and nobody else could be told apart from them.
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

    /// The phone's status privacy: the one saved here while the library has
    /// nothing newer, else the library's.
    fn status_privacy(
        &self,
        client: &Client,
    ) -> Option<Arc<wa::sync_action_value::StatusPrivacyAction>> {
        let synced = client.status().audience();
        match &self.status_privacy_sent {
            Some((before, sent)) if *before == synced => Some(sent.clone()),
            _ => synced,
        }
    }

    /// Learns the numbers behind a deny list's privacy ids, and the privacy
    /// ids of the saved contacts, from the library's own mapping, so a deny
    /// list leaves out exactly the people it names.
    async fn learn_status_audience_ids(&mut self, client: &Client) {
        let Some(audience) = self.status_privacy(client) else {
            return;
        };
        if audience.mode.and_then(|mode| mode.as_known()) != Some(Mode::DENY_LIST) {
            return;
        }
        let unmapped = |worker: &Self| -> Vec<Jid> {
            audience
                .user_jid
                .iter()
                .filter_map(|id| id.parse::<Jid>().ok())
                .filter(|jid| jid.is_lid() && !worker.lid_to_pn.contains_key(jid.user_base()))
                .collect()
        };
        for jid in unmapped(self) {
            if let Ok(Some(entry)) = client.get_lid_pn_entry(&jid).await {
                self.learn_lid(&entry.lid, &entry.phone_number);
            }
        }
        if unmapped(self).is_empty() {
            return;
        }
        let unpaired: Vec<Jid> = self
            .contacts
            .values()
            .filter(|contact| contact.saved)
            .filter_map(|contact| contact.id.parse::<Jid>().ok())
            .filter(|jid| jid.is_pn())
            .filter(|jid| !self.lid_to_pn.values().any(|pn| pn == jid.user_base()))
            .collect();
        for jid in unpaired {
            if let Ok(Some(entry)) = client.get_lid_pn_entry(&jid).await {
                self.learn_lid(&entry.lid, &entry.phone_number);
            }
        }
    }

    /// Tells the privacy page who sees our status updates.
    pub(super) fn emit_status_audience(&mut self) {
        let audience = self
            .client
            .clone()
            .and_then(|client| self.status_privacy(&client))
            .and_then(|action| {
                let mode = action.mode.and_then(|mode| mode.as_known())?;
                let mode = match mode {
                    Mode::CONTACTS => Some(StatusAudienceMode::Contacts),
                    Mode::DENY_LIST => Some(StatusAudienceMode::Except),
                    Mode::ALLOW_LIST => Some(StatusAudienceMode::Only),
                    _ => None,
                };
                let mut people: Vec<ChatId> = if mode.is_some() {
                    action
                        .user_jid
                        .iter()
                        .map(|id| self.canonical_str(id))
                        .collect()
                } else {
                    Vec::new()
                };
                people.sort();
                people.dedup();
                Some(StatusAudience { mode, people })
            });
        self.emit(Event::StatusAudience(audience));
    }

    /// Tells WhatsApp who sees our status updates, then reads its answer
    /// back so the next post goes to the new audience.
    pub(super) async fn set_status_audience(&mut self, chosen: StatusAudience) {
        let Some(client) = self.client.clone() else {
            self.emit(Event::StatusAudienceSaved(Err(crate::i18n::gettext(
                self.locale,
                "Not connected to WhatsApp",
            )
            .into_owned())));
            return;
        };
        let Some(mode) = chosen.mode else {
            return;
        };
        // The phone files people by privacy id where it knows one.
        let mut people = Vec::new();
        for id in &chosen.people {
            let Ok(jid) = id.parse::<Jid>() else {
                continue;
            };
            let wire = match client.get_lid_pn_entry(&jid).await {
                Ok(Some(entry)) if jid.is_pn() => format!("{}@lid", entry.lid),
                _ => jid.to_non_ad_string(),
            };
            people.push(wire);
        }
        let before = self.status_privacy(&client);
        let value = status_privacy_value(
            before.as_deref(),
            mode,
            people,
            jiff::Timestamp::now().as_millisecond(),
        );
        let session = self.account_session;
        let commands = self.commands.clone();
        let synced = client.status().audience();
        let sent = Arc::new(
            value
                .status_privacy
                .as_option()
                .cloned()
                .unwrap_or_default(),
        );
        self.status_privacy_pending = Some((synced, sent));
        tokio::spawn(async move {
            let result = client
                .send_app_state_action(&schemas::STATUS_PRIVACY, &[], &value)
                .await
                .map_err(|error| error.to_string());
            if result.is_ok()
                && let Err(error) = client
                    .resync_app_state(
                        [whatsapp_rust::WAPatchName::RegularHigh],
                        whatsapp_rust::AppStateResyncMode::Snapshot,
                    )
                    .await
            {
                log::warn!("could not read the status privacy back: {error}");
            }
            let _ = commands.send(Command::StatusAudienceSet { session, result });
        });
    }

    /// WhatsApp answered a status privacy change.
    pub(super) fn status_audience_set(&mut self, result: Result<(), String>) {
        let pending = self.status_privacy_pending.take();
        match &result {
            // Until the library reads something newer, the post goes to
            // what was saved here, never to the audience it replaced.
            Ok(()) => self.status_privacy_sent = pending,
            Err(error) => log::warn!("status privacy not saved: {error}"),
        }
        self.emit(Event::StatusAudienceSaved(result));
        self.emit_status_audience();
    }

    /// The client and audience for a post, or the post's failure told to
    /// the window.
    async fn status_send_target(
        &mut self,
        attempt: u64,
    ) -> Option<(Arc<Client>, Vec<Jid>, whatsapp_rust::StatusPrivacySetting)> {
        if let Some(client) = self.client.clone() {
            self.learn_status_audience_ids(&client).await;
        }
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

    pub(super) async fn send_status_text(&mut self, attempt: u64, text: String, background: u32) {
        let Some((client, recipients, privacy)) = self.status_send_target(attempt).await else {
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

    pub(super) async fn send_status_image(
        &mut self,
        attempt: u64,
        path: PathBuf,
        caption: Option<String>,
    ) {
        let Some((client, recipients, privacy)) = self.status_send_target(attempt).await else {
            return;
        };
        let options = whatsapp_rust::StatusSendOptions::default().with_privacy(privacy);
        let session = self.account_session;
        let commands = self.commands.clone();
        tokio::spawn(async move {
            let send = async {
                let data = tokio::fs::read(&path)
                    .await
                    .map_err(|error| error.to_string())?;
                let picture = image::load_from_memory(&data).map_err(|error| error.to_string())?;
                let thumbnail = encode_jpeg(&picture.thumbnail(320, 320), 70)?;
                // The wire declares image/jpeg, so the upload is a JPEG
                // whatever the picked file was.
                let jpeg = encode_jpeg(&picture, 90)?;
                let (width, height) = (picture.width(), picture.height());
                let upload = client
                    .upload(jpeg, MediaType::Image, UploadOptions::default())
                    .await
                    .map_err(|error| error.to_string())?;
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

/// The phone's status privacy with `mode` and `people` in place of its
/// own, keeping the lists made on the phone.
fn status_privacy_value(
    current: Option<&wa::sync_action_value::StatusPrivacyAction>,
    mode: StatusAudienceMode,
    people: Vec<String>,
    at: i64,
) -> wa::SyncActionValue {
    let mode = match mode {
        StatusAudienceMode::Contacts => Mode::CONTACTS,
        StatusAudienceMode::Except => Mode::DENY_LIST,
        StatusAudienceMode::Only => Mode::ALLOW_LIST,
    };
    let mut action = current.cloned().unwrap_or_default();
    action.mode = Some(mode.into());
    if !action.modes.is_empty() {
        action.modes = vec![mode.into()];
    }
    // Everyone keeps the list the phone had, as the phone does.
    if mode != Mode::CONTACTS {
        action.user_jid = people;
    }
    let mut value = wa::SyncActionValue::default();
    value.status_privacy = MessageField::some(action);
    value.timestamp = Some(at);
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jid(id: &str) -> Jid {
        id.parse().expect("a jid")
    }

    #[test]
    fn a_restricted_audience_never_widens_to_everyone() {
        let saved = [
            jid("15550000001@s.whatsapp.net"),
            jid("15550000002@s.whatsapp.net"),
        ];
        let same = |jid: &Jid| jid.user.to_string();
        // A restricted list that selects nobody is nobody, not everyone.
        for mode in [Mode::CLOSE_FRIENDS, Mode::CUSTOM_LIST] {
            assert_eq!(
                status_audience(mode, &saved, &[], &[], same, |_| false),
                Err(NoAudience::Nobody)
            );
        }
        // An allow list with no entry is nobody either.
        assert_eq!(
            status_audience(Mode::ALLOW_LIST, &saved, &[], &[], same, |_| false),
            Err(NoAudience::Nobody)
        );
        // Contacts with nothing saved is nobody.
        assert_eq!(
            status_audience(Mode::CONTACTS, &[], &[], &[], same, |_| false),
            Err(NoAudience::Nobody)
        );
        // A selected list keeps exactly its members.
        let selected = [jid("15550000003@s.whatsapp.net")];
        assert_eq!(
            status_audience(Mode::CUSTOM_LIST, &saved, &[], &selected, same, |_| false).unwrap(),
            selected
        );
    }

    #[test]
    fn a_deny_list_excludes_by_canonical_identity() {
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
            status_audience(Mode::DENY_LIST, &saved, &excluded, &[], canonical, |_| {
                false
            })
            .unwrap();
        assert_eq!(recipients, [jid("15550000001@s.whatsapp.net")]);
    }

    /// A deny list naming a privacy id with no known number leaves out every
    /// saved contact who could be that person, and sends to the rest.
    #[test]
    fn a_deny_list_with_an_unknown_privacy_id_sends_only_to_told_apart() {
        let saved = [
            jid("15550000001@s.whatsapp.net"),
            jid("15550000002@s.whatsapp.net"),
        ];
        let excluded = [jid("42@lid")];
        let unmapped = |jid: &Jid| jid.to_string();
        // Nobody can be told apart: the post is refused, never widened.
        assert_eq!(
            status_audience(Mode::DENY_LIST, &saved, &excluded, &[], unmapped, |_| false),
            Err(NoAudience::Unmatched)
        );
        // The first contact's own privacy id is known, so it is not 42.
        let paired = |jid: &Jid| jid.user.as_str() == "15550000001";
        assert_eq!(
            status_audience(Mode::DENY_LIST, &saved, &excluded, &[], unmapped, paired).unwrap(),
            [jid("15550000001@s.whatsapp.net")]
        );
    }

    /// Saving a choice changes the mode and its people and keeps what the
    /// phone made: its custom lists, and its list when choosing everyone.
    #[test]
    fn a_saved_privacy_keeps_the_phones_lists() {
        let mut phone = wa::sync_action_value::StatusPrivacyAction::default();
        phone.mode = Some(Mode::DENY_LIST.into());
        phone.user_jid = vec!["42@lid".into()];
        phone.custom_lists = vec![Default::default()];
        let only = status_privacy_value(
            Some(&phone),
            StatusAudienceMode::Only,
            vec!["43@lid".into()],
            7,
        );
        let action = only.status_privacy.as_option().unwrap();
        assert_eq!(action.mode, Some(Mode::ALLOW_LIST.into()));
        assert_eq!(action.user_jid, ["43@lid"]);
        assert_eq!(action.custom_lists.len(), 1);
        assert_eq!(only.timestamp, Some(7));
        let everyone =
            status_privacy_value(Some(&phone), StatusAudienceMode::Contacts, Vec::new(), 7);
        let action = everyone.status_privacy.as_option().unwrap();
        assert_eq!(action.mode, Some(Mode::CONTACTS.into()));
        assert_eq!(action.user_jid, ["42@lid"]);
        // With nothing from the phone, the choice stands alone.
        let fresh = status_privacy_value(None, StatusAudienceMode::Except, vec!["1@lid".into()], 7);
        let action = fresh.status_privacy.as_option().unwrap();
        assert_eq!(action.mode, Some(Mode::DENY_LIST.into()));
        assert_eq!(action.user_jid, ["1@lid"]);
    }
}
