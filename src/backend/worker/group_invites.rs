//! Private group invitations carry a recipient-specific token in the original
//! WhatsApp message. The UI only needs its display text and an archive reference.

use super::*;
use crate::i18n::{Locale, gettext};
use crate::model::InviteInfo;
use wa::message::GroupInviteMessage;

fn join_fields(invite: &GroupInviteMessage) -> Option<(Jid, &str, i64)> {
    let group = invite.group_jid.as_deref()?.parse::<Jid>().ok()?;
    let code = invite.invite_code.as_deref()?;
    let expiration = invite.invite_expiration?;
    (group.is_group() && !group.user.is_empty() && !code.trim().is_empty() && expiration > 0)
        .then_some((group, code, expiration))
}

pub(super) fn content(invite: &GroupInviteMessage) -> Content {
    Content::GroupInvitation {
        name: non_empty(&invite.group_name),
        caption: non_empty(&invite.caption),
        expires: invite.invite_expiration.filter(|date| *date > 0),
        missing_join_fields: join_fields(invite).is_none(),
    }
}

pub(super) enum Join {
    Link(String),
    Private(PrivateInvite),
}

pub(super) struct PrivateInvite {
    pub(super) group: Jid,
    pub(super) admin: Jid,
    pub(super) code: String,
    pub(super) expiration: i64,
    name: Option<String>,
    caption: Option<String>,
}

impl PrivateInvite {
    pub(super) fn info(self, locale: Locale) -> InviteInfo {
        InviteInfo {
            id: self.group.to_string(),
            subject: self
                .name
                .unwrap_or_else(|| gettext(locale, "Group invite").into_owned()),
            description: self.caption,
            members: None,
            approval: false,
        }
    }
}

impl Worker {
    pub(super) fn message_invitation(&self, chat: &str, id: &str) -> Result<PrivateInvite, String> {
        let unavailable = || gettext(self.locale, "This group invite is unavailable.").into_owned();
        // The chat moves to its phone number once WhatsApp names it, which
        // may happen while the preview is open.
        let chat = &self.canonical_str(chat);
        let private = |jid: &Jid| !jid.user.is_empty() && (jid.is_pn() || jid.is_lid());
        let row = self
            .archive
            .message(chat, id)
            .ok()
            .flatten()
            .ok_or_else(unavailable)?;
        if row.from_me
            || row.forwarded
            || row.edited
            || !Self::jid_of(chat).is_some_and(|jid| private(&jid))
        {
            return Err(unavailable());
        }
        let Content::GroupInvitation { name, caption, .. } = row.content else {
            return Err(unavailable());
        };
        let admin = Self::jid_of(&row.sender)
            .filter(private)
            .ok_or_else(unavailable)?;
        let raw = self
            .archive
            .raw(chat, id)
            .ok()
            .flatten()
            .ok_or_else(unavailable)?;
        let message = wa::Message::decode_from_slice(&raw).map_err(|_| unavailable())?;
        let invite = message
            .base_message()
            .group_invite_message
            .as_option()
            .ok_or_else(unavailable)?;
        let (group, code, expiration) = join_fields(invite).ok_or_else(unavailable)?;
        if expiration <= crate::util::now() {
            return Err(gettext(self.locale, "This group invite has expired.").into_owned());
        }
        Ok(PrivateInvite {
            group,
            admin,
            code: code.to_owned(),
            expiration,
            name,
            caption,
        })
    }

    pub(super) fn backfill_group_invites(&mut self) {
        const KEY: &str = "group_invitation_cards";
        const VERSION: &str = "2";
        if self.archive.meta(KEY).ok().flatten().as_deref() == Some(VERSION) {
            return;
        }
        let upgrade = || -> rusqlite::Result<bool> {
            let mut changed = false;
            for (chat, id, raw) in self.archive.group_invites_with_raw()? {
                let Ok(message) = wa::Message::decode_from_slice(&raw) else {
                    continue;
                };
                let Some(card @ Content::GroupInvitation { .. }) = classify(&message) else {
                    continue;
                };
                let Some(mut row) = self.archive.message(&chat, &id)? else {
                    continue;
                };
                let base = message.base_message();
                if row.mentions.is_empty() {
                    row.mentions = self.mentions_of(&recorded_mention_ids(base));
                }
                if matches!(row.content, Content::Unsupported { .. }) {
                    row.content = card;
                    row.thumbnail = row.thumbnail.or_else(|| thumbnail_of(base));
                    row.forwarded |= forwarded_of(base);
                } else if row.mentions.is_empty() {
                    continue;
                }
                self.archive.insert_message(&row, None)?;
                changed = true;
            }
            self.archive.set_meta(KEY, VERSION)?;
            Ok(changed)
        };
        match upgrade() {
            Ok(true) => self.emit_chats(),
            Ok(false) => {}
            Err(error) => log::warn!("could not upgrade archived group invites: {error}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::receipt_tests::{PEER, own_message, worker};
    use super::*;

    fn fixture(expiration: i64) -> wa::Message {
        let mut message = wa::Message::default();
        let invite = message.group_invite_message.get_or_insert_default();
        invite.group_jid = Some("123456@g.us".into());
        invite.group_name = Some("Weekend walk".into());
        invite.caption = Some("Bring a friend.".into());
        invite.invite_code = Some("private-sample-token".into());
        invite.invite_expiration = Some(expiration);
        message
    }

    #[test]
    fn group_invite_card_has_searchable_text_without_the_private_token() {
        let mut message = fixture(42);
        let card = classify(&message).unwrap();
        assert!(
            matches!(&card, Content::GroupInvitation { name, caption, expires: Some(42), missing_join_fields: false }
            if name.as_deref() == Some("Weekend walk") && caption.as_deref() == Some("Bring a friend."))
        );
        assert_eq!(card.summary(), "Weekend walk");
        assert!(!card.labelled(), "a group name is the sender's own text");
        assert_eq!(
            card.text_matching("friend").as_deref(),
            Some("Bring a friend.")
        );
        assert!(
            !serde_json::to_string(&card)
                .unwrap()
                .contains("private-sample-token")
        );
        message
            .group_invite_message
            .as_option_mut()
            .unwrap()
            .group_jid = Some(PEER.into());
        assert!(matches!(
            classify(&message),
            Some(Content::GroupInvitation {
                expires: Some(42),
                missing_join_fields: true,
                ..
            })
        ));
    }

    #[test]
    fn a_private_group_invite_cannot_be_forwarded_to_another_chat() {
        let (mut worker, events, ..) = worker();
        let raw = fixture(crate::util::now() + 86400);
        let mut row = own_message("personal-invite", 1);
        row.content = classify(&raw).unwrap();
        worker
            .archive
            .insert_message(&row, Some(&raw.encode_to_vec()))
            .unwrap();
        let destination = "123@s.whatsapp.net".to_owned();
        assert!(
            worker
                .forward_job(&row.chat, &row.id, &destination)
                .is_none()
        );
        assert!(events.try_iter().any(|event| matches!(event, Event::Error(text) if text == "This message cannot be forwarded")));
        assert!(!crate::app::can_select(&row.content));
    }

    #[test]
    fn group_invite_backfill_restores_mentions_in_old_notes() {
        let mut raw = fixture(42);
        let invite = raw.group_invite_message.as_option_mut().unwrap();
        invite.caption = Some("Bring @987654321012345".into());
        invite.context_info.get_or_insert_default().mentioned_jid =
            vec!["987654321012345@lid".into()];

        for already_upgraded in [false, true] {
            let (mut worker, ..) = worker();
            worker.learn_lid("987654321012345", "15550003333");
            let mut row = own_message("invite", 1);
            row.content = if already_upgraded {
                worker
                    .archive
                    .set_meta("group_invitation_cards", "1")
                    .unwrap();
                classify(&raw).unwrap()
            } else {
                Content::Unsupported {
                    what: "group invite".into(),
                }
            };
            worker
                .archive
                .insert_message(&row, Some(&raw.encode_to_vec()))
                .unwrap();

            worker.backfill_group_invites();
            let restored = worker.archive.message(PEER, "invite").unwrap().unwrap();
            let copied = crate::ui::conversation::copy_key_action(&restored, &|id| {
                assert_eq!(id, "15550003333@s.whatsapp.net");
                "Mira".into()
            });
            let Some(crate::model::Action::CopyText(text)) = copied else {
                panic!("the restored invitation should have a copyable note");
            };
            assert_eq!(text, "Bring @Mira", "already upgraded: {already_upgraded}");
        }
    }

    #[test]
    fn group_invite_backfill_and_redeem_use_the_archived_origin() {
        let (mut worker, ..) = worker();
        let expires = crate::util::now() + 86400;
        for (id, outgoing, forwarded, edited, expiration) in [
            ("incoming", false, false, false, expires),
            ("sent", true, false, false, expires),
            ("forward", false, true, false, expires),
            ("edited", false, false, true, expires),
            ("expired", false, false, false, 1),
        ] {
            let mut row = own_message(id, 1);
            row.from_me = outgoing;
            row.edited = edited;
            row.sender = PEER.into();
            row.content = Content::Unsupported {
                what: "group invite".into(),
            };
            let mut raw = fixture(expiration);
            let invite = raw.group_invite_message.as_option_mut().unwrap();
            invite.jpeg_thumbnail = Some(vec![1, 2, 3]);
            if forwarded {
                invite.context_info.get_or_insert_default().is_forwarded = Some(true);
            }
            worker
                .archive
                .insert_message(&row, Some(&raw.encode_to_vec()))
                .unwrap();
        }
        worker.backfill_group_invites();
        let forwarded = worker.archive.message(PEER, "forward").unwrap().unwrap();
        assert!(forwarded.forwarded);
        assert_eq!(forwarded.thumbnail.as_deref(), Some(&[1, 2, 3][..]));
        let incoming = worker.message_invitation(PEER, "incoming").unwrap();
        assert_eq!(incoming.admin.to_string(), PEER);
        assert_eq!(incoming.group.to_string(), "123456@g.us");
        assert_eq!(incoming.code, "private-sample-token");
        assert_eq!(incoming.expiration, expires);
        assert!(matches!(
            worker
                .archive
                .message(PEER, "sent")
                .unwrap()
                .unwrap()
                .content,
            Content::GroupInvitation { .. }
        ));
        assert!(matches!(
            worker
                .archive
                .message(PEER, "edited")
                .unwrap()
                .unwrap()
                .content,
            Content::Unsupported { .. }
        ));
        for id in ["sent", "forward", "edited", "expired"] {
            assert!(worker.message_invitation(PEER, id).is_err(), "{id}");
        }
        worker
            .archive
            .set_content(PEER, "incoming", &Content::Revoked, false)
            .unwrap();
        assert!(worker.message_invitation(PEER, "incoming").is_err());
    }

    /// An invitation previewed under its sender's privacy id can still be
    /// joined after the chat has moved to their phone number.
    #[test]
    fn a_group_invite_survives_its_chat_moving_to_the_phone_number() {
        let (mut worker, ..) = worker();
        let raw = fixture(crate::util::now() + 86400);
        let private = "167650256810092@lid";
        let mut row = own_message("moved-invite", 1);
        row.chat = private.into();
        row.sender = private.into();
        row.from_me = false;
        row.content = classify(&raw).unwrap();
        worker
            .archive
            .insert_message(&row, Some(&raw.encode_to_vec()))
            .unwrap();
        assert!(worker.message_invitation(private, "moved-invite").is_ok());
        worker.learn_lid("167650256810092", "15550000042");
        assert!(worker.message_invitation(private, "moved-invite").is_ok());
    }

    /// A join answered after the account was unlinked files no group in the
    /// account linked next.
    #[tokio::test]
    async fn a_join_answer_does_not_cross_a_logout() {
        let (mut worker, events, ..) = worker();
        let group = "123456@g.us";
        for current in [false, true] {
            let session = worker.account_session;
            if !current {
                worker.on_logged_out().await;
            }
            events.try_iter().for_each(drop);
            worker
                .handle_command(Command::InviteJoined {
                    session,
                    target: crate::model::InviteTarget::Link("sample-invite".into()),
                    result: Ok((group.into(), false)),
                })
                .await;
            let told = events
                .try_iter()
                .any(|event| matches!(event, Event::InviteJoined { .. }));
            assert_eq!(told, current);
            let filed = worker.archive.chat(group).unwrap().is_some();
            assert_eq!(filed, current);
        }
    }
}
