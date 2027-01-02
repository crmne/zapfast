//! Poll transport and decryption belong to whatsapp-rust; this module archives results.

use super::*;
use crate::archive::PollVote;
use crate::model::{PollDraft, PollState};
use whatsapp_rust::features::PollVoteCiphertext;

/// Every top-level field that carries a `PollCreationMessage`.
///
/// WhatsApp moves a poll into a newer slot when it uses an extended setting:
/// `poll_type` quizzes use V5, and end time, hidden voter names and added
/// options use V6. Checking only the older slots makes those polls look
/// unsupported. The pinned whatsapp-rust treats all of them as polls too.
pub(super) fn definition(message: &wa::Message) -> Option<&wa::message::PollCreationMessage> {
    message
        .poll_creation_message
        .as_option()
        .or(message.poll_creation_message_v2.as_option())
        .or(message.poll_creation_message_v3.as_option())
        .or(message.poll_creation_message_v5.as_option())
        .or(message.poll_creation_message_v6.as_option())
}

impl Worker {
    /// Reclassify polls archived as unsupported before V4, V5 and V6 were read.
    /// Raw protobufs are kept, so no phone history is needed.
    pub(super) fn backfill_extended_polls(&mut self) {
        const KEY: &str = "extended_polls_2";
        if self.archive.meta(KEY).ok().flatten().as_deref() == Some("1") {
            return;
        }
        let result = (|| -> anyhow::Result<usize> {
            let mut updated = 0;
            // Scan every row with a raw protobuf, not just unsupported ones:
            // the general derived-content backfill may already have turned an
            // older V5/V6 poll into a poll without saving its definition.
            for (chat, id, raw) in self.archive.rows_with_raw()? {
                let Ok(message) = wa::Message::decode_from_slice(&raw) else {
                    continue;
                };
                let base = message.base_message();
                if definition(base).is_none() {
                    continue;
                }
                let Some(old) = self.archive.message(&chat, &id)? else {
                    continue;
                };
                if old.edited {
                    continue;
                }
                let mut reclassified = old;
                let was_unsupported = matches!(reclassified.content, Content::Unsupported { .. });
                if was_unsupported {
                    let Some(content @ Content::Poll { .. }) = classify(base) else {
                        continue;
                    };
                    reclassified.content = content.clone();
                    self.archive.set_derived(
                        &chat,
                        &id,
                        &content,
                        &self.mentions_of(&recorded_mention_ids(base)),
                        thumbnail_of(base).as_deref(),
                        forwarded_of(base),
                    )?;
                    updated += 1;
                }
                let creator = reclassified.sender.clone();
                self.remember_poll(&reclassified, &message, &creator, None);
            }
            self.archive.set_meta(KEY, "1")?;
            Ok(updated)
        })();
        match result {
            Ok(updated) if updated > 0 => {
                log::info!("reclassified {updated} archived extended polls");
                self.emit_chats();
            }
            Err(_) => log::warn!("could not reclassify extended polls; will retry at next startup"),
            _ => {}
        }
    }
}

fn secret(message: &wa::Message) -> Option<&[u8]> {
    let base = message.base_message();
    message
        .message_context_info
        .as_option()
        .or(base.message_context_info.as_option())
        .and_then(|context| context.message_secret.as_deref())
        .or_else(|| definition(base)?.enc_key.as_deref())
        .filter(|secret| secret.len() == 32)
}

pub(super) fn choices_for(options: &[String], hashes: &[Vec<u8>]) -> Option<Vec<usize>> {
    let mut choices = Vec::new();
    for hash in hashes {
        let index = options.iter().position(|option| {
            whatsapp_rust::wacore::poll::compute_option_hash(option).as_slice() == hash
        })?;
        if !choices.contains(&index) {
            choices.push(index);
        }
    }
    choices.sort_unstable();
    Some(choices)
}

/// Preserve the library-created poll for later reply quotes and lazy archive upgrades.
/// This body is never sent; Polls::create owns protocol construction and transmission.
fn creation_archive(content: &Content, secret: &[u8]) -> wa::Message {
    let Content::Poll {
        question,
        options,
        state,
    } = content
    else {
        unreachable!()
    };
    let poll = {
        let mut proto = wa::message::PollCreationMessage::default();
        proto.name = Some(question.clone());
        proto.options = options
            .iter()
            .map(|name| {
                let mut proto = wa::message::poll_creation_message::Option::default();
                proto.option_name = Some(name.clone());
                proto
            })
            .collect();
        proto.selectable_options_count = Some(state.selectable as u32);
        proto.poll_content_type = Some(wa::message::PollContentType::TEXT);
        proto
    };
    let mut message = {
        let mut proto = wa::Message::default();
        proto.message_context_info = MessageField::some({
            let mut proto = wa::MessageContextInfo::default();
            proto.message_secret = Some(secret.into());
            proto
        });
        proto
    };
    if state.selectable == 1 {
        message.poll_creation_message_v3 = MessageField::some(poll);
    } else {
        message.poll_creation_message = MessageField::some(poll);
    }
    message
}

impl Worker {
    /// Asks the phone for a poll's votes, unless they should all be here: a
    /// poll that arrived live has had each vote as it came. A vote that could
    /// not be stored then is still missing, so the reader can ask `again`.
    pub(super) fn refresh_poll(&mut self, chat: ChatId, id: String, again: bool) {
        if !again && self.archive.has_poll_history(&chat, &id).unwrap_or(false) {
            // One the reader asked for is left to its answer.
            if !self.poll_history.state(&chat, &id).0 {
                self.poll_history.finish(&chat, &id);
            }
        } else {
            self.poll_history.request(&chat, &id, again, Instant::now());
        }
        self.emit_message(&chat, &id);
        self.pump_poll_history();
    }

    pub(super) fn pump_poll_history(&mut self) {
        let now = Instant::now();
        let retry = self.prefetch.on;
        if let Some(((chat, id), asked)) = self.poll_history.expire(now, retry) {
            log::info!("poll recovery: phone history timed out; retry={retry}, asked={asked}");
            self.emit_message(&chat, &id);
            if asked {
                self.no_poll_votes();
            }
        }
        if !self.status.is_connected() || !self.pending_older.is_empty() {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        let Some((chat, id)) = self.poll_history.next(now) else {
            return;
        };
        let prepared = (|| {
            let jid = Self::jid_of(&chat)?;
            let row = self.archive.message(&chat, &id).ok()??;
            if !matches!(row.content, Content::Poll { .. }) {
                return None;
            }
            let anchor = self.archive.poll_history_anchor(&row).ok()?;
            Some((jid, anchor))
        })();
        let Some((jid, (anchor, from_me, timestamp))) = prepared else {
            self.poll_history.finish(&chat, &id);
            self.emit_message(&chat, &id);
            return;
        };
        // One that waited after a failure is on its way again.
        self.emit_message(&chat, &id);
        log::info!(
            "poll recovery: requesting phone history; anchor_present={}",
            !anchor.is_empty()
        );
        let commands = self.commands.clone();
        tokio::spawn(async move {
            if client
                .fetch_message_history(
                    &jid,
                    &anchor,
                    from_me,
                    // The misleadingly named oldestMsgTimestampMs wire field
                    // takes Unix seconds, as does the archive.
                    // https://github.com/tulir/whatsmeow/commit/54650307d891f89ab346a57953d316106caee371
                    timestamp,
                    PHONE_BATCH,
                )
                .await
                .is_err()
            {
                log::info!("poll recovery: phone history request failed");
                let _ = commands.send(Command::PollHistoryFailed {
                    chat,
                    message: id,
                    requested: now,
                });
            } else {
                log::info!("poll recovery: phone history request sent");
            }
        });
    }

    /// Tells the reader that the votes they asked for did not come.
    pub(super) fn no_poll_votes(&self) {
        self.emit(Event::Error(
            crate::i18n::gettext(
                self.locale,
                "Your phone did not send this poll's votes. Open WhatsApp on it and try again",
            )
            .into_owned(),
        ));
    }

    pub(super) fn history_poll_votes(&self, row: &Message, updates: &[wa::PollUpdate]) -> bool {
        let Content::Poll { options, state, .. } = &row.content else {
            return false;
        };
        let mut accepted = 0;
        for update in updates {
            let Some(key) = update.poll_update_message_key.as_option() else {
                continue;
            };
            let Some(value) = update.vote.as_option() else {
                continue;
            };
            let Some(choices) = choices_for(options, &value.selected_options) else {
                continue;
            };
            if state.selectable > 0 && choices.len() > state.selectable {
                continue;
            }
            let from_me = key.from_me.unwrap_or(false);
            let sender = if from_me {
                self.me()
            } else {
                let Some(sender) = key
                    .participant
                    .as_deref()
                    .filter(|sender| !sender.is_empty())
                    .or_else(|| {
                        (ChatKind::from_id(&row.chat) == ChatKind::Direct)
                            .then_some(row.chat.as_str())
                    })
                else {
                    continue;
                };
                sender.into()
            };
            let Some(update_id) = key.id.clone() else {
                continue;
            };
            let vote = PollVote {
                chat: row.chat.clone(),
                poll: row.id.clone(),
                voter: self.canonical_str(&sender),
                sender,
                update_id,
                at: update
                    .sender_timestamp_ms
                    .or(update.server_timestamp_ms)
                    .unwrap_or_default(),
                from_me,
                choices: Some(choices),
                encrypted: None,
            };
            if let Err(error) = self.archive.save_poll_vote(&vote) {
                log::warn!("could not store historical poll votes: {error}");
            } else {
                accepted += 1;
            }
        }
        log::info!(
            "poll recovery: phone snapshot contained {} votes; {accepted} usable",
            updates.len()
        );
        // Receiving the question again does not prove the phone sent its votes.
        // Empty or unusable snapshots must not end automatic recovery.
        !updates.is_empty() && accepted == updates.len()
    }

    pub(super) fn remember_poll(
        &self,
        row: &Message,
        message: &wa::Message,
        creator: &str,
        history_secret: Option<&[u8]>,
    ) {
        if !matches!(row.content, Content::Poll { .. }) {
            return;
        }
        if let Some(secret) = history_secret
            .filter(|secret| secret.len() == 32)
            .or_else(|| secret(message))
            && let Err(error) = self.archive.save_poll(&row.chat, &row.id, creator, secret)
        {
            log::warn!("could not save a poll definition: {error}");
        }
    }

    pub(super) fn polish_poll(&self, row: &mut Message) {
        if !matches!(row.content, Content::Poll { .. }) {
            return;
        }
        // Older archives already retain the creation protobuf. Upgrade lazily,
        // without resetting the session or scanning all message bodies at startup.
        let raw = self
            .archive
            .raw(&row.chat, &row.id)
            .ok()
            .flatten()
            .and_then(|raw| wa::Message::decode_from_slice(&raw).ok());
        if let Some(raw) = &raw {
            self.remember_poll(row, raw, &row.sender, None);
        }
        let Content::Poll { options, state, .. } = &mut row.content else {
            return;
        };
        let definition = raw.as_ref().and_then(|raw| definition(raw.base_message()));
        if let Some(poll) = definition {
            state.selectable = poll.selectable_options_count.unwrap_or(0) as usize;
            state.hide_voter_names = poll.hide_participant_name.unwrap_or(false);
        }
        state.selectable = if state.selectable == 0 {
            options.len()
        } else {
            state.selectable.min(options.len())
        };
        state.can_vote = self
            .archive
            .poll_key(&row.chat, &row.id)
            .ok()
            .flatten()
            .is_some();
        state.history_complete = self
            .archive
            .has_poll_history(&row.chat, &row.id)
            .unwrap_or(false);
        let (pending, tried, waiting) = self.poll_history.state(&row.chat, &row.id);
        // One that waits after a failure is not on its way: the reader can ask.
        state.refreshing = pending && !waiting;
        state.refresh_failed = waiting && !state.history_complete;
        state.refresh_needed = !tried && !state.history_complete;
        state.counts = vec![0; options.len()];
        state.selected.clear();
        state.voters = 0;
        state.votes.clear();
        let mut latest = HashMap::new();
        for vote in self
            .archive
            .poll_votes(&row.chat, &row.id)
            .unwrap_or_default()
        {
            let voter = if vote.from_me {
                self.me()
            } else {
                self.canonical_str(&vote.voter)
            };
            latest.insert(voter, vote);
        }
        for (voter, vote) in latest {
            let Some(choices) = vote.choices else {
                continue;
            };
            if vote.from_me || self.is_me(&vote.voter) {
                state.selected = choices.clone();
            }
            if !choices.is_empty() {
                state.voters += 1;
                if !state.hide_voter_names {
                    state.votes.push(crate::model::PollVoter {
                        name: if vote.from_me || self.is_me(&vote.voter) {
                            "You".into()
                        } else {
                            self.name_for(&voter).unwrap_or_else(|| {
                                crate::util::phone(voter.split('@').next().unwrap_or(&voter))
                            })
                        },
                        id: voter,
                        from_me: vote.from_me || self.is_me(&vote.voter),
                        timestamp: vote.at / 1000,
                        choices: choices.clone(),
                    });
                }
            }
            for index in choices {
                if let Some(count) = state.counts.get_mut(index) {
                    *count += 1;
                }
            }
        }
        state
            .votes
            .sort_by(|a, b| b.timestamp.cmp(&a.timestamp).then_with(|| a.id.cmp(&b.id)));
    }

    pub(super) fn create_poll(&mut self, chat: ChatId, draft: PollDraft) {
        let locale = self.locale;
        let error = if !self.status.is_connected() {
            Some(crate::i18n::gettext(locale, "Not connected to WhatsApp").into_owned())
        } else if ChatKind::from_id(&chat) == ChatKind::Broadcast
            || self
                .archive
                .chat(&chat)
                .ok()
                .flatten()
                .is_some_and(|chat| chat.read_only)
        {
            Some(crate::i18n::gettext(locale, "Polls cannot be sent to this chat.").into_owned())
        } else if self.ephemeral_expiration(&chat).is_some() {
            Some(
                crate::i18n::gettext(
                    locale,
                    "Poll creation in disappearing-message chats is not supported yet.",
                )
                .into_owned(),
            )
        } else {
            None
        };
        let draft = draft.validated();
        if let Some(error) = error.or_else(|| draft.as_ref().err().map(|error| error.to_string())) {
            self.emit(Event::PollCreated {
                chat,
                error: Some(error),
            });
            return;
        }
        let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(&chat)) else {
            self.emit(Event::PollCreated {
                chat,
                error: Some(
                    crate::i18n::gettext(self.locale, "Not connected to WhatsApp").into_owned(),
                ),
            });
            return;
        };
        let draft = draft.unwrap();
        let commands = self.commands.clone();
        let locale = self.locale;
        tokio::spawn(async move {
            let result = async {
                let recipients = if jid.is_group() {
                    client
                        .groups()
                        .routing_info(&jid)
                        .await
                        .map_err(|_| {
                            crate::i18n::gettext(locale, "Could not load the group recipients")
                                .into_owned()
                        })?
                        .participants
                        .iter()
                        .map(Jid::to_non_ad_string)
                        .collect()
                } else {
                    Vec::new()
                };
                let creator = client
                    .pn()
                    .ok_or_else(|| {
                        crate::i18n::gettext(locale, "Not connected to WhatsApp").into_owned()
                    })?
                    .to_non_ad_string();
                let created = client
                    .polls()
                    .create(
                        jid,
                        &draft.question,
                        &draft.options,
                        draft.selectable() as u32,
                    )
                    .await
                    .map_err(|_| {
                        crate::i18n::gettext(locale, "Could not send the poll. Please try again.")
                            .into_owned()
                    })?;
                Ok(super::super::CreatedPoll {
                    id: created.send_result().message_id.to_string(),
                    secret: created.secret().as_bytes().to_vec(),
                    creator,
                    recipients,
                })
            }
            .await;
            let _ = commands.send(Command::PollCreated {
                chat,
                draft,
                result,
            });
        });
    }

    pub(super) fn poll_created(
        &mut self,
        chat: ChatId,
        draft: PollDraft,
        result: Result<super::super::CreatedPoll, String>,
    ) {
        let created = match result {
            Ok(created) => created,
            Err(error) => {
                self.emit(Event::PollCreated {
                    chat,
                    error: Some(error),
                });
                return;
            }
        };
        if !self.is_me(&created.creator) {
            self.emit(Event::PollCreated {
                chat,
                error: Some(
                    crate::i18n::gettext(
                        self.locale,
                        "The account changed while the poll was being sent.",
                    )
                    .into_owned(),
                ),
            });
            return;
        }
        let selectable = draft.selectable();
        let row = Message {
            id: created.id.clone(),
            chat: chat.clone(),
            sender: self.me(),
            sender_name: None,
            from_me: true,
            timestamp: crate::util::now(),
            content: Content::Poll {
                question: draft.question,
                options: draft.options,
                state: PollState {
                    selectable,
                    ..Default::default()
                },
            },
            status: Delivery::Sent,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            history_order: None,
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        };
        if let Err(error) =
            self.archive
                .save_poll(&chat, &row.id, &created.creator, &created.secret)
        {
            log::warn!("could not archive a sent poll definition: {error}");
            self.emit(Event::PollCreated {
                chat,
                error: Some(
                    crate::i18n::gettext(
                        self.locale,
                        "The poll was sent, but its voting key could not be saved.",
                    )
                    .into_owned(),
                ),
            });
            return;
        }
        let raw = creation_archive(&row.content, &created.secret).encode_to_vec();
        let _ = self.archive.mark_poll_history(&chat, &row.id);
        self.poll_history.finish(&chat, &row.id);
        self.store_message(row, Some(raw), None);
        if ChatKind::from_id(&chat) == ChatKind::Group {
            self.save_group_recipients(&chat, &created.id, &created.recipients);
        }
        self.emit(Event::PollCreated { chat, error: None });
        self.pump_poll_votes();
    }

    pub(super) fn vote_poll(&mut self, chat: ChatId, id: String, mut choices: Vec<usize>) {
        let request = (chat.clone(), id.clone());
        if self.poll_sending.contains(&request) {
            return;
        }
        let prepared = (|| {
            if !self.status.is_connected() {
                return None;
            }
            let client = self.client.clone()?;
            let jid = Self::jid_of(&chat)?;
            let mut row = self.archive.message(&chat, &id).ok()??;
            self.polish_poll(&mut row);
            let Content::Poll { options, state, .. } = row.content else {
                return None;
            };
            choices.sort_unstable();
            choices.dedup();
            if choices.len() > state.selectable
                || choices.iter().any(|&index| index >= options.len())
            {
                return None;
            }
            let (creator, secret) = self.archive.poll_key(&chat, &id).ok()??;
            let creator = Self::jid_of(&creator)?;
            let names: Vec<_> = choices
                .iter()
                .map(|&index| options[index].clone())
                .collect();
            Some((client, jid, creator, secret, names))
        })();
        let Some((client, jid, creator, secret, names)) = prepared else {
            self.emit(Event::PollVoted {
                chat,
                message: id,
                error: Some(
                    crate::i18n::gettext(
                        self.locale,
                        "This poll is not ready for voting. Reconnect and try again.",
                    )
                    .into_owned(),
                ),
            });
            return;
        };
        self.poll_sending.insert(request);
        let commands = self.commands.clone();
        let locale = self.locale;
        tokio::spawn(async move {
            let at = jiff::Timestamp::now().as_millisecond();
            let result = client
                .polls()
                .vote_raw(jid, &id, &creator, &secret, &names)
                .await
                .map(|sent| sent.message_id.into_string())
                .map_err(|_| {
                    crate::i18n::gettext(locale, "Could not send your vote. Please try again.")
                        .into_owned()
                });
            let _ = commands.send(Command::PollVoted {
                chat,
                message: id,
                choices,
                at,
                result,
            });
        });
    }

    pub(super) fn poll_voted(
        &mut self,
        chat: ChatId,
        id: String,
        choices: Vec<usize>,
        at: i64,
        result: Result<String, String>,
    ) {
        if !self.poll_sending.remove(&(chat.clone(), id.clone())) {
            return;
        }
        if !self
            .archive
            .message(&chat, &id)
            .ok()
            .flatten()
            .is_some_and(|message| matches!(message.content, Content::Poll { .. }))
        {
            self.emit(Event::PollVoted {
                chat,
                message: id,
                error: None,
            });
            return;
        }
        let error = match result {
            Ok(update_id) => {
                let vote = PollVote {
                    chat: chat.clone(),
                    poll: id.clone(),
                    voter: self.me(),
                    sender: self.me(),
                    update_id,
                    at,
                    from_me: true,
                    choices: Some(choices),
                    encrypted: None,
                };
                match self.archive.save_poll_vote(&vote) {
                    Ok(_) => {
                        self.emit_message(&chat, &id);
                        None
                    }
                    Err(_) => Some(
                        crate::i18n::gettext(
                            self.locale,
                            "Your vote was sent, but could not be saved locally.",
                        )
                        .into_owned(),
                    ),
                }
            }
            Err(error) => Some(error),
        };
        self.emit(Event::PollVoted {
            chat,
            message: id,
            error,
        });
    }

    pub(super) fn ingest_poll_vote(
        &mut self,
        chat: &str,
        update_id: &str,
        sender: &str,
        from_me: bool,
        timestamp: i64,
        update: &wa::message::PollUpdateMessage,
    ) {
        let Some(poll) = update
            .poll_creation_message_key
            .as_option()
            .and_then(|key| key.id.clone())
        else {
            return;
        };
        let vote = PollVote {
            chat: chat.into(),
            poll,
            voter: if from_me {
                self.me()
            } else {
                self.canonical_str(sender)
            },
            sender: sender.into(),
            update_id: update_id.into(),
            at: update
                .sender_timestamp_ms
                .unwrap_or(timestamp.saturating_mul(1000)),
            from_me,
            choices: None,
            encrypted: Some(update.encode_to_vec()),
        };
        if let Err(error) = self.archive.save_poll_vote(&vote) {
            log::warn!("could not store a poll vote: {error}");
        }
        self.pump_poll_votes();
    }

    pub(super) fn pump_poll_votes(&mut self) {
        let Some(client) = self.client.clone() else {
            return;
        };
        if self.poll_decrypting >= 8 {
            return;
        }
        for vote in self
            .archive
            .pending_poll_votes(8 - self.poll_decrypting)
            .unwrap_or_default()
        {
            if self.archive.attempt_poll_vote(&vote).is_err() {
                continue;
            }
            let prepared = (|| {
                let row = self.archive.message(&vote.chat, &vote.poll).ok()??;
                let Content::Poll { options, state, .. } = row.content else {
                    return None;
                };
                let (creator, secret) = self.archive.poll_key(&vote.chat, &vote.poll).ok()??;
                let creator = Self::jid_of(&creator)?;
                let voter = Self::jid_of(&vote.sender)?;
                let update =
                    wa::message::PollUpdateMessage::decode_from_slice(vote.encrypted.as_deref()?)
                        .ok()?;
                Some((options, state.selectable, creator, secret, voter, update))
            })();
            let Some((options, selectable, creator, secret, voter, update)) = prepared else {
                continue;
            };
            let client = client.clone();
            let commands = self.commands.clone();
            self.poll_decrypting += 1;
            tokio::spawn(async move {
                let choices = if let Some(value) = update.vote.as_option() {
                    let ciphertext = PollVoteCiphertext {
                        enc_payload: value.enc_payload.as_deref().unwrap_or_default(),
                        enc_iv: value.enc_iv.as_deref().unwrap_or_default(),
                    };
                    client
                        .polls()
                        .decrypt_vote_raw(ciphertext, &secret, &vote.poll, &creator, &voter)
                        .await
                        .ok()
                        .and_then(|hashes| choices_for(&options, &hashes))
                        .filter(|choices| {
                            choices.len()
                                <= if selectable == 0 {
                                    options.len()
                                } else {
                                    selectable
                                }
                        })
                } else {
                    None
                };
                let _ = commands.send(Command::PollDecoded { vote, choices });
            });
        }
    }

    pub(super) fn poll_decoded(&mut self, vote: PollVote, choices: Option<Vec<usize>>) {
        self.poll_decrypting = self.poll_decrypting.saturating_sub(1);
        if let Some(choices) = choices {
            if self
                .archive
                .finish_poll_vote(&vote, &choices)
                .unwrap_or(false)
            {
                self.emit_message(&vote.chat, &vote.poll);
            }
        } else {
            log::debug!("a poll vote could not be decrypted");
        }
        self.pump_poll_votes();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn content() -> Content {
        Content::Poll {
            question: "Lunch? 🍕".into(),
            options: vec!["Pizza".into(), "Pasta".into()],
            state: PollState {
                selectable: 1,
                ..Default::default()
            },
        }
    }

    fn incoming_poll_info() -> MessageInfo {
        MessageInfo {
            id: "live-poll".into(),
            source: MessageSource {
                chat: "200@s.whatsapp.net".parse().unwrap(),
                sender: "200@s.whatsapp.net".parse().unwrap(),
                ..Default::default()
            },
            timestamp: whatsapp_rust::wacore::time::from_secs(100).unwrap(),
            ..Default::default()
        }
    }

    #[test]
    fn live_empty_polls_do_not_request_history_after_unrelated_messages_or_restart() {
        for from_me in [false, true] {
            let (mut worker, events, _commands, _wa) = super::super::receipt_tests::worker();
            let mut info = incoming_poll_info();
            info.source.is_from_me = from_me;
            let chat = info.source.chat.to_non_ad_string();
            let raw = Arc::new(creation_archive(&content(), &[7; 32]));
            worker.ingest(&raw, &info);
            // The first UI event already knows that zero is the valid baseline.
            assert!(events.try_iter().any(|event| matches!(event,
                Event::Messages { messages, .. } if messages.iter().any(|row|
                    matches!(&row.content, Content::Poll { state, .. }
                        if state.history_complete && !state.refresh_needed && state.voters == 0))
            )));
            let mut other = info.clone();
            other.id = "next-message".into();
            worker.ingest(
                &Arc::new({
                    let mut proto = wa::Message::default();
                    proto.conversation = Some("Hello".into());
                    proto
                }),
                &other,
            );
            worker.poll_history = Default::default();
            let mut row = worker.archive.message(&chat, "live-poll").unwrap().unwrap();
            worker.polish_poll(&mut row);
            let Content::Poll { state, .. } = row.content else {
                panic!("poll")
            };
            assert!(state.history_complete);
            assert_eq!(state.counts, vec![0, 0]);
            assert!(!state.refresh_needed && !state.refreshing && !state.refresh_failed);
            // Even a stale UI request must not start a recovery loop.
            worker.refresh_poll(chat, "live-poll".into(), false);
            assert!(worker.poll_history.next(Instant::now()).is_none());
        }
    }

    #[test]
    fn unarchived_live_polls_leave_no_baseline_behind() {
        let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
        let info = incoming_poll_info();
        let chat = info.source.chat.to_non_ad_string();
        // A removed chat drops the creation without archiving it.
        worker
            .archive
            .remove_chat_through(&chat, 100, false)
            .unwrap();
        worker.ingest(&Arc::new(creation_archive(&content(), &[7; 32])), &info);
        assert!(
            worker
                .archive
                .message(&chat, "live-poll")
                .unwrap()
                .is_none()
        );
        assert!(!worker.archive.has_poll_history(&chat, "live-poll").unwrap());
    }

    #[test]
    fn offline_recovered_and_replayed_polls_still_need_the_phone_snapshot() {
        for source in ["offline", "pdo", "archived"] {
            let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
            let mut info = incoming_poll_info();
            let chat = info.source.chat.to_non_ad_string();
            let raw = Arc::new(creation_archive(&content(), &[7; 32]));
            match source {
                "offline" => info.is_offline = true,
                "pdo" => info.unavailable_request_id = Some("recovery".into()),
                "archived" => {
                    let mut row = crate::archive::tests::message(&chat, "live-poll", 100, false);
                    row.content = content();
                    worker.store_message(row, Some(raw.encode_to_vec()), None);
                }
                _ => unreachable!(),
            }
            worker.ingest(&raw, &info);
            let mut row = worker.archive.message(&chat, "live-poll").unwrap().unwrap();
            worker.polish_poll(&mut row);
            let Content::Poll { state, .. } = row.content else {
                panic!("poll")
            };
            assert!(!state.history_complete, "{source}");
            assert!(state.refresh_needed, "{source}");
            worker.refresh_poll(chat, "live-poll".into(), false);
            assert!(
                worker.poll_history.next(Instant::now()).is_some(),
                "{source}"
            );
        }
    }

    #[test]
    fn empty_or_unusable_phone_snapshots_do_not_stop_automatic_recovery() {
        let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
        let chat = "123@g.us";
        let mut row = crate::archive::tests::message(chat, "poll", 1_789_551_600, false);
        row.sender = "100@s.whatsapp.net".into();
        row.content = content();
        let raw = creation_archive(&row.content, &[7; 32]);
        worker.store_message(row.clone(), Some(raw.encode_to_vec()), None);
        worker.refresh_poll(chat.into(), row.id.clone(), false);
        let now = Instant::now();
        assert!(worker.poll_history.next(now).is_some());

        for updates in [
            Vec::new(),
            vec![{
                let mut proto = wa::PollUpdate::default();
                proto.poll_update_message_key = MessageField::some({
                    let mut proto = wa::MessageKey::default();
                    proto.id = Some("unmatched-vote".into());
                    proto.participant = Some("200@s.whatsapp.net".into());
                    proto
                });
                proto.vote = MessageField::some({
                    let mut proto = wa::message::PollVoteMessage::default();
                    proto.selected_options = vec![vec![0; 32]];
                    proto
                });
                proto
            }],
        ] {
            worker.apply_history(
                ParsedHistory {
                    chats: vec![parse_conversation({
                        let mut proto = wa::Conversation::default();
                        proto.id = chat.into();
                        proto.messages = vec![{
                            let mut proto = wa::HistorySyncMsg::default();
                            proto.message = MessageField::some({
                                let mut proto = wa::WebMessageInfo::default();
                                proto.key = MessageField::some({
                                    let mut proto = wa::MessageKey::default();
                                    proto.id = Some(row.id.clone());
                                    proto.remote_jid = Some(chat.into());
                                    proto.participant = Some(row.sender.clone());
                                    proto.from_me = Some(false);
                                    proto
                                });
                                proto.message = MessageField::some(raw.clone());
                                proto.message_timestamp = Some(row.timestamp as u64);
                                proto.poll_updates = updates;
                                proto
                            });
                            proto
                        }];
                        proto
                    })],
                    push_names: Vec::new(),
                    lids: Vec::new(),
                    stickers: Vec::new(),
                },
                false,
            );
            worker.polish_poll(&mut row);
            let Content::Poll { state, .. } = &row.content else {
                panic!("poll")
            };
            assert!(!state.history_complete);
            assert!(state.refreshing);
        }
        assert!(
            worker
                .poll_history
                .expire(now + Duration::from_secs(30), true)
                .is_some()
        );
        assert!(
            worker
                .poll_history
                .next(now + Duration::from_secs(59))
                .is_none()
        );
        assert!(
            worker
                .poll_history
                .next(now + Duration::from_secs(60))
                .is_some()
        );
    }

    #[test]
    fn old_polls_recover_all_eleven_phone_votes_without_overwriting_a_newer_own_vote() {
        let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
        let chat = "123@g.us";
        let mut row = crate::archive::tests::message(chat, "poll", 100, false);
        row.sender = "100@s.whatsapp.net".into();
        row.content = content();
        let raw = creation_archive(&row.content, &[7; 32]);
        worker.store_message(row.clone(), Some(raw.encode_to_vec()), None);
        worker
            .archive
            .save_poll_vote(&PollVote {
                chat: chat.into(),
                poll: "poll".into(),
                voter: worker.me(),
                sender: worker.me(),
                update_id: "own-new".into(),
                at: 2000,
                from_me: true,
                choices: Some(vec![1]),
                encrypted: None,
            })
            .unwrap();
        worker.polish_poll(&mut row);
        let Content::Poll { state, .. } = &row.content else {
            panic!("poll")
        };
        assert_eq!(state.counts, vec![0, 1]);
        assert!(!state.history_complete);
        assert!(state.refresh_needed);
        worker.refresh_poll(chat.into(), "poll".into(), false);
        let updates = (0..11)
            .map(|index| {
                let mut proto = wa::PollUpdate::default();
                proto.poll_update_message_key = MessageField::some({
                    let mut proto = wa::MessageKey::default();
                    proto.id = Some(format!("history-{index}"));
                    proto.from_me = Some(index == 10);
                    proto.participant = Some(format!("{}@s.whatsapp.net", 200 + index));
                    proto
                });
                proto.vote = MessageField::some({
                    let mut proto = wa::message::PollVoteMessage::default();
                    proto.selected_options = vec![
                        whatsapp_rust::wacore::poll::compute_option_hash(if index < 8 {
                            "Pizza"
                        } else {
                            "Pasta"
                        })
                        .to_vec(),
                    ];
                    proto
                });
                proto.sender_timestamp_ms = Some(1500);
                proto
            })
            .collect();
        let parsed = parse_conversation({
            let mut proto = wa::Conversation::default();
            proto.id = chat.into();
            proto.messages = vec![{
                let mut proto = wa::HistorySyncMsg::default();
                proto.message = MessageField::some({
                    let mut proto = wa::WebMessageInfo::default();
                    proto.key = MessageField::some({
                        let mut proto = wa::MessageKey::default();
                        proto.id = Some("poll".into());
                        proto.remote_jid = Some(chat.into());
                        proto.participant = Some(row.sender.clone());
                        proto.from_me = Some(false);
                        proto
                    });
                    proto.message = MessageField::some(raw);
                    proto.message_timestamp = Some(100);
                    proto.poll_updates = updates;
                    proto
                });
                proto.msg_order_id = None;
                proto
            }];
            proto
        });
        worker.apply_history(
            ParsedHistory {
                chats: vec![parsed],
                push_names: Vec::new(),
                lids: Vec::new(),
                stickers: Vec::new(),
            },
            false,
        );
        worker.polish_poll(&mut row);
        let Content::Poll { state, .. } = row.content else {
            panic!("poll")
        };
        assert_eq!(state.counts, vec![8, 3]);
        assert_eq!(state.voters, 11);
        assert_eq!(state.selected, vec![1]);
        assert!(state.history_complete);
        assert!(!state.refreshing);
        assert!(!state.refresh_needed);
    }

    /// A poll seen live counts as complete. Votes that could not be stored as
    /// they came are missing all the same, so the reader can ask for them.
    #[test]
    fn the_reader_can_ask_for_the_votes_of_a_poll_that_looks_complete() {
        let (mut worker, events, _commands, _wa) = super::super::receipt_tests::worker();
        let chat = "123@g.us";
        let mut row = crate::archive::tests::message(chat, "poll", 100, false);
        row.content = content();
        let raw = creation_archive(&row.content, &[7; 32]);
        worker.store_message(row.clone(), Some(raw.encode_to_vec()), None);
        worker.archive.mark_poll_history(chat, "poll").unwrap();
        let refreshing = |worker: &Worker, row: &mut Message| {
            worker.polish_poll(row);
            matches!(&row.content, Content::Poll { state, .. } if state.refreshing)
        };

        worker.refresh_poll(chat.into(), "poll".into(), false);
        assert!(!refreshing(&worker, &mut row), "not on its own");
        worker.refresh_poll(chat.into(), "poll".into(), true);
        assert!(refreshing(&worker, &mut row));
        // Polls on screen ask again after a reconnect. This one is waiting.
        worker.refresh_poll(chat.into(), "poll".into(), false);
        assert!(refreshing(&worker, &mut row));

        // The phone never answers: the wait ends, and the reader hears of it.
        let sent = Instant::now();
        assert!(worker.poll_history.next(sent).is_some());
        events.try_iter().for_each(drop);
        worker.poll_history.backdate(Duration::from_secs(31));
        worker.pump_poll_history();
        assert!(!refreshing(&worker, &mut row));
        assert!(
            events
                .try_iter()
                .any(|event| matches!(event, Event::Error(error) if error.contains("votes")))
        );
    }

    #[test]
    fn creation_keys_and_exact_option_hashes_are_preserved() {
        let raw = creation_archive(&content(), &[7; 32]);
        assert_eq!(secret(&raw), Some([7; 32].as_slice()));
        assert!(raw.poll_creation_message_v3.is_set());
        assert_eq!(classify(&raw), Some(content()));
        let options = vec!["Pizza".into(), " Pizza ".into()];
        let hash = whatsapp_rust::wacore::poll::compute_option_hash(" Pizza ").to_vec();
        assert_eq!(choices_for(&options, &[hash]), Some(vec![1]));
        assert_eq!(choices_for(&options, &[]), Some(vec![]));
        assert_eq!(choices_for(&options, &[vec![0; 32]]), None);
    }

    #[tokio::test]
    async fn an_encrypted_vote_before_its_poll_is_decrypted_without_network_access() {
        let (mut worker, _events, mut commands, _wa) = super::super::receipt_tests::worker();
        let directory = tempfile::tempdir().unwrap();
        let session_path = directory.path().join("session.db");
        let bot = Bot::builder()
            .with_backend(
                whatsapp_rust::store::SqliteStore::open(session_path.to_str().unwrap())
                    .await
                    .unwrap(),
            )
            .build()
            .await
            .unwrap();
        // Building a client initializes the protocol store; never run/connect this bot.
        worker.client = Some(bot.client());
        let creator = "100@s.whatsapp.net";
        let voter = "200@s.whatsapp.net";
        let key = [7; 32];
        let hashes = vec![whatsapp_rust::wacore::poll::compute_option_hash("Pasta").to_vec()];
        let (payload, iv) = whatsapp_rust::wacore::poll::encrypt_poll_vote_with_secret(
            &hashes, &key, "poll", creator, voter,
        )
        .unwrap();
        let update = {
            let mut proto = wa::message::PollUpdateMessage::default();
            proto.poll_creation_message_key = MessageField::some({
                let mut proto = wa::MessageKey::default();
                proto.id = Some("poll".into());
                proto
            });
            proto.vote = MessageField::some({
                let mut proto = wa::message::PollEncValue::default();
                proto.enc_payload = Some(payload);
                proto.enc_iv = Some(iv.to_vec());
                proto
            });
            proto.sender_timestamp_ms = Some(20_000);
            proto
        };
        worker.ingest_poll_vote("chat", "vote", voter, false, 20, &update);
        assert_eq!(worker.poll_decrypting, 0);
        let mut row = crate::archive::tests::message("chat", "poll", 1, false);
        row.sender = creator.into();
        row.content = content();
        let raw = creation_archive(&row.content, &key);
        worker.remember_poll(&row, &raw, creator, None);
        worker.store_message(row.clone(), Some(raw.encode_to_vec()), None);
        worker.pump_poll_votes();
        assert_eq!(worker.poll_decrypting, 1);
        let result = tokio::time::timeout(Duration::from_secs(5), commands.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(result, Command::PollDecoded { .. }));
        worker.handle_command(result).await;
        worker.polish_poll(&mut row);
        let Content::Poll { state, .. } = row.content else {
            panic!("poll")
        };
        assert_eq!(state.counts, vec![0, 1]);
        assert_eq!(state.voters, 1);
        assert!(state.can_vote);
        assert_eq!(worker.poll_decrypting, 0);
    }

    #[test]
    fn privacy_id_re_votes_count_once_and_history_cannot_undo_them() {
        let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
        let mut row = crate::archive::tests::message("chat", "poll", 1, false);
        row.content = content();
        worker.archive.insert_message(&row, None).unwrap();
        for (voter, at, selected) in [
            ("200@lid", 10, vec![0]),
            ("300@s.whatsapp.net", 20, vec![1]),
        ] {
            worker
                .archive
                .save_poll_vote(&PollVote {
                    chat: "chat".into(),
                    poll: "poll".into(),
                    voter: voter.into(),
                    sender: voter.into(),
                    update_id: at.to_string(),
                    at,
                    from_me: false,
                    choices: Some(selected),
                    encrypted: None,
                })
                .unwrap();
        }
        worker.learn_lid("200", "300");
        let update = {
            let mut proto = wa::PollUpdate::default();
            proto.poll_update_message_key = MessageField::some({
                let mut proto = wa::MessageKey::default();
                proto.id = Some("5".into());
                proto.participant = Some("200@lid".into());
                proto
            });
            proto.vote = MessageField::some({
                let mut proto = wa::message::PollVoteMessage::default();
                proto.selected_options =
                    vec![whatsapp_rust::wacore::poll::compute_option_hash("Pizza").to_vec()];
                proto
            });
            proto.sender_timestamp_ms = Some(5);
            proto
        };
        worker.history_poll_votes(&row, &[update]);
        worker.polish_poll(&mut row);
        let Content::Poll { state, .. } = row.content else {
            panic!("poll")
        };
        assert_eq!(state.counts, vec![0, 1]);
        assert_eq!(state.voters, 1);
    }
    #[test]
    fn result_details_use_latest_decrypted_votes_and_do_not_persist_identities_in_content() {
        let (mut worker, _, _, _) = super::super::receipt_tests::worker();
        let chat = "123@g.us";
        let mut row = crate::archive::tests::message(chat, "poll", 100, false);
        row.content = content();
        worker.store_message(
            row.clone(),
            Some(creation_archive(&row.content, &[7; 32]).encode_to_vec()),
            None,
        );
        for (id, at, choices, from_me) in [
            ("member", 2_000, Some(vec![0]), false),
            ("member", 3_000, Some(vec![1]), false),
            ("withdrawn", 4_000, Some(vec![]), false),
            ("encrypted", 5_000, None, false),
            ("self", 6_000, Some(vec![0]), true),
        ] {
            worker
                .archive
                .save_poll_vote(&PollVote {
                    chat: chat.into(),
                    poll: row.id.clone(),
                    voter: if from_me {
                        worker.me()
                    } else {
                        format!("{id}@s.whatsapp.net")
                    },
                    sender: id.into(),
                    update_id: format!("update-{at}"),
                    at,
                    from_me,
                    choices,
                    encrypted: None,
                })
                .unwrap();
        }
        worker.polish_poll(&mut row);
        let Content::Poll { state, .. } = &row.content else {
            panic!("poll")
        };
        assert_eq!(state.counts, vec![1, 1]);
        assert_eq!(state.votes.len(), 2);
        assert_eq!(state.votes[0].name, "You");
        assert!(state.votes[0].from_me);
        assert_eq!(state.votes[0].timestamp, 6);
        assert_eq!(state.votes[1].choices, vec![1]);
        assert_eq!(state.votes[1].timestamp, 3);
        let json = serde_json::to_value(&row.content).unwrap();
        assert!(json["state"].get("votes").is_none());
        worker.polish_poll(&mut row);
        let Content::Poll { state, .. } = &row.content else {
            panic!("poll")
        };
        assert_eq!(state.votes.len(), 2, "refresh cannot duplicate details");
    }

    #[test]
    fn backfill_saves_definitions_for_polls_already_reclassified() {
        let (mut worker, _, _, _) = super::super::receipt_tests::worker();
        let chat = "123@g.us";
        let mut row = crate::archive::tests::message(chat, "reclassified", 100, false);
        row.content = content();
        let mut inner = wa::Message::default();
        inner.poll_creation_message_v6 = MessageField::some({
            let mut poll = wa::message::PollCreationMessage::default();
            poll.name = Some("Lunch?".into());
            poll.selectable_options_count = Some(1);
            poll
        });
        // The secret lives on the outer wrapper, as with ephemeral polls.
        // base_message unwraps ephemeral_message, so definition(base)
        // resolves; a V4 wrapper would not be unwrapped here.
        let mut wrapper = wa::message::FutureProofMessage::default();
        wrapper.message = MessageField::some(inner);
        let mut outer = wa::Message::default();
        outer.message_context_info = MessageField::some({
            let mut context = wa::MessageContextInfo::default();
            context.message_secret = Some(vec![9; 32]);
            context
        });
        outer.ephemeral_message = MessageField::some(wrapper);
        // Insert directly: store_message would polish the poll and save the
        // key before the backfill runs, making the assertion meaningless.
        worker
            .archive
            .insert_message(&row, Some(&outer.encode_to_vec()))
            .unwrap();
        assert!(
            worker
                .archive
                .poll_key(chat, "reclassified")
                .unwrap()
                .is_none()
        );

        worker.backfill_extended_polls();

        assert!(
            worker
                .archive
                .poll_key(chat, "reclassified")
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn hidden_name_poll_keeps_counts_but_not_voter_identities() {
        let (mut worker, _, _, _) = super::super::receipt_tests::worker();
        let chat = "123@g.us";
        let mut row = crate::archive::tests::message(chat, "hidden", 100, false);
        row.content = content();
        let mut raw = wa::Message::default();
        raw.poll_creation_message_v6 = MessageField::some({
            let mut poll = wa::message::PollCreationMessage::default();
            poll.name = Some("Lunch?".into());
            poll.hide_participant_name = Some(true);
            poll.selectable_options_count = Some(1);
            poll.options = vec![
                {
                    let mut option = wa::message::poll_creation_message::Option::default();
                    option.option_name = Some("Pizza".into());
                    option
                },
                {
                    let mut option = wa::message::poll_creation_message::Option::default();
                    option.option_name = Some("Pasta".into());
                    option
                },
            ];
            poll
        });
        worker.store_message(row.clone(), Some(raw.encode_to_vec()), None);
        worker
            .archive
            .save_poll_vote(&PollVote {
                chat: chat.into(),
                poll: row.id.clone(),
                voter: "200@s.whatsapp.net".into(),
                sender: "200".into(),
                update_id: "update".into(),
                at: 2_000,
                from_me: false,
                choices: Some(vec![0]),
                encrypted: None,
            })
            .unwrap();

        worker.polish_poll(&mut row);
        let Content::Poll { state, .. } = &row.content else {
            panic!("poll")
        };
        assert!(state.hide_voter_names);
        assert_eq!(state.counts, vec![1, 0]);
        assert_eq!(state.voters, 1);
        assert!(state.votes.is_empty(), "voter identity must not surface");
        let json = serde_json::to_value(&row.content).unwrap();
        assert!(json["state"].get("hide_voter_names").is_none());
    }

    #[test]
    fn definition_reads_every_poll_slot_including_extended_settings() {
        let mut poll = wa::message::PollCreationMessage::default();
        poll.name = Some("Where?".into());
        poll.hide_participant_name = Some(true);
        poll.end_time = Some(1_800_000_000_000);

        let mut slots = Vec::new();
        let mut message = wa::Message::default();
        message.poll_creation_message = MessageField::some(poll.clone());
        slots.push(message);
        let mut message = wa::Message::default();
        message.poll_creation_message_v2 = MessageField::some(poll.clone());
        slots.push(message);
        let mut message = wa::Message::default();
        message.poll_creation_message_v3 = MessageField::some(poll.clone());
        slots.push(message);
        let mut message = wa::Message::default();
        message.poll_creation_message_v5 = MessageField::some(poll.clone());
        slots.push(message);
        let mut message = wa::Message::default();
        message.poll_creation_message_v6 = MessageField::some(poll);
        slots.push(message);
        for message in &slots {
            let found = definition(message).expect("poll slot recognized");
            assert_eq!(found.name.as_deref(), Some("Where?"));
            assert_eq!(found.hide_participant_name, Some(true));
        }
        assert!(definition(&wa::Message::default()).is_none());
    }

    #[test]
    fn backfill_recovers_a_poll_archived_as_unsupported() {
        let (mut worker, _, _, _) = super::super::receipt_tests::worker();
        let chat = "123@g.us";
        let mut raw = wa::Message::default();
        raw.message_context_info = MessageField::some({
            let mut context = wa::MessageContextInfo::default();
            context.message_secret = Some(vec![7; 32]);
            context
        });
        raw.poll_creation_message_v6 = MessageField::some({
            let mut poll = wa::message::PollCreationMessage::default();
            poll.name = Some("Where?".into());
            poll.hide_participant_name = Some(true);
            poll.end_time = Some(1_800_000_000_000);
            poll.options = vec![{
                let mut option = wa::message::poll_creation_message::Option::default();
                option.option_name = Some("Here".into());
                option
            }];
            poll.selectable_options_count = Some(1);
            poll
        });
        let mut row = crate::archive::tests::message(chat, "v6-poll", 100, false);
        row.content = Content::Unsupported {
            what: "message".into(),
        };
        worker
            .archive
            .insert_message(&row, Some(&raw.encode_to_vec()))
            .unwrap();

        worker.backfill_extended_polls();

        let stored = worker.archive.message(chat, "v6-poll").unwrap().unwrap();
        assert!(matches!(stored.content, Content::Poll { .. }));
        assert!(worker.archive.poll_key(chat, "v6-poll").unwrap().is_some());
        assert_eq!(
            worker.archive.meta("extended_polls_2").unwrap().as_deref(),
            Some("1")
        );
        // A second run is a no-op, including for rows archived later.
        worker.backfill_extended_polls();
    }

    #[test]
    fn the_reader_need_not_wait_out_a_failed_request() {
        let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
        let chat = "123@g.us";
        let mut row = crate::archive::tests::message(chat, "poll", 100, false);
        row.content = content();
        let raw = creation_archive(&row.content, &[7; 32]);
        worker.store_message(row.clone(), Some(raw.encode_to_vec()), None);
        worker.refresh_poll(chat.into(), "poll".into(), false);
        let sent = Instant::now();
        assert!(worker.poll_history.next(sent).is_some());
        worker.poll_history.fail(chat, "poll", sent, sent);
        worker.polish_poll(&mut row);
        let Content::Poll { state, .. } = &row.content else {
            panic!("poll")
        };
        assert!(
            state.refresh_failed && !state.refreshing,
            "the results offer to ask"
        );

        worker.refresh_poll(chat.into(), "poll".into(), true);
        worker.polish_poll(&mut row);
        let Content::Poll { state, .. } = &row.content else {
            panic!("poll")
        };
        assert!(state.refreshing);
        assert!(worker.poll_history.next(Instant::now()).is_some());
    }

    #[test]
    fn a_request_the_reader_made_stops_even_when_older_history_is_fetched() {
        let (mut worker, events, _, _) = super::super::receipt_tests::worker();
        worker.prefetch.on = true;
        let info = incoming_poll_info();
        let chat = info.source.chat.to_non_ad_string();
        worker.ingest(&Arc::new(creation_archive(&content(), &[7; 32])), &info);
        worker.refresh_poll(chat.clone(), "live-poll".into(), true);
        assert!(worker.poll_history.next(Instant::now()).is_some());
        events.try_iter().for_each(drop);
        worker.poll_history.backdate(Duration::from_secs(31));
        worker.pump_poll_history();

        assert!(!worker.poll_history.state(&chat, "live-poll").0);
        assert!(
            events
                .try_iter()
                .any(|event| matches!(event, Event::Error(error) if error.contains("votes")))
        );
    }

    #[test]
    fn a_silent_phone_is_reported_only_to_a_reader_who_asked() {
        let (mut worker, events, _commands, _wa) = super::super::receipt_tests::worker();
        let chat = "123@g.us";
        let mut row = crate::archive::tests::message(chat, "poll", 100, false);
        row.content = content();
        let raw = creation_archive(&row.content, &[7; 32]);
        worker.store_message(row, Some(raw.encode_to_vec()), None);
        for again in [false, true] {
            worker.refresh_poll(chat.into(), "poll".into(), again);
            assert!(worker.poll_history.next(Instant::now()).is_some());
            events.try_iter().for_each(drop);
            worker.poll_history.backdate(Duration::from_secs(31));
            worker.pump_poll_history();
            assert_eq!(
                events
                    .try_iter()
                    .any(|event| matches!(event, Event::Error(_))),
                again
            );
        }
    }

    /// An option added since can make one vote unreadable. The others count,
    /// and the reader is not told that the phone kept quiet.
    #[test]
    fn an_answer_with_an_unusable_vote_still_ends_the_readers_wait() {
        let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
        let chat = "123@g.us";
        let mut row = crate::archive::tests::message(chat, "poll", 100, false);
        row.sender = "100@s.whatsapp.net".into();
        row.content = content();
        let raw = creation_archive(&row.content, &[7; 32]);
        worker.store_message(row.clone(), Some(raw.encode_to_vec()), None);
        worker.archive.mark_poll_history(chat, "poll").unwrap();
        worker.refresh_poll(chat.into(), "poll".into(), true);
        assert!(worker.poll_history.next(Instant::now()).is_some());

        let pizza = whatsapp_rust::wacore::poll::compute_option_hash("Pizza").to_vec();
        let updates = [pizza.clone(), pizza, vec![0; 32]]
            .into_iter()
            .enumerate()
            .map(|(index, hash)| {
                let mut key = wa::MessageKey::default();
                key.id = Some(format!("history-{index}"));
                key.participant = Some(format!("{}@s.whatsapp.net", 200 + index));
                let mut value = wa::message::PollVoteMessage::default();
                value.selected_options = vec![hash];
                let mut update = wa::PollUpdate::default();
                update.poll_update_message_key = MessageField::some(key);
                update.vote = MessageField::some(value);
                update.sender_timestamp_ms = Some(1500);
                update
            })
            .collect();
        let mut key = wa::MessageKey::default();
        key.id = Some("poll".into());
        key.remote_jid = Some(chat.into());
        key.participant = Some(row.sender.clone());
        key.from_me = Some(false);
        let mut info = wa::WebMessageInfo::default();
        info.key = MessageField::some(key);
        info.message = MessageField::some(raw);
        info.message_timestamp = Some(100);
        info.poll_updates = updates;
        let mut entry = wa::HistorySyncMsg::default();
        entry.message = MessageField::some(info);
        let mut conversation = wa::Conversation::default();
        conversation.id = chat.into();
        conversation.messages = vec![entry];
        worker.apply_history(
            ParsedHistory {
                chats: vec![parse_conversation(conversation)],
                push_names: Vec::new(),
                lids: Vec::new(),
                stickers: Vec::new(),
            },
            false,
        );
        worker.polish_poll(&mut row);
        let Content::Poll { state, .. } = &row.content else {
            panic!("poll")
        };
        assert_eq!(state.counts, vec![2, 0]);
        assert!(!state.refreshing, "the phone has answered");
    }
}
