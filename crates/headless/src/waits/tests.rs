use super::*;
use crate::{interact::tests::Rig, items::tests::holding};
use anyhow::Result;
use client_session::CapturedPackets;
use gameplay::movement::PhysicsCollisionRegistries;

/// A playing session; its captured packets must stay alive for the session to send.
fn session() -> Result<(Session, PhysicsCollisionRegistries, CapturedPackets)> {
    let rig = Rig::new(holding(3))?;
    let session = Session::fixture(rig.net, rig.terrain);
    Ok((session, rig.physics, rig.sent))
}

fn holds(session: &Session, condition: &Condition, start: &Start) -> bool {
    evaluate(session, condition, start, 0).is_ok()
}

fn here(session: &Session) -> Start {
    Start {
        tick: 0,
        generation: 0,
        feet: feet(session),
    }
}

#[test]
fn a_timeout_counts_the_ticks_it_spans() {
    assert_eq!(limit(None, None), DEFAULT_TICKS);
    assert_eq!(limit(Some(101), None), 3);
    assert_eq!(limit(Some(60_000), Some(5)), 5);
}

#[test]
fn ticks_and_movement_measure_from_the_start_of_the_wait() -> Result<()> {
    let (mut session, physics, _sent) = session()?;
    let start = here(&session);
    let ticks = Condition::Ticks { count: 2 };
    assert!(evaluate(&session, &ticks, &start, 1).is_err());
    assert!(evaluate(&session, &ticks, &start, 2).is_ok());
    let moved = Condition::Moved { distance: 0.5 };
    assert!(!holds(&session, &moved, &start));
    session.command(
        developer_control::protocol::Command::Input(developer_control::protocol::InputCommand {
            hold: vec!["key.forward".into()],
            ..Default::default()
        }),
        Some(&physics),
    )?;
    for _ in 0..10 {
        session.tick(Some(&physics))?;
    }
    assert!(holds(&session, &moved, &start));
    assert_eq!(session.ticks(), 10);
    Ok(())
}

/// Each condition must hold on the state it names and fail on its opposite.
#[test]
fn world_conditions_read_the_players_state() -> Result<()> {
    let (mut session, _, _sent) = session()?;
    session.terrain.as_mut().unwrap().items.health = Some([12., 20.]);
    let start = here(&session);
    let item = |count| Condition::Item {
        matches: String::new(),
        count,
    };
    for (condition, expected) in [
        (Condition::InWorld, true),
        (Condition::Grounded { value: true }, true),
        (Condition::Grounded { value: false }, false),
        (Condition::Dimension { id: 0 }, true),
        (Condition::Dimension { id: 1 }, false),
        (Condition::ChunksLoaded { radius: 1 }, true),
        (Condition::ChunksLoaded { radius: 2 }, false),
        (Condition::InventorySettled, true),
        (Condition::InventoryReady, false),
        // The fixture has no item registry, so its stack has no identifier to match.
        (item(1), false),
        (
            Condition::Health {
                min: Some(12.),
                max: None,
            },
            true,
        ),
        (
            Condition::Health {
                min: None,
                max: Some(11.5),
            },
            false,
        ),
    ] {
        assert_eq!(
            holds(&session, &condition, &start),
            expected,
            "{condition:?}"
        );
    }
    Ok(())
}
