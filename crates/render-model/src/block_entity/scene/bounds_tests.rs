use assets::block_entity_geometry::{BoxSpec, heads::statue_textures};

use super::*;
use crate::visibility_bounds::box_intersects_view;
use crate::{
    BeaconModel, BedModel, BlockEntityFrame, BlockEntitySubmission, ChalkboardModel, Facing,
    MIN_DYNAMIC_ATLAS_WIDTH, Oxidation, SceneClock, SkullModel, SkullMount, StatueModel,
};

const BLOCK: [i32; 3] = [5, 64, -7];
const FACINGS: [Facing; 4] = [Facing::North, Facing::South, Facing::West, Facing::East];

/// Pack geometry reaching well past the fixed block reach, turned and off centre on every axis.
fn oversized_entities() -> assets::RuntimeEntityAssets {
    let bones = serde_json::json!([
        {"name":"body","pivot":[0,12,0],"rotation":[15,0,10],
         "cubes":[{"origin":[-9,2,-5],"size":[14,19,7],"uv":[0,0],"inflate":0.5}]},
        {"name":"head","parent":"body","pivot":[0,24,0],"rotation":[0,35,0],
         "cubes":[{"origin":[-6,20,-140],"size":[9,8,160],"uv":[0,0]}]},
        {"name":"leftLeg","parent":"body","cubes":[{"origin":[-60,0,0],"size":[2,9,2],"uv":[0,0]}]},
        {"name":"rightLeg","parent":"body","cubes":[{"origin":[4,-20,0],"size":[2,9,2],"uv":[0,0]}]}
    ]);
    let mut source = serde_json::json!({"format_version":"1.8.0"});
    for geometry in [
        "geometry.dragon",
        "geometry.piglin",
        assets::BED_GEOMETRY_IDENTIFIER,
    ]
    .into_iter()
    .chain(STATUE_GEOMETRIES)
    .chain(ChalkboardSize::ALL.map(ChalkboardSize::geometry))
    {
        source[geometry] = serde_json::json!({"texturewidth":64,"textureheight":64,"bones":bones});
    }
    let compiled = pack_entity_compiler::compile_entity_pack(vec![(
        "models/mobs.json".into(),
        serde_json::to_vec(&source).unwrap(),
    )])
    .unwrap()
    .unwrap();
    assets::RuntimeEntityAssets::from_compiled(compiled.assets).unwrap()
}

/// A scene with artwork for every measured model and the beacon beam, but no entity geometry.
fn scene() -> BlockEntityScene {
    const TILE: u32 = 16;
    let mut names: Vec<String> = SkullKind::packed_kinds()
        .filter_map(|kind| skull_model(kind as u8, &[]))
        .map(|(_, texture)| texture.to_owned())
        .chain(
            [
                "textures/entity/dragon/dragon",
                "textures/entity/piglin/piglin",
                "textures/entity/bed/red",
                "textures/entity/beacon_beam",
            ]
            .map(str::to_owned),
        )
        .chain(statue_textures(Oxidation::Unaffected.age()))
        .chain(ChalkboardSize::ALL.map(|size| size.texture().to_owned()))
        .collect();
    names.sort();
    names.dedup();
    let columns = MIN_DYNAMIC_ATLAS_WIDTH / TILE;
    let placements: Vec<_> = (0..)
        .zip(&names)
        .map(|(index, name)| assets::BlockEntityPlacement {
            name: name.as_str().into(),
            x: index % columns * TILE,
            y: index / columns * TILE,
            width: TILE,
            height: TILE,
        })
        .collect();
    let bytes = assets::encode_block_entity_catalog(
        b"{}",
        MIN_DYNAMIC_ATLAS_WIDTH,
        64,
        &vec![255; MIN_DYNAMIC_ATLAS_WIDTH as usize * 64 * 4],
        &placements,
    )
    .unwrap();
    let mut scene = BlockEntityScene::default();
    scene.install_assets(&assets::RuntimeBlockEntityAssets::decode(&bytes).unwrap());
    scene
}

/// Every measured model in every orientation it can be placed in.
fn measured_kinds() -> Vec<BlockEntityKind> {
    let mounts = (0..16)
        .map(|step| SkullMount::Floor {
            rotation_degrees: step as f32 * 22.5,
        })
        .chain(FACINGS.map(SkullMount::Wall));
    let skulls = mounts.flat_map(|mount| {
        SkullKind::kinds().map(move |kind| BlockEntityKind::Skull(SkullModel { kind, mount }))
    });
    let beds = (0..4).map(|direction| BlockEntityKind::Bed(bed(direction)));
    let statues = FACINGS.into_iter().flat_map(|facing| {
        [
            StatuePose::Standing,
            StatuePose::Sitting,
            StatuePose::Star,
            StatuePose::Running,
        ]
        .map(|pose| {
            BlockEntityKind::Statue(StatueModel {
                pose,
                oxidation: Oxidation::Unaffected,
                facing,
            })
        })
    });
    let chalkboards = (0..4).flat_map(|direction| {
        ChalkboardSize::ALL.into_iter().flat_map(move |size| {
            [false, true].map(|on_ground| {
                BlockEntityKind::Chalkboard(ChalkboardModel {
                    size,
                    direction,
                    on_ground,
                })
            })
        })
    });
    skulls
        .chain(beds)
        .chain(statues)
        .chain(chalkboards)
        .collect()
}

/// The head half of a red bed.
fn bed(direction: u8) -> BedModel {
    BedModel {
        color: "red",
        head: true,
        direction,
    }
}

/// Every vertex `kind` draws at [`BLOCK`].
fn vertices(scene: &mut BlockEntityScene, kind: &BlockEntityKind) -> Vec<Vec3> {
    let submission = BlockEntitySubmission {
        block: BLOCK,
        light: 1.0.into(),
        kind: kind.clone(),
    };
    let frame: &BlockEntityFrame = scene.update(SceneClock::default(), &[], &[submission]);
    let drawn: Vec<_> = [&frame.solid, &frame.decal, &frame.overlay]
        .into_iter()
        .flat_map(|layer| layer.iter())
        .map(|vertex| Vec3::from_array(vertex.position))
        .collect();
    assert!(!drawn.is_empty(), "{kind:?} drew nothing");
    drawn
}

/// Asserts that `bounds` holds every one of `drawn`.
fn assert_holds(bounds: WorldBox, drawn: &[Vec3], what: &impl std::fmt::Debug) {
    let (low, high) = (Vec3::from_array(bounds.0), Vec3::from_array(bounds.1));
    for vertex in drawn {
        assert!(
            vertex.cmpge(low).all() && vertex.cmple(high).all(),
            "{what:?} draws {vertex:?} outside {low:?}..{high:?}"
        );
    }
}

/// Culling by a measured box must never drop a vertex, however large a pack makes the model.
#[test]
fn measured_boxes_hold_every_vertex_in_every_orientation() {
    let mut scene = scene();
    scene.install_entity_assets(&oversized_entities());
    let fixed = block_reach_box(BLOCK, BLOCK_ENTITY_REACH_BLOCKS);
    for kind in measured_kinds() {
        let bounds = scene.cull_box(&kind, BLOCK).unwrap();
        assert_holds(bounds, &vertices(&mut scene, &kind), &kind);
        let outgrown =
            (0..3).any(|axis| bounds.0[axis] < fixed.0[axis] || bounds.1[axis] > fixed.1[axis]);
        let box_head = matches!(&kind, BlockEntityKind::Skull(skull)
            if !matches!(skull.kind, SkullKind::Dragon | SkullKind::Piglin));
        assert_eq!(outgrown, !box_head, "{kind:?} {bounds:?}");
    }
}

/// Sweeps a camera past every model: one with a vertex in view is never culled.
#[test]
fn models_with_a_vertex_in_view_are_never_culled() {
    let mut scene = scene();
    scene.install_entity_assets(&oversized_entities());
    let projection = glam::camera::rh::proj::directx::perspective_infinite_reverse(1.2, 1.5, 0.05);
    let eye = Vec3::from_array(BLOCK.map(|axis| axis as f32)) + Vec3::new(30.0, 6.0, 34.0);
    let views: Vec<Mat4> = (0..72)
        .flat_map(|yaw| [-0.9, 0.0, 0.6].map(|pitch| (yaw as f32 * 5.0_f32.to_radians(), pitch)))
        .map(|(yaw, pitch)| {
            let pose = Mat4::from_translation(eye)
                * Mat4::from_rotation_y(yaw)
                * Mat4::from_rotation_x(pitch);
            projection * pose.inverse()
        })
        .collect();
    for kind in measured_kinds() {
        let (low, high) = scene.cull_box(&kind, BLOCK).unwrap();
        let drawn = vertices(&mut scene, &kind);
        let mut culled = 0;
        for &view in &views {
            let seen = drawn.iter().any(|vertex| {
                let clip = view * vertex.extend(1.0);
                clip.x.abs() <= clip.w && clip.y.abs() <= clip.w && (0.0..=clip.w).contains(&clip.z)
            });
            let admitted = box_intersects_view(view, low, high);
            assert!(admitted || !seen, "{kind:?} popped");
            culled += usize::from(!admitted);
        }
        assert!(culled > 0, "{kind:?} was never culled");
    }
}

/// The head block owns the whole bed, so it stays drawn while only the foot is in view.
#[test]
fn a_bed_stays_drawn_while_only_its_foot_is_in_view() {
    let mut scene = scene();
    scene.bed = Some(HeadModel {
        texture: [64.0; 2],
        boxes: vec![HeadBox {
            matrix: Mat4::IDENTITY,
            spec: BoxSpec::new([-16.0, 0.0, 0.0], [16.0, 32.0, 6.0], [0.0; 2]),
        }],
    });
    scene.measure_geometry();
    for direction in 0..4 {
        let model = bed(direction);
        let offset = model.other_half_offset();
        let foot = Vec3::from_array(std::array::from_fn(|axis| {
            (BLOCK[axis] + offset[axis]) as f32 + 0.5
        }));
        // An orthographic view holding little more than the foot's own cell.
        let view = Mat4::from_translation(Vec3::new(0.0, 0.0, 0.5))
            * Mat4::from_scale(Vec3::new(2.5, 2.5, 1.25))
            * Mat4::from_translation(-foot);
        let (low, high) = block_reach_box(BLOCK, 0);
        assert!(!box_intersects_view(view, low, high), "the head is in view");
        let (low, high) = scene.cull_box(&BlockEntityKind::Bed(model), BLOCK).unwrap();
        assert!(box_intersects_view(view, low, high), "{direction}");
    }
}

/// Server rotations are untrusted: one that is not finite must draw rather than cull.
#[test]
fn poses_that_are_not_finite_have_no_box() {
    let kind = BlockEntityKind::Skull(SkullModel {
        kind: SkullKind::Player,
        mount: SkullMount::Floor {
            rotation_degrees: f32::NAN,
        },
    });
    assert_eq!(scene().cull_box(&kind, BLOCK), None);
}

/// A beam continues past the dimension's top, and its box must follow it there.
#[test]
fn the_beam_box_holds_beams_past_the_top_of_the_world() {
    use assets::beacon::{BEACON_SKY_TOP_Y, BeaconMedium, beacon_sections};

    let mut scene = scene();
    let world_top = 320;
    for tinted in [None, Some(BLOCK[1] + 1), Some(world_top - 1)] {
        let sections = beacon_sections(BLOCK[1] + 1, world_top, |y| {
            if Some(y) == tinted {
                BeaconMedium::Tint([1.0, 0.0, 0.0])
            } else {
                BeaconMedium::Clear
            }
        });
        let kind = BlockEntityKind::Beacon(BeaconModel {
            sections: sections.into(),
        });
        let drawn = vertices(&mut scene, &kind);
        let bounds = beacon_beam_box(BLOCK);
        assert_holds(bounds, &drawn, &tinted);
        let top = drawn.iter().map(|vertex| vertex.y).fold(0.0, f32::max);
        assert!(top > BEACON_SKY_TOP_Y as f32, "{top}");
        assert!(bounds.1[1] - top < 1.0, "{bounds:?} is far above {top}");
    }
}
