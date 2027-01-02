use render_model::{ChestModel, ChestPair, ChestVariant, Facing};

use super::super::super::describe::{HeldItem, PlantBlock};
use super::*;

const GENERATION: u64 = 7;

/// Cave culling whose terrain lookup is a plain function.
type KnownCulling<'a> = CaveCulling<'a, fn(SubChunkKey) -> bool>;

/// A section key in the fixture dimension.
fn key(x: i32, y: i32, z: i32) -> SubChunkKey {
    SubChunkKey::new(0, x, y, z)
}

/// A current cave result for a camera in section (0, 4, 0) that reached only that section.
fn cave() -> CaveVisibilityCache {
    let mut cave = CaveVisibilityCache::default();
    cave.camera = Some(key(0, 4, 0));
    cave.graph_generation = Some(GENERATION);
    cave.visible = [key(0, 4, 0)].into_iter().collect();
    cave.initialized = true;
    cave
}

/// Bounded templates that exercise the shared admission path.
fn templates() -> [Template; 4] {
    [
        Template::Chest(ChestModel {
            variant: ChestVariant::Normal,
            facing: Facing::North,
            pair: ChestPair::Single,
            lid: 0.0,
        }),
        Template::EnchantTable,
        Template::Conduit {
            active: true,
            hunting: false,
        },
        Template::Static(render_model::BlockEntityKind::EndPortal),
    ]
}

/// Counts every fixture template at `block` through `culling`.
fn admit_all(
    culling: Option<&CaveCulling<'_, impl Fn(SubChunkKey) -> bool>>,
    clip_from_world: Option<Mat4>,
    block: [i32; 3],
) -> BlockEntityWork {
    let mut work = BlockEntityWork::default();
    let mut frustum = Frustum::default();
    frustum.begin(clip_from_world);
    for template in templates() {
        let bounds = bounds(&BlockEntityScene::default(), &template, block);
        work.admit(culling, &mut frustum, bounds);
    }
    work
}

/// Entities in sections the current cave graph never reached cost no model or text preparation.
#[test]
fn an_offscreen_set_prepares_none_of_its_candidates() {
    let cave = cave();
    let culling = CaveCulling::new(&cave, key(0, 4, 0), GENERATION, |_: SubChunkKey| true);
    assert_eq!(
        admit_all(Some(&culling), None, [56, 70, 56]),
        BlockEntityWork {
            candidates: 4,
            prepared: 0,
        }
    );
    // Within reach of the reached section, a model may draw into it.
    assert_eq!(admit_all(Some(&culling), None, [17, 70, 8]).prepared, 4);
    assert_eq!(admit_all(Some(&culling), None, [8, 81, 8]).prepared, 4);
}

/// Without a result for this camera section and graph, or with unloaded sections in reach,
/// every candidate is prepared.
#[test]
fn stale_or_unknown_results_prepare_every_candidate() {
    let cave = cave();
    let hidden = [56, 70, 56];
    let known = |_: SubChunkKey| true;
    let moved = CaveCulling::new(&cave, key(1, 4, 0), GENERATION, known);
    let regraphed = CaveCulling::new(&cave, key(0, 4, 0), GENERATION + 1, known);
    let unloaded = CaveCulling::new(&cave, key(0, 4, 0), GENERATION, |section: SubChunkKey| {
        section != key(3, 4, 3)
    });
    for culling in [&moved, &regraphed] {
        assert_eq!(admit_all(Some(culling), None, hidden).prepared, 4);
    }
    assert_eq!(admit_all(Some(&unloaded), None, hidden).prepared, 4);
    let unpublished = CaveVisibilityCache::default();
    let culling = CaveCulling::new(&unpublished, key(0, 4, 0), GENERATION, known);
    assert_eq!(admit_all(Some(&culling), None, hidden).prepared, 4);
    assert_eq!(
        admit_all(None::<&KnownCulling<'_>>, None, hidden).prepared,
        4
    );
}

/// A held stack without decorations.
fn stack(identifier: &str) -> HeldItem {
    HeldItem {
        shield_pattern: None,
        trim: None,
        identifier: identifier.into(),
        metadata: 0,
    }
}

/// The decorations that fill lobbies and housing plots, each with its largest contents.
fn decorations() -> Vec<Template> {
    let skull = |kind, mount| {
        Template::Static(BlockEntityKind::Skull(render_model::SkullModel {
            kind,
            mount,
        }))
    };
    let bed = |head| {
        Template::Static(BlockEntityKind::Bed(render_model::BedModel {
            color: "red",
            head,
            direction: 1,
        }))
    };
    vec![
        skull(
            render_model::SkullKind::Player,
            render_model::SkullMount::Floor {
                rotation_degrees: 45.0,
            },
        ),
        skull(
            render_model::SkullKind::Dragon,
            render_model::SkullMount::Wall(Facing::East),
        ),
        bed(true),
        bed(false),
        Template::Static(BlockEntityKind::Statue(render_model::StatueModel {
            pose: render_model::StatuePose::Star,
            oxidation: render_model::Oxidation::Exposed,
            facing: Facing::West,
        })),
        Template::FlowerPot {
            plant: PlantBlock {
                identifier: "minecraft:bamboo".into(),
                states: serde_json::Map::new(),
            },
        },
        Template::ItemFrame {
            model: render_model::ItemFrameModel {
                glow: false,
                outward: 2,
                full_face: false,
                map: None,
            },
            item: Some(stack("minecraft:apple")),
            rotation_degrees: 45.0,
            map_id: None,
            map_display_players: false,
        },
        Template::Campfire {
            yaw_degrees: 90.0,
            items: std::array::from_fn(|_| Some(stack("minecraft:beef"))),
        },
    ]
}

/// An active beacon.
const BEACON: Template = Template::Beacon {
    levels_reported: true,
};

/// Admits each of `templates` at `block` against one view and cave result.
fn admitted(
    culling: Option<&KnownCulling<'_>>,
    clip_from_world: Option<Mat4>,
    templates: &[Template],
    block: [i32; 3],
) -> BlockEntityWork {
    let scene = BlockEntityScene::default();
    let mut work = BlockEntityWork::default();
    let mut frustum = Frustum::default();
    frustum.begin(clip_from_world);
    for template in templates {
        work.admit(culling, &mut frustum, bounds(&scene, template, block));
    }
    work
}

/// A beacon's beam crosses sections, so hidden sections never hide it; decorations do hide.
#[test]
fn hidden_sections_hide_decorations_but_not_beacons() {
    let cave = cave();
    let known: fn(SubChunkKey) -> bool = |_| true;
    let culling = CaveCulling::new(&cave, key(0, 4, 0), GENERATION, known);
    let hidden = [56, 70, 56];
    assert_eq!(
        admitted(Some(&culling), None, &[BEACON], hidden),
        BlockEntityWork {
            candidates: 1,
            prepared: 1,
        }
    );
    let decorations = decorations();
    assert_eq!(
        admitted(Some(&culling), None, &decorations, hidden),
        BlockEntityWork {
            candidates: decorations.len() as u32,
            prepared: 0,
        }
    );
    // One block past the reached section, each may still draw into it.
    assert_eq!(
        admitted(Some(&culling), None, &decorations, [16, 70, 8]).prepared,
        decorations.len() as u32
    );
}

/// Decorations behind the camera cost nothing and return whole as soon as they touch the view.
#[test]
fn decorations_are_prepared_only_while_they_touch_the_view() {
    let decorations = decorations();
    let all = decorations.len() as u32;
    let prepared = |matrix, block| admitted(None, Some(matrix), &decorations, block).prepared;
    let matrix = projection();
    let turned = matrix * Mat4::from_rotation_y(std::f32::consts::PI);
    assert_eq!(prepared(matrix, [0, 0, 20]), 0);
    assert_eq!(prepared(turned, [0, 0, 20]), all);
    assert_eq!(prepared(matrix, [0, 0, -20]), all);
    // At z=-20 the view planes are 20 blocks from its axis, so these cells lie just outside.
    for edge in [[21, 0, -20], [-22, 0, -20], [0, 21, -20], [0, -22, -20]] {
        assert_eq!(prepared(matrix, edge), all, "{edge:?}");
        let outside = edge.map(|axis| if axis == -20 { axis } else { axis * 2 });
        assert_eq!(prepared(matrix, outside), 0, "{outside:?}");
    }
}

/// The beam rises into views that hold nothing of the beacon block or its surroundings.
#[test]
fn a_beacon_below_the_view_stays_prepared_while_its_beam_crosses_it() {
    let beacon = [0, 64, -40];
    // Level views from inside the world, and from above the overworld's top.
    for height in [200.0, 1_500.0] {
        let matrix = projection() * Mat4::from_translation(bevy::math::Vec3::Y * -height);
        let (low, high) = block_reach_box(beacon, BLOCK_ENTITY_REACH_BLOCKS);
        assert!(!render_model::visibility_bounds::box_intersects_view(
            matrix, low, high
        ));
        assert_eq!(
            admitted(None, Some(matrix), &[BEACON], beacon).prepared,
            1,
            "{height}"
        );
        for outside in [[0, 64, 40], [90, 64, -40]] {
            assert_eq!(
                admitted(None, Some(matrix), &[BEACON], outside).prepared,
                0,
                "{height} {outside:?}"
            );
        }
    }
}

/// Counts the fixture templates with only camera visibility deciding admission.
fn view_work(matrix: Option<Mat4>, block: [i32; 3]) -> BlockEntityWork {
    admit_all(None::<&KnownCulling<'_>>, matrix, block)
}

/// The camera looks down negative Z with a reverse-depth near plane.
fn projection() -> Mat4 {
    glam::camera::rh::proj::directx::perspective_infinite_reverse(
        std::f32::consts::FRAC_PI_2,
        1.0,
        0.1,
    )
}

#[test]
fn behind_camera_candidates_skip_preparation_and_turning_admits_them() {
    let matrix = projection();
    let block = [0, 0, 20];
    assert_eq!(
        view_work(Some(matrix), block),
        BlockEntityWork {
            candidates: templates().len() as u32,
            prepared: 0,
        }
    );
    let turned = matrix * Mat4::from_rotation_y(std::f32::consts::PI);
    assert_eq!(view_work(Some(turned), block).prepared, 4);
    assert_eq!(view_work(Some(matrix), block).prepared, 0);
}

#[test]
fn intersecting_bounds_and_near_plane_crossings_remain_admitted() {
    let reach = BLOCK_ENTITY_REACH_BLOCKS;
    // The origin is behind the eye, but its bound crosses the near plane.
    for block in [[0, 0, 0], [0, 0, reach - 1], [0, 0, -reach]] {
        assert_eq!(view_work(Some(projection()), block).prepared, 4);
    }
    // At z=-20 the right view plane is x=20: the origin can be outside it.
    assert_eq!(view_work(Some(projection()), [21, 0, -20]).prepared, 4);
    assert_eq!(view_work(Some(projection()), [30, 0, -20]).prepared, 0);
}

#[test]
fn missing_or_invalid_camera_transforms_fail_open() {
    let block = [0, 0, 20];
    assert_eq!(view_work(None, block).prepared, 4);
    for matrix in [
        Mat4::ZERO,
        Mat4::from_cols_array(&[f32::NAN; 16]),
        Mat4::from_cols_array(&[f32::INFINITY; 16]),
    ] {
        assert_eq!(view_work(Some(matrix), block).prepared, 4);
    }
}

/// Effects between two points and server-sized overlay items have no box, so they always draw.
#[test]
fn extended_effects_and_overlay_items_fail_open_behind_the_camera() {
    use render_model::{CrystalBeamModel, DragonDeathModel};

    let templates = [
        Template::Static(BlockEntityKind::CrystalBeam(CrystalBeamModel {
            target: [0.0, 0.0, -20.0],
            crystal: [0.0, 0.0, 20.0],
            age_ticks: 1.0,
        })),
        Template::Static(BlockEntityKind::DragonDeath(DragonDeathModel {
            center: [0.0, 0.0, 20.0],
            death_ticks: 60,
            partial_tick: 0.5,
            seed: 17,
            duration_ticks: 200.0,
        })),
        Template::OverlayItems(Box::new([(
            2,
            world::OverlayItem {
                name: "minecraft:diamond".into(),
                damage: 0,
                size: 6.4,
                x: 0.0,
                y: 0.8,
            },
        )])),
    ];
    for template in &templates {
        assert_eq!(
            bounds(&BlockEntityScene::default(), template, [0, 0, 20]),
            None
        );
    }
    assert_eq!(
        admitted(None, Some(projection()), &templates, [0, 0, 20]).prepared,
        templates.len() as u32
    );
}

#[test]
fn frustum_reuses_only_matching_boxes_and_rechecks_live_cave_visibility() {
    let mut frustum = Frustum::default();
    let front = DrawBounds::local(block_reach_box([0, 0, -20], 1));
    let back = DrawBounds::local(block_reach_box([0, 0, 20], 1));
    let matrix = projection();
    let mut check = |matrix, candidates: &[DrawBounds], expected: &[bool], evaluations| {
        frustum.begin(matrix);
        let results: Vec<_> = candidates.iter().map(|&b| frustum.intersects(b)).collect();
        frustum.finish();
        assert_eq!(results, expected);
        assert_eq!(frustum.evaluated, evaluations);
    };
    check(Some(matrix), &[front, back], &[true, false], 2);
    check(Some(matrix), &[front, back], &[true, false], 2);
    check(Some(matrix), &[back], &[false], 3);
    check(Some(matrix), &[], &[], 3);
    check(Some(matrix), &[front], &[true], 4);
    let turned = matrix * Mat4::from_rotation_y(std::f32::consts::PI);
    check(Some(turned), &[front], &[false], 5);
    check(None, &[front], &[true], 5);

    let cave = cave();
    let known: fn(SubChunkKey) -> bool = |_| true;
    let hidden = CaveCulling::new(&cave, key(0, 4, 0), GENERATION, known);
    let stale = CaveCulling::new(&cave, key(0, 4, 0), GENERATION + 1, known);
    let mut work = BlockEntityWork::default();
    for (culling, expected) in [(&hidden, false), (&stale, true)] {
        frustum.begin(Some(matrix));
        assert_eq!(
            work.admit(Some(culling), &mut frustum, Some(front)),
            expected
        );
        frustum.finish();
        assert_eq!(frustum.evaluated, 6);
    }
}

#[test]
fn hidden_candidates_cannot_exhaust_storage_or_suppress_a_later_visible_box() {
    let mut frustum = Frustum::default();
    let behind = DrawBounds::local(block_reach_box([0, 0, 20], 1));
    let front = DrawBounds::local(block_reach_box([0, 0, -20], 1));
    for _ in 0..2 {
        frustum.begin(Some(projection()));
        for _ in 0..=super::super::MAX_SUBMISSIONS {
            assert!(!frustum.intersects(behind));
        }
        assert!(frustum.intersects(front));
        frustum.finish();
        assert_eq!(frustum.tests.len(), super::super::MAX_SUBMISSIONS);
    }
}
