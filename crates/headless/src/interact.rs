//! Drives attack, mining and use through the shared gameplay owners, once per tick.
//!
//! Presses aim along the previous tick's view, as the graphical client's do: turn first, then
//! press a tick later.

mod aim;
mod blocks;
pub mod destroy;
mod hover;
mod items;

use crate::{controls::Throw, items::Items, motion::Motion};
use aim::Aim;
use anyhow::Result;
use client_session::NetworkHandle;
use client_world::WorldAuthority;
use destroy::PackDestroy;
use gameplay::{
    block_use::BlockUseRuntime,
    item_use::ItemUseRuntime,
    melee::{
        AttackEffects, AttackFrame, Crosshair, HeldBreakFrame, MeleeRuntime, PressContext,
        SwingTracker, admit_attack_frame, press_admission, swing_duration,
    },
    mining::hand_interaction_selection,
    movement::PhysicsCollisionRegistries,
    survival_mining::{
        BlockBreakingAuthority, DestroyTarget, SurvivalMiningRuntime, mining_active,
        target::DestroyObservation,
    },
};
use protocol::{ItemUseTrigger, PlayerInputMode};
use semantic_input::{Action, ActionSnapshot};
use std::time::Duration;
use world::SubChunkKey;

/// Headless input always reports a keyboard and mouse.
const INPUT_MODE: PlayerInputMode = PlayerInputMode::Mouse;

/// Everything one tick's interactions read and change besides their own state.
pub struct Scene<'a> {
    pub world: &'a mut WorldAuthority,
    pub collisions: &'a PhysicsCollisionRegistries,
    pub items: &'a mut Items,
    pub motion: &'a mut Motion,
    pub net: &'a NetworkHandle<usize>,
    pub actions: &'a ActionSnapshot,
    pub form_open: bool,
    /// Session time, which counts ticks.
    pub now: Duration,
}

impl Scene<'_> {
    /// Whether a form or inventory screen takes the player's buttons.
    fn screen_open(&self) -> bool {
        self.form_open || self.items.is_open()
    }

    fn now_millis(&self) -> u64 {
        u64::try_from(self.now.as_millis()).unwrap_or(u64::MAX)
    }

    /// Shows a change the client predicts until the server restates the cell.
    fn predict_block(&mut self, [x, y, z]: [i32; 3], layer: u32, runtime_id: u32) -> Result<()> {
        let dimension = self.world.current_dimension();
        let key = SubChunkKey::new(dimension, x >> 4, y >> 4, z >> 4);
        if self.world.terrain().is_sub_chunk_loaded(key) {
            self.world.update_block(
                key,
                world::BlockUpdate {
                    x: (x & 15) as u8,
                    y: (y & 15) as u8,
                    z: (z & 15) as u8,
                    layer,
                    runtime_id,
                },
                self.world.air_block_id(),
            )?;
        }
        Ok(())
    }
}

pub struct Interactions {
    melee: MeleeRuntime,
    mining: SurvivalMiningRuntime,
    swings: SwingTracker,
    blocks: BlockUseRuntime,
    pub item_use: ItemUseRuntime,
    pub hover: hover::Hover,
    pub destroy: PackDestroy,
    /// The view a press this tick resolves against.
    aim: Option<Aim>,
}

impl Interactions {
    pub fn new(destroy: PackDestroy) -> Self {
        Self {
            melee: Default::default(),
            mining: Default::default(),
            swings: Default::default(),
            blocks: Default::default(),
            item_use: Default::default(),
            hover: Default::default(),
            destroy,
            aim: None,
        }
    }

    /// The block being mined, for `state`; a frozen player mines nothing.
    pub fn mining_target(&self) -> Option<[i32; 3]> {
        self.aim.as_ref()?;
        self.mining
            .destroying_target()
            .map(|(position, _)| position)
    }

    /// What a press on the next tick would hit.
    pub fn target(&self, scene: &AimScene<'_>) -> aim::Target {
        self.aim
            .as_ref()
            .map_or(aim::Target::Miss, |aim| aim.resolve(scene))
    }

    /// Starts a category timer the server sent; one category gates both uses and attacks.
    pub fn start_cooldown(
        &mut self,
        world: &WorldAuthority,
        event: protocol::ItemCooldownEvent,
        tick: u64,
    ) {
        let protocol::ItemCooldownEvent { category, ticks } = event;
        if let Some(category) = world.use_cooldown_category(&category) {
            self.item_use
                .start_cooldown(client_world::ResolvedUseCooldown { category, ticks }, tick);
        }
        self.melee
            .start_cooldown(&protocol::ItemAttackCooldown { category, ticks }, tick);
    }

    /// Drops held work and the retained view while the player is frozen or dead.
    pub fn suspend(&mut self) {
        self.melee.cancel();
        self.blocks.clear_press();
        self.item_use.cancel_pending_input();
        self.hover.suspend();
        self.aim = None;
    }

    /// Runs what precedes the tick's movement: drops, block and item use and a break it
    /// finishes. Returns whether item use still waits for the tick's attack.
    pub fn before_movement(&mut self, scene: &mut Scene<'_>) -> Result<bool> {
        let view = AimScene::of(scene);
        self.hover
            .observe(self.aim.map(|aim| aim.resolve(&view)), &view);
        self.item_use
            .synchronize(scene.motion.ticker.session_generation());
        self.synchronize_swings(scene);
        if scene.motion.controls.take_offhand_swap() && !scene.screen_open() {
            scene.motion.ticker.mark_offhand_swap();
        }
        for amount in scene.motion.controls.take_drops() {
            self.throw(scene, amount)?;
        }
        self.use_block(scene)?;
        // One press uses its target and the held item from the same pose. An attack made with
        // the use resolves first and may hold it off.
        let waits =
            scene.actions.phases[Action::Attack as usize].pressed || self.melee.press_pending();
        if !waits {
            self.use_item(scene);
        }
        self.adopt_server_use(scene);
        self.finish_held_break(scene)?;
        Ok(waits)
    }

    fn throw(&mut self, scene: &mut Scene<'_>, amount: Throw) -> Result<()> {
        if scene.form_open || !scene.items.throw(amount) {
            return Ok(());
        }
        scene.items.flush(scene.net, scene.now_millis())?;
        let motion = &scene.motion;
        let Some(state) = motion.ticker.build_action_state() else {
            return Ok(());
        };
        let tick = state.tick.saturating_add(1);
        let effects = motion
            .effects
            .mining_tick(tick, motion.ticker.completed_tick())
            .0;
        if self.swings.try_swing_before_tick(tick, effects) {
            // A lost swing is only animation, so a full queue does not retry it.
            let _ = scene.net.send_inventory_packet(protocol::swing_arm_packet(
                scene.world.local_player_runtime_id(),
                protocol::SwingSource::DropItem,
            ));
        }
        Ok(())
    }

    fn synchronize_swings(&mut self, scene: &Scene<'_>) {
        let ticker = &scene.motion.ticker;
        self.swings.sync_ticks(
            ticker.interaction_authority_identity(),
            ticker.completed_tick(),
            &scene.motion.effects,
        );
    }

    /// Whether an item in use makes both buttons do nothing.
    fn vetoed(&self, scene: &Scene<'_>) -> bool {
        self.item_use
            .vetoes_build_action(&scene.items.player, Some(&*scene.world))
    }

    fn breaking_authority(scene: &Scene<'_>) -> BlockBreakingAuthority {
        scene
            .items
            .player
            .facts
            .server_authoritative_block_breaking()
            .map_or(
                BlockBreakingAuthority::Server,
                BlockBreakingAuthority::from_negotiation,
            )
    }

    /// Resolves what attacking the block along `aim` does.
    fn observe_destroy(&self, scene: &Scene<'_>, aim: &Aim) -> Option<DestroyObservation> {
        let selection = hand_interaction_selection(&scene.items.player)?;
        let observed = aim.observe_block(scene, selection)?;
        self.destroy.observe(scene, observed)
    }

    /// Whether held Attack may mine now.
    fn mines(&self, scene: &Scene<'_>) -> bool {
        mining_active(
            scene.items.player.facts.game_mode_capabilities(),
            !scene.screen_open(),
            true,
        ) && scene.actions.phases[Action::Attack as usize].held
            && !self.vetoed(scene)
    }

    /// Removes a block that held mining finishes on the coming tick, so it moves without it.
    fn finish_held_break(&mut self, scene: &mut Scene<'_>) -> Result<()> {
        if !self.mines(scene)
            || self.melee.actor_in_front()
            || scene.actions.phases[Action::Attack as usize].pressed
        {
            return Ok(());
        }
        let Some(aim) = Aim::of(scene.motion) else {
            return Ok(());
        };
        let Some(DestroyObservation::Target(target)) = self.observe_destroy(scene, &aim) else {
            return Ok(());
        };
        let broken = gameplay::melee::predict_held_break(
            &mut self.melee,
            &mut self.mining,
            &scene.motion.ticker,
            HeldBreakFrame {
                mining_target: &target,
                allow_mining_start: true,
                authority: Self::breaking_authority(scene),
                now_millis: scene.now_millis(),
                on_ground: scene
                    .motion
                    .physics
                    .state()
                    .is_some_and(|state| state.on_ground),
            },
        );
        match broken {
            Some(position) => scene.predict_block(position, 0, scene.world.air_block_id()),
            None => Ok(()),
        }
    }

    /// Runs what rides or follows the simulated tick, before its input is sent.
    pub fn attack(&mut self, scene: &mut Scene<'_>) -> Result<()> {
        self.synchronize_swings(scene);
        self.melee
            .synchronize(scene.motion.ticker.interaction_authority_identity());
        self.melee
            .observe_item_use_delay(self.item_use.rearm_millis());
        let mut attack = self.press(scene);
        let held = self.mines(scene);
        let can_mine = mining_active(
            scene.items.player.facts.game_mode_capabilities(),
            !scene.screen_open(),
            true,
        );
        let wants_target =
            can_mine && !self.melee.actor_in_front() && (held || self.melee.press_pending());
        let block_press = matches!(attack, Some((Crosshair::Block, _)));
        // A press mines along the view that classified it; held mining follows the current one.
        let aim = if attack.is_some() {
            self.aim
        } else {
            Aim::of(scene.motion)
        };
        let observed = aim
            .filter(|_| wants_target || block_press)
            .and_then(|aim| self.observe_destroy(scene, &aim));
        let mut target: Option<DestroyTarget> = None;
        match observed {
            Some(DestroyObservation::Refused(refused)) => {
                if let Some((_, press)) = &mut attack {
                    press.refused_destroy = Some(refused);
                }
            }
            Some(DestroyObservation::Target(found)) if wants_target => target = Some(found),
            _ => {}
        }
        let authority = Self::breaking_authority(scene);
        let now_millis = scene.now_millis();
        let local_runtime_id = scene.world.local_player_runtime_id();
        let mut broken = Vec::new();
        let motion = &mut *scene.motion;
        let (completed, effects) = (motion.ticker.completed_tick(), &motion.effects);
        let inventory = &mut scene.items.player.inventory;
        let admitted = admit_attack_frame(
            &mut self.melee,
            &mut self.mining,
            &mut self.swings,
            &mut motion.ticker,
            AttackFrame {
                attack,
                mining_target: target.as_ref(),
                attack_held: held,
                allow_mining_start: true,
                authority,
                now_millis,
                local_runtime_id,
            },
            AttackEffects {
                send: |packets| scene.net.send_inventory_packets(packets),
                swing_duration: |tick| swing_duration(effects.mining_tick(tick, completed).0),
                request_id: |slot, damage| {
                    inventory.ledger_mut().begin_mining_request(slot, damage)
                },
                predict_break: |position| broken.push(position),
            },
        );
        if !admitted.mining.is_empty() {
            admitted.mining.settle_inventory(inventory.ledger_mut());
        }
        // Break sounds and particles have no consumer here.
        self.mining.take_break_cues();
        for position in broken {
            scene.predict_block(position, 0, scene.world.air_block_id())?;
        }
        Ok(())
    }

    /// Resolves a waiting attack press against the previous tick's view.
    fn press(&mut self, scene: &Scene<'_>) -> Option<(Crosshair, PressContext)> {
        let phase = scene.actions.phases[Action::Attack as usize];
        let facts = &scene.items.player.facts;
        let now_millis = scene.now_millis();
        if press_admission(
            !scene.screen_open(),
            facts.player_game_mode(),
            self.vetoed(scene),
        )
        .is_err()
        {
            self.melee.cancel();
            return None;
        }
        let pending = self.melee.observe_input(phase.pressed, phase.held);
        let ticker = &scene.motion.ticker;
        if !ticker.accepts_block_interactions() {
            self.melee.defer(now_millis);
            return None;
        }
        if !pending {
            self.melee.cancel();
            return None;
        }
        let Some(aim) = &self.aim else {
            self.melee.defer(now_millis);
            return None;
        };
        let crosshair = aim.crosshair(&AimScene::of(scene));
        let crosshair = self.melee.observe_attack_target(crosshair, false);
        if ticker.has_held_release() {
            return None;
        }
        let selection = hand_interaction_selection(&scene.items.player)?;
        let effects = &scene.motion.effects;
        let sample = self.melee.between_ticks_press(ticker).or_else(|| {
            self.melee
                .press_sample(crosshair, ticker, effects.recent_tick_count(), now_millis)
        })?;
        let press = PressContext {
            refused_destroy: None,
            actor_life: match crosshair {
                Crosshair::Actor(hit) => scene
                    .world
                    .actor(hit.runtime_id)
                    .map(|actor| actor.life().life),
                _ => None,
            },
            tick: sample.tick,
            player_position: sample.position,
            input_mode: INPUT_MODE,
            local_runtime_id: scene.world.local_player_runtime_id(),
            selection: Some(selection),
            swing_duration: swing_duration(
                effects.mining_tick(sample.tick, ticker.completed_tick()).0,
            ),
            now_millis,
            creative: facts.player_game_mode() == Some(protocol::PlayerGameMode::Creative),
            // Attack timings come from equipment packs this client does not load.
            item_attack: None,
            attack_cooldown: None,
        };
        Some((crosshair, press))
    }

    /// Retains this tick's view for the next tick's presses; a frozen tick must not call it.
    pub fn finish(&mut self, motion: &Motion) {
        self.swings
            .published_progress(motion.ticker.completed_tick());
        self.aim = Aim::of(motion);
    }
}

/// The trigger of every headless block use; held repeats are not modeled.
const PRESS: ItemUseTrigger = ItemUseTrigger::PlayerInput;

/// The read-only facts a pick needs, so `state` can resolve one outside a tick.
pub struct AimScene<'a> {
    pub world: &'a WorldAuthority,
    pub collisions: &'a PhysicsCollisionRegistries,
    pub items: &'a Items,
}

impl<'a> AimScene<'a> {
    fn of(scene: &'a Scene<'_>) -> Self {
        Self {
            world: scene.world,
            collisions: scene.collisions,
            items: scene.items,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
