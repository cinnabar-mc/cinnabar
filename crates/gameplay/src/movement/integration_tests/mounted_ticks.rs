/// On a mount the server moves, every tick reports the seat its mount reached by then. The
/// boarding tick still reports the velocity the player boarded with, and later ones none.
#[test]
fn a_rider_reports_each_ticks_seat_without_velocity() {
    let mut rider = Rider::new();
    rider.advance(speed_frame(Default::default()));
    let boarding = rider.physics.state().unwrap().velocity;
    let mut frame = speed_frame(Default::default());
    frame.delta = Duration::from_millis(100);
    frame.facts.ride = Some(super::RideKind::Other);
    frame.facts.ride_seat = Some([2.0, 3.0, 4.0]);
    frame.facts.ride_seats = Some(std::array::from_fn(|tick| [2.0 + tick as f32, 3.0, 4.0]));
    rider.advance(frame);
    let sent = rider.ticker.pending_snapshots();
    let [.., first, second] = sent.as_slice() else {
        panic!("two ticks ran");
    };
    assert_eq!([first.position[0], second.position[0]], [2.0, 3.0]);
    assert_eq!(
        first.delta,
        [boarding.x, boarding.y, boarding.z].map(|axis| axis as f32)
    );
    assert_ne!(first.delta, [0.0; 3]);
    assert_eq!(second.delta, [0.0; 3]);
}

/// A rewind due between the ticks of a slow frame splits it, and the second tick still reports
/// its own seat.
#[test]
fn a_split_frame_reports_each_ticks_seat() {
    let mut rider = Rider::new();
    rider.advance(speed_frame(Default::default()));
    let newest = rider.physics.state().unwrap().tick;
    rider.physics.queue_server_motion([0.0; 3], newest);
    assert!(rider.physics.next_tick_rewinds());
    let mut frame = speed_frame(Default::default());
    frame.delta = Duration::from_millis(100);
    frame.facts.ride = Some(super::RideKind::Other);
    frame.facts.ride_seat = Some([2.0, 3.0, 4.0]);
    frame.facts.ride_seats = Some(std::array::from_fn(|tick| [2.0 + tick as f32, 3.0, 4.0]));
    rider.advance(frame);
    let sent = rider.ticker.pending_snapshots();
    let [.., first, second] = sent.as_slice() else {
        panic!("two ticks ran");
    };
    assert_eq!([first.position[0], second.position[0]], [2.0, 3.0]);
}

/// `frame` on a mount the server moves, seated above the block floor.
fn mounted(mut frame: super::PhysicsFrameInput) -> super::PhysicsFrameInput {
    let mount = boat_frame(false).facts;
    frame.facts = super::local_facts::LocalMovementFacts {
        ride: Some(super::RideKind::Horse),
        ..mount
    };
    frame
}

/// The tick the rider jumps in is its last on a mount that does not spend the jump. The rest of
/// its frame waits until the player got off and then moves it from the exit position. While the
/// server locks dismounting, the jump ends nothing. A rewind that splits the frame changes neither.
/// Other actors follow only the fraction of a tick left over, never the ticks that wait.
#[test]
fn a_jump_ends_the_ride_with_its_tick() {
    let lock = protocol::ClientInputLock::Dismount as u32;
    let accrued = simulation_clock::TICK_DURATION / 2;
    let mut shared = Vec::new();
    for (jump_leaves, locks, split) in [
        (true, 0, false),
        (true, 0, true),
        (true, lock, false),
        (true, lock, true),
        (false, 0, false),
    ] {
        let leaves = jump_leaves && locks == 0;
        let ticks = if leaves { 1 } else { 2 };
        let mut rider = Rider::new();
        rider.advance(mounted(speed_frame(Default::default())));
        rider.flush_movement();
        let mut between = mounted(speed_frame(Default::default()));
        between.delta = accrued;
        rider.advance(between);
        let mut jump = mounted(speed_frame(Default::default()));
        jump.delta = Duration::from_millis(100);
        jump.jump = semantic_input::ActionPhase {
            pressed: true,
            held: true,
            released: false,
        };
        jump.facts.jump_leaves_mount = jump_leaves;
        jump.facts.input_locks = protocol::ClientInputLocks::from_bits(locks);
        let first = rider.physics.state().unwrap().tick;
        if split {
            rider.physics.queue_server_motion([0.0; 3], first);
            assert!(rider.physics.next_tick_rewinds());
        }
        rider.advance(jump.clone());
        assert_eq!(rider.physics.state().unwrap().tick - first, ticks);
        let (ran, remainder) = rider.effects.simulation_step().unwrap();
        assert_eq!(u64::from(ran), ticks);
        shared.push(remainder);
        assert_eq!(rider.physics.mode(), sim::MovementMode::Riding);
        assert!(rider.sent.is_empty(), "the jumping tick still rides");
        rider.flush_movement();
        jump.jump.pressed = false;
        jump.delta = Duration::from_millis(50);
        rider.advance(jump);
        assert_eq!(rider.left_on_client, leaves);
        assert_eq!(rider.sent.len(), usize::from(leaves));
        let state = rider.physics.state().unwrap();
        if leaves {
            assert_eq!(state.tick - first, 3, "the held tick was not lost");
            assert_ne!(rider.physics.mode(), sim::MovementMode::Riding);
            assert!(state.velocity.y > 0.0, "the held jump takes off at once");
        }
    }
    let rounding = Duration::from_micros(1);
    assert!(
        shared
            .iter()
            .all(|remainder| remainder.abs_diff(accrued) < rounding),
        "{shared:?}"
    );
}

/// A camel's driver sprints from the control, whatever its hunger; any other rider's sprint
/// stops as it boards.
#[test]
fn a_rider_sprints_only_where_its_mount_allows() {
    let sent = |rider: &Rider, flag: PlayerInputFlags| {
        let flags = rider.ticker.pending_snapshots().last().unwrap().flags;
        flags.bits() & flag.bits() != 0
    };
    let sprint = |blocked: bool, held: bool| {
        let mut frame = mounted(speed_frame(Default::default()));
        frame.movement = [0.0, 1.0];
        frame.raw_movement = [0.0, 1.0];
        frame.sprint.held = held;
        frame.sprint.pressed = held;
        frame.facts.sprint_blocked = blocked;
        frame
    };
    for blocked in [false, true] {
        let mut rider = Rider::new();
        rider.advance(sprint(blocked, false));
        rider.advance(sprint(blocked, true));
        assert_eq!(rider.physics.mode(), sim::MovementMode::Riding);
        assert_eq!(sent(&rider, PlayerInputFlags::START_SPRINTING), !blocked);
        rider.advance(sprint(blocked, false));
        assert_eq!(
            rider.physics.latest_sneak_sprint(),
            Some((false, !blocked)),
            "a sprint goes on without its control"
        );
        let mut still = sprint(blocked, false);
        still.movement = [0.0; 2];
        still.raw_movement = [0.0; 2];
        rider.advance(still);
        assert_eq!(sent(&rider, PlayerInputFlags::STOP_SPRINTING), !blocked);
    }
}
