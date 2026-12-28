//! Builds a mining target, or the refusal of a block press, from the player's current facts.

use super::{
    DestroyTarget, ToolWear, exempt_from_airborne_penalty, eyes_in_water, percent_roll,
    tool_break_damage, unbreaking_keeps_damage,
};
use crate::{
    interaction_authority::FrozenBlockObservation,
    melee::{RefusedDestroy, RefusedDestroyReason},
    movement::{MiningEffects, PhysicsCollisionRegistries},
};
use assets::compiled::block_destroy::BlockDestroyFacts;
use client_world::WorldAuthority;
use player_state::PlayerState;
use sim::{ComponentDigger, DestroyConditions, HeldTool, PaletteWorld};

const AQUA_AFFINITY_ENCHANTMENT_ID: i16 = 8;
const EFFICIENCY_ENCHANTMENT_ID: i16 = 15;
const UNBREAKING_ENCHANTMENT_ID: i16 = 17;

/// What an attack on the reached block does: start destroying it, or fail at the start.
pub enum DestroyObservation {
    Target(DestroyTarget),
    Refused(RefusedDestroy),
}

/// The block a component item's digger is resolved against.
pub struct DiggerQuery<'a> {
    pub digger: &'a protocol::ItemDigger,
    pub block: Option<&'a str>,
    pub states: Option<&'a [(std::sync::Arc<str>, protocol::CustomStateValue)]>,
    /// Unknown tags answer `None`.
    pub has_tag: &'a dyn Fn(&str) -> Option<bool>,
}

/// Destroy facts the host's packs own rather than the session's palettes.
pub trait DestroyCatalog {
    /// The block's native destroy facts.
    fn native(&self, runtime_id: u32) -> BlockDestroyFacts;
    /// Seconds to destroy a custom block with `item`.
    fn custom_seconds(
        &self,
        mining: &protocol::CustomBlockMining,
        item: Option<&str>,
        metadata: u32,
        has_tag: &dyn Fn(&str) -> bool,
    ) -> f32;
    /// The first matching digger entry's speed, before any Efficiency bonus.
    fn digger_speed(&self, query: DiggerQuery<'_>) -> Option<i32>;
}

/// The session state a destroy target reads.
pub struct DestroyContext<'a, C> {
    pub world: &'a WorldAuthority,
    pub collisions: &'a PhysicsCollisionRegistries,
    pub player: &'a PlayerState,
    pub catalog: &'a C,
    pub effects: MiningEffects,
    pub mode: Option<sim::MovementMode>,
}

/// A component digger's speed: an unmatched or undecidable digger mines like an empty hand.
#[must_use]
pub fn component_digger(
    speed: Option<i32>,
    use_efficiency: bool,
    efficiency_level: u8,
) -> ComponentDigger {
    let Some(speed) = speed else {
        return ComponentDigger {
            speed: 1.0,
            matched: false,
        };
    };
    let level = f32::from(efficiency_level);
    // The Efficiency bonus applies only when the digger opts in and the item is enchanted.
    let bonus = if use_efficiency && efficiency_level > 0 {
        level * level + 1.0
    } else {
        0.0
    };
    ComponentDigger {
        speed: speed as f32 + bonus,
        matched: true,
    }
}

impl<C: DestroyCatalog> DestroyContext<'_, C> {
    /// Resolves the destroy of an observed block already inside the pick range. Callers apply
    /// the Mine grant to targets; refusals are reported regardless of it.
    #[must_use]
    pub fn observe(&self, observed: FrozenBlockObservation) -> Option<DestroyObservation> {
        let caps = self.player.facts.game_mode_capabilities()?;
        let (world, target) = (self.world, &observed.target);
        let refused = |reason| {
            Some(DestroyObservation::Refused(RefusedDestroy {
                position: target.position,
                face: target.face,
                reason,
            }))
        };
        let item = &observed.selection.item;
        let mode = world.network_id_mode();
        let dimension = world.current_dimension();
        let palette = PaletteWorld::new(
            world.terrain(),
            self.collisions.registry(mode),
            dimension,
            Default::default(),
        );
        let minimum_y = world
            .dimension_range(dimension)
            .map_or(i32::MIN, |range| range.base_sub_chunk_y.saturating_mul(16));
        let markers = crate::edit_markers::resolve(
            self.collisions,
            mode,
            &palette,
            target.position,
            minimum_y,
        );
        let held =
            world.held_edit_item(item, protocol::ItemBlockList::CanDestroy, target.runtime_id);
        if !caps.permits_edit_in(held, markers) {
            return refused(RefusedDestroyReason::Denied);
        }
        let ledger = self.player.inventory.ledger();
        let instant = caps.instant_break;
        if instant && !crate::mining::can_destroy_in_creative(ledger, item.network_id()) {
            return refused(RefusedDestroyReason::CreativeNoBreak);
        }
        let fact = ledger.item_facts().get(item.network_id());
        let native = self.catalog.native(target.runtime_id);
        let mut destroy_facts = self
            .custom_destroy(target.runtime_id, item)
            .unwrap_or(native);
        // The shared carrier records the Education markers as breakable; their native hardness
        // is -1, so an admitted non-world-builder destroy must not complete.
        if caps.marker_target_is_indestructible(markers) {
            destroy_facts = BlockDestroyFacts::ProvisionalIndestructible;
        }
        let tool = HeldTool::from_facts(fact);
        let level =
            |id| protocol::item_enchantment_level(item.extra_data(), id).unwrap_or_default();
        // The mining request needs a stack network id; a client-authoritative break does not.
        let wear = tool.filter(|_| !instant).map(|tool| ToolWear {
            // Outstanding and corrected predictions outrank the stack's own tag.
            current_damage: ledger
                .predicted_slot_damage(observed.selection.slot)
                .or_else(|| {
                    protocol::item_extra_damage(item.extra_data())
                        .and_then(|damage| i32::try_from(damage).ok())
                })
                .unwrap_or(0),
            break_damage: if protocol::item_extra_unbreakable(item.extra_data())
                || !unbreaking_keeps_damage(level(UNBREAKING_ENCHANTMENT_ID), percent_roll())
            {
                0
            } else {
                tool_break_damage(tool.kind)
            },
            maximum: fact
                .durability
                .maximum()
                .and_then(|maximum| i32::try_from(maximum).ok()),
        });
        let [helmet, ..] = self.player.inventory.local_armor();
        let conditions = DestroyConditions {
            tool,
            component_digger: self.component_digger(target.runtime_id, native, item),
            efficiency_level: level(EFFICIENCY_ENCHANTMENT_ID),
            haste_amplifier: self.effects.haste,
            conduit_power_amplifier: self.effects.conduit_power,
            mining_fatigue_amplifier: self.effects.mining_fatigue,
            on_ground: true,
            flying: exempt_from_airborne_penalty(self.mode),
            riding: self.player.facts.mount_unique_id().is_some(),
            eyes_in_water: eyes_in_water(&palette, observed.ray.origin),
            aqua_affinity: protocol::item_enchantment_level(
                &helmet.extra_data,
                AQUA_AFFINITY_ENCHANTMENT_ID,
            )
            .is_some_and(|level| level > 0),
        };
        Some(DestroyObservation::Target(DestroyTarget {
            local_runtime_id: world.local_player_runtime_id(),
            position: target.position,
            face: target.face,
            runtime_id: target.runtime_id,
            wire_runtime_id: world.block_network_id(target.runtime_id)?,
            relative_hit: target.relative_hit,
            block: sim::BlockDestroyInfo::from_facts(destroy_facts),
            conditions,
            selection: observed.selection,
            wear,
            instant,
        }))
    }

    /// A custom block's destroy time for the held item, when it declares its own mining.
    fn custom_destroy(
        &self,
        runtime_id: u32,
        item: &protocol::VerifiedNetworkItemStack,
    ) -> Option<BlockDestroyFacts> {
        let (mining, effective_tools) = self
            .collisions
            .custom_block_mining(self.world.network_id_mode(), runtime_id)?;
        let ledger = self.player.inventory.ledger();
        let fact = ledger.item_facts().get(item.network_id());
        let entry = ledger.negotiated_item_entry(item.network_id());
        let builtin = assets::facts::ItemFacts::builtin().ok();
        let seconds = self.catalog.custom_seconds(
            mining,
            entry.map(|entry| entry.identifier.as_ref()),
            item.metadata(),
            &|tag| {
                entry.is_some_and(|entry| entry.item_tags.iter().any(|value| value.as_ref() == tag))
                    || builtin
                        .as_ref()
                        .and_then(|facts| facts.tag(tag))
                        .is_some_and(|tag| fact.tags.contains(tag))
            },
        );
        Some(BlockDestroyFacts::Custom {
            seconds_to_destroy_bits: seconds.to_bits(),
            effective_tools,
        })
    }

    /// A component item's digger speed for one block; a digger replaces the item's vanilla
    /// tool rules.
    fn component_digger(
        &self,
        runtime_id: u32,
        native: BlockDestroyFacts,
        item: &protocol::VerifiedNetworkItemStack,
    ) -> Option<ComponentDigger> {
        let digger = self
            .player
            .inventory
            .ledger()
            .negotiated_item_entry(item.network_id())?
            .components
            .as_ref()?
            .digger
            .as_deref()?;
        let (collisions, mode) = (self.collisions, self.world.network_id_mode());
        let tags = collisions.block_tags(mode, runtime_id);
        let speed = self.catalog.digger_speed(DiggerQuery {
            digger,
            block: collisions.block_identifier(mode, runtime_id),
            states: collisions.block_states(mode, runtime_id),
            has_tag: &|tag| {
                if tags.iter().any(|value| value.as_ref() == tag) {
                    Some(true)
                } else if collisions.block_tags_complete(mode, runtime_id) {
                    Some(false)
                } else {
                    native.native_tool_tag(tag)
                }
            },
        });
        let efficiency =
            protocol::item_enchantment_level(item.extra_data(), EFFICIENCY_ENCHANTMENT_ID)
                .unwrap_or(0);
        Some(component_digger(speed, digger.use_efficiency, efficiency))
    }
}
