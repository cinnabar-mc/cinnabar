//! App-owned authoritative gameplay-HUD state beyond the basic stat rows:
//! status effects, air, freezing, and the local mount. The local offhand is
//! read from the inventory ledger, not retained here. Every field mirrors
//! server state the Bedrock protocol actually exposes; nothing here invents
//! state.

use protocol::{
    ActorEffectAction, ActorEffectEvent, ActorMetadata, ActorMetadataValue, CanonicalCell,
    InventoryEvent, NetworkItemStack, project_container_cell,
};

pub const MAX_HUD_EFFECTS: usize = assets::EFFECT_DESCRIPTORS.len();

/// Pinned protocol-1001 SetEntityData keys consumed by the HUD.
/// (`MetadataDictionaryItemKey::{Air, MaxAirdataMaxAir, FreezingEffectStrength}`.)
const METADATA_KEY_AIR_SUPPLY: u32 = 7;
const METADATA_KEY_MAX_AIR_SUPPLY: u32 = 42;
const METADATA_KEY_FREEZING_EFFECT_STRENGTH: u32 = 120;
/// The interact text the server sets on the local player for the entity it can interact with.
const METADATA_KEY_INTERACT_TEXT: u32 = 100;

/// Pinned vanilla Bedrock effect ids whose hearts recolor (poison family and
/// wither). Fatal poison shares poison's presentation.
const EFFECT_ID_POISON: i32 = 19;
const EFFECT_ID_WITHER: i32 = 20;
const EFFECT_ID_FATAL_POISON: i32 = 25;

/// Effects blink through their final 10 s (200 ticks).
pub(super) const EFFECT_BLINK_TICKS: u64 = 200;

/// Whether the shared registry admits a persistent HUD icon for this effect.
pub const fn is_renderable_effect_id(effect_id: i32) -> bool {
    match assets::effect_descriptor(effect_id) {
        Some(descriptor) => descriptor.icon.is_some(),
        None => false,
    }
}

/// One retained authoritative status effect.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HudEffect {
    pub effect_id: i32,
    pub amplifier: i32,
    pub ambient: bool,
    pub particles: bool,
    /// Presentation tick after which the effect is no longer presented. `None` is an
    /// effectively infinite (negative wire duration) effect.
    pub expires_at_tick: Option<u64>,
}

impl HudEffect {
    #[must_use]
    pub fn visible_at_tick(&self, now_tick: Option<u64>) -> bool {
        match (self.expires_at_tick, now_tick) {
            (None, _) => true,
            // Without a server clock the effect stays visible until removed.
            (Some(_), None) => true,
            (Some(expires), Some(now)) => now < expires,
        }
    }

    /// Remaining ticks, used for the expiry blink.
    #[must_use]
    pub fn remaining_ticks(&self, now_tick: Option<u64>) -> Option<u64> {
        match (self.expires_at_tick, now_tick) {
            (Some(expires), Some(now)) => Some(expires.saturating_sub(now)),
            _ => None,
        }
    }

    /// The first tick after `now` at which the effect may draw differently: each one from its
    /// expiry blink's start to its expiry. None once expired, or when it never expires.
    pub(super) fn next_change(&self, now: u64) -> Option<u64> {
        let expires = self.expires_at_tick.filter(|expires| now < *expires)?;
        let blinks = expires.saturating_sub(EFFECT_BLINK_TICKS - 1);
        Some(blinks.max(now + 1))
    }
}

/// Heart row recolor derived from authoritative effects and freezing state.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum HeartVariant {
    #[default]
    Normal,
    Poisoned,
    Withered,
    Frozen,
}

/// The local player's worn armor stacks, helmet to boots.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ArmorSlots {
    pub helmet: NetworkItemStack,
    pub chestplate: NetworkItemStack,
    pub leggings: NetworkItemStack,
    pub boots: NetworkItemStack,
}

/// Bounded diagnostics for skipped/odd gameplay-HUD data. Odd remote values
/// are counted and dropped; they never end the session.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GameplayHudDiagnostics {
    pub skipped_effect_actions: u64,
    pub evicted_effects: u64,
    pub odd_metadata_values: u64,
    pub dropped_inventory_events: u64,
    /// Well-formed attribute updates whose values were semantically odd
    /// (non-finite, inverted range); the field was skipped, never fatal.
    pub odd_attribute_values: u64,
    /// Well-formed HUD/game-mode packets carrying semantically odd values
    /// (negative SetHealth, negative title durations, unknown modes).
    pub odd_hud_packets: u64,
    /// Server chat rows beyond the retention byte bound, skipped whole.
    pub oversized_chat_rows: u64,
    /// Effect ids outside the pinned renderable table, skipped so they can
    /// never evict a renderable effect from the bounded list.
    pub unknown_effect_ids: u64,
    /// Well-formed inventory events whose container identity resolved onto no
    /// canonical cell (unknown container codes, unreviewed surfaces, or
    /// indices outside every mapped surface). Typed counted leniency: the
    /// event is skipped whole and mutates no mirror cell.
    pub unknown_container_events: u64,
}

/// App-owned retained gameplay HUD state fed exclusively by committed
/// authoritative events.
#[derive(Clone, Debug, Default)]
pub struct GameplayHudState {
    effects: Vec<HudEffect>,
    air_supply_ticks: Option<i16>,
    max_air_supply_ticks: Option<i16>,
    freezing_strength: f32,
    saturation: Option<f32>,
    hardcore: bool,
    /// The `showcoordinates` / `showdaysplayed` world rules.
    show_coordinates: bool,
    show_days_played: bool,
    mount_unique_id: Option<i64>,
    interact_text: bool, // the server's interact text is non-empty
    diagnostics: GameplayHudDiagnostics,
}

/// The values local attributes and metadata write, with the diagnostics that count odd ones.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct LocalValues {
    air: [Option<i16>; 2],
    freezing_strength: f32,
    saturation: Option<f32>,
    interact_text: bool,
    diagnostics: GameplayHudDiagnostics,
}

impl GameplayHudState {
    pub(super) const fn local_values(&self) -> LocalValues {
        LocalValues {
            air: [self.air_supply_ticks, self.max_air_supply_ticks],
            freezing_strength: self.freezing_strength,
            saturation: self.saturation,
            interact_text: self.interact_text,
            diagnostics: self.diagnostics,
        }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    #[must_use]
    pub const fn diagnostics(&self) -> GameplayHudDiagnostics {
        self.diagnostics
    }

    #[must_use]
    pub fn effects(&self) -> &[HudEffect] {
        &self.effects
    }

    /// Air `(current, maximum)` in ticks when both authoritative values are
    /// known and coherent.
    #[must_use]
    pub fn air_ticks(&self) -> Option<(u16, u16)> {
        let current = self.air_supply_ticks?;
        let maximum = self.max_air_supply_ticks?;
        if maximum <= 0 {
            return None;
        }
        let maximum = maximum as u16;
        let current = current.clamp(0, maximum as i16) as u16;
        Some((current, maximum))
    }

    #[cfg(test)]
    #[must_use]
    pub const fn freezing_strength(&self) -> f32 {
        self.freezing_strength
    }

    #[must_use]
    pub const fn mount_unique_id(&self) -> Option<i64> {
        self.mount_unique_id
    }

    /// Whether the server currently offers the local player an entity interaction.
    #[must_use]
    pub const fn has_interact_text(&self) -> bool {
        self.interact_text
    }

    /// The heart recolor derived from authoritative effects and freezing.
    /// Poison wins over wither, and both win over freezing.
    #[must_use]
    pub fn heart_variant(&self, now_tick: Option<u64>) -> HeartVariant {
        let mut variant = if self.freezing_strength >= 1.0 {
            HeartVariant::Frozen
        } else {
            HeartVariant::Normal
        };
        for effect in &self.effects {
            if !effect.visible_at_tick(now_tick) {
                continue;
            }
            match effect.effect_id {
                EFFECT_ID_WITHER => variant = HeartVariant::Withered,
                EFFECT_ID_POISON | EFFECT_ID_FATAL_POISON => return HeartVariant::Poisoned,
                _ => {}
            }
        }
        variant
    }

    pub fn set_hardcore(&mut self, hardcore: bool) {
        self.hardcore = hardcore;
    }

    #[must_use]
    pub const fn hardcore(&self) -> bool {
        self.hardcore
    }

    /// Applies the rules `rules` names, leaving the others as they were.
    pub fn apply_hud_rules(&mut self, rules: protocol::HudRules) {
        if let Some(show) = rules.show_coordinates {
            self.show_coordinates = show;
        }
        if let Some(show) = rules.show_days_played {
            self.show_days_played = show;
        }
    }

    #[must_use]
    pub const fn show_coordinates(&self) -> bool {
        self.show_coordinates
    }

    #[must_use]
    pub const fn show_days_played(&self) -> bool {
        self.show_days_played
    }

    /// Records the authoritative saturation level; non-finite values are ignored.
    pub fn set_saturation(&mut self, saturation: f32) {
        if saturation.is_finite() {
            self.saturation = Some(saturation);
        }
    }

    /// Latest replicated food saturation; absence means the server has supplied no accepted value.
    pub const fn saturation(&self) -> Option<f32> {
        self.saturation
    }

    /// True once saturation is known to be exhausted, which shakes the hunger row.
    #[must_use]
    pub fn saturation_empty(&self) -> bool {
        self.saturation.is_some_and(|value| value <= 0.0)
    }

    /// Whether Regeneration (Bedrock effect 10) is active, which bobs the hearts.
    #[must_use]
    pub fn regeneration_active(&self, now_tick: Option<u64>) -> bool {
        self.effects
            .iter()
            .any(|effect| effect.effect_id == 10 && effect.visible_at_tick(now_tick))
    }

    /// Whether the pinned hunger-effect recolor applies (Bedrock effect 17).
    #[must_use]
    pub fn hunger_effect_active(&self, now_tick: Option<u64>) -> bool {
        self.effects
            .iter()
            .any(|effect| effect.effect_id == 17 && effect.visible_at_tick(now_tick))
    }

    pub fn apply_effect(&mut self, event: ActorEffectEvent) {
        let expires_at_tick = if event.duration_ticks < 0 {
            None
        } else {
            Some(event.tick.saturating_add(event.duration_ticks as u64))
        };
        match event.action {
            ActorEffectAction::Add | ActorEffectAction::Update => {
                // An id outside the pinned renderable table is odd remote
                // data: counted and skipped, never stored, so it cannot evict
                // a renderable effect from the bounded list.
                if !is_renderable_effect_id(event.effect_id) {
                    self.diagnostics.unknown_effect_ids =
                        self.diagnostics.unknown_effect_ids.saturating_add(1);
                    return;
                }
                if let Some(existing) = self
                    .effects
                    .iter_mut()
                    .find(|effect| effect.effect_id == event.effect_id)
                {
                    existing.amplifier = event.amplifier;
                    existing.ambient = event.ambient;
                    existing.particles = event.particles;
                    existing.expires_at_tick = expires_at_tick;
                    return;
                }
                if self.effects.len() >= MAX_HUD_EFFECTS {
                    // Bounded retention: evict the soonest-expiring effect so a
                    // hostile stream cannot grow the list.
                    let Some(evict) = self
                        .effects
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, effect)| effect.expires_at_tick.unwrap_or(u64::MAX))
                        .map(|(index, _)| index)
                    else {
                        return;
                    };
                    self.effects.swap_remove(evict);
                    self.diagnostics.evicted_effects =
                        self.diagnostics.evicted_effects.saturating_add(1);
                }
                self.effects.push(HudEffect {
                    effect_id: event.effect_id,
                    amplifier: event.amplifier,
                    ambient: event.ambient,
                    particles: event.particles,
                    expires_at_tick,
                });
            }
            ActorEffectAction::Remove => {
                self.effects
                    .retain(|effect| effect.effect_id != event.effect_id);
            }
            ActorEffectAction::Unknown(_) => {
                self.diagnostics.skipped_effect_actions =
                    self.diagnostics.skipped_effect_actions.saturating_add(1);
            }
        }
    }

    /// Drops effects that expired on the authoritative clock. The vanilla
    /// client counts durations down locally; the server's Remove stays the
    /// final authority for early clears.
    /// Whether any expired.
    pub fn expire_effects(&mut self, now_tick: Option<u64>) -> bool {
        let Some(now) = now_tick else { return false };
        let before = self.effects.len();
        self.effects
            .retain(|effect| effect.visible_at_tick(Some(now)));
        self.effects.len() != before
    }

    /// Counts one semantically odd attribute value that was skipped.
    pub fn note_odd_attribute(&mut self) {
        self.diagnostics.odd_attribute_values =
            self.diagnostics.odd_attribute_values.saturating_add(1);
    }

    /// Counts one semantically odd HUD/game-mode packet that was skipped.
    pub fn note_odd_hud_packet(&mut self) {
        self.diagnostics.odd_hud_packets = self.diagnostics.odd_hud_packets.saturating_add(1);
    }

    /// Counts one oversized server chat row that was skipped whole.
    pub fn note_oversized_chat_row(&mut self) {
        self.diagnostics.oversized_chat_rows =
            self.diagnostics.oversized_chat_rows.saturating_add(1);
    }

    pub fn apply_metadata(&mut self, metadata: &[ActorMetadata]) {
        for entry in metadata {
            match (entry.key, &entry.value) {
                (METADATA_KEY_AIR_SUPPLY, ActorMetadataValue::Short(value)) => {
                    self.air_supply_ticks = Some(*value);
                }
                (METADATA_KEY_MAX_AIR_SUPPLY, ActorMetadataValue::Short(value)) => {
                    if *value > 0 {
                        self.max_air_supply_ticks = Some(*value);
                    } else {
                        self.diagnostics.odd_metadata_values =
                            self.diagnostics.odd_metadata_values.saturating_add(1);
                    }
                }
                (METADATA_KEY_FREEZING_EFFECT_STRENGTH, ActorMetadataValue::Float(value)) => {
                    if value.is_finite() {
                        self.freezing_strength = value.clamp(0.0, 1.0);
                    } else {
                        self.diagnostics.odd_metadata_values =
                            self.diagnostics.odd_metadata_values.saturating_add(1);
                    }
                }
                (METADATA_KEY_INTERACT_TEXT, ActorMetadataValue::String(text)) => {
                    self.interact_text = !text.is_empty();
                }
                (
                    METADATA_KEY_AIR_SUPPLY
                    | METADATA_KEY_MAX_AIR_SUPPLY
                    | METADATA_KEY_FREEZING_EFFECT_STRENGTH
                    | METADATA_KEY_INTERACT_TEXT,
                    _,
                ) => {
                    // A known key with an unexpected wire type is odd remote
                    // data: count it and keep the previous value.
                    self.diagnostics.odd_metadata_values =
                        self.diagnostics.odd_metadata_values.saturating_add(1);
                }
                _ => {}
            }
        }
    }

    pub fn set_mount(&mut self, ridden_unique_id: Option<i64>) {
        self.mount_unique_id = ridden_unique_id;
    }

    /// Counts inventory diagnostics; the ledger owns every inventory cell, offhand included.
    pub fn apply_inventory(&mut self, event: &InventoryEvent) {
        for slot_event in event.slot_updates() {
            match project_container_cell(&slot_event.identity.container, slot_event.identity.slot) {
                // The gesture ledger owns player-inventory cells.
                Some(CanonicalCell::PlayerInventory(_)) => {}
                Some(CanonicalCell::Offhand) => {}
                Some(_) => {
                    self.diagnostics.dropped_inventory_events =
                        self.diagnostics.dropped_inventory_events.saturating_add(1);
                }
                None => {
                    self.diagnostics.unknown_container_events =
                        self.diagnostics.unknown_container_events.saturating_add(1);
                }
            }
        }
        match event {
            InventoryEvent::Content(content) => {
                // A content payload addresses its surface from index zero,
                // so the projected first cell identifies the surface.
                match project_container_cell(&content.container, 0) {
                    Some(CanonicalCell::PlayerInventory(_)) => {}
                    Some(CanonicalCell::Offhand) => {
                        if content.slots.is_empty() {
                            self.diagnostics.dropped_inventory_events =
                                self.diagnostics.dropped_inventory_events.saturating_add(1);
                        }
                    }
                    // Cursor, armor, and generic-storage surfaces resolve
                    // canonically but belong to their owning stores.
                    Some(_) => {
                        self.diagnostics.dropped_inventory_events =
                            self.diagnostics.dropped_inventory_events.saturating_add(1);
                    }
                    None => {
                        self.diagnostics.unknown_container_events =
                            self.diagnostics.unknown_container_events.saturating_add(1);
                    }
                }
            }
            InventoryEvent::Slot(_)
            | InventoryEvent::Trims(_)
            | InventoryEvent::Transaction(_)
            | InventoryEvent::FurnaceOptions(_)
            | InventoryEvent::RecipeUnlocks(_)
            | InventoryEvent::CraftingRules(_)
            | InventoryEvent::ArmorDamage(_)
            | InventoryEvent::Options(_) => {}
            InventoryEvent::Trade(_)
            | InventoryEvent::VirtualOpen(_)
            | InventoryEvent::VirtualClose(_) => {}
            // SelectedSlot is consumed by the caller's slot-precedence logic;
            // the remaining container events are not modeled yet.
            InventoryEvent::SelectedSlot(_)
            | InventoryEvent::Authority(_)
            | InventoryEvent::Response(_)
            | InventoryEvent::Open(_)
            | InventoryEvent::Close(_)
            | InventoryEvent::RegistryCleanup(_)
            | InventoryEvent::Data(_)
            | InventoryEvent::EnchantOptions(_)
            | InventoryEvent::Recipes(_)
            | InventoryEvent::Creative(_) => {
                self.diagnostics.dropped_inventory_events =
                    self.diagnostics.dropped_inventory_events.saturating_add(1);
            }
        }
    }
}
