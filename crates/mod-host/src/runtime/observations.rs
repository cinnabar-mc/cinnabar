//! Validation and publication of host-owned callback observations.

use super::*;

use crate::module_observations::ModuleObservations;

/// Validated sidebar and chat slices retained across frames when neither changes.
#[derive(Clone, Default)]
pub struct ValidatedHudPresentation {
    sidebar: Option<Sidebar>,
    chat: Arc<[crate::ObservedChatMessage]>,
}

impl ValidatedHudPresentation {
    /// Bounds all sidebar and chat text and verifies chat ordering once before sharing.
    pub fn new(
        sidebar: Option<&crate::SidebarSnapshot>,
        chat: &[crate::ObservedChatMessage],
    ) -> Result<Self> {
        anyhow::ensure!(
            sidebar.is_none_or(|s| s.rows.len() <= 15
                && s.title.len() <= ui::mod_hud::MAX_OBSERVED_TEXT_BYTES
                && s.rows
                    .iter()
                    .all(|r| r.label.len() <= ui::mod_hud::MAX_OBSERVED_TEXT_BYTES)),
            "invalid sidebar observation"
        );
        anyhow::ensure!(
            chat.len() <= ui::mod_hud::MAX_OBSERVED_CHAT_MESSAGES
                && chat
                    .iter()
                    .all(|m| m.text.len() <= ui::mod_hud::MAX_OBSERVED_TEXT_BYTES)
                && chat
                    .windows(2)
                    .all(|pair| pair[0].sequence < pair[1].sequence),
            "invalid chat observation"
        );
        Ok(Self {
            sidebar: sidebar.map(|sidebar| Sidebar {
                title: sidebar.title.as_str().into(),
                rows: sidebar.rows.as_slice().into(),
            }),
            chat: chat.into(),
        })
    }
}

/// Validated once, then borrowed by each host before its callback.
#[derive(Default)]
pub struct FrameObservations {
    presentation: Presentation,
    modules: ModuleObservations,
}

impl FrameObservations {
    /// Validates changing native facts and shares the prevalidated HUD rows.
    pub fn new(
        world: Option<crate::WorldObservation>,
        fps: Option<f32>,
        hud: ValidatedHudPresentation,
        modules: ModuleObservations,
    ) -> Result<Self> {
        let presentation = Presentation::new(world, fps, hud)?;
        crate::module_observations::validate(&modules)?;
        Ok(Self {
            presentation,
            modules,
        })
    }
}

impl crate::ModHost {
    /// Supplies what the live session shows to event callbacks delivered before this frame's
    /// observations. Finishing the frame releases it.
    pub fn observe_display(
        &mut self,
        scope: Option<(u64, i32)>,
        display: Option<Arc<crate::display::Display>>,
    ) {
        let state = self.instance.store.data_mut();
        state.player_state.set_event_display(scope, display);
    }

    /// Event actors arrive after the screen's display has already been fenced to its world.
    pub fn observe_event_actors(&mut self, rows: ModuleObservations) -> Result<()> {
        self.instance
            .store
            .data_mut()
            .player_state
            .set_event_actors(rows)
    }

    /// Whether a running component can consume the given kind of body pose.
    pub fn reads_actor_bones(&self, player: bool) -> bool {
        self.is_active()
            && self.instance.store.data().player_state.imports_bones
            && if player {
                self.grants().players
            } else {
                self.grants().entities
            }
    }

    /// Installs this frame's observations while keeping session and grant checks host-local.
    pub fn observe_shared(&mut self, frame: &FrameObservations) {
        self.instance.publish_presentation(&frame.presentation);
        let mut facts = frame.modules.clone();
        if facts.actor_bones.is_some()
            && !(self.reads_actor_bones(true) || self.reads_actor_bones(false))
        {
            facts.actor_bones = None;
        }
        self.instance.publish_modules(facts);
    }
}

#[derive(Default)]
struct Presentation {
    world: Option<crate::WorldObservation>,
    fps: Option<f32>,
    sidebar: Option<Sidebar>,
    chat: Arc<[crate::ObservedChatMessage]>,
}

#[derive(Clone)]
pub(super) struct Sidebar {
    pub(super) title: Arc<str>,
    pub(super) rows: Arc<[crate::SidebarRow]>,
}

impl Presentation {
    /// Validates world and frame-rate facts before publishing them alongside the HUD.
    fn new(
        world: Option<crate::WorldObservation>,
        fps: Option<f32>,
        hud: ValidatedHudPresentation,
    ) -> Result<Self> {
        anyhow::ensure!(
            world.as_ref().is_none_or(|w| w.session != 0
                && !w.world.is_empty()
                && w.world.len() <= mod_api::MAX_WORLD_IDENTITY_BYTES
                && !w.world.chars().any(char::is_control)
                && [w.position.0, w.position.1, w.position.2]
                    .iter()
                    .all(|v| v.is_finite())),
            "invalid world observation"
        );
        anyhow::ensure!(
            fps.is_none_or(|value| value.is_finite() && (0.0..=100000.0).contains(&value)),
            "invalid frame observation"
        );
        Ok(Self {
            world,
            fps,
            sidebar: hud.sidebar,
            chat: hud.chat,
        })
    }
}

impl Instance {
    /// Validates a standalone host's presentation before publishing it.
    pub(crate) fn observe_presentation(
        &mut self,
        world: Option<crate::WorldObservation>,
        fps: Option<f32>,
        sidebar: Option<crate::SidebarSnapshot>,
        chat: Vec<crate::ObservedChatMessage>,
    ) -> Result<()> {
        let hud = ValidatedHudPresentation::new(sidebar.as_ref(), &chat)?;
        let presentation = Presentation::new(world, fps, hud)?;
        self.publish_presentation(&presentation);
        Ok(())
    }

    /// A suspended guest must never resume with a different observed session.
    fn publish_presentation(&mut self, presentation: &Presentation) {
        let session = presentation.world.as_ref().map(|world| world.session);
        if self
            .continuation
            .as_ref()
            .is_some_and(|call| call.observed_world != session)
        {
            self.cancel_continuation();
        }
        let state = self.store.data_mut();
        if state.world_output_available() {
            self.world_entry.observe(session);
        }
        state.player_state.world = presentation.world.clone();
        state.player_state.fps = presentation.fps;
        state.player_state.sidebar = presentation.sidebar.clone();
        state.player_state.chat = presentation.chat.clone();
    }

    /// Validates native cosmetic facts before exposing any current callback data.
    pub(crate) fn observe_modules(
        &mut self,
        observations: crate::module_observations::ModuleObservations,
    ) -> Result<()> {
        crate::module_observations::validate(&observations)?;
        self.publish_modules(observations);
        Ok(())
    }

    /// Replaces event observations before the frame's player snapshot arrives.
    fn publish_modules(&mut self, observations: ModuleObservations) {
        self.store.data_mut().player_state.set_modules(observations);
    }

    /// Records the last laid-out HUD root and vanilla element states for later reads.
    pub(crate) fn observe_hud(
        &mut self,
        viewport: Option<ui::mod_hud::HudViewport>,
        elements: ui::mod_hud::ElementStates,
    ) {
        let hud = &mut self.store.data_mut().hud;
        hud.viewport = viewport.filter(|viewport| viewport.valid());
        hud.elements = elements.map(ui::mod_hud::ElementState::sanitized);
    }

    /// Records this mod's open panel's last press on a declared control, for `panel.read-press`.
    pub(crate) fn observe_panel_press(
        &mut self,
        press: Option<ui::mod_hud::PanelPress>,
        fresh: bool,
    ) {
        let controls = &mut self.store.data_mut().controls;
        controls.press = press.filter(|press| {
            press
                .rect
                .iter()
                .chain(&press.to_local)
                .all(|value| value.is_finite())
                && press.rect[2] >= 0.
                && press.rect[3] >= 0.
        });
        controls.fresh_press = fresh && controls.press.is_some();
    }

    /// Records where the host last laid out this mod's open panel, for `panel.read-layout`.
    pub(crate) fn observe_panel_layout(&mut self, layout: Option<ui::mod_hud::PanelLayout>) {
        self.store.data_mut().controls.layout = layout.filter(|layout| layout.valid());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::cinnabar::extension::player_state::Host as _;

    #[test]
    fn hosts_and_suspended_transactions_share_rows_but_keep_grants_and_lifetimes() {
        let directory = tempfile::tempdir().unwrap();
        let load = |players| {
            crate::ModHost::load_snapshot_with_grants(
                &directory.path().join("shared.wat"),
                crate::tests::fixture("", "shared").as_bytes(),
                ModGrants {
                    players,
                    player_state: true,
                    ..Default::default()
                },
            )
            .unwrap()
        };
        let mut first = load(true);
        let mut second = load(false);
        let sidebar = crate::SidebarSnapshot {
            title: "title".into(),
            rows: vec![crate::SidebarRow {
                label: "row".into(),
                score: 1,
            }],
        };
        let frame = FrameObservations::new(
            None,
            None,
            ValidatedHudPresentation::new(
                Some(&sidebar),
                &[crate::ObservedChatMessage {
                    sequence: 1,
                    text: "line".into(),
                }],
            )
            .unwrap(),
            crate::module_observations::tests::facts(),
        )
        .unwrap();
        first.observe_shared(&frame);
        second.observe_shared(&frame);
        let mut frozen = first.instance.store.data().frame_transaction();
        for host in [&first, &second] {
            let state = &host.instance.store.data().player_state;
            assert!(Arc::ptr_eq(
                &state.observations.actors,
                &frozen.player_state.observations.actors
            ));
            assert!(Arc::ptr_eq(&state.chat, &frozen.player_state.chat));
            assert!(Arc::ptr_eq(
                &state.sidebar.as_ref().unwrap().rows,
                &frozen.player_state.sidebar.as_ref().unwrap().rows
            ));
        }
        assert!(
            second
                .instance
                .store
                .data_mut()
                .read_actors()
                .unwrap()
                .is_err()
        );
        first.instance.finish_frame();
        let cleared = first.instance.store.data_mut();
        assert!(cleared.read_actors().unwrap().unwrap().is_empty());
        assert!(cleared.read_sidebar().unwrap().unwrap().is_none());
        assert!(cleared.read_chat(0, 1).unwrap().unwrap().is_empty());
        assert_eq!(frozen.read_actors().unwrap().unwrap().len(), 1);
        assert_eq!(frozen.read_sidebar().unwrap().unwrap(), Some(sidebar));
        assert_eq!(frozen.read_chat(0, 1).unwrap().unwrap()[0].text, "line");
    }

    /// Retained facts of an earlier session or dimension read as absent beside the current one.
    #[test]
    fn local_facts_of_another_session_or_dimension_are_absent() {
        let directory = tempfile::tempdir().unwrap();
        let mut host = crate::ModHost::load_snapshot_with_grants(
            &directory.path().join("fenced.wat"),
            crate::tests::fixture("", "fenced").as_bytes(),
            ModGrants {
                player_state: true,
                ..Default::default()
            },
        )
        .unwrap();
        let world = crate::WorldObservation {
            session: 7,
            world: "remote:example:19132".into(),
            dimension: 2,
            position: (0., 0., 0.),
            alive: true,
            runtime_id: 1,
        };
        let snapshot = crate::PlayerStateSnapshot {
            session: 7,
            dimension: 2,
            selected_slot: None,
            inventory: Vec::new(),
            armor: Vec::new(),
            offhand: crate::PlayerStateSlot {
                known: false,
                item: None,
            },
            effects: Vec::new(),
        };
        // A session without a world identity is known only from the callback's snapshot.
        for (world, snapshot) in [(Some(world), None), (None, Some(snapshot)), (None, None)] {
            let live = world.is_some() || snapshot.is_some();
            for (session, dimension) in [(7, 2), (6, 2), (7, 0)] {
                let facts = ModuleObservations {
                    display: crate::display::DisplayCache::default().capture(
                        Some((session, dimension)),
                        Default::default(),
                        None,
                        None,
                    ),
                    attributes: Some(Arc::new(crate::Attributes {
                        session,
                        dimension,
                        rows: Vec::new(),
                    })),
                    abilities: Some(Arc::new(crate::Abilities {
                        session,
                        dimension,
                        game_mode: None,
                        names: Vec::new(),
                    })),
                    movement_states: Some(Arc::new(crate::MovementStates {
                        session,
                        dimension,
                        names: Vec::new(),
                    })),
                    ..Default::default()
                };
                let frame =
                    FrameObservations::new(world.clone(), None, Default::default(), facts).unwrap();
                host.begin_frame();
                host.observe_shared(&frame);
                let state = host.instance.store.data_mut();
                state.player_state.set_snapshot(snapshot.clone()).unwrap();
                let present = live && (session, dimension) == (7, 2);
                assert_eq!(
                    state.read_display_revision().unwrap().unwrap().is_some(),
                    present
                );
                assert_eq!(state.read_attributes().unwrap().unwrap().is_some(), present);
                assert_eq!(state.read_abilities().unwrap().unwrap().is_some(), present);
                assert_eq!(
                    state.read_movement_states().unwrap().unwrap().is_some(),
                    present
                );
            }
        }
    }
}
