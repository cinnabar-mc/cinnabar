//! Retained-row message replacement addressed by the row's observed sequence.

use std::sync::Arc;

use super::{ChatStore, MAX_CHAT_RETAINED_BYTES};

impl ChatStore {
    /// Replaces the stored message of the retained row `sequence` names, keeping its kind,
    /// source, parameters and position. The sequence is the monotonic row identity
    /// [`ChatStore::observed_rows`] reports; an unknown or evicted sequence changes nothing.
    /// The update is refused when it would exceed the retained-byte bound.
    pub fn update_message(&mut self, sequence: u64, message: Arc<str>) -> bool {
        // Retained rows carry the contiguous identities `first + 1..=last_row_sequence`.
        let first = self
            .last_row_sequence
            .saturating_sub(self.messages.len() as u64);
        let Some(index) = sequence
            .checked_sub(first)
            .and_then(|offset| usize::try_from(offset).ok())
            .and_then(|index| index.checked_sub(1))
        else {
            return false;
        };
        let Some(row) = self.messages.get_mut(index) else {
            return false;
        };
        let before = row.retained_bytes();
        let mut updated = row.clone();
        updated.message = message;
        let after = updated.retained_bytes();
        let retained = self
            .retained_bytes
            .saturating_sub(before)
            .saturating_add(after);
        if retained > MAX_CHAT_RETAINED_BYTES {
            return false;
        }
        *row = updated;
        self.retained_bytes = retained;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ChatApplyResult, ChatMessage, ChatMessageKind};

    fn row(fifo_sequence: u64, message: &str) -> ChatMessage {
        ChatMessage {
            fifo_sequence,
            received_millis: 0,
            kind: ChatMessageKind::Chat,
            source: Some(Arc::from("Steve")),
            message: Arc::from(message),
            parameters: Arc::from([]),
        }
    }

    #[test]
    fn update_message_replaces_only_the_stored_text() {
        let mut store = ChatStore::default();
        assert_eq!(
            store.push(row(1, "hello")),
            ChatApplyResult::Applied { evicted: 0 }
        );
        assert_eq!(
            store.push(row(2, "world")),
            ChatApplyResult::Applied { evicted: 0 }
        );
        let (first_id, _) = store.observed_rows().next().unwrap();
        let (second_id, _) = store.observed_rows().nth(1).unwrap();
        assert!(store.update_message(second_id, Arc::from("there")));
        let rows: Vec<_> = store.messages().iter().collect();
        assert_eq!(&*rows[0].message, "hello");
        assert_eq!(&*rows[1].message, "there");
        assert_eq!(rows[1].kind, ChatMessageKind::Chat);
        assert_eq!(rows[1].source.as_deref(), Some("Steve"));
        assert!(!store.update_message(first_id - 1, Arc::from("stale")));
        assert!(!store.update_message(u64::MAX, Arc::from("stale")));
    }

    #[test]
    fn update_message_survives_eviction_boundaries() {
        let mut store = ChatStore::default();
        for sequence in 1..=3 {
            store.push(row(sequence, "same"));
        }
        let oldest = store.observed_rows().next().unwrap().0;
        for sequence in 4..=520 {
            store.push(row(sequence, "same"));
        }
        assert!(!store.update_message(oldest, Arc::from("gone")));
        let newest = store
            .observed_rows()
            .next_back()
            .expect("retained rows")
            .0;
        assert!(store.update_message(newest, Arc::from("edited")));
    }
}
