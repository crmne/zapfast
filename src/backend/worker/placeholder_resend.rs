use super::*;

pub(super) const WAITING_FOR_PHONE: &str = "Waiting for this message. Open WhatsApp on your phone";

const RESEND_WINDOW: i64 = 14 * 24 * 60 * 60;

const RESEND_LIMIT: usize = 50;

impl Worker {
    pub(super) fn resend_waiting_placeholders(&mut self) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let since = crate::util::now() - RESEND_WINDOW;
        let waiting =
            match self
                .archive
                .waiting_placeholders(WAITING_FOR_PHONE, since, RESEND_LIMIT)
            {
                Ok(rows) => rows,
                Err(error) => {
                    log::warn!("could not read messages waiting for the phone: {error}");
                    return;
                }
            };
        let infos: Vec<Arc<MessageInfo>> = waiting
            .iter()
            .filter_map(|row| self.waiting_info(row))
            .map(Arc::new)
            .collect();
        if infos.is_empty() {
            return;
        }
        log::info!(
            "asking the phone again for {} waiting messages",
            infos.len()
        );
        tokio::spawn(async move {
            for info in infos {
                match client.retry_pdo_placeholder_resend_request(&info).await {
                    Ok(_) => {}
                    Err(whatsapp_rust::PdoError::Client(error)) => {
                        log::debug!("stopped asking the phone for waiting messages: {error}");
                        break;
                    }
                    Err(error) => {
                        log::debug!("could not ask the phone for a waiting message: {error}");
                    }
                }
            }
        });
    }

    fn waiting_info(&self, row: &crate::archive::WaitingPlaceholder) -> Option<MessageInfo> {
        let chat = Self::jid_of(row.list.as_deref().unwrap_or(&row.chat))?;
        let is_group = chat.is_group() || chat.is_broadcast_list();
        let sender = if row.from_me {
            Self::jid_of(&self.me())?
        } else {
            Self::jid_of(&row.sender)?
        };
        let sender_alt = if row.from_me {
            None
        } else {
            self.alt_jid(&sender)
        };
        let recipient_alt = if row.from_me && !is_group {
            self.alt_jid(&chat)
        } else {
            None
        };
        Some(MessageInfo {
            id: row.id.as_str().into(),
            source: MessageSource {
                chat,
                sender,
                is_from_me: row.from_me,
                is_group,
                sender_alt,
                recipient_alt,
                ..Default::default()
            },
            timestamp: whatsapp_rust::wacore::time::from_secs(row.timestamp)?,
            ..Default::default()
        })
    }
}
