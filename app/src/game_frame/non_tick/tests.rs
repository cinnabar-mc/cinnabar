use super::*;
use bevy::input::{
    keyboard::{KeyboardFocusLost, KeyboardInput},
    mouse::{MouseMotion, MouseWheel},
    touch::Touches,
};
use render_scene::{BlockEntityFrameResource, ParticleGpuFrame};
use semantic_input::{
    Action, ActionPhase, ActionSnapshot, InputMode,
    finalized::FinalizedInput,
    identity::{InputAuthorityGeneration, InputSequence},
};

#[derive(Resource, Default)]
struct Runs(usize);

/// A finalized desktop frame with look motion and no buttons.
fn looking() -> SemanticInputSnapshot {
    SemanticInputSnapshot(FinalizedInput::from_finalized(ActionSnapshot {
        ordered: None,
        admitted_desktop: Vec::new(),
        frame_sequence: InputSequence::new(1),
        authority_generation: InputAuthorityGeneration::INITIAL,
        movement: [0.0; 2],
        raw_movement: [0.0; 2],
        analogue_movement: [0.0; 2],
        movement_buttons: Default::default(),
        touch_steering: false,
        look_delta: [1.0, 0.0],
        input_mode: InputMode::KeyboardMouse,
        phases: [ActionPhase::default(); Action::COUNT],
        release_reasons: [None; Action::COUNT],
        authority_released: false,
    }))
}

/// Runs the real admission condition without the platform input plugin clearing test edges.
pub(crate) fn gameplay() -> App {
    let mut app = App::new();
    super::super::configure_client_frame_schedule(&mut app);
    configure(&mut app);
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([8.5; 3], 0, true);
    let stream = chunk_pipeline::WorldStream::new(protocol::WorldBootstrap {
        local_player_runtime_id: 1,
        local_player_unique_id: 1,
        dimension: 0,
        player_position: [8.5; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    app.insert_resource(ClientWorld::with_stream(stream))
        .insert_resource(physics)
        .init_resource::<WorldStreamFramePoll>()
        .init_resource::<Time<Real>>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<Touches>()
        .add_message::<KeyboardInput>()
        .add_message::<KeyboardFocusLost>()
        .add_message::<MouseWheel>()
        .add_message::<WindowEvent>()
        .insert_resource(looking())
        .init_resource::<Runs>()
        .add_systems(
            Update,
            (|mut runs: ResMut<Runs>| runs.0 += 1)
                .in_set(OnActivity)
                .in_set(ClientFrameSet::ActorPreparation),
        );
    app
}

/// Advances one rendered frame without sleeping or changing the simulation owner's clock.
pub(crate) fn step(app: &mut App, millis: u64) -> usize {
    app.world_mut()
        .resource_mut::<Time<Real>>()
        .advance_by(Duration::from_millis(millis));
    app.update();
    app.world().resource::<Runs>().0
}

#[test]
fn mouse_look_skips_idle_readers_but_discrete_events_and_ticks_wake_them() {
    let mut app = gameplay();
    assert_eq!(step(&mut app, 1), 1);
    app.world_mut()
        .write_message(WindowEvent::MouseMotion(MouseMotion { delta: Vec2::X }));
    assert_eq!(step(&mut app, 1), 1);
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::KeyW);
    assert_eq!(step(&mut app, 1), 2);
    {
        let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        keys.clear();
        keys.release(KeyCode::KeyW);
    }
    assert_eq!(step(&mut app, 1), 3);
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .clear();
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);
    assert_eq!(step(&mut app, 1), 4);
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .reset_all();
    assert_eq!(step(&mut app, 1), 4);
    app.world_mut().resource_mut::<NonTickFrameGate>().received = true;
    assert_eq!(step(&mut app, 1), 5);
    app.world_mut().resource_mut::<ScreenFocus>().menu_visible = true;
    assert_eq!(step(&mut app, 1), 6);
    app.world_mut().resource_mut::<ScreenFocus>().menu_visible = false;
    assert_eq!(step(&mut app, 1), 7);
    assert_eq!(step(&mut app, 1), 7);
    assert_eq!(step(&mut app, 50), 8);
}

#[test]
fn independent_actor_ticks_and_local_predictions_cancel_reuse() {
    let mut app = gameplay();
    step(&mut app, 1);
    step(&mut app, 1);
    app.world_mut()
        .resource_scope(|world, mut gate: Mut<NonTickFrameGate>| {
            assert!(gate.reuse());
            gate.observe_motion(world.resource(), 1);
            assert!(!gate.reuse());
            assert!(!gate.idle);
        });
    step(&mut app, 1);
    app.world_mut()
        .resource_scope(|world, mut gate: Mut<NonTickFrameGate>| {
            assert!(gate.reuse());
            gate.revision.as_mut().unwrap().blocks += 1;
            gate.observe_motion(world.resource(), 0);
            assert!(!gate.reuse());
        });
}

#[test]
fn display_slots_keep_phase_across_mutations_and_obey_the_floor() {
    let mut gate = NonTickFrameGate::default();
    let mut revision = Revision {
        session: 1,
        dimension: 0,
        sequence: 1,
        blocks: 0,
        actors: 0,
    };
    for (ms, hz, edit, reuse) in [
        (0, 60, false, false),
        (1, 60, false, true),
        (7, 60, true, false),
        (8, 60, false, true),
        (9, 60, false, false),
        (10, 240, false, false),
        (11, 240, false, true),
        (13, 240, false, false),
    ] {
        revision.blocks += u64::from(edit);
        gate.begin(
            Duration::from_millis(ms),
            render_model::FrameRate::from_hz(hz),
            Some(revision),
            ScreenFocus::default(),
            false,
        );
        assert_eq!(gate.reuse(), reuse, "{ms} ms");
    }
}

/// Each clock consumes its own skipped time, including an early wake for a local cue.
#[test]
fn skipped_time_is_consumed_once_and_output_stays_unmarked() {
    #[derive(Resource, Default)]
    struct Seen(Vec<(Option<Duration>, Option<Duration>, bool, bool)>);
    let mut app = gameplay();
    app.init_resource::<ParticleGpuFrame>()
        .init_resource::<BlockEntityFrameResource>()
        .init_resource::<Seen>()
        .add_systems(
            Update,
            (|mut particle: VisualClock,
              mut block: VisualClock,
              time: Res<Time<Real>>,
              mut particles: ResMut<ParticleGpuFrame>,
              mut blocks: ResMut<BlockEntityFrameResource>,
              mut seen: ResMut<Seen>| {
                let a = particle.advance(time.delta(), seen.0.len() == 2);
                let b = block.advance(time.delta(), false);
                if a.is_some() {
                    particles.set_changed();
                }
                if b.is_some() {
                    blocks.set_changed();
                }
                seen.0
                    .push((a, b, particles.is_changed(), blocks.is_changed()));
            })
            .in_set(ClientFrameSet::ActorPublication),
        );
    for ms in [1, 1, 1, 6] {
        step(&mut app, ms);
    }
    let ms = |n| Some(Duration::from_millis(n));
    assert_eq!(
        app.world().resource::<Seen>().0,
        [
            (ms(1), ms(1), true, true),
            (None, None, false, false),
            (ms(2), None, true, false),
            (ms(6), ms(8), true, true)
        ]
    );
}
