use super::*;
use crate::{
    actor::test_material::TestMaterial,
    actor_raster,
    actor_render::tests::allocation_fault_tests::{draw_frame, fixture, publication},
    gpu_snapshot,
};
use assets::EntityRenderMaterial;
use bevy::prelude::Mut;
use render_api::{SkinRgba8, render_state::RenderState};
use render_model::{ActorMaterial, ActorRigGeometrySpan, ActorRigVertexSegments, ResidentSkin};
use std::mem::size_of_val;

#[path = "installed_armor_tests.rs"]
mod installed_armor_tests;

const SIDE: usize = 64;
const CHART: usize = 8;
/// Opaque, cutout and empty charts.
const DRESSED: [u8; 3] = [255, 128, 0];

/// The native alpha-tested entity material, as player bodies resolve it.
fn player_material() -> ActorMaterial {
    let native = assets::facts::pack::rules()
        .material_state(assets::facts::pack::ALPHA_TEST_MATERIAL)
        .unwrap();
    ActorMaterial {
        state: Some(assets::EntityRenderMaterialState {
            alpha_test: native.alpha_test,
            ..Default::default()
        }),
        render_state: Some(native.definition().render_state()),
        ..Default::default()
    }
}

/// A skin whose first three charts have these alphas; `marker` tells equal ones apart.
fn skin(alphas: [u8; 3], marker: u8) -> SkinRgba8 {
    let mut texels = [marker, 0, 0, 0].repeat(SIDE * SIDE);
    for (index, texel) in texels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (index % SIDE, index / SIDE);
        if y < CHART && x < CHART * alphas.len() {
            texel[3] = alphas[x / CHART];
        }
    }
    texels.into()
}

/// `copies` of three parallel quads, each showing one chart on both sides.
fn quads(copies: usize) -> Vec<ActorRigVertex> {
    (0..copies * 3)
        .flat_map(|face| {
            [[0, 0], [1, 1], [1, 0], [0, 0], [0, 1], [1, 1]].map(|[x, y]: [usize; 2]| {
                let uv = [face % 3 * CHART + x * CHART, y * CHART];
                let uv = uv.map(|texel| texel as f32 / SIDE as f32);
                ActorRigVertex {
                    position: [x as f32, y as f32, face as f32],
                    normal: [0.0, 0.0, 1.0],
                    uv,
                    back_uv: uv,
                    ..Default::default()
                }
            })
        })
        .collect()
}

/// Skin slots follow list order, so another list reuses the same slots for other texels.
fn players(generation: u64, skins: &[SkinRgba8], model: Vec<ActorRigVertex>) -> ActorRenderFrame {
    let mut frame = publication(generation, &vec![0; skins.len()], 1);
    let material = player_material();
    frame.instance_pages = vec![0; skins.len()].into();
    frame.skin_revision = generation;
    let mut residency = ActorSkinResidency::default();
    residency.classes[1] = skins
        .iter()
        .enumerate()
        .map(|(index, skin)| {
            Some(ResidentSkin {
                skin: skin.clone(),
                texels: Arc::clone(skin.pixels()),
                admission: generation * 1000 + index as u64,
            })
        })
        .collect();
    frame.skins = Arc::new(residency);
    frame.rig.rasters = Arc::from([material.raster()]);
    frame.rig.instances = (0..skins.len())
        .map(|index| ActorGpuInstance {
            texture_layer: render_model::pack_skin_slot(1, index),
            material: material.gpu_word(),
            uv_anim: render_model::IDENTITY_UV_ANIM,
            multitexture_layers: [u32::MAX; 2],
            ..Default::default()
        })
        .collect();
    set_model(&mut frame, model);
    frame
}

/// Replaces the single shared mesh and its published span.
fn set_model(frame: &mut ActorRenderFrame, model: Vec<ActorRigVertex>) {
    frame.rig.geometry_spans = Arc::from([ActorRigGeometrySpan {
        first_vertex: 0,
        vertex_count: model.len() as u32,
    }]);
    frame.rig.maximum_vertex_count = model.len() as u32;
    frame.rig.geometry_vertices = ActorRigVertexSegments::from_vertices(model);
}

/// Each chart has just one texel with the requested alpha.
fn armor(layers: &[[u8; 3]]) -> ActorRenderFrame {
    let rasters: Vec<_> = layers
        .iter()
        .map(|&alphas| {
            let mut pixels = vec![255; SIDE * SIDE / 2 * 4];
            for (chart, alpha) in alphas.into_iter().enumerate() {
                pixels[(chart * CHART + 1) * 4 + 3] = alpha;
            }
            render_model::EquipmentRaster {
                width: SIDE as u16,
                height: (SIDE / 2) as u16,
                rgba8: pixels.into(),
            }
        })
        .collect();
    worn(&rasters, layers.len())
}

/// Native worn meshes cycling through the layers of a single equipment page.
fn worn(rasters: &[render_model::EquipmentRaster], count: usize) -> ActorRenderFrame {
    let (pages, locations) =
        render_model::ActorArtworkPages::default().with_equipment_rasters(rasters);
    let mut frame = publication(1, &vec![0; count], 1);
    frame.artwork = Arc::new(pages);
    let locations = locations
        .iter()
        .map(|location| location.unwrap())
        .cycle()
        .take(count);
    frame.instance_pages = locations.clone().map(|location| location.page).collect();
    let material = ActorMaterial::default().legacy_worn(false);
    frame.rig.rasters = Arc::from([material.raster()]);
    for entry in Arc::make_mut(&mut frame.rig.manifest) {
        entry.rig = render_model::equipment_rig_id(0);
    }
    frame.rig.instances = locations
        .map(|location| ActorGpuInstance {
            texture_layer: location.layer,
            material: material.gpu_word(),
            glint: material.glint.parameters(),
            uv_anim: render_model::IDENTITY_UV_ANIM,
            multitexture_layers: [u32::MAX; 2],
            ..Default::default()
        })
        .collect();
    set_model(&mut frame, quads(1));
    frame
}

/// Two textures swap opaque and cutout charts but leave the same third chart empty.
fn mixed_armor(count: usize) -> ActorRenderFrame {
    let rasters = [[255, 128, 0], [128, 255, 0]].map(|alphas| render_model::EquipmentRaster {
        width: SIDE as u16,
        height: SIDE as u16,
        rgba8: Arc::clone(skin(alphas, 0).pixels()),
    });
    worn(&rasters, count)
}

/// A later frame of the same players, skins and model.
fn next(frame: &ActorRenderFrame) -> ActorRenderFrame {
    let mut frame = frame.clone();
    frame.rig.frame_generation += 1;
    frame
}

/// The draws of one renderer whose device and index buffer outlive each frame.
struct Fixture {
    faces: SkinFaceDraws,
    device: RenderDevice,
    queue: RenderQueue,
}

impl Fixture {
    fn new() -> Self {
        let (device, queue) = wgpu::Device::noop(&Default::default());
        Self {
            faces: Default::default(),
            device: RenderDevice::from(device),
            queue: RenderQueue::new(queue),
        }
    }

    /// Prepares a frame and returns its opaque draws and its alpha-tested ones.
    fn prepare(&mut self, frame: &ActorRenderFrame) -> [Vec<FaceDraw>; 2] {
        let instances = &frame.rig.instances;
        self.faces
            .prepare(frame, instances, &self.device, &self.queue);
        let span = ActorDrawSpan {
            material: instances[0].material,
            raster: frame.rig.rasters[0],
            page: frame.instance_pages[0],
            first: 0,
            count: instances.len() as u32,
            vertex_count: frame.rig.maximum_vertex_count,
        };
        [true, false].map(|solid| self.faces.draws(&span, solid).collect())
    }

    /// How many instances draw their faces separately.
    fn split(&self) -> usize {
        self.faces
            .runs
            .iter()
            .filter(|(_, faces)| faces.is_some())
            .map(|(range, _)| range.len())
            .sum()
    }
}

#[test]
fn opaque_faces_skip_the_alpha_test_and_empty_faces_are_not_drawn() {
    let frame = players(1, &[skin(DRESSED, 0)], quads(1));
    let [solid, cutout] = Fixture::new().prepare(&frame);
    assert_eq!(solid, [(Some(0..6), 0..1)]);
    assert_eq!(cutout, [(Some(6..12), 0..1)]);

    let bare = players(1, &[skin([255; 3], 0)], quads(1));
    let [solid, cutout] = Fixture::new().prepare(&bare);
    assert_eq!(solid, [(Some(0..18), 0..1)]);
    assert!(cutout.is_empty(), "nothing is left for the alpha test");
}

/// A single hole or partial alpha on every chart keeps a chainmail-like layer alpha tested.
#[test]
fn only_fully_opaque_armor_layers_skip_the_alpha_test() {
    let frame = armor(&[[255; 3], [0; 3], [254; 3], [255, 0, 128]]);
    let mut fixture = Fixture::new();
    let [solid, cutout] = fixture.prepare(&frame);
    assert_eq!(solid, [(Some(0..18), 0..1)]);
    assert_eq!(cutout, [(None, 1..4)]);
    let mut hurt = next(&frame);
    for instance in Arc::make_mut(&mut hurt.rig.instances) {
        instance.overlay_rgba8 = render_model::pack_overlay_rgba8([1.0, 0.0, 0.0, 0.4]);
    }
    assert_eq!(fixture.prepare(&hurt), [solid, cutout]);
    assert_eq!(fixture.faces.used, 18, "a flash reuses the same indices");
}

/// A baked trim adds a cutout to an otherwise opaque piece. Only the middle chart stays empty.
#[test]
fn trimmed_plain_armor_keeps_visible_faces_in_model_order() {
    let sheet = |alphas| assets::EquipmentTexture {
        identifier: "fixture".into(),
        width: SIDE as u16,
        height: (SIDE / 2) as u16,
        rgba8: Arc::from(&skin(alphas, 0).pixels()[..SIDE * SIDE / 2 * 4]),
    };
    let base = sheet([0, 0, 255]);
    let mask = sheet([128, 0, 0]);
    let trimmed = assets::item::trim::compose(
        &base,
        None,
        "gold",
        "coast",
        assets::ArmorSlot::Helmet,
        false,
        None,
        None,
        |_| Some(&mask), // Identical palettes leave the mask's colors unchanged.
    )
    .unwrap();
    let rasters = [
        trimmed,
        base,
        sheet([128, 0, 128]),
        sheet([255, 0, 255]),
        sheet([255, 255, 0]),
        sheet([0; 3]),
    ]
    .map(|image| render_model::EquipmentRaster {
        width: image.width,
        height: image.height,
        rgba8: image.rgba8,
    });
    let mut frame = worn(&rasters, rasters.len());
    let model = quads(2);
    let layer = frame.rig.instances[0].texture_layer;
    let source = Source::resolve(&frame, 0, layer).unwrap();
    let mixed = source.sort(&frame, layer, &model).unwrap();
    assert!(mixed.solid.is_empty());
    assert_eq!(
        mixed.cutout,
        (0..6).chain(12..24).chain(30..36).collect::<Vec<_>>()
    );

    set_model(&mut frame, model);
    let [solid, cutout] = Fixture::new().prepare(&frame);
    assert_eq!(
        solid,
        [
            (Some(24..36), 1..2),
            (Some(0..24), 3..4),
            (Some(36..60), 4..5),
        ]
    );
    assert_eq!(cutout, [(Some(0..24), 0..1), (Some(0..24), 2..3)]);
}

/// Rechecking a shared range must count it once and release it with its last owner.
#[test]
fn retire_counts_shared_armor_indices_once() {
    let mut fixture = Fixture::new();
    let mut frame = mixed_armor(2);
    fixture.prepare(&frame);
    assert_eq!(fixture.faces.used, 12);
    frame.rig.geometry_revision += 1;
    fixture.faces.retire(&frame);
    assert_eq!(fixture.faces.sorted.len(), 2);
    assert_eq!(fixture.faces.used, 12);

    frame.rig.geometry_revision += 1;
    set_model(&mut frame, quads(1));
    let [solid, cutout] = fixture.prepare(&frame);
    assert!(solid.is_empty());
    assert_eq!(cutout, [(Some(12..24), 0..2)]);
    assert_eq!(fixture.faces.used, 24);
}

#[test]
fn armor_effects_and_custom_materials_keep_their_original_draws() {
    let frame = armor(&[[255; 3]]);
    let mut fixture = Fixture::new();
    let mut splits = |material: ActorMaterial, edit: fn(&mut ActorGpuInstance)| {
        let mut frame = frame.clone();
        frame.rig.rasters = Arc::from([material.raster()]);
        let instance = &mut Arc::make_mut(&mut frame.rig.instances)[0];
        instance.material = material.gpu_word();
        instance.glint = material.glint.parameters();
        edit(instance);
        fixture.prepare(&frame);
        fixture.split() == 1
    };
    let plain = ActorMaterial::default().legacy_worn(false);
    assert!(splits(plain, |_| {}));
    assert!(!splits(plain.legacy_worn(true), |_| {}));
    assert!(!splits(
        ActorMaterial {
            color_mask: true,
            ..plain
        },
        |_| {}
    ));
    assert!(!splits(plain, |instance| instance.tint = u32::MAX));
    assert!(!splits(plain, |instance| instance.glint[5] = 1.0));
    assert!(!splits(plain, |instance| instance.mask_layers[0] = 0));
    assert!(!splits(plain, |instance| instance.multitexture_layers[0] = 0));
    assert!(!splits(plain, |instance| instance.uv_anim[1] = 0.5));
    for additive in [false, true] {
        let blend = TestMaterial {
            alpha_test: true,
            blend: true,
            additive,
            ..Default::default()
        }
        .material(EntityRenderMaterial::Default);
        assert!(super::super::phase::sorted(
            blend.gpu_word(),
            &blend.raster()
        ));
        assert!(!splits(blend, |_| {}));
    }
    for flag in [
        assets::EntityRenderMaterialState::GLINT,
        assets::EntityRenderMaterialState::EMISSIVE,
    ] {
        let mut changed = frame.clone();
        Arc::make_mut(&mut changed.rig.instances)[0].material |= flag;
        assert!(fixture.prepare(&changed)[0].is_empty());
    }
    let mut pack = frame.clone();
    Arc::make_mut(&mut pack.rig.manifest)[0].rig = render_model::pack_equipment_rig_id(0);
    assert!(fixture.prepare(&pack)[0].is_empty());
}

/// Source pages may change under the same page, layer and geometry IDs.
#[test]
fn armor_indices_require_the_current_full_size_gpu_page() {
    let mut fixture = Fixture::new();
    let mut gpu = GpuArtwork::default();
    let chain = armor(&[[0; 3]]);
    assert!(gpu.prepare(&chain.artwork, &fixture.device, &fixture.queue));
    assert!(fixture.prepare(&chain)[0].is_empty());
    let mut plain = next(&chain);
    plain.artwork = armor(&[[255; 3]]).artwork;
    let span = ActorDrawSpan {
        material: plain.rig.instances[0].material,
        raster: plain.rig.rasters[0],
        page: plain.instance_pages[0],
        first: 0,
        count: 1,
        vertex_count: plain.rig.maximum_vertex_count,
    };
    assert_eq!(fixture.prepare(&plain)[0], [(Some(0..18), 0..1)]);
    assert!(
        !fixture.faces.splits(&span, &gpu, &mut None),
        "still drawing chainmail"
    );
    assert!(gpu.prepare(&plain.artwork, &fixture.device, &fixture.queue));
    assert!(fixture.faces.splits(&span, &gpu, &mut None));
    let mut reduced = GpuArtwork::default();
    let _shrink =
        gpu_allocation::inject(|label, bytes| label == "immutable actor page" && bytes > 4);
    assert!(reduced.prepare(&plain.artwork, &fixture.device, &fixture.queue));
    assert!(!fixture.faces.splits(&span, &reduced, &mut None));
    assert!(
        fixture.prepare(&chain)[0].is_empty(),
        "replacing the opaque layer restores holes"
    );
}

#[test]
fn players_sharing_a_skin_share_its_draws() {
    let (shared, other) = (skin(DRESSED, 0), skin([255, 255, 128], 1));
    let frame = players(1, &[shared.clone(), shared, other], quads(1));
    let [solid, cutout] = Fixture::new().prepare(&frame);
    assert_eq!(solid, [(Some(0..6), 0..2), (Some(12..24), 2..3)]);
    assert_eq!(cutout, [(Some(6..12), 0..2), (Some(24..30), 2..3)]);
}

/// The index stream must reproduce every vertex byte and the same per-triangle chart bounds.
#[test]
fn compact_indices_share_quad_corners_without_changing_vertex_inputs() {
    let model = quads(1);
    let sorted = SkinFaces::sort(&model, skin(DRESSED, 0).pixels()).unwrap();
    let packed = pack_indices(&model, &sorted);
    let original: Vec<_> = sorted.solid.iter().chain(&sorted.cutout).copied().collect();
    let bytes = |index: usize| bytemuck::bytes_of(&model[index]);
    assert_eq!(
        size_of_val(packed.as_slice()) * 2,
        size_of_val(original.as_slice())
    );
    assert_eq!(packed.iter().collect::<HashSet<_>>().len(), 8);
    for (&before, &after) in original.iter().zip(&packed) {
        assert_eq!(bytes(before as usize), bytes(usize::from(after)));
    }
    let mut different = model.clone();
    different[4].back_uv[0] = 0.75;
    let packed = pack_indices(&different, &sorted);
    assert_eq!(&packed[..6], &[0, 1, 2, 3, 4, 5], "different back charts");
    let mut signed = model.clone();
    signed[3].position[0] = -0.0;
    let packed = pack_indices(&signed, &sorted);
    assert_eq!(packed[3], 3, "equal positions can have different bits");
}

/// Non-split draws share only the original model, even when different rigs batch together.
#[test]
fn whole_models_share_indices_across_textures_until_geometry_changes() {
    let mut frame = players(1, &[skin(DRESSED, 1), skin(DRESSED, 2)], quads(1));
    for instance in Arc::make_mut(&mut frame.rig.instances) {
        instance.tint = u32::MAX;
    }
    let mut fixture = Fixture::new();
    fixture.prepare(&frame);
    let instances = &frame.rig.instances;
    assert_eq!(fixture.faces.whole_indices(instances), Some(0..18));
    assert_eq!(fixture.split(), 0);
    fixture.prepare(&next(&frame));
    assert_eq!(fixture.faces.used, 18);
    let mut mixed = instances.to_vec();
    mixed[1].geometry_id += 1;
    assert_eq!(fixture.faces.whole_indices(&mixed), None);

    let mut distinct = quads(1);
    for (i, vertex) in distinct.iter_mut().enumerate() {
        vertex.bone_index = i as u32;
    }
    frame.rig.geometry_revision += 1;
    set_model(&mut frame, distinct);
    fixture.prepare(&frame);
    assert_eq!(fixture.faces.whole_indices(&frame.rig.instances), None);
    assert_eq!(
        fixture.faces.used, 18,
        "identity indices waste buffer space"
    );
}

/// An unpaired triangle pads only the upload, never the draw or its neighbor.
#[test]
fn odd_triangle_counts_keep_the_next_upload_aligned() {
    let quads = quads(1);
    let model = [&quads[..3], &quads[6..9]].concat();
    let frame = players(1, &[skin([255, 0, 0], 1), skin([0, 255, 0], 2)], model);
    let mut fixture = Fixture::new();
    let [solid, cutout] = fixture.prepare(&frame);
    assert!(cutout.is_empty());
    assert_eq!(solid, [(Some(0..3), 0..1), (Some(4..7), 1..2)]);
    assert_eq!(fixture.faces.used, 8);
}

/// A skin with nothing to gain keeps its instances in the ordinary batch.
#[test]
fn wholly_cutout_models_keep_their_batch() {
    let frame = players(1, &[skin([128; 3], 0), skin([128; 3], 1)], quads(1));
    let mut fixture = Fixture::new();
    let [solid, cutout] = fixture.prepare(&frame);
    assert_eq!((solid, cutout), (vec![], vec![(None, 0..2)]));
    assert_eq!(fixture.split(), 0);
}

/// A skin replaced in its slot must not keep the previous skin's faces.
#[test]
fn a_changed_skin_or_model_is_sorted_again() {
    let mut fixture = Fixture::new();
    let dressed = players(1, &[skin(DRESSED, 0)], quads(1));
    fixture.prepare(&dressed);
    let used = fixture.faces.used;
    fixture.prepare(&next(&dressed));
    assert_eq!(
        fixture.faces.used, used,
        "an unchanged player uploads nothing"
    );

    let mut changed = players(2, &[skin([255, 0, 0], 0)], quads(1));
    changed.rig.geometry_vertices = dressed.rig.geometry_vertices.clone();
    changed.rig.geometry_revision = dressed.rig.geometry_revision;
    let [solid, cutout] = fixture.prepare(&changed);
    assert_eq!(solid, [(Some(12..18), 0..1)]);
    assert!(cutout.is_empty());
    assert_eq!(
        fixture.faces.sorted.len(),
        1,
        "the replaced skin is forgotten"
    );

    // Without its first quad the model has only the skin's empty charts left to show.
    let mut remodelled = next(&changed);
    let model = [&quads(1)[6..], &quads(1)[6..12]].concat();
    remodelled.rig.geometry_revision += 1;
    remodelled.rig.geometry_vertices = ActorRigVertexSegments::from_vertices(model);
    assert!(fixture.prepare(&remodelled).iter().all(Vec::is_empty));
    assert_eq!(
        fixture.faces.sorted.len(),
        1,
        "the replaced model is forgotten"
    );
}

#[test]
fn a_joining_crowd_with_distinct_skins_and_one_mask_settles_into_two_draws() {
    let skins: Vec<_> = (0..128).map(|index| skin(DRESSED, index)).collect();
    let mut frame = players(1, &skins, quads(1));
    let mut fixture = Fixture::new();
    let [solid, cutout] = fixture.prepare(&frame);
    let sorted = SORTED_PER_FRAME as u32;
    assert_eq!(solid, [(Some(0..6), 0..sorted)]);
    assert_eq!(cutout, [(Some(6..12), 0..sorted), (None, sorted..128)]);
    for _ in 1..skins.len().div_ceil(SORTED_PER_FRAME) {
        frame = next(&frame);
        fixture.prepare(&frame);
    }
    assert_eq!(fixture.split(), skins.len());
    assert_eq!(fixture.faces.runs.len(), 1);
    let instances = &frame.rig.instances;
    assert!(fixture.faces.reusable(&frame, instances, instances, &[]));
    let mut moved = instances.to_vec();
    moved[71].world_from_actor[0][3] += 1.0;
    let changed = 71..72;
    let dirty = std::slice::from_ref(&changed);
    assert!(fixture.faces.reusable(&frame, instances, &moved, dirty));
    moved[71].tint = u32::MAX;
    assert!(!fixture.faces.reusable(&frame, instances, &moved, dirty));
    frame.rig.geometry_revision += 1;
    let [solid, cutout] = fixture.prepare(&frame);
    assert_eq!(solid, [(Some(0..6), 0..128)]);
    assert_eq!(cutout, [(Some(6..12), 0..128)]);
    assert_eq!(fixture.faces.used, 12);
}

/// Skins that come and go must neither fill the buffer nor make a full one sort every frame.
#[test]
fn the_index_buffer_is_reused_and_overflow_draws_whole() {
    let model = quads(MAX_SORTED_VERTICES / 18);
    let mut fixture = Fixture::new();
    for change in 0..40 {
        let frame = players(change + 1, &[skin([255; 3], change as u8)], model.clone());
        fixture.prepare(&frame);
        assert_eq!(fixture.split(), 1, "change {change}");
        assert!(fixture.faces.used <= INDEX_CAPACITY);
    }

    let skins = [skin([255; 3], 0), skin(DRESSED, 1), skin([255; 3], 2)];
    let frame = players(50, &skins, model.clone());
    let mut fixture = Fixture::new();
    fixture.faces.retire(&frame);
    fixture.faces.used = INDEX_CAPACITY - model.len();
    for _ in 0..2 {
        let [solid, cutout] = fixture.prepare(&frame);
        assert_eq!(fixture.faces.used, INDEX_CAPACITY);
        assert_eq!(solid.len(), 2);
        assert_eq!(solid[0].0, solid[1].0, "a shared range still fits");
        assert_eq!(cutout, [(None, 1..2)]);
    }

    let large = players(1, &[skin(DRESSED, 0)], quads(MAX_SORTED_VERTICES / 18 + 1));
    let [solid, cutout] = Fixture::new().prepare(&large);
    assert_eq!((solid, cutout), (vec![], vec![(None, 0..1)]));
}

/// Anything that changes what a texel's alpha means leaves the model to its own pipeline.
#[test]
fn only_plain_alpha_tested_skins_are_split() {
    let frame = players(1, &[skin(DRESSED, 0)], quads(1));
    let splits = |edit: &dyn Fn(&mut ActorRenderFrame, &mut ActorGpuInstance)| {
        let mut frame = frame.clone();
        let mut instance = frame.rig.instances[0];
        edit(&mut frame, &mut instance);
        frame.rig.instances = Arc::from([instance]);
        let mut fixture = Fixture::new();
        fixture.prepare(&frame);
        fixture.split() == 1
    };
    assert!(splits(&|_, _| {}));
    assert!(splits(&|_, instance| instance.overlay_rgba8 = u32::MAX));
    assert!(!splits(&|frame, _| frame.instance_pages = Arc::from([1])));
    assert!(!splits(&|_, instance| instance.tint = 0xff00_00ff));
    assert!(!splits(&|_, instance| instance.uv_anim[1] = 0.5));
    assert!(!splits(&|_, instance| instance.mask_layers[1] = 0));
    assert!(!splits(&|_, instance| instance.multitexture_layers[0] = 0));
    assert!(!splits(&|_, instance| instance.glint[5] = 1.0));

    let plain = TestMaterial {
        alpha_test: true,
        cull: false,
        ..Default::default()
    };
    let admits = |material: TestMaterial, kind| {
        splits(&|frame, instance| {
            instance.material = material.word(kind);
            frame.rig.rasters = Arc::from([material.raster()]);
        })
    };
    let default = EntityRenderMaterial::Default;
    for admitted in [
        plain,
        TestMaterial {
            cull: true,
            ..plain
        },
        TestMaterial {
            disable_overlay: true,
            ..plain
        },
        TestMaterial {
            depth_less_equal: true,
            ..plain
        },
    ] {
        assert!(admits(admitted, default), "{admitted:?}");
    }
    for refused in [
        TestMaterial {
            alpha_test: false,
            ..plain
        },
        TestMaterial {
            blend: true,
            ..plain
        },
        TestMaterial {
            emissive: true,
            ..plain
        },
        TestMaterial {
            color_mask: true,
            ..plain
        },
        TestMaterial {
            depth_write: false,
            ..plain
        },
        TestMaterial {
            depth_always: true,
            ..plain
        },
        TestMaterial {
            depth_equal: true,
            ..plain
        },
        TestMaterial {
            disable_alpha_write: true,
            ..plain
        },
        TestMaterial {
            disable_color_write: true,
            ..plain
        },
    ] {
        assert!(!admits(refused, default), "{refused:?}");
    }
    for kind in [
        EntityRenderMaterial::Dragon,
        EntityRenderMaterial::DissolveDepth,
        EntityRenderMaterial::DissolveColor,
        EntityRenderMaterial::Glint,
    ] {
        assert!(!admits(plain, kind), "{kind:?}");
    }
}

/// Compiles both prewarmed pipelines for this material.
fn compile(app: &mut App, material: ActorMaterial) {
    let (word, raster) = (material.gpu_word(), material.raster());
    let world = app.sub_app_mut(RenderApp).world_mut();
    for word in [word, material::solid_faces(word, &raster).unwrap()] {
        let id = world
            .resource::<ActorPipeline>()
            .draw_variant(Msaa::Off, render_scene::SCENE_COLOR_FORMAT, word, raster)
            .expect("both pipelines are requested before the player draws");
        let mut cache = world.resource_mut::<PipelineCache>();
        cache.block_on_render_pipeline(id);
        assert!(
            cache.get_render_pipeline(id).is_some(),
            "{:?}",
            cache.get_render_pipeline_state(id)
        );
    }
}

/// Draws recorded by the production render command since the previous call.
fn drawn(app: &App) -> Vec<(bool, FaceDraw)> {
    let gpu = app.sub_app(RenderApp).world().resource::<ActorGpu>();
    std::mem::take(&mut *gpu.skin_faces.drawn.lock().unwrap())
}

/// Every opaque face of the span draws before any face that needs the alpha test.
#[test]
fn queued_draws_put_opaque_faces_before_cutout_ones() {
    let mut app = fixture();
    let skins = [skin(DRESSED, 0), skin([255, 255, 0], 1), skin(DRESSED, 2)];
    let frame = players(1, &skins, quads(1));
    draw_frame(&mut app, &frame);
    compile(&mut app, player_material());
    drawn(&app);
    let spans = draw_frame(&mut app, &next(&frame));
    assert_eq!(spans.len(), 1);
    assert_eq!((spans[0].count, spans[0].vertex_count), (3, 18));
    assert_eq!(
        drawn(&app),
        [
            (true, (Some(0..6), 0..1)),
            (true, (Some(0..12), 1..2)),
            (true, (Some(0..6), 2..3)),
            (false, (Some(6..12), 0..1)),
            (false, (Some(6..12), 2..3)),
        ]
    );
}

/// Whole-page models between two skin runs must restore the regular pipeline even when
/// all opaque spans have the same material and raster.
#[test]
fn opaque_commands_cross_pages_and_skip_sorted_layers_between_skin_runs() {
    let mut app = fixture();
    let skins = [0; 5].map(|marker| skin([255; 3], marker));
    let mut frame = players(1, &skins, quads(1));
    frame.instance_pages = Arc::from([0, 0, 1, 2, 0]);
    let mut blended = player_material().raster();
    blended.blend = Some(render_api::render_state::BlendState::ALPHA);
    blended.depth.compare = Some(render_api::render_state::CompareFunction::Equal);
    frame.rig.rasters = Arc::from([player_material().raster(), blended]);
    let instances = Arc::make_mut(&mut frame.rig.instances);
    instances[1].raster = 1;
    instances[2].texture_layer = 0;
    instances[3].texture_layer = 0;
    draw_frame(&mut app, &frame);
    compile(&mut app, player_material());
    drawn(&app);
    let spans = draw_frame(&mut app, &next(&frame));
    assert_eq!(
        spans
            .iter()
            .map(|span| (span.first, span.page))
            .collect::<Vec<_>>(),
        [(0, 0), (2, 1), (3, 2), (4, 0)]
    );
    assert_eq!(
        drawn(&app),
        [(true, (Some(0..18), 0..1)), (true, (Some(0..18), 4..5))]
    );
    let gpu = app.sub_app(RenderApp).world().resource::<ActorGpu>();
    assert_eq!(gpu.sorted.indices, [1]);
    assert!(gpu.pack_depth_dependency);
}

/// A later piece's solid faces cannot jump ahead of earlier chainmail at the same depth.
#[test]
fn queued_worn_armor_keeps_opaque_armor_after_chainmail() {
    let mut app = fixture();
    let frame = armor(&[[0; 3], [255; 3]]);
    draw_frame(&mut app, &frame);
    compile(&mut app, ActorMaterial::default().legacy_worn(false));
    drawn(&app);
    let spans = draw_frame(&mut app, &next(&frame));
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].page, frame.instance_pages[0]);
    assert_eq!(
        drawn(&app),
        [(false, (None, 0..1)), (true, (Some(0..18), 1..2))]
    );
}

/// Equal-depth armor keeps instance order without splitting a crowd into individual draws.
#[test]
fn queued_worn_armor_keeps_shared_mixed_instances_in_order() {
    let mut app = fixture();
    let mut layers = [[255, 0, 254]; 66];
    layers[64..].fill([255; 3]);
    let mut frame = armor(&layers);
    let instances = Arc::make_mut(&mut frame.rig.instances);
    let mixed = instances[0].texture_layer;
    for instance in &mut instances[..64] {
        instance.texture_layer = mixed;
    }
    instances[65].texture_layer = instances[64].texture_layer;
    draw_frame(&mut app, &frame);
    compile(&mut app, ActorMaterial::default().legacy_worn(false));
    drawn(&app);
    let spans = draw_frame(&mut app, &next(&frame));
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].count, 66);
    assert_eq!(
        drawn(&app),
        [(false, (None, 0..64)), (true, (Some(0..18), 64..66))]
    );
}

/// Alternating armor textures with the same visible faces share one indexed draw.
#[test]
fn queued_mixed_armor_batches_across_texture_layers() {
    let mut app = fixture();
    let frame = mixed_armor(64);
    assert_ne!(
        frame.rig.instances[0].texture_layer,
        frame.rig.instances[1].texture_layer
    );
    draw_frame(&mut app, &frame);
    compile(&mut app, ActorMaterial::default().legacy_worn(false));
    drawn(&app);
    let spans = draw_frame(&mut app, &next(&frame));
    assert_eq!(spans.len(), 1);
    assert_eq!(drawn(&app), [(false, (Some(0..12), 0..64))]);
}

/// The split only helps while the opaque pipeline has neither `discard` nor alpha to coverage.
#[test]
fn opaque_faces_have_a_prewarmed_pipeline_without_discard_or_coverage() {
    let source = crate::shader_source::actor_solid();
    let module = naga::front::wgsl::parse_str(&source).unwrap();
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap();
    assert_eq!(module.entry_points.len(), 1);
    assert_eq!(module.entry_points[0].name, "actor_solid_fragment");
    assert!(!info.get_entry_point(0).may_kill);
    crate::shader_test_support::assert_binding_visibility(&source, 0, &actor_bind_group_layout());
    crate::shader_test_support::assert_binding_visibility(&source, 2, &actor_artwork_layout());

    let material = player_material();
    let (word, raster) = (material.gpu_word(), material.raster());
    let solid = material::solid_faces(word, &raster).expect("player bodies are split");
    let (mut app, _) = crate::queue_review_support::app();
    let world = app.world_mut();
    world.init_resource::<ActorPipeline>();
    world.resource_scope(|world, mut pipeline: Mut<ActorPipeline>| {
        for msaa in [Msaa::Off, Msaa::Sample2, Msaa::Sample4] {
            let mut cache = world.resource_mut::<PipelineCache>();
            pipeline
                .prewarm(&cache, msaa, render_scene::SCENE_COLOR_FORMAT)
                .unwrap();
            let [cutout, solid] = [word, solid].map(|word| {
                let id = pipeline
                    .draw_variant(msaa, render_scene::SCENE_COLOR_FORMAT, word, raster)
                    .expect("requested before any player arrives");
                crate::queue_review_support::queued_descriptor(&mut cache, id).clone()
            });
            assert!(!solid.multisample.alpha_to_coverage_enabled);
            assert_eq!(solid.multisample.count, cutout.multisample.count);
            assert_eq!(solid.depth_stencil, cutout.depth_stencil);
            assert_eq!(solid.primitive, cutout.primitive);
            assert_eq!(solid.vertex.shader, cutout.vertex.shader);
            let [cutout, solid] = [cutout, solid].map(|pipeline| pipeline.fragment.unwrap());
            assert_eq!(solid.targets, cutout.targets);
            assert_eq!(solid.shader, ACTOR_SOLID_SHADER_HANDLE);
            assert_eq!(solid.entry_point.as_deref(), Some("actor_solid_fragment"));
        }
    });
}

/// Renders one opaque chart surrounded by transparent red, through either pipeline's shaders.
fn raster_chart(
    gpu: &gpu_snapshot::Gpu,
    solid: bool,
    below: bool,
    samples: u32,
    overlay: u32,
) -> Vec<u8> {
    use bevy::math::{Mat4, Vec3, Vec4};
    const FIRST: [usize; 2] = [20, 21];
    const SIZE: [usize; 2] = [12, 13];
    let mut texels = vec![[255, 0, 0, 0]; SIDE * SIDE];
    for y in 0..SIZE[1] {
        for x in 0..SIZE[0] {
            texels[(FIRST[1] + y) * SIDE + FIRST[0] + x] =
                [0, 100 + 10 * x as u8, 60 + 12 * y as u8, 255];
        }
    }
    let mut plane = actor_raster::cube([16, 0, 16], true, false);
    for vertex in &mut plane {
        // The fixture's face spans half of its two-texel texture.
        let local = [vertex.uv[0] * 2.0, vertex.uv[1]];
        vertex.uv = std::array::from_fn(|axis| {
            (FIRST[axis] as f32 + local[axis] * SIZE[axis] as f32) / SIDE as f32
        });
        vertex.back_uv = vertex.uv;
    }
    let sign = if below { -1.0 } else { 1.0 };
    let clip = Mat4::from_cols(
        Vec4::new(0.75, 0.16, 0.0, 0.35),
        Vec4::ZERO,
        Vec4::new(-0.08 * sign, -0.65 * sign, 0.0, 0.2),
        Vec4::new(0.0013, 0.0021, 0.5, 1.0),
    );
    let coverage = !solid && samples > 1;
    let definitions: &[&str] = if solid || coverage {
        &[crate::alpha_coverage::SHADER_DEF]
    } else {
        &[]
    };
    actor_raster::raster_material_in_scene(
        gpu,
        &plane,
        player_material(),
        actor_raster::RasterScene {
            view: &gpu_snapshot::view(clip, Vec3::ZERO),
            world_from_actor: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
            ],
            texture_size: [SIDE as u32; 2],
            texels: &texels,
        },
        true,
        false,
        render_model::pack_actor_light(12, 9),
        overlay,
        0,
        definitions,
        gpu_snapshot::RasterState {
            actor_fragment: solid.then_some("actor_solid_fragment"),
            fragment_source: solid.then(actor_raster::solid_fragment_source),
            multisample: wgpu::MultisampleState {
                count: samples,
                alpha_to_coverage_enabled: coverage,
                ..Default::default()
            },
            ..Default::default()
        },
    )
}

/// Moving a face between the pipelines must not change a pixel, except to fill the odd hole the
/// alpha test leaves where a coordinate rounds past the chart's edge.
#[test]
fn opaque_faces_look_the_same_through_either_pipeline() {
    let Some(gpu) =
        gpu_snapshot::Gpu::for_fixture("opaque_faces_look_the_same_through_either_pipeline")
    else {
        return;
    };
    let hurt = render_model::pack_overlay_rgba8([1.0, 0.2, 0.1, 0.4]);
    for samples in [1, 4] {
        for below in [false, true] {
            for overlay in [0, hurt] {
                let case = format!("samples={samples} below={below} overlay={overlay:#x}");
                let [cutout, solid] =
                    [false, true].map(|solid| raster_chart(&gpu, solid, below, samples, overlay));
                let background = &cutout[..4];
                let (mut drawn, mut filled) = (0, 0);
                for (cutout, solid) in cutout
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(solid.as_chunks::<4>().0)
                {
                    if cutout == background {
                        filled += usize::from(solid != background);
                        continue;
                    }
                    drawn += 1;
                    let difference = cutout
                        .iter()
                        .zip(solid)
                        .map(|(cutout, solid)| cutout.abs_diff(*solid))
                        .max();
                    assert!(difference <= Some(1), "{case}: {cutout:?} {solid:?}");
                }
                assert!(drawn > 2_000, "{case}: the face must actually draw");
                assert!(filled < 20, "{case}: {filled} pixels outside the face");
            }
        }
    }
}

/// A pack's own raster for the body compiles its opaque pipeline along with the frame's others.
#[test]
fn an_authored_player_raster_requests_its_opaque_pipeline() {
    use bevy::ecs::system::RunSystemOnce;
    let raster = RenderState {
        cull: render_api::render_state::CullMode::Front,
        ..player_material().raster()
    };
    let word = player_material().gpu_word();
    let solid = material::solid_faces(word, &raster).unwrap();
    let mut frame = players(1, &[skin(DRESSED, 0)], quads(1));
    frame.rig.rasters = Arc::from([raster]);
    let (mut app, _) = crate::queue_review_support::app();
    let world = app.world_mut();
    world.init_resource::<ActorPipeline>();
    world.init_resource::<render_scene::ActorPipelineReadiness>();
    world.insert_resource(frame);
    world.run_system_once(prepare_actor_pipelines).unwrap();
    let (&msaa, camera) = world
        .query::<(&Msaa, &bevy::render::view::ExtractedView)>()
        .single(world)
        .unwrap();
    let pipeline = world.resource::<ActorPipeline>();
    for word in [word, solid] {
        assert!(
            pipeline
                .draw_variant(msaa, camera.target_format, word, raster)
                .is_some()
        );
    }
}
