use super::*;

const BOTH: ActorGrants = ActorGrants {
    players: true,
    entities: true,
};

/// Builds one nametag rule.
fn rule(
    actors: ActorSelector,
    hud_hidden: Option<bool>,
    visibility: NametagVisibility,
) -> NametagRule {
    NametagRule {
        actors,
        hud_hidden,
        visibility,
    }
}

/// Each selector covers exactly the shapes it names; only runtime IDs consult the owner's grants.
#[test]
fn actor_selectors_match_only_the_shapes_they_name() {
    use ActorSelector::*;
    for bits in 0..8_u8 {
        let [player, local, riding] = [1, 2, 4].map(|bit| bits & bit != 0);
        let actor = ActorFacts {
            runtime_id: 7,
            player,
            local,
            riding,
        };
        for grants in [ActorGrants::default(), BOTH] {
            for (selector, covered) in [
                (All, true),
                (Players, player),
                (NonPlayers, !player),
                (LocalPlayer, local),
                (Riding, riding),
            ] {
                assert_eq!(
                    selector.matches(&actor, grants),
                    covered,
                    "{selector:?} {actor:?} {grants:?}"
                );
            }
        }
        for (players, entities) in [(false, false), (false, true), (true, false), (true, true)] {
            let grants = ActorGrants { players, entities };
            let admitted = if player { players } else { entities };
            assert_eq!(
                Actor(7).matches(&actor, grants),
                admitted,
                "{actor:?} {grants:?}"
            );
            assert!(!Actor(8).matches(&actor, grants), "{actor:?} {grants:?}");
        }
    }
}

/// The last matching rule decides; conditions and runtime IDs narrow which rules match.
#[test]
fn nametag_rules_apply_in_order_with_conditions_and_grants() {
    use ActorSelector::*;
    use NametagVisibility::*;
    let player = ActorFacts {
        runtime_id: 3,
        player: true,
        ..Default::default()
    };
    assert_eq!(nametag_visibility(&[], BOTH, &player, false), Native);
    assert_eq!(nametag_visibility(&[], BOTH, &player, true), Hidden);
    let rules = [
        rule(Players, None, Hidden),
        rule(Actor(3), Some(false), Shown),
    ];
    assert_eq!(nametag_visibility(&rules, BOTH, &player, false), Shown);
    assert_eq!(nametag_visibility(&rules, BOTH, &player, true), Hidden);
    let entities_only = ActorGrants {
        players: false,
        entities: true,
    };
    assert_eq!(
        nametag_visibility(&rules, entities_only, &player, false),
        Hidden,
        "a runtime ID rule reaches only the kinds its owner's grants admit"
    );
    assert!(Actor(0).validate().is_err() && Actor(1).validate().is_ok());
}

/// The last matching rule for the actor's state decides its tint.
#[test]
fn tint_rules_select_by_state_and_order() {
    let red = Tint {
        body: Some([1., 0., 0., 1.]),
        armor: None,
    };
    let blue = Tint {
        body: Some([0., 0., 1., 1.]),
        armor: None,
    };
    let rules = [
        TintRule {
            actors: ActorSelector::All,
            state: TintState::Hurt,
            tint: red,
        },
        TintRule {
            actors: ActorSelector::Players,
            state: TintState::Hurt,
            tint: blue,
        },
    ];
    let mob = ActorFacts::default();
    let player = ActorFacts {
        player: true,
        ..mob
    };
    assert_eq!(tint(&rules, BOTH, &mob, TintState::Hurt), Some(red));
    assert_eq!(tint(&rules, BOTH, &player, TintState::Hurt), Some(blue));
    assert_eq!(tint(&rules, BOTH, &player, TintState::NotHurt), None);
    assert!(Tint::default().validate().is_err() && red.validate().is_ok());
    assert_eq!(red.overlay(TintState::Hurt, false, false), None);
    assert_eq!(red.overlay(TintState::NotHurt, false, false), red.body);
    assert_eq!(red.overlay(TintState::Hurt, false, true), red.body);
    let layered = Tint {
        armor: blue.body,
        ..red
    };
    for state in [TintState::Hurt, TintState::NotHurt] {
        for native in [false, true] {
            assert_eq!(layered.overlay(state, true, native), layered.armor);
            assert_eq!(red.overlay(state, true, native), None);
        }
    }
}
