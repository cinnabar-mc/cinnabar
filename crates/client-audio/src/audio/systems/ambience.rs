//! Environment loops, biome ambience and music scheduling.

use bevy::prelude::{Local, Res, ResMut, Time};
use sim::PaletteWorld;
use std::sync::Arc;

use super::super::{
    ambient::{
        ADDITIONS_INTERVAL, IntervalTimer, MOOD_INTERVAL, MusicScheduler, dimension_ambience,
        music_key,
    },
    engine::{AudioEngine, LoopSpec, SoundRequest},
};
use super::is_water;

/// Retains underwater transitions and ambience/music timers between frames.
pub struct AmbientState {
    underwater: bool,
    mood: IntervalTimer,
    additions: IntervalTimer,
    music: MusicScheduler,
    ambience: Option<Ambience>,
    /// The biome at the eye's block, re-read only when that block or its terrain changes.
    biome: chunk_pipeline::TerrainSampleCache<[u32; 3], Option<u32>>,
}

impl Default for AmbientState {
    fn default() -> Self {
        Self {
            underwater: false,
            mood: IntervalTimer::new(MOOD_INTERVAL),
            additions: IntervalTimer::new(ADDITIONS_INTERVAL),
            music: MusicScheduler::default(),
            ambience: None,
            biome: Default::default(),
        }
    }
}

/// Sound names depend on both the world's biome registry and the active sound pack.
struct Ambience {
    dimension: i32,
    biome: Option<u32>,
    definitions: Arc<[protocol::BiomeDefinitionEvent]>,
    bank: Arc<()>,
    looping: Arc<str>,
    mood: Arc<str>,
    additions: Arc<str>,
}

/// Keeps one selection, including fallback hits for missing biomes and sounds.
fn ambience<'a>(
    cached: &'a mut Option<Ambience>,
    definitions: &Arc<[protocol::BiomeDefinitionEvent]>,
    dimension: i32,
    biome: Option<u32>,
    bank: &super::super::bank::SoundBank,
) -> Option<&'a Ambience> {
    let fallback = dimension_ambience(dimension)?;
    if cached.as_ref().is_none_or(|last| {
        last.dimension != dimension
            || last.biome != biome
            || !Arc::ptr_eq(&last.definitions, definitions)
            || !Arc::ptr_eq(&last.bank, bank.definition_generation())
    }) {
        let own = biome.and_then(|id| {
            definitions
                .iter()
                .find(|definition| u32::from(definition.biome_id.unwrap_or(u16::MAX)) == id)
                .map(|definition| format!("ambient.{}", definition.name))
                .filter(|prefix| bank.definition(&format!("{prefix}.loop")).is_some())
        });
        let prefix = own.as_deref().unwrap_or(fallback);
        *cached = Some(Ambience {
            dimension,
            biome,
            definitions: Arc::clone(definitions),
            bank: Arc::clone(bank.definition_generation()),
            looping: format!("{prefix}.loop").into(),
            mood: format!("{prefix}.mood").into(),
            additions: format!("{prefix}.additions").into(),
        });
    }
    cached.as_ref()
}

/// Whether the eye's block holds water, alone or around seagrass, kelp or another waterlogged
/// block. Unloaded blocks count as dry.
fn eye_in_water(
    world: &PaletteWorld<'_>,
    registry: &sim::CollisionRegistry,
    eye: bevy::prelude::Vec3,
) -> bool {
    let block = eye.to_array().map(|axis| axis.floor() as i32);
    world
        .liquid_runtime_id(block)
        .is_ok_and(|id| is_water(registry, id))
}

/// [`eye_in_water`] in the stream's current dimension.
pub(super) fn eye_in_stream_water(
    stream: &chunk_pipeline::WorldStream,
    collisions: &dyn crate::observations::CollisionLookup,
    eye: bevy::prelude::Vec3,
) -> bool {
    let registry = collisions.registry(stream.network_id_mode());
    let world = PaletteWorld::new(
        stream.collision_store(),
        registry,
        stream.current_dimension(),
        Default::default(),
    );
    eye_in_water(&world, registry, eye)
}

/// Advances environmental loops and music from current world and player observations.
#[allow(clippy::too_many_arguments)]
pub fn drive_ambience(
    time: Res<Time>,
    world: crate::observations::WorldObservation<'_>,
    collisions: Option<&dyn crate::observations::CollisionLookup>,
    eye: bevy::prelude::Vec3,
    player_runtime: Option<&player_state::PlayerState>,
    credits_active: bool,
    mut engine: ResMut<AudioEngine>,
    mut state: Local<AmbientState>,
) {
    let state = &mut *state;
    if !engine.has_bank() {
        state.ambience = None;
        return;
    }
    let dt = time.delta_secs();
    let stream = world.stream.as_ref();
    let dimension = stream.map_or(0, |stream| stream.current_dimension());
    let creative = player_runtime
        .and_then(|player| player.facts.player_game_mode())
        .is_some_and(|mode| matches!(mode, protocol::PlayerGameMode::Creative));

    let underwater = match (stream, collisions) {
        (Some(stream), Some(collisions)) => eye_in_stream_water(stream, collisions, eye),
        _ => false,
    };
    if underwater != state.underwater {
        let name = if underwater {
            "ambient.underwater.enter"
        } else {
            "ambient.underwater.exit"
        };
        engine.enqueue(SoundRequest::new(name));
        state.underwater = underwater;
    }
    let loop_spec = |name: &str| {
        Some(LoopSpec {
            name: name.into(),
            volume: 1.0,
        })
    };
    engine.set_loop(
        "underwater",
        underwater
            .then(|| loop_spec("ambient.underwater.loop"))
            .flatten(),
    );
    let at = [eye.x, eye.y, eye.z];
    let block = at.map(f32::floor);
    let biome = stream.and_then(|stream| {
        state
            .biome
            .sample(stream, block.map(f32::to_bits), |stream, _| {
                stream.camera_biome_id(block)
            })
    });
    if dimension_ambience(dimension).is_none() {
        state.ambience = None;
    }
    let names = stream.and_then(|stream| {
        ambience(
            &mut state.ambience,
            stream.authority().biome_definitions(),
            dimension,
            biome,
            engine.bank()?,
        )
    });
    engine.set_loop(
        "dimension",
        names.map(|names| LoopSpec {
            name: Arc::clone(&names.looping),
            volume: 1.0,
        }),
    );

    // Unloaded chunks read as unlit, so mood waits for the eye's chunk to be present.
    let dark = stream.is_some_and(|stream| {
        let (block, sky) = stream.light_level_at(at);
        biome.is_some() && block == 0 && sky == 0
    });
    let unit = engine.unit();
    if state.mood.tick(dark && !underwater, dt, unit) {
        let name = names.map_or_else(
            || Arc::from("ambient.cave"),
            |names| Arc::clone(&names.mood),
        );
        engine.enqueue(SoundRequest::new(name));
    }
    let unit = engine.unit();
    if let Some(names) = names
        && state.additions.tick(true, dt, unit)
    {
        engine.enqueue(SoundRequest::new(Arc::clone(&names.additions)));
    }

    let key = music_key(stream.is_some(), dimension, creative, credits_active);
    super::super::music::drive_music(&mut engine, &mut state.music, key, dt);
}

#[cfg(test)]
mod tests {
    use bevy::prelude::Vec3;
    use sim::{BlockPhysicsFlags, CollisionRegistry, PaletteWorld, SurfaceResponse};
    use world::{BlockUpdate, ChunkKey, ChunkStore, SubChunkKey};

    const AIR: u32 = 0;
    const WATER: u32 = 1;
    /// Seagrass, kelp, coral and sea pickles: plants with no water of their own.
    const PLANT: u32 = 2;
    const BUBBLES: u32 = 3;

    /// Swimming through waterlogged plants or a bubble column must not cut the underwater loop
    /// or sound like leaving the water.
    #[test]
    fn plants_and_bubble_columns_in_water_keep_the_eye_underwater() {
        let mut registry = CollisionRegistry::new();
        for (id, height, flags, response) in [
            (AIR, 0.0, BlockPhysicsFlags::PASSABLE, SurfaceResponse::None),
            (
                WATER,
                8.0 / 9.0,
                BlockPhysicsFlags::WATER,
                SurfaceResponse::None,
            ),
            (
                PLANT,
                0.0,
                BlockPhysicsFlags::PASSABLE,
                SurfaceResponse::None,
            ),
            (
                BUBBLES,
                1.0,
                BlockPhysicsFlags::WATER,
                SurfaceResponse::BubbleUp,
            ),
        ] {
            registry
                .register_physics(id, [], 0.6, 1.0, 1.0, height, flags, response)
                .unwrap();
        }
        let mut store = ChunkStore::new();
        store.mark_chunk_loaded(ChunkKey::new(0, 0, 0)).unwrap();
        let cells = [
            (WATER, AIR, true),
            (PLANT, WATER, true),
            (BUBBLES, WATER, true),
            (PLANT, AIR, false),
            (AIR, AIR, false),
        ];
        for (x, (primary, extra, _)) in (0..).zip(cells) {
            for (layer, id) in [(0, primary), (1, extra)] {
                store
                    .update_block(
                        SubChunkKey::new(0, 0, 0, 0),
                        BlockUpdate::new(x, 4, 0, layer, id),
                        AIR,
                    )
                    .unwrap();
            }
        }
        let world = PaletteWorld::new(&store, &registry, 0, Default::default());
        for (x, (primary, extra, underwater)) in (0_u8..).zip(cells) {
            assert_eq!(
                super::eye_in_water(&world, &registry, Vec3::new(f32::from(x) + 0.5, 4.5, 0.5)),
                underwater,
                "layers {primary}/{extra}"
            );
        }
        assert!(
            !super::eye_in_water(&world, &registry, Vec3::new(40.5, 4.5, 0.5)),
            "unloaded"
        );
    }

    #[test]
    fn nether_ambience_reuses_names_until_the_biome_or_pack_changes() {
        use std::sync::Arc;
        let mut engine = crate::audio::engine::tests::engine(&[("ambient.forest.loop", "ambient")]);
        let definitions: Arc<[_]> = Arc::from([protocol::BiomeDefinitionEvent {
            biome_id: Some(7),
            name: "forest".into(),
            temperature: 0.0,
            downfall: 0.0,
            snow_foliage: 0.0,
            max_snow_accumulation: None,
            map_water_color: 0,
        }]);
        let mut cached = None;
        let mut select = |defs: &Arc<[protocol::BiomeDefinitionEvent]>,
                          id,
                          bank: &crate::audio::bank::SoundBank| {
            Arc::clone(
                &super::ambience(&mut cached, defs, 1, id, bank)
                    .unwrap()
                    .looping,
            )
        };
        let bank = engine.bank().unwrap();
        let first = select(&definitions, Some(7), bank);
        assert_eq!(&*first, "ambient.forest.loop");
        assert!(Arc::ptr_eq(&first, &select(&definitions, Some(7), bank)));
        assert_eq!(
            &*select(&Arc::default(), Some(7), bank),
            "ambient.nether_wastes.loop"
        );
        assert_eq!(
            &*select(&definitions, None, bank),
            "ambient.nether_wastes.loop"
        );
        let before = select(&definitions, Some(7), bank);
        engine.install_server(Some(Arc::default()));
        let after = select(&definitions, Some(7), engine.bank().unwrap());
        assert_eq!(before, after);
        assert!(!Arc::ptr_eq(&before, &after));
    }
}
