mod use_profile;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{Arc, OnceLock},
};
pub use use_profile::{
    EffectiveItemUse, ResolvedUseCooldown, ShooterUse, UseCooldownCategory, resolve_item_use,
};

use assets::{ItemStackIdentity, ItemVisualRoute, RuntimeEntityAssets};
use protocol::{
    ActorHandedness, ArmorEquipmentEvent, EquipmentEvent, ItemRegistryEntry, ItemRegistryEvent,
    ItemRegistryVersion, NetworkItemStack,
};
use sha2::{Digest, Sha256};

use actor_animation::ActorLifetimeId;

mod armour;
mod durability;
pub use durability::resolve_item_durability;
#[cfg(test)]
mod animation_tests;
#[cfg(test)]
mod armor_tests;
mod glint;
mod grip;
#[cfg(test)]
mod map_tests;
#[cfg(test)]
mod presentation_tests;
#[cfg(test)]
mod shield_tests;
mod visual;

pub const MAX_ITEM_REGISTRY_RECORDS: usize = protocol::MAX_ITEM_REGISTRY_ENTRIES;
pub const MAX_PENDING_ITEM_RESOLUTIONS: usize = 1_024;
/// Equipment notices kept between drains; later ones are dropped.
pub const MAX_EQUIPMENT_NOTICES: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanonicalItemStack {
    /// Root trim identifiers retained independently of item metadata and stack identity.
    pub trim: Option<render_api::ItemTrim>,
    /// Drawing role resolved for the current numeric item registry.
    pub use_animation: assets::item_use::ItemUseAnimation,
    /// Grip resolved for the current numeric item registry generation.
    pub grip: assets::item::grip::ItemGrip,
    /// Intrinsic shine resolved for the current numeric registry generation.
    pub glint: assets::item::glint::ItemGlint,
    pub identity: ItemStackIdentity,
    pub identifier: Option<Arc<str>>,
    pub visual: ItemVisualRoute,
    /// Projectile a loaded crossbow holds; `None` for any uncharged stack.
    pub charged_projectile: Option<Arc<str>>,
    /// Signed image identity retained independently of visual metadata.
    pub map_id: Option<i64>,
    /// Shield cloth colors and overlays retained from this admitted stack.
    pub shield_pattern: Option<Arc<render_api::ShieldPattern>>,
    /// Projectile drawing facts resolved when this stack enters canonical admission.
    pub charged_projectile_role: assets::item_use::ItemProjectileRole,
    /// Durability damage retained separately from the stack's visual metadata.
    pub damage: Option<u32>,
    /// Maximum resolved at registry admission; gameplay and presentation share this fact.
    pub durability: assets::item::durability::ItemDurability,
    /// The stack carries the enchantment list that enables worn item glint.
    pub enchanted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanonicalItemRegistryRecord {
    /// A retail item identity with no registry component payload override.
    pub(crate) unmodified_native: bool,
    /// Descriptor after the current component payload has been admitted.
    pub grip: assets::item::grip::ItemGrip,
    /// Intrinsic shine resolved for the current numeric registry generation.
    pub glint: assets::item::glint::ItemGlint,
    pub identifier: Arc<str>,
    /// Where this identifier's compiled visuals sit in the store's assets.
    pub(crate) visuals: visual::VisualVariants,
    pub network_id: i32,
    pub component_based: bool,
    pub version: ItemRegistryVersion,
    pub component_digest: [u8; 32],
    /// Immutable session evidence used only when the effective cache is rebuilt.
    pub components: Option<Arc<protocol::ItemComponents>>,
    /// Compiled facts after applying the current registry's component payload.
    pub armour: assets::item::armour::ItemArmour,
    pub durability: assets::item::durability::ItemDurability,
}

/// One due step of the local player's eating or drinking, voiced without waiting for the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsumeStep {
    pub network_id: i32,
    pub metadata: u32,
    /// The use ends with this step.
    pub finishes: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActorSourceTick {
    Packet(i64),
    IngressSequence(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ActorEventIdentity {
    pub session_id: u64,
    pub dimension: i32,
    pub actor_lifetime: u64,
    pub ingress_sequence: u64,
    pub source_tick: ActorSourceTick,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActorEquipmentSnapshot {
    pub actor: ActorLifetimeId,
    pub event: ActorEventIdentity,
    pub item: CanonicalItemStack,
    pub inventory_slot: i32,
    pub selected_slot: u8,
    pub window_id: u8,
    pub hand: ActorHandedness,
    pub hand_defaulted: bool,
}

impl ActorEquipmentSnapshot {
    /// Spawn snapshots have no equipment window.
    const SPAWN_WINDOW: u8 = u8::MAX;

    /// Players report even an empty hand. Dropped items supply a real stack, while other
    /// non-player spawns carry an empty placeholder.
    pub fn reported_item(&self, kind: &protocol::ActorKind) -> Option<&CanonicalItemStack> {
        (self.window_id != Self::SPAWN_WINDOW
            || !self.item.identity.is_empty()
            || matches!(kind, protocol::ActorKind::Player { .. }))
        .then_some(&self.item)
    }
}

/// One worn armor stack with the dye colour its NBT carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActorArmorPiece {
    pub item: CanonicalItemStack,
    /// Leather dye RGB (24-bit) from the stack's `customColor` tag.
    pub dye_rgb: Option<u32>,
}

/// An actor's five worn armor stacks from its latest MobArmorEquipment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActorArmorSnapshot {
    /// Lifetime the stacks were applied to; `spawn_revision` 0 when the actor did not exist yet.
    pub actor: ActorLifetimeId,
    pub event: ActorEventIdentity,
    pub helmet: ActorArmorPiece,
    pub chestplate: ActorArmorPiece,
    pub leggings: ActorArmorPiece,
    pub boots: ActorArmorPiece,
    pub body: ActorArmorPiece,
}

impl ActorArmorSnapshot {
    /// Worn stacks in wire order, including the separate body slot.
    pub fn pieces(&self) -> [&ActorArmorPiece; 5] {
        [
            &self.helmet,
            &self.chestplate,
            &self.leggings,
            &self.boots,
            &self.body,
        ]
    }

    /// Counts occupied slots independently of registry and drawable-model resolution.
    pub fn equipment_count(&self) -> u8 {
        self.pieces()
            .iter()
            .filter(|piece| !piece.item.identity.is_empty())
            .count() as u8
    }
}

/// Where one MobEquipment or MobArmorEquipment landed, for diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EquipmentNotice {
    pub runtime_id: u64,
    pub armor: bool,
    pub outcome: EquipmentOutcome,
    /// Identifiers of the event's non-empty stacks; `None` where the registry has no entry.
    pub items: Box<[Option<Arc<str>>]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EquipmentOutcome {
    Applied,
    /// No live actor has the runtime id.
    UnknownActor,
    /// The local player's held stacks come from the client-owned inventory instead.
    LocalPlayer,
    /// A stack's NBT digest did not match its payload, or it named network id 0.
    RejectedStack,
    /// Older than the latest applied actor event, or from another session.
    Stale,
}

type EquipmentKey = (ActorLifetimeId, ActorHandedness);

/// Every hand that keys actor equipment. The match fails to compile when a hand is added, so
/// keyed removal and lookup cannot silently miss one.
const HANDS: [ActorHandedness; 2] = {
    match ActorHandedness::Left {
        ActorHandedness::Left | ActorHandedness::Right => {}
    }
    [ActorHandedness::Left, ActorHandedness::Right]
};

#[derive(Debug)]
pub(crate) struct ItemStateStore {
    presentation_generation: Arc<()>,
    assets: Option<Arc<RuntimeEntityAssets>>,
    registry: BTreeMap<i32, CanonicalItemRegistryRecord>,
    retail_only: bool,
    facts: inventory::SessionItemFacts,
    skipped_registries: u64,
    equipment: BTreeMap<EquipmentKey, ActorEquipmentSnapshot>,
    pending: VecDeque<EquipmentKey>,
    /// Latest armor by runtime id; the client-owned runtime survives actor churn.
    armor: BTreeMap<u64, ActorArmorSnapshot>,
    persistent_armor_runtime: Option<u64>,
    use_durations: Option<Arc<BTreeMap<Box<str>, u32>>>,
    use_profiles: BTreeMap<i32, EffectiveItemUse>,
    use_categories: BTreeMap<Arc<str>, UseCooldownCategory>,
    projectile_roles: BTreeMap<Arc<str>, assets::item_use::ItemProjectileRole>,
    use_overlays: Option<Arc<BTreeMap<Box<str>, assets::equipment::CompiledItemUseOverlay>>>,
    attack_timings: Option<Arc<BTreeMap<Box<str>, protocol::ItemAttackTiming>>>,
    notices: Vec<EquipmentNotice>,
}

impl ItemStateStore {
    /// Retains this store's registry identity independently of its address.
    pub(crate) fn presentation_generation(&self) -> &Arc<()> {
        &self.presentation_generation
    }

    pub(crate) fn diagnostic() -> Self {
        Self::new(None)
    }

    pub(crate) fn with_assets(assets: Arc<RuntimeEntityAssets>) -> Self {
        Self::new(Some(assets))
    }

    fn new(assets: Option<Arc<RuntimeEntityAssets>>) -> Self {
        let registry = built_in_registry(assets.as_deref());
        let mut store = Self::with_registry(assets, registry);
        store.rebuild_use_profiles();
        store
    }

    /// Display actors never receive equipment or an item registry, so they need no retail tables.
    pub(crate) fn empty() -> Self {
        Self::with_registry(None, BTreeMap::new())
    }

    /// Starts item state around admitted records; normal stores then prepare their use profiles.
    fn with_registry(
        assets: Option<Arc<RuntimeEntityAssets>>,
        registry: BTreeMap<i32, CanonicalItemRegistryRecord>,
    ) -> Self {
        Self {
            presentation_generation: Arc::new(()),
            assets,
            retail_only: !registry.is_empty(),
            registry,
            facts: inventory::SessionItemFacts::default(),
            skipped_registries: 0,
            equipment: BTreeMap::new(),
            pending: VecDeque::new(),
            armor: BTreeMap::new(),
            persistent_armor_runtime: None,
            use_durations: None,
            use_profiles: BTreeMap::new(),
            use_categories: BTreeMap::new(),
            projectile_roles: BTreeMap::new(),
            use_overlays: None,
            attack_timings: None,
            notices: Vec::new(),
        }
    }

    /// Records where an equipment event landed; the stacks are named through the registry.
    pub(crate) fn note(
        &mut self,
        runtime_id: u64,
        armor: bool,
        outcome: EquipmentOutcome,
        stacks: &[&NetworkItemStack],
    ) {
        if self.notices.len() >= MAX_EQUIPMENT_NOTICES {
            return;
        }
        let items = stacks
            .iter()
            .filter(|stack| !stack.is_empty())
            .map(|stack| self.identifier_for_network_id(stack.network_id))
            .collect();
        self.notices.push(EquipmentNotice {
            runtime_id,
            armor,
            outcome,
            items,
        });
    }

    pub(crate) fn take_notices(&mut self) -> Vec<EquipmentNotice> {
        std::mem::take(&mut self.notices)
    }

    pub(crate) fn set_use_durations(&mut self, durations: Arc<BTreeMap<Box<str>, u32>>) {
        if !self
            .use_durations
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &durations))
        {
            self.use_durations = Some(durations);
            self.rebuild_use_profiles();
        }
    }

    /// Replaces the session's effective compiled and server-defined attack facts.
    pub(crate) fn set_attack_timings(
        &mut self,
        timings: Arc<BTreeMap<Box<str>, protocol::ItemAttackTiming>>,
    ) {
        if !self
            .attack_timings
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &timings))
        {
            self.attack_timings = Some(timings);
            self.presentation_generation = Arc::new(());
        }
    }

    /// Shares the same selected-item facts with packet admission and animation.
    pub(crate) fn attack_timing(&self, identifier: &str) -> Option<&protocol::ItemAttackTiming> {
        self.attack_timings.as_ref()?.get(identifier)
    }

    /// Keeps this runtime's armor across actor removal and dimension resets (the local player).
    pub(crate) fn set_persistent_armor_runtime(&mut self, runtime_id: u64) {
        self.persistent_armor_runtime = Some(runtime_id);
    }

    #[cfg(test)]
    pub(crate) fn clear(&mut self) {
        self.presentation_generation = Arc::new(());
        self.registry.clear();
        self.retail_only = false;
        self.armor.clear();
        self.clear_actor_state();
    }

    pub(crate) fn clear_actor_state(&mut self) {
        self.equipment.clear();
        self.pending.clear();
        let persistent = self.persistent_armor_runtime;
        self.armor
            .retain(|runtime_id, _| Some(*runtime_id) == persistent);
    }

    pub(crate) fn remove(&mut self, lifetime: ActorLifetimeId) {
        for hand in HANDS {
            self.equipment.remove(&(lifetime, hand));
        }
        self.pending.retain(|(actor, _)| *actor != lifetime);
        if self.persistent_armor_runtime != Some(lifetime.runtime_id) {
            self.armor.remove(&lifetime.runtime_id);
        }
    }

    /// Seeds the main hand after the actor store has retired any conflicting lifetimes.
    pub(crate) fn insert_spawn(
        &mut self,
        lifetime: ActorLifetimeId,
        sequence: u64,
        stack: NetworkItemStack,
    ) {
        let Some(item) = self.canonicalize(&stack) else {
            return;
        };
        let unresolved = !item.identity.is_empty() && item.identifier.is_none();
        let key = (lifetime, ActorHandedness::Right);
        self.equipment.insert(
            key,
            ActorEquipmentSnapshot {
                actor: lifetime,
                event: event_identity(
                    lifetime,
                    sequence,
                    ActorSourceTick::IngressSequence(sequence),
                ),
                item,
                inventory_slot: -1,
                selected_slot: 0,
                window_id: ActorEquipmentSnapshot::SPAWN_WINDOW,
                hand: ActorHandedness::Right,
                hand_defaulted: true,
            },
        );
        if unresolved {
            self.retain_pending(key);
        }
    }

    /// Sets a dropped stack's count, capped at the item's stack limit when known. Zero discards the
    /// stack, so a later count cannot bring it back.
    pub(crate) fn set_dropped_count(&mut self, lifetime: ActorLifetimeId, count: u8) {
        let key = (lifetime, ActorHandedness::Right);
        let Some(identity) = self
            .get_in_hand(lifetime, ActorHandedness::Right)
            .map(|equipment| equipment.item.identity)
            .filter(|identity| !identity.is_empty())
        else {
            return;
        };
        let limit = self.animation_fact(identity.network_id).max_stack_size;
        let count = limit.map_or(count, |limit| count.min(limit));
        if count == 0 {
            self.equipment.remove(&key);
            self.pending.retain(|pending| *pending != key);
        } else if let Some(equipment) = self.equipment.get_mut(&key) {
            equipment.item.identity.count = u16::from(count);
        }
    }

    pub(crate) fn apply_equipment(
        &mut self,
        lifetime: ActorLifetimeId,
        sequence: u64,
        equipment: EquipmentEvent,
    ) -> bool {
        let Some(item) = self.canonicalize(&equipment.stack) else {
            return false;
        };
        let unresolved = !item.identity.is_empty() && item.identifier.is_none();
        let (hand, hand_defaulted) = equipment
            .handedness
            .map_or((ActorHandedness::Right, true), |hand| (hand, false));
        let key = (lifetime, hand);
        self.equipment.insert(
            key,
            ActorEquipmentSnapshot {
                actor: lifetime,
                event: event_identity(
                    lifetime,
                    sequence,
                    ActorSourceTick::IngressSequence(sequence),
                ),
                item,
                inventory_slot: equipment.inventory_slot,
                selected_slot: equipment.selected_slot,
                window_id: equipment.window_id,
                hand,
                hand_defaulted,
            },
        );
        self.pending.retain(|pending| *pending != key);
        if unresolved {
            self.retain_pending(key);
        }
        true
    }

    /// Stores all five worn stacks, or rejects the event if any stack's NBT digest is wrong.
    pub(crate) fn apply_armor(
        &mut self,
        lifetime: ActorLifetimeId,
        sequence: u64,
        event: &ArmorEquipmentEvent,
    ) -> bool {
        let (Some(helmet), Some(chestplate), Some(leggings), Some(boots), Some(body)) = (
            self.armor_piece(&event.helmet),
            self.armor_piece(&event.chestplate),
            self.armor_piece(&event.leggings),
            self.armor_piece(&event.boots),
            self.armor_piece(&event.body),
        ) else {
            return false;
        };
        self.armor.insert(
            lifetime.runtime_id,
            ActorArmorSnapshot {
                actor: lifetime,
                event: event_identity(
                    lifetime,
                    sequence,
                    ActorSourceTick::IngressSequence(sequence),
                ),
                helmet,
                chestplate,
                leggings,
                boots,
                body,
            },
        );
        true
    }

    pub(crate) fn armor(&self, runtime_id: u64) -> Option<&ActorArmorSnapshot> {
        self.armor.get(&runtime_id)
    }

    fn armor_piece(&self, stack: &NetworkItemStack) -> Option<ActorArmorPiece> {
        Some(ActorArmorPiece {
            item: self.canonicalize(stack)?,
            dye_rgb: protocol::item_custom_color(&stack.extra_data),
        })
    }

    /// Copies negotiated animation facts by numeric item identity.
    pub(crate) fn animation_fact(&self, network_id: i32) -> assets::facts::ItemFact {
        let facts = if self.facts.kind(network_id).is_some() {
            &self.facts
        } else {
            retail_animation_facts()
        };
        *facts.get(network_id)
    }

    /// Empty hands carry network ID zero and never inherit a registry entry's tags.
    pub(crate) fn held_custom_tags(&self, network_id: i32) -> Option<Arc<BTreeSet<Arc<str>>>> {
        if network_id == 0 {
            return None;
        }
        self.facts.custom_tags(network_id)
    }

    pub(crate) fn apply_registry(&mut self, registry: ItemRegistryEvent) -> bool {
        let Some(facts) = inventory::SessionItemFacts::from_registry(
            assets::facts::ItemFacts::builtin().expect("valid pinned item facts"),
            &registry,
        ) else {
            self.skipped_registries = self.skipped_registries.saturating_add(1);
            if self.skipped_registries.is_power_of_two() {
                tracing::warn!(
                    skipped = self.skipped_registries,
                    entries = registry.entries.len(),
                    "Skipping item registry outside numeric admission bounds"
                );
            }
            return false;
        };
        // The first server registry overlays the retail records constructed at startup.
        let mut next = if self.retail_only {
            std::mem::take(&mut self.registry)
        } else {
            built_in_registry(self.assets.as_deref())
        };
        self.retail_only = false;
        for entry in registry.entries.iter() {
            next.insert(
                entry.network_id,
                registry_record(entry, self.assets.as_deref()),
            );
        }
        self.facts = facts;
        self.registry = next;
        self.rebuild_use_profiles();

        let runtimes = self.armor.keys().copied().collect::<Vec<_>>();
        for runtime_id in runtimes {
            let Some(mut snapshot) = self.armor.remove(&runtime_id) else {
                continue;
            };
            for piece in [
                &mut snapshot.helmet,
                &mut snapshot.chestplate,
                &mut snapshot.leggings,
                &mut snapshot.boots,
                &mut snapshot.body,
            ] {
                self.refresh_stack_facts(&mut piece.item);
            }
            self.armor.insert(runtime_id, snapshot);
        }

        let keys = self.equipment.keys().copied().collect::<Vec<_>>();
        self.pending.clear();
        for key in keys {
            let Some(mut equipment) = self.equipment.remove(&key) else {
                continue;
            };
            self.refresh_stack_facts(&mut equipment.item);
            let item = &equipment.item;
            let unresolved = !item.identity.is_empty() && item.identifier.is_none();
            self.equipment.insert(key, equipment);
            if unresolved {
                self.retain_pending(key);
            }
        }
        true
    }

    /// Refreshes registry-owned facts without rebuilding or losing retained stack metadata.
    fn refresh_stack_facts(&self, item: &mut CanonicalItemStack) {
        let resolved = self.resolve_identity(item.identity);
        item.use_animation = resolved.use_animation;
        item.grip = resolved.grip;
        item.glint = resolved.glint;
        item.identifier = resolved.identifier;
        if item
            .identifier
            .as_deref()
            .is_some_and(|identifier| identifier != assets::gui_item::SHIELD_IDENTIFIER)
        {
            item.shield_pattern = None;
        }
        item.visual = resolved.visual;
        item.durability = resolved.durability;
        item.charged_projectile_role = self.projectile_role(item.charged_projectile.as_deref());
    }

    pub(crate) fn get(&self, lifetime: ActorLifetimeId) -> Option<&ActorEquipmentSnapshot> {
        HANDS
            .into_iter()
            .filter_map(|hand| self.get_in_hand(lifetime, hand))
            .max_by_key(|equipment| equipment.event.ingress_sequence)
    }

    pub(crate) fn get_in_hand(
        &self,
        lifetime: ActorLifetimeId,
        hand: ActorHandedness,
    ) -> Option<&ActorEquipmentSnapshot> {
        self.equipment.get(&(lifetime, hand))
    }

    pub(crate) fn pending_count(&self) -> usize {
        self.pending.len()
    }

    pub(crate) fn canonicalize(&self, stack: &NetworkItemStack) -> Option<CanonicalItemStack> {
        let digest: [u8; 32] = if stack.extra_data.is_empty() {
            NetworkItemStack::empty().nbt_digest
        } else {
            Sha256::digest(stack.extra_data.as_ref()).into()
        };
        if digest != stack.nbt_digest {
            return None;
        }
        let identity = ItemStackIdentity {
            network_id: stack.network_id,
            metadata: stack.metadata,
            stack_network_id: stack.stack_network_id,
            count: stack.count,
            nbt_digest: stack.nbt_digest,
            block_runtime_id: stack.block_runtime_id,
        };
        let identity = if identity.count == 0 {
            ItemStackIdentity::empty()
        } else if identity.network_id == 0 {
            return None;
        } else {
            identity
        };
        let mut item = self.resolve_identity(identity);
        item.charged_projectile = protocol::item_charged_projectile(&stack.extra_data);
        item.charged_projectile_role = self.projectile_role(item.charged_projectile.as_deref());
        item.damage = protocol::item_stack_damage(stack);
        item.enchanted = protocol::item_has_enchantment_list(&stack.extra_data);
        item.trim = protocol::item_trim(&stack.extra_data);
        item.map_id = protocol::item_map_id(&stack.extra_data);
        item.shield_pattern = item
            .identifier
            .as_deref()
            .is_none_or(|identifier| identifier == assets::gui_item::SHIELD_IDENTIFIER)
            .then(|| protocol::item_shield_pattern(&stack.extra_data))
            .flatten()
            .map(Arc::new);
        Some(item)
    }

    /// Reads a retained intrinsic disposition; missing numeric aliases stay unresolved.
    pub(crate) fn item_glint(&self, network_id: i32) -> assets::item::glint::ItemGlint {
        self.registry
            .get(&network_id)
            .map_or(Default::default(), |record| record.glint)
    }

    /// Resolves stack projectile metadata against this registry's admitted identities.
    fn projectile_role(&self, identifier: Option<&str>) -> assets::item_use::ItemProjectileRole {
        identifier
            .and_then(|key| self.projectile_roles.get(key))
            .copied()
            .unwrap_or_default()
    }

    /// The registry identifier for an item network id.
    pub(crate) fn identifier_for_network_id(&self, network_id: i32) -> Option<Arc<str>> {
        self.registry
            .get(&network_id)
            .map(|record| Arc::clone(&record.identifier))
    }

    /// Borrows the target of an explicit block placer on this numeric registry entry.
    pub(crate) fn item_block_placer(&self, network_id: i32) -> Option<&str> {
        self.registry
            .get(&network_id)?
            .components
            .as_ref()?
            .block_placer
            .as_deref()
    }

    /// Whether an item that takes the interact button supplies its own interact text; `None`
    /// for an item that does not take it.
    pub(crate) fn interact_text(&self, network_id: i32) -> Option<bool> {
        let record = self.registry.get(&network_id)?;
        let declared = record.components.as_ref().and_then(|c| c.interact_text);
        declared.or_else(|| assets::facts::native_interact_text(&record.identifier))
    }

    /// The identifier [`Self::canonicalize`] gives `stack`, without hashing or reading its NBT.
    pub(crate) fn stack_identifier(&self, stack: &NetworkItemStack) -> Option<Arc<str>> {
        (!stack.is_empty())
            .then(|| self.identifier_for_network_id(stack.network_id))
            .flatten()
    }

    /// The network id the session gave an item identifier.
    pub(crate) fn network_id_for_identifier(&self, identifier: &str) -> Option<i32> {
        self.registry
            .iter()
            .find_map(|(id, record)| (record.identifier.as_ref() == identifier).then_some(*id))
    }

    fn resolve_identity(&self, identity: ItemStackIdentity) -> CanonicalItemStack {
        if identity.is_empty() {
            return CanonicalItemStack {
                trim: None,
                use_animation: assets::item_use::ItemUseAnimation::None,
                charged_projectile_role: assets::item_use::ItemProjectileRole::None,
                grip: assets::item::grip::ItemGrip::Unresolved,
                glint: assets::item::glint::ItemGlint::Unresolved,
                identity,
                identifier: None,
                visual: ItemVisualRoute::EmptyHand,
                map_id: None,
                shield_pattern: None,
                charged_projectile: None,
                damage: None,
                durability: assets::item::durability::ItemDurability::NotDamageable,
                enchanted: false,
            };
        }
        let record = self.registry.get(&identity.network_id);
        let visual = visual::classify_retained_block(
            record.map_or(ItemVisualRoute::Missing, |record| {
                self.record_visual(record, identity.metadata, identity.block_runtime_id)
            }),
            identity.block_runtime_id,
        );
        CanonicalItemStack {
            trim: None,
            use_animation: self.item_use_profile(identity.network_id).animation,
            charged_projectile_role: assets::item_use::ItemProjectileRole::None,
            grip: record.map_or(Default::default(), |record| record.grip),
            glint: record.map_or(Default::default(), |record| record.glint),
            identity,
            identifier: record.map(|record| Arc::clone(&record.identifier)),
            visual,
            map_id: None,
            shield_pattern: None,
            charged_projectile: None,
            damage: None,
            durability: record.map_or(
                assets::item::durability::ItemDurability::Unresolved,
                |record| record.durability,
            ),
            enchanted: false,
        }
    }

    /// Queues a fresh key. Updates remove the old key first and registry refreshes rebuild the queue.
    fn retain_pending(&mut self, key: EquipmentKey) {
        if self.pending.len() < MAX_PENDING_ITEM_RESOLUTIONS {
            self.pending.push_back(key);
        }
    }
}

/// Admits retail fallback once, independently of the server registry's size and ID span.
fn retail_animation_facts() -> &'static inventory::SessionItemFacts {
    static FACTS: OnceLock<inventory::SessionItemFacts> = OnceLock::new();
    FACTS.get_or_init(|| {
        inventory::SessionItemFacts::from_registry(
            assets::facts::ItemFacts::builtin().expect("valid pinned item facts"),
            &ItemRegistryEvent {
                entries: protocol::vanilla_item_registry(),
            },
        )
        .expect("valid pinned retail item registry")
    })
}

/// Admits the retail registry through the same compiled facts as server entries.
fn built_in_registry(
    assets: Option<&RuntimeEntityAssets>,
) -> BTreeMap<i32, CanonicalItemRegistryRecord> {
    protocol::vanilla_item_registry()
        .iter()
        .map(|entry| (entry.network_id, registry_record(entry, assets)))
        .collect()
}

/// Resolves item-owned facts once for this registry generation.
fn registry_record(
    entry: &ItemRegistryEntry,
    assets: Option<&RuntimeEntityAssets>,
) -> CanonicalItemRegistryRecord {
    CanonicalItemRegistryRecord {
        unmodified_native: use_profile::unmodified_native(entry),
        grip: grip::resolve(entry, assets),
        glint: glint::resolve(entry, assets),
        identifier: Arc::clone(&entry.identifier),
        visuals: visual::VisualVariants::locate(&entry.identifier, assets),
        network_id: entry.network_id,
        component_based: entry.component_based,
        version: entry.version,
        component_digest: entry.component_digest,
        components: entry.components.clone(),
        armour: armour::resolve(entry, assets),
        durability: resolve_item_durability(entry, assets),
    }
}

fn event_identity(
    actor: ActorLifetimeId,
    ingress_sequence: u64,
    source_tick: ActorSourceTick,
) -> ActorEventIdentity {
    ActorEventIdentity {
        session_id: actor.session_id,
        dimension: actor.dimension,
        actor_lifetime: actor.spawn_revision,
        ingress_sequence,
        source_tick,
    }
}

#[cfg(test)]
mod equip_identity_tests {
    use super::*;

    fn vanilla_network_id(identifier: &str) -> i32 {
        protocol::vanilla_item_registry()
            .iter()
            .find(|item| item.identifier.as_ref() == identifier)
            .unwrap()
            .network_id
    }

    #[test]
    fn a_second_sparse_registry_restores_overridden_retail_items() {
        let mut store = ItemStateStore::diagnostic();
        let id = vanilla_network_id("minecraft:iron_sword");
        let mut entry = protocol::vanilla_item_registry()
            .iter()
            .find(|item| item.network_id == id)
            .unwrap()
            .clone();
        entry.identifier = Arc::from("test:replacement");
        assert!(store.apply_registry(ItemRegistryEvent {
            entries: Arc::from([entry])
        }));
        assert_eq!(
            store.identifier_for_network_id(id).as_deref(),
            Some("test:replacement")
        );
        assert!(store.apply_registry(ItemRegistryEvent {
            entries: Arc::from([])
        }));
        assert_eq!(
            store.identifier_for_network_id(id).as_deref(),
            Some("minecraft:iron_sword")
        );
    }

    /// Per-frame readers ask only for the identifier, so it must match the full resolve.
    #[test]
    fn stack_identifiers_match_canonical_stacks() {
        let store = ItemStateStore::diagnostic();
        let sword = vanilla_network_id("minecraft:iron_sword");
        for (network_id, count) in [(sword, 1), (sword, 0), (0, 1), (0, 0), (i32::MAX, 1)] {
            let extra: Arc<[u8]> = Arc::from([0_u8; 10]);
            let stack = NetworkItemStack {
                network_id,
                count,
                nbt_digest: Sha256::digest(&extra).into(),
                extra_data: extra,
                ..Default::default()
            };
            assert_eq!(
                store.stack_identifier(&stack),
                store.canonicalize(&stack).and_then(|item| item.identifier),
                "{network_id} x{count}"
            );
        }
    }

    /// The held identity animation compares ignores count and reads durability from stack tags.
    #[test]
    fn canonical_stacks_drop_count_and_read_tag_damage() {
        let store = ItemStateStore::diagnostic();
        let mut stack = NetworkItemStack {
            network_id: vanilla_network_id("minecraft:potion"),
            count: 2,
            metadata: 21,
            ..Default::default()
        };
        let before = store.canonicalize(&stack).unwrap();
        stack.count = 1;
        let after = store.canonicalize(&stack).unwrap();
        assert_eq!(before.identifier, after.identifier);
        assert_eq!(before.identity.metadata, after.identity.metadata);

        let network_id = vanilla_network_id("minecraft:iron_sword");
        for damage in [0_u32, 10] {
            let mut extra = vec![0xff, 0xff, 1, 10, 0, 0, 3, 6, 0];
            extra.extend_from_slice(b"Damage");
            extra.extend_from_slice(&damage.to_le_bytes());
            extra.push(0);
            let item = store
                .canonicalize(&NetworkItemStack {
                    network_id,
                    count: 1,
                    nbt_digest: Sha256::digest(&extra).into(),
                    extra_data: extra.into(),
                    ..Default::default()
                })
                .unwrap();
            assert_eq!(item.damage, Some(damage));
        }
    }
}
