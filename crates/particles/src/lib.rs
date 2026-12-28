//! Engine-independent Bedrock particle simulation: effect definitions, Molang-driven emitters,
//! world collision, triggers and camera-facing draw lists ready for GPU upload.

pub mod actor;
mod atlas;
mod brush_dust;
mod def;
mod dragon_egg;
mod draw;
mod emitter;
mod event_budget;
mod fishing;
mod library;
mod material;
mod molang;
mod particle;
mod system;
mod triggers;
mod world;

pub mod ambient;
pub mod tiles;

#[cfg(test)]
#[global_allocator]
static ALLOCATOR: test_alloc::CountingAllocator = test_alloc::CountingAllocator;

pub use atlas::{
    ATLAS_SIDE, AtlasPatch, FALLBACK_TEXEL, ParticleTexturePlan, TILE_SLOT, particle_textures_fit,
};
pub use brush_dust::brush_dust_request;
pub use dragon_egg::dragon_egg_teleport_requests;
pub use draw::{DrawLists, ParticleInstance, ParticleView};
pub use emitter::{ParticleSound, SpawnRequest, TileRequest};
pub use event_budget::EventOverflows;
pub use fishing::{
    fish_tease_cell, fish_tease_request, fish_trail_requests, fishing_bite_requests,
};
pub use material::{PARTICLE_MATERIAL_PATH, ParticleBlend, ParticleMaterials};
pub use molang::{ActorQuery, Queries, QueryArgument};
pub use system::{MAX_EMITTERS, MAX_LIVE_PARTICLES, ParticleSystem};
pub use triggers::{
    ITEM_ICON_PARTICLES, LevelParticle, TOTEM_PARTICLE_EFFECT, block_break_request,
    block_crack_request, burst_requests, classify_level_event, crack_cadence_due,
    critical_hit_request, eating_item_request, face_toward, is_particle_level_event,
    item_icon_request, named_request, native_request, parse_molang_variables, terrain_request,
    totem_activation_request,
};
pub use world::{BlockIdentity, BlockList, CollisionBoxes, EmptyWorld, Fluid, ParticleWorld};

/// Checks whether the runtime can load a replacement before discarding the previous effect.
#[must_use]
pub fn is_valid_effect(bytes: &[u8], materials: &ParticleMaterials) -> bool {
    def::parse_effect_with(bytes, materials).is_some()
}

#[cfg(test)]
mod eating_tests;
#[cfg(test)]
mod event_tests;
#[cfg(test)]
mod explosion_tests;
#[cfg(test)]
mod snowball_tests;
#[cfg(test)]
mod terrain_tests;
