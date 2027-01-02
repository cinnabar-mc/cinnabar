//! Bounded, read-only local player facts with callback-scoped reads and exact content tokens.

use super::{State, cinnabar, observations::Sidebar};
use crate::{PlayerStateItem, PlayerStateSlot, PlayerStateSnapshot};
use anyhow::{Result, bail, ensure};
use mod_api::{
    MAX_ITEM_IDENTIFIER_BYTES, MAX_PLAYER_STATE_EFFECTS, PLAYER_STATE_ARMOR_SLOTS,
    PLAYER_STATE_INVENTORY_SLOTS,
};
use std::sync::{Arc, Weak};

#[path = "player_state/bones.rs"]
mod bones;
#[path = "player_state/local_facts.rs"]
pub(super) mod local_facts;
#[path = "player_state/split.rs"]
mod split;

#[derive(Default)]
pub(super) struct PlayerState {
    pub snapshot: Option<Arc<PlayerStateSnapshot>>,
    comparison_snapshot: Option<Arc<PlayerStateSnapshot>>,
    /// Immutable snapshot already checked by [`validate`], skipping repeat scans when shared.
    last_validated: Option<Weak<PlayerStateSnapshot>>,
    comparison_revision: u64,
    current_revision: Option<u64>,
    revision: u64,
    pub(super) imports_bones: bool,
    reads: u32,
    selected_slot_reads: u32,
    display_reads: u32,
    event_display: Option<Arc<crate::display::Display>>,
    split: split::SplitState,
    pub observations: crate::module_observations::ModuleObservations,
    pub world: Option<crate::WorldObservation>,
    pub fps: Option<f32>,
    pub sidebar: Option<Sidebar>,
    pub chat: Arc<[crate::ObservedChatMessage]>,
}

impl PlayerState {
    /// Freezes import reads and starts empty writes without copying committed output ownership.
    pub(super) fn transaction(&self) -> Self {
        Self {
            snapshot: self.snapshot.clone(),
            comparison_snapshot: None,
            last_validated: None,
            comparison_revision: 0,
            current_revision: self.current_revision,
            revision: 0,
            imports_bones: self.imports_bones,
            reads: 0,
            selected_slot_reads: 0,
            display_reads: 0,
            event_display: self.event_display.clone(),
            split: self.split.transaction(),
            observations: self.observations.clone(),
            world: self.world.clone(),
            fps: self.fps,
            sidebar: self.sidebar.clone(),
            chat: self.chat.clone(),
        }
    }

    /// Retains the guest's comparison tokens without replacing current native observations.
    pub(super) fn accept_reads(&mut self, transaction: Self) {
        if let Some(snapshot) = transaction.comparison_snapshot {
            self.comparison_snapshot = Some(snapshot);
            self.comparison_revision = transaction.comparison_revision;
        }
        self.split = transaction.split;
        self.split.begin_frame();
    }

    /// Clears current reads without discarding the exact observation used for change detection.
    pub fn begin_frame(&mut self) {
        self.snapshot = None;
        self.current_revision = None;
        self.reads = 0;
        self.selected_slot_reads = 0;
        self.display_reads = 0;
        self.split.begin_frame();
    }

    /// Renews allowances scoped to one callback rather than one frame.
    pub fn begin_callback(&mut self) {
        self.selected_slot_reads = 0;
        self.display_reads = 0;
    }

    /// A weak reference keeps the allocation's identity unique without retaining its contents.
    pub(super) fn validate_shared(
        &mut self,
        snapshot: Option<&Arc<PlayerStateSnapshot>>,
    ) -> Result<()> {
        if let Some(value) = snapshot
            && self
                .last_validated
                .as_ref()
                .is_none_or(|last| last.as_ptr() != Arc::as_ptr(value))
        {
            validate(Some(value))?;
            self.last_validated = Some(Arc::downgrade(value));
        }
        Ok(())
    }

    #[cfg(test)]
    /// Compares validated callback facts with the last snapshot imported by the guest.
    pub fn set_snapshot(&mut self, snapshot: Option<PlayerStateSnapshot>) -> Result<()> {
        self.set_shared_snapshot(snapshot.map(Arc::new))
    }

    /// Compares validated shared callback facts without cloning or deep-comparing unchanged arcs.
    pub fn set_shared_snapshot(
        &mut self,
        snapshot: Option<Arc<PlayerStateSnapshot>>,
    ) -> Result<()> {
        // Deferred screen events finish before observe_frame installs this snapshot.
        // Only the live frame scope can authorize display reads from here onward.
        self.event_display = None;
        self.split.begin_frame();
        let Some(snapshot) = snapshot else {
            self.snapshot = None;
            self.current_revision = None;
            return Ok(());
        };
        if self
            .comparison_snapshot
            .as_ref()
            .is_some_and(|previous| Arc::ptr_eq(previous, &snapshot) || **previous == *snapshot)
        {
            self.current_revision = Some(self.comparison_revision);
            self.snapshot.clone_from(&self.comparison_snapshot);
        } else {
            self.advance_revision()?;
            self.current_revision = Some(self.revision);
            self.snapshot = Some(snapshot);
        }
        Ok(())
    }

    /// Releases current and comparison facts after failure or loss of the instance.
    pub fn revoke(&mut self) {
        self.begin_frame();
        self.comparison_snapshot = None;
        self.last_validated = None;
        self.split.equipment = None;
        self.split.effects = None;
        self.clear_presentation();
    }

    /// Removes callback-only presentation data after successful dispatch or revocation.
    pub fn clear_presentation(&mut self) {
        self.event_display = None;
        self.observations = Default::default();
        self.world = None;
        self.fps = None;
        self.sidebar = None;
        self.chat = Arc::default();
    }

    /// Screen events run before the frame installs a world or player snapshot.
    pub fn set_event_display(
        &mut self,
        scope: Option<(u64, i32)>,
        display: Option<Arc<crate::display::Display>>,
    ) {
        self.observations.display = None;
        self.event_display = display.filter(|display| Some(display.scope) == scope);
    }

    /// Frame reads use the session carried by the world or the local player snapshot.
    pub fn set_modules(&mut self, observations: crate::module_observations::ModuleObservations) {
        self.observations = observations;
    }

    /// Only update the actor rows used by screen events. Other event inputs have
    /// their own publication order and are replaced together at the next frame.
    pub fn set_event_actors(
        &mut self,
        rows: crate::module_observations::ModuleObservations,
    ) -> Result<()> {
        crate::module_observations::validate(&rows)?;
        self.observations.actor_lives = rows.actor_lives;
        self.observations.actor_details = rows.actor_details;
        self.observations.actor_bones = rows.actor_bones;
        Ok(())
    }

    /// Advances an instance-scoped content revision without wrapping the counter.
    fn advance_revision(&mut self) -> Result<()> {
        let Some(revision) = self.revision.checked_add(1) else {
            self.revoke();
            bail!("player-state revision exhausted");
        };
        self.revision = revision;
        Ok(())
    }

    /// The observed world's session and dimension. A session without a stable world identity
    /// has no world observation, so the callback's own snapshot supplies them.
    fn live_scope(&self) -> Option<(u64, i32)> {
        self.world
            .as_ref()
            .map(|world| (world.session, world.dimension))
            .or_else(|| {
                self.snapshot
                    .as_deref()
                    .map(|snapshot| (snapshot.session, snapshot.dimension))
            })
    }

    /// Full snapshot and revision imports consume the same callback read allowance.
    fn read_budget(&mut self) -> Result<()> {
        self.reads += 1;
        if self.reads > mod_api::MAX_PLAYER_STATE_READS {
            bail!("player-state read budget exhausted");
        }
        Ok(())
    }
}

fn valid_item(item: &PlayerStateItem) -> bool {
    item.network_id != 0
        && item.count > 0
        && item.identifier.as_ref().is_none_or(|identifier| {
            !identifier.is_empty()
                && identifier.len() <= MAX_ITEM_IDENTIFIER_BYTES
                && !identifier.chars().any(char::is_control)
        })
        && item.max_durability != Some(0)
}

fn valid_slot(slot: &PlayerStateSlot) -> bool {
    slot.item
        .as_ref()
        .is_none_or(|item| slot.known && valid_item(item))
}

/// Reject an invalid app payload before any facts cross the guest boundary.
pub(super) fn validate(snapshot: Option<&PlayerStateSnapshot>) -> Result<()> {
    let Some(snapshot) = snapshot else {
        return Ok(());
    };
    ensure!(
        snapshot.inventory.len() == PLAYER_STATE_INVENTORY_SLOTS
            && snapshot.armor.len() == PLAYER_STATE_ARMOR_SLOTS
            && snapshot.effects.len() <= MAX_PLAYER_STATE_EFFECTS,
        "invalid player-state snapshot lengths"
    );
    ensure!(
        snapshot.selected_slot.is_none_or(|slot| slot < 9)
            && snapshot.inventory.iter().all(valid_slot)
            && snapshot.armor.iter().all(valid_slot)
            && valid_slot(&snapshot.offhand)
            && snapshot
                .effects
                .iter()
                .all(|effect| { effect.effect_id > 0 && effect.remaining_ticks != Some(0) })
            && snapshot
                .effects
                .windows(2)
                .all(|pair| pair[0].effect_id < pair[1].effect_id),
        "invalid player-state item, selection or effect"
    );
    Ok(())
}

impl State {
    /// Charge all display imports together, including cheap revision checks.
    fn display(&mut self) -> Result<Result<Option<&crate::display::Display>, String>> {
        let player = &mut self.player_state;
        ensure!(
            player.display_reads < mod_api::MAX_DISPLAY_READS,
            "display read budget exhausted"
        );
        player.display_reads += 1;
        if !self.grants.player_state {
            return Ok(Err("player-state capability denied".into()));
        }
        Ok(Ok(player.event_display.as_deref().or_else(|| {
            player
                .observations
                .display
                .as_deref()
                .filter(|display| Some(display.scope) == player.live_scope())
        })))
    }

    /// Charges the shared allowance and resolves only admitted IDs of a granted kind.
    fn read_admitted<T>(
        &mut self,
        runtime_ids: Vec<u64>,
        read: impl Fn(
            crate::module_observations::ActorLifeObservation,
            &crate::module_observations::ModuleObservations,
        ) -> Option<T>,
    ) -> Result<Result<Vec<Option<T>>, String>> {
        self.player_state.read_budget()?;
        if runtime_ids.len() > mod_api::MAX_ACTOR_LIFE_READS {
            return Ok(Err("actor read exceeds bounds".into()));
        }
        if !self.grants.players && !self.grants.entities {
            return Ok(Err("actor observation capability denied".into()));
        }
        let lives = &self.player_state.observations.actor_lives;
        Ok(Ok(runtime_ids
            .into_iter()
            .map(|runtime_id| {
                let index = lives
                    .binary_search_by_key(&runtime_id, |observed| observed.runtime_id)
                    .ok()?;
                let observed = lives[index];
                let granted = if observed.player {
                    self.grants.players
                } else {
                    self.grants.entities
                };
                if granted {
                    read(observed, &self.player_state.observations)
                } else {
                    None
                }
            })
            .collect()))
    }

    /// Applies the combat stream's grants to both events and their retained lives.
    fn can_read_combat(&self, event: &crate::CombatObservation) -> bool {
        event.local
            || event.kind == crate::CombatKind::AttackAdmitted
            || if event.player {
                self.grants.players
            } else {
                self.grants.entities
            }
    }

    /// Charges one shared read and selects authorized rows before applying the caller's bound.
    fn read_actor_observations(
        &mut self,
        limit: u32,
    ) -> Result<Result<impl Iterator<Item = &crate::ObservedActor>, String>> {
        self.player_state.read_budget()?;
        if limit == 0 || limit as usize > mod_api::MAX_OBSERVED_ACTORS {
            return Ok(Err("actor observation limit exceeds bounds".into()));
        }
        if !self.grants.players && !self.grants.entities {
            return Ok(Err("actor observation capability denied".into()));
        }
        let players = self.grants.players;
        let entities = self.grants.entities;
        Ok(Ok(self
            .player_state
            .observations
            .actors
            .iter()
            .filter(move |actor| {
                if actor.actor.player {
                    players
                } else {
                    entities
                }
            })
            .take(limit as usize)))
    }
}

impl cinnabar::extension::player_state::Host for State {
    fn read_motion(&mut self) -> Result<Result<Option<crate::MotionObservation>, String>> {
        self.player_state.read_budget()?;
        if !self.grants.player_state {
            return Ok(Err("player-state capability denied".into()));
        }
        Ok(Ok(self.player_state.observations.motion))
    }
    fn read_vitals(&mut self) -> Result<Result<Option<crate::VitalsObservation>, String>> {
        self.player_state.read_budget()?;
        if !self.grants.player_state {
            return Ok(Err("player-state capability denied".into()));
        }
        Ok(Ok(self.player_state.observations.vitals))
    }
    fn read_attributes(&mut self) -> Result<Result<Option<crate::Attributes>, String>> {
        Ok(self
            .local_attributes()?
            .map(|record| record.as_deref().cloned()))
    }
    fn read_abilities(&mut self) -> Result<Result<Option<crate::Abilities>, String>> {
        Ok(self
            .local_abilities()?
            .map(|record| record.as_deref().cloned()))
    }
    fn read_movement_states(&mut self) -> Result<Result<Option<crate::MovementStates>, String>> {
        Ok(self
            .local_movement_states()?
            .map(|record| record.as_deref().cloned()))
    }
    fn read_ping(&mut self) -> Result<Result<Option<u32>, String>> {
        self.player_state.read_budget()?;
        if !self.grants.player_state {
            return Ok(Err("player-state capability denied".into()));
        }
        Ok(Ok(self.player_state.observations.ping_ms))
    }
    fn read_actors(&mut self) -> Result<Result<Vec<crate::ActorObservation>, String>> {
        Ok(self
            .read_actor_observations(mod_api::MAX_READ_ACTORS as u32)?
            .map(|actors| actors.map(|observed| observed.actor.clone()).collect()))
    }
    fn read_actors_limited(
        &mut self,
        limit: u32,
    ) -> Result<Result<Vec<crate::ObservedActor>, String>> {
        Ok(self
            .read_actor_observations(limit)?
            .map(|actors| actors.cloned().collect()))
    }
    fn read_actor_bones(
        &mut self,
        runtime_ids: Vec<u64>,
        names: Vec<String>,
    ) -> Result<Result<Vec<Option<Vec<cinnabar::extension::player_state::ActorBone>>>, String>>
    {
        self.player_state.read_budget()?;
        Ok(bones::read(self, runtime_ids, names))
    }
    fn read_player_heads(&mut self, runtime_ids: Vec<u64>) -> Result<Result<Vec<bool>, String>> {
        self.player_state.read_budget()?;
        if !self.grants.players || !(self.grants.hud || self.grants.controls) {
            return Ok(Err("player head capability denied".into()));
        }
        if runtime_ids.len() > mod_api::MAX_PLAYER_HEADS {
            return Ok(Err("player head read exceeds bounds".into()));
        }
        let lives = &self.player_state.observations.actor_lives;
        Ok(Ok(runtime_ids
            .into_iter()
            .map(|id| {
                lives
                    .binary_search_by_key(&id, |row| row.runtime_id)
                    .is_ok_and(|i| lives[i].player && lives[i].head_available)
            })
            .collect()))
    }
    fn read_actor_lives(
        &mut self,
        runtime_ids: Vec<u64>,
    ) -> Result<Result<Vec<Option<crate::ActorLife>>, String>> {
        self.read_admitted(runtime_ids, |row, _| Some(row.life))
    }

    fn read_actor_equipment(
        &mut self,
        runtime_ids: Vec<u64>,
    ) -> Result<Result<Vec<Option<crate::ActorEquipment>>, String>> {
        self.read_admitted(runtime_ids, |row, facts| {
            let equipment = facts
                .actor_details
                .as_ref()?
                .get(&row.runtime_id)?
                .equipment
                .as_ref()?;
            let valid = [
                &equipment.main_hand,
                &equipment.offhand,
                &equipment.helmet,
                &equipment.chestplate,
                &equipment.leggings,
                &equipment.boots,
                &equipment.body,
            ]
            .into_iter()
            .all(valid_slot);
            valid.then(|| equipment.clone())
        })
    }

    fn read_actor_effects(
        &mut self,
        runtime_ids: Vec<u64>,
    ) -> Result<Result<Vec<Option<Vec<crate::ActorEffect>>>, String>> {
        self.read_admitted(runtime_ids, |row, facts| {
            facts
                .actor_details
                .as_ref()?
                .get(&row.runtime_id)?
                .effects
                .as_ref()
                .filter(|effects| effects.len() <= mod_api::MAX_ACTOR_EFFECTS)
                .cloned()
        })
    }

    fn read_combat(
        &mut self,
        after: u64,
        limit: u32,
    ) -> Result<Result<Vec<crate::CombatObservation>, String>> {
        self.player_state.read_budget()?;
        if !self.grants.player_state {
            return Ok(Err("player-state capability denied".into()));
        }
        if limit == 0 || limit as usize > mod_api::MAX_COMBAT_READ_EVENTS {
            return Ok(Err("combat import limit exceeds bounds".into()));
        }
        Ok(Ok(self
            .player_state
            .observations
            .combat
            .iter()
            .map(|recorded| &recorded.event)
            .filter(|event| event.sequence > after && self.can_read_combat(event))
            .take(limit as usize)
            .copied()
            .collect()))
    }

    fn read_combat_lives(
        &mut self,
        sequences: Vec<u64>,
    ) -> Result<Result<Vec<Option<u64>>, String>> {
        self.player_state.read_budget()?;
        if !self.grants.player_state {
            return Ok(Err("player-state capability denied".into()));
        }
        if sequences.len() > mod_api::MAX_COMBAT_LIFE_READS {
            return Ok(Err("combat life read exceeds bounds".into()));
        }
        let history = &self.player_state.observations.combat;
        Ok(Ok(sequences
            .into_iter()
            .map(|sequence| {
                let index = history
                    .binary_search_by_key(&sequence, |recorded| recorded.event.sequence)
                    .ok()?;
                let recorded = &history[index];
                self.can_read_combat(&recorded.event)
                    .then_some(recorded.life)
                    .flatten()
            })
            .collect()))
    }

    fn read_chat(
        &mut self,
        after: u64,
        limit: u32,
    ) -> Result<Result<Vec<crate::ObservedChatMessage>, String>> {
        self.player_state.read_budget()?;
        if !self.grants.player_state {
            return Ok(Err("player-state capability denied".into()));
        }
        if limit == 0 || limit as usize > ui::mod_hud::MAX_CHAT_READ_MESSAGES {
            return Ok(Err("chat import limit exceeds bounds".into()));
        }
        Ok(Ok(self
            .player_state
            .chat
            .iter()
            .filter(|m| m.sequence > after)
            .take(limit as usize)
            .cloned()
            .collect()))
    }
    fn read_world(&mut self) -> Result<Result<Option<crate::WorldObservation>, String>> {
        self.player_state.read_budget()?;
        if !self.grants.player_state {
            return Ok(Err("player-state capability denied".into()));
        }
        Ok(Ok(self.player_state.world.clone()))
    }
    fn read_fps(&mut self) -> Result<Result<Option<f32>, String>> {
        self.player_state.read_budget()?;
        if !self.grants.player_state {
            return Ok(Err("player-state capability denied".into()));
        }
        Ok(Ok(self.player_state.fps))
    }
    fn read_display_revision(&mut self) -> Result<Result<Option<u64>, String>> {
        Ok(self.display()?.map(|d| d.map(|display| display.revision)))
    }
    fn read_display_texts(&mut self) -> Result<Result<Vec<crate::DisplayText>, String>> {
        Ok(self
            .display()?
            .map(|d| d.map_or_else(Vec::new, crate::display::Display::texts)))
    }
    fn read_boss_bars(&mut self) -> Result<Result<Vec<crate::BossBar>, String>> {
        Ok(self
            .display()?
            .map(|d| d.map_or_else(Vec::new, crate::display::Display::bars)))
    }
    fn read_open_form(&mut self) -> Result<Result<Option<crate::OpenForm>, String>> {
        Ok(self
            .display()?
            .map(|d| d.and_then(crate::display::Display::form)))
    }
    fn read_sidebar(&mut self) -> Result<Result<Option<crate::SidebarSnapshot>, String>> {
        self.player_state.read_budget()?;
        if !self.grants.player_state {
            return Ok(Err("player-state capability denied".into()));
        }
        Ok(Ok(self.player_state.sidebar.as_ref().map(|sidebar| {
            crate::SidebarSnapshot {
                title: sidebar.title.to_string(),
                rows: sidebar.rows.to_vec(),
            }
        })))
    }
    fn read_snapshot(&mut self) -> Result<Result<Option<PlayerStateSnapshot>, String>> {
        self.player_state.read_budget()?;
        if !self.grants.player_state {
            return Ok(Err("player-state capability denied".into()));
        }
        if let Some(snapshot) = self.player_state.snapshot.as_ref() {
            self.player_state.comparison_snapshot = Some(Arc::clone(snapshot));
            self.player_state.comparison_revision = self
                .player_state
                .current_revision
                .expect("a current player-state snapshot has a revision");
        }
        Ok(Ok(self.player_state.snapshot.as_deref().cloned()))
    }

    fn read_revisions(
        &mut self,
    ) -> Result<Result<Option<cinnabar::extension::player_state::Revisions>, String>> {
        self.player_state.read_budget()?;
        if !self.grants.player_state {
            return Ok(Err("player-state capability denied".into()));
        }
        Ok(Ok(self
            .player_state
            .split
            .observe(self.player_state.snapshot.as_deref())?))
    }

    fn read_equipment(
        &mut self,
    ) -> Result<Result<Option<cinnabar::extension::player_state::Equipment>, String>> {
        self.player_state.read_budget()?;
        if !self.grants.player_state {
            return Ok(Err("player-state capability denied".into()));
        }
        self.player_state
            .split
            .observe(self.player_state.snapshot.as_deref())?;
        Ok(Ok(self
            .player_state
            .split
            .equipment
            .as_deref()
            .filter(|_| self.player_state.snapshot.is_some())
            .cloned()))
    }

    fn read_effects(
        &mut self,
    ) -> Result<Result<Option<cinnabar::extension::player_state::Effects>, String>> {
        self.player_state.read_budget()?;
        if !self.grants.player_state {
            return Ok(Err("player-state capability denied".into()));
        }
        self.player_state
            .split
            .observe(self.player_state.snapshot.as_deref())?;
        Ok(Ok(self
            .player_state
            .split
            .effects
            .as_deref()
            .filter(|_| self.player_state.snapshot.is_some())
            .cloned()))
    }

    /// Charges its own allowance, so polling the selection cannot exhaust snapshot reads.
    fn read_selected_slot(
        &mut self,
    ) -> Result<Result<Option<cinnabar::extension::player_state::SelectedSlot>, String>> {
        self.player_state.selected_slot_reads += 1;
        if self.player_state.selected_slot_reads > mod_api::MAX_SELECTED_SLOT_READS {
            bail!("selected-slot read budget exhausted");
        }
        if !self.grants.player_state {
            return Ok(Err("player-state capability denied".into()));
        }
        Ok(Ok(self.player_state.snapshot.as_ref().and_then(
            |snapshot| {
                snapshot
                    .selected_slot
                    .map(|slot| cinnabar::extension::player_state::SelectedSlot {
                        session: snapshot.session,
                        dimension: snapshot.dimension,
                        slot,
                    })
            },
        )))
    }

    fn read_revision(&mut self) -> Result<Result<Option<u64>, String>> {
        self.player_state.read_budget()?;
        if !self.grants.player_state {
            return Ok(Err("player-state capability denied".into()));
        }
        Ok(Ok(self.player_state.current_revision))
    }

    fn read_world_time(&mut self) -> Result<Result<Option<crate::WorldTimeObservation>, String>> {
        self.player_state.read_budget()?;
        if !self.grants.player_state {
            return Ok(Err("player-state capability denied".into()));
        }
        let session = self.player_state.world.as_ref().map(|world| world.session);
        Ok(Ok(self
            .player_state
            .observations
            .world_time
            .filter(|time| Some(time.session) == session)))
    }
}

#[cfg(test)]
#[path = "player_state_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "display_tests.rs"]
mod display_tests;
