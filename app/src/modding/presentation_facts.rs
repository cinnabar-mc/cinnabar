//! Actual client frame cadence measured against monotonic wall time.
use std::time::{Duration, Instant};
#[derive(Default)]
pub(super) struct FrameRate {
    start: Option<Instant>,
    frames: u32,
    measured: Option<f32>,
    pub(super) cache: PresentationFactCache,
}
impl FrameRate {
    /// Samples only completed callback frames and updates the one-second observation window.
    pub(super) fn sample(&mut self, now: Instant) -> Option<f32> {
        let Some(start) = self.start else {
            self.start = Some(now);
            return None;
        };
        self.frames = self.frames.saturating_add(1);
        let elapsed = now.duration_since(start);
        if elapsed >= Duration::from_secs(1) {
            self.measured = Some(self.frames as f32 / elapsed.as_secs_f32());
            self.frames = 0;
            self.start = Some(now);
        }
        self.measured
    }
}

/// Projects only bounded newest received text; oversized server fields degrade to a UTF-8 prefix.
pub(super) fn chat_snapshot(
    ui: &client_ui::ui_runtime::UiRuntime,
) -> Vec<mod_host::ObservedChatMessage> {
    let mut messages: Vec<_> = ui
        .chat()
        .observed_rows()
        .rev()
        .take(ui::mod_hud::MAX_OBSERVED_CHAT_MESSAGES)
        .map(|(sequence, m)| {
            let mut end = m.message.len().min(ui::mod_hud::MAX_OBSERVED_TEXT_BYTES);
            while !m.message.is_char_boundary(end) {
                end -= 1;
            }
            mod_host::ObservedChatMessage {
                sequence,
                text: m.message[..end].to_owned(),
            }
        })
        .collect();
    messages.reverse();
    messages
}

/// Reuses unchanged `Arc` chat and sidebar snapshots across steady frames.
pub(super) struct PresentationFactCache {
    empty_chat: std::sync::Arc<[mod_host::ObservedChatMessage]>,
    chat_key: Option<(u64, (u64, usize))>,
    chat: std::sync::Arc<[mod_host::ObservedChatMessage]>,
    sidebar_key: Option<(u64, (u64, u64))>,
    sidebar: Option<std::sync::Arc<mod_host::SidebarSnapshot>>,
}

impl Default for PresentationFactCache {
    fn default() -> Self {
        let empty_chat: std::sync::Arc<[mod_host::ObservedChatMessage]> = Vec::new().into();
        Self {
            chat: std::sync::Arc::clone(&empty_chat),
            empty_chat,
            chat_key: None,
            sidebar_key: None,
            sidebar: None,
        }
    }
}

impl PresentationFactCache {
    /// Returns cached chat lines when `enabled` and the UI chat revision matches; otherwise rebuilds
    /// once or yields a shared empty slice without allocation.
    pub(super) fn chat(
        &mut self,
        enabled: bool,
        session: Option<u64>,
        ui: &client_ui::ui_runtime::UiRuntime,
    ) -> std::sync::Arc<[mod_host::ObservedChatMessage]> {
        let Some(session) = enabled.then_some(session).flatten() else {
            return std::sync::Arc::clone(&self.empty_chat);
        };
        let key = (session, ui.chat().observed_revision());
        if self.chat_key == Some(key) {
            return std::sync::Arc::clone(&self.chat);
        }
        self.chat = std::sync::Arc::from(chat_snapshot(ui));
        self.chat_key = Some(key);
        std::sync::Arc::clone(&self.chat)
    }

    /// Returns a shared sidebar snapshot when `enabled`, reusing the last `Arc` while the
    /// scoreboard store and resolved owner-name revisions are unchanged.
    pub(super) fn sidebar(
        &mut self,
        enabled: bool,
        session: Option<u64>,
        ui: &client_ui::ui_runtime::UiRuntime,
        presentation: &mut client_ui::ui_runtime::presentation::UiPresentationRuntime,
    ) -> Option<std::sync::Arc<mod_host::SidebarSnapshot>> {
        let session = enabled.then_some(session).flatten()?;
        let Some(revision) = presentation.sidebar_revision(ui) else {
            self.sidebar_key = None;
            self.sidebar = None;
            return None;
        };
        let key = (session, revision);
        if self.sidebar_key == Some(key) {
            return self.sidebar.clone();
        }
        self.sidebar = presentation.sidebar_snapshot(ui).map(|(title, rows)| {
            std::sync::Arc::new(mod_host::SidebarSnapshot {
                title,
                rows: rows
                    .into_iter()
                    .map(|(label, score)| mod_host::SidebarRow { label, score })
                    .collect(),
            })
        });
        self.sidebar_key = Some(key);
        self.sidebar.clone()
    }
}

/// Union of observation streams both granted to and imported by active mods this frame.
#[derive(Clone, Copy, Default)]
pub(super) struct FrameDemand {
    pub(super) player_state_snapshot: bool,
    pub(super) actors: bool,
    pub(super) actor_lives: bool,
    pub(super) combat: bool,
    pub(super) vitals: bool,
    pub(super) motion: bool,
    pub(super) ping: bool,
    pub(super) world_time: bool,
    pub(super) fps: bool,
    pub(super) chat: bool,
    pub(super) sidebar: bool,
    pub(super) block_target: bool,
    pub(super) damage_shake: bool,
}

impl FrameDemand {
    pub(super) fn from_hosts(hosts: &client_extensions::modding::multi::ModHosts) -> Self {
        let mut demand = Self::default();
        for index in 0..hosts.host_count() {
            let host = hosts.host(index);
            if !host.is_active() {
                continue;
            }
            let grants = host.grants();
            let imports = host.observed_imports();
            if grants.players || grants.entities {
                demand.actors |= imports.actors;
                demand.actor_lives |= imports.actor_lives;
            }
            if grants.player_state {
                demand.player_state_snapshot |= imports.player_state_snapshot;
                demand.combat |= imports.combat;
                demand.vitals |= imports.vitals;
                demand.motion |= imports.motion;
                demand.ping |= imports.ping;
                demand.world_time |= imports.world_time;
                demand.fps |= imports.fps;
                demand.chat |= imports.chat;
                demand.sidebar |= imports.sidebar;
            }
            demand.block_target |= grants.terrain && imports.block_target;
            demand.damage_shake |= grants.camera && imports.damage_shake;
        }
        demand
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cadence_uses_actual_elapsed_time_including_stalls() {
        let mut rate = FrameRate::default();
        let start = Instant::now();
        assert_eq!(rate.sample(start), None);
        for frame in 1..60 {
            assert_eq!(rate.sample(start + Duration::from_millis(frame * 16)), None);
        }
        assert_eq!(rate.sample(start + Duration::from_secs(1)), Some(60.));
        assert_eq!(rate.sample(start + Duration::from_secs(3)), Some(0.5));
    }

    fn push_chat(
        ui: &mut client_ui::ui_runtime::UiRuntime,
        player: &mut player_state::PlayerState,
        fifo_sequence: u64,
        message: &str,
    ) {
        ui.apply(
            player,
            client_ui::ui_runtime::SequencedUiEvent {
                session_id: 1,
                fifo_sequence,
                local_millis: fifo_sequence,
                server_tick: None,
                event: protocol::UiEvent::Text(protocol::TextEvent {
                    category: protocol::TextCategory::MessageOnly,
                    kind: protocol::TextKind::Raw,
                    needs_translation: false,
                    source: None,
                    message: message.into(),
                    parameters: std::sync::Arc::from([]),
                    xuid: "".into(),
                    platform_chat_id: "".into(),
                    filtered_message: None,
                }),
            },
        )
        .unwrap();
    }

    #[test]
    fn presentation_fact_cache_reuses_unchanged_chat_and_skips_when_disabled() {
        let mut player = player_state::PlayerState::new(1);
        let mut ui = client_ui::test_support::inventory_session(&mut player);
        let mut cache = PresentationFactCache::default();

        assert!(cache.chat(false, Some(1), &ui).is_empty());

        push_chat(&mut ui, &mut player, 1, "gg");

        let first = cache.chat(true, Some(1), &ui);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].text, "gg");

        let second = cache.chat(true, Some(1), &ui);
        assert!(std::sync::Arc::ptr_eq(&first, &second));

        push_chat(&mut ui, &mut player, 2, "gf");

        let third = cache.chat(true, Some(1), &ui);
        assert!(!std::sync::Arc::ptr_eq(&first, &third));
        assert_eq!(third.len(), 2);
        assert_eq!(third[1].text, "gf");

        let switched_session = cache.chat(true, Some(2), &ui);
        assert!(!std::sync::Arc::ptr_eq(&third, &switched_session));
    }
}
