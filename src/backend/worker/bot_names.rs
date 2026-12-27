//! Names of AI bots' chats.
//!
//! A chat with an AI bot (Meta AI, or an agent such as Muse) lives under an
//! `@bot` id: no contact names it, and its replies may carry no push name,
//! so the list could only call it "Unknown" (#1243). WhatsApp gives a bot's
//! name in its profile, read through USync's bot protocol. Each bot chat
//! still showing its bare id asks once a session; a failure waits for the
//! next connection.

use super::*;

impl Worker {
    /// Asks the bot profile for every bot chat that has no name yet.
    pub(super) fn ask_bot_names(&mut self) {
        let Ok(chats) = self.archive.chats() else {
            return;
        };
        let ids: Vec<String> = chats
            .into_iter()
            .filter(needs_bot_name)
            .map(|chat| chat.id)
            .collect();
        self.ask_bot_names_for(ids);
    }

    /// Asks the bot profile for these bot chats, those not asked this session.
    pub(super) fn ask_bot_names_for(&mut self, ids: Vec<String>) {
        if !matches!(self.status, LinkStatus::Connected) {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        let jids: Vec<Jid> = ids
            .into_iter()
            .filter(|id| crate::model::is_bot(id) && self.bot_names_asked.insert(id.clone()))
            .filter_map(|id| id.parse::<Jid>().ok())
            .collect();
        if jids.is_empty() {
            return;
        }
        let commands = self.commands.clone();
        let generation = self.privacy_generation;
        tokio::spawn(async move {
            use whatsapp_rust::usync::{
                UsyncContext, UsyncMode, UsyncOutcome, UsyncProtocol, UsyncProtocolKind,
                UsyncProtocolResult, UsyncQuery, UsyncUser,
            };
            let asked = jids.len();
            let muse = jids
                .iter()
                .find(|jid| whatsapp_rust::is_muse_bot_jid(jid))
                .map(|jid| jid.to_non_ad().to_string());
            let query = match UsyncQuery::new(
                UsyncMode::Query,
                UsyncContext::Interactive,
                vec![UsyncProtocol::BotProfileV1],
                jids.into_iter().map(UsyncUser::from_jid).collect(),
            ) {
                Ok(query) => query,
                Err(error) => {
                    log::warn!("could not ask for bot names: {error}");
                    return;
                }
            };
            let (names, failed): (Vec<(String, String)>, bool) =
                match client.query_usync(query).await {
                    Ok(response) => (
                        response
                            .users
                            .iter()
                            .filter_map(|user| {
                                let id = user.id.as_ref()?.to_non_ad().to_string();
                                match user.protocol(UsyncProtocolKind::Bot)? {
                                    UsyncProtocolResult::Bot(UsyncOutcome::Value(profile)) => {
                                        Some((id, profile.name.to_string()))
                                    }
                                    _ => None,
                                }
                            })
                            .collect(),
                        false,
                    ),
                    Err(error) => {
                        log::warn!("could not read bot names: {error}");
                        (Vec::new(), true)
                    }
                };
            let muse = muse.filter(|muse| !has_name(&names, muse));
            if !failed {
                log::info!("bot names: {} of {asked} named", names.len());
            }
            let _ = commands.send(Command::BotNames {
                generation,
                names,
                failed,
            });
            // Muse's bot profile is often empty; its name is in an A/B prop,
            // which may arrive after USync answers. It is filed apart, so the
            // other names do not wait for it.
            if let Some(id) = muse {
                let name = muse_profile(&client).await.and_then(|p| p.name);
                let _ = commands.send(Command::MuseName {
                    generation,
                    id,
                    name,
                });
            }
        });
    }

    /// Files Muse's name from its A/B prop, only while its chat has no name:
    /// a name from its bot profile, even one filed by a later query, wins.
    /// Without one, or when it could not be filed, Muse is asked again on the
    /// next connection, when the prop may have come.
    pub(super) fn muse_name(&mut self, generation: u64, id: String, name: Option<String>) {
        if generation != self.privacy_generation {
            return;
        }
        let name = name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty());
        let chat = self.archive.chat(&id);
        match (name, chat) {
            (Some(_), Ok(Some(chat))) if !needs_bot_name(&chat) => {}
            (Some(name), Ok(Some(_))) if self.archive.rename_chat(&id, name).is_ok() => {
                self.emit_chat(&id);
            }
            _ => {
                self.bot_names_asked.remove(&id);
            }
        }
    }

    /// Files the names the bot profiles gave. A failed query is asked again
    /// on the next connection.
    pub(super) fn bot_names(
        &mut self,
        generation: u64,
        names: Vec<(String, String)>,
        failed: bool,
    ) {
        if generation != self.privacy_generation {
            return;
        }
        if failed {
            self.bot_names_asked.clear();
            return;
        }
        for (id, name) in names {
            let name = name.trim();
            if name.is_empty() || !crate::model::is_bot(&id) {
                continue;
            }
            let Ok(Some(chat)) = self.archive.chat(&id) else {
                continue;
            };
            if chat.name != name && self.archive.rename_chat(&id, name).is_ok() {
                self.emit_chat(&id);
            }
        }
    }
}

/// Whether the bot profiles gave this bot a name; a blank one is no name,
/// as `Worker::bot_names` drops it.
fn has_name(names: &[(String, String)], id: &str) -> bool {
    names
        .iter()
        .any(|(named, name)| named == id && !name.trim().is_empty())
}

/// Whether a chat is a bot's still showing no name from its profile: none,
/// its bare id, a push name (`~Name`), or the generic placeholder.
pub(super) fn needs_bot_name(chat: &Chat) -> bool {
    crate::model::is_bot(&chat.id)
        && (chat.name.trim().is_empty()
            || chat.name == fallback_name(&chat.id)
            || chat.name.starts_with('~')
            || chat.name.eq_ignore_ascii_case("AI assistant"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bot chat filed under its bare id is asked for its name; once the
    /// profile names it, the name sticks, and a push name or a contact
    /// refresh cannot turn it back into the id (#1243).
    #[tokio::test]
    async fn a_bot_chat_takes_its_profile_name_and_keeps_it() {
        let (mut worker, _events, _inbox, _wa) = super::super::receipt_tests::worker();
        let bot = "1807000000000001@bot";
        worker.ensure_chat(bot, None);
        let chat = worker.archive.chat(bot).unwrap().unwrap();
        assert!(needs_bot_name(&chat), "{chat:?}");
        let generation = worker.privacy_generation;
        worker.bot_names(
            generation,
            vec![(bot.to_owned(), " Fixture AI ".to_owned())],
            false,
        );
        let chat = worker.archive.chat(bot).unwrap().unwrap();
        assert_eq!(chat.name, "Fixture AI");
        assert!(!needs_bot_name(&chat));
        worker.refresh_chat_name(bot);
        worker.ensure_chat(bot, Some("Pushed"));
        assert_eq!(
            worker.archive.chat(bot).unwrap().unwrap().name,
            "Fixture AI"
        );

        // A person's chat is never renamed from a bot answer, nor a name
        // from an earlier link applied.
        let person = "4917000000002@s.whatsapp.net";
        worker.ensure_chat(person, None);
        worker.bot_names(
            generation,
            vec![(person.to_owned(), "Bot".to_owned())],
            false,
        );
        worker.bot_names(
            generation + 1,
            vec![(bot.to_owned(), "Other".to_owned())],
            false,
        );
        assert_ne!(worker.archive.chat(person).unwrap().unwrap().name, "Bot");
        assert_eq!(
            worker.archive.chat(bot).unwrap().unwrap().name,
            "Fixture AI"
        );
    }

    /// A failed query forgets what it asked, so the next connection asks again.
    #[tokio::test]
    async fn a_failed_bot_name_query_is_asked_again() {
        let (mut worker, _events, _inbox, _wa) = super::super::receipt_tests::worker();
        worker.bot_names_asked.insert("1@bot".to_owned());
        worker.bot_names(worker.privacy_generation, Vec::new(), true);
        assert!(worker.bot_names_asked.is_empty());
    }

    /// Muse's A/B prop name names its chat only while the chat has none, so
    /// a bot profile name filed by a later query is never overwritten; a
    /// missing one is asked for again.
    #[tokio::test]
    async fn muses_prop_name_never_replaces_a_profile_name() {
        let (mut worker, _events, _inbox, _wa) = super::super::receipt_tests::worker();
        let muse = "1807055946647697@bot";
        let generation = worker.privacy_generation;

        // A name that could not be filed, here for a chat not in the
        // archive, leaves Muse to be asked again.
        worker.bot_names_asked.insert(muse.to_owned());
        worker.muse_name(generation, muse.to_owned(), Some("Muse".to_owned()));
        assert!(!worker.bot_names_asked.contains(muse));

        worker.ensure_chat(muse, None);

        worker.muse_name(generation + 1, muse.to_owned(), Some("Stale".to_owned()));
        assert!(needs_bot_name(&worker.archive.chat(muse).unwrap().unwrap()));

        // A prop that had not come, or came blank, leaves Muse to be asked
        // again on the next connection.
        for name in [None, Some("  ".to_owned())] {
            worker.bot_names_asked.insert(muse.to_owned());
            worker.muse_name(generation, muse.to_owned(), name);
            assert!(!worker.bot_names_asked.contains(muse));
            assert!(needs_bot_name(&worker.archive.chat(muse).unwrap().unwrap()));
        }

        worker.muse_name(generation, muse.to_owned(), Some(" Muse ".to_owned()));
        assert_eq!(worker.archive.chat(muse).unwrap().unwrap().name, "Muse");

        worker.bot_names(
            generation,
            vec![(muse.to_owned(), "Profile".to_owned())],
            false,
        );
        worker.bot_names_asked.insert(muse.to_owned());
        worker.muse_name(generation, muse.to_owned(), Some("Muse".to_owned()));
        assert_eq!(worker.archive.chat(muse).unwrap().unwrap().name, "Profile");
        assert!(
            worker.bot_names_asked.contains(muse),
            "a named chat is not asked again"
        );
    }

    /// Only a bot profile with a name keeps Muse's A/B prop name out: a
    /// missing or blank one, which `bot_names` would drop, does not.
    #[test]
    fn a_blank_profile_name_is_no_name() {
        let muse = "1807055946647697@bot";
        let named = |name: &str| vec![(muse.to_owned(), name.to_owned())];
        assert!(has_name(&named("Muse"), muse));
        assert!(!has_name(&named("  "), muse));
        assert!(!has_name(&named(""), muse));
        assert!(!has_name(&[], muse));
        assert!(!has_name(
            &[("867051314767696@bot".to_owned(), "Meta AI".to_owned())],
            muse
        ));
    }
}
