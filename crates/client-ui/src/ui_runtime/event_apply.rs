//! Application of decoded text, title, command-output, and HUD events.

use std::sync::Arc;

use launcher::menu::settings_options::{ExpandedTextTooLarge, SettingId};
use protocol::{
    CommandOutputEvent, HudEvent, TextEvent, TextKind, TitleAction, TitleEvent, UiEvent,
};
use ui::{
    BoundedStat, ChatApplyResult, ChatMessage, ChatMessageKind, HudStore, TitleDurations, Toast,
};

use super::{
    SequencedUiEvent, UiApplyOutcome, UiRuntime, UiRuntimeError, hud_adapter, scoreboard_adapter,
};

/// A synchronous decision on the resolved line, before history assigns a row identity.
pub enum ChatDecision {
    Keep,
    Replace(String),
    Cancel,
}

/// The player a `chat` or `whisper` row claims authored it, resolved for handlers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatSender {
    /// The claimed author name; a signed chat's author is unverified.
    pub name: Arc<str>,
    /// The `client-raster:` key of the sender's finished roster head, when one exists.
    pub head: Option<Arc<str>>,
}

/// Receives the row kind, optional sender, optional source and display text without the
/// client warning.
pub type ChatHandler<'a> =
    dyn FnMut(ChatMessageKind, Option<&str>, Option<&ChatSender>, &str) -> ChatDecision + 'a;

impl UiRuntime {
    /// Applies one session- and sequence-validated UI event.
    pub fn apply(
        &mut self,
        player_runtime: &mut player_state::PlayerState,
        envelope: SequencedUiEvent,
    ) -> Result<UiApplyOutcome, UiRuntimeError> {
        self.apply_with_chat(player_runtime, envelope, None)
    }

    /// Offers only incoming history rows to the handler, after validating the event.
    pub fn apply_with_chat(
        &mut self,
        player_runtime: &mut player_state::PlayerState,
        envelope: SequencedUiEvent,
        handler: Option<&mut ChatHandler<'_>>,
    ) -> Result<UiApplyOutcome, UiRuntimeError> {
        self.validate_identity(
            envelope.session_id,
            envelope.fifo_sequence,
            envelope.local_millis,
        )?;
        let timed_event = matches!(
            envelope.event,
            UiEvent::Text(_)
                | UiEvent::CommandOutput(_)
                | UiEvent::RawText(_)
                | UiEvent::Title(_)
                | UiEvent::Hud(_)
        );
        if timed_event && envelope.server_tick.is_some() {
            return Err(UiRuntimeError::TimedEventRequiresLocalClock {
                fifo_sequence: envelope.fifo_sequence,
            });
        }
        let outcome = match envelope.event {
            UiEvent::GameMode(event) => self.apply_game_mode_update(player_runtime, event.update),
            UiEvent::DefaultGameMode(event) => {
                self.apply_default_game_mode_update(player_runtime, event.update)
            }
            event => self.apply_display_event(
                player_runtime,
                event,
                envelope.fifo_sequence,
                envelope.local_millis,
                handler,
            )?,
        };
        self.session.last_fifo_sequence = Some(envelope.fifo_sequence);
        self.session.last_local_millis = Some(envelope.local_millis);
        if let Some(server_tick) = envelope.server_tick {
            self.observe_presentation_tick(server_tick, envelope.local_millis);
        }
        Ok(outcome)
    }

    /// Whether [`Self::apply`] with `event` may write the player as well as the UI.
    pub const fn event_writes_player(event: &UiEvent) -> bool {
        matches!(event, UiEvent::GameMode(_) | UiEvent::DefaultGameMode(_))
    }

    /// Whether [`Self::apply`] with `event` would change nothing a frame draws because the server
    /// repeats what already stands. Repeated timed text restarts its fade, so it is a change.
    pub fn restates(&self, event: &UiEvent) -> bool {
        let session = &self.session;
        match event {
            UiEvent::Score(event) => self.restates_scores(event),
            UiEvent::Boss(event) => session
                .boss_bars
                .restates(&scoreboard_adapter::boss(event.clone())),
            UiEvent::Title(event) => restates_title(&session.hud, event),
            UiEvent::Hud(HudEvent::Health { health }) => {
                u16::try_from(*health).is_ok_and(|health| {
                    session.hud.health() == BoundedStat::new(health, health.max(20))
                        && session.last_known_local_player_alive == Some(health > 0)
                        && session.local_player_health_available
                })
            }
            UiEvent::Hud(HudEvent::PlayerStatus(status)) => {
                session.hud.player_status() == Some(hud_adapter::player_status(*status))
            }
            _ => false,
        }
    }

    /// Applies an event that only reads the player.
    fn apply_display_event(
        &mut self,
        player_runtime: &player_state::PlayerState,
        event: UiEvent,
        fifo_sequence: u64,
        event_millis: u64,
        handler: Option<&mut ChatHandler<'_>>,
    ) -> Result<UiApplyOutcome, UiRuntimeError> {
        Ok(match event {
            UiEvent::Locator(events) => {
                let before = self.session.locator.skipped;
                self.session.locator.apply_packet(fifo_sequence, events);
                if self.session.locator.skipped != before {
                    tracing::warn!(
                        skipped = self.session.locator.skipped - before,
                        "skipped invalid locator data"
                    );
                }
                UiApplyOutcome::Applied
            }
            UiEvent::DeathInfo(event) => {
                self.apply_death_info(event);
                UiApplyOutcome::Applied
            }
            UiEvent::Text(event) => self.apply_text(event, fifo_sequence, event_millis, handler)?,
            UiEvent::CommandOutput(event) => {
                self.apply_command_output(event, fifo_sequence, event_millis, handler)?
            }
            UiEvent::RawText(event) if event.document.has_unresolved_components() => {
                // Score/selector/translation components resolve against the
                // retained authoritative state; every degradation is counted
                // and presented per the vanilla rules, never as JSON.
                let resolved = self.resolve_raw_text(&event.document);
                let mut text = event.text;
                text.message = Arc::from(resolved.text);
                self.apply_resolved_text(text, fifo_sequence, event_millis, handler)?
            }
            UiEvent::RawText(event) => {
                self.apply_resolved_text(event.text, fifo_sequence, event_millis, handler)?
            }
            UiEvent::Title(mut event)
                if event
                    .document
                    .as_ref()
                    .is_some_and(|document| document.has_unresolved_components()) =>
            {
                let document = event.document.clone().expect("guard checked the document");
                let resolved = self.resolve_raw_text(&document);
                event.text = Arc::from(resolved.text);
                self.apply_title(event, fifo_sequence, event_millis)?;
                UiApplyOutcome::Applied
            }
            UiEvent::Title(event) => {
                self.apply_title(event, fifo_sequence, event_millis)?;
                UiApplyOutcome::Applied
            }
            UiEvent::Hud(event) => {
                self.apply_hud(event, fifo_sequence, event_millis)?;
                UiApplyOutcome::Applied
            }
            UiEvent::ChatAutocomplete(event) => {
                self.session
                    .chat_autocomplete_catalog
                    .apply(event)
                    .map_err(UiRuntimeError::ChatAutocompleteCatalog)?;
                UiApplyOutcome::Applied
            }
            UiEvent::AvailableCommands(event) => {
                self.session.chat_autocomplete_catalog.apply_commands(event);
                UiApplyOutcome::Applied
            }
            UiEvent::Objective(event) => scoreboard_adapter::apply_outcome(
                self.session
                    .scoreboards
                    .apply(fifo_sequence, scoreboard_adapter::objective(event))
                    .map_err(UiRuntimeError::RetainedUiSequence)?,
            ),
            UiEvent::Score(event) => scoreboard_adapter::apply_outcome(
                self.session
                    .scoreboards
                    .apply(fifo_sequence, scoreboard_adapter::score(event))
                    .map_err(UiRuntimeError::RetainedUiSequence)?,
            ),
            UiEvent::Boss(event) => self.apply_boss(fifo_sequence, event)?,
            // `apply` keeps the events that write the player.
            UiEvent::GameMode(_) | UiEvent::DefaultGameMode(_) => {
                UiApplyOutcome::IgnoredByReceiveStore
            }
            // Targeted mode updates must pass the world stream's local-unique-ID
            // admission first; a direct UI injection cannot establish that identity.
            UiEvent::PlayerGameMode { .. } => {
                self.session.gameplay_hud.note_odd_hud_packet();
                UiApplyOutcome::IgnoredByReceiveStore
            }
            UiEvent::GameRules { hud, death } => {
                self.apply_hud_rules(hud);
                self.apply_death_rules(death);
                UiApplyOutcome::Applied
            }
            UiEvent::SleepStatus(event) => self.apply_sleep_status(&event),
            UiEvent::ShowCredits(event) => {
                self.session
                    .credits
                    .open(event.runtime_id, fifo_sequence, event_millis);
                UiApplyOutcome::Applied
            }
            UiEvent::Form(event) => {
                tracing::info!(
                    target: "server_form",
                    form_id = event.form_id,
                    kind = ?event.kind,
                    title = ?event.title,
                    "form received"
                );
                let busy = self.session.chat_focused
                    || self.container_shows_menu(player_runtime)
                    || self.command_block_shows_menu()
                    || self.session.data_driven.owns_input();
                self.session
                    .forms
                    .admit(event, fifo_sequence, self.session.session_id, busy);
                // A form over a container takes the pointer, so the container never sees the
                // release that would end a drag in flight; forget the gesture instead.
                if !busy && self.session.inventory_open && self.session.forms.owns_input() {
                    self.session.screen.pointer.reset();
                }
                UiApplyOutcome::Applied
            }
            UiEvent::DataDrivenUi(event) => {
                let busy = self.data_driven_busy(player_runtime);
                self.apply_data_driven_ui(event, busy)
            }
        })
    }

    pub(super) fn apply_text(
        &mut self,
        mut event: TextEvent,
        fifo_sequence: u64,
        event_millis: u64,
        handler: Option<&mut ChatHandler<'_>>,
    ) -> Result<UiApplyOutcome, UiRuntimeError> {
        if event.kind == TextKind::Chat
            && self.control_settings.value(SettingId::FilterProfanity) != 0
            && let Some(filtered) = event
                .filtered_message
                .take()
                .filter(|text| !text.is_empty())
        {
            event.message = filtered;
        }
        if event.needs_translation && event.kind != TextKind::Translation {
            let translate = |key: &str| self.translation(key);
            let template = json_ui::localize_text_chars(&event.message, &translate);
            let parameters = event
                .parameters
                .iter()
                .map(|parameter| {
                    protocol::localize_parameter_prefix(parameter, &translate, usize::MAX)
                        .into_owned()
                })
                .collect::<Vec<_>>();
            event.message = Arc::from(protocol::format_translation_chars(template, &parameters));
            event.parameters = Arc::from([]);
        }
        self.apply_resolved_text(event, fifo_sequence, event_millis, handler)
    }

    /// Routes resolved component text without repeating packet localization.
    pub(super) fn apply_resolved_text(
        &mut self,
        event: TextEvent,
        fifo_sequence: u64,
        event_millis: u64,
        handler: Option<&mut ChatHandler<'_>>,
    ) -> Result<UiApplyOutcome, UiRuntimeError> {
        // Text-packet popup channels must not replace SetTitle's action bar.
        let slot = match event.kind {
            TextKind::Tip => HudStore::set_tip,
            TextKind::Popup => HudStore::set_popup,
            TextKind::JukeboxPopup => HudStore::set_jukebox_popup,
            TextKind::Chat
            | TextKind::Whisper
            | TextKind::Announcement
            | TextKind::Translation
            | TextKind::Raw
            | TextKind::System
            | TextKind::JsonWhisper
            | TextKind::Json
            | TextKind::JsonAnnouncement => {
                return self.push_chat(event, fifo_sequence, event_millis, handler);
            }
        };
        slot(
            &mut self.session.hud,
            event.message,
            fifo_sequence,
            event_millis,
        );
        Ok(UiApplyOutcome::Applied)
    }

    /// Pushes `event` as a chat row on the chat store.
    fn push_chat(
        &mut self,
        event: TextEvent,
        fifo_sequence: u64,
        event_millis: u64,
        handler: Option<&mut ChatHandler<'_>>,
    ) -> Result<UiApplyOutcome, UiRuntimeError> {
        let kind = match event.kind {
            TextKind::Chat => ChatMessageKind::Chat,
            TextKind::Whisper | TextKind::JsonWhisper => ChatMessageKind::Whisper,
            TextKind::Announcement | TextKind::JsonAnnouncement => ChatMessageKind::Announcement,
            TextKind::Translation => ChatMessageKind::Translation,
            TextKind::Raw | TextKind::System | TextKind::Json => ChatMessageKind::System,
            TextKind::Popup | TextKind::JukeboxPopup | TextKind::Tip => unreachable!(),
        };
        let row = ChatMessage {
            display_text: None,
            fifo_sequence,
            received_millis: event_millis,
            kind,
            source: event.source,
            author_name: event.author_name,
            message: event.message,
            parameters: event.parameters,
        };
        // Vanilla shows raw text as a client message, which keeps its placeholders.
        let mut row = if event.kind == TextKind::Raw {
            row
        } else {
            match self.expand_chat_placeholders(row) {
                Ok(row) => row,
                Err(ExpandedTextTooLarge) => {
                    self.session.gameplay_hud.note_oversized_chat_row();
                    return Ok(UiApplyOutcome::IgnoredByReceiveStore);
                }
            }
        };
        if let Some(handler) = handler {
            let mut available = ui::MAX_CHAT_RETAINED_BYTES.saturating_sub(row.retained_bytes());
            if !self.filter_chat(&mut row, kind, handler, &mut available) {
                return Ok(UiApplyOutcome::IgnoredByReceiveStore);
            }
        }
        let result = self.session.chat.push(row);
        self.chat_outcome(result)
    }

    /// The claimed author of a chat or whisper row and its roster head's raster key. Signed
    /// chat rows carry their author claim where `source` stays empty.
    fn chat_sender(&self, row: &ChatMessage) -> Option<ChatSender> {
        if !matches!(row.kind, ChatMessageKind::Chat | ChatMessageKind::Whisper) {
            return None;
        }
        let name = row.author_name.as_deref().or(row.source.as_deref())?;
        if name.is_empty() {
            return None;
        }
        Some(ChatSender {
            name: Arc::from(name),
            head: self
                .session
                .player_roster
                .head_key_named(name)
                .map(Arc::from),
        })
    }

    /// A rewrite can use only space left after reserving the packet's original rows. `kind` is
    /// the row's kind as received, since expanding placeholders can store another.
    fn filter_chat(
        &self,
        row: &mut ChatMessage,
        kind: ChatMessageKind,
        handler: &mut ChatHandler<'_>,
        available: &mut usize,
    ) -> bool {
        let line = ui_screens::text::original_chat_line(row, |key| self.translation(key));
        let (prefix, text) = if kind == ChatMessageKind::Chat
            && row.source.is_none()
            && let Some(body) = line.strip_prefix(TextEvent::UNVERIFIED_PREFIX)
        {
            (TextEvent::UNVERIFIED_PREFIX, body)
        } else {
            ("", line.as_ref())
        };
        let sender = self.chat_sender(row);
        match handler(kind, row.source.as_deref(), sender.as_ref(), text) {
            ChatDecision::Keep => true,
            ChatDecision::Cancel => false,
            ChatDecision::Replace(mut replacement) => {
                if replacement != text && prefix.len() + replacement.len() <= *available {
                    replacement.insert_str(0, prefix);
                    *available -= replacement.len();
                    row.display_text = Some(Arc::from(replacement));
                }
                true
            }
        }
    }

    /// Adds a client-generated system line that consumes no server sequence.
    pub fn push_local_chat_line(&mut self, message: Arc<str>, now_millis: u64) {
        let _ = self.session.chat.push_local(ChatMessage {
            display_text: None,
            fifo_sequence: 0,
            received_millis: now_millis,
            kind: ChatMessageKind::System,
            source: None,
            author_name: None,
            message,
            parameters: Arc::from([]),
        });
    }

    pub(super) fn apply_command_output(
        &mut self,
        event: CommandOutputEvent,
        fifo_sequence: u64,
        event_millis: u64,
        handler: Option<&mut ChatHandler<'_>>,
    ) -> Result<UiApplyOutcome, UiRuntimeError> {
        let mut messages: Vec<_> = event
            .messages
            .iter()
            .map(|message| ChatMessage {
                display_text: None,
                fifo_sequence,
                received_millis: event_millis,
                kind: ChatMessageKind::Translation,
                source: None,
                author_name: None,
                message: Arc::clone(&message.message_id),
                parameters: Arc::clone(&message.parameters),
            })
            .collect();
        if let Some(handler) = handler {
            let original = messages.iter().map(ChatMessage::retained_bytes).sum();
            let mut available = ui::MAX_CHAT_RETAINED_BYTES.saturating_sub(original);
            messages.retain_mut(|row| {
                self.filter_chat(row, ChatMessageKind::Translation, handler, &mut available)
            });
            if messages.is_empty() && !event.messages.is_empty() {
                return Ok(UiApplyOutcome::IgnoredByReceiveStore);
            }
        }
        let result = self.session.chat.push_batch(messages);
        self.chat_outcome(result)
    }

    /// Oversized rows are odd server data, not wire faults.
    fn chat_outcome(&mut self, result: ChatApplyResult) -> Result<UiApplyOutcome, UiRuntimeError> {
        match result {
            ChatApplyResult::Applied { .. } => Ok(UiApplyOutcome::Applied),
            ChatApplyResult::RejectedTooLarge => {
                self.session.gameplay_hud.note_oversized_chat_row();
                Ok(UiApplyOutcome::IgnoredByReceiveStore)
            }
            result => Err(UiRuntimeError::ChatRejected(result)),
        }
    }

    pub(super) fn apply_title(
        &mut self,
        event: TitleEvent,
        fifo_sequence: u64,
        event_millis: u64,
    ) -> Result<(), UiRuntimeError> {
        let text = match event.action {
            TitleAction::SetTitle
            | TitleAction::SetTitleJson
            | TitleAction::SetSubtitle
            | TitleAction::SetSubtitleJson
            | TitleAction::ActionBar
            | TitleAction::ActionBarJson => self.expand_hud_placeholders(event.text),
            TitleAction::Clear | TitleAction::Reset | TitleAction::SetDurations => event.text,
        };
        match event.action {
            TitleAction::Clear => self.session.hud.clear_titles(),
            TitleAction::Reset => self.session.hud.reset_titles(),
            TitleAction::SetTitle | TitleAction::SetTitleJson => {
                self.session
                    .hud
                    .set_title(text, fifo_sequence, event_millis);
            }
            TitleAction::SetSubtitle | TitleAction::SetSubtitleJson => {
                self.session
                    .hud
                    .set_subtitle(text, fifo_sequence, event_millis);
            }
            TitleAction::ActionBar | TitleAction::ActionBarJson => {
                self.session
                    .hud
                    .set_actionbar(text, fifo_sequence, event_millis);
            }
            TitleAction::SetDurations => {
                // Negative tick counts are semantically odd but well-formed:
                // keep the previous durations and count the skip.
                match TitleDurations::from_wire(
                    event.fade_in_ticks,
                    event.stay_ticks,
                    event.fade_out_ticks,
                ) {
                    Some(durations) => self.session.hud.set_durations(durations),
                    None => self.session.gameplay_hud.note_odd_hud_packet(),
                }
            }
        }
        Ok(())
    }

    /// Names the player's bound controls in `:_input_<binding>:` and `:_gamepad_<button>:`
    /// placeholders and draws `:name:` emoticons as glyphs, as vanilla does for titles,
    /// subtitles, the action bar and chat other than raw text when they arrive. Tips and
    /// popups keep their text unchanged. A result that would exceed the largest chat
    /// row the client retains is refused.
    fn expand_input_placeholders(
        &self,
        text: &str,
    ) -> Result<Option<String>, ExpandedTextTooLarge> {
        const UNASSIGNED: &str = "controllerLayoutScreen.unassigned";
        if !text.contains(':') {
            return Ok(None);
        }
        let unassigned = self.translation(UNASSIGNED);
        self.control_settings.emoticonify_text(
            text,
            self.input_mode,
            assets::emoticons::EmoticonList::builtin(),
            unassigned.as_deref().unwrap_or(UNASSIGNED),
            ui::MAX_CHAT_RETAINED_BYTES,
        )
    }

    /// Expands a title or action bar, keeping the received text and counting the packet as odd
    /// when the expansion is too large.
    fn expand_hud_placeholders(&mut self, text: Arc<str>) -> Arc<str> {
        match self.expand_input_placeholders(&text) {
            Ok(Some(expanded)) => Arc::from(expanded),
            Ok(None) => text,
            Err(ExpandedTextTooLarge) => {
                self.session.gameplay_hud.note_odd_hud_packet();
                text
            }
        }
    }

    /// Expands a chat row as it will read. A translated row whose localized line names a
    /// control is kept as that expanded line, as vanilla localizes before expanding.
    fn expand_chat_placeholders(
        &self,
        mut row: ChatMessage,
    ) -> Result<ChatMessage, ExpandedTextTooLarge> {
        if row.kind == ChatMessageKind::Translation {
            let line = ui_screens::text::resolve_chat_line(&row, |key| self.translation(key));
            if let Some(expanded) = self.expand_input_placeholders(&line)? {
                row.kind = ChatMessageKind::System;
                row.message = Arc::from(expanded);
                row.parameters = Arc::from([]);
            }
        } else if let Some(expanded) = self.expand_input_placeholders(&row.message)? {
            row.message = Arc::from(expanded);
        }
        Ok(row)
    }

    pub(super) fn apply_hud(
        &mut self,
        event: HudEvent,
        fifo_sequence: u64,
        event_millis: u64,
    ) -> Result<(), UiRuntimeError> {
        match event {
            HudEvent::Toast { title, message } => {
                self.queue_toast(title, message, fifo_sequence, event_millis);
            }
            HudEvent::Health { health } => {
                // A negative or overflowing SetHealth is semantically odd but
                // well-formed wire: skip it, count it, keep the session alive.
                match u16::try_from(health) {
                    Ok(health) => {
                        let maximum = health.max(20);
                        self.publish_local_player_alive(health > 0);
                        self.session
                            .hud
                            .set_health(BoundedStat::new(health, maximum));
                    }
                    Err(_) => self.session.gameplay_hud.note_odd_hud_packet(),
                }
            }
            HudEvent::PlayerStatus(status) => {
                self.session
                    .hud
                    .set_player_status(hud_adapter::player_status(status));
            }
        }
        Ok(())
    }

    /// Queues a client-raised toast at `now_millis`; it shows for the player's toast
    /// duration in turn with server toasts.
    pub fn push_client_toast(&mut self, title: Arc<str>, message: Arc<str>, now_millis: u64) {
        self.queue_toast(title, message, 0, now_millis);
    }

    /// Queues a toast received at `received_millis` for the configured duration.
    fn queue_toast(
        &mut self,
        title: Arc<str>,
        message: Arc<str>,
        fifo_sequence: u64,
        received_millis: u64,
    ) {
        let mut toast = Toast::new(title, message, fifo_sequence, received_millis);
        toast.expires_millis = received_millis
            .saturating_add(self.toast_display_millis)
            .saturating_add(ui::TOAST_SLIDE_OUT_MILLIS);
        self.session.hud.push_toast(toast);
    }

    /// Drops the queued toasts, the one on screen included, at `now_millis`.
    pub fn clear_toasts(&mut self, now_millis: u64) {
        self.session.hud.clear_toasts(now_millis);
    }

    /// Stands a client toast that stays while its cause lasts.
    pub fn stand_toast(&mut self, toast: ui::StandingToast) {
        self.session.hud.stand_toast(toast);
    }

    /// Slides the standing toast out from `now_millis`.
    pub fn retire_standing_toast(&mut self, now_millis: u64) {
        self.session.hud.retire_standing_toast(now_millis);
    }
}

/// Whether `event` leaves the HUD's titles and action bar as they are.
fn restates_title(hud: &HudStore, event: &TitleEvent) -> bool {
    match event.action {
        TitleAction::Clear => hud.titles_cleared(),
        TitleAction::Reset => hud.titles_cleared() && hud.durations() == TitleDurations::default(),
        TitleAction::SetDurations => {
            TitleDurations::from_wire(event.fade_in_ticks, event.stay_ticks, event.fade_out_ticks)
                == Some(hud.durations())
        }
        // An empty title or action bar leaves the shown one to fade.
        TitleAction::SetTitle
        | TitleAction::SetTitleJson
        | TitleAction::ActionBar
        | TitleAction::ActionBarJson => {
            event.text.is_empty()
                && event
                    .document
                    .as_ref()
                    .is_none_or(|document| !document.has_unresolved_components())
        }
        TitleAction::SetSubtitle | TitleAction::SetSubtitleJson => false,
    }
}
