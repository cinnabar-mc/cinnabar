//! Gathers what an actor wears and holds from the world stream (and, for the local player, the
//! client-owned inventory) into runtime input.

use actor_animation::AttachableAnimationInput;
use assets::ItemVisualRoute;
use assets::facts::FISHING_ROD_IDENTIFIER;
use chunk_pipeline::WorldStream;
use client_world::{ActorArmorSnapshot, CanonicalItemStack};
use protocol::ActorHandedness;

use super::super::viewmodel::stack_block_visual_id;
use super::runtime::{ActorEquipmentInput, HeldKind, RemoteLayers, WornItem};
use client_ui::ui_runtime::UiRuntime;

/// The vanilla `item_texture.json` cast texture is the second fishing-rod variant.
const FISHING_ROD_CAST_METADATA: u32 = 1;

impl ActorEquipmentInput {
    /// True when there are no held or worn layers.
    pub(crate) fn is_empty(&self) -> bool {
        self.main.is_none()
            && self.off.is_none()
            && self.body.is_none()
            && self.armor.iter().all(Option::is_none)
    }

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

/// A drawable worn item, or `None` for an empty or unresolved stack.
pub(super) fn worn_item(
    item: &CanonicalItemStack,
    dye_rgb: Option<u32>,
    use_facts: client_world::EffectiveItemUse,
    fishing_rod_cast: bool,
) -> Option<WornItem> {
    if item.identity.is_empty() {
        return None;
    }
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
        identifier: item.identifier.clone()?,
        metadata: if fishing_rod_cast && item.identifier.as_deref() == Some(FISHING_ROD_IDENTIFIER)
        {
            FISHING_ROD_CAST_METADATA
        } else {
            item.identity.metadata
        },
        damage: item.damage,
        kind: match item.visual {
            ItemVisualRoute::Compiled(_) => HeldKind::Sprite,
            ItemVisualRoute::BlockItem(visual) => HeldKind::Block(visual.0),
            _ => {
                if item.identifier.is_some() {
                    HeldKind::Sprite
                } else {
                    HeldKind::Other
                }
            }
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

fn armor_slots(stream: &WorldStream, armor: Option<&ActorArmorSnapshot>) -> [Option<WornItem>; 4] {
    let Some(armor) = armor else {
        return [None, None, None, None];
    };
    [
        &armor.helmet,
        &armor.chestplate,
        &armor.leggings,
        &armor.boots,
    ]
    .map(|piece| {
        stream_worn_item(
            stream,
            &piece.item,
            piece.dye_rgb,
            Default::default(),
            false,
        )
    })
}

/// Selects cast artwork while the actor owns a tracked hook.
fn fishing_rod_cast(stream: &WorldStream, runtime_id: u64) -> bool {
    stream
        .authority()
        .actor(runtime_id)
        .is_some_and(|actor| stream.authority().has_fishing_hook(actor.unique_id))
}

/// The generations that resolve a stack. Holding them keeps their addresses from being reused.
struct StackSources {
    items: std::sync::Arc<()>,
    assets: std::sync::Arc<assets::RuntimeAssets>,
    /// The palette retained-block stacks resolve their block through.
    palette: client_world::BlockPaletteIdentity,
}

impl StackSources {
    fn of(stream: &WorldStream) -> Self {
        Self {
            items: std::sync::Arc::clone(stream.authority().item_presentation_generation()),
            assets: std::sync::Arc::clone(stream.runtime_assets()),
            palette: stream.authority().block_palette_identity(),
        }
    }

    fn are_current(&self, stream: &WorldStream) -> bool {
        use std::sync::Arc;
        Arc::ptr_eq(
            &self.items,
            stream.authority().item_presentation_generation(),
        ) && Arc::ptr_eq(&self.assets, stream.runtime_assets())
            && self.palette == stream.authority().block_palette_identity()
    }
}

/// Everything [`remote_input`] reads for one actor besides [`StackSources`]: the events that set
/// its stacks and the actor facts it copies.
#[derive(Clone, Copy, PartialEq)]
struct RemoteInputKey {
    spawn: Option<u64>,
    held: [Option<client_world::ActorEventIdentity>; 2],
    armor: Option<client_world::ActorEventIdentity>,
    fishing_rod_cast: bool,
    sneaking: bool,
    sleeping: bool,
}

impl RemoteInputKey {
    fn of(
        stream: &WorldStream,
        runtime_id: u64,
        actor: Option<&client_world::ActorSnapshot>,
    ) -> Self {
        let authority = stream.authority();
        let actor = actor.or_else(|| authority.actor(runtime_id));
        Self {
            spawn: actor.map(|actor| actor.spawn_revision),
            held: [ActorHandedness::Right, ActorHandedness::Left].map(|hand| {
                authority
                    .actor_equipment_in_hand(runtime_id, hand)
                    .map(|equipment| equipment.event)
            }),
            armor: authority.actor_armor(runtime_id).map(|armor| armor.event),
            fishing_rod_cast: actor
                .is_some_and(|actor| authority.has_fishing_hook(actor.unique_id)),
            sneaking: actor.is_some_and(|actor| actor.is_sneaking()),
            sleeping: actor.is_some_and(|actor| actor.is_sleeping()),
        }
    }
}

struct RemoteEntry {
    id: u64,
    key: RemoteInputKey,
    input: ActorEquipmentInput,
    layers: RemoteLayers,
    /// The last frame that resolved it.
    frame: u64,
}

/// Frames an actor's equipment outlives its last use, so departed actors release theirs.
const REMOTE_RETENTION_FRAMES: u64 = 4;

/// Remote actors' resolved equipment by runtime id, kept between frames until it changes.
#[derive(Default)]
pub(crate) struct RemoteEquipment {
    entries: Vec<RemoteEntry>,
    indices: bevy::platform::collections::HashMap<u64, usize>,
    next: usize,
    sources: Option<StackSources>,
    frame: u64,
    pub(crate) wearing_elytra: bevy::platform::collections::HashSet<u64>,
}

impl RemoteEquipment {
    /// Starts a frame, dropping equipment `stream` would resolve differently or no recent frame
    /// used. Call it before the frame's first [`Self::resolve`].
    pub(crate) fn begin_frame(&mut self, stream: Option<&WorldStream>) {
        self.frame += 1;
        self.next = 0;
        if !self
            .sources
            .as_ref()
            .zip(stream)
            .is_some_and(|(sources, stream)| sources.are_current(stream))
        {
            self.entries.clear();
            self.indices.clear();
            self.sources = stream.map(StackSources::of);
            return;
        }
        let oldest = self.frame.saturating_sub(REMOTE_RETENTION_FRAMES);
        let mut slot = 0;
        while slot < self.entries.len() {
            if self.entries[slot].frame >= oldest {
                slot += 1;
            } else {
                let retired = self.entries.swap_remove(slot);
                self.indices.remove(&retired.id);
                if let Some(moved) = self.entries.get(slot) {
                    self.indices.insert(moved.id, slot);
                }
            }
        }
    }

    /// Admission and dressing usually visit the same dense sequence. A changed order or
    /// sparse server ID falls back to the index, never to an unverified slot.
    fn slot(
        &mut self,
        stream: &WorldStream,
        id: u64,
        actor: Option<&client_world::ActorSnapshot>,
    ) -> usize {
        let slot = if self
            .entries
            .get(self.next)
            .is_some_and(|entry| entry.id == id)
        {
            self.next
        } else {
            *self.indices.entry(id).or_insert_with(|| {
                let slot = self.entries.len();
                let key = RemoteInputKey::of(stream, id, actor);
                self.entries.push(RemoteEntry {
                    id,
                    key,
                    input: resolve_stacks(stream, id, key),
                    layers: Default::default(),
                    frame: self.frame,
                });
                slot
            })
        };
        self.next = if slot + 1 == self.entries.len() {
            0
        } else {
            slot + 1
        };
        slot
    }

    /// The actor's [`remote_input`], checked for changes on its first use in the frame. `java`
    /// keeps the frame's last caller's choice, so a caller whose result depends on it sets it
    /// first. Debug and test builds rebuild every reused input and compare them.
    pub(crate) fn resolve(
        &mut self,
        stream: &WorldStream,
        runtime_id: u64,
    ) -> &mut ActorEquipmentInput {
        let slot = self.resolve_index(stream, runtime_id, None);
        &mut self.entries[slot].input
    }

    /// Admission already holds the actor. Keep its dense slot for the equipment pass.
    pub(crate) fn resolve_actor(
        &mut self,
        stream: &WorldStream,
        actor: &client_world::ActorSnapshot,
    ) -> (usize, &mut ActorEquipmentInput, &mut RemoteLayers, bool) {
        let slot = self.resolve_index(stream, actor.runtime_id, Some(actor));
        let entry = &mut self.entries[slot];
        (
            slot,
            &mut entry.input,
            &mut entry.layers,
            entry.key.fishing_rod_cast,
        )
    }

    /// A slot from this frame's cull stays valid until the next frame retires entries.
    pub(crate) fn dressing(
        &mut self,
        stream: &WorldStream,
        actor: &client_world::ActorSnapshot,
        slot: Option<usize>,
    ) -> (&mut ActorEquipmentInput, &mut RemoteLayers, u64) {
        let slot =
            slot.unwrap_or_else(|| self.resolve_index(stream, actor.runtime_id, Some(actor)));
        let entry = &mut self.entries[slot];
        debug_assert_eq!((entry.id, entry.frame), (actor.runtime_id, self.frame));
        (&mut entry.input, &mut entry.layers, self.frame)
    }

    /// Pairs this frame's stack with the assembly to discard if its artwork is incomplete.
    pub(crate) fn decoration(
        &mut self,
        id: u64,
        layer: u8,
    ) -> Option<(&WornItem, &mut RemoteLayers)> {
        let entry = &mut self.entries[*self.indices.get(&id)?];
        if entry.frame != self.frame {
            return None;
        }
        Some((entry.input.decorated_item(layer)?, &mut entry.layers))
    }

    /// Validates events and actor flags once per frame, before returning the dense slot.
    fn resolve_index(
        &mut self,
        stream: &WorldStream,
        runtime_id: u64,
        actor: Option<&client_world::ActorSnapshot>,
    ) -> usize {
        let frame = self.frame;
        let slot = self.slot(stream, runtime_id, actor);
        let entry = &mut self.entries[slot];
        if entry.frame != frame {
            let key = RemoteInputKey::of(stream, runtime_id, actor);
            if entry.key == key {
                entry.input.java = None;
                entry.frame = frame;
                #[cfg(any(test, debug_assertions))]
                {
                    let (input, fresh) = (
                        &entry.input,
                        build_remote_input(
                            stream,
                            runtime_id,
                            RemoteInputKey::of(stream, runtime_id, None),
                        ),
                    );
                    assert!(
                        crate::reuse_check::same_debug(input, &fresh),
                        "reused remote equipment must match a fresh one: {input:?} != {fresh:?}"
                    );
                }
            } else {
                entry.key = key;
                entry.input = resolve_stacks(stream, runtime_id, key);
                entry.layers = Default::default();
                entry.frame = frame;
            }
        }
        slot
    }
}

#[cfg(test)]
thread_local! {
    /// Remote equipment resolutions on this test thread.
    pub(crate) static REMOTE_RESOLUTIONS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// A remote actor's equipment from its replicated equipment and armor events. Frame
/// preparation reads it through `RemoteEquipment`.
pub fn remote_input(stream: &WorldStream, runtime_id: u64) -> ActorEquipmentInput {
    resolve_stacks(
        stream,
        runtime_id,
        RemoteInputKey::of(stream, runtime_id, None),
    )
}

/// Counts actual stack resolutions independently of validation probes.
fn resolve_stacks(
    stream: &WorldStream,
    runtime_id: u64,
    key: RemoteInputKey,
) -> ActorEquipmentInput {
    #[cfg(test)]
    REMOTE_RESOLUTIONS.set(REMOTE_RESOLUTIONS.get() + 1);
    build_remote_input(stream, runtime_id, key)
}

fn build_remote_input(
    stream: &WorldStream,
    runtime_id: u64,
    key: RemoteInputKey,
) -> ActorEquipmentInput {
    let held = |hand| {
        stream
            .authority()
            .actor_equipment_in_hand(runtime_id, hand)
            .and_then(|equipment| {
                stream_worn_item(
                    stream,
                    &equipment.item,
                    None,
                    stream
                        .authority()
                        .item_use_profile(equipment.item.identity.network_id),
                    key.fishing_rod_cast,
                )
            })
    };
    let armor = stream.authority().actor_armor(runtime_id);
    ActorEquipmentInput {
        is_local_player: false,
        main: held(ActorHandedness::Right),
        off: held(ActorHandedness::Left),
        armor: armor_slots(stream, armor),
        body: armor.and_then(|armor| {
            stream_worn_item(
                stream,
                &armor.body.item,
                armor.body.dye_rgb,
                Default::default(),
                false,
            )
        }),
        sneaking: key.sneaking,
        sleeping: key.sleeping,
        java: None,
    }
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
        let authority = stream.authority();
        let identifier = authority.stack_identifier(stack)?;
        (&*identifier == assets::facts::FILLED_MAP_IDENTIFIER)
            .then(|| held_map_id(&authority.canonical_item_stack(stack)?))
            .flatten()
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

    /// A crowd the size of the last frame's resolves without growing the storage.
    #[test]
    fn remote_equipment_reuses_its_storage_between_frames() {
        let stream = WorldStream::new(protocol::WorldBootstrap {
            local_player_unique_id: 1,
            local_player_runtime_id: 1,
            dimension: 0,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: 0,
            block_network_ids_are_hashes: false,
        });
        let mut equipment = RemoteEquipment::default();
        let mut frame = || {
            equipment.begin_frame(Some(&stream));
            let before = test_alloc::thread_allocations();
            for runtime_id in 2..66 {
                equipment.resolve(&stream, runtime_id);
            }
            test_alloc::thread_allocations() - before
        };
        assert_ne!(frame(), 0, "the first frame grows the storage");
        assert_eq!(frame(), 0);
        // Expire the middle of the dense list while keeping two actors in a different order.
        for _ in 0..=REMOTE_RETENTION_FRAMES {
            equipment.begin_frame(Some(&stream));
            for id in [65, u64::MAX, 2] {
                equipment.resolve(&stream, id);
            }
        }
        assert_eq!(equipment.entries.len(), 3);
        equipment.begin_frame(Some(&stream));
        for id in [2, u64::MAX, 65, 65, 2] {
            let slot = equipment.indices[&id];
            assert_eq!(equipment.entries[slot].id, id);
            let input = equipment.resolve(&stream, id) as *const _;
            assert!(std::ptr::eq(input, &equipment.entries[slot].input));
        }
        for _ in 0..=REMOTE_RETENTION_FRAMES {
            equipment.begin_frame(Some(&stream));
        }
        assert!(equipment.indices.is_empty());
        assert!(
            equipment.entries.is_empty(),
            "departed actors release their equipment"
        );
        equipment.resolve(&stream, 2);
        equipment.begin_frame(None);
        assert!(equipment.indices.is_empty() && equipment.entries.is_empty());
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
            slot_network_ids: Default::default(),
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
mod body_tests;
