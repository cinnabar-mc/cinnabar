//! The player's view ray and what it reaches.

use super::{AimScene, INPUT_MODE, Scene};
use crate::motion::Motion;
use gameplay::{
    interaction_authority::{FrozenBlockObservation, block_pick_in_range, pick_context},
    melee::{Crosshair, TargetRange, classify_block_hit, pick_actor, trim_actor_pick},
    mining::{
        FrozenMiningFrame, FrozenMiningRay, FrozenMiningSelection, creative_reach, survival_reach,
    },
};
use serde_json::{Value, json};
use sim::{BlockHit, PaletteWorld, Vec3};

/// One tick's view ray and the ticked position its reach is trimmed from.
#[derive(Clone, Copy)]
pub struct Aim {
    origin: [f32; 3],
    direction: [f32; 3],
    position: [f32; 3],
}

/// What a press would act on.
pub enum Target {
    Miss,
    Actor(gameplay::melee::ActorHit),
    Block(Box<BlockHit>),
}

impl Aim {
    /// The view after `motion`'s latest tick.
    pub fn of(motion: &Motion) -> Option<Self> {
        let [pitch, yaw] = motion.rotation;
        let direction = sim::view_direction(pitch, yaw);
        Some(Self {
            origin: motion.physics.render_eye_position()?,
            direction: [direction.x as f32, direction.y as f32, direction.z as f32],
            position: motion.physics.network_position()?,
        })
    }

    fn reach(scene: &AimScene<'_>) -> f64 {
        let caps = scene.items.player.facts.game_mode_capabilities();
        if caps.is_some_and(|caps| caps.creative_reach) {
            creative_reach(INPUT_MODE)
        } else {
            survival_reach(INPUT_MODE)
        }
    }

    /// Casts `query` on the selectable blocks, and on `liquids` when asked; unreadable terrain
    /// counts as clear.
    fn cast(
        &self,
        scene: &AimScene<'_>,
        liquids: bool,
        query: impl FnOnce(
            &PaletteWorld<'_>,
            [Vec3; 2],
        ) -> Result<Option<BlockHit>, sim::WorldQueryError>,
    ) -> Option<BlockHit> {
        let world = scene.world;
        let player = &scene.items.player;
        let dimension = world.current_dimension();
        let mut context = pick_context(
            world,
            scene.collisions,
            player.facts.player_game_mode(),
            player.selected_stack().map(|stack| stack.block_runtime_id),
        );
        context.liquids = liquids;
        let overlays = world.decode_ids(dimension);
        let palette = PaletteWorld::new(
            world.terrain(),
            scene.collisions.registry(world.network_id_mode()),
            dimension,
            context,
        )
        .with_cell_overlays(&overlays);
        let wide = |v: [f32; 3]| Vec3::new(v[0].into(), v[1].into(), v[2].into());
        query(&palette, [wide(self.origin), wide(self.direction)])
            .ok()
            .flatten()
    }

    fn block(&self, scene: &AimScene<'_>, reach: f64, liquids: bool) -> Option<BlockHit> {
        self.cast(scene, liquids, |palette, [origin, direction]| {
            palette.block_interaction_ray_current(origin, direction, reach)
        })
    }

    /// Resolves the nearest actor or block a press reaches.
    pub fn resolve(&self, scene: &AimScene<'_>) -> Target {
        let reach = Self::reach(scene);
        let range = TargetRange::for_player(
            scene.items.player.facts.game_mode_capabilities(),
            INPUT_MODE,
        );
        let actor = pick_actor(
            scene
                .world
                .pick_candidates()
                .filter(|actor| !actor.life().dead),
            self.origin,
            self.direction,
            reach,
        );
        let block = self.block(scene, reach, false);
        let crosshair = classify_block_hit(actor, self.origin, block.as_ref(), range);
        match trim_actor_pick(crosshair, self.position, reach) {
            Crosshair::Actor(hit) => Target::Actor(hit),
            Crosshair::Block => block
                .filter(|hit| block_pick_in_range(hit.block_pos, self.position, reach))
                .map_or(Target::Miss, |hit| Target::Block(Box::new(hit))),
            Crosshair::Miss => Target::Miss,
        }
    }

    pub fn crosshair(&self, scene: &AimScene<'_>) -> Crosshair {
        match self.resolve(scene) {
            Target::Miss => Crosshair::Miss,
            Target::Actor(hit) => Crosshair::Actor(hit),
            Target::Block(_) => Crosshair::Block,
        }
    }

    /// The support under the player that a downward use reaches past a ledge.
    pub fn ledge(&self, scene: &AimScene<'_>, liquids: bool) -> Option<BlockHit> {
        let reach = Self::reach(scene);
        self.cast(scene, liquids, |palette, [origin, direction]| {
            palette.block_use_miss_support_current(origin, direction)
        })
        .filter(|hit| block_pick_in_range(hit.block_pos, self.position, reach))
    }

    /// The liquid or block an item that uses liquids reaches; actors out of attack range do not
    /// hide it.
    pub fn liquid(&self, scene: &AimScene<'_>) -> Option<BlockHit> {
        let reach = Self::reach(scene);
        match self.block(scene, reach, true) {
            Some(hit) => block_pick_in_range(hit.block_pos, self.position, reach).then_some(hit),
            None => self.ledge(scene, true),
        }
    }

    /// Freezes the reached block for mining, whether or not an actor is in front of it.
    pub fn observe_block(
        &self,
        scene: &Scene<'_>,
        selection: FrozenMiningSelection,
    ) -> Option<FrozenBlockObservation> {
        let view = AimScene::of(scene);
        let reach = Self::reach(&view);
        let hit = self.block(&view, reach, false)?;
        let observed = self.freeze(scene, selection, hit);
        observed
            .in_pick_range(self.position, reach)
            .then_some(observed)
    }

    /// Freezes `hit` with this tick's identities.
    pub fn freeze(
        &self,
        scene: &Scene<'_>,
        selection: FrozenMiningSelection,
        hit: BlockHit,
    ) -> FrozenBlockObservation {
        let ticker = &scene.motion.ticker;
        let (session_generation, position_authority_generation) =
            ticker.interaction_authority_identity();
        FrozenBlockObservation {
            frame: FrozenMiningFrame {
                session_generation,
                position_authority_generation,
                input_authority_generation: scene.actions.authority_generation,
                input_frame_sequence: scene.actions.frame_sequence,
                fifo_sequence: protocol::identity::FifoSequence::new(scene.motion.sequence),
                physics_tick: simulation_clock::PhysicsTick::new(ticker.completed_tick()),
                pose_generation: Default::default(),
            },
            ray: FrozenMiningRay {
                origin: self.origin,
                direction: self.direction,
                freeform: false,
                movement_world_identity: hit.identity.clone(),
                world_identity: hit.identity.clone(),
            },
            reach: Self::reach(&AimScene::of(scene)),
            input_mode: INPUT_MODE,
            selection,
            target: hit.into(),
        }
    }
}

impl Target {
    /// The target as `state` reports it, or `None` when nothing is in reach.
    pub fn report(&self, scene: &AimScene<'_>) -> Option<Value> {
        match self {
            Self::Miss => None,
            Self::Actor(hit) => Some(json!({
                "kind": "actor",
                "runtime_id": hit.runtime_id,
                "distance": hit.distance,
            })),
            Self::Block(hit) => Some(json!({
                "kind": "block",
                "position": hit.block_pos,
                "face": hit.face,
                "distance": hit.distance,
                "identifier": scene
                    .collisions
                    .block_identifier(scene.world.network_id_mode(), hit.runtime_id),
            })),
        }
    }
}
