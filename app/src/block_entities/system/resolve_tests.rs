use protocol::{BlockEventEvent, WorldBootstrap, WorldEvent};
use render_model::{BellAttachment, ChestModel, ChestPair, ChestVariant, Facing, ItemFrameModel};

use super::super::describe::PlantBlock;
use super::*;

/// A stream, registries, font and textured scene for resolving templates outside the system.
struct Fixture {
    stream: chunk_pipeline::WorldStream,
    collisions: PhysicsCollisionRegistries,
    font: Arc<RuntimeFontCatalog>,
    runtime: BlockEntityRuntime,
    scene: BlockEntityScene,
    readers: Vec<Vec3>,
    held: Vec<StaticItemPlacement>,
}

impl Fixture {
    /// Creates a stream and scene with embedded fixtures and no book readers.
    fn new() -> Self {
        let breg = assets::pinned_block_registry_bytes();
        let records = assets::read_registry_for_protocol(breg, 2259).unwrap();
        let collisions = PhysicsCollisionRegistries::from_assets(
            breg,
            &records,
            include_bytes!("../../../../crates/assets/data/block-physics-v2259.bin"),
            2259,
        )
        .unwrap();
        let atlas = assets::encode_block_entity_catalog(
            b"{}",
            render_model::MIN_DYNAMIC_ATLAS_WIDTH,
            256,
            &vec![255; render_model::MIN_DYNAMIC_ATLAS_WIDTH as usize * 256 * 4],
            &[assets::BlockEntityPlacement {
                name: "textures/entity/chest/normal".into(),
                x: 0,
                y: 0,
                width: 64,
                height: 64,
            }],
        )
        .unwrap();
        Self {
            stream: chunk_pipeline::WorldStream::new(WorldBootstrap {
                dimension: 0,
                local_player_runtime_id: 1,
                local_player_unique_id: 1,
                player_position: [0.0, 70.0, 0.0],
                world_spawn_position: [0, 70, 0],
                air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
                block_network_ids_are_hashes: false,
            }),
            collisions,
            font: ui_engine::test_support::fixture_font(),
            runtime: BlockEntityRuntime::new(),
            scene: block_entity_scene(Some(&RuntimeBlockEntityAssets::decode(&atlas).unwrap())),
            readers: Vec::new(),
            held: Vec::new(),
        }
    }

    /// Resolves `template` at `position` in a frame `delta` seconds long at `now`.
    fn resolve(
        &mut self,
        template: &Template,
        position: [i32; 3],
        (now, delta): (f64, f32),
        hidden: bool,
    ) -> Option<BlockEntityKind> {
        let context = FrameContext {
            stream: &self.stream,
            collisions: &self.collisions,
            eye: Vec3::ZERO,
            delta_seconds: delta,
            now_seconds: now,
            font: &self.font,
            readers: &|| self.readers.clone(),
        };
        resolve(
            template,
            position,
            &context,
            &mut self.runtime,
            &mut self.scene,
            &mut self.held,
            hidden,
        )
    }

    /// Starts the same state-retention frame used by the scene system.
    fn begin_frame(&mut self, ticks: f64) {
        self.runtime.lids.begin();
        self.runtime.books.begin(ticks);
    }

    /// Retains only the animation state touched in this frame.
    fn finish_frame(&mut self) {
        self.runtime.lids.finish();
        self.runtime.books.finish();
    }

    /// Publishes a container or bell cue before resolving the next frame.
    fn cue(&mut self, sequence: u64, position: [i32; 3], value: i32) {
        self.stream
            .submit(
                sequence,
                WorldEvent::BlockEvent(BlockEventEvent {
                    dimension: 0,
                    position,
                    event_type: 1,
                    event_value: value,
                }),
            )
            .unwrap();
    }
}

/// A camera at table height, looking away from or toward the fixture entities at positive Z.
fn clip_from_world(turned: bool) -> Mat4 {
    let projection = glam::camera::rh::proj::directx::perspective_infinite_reverse(1.0, 1.0, 0.1);
    projection
        * Mat4::from_rotation_y(if turned { std::f32::consts::PI } else { 0.0 })
        * Mat4::from_translation(Vec3::new(0.0, -64.0, 0.0))
}

/// Applies the production admission rule without cave or terrain occlusion.
fn admit(
    work: &mut culling::BlockEntityWork,
    matrix: Mat4,
    template: &Template,
    block: [i32; 3],
) -> bool {
    let mut frustum = culling::Frustum::default();
    frustum.begin(Some(matrix));
    work.admit(
        None::<&culling::CaveCulling<'_, fn(SubChunkKey) -> bool>>,
        &mut frustum,
        culling::bounds(&BlockEntityScene::default(), template, block),
    )
}

/// A normal single chest with its pose supplied by the resolver.
fn chest_template() -> Template {
    Template::Chest(ChestModel {
        variant: ChestVariant::Normal,
        facing: Facing::North,
        pair: ChestPair::Single,
        lid: 0.0,
    })
}

#[test]
fn repeated_visible_bounds_still_resolve_lid_motion_and_edited_sign_canvases() {
    let mut fixture = Fixture::new();
    let mut frustum = culling::Frustum::default();
    let (chest, sign) = ([0, 64, 20], [2, 64, 20]);
    let mut previous = None;
    for (tick, text) in ["first", "second"].into_iter().enumerate() {
        let panel = Template::Sign {
            mount: render_model::SignMount::Wall(Facing::North),
            front: Some(sign_text::SignTextSpec::new(
                text.to_owned(),
                0xFF00_0000_u32 as i32,
                false,
                false,
                client_ui::ui_runtime::sign_editor::STANDING_WRAP_PIXELS,
            )),
            back: None,
        };
        let lid = chest_template();
        fixture.begin_frame(tick as f64);
        if tick == 1 {
            fixture.cue(1, chest, 1);
        }
        frustum.begin(Some(clip_from_world(true)));
        for (template, position) in [(&lid, chest), (&panel, sign)] {
            assert!(culling::BlockEntityWork::default().admit(
                None::<&culling::CaveCulling<'_, fn(SubChunkKey) -> bool>>,
                &mut frustum,
                culling::bounds(&fixture.scene, template, position)
            ));
        }
        let frame = (tick as f64 * 0.05, 0.05);
        let Some(BlockEntityKind::Chest(model)) = fixture.resolve(&lid, chest, frame, false) else {
            panic!("visible chest")
        };
        let Some(BlockEntityKind::Sign(model_sign)) = fixture.resolve(&panel, sign, frame, false)
        else {
            panic!("visible sign")
        };
        let rect = model_sign.front.unwrap().rect;
        if let Some((old_lid, old_rect)) = previous {
            assert!(model.lid > old_lid);
            assert_ne!(rect, old_rect);
        }
        previous = Some((model.lid, rect));
        fixture.scene.update(SceneClock::default(), &[], &[]);
        frustum.finish();
        fixture.finish_frame();
    }
}

#[test]
fn frustum_hidden_cue_and_reader_changes_match_uninterrupted_animation_on_reentry() {
    let positions = [[0, 64, 20], [4, 64, 20], [-4, 64, 20], [0, 64, 24]];
    let templates = [
        chest_template(),
        Template::Bell {
            attachment: BellAttachment::Standing,
            ring_direction: 0,
        },
        Template::EnchantTable,
        Template::Shulker(render_model::ShulkerModel {
            color: "undyed",
            facing: 1,
            open: 0.0,
        }),
    ];
    for hidden_from_start in [false, true] {
        let mut visible = Fixture::new();
        let mut culled = Fixture::new();
        let mut sequence = 0;
        let mut frustum = culling::Frustum::default();
        for tick in 0..=32 {
            let ticks = f64::from(tick) + 0.5;
            for fixture in [&mut visible, &mut culled] {
                fixture.begin_frame(ticks);
                fixture.readers = match tick {
                    0..12 => vec![Vec3::new(-3.5, 65.62, 22.0)],
                    12..26 => Vec::new(),
                    _ => vec![Vec3::new(-5.0, 65.62, 20.5)],
                };
            }
            if let Some(value) = match tick {
                0 | 16 | 30 => Some(1),
                8 | 24 => Some(0),
                _ => None,
            } {
                for position in [positions[0], positions[3]] {
                    sequence += 1;
                    visible.cue(sequence, position, value);
                    culled.cue(sequence, position, value);
                }
            }
            if tick == 4 || tick == 26 {
                sequence += 1;
                visible.cue(sequence, positions[1], 1);
                culled.cue(sequence, positions[1], 1);
            }
            let hidden = tick < 32 && (hidden_from_start || tick > 2);
            frustum.begin(Some(clip_from_world(!hidden)));
            let mut work = culling::BlockEntityWork::default();
            for (template, position) in templates.iter().zip(positions) {
                let frame = (ticks / TICKS_PER_SECOND, 0.05);
                let expected = visible.resolve(template, position, frame, false);
                let prepare = work.admit(
                    None::<&culling::CaveCulling<'_, fn(SubChunkKey) -> bool>>,
                    &mut frustum,
                    culling::bounds(&culled.scene, template, position),
                );
                assert_eq!(prepare, !hidden);
                let actual = culled.resolve(template, position, frame, !prepare);
                if hidden {
                    assert_eq!(actual, None);
                } else {
                    assert!(actual.is_some());
                    assert_eq!(actual, expected, "first visible pose at tick {tick}");
                }
            }
            assert_eq!(
                work.prepared,
                if hidden { 0 } else { templates.len() as u32 }
            );
            frustum.finish();
            visible.finish_frame();
            culled.finish_frame();
        }
    }
}

#[test]
fn hidden_animation_state_resets_across_sessions_and_dimensions() {
    let position = [0, 64, 20];
    let templates = [
        chest_template(),
        Template::Bell {
            attachment: BellAttachment::Standing,
            ring_direction: 0,
        },
        Template::EnchantTable,
    ];
    for next_session in [(2, 0), (1, 1)] {
        let mut fixture = Fixture::new();
        fixture.runtime.bind_session(Some((1, 0)));
        fixture.readers.push(Vec3::new(0.5, 65.62, 22.0));
        fixture.cue(1, position, 1);
        for ticks in [0.5, 10.5] {
            fixture.begin_frame(ticks);
            for template in &templates {
                let mut work = culling::BlockEntityWork::default();
                assert!(!admit(
                    &mut work,
                    clip_from_world(false),
                    template,
                    position
                ));
                assert_eq!(fixture.resolve(template, position, (0.5, 0.5), true), None);
            }
            fixture.finish_frame();
        }
        fixture.runtime.bind_session(Some(next_session));
        let mut fresh = Fixture::new();
        fresh.readers = fixture.readers.clone();
        fresh.cue(1, position, 1);
        for current in [&mut fixture, &mut fresh] {
            current.begin_frame(11.5);
        }
        for template in &templates {
            let actual = fixture.resolve(template, position, (0.6, 0.0), false);
            let expected = fresh.resolve(template, position, (0.6, 0.0), false);
            assert_eq!(
                actual, expected,
                "old hidden state survived {next_session:?}"
            );
        }
    }
}

#[test]
fn frustum_rejection_reduces_prepared_vertices_and_preserves_admitted_geometry() {
    let template = chest_template();
    let front = [0, 64, -20];
    let behind = [0, 64, 20];
    let mut fixture = Fixture::new();
    let mut baseline = Fixture::new();
    let mut work = culling::BlockEntityWork::default();
    let mut submissions = Vec::new();
    let mut unculled = Vec::new();
    for position in [front, behind] {
        let prepare = admit(&mut work, clip_from_world(false), &template, position);
        if let Some(kind) = fixture.resolve(&template, position, (0.0, 0.0), !prepare) {
            submissions.push(BlockEntitySubmission {
                block: position,
                light: 1.0.into(),
                kind,
            });
        }
        unculled.push(BlockEntitySubmission {
            block: position,
            light: 1.0.into(),
            kind: baseline
                .resolve(&template, position, (0.0, 0.0), false)
                .unwrap(),
        });
    }
    assert_eq!(work.candidates, 2);
    assert_eq!(work.prepared, 1);
    let clock = SceneClock::default();
    let frame = fixture.scene.update(clock, &[], &submissions).clone();
    let expected = baseline.scene.update(clock, &[], &unculled).clone();
    assert!(!frame.solid.is_empty());
    for (actual, full) in [
        (&frame.solid, &expected.solid),
        (&frame.overlay, &expected.overlay),
        (&frame.crack, &expected.crack),
        (&frame.portal, &expected.portal),
        (&frame.additive, &expected.additive),
    ] {
        let admitted: Vec<_> = full
            .iter()
            .filter(|vertex| vertex.position[2] < 0.0)
            .copied()
            .collect();
        assert_eq!(actual.as_ref(), admitted);
    }
    assert!(expected.solid.len() > frame.solid.len());
    // An empty publication clears old GPU vertices, and re-entry republishes them.
    let empty = fixture.scene.update(clock, &[], &[]).clone();
    assert!(empty.solid.is_empty());
    assert_ne!(empty.revision, frame.revision);
    let revealed = fixture.scene.update(clock, &[], &unculled).clone();
    assert_eq!(revealed.solid, baseline.scene.frame().solid);
    assert_ne!(revealed.revision, empty.revision);
}

/// Hidden containers, bells and frames keep easing, ringing and requesting maps.
#[test]
fn hidden_entities_keep_lids_rings_and_map_requests() {
    let mut fixture = Fixture::new();
    let (chest, bell, frame) = ([0, 64, 0], [4, 64, 0], [8, 64, 0]);
    for (sequence, position) in [(1, chest), (2, bell)] {
        let cue = BlockEventEvent {
            dimension: 0,
            position,
            event_type: 1,
            event_value: 1,
        };
        fixture
            .stream
            .submit(sequence, WorldEvent::BlockEvent(cue))
            .unwrap();
    }
    assert!(fixture.stream.block_event_cue(bell).is_some());
    let chest_template = Template::Chest(ChestModel {
        variant: ChestVariant::Normal,
        facing: Facing::North,
        pair: ChestPair::Single,
        lid: 0.0,
    });
    let bell_template = Template::Bell {
        attachment: BellAttachment::Standing,
        ring_direction: 0,
    };
    let frame_template = Template::ItemFrame {
        model: ItemFrameModel {
            glow: false,
            outward: 2,
            full_face: false,
            map: None,
        },
        item: None,
        rotation_degrees: 0.0,
        map_id: Some(5),
    };
    for now in [10.0, 10.25] {
        fixture.runtime.lids.begin();
        for (template, position) in [
            (&chest_template, chest),
            (&bell_template, bell),
            (&frame_template, frame),
        ] {
            let hidden = meshing::occlusion::OcclusionBudget::default().hides_box(
                [-10.0, 64.5, 0.5],
                position.map(|axis| axis as f32 - 2.0),
                position.map(|axis| axis as f32 + 3.0),
                |cell, _| cell[0] == -5,
            );
            assert!(hidden);
            assert_eq!(
                fixture.resolve(template, position, (now, 0.25), hidden),
                None
            );
        }
        fixture.runtime.lids.finish();
    }
    assert_eq!(fixture.runtime.missing_maps, [5, 5]);
    fixture.runtime.lids.begin();
    let Some(BlockEntityKind::Chest(model)) =
        fixture.resolve(&chest_template, chest, (10.5, 0.0), false)
    else {
        panic!("a revealed chest draws");
    };
    assert_eq!(
        model.lid, 1.0,
        "two hidden quarter-second frames open the lid"
    );
    let Some(BlockEntityKind::Bell(model)) =
        fixture.resolve(&bell_template, bell, (10.5, 0.0), false)
    else {
        panic!("a revealed bell draws");
    };
    assert_eq!(
        model.seconds_since_ring, 0.5,
        "the ring started while hidden"
    );
}

#[test]
fn framed_filled_maps_wait_for_pixels_without_drawing_the_inventory_icon() {
    for glow in [false, true] {
        for map_id in [None, Some(77)] {
            let mut fixture = Fixture::new();
            let template = Template::ItemFrame {
                model: ItemFrameModel {
                    glow,
                    outward: 2,
                    full_face: true,
                    map: None,
                },
                item: Some(HeldItem {
                    shield_pattern: None,
                    trim: None,
                    identifier: assets::facts::FILLED_MAP_IDENTIFIER.into(),
                    metadata: 0,
                }),
                rotation_degrees: 90.0,
                map_id,
            };
            let Some(BlockEntityKind::ItemFrame(model)) =
                fixture.resolve(&template, [0, 64, 0], (0.0, 0.0), false)
            else {
                panic!("the frame remains visible while waiting for map data");
            };
            assert!(model.map.is_none());
            assert!(fixture.held.is_empty(), "a missing map has no item sprite");
            assert_eq!(
                fixture.runtime.missing_maps,
                map_id.into_iter().collect::<Vec<_>>()
            );

            let Some(map_id) = map_id else { continue };
            fixture
                .stream
                .submit(
                    1,
                    WorldEvent::MapData(protocol::MapDataEvent {
                        map_id,
                        initialized_ids: Default::default(),
                        start_x: 0,
                        start_y: 0,
                        width: 1,
                        height: 1,
                        pixels: Arc::from([0xff123456]),
                    }),
                )
                .unwrap();
            let Some(BlockEntityKind::ItemFrame(model)) =
                fixture.resolve(&template, [0, 64, 0], (0.1, 0.1), false)
            else {
                panic!("a received map keeps its frame");
            };
            let map = model.map.expect("received pixels select the map plane");
            assert_eq!(map.rotation_degrees, 90.0);
            assert!(fixture.held.is_empty());
        }
    }
}

#[test]
fn framed_ordinary_items_keep_their_icon_without_map_data() {
    for identifier in ["minecraft:empty_map", "minecraft:stone"] {
        let mut fixture = Fixture::new();
        let template = Template::ItemFrame {
            model: ItemFrameModel {
                glow: false,
                outward: 2,
                full_face: false,
                map: None,
            },
            item: Some(HeldItem {
                shield_pattern: None,
                trim: None,
                identifier: identifier.into(),
                metadata: 0,
            }),
            rotation_degrees: 0.0,
            map_id: None,
        };
        assert!(matches!(
            fixture.resolve(&template, [0, 64, 0], (0.0, 0.0), false),
            Some(BlockEntityKind::ItemFrame(_))
        ));
        assert_eq!(fixture.held.len(), 1);
        assert_eq!(fixture.held[0].identifier.as_ref(), identifier);
    }
}

/// A sign hidden from its first frame shows its text on the frame it is revealed.
#[test]
fn signs_hidden_from_their_first_frame_reveal_with_resident_text() {
    let mut fixture = Fixture::new();
    // More signs than one frame may rasterize.
    let signs: Vec<_> = (0..20)
        .map(|index| {
            let template = Template::Sign {
                mount: render_model::SignMount::Wall(Facing::North),
                front: Some(sign_text::SignTextSpec::new(
                    format!("sign {index}"),
                    0xFF00_0000_u32 as i32,
                    false,
                    false,
                    client_ui::ui_runtime::sign_editor::STANDING_WRAP_PIXELS,
                )),
                back: None,
            };
            ([index, 64, 0], template)
        })
        .collect();
    let hidden_frame = |fixture: &mut Fixture| {
        for (position, template) in &signs {
            assert_eq!(fixture.resolve(template, *position, (0.0, 0.0), true), None);
        }
        fixture
            .scene
            .update(SceneClock::default(), &[], &[])
            .dynamic_revision
    };
    hidden_frame(&mut fixture);
    let revision = hidden_frame(&mut fixture);
    for (position, template) in &signs {
        let kind = fixture.resolve(template, *position, (0.0, 0.0), false);
        assert!(
            matches!(&kind, Some(BlockEntityKind::Sign(model)) if model.front.is_some()),
            "sign at {position:?} revealed as {kind:?}"
        );
    }
    assert_eq!(
        fixture
            .scene
            .update(SceneClock::default(), &[], &[])
            .dynamic_revision,
        revision,
        "revealing rasterized no new canvas"
    );
}

#[test]
fn hidden_enchanting_books_resume_without_restarting_their_animation() {
    let template = Template::EnchantTable;
    let position = [0, 64, 0];
    // The local eye is far away; a stationary remote reader keeps the book open.
    let reader = Vec3::new(0.5, 65.62, 2.0);
    for hidden_from_start in [false, true] {
        let mut visible = Fixture::new();
        let mut occluded = Fixture::new();
        visible.readers.push(reader);
        occluded.readers.push(reader);
        for tick in 0..=40 {
            let ticks = f64::from(tick) + 0.5;
            visible.runtime.books.begin(ticks);
            occluded.runtime.books.begin(ticks);
            let frame = (ticks / TICKS_PER_SECOND, 0.0);
            let expected = visible.resolve(&template, position, frame, false);
            let hidden = tick < 40 && (hidden_from_start || tick > 10);
            let actual = occluded.resolve(&template, position, frame, hidden);
            if hidden {
                assert_eq!(actual, None, "hidden books submit no geometry");
            } else {
                assert_eq!(actual, expected, "revealing preserves the entire book pose");
            }
            if tick == 40 {
                let Some(BlockEntityKind::EnchantTable { book }) = actual else {
                    panic!("a revealed book draws");
                };
                assert_eq!(
                    book.open, 1.0,
                    "the nearby reader kept the hidden book open"
                );
                assert_eq!(
                    book.time, 40.5,
                    "hidden ticks and partial ticks are retained"
                );
                assert!(
                    Vec3::new(book.rot.cos(), 0.0, book.rot.sin()).abs_diff_eq(Vec3::Z, 1.0e-5),
                    "the book still faces the remote reader"
                );
            }
            visible.runtime.books.finish();
            occluded.runtime.books.finish();
        }
    }
}

#[test]
fn hidden_stateless_models_submit_no_geometry() {
    let mut fixture = Fixture::new();
    for template in [
        Template::Static(BlockEntityKind::EndPortal),
        Template::Conduit {
            active: true,
            hunting: false,
        },
    ] {
        assert_eq!(
            fixture.resolve(&template, [0, 64, 0], (0.0, 0.0), true),
            None
        );
        assert!(fixture.held.is_empty());
    }
}

/// Every template that hands items to the item renderer, in every orientation.
fn item_holders() -> Vec<Template> {
    let item = HeldItem {
        shield_pattern: None,
        trim: None,
        identifier: Arc::from("minecraft:apple"),
        metadata: 0,
    };
    let mut holders = vec![Template::FlowerPot {
        plant: PlantBlock {
            identifier: Arc::from("minecraft:dandelion"),
            states: serde_json::Map::new(),
        },
    }];
    for facing in [Facing::North, Facing::South, Facing::West, Facing::East] {
        holders.push(Template::Campfire {
            yaw_degrees: facing.yaw_degrees(),
            items: std::array::from_fn(|_| Some(item.clone())),
        });
    }
    for outward in 0..6 {
        for turn in 0..8 {
            holders.push(Template::ItemFrame {
                model: ItemFrameModel {
                    glow: false,
                    outward,
                    full_face: false,
                    map: None,
                },
                item: Some(item.clone()),
                rotation_degrees: turn as f32 * render_model::ITEM_FRAME_ROTATION_STEP_DEGREES,
                map_id: None,
            });
        }
    }
    holders
}

/// The cull box assumes only how far an item model reaches, so it must hold any such model at
/// every pose its holder gives it: sprite, block and shield.
#[test]
fn item_holders_pose_their_items_inside_their_cull_box() {
    let block = [3, 64, -7];
    let reach = render_model::PLACED_ITEM_REACH;
    let mut fixture = Fixture::new();
    for template in item_holders() {
        let bounds = culling::bounds(&fixture.scene, &template, block).unwrap();
        fixture.held.clear();
        fixture.resolve(&template, block, (0.0, 0.0), false);
        assert!(!fixture.held.is_empty(), "{template:?}");
        for placement in &fixture.held {
            let sprite = placement.world_from_item;
            let shield = render_model::equipment::shield::framed_transform(sprite);
            for rows in [Some(sprite), Some(shield), placement.world_from_block]
                .into_iter()
                .flatten()
            {
                for (axis, [x, y, z, origin]) in rows.into_iter().enumerate() {
                    let extent = (x.abs() + y.abs() + z.abs()) * reach;
                    assert!(
                        origin - extent >= bounds.low[axis] && origin + extent <= bounds.high[axis],
                        "{template:?} reaches {extent} past {origin} on axis {axis}"
                    );
                }
            }
        }
    }
}

/// Dropping a hidden item's placement would rebuild the item atlas on every camera turn.
#[test]
fn hidden_item_holders_keep_their_placements_and_submit_no_geometry() {
    let block = [3, 64, -7];
    let mut fixture = Fixture::new();
    for template in item_holders() {
        fixture.held.clear();
        fixture.resolve(&template, block, (0.0, 0.0), false);
        let visible = std::mem::take(&mut fixture.held);
        assert_eq!(fixture.resolve(&template, block, (0.0, 0.0), true), None);
        assert_eq!(fixture.held, visible);
    }
}

#[test]
fn player_appearance_readiness_does_not_gate_enchanting_book_readers() {
    let assets = Arc::new(assets::RuntimeAssets::diagnostic());
    let entities = actor_animation::test_support::counting_random_assets_for("minecraft:player");
    let mut stream = chunk_pipeline::WorldStream::new_with_asset_sets(
        WorldBootstrap {
            dimension: 0,
            local_player_unique_id: 1,
            local_player_runtime_id: 1,
            player_position: [100.0, 64.0, 0.0],
            world_spawn_position: [0, 64, 0],
            air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
            block_network_ids_are_hashes: false,
        },
        assets,
        entities,
        [100.0, 64.0, 0.0],
        None,
    );
    stream
        .submit(
            1,
            WorldEvent::Actor(protocol::ActorEvent::PlayerList(
                protocol::PlayerListUpdateEvent {
                    entries: Arc::from([protocol::PlayerListEntry::Add {
                        uuid: [2; 16],
                        unique_id: 2,
                        username: "reader".into(),
                        verified: true,
                        xuid: "".into(),
                        skin: protocol::PlayerSkin::Standard(render_api::StandardSkin {
                            width: render_api::CLASSIC_SKIN_SIDE as u32,
                            height: render_api::CLASSIC_SKIN_SIDE as u32,
                            rgba8: vec![
                                255;
                                render_api::CLASSIC_SKIN_SIDE
                                    * render_api::CLASSIC_SKIN_SIDE
                                    * 4
                            ]
                            .into(),
                            cape: None,
                            geometry: None,
                        }),
                    }]),
                },
            )),
        )
        .unwrap();
    let remote_eye = [2.0, 64.0 + protocol::PLAYER_NETWORK_OFFSET, 0.0];
    stream
        .submit(
            2,
            WorldEvent::Actor(protocol::ActorEvent::Spawn(protocol::ActorSpawnEvent {
                dimension: 0,
                unique_id: 2,
                runtime_id: 2,
                kind: protocol::ActorKind::Player {
                    uuid: [2; 16],
                    username: "reader".into(),
                },
                position: [2.0, 64.0, 0.0],
                velocity: [0.0; 3],
                pitch: 0.0,
                yaw: 0.0,
                head_yaw: 0.0,
                body_yaw: 0.0,
                held_item: Default::default(),
                metadata: Arc::from([]),
                attributes: Arc::from([]),
                properties: Arc::from([]),
                links: Arc::from([]),
            })),
        )
        .unwrap();
    assert!(stream.authority().actor(2).is_some());
    assert!(
        stream.authority().render_players().is_empty(),
        "the skin has not been published"
    );
    let local_eye = Vec3::new(100.0, 64.0, 0.0);
    let readers = book_readers(&stream, local_eye);
    assert_eq!(readers, [local_eye, Vec3::from_array(remote_eye)]);
    stream
        .submit(
            3,
            WorldEvent::Actor(protocol::ActorEvent::Metadata(
                protocol::ActorMetadataUpdateEvent {
                    dimension: 0,
                    runtime_id: 2,
                    metadata: Arc::from([protocol::ActorMetadata {
                        key: 92,
                        value: protocol::ActorMetadataValue::FlagsExtended(1 << 12),
                    }]),
                    properties: Arc::from([]),
                    tick: 0,
                },
            )),
        )
        .unwrap();
    let actor = stream.authority().actor(2).unwrap();
    assert!(actor.is_sleeping(), "fixture decodes the sleeping flag");
    let sleeping_eye = Vec3::from_array(actor.native_position());
    assert_ne!(sleeping_eye, Vec3::from_array(remote_eye));
    let readers = book_readers(&stream, local_eye);
    assert_eq!(
        readers,
        [local_eye, sleeping_eye],
        "readers preserve the actor's state-specific origin"
    );
    let mut book = render_model::EnchantingBook::new([2, 64, 0]);
    book.tick(book.nearest_reader(readers));
    assert!(
        book.pose(1.0).open > 0.0,
        "the nearby player opens the book before their skin appears"
    );
}

#[test]
fn overlay_items_lie_flat_on_their_faces_at_full_brightness() {
    let mut fixture = Fixture::new();
    let diamond = world::OverlayItem {
        name: Arc::from("minecraft:diamond"),
        damage: 0,
        size: 6.4,
        x: 0.0,
        y: 0.8,
    };
    let template = Template::OverlayItems(Box::new([(2, diamond.clone()), (5, diamond)]));
    assert_eq!(
        fixture.resolve(&template, [4, 64, -3], (0.0, 0.0), true),
        None
    );
    assert!(fixture.held.is_empty(), "hidden items submit no placements");
    assert_eq!(
        fixture.resolve(&template, [4, 64, -3], (0.0, 0.0), false),
        None
    );
    let placed: Vec<_> = fixture
        .held
        .iter()
        .map(|placement| (placement.light, placement.world_from_item))
        .collect();
    let pose = |face| {
        render_model::overlay_item_transform([4, 64, -3], face, 6.4, 0.0, 0.8, false).unwrap()
    };
    assert_eq!(
        placed,
        [(Some((15, 15)), pose(2)), (Some((15, 15)), pose(5))]
    );
}
