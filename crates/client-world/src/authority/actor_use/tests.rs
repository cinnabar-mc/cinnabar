use super::*;
use protocol::{
    ActorIdentifier, ActorIdentifierRegistry, BaseGameVersion, ItemComponents, ItemNbtEdit,
    ItemRegistryEntry, NetworkItemStack,
};
use protocol_ids::ActorFlag;
use sha2::{Digest, Sha256};

const LOCAL: u64 = 1;
const TARGET: u64 = 8;

/// Custom items whose components take the interact button, with and without a text.
const LABELLED: &str = "fixture:labelled";
const UNLABELLED: &str = "fixture:unlabelled";

/// Every retail item, the written book the retail list omits, and the custom items.
fn registry() -> Arc<[ItemRegistryEntry]> {
    let retail = protocol::vanilla_item_registry();
    let extra = [
        ("minecraft:written_book", None),
        (LABELLED, Some(true)),
        (UNLABELLED, Some(false)),
    ];
    let extra = extra
        .into_iter()
        .zip(30_000..)
        .map(|((identifier, interact_text), network_id)| {
            let mut entry = retail[0].clone();
            entry.identifier = identifier.into();
            entry.network_id = network_id;
            entry.components = interact_text.map(|text| {
                Arc::new(ItemComponents {
                    interact_text: Some(text),
                    ..Default::default()
                })
            });
            entry
        });
    retail.iter().cloned().chain(extra).collect()
}

/// One session holding every [`registry`] item, with ordered events applied as they arrive.
struct Fixture {
    authority: WorldAuthority,
    sequence: u64,
}

impl Fixture {
    fn new() -> Self {
        let mut authority = WorldAuthority::new(
            WorldBootstrap {
                local_player_unique_id: 1,
                local_player_runtime_id: LOCAL,
                dimension: 0,
                player_position: [0.0; 3],
                world_spawn_position: [0; 3],
                air_network_id: 0,
                block_network_ids_are_hashes: false,
            },
            Arc::new(RuntimeAssets::diagnostic()),
            None,
            [0.0; 3],
            None,
        );
        assert!(authority.seed_item_registry(protocol::ItemRegistryEvent {
            entries: registry(),
        }));
        Self {
            authority,
            sequence: 0,
        }
    }

    fn apply(&mut self, event: ActorEvent) {
        self.sequence += 1;
        self.authority
            .apply_ordered_event(WorldEvent::Actor(event), Some(self.sequence))
            .unwrap();
    }

    /// Replaces the target with one of `kind` carrying `metadata`.
    fn spawn(&mut self, kind: ActorKind, metadata: &[(ActorDataKey, ActorMetadataValue)]) {
        self.apply(ActorEvent::Spawn(ActorSpawnEvent {
            dimension: self.authority.current_dimension(),
            unique_id: 80,
            runtime_id: TARGET,
            kind,
            position: [0.0, 64.0, 0.0],
            velocity: [0.0; 3],
            pitch: 0.0,
            yaw: 0.0,
            head_yaw: 0.0,
            body_yaw: 0.0,
            held_item: NetworkItemStack::empty(),
            metadata: synced(metadata),
            attributes: [].into(),
            properties: [].into(),
            links: [].into(),
        }));
    }

    /// Syncs data to the local player, as the server does for the actor it looks at.
    fn offer(&mut self, key: ActorDataKey, value: ActorMetadataValue) {
        self.apply(ActorEvent::Metadata(ActorMetadataUpdateEvent {
            dimension: self.authority.current_dimension(),
            runtime_id: LOCAL,
            metadata: synced(&[(key, value)]),
            properties: [].into(),
            tick: 0,
        }));
    }

    /// Decides a use of `held` on the target.
    fn decide(&self, held: &VerifiedNetworkItemStack) -> ActorUseDecision {
        let actor = self.authority.actor(TARGET).unwrap();
        self.authority.actor_use(actor, held)
    }

    fn use_with(&self, held: &VerifiedNetworkItemStack) -> ActorUseOutcome {
        self.decide(held).outcome
    }

    /// Uses `held` on the target and commits it as sent.
    fn send_use(&mut self, held: &VerifiedNetworkItemStack) {
        let decision = self.decide(held);
        self.authority.commit_actor_use(decision);
    }

    /// Runs a tick that hovers no actor while `held` is held.
    fn hover_nothing(&mut self, held: &VerifiedNetworkItemStack) {
        self.authority.refresh_interact_text(held.network_id());
    }

    /// Uses a snowball on a freshly spawned `identifier`.
    fn throw_at(&mut self, identifier: &str) -> ActorUseOutcome {
        self.spawn(entity(identifier), &[]);
        self.use_with(&stack("minecraft:snowball"))
    }
}

fn synced(metadata: &[(ActorDataKey, ActorMetadataValue)]) -> Arc<[ActorMetadata]> {
    metadata
        .iter()
        .map(|(key, value)| ActorMetadata {
            key: key.wire_value(),
            value: value.clone(),
        })
        .collect()
}

fn entity(identifier: &str) -> ActorKind {
    ActorKind::Entity {
        identifier: identifier.into(),
    }
}

fn text(value: &str) -> ActorMetadataValue {
    ActorMetadataValue::String(value.into())
}

/// One [`registry`] item carrying `extra_data`.
fn stack_with(identifier: &str, extra_data: Arc<[u8]>) -> VerifiedNetworkItemStack {
    let network_id = registry()
        .iter()
        .find(|entry| entry.identifier.as_ref() == identifier)
        .unwrap()
        .network_id;
    let digest: [u8; 32] = Sha256::digest(&extra_data).into();
    VerifiedNetworkItemStack::try_new(
        NetworkItemStack {
            network_id,
            count: 1,
            stack_network_id: 5,
            nbt_digest: digest,
            extra_data,
            ..NetworkItemStack::empty()
        },
        digest,
    )
    .unwrap()
}

fn stack(identifier: &str) -> VerifiedNetworkItemStack {
    stack_with(identifier, [].into())
}

/// A name tag that would rename the actor it is used on.
fn named_tag() -> VerifiedNetworkItemStack {
    let edit = ItemNbtEdit {
        custom_name: Some(Some("Dinnerbone".into())),
        ..Default::default()
    };
    stack_with(
        "minecraft:name_tag",
        protocol::edit_item_extra(&[], &edit).unwrap(),
    )
}

/// A throwable must leave the hand at any mob the server offers no interaction for, whatever
/// its behavior components allow on the server.
#[test]
fn actors_without_a_server_offer_leave_the_press_to_the_held_item() {
    let mut fixture = Fixture::new();
    for identifier in [
        "minecraft:zombie",
        "minecraft:skeleton",
        "minecraft:cow",
        "minecraft:sheep",
        "minecraft:wolf",
        "minecraft:horse",
        "minecraft:iron_golem",
        "minecraft:happy_ghast",
        "minecraft:boat",
        "minecraft:chest_boat",
        "minecraft:minecart",
        "minecraft:chest_minecart",
        "minecraft:piglin",
        "minecraft:leash_knot",
        "minecraft:zombie_villager_v2",
    ] {
        assert_eq!(
            fixture.throw_at(identifier),
            ActorUseOutcome::UsesItem,
            "{identifier}"
        );
    }
    let player = ActorKind::Player {
        uuid: [7; 16],
        username: "target".into(),
    };
    fixture.spawn(player, &[]);
    for item in [
        "minecraft:snowball",
        "minecraft:egg",
        "minecraft:ender_pearl",
        "minecraft:splash_potion",
        "minecraft:bow",
    ] {
        assert_eq!(
            fixture.use_with(&stack(item)),
            ActorUseOutcome::UsesItem,
            "{item}"
        );
    }
}

/// The server's interact text takes the press while an actor is hovered, until it is
/// withdrawn; malformed updates are counted and change nothing.
#[test]
fn a_server_offer_takes_the_press_until_it_is_withdrawn() {
    let mut fixture = Fixture::new();
    fixture.offer(
        ActorDataKey::InteractText,
        text("action.interact.ride.horse"),
    );
    for identifier in [
        "minecraft:horse",
        "minecraft:zombie",
        "minecraft:villager_v2",
    ] {
        assert_eq!(
            fixture.throw_at(identifier),
            ActorUseOutcome::Interacts,
            "{identifier}"
        );
    }
    fixture.offer(ActorDataKey::InteractText, ActorMetadataValue::Int(0));
    fixture.offer(ActorDataKey::CanRideTarget, ActorMetadataValue::Int(1));
    assert_eq!(fixture.authority.local.server_offer.odd_values, 2);
    assert_eq!(
        fixture.throw_at("minecraft:horse"),
        ActorUseOutcome::Interacts
    );
    fixture.offer(ActorDataKey::InteractText, text(""));
    assert_eq!(
        fixture.throw_at("minecraft:horse"),
        ActorUseOutcome::UsesItem
    );
}

/// Looking from a horse through empty air to a cow must not keep the horse's offer, which the
/// server repeats only when it changes.
#[test]
fn an_offer_ends_on_the_first_tick_that_hovers_nothing() {
    let mut fixture = Fixture::new();
    let snowball = stack("minecraft:snowball");
    fixture.offer(
        ActorDataKey::InteractText,
        text("action.interact.ride.horse"),
    );
    assert_eq!(
        fixture.throw_at("minecraft:horse"),
        ActorUseOutcome::Interacts
    );
    fixture.hover_nothing(&snowball);
    assert_eq!(fixture.throw_at("minecraft:cow"), ActorUseOutcome::UsesItem);

    // The offer outlives the dimension that made it, so only such a tick ends it there too.
    fixture.offer(
        ActorDataKey::InteractText,
        text("action.interact.ride.horse"),
    );
    fixture.sequence += 1;
    fixture.authority.reset_dimension(fixture.sequence, 1);
    fixture.hover_nothing(&snowball);
    assert_eq!(fixture.throw_at("minecraft:cow"), ActorUseOutcome::UsesItem);
}

/// A tick that hovers nothing gives books, maps and custom button items their own text, which
/// then takes a press on a mob.
#[test]
fn a_held_item_sets_its_own_interact_text_while_nothing_is_hovered() {
    let mut fixture = Fixture::new();
    fixture.spawn(entity("minecraft:cow"), &[]);
    let snowball = stack("minecraft:snowball");
    for identifier in [
        "minecraft:writable_book",
        "minecraft:written_book",
        "minecraft:empty_map",
        LABELLED,
    ] {
        let held = stack(identifier);
        fixture.hover_nothing(&held);
        for _ in 0..2 {
            assert_eq!(
                fixture.use_with(&held),
                ActorUseOutcome::Interacts,
                "{identifier}"
            );
            fixture.hover_nothing(&held);
        }
        fixture.hover_nothing(&snowball);
        assert_eq!(
            fixture.use_with(&held),
            ActorUseOutcome::UsesItem,
            "{identifier}"
        );
    }
}

/// An item that takes the interact button without a text of its own changes nothing.
#[test]
fn a_held_item_without_its_own_interact_text_leaves_the_current_one() {
    for identifier in [
        "minecraft:carrot_on_a_stick",
        "minecraft:warped_fungus_on_a_stick",
        UNLABELLED,
    ] {
        let mut fixture = Fixture::new();
        fixture.spawn(entity("minecraft:cow"), &[]);
        let held = stack(identifier);
        fixture.hover_nothing(&held);
        assert_eq!(
            fixture.use_with(&held),
            ActorUseOutcome::UsesItem,
            "{identifier}"
        );
        fixture.offer(ActorDataKey::InteractText, text("action.interact.milk"));
        fixture.hover_nothing(&held);
        assert_eq!(
            fixture.use_with(&held),
            ActorUseOutcome::Interacts,
            "{identifier}"
        );
    }
}

/// These classes keep the held item from being used on them even when they offer nothing.
#[test]
fn classes_that_prevent_default_interaction_block_the_held_item() {
    let mut fixture = Fixture::new();
    for identifier in [
        "minecraft:agent",
        "minecraft:armor_stand",
        "minecraft:npc",
        "minecraft:tripod_camera",
        "minecraft:villager",
        "minecraft:villager_v2",
        "minecraft:wandering_trader",
        "villager_v2",
        "armor_stand",
    ] {
        assert_eq!(
            fixture.throw_at(identifier),
            ActorUseOutcome::Blocked,
            "{identifier}"
        );
    }
}

#[test]
fn only_a_sleeping_villager_v2_interacts_without_an_offer() {
    let mut fixture = Fixture::new();
    let sleeping = ActorFlag::Sleeping.wire_value();
    let asleep = [(
        ActorDataKey::FlagsTwo,
        ActorMetadataValue::FlagsExtended(1 << (sleeping - 64)),
    )];
    for (identifier, expected) in [
        ("minecraft:villager_v2", ActorUseOutcome::Interacts),
        ("minecraft:villager", ActorUseOutcome::Blocked),
        ("minecraft:fox", ActorUseOutcome::UsesItem),
    ] {
        fixture.spawn(entity(identifier), &asleep);
        assert_eq!(
            fixture.use_with(&stack("minecraft:snowball")),
            expected,
            "{identifier}"
        );
    }
}

/// Piglins never read the server's text, so gold and throwables are used on them regardless.
#[test]
fn piglins_ignore_the_servers_interact_text() {
    let mut fixture = Fixture::new();
    fixture.offer(ActorDataKey::InteractText, text("action.interact.barter"));
    for identifier in ["minecraft:piglin", "minecraft:piglin_brute"] {
        assert_eq!(
            fixture.throw_at(identifier),
            ActorUseOutcome::UsesItem,
            "{identifier}"
        );
    }
}

/// A ridable actor without interact text blocks one press, until the server offers it again.
#[test]
fn a_ride_offer_without_text_blocks_the_held_item_once() {
    let mut fixture = Fixture::new();
    fixture.offer(ActorDataKey::CanRideTarget, ActorMetadataValue::Byte(1));
    assert_eq!(fixture.throw_at("minecraft:pig"), ActorUseOutcome::Blocked);
    fixture.send_use(&stack("minecraft:snowball"));
    assert_eq!(fixture.throw_at("minecraft:pig"), ActorUseOutcome::UsesItem);
    fixture.offer(ActorDataKey::CanRideTarget, ActorMetadataValue::Byte(1));
    assert_eq!(fixture.throw_at("minecraft:pig"), ActorUseOutcome::Blocked);
    fixture.offer(ActorDataKey::CanRideTarget, ActorMetadataValue::Byte(0));
    assert_eq!(fixture.throw_at("minecraft:pig"), ActorUseOutcome::UsesItem);
}

/// A class that answers before the base interaction leaves the ride offer for the next actor.
#[test]
fn only_the_base_interaction_withdraws_the_ride_offer() {
    let sleeping = ActorFlag::Sleeping.wire_value();
    let asleep = [(
        ActorDataKey::FlagsTwo,
        ActorMetadataValue::FlagsExtended(1 << (sleeping - 64)),
    )];
    let nameable = [(ActorDataKey::AlwaysShowNameTag, ActorMetadataValue::Byte(0))];
    let plain: &[(ActorDataKey, ActorMetadataValue)] = &[];
    let (old, new) = ([1, 21, 89], [1, 21, 90]);
    let (snowball, tag) = (stack("minecraft:snowball"), named_tag());
    for (identifier, metadata, held, version, withdraws) in [
        ("minecraft:cow", plain, &snowball, new, true),
        ("minecraft:piglin", plain, &snowball, new, false),
        ("minecraft:piglin", &nameable, &snowball, new, false),
        ("minecraft:piglin", &nameable, &tag, new, true),
        ("minecraft:villager_v2", plain, &snowball, new, true),
        ("minecraft:villager_v2", &asleep, &snowball, new, false),
        ("minecraft:leash_knot", plain, &snowball, new, true),
        ("minecraft:leash_knot", plain, &snowball, old, false),
    ] {
        let mut fixture = Fixture::new();
        let version = BaseGameVersion::Version(version);
        fixture.authority.set_base_game_version(version);
        fixture.offer(ActorDataKey::CanRideTarget, ActorMetadataValue::Byte(1));
        fixture.spawn(entity(identifier), metadata);
        fixture.send_use(held);
        assert_eq!(
            fixture.throw_at("minecraft:pig") == ActorUseOutcome::UsesItem,
            withdraws,
            "{identifier} {metadata:?} {version:?}"
        );
    }
}

#[test]
fn a_named_name_tag_interacts_once_the_name_setting_was_synced() {
    let mut fixture = Fixture::new();
    let named = named_tag();
    for (setting, expected) in [
        (None, ActorUseOutcome::UsesItem),
        (Some(-1), ActorUseOutcome::UsesItem),
        (Some(0), ActorUseOutcome::Interacts),
        (Some(1), ActorUseOutcome::Interacts),
    ] {
        let metadata = setting.map(|setting| {
            (
                ActorDataKey::AlwaysShowNameTag,
                ActorMetadataValue::Byte(setting),
            )
        });
        fixture.spawn(entity("minecraft:cow"), metadata.as_slice());
        assert_eq!(fixture.use_with(&named), expected, "{setting:?}");
        assert_eq!(
            fixture.use_with(&stack("minecraft:name_tag")),
            ActorUseOutcome::UsesItem,
            "an unnamed tag offers nothing"
        );
    }
}

/// A rod is cast through an interaction, but not at an actor that prevents it.
#[test]
fn a_fishing_rod_is_used_even_when_the_actor_interacts() {
    let mut fixture = Fixture::new();
    let rod = stack("minecraft:fishing_rod");
    fixture.offer(
        ActorDataKey::InteractText,
        text("action.interact.ride.boat"),
    );
    fixture.spawn(entity("minecraft:boat"), &[]);
    assert_eq!(fixture.use_with(&rod), ActorUseOutcome::UsesItem);
    fixture.spawn(entity("minecraft:villager_v2"), &[]);
    assert_eq!(fixture.use_with(&rod), ActorUseOutcome::Blocked);
}

#[test]
fn leash_knots_always_interact_on_levels_pinned_before_the_offer() {
    let mut fixture = Fixture::new();
    for (version, expected) in [
        (
            BaseGameVersion::Version([1, 21, 89]),
            ActorUseOutcome::Interacts,
        ),
        (
            BaseGameVersion::Version([1, 21, 90]),
            ActorUseOutcome::UsesItem,
        ),
        (BaseGameVersion::Any, ActorUseOutcome::UsesItem),
    ] {
        fixture.authority.set_base_game_version(version);
        assert_eq!(
            fixture.throw_at("minecraft:leash_knot"),
            expected,
            "{version:?}"
        );
    }
}

/// A custom actor is built as its declared base, or as a plain mob without a known one.
#[test]
fn custom_actors_follow_the_class_of_their_declared_base() {
    let mut fixture = Fixture::new();
    let declared = |name: &str, base: &str| ActorIdentifier {
        identifier: name.into(),
        base_identifier: base.into(),
    };
    fixture.apply(ActorEvent::Identifiers(ActorIdentifierRegistry {
        entries: [
            declared("fixture:shopkeeper", "minecraft:npc"),
            declared("fixture:mount", ""),
            declared("fixture:unknown", "fixture:missing"),
        ]
        .into(),
        skipped: 0,
    }));
    for (identifier, expected) in [
        ("fixture:shopkeeper", ActorUseOutcome::Blocked),
        ("fixture:mount", ActorUseOutcome::UsesItem),
        ("fixture:unknown", ActorUseOutcome::UsesItem),
    ] {
        assert_eq!(fixture.throw_at(identifier), expected, "{identifier}");
    }
}
