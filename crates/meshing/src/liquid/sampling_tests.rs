use super::*;

#[path = "../../tests/support/liquid_fixtures.rs"]
mod fixtures;

/// Mixes barriers, unsupported states and unknown blocks with liquids in the extra layer.
fn layered_scene() -> world::SubChunk {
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
    fixtures::chunk(&[primary, liquid])
}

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
    assert_matches_direct(&assets, &layered_scene());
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

/// Scatters flowing levels of two liquids, roofs, floors and gaps through still water.
fn broken_sea() -> world::SubChunk {
    fixtures::chunk(&[fixtures::values(|[x, y, z]| {
        let seed = (u32::from(x) << 8 | u32::from(y) << 4 | u32::from(z)) + 1;
        let hash = (seed.wrapping_mul(0x9e37_79b1) >> 16).wrapping_mul(0x85eb_ca6b) >> 16;
        match hash % 20 {
            0..=11 => 1,
            12..=13 => 1 + (hash >> 8) % 32,
            14..=16 => fixtures::SOLID,
            17 => fixtures::GLASS,
            18 => fixtures::HALF_OPAQUE,
            _ => fixtures::AIR,
        }
    })])
}

/// Light and occlusion that differ between nearby cells.
struct PositionLight;

impl crate::lighting::LightingInputs for PositionLight {
    fn occludes(&self, [x, y, z]: [i32; 3]) -> bool {
        (x + 2 * y + 3 * z).rem_euclid(5) == 0
    }

    fn sample(&self, [x, y, z]: [i32; 3]) -> crate::MeshLightSample {
        let level = |value: i32| value.rem_euclid(16) as u8;
        crate::MeshLightSample::try_new(level(x + 3 * y + 5 * z), level(7 * x + y + 2 * z)).unwrap()
    }
}

/// Emits every face from surface heights and flow computed for each cell in advance.
fn eager_quads(
    direct: &mut DirectSampler<'_>,
    neighbourhood: &MeshNeighbourhood<'_>,
    water_filled: &[u32],
) -> Vec<PackedLiquidQuad> {
    let classifier = direct.classifier;
    let mut quads = Vec::new();
    for linear in 0..4096 {
        let origin = [linear >> 8, (linear >> 4) & 15, linear & 15];
        let Some(cell) = direct.liquid(neighbourhood, origin) else {
            continue;
        };
        let heights = corner_heights(direct, neighbourhood, origin, cell.identity);
        let gradient = flow_gradient(direct, neighbourhood, origin, cell);
        let mut top_emitted = false;
        for face in [
            Face::PositiveY,
            Face::NegativeX,
            Face::PositiveX,
            Face::NegativeZ,
            Face::PositiveZ,
            Face::NegativeY,
        ] {
            let adjacent = add(origin, face_offset(face));
            let top = face == Face::PositiveY;
            let solid = direct.solid(neighbourhood, adjacent, opposite_face(face))
                && (!top || heights == [LiquidLevel::FULL_HEIGHT; 4]);
            let water_blocked = !cell.depth_writing
                && (direct
                    .contributors(neighbourhood, adjacent)
                    .and_then(ResolvedContributors::primary_network_value)
                    .is_some_and(|value| water_filled.contains(&value))
                    || (!top && !layer_is_air(classifier, neighbourhood, 1, adjacent)));
            if solid || water_blocked || compatible(direct, neighbourhood, adjacent, cell.identity)
            {
                continue;
            }
            top_emitted |= top;
            let [north_west, north_east, south_east, south_west] = heights;
            let face_heights = match face {
                Face::PositiveY => heights,
                Face::NegativeY => [0; 4],
                Face::NegativeX => [0, north_west, south_west, 0],
                Face::PositiveX => [0, south_east, north_east, 0],
                Face::NegativeZ => [0, north_east, north_west, 0],
                Face::PositiveZ => [0, south_west, south_east, 0],
            };
            let material = if top {
                cell.top_material(gradient != [0, 0])
            } else {
                cell.material(face)
            };
            let quad = pack(
                origin.map(|axis| axis as u8),
                face,
                face_heights,
                material,
                gradient,
                cell.level,
                cell.depth_writing,
            );
            quads.push(if face == Face::NegativeY {
                quad
            } else {
                quad.with_top_height_inset(top_emitted)
                    .with_two_sided(top || layer_is_air(classifier, neighbourhood, 0, adjacent))
            });
        }
    }
    quads.sort_by_key(|quad| quad.is_depth_writing());
    quads
}

#[test]
fn hidden_cells_leave_quads_order_and_lighting_unchanged_when_neighbours_change() {
    let assets = fixtures::runtime_assets();
    let classifier = BlockClassifier::new(fixtures::AIR);
    let mode = NetworkIdMode::Sequential;
    let mut scenes: Vec<_> = fixtures::SCENES.map(fixtures::scene).into();
    scenes.extend([layered_scene(), broken_sea()]);
    let mut scratch = LiquidScratch::default();
    for (index, center) in scenes.iter().enumerate() {
        let isolated = MeshNeighbourhood::new(center);
        let mut enclosed = MeshNeighbourhood::new(center);
        let mut varied = MeshNeighbourhood::new(center);
        for (slot, offset) in MeshNeighbourhood::adjacent_offsets().enumerate() {
            assert!(enclosed.insert(offset, center));
            if slot % 4 != 0 {
                assert!(varied.insert(offset, &scenes[(index + slot) % scenes.len()]));
            }
        }
        let facts = PaletteFacts::new(classifier, &assets, mode, center);
        for neighbourhood in [&isolated, &enclosed, &varied, &isolated] {
            for water_filled in [&[][..], &[fixtures::SOLID, fixtures::GLASS]] {
                mesh_liquids(
                    classifier,
                    &assets,
                    mode,
                    neighbourhood,
                    &facts,
                    &PositionLight,
                    water_filled,
                    &mut scratch,
                );
                let mut direct = DirectSampler {
                    classifier,
                    assets: &assets,
                    mode,
                };
                let quads: Vec<_> = (0..)
                    .zip(eager_quads(&mut direct, neighbourhood, water_filled))
                    .map(|(index, quad)| quad.with_lighting_index(index))
                    .collect();
                let lighting: Vec<_> = quads
                    .iter()
                    .map(|quad| {
                        crate::lighting::bake_liquid_quad(
                            &PositionLight,
                            quad.origin().map(i32::from),
                            quad.face(),
                            lighting_positions(quad.face(), quad.heights()),
                        )
                    })
                    .collect();
                assert!(scratch.quads() == quads, "quads of scene {index}");
                assert!(scratch.lighting() == lighting, "lighting of scene {index}");
            }
        }
    }
}

#[test]
fn enclosed_sea_emits_nothing_until_one_cell_opens() {
    let assets = fixtures::runtime_assets();
    let classifier = BlockClassifier::new(fixtures::AIR);
    let mode = NetworkIdMode::Sequential;
    let sea = fixtures::scene("ocean");
    let opened = fixtures::chunk(&[fixtures::values(|cell| {
        if cell == [5, 6, 7] { fixtures::AIR } else { 1 }
    })]);
    let mut scratch = LiquidScratch::default();
    for (center, faces) in [(&sea, 0), (&opened, 6), (&sea, 0)] {
        let mut neighbourhood = MeshNeighbourhood::new(center);
        for offset in MeshNeighbourhood::adjacent_offsets() {
            assert!(neighbourhood.insert(offset, &sea));
        }
        mesh_liquids(
            classifier,
            &assets,
            mode,
            &neighbourhood,
            &PaletteFacts::new(classifier, &assets, mode, center),
            &PositionLight,
            &[],
            &mut scratch,
        );
        assert_eq!(scratch.quads().len(), faces);
    }
}
