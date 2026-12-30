use {
    super::*,
    client_presentation::local_player::InteractionOriginSnapshot,
    gameplay::block_use::LocalUse,
    gameplay::interaction_authority::FrozenBlockObservation,
    gameplay::mining::{protocol_input_mode, survival_reach},
};

/// Builds a one-block-high ledge whose forward ray misses while its downward ray hits.
fn ledge_fixture(pitch: f32) -> (World, client_session::CapturedPackets) {
    let start = [4.5, 2.620_01, 6.1];
    let rotation = Quat::from_rotation_x(pitch);
    let (mut world, captured) = floor_fixture(start, rotation);
    let air = assets::read_registry_for_protocol(
        assets::pinned_block_registry_bytes(),
        assets::active_content_registry_protocol(),
    )
    .unwrap()
    .iter()
    .find(|record| record.name.as_ref() == "minecraft:air")
    .unwrap()
    .sequential_id;
    {
        let mut client = world.resource_mut::<session_world::ClientWorld>();
        let stream = client.stream_mut().unwrap();
        stream
            .submit(
                4,
                protocol::WorldEvent::BlockUpdates(vec![protocol::BlockUpdateEvent {
                    dimension: 0,
                    position: [4, 2, 6],
                    layer: 0,
                    network_id: air,
                }]),
            )
            .unwrap();
        test_time::eventually("ledge fixture decode", || {
            stream.poll(start, 0);
            stream.committed_sequence() >= 4
        });
    }
    let origin = frame_origin(&world, Vec3::from_array(start), rotation);
    world.resource_mut::<BlockUseRuntime>().clear_picks();
    retain_pick(&mut world, &origin);
    world.insert_resource(origin);
    (world, captured)
}

#[test]
fn looking_past_a_ledge_places_on_the_forward_face_of_support() {
    let (mut world, mut captured) = ledge_fixture(-0.9601);
    world.run_system_cached(produce_block_use).unwrap();
    let transaction = captured
        .drain()
        .iter()
        .find_map(super::item_use)
        .expect("forward placement transaction");
    assert_eq!(transaction.position, [4, 0, 6]);
    assert_eq!(transaction.face, 2);
    assert_eq!(transaction.click_position[0], 0.5);
    assert_eq!(transaction.click_position[1], 1.0);
    assert!((transaction.click_position[2] - 0.1).abs() < 1.0e-5);
    let client = world.resource::<session_world::ClientWorld>();
    let stream = client.stream().unwrap();
    let palette = sim::PaletteWorld::new(
        stream.collision_store(),
        world
            .resource::<PhysicsCollisionRegistries>()
            .registry(stream.network_id_mode()),
        stream.current_dimension(),
        Default::default(),
    );
    assert_eq!(
        palette.primary_runtime_id([4, 0, 5]).unwrap(),
        transaction.target_block_id
    );
}

#[test]
fn shallow_ledge_miss_does_not_place() {
    let (mut world, mut captured) = ledge_fixture(-0.7);
    world.run_system_cached(produce_block_use).unwrap();
    assert!(transaction_targets(&mut captured).is_empty());
}

#[test]
fn ledge_miss_outlines_the_supporting_block() {
    let (mut world, _) = ledge_fixture(-0.9601);
    world.init_resource::<client_state::RuntimeSettings>();
    let bounds = published_outline(&mut world).expect("ledge support outline");
    // The supporting block [4, 0, 6], outlined as a full unit box.
    assert_eq!(bounds, [[4.0, 0.0, 6.0], [5.0, 1.0, 7.0]]);
}

#[test]
fn spectator_ledge_miss_has_no_use_or_outline() {
    let (mut world, mut captured) = ledge_fixture(-0.9601);
    world
        .resource_mut::<client_state::PlayerRuntime>()
        .facts
        .publish_player_game_mode(PlayerGameMode::Spectator);
    world.init_resource::<client_state::RuntimeSettings>();
    assert!(published_outline(&mut world).is_none());
    world.run_system_cached(produce_block_use).unwrap();
    assert!(transaction_targets(&mut captured).is_empty());
}

#[test]
fn a_direct_floor_hit_wins_over_indirect_support() {
    let (mut world, mut captured) =
        floor_fixture([4.5, 2.620_01, 8.32], Quat::from_rotation_x(-0.9601));
    world.run_system_cached(produce_block_use).unwrap();
    assert_eq!(transaction_targets(&mut captured), [[4, 0, 7]]);
}

#[test]
fn a_picked_actor_prevents_indirect_support_use_and_outline() {
    let (mut world, mut captured) = ledge_fixture(-0.9601);
    actor_use_tests::spawn(&mut world, 5.4);
    let origin = frame_origin(
        &world,
        Vec3::new(4.5, 2.620_01, 6.1),
        Quat::from_rotation_x(-0.9601),
    );
    retain_pick(&mut world, &origin);
    world.insert_resource(origin);
    world.init_resource::<client_state::RuntimeSettings>();
    assert!(published_outline(&mut world).is_none());
    world.run_system_cached(produce_block_use).unwrap();
    assert!(transaction_targets(&mut captured).is_empty());
    assert!(world.resource::<BlockUseRuntime>().press_consumed());
}

#[test]
fn sneaking_and_airborne_states_can_use_nearby_ledge_support() {
    for sneaking in [false, true] {
        let (mut world, mut captured) = ledge_fixture(-0.9601);
        let mut sample = gameplay::test_support::survival_mining::completed(101);
        sample.position = [4.5, 2.72, 6.1];
        sample.sneaking = sneaking;
        sample.grounded_before_tick = false;
        sample.grounded_after_tick = false;
        world
            .resource_mut::<MovementTicker>()
            .enqueue_completed_physics(sample)
            .unwrap();
        world.run_system_cached(produce_block_use).unwrap();
        assert_eq!(transaction_targets(&mut captured), [[4, 0, 6]]);
    }
}

/// Resolves the production target for one action without changing terrain or hold history.
fn observed_target(world: &mut World, trigger: ItemUseTrigger) -> Option<FrozenBlockObservation> {
    let mut system = bevy::ecs::system::SystemState::<(
        BlockUseContext,
        Res<client_state::PlayerRuntime>,
        Res<BlockUseRuntime>,
        Res<MovementTicker>,
    )>::new(world);
    let (context, player, runtime, movement) = system.get_mut(world).unwrap();
    let input = context.input.snapshot()?;
    let authority = movement.position_authority_identity();
    observe_use_target(
        &player,
        &context,
        &context.origin,
        protocol_input_mode(input.input_mode),
        true,
        (input.authority_generation, input.frame_sequence),
        authority.1,
        &runtime,
        runtime.pick(&movement),
        trigger,
        &movement.build_action_state()?,
    )
    .and_then(|targets| targets.primary)
}

#[test]
fn indirect_support_refresh_reclips_the_downward_segment_as_a_direct_hit() {
    let (mut world, _) = ledge_fixture(-0.9601);
    assert!(observed_target(&mut world, ItemUseTrigger::PlayerInput).is_some());
    world.resource_mut::<BlockUseRuntime>().intention.record(
        false,
        [4, 0, 5],
        LocalUse::Place,
        true,
        false,
        [4.5, 1.0, 6.1],
    );
    let refreshed = observed_target(&mut world, ItemUseTrigger::SimulationTick).unwrap();
    assert_eq!(refreshed.target.position, [4, 0, 6]);
    assert_eq!(refreshed.target.face, 1);
}

#[test]
fn a_locked_line_uses_the_indirect_intercept_instead_of_the_forward_miss_segment() {
    let (mut world, _) = ledge_fixture(-0.9601);
    {
        let mut runtime = world.resource_mut::<BlockUseRuntime>();
        for (repeated, destination) in [(false, [4, 0, 6]), (true, [4, 0, 5])] {
            runtime.intention.record(
                repeated,
                destination,
                LocalUse::Place,
                true,
                false,
                [4.5, 1.0, 6.1],
            );
        }
    }
    let ray = world
        .resource::<InteractionOriginSnapshot>()
        .outbound_ray()
        .unwrap();
    let endpoint = ray.origin() + ray.direction() * survival_reach(PlayerInputMode::Mouse) as f32;
    assert!(
        world
            .resource::<BlockUseRuntime>()
            .intention
            .target(
                None,
                ray.origin().to_array(),
                endpoint.to_array(),
                [0.0; 3],
                false,
            )
            .is_some(),
        "the forward miss segment reaches the next line cell"
    );
    assert!(
        observed_target(&mut world, ItemUseTrigger::SimulationTick).is_none(),
        "the downward support intercept does not reach that cell"
    );
}

/// Corners of the outline the production selection system publishes, if any.
fn published_outline(world: &mut World) -> Option<[[f32; 3]; 2]> {
    world.init_resource::<render_scene::BlockSelectionFrameResource>();
    world.init_resource::<crate::block_selection::CrosshairActor>();
    world
        .run_system_cached(crate::block_selection::publish)
        .unwrap();
    let frame = world.resource::<render_scene::BlockSelectionFrameResource>();
    let mut points = frame
        .outline
        .iter()
        .map(|vertex| Vec3::from_array(vertex.position));
    let first = points.next()?;
    let (min, max) = points.fold((first, first), |(min, max), point| {
        (min.min(point), max.max(point))
    });
    Some([min.to_array(), max.to_array()])
}

/// An interactive block reached through the downward ledge pick takes the use from the held item,
/// as vanilla's block branch treats an indirect hit like any block hit.
#[test]
fn an_indirect_interactive_block_takes_the_use_from_the_item() {
    let pitch = -0.9601;
    let (mut world, _captured) = ledge_fixture(pitch);
    let table = assets::read_registry_for_protocol(
        assets::pinned_block_registry_bytes(),
        assets::active_content_registry_protocol(),
    )
    .unwrap()
    .iter()
    .find(|record| record.name.as_ref() == "minecraft:crafting_table")
    .unwrap()
    .sequential_id;
    {
        let mut client = world.resource_mut::<session_world::ClientWorld>();
        let stream = client.stream_mut().unwrap();
        stream
            .submit(
                5,
                protocol::WorldEvent::BlockUpdates(vec![protocol::BlockUpdateEvent {
                    dimension: 0,
                    position: [4, 0, 6],
                    layer: 0,
                    network_id: table,
                }]),
            )
            .unwrap();
        test_time::eventually("crafting table decode", || {
            stream.poll([4.5, 2.620_01, 6.1], 0);
            stream.committed_sequence() >= 5
        });
    }
    let origin = frame_origin(
        &world,
        Vec3::from_array([4.5, 2.620_01, 6.1]),
        Quat::from_rotation_x(pitch),
    );
    world.resource_mut::<BlockUseRuntime>().clear_picks();
    retain_pick(&mut world, &origin);
    let pick = world
        .resource::<BlockUseRuntime>()
        .pick(world.resource::<MovementTicker>())
        .and_then(|pick| pick.hits.ordinary);
    assert!(
        matches!(
            pick,
            Some(gameplay::block_use::PickResult::Block(block))
                if block.indirect && block.position == [4, 0, 6]
        ),
        "the ledge pick reaches the table indirectly: {pick:?}"
    );
    let takes = world
        .run_system_cached(
            |target: crate::block_use::UsePressTarget, movement: Res<MovementTicker>| {
                target.block_takes_press(&movement)
            },
        )
        .unwrap();
    assert!(
        takes,
        "the indirect crafting table left the use to the item"
    );
}
