use protocol::{ActorActionEvent, ActorActionKind, ItemActorEvent};

use super::*;
use crate::actor_store::MAX_ACTION_EVENTS_PER_TICK;

/// Two remote actors, 42 and 43.
fn store() -> ActorStore {
    let mut store = ActorStore::new(1, 0);
    store.apply(1, 1, spawn(42, -42));
    store.apply(1, 2, spawn(43, -43));
    store
}

fn act(
    store: &mut ActorStore,
    targets: &[u64],
    kind: ActorActionKind,
    data: f32,
) -> ActorApplyResult {
    let sequence = store.latest_sequence + 1;
    store.apply_item_actor(
        1,
        sequence,
        ItemActorEvent::Action(ActorActionEvent {
            actor_runtime_ids: Arc::from(targets),
            kind,
            data,
            swing_source: None,
        }),
    )
}

#[test]
fn action_admission_is_exactly_bounded_per_completed_tick() {
    let mut store = store();
    let mut swing = |targets: &[u64]| act(&mut store, targets, ActorActionKind::SwingArm, 0.0);
    for _ in 1..MAX_ACTION_EVENTS_PER_TICK {
        assert_eq!(swing(&[42, 42]), ActorApplyResult::Updated);
    }
    assert_eq!(
        swing(&[42, 43]),
        ActorApplyResult::CapacityRejected,
        "an event past the limit is refused whole"
    );
    assert_eq!(swing(&[43]), ActorApplyResult::Updated);
    assert_eq!(swing(&[43]), ActorApplyResult::CapacityRejected);

    store.advance_interpolation_ticks(1);
    assert_eq!(
        act(&mut store, &[42, 43], ActorActionKind::SwingArm, 0.0),
        ActorApplyResult::Updated
    );
}

#[test]
fn refused_actions_leave_the_tick_open_to_valid_ones() {
    let mut store = store();
    for _ in 0..=MAX_ACTION_EVENTS_PER_TICK {
        for (kind, data) in [
            (ActorActionKind::SwingArm, f32::NAN),
            (ActorActionKind::Ignored { action_id: 0 }, 0.0),
        ] {
            assert_eq!(
                act(&mut store, &[42], kind, data),
                ActorApplyResult::MissingActor
            );
        }
    }
    assert_eq!(
        act(&mut store, &[42], ActorActionKind::SwingArm, 0.0),
        ActorApplyResult::Updated
    );
}
