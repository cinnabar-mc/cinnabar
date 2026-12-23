use super::*;
use crate::core_process::tests::{LEAVING, requests, stand_in};
use crate::interact::tests::Rig;
use crate::items::tests::holding;
use crate::messages::tests::text;
use crate::waits::Waits;
use client_session::{NetworkControlEvent, NetworkHandle};
use developer_control::{protocol::Condition, server::Reply};
use protocol::TextKind;

/// A session in a loaded world that the server has just sent to `host`.
fn transferring_to(host: &str) -> Result<Session> {
    let (network, controls) = NetworkHandle::stub_with_control_sender();
    controls
        .try_send(NetworkControlEvent::Transferred {
            target: SessionTransferTarget {
                host: host.to_owned(),
                port: 19134,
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
    let mut client = Client::new(root.path().to_owned(), stand_in)?;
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

/// A followed transfer keeps the process but nothing the old server sent.
#[test]
fn a_server_transfer_starts_a_clean_session_on_the_same_core() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut client = Client::new(root.path().to_owned(), stand_in)?;
    client.command(connect("127.0.0.1:19132"))?;
    let core = client.core.id();
    client.session = Some(transferring_to("localhost")?);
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
        ["127.0.0.1:19132", LEAVING, "127.0.0.1:19134"]
    );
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
        let mut client = Client::new(root.path().to_owned(), stand_in)?;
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
    let mut client = Client::new(root.path().to_owned(), stand_in)?;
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
    let mut client = Client::new(root.path().to_owned(), stand_in)?;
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
