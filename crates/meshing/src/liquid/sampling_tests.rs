use super::*;

#[path = "../../tests/support/liquid_fixtures.rs"]
mod fixtures;

/// Checks both fill orders, repeated hits, all corner heights and flow against uncached resolution.
fn assert_matches_direct(assets: &RuntimeAssets, center: &world::SubChunk) {
    let classifier = BlockClassifier::new(fixtures::AIR);
    let mut neighbourhood = MeshNeighbourhood::new(center);
    // Known and unknown sources share every halo face; wider samples use the direct fallback.
    for x in -1_i8..=1 {
        for y in -1_i8..=1 {
            for z in -1_i8..=1 {
                if (x + y + z) % 2 != 0 {
                    assert!(neighbourhood.insert([x, y, z], center));
                }
            }
        }
    }
    let mut sampler_scratch = sampler::SamplerScratch::default();
    let mut cached = Sampler::new(
        classifier,
        assets,
        NetworkIdMode::Sequential,
        None,
        &mut sampler_scratch,
    );
    let mut direct = DirectSampler {
        classifier,
        assets,
        mode: NetworkIdMode::Sequential,
    };
    let coordinates: Vec<_> = (-2..=17)
        .flat_map(|x| (-2..=17).flat_map(move |y| (-2..=17).map(move |z| [x, y, z])))
        .chain([[-16, 0, 0], [31, 0, 0], [-17, 0, 0], [32, 0, 0]])
        .collect();
    for pass in 0..3 {
        for &coordinate in &coordinates {
            if pass != 0 || coordinate[0] % 2 != 0 {
                assert_eq!(
                    cached.occlusion_part(&neighbourhood, coordinate),
                    direct.occlusion_part(&neighbourhood, coordinate),
                    "occlusion at {coordinate:?}"
                );
            }
            assert_eq!(
                cached.liquid_part(&neighbourhood, coordinate),
                direct.liquid_part(&neighbourhood, coordinate),
                "liquid at {coordinate:?}"
            );
            if pass == 0 && coordinate[0] % 2 == 0 {
                assert_eq!(
                    cached.occlusion_part(&neighbourhood, coordinate),
                    direct.occlusion_part(&neighbourhood, coordinate),
                    "occlusion at {coordinate:?}"
                );
            }
        }
    }
    for x in 0..16 {
        for y in 0..16 {
            for z in 0..16 {
                let coordinate = [x, y, z];
                let Some(cell) = direct.liquid(&neighbourhood, coordinate) else {
                    continue;
                };
                assert_eq!(
                    corner_heights(&mut cached, &neighbourhood, coordinate, cell.identity),
                    corner_heights(&mut direct, &neighbourhood, coordinate, cell.identity),
                    "corners at {coordinate:?}"
                );
                assert_eq!(
                    flow_gradient(&mut cached, &neighbourhood, coordinate, cell),
                    flow_gradient(&mut direct, &neighbourhood, coordinate, cell),
                    "flow at {coordinate:?}"
                );
            }
        }
    }
}

#[test]
fn liquid_sampler_matches_direct_for_dense_flowing_sparse_and_overflow_scenes() {
    let assets = fixtures::runtime_assets();
    for name in fixtures::SCENES {
        assert_matches_direct(&assets, &fixtures::scene(name));
    }
}

#[test]
fn liquid_sampler_preserves_layered_unsupported_and_unknown_cells() {
    let assets = fixtures::runtime_assets();
    let primary = fixtures::values(|[x, y, z]| match (x + y + z) % 6 {
        0 => fixtures::SOLID,
        1 => fixtures::GLASS,
        2 => fixtures::INVALID_LEVEL,
        3 => fixtures::UNSUPPORTED,
        4 => u32::MAX,
        _ => fixtures::AIR,
    });
    let liquid = fixtures::values(|[x, y, z]| {
        if (x + y + z) % 3 == 0 {
            fixtures::AIR
        } else {
            1 + u32::from((x + y + z) % 32)
        }
    });
    assert_matches_direct(&assets, &fixtures::chunk(&[primary, liquid]));
}

#[test]
fn liquid_sampler_initializes_neighbour_resolvers_lazily_and_reuses_scratch() {
    let assets = fixtures::runtime_assets();
    let center = fixtures::scene("ocean");
    let neighbor = fixtures::scene("flowing_mixed");
    let classifier = BlockClassifier::new(fixtures::AIR);
    let mut neighbourhood = MeshNeighbourhood::new(&center);
    for offset in world::MeshNeighbourhood::liquid_sample_offsets() {
        if offset != [0, 0, 0] {
            assert!(neighbourhood.insert(offset, &neighbor));
        }
    }

    let mut sampler_scratch = sampler::SamplerScratch::default();
    let mut sampler = Sampler::new(
        classifier,
        &assets,
        NetworkIdMode::Sequential,
        None,
        &mut sampler_scratch,
    );
    assert!(sampler.resolvers.iter().all(Option::is_none));

    assert!(sampler.liquid_part(&neighbourhood, [4, 4, 4]).is_some());
    assert_eq!(
        sampler
            .resolvers
            .iter()
            .filter(|slot| slot.is_some())
            .count(),
        1
    );
    assert!(sampler.resolvers[sampler::offset_index([0, 0, 0])].is_some());

    assert!(sampler.liquid_part(&neighbourhood, [16, 4, 4]).is_some());
    assert_eq!(
        sampler
            .resolvers
            .iter()
            .filter(|slot| slot.is_some())
            .count(),
        2
    );
    assert!(sampler.resolvers[sampler::offset_index([1, 0, 0])].is_some());

    drop(sampler);
    assert!(sampler_scratch.retained_bytes() > 0);
}

#[test]
fn mesh_scratch_reuses_warm_liquid_buffers_without_leaking_stale_quads() {
    let assets = fixtures::runtime_assets();
    let classifier = BlockClassifier::new(fixtures::AIR);
    let liquid_section = fixtures::scene("flowing_mixed");
    let neighbor_section = fixtures::scene("surface");
    let dry_section = fixtures::scene("dry");
    let mut liquid_neighbourhood = MeshNeighbourhood::new(&liquid_section);
    assert!(liquid_neighbourhood.insert([1, 0, 0], &neighbor_section));
    let dry_neighbourhood = MeshNeighbourhood::new(&dry_section);

    let mut scratch = crate::MeshScratch::default();
    assert_eq!(scratch.retained_bytes(), 0);

    let first = crate::mesh_sub_chunk_in_neighbourhood_with_scratch(
        &classifier,
        &assets,
        NetworkIdMode::Sequential,
        &liquid_neighbourhood,
        &crate::FullBrightLightSampler,
        crate::MeshOptions::default(),
        &mut scratch,
    );
    assert!(!first.liquid_quads().is_empty());
    assert!(scratch.liquids.quads().is_empty());
    let retained_after_liquid = scratch.retained_bytes();
    assert!(retained_after_liquid > sampler::HALO_VOLUME * size_of::<u32>());

    let empty = crate::mesh_sub_chunk_in_neighbourhood_with_scratch(
        &classifier,
        &assets,
        NetworkIdMode::Sequential,
        &dry_neighbourhood,
        &crate::FullBrightLightSampler,
        crate::MeshOptions::default(),
        &mut scratch,
    );
    assert!(empty.liquid_quads().is_empty());
    assert!(empty.liquid_lighting().is_empty());
    assert_eq!(scratch.retained_bytes(), retained_after_liquid);

    let second = crate::mesh_sub_chunk_in_neighbourhood_with_scratch(
        &classifier,
        &assets,
        NetworkIdMode::Sequential,
        &liquid_neighbourhood,
        &crate::FullBrightLightSampler,
        crate::MeshOptions::default(),
        &mut scratch,
    );
    assert_eq!(second, first);
    assert_eq!(scratch.retained_bytes(), retained_after_liquid);
}
