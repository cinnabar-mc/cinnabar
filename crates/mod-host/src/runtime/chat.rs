//! `chat`: the retained received chat rows a player mod rewrites during a callback. They are
//! committed when the callback returns and applied to the client's chat store once.

use super::{Instance, State, cinnabar::extension::chat};
use anyhow::Result;
use std::sync::Arc;

/// One committed received chat row text replacement, addressed by the monotonic sequence
/// `player-state.read-chat` reports for the same row.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChatRowUpdate {
    pub sequence: u64,
    pub text: Arc<str>,
}

/// This callback's staged row updates and the last successful callback's.
#[derive(Default)]
pub(super) struct ChatUpdates {
    pending: Vec<ChatRowUpdate>,
    committed: Vec<ChatRowUpdate>,
}

impl ChatUpdates {
    /// Moves one frame's updates without resurrecting updates already consumed by the client.
    pub(super) fn accept(&mut self, transaction: Self, current_frame: bool) {
        if current_frame {
            self.pending = transaction.pending;
        }
    }

    /// A failed callback's updates never reach the client.
    pub(super) fn begin(&mut self) {
        self.pending.clear();
    }

    pub(super) fn commit(&mut self) {
        self.committed.append(&mut self.pending);
        self.committed
            .truncate(mod_api::MAX_PENDING_CHAT_ROW_UPDATES);
    }

    pub(super) fn revoke(&mut self) {
        *self = Self::default();
    }
}

impl State {
    fn stage_chat_row(&mut self, sequence: u64, text: String) -> Result<Result<(), String>> {
        self.charge()?;
        if !self.grants.chat {
            return Ok(Err("chat permission denied".into()));
        }
        if text.len() > mod_api::MAX_CHAT_MESSAGE_BYTES
            || text.chars().any(|c| c.is_control() || c == '\n' || c == '\r')
        {
            return Ok(Err("chat row text must be single-line bounded text".into()));
        }
        // The sequence must name a row this callback can observe through `read-chat`.
        if !self.player_state.chat.iter().any(|row| row.sequence == sequence) {
            return Ok(Err("unknown chat row sequence".into()));
        }
        let updates = &mut self.chat.pending;
        if updates.len() >= mod_api::MAX_PENDING_CHAT_ROW_UPDATES {
            return Ok(Err("chat row update limit reached".into()));
        }
        updates.push(ChatRowUpdate {
            sequence,
            text: Arc::from(text),
        });
        Ok(Ok(()))
    }
}

impl chat::Host for State {
    fn update_chat_row(&mut self, sequence: u64, text: String) -> Result<Result<(), String>> {
        self.stage_chat_row(sequence, text)
    }
}

impl Instance {
    /// Consumes the committed row updates once.
    pub(crate) fn take_chat_updates(&mut self) -> Vec<ChatRowUpdate> {
        std::mem::take(&mut self.store.data_mut().chat.committed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ModGrants;

    fn state(chat: bool) -> State {
        let grants = ModGrants {
            chat,
            ..ModGrants::default()
        };
        State::new(grants, String::new(), super::super::Declared::default())
    }

    #[test]
    fn row_updates_need_the_grant_and_a_retained_sequence() {
        let mut denied = state(false);
        assert!(
            chat::Host::update_chat_row(&mut denied, 1, "edited".into())
                .unwrap()
                .is_err()
        );

        let mut granted = state(true);
        assert!(
            chat::Host::update_chat_row(&mut granted, 1, "edited".into())
                .unwrap()
                .is_err(),
            "no retained row carries sequence 1 yet"
        );
    }
}
