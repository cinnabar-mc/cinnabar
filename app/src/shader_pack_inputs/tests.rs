use super::*;

/// The inputs plugin with every resource sampling reads, no world and no requested pack.
fn inputs_app() -> App {
    let mut app = App::new();
    app.init_resource::<WorldClock>()
        .init_resource::<Time<Real>>()
        .init_resource::<AtmosphereFrame>()
        .init_resource::<WorldLighting>()
        .init_resource::<CameraMediumState>()
        .init_resource::<VisionEffects>()
        .init_resource::<ClientWorld>()
        .init_resource::<ActorRenderFrame>()
        .init_resource::<ShaderPackRequest>()
        .insert_resource(UiRuntimeResource(client_ui::ui_runtime::UiRuntime::new(1)))
        .insert_resource(client_state::PlayerRuntime(player_state::PlayerState::new(
            1,
        )))
        .add_plugins(ShaderPackInputsPlugin)
        .insert_resource(FrameTimeCounterPin(Some(17.0)));
    app
}

/// An empty world in `dimension`.
fn stream_in(dimension: SkyKind) -> WorldStream {
    WorldStream::new(protocol::WorldBootstrap {
        local_player_unique_id: 1,
        local_player_runtime_id: 1,
        dimension: dimension as i32,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    })
}

/// Shader-only sampling follows the request, including before a pack becomes ready.
#[test]
fn world_sampling_stops_when_shaders_are_off() {
    let mut app = inputs_app();
    app.update();
    assert_eq!(
        app.world()
            .resource::<ShaderPackFrameInputs>()
            .frame_time_counter,
        None
    );
    app.world_mut().resource_mut::<ShaderPackRequest>().pack = Some("Dusk.zip".into());
    app.update();
    assert_eq!(
        app.world()
            .resource::<ShaderPackFrameInputs>()
            .frame_time_counter,
        Some(17.0)
    );
    app.world_mut().resource_mut::<ShaderPackRequest>().pack = None;
    app.world_mut().resource_mut::<FrameTimeCounterPin>().0 = Some(23.0);
    app.update();
    assert_eq!(
        app.world()
            .resource::<ShaderPackFrameInputs>()
            .frame_time_counter,
        Some(17.0)
    );
}

/// A failed pack renders Vanilla and keeps the active dimension available to the loader.
#[test]
fn failed_packs_track_only_the_dimension() {
    let mut app = inputs_app();
    app.world_mut().resource_mut::<ShaderPackRequest>().pack = Some("Dusk.zip".into());
    app.insert_resource(ShaderPackStatus::Failed {
        pack: "Dusk.zip".into(),
        reason: "broken".into(),
    });
    app.world_mut()
        .resource_mut::<ClientWorld>()
        .set_stream(stream_in(SkyKind::Nether));
    app.update();
    let inputs = app.world().resource::<ShaderPackFrameInputs>();
    assert_eq!(inputs.frame_time_counter, None, "no full sampling");
    assert_eq!(
        inputs.dimension,
        SkyKind::Nether as i32,
        "dimension tracked"
    );

    drop(app.world_mut().resource_mut::<ClientWorld>().end_session());
    app.insert_resource(AtmosphereFrame::default());
    for status in [
        ShaderPackStatus::Failed {
            pack: "Dusk.zip".into(),
            reason: "broken".into(),
        },
        ShaderPackStatus::Ready("Dusk.zip".into()),
    ] {
        app.insert_resource(status);
        app.update();
        assert_eq!(
            app.world().resource::<ShaderPackFrameInputs>().dimension,
            SkyKind::Nether as i32,
        );
    }
    app.world_mut()
        .resource_mut::<ClientWorld>()
        .set_stream(stream_in(SkyKind::End));
    app.update();
    assert_eq!(
        app.world().resource::<ShaderPackFrameInputs>().dimension,
        SkyKind::End as i32,
    );

    // A different pack, or a retry that is loading, samples everything again.
    app.insert_resource(ShaderPackStatus::Loading("Dusk.zip".into()));
    app.update();
    let inputs = app.world().resource::<ShaderPackFrameInputs>();
    assert_eq!(inputs.frame_time_counter, Some(17.0));
    app.insert_resource(ShaderPackStatus::Failed {
        pack: "Dusk.zip".into(),
        reason: "broken".into(),
    });
    app.world_mut().resource_mut::<ShaderPackRequest>().pack = Some("Lumen".into());
    app.world_mut().resource_mut::<FrameTimeCounterPin>().0 = Some(23.0);
    app.update();
    assert_eq!(
        app.world()
            .resource::<ShaderPackFrameInputs>()
            .frame_time_counter,
        Some(23.0)
    );
}

/// Forgetting the dimension while a comparison shows Vanilla would rebuild its hidden packs for
/// the wrong world once they are shown again.
#[test]
fn a_comparison_showing_vanilla_keeps_the_dimension() {
    let mut app = inputs_app();
    app.world_mut()
        .resource_mut::<ClientWorld>()
        .set_stream(stream_in(SkyKind::Nether));
    let mut dimension = |pack: Option<&str>, preview: bool| {
        app.insert_resource(ShaderPackRequest {
            pack: pack.map(Into::into),
            preview,
            ..Default::default()
        });
        app.update();
        app.world().resource::<ShaderPackFrameInputs>().dimension
    };
    assert_eq!(dimension(Some("Dusk.zip"), false), SkyKind::Nether as i32);
    assert_eq!(dimension(None, true), SkyKind::Nether as i32);
    assert_eq!(
        dimension(None, false),
        ShaderPackFrameInputs::default().dimension
    );
}

/// A pack enabled from the menu must not build for the world shaders were last on in.
#[test]
fn turning_shaders_off_forgets_the_retained_dimension() {
    let mut app = inputs_app();
    let request = |app: &mut App, pack: Option<&str>| {
        app.world_mut().resource_mut::<ShaderPackRequest>().pack = pack.map(Into::into);
        app.update();
        app.world().resource::<ShaderPackFrameInputs>().dimension
    };
    app.world_mut()
        .resource_mut::<ClientWorld>()
        .set_stream(stream_in(SkyKind::Nether));
    assert_eq!(request(&mut app, Some("Dusk.zip")), SkyKind::Nether as i32);
    request(&mut app, None);

    app.world_mut()
        .resource_mut::<ClientWorld>()
        .set_stream(stream_in(SkyKind::Overworld));
    app.update();
    drop(app.world_mut().resource_mut::<ClientWorld>().end_session());
    assert_eq!(
        request(&mut app, Some("Dusk.zip")),
        SkyKind::Overworld as i32
    );
}

#[test]
fn java_meshing_toggle_discards_old_uploads_and_preserves_removals() {
    use render_scene::{ChunkRenderQueue, ChunkUploadPriority};
    let stream = WorldStream::new(protocol::WorldBootstrap {
        local_player_unique_id: 1,
        local_player_runtime_id: 1,
        dimension: 0,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    let mut app = App::new();
    app.insert_resource(ClientWorld::with_stream(stream))
        .init_resource::<ChunkRenderQueue>()
        .insert_resource(ShaderPackStatus::Ready("test".into()))
        .add_systems(Update, mesh_like_java_for_shader_packs);
    let upload = world::SubChunkKey::new(0, 0, 0, 0);
    let removal = world::SubChunkKey { x: 1, ..upload };
    for status in [
        ShaderPackStatus::Ready("test".into()),
        ShaderPackStatus::Idle,
    ] {
        app.insert_resource(status);
        {
            let mut queue = app.world_mut().resource_mut::<ChunkRenderQueue>();
            queue
                .try_insert(
                    upload,
                    meshing::ChunkMesh::default(),
                    ChunkUploadPriority::new(0.0),
                )
                .unwrap();
            queue.try_remove(removal).unwrap();
        }
        app.update();
        let queue = app.world().resource::<ChunkRenderQueue>();
        assert!(queue.pending.is_empty());
        assert_eq!(queue.pending_bytes, 0);
        assert!(queue.removals.contains_key(&removal));
    }
    app.world_mut()
        .resource_mut::<ChunkRenderQueue>()
        .try_insert(
            upload,
            meshing::ChunkMesh::default(),
            ChunkUploadPriority::new(0.0),
        )
        .unwrap();
    app.update();
    assert!(
        app.world()
            .resource::<ChunkRenderQueue>()
            .pending
            .contains_key(&upload)
    );
}

/// Builds two emissive states with distinct wire and store identities.
fn held_light_stream(hashed: bool) -> WorldStream {
    use assets::*;
    let visual = BlockVisual::diagnostic(BlockFlags::CUBE_GEOMETRY, ContributorRole::Primary);
    let compiled = CompiledAssets {
        visuals: vec![visual; 3].into_boxed_slice(),
        light_properties: [0, 7, 15]
            .map(|v| LightProperties::new(v, 0).unwrap())
            .into(),
        hashed: vec![(1, 0), (2, 1), (0x8000_0007, 2)].into_boxed_slice(),
        materials: vec![Material {
            texture: TextureRef::DIAGNOSTIC,
            flags: 0,
            animation: NO_ANIMATION,
            ..Material::unvaried()
        }]
        .into_boxed_slice(),
        model_templates: Box::new([]),
        model_quads: Box::new([]),
        animations: Box::new([]),
        animation_frames: Box::new([]),
        texture_pages: vec![TexturePage::new(TextureArray {
            layers: 1,
            mips: [16u32, 8, 4, 2, 1]
                .map(|size| TextureMip {
                    size,
                    rgba8: vec![0; size as usize * size as usize * 4].into_boxed_slice(),
                })
                .into(),
        })]
        .into_boxed_slice(),
        biomes: CompiledBiomeAssets::diagnostic(),
        provenance: *pinned_world_provenance(),
    };
    let runtime = RuntimeAssets::decode(&encode_blob(&compiled).unwrap()).unwrap();
    let mut stream = WorldStream::new_with_assets(
        protocol::WorldBootstrap {
            dimension: 0,
            local_player_runtime_id: 1,
            local_player_unique_id: 1,
            player_position: [0.; 3],
            world_spawn_position: [0; 3],
            air_network_id: 0,
            block_network_ids_are_hashes: hashed,
        },
        std::sync::Arc::new(runtime),
        [0.; 3],
        None,
    );
    stream.set_sequential_id_remap(SequentialIdRemap::from_palette(vec![0, 2, 1], 3));
    stream
}

#[test]
fn held_light_uses_hash_bits_and_the_session_palette() {
    for hashed in [false, true] {
        let stream = held_light_stream(hashed);
        let stack = NetworkItemStack {
            network_id: 1,
            metadata: 0,
            stack_network_id: 1,
            count: 1,
            block_runtime_id: if hashed { 0x8000_0007u32 as i32 } else { 1 },
            nbt_digest: [0; 32],
            extra_data: std::sync::Arc::from([]),
        };
        assert_eq!(
            held_block_light(&stream, Some(&stack)),
            15,
            "hashed={hashed}"
        );
        assert_eq!(held_block_light(&stream, None), 0);
        assert_eq!(
            held_block_light(
                &stream,
                Some(&NetworkItemStack {
                    block_runtime_id: 0,
                    ..stack
                })
            ),
            0
        );
    }
}

/// Java's `getTimeOfDay` for a tick, written out independently of the celestial helper.
fn java_time_of_day(ticks: f64) -> f32 {
    let linear = ((ticks / 24_000.0 - 0.25).rem_euclid(1.0)) as f32;
    let eased = 0.5 - (linear * std::f32::consts::PI).cos() / 2.0;
    (linear * 2.0 + eased) / 3.0
}

#[test]
fn celestial_angle_follows_java_with_noon_at_zero() {
    assert_eq!(DayClock::at(6_000.0).celestial_angle, 0.0);
    assert!((DayClock::at(18_000.0).celestial_angle - 0.5).abs() < 1e-6);
    for ticks in [0.0, 1_000.0, 12_000.0, 13_000.0, 23_999.0, 30_000.0] {
        let angle = DayClock::at(ticks).celestial_angle;
        assert!(
            (angle - java_time_of_day(ticks)).abs() < 1e-5,
            "tick {ticks}: {angle}"
        );
    }
}

#[test]
fn day_clock_splits_time_day_and_moon_phase() {
    let clock = DayClock::at(9.0 * 24_000.0 + 100.5);
    assert_eq!(
        (clock.world_time, clock.world_day, clock.moon_phase),
        (100, 9, 1)
    );
    let midnight = DayClock::at(18_000.0);
    assert_eq!(
        (midnight.world_time, midnight.world_day, midnight.moon_phase),
        (18_000, 0, 0)
    );
}

#[test]
fn day_clock_counts_negative_ticks_back_from_day_zero() {
    let clock = DayClock::at(-1.0);
    assert_eq!(
        (clock.world_time, clock.world_day, clock.moon_phase),
        (23_999, -1, 7)
    );
}

#[test]
fn day_clock_reads_non_finite_ticks_as_tick_zero() {
    for ticks in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(DayClock::at(ticks), DayClock::at(0.0));
    }
}

#[test]
fn day_count_saturates_instead_of_wrapping() {
    assert_eq!(DayClock::at(1e300).world_day, i32::MAX);
    assert_eq!(DayClock::at(-1e300).world_day, i32::MIN);
}

#[test]
fn eye_brightness_scales_each_level_by_sixteen() {
    assert_eq!(eye_brightness((0, 15)), [0, 240]);
    assert_eq!(eye_brightness((7, 0)), [112, 0]);
    assert_eq!(eye_brightness((15, 15)), [240, 240]);
    assert_eq!(eye_brightness((200, 16)), [240, 240]);
}

#[test]
fn eye_medium_uses_iris_codes() {
    assert_eq!(eye_medium(CameraMedium::Air), 0);
    assert_eq!(eye_medium(CameraMedium::Water), 1);
    assert_eq!(eye_medium(CameraMedium::Lava), 2);
    assert_eq!(eye_medium(CameraMedium::PowderSnow), 3);
}

#[test]
fn fraction_is_bounded_and_needs_a_positive_maximum() {
    assert_eq!(fraction(10, 20), Some(0.5));
    assert_eq!(fraction(20, 20), Some(1.0));
    assert_eq!(fraction(0, 20), Some(0.0));
    assert_eq!(fraction(30, 20), Some(1.0));
    assert_eq!(fraction(1, 0), None);
}

#[test]
fn sky_biomes_skip_unrepresentable_cells() {
    for axis in 0..3 {
        for coordinate in [i32::MIN as f32, i32::MAX as f32] {
            let mut position = [0.0; 3];
            position[axis] = coordinate;
            let samples = sky_biomes(position, |block| {
                assert_eq!(block[axis].is_negative(), coordinate.is_sign_negative());
                Some(7)
            });
            assert_eq!(samples[0], (7, 1.0));
        }
        for coordinate in [
            f32::MIN,
            f32::MAX,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
        ] {
            let mut position = [0.0; 3];
            position[axis] = coordinate;
            assert_eq!(
                sky_biomes(position, |_| panic!("unavailable cell")),
                [(0, 0.0); SKY_BIOME_SLOTS]
            );
        }
    }
}

#[test]
fn sky_biomes_weigh_the_quarts_around_the_camera_like_java() {
    // One biome everywhere: all weight on it.
    let uniform = sky_biomes([8.5, 74.0, 8.5], |_| Some(7));
    assert_eq!(uniform[0], (7, 1.0));
    assert!(uniform[1..].iter().all(|(_, w)| *w == 0.0));
    // A border at x = 8: the kernel spans quarts -1..=4 along x with weights
    // [0.375, 2.125, 4.75, 5.25, 2.875, 0.625] at the camera's x of 8.5, and the
    // quarts from x = 8 on hold 8.75 of their 16.
    let split = sky_biomes([8.5, 74.0, 8.5], |[x, ..]| Some(u32::from(x >= 8)));
    assert_eq!(split[0].0, 1);
    assert!((split[0].1 - 8.75 / 16.0).abs() < 1e-5, "{split:?}");
    assert!((split[1].1 - 7.25 / 16.0).abs() < 1e-5, "{split:?}");
    // Unstreamed biomes drop out; nothing streamed leaves every slot empty.
    assert!(
        sky_biomes([0.0; 3], |_| None)
            .iter()
            .all(|(_, w)| *w == 0.0)
    );
}
#[test]
fn water_filled_inventory_conforms_to_the_pinned_java_mapping() {
    use assets::facts::java_mapping::JavaBlockMapping;
    use std::collections::BTreeSet;
    let mapping = JavaBlockMapping::pinned().expect("the pinned Java mapping validates");
    // A new mapping source requires reviewing this inventory's Java fluid-state policy.
    assert_eq!(
        mapping.payload().source_manifest_sha256,
        [
            0x7f, 0x7d, 0xa1, 0xd0, 0xfa, 0xa1, 0x4a, 0xc3, 0x3b, 0xc7, 0xb0, 0x02, 0xc2, 0xec,
            0xfc, 0x89, 0xd9, 0x16, 0x4a, 0x4d, 0x8a, 0xc7, 0xad, 0x6d, 0xaf, 0xba, 0x6d, 0x00,
            0x9a, 0x37, 0x92, 0x86
        ],
        "review the water-filled inventory for the new pinned Java mapping"
    );
    let records = assets::read_registry_for_protocol(
        assets::pinned_block_registry_bytes(),
        assets::active_content_registry_protocol(),
    )
    .unwrap();
    let java_names = [
        "minecraft:seagrass",
        "minecraft:tall_seagrass",
        "minecraft:kelp",
        "minecraft:kelp_plant",
        "minecraft:bubble_column",
    ];
    let expected: BTreeSet<_> = records
        .iter()
        .filter_map(|record| {
            let java = mapping.java_block_state(record.sequential_id)?;
            if !java_names.contains(&java.name()) {
                return None;
            }
            Some(record.name.as_ref())
        })
        .collect();
    assert_eq!(
        JAVA_WATER_FILLED.into_iter().collect::<BTreeSet<_>>(),
        expected,
        "water-filled inventory for Java {}",
        assets::facts::java_mapping::java_edition()
    );
}
