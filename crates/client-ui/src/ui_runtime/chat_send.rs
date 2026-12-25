//! The outbound chat queue: enqueue, packet projection and send acknowledgement.

use std::{collections::VecDeque, sync::Arc};

use protocol::{ChatPacketError, Packet, chat_input_packet};
use ui::{ChatSendError, ChatSendRequest};

use super::UiRuntime;

/// Command detection and submission both skip leading ASCII space and `\t` through `\r`.
pub(super) fn trim_chat_input_start(input: &str) -> &str {
    input.trim_start_matches(|c| matches!(c, '\t'..='\r' | ' '))
}

impl UiRuntime {
    pub fn pending_chat_sends(&self) -> &VecDeque<ChatSendRequest> {
        self.session.chat_sends.pending()
    }

    pub const fn dropped_unsent_chat_messages(&self) -> u64 {
        self.dropped_unsent_chat_messages
    }

    /// Sets the connection's login identity and its initial presentation name.
    pub fn set_chat_identity(&mut self, source_name: Arc<str>, xuid: Arc<str>) {
        self.session.local_player_display_name = Arc::clone(&source_name);
        self.session.chat_source_name = source_name;
        self.session.chat_xuid = xuid;
    }

    /// The authenticated name used to identify the local player to the server.
    pub fn chat_source_name(&self) -> &str {
        &self.session.chat_source_name
    }

    /// The local player's display name chat mentions match.
    pub fn local_player_display_name(&self) -> &str {
        &self.session.local_player_display_name
    }

    /// Updates the local actor's presentation name without changing outbound chat identity.
    pub fn set_local_player_display_name(&mut self, name: Arc<str>) {
        self.session.local_player_display_name = name;
    }

    /// Queues an editor submission after removing leading ASCII whitespace.
    pub fn queue_chat_send(&mut self, now_millis: u64) -> Result<ChatSendRequest, ChatSendError> {
        let editor = &self.session.chat_editor;
        let message: Arc<str> = trim_chat_input_start(editor.as_str()).into();
        let supplied = editor.has_completion();
        let request = self.queue_line(&message, supplied, now_millis)?;
        self.session.chat_editor.clear();
        self.clear_chat_completion();
        Ok(request)
    }

    /// Queues exactly `message` as a sent line, leaving the editor's draft untouched.
    pub fn queue_chat_message(
        &mut self,
        message: &str,
        now_millis: u64,
    ) -> Result<ChatSendRequest, ChatSendError> {
        self.queue_line(message, false, now_millis)
    }

    /// Queues a command server UI attached to a control, leaving the editor's draft untouched.
    pub fn queue_supplied_chat_message(
        &mut self,
        message: &str,
        now_millis: u64,
    ) -> Result<ChatSendRequest, ChatSendError> {
        self.queue_line(message, true, now_millis)
    }

    /// Queues a line and adds it to the history. `supplied` marks words that server UI or a
    /// suggestion wrote, which stay so when the player sends them again, such as from history.
    fn queue_line(
        &mut self,
        message: &str,
        supplied: bool,
        now_millis: u64,
    ) -> Result<ChatSendRequest, ChatSendError> {
        let session = self.session.session_id;
        let queue = &mut self.session.chat_sends;
        let supplied = supplied || self.chat_history.is_supplied(message);
        let request = if supplied {
            queue.push_supplied(session, message, now_millis)?
        } else {
            queue.push(session, message, now_millis)?
        };
        let entry = Arc::clone(&request.message);
        if supplied {
            self.chat_history.push_supplied(entry);
        } else {
            self.chat_history.push(entry);
        }
        Ok(request)
    }

    /// The first queued message not yet handed to the transport.
    pub fn next_chat_packet(&self) -> Result<Option<(u64, Packet)>, ChatPacketError> {
        self.session
            .chat_sends
            .pending()
            .get(self.session.in_flight_chat_sends)
            .map(|request| {
                chat_input_packet(
                    &self.session.chat_source_name,
                    &self.session.chat_xuid,
                    &request.message,
                )
                .map(|packet| (request.sequence, packet))
            })
            .transpose()
    }

    /// Settles each unsent message once, in order, dropping those `send` rejects.
    pub fn decide_chat_sends(&mut self, mut send: impl FnMut(&ChatSendRequest) -> bool) {
        let in_flight = self.session.in_flight_chat_sends;
        let queue = &mut self.session.chat_sends;
        while let Some(request) = queue.undecided(in_flight) {
            let sequence = request.sequence;
            let sent = send(request);
            queue.decide(sequence, sent);
        }
    }

    pub fn confirm_chat_send(&mut self, sequence: u64) -> bool {
        self.session.chat_sends.confirm_front(sequence)
    }

    /// Queued messages handed to the transport and awaiting its acknowledgement.
    pub const fn in_flight_chat_sends(&self) -> usize {
        self.session.in_flight_chat_sends
    }

    pub fn mark_chat_send_enqueued(&mut self, session: u64, sequence: u64) -> bool {
        if session != self.session.session_id
            || self
                .session
                .chat_sends
                .pending()
                .get(self.session.in_flight_chat_sends)
                .is_none_or(|request| request.session != session || request.sequence != sequence)
        {
            return false;
        }
        self.session.in_flight_chat_sends += 1;
        true
    }

    /// Acknowledgements arrive in send order, so only the oldest in-flight message confirms.
    pub fn acknowledge_chat_send(&mut self, session: u64, sequence: u64) -> bool {
        if self.session.in_flight_chat_sends == 0
            || session != self.session.session_id
            || !self.confirm_chat_send(sequence)
        {
            return false;
        }
        self.session.in_flight_chat_sends -= 1;
        true
    }

    /// A failed write leaves every unacknowledged message queued for a later flush.
    pub fn fail_chat_send(&mut self, session: u64, sequence: u64) -> bool {
        if session != self.session.session_id
            || !self
                .session
                .chat_sends
                .pending()
                .iter()
                .take(self.session.in_flight_chat_sends)
                .any(|request| request.sequence == sequence)
        {
            return false;
        }
        self.session.in_flight_chat_sends = 0;
        true
    }
}
