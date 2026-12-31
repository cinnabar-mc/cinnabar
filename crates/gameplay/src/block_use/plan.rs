//! Resolves what one click on a block does before anything is sent or changed.

use super::{
    HeldPlacementInventory, LocalUse, PlacementContext, UsePose, UseSurroundings, VesselUse,
    VesselWorld, block_takes_use_press, candle_cake, eaten_cake, held_block_store_id,
    paired_item_block, paired_item_fits, placement_cell, predicted_placement, predicted_toggle,
    repeats_while_held, seed_for_stack, seed_planting_cell, surroundings::placement_fact,
};
use crate::{
    interaction_authority::FrozenBlockObservation, mining::FrozenMiningSelection,
    movement::PhysicsCollisionRegistries, placement_state::PlacementInput,
    placement_support::accepts_full_support,
};
use assets::{
    NetworkIdMode,
    facts::{BRUSH_IDENTIFIER, ItemTraits, VesselKind, has_bucket_name, may_use_on_block},
};
use client_world::{
    WorldAuthority,
    game_mode_capabilities::{EditMarkers, GameModeCapabilities},
};
use player_state::PlayerState;
use protocol::{ItemSeed, PlayerGameMode, PredictedSlotChange, VerifiedNetworkItemStack};
use sim::PaletteWorld;
use std::ops::Range;

/// Player and item facts one click depends on besides the world.
pub struct UseFacts<'a> {
    pub abilities: GameModeCapabilities,
    pub can_eat: bool,
    pub traits: ItemTraits,
    pub pose: UsePose,
    /// Pitch, then yaw clockwise from south, in degrees.
    pub rotation: [f32; 2],
    /// Whether the held item's cooldown has run out.
    pub ready: bool,
    pub seed: Option<&'a ItemSeed>,
    /// Keeps a held repeat from using the block it just placed.
    pub skip_interaction: bool,
}

impl<'a> UseFacts<'a> {
    /// The facts of a fresh press with `item`, or `None` before the game mode is known.
    pub fn for_press(
        player: &PlayerState,
        item: &VerifiedNetworkItemStack,
        pose: UsePose,
        rotation: [f32; 2],
        ready: bool,
        seed: Option<&'a ItemSeed>,
    ) -> Option<Self> {
        let facts = &player.facts;
        Some(Self {
            abilities: facts.game_mode_capabilities()?,
            can_eat: facts.player_game_mode() == Some(PlayerGameMode::Creative)
                || facts
                    .hunger()
                    .is_some_and(|hunger| hunger.current() < hunger.maximum()),
            traits: player
                .inventory
                .ledger()
                .item_facts()
                .get(item.network_id())
                .traits,
            pose,
            rotation,
            ready,
            seed,
            skip_interaction: false,
        })
    }
}

/// One click's outcome and everything it predicts.
#[derive(Debug, Clone, PartialEq)]
pub struct UsePlan {
    pub outcome: LocalUse,
    /// The clicked block's own use owns the press, so the held item's use skips it.
    pub takes_press: bool,
    /// The held item may act on the block in a way only the server resolves.
    pub server_decides: bool,
    pub destination: [i32; 3],
    /// The `(position, layer, store id)` cells to show at once; `None` leaves them to the server.
    pub cells: Option<Vec<([i32; 3], u32, u32)>>,
    pub repeats_while_held: bool,
    /// The block the held item places, including a door or bed item's.
    placed_block: Option<u32>,
    /// What a bucket or bottle becomes.
    left_over: Option<VesselKind>,
}

impl UsePlan {
    /// Whether the use places the held block, including blocks represented by paired items.
    pub fn places_block(&self) -> bool {
        self.outcome == LocalUse::Place && self.placed_block.is_some() && self.left_over.is_none()
    }

    /// The inventory change a non-Creative use predicts.
    pub fn slot_change(
        &self,
        inventory: &HeldPlacementInventory,
        world: &WorldAuthority,
        selected: &FrozenMiningSelection,
        request_id: i32,
    ) -> Option<PredictedSlotChange> {
        if self.outcome != LocalUse::Place {
            return None;
        }
        let Some(vessel) = self.left_over else {
            return Some(inventory.prepare_change(selected, request_id));
        };
        let result = world.item_network_id(vessel.identifier()?)?;
        Some(inventory.prepare_swap(selected, result, request_id))
    }

    /// A failed alternative must not suppress the original click.
    pub fn handles_press(&self) -> bool {
        self.takes_press || self.outcome != LocalUse::Nothing
    }

    /// Only a main-hand miss can fall through. Interactive blocks and a usable held item
    /// retain priority, including when a block was targeted with a bow or food, or when only
    /// the server knows what the item does to it.
    pub fn fallback_hand(
        &self,
        player: &PlayerState,
        world: &WorldAuthority,
        main: &FrozenMiningSelection,
    ) -> Option<(FrozenMiningSelection, u64)> {
        if self.handles_press() || self.server_decides {
            return None;
        }
        crate::item_use::selection::fallback_selection(player, world, main)
    }

    /// A successful item use starts its cooldown only if something remains in hand.
    pub fn starts_cooldown(&self, change: Option<&PredictedSlotChange>) -> bool {
        match self.outcome {
            LocalUse::UseItem => true,
            LocalUse::Place => change.is_none_or(|change| !change.to.is_empty()),
            LocalUse::Interact | LocalUse::Nothing => false,
        }
    }

    /// Whether holding the button after this use continues a line of placements.
    pub fn has_build_intention(
        &self,
        collisions: &PhysicsCollisionRegistries,
        mode: NetworkIdMode,
    ) -> bool {
        self.outcome != LocalUse::Interact
            && self
                .placed_block
                .is_some_and(|block| collisions.block_has_build_intention(mode, block))
    }
}

/// The world one click reads.
pub struct UseScene<'a, 'world> {
    pub world: &'a WorldAuthority,
    pub collisions: &'a PhysicsCollisionRegistries,
    /// Records the cells the plan depends on when the caller observes it.
    pub palette: &'a PaletteWorld<'world>,
}

impl UseScene<'_, '_> {
    /// Resolves the click `observed` describes, or `None` when a cell it changes is not loaded.
    pub fn plan(&self, observed: &FrozenBlockObservation, facts: &UseFacts<'_>) -> Option<UsePlan> {
        let Self {
            world,
            collisions,
            palette,
        } = *self;
        let (target, item) = (&observed.target, &observed.selection.item);
        let mode = world.network_id_mode();
        let holding = item.count() > 0;
        let ready = facts.ready;
        let identifier = world.item_identifier(item.network_id());
        let identifier = identifier.as_deref();
        let held =
            world.held_edit_item(item, protocol::ItemBlockList::CanPlaceOn, target.runtime_id);
        let surroundings =
            UseSurroundings::observe(world, collisions, palette, observed, facts.pose);
        // Dragonfly includes the crop on the seed stack. Keep it on the wire, but let
        // the seed component decide whether the click plants, even on a refused face.
        let seed = seed_for_stack(facts.seed, item, world, collisions);
        // Marker authority follows the cell an edit fills, not the clicked block.
        let edit_cell = if seed.is_some() {
            placement_cell(target.position, target.face)
        } else {
            surroundings.destination(target.position, target.face).0
        };
        let caps = facts.abilities.for_edit(held, self.markers_at(edit_cell));
        // Brushing is item use rather than a block edit, so markers do not gate it.
        let item_caps = facts.abilities.for_edit(held, EditMarkers::default());
        let mut outcome =
            LocalUse::resolve(item, target.position, target.face, &surroundings, &caps)
                .or_cake(&surroundings, holding);
        if (!ready || seed.is_some()) && outcome != LocalUse::Interact {
            outcome = LocalUse::Nothing;
        }
        // Doors and beds place through item use. Success starts the placement repeat delay.
        let paired = identifier
            .filter(|_| seed.is_none() && item.block_runtime_id() == 0)
            .and_then(|identifier| paired_item_block(collisions, mode, identifier));
        let placed_block = paired.or_else(|| {
            seed.is_none()
                .then(|| held_block_store_id(world, item.block_runtime_id()))
                .flatten()
        });
        let build_height = self.build_height();
        // Stacking placements fill the clicked cell rather than `edit_cell`, so admission is
        // read again at the placement's own cell.
        let candidate = placed_block
            .filter(|_| ready && facts.abilities.can_build && outcome != LocalUse::Interact)
            .zip(build_height.clone())
            .and_then(|(block, build_height)| {
                let context = PlacementContext {
                    clicked: target.position,
                    input: PlacementInput {
                        face: target.face,
                        click_position: target.relative_hit,
                        yaw: facts.rotation[1],
                        pitch: facts.rotation[0],
                    },
                    surroundings: &surroundings,
                    build_height,
                };
                predicted_placement(collisions, mode, block, palette, &context)
            });
        let refused = candidate.as_ref().is_some_and(|placement| {
            let cell_caps = if placement.position == edit_cell {
                caps
            } else {
                facts
                    .abilities
                    .for_edit(held, self.markers_at(placement.position))
            };
            !cell_caps.can_build
        });
        let placement = candidate.filter(|_| !refused);
        if refused && outcome == LocalUse::Place {
            outcome = LocalUse::Nothing;
        }
        if placement.is_some() && holding {
            outcome = LocalUse::Place;
        }
        // Without a verified state, such as any bed, the server's block update draws the cells.
        if let (Some(block), Some(build_height)) = (paired, build_height)
            && ready
            && caps.can_build
            && outcome == LocalUse::Nothing
            && holding
            && paired_item_fits(
                collisions.block_facts(mode, block),
                target.position,
                target.face,
                facts.rotation[1],
                &surroundings,
                build_height,
                |cell| {
                    let block = palette.primary_runtime_id(cell).ok()?;
                    Some(placement_fact(
                        collisions,
                        mode,
                        palette,
                        cell,
                        block,
                        surroundings.held.placement,
                    ))
                },
            )
        {
            outcome = LocalUse::Place;
        }
        // A predicted placement can become the next ray hit before the release edge reaches
        // this thread. Do not turn that same press into a container interaction with the block
        // we just placed; adjacent held placements remain eligible for bridging.
        if facts.skip_interaction && outcome == LocalUse::Interact {
            outcome = LocalUse::Nothing;
        }
        // An interactive block can own the press without a locally predicted result.
        let takes_press = block_takes_use_press(surroundings.clicked, facts.pose.sneaking);
        let can_use_held = ready && caps.can_build && outcome == LocalUse::Nothing && !takes_press;
        let planted = seed
            .filter(|_| can_use_held && holding)
            .and_then(|seed| self.planted(seed, observed));
        let poured = identifier
            .filter(|_| can_use_held && seed.is_none())
            .and_then(|identifier| VesselKind::from_identifier(identifier, item.metadata()))
            .and_then(|vessel| self.poured(vessel, observed));
        if planted.is_some() || poured.is_some() {
            outcome = LocalUse::Place;
        }
        if ready && seed.is_none() {
            // An unreadable cell counts as air, so the brush predicts nothing there.
            let clicked_air = palette.is_air(target.position).unwrap_or(true);
            let brush = identifier == Some(BRUSH_IDENTIFIER);
            outcome = outcome.or_brush(brush, clicked_air, item, &item_caps);
        }
        let destination = planted
            .map(|(cell, _)| cell)
            .or_else(|| poured.as_ref().map(|poured| poured.cell))
            .or_else(|| placement.as_ref().map(|placement| placement.position))
            .unwrap_or(edit_cell);
        let left_over = poured.as_ref().map(|poured| poured.result);
        let cells = placement
            .filter(|_| outcome == LocalUse::Place)
            .map(|placement| {
                let liquid = placement
                    .contained_liquid
                    .map(|liquid| (placement.position, 1, liquid));
                std::iter::once((placement.position, placement.block))
                    .chain(placement.additional)
                    .map(|(position, block)| (position, 0, block))
                    .chain(liquid)
                    .collect::<Vec<_>>()
            })
            .or_else(|| planted.map(|(cell, crop)| vec![(cell, 0, crop)]))
            .or_else(|| poured.map(|poured| poured.cells))
            .or_else(|| {
                (outcome == LocalUse::Interact)
                    .then(|| self.interacted(observed, placed_block, facts))
                    .flatten()
                    .map(|(position, block)| vec![(position, 0, block)])
            });
        for (position, _, _) in cells.iter().flatten() {
            palette.primary_runtime_id(*position).ok()?;
        }
        let bucket = identifier.is_some_and(has_bucket_name);
        // Without the build ability the item cannot change the block either.
        let server_decides = item_caps.can_build
            && identifier
                .zip(collisions.block_identifier(mode, target.runtime_id))
                .is_some_and(|(item, block)| may_use_on_block(facts.traits, item, block));
        Some(UsePlan {
            outcome,
            takes_press,
            server_decides,
            destination,
            cells,
            repeats_while_held: if seed.is_some() {
                !bucket && outcome != LocalUse::Nothing
            } else {
                repeats_while_held(item, bucket, outcome, surroundings.clicked, facts.traits)
            },
            placed_block,
            left_over,
        })
    }

    /// Reads marker authority over `cell` without recording it in the caller's observation.
    fn markers_at(&self, cell: [i32; 3]) -> EditMarkers {
        let mode = self.world.network_id_mode();
        let dimension = self.world.current_dimension();
        let palette = PaletteWorld::new(
            self.world.terrain(),
            self.collisions.registry(mode),
            dimension,
            Default::default(),
        );
        let minimum_y = self
            .world
            .dimension_range(dimension)
            .map_or(i32::MIN, |range| range.base_sub_chunk_y.saturating_mul(16));
        crate::edit_markers::resolve(self.collisions, mode, &palette, cell, minimum_y)
    }

    /// The current dimension's build heights, or `None` before its range is known.
    fn build_height(&self) -> Option<Range<i32>> {
        let range = self.world.dimension_range(self.world.current_dimension())?;
        Some(range.block_rows())
    }

    /// The cell a seed item plants into and its crop's default state.
    fn planted(
        &self,
        seed: &ItemSeed,
        observed: &FrozenBlockObservation,
    ) -> Option<([i32; 3], u32)> {
        let (collisions, target) = (self.collisions, &observed.target);
        let mode = self.world.network_id_mode();
        let crop = collisions.block_default_runtime_id(mode, &seed.crop_result)?;
        let clicked = self.palette.primary_runtime_id(target.position).ok()?;
        let cell = seed_planting_cell(
            seed,
            target.position,
            target.face,
            collisions.block_identifier(mode, clicked)?,
            || {
                accepts_full_support(
                    collisions.block_facts(mode, clicked),
                    collisions.block_is_full_cube(mode, clicked),
                )
            },
            |cell| self.palette.is_air(cell).unwrap_or(false),
        )?;
        Some((cell, crop))
    }

    /// The world change a held bucket or bottle makes.
    fn poured(&self, vessel: VesselKind, observed: &FrozenBlockObservation) -> Option<VesselUse> {
        VesselWorld {
            collisions: self.collisions,
            mode: self.world.network_id_mode(),
            world: self.palette,
            evaporates: self.world.current_dimension() == protocol::NETHER_DIMENSION_ID,
        }
        .use_on(vessel, observed.target.position, observed.target.face)
    }

    /// The switch, door, gate or cake a successful interaction leaves behind.
    fn interacted(
        &self,
        observed: &FrozenBlockObservation,
        placed_block: Option<u32>,
        facts: &UseFacts<'_>,
    ) -> Option<([i32; 3], u32)> {
        let (collisions, target) = (self.collisions, &observed.target);
        let mode = self.world.network_id_mode();
        let clicked = target.runtime_id;
        let yaw = facts.rotation[1];
        predicted_toggle(
            collisions,
            mode,
            self.palette,
            target.position,
            clicked,
            yaw,
        )
        .or_else(|| {
            let lit = placed_block.and_then(|held| candle_cake(collisions, mode, clicked, held));
            let cake = lit.or_else(|| {
                facts
                    .can_eat
                    .then(|| eaten_cake(collisions, mode, clicked))
                    .flatten()
            })?;
            Some((target.position, cake))
        })
    }
}
