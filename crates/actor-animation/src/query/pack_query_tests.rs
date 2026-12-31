use crate::{PropertyDefinition, PropertyKind};
use {super::*, simulation_clock::TICK_DURATION as ACTOR_TICK_DURATION};

fn read(context: &ActorTickContext, name: &str, arguments: &[MolangValue]) -> f32 {
    let actor = crate::tests::actor_with_metadata(HashMap::new());
    read_actor(&actor, context, name, arguments)
}

/// Reads a query at the fixture position with explicit actor identity and metadata.
fn read_actor(
    actor: &TestActor,
    context: &ActorTickContext,
    name: &str,
    arguments: &[MolangValue],
) -> f32 {
    let input = ActorTickInput {
        position: [1.0, 2.0, 3.0],
        ..ActorTickInput::default()
    };
    named_query(
        &QueryInputs {
            actor,
            input: &input,
            context,
            anim_tick: 0,
            anim_time: None,
            swell_amount: None,
            life_tick: 0,
            finished: (false, false),
            state_time: 0.0,
            rest_pivots: None,
            bones: &[],
            bone_names: &[],
        },
        name,
        arguments,
    )
    .number()
}

#[test]
fn pack_settings_require_one_string_and_the_matching_setting_type() {
    let mut context = ActorTickContext::default();
    let slider = "query.get_pack_setting";
    let toggle = "query.is_pack_setting_enabled";
    let text = |key: &str| MolangValue::String(key.into());
    for (speed, sway) in [(2.0, true), (3.5, false)] {
        context.pack_settings = Some(Arc::new(PackSettings::from([
            ("demo:speed".into(), PackSettingValue::Slider(speed)),
            ("demo:sway".into(), PackSettingValue::Toggle(sway)),
        ])));
        assert_eq!(read(&context, slider, &[text("demo:speed")]), speed);
        assert_eq!(
            read(&context, toggle, &[text("demo:sway")]),
            f32::from(sway)
        );
        for (query, key, wrong) in [
            (slider, "demo:speed", "demo:sway"),
            (toggle, "demo:sway", "demo:speed"),
        ] {
            for args in [
                vec![],
                vec![MolangValue::Number(1.0)],
                vec![text(key), text(key)],
                vec![text(wrong)],
                vec![text("demo:missing")],
            ] {
                assert_eq!(read(&context, query, &args), 0.0);
            }
        }
    }
}

#[test]
fn camera_distance_ranges_clamp_reverse_and_jump_for_shared_endpoints() {
    let context = ActorTickContext {
        camera_position: [4.0, 6.0, 3.0],
        ..ActorTickContext::default()
    };
    assert_eq!(read(&context, "query.distance_from_camera", &[]), 5.0);
    for (start, end, expected) in [
        (2.0, 6.0, 0.75),
        (6.0, 2.0, 0.25),
        (5.0, 9.0, 0.0),
        (1.0, 5.0, 1.0),
        (9.0, 5.0, 1.0),
        (5.0, 1.0, 0.0),
        (5.0, 5.0, 0.0),
        (4.0, 4.0, 1.0),
        (6.0, 6.0, 0.0),
    ] {
        let arguments = [MolangValue::Number(start), MolangValue::Number(end)];
        assert_eq!(
            read(&context, "query.camera_distance_range_lerp", &arguments),
            expected,
            "range {start}..{end}"
        );
    }
    assert_eq!(read(&context, "query.camera_distance_range_lerp", &[]), 0.0);
    assert_eq!(
        read(
            &context,
            "query.camera_distance_range_lerp",
            &[MolangValue::Number(1.0)]
        ),
        0.0
    );
}

#[test]
fn has_property_checks_declaration_even_when_its_default_is_zero_or_unsynced() {
    let context = ActorTickContext {
        properties: Some(Arc::from([
            PropertyDefinition {
                name: "custom:hat".into(),
                kind: PropertyKind::Number,
                default: 0.0,
            },
            PropertyDefinition {
                name: "custom:style".into(),
                kind: PropertyKind::Enum(Arc::from([Arc::from("plain")])),
                default: 0.0,
            },
        ])),
        ..ActorTickContext::default()
    };
    for name in ["custom:hat", "custom:style"] {
        assert_eq!(
            read(
                &context,
                "query.has_property",
                &[MolangValue::String(name.into())]
            ),
            1.0
        );
    }
    for arguments in [
        vec![],
        vec![MolangValue::Number(0.0)],
        vec![MolangValue::String("custom:missing".into())],
        vec![
            MolangValue::String("custom:hat".into()),
            MolangValue::Number(0.0),
        ],
    ] {
        assert_eq!(read(&context, "query.has_property", &arguments), 0.0);
    }
    assert_eq!(
        read(
            &ActorTickContext::default(),
            "query.has_property",
            &[MolangValue::String("custom:hat".into())]
        ),
        0.0
    );
}

#[test]
fn has_armor_slot_reads_worn_stacks_and_rejects_invalid_arguments() {
    let mut context = ActorTickContext::default();
    context.armor[3] = Some(WornArmor {
        item: "minecraft:diamond_boots".into(),
        fact: *assets::facts::ItemFacts::builtin()
            .unwrap()
            .by_identifier("minecraft:diamond_boots")
            .unwrap(),
        dye_rgb: None,
    });
    context.armor[4] = Some(WornArmor {
        item: "minecraft:wolf_armor".into(),
        fact: *assets::facts::ItemFacts::builtin()
            .unwrap()
            .by_identifier("minecraft:wolf_armor")
            .unwrap(),
        dye_rgb: None,
    });
    for (slot, expected) in [
        (3.0, 1.0),
        (3.9, 1.0),
        (0.0, 0.0),
        (-0.1, 0.0),
        (4.0, 0.0),
        (5.0, 0.0),
    ] {
        assert_eq!(
            read(
                &context,
                "query.has_armor_slot",
                &[MolangValue::Number(slot)]
            ),
            expected
        );
    }
    for arguments in [
        vec![],
        vec![MolangValue::Number(f32::NAN)],
        vec![MolangValue::Number(f32::INFINITY)],
        vec![MolangValue::Number(3.0), MolangValue::Number(0.0)],
    ] {
        assert_eq!(read(&context, "query.has_armor_slot", &arguments), 0.0);
    }
}

#[test]
fn base_swing_query_reads_unmodified_duration_in_seconds() {
    let context = ActorTickContext::default();
    let duration =
        super::super::motion::ACTOR_SWING_TICKS as f32 * ACTOR_TICK_DURATION.as_secs_f32();
    assert_eq!(read(&context, "query.base_swing_duration", &[]), duration);
    assert_eq!(
        read(
            &context,
            "query.base_swing_duration",
            &[MolangValue::Number(0.0)]
        ),
        0.0
    );
}

#[test]
fn trade_tier_queries_read_their_own_metadata_keys() {
    let actor = crate::tests::actor_with_metadata(HashMap::from([
        (101, ActorMetadataValue::Int(3)),
        (102, ActorMetadataValue::Int(7)),
    ]));
    let input = ActorTickInput::default();
    let context = ActorTickContext::default();
    let inputs = QueryInputs {
        actor: &actor,
        input: &input,
        context: &context,
        anim_tick: 0,
        anim_time: None,
        swell_amount: None,
        life_tick: 0,
        finished: (false, false),
        state_time: 0.0,
        rest_pivots: None,
        bones: &[],
        bone_names: &[],
    };
    assert_eq!(named_query(&inputs, "query.trade_tier", &[]).number(), 3.0);
    assert_eq!(
        named_query(&inputs, "query.max_trade_tier", &[]).number(),
        7.0
    );
}

#[test]
fn position_reads_each_world_axis_and_rejects_others() {
    let context = ActorTickContext::default();
    for (axis, expected) in [
        (0.0, 1.0),
        (1.0, 2.0),
        (2.0, 3.0),
        (3.0, 0.0),
        (f32::NAN, 0.0),
    ] {
        assert_eq!(
            read(&context, "query.position", &[MolangValue::Number(axis)]),
            expected
        );
    }
    assert_eq!(read(&context, "query.position", &[]), 0.0);
    assert_eq!(
        read(
            &context,
            "query.position",
            &[MolangValue::Number(0.0), MolangValue::Number(1.0)]
        ),
        0.0
    );
}

#[test]
fn position_reads_the_native_player_origin() {
    let mut actor = crate::tests::actor_with_metadata(HashMap::new());
    actor.kind = protocol::ActorKind::Player {
        uuid: [0; 16],
        username: "fixture".into(),
    };
    actor.status.network_position_offset = protocol::PLAYER_NETWORK_OFFSET;
    let actual = read_actor(
        &actor,
        &ActorTickContext::default(),
        "query.position",
        &[MolangValue::Number(1.0)],
    );
    assert!((actual - (2.0 + protocol::PLAYER_NETWORK_OFFSET)).abs() < 1.0e-6);
}

#[test]
fn equipment_count_reads_worn_slots_independently_of_hands_and_models() {
    let mut context = ActorTickContext {
        main_hand: Some("fixture:held".into()),
        off_hand: Some("fixture:offhand".into()),
        ..Default::default()
    };
    assert_eq!(read(&context, "query.equipment_count", &[]), 0.0);
    for count in 1..=5 {
        context.equipment_count = count;
        assert_eq!(
            read(&context, "query.equipment_count", &[]),
            f32::from(count)
        );
    }
    context.main_hand = None;
    context.off_hand = None;
    assert_eq!(read(&context, "query.equipment_count", &[]), 5.0);
}

#[test]
fn item_name_lists_hold_dozens_of_names() {
    let context = ActorTickContext {
        main_hand: Some("minecraft:crossbow".into()),
        ..ActorTickContext::default()
    };
    let text = |value: &str| MolangValue::String(value.into());
    let any = |names: &[MolangValue]| read(&context, "query.is_item_name_any", names);
    let mut many = vec![text("slot.weapon.mainhand"), MolangValue::Number(0.0)];
    many.extend((0..77).map(|index| text(&format!("pack:item_{index}"))));
    assert_eq!(any(&many), 0.0);
    many.push(text("minecraft:crossbow"));
    assert_eq!(any(&many), 1.0);
}

#[test]
fn item_names_match_in_every_slot_an_actor_shows() {
    let text = |value: &str| MolangValue::String(value.into());
    let worn = |item: &str| crate::WornArmor {
        item: item.into(),
        fact: Default::default(),
        dye_rgb: None,
    };
    let mut slots = crate::SlotItems::default();
    slots.armor[0] = Some("pack:goggles".into());
    slots.hotbar[8] = Some("pack:scope".into());
    slots.inventory[2] = Some("pack:ammo".into());
    let remote = ActorTickContext {
        armor: [None, Some(worn("pack:vest")), None, None, None],
        ..ActorTickContext::default()
    };
    let local = ActorTickContext {
        slot_items: Some(slots.into()),
        ..remote.clone()
    };
    for (slot, index, item, by_local, by_remote) in [
        ("slot.armor.head", 0.0, "pack:goggles", 1.0, 0.0),
        ("slot.armor.chest", 0.0, "pack:vest", 0.0, 1.0),
        ("slot.hotbar", 8.0, "pack:scope", 1.0, 0.0),
        ("slot.hotbar", 0.0, "pack:scope", 0.0, 0.0),
        ("slot.hotbar", -1.0, "pack:scope", 0.0, 0.0),
        ("slot.hotbar", 9.0, "pack:scope", 0.0, 0.0),
        ("slot.inventory", 2.0, "pack:ammo", 1.0, 0.0),
    ] {
        for (context, expected) in [(&local, by_local), (&remote, by_remote)] {
            let arguments = [text(slot), MolangValue::Number(index), text(item)];
            assert_eq!(
                read(context, "query.is_item_name_any", &arguments),
                expected,
                "{slot} {index}"
            );
        }
    }
}

#[test]
fn first_person_reads_the_local_view() {
    for first_person in [false, true] {
        let context = ActorTickContext {
            is_local_first_person: first_person,
            ..ActorTickContext::default()
        };
        assert_eq!(
            read(&context, "query.is_first_person", &[]),
            f32::from(first_person)
        );
    }
}

#[test]
fn max_health_rounds_up() {
    let context = ActorTickContext::default();
    assert_eq!(read(&context, "query.max_health", &[]), 0.0);
    for (max, expected) in [(19.5, 20.0), (20.0, 20.0), (20.1, 21.0)] {
        let mut actor = crate::tests::actor_with_metadata(HashMap::new());
        actor.attributes.insert(
            "minecraft:health".into(),
            protocol::ActorAttribute {
                name: "minecraft:health".into(),
                min: 0.0,
                max,
                current: 1.0,
                default: None,
                modifiers: Arc::from([]),
            },
        );
        assert_eq!(
            read_actor(&actor, &context, "query.max_health", &[]),
            expected,
            "{max}"
        );
    }
}

#[test]
fn owner_identifiers_match_until_an_argument_is_no_string() {
    let text = |value: &str| MolangValue::String(value.into());
    let context = ActorTickContext::default();
    let mut actor = crate::tests::actor_with_metadata(HashMap::new());
    actor.kind = protocol::ActorKind::Entity {
        identifier: "minecraft:pig".into(),
    };
    let any = |actor: &TestActor, arguments: &[MolangValue]| {
        read_actor(actor, &context, "query.is_owner_identifier_any", arguments)
    };
    let (pig, player) = (text("minecraft:pig"), text("minecraft:player"));
    assert_eq!(any(&actor, &[player.clone(), pig.clone()]), 1.0);
    assert_eq!(any(&actor, std::slice::from_ref(&player)), 0.0);
    assert_eq!(any(&actor, &[]), 0.0);
    assert_eq!(any(&actor, &[MolangValue::Number(1.0), pig.clone()]), 0.0);
    actor.kind = protocol::ActorKind::Player {
        uuid: [0; 16],
        username: "fixture".into(),
    };
    assert_eq!(any(&actor, &[pig, player]), 1.0);
}

#[test]
fn headgear_reads_any_nonempty_head_stack_and_prefers_local_slots() {
    let mut context = ActorTickContext::default();
    let query = |context: &ActorTickContext| read(context, "query.has_head_gear", &[]);
    for name in [
        "minecraft:iron_helmet",
        "minecraft:carved_pumpkin",
        "minecraft:zombie_head",
        "pack:crown",
        "minecraft:stone",
    ] {
        context.armor[0] = Some(WornArmor {
            item: name.into(),
            fact: Default::default(),
            dye_rgb: None,
        });
        assert_eq!(query(&context), 1.0, "{name}");
    }
    context.slot_items = Some(Arc::default());
    assert_eq!(query(&context), 0.0);
    context.armor.swap(0, 1);
    let mut local = SlotItems::default();
    local.armor[0] = Some("pack:visor".into());
    context.slot_items = Some(Arc::new(local));
    assert_eq!(query(&context), 1.0);
    context.slot_items = None;
    assert_eq!(query(&context), 0.0);
    context.armor[0] = Some(WornArmor {
        item: assets::facts::block::AIR_IDENTIFIER.into(),
        fact: Default::default(),
        dye_rgb: None,
    });
    assert_eq!(query(&context), 0.0);
}

#[test]
fn relative_block_tag_query_uses_the_actor_evaluator() {
    #[derive(Debug)]
    struct Blocks;
    impl crate::ActorBlockTags for Blocks {
        fn has_tag(&self, position: [i32; 3], tag: &str) -> bool {
            position == [-1, 1, 3] && tag == "example:hot"
        }
    }
    let blocks: std::sync::Arc<dyn crate::ActorBlockTags> = std::sync::Arc::new(Blocks);
    let context = ActorTickContext {
        block_tags: Some(std::sync::Arc::downgrade(&blocks)),
        ..Default::default()
    };
    let query = |tags: &[MolangValue]| {
        let mut args = [-2.5, -1.0, -0.25].map(MolangValue::Number).to_vec();
        args.extend_from_slice(tags);
        read(&context, "query.relative_block_has_any_tag", &args)
    };
    assert_eq!(query(&[]), 0.0);
    let hot = MolangValue::String("example:hot".into());
    assert_eq!(
        query(&[MolangValue::String("cold".into()), hot.clone()]),
        1.0
    );
    assert_eq!(query(&[MolangValue::Number(0.0), hot.clone()]), 0.0);
    drop(blocks);
    assert_eq!(query(&[hot]), 0.0);
    assert_eq!(
        Q::RelativeBlockHasAnyTag.descriptor().handler,
        MolangQueryHandler::Evaluator
    );
}

#[test]
fn player_queries_read_both_flag_words_and_independent_variant_fields() {
    let mut actor = crate::tests::actor_with_metadata(HashMap::new());
    actor.kind = ActorKind::Player {
        uuid: [0; 16],
        username: "Fixture".into(),
    };
    let context = ActorTickContext::default();
    for descriptor in assets::MOLANG_QUERY_DESCRIPTORS {
        let MolangQueryHandler::Flag(bit) = descriptor.handler else {
            continue;
        };
        let (key, value) = if bit < 64 {
            (ActorDataKey::Flags, ActorMetadataValue::Flags(1 << bit))
        } else {
            (
                ActorDataKey::FlagsTwo,
                ActorMetadataValue::FlagsExtended(1 << (bit - 64)),
            )
        };
        actor.metadata.insert(key.wire_value(), value);
        assert_eq!(
            read_actor(&actor, &context, descriptor.name, &[]),
            1.0,
            "{}",
            descriptor.name
        );
        actor.metadata.remove(&key.wire_value());
        assert_eq!(
            read_actor(&actor, &context, descriptor.name, &[]),
            0.0,
            "{}",
            descriptor.name
        );
    }
    for (key, value) in [
        (ActorDataKey::Variant, 21),
        (ActorDataKey::MarkVariant, 43),
        (ActorDataKey::SkinID, 65),
    ] {
        actor
            .metadata
            .insert(key.wire_value(), ActorMetadataValue::Int(value));
    }
    assert_eq!(read_actor(&actor, &context, "query.variant", &[]), 21.0);
    assert_eq!(
        read_actor(&actor, &context, "query.mark_variant", &[]),
        43.0
    );
    assert_eq!(read_actor(&actor, &context, "query.skin_id", &[]), 65.0);
}
