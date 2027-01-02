//! Dropped-item read coverage: grant gating and the shared actor-read budget.
use super::*;

/// Dropped items read through the entities grant and share the actor reads' budget.
#[test]
fn dropped_item_reads_require_entities_and_share_the_actor_budget() {
    let item = cinnabar::extension::player_state::DroppedItem {
        session: 1,
        dimension: 0,
        runtime_id: 9,
        identifier: Some("minecraft:apple".into()),
        metadata: 0,
        count: 3,
        position: (0., 0., 0.),
        velocity: (0., 0., 0.),
        on_ground: Some(false),
    };
    let mut state = State::new(
        ModGrants {
            entities: true,
            ..Default::default()
        },
        String::new(),
        Default::default(),
    );
    state.player_state.observations.dropped_items = Arc::from([item]);
    let items = state.read_dropped_items().unwrap().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].runtime_id, 9);
    assert_eq!(items[0].count, 3);
    assert_eq!(items[0].on_ground, Some(false));
    state.grants.entities = false;
    state.grants.players = true;
    assert!(state.read_dropped_items().unwrap().is_err());
    state.player_state.begin_frame();
    state.grants.entities = true;
    state.grants.players = false;
    for index in 0..mod_api::MAX_IMPORT_WRITES {
        if index % 2 == 0 {
            assert!(state.read_actors_limited(1).unwrap().is_ok());
        } else {
            assert!(state.read_dropped_items().unwrap().is_ok());
        }
    }
    assert!(state.read_dropped_items().is_err());
    state.player_state.begin_frame();
    assert!(state.read_dropped_items().unwrap().is_ok());
}
