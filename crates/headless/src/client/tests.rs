use super::*;
use crate::core_process::tests::{LEAVING, asking, requests, stand_in};
use crate::interact::tests::Rig;
use crate::items::tests::holding;
use crate::messages::tests::text;
use crate::terrain;
use crate::waits::Waits;
use assets::NetworkIdMode;
use client_session::{NetworkControlEvent, NetworkHandle};
use developer_control::{protocol::Condition, server::Reply};
use protocol::TextKind;

/// A session in a loaded world that a remote server has just sent to `host`.
fn transferring_to(host: &str) -> Result<Session> {
    transferring(host, false)
}

/// [`transferring_to`], with the core's finding whether both servers are on this machine.
fn transferring(host: &str, loopback: bool) -> Result<Session> {
    let (network, controls) = NetworkHandle::stub_with_control_sender();
    controls
        .try_send(NetworkControlEvent::Transferred {
            target: SessionTransferTarget {
                host: host.to_owned(),
                port: 19134,
                loopback,
            },
            decode_error_count: 0,
        })
        .unwrap();
    Ok(Session::fixture(network, terrain::tests::fixture()?))
}

fn connect(address: &str) -> Command {
    Command::Connect {
        address: address.to_owned(),
        auth_cache: None,
    }
}

#[test]
fn reconnecting_keeps_the_core_and_drops_the_session() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut client = Client::new(root.path().to_owned(), stand_in);
    let mut cores = Vec::new();
    for address in ["127.0.0.1:19132", "127.0.0.1:19133"] {
        client.command(connect(address))?;
        assert_eq!(client.command(Command::State)?["session_active"], true);
        cores.push(client.core.id());
        client.command(Command::Disconnect)?;
        assert_eq!(client.command(Command::State)?["session_active"], false);
    }
    assert!(cores[0].is_some());
    assert_eq!(cores[0], cores[1]);
    assert_eq!(client.generation(), 2);
    Ok(())
}

/// Fixtures are named as the graphical client accepts them, but only on this machine.
#[test]
fn connect_accepts_any_spelling_of_this_machine_and_nothing_else() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut client = Client::new(root.path().to_owned(), stand_in);
    for address in ["192.0.2.1:19132", "fixture.example:19132", "0.0.0.0:19132"] {
        let error = client.command(connect(address)).unwrap_err();
        assert!(format!("{error:#}").contains("local fixtures only"));
        assert!(client.session().is_none());
        assert_eq!(client.core.id(), None);
    }
    client.command(connect("localhost:19133"))?;
    client.command(Command::Disconnect)?;
    client.command(connect("::1"))?;
    let default = format!("[::1]:{}", bridge::contract::DEFAULT_BEDROCK_PORT);
    assert_eq!(
        requests(client.core.core_mut()),
        ["127.0.0.1:19133", LEAVING, default.as_str()]
    );
    Ok(())
}

/// An unanswered trust question stalls the join, and a login redirect may ask about a server
/// elsewhere. Only the core reads or writes the trust file, so a missing or broken one is no error.
#[test]
fn unknown_servers_are_trusted_only_on_this_machine() -> Result<()> {
    let here: CoreCommand = |dir, files| asking("http://127.0.0.1:19132", dir, files);
    let elsewhere: CoreCommand = |dir, files| asking("http://192.0.2.1:19132", dir, files);
    for (core, answer) in [(here, "trusted true"), (elsewhere, "trusted false")] {
        for contents in [None, Some("{")] {
            let root = tempfile::tempdir()?;
            let trust = root.path().join("data").join(bridge::SERVER_TRUST_FILE);
            if let Some(contents) = contents {
                std::fs::create_dir_all(trust.parent().unwrap())?;
                std::fs::write(&trust, contents)?;
            }
            let mut client = Client::new(root.path().to_owned(), core);
            client.command(connect("127.0.0.1:19132"))?;
            test_time::eventually("the trust answer", || {
                client.advance();
                requests(client.core.core_mut()).len() > 1
            });
            assert_eq!(
                requests(client.core.core_mut()),
                ["127.0.0.1:19132", answer]
            );
            match client.command(Command::State) {
                Ok(state) => {
                    assert_eq!(answer, "trusted true");
                    assert_eq!(state["session_active"], true);
                }
                Err(error) => {
                    assert_eq!(answer, "trusted false");
                    let error = error.to_string();
                    assert!(error.contains("http://192.0.2.1:19132 is not trusted"));
                    assert!(client.session().is_none());
                }
            }
            assert_eq!(std::fs::read_to_string(&trust).ok().as_deref(), contents);
        }
    }
    Ok(())
}

/// A followed transfer keeps the process but nothing the old server sent, and skips the key check
/// only between two servers on this machine.
#[test]
fn a_server_transfer_starts_a_clean_session_on_the_same_core() -> Result<()> {
    use bridge::contract::{NETHERNET_SIGNALING_HTTP, NETHERNET_TARGET_PREFIX};

    let checked = format!("{NETHERNET_TARGET_PREFIX}{NETHERNET_SIGNALING_HTTP}/127.0.0.1:19134");
    for (loopback, target) in [(false, checked.as_str()), (true, "127.0.0.1:19134")] {
        let root = tempfile::tempdir()?;
        let mut client = Client::new(root.path().to_owned(), stand_in);
        client.command(connect("127.0.0.1:19132"))?;
        let core = client.core.id();
        client.session = Some(transferring("localhost", loopback)?);
        assert!(client.command(Command::State)?["ignored_events"].is_object());

        client.advance();
        let state = client.command(Command::State)?;
        assert_eq!(state["session_active"], true);
        assert_eq!(state["in_world"], false);
        assert!(state["ignored_events"].is_null());
        assert_eq!(client.generation(), 2);
        assert_eq!(client.core.id(), core);
        assert_eq!(
            requests(client.core.core_mut()),
            ["127.0.0.1:19132", LEAVING, target]
        );
    }
    Ok(())
}

/// A session whose server has just sent StartGame with `mode`'s block IDs. The guard keeps its
/// network open.
fn joining(mode: NetworkIdMode) -> Result<(Session, impl Sized)> {
    let (network, sent) = NetworkHandle::stub_capturing_packets();
    let (network, controls) = network.for_session(1).with_control_sender();
    let hashed = mode == NetworkIdMode::Hashed;
    let survival = protocol::PlayerGameMode::Survival;
    controls
        .try_send(NetworkControlEvent::Bootstrap {
            session_generation: simulation_clock::identity::SessionGeneration::new(1),
            identity: Default::default(),
            friend_destination: None,
            world: protocol::WorldBootstrap {
                dimension: 0,
                local_player_runtime_id: 1,
                local_player_unique_id: 1,
                player_position: [0.5, 1.62, 0.5],
                world_spawn_position: [0; 3],
                air_network_id: protocol::air_network_id(hashed),
                block_network_ids_are_hashes: hashed,
            },
            player_rotation: [0.; 2],
            environment: protocol::WorldEnvironmentBootstrap {
                initial_time: 0,
                day_cycle_lock_time: -1,
                daylight_cycle_enabled: true,
                weather_cycle_enabled: true,
                rain_level: 0.,
                lightning_level: 0.,
            },
            custom_blocks: Default::default(),
            inventory: protocol::InventoryEvent::Authority(protocol::InventoryAuthority::Server),
            item_registry: None,
            player_game_mode: survival,
            world_default_game_mode: protocol::GameModeUpdate::Explicit(survival),
            player_game_mode_uses_world_default: false,
            server_authoritative_block_breaking: true,
            rewind_history_size: 20,
            base_game_version: Default::default(),
            overworld_range: protocol::MODERN_OVERWORLD_RANGE,
            hardcore: false,
            hud_rules: Default::default(),
            death_rules: Default::default(),
            crafting_rules: Default::default(),
            offhand_parity: false,
            packs: 0,
            terrain_before_spawn: true,
            level_identity: None,
            level_name: Default::default(),
        })
        .unwrap();
    let session = Session::fixture(network, terrain::tests::fixture()?);
    Ok((session, (controls, sent)))
}

/// A second mode's tables would double what every client holds, and a rebuild for the same mode
/// would slow every reconnect.
#[test]
fn a_join_holds_only_the_block_id_mode_its_server_uses() -> Result<()> {
    use NetworkIdMode::{Hashed, Sequential};
    let root = tempfile::tempdir()?;
    let mut client = Client::new(root.path().to_owned(), stand_in);
    assert!(client.physics.is_none(), "no server has picked a mode");
    for (mode, other, reused) in [
        (Hashed, Sequential, false),
        (Hashed, Sequential, true),
        (Sequential, Hashed, false),
        (Hashed, Sequential, false),
    ] {
        let before = client.physics.clone();
        let (session, _network) = joining(mode)?;
        client.session = Some(session);
        client.advance();
        assert_eq!(client.failure(), None);
        let tables = client.physics.as_ref().unwrap();
        assert!(tables.has_mode(mode), "{mode:?}");
        assert!(!tables.has_mode(other), "{other:?} kept or built");
        let kept = before.is_some_and(|before| before.shares_carrier_with(tables));
        assert_eq!(kept, reused, "{mode:?}");
    }
    Ok(())
}

/// Neither a server elsewhere nor a transfer loop may be followed.
#[test]
fn refused_transfers_end_the_session_without_a_join() -> Result<()> {
    let root = tempfile::tempdir()?;
    for (host, transfers_left, reason) in [
        ("192.0.2.1", MAX_TRANSFER_CHAIN_HOPS, "local fixtures only"),
        (
            "fixture.example",
            MAX_TRANSFER_CHAIN_HOPS,
            "local fixtures only",
        ),
        ("[::1]", 0, "server transfer limit reached"),
    ] {
        let mut client = Client::new(root.path().to_owned(), stand_in);
        client.transfers_left = transfers_left;
        client.session = Some(transferring_to(host)?);
        client.advance();
        let error = client.command(Command::State).unwrap_err().to_string();
        assert!(error.contains(reason), "{host}: {error}");
        assert!(client.session().is_none());
        assert_eq!(client.core.id(), None);
    }
    Ok(())
}

/// A wait gives up on client ticks, never on elapsed time, and ends with its session.
#[test]
fn waits_are_bounded_by_ticks_and_end_with_the_session() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut client = Client::new(root.path().to_owned(), stand_in);
    client.session = Some(transferring_to("localhost")?);
    let mut waits = Waits::default();
    let wait = |client: &Client, waits: &mut Waits, max_ticks| {
        let (reply, outcome) = Reply::channel();
        let condition = Condition::Dimension { id: 9 };
        waits.push(client, condition, None, Some(max_ticks), reply);
        outcome
    };
    let short = wait(&client, &mut waits, 3);
    let long = wait(&client, &mut waits, 100);
    client.ticks += 2;
    waits.poll(&client);
    assert!(short.try_recv().is_err(), "still waiting");
    client.ticks += 1;
    waits.poll(&client);
    let error = short.try_recv()?.unwrap_err();
    assert!(error.contains("after 3 ticks"), "{error}");
    client.fail("server closed".into());
    waits.poll(&client);
    assert_eq!(long.try_recv()?.unwrap_err(), "server closed");
    Ok(())
}

/// Places the player of a playing session at `x`.
fn place(session: &mut Session, x: f32) {
    assert!(session.playing().is_some(), "waits ignore a loading world");
    let motion = &mut session.terrain.as_mut().unwrap().motion;
    motion
        .physics
        .apply_server_actor_position([x, 1.62, 0.5], None);
}

/// A wait that outlives a transfer must not measure from the old server's place or chat number.
#[test]
fn moved_and_chat_waits_restart_on_the_server_they_transfer_to() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut client = Client::new(root.path().to_owned(), stand_in);
    client.transfers_left = MAX_TRANSFER_CHAIN_HOPS;
    let hello = text(TextKind::System, "hello");
    let playing = || anyhow::Ok(Rig::new(holding(1))?.terrain);
    let mut old = transferring_to("localhost")?;
    old.terrain = Some(playing()?);
    place(&mut old, 100.5);
    for _ in 0..3 {
        old.messages.receive(&hello);
    }
    client.session = Some(old);
    let mut waits = Waits::default();
    let mut wait = |condition| {
        let (reply, outcome) = Reply::channel();
        waits.push(&client, condition, None, None, reply);
        outcome
    };
    let moved = wait(Condition::Moved { distance: 8. });
    let chat = wait(Condition::Chat {
        matches: "hello".into(),
        after: 3,
    });
    waits.poll(&client);

    client.advance();
    assert_eq!(client.generation(), 1);
    let mut joined = Session::fixture(NetworkHandle::disconnected(), playing()?);
    // Both places share one height, so the distance below is exact.
    place(&mut joined, 0.5);
    joined.messages.receive(&hello);
    client.session = Some(joined);
    waits.poll(&client);
    assert_eq!(chat.try_recv()?.unwrap()["detail"]["message"], "hello");
    assert!(moved.try_recv().is_err(), "only the server changed");

    place(client.session.as_mut().unwrap(), 10.5);
    waits.poll(&client);
    assert_eq!(moved.try_recv()?.unwrap()["detail"]["moved"], 10.);
    Ok(())
}
