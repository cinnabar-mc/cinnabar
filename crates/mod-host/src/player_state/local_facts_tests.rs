use super::cinnabar::extension::player_state::Host as _;
use super::{Arc, ModGrants, State};

#[test]
fn local_player_facts_share_denied_reads_and_stay_in_their_callback() {
    let mut state = State::new(ModGrants::default(), String::new(), Default::default());
    state.player_state.world = Some(crate::WorldObservation {
        session: 7,
        world: "remote:example:19132".into(),
        dimension: 2,
        position: (0., 0., 0.),
        alive: true,
        runtime_id: 1,
    });
    let facts = &mut state.player_state.observations;
    facts.attributes = Some(Arc::new(crate::Attributes {
        session: 7,
        dimension: 2,
        rows: vec![crate::Attribute {
            name: "custom:stat".into(),
            current: 1.25,
            minimum: -1.,
            maximum: 2.,
            default_value: None,
        }],
    }));
    facts.abilities = Some(Arc::new(crate::Abilities {
        session: 7,
        dimension: 2,
        game_mode: None,
        names: vec!["build".into()],
    }));
    facts.movement_states = Some(Arc::new(crate::MovementStates {
        session: 7,
        dimension: 2,
        names: vec!["gliding".into()],
    }));
    let sword = crate::ItemDetails {
        custom_name: Some("§6Excalibur".into()),
        enchantments: Some(vec![crate::Enchantment { id: 9, level: 5 }]),
    };
    let mut inventory = vec![None; mod_api::PLAYER_STATE_INVENTORY_SLOTS];
    inventory[3] = Some(sword.clone());
    facts.equipment_details = Some(Arc::new(crate::EquipmentDetails {
        session: 7,
        dimension: 2,
        inventory,
        armor: vec![None; mod_api::PLAYER_STATE_ARMOR_SLOTS],
        offhand: None,
    }));
    crate::module_observations::validate(facts).unwrap();
    assert!(state.read_attributes().unwrap().is_err());
    assert!(state.read_abilities().unwrap().is_err());
    assert!(state.read_movement_states().unwrap().is_err());
    assert!(state.read_equipment_details().unwrap().is_err());
    state.grants.player_state = true;
    for _ in 4..mod_api::MAX_PLAYER_STATE_READS {
        state.read_vitals().unwrap().unwrap();
    }
    assert!(state.read_attributes().is_err());
    let mut frozen = state.frame_transaction();
    state.player_state.revoke();
    assert_eq!(
        frozen.read_attributes().unwrap().unwrap().unwrap().rows[0].current,
        1.25
    );
    assert_eq!(
        frozen.read_abilities().unwrap().unwrap().unwrap().names,
        ["build"]
    );
    assert_eq!(
        frozen
            .read_movement_states()
            .unwrap()
            .unwrap()
            .unwrap()
            .names,
        ["gliding"]
    );
    let details = frozen.read_equipment_details().unwrap().unwrap().unwrap();
    assert_eq!(details.inventory[3], Some(sword));
    assert_eq!(details.inventory.iter().flatten().count(), 1);
    state.player_state.accept_reads(frozen.player_state);
    assert!(state.read_attributes().unwrap().unwrap().is_none());
    assert!(state.read_abilities().unwrap().unwrap().is_none());
    assert!(state.read_movement_states().unwrap().unwrap().is_none());
    assert!(state.read_equipment_details().unwrap().unwrap().is_none());
}
