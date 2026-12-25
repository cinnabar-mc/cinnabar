use super::*;

const STONE: u32 = 1;
const SLAB: u32 = 2;

/// The four corners of the lower slab's face with model face id `face`.
fn slab_face(face: u32) -> [[i16; 3]; 4] {
    let (low, high) = ([0; 3], [256, 128, 256]);
    let axis = [1, 0, 2][(face as usize - 1) / 2];
    let plane = if face.is_multiple_of(2) { high } else { low }[axis];
    let (a, b) = ((axis + 1) % 3, (axis + 2) % 3);
    [
        [low[a], low[b]],
        [high[a], low[b]],
        [high[a], high[b]],
        [low[a], high[b]],
    ]
    .map(|[on_a, on_b]| {
        let mut corner = [plane; 3];
        corner[a] = on_a;
        corner[b] = on_b;
        corner
    })
}

/// An opaque cube and a lower slab with the face and cull flags of the compiled block.
fn model_assets() -> RuntimeAssets {
    let base = RuntimeAssets::diagnostic();
    let mut texture = base.texture_array().clone();
    texture.layers = 1;
    let stone = BlockVisual {
        native_material: assets::native_material::NativeMaterialFacts::Unresolved,
        faces: [0; 6],
        flags: BlockFlags::CUBE_GEOMETRY | BlockFlags::OCCLUDES_FULL_FACE,
        kind: VisualKind::Cube,
        support: VisualSupport::VanillaFallback,
        contributor_role: ContributorRole::Primary,
        model_template: NO_MODEL_TEMPLATE,
        animation: NO_ANIMATION,
        variant: 0,
        destroy: assets::compiled::block_destroy::BlockDestroyFacts::Unresolved,
    };
    let slab = BlockVisual {
        flags: BlockFlags::empty(),
        kind: VisualKind::Model,
        model_template: 0,
        ..stone
    };
    let model_quads = [0x33, 0x44, 0x11, 0x02, 0x55, 0x66].map(|flags| ModelQuad {
        positions: slab_face(flags & 7),
        uvs: [[0, 0], [4096, 0], [4096, 4096], [0, 4096]],
        material: 0,
        flags,
    });
    base.with_block_overlay(
        STONE,
        &BlockOverlay {
            visuals: vec![stone, slab],
            light_properties: vec![LightProperties::OPAQUE_DARK, LightProperties::default()],
            materials: vec![Material {
                texture: TextureRef::new(1, 0).unwrap(),
                flags: 0,
                ..Material::unvaried()
            }],
            model_templates: vec![ModelTemplate {
                quad_start: 0,
                quad_count: 6,
                flags: 0,
            }],
            model_quads: model_quads.to_vec(),
            textures: vec![texture],
            ..Default::default()
        },
    )
    .unwrap()
}

/// Stone to half height, paved with slabs: only their undersides are hidden.
fn slab_floor(_x: u8, y: u8, _z: u8) -> u32 {
    match y {
        0..8 => 1,
        8 => 2,
        _ => 0,
    }
}

/// The mixed terrain paved with slabs, whose sides also meet the taller columns.
fn slab_terrain(x: u8, y: u8, z: u8) -> u32 {
    match (mixed_id(x, y, z), y) {
        (AIR, 1..) if mixed_id(x, y - 1, z) != AIR => 2,
        (AIR, _) => 0,
        _ => 1,
    }
}

/// Meshes one section of slabs. Never inlined, so a profile can collect this call alone.
#[inline(never)]
fn mesh_model_section(assets: &RuntimeAssets, neighbourhood: &MeshNeighbourhood<'_>) -> ChunkMesh {
    let sampler = |[x, y, z]: [i32; 3]| {
        MeshLightSample::try_new((x + z).rem_euclid(16) as u8, y.clamp(0, 15) as u8).unwrap()
    };
    mesh_sub_chunk_in_neighbourhood_with_lighting(
        &BlockClassifier::new(AIR),
        assets,
        MODE,
        neighbourhood,
        &sampler,
    )
}

/// Measures sections of slabs with some faces hidden by the blocks around them.
pub(super) fn meshing_models(c: &mut Criterion) {
    let assets = model_assets();
    let empty = uniform_chunk(AIR);
    let mut group = c.benchmark_group("meshing/models");
    for (name, id_at) in [
        ("slab_floor", slab_floor as fn(u8, u8, u8) -> u32),
        ("slab_terrain", slab_terrain),
    ] {
        let chunk = chunk_with_palette(id_at, [AIR, STONE, SLAB]);
        let neighbourhood = surrounded_by(&chunk, &empty);
        group.bench_function(name, |b| {
            let mesh = mesh_sub_chunk_in_neighbourhood(
                &BlockClassifier::new(AIR),
                &assets,
                MODE,
                &neighbourhood,
            );
            let drawn = mesh.model_draw_refs().len();
            assert!(0 < drawn && drawn < mesh.model_lighting().len());
            b.iter(|| {
                black_box(mesh_model_section(
                    black_box(&assets),
                    black_box(&neighbourhood),
                ))
            });
        });
    }
    group.finish();
}
