//! Implements presentation's borrowed queries on the existing gameplay owners.

use assets::facts::block::{AIR_IDENTIFIER, AIR_TAG, LAVA_TAG, WATER_TAG};
use client_presentation::observations::{CollisionLookup, ItemUseObservation, PhysicsObservation};

impl PhysicsObservation for crate::movement::LocalPhysicsController {
    /// Borrows the completed physics state at the presentation boundary.
    fn state(&self) -> Option<&sim::PlayerState> {
        std::ops::Deref::deref(self).state()
    }
    /// Forwards every resolved tick, including frames containing several physics updates.
    fn visit_camera_ticks(
        &self,
        after: Option<u64>,
        visit: &mut dyn FnMut(client_presentation::observations::CameraMovementTick),
    ) {
        self.visit_completed_ticks(after, &mut |sample, _, _| {
            visit(client_presentation::observations::CameraMovementTick {
                tick: sample.tick,
                position: sample.position,
                movement: sample.movement,
                velocity: sample.velocity,
                on_ground: sample.grounded_after_tick,
                riding: sample.mode == sim::MovementMode::Riding,
                walks: sample.walks,
            });
        });
    }
    /// Borrows tick-owned sneak and sprint flags.
    fn latest_sneak_sprint(&self) -> Option<(bool, bool)> {
        self.latest_sneak_sprint()
    }
    fn mode(&self) -> sim::MovementMode {
        std::ops::Deref::deref(self).mode()
    }
    fn sneak_profile(&self) -> sim::SneakProfile {
        std::ops::Deref::deref(self).sneak_profile()
    }
    fn fall_fly_ticks(&self) -> u32 {
        std::ops::Deref::deref(self).fall_fly_ticks()
    }
    /// Borrows the collision frontier used by the completed tick.
    fn last_world_identity(&self) -> Option<&sim::WorldCollisionIdentity> {
        std::ops::Deref::deref(self).last_world_identity()
    }
    /// Reports gameplay's current ownership of translation.
    fn is_active(&self) -> bool {
        std::ops::Deref::deref(self).is_active()
    }
    fn tick_alpha(&self) -> f32 {
        std::ops::Deref::deref(self).tick_alpha()
    }
    fn frame_aim(&self, live: [f32; 2]) -> [f32; 2] {
        std::ops::Deref::deref(self).frame_aim(live)
    }
}

/// A tick's palette and chunks must use the same network ID mode and dimension.
#[derive(Debug)]
struct ActorBlocks {
    chunks: std::sync::Arc<world::ChunkStore>,
    registries: gameplay::movement::PhysicsCollisionRegistries,
    mode: assets::NetworkIdMode,
    dimension: i32,
}

impl actor_animation::ActorBlockTags for ActorBlocks {
    fn has_tag(&self, position: [i32; 3], tag: &str) -> bool {
        let world = sim::PaletteWorld::new(
            &self.chunks,
            self.registries.registry(self.mode),
            self.dimension,
            Default::default(),
        );
        let Ok(id) = world.primary_runtime_id(position) else {
            return false;
        };
        if self
            .registries
            .block_tags(self.mode, id)
            .iter()
            .any(|name| name.as_ref() == tag)
        {
            return true;
        }
        // Some native families have no explicit tags in the collision palette.
        let registry = self.registries.registry(self.mode);
        match tag {
            AIR_TAG => self.registries.block_identifier(self.mode, id) == Some(AIR_IDENTIFIER),
            LAVA_TAG => registry
                .movement_facts(id)
                .is_some_and(|facts| facts.flags.contains(sim::BlockPhysicsFlags::LAVA)),
            WATER_TAG => registry
                .movement_facts(id)
                .is_some_and(|facts| facts.flags.contains(sim::BlockPhysicsFlags::WATER)),
            _ => false,
        }
    }
}

impl CollisionLookup for crate::movement::PhysicsCollisionRegistries {
    fn actor_block_tags(
        &self,
        stream: &chunk_pipeline::WorldStream,
    ) -> Option<std::sync::Arc<dyn actor_animation::ActorBlockTags>> {
        Some(std::sync::Arc::new(ActorBlocks {
            chunks: stream.collision_store().collision_snapshot(),
            registries: std::ops::Deref::deref(self).clone(),
            mode: stream.network_id_mode(),
            dimension: stream.current_dimension(),
        }))
    }
    /// Borrows the existing registry without duplicating its ownership.
    fn registry(&self, mode: assets::NetworkIdMode) -> &sim::CollisionRegistry {
        std::ops::Deref::deref(self).registry(mode)
    }
    /// Borrows the heading compiled when this registry was admitted.
    fn bed_rotation_degrees(&self, mode: assets::NetworkIdMode, runtime_id: u32) -> Option<f32> {
        std::ops::Deref::deref(self).bed_rotation_degrees(mode, runtime_id)
    }
    /// Resolves the existing block-name fact for presentation.
    fn block_identifier(&self, mode: assets::NetworkIdMode, runtime_id: u32) -> Option<&str> {
        std::ops::Deref::deref(self).block_identifier(mode, runtime_id)
    }
}
impl ItemUseObservation for crate::item_use::ItemUseRuntime {
    /// Observes whether item use remains admitted.
    fn is_using(&self) -> bool {
        self.is_using()
    }
}
