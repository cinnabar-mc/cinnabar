use super::*;

/// Pitch redraws the HUD only while it draws the hand, and stays current for when it next does.
#[test]
fn pitch_changes_the_hud_only_while_it_owns_the_viewmodel() {
    let mut presentation = UiPresentationRuntime::with_hud(
        ui_engine::test_support::fixture_font(),
        crate::test_support::fixture_hud(),
    )
    .unwrap();
    let player = player_state::PlayerState::new(1);
    let mut runtime = UiRuntime::new(1);
    let mut capture = |presentation: &mut UiPresentationRuntime, first_person| {
        capture_hud_frame(
            &player,
            &mut runtime,
            presentation,
            None,
            first_person,
            1_000,
            ItemIconFrames::default(),
        )
        .presentation_changed
    };
    for (first_person, hand_rig_active, redraws) in [
        (true, true, false),
        (false, false, false),
        (true, false, true),
    ] {
        presentation.hud_frame_mut().hand_rig_active = hand_rig_active;
        capture(&mut presentation, first_person);
        // Without a world the captured pitch is zero, so this makes the next capture change it.
        presentation.hud_frame_mut().viewmodel_pitch_degrees = 30.0;
        assert_eq!(
            capture(&mut presentation, first_person),
            redraws,
            "first_person={first_person}, hand_rig_active={hand_rig_active}"
        );
        assert_eq!(presentation.hud_frame().viewmodel_pitch_degrees, 0.0);
    }
}

/// An unchanged capture repeats; a runtime change, dial frames, animated item frames and the
/// first-person state each make the next capture run. Debug builds check every repeat against
/// a fresh capture.
#[test]
fn unchanged_hud_captures_repeat_and_each_input_runs_again() {
    let mut presentation = UiPresentationRuntime::with_hud(
        ui_engine::test_support::fixture_font(),
        crate::test_support::fixture_hud(),
    )
    .unwrap();
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = UiRuntime::new(1);
    let mut capture = |presentation: &mut UiPresentationRuntime,
                       player: &player_state::PlayerState,
                       unchanged: bool,
                       first_person: bool,
                       frames: ItemIconFrames| {
        capture_hud_frame_if_changed(
            player,
            &mut runtime,
            presentation,
            None,
            first_person,
            1_000,
            frames,
            unchanged,
        );
        presentation.hud.hud_captures
    };
    let frames = ItemIconFrames::default();
    let first = capture(&mut presentation, &player, false, true, frames);
    assert_eq!(
        capture(&mut presentation, &player, true, true, frames),
        first
    );
    assert_eq!(
        capture(&mut presentation, &player, true, true, frames),
        first
    );

    player.inventory.set_local_selected_slot(2);
    assert_eq!(
        capture(&mut presentation, &player, false, true, frames),
        first + 1,
        "a runtime change"
    );

    presentation.set_dial_frames(inventory::DialFrames {
        clock: Some(3),
        ..Default::default()
    });
    assert_eq!(
        capture(&mut presentation, &player, true, true, frames),
        first + 2,
        "dial frames"
    );
    let mut animated = frames;
    animated.0[0] = Some(1);
    assert_eq!(
        capture(&mut presentation, &player, true, true, animated),
        first + 3,
        "item frames"
    );
    assert_eq!(
        capture(&mut presentation, &player, true, false, animated),
        first + 4,
        "first person"
    );
    assert!(!presentation.hud_frame().first_person);
    assert_eq!(
        capture(&mut presentation, &player, true, false, animated),
        first + 4
    );
}

/// A world whose local actor follows `feed`, with no terrain or assets.
fn world(feed: &client_world::LocalPlayerFeed) -> chunk_pipeline::WorldStream {
    let mut world = chunk_pipeline::WorldStream::new(protocol::WorldBootstrap {
        local_player_unique_id: 1,
        local_player_runtime_id: 1,
        dimension: 0,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: 0,
        block_network_ids_are_hashes: false,
    });
    world.sync_local_player_pose(feed);
    world
}

/// Sets whether the server has the local player asleep.
fn sleep(world: &mut chunk_pipeline::WorldStream, sequence: u64, asleep: bool) {
    let flags = if asleep {
        protocol_ids::PlayerFlag::Sleeping.wire_value() as i8
    } else {
        0
    };
    world
        .submit(
            sequence,
            protocol::WorldEvent::Actor(protocol::ActorEvent::Metadata(
                protocol::ActorMetadataUpdateEvent {
                    dimension: 0,
                    runtime_id: 1,
                    metadata: Arc::from([protocol::ActorMetadata {
                        key: protocol_ids::ActorDataKey::PlayerFlags.wire_value(),
                        value: protocol::ActorMetadataValue::Byte(flags),
                    }]),
                    properties: Arc::from([]),
                    tick: sequence,
                },
            )),
        )
        .unwrap();
}

/// Turning and moving the local actor repeats the capture, whatever its presentation revision;
/// sleeping, and pitch while the HUD draws the hand, run it again. An undrawn hand's pitch and
/// the local profile stay current through repeats. Debug builds check every repeat.
#[test]
fn camera_motion_repeats_the_hud_capture_and_each_actor_fact_runs_it_again() {
    use crate::ui_runtime::presentation::local_player_identity::tests::{feed, skin};
    const FIRST: [u8; 4] = [31, 73, 113, 255];
    const SECOND: [u8; 4] = [97, 181, 229, 255];
    let look = |world: &mut chunk_pipeline::WorldStream, yaw: f32, pitch: f32, color: [u8; 4]| {
        let revision = |world: &chunk_pipeline::WorldStream| {
            world.authority().local_player_ui().presentation_revision()
        };
        let before = revision(world);
        world.sync_local_player_pose(&client_world::LocalPlayerFeed {
            position: [yaw, 64.0, 0.0],
            yaw,
            head_yaw: yaw,
            pitch,
            // Lands the pose at once rather than on the next actor tick.
            teleported: true,
            ..feed("Local", protocol::PlayerSkin::Standard(skin(color)))
        });
        assert_ne!(revision(world), before, "the actor revision moves");
    };
    let mut world = world(&feed("Local", protocol::PlayerSkin::Standard(skin(FIRST))));
    let mut presentation = UiPresentationRuntime::with_hud(
        ui_engine::test_support::fixture_font(),
        crate::test_support::fixture_hud(),
    )
    .unwrap();
    let player = player_state::PlayerState::new(1);
    let mut runtime = UiRuntime::new(1);
    let mut capture = |presentation: &mut UiPresentationRuntime,
                       world: &chunk_pipeline::WorldStream,
                       unchanged: bool| {
        let capture = capture_hud_frame_if_changed(
            &player,
            &mut runtime,
            presentation,
            Some(world.authority().inventory_ui()),
            true,
            1_000,
            ItemIconFrames::default(),
            unchanged,
        );
        (presentation.hud.hud_captures, capture.presentation_changed)
    };

    // The GPU hand rig owns the hand, as in ordinary first person play.
    presentation.hud_frame_mut().hand_rig_active = true;
    let (first, _) = capture(&mut presentation, &world, false);
    for step in 1..4 {
        let (yaw, pitch) = (step as f32 * 30.0, step as f32 * 10.0);
        look(&mut world, yaw, pitch, FIRST);
        assert_eq!(capture(&mut presentation, &world, true), (first, false));
        assert_eq!(presentation.hud_frame().viewmodel_pitch_degrees, pitch);
    }

    look(&mut world, 90.0, 30.0, SECOND);
    assert_eq!(
        capture(&mut presentation, &world, true),
        (first, true),
        "a repeat still observes the new skin"
    );

    sleep(&mut world, 1, true);
    assert_eq!(capture(&mut presentation, &world, true), (first + 1, true));
    assert_eq!(capture(&mut presentation, &world, true), (first + 1, false));
    sleep(&mut world, 2, false);
    assert_eq!(capture(&mut presentation, &world, true), (first + 2, true));

    // The HUD takes the hand over: the pitch it draws was kept current, and now runs captures.
    presentation.hud_frame_mut().hand_rig_active = false;
    assert_eq!(presentation.hud_frame().viewmodel_pitch_degrees, 30.0);
    assert_eq!(capture(&mut presentation, &world, true), (first + 3, false));
    look(&mut world, 180.0, 30.0, SECOND);
    assert_eq!(
        capture(&mut presentation, &world, true),
        (first + 3, false),
        "yaw tilts no hand"
    );
    look(&mut world, 180.0, -20.0, SECOND);
    assert_eq!(
        capture(&mut presentation, &world, true),
        (first + 4, true),
        "the drawn hand's pitch"
    );
    assert_eq!(presentation.hud_frame().viewmodel_pitch_degrees, -20.0);
}
