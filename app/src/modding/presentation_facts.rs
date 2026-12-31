//! Grant-scoped UI observations and frame cadence.
use super::{ModHosts, UiPresentationResource, UiRuntimeResource};
use bevy::{ecs::change_detection::Tick, prelude::*};
use std::{
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

/// Only active subscribers justify reading a native owner.
#[derive(Default)]
pub(super) struct Readers {
    pub player: bool,
    pub actors: bool,
    pub heads: bool,
    pub details: super::actor_details::Readers,
    pub terrain: bool,
}

impl Readers {
    /// Includes recovering instances, which may execute on this frame.
    pub(super) fn active(hosts: &ModHosts) -> Self {
        let mut reads = Self::default();
        for index in 0..hosts.host_count() {
            let host = hosts.host(index);
            if host.is_active() {
                let grants = host.grants();
                reads.player |= grants.player_state;
                reads.heads |= grants.players && (grants.hud || grants.controls);
                reads.actors |= grants.players || grants.entities;
                reads.details.include(grants, host.actor_imports());
                reads.terrain |= grants.terrain;
            }
        }
        reads
    }
}

type Snapshot<K, V> = Option<(K, V)>;

#[derive(Clone, Copy, PartialEq, Eq)]
struct PlayerKey {
    session: u64,
    dimension: i32,
    player_tick: Tick,
    selected_slot: Option<u8>,
    effects: Option<(Tick, Option<u64>)>,
}

struct PlayerSnapshot {
    key: PlayerKey,
    items: Weak<()>,
    value: Arc<mod_host::PlayerStateSnapshot>,
}

type HudKey = (u64, Option<u64>, u64, Tick);

/// One projection per source. A new session cannot inherit the previous session's rows.
#[derive(Default)]
pub(super) struct Snapshots {
    display: mod_host::display::DisplayCache,
    effects: Snapshot<(u64, u64), Vec<i32>>,
    font: Weak<assets::RuntimeFontCatalog>,
    icons: Option<Weak<client_ui::ui_runtime::presentation::ServerUiPack>>,
    chat: Snapshot<(u64, Option<u64>), Vec<mod_host::ObservedChatMessage>>,
    sidebar: Snapshot<(u64, u64, Tick), Option<mod_host::SidebarSnapshot>>,
    hud_presentation: Snapshot<HudKey, mod_host::ValidatedHudPresentation>,
    player_state: Option<PlayerSnapshot>,
}

/// Remembers empty results as well as successful projections.
fn cached<K: PartialEq, V>(slot: &mut Snapshot<K, V>, key: K, read: impl FnOnce() -> V) -> &V {
    if slot.as_ref().is_none_or(|(previous, _)| *previous != key) {
        *slot = Some((key, read()));
    }
    &slot.as_ref().expect("initialized snapshot").1
}

impl Snapshots {
    /// Language and icons belong to the UI, installed fonts to presentation.
    pub(super) fn invisible(
        &mut self,
        ui: &UiRuntimeResource,
        presentation: &UiPresentationResource,
    ) -> &[i32] {
        // A pack reload can install a font without advancing the presentation tick.
        let font = presentation.installed_font();
        let same_font = self
            .font
            .upgrade()
            .is_some_and(|old| Arc::ptr_eq(&old, font));
        if !same_font || self.icons.as_ref().map(Weak::as_ptr) != ui.server_ui().map(Arc::as_ptr) {
            self.icons = ui.server_ui().map(Arc::downgrade);
            self.font = Arc::downgrade(font);
            self.effects = None;
        }
        let key = (ui.session_id(), ui.item_name_generation());
        cached(&mut self.effects, key, || {
            let mut effects: Vec<_> = ui.invisible_effects(presentation).collect();
            effects.sort_unstable();
            effects.dedup();
            effects
        })
    }

    /// What the client shows in a live session, whatever owns input.
    /// Sample animations at the frame time even if a minimized window skipped UI preparation.
    pub(super) fn display(
        &mut self,
        now_millis: u64,
        scope: Option<(u64, i32)>,
        player: &player_state::PlayerState,
        ui: &UiRuntimeResource,
        presentation: &mut UiPresentationResource,
    ) -> Option<Arc<mod_host::display::Display>> {
        let texts = scope.map(|_| presentation.shown_texts(player, ui, now_millis));
        self.display.capture(
            scope,
            texts.unwrap_or_default(),
            scope.and_then(|_| presentation.shown_boss_bars(player, ui, now_millis)),
            ui.server_forms().active().map(|entry| {
                let id = entry.identity;
                (id.session, id.form_id, id.revision, &entry.json)
            }),
        )
    }

    /// Rechecks session ownership before reusing the last immutable projection.
    pub(super) fn player_state(
        &mut self,
        enabled: bool,
        gameplay: &super::gameplay::GameplayContext<'_>,
        player: &Res<'_, client_state::PlayerRuntime>,
        ui: &ResMut<'_, UiRuntimeResource>,
    ) -> Option<Arc<mod_host::PlayerStateSnapshot>> {
        let Some((session, authority)) = gameplay
            .live_authority(ui)
            .filter(|(session, _)| enabled && player.facts.session_id() == *session)
        else {
            self.player_state = None;
            return None;
        };
        // Effect anchors advance in real time, even when the simulation pauses.
        let now = gameplay.real_time.as_ref().map_or(0, |time| {
            u64::try_from(time.elapsed().as_millis()).unwrap_or(u64::MAX)
        });
        let key = PlayerKey {
            session,
            dimension: authority.current_dimension(),
            player_tick: player.last_changed(),
            selected_slot: player.selected_hotbar_slot(),
            effects: (!ui.gameplay_hud().effects().is_empty())
                .then(|| (ui.last_changed(), ui.estimated_server_tick(now))),
        };
        let items = authority.item_presentation_generation();
        if let Some(previous) = &self.player_state
            && previous.key == key
            && previous.items.as_ptr() == Arc::as_ptr(items)
        {
            return Some(previous.value.clone());
        }
        let value = Arc::new(client_extensions::modding::player_state::snapshot(
            authority, session, player, ui, now,
        )?);
        self.player_state = Some(PlayerSnapshot {
            key,
            items: Arc::downgrade(items),
            value: value.clone(),
        });
        Some(value)
    }

    /// Reuses validated rows while preserving the host's validation errors on a miss.
    pub(super) fn hud_presentation(
        &mut self,
        ui: &UiRuntimeResource,
        presentation: &mut ResMut<UiPresentationResource>,
        enabled: bool,
    ) -> anyhow::Result<mod_host::ValidatedHudPresentation> {
        if !enabled {
            self.chat = None;
            self.sidebar = None;
            self.hud_presentation = None;
            return Ok(Default::default());
        }
        let latest = ui.chat().observed_rows().next_back().map(|(id, _)| id);
        let key = (
            ui.session_id(),
            latest,
            ui.scoreboards().revision(),
            presentation.last_changed(),
        );
        if let Some((previous, hud)) = &self.hud_presentation
            && *previous == key
        {
            return Ok(hud.clone());
        }
        let (chat, sidebar) = self.hud(ui, presentation, key);
        let hud = mod_host::ValidatedHudPresentation::new(sidebar, chat)?;
        self.hud_presentation = Some((key, hud.clone()));
        Ok(hud)
    }

    /// The presentation change tick also covers scoreboard owner renames.
    fn hud(
        &mut self,
        ui: &UiRuntimeResource,
        presentation: &mut ResMut<UiPresentationResource>,
        (session, latest, revision, tick): HudKey,
    ) -> (
        &[mod_host::ObservedChatMessage],
        Option<&mod_host::SidebarSnapshot>,
    ) {
        let key = (session, revision, tick);
        let messages = cached(&mut self.chat, (session, latest), || chat_snapshot(ui));
        let sidebar = cached(&mut self.sidebar, key, || {
            presentation
                .bypass_change_detection()
                .sidebar_snapshot(ui)
                .map(|(title, rows)| mod_host::SidebarSnapshot {
                    title,
                    rows: rows
                        .into_iter()
                        .map(|(label, score)| mod_host::SidebarRow { label, score })
                        .collect(),
                })
        });
        (messages, sidebar.as_ref())
    }
}

#[derive(Default)]
pub(super) struct FrameRate {
    start: Option<Instant>,
    frames: u32,
    measured: Option<f32>,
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn idle_reads_reuse_rows_and_clear_or_disable_drops_them() {
        let mut world = World::new();
        world.insert_resource(UiRuntimeResource(client_ui::ui_runtime::UiRuntime::new(7)));
        world.insert_resource(UiPresentationResource(Box::new(
            client_ui::test_support::mini_hud_presentation(),
        )));
        world
            .run_system_cached(
                |mut ui: ResMut<UiRuntimeResource>,
                 mut presentation: ResMut<UiPresentationResource>| {
                    let mut snapshots = Snapshots::default();
                    ui.push_local_chat_line("one".into(), 1);
                    snapshots.invisible(&ui, &presentation);
                    snapshots
                        .hud_presentation(&ui, &mut presentation, true)
                        .unwrap();
                    assert_eq!(snapshots.chat.as_ref().unwrap().1[0].text, "one");
                    let (_, allocations) = test_alloc::count(|| {
                        snapshots.invisible(&ui, &presentation);
                        snapshots
                            .hud_presentation(&ui, &mut presentation, true)
                            .unwrap();
                    });
                    assert_eq!(allocations, 0);

                    ui.push_local_chat_line("two".into(), 2);
                    snapshots
                        .hud_presentation(&ui, &mut presentation, true)
                        .unwrap();
                    assert_eq!(snapshots.chat.as_ref().unwrap().1[1].text, "two");
                    ui.clear_chat_messages();
                    snapshots
                        .hud_presentation(&ui, &mut presentation, true)
                        .unwrap();
                    assert!(snapshots.chat.as_ref().unwrap().1.is_empty());
                    ui.push_local_chat_line("three".into(), 3);
                    snapshots
                        .hud_presentation(&ui, &mut presentation, false)
                        .unwrap();
                    assert!(snapshots.chat.is_none() && snapshots.sidebar.is_none());
                    snapshots
                        .hud_presentation(&ui, &mut presentation, true)
                        .unwrap();
                    assert_eq!(snapshots.chat.as_ref().unwrap().1[0].text, "three");
                },
            )
            .unwrap();
    }

    #[test]
    fn invisible_effects_follow_language_icon_and_font_replacements_within_one_tick() {
        use client_ui::ui_runtime::presentation::{ServerUiPack, SessionGlyphSheets};
        let mut world = World::new();
        world.insert_resource(UiPresentationResource(Box::new(
            client_ui::test_support::mini_hud_presentation(),
        )));
        world
            .run_system_cached(|mut presentation: ResMut<UiPresentationResource>| {
                let mut ui = UiRuntimeResource(client_ui::ui_runtime::UiRuntime::new(7));
                let mut snapshots = Snapshots::default();
                ui.set_server_lang(assets::ServerLangOverlay::from_layers([
                    "potion.nightVision=§r\n",
                ]));
                assert!(snapshots.invisible(&ui, &presentation).is_empty());
                ui.set_server_ui(Some(Arc::new(ServerUiPack {
                    blank_effect_icons: [16].into(),
                    ..Default::default()
                })));
                assert_eq!(snapshots.invisible(&ui, &presentation), [16]);
                ui.set_server_lang(assets::ServerLangOverlay::from_layers([
                    "potion.nightVision=0\n",
                ]));
                assert!(snapshots.invisible(&ui, &presentation).is_empty());

                let blank = assets::CellGlyph {
                    authored: true,
                    codepoint: '0',
                    size: [0; 2],
                    rgba8: Arc::default(),
                    bearing: [0; 2],
                    advance_64: 64,
                    draw_size_64: [0; 2],
                };
                ui.set_session_glyphs(Some(Arc::new(SessionGlyphSheets::new(vec![blank]))));
                assert!(snapshots.invisible(&ui, &presentation).is_empty());
                presentation
                    .bypass_change_detection()
                    .prepare_nametag_layout(&ui);
                assert_eq!(snapshots.invisible(&ui, &presentation), [16]);
            })
            .unwrap();
    }

    #[test]
    fn empty_projections_are_cached_only_within_their_revision_and_session() {
        let mut cache = None;
        assert_eq!(cached(&mut cache, (7, 0), || None), &None::<u32>);
        assert_eq!(
            cached(&mut cache, (7, 0), || panic!("duplicate read")),
            &None
        );
        assert_eq!(cached(&mut cache, (7, 1), || Some(3)), &Some(3));
        assert_eq!(cached(&mut cache, (8, 1), || None), &None);
    }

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
}
