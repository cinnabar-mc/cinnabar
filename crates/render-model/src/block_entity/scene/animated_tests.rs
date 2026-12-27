use super::*;
use crate::block_entity::{
    banner::{BannerLayer, BannerMount},
    book::BookPose,
};
use assets::block_entity_geometry::{BANNER_TEXTURE, CONDUIT_TEXTURE, textures::AtlasTexture};
use std::collections::VecDeque;

const PATTERNS: [&str; 2] = ["border", "stripe_bottom"];

/// An atlas with artwork for chests, cracks and every clock-driven model, each texture on its
/// own tile so a wrong UV cannot match by accident. `first_tile` moves them all.
fn animated_assets(first_tile: u32) -> assets::RuntimeBlockEntityAssets {
    const TILE: u32 = 16;
    let mut names: Vec<String> = [
        "textures/entity/chest/normal",
        "textures/environment/destroy_stage_0",
        "textures/entity/end_portal",
        "textures/environment/end_portal_colors",
        BANNER_TEXTURE.0,
        CONDUIT_TEXTURE.0,
        AtlasTexture::BlocksConduitCage.path(),
        AtlasTexture::BlocksConduitClosed.path(),
        AtlasTexture::BlocksConduitOpen.path(),
        AtlasTexture::BlocksConduitWindHorizontal.path(),
        AtlasTexture::BlocksConduitWindVertical.path(),
        AtlasTexture::EntityBeaconBeam.path(),
        AtlasTexture::EntityEnchantingTableBook.path(),
    ]
    .map(String::from)
    .to_vec();
    names.extend(PATTERNS.map(|pattern| format!("textures/entity/banner/banner_{pattern}")));
    names.sort();
    let placements: Vec<_> = (first_tile..)
        .zip(names)
        .map(|(tile, name)| assets::BlockEntityPlacement {
            name: name.into(),
            x: tile * TILE,
            y: 0,
            width: TILE,
            height: TILE,
        })
        .collect();
    let bytes = assets::encode_block_entity_catalog(
        b"{}",
        MIN_DYNAMIC_ATLAS_WIDTH,
        TILE,
        &vec![255; (MIN_DYNAMIC_ATLAS_WIDTH * TILE * 4) as usize],
        &placements,
    )
    .unwrap();
    assets::RuntimeBlockEntityAssets::decode(&bytes).unwrap()
}

fn animated_scene() -> BlockEntityScene {
    let mut scene = BlockEntityScene::default();
    scene.install_assets(&animated_assets(0));
    scene
}

fn at(x: i32, kind: BlockEntityKind) -> BlockEntitySubmission {
    BlockEntitySubmission {
        block: [x, 70, 5],
        light: BlockEntityLight::Actor { block: 3, sky: 12 },
        kind,
    }
}

fn banner(x: i32, layers: usize) -> BlockEntitySubmission {
    at(
        x,
        BlockEntityKind::Banner(BannerModel {
            mount: BannerMount::Wall(Facing::North),
            base: [0.2, 0.3, 0.8],
            layers: PATTERNS[..layers]
                .iter()
                .map(|pattern| BannerLayer {
                    pattern,
                    color: [0.9, 0.1, 0.4],
                })
                .collect(),
        }),
    )
}

fn beacon(x: i32, sections: usize) -> BlockEntitySubmission {
    at(
        x,
        BlockEntityKind::Beacon(BeaconModel {
            sections: vec![
                assets::beacon::BeaconBeamSection {
                    height: 24,
                    tint: [0.25, 0.5, 1.0],
                };
                sections
            ]
            .into(),
        }),
    )
}

fn conduit(x: i32, active: bool, viewer_yaw_degrees: f32) -> BlockEntitySubmission {
    at(
        x,
        BlockEntityKind::Conduit(ConduitModel {
            active,
            hunting: false,
            viewer_yaw_degrees,
        }),
    )
}

fn enchant_table(x: i32, time: f32) -> BlockEntitySubmission {
    at(
        x,
        BlockEntityKind::EnchantTable {
            book: BookPose {
                time,
                rot: time * 0.02,
                open: 0.5,
                flip: time * 0.1,
            },
        },
    )
}

fn sign(x: i32, rect: AtlasRect) -> BlockEntitySubmission {
    at(
        x,
        BlockEntityKind::Sign(SignModel {
            mount: SignMount::Wall(Facing::North),
            front: Some(SignFace {
                rect,
                glowing: false,
            }),
            back: None,
        }),
    )
}

/// Settled chests and a portal around one of every clock-driven model.
fn mixed_submissions() -> Vec<BlockEntitySubmission> {
    vec![
        chest(0, 1.0),
        banner(1, 2),
        chest(2, 0.5),
        portal(3),
        beacon(4, 2),
        chest(5, 0.25),
        conduit(6, true, 0.0),
        enchant_table(7, 0.0),
        chest(8, 1.0),
        chest(9, 0.75),
    ]
}

fn crack(block: [i32; 3]) -> CrackInstance {
    CrackInstance {
        block,
        stage: 0,
        shape: CrackShape::Cube,
    }
}

fn layers(frame: &BlockEntityFrame) -> [&Arc<[BlockEntityVertex]>; cache::LAYER_COUNT] {
    [
        &frame.solid,
        &frame.decal,
        &frame.overlay,
        &frame.crack,
        &frame.portal,
        &frame.additive,
    ]
}

/// Runs a scene against complete rebuilds while readers still hold its recent frames.
#[derive(Default)]
struct Checked {
    scene: BlockEntityScene,
    ticks: f64,
    held: VecDeque<(BlockEntityFrame, [Vec<u8>; cache::LAYER_COUNT])>,
}

impl Checked {
    fn new(scene: BlockEntityScene) -> Self {
        Self {
            scene,
            ..Default::default()
        }
    }

    /// Checks one frame at a time, bit for bit, against a rebuild of all submissions.
    fn frames(
        &mut self,
        count: usize,
        cracks: &[CrackInstance],
        submissions: &mut [BlockEntitySubmission],
    ) {
        for _ in 0..count {
            self.ticks += 0.37;
            for submission in &mut *submissions {
                match &mut submission.kind {
                    BlockEntityKind::EnchantTable { book } => book.time = self.ticks as f32,
                    BlockEntityKind::Conduit(model) => model.viewer_yaw_degrees += 1.5,
                    _ => {}
                }
            }
            let clock = SceneClock { ticks: self.ticks };
            let (expected, rejected) = reference_frame(&self.scene, clock, cracks, submissions);
            let frame = self.scene.update(clock, cracks, submissions).clone();
            let bits = layers(&frame).map(|layer| bytemuck::cast_slice(layer).to_vec());
            for (layer, (bits, expected)) in bits.iter().zip(layers(&expected)).enumerate() {
                assert!(
                    bits == bytemuck::cast_slice::<_, u8>(expected),
                    "layer {layer} differs at tick {}",
                    self.ticks
                );
            }
            assert_eq!(self.scene.rejected_quads(), rejected);
            if submissions.iter().any(|entry| entry.kind.is_clock_driven()) {
                assert_eq!(frame.revision, expected.revision);
            }
            assert_eq!(frame.dynamic_revision, expected.dynamic_revision);
            assert_eq!(frame.portal_star_rect, expected.portal_star_rect);
            assert_eq!(frame.portal_time_seconds, expected.portal_time_seconds);
            self.held.push_back((frame, bits));
            if self.held.len() > 3 {
                self.held.pop_front();
            }
            for (frame, bits) in &self.held {
                for (layer, bits) in layers(frame).into_iter().zip(bits) {
                    assert!(
                        bytemuck::cast_slice::<_, u8>(layer) == bits,
                        "a held frame changed"
                    );
                }
            }
        }
    }

    /// Vertices the last update emitted itself instead of keeping them.
    fn emitted_solid(&self) -> usize {
        self.scene.mesh.as_ref().unwrap().solid.len()
    }
}

#[test]
fn moving_models_re_emit_alone_and_match_a_full_rebuild() {
    let mut checked = Checked::new(animated_scene());
    let cracks = [crack([0, 64, 0])];
    let mut submissions = mixed_submissions();
    checked.frames(1, &cracks, &mut submissions);
    let complete = checked.emitted_solid();
    assert_eq!(complete, checked.scene.frame.solid.len());
    let chests = 5 * 3 * 6 * 6;
    for _ in 0..40 {
        checked.frames(1, &cracks, &mut submissions);
        assert_eq!(checked.emitted_solid(), complete - chests);
    }
    assert_eq!(checked.scene.static_rebuilds, 6);
    for layer in &layers(&checked.scene.frame)[..5] {
        assert!(!layer.is_empty());
    }
}

#[test]
fn a_beam_leaves_the_settled_layers_in_place() {
    let mut scene = animated_scene();
    let submissions = [chest(0, 1.0), portal(1), beacon(2, 1), chest(3, 1.0)];
    let first = scene
        .update(SceneClock { ticks: 0.0 }, &[], &submissions)
        .clone();
    let second = scene.update(SceneClock { ticks: 1.0 }, &[], &submissions);
    assert!(Arc::ptr_eq(&first.solid, &second.solid));
    assert!(Arc::ptr_eq(&first.portal, &second.portal));
    assert!(!Arc::ptr_eq(&first.overlay, &second.overlay));
    assert_ne!(first.revision, second.revision);
}

#[test]
fn animation_ranges_survive_motion_and_change_with_the_static_layout() {
    let mut scene = animated_scene();
    let mut submissions = [chest(0, 1.0), beacon(2, 1), chest(3, 1.0)];
    let mut update = |ticks, submissions: &[BlockEntitySubmission]| {
        scene
            .update(SceneClock { ticks }, &[], submissions)
            .animated
            .clone()
            .unwrap()
    };
    let first = update(0., &submissions);
    assert!(!first.overlay.is_empty());
    assert!(first.solid.is_empty());
    assert!(Arc::ptr_eq(&first, &update(1., &submissions)));
    submissions[0].block[1] += 1;
    assert!(!Arc::ptr_eq(&first, &update(2., &submissions)));
}

#[test]
fn every_change_beside_moving_models_matches_a_full_rebuild() {
    type Change = fn(&mut Vec<BlockEntitySubmission>, &mut Vec<CrackInstance>);
    let changes: [Change; 21] = [
        |all, _| all[2].light = 0.125.into(),
        |all, _| {
            let BlockEntityKind::Chest(model) = &mut all[5].kind else {
                panic!("expected a chest");
            };
            model.lid = 0.5;
        },
        |all, _| all[8].block[1] += 1,
        |_, cracks| cracks.push(crack([2, 64, 0])),
        |_, cracks| cracks[0].block[0] = 5,
        |_, cracks| cracks.clear(),
        |all, _| all[1].light = 0.5.into(),
        |all, _| all[4].block[0] += 9,
        |all, _| all[4] = beacon(4, 3),
        |all, _| all[1] = banner(1, 1),
        |all, _| all[6] = conduit(6, false, 0.0),
        |all, _| all[6] = conduit(6, true, 0.0),
        |all, _| all[7] = banner(7, 2),
        |all, _| all[4] = chest(4, 1.0),
        |all, _| all[4] = beacon(4, 1),
        |all, _| all.swap(0, 2),
        |all, _| all.swap(1, 2),
        |all, _| drop(all.remove(0)),
        |all, _| drop(all.remove(1)),
        |all, _| all.insert(3, chest(40, 0.5)),
        |all, _| all.clear(),
    ];
    let mut checked = Checked::new(animated_scene());
    let mut submissions = mixed_submissions();
    let mut cracks = Vec::new();
    checked.frames(6, &cracks, &mut submissions);
    for change in changes {
        change(&mut submissions, &mut cracks);
        checked.frames(6, &cracks, &mut submissions);
    }
    // Back-to-back changes leave arrays of several layouts in the pool at once.
    for round in 0..40 {
        submissions = mixed_submissions();
        submissions.rotate_left(round % 7);
        submissions.truncate(10 - round % 3);
        cracks = vec![crack([round as i32, 64, 0]); round % 2];
        checked.frames(1 + round % 4, &cracks, &mut submissions);
    }
}

#[test]
fn canvas_and_artwork_changes_rebuild_beside_moving_models() {
    let mut checked = Checked::new(animated_scene());
    let mut submissions = mixed_submissions();
    checked.frames(4, &[], &mut submissions);
    let rect = checked.scene.text_rect(1, || vec![9; 96 * 48 * 4]).unwrap();
    submissions.push(sign(30, rect));
    checked.frames(4, &[], &mut submissions);
    checked
        .scene
        .text_rect(2, || vec![90; 96 * 48 * 4])
        .unwrap();
    checked.frames(4, &[], &mut submissions);
    let before = checked.scene.frame.solid.clone();
    checked.scene.install_assets(&animated_assets(3));
    checked.frames(4, &[], &mut submissions);
    assert_ne!(before, checked.scene.frame.solid);
}

/// After 3640 chests and a wall banner, only four of a standing pole's six quads fit.
#[test]
fn a_moving_model_reaching_the_vertex_limit_rejects_the_same_quads() {
    let mut checked = Checked::new(animated_scene());
    let mut submissions: Vec<_> = (0..3640).map(|index| chest(index, 1.0)).collect();
    submissions.insert(20, banner(1, 0));
    submissions.insert(30, beacon(2, 1));
    checked.frames(2, &[], &mut submissions);
    assert_eq!(checked.scene.rejected_quads(), 0);
    let BlockEntityKind::Banner(model) = &mut submissions[20].kind else {
        unreachable!()
    };
    model.mount = BannerMount::Standing {
        rotation_degrees: 0.0,
    };
    checked.frames(2, &[], &mut submissions);
    assert_eq!(checked.scene.rejected_quads(), 2);
    assert_eq!(checked.scene.frame.solid.len(), MAX_BLOCK_ENTITY_VERTICES);
    submissions[20] = banner(1, 0);
    checked.frames(2, &[], &mut submissions);
    assert_eq!(checked.scene.rejected_quads(), 0);
}

/// Times one frame's update in a base or lobby of 120 chests and 80 signs with `moving` among
/// them; `turning` reorders two settled entries on every frame, as culling does.
fn bench_frame_cost(name: &str, moving: Vec<BlockEntitySubmission>, turning: bool) {
    let mut scene = animated_scene();
    let rects: Vec<_> = (0..80)
        .map(|key| {
            loop {
                if let Some(rect) = scene.text_rect(key, || vec![255; 96 * 48 * 4]) {
                    break rect;
                }
                scene.update(SceneClock::default(), &[], &[]);
            }
        })
        .collect();
    let mut submissions: Vec<_> = (0..120).map(|index| chest(index, 1.0)).collect();
    submissions.extend(rects.iter().zip(200..).map(|(rect, x)| sign(x, *rect)));
    submissions.splice(100..100, moving);
    let frames = 1000;
    let mut readers = VecDeque::new();
    let mut elapsed = std::time::Duration::ZERO;
    for frame in 0..frames {
        if turning {
            let edge = 150 + frame as usize % 8;
            submissions.swap(edge, edge + 1);
        }
        let clock = SceneClock {
            ticks: f64::from(frame) / 3.0,
        };
        let started = std::time::Instant::now();
        let published = scene.update(clock, &[], &submissions);
        elapsed += started.elapsed();
        readers.push_back(published.clone());
        if readers.len() > 2 {
            readers.pop_front();
        }
    }
    eprintln!(
        "FRAME_COST animated_block_entities {name}: {:.3}us solid_vertices={}",
        (elapsed / frames).as_secs_f64() * 1e6,
        readers[0].solid.len()
    );
}

#[test]
#[ignore = "benchmark"]
fn frame_cost_bench_settled_block_entities() {
    bench_frame_cost("settled", Vec::new(), false);
}

#[test]
#[ignore = "benchmark"]
fn frame_cost_bench_beacon_among_settled_block_entities() {
    bench_frame_cost("beacon", vec![beacon(500, 1)], false);
}

#[test]
#[ignore = "benchmark"]
fn frame_cost_bench_book_among_settled_block_entities() {
    bench_frame_cost("book", vec![enchant_table(500, 0.0)], false);
}

#[test]
#[ignore = "benchmark"]
fn frame_cost_bench_banners_among_settled_block_entities() {
    let banners = (500..524).map(|x| banner(x, 2)).collect();
    bench_frame_cost("banners", banners, false);
}

#[test]
#[ignore = "benchmark"]
fn frame_cost_bench_banners_while_turning() {
    let banners = (500..524).map(|x| banner(x, 2)).collect();
    bench_frame_cost("turning_banners", banners, true);
}
