//! Browser-like history for the mouse's back and forward buttons.

use crate::model::{ChatId, Page};

/// A place in the interface the back and forward buttons return to: the page
/// and the chat open on it. Overlays are not places; Escape closes those, and
/// the buttons stay inert while one is open. Chats belong to the account that
/// owns them, so the history is cleared when the window switches accounts.
#[derive(Clone, Debug, PartialEq)]
pub struct Location {
    /// The page the window shows.
    pub page: Page,
    /// The chat open on that page, if any.
    pub chat: Option<ChatId>,
}

/// The places visited in this window and where the back and forward buttons
/// stand among them.
#[derive(Default)]
pub struct History {
    /// Places before the current one, oldest first.
    past: Vec<Location>,
    /// Places after the current one, the most recently left first.
    future: Vec<Location>,
    /// The place now showing, if one has been recorded.
    current: Option<Location>,
}

impl History {
    /// The most places kept; older ones fall off the back.
    const LIMIT: usize = 64;

    /// Whether the page and chat now showing are already the recorded place.
    pub fn is_current(&self, page: &Page, chat: Option<&str>) -> bool {
        self.current
            .as_ref()
            .is_some_and(|current| current.page == *page && current.chat.as_deref() == chat)
    }

    /// Records `location` as the place now showing. Visiting a new place drops
    /// the forward history, as a browser does.
    pub fn visit(&mut self, location: Location) {
        if self.current.as_ref() == Some(&location) {
            return;
        }
        let Some(previous) = self.current.replace(location) else {
            return;
        };
        self.past.push(previous);
        if self.past.len() > Self::LIMIT {
            self.past.remove(0);
        }
        self.future.clear();
    }

    /// Forgets every place that had `chat` open, for a chat that is gone.
    pub fn forget(&mut self, chat: &str) {
        self.past
            .retain(|location| location.chat.as_deref() != Some(chat));
        self.future
            .retain(|location| location.chat.as_deref() != Some(chat));
        if self
            .current
            .as_ref()
            .is_some_and(|location| location.chat.as_deref() == Some(chat))
        {
            // The next recorded place takes its place without pushing.
            self.current = None;
        }
    }

    /// Moves every place that had a privacy-id chat open to the phone-number
    /// chat the id resolved to, after the two merge.
    pub fn rename(&mut self, from: &str, to: &str) {
        let mut rename = |location: &mut Location| {
            if location.chat.as_deref() == Some(from) {
                location.chat = Some(to.to_owned());
            }
        };
        self.past.iter_mut().for_each(&mut rename);
        self.future.iter_mut().for_each(&mut rename);
        if let Some(current) = &mut self.current {
            rename(current);
        }
    }

    /// Steps back, returning the place to show, or `None` at the oldest.
    pub fn back(&mut self) -> Option<Location> {
        let target = self.past.pop()?;
        if let Some(current) = self.current.replace(target.clone()) {
            self.future.push(current);
        }
        Some(target)
    }

    /// Steps forward again, returning the place to show, or `None` at the
    /// newest.
    pub fn forward(&mut self) -> Option<Location> {
        let target = self.future.pop()?;
        if let Some(current) = self.current.replace(target.clone()) {
            self.past.push(current);
        }
        Some(target)
    }

    /// Forgets every place, for another session or account.
    pub fn clear(&mut self) {
        self.past.clear();
        self.future.clear();
        self.current = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A privacy-id chat that merges leaves no visited place pointing at the
    /// chat that no longer exists.
    #[test]
    fn a_merge_renames_every_visited_place() {
        let mut history = History::default();
        history.visit(Location {
            page: Page::Chats,
            chat: Some("9@lid".into()),
        });
        history.visit(Location {
            page: Page::Chats,
            chat: Some("1@s.whatsapp.net".into()),
        });
        history.back();

        history.rename("9@lid", "1@s.whatsapp.net");

        assert_eq!(
            history
                .current
                .as_ref()
                .and_then(|place| place.chat.as_deref()),
            Some("1@s.whatsapp.net")
        );
        for place in history.past.iter().chain(history.future.iter()) {
            assert_ne!(place.chat.as_deref(), Some("9@lid"));
        }
    }
}
