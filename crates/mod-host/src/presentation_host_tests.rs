use super::*;
use crate::ModGrants;
use ui::mod_presentation::{MAX_ITEM_TRANSFORM_ANGLE, MAX_ITEM_TRANSFORM_OFFSET_Y};
use wit::Host as _;

/// A host state with the given grants and no package declarations.
fn state(grants: ModGrants) -> State {
    State::new(grants, String::new(), Default::default())
}

/// HUD authority with the given actor grants.
fn hud(players: bool, entities: bool) -> State {
    state(ModGrants {
        hud: true,
        players,
        entities,
        ..Default::default()
    })
}

const WHITE: Rgba = Rgba {
    r: 1.,
    g: 1.,
    b: 1.,
    a: 1.,
};

/// A tint drawing `body` on the bodies of `actors`.
fn tint(actors: wit::ActorSelector, state: wit::TintState, body: Rgba) -> wit::ActorTint {
    wit::ActorTint {
        actors,
        state,
        body: Some(body),
        armor: None,
    }
}

/// A nametag rule for `actors` that applies whether or not the HUD is hidden.
fn rule(actors: wit::ActorSelector, visibility: wit::NametagVisibility) -> wit::NametagRule {
    wit::NametagRule {
        actors,
        hud_hidden: None,
        visibility,
    }
}

/// One annotation with a nametag span after the name and a roster span before it.
fn annotation(runtime_id: u64, text: &str) -> wit::Annotation {
    wit::Annotation {
        runtime_id,
        nametag: vec![wit::TextSpan {
            text: text.into(),
            color: WHITE,
        }],
        nametag_position: wit::AnnotationPosition::After,
        roster: vec![wit::TextSpan {
            text: text.into(),
            color: WHITE,
        }],
        roster_position: wit::AnnotationPosition::Before,
    }
}

/// Every import requires hud authority; per-actor rows also require players or entities.
#[test]
fn presentation_requires_hud_and_actor_grants() {
    let mut denied = state(ModGrants {
        players: true,
        entities: true,
        ..Default::default()
    });
    assert!(denied.set_nametag_style(None).unwrap().is_err());
    let all_hurt = || vec![tint(wit::ActorSelector::All, wit::TintState::Hurt, WHITE)];
    let hide_players = || {
        vec![rule(
            wit::ActorSelector::Players,
            wit::NametagVisibility::Hidden,
        )]
    };
    let hide_five = || {
        vec![rule(
            wit::ActorSelector::Actor(5),
            wit::NametagVisibility::Hidden,
        )]
    };
    assert!(denied.set_actor_tints(all_hurt()).unwrap().is_err());
    assert!(denied.set_nametag_rules(hide_players()).unwrap().is_err());
    assert!(denied.set_tooltip_lines(Vec::new()).unwrap().is_err());
    assert!(denied.set_chat_actions(Vec::new()).unwrap().is_err());
    assert!(denied.set_item_scales(Vec::new()).unwrap().is_err());
    assert!(denied.set_gui_scale(None).unwrap().is_err());
    let transform = || {
        vec![wit::ItemTransform {
            runtime_id: 5,
            pitch_degrees: 0.,
            yaw_degrees: 0.,
            roll_degrees: 0.,
            offset_y: 0.,
        }]
    };
    denied.presentation.begin();
    assert!(denied.set_item_transforms(transform()).unwrap().is_err());
    assert!(
        denied
            .set_annotations(vec![annotation(5, "x")])
            .unwrap()
            .is_err()
    );
    let mut hud_only = hud(false, false);
    assert!(
        hud_only
            .set_annotations(vec![annotation(5, "x")])
            .unwrap()
            .is_err()
    );
    assert!(
        hud_only
            .set_actor_tints(vec![tint(
                wit::ActorSelector::Actor(5),
                wit::TintState::NotHurt,
                WHITE
            )])
            .unwrap()
            .is_err()
    );
    assert!(hud_only.set_nametag_rules(hide_five()).unwrap().is_err());
    assert!(hud_only.set_annotations(Vec::new()).unwrap().is_ok());
    assert!(hud_only.set_actor_tints(Vec::new()).unwrap().is_ok());
    assert!(
        hud_only.set_actor_tints(all_hurt()).unwrap().is_ok(),
        "selectors over every actor or a kind need no actor grant"
    );
    assert!(hud_only.set_nametag_rules(hide_players()).unwrap().is_ok());
    hud_only.presentation.begin();
    assert!(
        hud_only.set_item_transforms(transform()).unwrap().is_err(),
        "dropped items are entity-kind, so hud alone cannot transform them"
    );
    assert!(hud_only.set_item_transforms(Vec::new()).unwrap().is_ok());
    for (players, entities) in [(true, false), (false, true)] {
        let mut granted = hud(players, entities);
        assert!(
            granted
                .set_annotations(vec![annotation(5, "x")])
                .unwrap()
                .is_ok()
        );
        assert!(granted.set_nametag_rules(hide_five()).unwrap().is_ok());
        assert_eq!(
            granted.set_item_transforms(transform()).unwrap().is_ok(),
            entities,
            "only the entities grant admits dropped-item rows"
        );
    }
}

/// Output stays staged until the callback commits, and only changes advance the revision.
#[test]
fn presentation_commits_transactionally_with_fresh_revisions() {
    let mut state = hud(true, false);
    state.presentation.begin();
    let hurt = || vec![tint(wit::ActorSelector::All, wit::TintState::Hurt, WHITE)];
    state.set_actor_tints(hurt()).unwrap().unwrap();
    state
        .set_nametag_rules(vec![
            rule(
                wit::ActorSelector::LocalPlayer,
                wit::NametagVisibility::Shown,
            ),
            wit::NametagRule {
                hud_hidden: Some(true),
                ..rule(wit::ActorSelector::Riding, wit::NametagVisibility::Hidden)
            },
        ])
        .unwrap()
        .unwrap();
    state
        .set_annotations(vec![annotation(9, "3")])
        .unwrap()
        .unwrap();
    assert!(state.presentation.output().0.is_empty());
    state.presentation.commit();
    let (output, revision) = state.presentation.output();
    assert_eq!(
        output.tint_rules,
        [TintRule {
            actors: ActorSelector::All,
            state: TintState::Hurt,
            tint: Tint {
                body: Some([1.; 4]),
                armor: None,
            },
        }]
    );
    assert_eq!(
        output.nametag_rules,
        [
            NametagRule {
                actors: ActorSelector::LocalPlayer,
                hud_hidden: None,
                visibility: NametagVisibility::Shown,
            },
            NametagRule {
                actors: ActorSelector::Riding,
                hud_hidden: Some(true),
                visibility: NametagVisibility::Hidden,
            },
        ],
        "rules keep their order and conditions"
    );
    let nametag = output.annotations[&9].nametag.as_ref().unwrap();
    assert_eq!(&*nametag.spans[0].text, "3");
    assert_eq!(nametag.position, SpanPosition::After);
    assert_eq!(
        output.annotations[&9].roster.as_ref().unwrap().position,
        SpanPosition::Before
    );
    assert_ne!(revision, 0);
    state.presentation.begin();
    state.set_actor_tints(hurt()).unwrap().unwrap();
    state.presentation.commit();
    assert_eq!(state.presentation.output().1, revision, "unchanged output");
    state.presentation.begin();
    state.set_annotations(Vec::new()).unwrap().unwrap();
    state.presentation.begin();
    state.presentation.commit();
    assert!(
        !state.presentation.output().0.annotations.is_empty(),
        "a new callback discards the previous callback's staged writes"
    );
}

/// Every WIT annotation position reaches the client unchanged on both surfaces.
#[test]
fn annotation_positions_map_one_to_one() {
    let mut state = hud(true, false);
    for (requested, position) in [
        (wit::AnnotationPosition::Before, SpanPosition::Before),
        (wit::AnnotationPosition::After, SpanPosition::After),
        (wit::AnnotationPosition::Above, SpanPosition::Above),
        (wit::AnnotationPosition::Below, SpanPosition::Below),
    ] {
        state.presentation.begin();
        let mut row = annotation(9, "3");
        row.nametag_position = requested;
        row.roster_position = requested;
        state.set_annotations(vec![row]).unwrap().unwrap();
        state.presentation.commit();
        let (output, _) = state.presentation.output();
        let annotation = &output.annotations[&9];
        assert_eq!(annotation.nametag.as_ref().unwrap().position, position);
        assert_eq!(annotation.roster.as_ref().unwrap().position, position);
    }
}

/// Malformed or oversized input is rejected without staging anything.
#[test]
fn presentation_rejects_unbounded_or_malformed_rows() {
    let mut state = hud(true, true);
    let invalid = [
        vec![annotation(0, "x")],
        vec![annotation(4, "x"), annotation(4, "y")],
        vec![annotation(4, "§c")],
        vec![annotation(4, &"x".repeat(64))],
        (1..=ui::mod_presentation::MAX_ANNOTATIONS as u64 + 1)
            .map(|id| annotation(id, "x"))
            .collect(),
    ];
    for rows in invalid {
        state.presentation.begin();
        assert!(state.set_annotations(rows).unwrap().is_err());
    }
    state.presentation.begin();
    let many = vec![
        wit::TextSpan {
            text: "x".into(),
            color: WHITE,
        };
        ui::mod_presentation::MAX_ANNOTATION_SPANS + 1
    ];
    let mut row = annotation(4, "x");
    row.nametag = many;
    assert!(state.set_annotations(vec![row]).unwrap().is_err());
    let bad = Rgba { r: 2., ..WHITE };
    let all = wit::ActorSelector::All;
    let invalid_tints = [
        vec![tint(all, wit::TintState::Hurt, bad)],
        vec![tint(
            wit::ActorSelector::Actor(0),
            wit::TintState::Hurt,
            WHITE,
        )],
        vec![wit::ActorTint {
            body: None,
            ..tint(all, wit::TintState::NotHurt, WHITE)
        }],
        vec![tint(all, wit::TintState::Hurt, WHITE); MAX_TINT_RULES + 1],
    ];
    for rows in invalid_tints {
        state.presentation.begin();
        assert!(state.set_actor_tints(rows).unwrap().is_err());
    }
    state.presentation.begin();
    assert!(
        state
            .set_actor_tints(vec![tint(all, wit::TintState::Hurt, WHITE); MAX_TINT_RULES])
            .unwrap()
            .is_ok(),
        "repeated selectors are ordered rules, not duplicates"
    );
    state.presentation.begin();
    let hidden = wit::NametagVisibility::Hidden;
    for rows in [
        vec![rule(wit::ActorSelector::Actor(0), hidden)],
        vec![rule(all, hidden); MAX_NAMETAG_RULES + 1],
    ] {
        assert!(state.set_nametag_rules(rows).unwrap().is_err());
    }
    let line = wit::TooltipLine {
        identifier: "minecraft:apple".into(),
        metadata: None,
        text: "Food".into(),
        color: WHITE,
    };
    assert!(
        state
            .set_tooltip_lines(vec![line.clone(); MAX_TOOLTIP_LINES + 1])
            .unwrap()
            .is_err()
    );
    state.presentation.begin();
    assert!(
        state
            .set_tooltip_lines(vec![wit::TooltipLine {
                text: "a\nb".into(),
                ..line
            }])
            .unwrap()
            .is_err()
    );
    let action = wit::ChatAction {
        text: "Help".into(),
        action: "help".into(),
    };
    assert!(
        state
            .set_chat_actions(vec![action.clone(); MAX_CHAT_ACTIONS + 1])
            .unwrap()
            .is_err()
    );
    assert!(
        state
            .set_chat_actions(vec![wit::ChatAction {
                action: "no spaces".into(),
                ..action
            }])
            .unwrap()
            .is_err()
    );
    state.presentation.begin();
    let style = wit::NametagStyle {
        opacity: 1.5,
        scale: 1.,
        shadow: false,
        border_width: 0.5,
        text_color: None,
        own_text_color: None,
        border_color: None,
        background_color: None,
    };
    assert!(state.set_nametag_style(Some(style)).unwrap().is_err());
    state.presentation.commit();
    assert!(state.presentation.output().0.is_empty());
}

/// Rows without spans on either surface are dropped, and every import shares one budget.
#[test]
fn empty_annotations_are_dropped_and_writes_are_bounded() {
    let mut state = hud(true, false);
    state.presentation.begin();
    let mut empty = annotation(3, "x");
    empty.nametag.clear();
    empty.roster.clear();
    state.set_annotations(vec![empty]).unwrap().unwrap();
    state.presentation.commit();
    assert!(state.presentation.output().0.annotations.is_empty());
    state.presentation.begin();
    for _ in 0..mod_api::MAX_IMPORT_WRITES {
        state.set_chat_actions(Vec::new()).unwrap().unwrap();
    }
    assert!(state.set_chat_actions(Vec::new()).is_err(), "budget traps");
}

/// `count` items, each with its own identifier.
fn item_scales(count: usize) -> Vec<wit::ItemScale> {
    (0..count)
        .map(|index| wit::ItemScale {
            identifier: format!("minecraft:item_{index}"),
            scale: 2.,
        })
        .collect()
}

/// A list over the bound is refused by its length, so repeating one identifier buys no work.
#[test]
fn item_scales_bound_rows_and_reject_repeated_or_invalid_ones() {
    let mut state = hud(false, false);
    let row = |identifier: &str, scale| wit::ItemScale {
        identifier: identifier.into(),
        scale,
    };
    state
        .set_item_scales(item_scales(MAX_ITEM_SCALES))
        .unwrap()
        .unwrap();
    state.presentation.commit();
    let (kept, revision) = state.presentation.output();
    assert_eq!(kept.item_scales.len(), MAX_ITEM_SCALES);
    let kept = kept.clone();
    let mut refused = vec![
        item_scales(MAX_ITEM_SCALES + 1),
        vec![row("minecraft:stick", 2.); MAX_ITEM_SCALES + 1],
        vec![row("minecraft:stick", 2.); 2],
        vec![row("", 2.)],
        vec![row("a\nb", 2.)],
        vec![row(&"x".repeat(129), 2.)],
    ];
    for scale in [f32::NAN, f32::INFINITY, -1., 0., 0.09, 8.1] {
        refused.push(vec![row("minecraft:stick", scale)]);
    }
    for rows in refused {
        state.presentation.begin();
        assert!(state.set_item_scales(rows).unwrap().is_err());
        state.presentation.commit();
        assert_eq!(state.presentation.output(), (&kept, revision));
    }
    state.presentation.begin();
    state.set_item_scales(Vec::new()).unwrap().unwrap();
    state.presentation.commit();
    assert!(state.presentation.output().0.is_empty());
}

/// `count` transforms, each naming its own runtime ID.
fn item_transforms(count: usize) -> Vec<wit::ItemTransform> {
    (1..=count as u64)
        .map(|runtime_id| wit::ItemTransform {
            runtime_id,
            pitch_degrees: 10.,
            yaw_degrees: 20.,
            roll_degrees: 30.,
            offset_y: -0.5,
        })
        .collect()
}

/// Transform rows bound their count and values, keep distinct nonzero IDs and stay staged until
/// commit like every other presentation write.
#[test]
fn item_transforms_bound_rows_and_reject_invalid_or_repeated_ones() {
    let mut state = hud(false, true);
    let row = |runtime_id, pitch, offset_y| wit::ItemTransform {
        runtime_id,
        pitch_degrees: pitch,
        yaw_degrees: 0.,
        roll_degrees: 0.,
        offset_y,
    };
    state
        .set_item_transforms(item_transforms(MAX_ITEM_TRANSFORMS))
        .unwrap()
        .unwrap();
    state.presentation.commit();
    let (kept, revision) = state.presentation.output();
    assert_eq!(kept.item_transforms.len(), MAX_ITEM_TRANSFORMS);
    let kept = kept.clone();
    let mut refused = vec![
        item_transforms(MAX_ITEM_TRANSFORMS + 1),
        vec![row(7, 0., 0.); 2],
        vec![row(0, 0., 0.)],
    ];
    for angle in [f32::NAN, f32::INFINITY, -f32::NAN] {
        refused.push(vec![wit::ItemTransform {
            runtime_id: 7,
            pitch_degrees: angle,
            yaw_degrees: 0.,
            roll_degrees: 0.,
            offset_y: 0.,
        }]);
    }
    for value in [
        MAX_ITEM_TRANSFORM_ANGLE + 1.,
        -MAX_ITEM_TRANSFORM_ANGLE - 1.,
        f32::MAX,
    ] {
        refused.push(vec![row(7, value, 0.)]);
        refused.push(vec![row(7, 0., value)]);
    }
    refused.push(vec![row(7, 0., MAX_ITEM_TRANSFORM_OFFSET_Y + 0.1)]);
    refused.push(vec![row(7, 0., -MAX_ITEM_TRANSFORM_OFFSET_Y - 0.1)]);
    for rows in refused {
        state.presentation.begin();
        assert!(state.set_item_transforms(rows).unwrap().is_err());
        state.presentation.commit();
        assert_eq!(state.presentation.output(), (&kept, revision));
    }
    state.presentation.begin();
    state
        .set_item_transforms(vec![row(9, 45., 0.25)])
        .unwrap()
        .unwrap();
    state.presentation.commit();
    let transform = state.presentation.output().0.item_transforms[&9];
    assert_eq!(transform.pitch_degrees, 45.);
    assert_eq!(transform.offset_y, 0.25);
    state.presentation.begin();
    state.set_item_transforms(Vec::new()).unwrap().unwrap();
    state.presentation.commit();
    assert!(state.presentation.output().0.item_transforms.is_empty());
}

/// A world's end clears retained transforms with the rest of its presentation.
#[test]
fn world_teardown_clears_item_transforms() {
    let mut state = hud(false, true);
    state
        .set_item_transforms(item_transforms(1))
        .unwrap()
        .unwrap();
    state.presentation.commit();
    state.clear_world_output();
    assert!(state.presentation.output().0.is_empty());
}

/// A world's end clears its item scales; the GUI scale is the interface's and stays.
#[test]
fn world_teardown_clears_item_scales_but_not_the_gui_scale() {
    let mut state = hud(false, false);
    state.set_item_scales(item_scales(1)).unwrap().unwrap();
    state.set_gui_scale(Some(2.5)).unwrap().unwrap();
    assert_eq!(state.presentation.gui_scale(), None, "staged");
    state.presentation.commit_frame();
    state.presentation.commit();
    state.clear_world_output();
    assert!(state.presentation.output().0.is_empty());
    assert_eq!(state.presentation.gui_scale(), Some(2.5));
}

/// A callback that finished in a later frame still publishes its scale, and an event publishes
/// none.
#[test]
fn only_frame_callbacks_publish_the_gui_scale() {
    let mut state = hud(false, false);
    let mut transaction = state.frame_transaction();
    assert!(Arc::ptr_eq(
        &transaction.presentation.committed,
        &state.presentation.committed
    ));
    transaction.set_gui_scale(Some(2.5)).unwrap().unwrap();
    state.accept_frame(transaction, false, true, 0);
    state.presentation.commit_frame();
    assert_eq!(state.presentation.gui_scale(), Some(2.5));
    state.presentation.begin();
    state.set_gui_scale(Some(1.5)).unwrap().unwrap();
    state.presentation.commit();
    assert_eq!(state.presentation.gui_scale(), Some(2.5), "an event");
    state.presentation.begin();
    state.presentation.commit_frame();
    assert_eq!(state.presentation.gui_scale(), None, "the next frame");
}

/// Builds a single replacement for the requested actor.
fn display_name(runtime_id: u64, text: &str) -> wit::DisplayName {
    wit::DisplayName {
        runtime_id,
        text: text.into(),
    }
}

#[test]
fn display_names_require_grants_and_commit_only_on_success() {
    let mut denied = state(ModGrants {
        players: true,
        ..Default::default()
    });
    assert!(
        denied
            .set_display_names(vec![display_name(1, "a")])
            .unwrap()
            .is_err()
    );
    let mut only = hud(false, false);
    assert!(
        only.set_display_names(vec![display_name(1, "a")])
            .unwrap()
            .is_err()
    );
    only.set_display_names(vec![]).unwrap().unwrap();
    for mut host in [hud(true, false), hud(false, true)] {
        host.set_display_names(vec![display_name(1, "a")])
            .unwrap()
            .unwrap();
        assert!(host.presentation.output().0.is_empty());
        host.presentation.commit();
        let revision = host.presentation.output().1;
        host.presentation.begin();
        host.set_display_names(vec![display_name(2, "b")])
            .unwrap()
            .unwrap();
        // A failed callback never commits its staged rows.
        host.presentation.begin();
        host.presentation.commit();
        assert_eq!(host.presentation.output().1, revision);
        assert_eq!(&*host.presentation.output().0.display_names[&1], "a");
        host.set_display_names(vec![]).unwrap().unwrap();
        host.presentation.commit();
        assert!(host.presentation.output().0.is_empty());
    }
}

#[test]
fn display_names_bound_rows_text_and_calls() {
    let mut host = hud(true, true);
    let max = "é".repeat(MAX_DISPLAY_NAME_BYTES / 2);
    let rows = |count| {
        (1..=count)
            .map(|id| display_name(id as u64, &max))
            .collect()
    };
    host.set_display_names(rows(MAX_DISPLAY_NAMES))
        .unwrap()
        .unwrap();
    host.presentation.commit();
    for invalid in [
        rows(MAX_DISPLAY_NAMES + 1),
        vec![display_name(0, "a")],
        vec![display_name(1, "a"), display_name(1, "b")],
        vec![display_name(1, "")],
        vec![display_name(1, "  ")],
        vec![display_name(1, "a\nb")],
        vec![display_name(1, "§a")],
        vec![display_name(1, &format!("{max}a"))],
    ] {
        host.presentation.begin();
        assert!(host.set_display_names(invalid).unwrap().is_err());
        host.presentation.commit();
        assert_eq!(
            host.presentation.output().0.display_names.len(),
            MAX_DISPLAY_NAMES
        );
    }
    host.presentation.begin();
    for _ in 0..MAX_PRESENTATION_WRITES {
        host.set_display_names(vec![]).unwrap().unwrap();
    }
    assert!(host.set_annotations(vec![]).is_err());
}
