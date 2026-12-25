use super::*;

/// Corrects the newest tick partway to the next one, then runs `frames` of a held sprint-jump.
fn sent_after_correction(frames: &[u64], written: bool) -> (Vec<String>, sim::PlayerState) {
    let world = VersionedFloor(1);
    let (mut physics, mut ticker) = walked_physics(4);
    let mut locals = super::super::LocomotionState::default();
    let mut effects = super::super::LocalMovementEffectTimeline::default();
    let mut speed = super::super::LocalMovementSpeedAuthority::default();
    let mut sent = Vec::new();
    let mut run = |physics: &mut _, ticker: &mut MovementTicker, millis, pressed| {
        let mut frame = speed_frame(semantic_input::ActionPhase {
            pressed,
            held: true,
            released: false,
        });
        frame.jump = frame.sprint;
        frame.delta = Duration::from_millis(millis);
        let advanced = locals.advance(frame, physics, ticker, &mut effects, &mut speed, &world);
        assert!(advanced, "{:?}", ticker.pending_authority_fault());
        let mut admitted = Vec::new();
        flush_player_auth_inputs(ticker, 8, Some(evidence_context()), |identity, packet| {
            let sample = protocol::player_auth_input_trace_sample(&packet).unwrap();
            sent.push(format!("{sample:?}"));
            admitted.push(identity);
            Ok::<_, &str>(())
        })
        .unwrap();
        if written {
            for identity in admitted {
                assert!(ticker.acknowledge_physics_send(identity));
            }
        }
        let _ = ticker.take_tick_evidence();
        effects.recent_tick_count()
    };
    assert_eq!(run(&mut physics, &mut ticker, 20, false), 0);
    let outcome = super::super::reconcile_prediction_correction(
        &mut ticker,
        &mut physics,
        [3.0, 2.620_01, 6.0],
        104,
        true,
        [0.0; 3],
        &world,
    );
    assert_eq!(outcome.unwrap(), None);
    let ticks: usize = frames
        .iter()
        .enumerate()
        .map(|(index, millis)| run(&mut physics, &mut ticker, *millis, index == 0))
        .sum();
    assert_eq!(ticks, 2);

    (sent, physics.state().unwrap().clone())
}

#[test]
fn a_slow_frame_settles_a_held_correction_between_its_ticks() {
    let steady = sent_after_correction(&[30, 50, 20], true);
    assert_eq!(steady.0.len(), 6);
    assert_eq!(sent_after_correction(&[100], true), steady);
    // Inputs still on their way to the socket go out as sampled.
    for frames in [&[30, 50, 20][..], &[100]] {
        assert_eq!(sent_after_correction(frames, false), steady);
    }
}
