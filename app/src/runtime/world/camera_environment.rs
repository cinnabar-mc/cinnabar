use bevy::prelude::{
    DetectChanges, DetectChangesMut, Local, Query, Res, ResMut, Transform, Vec3, With,
};
use chunk_pipeline::TerrainSampleCache;
use client_interaction::movement::PhysicsCollisionRegistries;
use client_presentation::{
    camera::{FlyCamera, HeadMedium, HeadMediumCache},
    environment::{
        EnvironmentContext,
        fog::{CameraBiomes, FogBindings, FogLatticeCache},
    },
};
use meshing::CameraMedium;

use crate::environment;
use session_world::ClientWorld;

/// The camera's biome samples and medium, re-read only when the camera or its terrain changes.
#[derive(Default)]
pub(crate) struct CameraSamples {
    biomes: CameraBiomes,
    liquid: TerrainSampleCache<[u32; 3], CameraMedium>,
    block: HeadMediumCache,
    fog: FogLatticeCache,
}

/// Whether the render camera, rather than the player's eye, is inside a powder snow block.
fn camera_in_powder_snow(
    cache: &mut HeadMediumCache,
    stream: &chunk_pipeline::WorldStream,
    collisions: &Res<PhysicsCollisionRegistries>,
    camera: Vec3,
) -> bool {
    cache.probe(
        stream.collision_store(),
        collisions.registry(stream.network_id_mode()),
        collisions.is_changed(),
        stream.current_dimension(),
        camera,
    ) == HeadMedium::PowderSnow
}

/// Samples the render camera's medium, biome and fog into the current environment.
#[allow(clippy::too_many_arguments)]
pub(crate) fn update_camera_medium(
    client_world: Res<ClientWorld>,
    player: Res<client_state::PlayerRuntime>,
    collisions: Option<Res<PhysicsCollisionRegistries>>,
    #[cfg(not(target_arch = "wasm32"))] far_terrain: Option<Res<crate::far_terrain::FarTerrain>>,
    camera: Query<&Transform, With<FlyCamera>>,
    mut medium: ResMut<environment::CameraMediumState>,
    mut context: ResMut<EnvironmentContext>,
    mut fog_bindings: ResMut<FogBindings>,
    atmosphere: Res<render_scene::AtmosphereTextureAssets>,
    mut arena_hint: ResMut<render_scene::chunk::capacity::ChunkArenaCapacityHint>,
    mut samples: Local<CameraSamples>,
) {
    let Some((stream, camera)) = client_world.stream().zip(camera.single().ok()) else {
        arena_hint.set_if_neq(render_scene::chunk::capacity::ChunkArenaCapacityHint::default());
        medium.0 = CameraMedium::Air;
        *context = EnvironmentContext::default();
        return;
    };
    // The hint is extracted whenever it counts as changed, so a steady view does not rewrite it.
    arena_hint.set_if_neq(
        render_scene::chunk::capacity::ChunkArenaCapacityHint::for_view(
            (stream.render_distance_blocks() / 16.0) as usize,
            stream
                .dimension_range(stream.current_dimension())
                .map_or(0, |range| range.sub_chunk_count),
        ),
    );
    let position = camera.translation.to_array();
    fog_bindings.refresh(
        stream.authority().resolved_biome_tints(),
        stream.biome_tint_identity(),
        Some(&atmosphere),
    );
    let (raw_id, lattice) = samples.biomes.sample(stream, position);
    let (camera_profile, profile_route, camera_fog) =
        fog_bindings.camera(raw_id, stream.current_dimension());
    medium.0 = samples
        .liquid
        .sample(stream, position.map(f32::to_bits), |stream, _| {
            stream.camera_medium(position)
        });
    let in_powder_snow = collisions.is_some_and(|collisions| {
        camera_in_powder_snow(&mut samples.block, stream, &collisions, camera.translation)
    });
    let spectator = player.facts.player_game_mode() == Some(protocol::PlayerGameMode::Spectator);
    if medium.0 == CameraMedium::Air && in_powder_snow && !spectator {
        medium.0 = CameraMedium::PowderSnow;
    }
    let camera_biome =
        raw_id.and_then(|raw_id| stream.authority().resolved_biome_tints().biome(raw_id));
    let (fog_biomes, precipitation_sample_count) =
        samples.fog.sample(stream, &lattice, &fog_bindings);
    *context = EnvironmentContext {
        dimension: stream.current_dimension(),
        fog_registry_generation: fog_bindings.atmosphere_generation,
        fog_biomes: Some(fog_biomes),
        camera_profile,
        camera_fog,
        profile_route,
        default_fog: fog_bindings.default_fog,
        server_fog: stream.authority().server_fog().clone(),
        precipitation_sample_count,
        camera_biome_identifier: fog_bindings.identifier(raw_id),
        camera_biome_temperature: camera_biome.map(|biome| biome.temperature),
        render_distance_blocks: Some(stream.render_distance_blocks()),
        #[cfg(not(target_arch = "wasm32"))]
        far_horizon_blocks: far_terrain.and_then(|far| far.horizon_blocks()),
        #[cfg(target_arch = "wasm32")]
        far_horizon_blocks: None,
    };
}
