//! Gathers what an actor wears and holds from the world stream (and, for the local player, the
//! client-owned inventory) into runtime input.

use actor_animation::AttachableAnimationInput;
use assets::ItemVisualRoute;
use assets::facts::FISHING_ROD_IDENTIFIER;
use chunk_pipeline::WorldStream;
use client_world::{ActorArmorSnapshot, CanonicalItemStack};
use protocol::ActorHandedness;

use super::super::viewmodel::stack_block_visual_id;
use super::runtime::{ActorEquipmentInput, HeldKind, WornItem};
use client_ui::ui_runtime::UiRuntime;

/// The vanilla `item_texture.json` cast texture is the second fishing-rod variant.
const FISHING_ROD_CAST_METADATA: u32 = 1;

impl ActorEquipmentInput {
    /// Carries owner identity and complete equipment into attachable queries while retaining timing.
    pub fn attachable_input<'a>(
        &'a self,
        timing: AttachableAnimationInput<'a>,
    ) -> AttachableAnimationInput<'a> {
        AttachableAnimationInput {
            is_local_player: self.is_local_player,
            owner_main_hand: self.main.as_ref().map(|item| item.identifier.as_ref()),
            owner_off_hand: self.off.as_ref().map(|item| item.identifier.as_ref()),
            ..timing
        }
    }
}

/// Shares the drawable-stack gate between full equipment and identifier-only pose queries.
fn worn_identifier(item: &CanonicalItemStack) -> Option<&std::sync::Arc<str>> {
    item.identifier
        .as_ref()
        .filter(|_| !item.identity.is_empty())
}

/// A drawable worn item, or `None` for an empty or unresolved stack.
pub(super) fn worn_item(
    item: &CanonicalItemStack,
    dye_rgb: Option<u32>,
    use_facts: client_world::EffectiveItemUse,
    fishing_rod_cast: bool,
) -> Option<WornItem> {
    let identifier = worn_identifier(item)?;
    Some(WornItem {
        trim: item.trim.clone(),
        map_id: item.map_id,
        shield_pattern: item.shield_pattern.clone(),
        charged_projectile: item
            .charged_projectile
            .as_ref()
            .map(|_| item.charged_projectile_role),
        use_facts,
        grip: item.grip,
        identifier: std::sync::Arc::clone(identifier),
        metadata: if fishing_rod_cast && identifier.as_ref() == FISHING_ROD_IDENTIFIER {
            FISHING_ROD_CAST_METADATA
        } else {
            item.identity.metadata
        },
        damage: item.damage,
        kind: match item.visual {
            ItemVisualRoute::BlockItem(visual) => HeldKind::Block(visual.0),
            _ => HeldKind::Sprite,
        },
        dye_rgb,
        enchanted: item.enchanted,
        glint: item.glint,
        variant: (&item.identity).into(),
    })
}

/// Like [`worn_item`], drawing a stack with a retained block as vanilla builds it: a descriptor
/// with a block runtime id takes its block from the palette, whatever its aux value.
fn stream_worn_item(
    stream: &WorldStream,
    item: &CanonicalItemStack,
    dye_rgb: Option<u32>,
    use_facts: client_world::EffectiveItemUse,
    fishing_rod_cast: bool,
) -> Option<WornItem> {
    let mut worn = worn_item(item, dye_rgb, use_facts, fishing_rod_cast)?;
    if let ItemVisualRoute::RetainedBlock { block_runtime_id } = item.visual {
        worn.kind = retained_block_kind(stream, &worn.identifier, block_runtime_id);
    }
    Some(worn)
}

/// Holds a retained block as the state it names, keeping the item's own art for the states the
/// carried art cannot draw. An item drawn flat at its base value stays flat.
fn retained_block_kind(stream: &WorldStream, identifier: &str, block_runtime_id: i32) -> HeldKind {
    let state = stack_block_visual_id(stream, stream.runtime_assets(), block_runtime_id);
    match stream.authority().named_item_visual(identifier, 0) {
        ItemVisualRoute::Compiled(_) => HeldKind::Sprite,
        ItemVisualRoute::BlockItem(item) => HeldKind::RetainedBlock {
            state,
            item: Some(item.0),
        },
        _ => HeldKind::RetainedBlock { state, item: None },
    }
}

/// Preserves the armor dye and leaves hand-only use and casting facts unset.
fn armor_piece(stream: &WorldStream, piece: &client_world::ActorArmorPiece) -> Option<WornItem> {
    stream_worn_item(
        stream,
        &piece.item,
        piece.dye_rgb,
        Default::default(),
        false,
    )
}

fn armor_slots(stream: &WorldStream, armor: Option<&ActorArmorSnapshot>) -> [Option<WornItem>; 4] {
    let Some(armor) = armor else {
        return [None, None, None, None];
    };
    let pieces = armor.pieces();
    std::array::from_fn(|index| armor_piece(stream, pieces[index]))
}

/// Resolves only the replicated slot needing a second raster pass. A plain stack
/// needs neither its block palette lookup nor any of its owner's other items.
pub(crate) fn remote_decoration(
    stream: &WorldStream,
    runtime_id: u64,
    layer: u8,
) -> Option<WornItem> {
    let plain = |item: &CanonicalItemStack| item.trim.is_none() && item.shield_pattern.is_none();
    let hand = match layer {
        super::LAYER_MAIN_HAND => ActorHandedness::Right,
        super::LAYER_OFF_HAND => ActorHandedness::Left,
        _ => {
            let slot = super::armor_slot_index(layer)?;
            let piece = stream.authority().actor_armor(runtime_id)?.pieces()[slot];
            if plain(&piece.item) {
                return None;
            }
            return armor_piece(stream, piece);
        }
    };
    let item = &stream
        .authority()
        .actor_equipment_in_hand(runtime_id, hand)?
        .item;
    if plain(item) {
        return None;
    }
    remote_held(stream, item, runtime_id)
}

/// Resolves a replicated hand with the active registry and cast texture.
fn remote_held(
    stream: &WorldStream,
    item: &CanonicalItemStack,
    runtime_id: u64,
) -> Option<WornItem> {
    let cast = worn_identifier(item)?.as_ref() == FISHING_ROD_IDENTIFIER
        && fishing_rod_cast(stream, runtime_id);
    stream_worn_item(
        stream,
        item,
        None,
        stream
            .authority()
            .item_use_profile(item.identity.network_id),
        cast,
    )
}

/// Selects cast artwork while the actor owns a tracked hook.
fn fishing_rod_cast(stream: &WorldStream, runtime_id: u64) -> bool {
    stream
        .authority()
        .actor(runtime_id)
        .is_some_and(|actor| stream.authority().has_fishing_hook(actor.unique_id))
}

/// Borrows the hand identifier that `remote_input` would select without resolving its artwork.
pub(crate) fn remote_hand_identifier(
    stream: &WorldStream,
    runtime_id: u64,
    hand: ActorHandedness,
) -> Option<&str> {
    let held = stream
        .authority()
        .actor_equipment_in_hand(runtime_id, hand)?;
    worn_identifier(&held.item).map(AsRef::as_ref)
}

/// Borrows one set of slots for both the empty-equipment check and the actual draw.
pub(crate) struct RemoteEquipment<'a> {
    stream: &'a WorldStream,
    id: u64,
    main: Option<&'a CanonicalItemStack>,
    off: Option<&'a CanonicalItemStack>,
    armor: Option<&'a ActorArmorSnapshot>,
}

impl<'a> RemoteEquipment<'a> {
    /// Defers palette and use-profile resolution until the slots are drawn.
    pub(crate) fn new(stream: &'a WorldStream, id: u64) -> Self {
        let held = |hand| {
            stream
                .authority()
                .actor_equipment_in_hand(id, hand)
                .map(|slot| &slot.item)
        };
        Self {
            stream,
            id,
            main: held(ActorHandedness::Right),
            off: held(ActorHandedness::Left),
            armor: stream.authority().actor_armor(id),
        }
    }

    /// Includes body equipment as well as humanoid armor and both hands.
    pub(crate) fn drawable(&self) -> bool {
        self.main.and_then(worn_identifier).is_some()
            || self.off.and_then(worn_identifier).is_some()
            || self.armor.is_some_and(|armor| {
                armor
                    .pieces()
                    .iter()
                    .any(|piece| worn_identifier(&piece.item).is_some())
            })
    }

    /// Resolves the borrowed slots against their original owner's current registry and pose.
    pub(crate) fn input(self) -> ActorEquipmentInput {
        let held = |item| remote_held(self.stream, item, self.id);
        let actor = self.stream.authority().actor(self.id);
        ActorEquipmentInput {
            is_local_player: false,
            main: self.main.and_then(held),
            off: self.off.and_then(held),
            armor: armor_slots(self.stream, self.armor),
            body: self
                .armor
                .and_then(|armor| armor_piece(self.stream, &armor.body)),
            sneaking: actor.is_some_and(|actor| actor.is_sneaking()),
            sleeping: actor.is_some_and(|actor| actor.is_sleeping()),
            java: None,
        }
    }
}

/// A remote actor's equipment from its replicated equipment and armor events.
pub fn remote_input(stream: &WorldStream, runtime_id: u64) -> ActorEquipmentInput {
    RemoteEquipment::new(stream, runtime_id).input()
}

/// Everything [`local_input`] reads besides the stacks: the registry and asset generations that
/// resolve them, and the actor facts it copies.
#[derive(PartialEq)]
struct LocalInputFacts {
    ui: bool,
    /// Addresses of the item generation and runtime assets, kept alive by the cache.
    item_generation: usize,
    assets: usize,
    /// The palette retained-block stacks resolve their block through.
    palette: client_world::BlockPaletteIdentity,
    fishing_rod_cast: bool,
    sneaking: bool,
    sleeping: bool,
}

/// The last local equipment input with the stacks and facts it was built from. Holding the
/// generation and asset `Arc`s keeps their addresses from being reused while the key names them.
#[derive(Default)]
pub struct LocalInputCache {
    entry: Option<(
        [Option<protocol::NetworkItemStack>; 6],
        LocalInputFacts,
        std::sync::Arc<ActorEquipmentInput>,
    )>,
    _owners: Option<(std::sync::Arc<()>, std::sync::Arc<assets::RuntimeAssets>)>,
    /// Inputs reused since the cache was created.
    #[cfg(test)]
    hits: u64,
}

/// [`local_input`], reusing the previous result while every stack, generation and actor fact it
/// reads is unchanged. Debug and test builds rebuild every reused input and compare them.
pub fn local_input_cached(
    cache: &mut LocalInputCache,
    player_runtime: &player_state::PlayerState,
    stream: &WorldStream,
    ui: Option<&UiRuntime>,
    runtime_id: u64,
) -> std::sync::Arc<ActorEquipmentInput> {
    use inventory::inventory_ledger::InventoryTarget;
    let actor = stream.authority().actor(runtime_id);
    let ledger = ui.map(|ui| ui.inventory_ledger(player_runtime));
    let target = |target| ledger.and_then(|ledger| ledger.target_stack(target));
    let stacks = [
        ui.and_then(|_| player_runtime.selected_stack()),
        target(InventoryTarget::Offhand),
        target(InventoryTarget::Armor(0)),
        target(InventoryTarget::Armor(1)),
        target(InventoryTarget::Armor(2)),
        target(InventoryTarget::Armor(3)),
    ];
    let generation = stream.authority().item_presentation_generation();
    let runtime_assets = stream.runtime_assets();
    let facts = LocalInputFacts {
        ui: ui.is_some(),
        item_generation: std::sync::Arc::as_ptr(generation) as usize,
        assets: std::sync::Arc::as_ptr(runtime_assets) as usize,
        palette: stream.authority().block_palette_identity(),
        fishing_rod_cast: fishing_rod_cast(stream, runtime_id),
        sneaking: actor.is_some_and(|actor| actor.is_sneaking()),
        sleeping: actor.is_some_and(|actor| actor.is_sleeping()),
    };
    if let Some((cached_stacks, cached_facts, input)) = &cache.entry
        && *cached_facts == facts
        && cached_stacks
            .iter()
            .zip(stacks)
            .all(|(cached, current)| cached.as_ref() == current)
    {
        #[cfg(any(test, debug_assertions))]
        {
            let fresh = local_input(player_runtime, stream, ui, runtime_id);
            assert!(
                crate::reuse_check::same_debug(input, &fresh),
                "a reused local equipment input must match a fresh one: {input:?} != {fresh:?}"
            );
        }
        #[cfg(test)]
        {
            cache.hits += 1;
        }
        return std::sync::Arc::clone(input);
    }
    let input = std::sync::Arc::new(local_input(player_runtime, stream, ui, runtime_id));
    cache._owners = Some((
        std::sync::Arc::clone(generation),
        std::sync::Arc::clone(runtime_assets),
    ));
    cache.entry = Some((
        stacks.map(|stack| stack.cloned()),
        facts,
        std::sync::Arc::clone(&input),
    ));
    input
}

/// The local player's equipment, all from its own containers as vanilla draws it: the selected
/// hotbar stack, the offhand (window 119) and the armor (window 120).
pub fn local_input(
    player_runtime: &player_state::PlayerState,
    stream: &WorldStream,
    ui: Option<&UiRuntime>,
    runtime_id: u64,
) -> ActorEquipmentInput {
    use inventory::inventory_ledger::InventoryTarget;
    let fishing_rod_cast = fishing_rod_cast(stream, runtime_id);
    let actor = stream.authority().actor(runtime_id);
    let resolve = |stack: &protocol::NetworkItemStack, dye_rgb: Option<u32>| {
        stream
            .authority()
            .canonical_item_stack(stack)
            .and_then(|item| {
                stream_worn_item(
                    stream,
                    &item,
                    dye_rgb,
                    stream
                        .authority()
                        .item_use_profile(item.identity.network_id),
                    fishing_rod_cast,
                )
            })
    };
    let armor = ui
        .map(|ui| ui.local_armor(player_runtime))
        .unwrap_or_default();
    ActorEquipmentInput {
        is_local_player: true,
        main: ui
            .and_then(|_| player_runtime.selected_stack())
            .and_then(|stack| resolve(stack, None)),
        off: ui
            .and_then(|ui| {
                ui.inventory_ledger(player_runtime)
                    .target_stack(InventoryTarget::Offhand)
            })
            .and_then(|stack| resolve(stack, None)),
        armor: [
            &armor.helmet,
            &armor.chestplate,
            &armor.leggings,
            &armor.boots,
        ]
        .map(|stack| resolve(stack, protocol::item_custom_color(&stack.extra_data))),
        body: None,
        sneaking: actor.is_some_and(|actor| actor.is_sneaking()),
        sleeping: actor.is_some_and(|actor| actor.is_sleeping()),
        java: None,
    }
}

/// The ids of the filled maps in the local player's main hand and offhand, as [`local_input`]
/// reports them in `main` and `off`, without resolving the rest of the equipment.
pub fn local_held_map_ids(
    player_runtime: &player_state::PlayerState,
    stream: &WorldStream,
    ui: Option<&UiRuntime>,
) -> [Option<i64>; 2] {
    use inventory::inventory_ledger::InventoryTarget;
    let map_id = |stack: &protocol::NetworkItemStack| {
        held_map_id(&stream.authority().canonical_item_stack(stack)?)
    };
    [
        ui.and_then(|_| player_runtime.selected_stack())
            .and_then(map_id),
        ui.and_then(|ui| {
            ui.inventory_ledger(player_runtime)
                .target_stack(InventoryTarget::Offhand)
        })
        .and_then(map_id),
    ]
}

/// The map id a held stack draws, matching the filled-map item [`worn_item`] would report.
fn held_map_id(item: &CanonicalItemStack) -> Option<i64> {
    (!item.identity.is_empty()
        && item.identifier.as_deref() == Some(assets::facts::FILLED_MAP_IDENTIFIER))
    .then_some(item.map_id)
    .flatten()
}

/// Builds a canonical test stack with independent enchantment and intrinsic shine.
#[cfg(test)]
pub(super) fn canonical_fixture(
    identifier: &str,
    enchanted: bool,
    intrinsic: bool,
) -> CanonicalItemStack {
    CanonicalItemStack {
        trim: None,
        identity: assets::ItemStackIdentity {
            network_id: 1,
            count: 1,
            ..assets::ItemStackIdentity::empty()
        },
        identifier: Some(identifier.into()),
        enchanted,
        glint: assets::item::glint::ItemGlint::Session { enabled: intrinsic },
        visual: assets::ItemVisualRoute::Missing,
        grip: assets::item::grip::ItemGrip::Unresolved,
        use_animation: assets::item_use::ItemUseAnimation::None,
        map_id: None,
        shield_pattern: None,
        charged_projectile: None,
        charged_projectile_role: assets::item_use::ItemProjectileRole::None,
        damage: None,
        durability: assets::item::durability::ItemDurability::NotDamageable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The hand map lookup reports exactly the map ids the full equipment conversion reports for
    /// filled maps, and nothing for other or empty stacks.
    #[test]
    fn held_map_ids_match_the_worn_filled_maps() {
        let with_map = |identifier: &str, empty: bool| CanonicalItemStack {
            map_id: Some(7),
            identity: if empty {
                assets::ItemStackIdentity::empty()
            } else {
                canonical_fixture(identifier, false, false).identity
            },
            ..canonical_fixture(identifier, false, false)
        };
        for (item, expected) in [
            (
                with_map(assets::facts::FILLED_MAP_IDENTIFIER, false),
                Some(7),
            ),
            (with_map("minecraft:stick", false), None),
            (with_map(assets::facts::FILLED_MAP_IDENTIFIER, true), None),
        ] {
            let worn = worn_item(&item, None, Default::default(), false)
                .filter(|worn| worn.identifier.as_ref() == assets::facts::FILLED_MAP_IDENTIFIER)
                .and_then(|worn| worn.map_id);
            assert_eq!(held_map_id(&item), expected);
            assert_eq!(held_map_id(&item), worn);
        }
    }

    #[test]
    fn local_equipment_ownership_is_independent_of_attachable_perspective() {
        let stream = WorldStream::new(protocol::WorldBootstrap {
            local_player_unique_id: 1,
            local_player_runtime_id: 1,
            dimension: 0,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: 0,
            block_network_ids_are_hashes: false,
        });
        let player = player_state::PlayerState::new(1);
        let local = local_input(&player, &stream, None, 1);
        let remote = remote_input(&stream, 2);
        for worn in [false, true] {
            let timing = AttachableAnimationInput {
                worn,
                ..Default::default()
            };
            let local = local.attachable_input(timing);
            let remote = remote.attachable_input(timing);
            assert!(
                local.is_local_player,
                "local held and worn items retain ownership"
            );
            assert!(!remote.is_local_player, "remote items remain remote");
            assert!(!local.first_person && !remote.first_person);
            assert_eq!(local.worn, worn);
            assert_eq!(remote.worn, worn);
        }
    }

    /// Unchanged stacks and actor facts reuse the input; a sneaking actor or a new item registry
    /// rebuilds it.
    #[test]
    fn cached_local_input_rebuilds_when_anything_it_reads_changes() {
        let mut stream = WorldStream::new(protocol::WorldBootstrap {
            local_player_unique_id: 1,
            local_player_runtime_id: 1,
            dimension: 0,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: 0,
            block_network_ids_are_hashes: false,
        });
        let mut feed = client_world::LocalPlayerFeed {
            game_mode: None,
            prefer_client_skin: false,
            uuid: [1; 16],
            username: std::sync::Arc::from("Player"),
            skin: protocol::PlayerSkin::Unavailable(
                protocol::PlayerSkinUnavailable::InvalidDimensions,
            ),
            position: [0.0, 64.0, 0.0],
            velocity: [0.0; 3],
            on_ground: true,
            yaw: 0.0,
            head_yaw: 0.0,
            pitch: 0.0,
            main_hand: None,
            off_hand: None,
            equipment_count: 0,
            held_network_ids: [0; 2],
            held_variants: Default::default(),
            main_hand_metadata: 0,
            main_hand_slot: 0,
            main_hand_stack_id: None,
            bedrock_swing_ticks: actor_animation::ACTOR_SWING_TICKS,
            java_swing_ticks: actor_animation::ACTOR_SWING_TICKS,
            flying: false,
            gliding: false,
            swimming: false,
            spinning: false,
            fall_fly_ticks: 0,
            teleported: false,
            first_person: true,
            view_bobbing: true,
            sneaking: false,
            sprinting: false,
            item_use: client_world::LocalItemUse::Unpredicted,
        };
        stream.sync_local_player_pose(&feed);
        let player = player_state::PlayerState::new(1);
        let mut cache = LocalInputCache::default();
        let input = |stream: &WorldStream, cache: &mut LocalInputCache| {
            local_input_cached(cache, &player, stream, None, 1)
        };
        assert!(!input(&stream, &mut cache).sneaking);
        input(&stream, &mut cache);
        assert_eq!(cache.hits, 1, "an unchanged frame reuses the input");
        feed.sneaking = true;
        stream.sync_local_player_pose(&feed);
        assert!(
            input(&stream, &mut cache).sneaking,
            "sneaking rebuilds the input"
        );
        assert_eq!(cache.hits, 1);
        assert!(stream.seed_item_registry(protocol::ItemRegistryEvent {
            entries: protocol::vanilla_item_registry(),
        }));
        input(&stream, &mut cache);
        assert_eq!(
            cache.hits, 1,
            "a new registry generation rebuilds the input"
        );
        input(&stream, &mut cache);
        assert_eq!(cache.hits, 2);
        stream.set_sequential_id_remap(assets::SequentialIdRemap::default());
        input(&stream, &mut cache);
        assert_eq!(cache.hits, 2, "a palette change rebuilds the input");
        input(&stream, &mut cache);
        assert_eq!(cache.hits, 3);
    }

    #[test]
    fn local_attachable_input_retains_other_hand_and_render_timing() {
        let item = |identifier: &str| WornItem {
            trim: None,
            map_id: None,
            shield_pattern: None,
            charged_projectile: None,
            use_facts: client_world::EffectiveItemUse::default(),
            grip: assets::item::grip::builtin_item_grip(identifier),
            identifier: identifier.into(),
            metadata: 0,
            damage: None,
            kind: HeldKind::Other,
            dye_rgb: None,
            enchanted: false,
            glint: Default::default(),
            variant: Default::default(),
        };
        let equipment = ActorEquipmentInput {
            main: Some(item("minecraft:bow")),
            off: Some(item("minecraft:shield")),
            ..ActorEquipmentInput::default()
        };
        let input = equipment.attachable_input(AttachableAnimationInput {
            first_person: true,
            off_hand: true,
            frame_alpha: 0.75,
            use_elapsed_ticks: Some(2),
            ..AttachableAnimationInput::default()
        });
        assert_eq!(
            input.owner_main_hand,
            equipment.main.as_ref().map(|item| item.identifier.as_ref())
        );
        assert_eq!(
            input.owner_off_hand,
            equipment.off.as_ref().map(|item| item.identifier.as_ref())
        );
        assert!(input.first_person && input.off_hand);
        assert_eq!(input.frame_alpha, 0.75);
        assert_eq!(input.use_elapsed_ticks, Some(2));
    }

    #[test]
    fn fishing_rod_uses_cast_icon_metadata_only_with_a_live_hook() {
        let rod = canonical_fixture(FISHING_ROD_IDENTIFIER, false, false);
        assert_eq!(
            worn_item(&rod, None, Default::default(), false)
                .unwrap()
                .metadata,
            0
        );
        assert_eq!(
            worn_item(&rod, None, Default::default(), true)
                .unwrap()
                .metadata,
            FISHING_ROD_CAST_METADATA
        );

        let other = canonical_fixture("minecraft:stick", false, false);
        assert_eq!(
            worn_item(&other, None, Default::default(), true)
                .unwrap()
                .metadata,
            0
        );
    }

    #[test]
    fn worn_glint_combines_intrinsic_dispositions_and_enchantment_facts() {
        let mut item = CanonicalItemStack {
            trim: None,
            use_animation: assets::item_use::ItemUseAnimation::None,
            charged_projectile_role: assets::item_use::ItemProjectileRole::None,
            grip: assets::item::grip::ItemGrip::Unresolved,
            glint: assets::item::glint::builtin_item_glint("minecraft:enchanted_book"),
            durability: assets::item::durability::ItemDurability::Unresolved,
            identity: assets::ItemStackIdentity {
                network_id: 7,
                metadata: 0,
                stack_network_id: -1,
                count: 1,
                nbt_digest: [0; 32],
                block_runtime_id: 0,
            },
            identifier: Some(std::sync::Arc::from("minecraft:enchanted_book")),
            visual: ItemVisualRoute::Missing,
            map_id: None,
            shield_pattern: None,
            charged_projectile: None,
            damage: None,
            enchanted: false,
        };
        assert!(
            worn_item(&item, None, Default::default(), false)
                .unwrap()
                .has_glint()
        );
        item.glint = assets::item::glint::ItemGlint::Unresolved;
        assert!(
            !worn_item(&item, None, Default::default(), false)
                .unwrap()
                .has_glint()
        );
        item.enchanted = true;
        assert!(
            worn_item(&item, None, Default::default(), false)
                .unwrap()
                .has_glint()
        );
        item.glint = assets::item::glint::ItemGlint::Session { enabled: false };
        assert!(
            worn_item(&item, None, Default::default(), false)
                .unwrap()
                .has_glint()
        );
    }
}

#[cfg(test)]
mod body_tests {
    use super::*;
    use protocol::{
        ActorEvent, ActorKind, ActorSpawnEvent, ArmorEquipmentEvent, NetworkItemStack, WorldEvent,
    };
    use std::sync::Arc;

    #[test]
    fn replicated_body_slot_survives_input_and_removal_without_populating_other_slots() {
        let mut stream = WorldStream::new(protocol::WorldBootstrap {
            local_player_unique_id: 1,
            local_player_runtime_id: 1,
            dimension: 0,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: 0,
            block_network_ids_are_hashes: false,
        });
        let entry = protocol::vanilla_item_registry()
            .iter()
            .find(|entry| entry.identifier.as_ref() == "minecraft:red_harness")
            .unwrap()
            .clone();
        assert!(stream.seed_item_registry(protocol::ItemRegistryEvent {
            entries: Arc::from([entry.clone()])
        }));
        stream
            .submit(
                1,
                WorldEvent::Actor(ActorEvent::Spawn(ActorSpawnEvent {
                    dimension: 0,
                    unique_id: 2,
                    runtime_id: 2,
                    kind: ActorKind::Entity {
                        identifier: "minecraft:happy_ghast".into(),
                    },
                    position: [0.0; 3],
                    velocity: [0.0; 3],
                    pitch: 0.0,
                    yaw: 0.0,
                    head_yaw: 0.0,
                    body_yaw: 0.0,
                    held_item: Default::default(),
                    metadata: Arc::from([]),
                    attributes: Arc::from([]),
                    properties: Arc::from([]),
                    links: Arc::from([]),
                })),
            )
            .unwrap();
        assert!(remote_input(&stream, 2).body.is_none());
        for (sequence, equipped) in [(2, true), (3, false)] {
            stream
                .submit(
                    sequence,
                    WorldEvent::ArmorEquipment(Box::new(ArmorEquipmentEvent {
                        actor_runtime_id: 2,
                        helmet: Default::default(),
                        chestplate: Default::default(),
                        leggings: Default::default(),
                        boots: Default::default(),
                        body: if equipped {
                            NetworkItemStack {
                                network_id: entry.network_id,
                                count: 1,
                                ..Default::default()
                            }
                        } else {
                            Default::default()
                        },
                    })),
                )
                .unwrap();
            let input = remote_input(&stream, 2);
            assert_eq!(RemoteEquipment::new(&stream, 2).drawable(), equipped);
            assert_eq!(
                input.body.as_ref().map(|item| item.identifier.as_ref()),
                equipped.then_some(entry.identifier.as_ref())
            );
            assert!(
                input.main.is_none()
                    && input.off.is_none()
                    && input.armor.iter().all(Option::is_none)
            );
        }
    }

    /// A stream whose carrier knows one block item, whose registry holds it, and one spawned actor.
    fn stream_with_block_item(identifier: &str, route: ItemVisualRoute) -> (WorldStream, i32) {
        let mut compiled = assets::carriers::startup::test_carriers::synthetic_entity_assets(1);
        compiled.block_visual_count = 8;
        let source = assets::ItemVisualDefinition {
            key: assets::ItemVisualKey {
                identifier: identifier.into(),
                metadata: 0,
            },
            source: 0,
            route: match route {
                ItemVisualRoute::BlockItem(visual) => {
                    assets::ItemVisualDefinitionRoute::BlockItem {
                        block_visual: visual,
                    }
                }
                _ => assets::ItemVisualDefinitionRoute::Missing,
            },
            grip: assets::item::grip::ItemGrip::Unresolved,
            glint: assets::item::glint::ItemGlint::Unresolved,
            fuel: assets::item::fuel::ItemFuel::Unresolved,
            armour: assets::item::armour::ItemArmour::Unresolved,
            durability: assets::item::durability::ItemDurability::Unresolved,
            first_person: assets::ItemDisplayTransform::identity(),
            third_person: assets::ItemDisplayTransform::identity(),
            dropped: assets::ItemDisplayTransform::identity(),
        };
        compiled.item_visuals = Box::new([source]);
        let entities =
            assets::RuntimeEntityAssets::from_compiled(compiled.with_unresolved_item_use())
                .unwrap();
        let mut stream = WorldStream::new_with_asset_sets(
            protocol::WorldBootstrap {
                local_player_unique_id: 1,
                local_player_runtime_id: 1,
                dimension: 0,
                player_position: [0.0; 3],
                world_spawn_position: [0; 3],
                air_network_id: 0,
                block_network_ids_are_hashes: false,
            },
            Arc::new(assets::RuntimeAssets::diagnostic()),
            Arc::new(entities),
            [0.0; 3],
            None,
        );
        let entry = protocol::vanilla_item_registry()
            .iter()
            .find(|entry| entry.identifier.as_ref() == identifier)
            .unwrap()
            .clone();
        let network_id = entry.network_id;
        assert!(stream.seed_item_registry(protocol::ItemRegistryEvent {
            entries: Arc::from([entry])
        }));
        stream
            .submit(
                1,
                WorldEvent::Actor(ActorEvent::Spawn(ActorSpawnEvent {
                    dimension: 0,
                    unique_id: 2,
                    runtime_id: 2,
                    kind: ActorKind::Entity {
                        identifier: "minecraft:zombie".into(),
                    },
                    position: [0.0; 3],
                    velocity: [0.0; 3],
                    pitch: 0.0,
                    yaw: 0.0,
                    head_yaw: 0.0,
                    body_yaw: 0.0,
                    held_item: Default::default(),
                    metadata: Arc::from([]),
                    attributes: Arc::from([]),
                    properties: Arc::from([]),
                    links: Arc::from([]),
                })),
            )
            .unwrap();
        (stream, network_id)
    }

    /// Reads the held kind an actor's main hand gets from a wire stack.
    fn held_kind(stream: &mut WorldStream, stack: NetworkItemStack) -> Option<HeldKind> {
        stream
            .submit(
                2,
                WorldEvent::Equipment(protocol::EquipmentEvent {
                    actor_runtime_id: 2,
                    stack,
                    inventory_slot: 0,
                    selected_slot: 0,
                    window_id: 0,
                    handedness: Some(ActorHandedness::Right),
                }),
            )
            .unwrap();
        remote_input(stream, 2).main.map(|item| item.kind)
    }

    /// The pose and occlusion paths agree with full equipment for an empty or occupied hand.
    #[test]
    fn borrowed_equipment_queries_match_published_hands() {
        for hand in [ActorHandedness::Right, ActorHandedness::Left] {
            let (mut stream, network_id) =
                stream_with_block_item("minecraft:stone", ItemVisualRoute::Missing);
            for (sequence, occupied) in [(2, true), (3, false)] {
                stream
                    .submit(
                        sequence,
                        WorldEvent::Equipment(protocol::EquipmentEvent {
                            actor_runtime_id: 2,
                            stack: if occupied {
                                NetworkItemStack {
                                    network_id,
                                    count: 1,
                                    ..Default::default()
                                }
                            } else {
                                NetworkItemStack::empty()
                            },
                            inventory_slot: 0,
                            selected_slot: 0,
                            window_id: if hand == ActorHandedness::Left {
                                protocol::OFFHAND_WINDOW_ID.try_into().unwrap()
                            } else {
                                0
                            },
                            handedness: Some(hand),
                        }),
                    )
                    .unwrap();
                let input = remote_input(&stream, 2);
                assert_eq!(RemoteEquipment::new(&stream, 2).drawable(), occupied);
                for layer in [super::super::LAYER_MAIN_HAND, super::super::LAYER_OFF_HAND] {
                    assert!(remote_decoration(&stream, 2, layer).is_none());
                }
                for (side, item) in [
                    (ActorHandedness::Right, input.main),
                    (ActorHandedness::Left, input.off),
                ] {
                    assert_eq!(
                        remote_hand_identifier(&stream, 2, side),
                        item.as_ref().map(|item| item.identifier.as_ref())
                    );
                }
            }
        }
    }

    /// Vanilla builds a stack with a block runtime id from that palette block, ignoring its aux
    /// value, so a server sending blue terracotta with its old colour value still holds the block.
    #[test]
    fn legacy_aux_stack_with_a_retained_block_holds_that_block() {
        let (mut stream, network_id) = stream_with_block_item(
            "minecraft:blue_terracotta",
            ItemVisualRoute::BlockItem(assets::BlockVisualId(5)),
        );
        let kind = held_kind(
            &mut stream,
            NetworkItemStack {
                network_id,
                metadata: 11,
                count: 16,
                block_runtime_id: 6,
                ..Default::default()
            },
        );
        assert_eq!(
            kind,
            Some(HeldKind::RetainedBlock {
                state: Some(6),
                item: Some(5),
            })
        );
    }
}
