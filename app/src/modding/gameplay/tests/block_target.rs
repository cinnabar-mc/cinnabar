use super::*;
use world::{NbtCompound, NbtValue};

#[test]
fn block_target_reads_selectable_cell_overlays() {
    let (mut world, _captured) = crate::block_use::published_tests::fixture();
    let state = |name: &str| {
        let mut state = NbtCompound::default();
        state.insert("name", NbtValue::String(name.into()));
        state.insert("states", NbtValue::Compound(NbtCompound::default()));
        NbtValue::Compound(state)
    };
    let mut overlay = NbtCompound::default();
    overlay.insert("slot", NbtValue::Byte(3));
    overlay.insert("face", NbtValue::Byte(2));
    overlay.insert("block", state("minecraft:stone"));
    let mut root = NbtCompound::default();
    root.insert("id", NbtValue::String("CinnabarOverlays".into()));
    root.insert("host", state("minecraft:air"));
    root.insert(
        "overlays",
        NbtValue::List(vec![NbtValue::Compound(overlay)]),
    );
    {
        let mut client = world.resource_mut::<ClientWorld>();
        let stream = client.stream_mut().unwrap();
        let sequence = stream.committed_sequence();
        stream
            .submit(
                sequence + 1,
                WorldEvent::BlockUpdates(vec![protocol::BlockUpdateEvent {
                    dimension: 0,
                    position: [4, 2, 6],
                    layer: 0,
                    network_id: stream.air_block_id(),
                }]),
            )
            .unwrap();
        stream
            .submit(
                sequence + 2,
                WorldEvent::BlockEntityUpdate(protocol::BlockEntityUpdateEvent {
                    dimension: 0,
                    position: [4, 2, 6],
                    nbt: root.encode_root().unwrap(),
                }),
            )
            .unwrap();
        test_time::eventually("target overlay commit", || {
            stream.poll([4.5, 2.5, 8.5], 0);
            stream.committed_sequence() >= sequence + 2
        });
    }
    let mut clock = client_presentation::environment::WorldClock::default();
    let mut weather = client_presentation::environment::WeatherState::default();
    client_presentation::environment::bind_session_generation(&mut clock, &mut weather, 7);
    world.insert_resource(clock);
    let point = world
        .run_system_cached(|context: GameplayContext| context.block_target())
        .unwrap();
    assert_eq!(
        point,
        Some(GameplayVector3 {
            x: 4.5,
            y: 2.5,
            z: 6.5
        })
    );
}

#[test]
fn current_actor_ray_shares_block_centers_only_for_matching_reach() {
    use client_shell::ui_resources::UiRuntimeResource;
    let (mut world, _captured) = crate::block_use::published_tests::fixture();
    let mut clock = client_presentation::environment::WorldClock::default();
    let mut weather = client_presentation::environment::WeatherState::default();
    client_presentation::environment::bind_session_generation(&mut clock, &mut weather, 7);
    world.insert_resource(clock);
    world.init_resource::<client_presentation::aim_assist::AimAssistFrame>();
    world
        .run_system_cached(|context: GameplayContext, ui: Res<UiRuntimeResource>| {
            let fresh = context.block_target().unwrap();
            let mut pick = BlockPick::Fresh;
            assert_eq!(current_target(&context, &ui, None, &mut pick), Some(None));
            assert!(matches!(pick, BlockPick::Shared(Some([4, 2, 6]))));
            assert_eq!(
                context
                    .facts(true, Some(pick), None, None, None)
                    .block_target,
                Some(fresh)
            );
            assert_eq!(
                context.facts(true, None, None, None, None).block_target,
                None
            );
            let changed = crate::interaction_override::ModInteraction {
                attack_reach: Some(1.),
                ..Default::default()
            };
            let mut pick = BlockPick::Fresh;
            assert_eq!(
                current_target(&context, &ui, Some(&changed), &mut pick),
                Some(None)
            );
            assert!(matches!(pick, BlockPick::Fresh));
            assert_eq!(
                context
                    .facts(true, Some(pick), None, None, None)
                    .block_target,
                Some(fresh)
            );
        })
        .unwrap();
}
