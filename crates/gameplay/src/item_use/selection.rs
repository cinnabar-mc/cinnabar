//! Item-use requirements and selected-stack classification.
use super::{AirUse, ItemUseRuntime, Needs, RiptideUse, classify};
use crate::mining::FrozenMiningSelection;
use assets::item_use::ItemProjectileRole;
use client_world::WorldAuthority;
use inventory::{PlayerInventorySlot, inventory_ledger::InventoryTarget};
use player_state::PlayerState;
use protocol_ids::Enchantment;

/// Reads explicit animation facts first, then the admitted retail consumption profile.
/// Custom items without an explicit animation remain unresolved.
pub fn progress_animation(
    player: &PlayerState,
    world: &WorldAuthority,
    selected: &FrozenMiningSelection,
) -> Option<assets::facts::ItemUseAnimationFact> {
    use assets::{facts::ItemUseAnimationFact as Animation, item_use::ItemConsumption};
    let id = selected.item.network_id();
    let facts = player.inventory.item_facts();
    if let Some(animation) = facts.get(id).use_animation {
        return Some(animation);
    }
    facts.retail_id(id)?;
    match world.item_use_profile(id).consumption {
        ItemConsumption::Eat => Some(Animation::Eat),
        ItemConsumption::Drink | ItemConsumption::Honey => Some(Animation::Drink),
        _ => None,
    }
}

/// Resolves enchantment and durability only for a trident admitted by item facts.
pub fn selected_riptide_use(
    player: &PlayerState,
    world: &WorldAuthority,
    wet: bool,
) -> Option<RiptideUse> {
    let stack = player.selected_backing_stack()?;
    if !player
        .inventory
        .item_facts()
        .get(stack.network_id)
        .traits
        .contains(assets::facts::ItemTraits::TRIDENT)
    {
        return None;
    }
    let canonical = world.canonical_item_stack(stack)?;
    let damage = canonical.damage.unwrap_or(0);
    Some(RiptideUse {
        level: protocol::item_enchantment_level(
            &stack.extra_data,
            i16::from(Enchantment::Riptide.wire_value()),
        )
        .unwrap_or(0),
        wet,
        mounted: player.facts.mount_unique_id().is_some(),
        usable: canonical
            .durability
            .maximum()
            .is_some_and(|maximum| damage < maximum),
    })
}

/// Whether the selected stack is a brush, whose held use starts locally from its use on a
/// block rather than in the air.
pub fn selected_brush(player: &PlayerState, world: &WorldAuthority) -> bool {
    player
        .selected_backing_stack()
        .and_then(|stack| world.item_identifier(stack.network_id))
        .as_deref()
        == Some(assets::facts::BRUSH_IDENTIFIER)
}

/// The selected stack's authoritative air use, if supported.
pub fn selected_air_use(player: &PlayerState, world: &WorldAuthority) -> Option<AirUse> {
    selected_air_use_with_projectile(player, world, None)
}

/// Resolves the selected item with an optional predicted projectile override.
pub fn selected_air_use_with_projectile(
    player: &PlayerState,
    world: &WorldAuthority,
    projectile_override: Option<Option<assets::item_use::ItemProjectileRole>>,
) -> Option<AirUse> {
    let stack = player.selected_backing_stack()?;
    air_use_for_stack(stack, world, projectile_override)
}

/// Classifies one admitted stack without choosing between backing and presented inventory.
pub fn air_use_for_stack(
    stack: &protocol::NetworkItemStack,
    world: &WorldAuthority,
    projectile_override: Option<Option<assets::item_use::ItemProjectileRole>>,
) -> Option<AirUse> {
    let profile = world.item_use_profile(stack.network_id);
    // Only a crossbow's use reads the stack's own NBT.
    if profile.kind != Some(assets::item_use::ItemUseKind::Crossbow) {
        return classify(profile, false, 0);
    }
    let canonical = world.canonical_item_stack(stack)?;
    let quick_charge = protocol::item_enchantment_level(
        &stack.extra_data,
        i16::from(Enchantment::QuickCharge.wire_value()),
    )
    .unwrap_or(0);
    classify(
        profile,
        projectile_override.map_or(canonical.charged_projectile.is_some(), |projectile| {
            projectile.is_some()
        }),
        quick_charge,
    )
}

/// The presented stack's duration for the eating or drinking animation, independent of transport.
pub fn consume_ticks(player: &PlayerState, world: &WorldAuthority) -> Option<u32> {
    let stack = player.selected_stack()?;
    let profile = world.item_use_profile(stack.network_id);
    match air_use_for_stack(stack, world, None)? {
        AirUse::Hold { max_ticks, .. }
            if matches!(
                profile.consumption,
                assets::item_use::ItemConsumption::Eat
                    | assets::item_use::ItemConsumption::Drink
                    | assets::item_use::ItemConsumption::Honey
            ) =>
        {
            Some(max_ticks)
        }
        _ => None,
    }
}

/// Whether the known state meets `needs`.
pub fn needs_met(player: &PlayerState, world: &WorldAuthority, needs: Needs) -> bool {
    if matches!(needs, Needs::Arrow | Needs::ArrowOrOffhandRocket)
        && let Some(shooter) = selected_shooter(player)
    {
        return shooter.ammunition.is_empty()
            || player.facts.instabuild() == Some(true)
            || shooter_projectile(shooter, player, world, false).is_some();
    }
    let is = |stack: &protocol::NetworkItemStack, role: assets::item_use::ItemProjectileRole| {
        !stack.is_empty() && world.item_use_profile(stack.network_id).projectile == role
    };
    let arrow_in_inventory = || {
        let ledger = player.inventory.ledger();
        (0..protocol::PLAYER_INVENTORY_SLOTS)
            .filter_map(|slot| ledger.backing_stack(slot))
            .chain(backing_offhand(player))
            .any(|stack| is(stack, assets::item_use::ItemProjectileRole::Arrow))
    };
    match needs {
        Needs::Nothing => true,
        Needs::Arrow => arrow_in_inventory(),
        Needs::ArrowOrOffhandRocket => {
            arrow_in_inventory()
                || backing_offhand(player)
                    .is_some_and(|stack| is(stack, assets::item_use::ItemProjectileRole::Firework))
        }
        // Peaceful difficulty's always-edible rule is not modeled.
        Needs::Appetite => player
            .facts
            .hunger()
            .is_none_or(|hunger| hunger.current() < hunger.maximum()),
    }
}

/// The server-confirmed offhand stack, ignoring pending screen moves.
fn backing_offhand(player: &PlayerState) -> Option<&protocol::NetworkItemStack> {
    match player
        .inventory
        .ledger()
        .authoritative_gear_slot_state(InventoryTarget::Offhand)?
    {
        PlayerInventorySlot::Present(stack) if !stack.is_empty() => Some(stack),
        _ => None,
    }
}

/// Reads the component for the authoritative hand, including a registry replacement.
fn selected_shooter(player: &PlayerState) -> Option<&protocol::ItemShooter> {
    let id = player.selected_backing_stack()?.network_id;
    player
        .inventory
        .ledger()
        .negotiated_item_entry(id)?
        .components
        .as_ref()?
        .shooter
        .as_ref()
}

/// A projectile's presentation role and the backing ammunition consumed by loading it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadingProjectile {
    pub role: ItemProjectileRole,
    pub(super) source: Option<inventory::inventory_ledger::AmmunitionSource>,
}

impl From<ItemProjectileRole> for LoadingProjectile {
    /// Native and synthesized projectiles carry no component-item decrement.
    fn from(role: ItemProjectileRole) -> Self {
        Self { role, source: None }
    }
}

/// Search every eligible offhand entry before inventory, then try creative supplies.
fn shooter_projectile(
    shooter: &protocol::ItemShooter,
    player: &PlayerState,
    world: &WorldAuthority,
    creative: bool,
) -> Option<(i32, Option<InventoryTarget>)> {
    let entries = &shooter.ammunition;
    let ledger = player.inventory.ledger();
    if let Some(stack) = backing_offhand(player)
        && entries
            .iter()
            .filter(|entry| entry.use_offhand)
            .filter_map(|entry| world.item_network_id(entry.item.as_deref()?))
            .any(|id| id == stack.network_id)
    {
        return Some((stack.network_id, Some(InventoryTarget::Offhand)));
    }
    for id in entries
        .iter()
        .filter(|entry| entry.search_inventory)
        .filter_map(|entry| world.item_network_id(entry.item.as_deref()?))
    {
        for slot in 0..protocol::PLAYER_INVENTORY_SLOTS {
            if let Some(stack) = ledger.backing_stack(slot)
                && !stack.is_empty()
                && stack.network_id == id
            {
                return Some((id, Some(InventoryTarget::Player(slot))));
            }
        }
    }
    entries
        .iter()
        .filter(|entry| creative && entry.use_in_creative)
        .find_map(|entry| world.item_network_id(entry.item.as_deref()?))
        .map(|id| (id, None))
}

/// Release checks the offhand for either projectile first, then inventory
/// arrows, and synthesizes an arrow only in creative.
pub fn loading_projectile(
    player: &PlayerState,
    world: &WorldAuthority,
    creative: bool,
) -> Option<LoadingProjectile> {
    if let Some(shooter) = selected_shooter(player) {
        if !shooter.charge_on_draw {
            return None;
        }
        let (id, target) = shooter_projectile(shooter, player, world, creative)?;
        let source = target.filter(|_| !creative).and_then(|target| {
            let ledger = player.inventory.ledger();
            if let InventoryTarget::Player(slot) = target
                && let Some(weapon) = player.selected_backing_stack()
                && protocol::item_enchantment_level(
                    &weapon.extra_data,
                    i16::from(Enchantment::Infinity.wire_value()),
                )
                .is_some_and(|level| level > 0)
                && (world.item_identifier(id).as_deref() != Some(assets::facts::ARROW_IDENTIFIER)
                    || ledger.backing_stack(slot)?.metadata == 0)
            {
                return None;
            }
            ledger.ammunition_source(target)
        });
        return Some(LoadingProjectile {
            role: world.item_use_profile(id).projectile,
            source,
        });
    }
    let role = |stack: &protocol::NetworkItemStack| {
        if stack.is_empty() {
            assets::item_use::ItemProjectileRole::None
        } else {
            world.item_use_profile(stack.network_id).projectile
        }
    };
    if let Some(offhand) = backing_offhand(player) {
        match role(offhand) {
            assets::item_use::ItemProjectileRole::Firework => {
                return Some(ItemProjectileRole::Firework.into());
            }
            assets::item_use::ItemProjectileRole::Arrow => {
                return Some(ItemProjectileRole::Arrow.into());
            }
            _ => {}
        }
    }
    (creative
        || (0..protocol::PLAYER_INVENTORY_SLOTS)
            .filter_map(|slot| player.inventory.ledger().backing_stack(slot))
            .any(|stack| role(stack) == assets::item_use::ItemProjectileRole::Arrow))
    .then_some(ItemProjectileRole::Arrow.into())
}

impl ItemUseRuntime {
    /// Resolves a charge prediction against the currently selected authoritative stack.
    pub fn selected_projectile(
        &self,
        player: &PlayerState,
    ) -> Option<Option<assets::item_use::ItemProjectileRole>> {
        let slot = player.selected_hotbar_slot()?;
        self.predicted_projectile(
            slot,
            player
                .inventory
                .ledger()
                .authoritative_slot_revision(slot)?,
            player.selected_backing_stack()?,
        )
    }

    /// Whether an item in use makes the attack and use buttons do nothing now, as vanilla's
    /// build action handler returns before any attack, block use or actor use while the player
    /// uses an item. Derived from current state at each
    /// admission point: the veto holds only while the selected slot still holds the item the
    /// use started with, so any slot change, local or server-driven, ends it at once. A held
    /// charged item, fishing rod or brush never vetoes, matching vanilla's exceptions; a
    /// crossbow's charge is the locally predicted one when a prediction covers the stack.
    pub fn vetoes_build_action(
        &self,
        player: &PlayerState,
        world: Option<&WorldAuthority>,
    ) -> bool {
        let Some(active) = self.active_selection() else {
            return false;
        };
        let Some(selected) = player
            .inventory
            .selected_backing_stack_snapshot(player.facts.player_game_mode())
        else {
            return false;
        };
        let PlayerInventorySlot::Present(stack) = selected.state else {
            return false;
        };
        if selected.slot != active.slot || stack.network_id != active.item.network_id() {
            return false;
        }
        let item = world.and_then(|world| world.canonical_item_stack(stack));
        // A predicted crossbow charge or discharge wins over the server's stack, read against
        // the same backing stack air use reads.
        let charged = self.selected_projectile(player).map_or_else(
            || {
                item.as_ref()
                    .is_some_and(|item| item.charged_projectile.is_some())
            },
            |projectile| projectile.is_some(),
        );
        let exempt = item.as_ref().is_some_and(|item| {
            matches!(
                item.identifier.as_deref(),
                Some(assets::facts::FISHING_ROD_IDENTIFIER | assets::facts::BRUSH_IDENTIFIER)
            )
        });
        !charged && !exempt
    }
}
