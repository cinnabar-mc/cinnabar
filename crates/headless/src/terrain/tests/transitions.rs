use super::*;
use client_session::CapturedPackets;
use protocol::{LoadingScreenPhase, Packet, RespawnEvent};

const LOCAL_ACTOR: u64 = 1;

/// Applies `event` as the next one in the session's stream.
fn receive(
    terrain: &mut Terrain,
    physics: &PhysicsCollisionRegistries,
    event: WorldEvent,
) -> Result<()> {
    terrain.motion.sequence += 1;
    terrain.apply(event, physics)
}

fn enter(dimension: i32) -> WorldEvent {
    WorldEvent::ChangeDimension(ChangeDimensionEvent {
        dimension,
        position: [8.5, 64., 8.5],
        loading_screen_id: Some(9),
        ..Default::default()
    })
}

fn load_air_around_spawn(terrain: &mut Terrain) -> Result<()> {
    for x in -1..=1 {
        for z in -1..=1 {
            load_air_column(terrain, x, z)?;
        }
    }
    Ok(())
}

/// The packets of `wanted` one tick sent, in order.
fn step_sending(
    terrain: &mut Terrain,
    physics: &PhysicsCollisionRegistries,
    net: &NetworkHandle<usize>,
    sent: &mut CapturedPackets,
    wanted: &[Packet],
) -> Result<Vec<Packet>> {
    terrain.step(physics, net)?;
    let mut packets = sent.drain();
    packets.retain(|packet| wanted.contains(packet));
    Ok(packets)
}

fn is_input(packet: &Packet) -> bool {
    format!("{:?}", packet.kind()) == "PlayerAuthInputPacket"
}

fn feet_height(terrain: &Terrain) -> f64 {
    terrain.motion.physics.state().unwrap().position.y
}

/// Terrain, requests and their timeouts from the old dimension must not reach the new one.
#[test]
fn a_dimension_change_drops_old_terrain_and_unanswered_requests() -> Result<()> {
    let mut terrain = fixture()?;
    let physics = registries()?;
    load_air_column(&mut terrain, 0, 0)?;
    let waiting = LevelChunkEvent { x: 1, ..column() };
    terrain.column(&waiting, &[])?;
    terrain.dispatch(|_| Ok(()))?;
    terrain.column(&LevelChunkEvent { x: 2, ..column() }, &[])?;
    assert_eq!((terrain.requests.len(), terrain.replies.len()), (1, 1));

    receive(&mut terrain, &physics, enter(1))?;
    assert_eq!(terrain.authority.current_dimension(), 1);
    assert!(terrain.requests.is_empty() && terrain.order.is_empty());
    let old = |x| SubChunkKey::new(0, x, 0, 0);
    receive(
        &mut terrain,
        &physics,
        WorldEvent::SubChunks(SubChunkBatchEvent {
            dimension: 0,
            entries: vec![SubChunkEntryEvent {
                position: [1, 0, 0],
                result: SubChunkResult::AllAir,
                diagnostics: None,
            }],
        }),
    )?;
    terrain.column(&waiting, &[])?;
    for x in 0..=2 {
        assert!(!terrain.authority.terrain().is_sub_chunk_loaded(old(x)));
    }
    assert_eq!(terrain.ignored["LevelChunk"], 1);
    terrain.elapsed += REPLY_TIMEOUT;
    terrain.dispatch(|_| panic!("a request for the old dimension"))?;

    receive(&mut terrain, &physics, enter(0))?;
    assert!(!terrain.authority.terrain().is_sub_chunk_loaded(old(0)));
    load_air_column(&mut terrain, 0, 0)?;
    assert!(terrain.authority.terrain().is_sub_chunk_loaded(old(0)));
    Ok(())
}

/// The player stays frozen until the server acknowledges and the destination has terrain.
#[test]
fn a_dimension_change_completes_its_handshake_before_movement_resumes() -> Result<()> {
    let mut terrain = fixture()?;
    let physics = registries()?;
    let (net, mut sent) = NetworkHandle::stub_capturing_packets();
    let screen = |phase| protocol::loading_screen_packet(phase, Some(9));
    let wanted = [
        screen(LoadingScreenPhase::Start),
        protocol::dimension_change_done_packet(LOCAL_ACTOR),
        screen(LoadingScreenPhase::End),
    ];
    load_air_around_spawn(&mut terrain)?;
    receive(&mut terrain, &physics, enter(1))?;
    let mut step =
        |terrain: &mut Terrain| step_sending(terrain, &physics, &net, &mut sent, &wanted);

    assert_eq!(step(&mut terrain)?, wanted[..1]);
    let start = feet_height(&terrain);
    assert!(step(&mut terrain)?.is_empty());
    receive(
        &mut terrain,
        &physics,
        WorldEvent::DimensionChangeAck {
            runtime_id: LOCAL_ACTOR,
        },
    )?;
    assert!(step(&mut terrain)?.is_empty(), "no destination terrain yet");
    load_air_around_spawn(&mut terrain)?;
    assert_eq!(step(&mut terrain)?, wanted[1..2]);
    assert!(terrain.lifecycle.transferring());
    assert_eq!(feet_height(&terrain), start);
    assert_eq!(step(&mut terrain)?, wanted[2..]);
    assert!(!terrain.lifecycle.transferring());
    for _ in 0..10 {
        step(&mut terrain)?;
    }
    assert!(feet_height(&terrain) < start, "gravity resumes");
    Ok(())
}

/// Death withholds input, asks to respawn once, and restarts movement at the spawn it is given.
#[test]
fn a_respawn_resets_movement_and_keeps_terrain() -> Result<()> {
    let mut terrain = fixture()?;
    let physics = registries()?;
    let (net, mut sent) = NetworkHandle::stub_capturing_packets();
    load_air_around_spawn(&mut terrain)?;
    receive(
        &mut terrain,
        &physics,
        WorldEvent::Ui(UiEvent::Hud(HudEvent::Health { health: 0 })),
    )?;
    assert!(terrain.lifecycle.input_held());
    let request = protocol::respawn_request_packet(LOCAL_ACTOR);
    for _ in 0..2 {
        terrain.step(&physics, &net)?;
    }
    let packets = sent.drain();
    assert_eq!(packets.iter().filter(|sent| **sent == request).count(), 1);
    assert!(!packets.iter().any(is_input));

    let spawn = [4.5, 70., 4.5];
    for state in [0, 1] {
        assert!(terrain.lifecycle.input_held());
        receive(
            &mut terrain,
            &physics,
            WorldEvent::Respawn(RespawnEvent {
                position: spawn,
                state,
                runtime_entity_id: 0,
            }),
        )?;
    }
    let position = terrain.motion.physics.network_position().unwrap();
    for (actual, expected) in position.into_iter().zip(spawn) {
        assert!((actual - expected).abs() < 1e-3, "{position:?}");
    }
    let state = terrain.motion.physics.state().unwrap();
    assert_eq!(state.velocity, sim::Vec3::ZERO);
    assert_eq!(terrain.authority.resolved_server_position().position, spawn);
    assert!(
        terrain
            .authority
            .terrain()
            .is_sub_chunk_loaded(SubChunkKey::new(0, 0, 0, 0))
    );

    // The first step after the respawn anchor discards its elapsed time and sends no input.
    for _ in 0..2 {
        terrain.step(&physics, &net)?;
    }
    let packets = sent.drain();
    let ready = protocol::respawn_ready_packet(LOCAL_ACTOR);
    let completion = packets.iter().position(|sent| *sent == ready);
    let input = packets.iter().position(is_input);
    assert!(completion.is_some() && input.is_some());
    assert!(
        completion < input,
        "the completion precedes the first input"
    );
    assert!(!terrain.lifecycle.input_held());
    Ok(())
}

/// A full queue must hold later events back until the respawn completion is accepted.
#[test]
fn a_refused_respawn_completion_stays_owed() -> Result<()> {
    let mut terrain = fixture()?;
    let physics = registries()?;
    let (full, _receiver) = NetworkHandle::with_command_capacity(1);
    full.send_dimension_packet(protocol::network_stack_latency_reply(1))?;
    receive(
        &mut terrain,
        &physics,
        WorldEvent::Respawn(RespawnEvent {
            position: [0.5, 70., 0.5],
            state: 1,
            runtime_entity_id: 0,
        }),
    )?;
    assert!(!terrain.lifecycle.complete_respawn(&full)?);
    assert!(terrain.lifecycle.input_held());
    let (open, mut sent) = NetworkHandle::<usize>::stub_capturing_packets();
    assert!(terrain.lifecycle.complete_respawn(&open)?);
    assert_eq!(sent.drain(), [protocol::respawn_ready_packet(LOCAL_ACTOR)]);
    assert!(!terrain.lifecycle.input_held());
    Ok(())
}

/// A block event of the old dimension says nothing about the block at its position in the new one.
#[test]
fn a_dimension_change_forgets_block_events() -> Result<()> {
    let mut terrain = fixture()?;
    let physics = registries()?;
    let position = [0; 3];
    terrain.apply(
        WorldEvent::BlockEvent(protocol::BlockEventEvent {
            dimension: 0,
            position,
            event_type: 1,
            event_value: 1,
        }),
        &physics,
    )?;
    assert!(terrain.authority.block_event_cue(position).is_some());
    terrain.apply(enter(1), &physics)?;
    assert!(terrain.authority.block_event_cue(position).is_none());
    Ok(())
}
