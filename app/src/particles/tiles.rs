use assets::{MATERIAL_FLAG_TINT_MASK, NetworkIdMode};
use chunk_pipeline::WorldStream;
use particles::{
    TileRequest,
    tiles::{material_stage_tint, material_tint},
};

/// A block-textured particle tile with its gamma-space material tint.
pub(super) struct BlockTile {
    pub(super) tile: TileRequest,
    pub(super) tint: [f32; 4],
}

pub(super) fn block_tile(
    system: &particles::ParticleSystem,
    stream: &WorldStream,
    mode: NetworkIdMode,
    network_id: u32,
    block: [i32; 3],
) -> Option<BlockTile> {
    let (tile, flags) = system.terrain_tile(stream.runtime_assets(), mode, network_id)?;
    Some(BlockTile {
        tile,
        tint: biome_tint(stream, flags, block),
    })
}

/// Resolves stage or biome colour, using the dimension fallback until its column arrives.
pub(super) fn biome_tint(stream: &WorldStream, flags: u32, block: [i32; 3]) -> [f32; 4] {
    if let Some(tint) = material_stage_tint(flags) {
        return tint;
    }
    if flags & MATERIAL_FLAG_TINT_MASK == 0 {
        return [1.0; 4];
    }
    let center = block.map(|c| c as f32 + 0.5);
    let raw = stream
        .camera_biome_id(center)
        .unwrap_or_else(|| client_world::ingestion::default_biome_id(stream.current_dimension()));
    let tints = stream.resolved_biome_tints_snapshot();
    let Some(record) = tints.records.get(tints.dense_index(raw) as usize) else {
        return [1.0; 4];
    };
    material_tint(record, flags)
}

#[cfg(test)]
#[path = "tiles/biome_tests.rs"]
mod biome_tests;

#[cfg(test)]
mod tests {
    use assets::{BlockFace, MATERIAL_FLAG_TINT_MASK, NetworkIdMode, RuntimeAssets, TextureRef};
    use particles::tiles::terrain_tile;

    #[test]
    fn stem_colour_survives_particle_routing_without_a_loaded_biome() {
        let stream = chunk_pipeline::WorldStream::new(protocol::WorldBootstrap {
            dimension: 0,
            local_player_runtime_id: 1,
            local_player_unique_id: 1,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
            block_network_ids_are_hashes: false,
        });
        for growth in [0, 7] {
            let flags = assets::stem::material_flags(growth).unwrap();
            let rgb = assets::stem::colour(growth).unwrap();
            assert_eq!(
                super::biome_tint(&stream, flags, [0; 3]),
                [
                    rgb[0] as f32 / 255.0,
                    rgb[1] as f32 / 255.0,
                    rgb[2] as f32 / 255.0,
                    1.0
                ]
            );
        }
        assert_eq!(super::biome_tint(&stream, 0, [0; 3]), [1.0; 4]);
    }

    #[test]
    fn real_carrier_terrain_tiles_resolve_stone_deepslate_and_grass() {
        use assets::carriers::startup::{
            AssetPathSource, DEFAULT_ASSET_PATH, select_asset_path_from_environment,
        };
        let default = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join(DEFAULT_ASSET_PATH);
        let selection = select_asset_path_from_environment(None, &default);
        let path = &selection.path;
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    && selection.source == AssetPathSource::Default =>
            {
                eprintln!(
                    "skipping real_carrier_terrain_tiles_resolve_stone_deepslate_and_grass: missing world carrier fixture ({})",
                    path.display()
                );
                return;
            }
            Err(error) => panic!("world carrier fixture {}: {error}", path.display()),
        };
        let assets = RuntimeAssets::decode(&bytes).unwrap();
        let records = assets::read_registry_for_protocol(
            assets::pinned_block_registry_bytes(),
            assets::active_content_registry_protocol(),
        )
        .unwrap();
        for name in [
            "minecraft:stone",
            "minecraft:deepslate",
            "minecraft:grass_block",
        ] {
            let states = records
                .iter()
                .filter(|record| &*record.name == name)
                .collect::<Vec<_>>();
            assert!(!states.is_empty(), "pinned registry is missing {name}");
            for record in states {
                let (tile, flags) =
                    terrain_tile(&assets, NetworkIdMode::Sequential, record.sequential_id).unwrap();
                let down = assets.material(
                    assets
                        .resolve(NetworkIdMode::Sequential, record.sequential_id)
                        .face(BlockFace::Down)
                        .material_id(),
                );
                assert_eq!(
                    tile.key,
                    (u64::from(down.texture.page()) << 32) | u64::from(down.texture.layer())
                );
                assert_ne!(down.texture, TextureRef::DIAGNOSTIC);
                assert!(!tile.pixels.as_chunks::<4>().0.contains(&[255, 0, 255, 255]));
                if name == "minecraft:grass_block" {
                    assert_eq!(flags & MATERIAL_FLAG_TINT_MASK, 0);
                }
            }
        }
    }
}
