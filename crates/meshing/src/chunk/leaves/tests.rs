use assets::{
    BLOCK_VISUAL_VARIANT_NONSEASONAL_LEAF, BlockFlags, BlockOverlay, BlockVisual, ContributorRole,
    LightProperties, Material, NetworkIdMode, RuntimeAssets, SEASONAL_LEAF_MATERIAL_COUNT,
    TextureRef, VisualKind, VisualSupport,
};
use world::{MeshNeighbourhood, RawBlockIds, SubChunk};

use super::*;
use crate::{BlockClassifier, chunk::opaque::block_coordinate};

const AIR: u32 = 0;
const STONE: u32 = 1;
const LEAF: u32 = 2;
const UNREGISTERED: u32 = 40;
/// Transparent, opaque and cutout-only leaves, as `(transparent, cutout_only)`.
const LEAF_MODES: [(bool, bool); 3] = [(true, false), (false, false), (true, true)];

fn stone_and_leaf_assets() -> RuntimeAssets {
    let base = RuntimeAssets::diagnostic();
    let mut texture = base.texture_array().clone();
    texture.layers = 1;
    let visual = |flags, variant| {
        let mut visual = BlockVisual::diagnostic(flags, ContributorRole::Primary);
        visual.kind = VisualKind::Cube;
        visual.support = VisualSupport::VanillaFallback;
        visual.variant = variant;
        visual
    };
    let material = Material {
        texture: TextureRef::new(1, 0).unwrap(),
        ..Material::unvaried()
    };
    base.with_block_overlay(
        1,
        &BlockOverlay {
            visuals: vec![
                visual(
                    BlockFlags::CUBE_GEOMETRY | BlockFlags::OCCLUDES_FULL_FACE,
                    0,
                ),
                visual(
                    BlockFlags::CUBE_GEOMETRY | BlockFlags::LEAF_MODEL,
                    BLOCK_VISUAL_VARIANT_NONSEASONAL_LEAF,
                ),
            ],
            light_properties: vec![LightProperties::OPAQUE_DARK; 2],
            materials: vec![material; SEASONAL_LEAF_MATERIAL_COUNT as usize],
            textures: vec![texture],
            ..Default::default()
        },
    )
    .unwrap()
}

/// A section whose storages scatter their whole palette over the voxels; one value is uniform.
fn section(storages: &[&[u32]]) -> SubChunk {
    let zig_zag = |value: usize| (value * 2) as u8;
    let mut seed = 0x9e37_79b9_u32;
    let mut bytes = vec![9, storages.len() as u8, 0];
    for palette in storages {
        if let [value] = palette {
            bytes.extend([1, zig_zag(*value as usize)]);
            continue;
        }
        bytes.push((2 << 1) | 1);
        for _ in 0..256 {
            let mut word = 0_u32;
            for slot in 0..16 {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                word |= (seed % palette.len() as u32) << (slot * 2);
            }
            bytes.extend(word.to_le_bytes());
        }
        bytes.push(zig_zag(palette.len()));
        bytes.extend(palette.iter().map(|&value| zig_zag(value as usize)));
    }
    SubChunk::decode(&bytes, &RawBlockIds { air: AIR })
}

fn surrounded<'a>(center: &'a SubChunk, neighbour: Option<&'a SubChunk>) -> MeshNeighbourhood<'a> {
    let mut neighbourhood = MeshNeighbourhood::new(center);
    if let Some(neighbour) = neighbour {
        for face in Face::ALL {
            assert!(neighbourhood.insert(face_offset(face), neighbour));
        }
    }
    neighbourhood
}

// Skipping a slice drops its queries, so each one must be a query that answers false and
// records no registry miss.
#[test]
fn skipped_slices_never_cull_a_face_or_count_a_missing_block() {
    let assets = stone_and_leaf_assets();
    let sections = [
        section(&[&[AIR]]),
        section(&[&[LEAF]]),
        section(&[&[UNREGISTERED]]),
        section(&[&[AIR, STONE]]),
        section(&[&[AIR, STONE, LEAF]]),
        section(&[&[AIR, STONE, UNREGISTERED]]),
        section(&[&[AIR, STONE], &[AIR, LEAF, UNREGISTERED]]),
        section(&[&[AIR, LEAF], &[AIR, STONE]]),
    ];
    let mut skipped = 0;
    for center in &sections {
        for neighbour in std::iter::once(None).chain(sections.iter().map(Some)) {
            let neighbourhood = surrounded(center, neighbour);
            for (transparent, cutout_only) in LEAF_MODES {
                let bits = NeighbourhoodBlockBits::new(
                    BlockClassifier::new(AIR),
                    &assets,
                    NetworkIdMode::Sequential,
                    &neighbourhood,
                );
                let missing = assets.missing_count();
                let leaves = LeafOcclusion::new(&bits, transparent, cutout_only);
                for face in Face::ALL {
                    let cullable = leaves.cullable_slices(face);
                    for slice in (0..SIDE).filter(|slice| cullable & (1 << slice) == 0) {
                        for cell in 0..SIDE * SIDE {
                            let coordinate =
                                block_coordinate(face, slice, cell % SIDE, cell / SIDE);
                            assert!(!leaves.culls_face(coordinate, face));
                            skipped += 1;
                        }
                    }
                }
                assert_eq!(assets.missing_count(), missing);
            }
        }
    }
    assert!(skipped > 0);
}

#[test]
fn cullable_slices_follow_the_primary_storage_on_each_side_of_the_border() {
    let assets = stone_and_leaf_assets();
    let leafless = section(&[&[AIR, STONE], &[AIR, LEAF]]);
    let leafy = section(&[&[AIR, STONE, LEAF]]);
    let unregistered = section(&[&[AIR, UNREGISTERED]]);
    for face in Face::ALL {
        let boundary = boundary_bit(face);
        let interior = FULL_COLUMN & !boundary;
        for (center, neighbour, expected) in [
            (&leafless, None, 0),
            (&leafless, Some(&leafless), 0),
            (&leafless, Some(&leafy), boundary),
            (&leafless, Some(&unregistered), boundary),
            (&leafy, None, interior),
            (&leafy, Some(&leafless), interior),
            (&unregistered, Some(&leafless), interior),
            (&leafy, Some(&leafy), FULL_COLUMN),
        ] {
            let mut neighbourhood = MeshNeighbourhood::new(center);
            if let Some(neighbour) = neighbour {
                assert!(neighbourhood.insert(face_offset(face), neighbour));
            }
            let bits = NeighbourhoodBlockBits::new(
                BlockClassifier::new(AIR),
                &assets,
                NetworkIdMode::Sequential,
                &neighbourhood,
            );
            let leaves = LeafOcclusion::new(&bits, true, false);
            for other in Face::ALL {
                let expected = if other == face {
                    expected
                } else if expected & interior != 0 {
                    FULL_COLUMN & !boundary_bit(other)
                } else {
                    0
                };
                assert_eq!(
                    leaves.cullable_slices(other),
                    expected,
                    "{face:?} {other:?}"
                );
            }
        }
    }
}
