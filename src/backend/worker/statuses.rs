//! The worker side of the account status ("story") updates.
//!
//! Incoming posts are filed in the archive `statuses` table, with their own
//! protobuf so their media can be downloaded again. Pictures download into
//! the media cache on arrival, like any attachment; a video once the viewer
//! shows its post. Outgoing posts go through the
//! protocol library status API, to the audience the phone's privacy setting
//! names, and never to a wider one.

use super::*;

use crate::archive::STATUS_CHAT;
use crate::model::{STATUS_LIFE_SECS, StatusUpdate};

/// What a status like sends: the heart WhatsApp's own like sends.
const STATUS_LIKE: &str = "\u{2764}";

/// How long a like waits for WhatsApp's answer before it counts as unheard.
/// A stanza the server drops silently gets no answer at all.
const STATUS_LIKE_WAIT: i64 = 20;

/// Marks a status as a repost, so the phone draws the "Reposted" line the
/// way WhatsApp's own reshare does. The protocol carries no reference to the
/// post it came from: this badge is all a repost can say.
fn mark_repost(message: &mut wa::Message) {
    let mut reshare = wa::status_attribution::StatusReshare::default();
    reshare.source = Some(wa::status_attribution::status_reshare::Source::INTERNAL_RESHARE);
    let mut attribution = wa::StatusAttribution::default();
    attribution.r#type = Some(wa::status_attribution::Type::RESHARE);
    attribution.attribution_data = Some(wa::status_attribution::AttributionData::StatusReshare(
        Box::new(reshare),
    ));
    let mut context = wa::ContextInfo::default();
    context.status_attribution_type =
        Some(wa::context_info::StatusAttributionType::RESHARED_FROM_POST);
    context.status_attributions = vec![attribution];
    message.set_context_info(context);
}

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
    /// Updates page. Posts past their cutoff are dropped first: their 24
    /// hours, or with keeping on the longer retention the person chose.
    pub(super) fn emit_statuses(&mut self) {
        // The hearts this device has filled, so they are filled again
        // when the app opens.
        if let Ok(likes) = self.archive.liked_statuses() {
            self.emit(Event::StatusLikes { likes });
        }
        let before = if self.status_keep.keep {
            crate::util::now() - self.status_keep.retention_secs()
        } else {
            crate::util::now() - STATUS_LIFE_SECS
        };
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
                // Keeping on, the post stays with its media and is only
                // marked as taken back; off, it goes as it always did.
                if self.status_keep.keep {
                    let _ = self
                        .archive
                        .mark_status_deleted(&target, crate::util::now());
                } else {
                    let _ = self.archive.remove_status(&target);
                }
                self.emit_statuses();
            }
            return;
        }
        if base.reaction_message.is_set()
            || base.enc_reaction_message.is_set()
            || self.archive.status_removed(&info.id).unwrap_or(true)
        {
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
        let seen_elsewhere = self.early.take_read(STATUS_CHAT, &info.id).is_some();
        let status = StatusUpdate {
            id: info.id.to_string(),
            sender: sender.clone(),
            sender_name,
            timestamp: info.timestamp.as_secs(),
            from_me,
            content,
            background,
            viewed: from_me || seen_elsewhere,
            download_failed: false,
            deleted_at: None,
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
        // A picture downloads like any attachment. A clip normally waits for
        // the viewer, since most are never opened; with keeping on it is
        // fetched now, because a clip only downloads while its post is live
        // and a kept post without one is only its caption.
        if !already_downloaded && let Some(media) = StatusMedia::of(base) {
            let wanted = match &media {
                StatusMedia::Image(_) => true,
                StatusMedia::Video(_) => self.status_keep.keep,
            };
            if wanted {
                self.download_status_media(&status.id, &sender, media);
            }
        }
        self.emit_statuses();
    }

    /// Downloads a status picture or video into the media cache, once at a
    /// time per status.
    fn download_status_media(&mut self, id: &str, sender: &str, media: StatusMedia) {
        if !self.status_downloads.insert(id.to_owned()) {
            return;
        }
        let Some(client) = self.client.clone() else {
            // Offline: the viewer offers Try again, as for a failed download.
            self.status_downloads.remove(id);
            let _ = self.archive.set_status_download_failed(id, true);
            self.emit_statuses();
            return;
        };
        let dir = self.dirs.media_cache_dir();
        let commands = self.commands.clone();
        let id = id.to_owned();
        let sender = sender.to_owned();
        let session = self.account_session;
        tokio::spawn(async move {
            let path = media_path(&dir, &sender, &id, &media.mime(), None);
            let result = with_attachment_deadline(
                attachment_deadline(media.downloadable().file_length()),
                download_attachment(&client, media.downloadable(), &dir, &path, media.limit()),
            )
            .await;
            let _ = commands.send(Command::StatusDownloaded {
                session,
                id,
                result,
            });
        });
    }

    /// Downloads a status's picture or video from the post's stored
    /// protobuf: a video once the viewer shows it, and either one again after
    /// a failed download or one the media cache has lost.
    pub(super) fn fetch_status_media(&mut self, id: String) {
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
        let sender = status.sender.clone();
        self.download_status_media(&id, &sender, media);
    }

    /// Deletes one of our own posts for everyone who could see it, with the
    /// audience it went to: WhatsApp's own delete is a revoke of the post's
    /// message id.
    pub(super) fn delete_status(&mut self, id: String) {
        let Some(client) = self.client.clone() else {
            self.emit(Event::Error(
                crate::i18n::gettext(self.locale, "Not connected to WhatsApp").into_owned(),
            ));
            return;
        };
        let (recipients, privacy) = match self.status_recipients(&client) {
            Ok(target) => target,
            Err(error) => {
                self.emit(Event::Error(error));
                return;
            }
        };
        let options = whatsapp_rust::StatusSendOptions::default().with_privacy(privacy);
        let session = self.account_session;
        let commands = self.commands.clone();
        tokio::spawn(async move {
            let result = match whatsapp_rust::MessageId::new(&id) {
                Ok(target) => client
                    .status()
                    .revoke(target, &recipients, options)
                    .await
                    .map_err(|error| error.to_string()),
                Err(error) => Err(error.to_string()),
            };
            let _ = commands.send(Command::StatusDeleted {
                session,
                id,
                error: result.err(),
            });
        });
    }

    /// Replies to a status: a direct message to the poster that quotes the
    /// post, which is how WhatsApp's own status reply travels. The reply is
    /// stored in the poster's chat like any message, so it appears there and
    /// not only on the phone.
    ///
    /// This is only ever reached from a reply the person typed and sent in
    /// the viewer: nothing here replies on its own.
    pub(super) fn reply_to_status(
        &mut self,
        id: String,
        sender: ChatId,
        text: String,
        media: Option<PathBuf>,
    ) {
        let Some(client) = self.connected_client() else {
            self.emit(Event::Error(
                crate::i18n::gettext(self.locale, "Not connected to WhatsApp").into_owned(),
            ));
            return;
        };
        let (context, quoted) = match self.status_quote(&id, &sender) {
            Ok(quote) => quote,
            Err(message) => {
                self.emit(Event::Error(
                    crate::i18n::gettext(self.locale, message).into_owned(),
                ));
                return;
            }
        };
        let Some(jid) = Self::jid_of(&sender) else {
            self.emit(Event::Error(
                crate::i18n::gettext(self.locale, "This status has nobody to reply to")
                    .into_owned(),
            ));
            return;
        };
        if let Some(path) = media {
            // A picture or a sticker the person picked goes as the reply's
            // own message with the post's quote on it, which is what the
            // phone sends; the words ride along as its caption. It is the
            // same quote the words-only reply carries, so both kinds of
            // reply answer the post the same way.
            self.send_files(
                sender,
                vec![path],
                FileSendOptions {
                    documents: false,
                    view_once: false,
                },
                Some(text).filter(|text| !text.is_empty()),
                Vec::new(),
                None,
                Some((context, quoted)),
            );
            return;
        }
        let (mut message, content, thumbnail) = self.compose_text(text, Some(context), &[], None);
        let expiration = self.apply_ephemeral(&sender, &mut message);
        let row_id = client.generate_message_id().into_string();
        let row = crate::model::Message {
            id: row_id.clone(),
            chat: sender.clone(),
            sender: self.me(),
            sender_name: None,
            from_me: true,
            timestamp: crate::util::now(),
            content,
            status: crate::model::Delivery::Pending,
            delivered_at: None,
            read_at: None,
            quoted: Some(quoted),
            reactions: Vec::new(),
            history_order: None,
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail,
        };
        self.store_message(row, Some(message.encode_to_vec()), None);
        tokio::spawn(super::send_outgoing(
            client,
            self.commands.clone(),
            sender,
            jid,
            row_id,
            message,
            expiration,
            None,
        ));
    }

    /// Sends the sticker at `path` to a status's poster as the reply's own
    /// message, carrying the post's quote. Only ever sent for a sticker the
    /// person picked in the viewer's reply bar.
    pub(super) fn reply_to_status_sticker(&mut self, id: String, sender: ChatId, path: PathBuf) {
        match self.status_quote(&id, &sender) {
            Ok(quote) => self.send_sticker(sender, path, None, Some(quote)),
            Err(message) => self.emit(Event::Error(
                crate::i18n::gettext(self.locale, message).into_owned(),
            )),
        }
    }

    /// The quote a reply carries: the post's own protobuf, addressed to the
    /// poster, plus the row the chat shows above the reply. A post whose
    /// protobuf is gone cannot be quoted, and says so.
    fn status_quote(
        &self,
        id: &str,
        sender: &ChatId,
    ) -> Result<(wa::ContextInfo, crate::model::Quoted), &'static str> {
        let jid = Self::jid_of(sender).ok_or("This status has nobody to reply to")?;
        let status = match self.archive.status(id) {
            Ok(Some(status)) => status,
            _ => return Err("That status is no longer here"),
        };
        let original = match self.archive.status_raw(id) {
            Ok(Some(raw)) => wa::Message::decode_from_slice(&raw).ok(),
            _ => None,
        };
        let Some(original) = original else {
            return Err("That status can no longer be quoted");
        };
        let context = whatsapp_rust::wacore::proto_helpers::build_quote_context_with_info(
            id.to_owned(),
            &jid,
            &Jid::status_broadcast(),
            &jid,
            &original,
        );
        let quoted = crate::model::Quoted {
            // The post lives in the status broadcast, not in a chat: the row
            // says so, so a click opens the viewer on it.
            chat: Some(crate::model::STATUS_BROADCAST.to_owned()),
            id: id.to_owned(),
            sender: sender.clone(),
            sender_name: status.sender_name.clone().or_else(|| self.name_for(sender)),
            summary: status.content.summary(),
            labelled: Some(status.content.labelled()),
            mentions: Vec::new(),
        };
        Ok((context, quoted))
    }

    /// Likes one status the person tapped the heart on. WhatsApp carries a
    /// status like as a reaction on the post itself: it goes to the poster's
    /// chat, naming the status broadcast and the post, which is the same
    /// shape the phone sends.
    ///
    /// Nothing here likes a post on its own, and nothing likes a run of them:
    /// one call is one tap.
    pub(super) fn like_status(&mut self, id: String, sender: ChatId, liking: bool, emoji: String) {
        let Some(client) = self.connected_client() else {
            self.emit(Event::Error(
                crate::i18n::gettext(self.locale, "Not connected to WhatsApp").into_owned(),
            ));
            return;
        };
        let Some(jid) = Self::jid_of(&sender) else {
            self.emit(Event::Error(
                crate::i18n::gettext(self.locale, "This status has nobody to like").into_owned(),
            ));
            return;
        };
        let session = self.account_session;
        let commands = self.commands.clone();
        // The post may have arrived under a privacy id while the chat is a
        // phone number, or the other way round. WhatsApp matches the reaction
        // to the post by the identity in the key, so name the author the way
        // their post was authored: the privacy id when we know it, the plain
        // address otherwise. A mismatch is dropped without a word.
        //
        // The stanza itself goes to status@broadcast, never to the author's
        // own chat: a status post is not a message in that chat, so a reaction
        // sent there names something WhatsApp does not have and is dropped in
        // silence. The library's status-addon path reads the author from the
        // key's participant and fans the reaction out to their devices.
        let plain = jid.to_non_ad();
        let author = self.alt_jid(&plain).unwrap_or_else(|| plain.clone());
        let participant = author.to_non_ad_string();
        log::info!(
            "status like: to={} key.remote_jid={} from_me=false id={id} participant={participant} (plain={})",
            Jid::status_broadcast(),
            Jid::status_broadcast(),
            plain.to_non_ad_string()
        );
        tokio::spawn(async move {
            let key = {
                let mut proto = wa::MessageKey::default();
                // The post is not a message in the poster's chat: it lives on
                // the status broadcast, and that is what the reaction names.
                proto.remote_jid = Some(Jid::status_broadcast().to_string());
                proto.from_me = Some(false);
                proto.id = Some(id.clone());
                proto.participant = Some(participant);
                proto
            };
            // What he chose, kept for the record: an empty one is WhatsApp's
            // own, which its apps draw green.
            let chosen = emoji.clone();
            // An empty reaction is how WhatsApp takes a like back. A like he
            // has not changed sends WhatsApp's own, which its apps draw green.
            let reaction = if liking {
                if emoji.is_empty() {
                    STATUS_LIKE
                } else {
                    &emoji
                }
            } else {
                ""
            };
            let sent = match client
                .send_reaction_raw(Jid::status_broadcast(), key, reaction)
                .await
            {
                Ok(sent) => Ok(sent.message_id.to_string()),
                Err(error) => Err(error.to_string()),
            };
            let _ = commands.send(Command::StatusLikeSent {
                session,
                id,
                liking,
                // The emoji as the person chose it, empty for WhatsApp's own,
                // so the app remembers what it sent rather than what it drew.
                emoji: chosen,
                sent,
            });
        });
    }

    /// Reports a like WhatsApp never answered: a stanza the server drops
    /// silently gets no ack at all, so the heart would stay empty with no
    /// word about why. Silence is reported as a failure.
    pub(super) fn expire_status_likes(&mut self) {
        let now = crate::util::now();
        let stale: Vec<String> = self
            .status_like_acks
            .iter()
            .filter(|(_, (_, at, _, _))| now - *at >= STATUS_LIKE_WAIT)
            .map(|(stanza, _)| stanza.clone())
            .collect();
        for stanza in stale {
            if self.status_like_acks.remove(&stanza).is_some() {
                log::warn!("status like: no answer for stanza {stanza}");
                self.emit(Event::Error(
                    crate::i18n::gettext(self.locale, "WhatsApp did not answer the like")
                        .into_owned(),
                ));
            }
        }
    }

    /// Records a like or an unlike the server took, or says why it did not.
    /// A like is remembered on this device, so the heart is filled again when
    /// the app opens.
    pub(super) fn status_liked(
        &mut self,
        id: String,
        liking: bool,
        emoji: String,
        error: Option<String>,
    ) {
        match error {
            Some(error) => self.emit(Event::Error(error)),
            None => {
                if liking {
                    let _ = self.archive.like_status(&id, crate::util::now(), &emoji);
                } else {
                    let _ = self.archive.unlike_status(&id);
                }
                self.emit(Event::StatusLiked { id, liking, emoji });
            }
        }
    }

    /// Files a deletion WhatsApp accepted, or says why it did not.
    pub(super) fn status_deleted(&mut self, id: String, error: Option<String>) {
        match error {
            Some(error) => self.emit(Event::Error(error)),
            None => {
                let _ = self.archive.mark_status_deleted(&id, crate::util::now());
                self.emit(Event::Info(
                    crate::i18n::gettext(self.locale, "Your status was deleted").into_owned(),
                ));
                self.emit_statuses();
            }
        }
    }

    /// Files a downloaded status picture or video, or records that it failed.
    pub(super) fn status_downloaded(&mut self, id: String, result: Result<PathBuf, String>) {
        self.status_downloads.remove(&id);
        match result {
            Ok(path) => {
                // A file the archive does not name is not downloaded: the viewer
                // would wait on it forever, so it offers Try again instead.
                let filed = self.archive.set_status_media_path(&id, &path).is_ok();
                let _ = self.archive.set_status_download_failed(&id, !filed);
            }
            Err(error) => {
                log::debug!("status media not downloaded: {error}");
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

    pub(super) fn send_status_text(
        &mut self,
        attempt: u64,
        text: String,
        background: u32,
        repost: bool,
    ) {
        let Some((client, recipients, privacy)) = self.status_send_target(attempt) else {
            return;
        };
        let options = whatsapp_rust::StatusSendOptions::default().with_privacy(privacy);
        let session = self.account_session;
        let commands = self.commands.clone();
        let text_for_file = text.clone();
        tokio::spawn(async move {
            let result = if repost {
                // The words go out as his own post with the repost badge, the
                // way WhatsApp's own reshare does.
                let mut message = wa::Message::default();
                message.extended_text_message = MessageField::some({
                    let mut proto = wa::message::ExtendedTextMessage::default();
                    proto.text = Some(text);
                    proto.background_argb = Some(background);
                    proto.font = Some(wa::message::extended_text_message::FontType::SYSTEM);
                    proto
                });
                mark_repost(&mut message);
                client
                    .status()
                    .send_raw(message, &recipients, options)
                    .await
            } else {
                client
                    .status()
                    .send_text(
                        &text,
                        background,
                        wa::message::extended_text_message::FontType::SYSTEM,
                        &recipients,
                        options,
                    )
                    .await
            };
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
        repost: bool,
    ) {
        let Some((client, recipients, privacy)) = self.status_send_target(attempt) else {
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
                let upload = with_upload_deadline(
                    jpeg.len(),
                    client.upload(jpeg, MediaType::Image, UploadOptions::default()),
                )
                .await?;
                let sent = if repost {
                    // The picture goes out as his own post with the repost
                    // badge, the way WhatsApp's own reshare does.
                    let mut picture = whatsapp_rust::media::ImageOptions::default();
                    picture.caption = caption.clone();
                    picture.jpeg_thumbnail = Some(thumbnail);
                    let mut message = whatsapp_rust::media::image_message(upload, picture);
                    mark_repost(&mut message);
                    client
                        .status()
                        .send_raw(message, &recipients, options)
                        .await
                } else {
                    client
                        .status()
                        .send_image(upload, thumbnail, caption.as_deref(), &recipients, options)
                        .await
                }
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

    /// Posts a clip status, `path` pointing at the clip; `caption` rides along
    /// with it. The clip's own frame becomes the picture a phone shows before
    /// it downloads the clip, beside the size and the length.
    pub(super) fn send_status_video(
        &mut self,
        attempt: u64,
        path: PathBuf,
        caption: Option<String>,
        repost: bool,
    ) {
        let Some((client, recipients, privacy)) = self.status_send_target(attempt) else {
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
                let size = data.len() as u64;
                // Reading a second of frames takes a moment, so off the
                // runtime.
                let poster = {
                    let data = data.clone();
                    tokio::task::spawn_blocking(move || crate::animation::poster(&data))
                        .await
                        .ok()
                        .flatten()
                };
                let thumbnail = poster
                    .as_ref()
                    .and_then(|poster| poster.picture.clone())
                    .and_then(|picture| thumbnail_jpeg(&image::DynamicImage::ImageRgb8(picture)));
                let size_in_pixels = poster.as_ref().map(|poster| (poster.width, poster.height));
                let seconds = poster.as_ref().map(|poster| poster.seconds);
                let mime = "video/mp4".to_owned();
                let upload = client
                    .upload(data, MediaType::Video, UploadOptions::default())
                    .await
                    .map_err(|error| error.to_string())?;
                let mut message = video_message(upload, {
                    let mut options = VideoOptions::default().with_mimetype(mime.clone());
                    options.jpeg_thumbnail = thumbnail.clone();
                    options.duration_seconds = seconds;
                    options
                });
                if let (Some(video), Some((width, height))) =
                    (message.video_message.as_option_mut(), size_in_pixels)
                {
                    video.width = Some(width);
                    video.height = Some(height);
                }
                if repost {
                    // The clip goes out as his own post with the repost badge,
                    // the way the picture and the words do.
                    mark_repost(&mut message);
                }
                let sent = client
                    .status()
                    .send_raw(message, &recipients, options)
                    .await
                    .map_err(|error| error.to_string())?;
                Ok::<_, String>((sent, size, size_in_pixels, seconds))
            }
            .await;
            let command = match send {
                Ok((sent, size, size_in_pixels, seconds)) => Command::StatusPosted {
                    session,
                    attempt,
                    id: sent.message_id.to_string(),
                    content: Content::Video {
                        caption,
                        media: Media {
                            mime: "video/mp4".to_owned(),
                            size,
                            width: size_in_pixels.map(|(width, _)| width),
                            height: size_in_pixels.map(|(_, height)| height),
                            album: None,
                            path: Some(path),
                            state: Default::default(),
                        },
                        seconds,
                        gif: false,
                        note: false,
                    },
                    background: None,
                },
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
            deleted_at: None,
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
                if !receipts || !receipt_allowed(&client, &status, &commands, true).await {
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

    /// Marks statuses watched on another of our devices as viewed. One that
    /// has not arrived yet, as after being offline, is marked once it does.
    pub(super) fn statuses_seen_elsewhere<Id: AsRef<str>>(&mut self, ids: &[Id]) {
        let mut changed = false;
        for id in ids.iter().map(AsRef::as_ref) {
            match self.archive.status(id) {
                Ok(Some(status)) if !status.viewed => {
                    changed |= self.archive.mark_status_viewed(id).is_ok();
                }
                Ok(None) => self.early.wait_read(STATUS_CHAT, id, false),
                _ => {}
            }
        }
        if changed {
            self.emit_statuses();
        }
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
    /// Picks a clip for a status post: the same dialog as a picture, kept to
    /// the clips the phone plays. The clip's own frame, and its length, come
    /// back with the answer so the draft can show them.
    pub(super) fn pick_status_video(&self, token: u64) {
        let events = self.events.clone();
        let waker = self.waker.clone();
        let locale = self.locale;
        tokio::task::spawn_blocking(move || {
            let path = rfd::FileDialog::new()
                .set_title(crate::i18n::gettext(
                    locale,
                    "Choose a video for your status",
                ))
                .add_filter(
                    crate::i18n::gettext(locale, "Videos"),
                    &["mp4", "m4v", "mov"],
                )
                .pick_file();
            let (thumbnail, seconds) = match &path {
                Some(path) => {
                    let poster = std::fs::read(path)
                        .ok()
                        .and_then(|bytes| crate::animation::poster(&bytes));
                    let thumbnail = poster
                        .as_ref()
                        .and_then(|poster| poster.picture.clone())
                        .and_then(|picture| {
                            thumbnail_jpeg(&image::DynamicImage::ImageRgb8(picture))
                        });
                    (thumbnail, poster.map(|poster| poster.seconds))
                }
                None => (None, None),
            };
            let _ = events.send(Event::StatusVideoPicked {
                token,
                path,
                thumbnail,
                seconds,
            });
            waker.wake();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A repost carries the badge WhatsApp draws for a reshare, since the
    /// protocol offers nothing that points at the post it came from.
    #[test]
    fn a_repost_is_marked_as_one() {
        // The context attaches to the post's own body, so the message needs
        // one, as every real status has.
        let mut message = wa::Message::default();
        message.image_message = MessageField::some(wa::message::ImageMessage::default());
        mark_repost(&mut message);
        let context = message.context_info().expect("a context");
        assert_eq!(
            context.status_attribution_type,
            Some(wa::context_info::StatusAttributionType::RESHARED_FROM_POST)
        );
        let attribution = context.status_attributions.first().expect("an attribution");
        assert_eq!(
            attribution.r#type,
            Some(wa::status_attribution::Type::RESHARE)
        );
        assert!(matches!(
            attribution.attribution_data,
            Some(wa::status_attribution::AttributionData::StatusReshare(_))
        ));
    }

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
            deleted_at: None,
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

    /// A status watched on the phone is no longer new here (#1617), whether
    /// the phone's receipt comes after the status or, after being offline,
    /// before it.
    #[test]
    fn a_status_watched_on_the_phone_is_viewed_here() {
        let (mut worker, events, _commands, _wa) = super::super::receipt_tests::worker();
        let mut message = wa::Message::default();
        message.conversation = Some("A status".into());
        let message = Arc::new(message);
        let info = |id: &str| {
            let mut info = MessageInfo {
                id: id.into(),
                timestamp: whatsapp_rust::wacore::time::from_secs(crate::util::now()).unwrap(),
                ..Default::default()
            };
            info.source.chat = Jid::status_broadcast();
            info.source.sender = jid(super::super::receipt_tests::PEER);
            info
        };
        let seen =
            |id: &str, kind| super::super::receipt_tests::receipt("status@broadcast", &[id], kind);
        let viewed = |worker: &Worker, id: &str| worker.archive.status(id).unwrap().unwrap().viewed;

        worker.ingest_status(&message, &info("after"));
        worker.ingest_status(&message, &info("unseen"));
        assert!(!viewed(&worker, "after"));
        while events.try_recv().is_ok() {}
        worker.on_receipt(&seen("after", ReceiptType::ReadSelf));
        assert!(viewed(&worker, "after"));
        assert!(
            events.try_iter().any(|event| matches!(&event,
                Event::Statuses(all) if all.iter().any(|one| one.id == "after" && one.viewed))),
            "the Updates page hears it"
        );

        worker.on_receipt(&seen("before", ReceiptType::ReadSelf));
        worker.ingest_status(&message, &info("before"));
        assert!(viewed(&worker, "before"));

        // Someone else watching a status says nothing about ours.
        worker.on_receipt(&seen("unseen", ReceiptType::Read));
        assert!(!viewed(&worker, "unseen"));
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
}
