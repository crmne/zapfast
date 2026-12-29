//! Saves our member tag once WhatsApp acknowledges the library's send.

use super::*;
use crate::group_admin::MemberTagFailure;

const ACK_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) struct MemberTagAck {
    chat: ChatId,
    tag: String,
    deadline: Instant,
}

impl Worker {
    pub(super) fn save_member_tag(&mut self, chat: ChatId, tag: String) {
        if self.member_tag_sends.contains_key(&chat) {
            return;
        }
        let tag = tag.trim();
        if !crate::model::valid_member_tag(tag) {
            self.finish_member_tag(chat, Err(MemberTagFailure::Invalid));
            return;
        }
        let ours: Vec<_> = [self.me_pn.as_deref(), self.me_lid.as_deref()]
            .into_iter()
            .flatten()
            .collect();
        if !self
            .archive
            .chat(&chat)
            .ok()
            .flatten()
            .is_some_and(|row| row.editable_member_tag_owner(&ours).is_some())
        {
            self.finish_member_tag(chat, Err(MemberTagFailure::Unavailable));
            return;
        }
        // The last send may have reached WhatsApp without an ack. Even a tag
        // equal to the cached value has to be confirmed by the server.
        let (Some(client), Some(jid)) = (self.connected_client(), Self::jid_of(&chat)) else {
            self.finish_member_tag(chat, Err(MemberTagFailure::Offline));
            return;
        };
        let tag = tag.to_owned();
        let request = Arc::new(());
        self.member_tag_sends
            .insert(chat.clone(), Arc::clone(&request));
        let commands = self.commands.clone();
        tokio::spawn(async move {
            let groups = client.groups();
            let sent = groups.update_member_label_with_id(jid, tag.clone());
            let result = tokio::time::timeout(ACK_TIMEOUT, sent)
                .await
                .ok()
                .and_then(Result::ok)
                .ok_or(MemberTagFailure::Unconfirmed);
            let _ = commands.send(Command::MemberTagSent {
                chat,
                tag,
                request,
                result,
            });
        });
    }

    pub(super) fn member_tag_sent(
        &mut self,
        chat: ChatId,
        tag: String,
        request: Arc<()>,
        result: Result<String, MemberTagFailure>,
    ) {
        // A send from a stopped connection must not settle a retry or a new account.
        if !self
            .member_tag_sends
            .get(&chat)
            .is_some_and(|pending| Arc::ptr_eq(pending, &request))
        {
            return;
        }
        let id = match result {
            Ok(id) => id,
            Err(error) => {
                self.finish_member_tag(chat, Err(error));
                return;
            }
        };
        self.awaiting_ack.insert(
            id.clone(),
            AwaitingAck::MemberTag(MemberTagAck {
                chat,
                tag,
                deadline: Instant::now() + ACK_TIMEOUT,
            }),
        );
        if let Some(early) = self.take_early_ack(&id) {
            self.settle_member_tag_ack(&id, early.from.as_ref(), early.error.is_some());
        }
    }

    pub(super) fn settle_member_tag_ack(&mut self, id: &str, from: Option<&Jid>, rejected: bool) {
        if let (Some(from), Some(AwaitingAck::MemberTag(pending))) =
            (from, self.awaiting_ack.get(id))
            && from.to_non_ad_string() != pending.chat
            && from.to_non_ad_string() != "s.whatsapp.net"
        {
            return;
        }
        let Some(AwaitingAck::MemberTag(pending)) = self.awaiting_ack.remove(id) else {
            return;
        };
        let result = if rejected {
            Err(MemberTagFailure::Rejected)
        } else {
            self.file_member_tag(&pending.chat, pending.tag)
        };
        self.finish_member_tag(pending.chat, result);
    }

    fn file_member_tag(&mut self, chat: &str, tag: String) -> Result<(), MemberTagFailure> {
        let mut row = self
            .archive
            .chat(chat)
            .ok()
            .flatten()
            .ok_or(MemberTagFailure::Unconfirmed)?;
        let ours: Vec<_> = [self.me_pn.as_deref(), self.me_lid.as_deref()]
            .into_iter()
            .flatten()
            .collect();
        if !row.update_own_member_tag(&ours, tag) {
            return Err(MemberTagFailure::Unconfirmed);
        }
        let settings = row
            .group_settings
            .as_ref()
            .ok_or(MemberTagFailure::Unconfirmed)?;
        self.archive
            .set_group_settings(chat, settings)
            .map_err(|_| MemberTagFailure::Unconfirmed)?;
        // Metadata asked for before the ack may still carry the old tag.
        self.bump_settings(chat);
        self.emit_chat(chat);
        Ok(())
    }

    fn finish_member_tag(&mut self, chat: ChatId, result: Result<(), MemberTagFailure>) {
        self.member_tag_sends.remove(&chat);
        if matches!(
            result,
            Err(MemberTagFailure::Rejected | MemberTagFailure::Unconfirmed)
        ) {
            self.request_group_info(&chat, true);
        }
        self.emit(Event::MemberTagSaved { chat, result });
    }

    pub(super) fn expire_member_tag_acks(&mut self) {
        if self.member_tag_sends.is_empty() {
            return;
        }
        let now = Instant::now();
        let expired: Vec<_> = self
            .awaiting_ack
            .iter()
            .filter_map(|(id, ack)| match ack {
                AwaitingAck::MemberTag(pending) if pending.deadline <= now => {
                    Some((id.clone(), pending.chat.clone()))
                }
                _ => None,
            })
            .collect();
        for (id, chat) in expired {
            self.awaiting_ack.remove(&id);
            self.finish_member_tag(chat, Err(MemberTagFailure::Unconfirmed));
        }
    }

    pub(super) fn stop_member_tag_sends(&mut self) {
        for (chat, _) in std::mem::take(&mut self.member_tag_sends) {
            self.finish_member_tag(chat, Err(MemberTagFailure::Unconfirmed));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_stale_member_tag_snapshot_is_replaced_after_our_tag_is_accepted() {
        use crate::model::GroupSettings;
        const GROUP: &str = "120363000000000012@g.us";
        const ME: &str = "15550000001@s.whatsapp.net";
        const PEER: &str = "15550000002@s.whatsapp.net";
        let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
        worker.me_pn = Some(ME.into());
        worker.archive.ensure_chat(GROUP, "Club").unwrap();
        worker
            .archive
            .set_group_info(GROUP, Some("Club"), &[ME.into(), PEER.into()], false)
            .unwrap();
        let settings = |mine: &str, peer: &str| GroupSettings {
            member_tags_enabled: Some(true),
            member_tags: Some([(ME.into(), mine.into()), (PEER.into(), peer.into())].into()),
            ..Default::default()
        };
        worker
            .archive
            .set_group_settings(GROUP, &settings("Before", "Old peer tag"))
            .unwrap();
        let snapshot = |request_generation, settings_generation, mine, peer| Command::GroupInfo {
            chat: GROUP.into(),
            name: Some("Club".into()),
            description: String::new(),
            description_generation: 0,
            request_generation,
            participants: vec![ME.into(), PEER.into()],
            read_only: false,
            ephemeral_expiration: None,
            ephemeral_setting_timestamp: None,
            leave_generation: 0,
            info_locked: false,
            admin: false,
            subject_generation: 0,
            settings: settings(mine, peer),
            settings_generation,
        };
        // A peer's label change starts a query before our own save is accepted.
        worker.request_group_info(GROUP, true);
        let requested = worker.group_info_generation[GROUP];
        worker.group_info_queue.clear();
        worker.group_info_inflight.insert(GROUP.into(), requested);
        worker.file_member_tag(GROUP, "Captain".into()).unwrap();
        worker
            .handle_command(snapshot(requested, 0, "Before", "New peer tag"))
            .await;
        let row = worker.archive.chat(GROUP).unwrap().unwrap();
        assert_eq!(row.member_tag(ME), Some("Captain"));
        assert_eq!(row.member_tag(PEER), Some("Old peer tag"));
        assert_eq!(
            worker.group_info_queue.front().map(String::as_str),
            Some(GROUP)
        );
        assert!(!worker.group_info_inflight.contains_key(GROUP));

        // The queued replacement can apply both accepted tags together.
        let replacement = worker.group_info_generation[GROUP];
        let current_settings = worker.settings_generation[GROUP];
        worker.group_info_queue.clear();
        worker.group_info_inflight.insert(GROUP.into(), replacement);
        worker
            .handle_command(snapshot(
                replacement,
                current_settings,
                "Captain",
                "New peer tag",
            ))
            .await;
        let row = worker.archive.chat(GROUP).unwrap().unwrap();
        assert_eq!(row.member_tag(ME), Some("Captain"));
        assert_eq!(row.member_tag(PEER), Some("New peer tag"));
        assert!(worker.group_info_queue.is_empty());
    }

    #[tokio::test]
    async fn a_late_group_snapshot_cannot_restore_a_members_previous_number() {
        use crate::model::GroupSettings;
        const GROUP: &str = "120363000000000012@g.us";
        const OLD: &str = "1@s.whatsapp.net";
        const NEW: &str = "2@s.whatsapp.net";
        let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
        worker.archive.ensure_chat(GROUP, "Club").unwrap();
        worker.learn_lid("9", "1");
        let snapshot = |phone: &str, tag: &str| Command::GroupInfo {
            chat: GROUP.into(),
            name: Some("Club".into()),
            description: String::new(),
            description_generation: 0,
            request_generation: 0,
            participants: vec![phone.into()],
            read_only: false,
            ephemeral_expiration: None,
            ephemeral_setting_timestamp: None,
            leave_generation: 0,
            info_locked: false,
            admin: false,
            subject_generation: 0,
            settings: GroupSettings {
                member_tags: Some([(phone.into(), tag.into())].into()),
                member_identities: Some(
                    [(
                        phone.into(),
                        crate::model::GroupMemberIdentity {
                            username: Some("@fixture".into()),
                            phone_visible: true,
                        },
                    )]
                    .into(),
                ),
                member_aliases: [("9@lid".into(), phone.into())].into(),
                ..Default::default()
            },
            settings_generation: 0,
        };
        worker.handle_command(snapshot(OLD, "Coach")).await;
        let late = snapshot(OLD, "Captain");
        worker.learn_lid("9", "2");
        // The fetch may also report the old number before its group snapshot.
        worker
            .handle_command(Command::LearnNumbers(vec![(
                "9".into(),
                "1".into(),
                Some("1".into()),
            )]))
            .await;
        assert_eq!(worker.lid_to_pn["9"], "2");
        for (answer, tag) in [(late, "Captain"), (snapshot(NEW, "Keeper"), "Keeper")] {
            worker.handle_command(answer).await;
            let row = worker.archive.chat(GROUP).unwrap().unwrap();
            assert_eq!(row.participants, [NEW]);
            assert_eq!(row.member_tag("9@lid"), Some(tag));
            assert_eq!(row.member_tag(NEW), Some(tag));
            assert_eq!(row.member_tag(OLD), None);
            let identities = row.group_settings.unwrap().member_identities.unwrap();
            assert!(!identities.contains_key(OLD));
            assert_eq!(identities[NEW].username.as_deref(), Some("@fixture"));
            // Only the fresh response disclosed the replacement number.
            assert_eq!(identities[NEW].phone_visible, tag == "Keeper");
        }
    }

    #[test]
    fn retrying_a_cached_tag_after_an_uncertain_send_requires_the_server() {
        const GROUP: &str = "120363000000000012@g.us";
        const ME: &str = "15550000001@s.whatsapp.net";
        let (mut worker, events, _commands, _wa) = super::super::receipt_tests::worker();
        worker.me_pn = Some(ME.into());
        worker.archive.ensure_chat(GROUP, "Club").unwrap();
        worker
            .archive
            .set_group_info(GROUP, Some("Club"), &[ME.into()], false)
            .unwrap();
        worker
            .archive
            .set_group_settings(
                GROUP,
                &crate::model::GroupSettings {
                    member_tags_enabled: Some(true),
                    member_tags: Some(Default::default()),
                    ..Default::default()
                },
            )
            .unwrap();
        worker.finish_member_tag(GROUP.into(), Err(MemberTagFailure::Unconfirmed));
        assert_eq!(
            worker.group_info_queue.front().map(String::as_str),
            Some(GROUP)
        );
        worker.save_member_tag(GROUP.into(), String::new());
        let outcomes: Vec<_> = events
            .try_iter()
            .filter_map(|event| match event {
                Event::MemberTagSaved { chat, result } if chat == GROUP => Some(result),
                _ => None,
            })
            .collect();
        assert_eq!(
            outcomes,
            [
                Err(MemberTagFailure::Unconfirmed),
                Err(MemberTagFailure::Offline)
            ]
        );
    }

    #[test]
    fn our_member_tag_changes_only_after_a_matching_ack() {
        const GROUP: &str = "120363000000000012@g.us";
        const ME: &str = "15550000001@s.whatsapp.net";
        const LID: &str = "200@lid";
        const PEER: &str = "15550000002@s.whatsapp.net";
        let (mut worker, events, _commands, _wa) = super::super::receipt_tests::worker();
        worker.me_pn = Some(ME.into());
        worker.me_lid = Some(LID.into());
        worker.archive.ensure_chat(GROUP, "Club").unwrap();
        worker
            .archive
            .set_group_info(GROUP, Some("Club"), &[LID.into(), PEER.into()], true)
            .unwrap();
        worker
            .archive
            .set_group_settings(
                GROUP,
                &crate::model::GroupSettings {
                    member_tags_enabled: Some(true),
                    member_tags: Some([(PEER.into(), "Coach".into())].into()),
                    ..Default::default()
                },
            )
            .unwrap();
        let row = |worker: &Worker| worker.archive.chat(GROUP).unwrap().unwrap();
        let mark_sent = |worker: &mut Worker, id: &str, tag: &str| {
            let request = Arc::new(());
            worker
                .member_tag_sends
                .insert(GROUP.into(), Arc::clone(&request));
            worker.member_tag_sent(GROUP.into(), tag.into(), request, Ok(id.into()));
        };
        let ack = |id: &str, rejected: bool| {
            let builder = wa_events::ServerAck::builder()
                .id(id.to_owned())
                .class("message".to_owned())
                .from("s.whatsapp.net".parse().unwrap());
            if rejected {
                builder.error("403".to_owned()).build()
            } else {
                builder.build()
            }
        };
        mark_sent(&mut worker, "set", "Treasurer");
        worker.server_ack(&ack("unrelated", false));
        worker.server_ack(
            &wa_events::ServerAck::builder()
                .id("set".to_owned())
                .class("message".to_owned())
                .from("120363000000000013@g.us".parse().unwrap())
                .build(),
        );
        assert_eq!(row(&worker).member_tag(LID), None);
        worker.server_ack(&ack("set", false));
        assert_eq!(row(&worker).member_tag(LID), Some("Treasurer"));
        assert_eq!(row(&worker).member_tag(ME), Some("Treasurer"));
        assert_eq!(worker.settings_generation[GROUP], 1);

        const OLDER_LID: &str = "201@lid";
        let mut settings = row(&worker).group_settings.unwrap();
        settings.member_aliases.insert(OLDER_LID.into(), LID.into());
        worker.archive.set_group_settings(GROUP, &settings).unwrap();
        mark_sent(&mut worker, "edit", "Captain");
        worker.server_ack(&ack("edit", false));
        assert_eq!(row(&worker).member_tag(OLDER_LID), Some("Captain"));
        assert_eq!(row(&worker).member_tag(ME), Some("Captain"));

        mark_sent(&mut worker, "reject", "Organiser");
        worker.server_ack(&ack("reject", true));
        assert_eq!(row(&worker).member_tag(LID), Some("Captain"));
        assert!(events.try_iter().any(|event| matches!(event,
            Event::MemberTagSaved { chat, result: Err(MemberTagFailure::Rejected) } if chat == GROUP
        )));

        worker.server_ack(&ack("remove", false));
        mark_sent(&mut worker, "remove", "");
        assert_eq!(row(&worker).member_tag(LID), None);
        assert_eq!(row(&worker).member_tag(ME), None);
        assert!(
            !row(&worker)
                .group_settings
                .unwrap()
                .member_aliases
                .contains_key(OLDER_LID)
        );
        assert_eq!(row(&worker).member_tag(PEER), Some("Coach"));
        assert!(worker.member_tag_sends.is_empty());
    }

    #[test]
    fn learning_a_phone_number_keeps_the_member_tag_on_both_ids() {
        const CLUB: &str = "120363000000000012@g.us";
        const TEAM: &str = "120363000000000013@g.us";
        const LID: &str = "200@lid";
        const PHONE: &str = "15550000001@s.whatsapp.net";
        let (mut worker, events, _commands, _wa) = super::super::receipt_tests::worker();
        let snapshot = |id: &str, tag: &str| crate::model::GroupSettings {
            member_tags: Some([(id.into(), tag.into())].into()),
            member_identities: Some(
                [(
                    id.into(),
                    crate::model::GroupMemberIdentity {
                        username: Some("@example".into()),
                        phone_visible: false,
                    },
                )]
                .into(),
            ),
            ..Default::default()
        };
        for (group, id, tag) in [(CLUB, LID, "Treasurer"), (TEAM, PHONE, "Goalkeeper")] {
            worker.archive.ensure_chat(group, "Fixture").unwrap();
            worker
                .archive
                .set_group_settings(group, &snapshot(id, tag))
                .unwrap();
        }
        worker.learn_lid("200", "15550000001");
        let check = |row: &Chat, tag: &str| {
            assert_eq!(row.member_tag(LID), Some(tag));
            assert_eq!(row.member_tag(PHONE), Some(tag));
            let settings = row.group_settings.as_ref().unwrap();
            let tags = settings.member_tags.as_ref().unwrap();
            assert!(tags.contains_key(PHONE));
            assert!(!tags.contains_key(LID));
            let identity = &settings.member_identities.as_ref().unwrap()[settings.member_id(LID)];
            assert_eq!(identity.username.as_deref(), Some("@example"));
            assert!(!identity.phone_visible);
        };
        for (group, tag) in [(CLUB, "Treasurer"), (TEAM, "Goalkeeper")] {
            check(&worker.archive.chat(group).unwrap().unwrap(), tag);
        }
        let chats = events
            .try_iter()
            .find_map(|event| match event {
                Event::BlocklistMapped { chats, .. } => Some(chats),
                _ => None,
            })
            .expect("a mapping updates the open window even without a direct chat");
        check(
            chats.iter().find(|row| row.id == CLUB).unwrap(),
            "Treasurer",
        );

        // This metadata request started before the mapping was learned.
        worker
            .archive
            .set_group_settings(CLUB, &snapshot(LID, "Captain"))
            .unwrap();
        check(&worker.archive.chat(CLUB).unwrap().unwrap(), "Captain");
        check(&worker.archive.chat(TEAM).unwrap().unwrap(), "Goalkeeper");
    }
}
