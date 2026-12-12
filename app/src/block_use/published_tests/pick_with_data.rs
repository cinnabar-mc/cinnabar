//! Holding Ctrl while picking asks the server for the target's data.
use super::*;

/// Prepares a creative player whose crosshair meets the block, or the actor in front of it.
fn pick_fixture(actor: bool) -> (World, client_session::CapturedPackets) {
    let (mut world, captured) = fixture();
    actor_use_tests::spawn(&mut world, if actor { 7.5 } else { 5.5 });
    world
        .resource_mut::<client_state::PlayerRuntime>()
        .facts
        .publish_player_game_mode(PlayerGameMode::Creative);
    attack_progress_tests::buttons(&mut world, vec![]);
    world.init_resource::<client_state::GameplayScreenControls>();
    (world, captured)
}

/// Builds the request for whichever target the fixture's crosshair meets.
fn pick_request(actor: bool, with_data: bool) -> protocol::Packet {
    if actor {
        protocol::actor_pick_request_packet(99, with_data)
    } else {
        protocol::block_pick_request_packet([4, 2, 6], with_data)
    }
}

#[test]
fn middle_click_requests_data_only_with_ctrl() {
    for actor in [false, true] {
        for with_data in [false, true] {
            let (mut world, mut captured) = pick_fixture(actor);
            {
                let mut controls = world.resource_mut::<client_state::GameplayScreenControls>();
                controls.pick_block_pressed = true;
                controls.pick_block_with_data = with_data;
            }
            world
                .run_system_cached(crate::pick_block::produce_pick_block)
                .unwrap();
            assert_eq!(
                captured.drain(),
                [pick_request(actor, with_data)],
                "actor={actor}, with_data={with_data}"
            );
        }
    }
}

#[test]
fn browser_canvas_ctrl_pick_requests_data() {
    use crate::browser_input::{BrowserOptions, CanvasCapture, InputSource, sample_input};
    use semantic_input::{ButtonEdges, DeviceFrame, KeyboardMouseFrame, ModifierChord};

    for actor in [false, true] {
        let (mut world, mut captured) = pick_fixture(actor);
        world.init_resource::<crate::semantic_controls::PendingDeviceFrame>();
        world.insert_resource(BrowserOptions::default());
        world.init_resource::<CanvasCapture>();
        world.insert_non_send(InputSource(Box::new(|| DeviceFrame {
            keyboard_mouse: Some(KeyboardMouseFrame {
                mouse_buttons: vec![3],
                mouse_edges: ButtonEdges {
                    pressed: vec![3],
                    ..Default::default()
                },
                modifiers: ModifierChord {
                    control: true,
                    ..Default::default()
                },
                ..Default::default()
            }),
            ..Default::default()
        })));
        world.run_system_cached(sample_input).unwrap();
        world
            .run_system_cached(crate::pick_block::produce_pick_block)
            .unwrap();
        assert_eq!(
            captured.drain(),
            [pick_request(actor, true)],
            "actor={actor}"
        );
    }
}
