//! Resolve retained message secrets through the owning account's worker. The
//! protocol library uses this fallback when its shorter-lived session store
//! no longer has an announcement's encryption key.

use super::*;
use whatsapp_rust::cache_config::OriginalMessageResolver;
use whatsapp_rust::wacore::msg_secret::ResolvedMessageSecret;

pub(super) struct Resolver {
    pub commands: mpsc::UnboundedSender<Command>,
    pub session: u64,
}

#[whatsapp_rust::async_trait]
impl OriginalMessageResolver for Resolver {
    async fn resolve_msg_secret(&self, chat: &str, sender: &str, id: &str) -> Option<[u8; 32]> {
        self.resolve_msg_secret_with_metadata(chat, sender, id)
            .await
            .map(|found| found.secret)
    }
    async fn resolve_msg_secret_with_metadata(
        &self,
        chat: &str,
        sender: &str,
        id: &str,
    ) -> Option<ResolvedMessageSecret> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::ResolveMessageSecret {
                session: self.session,
                chat: chat.to_owned(),
                sender: sender.to_owned(),
                message: id.to_owned(),
                reply,
            })
            .ok()?;
        result.await.ok().flatten()
    }
}

impl Worker {
    pub(super) fn resolve_message_secret(
        &self,
        session: u64,
        chat: &str,
        sender: &str,
        id: &str,
    ) -> Option<ResolvedMessageSecret> {
        if session != self.account_session {
            return None;
        }
        let chat = self.canonical_str(chat);
        let row = self.archive.message(&chat, id).ok().flatten()?;
        if self.canonical_str(sender) != row.sender && !(row.from_me && self.is_me(sender)) {
            return None;
        }
        let raw = self.archive.raw(&chat, id).ok().flatten()?;
        Some(ResolvedMessageSecret {
            secret: message_secret_from_raw(&raw)?.try_into().ok()?,
            message_ts: Some(row.timestamp),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const CHAT: &str = "announcements@g.us";
    const ID: &str = "announcement";

    /// A worker with a message we reacted to with a thumb, whose next
    /// reaction, a heart, is shown and on its way out.
    fn sending(chat: &str) -> (Worker, std::sync::mpsc::Receiver<Event>) {
        let (worker, events, _, _) = super::super::receipt_tests::worker();
        let mut worker = worker;
        worker.archive.ensure_chat(chat, "Fixture").unwrap();
        let row = crate::archive::tests::message(chat, ID, 100, false);
        worker.archive.insert_message(&row, None).unwrap();
        worker.file_own_reaction(chat, ID, "❤️");
        worker.reactions_sending.insert(
            (chat.into(), ID.into()),
            SendingReaction {
                confirmed: "👍".into(),
                sending: "❤️".into(),
                next: None,
            },
        );
        events.try_iter().for_each(drop);
        (worker, events)
    }

    fn own(worker: &Worker, chat: &str) -> Option<String> {
        let row = worker.archive.message(chat, ID).unwrap().unwrap();
        row.reactions.first().map(|own| own.emoji.clone())
    }

    async fn answer(worker: &mut Worker, chat: &str, session: u64, succeeded: bool) {
        worker
            .handle_command(Command::ReactionSent {
                session,
                chat: chat.into(),
                message: ID.into(),
                succeeded,
            })
            .await;
    }

    fn errors(events: &std::sync::mpsc::Receiver<Event>) -> Vec<String> {
        events
            .try_iter()
            .filter_map(|event| match event {
                Event::Error(error) => Some(error),
                _ => None,
            })
            .collect()
    }

    /// In every chat: a reaction WhatsApp takes stays, and one it does not
    /// goes back to the one it has, with a word about it.
    #[tokio::test]
    async fn a_reaction_that_fails_is_taken_back() {
        for (chat, admins_only, said) in [
            ("1@s.whatsapp.net", false, "Could not send the reaction."),
            ("friends@g.us", false, "Could not send the reaction."),
            (
                CHAT,
                true,
                "Could not send the reaction. If this is an old announcement, choose Reload earlier messages on a newer message and try again.",
            ),
        ] {
            let (mut worker, events) = sending(chat);
            if admins_only {
                worker
                    .archive
                    .set_group_info(chat, None, &["member@s.whatsapp.net".into()], true)
                    .unwrap();
                let group = worker.archive.chat(chat).unwrap().unwrap();
                assert!(!group.can_send() && group.can_react());
            }
            let session = worker.account_session;
            // Another account's answer decides nothing.
            answer(&mut worker, chat, session + 1, false).await;
            assert_eq!(own(&worker, chat).as_deref(), Some("❤️"));
            answer(&mut worker, chat, session, false).await;
            assert_eq!(own(&worker, chat).as_deref(), Some("👍"), "{chat}");
            assert_eq!(errors(&events), [said]);
            assert!(worker.reactions_sending.is_empty());

            let (mut worker, events) = sending(chat);
            answer(&mut worker, chat, session, true).await;
            assert_eq!(own(&worker, chat).as_deref(), Some("❤️"));
            assert!(errors(&events).is_empty());
            assert!(worker.reactions_sending.is_empty());
        }
    }

    /// The reaction is on the message before WhatsApp answers, also one
    /// chosen while another is still on its way.
    #[tokio::test]
    async fn a_reaction_shows_before_whatsapp_answers() {
        for chat in ["1@s.whatsapp.net", "friends@g.us", CHAT] {
            let directory = tempfile::tempdir().unwrap();
            let (mut worker, events, _inbox, _) = super::super::receipt_tests::worker();
            worker.client = Some(super::super::tests::offline_client(&directory).await);
            worker.archive.ensure_chat(chat, "Fixture").unwrap();
            let row = crate::archive::tests::message(chat, ID, 100, false);
            worker.archive.insert_message(&row, None).unwrap();
            for emoji in ["❤️", "😂"] {
                // No answer can be handled until the worker reads its inbox.
                worker.react(chat.into(), ID.into(), emoji.into());
                assert_eq!(own(&worker, chat).as_deref(), Some(emoji), "{chat}");
                assert!(events.try_iter().any(|event| matches!(
                    event,
                    Event::MessageUpdated(row)
                        if row.reactions.iter().any(|own| own.emoji == emoji)
                )));
            }
            let sending = &worker.reactions_sending[&(chat.to_owned(), ID.to_owned())];
            assert_eq!(sending.sending, "❤️");
            assert_eq!(sending.next.as_deref(), Some("😂"));
        }
    }

    /// A first reaction that fails leaves none, and a removal that fails
    /// brings the reaction back.
    #[tokio::test]
    async fn a_failed_first_reaction_goes_and_a_failed_removal_returns() {
        for (confirmed, sending_now, left) in [("", "❤️", None), ("👍", "", Some("👍"))] {
            let (mut worker, _events) = sending(CHAT);
            worker.file_own_reaction(CHAT, ID, sending_now);
            let key = (CHAT.to_owned(), ID.to_owned());
            let state = worker.reactions_sending.get_mut(&key).unwrap();
            state.confirmed = confirmed.into();
            state.sending = sending_now.into();
            let session = worker.account_session;
            answer(&mut worker, CHAT, session, false).await;
            assert_eq!(own(&worker, CHAT).as_deref(), left);
        }
    }

    /// The disconnected worker cannot send the change that waited: what
    /// WhatsApp took before it stays.
    #[tokio::test]
    async fn a_waiting_change_that_cannot_go_leaves_the_last_reaction_sent() {
        let (mut worker, events) = sending(CHAT);
        let key = (CHAT.to_owned(), ID.to_owned());
        worker.file_own_reaction(CHAT, ID, "😂");
        worker.reactions_sending.get_mut(&key).unwrap().next = Some("😂".into());
        let session = worker.account_session;
        answer(&mut worker, CHAT, session, true).await;
        assert_eq!(own(&worker, CHAT).as_deref(), Some("❤️"));
        assert_eq!(errors(&events).len(), 1);
        assert!(worker.reactions_sending.is_empty());
    }

    /// A reaction made on the phone while ours was failing is newer.
    #[tokio::test]
    async fn a_failure_leaves_a_newer_reaction_from_the_phone() {
        let (mut worker, _events) = sending(CHAT);
        worker.file_own_reaction(CHAT, ID, "🎉");
        let session = worker.account_session;
        answer(&mut worker, CHAT, session, false).await;
        assert_eq!(own(&worker, CHAT).as_deref(), Some("🎉"));
    }

    #[test]
    fn an_archived_announcement_supplies_its_secret_only_to_its_author_and_session() {
        let (worker, _, _, _) = super::super::receipt_tests::worker();
        let chat = "announcements@g.us";
        worker.archive.ensure_chat(chat, "Announcements").unwrap();
        let row = crate::archive::tests::message(chat, "parent", 100, false);
        let mut raw = wa::Message::default();
        let mut context = wa::MessageContextInfo::default();
        context.message_secret = Some(vec![7; 32]);
        raw.message_context_info = MessageField::some(context);
        worker
            .archive
            .insert_message(&row, Some(&raw.encode_to_vec()))
            .unwrap();
        let found = worker
            .resolve_message_secret(worker.account_session, chat, &row.sender, "parent")
            .unwrap();
        assert_eq!(found.secret, [7; 32]);
        assert_eq!(found.message_ts, Some(100));
        assert!(
            worker
                .resolve_message_secret(worker.account_session + 1, chat, &row.sender, "parent")
                .is_none()
        );
        assert!(
            worker
                .resolve_message_secret(
                    worker.account_session,
                    chat,
                    "someone-else@s.whatsapp.net",
                    "parent"
                )
                .is_none()
        );
        worker.archive.delete_message(chat, "parent").unwrap();
        assert!(
            worker
                .resolve_message_secret(worker.account_session, chat, &row.sender, "parent")
                .is_none()
        );
    }
}
