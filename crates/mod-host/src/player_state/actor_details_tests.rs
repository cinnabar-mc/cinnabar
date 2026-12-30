use super::*;

/// Actor details share life admission, grants and allowance, even for denied requests.
#[test]
fn actor_details_follow_lives_and_expire_with_callback_reads() {
    let mut native = State::new(ModGrants::default(), String::new(), Default::default());
    let facts = &mut native.player_state.observations;
    facts.actor_lives = published_lives(3);
    use crate::module_observations::ActorDetails;
    let empty = PlayerStateSlot {
        known: true,
        item: None,
    };
    let gear = crate::ActorEquipment {
        main_hand: empty.clone(),
        offhand: empty.clone(),
        helmet: empty.clone(),
        chestplate: empty.clone(),
        leggings: empty.clone(),
        boots: empty.clone(),
        body: empty,
    };
    let row = Arc::new(ActorDetails {
        equipment: Some(gear),
        effects: Some(vec![crate::ActorEffect {
            effect_id: 19,
            ambient: true,
        }]),
    });
    facts.actor_details = Some(Arc::new([(1, row.clone()), (2, row)].into()));
    let mut state = native.frame_transaction();
    assert!(state.read_actor_equipment(vec![1]).unwrap().is_err());
    assert!(state.read_actor_effects(vec![2]).unwrap().is_err());
    state.grants.players = true;
    let too_many = vec![1; mod_api::MAX_ACTOR_LIFE_READS + 1];
    assert!(
        state
            .read_actor_equipment(too_many.clone())
            .unwrap()
            .is_err()
    );
    assert!(state.read_actor_effects(too_many).unwrap().is_err());
    let ids = vec![2, 1, 9, 1];
    let gear = state.read_actor_equipment(ids.clone()).unwrap().unwrap();
    assert_eq!(
        gear.iter().map(Option::is_some).collect::<Vec<_>>(),
        [false, true, false, true]
    );
    state.grants.players = false;
    state.grants.entities = true;
    let effects = state.read_actor_effects(ids).unwrap().unwrap();
    assert_eq!(effects[0].as_ref().unwrap()[0].effect_id, 19);
    assert!(effects[1..].iter().all(Option::is_none));
    for _ in 6..mod_api::MAX_PLAYER_STATE_READS {
        state.read_actor_lives(vec![]).unwrap().unwrap();
    }
    use cinnabar::extension::hud::Host as _;
    state.set_label("discard".into()).unwrap().unwrap();
    assert!(state.read_actor_effects(vec![]).is_err());
    drop(state);
    assert!(native.pending.is_none());
    native.grants.entities = true;
    let mut success = native.frame_transaction();
    let rows = success.read_actor_effects(vec![2]).unwrap().unwrap();
    success.set_label(rows.len().to_string()).unwrap().unwrap();
    native.player_state.clear_presentation();
    native.accept_frame(success, true, true, 0);
    assert_eq!(native.pending.as_deref(), Some("1"));
    native.grants.players = true;
    assert!(native.read_actor_equipment(vec![1]).unwrap().unwrap()[0].is_none());
    assert!(native.read_actor_effects(vec![1]).unwrap().unwrap()[0].is_none());
    native.player_state.revoke();
    assert!(native.player_state.observations.actor_details.is_none());
}

#[test]
fn player_heads_read_only_available_players_with_surface_and_player_grants() {
    let mut state = State::new(ModGrants::default(), String::new(), Default::default());
    let mut rows = published_lives(3);
    Arc::make_mut(&mut rows)[0].head_available = true;
    state.player_state.observations.actor_lives = rows;
    state.grants.hud = true;
    assert!(state.read_player_heads(vec![1]).unwrap().is_err());
    state.grants.players = true;
    assert_eq!(
        state
            .read_player_heads(vec![1, 2, 3, 99, 1])
            .unwrap()
            .unwrap(),
        [true, false, false, false, true]
    );
    state.grants.hud = false;
    assert!(state.read_player_heads(vec![1]).unwrap().is_err());
    state.grants.controls = true;
    assert!(
        state
            .read_player_heads(vec![1; mod_api::MAX_PLAYER_HEADS + 1])
            .unwrap()
            .is_err()
    );
    assert_eq!(
        state
            .read_player_heads(vec![1; mod_api::MAX_PLAYER_HEADS])
            .unwrap()
            .unwrap(),
        vec![true; mod_api::MAX_PLAYER_HEADS]
    );
    state.player_state.clear_presentation();
    assert_eq!(state.read_player_heads(vec![1]).unwrap().unwrap(), [false]);
    for _ in 6..mod_api::MAX_PLAYER_STATE_READS {
        state.read_player_heads(vec![]).unwrap().unwrap();
    }
    assert!(state.read_player_heads(vec![1]).is_err());
}
