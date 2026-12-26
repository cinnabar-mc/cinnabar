//! The bounded, rate-limited queue of outgoing chat lines.

use std::{collections::VecDeque, sync::Arc};

use super::{MAX_CHAT_INPUT_BYTES, MAX_PENDING_CHAT_SENDS};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ChatRateLimit {
    maximum_messages: usize,
    window_millis: u64,
}

impl ChatRateLimit {
    pub const fn new(maximum_messages: usize, window_millis: u64) -> Option<Self> {
        if maximum_messages == 0 || window_millis == 0 {
            return None;
        }
        Some(Self {
            maximum_messages,
            window_millis,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChatSendRequest {
    pub session: u64,
    pub sequence: u64,
    pub message: Arc<str>,
    /// Whether the player wrote the message. Server UI can attach its own text to a button.
    pub player_authored: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChatSendError {
    InvalidCapacity,
    EmptyMessage,
    MessageTooLong,
    WrongSession { expected: u64, actual: u64 },
    NonMonotonicClock { previous: u64, actual: u64 },
    RateLimited,
    QueueFull,
}

/// Checks the text constraints shared by chat sends and stored commands.
pub fn validate_chat_message(message: &str) -> Result<(), ChatSendError> {
    if message.is_empty() {
        return Err(ChatSendError::EmptyMessage);
    }
    if message.len() > MAX_CHAT_INPUT_BYTES {
        return Err(ChatSendError::MessageTooLong);
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub struct ChatSendQueue {
    capacity: usize,
    rate: ChatRateLimit,
    session: Option<u64>,
    next_sequence: u64,
    /// Sequence and time of each message that counts toward the rate limit.
    accepted: VecDeque<(u64, u64)>,
    pending: VecDeque<ChatSendRequest>,
    /// The lowest sequence [`Self::decide`] has not settled.
    undecided: u64,
    last_millis: Option<u64>,
}

impl ChatSendQueue {
    pub fn new(capacity: usize, rate: ChatRateLimit) -> Result<Self, ChatSendError> {
        if capacity == 0 || capacity > MAX_PENDING_CHAT_SENDS {
            return Err(ChatSendError::InvalidCapacity);
        }
        Ok(Self {
            capacity,
            rate,
            session: None,
            next_sequence: 0,
            accepted: VecDeque::with_capacity(rate.maximum_messages),
            pending: VecDeque::with_capacity(capacity),
            undecided: 0,
            last_millis: None,
        })
    }

    pub fn pending(&self) -> &VecDeque<ChatSendRequest> {
        &self.pending
    }

    pub fn begin_session(&mut self, session: u64) -> usize {
        if self.session == Some(session) {
            return 0;
        }
        let dropped = self.pending.len();
        self.pending.clear();
        self.accepted.clear();
        self.session = Some(session);
        self.next_sequence = 0;
        self.undecided = 0;
        self.last_millis = None;
        dropped
    }

    pub fn push(
        &mut self,
        session: u64,
        message: &str,
        now_millis: u64,
    ) -> Result<ChatSendRequest, ChatSendError> {
        validate_chat_message(message)?;
        match self.session {
            None => {
                self.begin_session(session);
            }
            Some(expected) if expected != session => {
                return Err(ChatSendError::WrongSession {
                    expected,
                    actual: session,
                });
            }
            Some(_) => {}
        }
        if let Some(previous) = self.last_millis
            && now_millis < previous
        {
            return Err(ChatSendError::NonMonotonicClock {
                previous,
                actual: now_millis,
            });
        }
        if self.pending.len() >= self.capacity {
            return Err(ChatSendError::QueueFull);
        }
        while self.accepted.front().is_some_and(|(_, accepted)| {
            now_millis.saturating_sub(*accepted) >= self.rate.window_millis
        }) {
            self.accepted.pop_front();
        }
        if self.accepted.len() >= self.rate.maximum_messages {
            return Err(ChatSendError::RateLimited);
        }
        let request = ChatSendRequest {
            session,
            sequence: self.next_sequence,
            message: Arc::from(message),
            player_authored: true,
        };
        self.next_sequence = self.next_sequence.saturating_add(1);
        self.last_millis = Some(now_millis);
        self.accepted.push_back((request.sequence, now_millis));
        self.pending.push_back(request.clone());
        Ok(request)
    }

    /// [`Self::push`] for a message whose words are not the player's, such as one server UI
    /// supplied.
    pub fn push_supplied(
        &mut self,
        session: u64,
        message: &str,
        now_millis: u64,
    ) -> Result<ChatSendRequest, ChatSendError> {
        let mut request = self.push(session, message, now_millis)?;
        request.player_authored = false;
        if let Some(queued) = self.pending.back_mut() {
            queued.player_authored = false;
        }
        Ok(request)
    }

    pub fn confirm_front(&mut self, sequence: u64) -> bool {
        if self.pending.front().map(|request| request.sequence) != Some(sequence) {
            return false;
        }
        self.pending.pop_front();
        true
    }

    /// The oldest message behind the first `in_flight` that [`Self::decide`] has not settled.
    pub fn undecided(&self, in_flight: usize) -> Option<&ChatSendRequest> {
        self.pending
            .iter()
            .skip(in_flight)
            .find(|request| request.sequence >= self.undecided)
    }

    /// Settles `sequence` and every earlier message. Unless it is still sent, the message is
    /// dropped and no longer counts toward the rate limit. A settled message is never
    /// undecided again, even when its send is retried.
    pub fn decide(&mut self, sequence: u64, sent: bool) {
        self.undecided = self.undecided.max(sequence.saturating_add(1));
        if !sent {
            self.pending.retain(|request| request.sequence != sequence);
            self.accepted.retain(|(accepted, _)| *accepted != sequence);
        }
    }
}
