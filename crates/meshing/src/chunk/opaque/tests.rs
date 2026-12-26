use assets::{
    BlockOverlay, BlockVisual, ContributorRole, LightProperties, Material, NO_ANIMATION,
    NO_MODEL_TEMPLATE, NetworkIdMode, RuntimeAssets, TextureRef, VisualKind, VisualSupport,
};
use world::{BLOCKS_PER_SUB_CHUNK, MeshNeighbourhood, SubChunk};

use super::*;
use crate::BlockClassifier;

const AIR: u32 = 0;
const STONE: u32 = 1;
const ORE: u32 = 2;
const GLASS: u32 = 3;

/// Two occluding cubes and one cube that hides nothing behind it.
fn cube_assets() -> RuntimeAssets {
    let base = RuntimeAssets::diagnostic();
    let mut texture = base.texture_array().clone();
    texture.layers = 1;
    let cube = |flags| BlockVisual {
        native_material: assets::native_material::NativeMaterialFacts::Unresolved,
        faces: [0; 6],
        flags,
        kind: VisualKind::Cube,
        support: VisualSupport::VanillaFallback,
        contributor_role: ContributorRole::Primary,
        model_template: NO_MODEL_TEMPLATE,
        animation: NO_ANIMATION,
        variant: 0,
        destroy: assets::compiled::block_destroy::BlockDestroyFacts::Unresolved,
    };
    let solid = BlockFlags::CUBE_GEOMETRY | BlockFlags::OCCLUDES_FULL_FACE;
    base.with_block_overlay(
        1,
        &BlockOverlay {
            visuals: vec![cube(solid), cube(solid), cube(BlockFlags::CUBE_GEOMETRY)],
            light_properties: vec![LightProperties::OPAQUE_DARK; 3],
            materials: vec![Material {
                texture: TextureRef::new(1, 0).unwrap(),
                flags: 0,
                ..Material::unvaried()
            }],
            textures: vec![texture],
            ..Default::default()
        },
    )
    .unwrap()
}

/// A patterned layer repeating `palette`, irregular along every axis.
fn layer(palette: &[u32]) -> [u32; BLOCKS_PER_SUB_CHUNK] {
    let mut seed = 0x9e37_79b9_u32;
    std::array::from_fn(|_| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        palette[seed as usize % palette.len()]
    })
}

/// Every way a section answers: constant, one shared class, one layer, several layers, and more
/// layer combinations than a section decodes. Ids past the overlay resolve as diagnostics.
fn sections() -> Vec<SubChunk> {
    let many_and = |id| (0..100).chain([id; 100]).collect::<Vec<_>>();
    [
        vec![layer(&[AIR])],
        vec![layer(&[STONE])],
        vec![layer(&[GLASS])],
        vec![layer(&[STONE, ORE])],
        vec![layer(&[AIR, STONE])],
        vec![layer(&[STONE, GLASS])],
        vec![layer(&[AIR, GLASS])],
        vec![layer(&[AIR, STONE, GLASS, ORE, 40])],
        vec![layer(&[STONE, ORE, AIR]), layer(&[AIR])],
        vec![layer(&[AIR, STONE, GLASS]), layer(&[AIR, AIR, ORE])],
        vec![layer(&many_and(STONE)), layer(&many_and(AIR))],
        vec![std::array::from_fn(
            |linear| if linear < 3000 { AIR } else { STONE },
        )],
    ]
    .iter()
    .map(|layers| SubChunk::from_runtime_layers(layers))
    .collect()
}

/// Whether a face shows, from each voxel's own answer: a cube whose neighbour, open when absent,
/// does not fully occlude it.
fn shows<'a>(
    facts_of: &impl Fn(&'a SubChunk) -> PaletteFacts<'a>,
    own: &PaletteFacts<'_>,
    neighbour: Option<&'a SubChunk>,
    face: Face,
) -> Columns {
    let neighbour = neighbour.map(facts_of);
    let offset = face_offset(face);
    let mut columns = [[0; SIDE]; SIDE];
    for (v, row) in columns.iter_mut().enumerate() {
        for (u, column) in row.iter_mut().enumerate() {
            for slice in 0..SIDE {
                let cell = block_coordinate(face, slice, u, v);
                let beyond: [i32; 3] =
                    std::array::from_fn(|axis| cell[axis] as i32 + i32::from(offset[axis]));
                let inside = beyond.iter().all(|value| (0..SIDE as i32).contains(value));
                let [x, y, z] = beyond.map(|value| value.rem_euclid(SIDE as i32) as usize);
                let hidden = if inside {
                    Some(own)
                } else {
                    neighbour.as_ref()
                }
                .is_some_and(|facts| {
                    facts
                        .at(x, y, z)
                        .flags
                        .contains(BlockFlags::OCCLUDES_FULL_FACE)
                });
                let cube = own.at(cell[0], cell[1], cell[2]).emits_cube_geometry();
                *column |= u64::from(cube && !hidden) << slice;
            }
        }
    }
    columns
}

#[test]
fn exposed_faces_match_every_voxels_own_answer_beside_every_kind_of_neighbour() {
    let visuals = cube_assets();
    let classifier = BlockClassifier::new(AIR);
    let mode = NetworkIdMode::Sequential;
    let sections = sections();
    let packed = |section| PaletteFacts::new(classifier, &visuals, mode, section);
    for (own_index, own) in sections.iter().enumerate() {
        let answers = packed(own);
        let mut facts = packed(own);
        facts.decode_voxels();
        let masks = VisibilityMasks::from_facts(&facts);
        for x in 0..SIDE {
            for y in 0..SIDE {
                for z in 0..SIDE {
                    let occluded = answers
                        .at(x, y, z)
                        .flags
                        .contains(BlockFlags::OCCLUDES_FULL_FACE);
                    assert_eq!(
                        [
                            masks.occluders.x[y][z] >> x,
                            masks.occluders.y[x][z] >> y,
                            masks.occluders.z[x][y] >> z,
                        ]
                        .map(|column| column & 1 == 1),
                        [occluded; 3],
                        "section {own_index} voxel {x},{y},{z}"
                    );
                }
            }
        }
        let neighbours = sections.iter().map(Some).chain([None]);
        for (neighbour_index, neighbour) in neighbours.enumerate() {
            let mut neighbourhood = MeshNeighbourhood::new(own);
            if let Some(neighbour) = neighbour {
                for face in Face::ALL {
                    assert!(neighbourhood.insert(face_offset(face), neighbour));
                }
            }
            let bits = crate::palette_bits::NeighbourhoodBlockBits::new(
                classifier,
                &visuals,
                mode,
                &neighbourhood,
            );
            let leaves = crate::chunk::leaves::LeafOcclusion::new(&bits, true, false);
            let neighbour_facts = std::array::from_fn(|_| OnceCell::new());
            let context = PaletteResolutionContext {
                classifier,
                visuals: &visuals,
                network_id_mode: mode,
                neighbourhood: &neighbourhood,
            };
            for face in Face::ALL {
                let expected = shows(&packed, &answers, neighbour, face);
                let slices = expected.iter().flatten().fold(0, |mask, bits| mask | bits);
                assert_eq!(
                    exposed_columns(context, face, &masks, &neighbour_facts, &leaves),
                    (expected, slices),
                    "section {own_index} {face:?} beside {neighbour_index}"
                );
            }
        }
    }
}
