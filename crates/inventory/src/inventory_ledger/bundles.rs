//! Bundle contents: dynamic containers keyed by the bundle's id, kept for
//! tooltips and for the insert and extract requests.

use protocol::{
    CONTAINER_NAME_DYNAMIC, NetworkItemStack, StackRequestAction, StackRequestContainer,
    StackRequestSlot, StackResponseContainer, item_bundle_id,
};

use super::cells::{Cell, Held};
use super::gesture::{InventoryTarget, Submission};
use super::helpers::request_slot;
use super::overlay::DeltaGroup;
use super::registry::{OccupiedStackRelation, entry_capacity};
use super::{InventoryGestureError, PendingRequest, PlayerInventoryLedger};

#[cfg(test)]
mod tests;

/// Bundles whose contents are retained; a hostile server cannot grow the map.
const MAX_BUNDLES: usize = 64;
/// Contents slots retained per bundle.
const MAX_BUNDLE_SLOTS: usize = 64;
/// What a full stack weighs, and what a bundle that declares no limit holds.
const FULL_STACK_WEIGHT: u32 = 64;
/// What vanilla's own bundles weigh in another bundle, leaving out their contents.
const NATIVE_BUNDLE_WEIGHT: u32 = 4;
/// Stacks a tooltip lists for a bundle that declares no number.
const DEFAULT_VIEWABLE_SLOTS: u32 = 12;
/// The fewest columns a bundle's tooltip has.
const MIN_TOOLTIP_COLUMNS: usize = 4;

/// One bundle's contents as an unanswered request leaves them.
#[derive(Debug, Clone)]
pub(super) struct BundlePrediction {
    id: u32,
    /// Changed slots, including emptied ones, carry the request's id as their stack id.
    contents: Vec<NetworkItemStack>,
}

fn dynamic_slot(dynamic_id: u32, slot: usize, stack_network_id: i32) -> StackRequestSlot {
    StackRequestSlot {
        container: StackRequestContainer::OpenWindow {
            name: CONTAINER_NAME_DYNAMIC,
            dynamic_id: Some(dynamic_id),
        },
        slot: slot as u16,
        stack_network_id,
    }
}

/// `amount` as one action carries it; the encoder refuses anything else.
fn action_amount(amount: u16) -> Result<u8, InventoryGestureError> {
    u8::try_from(amount)
        .ok()
        .filter(|amount| (1..=protocol::MAX_STACK_REQUEST_AMOUNT).contains(amount))
        .ok_or(InventoryGestureError::InvalidRequest)
}

/// Adds `amount` of `item` to a contents slot on behalf of `request_id`.
fn add_items(into: &mut NetworkItemStack, item: &NetworkItemStack, amount: u16, request_id: i32) {
    let held = if into.is_empty() {
        *into = item.clone();
        0
    } else {
        into.count
    };
    into.count = held + amount;
    into.stack_network_id = request_id;
}

/// Whether `entry` is one of vanilla's bundles, registered without component data.
fn is_native_bundle(entry: &protocol::ItemRegistryEntry) -> bool {
    entry.is_unmodified_native() && assets::facts::is_bundle_item(&entry.identifier)
}

/// How the tooltip of a bundle lays out its stacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BundleGrid {
    pub columns: usize,
    pub rows: usize,
    /// Stacks the grid has no room for; its last cell counts them.
    pub hidden: usize,
}

/// The columns in the tooltip of a bundle holding `stacks`, and how many of them it shows. Once
/// `viewable` cannot fit them all, the last cell counts the rest and the first row is partly blank.
fn tooltip_grid(stacks: usize, viewable: usize) -> (usize, usize) {
    let listed = stacks.min(viewable);
    // Vanilla's rows are the square root of 6/11 of the listed stacks, rounded up.
    let mut rows = 0;
    while 11 * rows * rows < 6 * listed {
        rows += 1;
    }
    let mut columns = listed.div_ceil(rows.max(1));
    if columns < MIN_TOOLTIP_COLUMNS {
        columns = MIN_TOOLTIP_COLUMNS;
        rows = listed.div_ceil(columns);
    }
    let shown = if rows * columns < stacks {
        rows.saturating_sub(1) * columns + (stacks - 1) % columns
    } else {
        stacks
    };
    (columns, shown)
}

impl PlayerInventoryLedger {
    /// Removes named bundle contents while keeping item stacks and other containers intact.
    pub(super) fn apply_bundle_cleanup(&mut self, removed: &[protocol::ContainerIdentity]) {
        let mut skipped = 0;
        for container in removed {
            if container.slot_type == Some(CONTAINER_NAME_DYNAMIC)
                && let Some(id) = container.dynamic_id
            {
                self.bundles.remove(&id);
            } else {
                self.note_unrouted_container();
                skipped += 1;
            }
        }
        if skipped != 0 {
            tracing::warn!(target: "cinnabar::inventory_requests",
                count = skipped, "skipped unsupported container registry cleanup entries");
        }
    }

    /// Replaces one bundle's contents from a dynamic-container content event.
    pub(super) fn apply_bundle_content(&mut self, dynamic_id: u32, slots: &[NetworkItemStack]) {
        if !self.bundles.contains_key(&dynamic_id) && self.bundles.len() >= MAX_BUNDLES {
            self.note_unrouted_container();
            return;
        }
        let mut contents: Vec<NetworkItemStack> =
            slots.iter().take(MAX_BUNDLE_SLOTS).cloned().collect();
        while contents.last().is_some_and(NetworkItemStack::is_empty) {
            contents.pop();
        }
        self.bundles.insert(dynamic_id, contents);
    }

    /// Updates one slot of a bundle's contents.
    pub(super) fn apply_bundle_slot(
        &mut self,
        dynamic_id: u32,
        slot: u16,
        stack: &NetworkItemStack,
    ) {
        let slot = usize::from(slot);
        if slot >= MAX_BUNDLE_SLOTS
            || (!self.bundles.contains_key(&dynamic_id) && self.bundles.len() >= MAX_BUNDLES)
        {
            self.note_unrouted_container();
            return;
        }
        let contents = self.bundles.entry(dynamic_id).or_default();
        if contents.len() <= slot {
            contents.resize(slot + 1, NetworkItemStack::empty());
        }
        contents[slot] = stack.clone();
        while contents.last().is_some_and(NetworkItemStack::is_empty) {
            contents.pop();
        }
    }

    /// Every slot of bundle `id` as its newest unanswered request leaves it, else as last restated.
    fn bundle_slots(&self, id: u32) -> Option<&[NetworkItemStack]> {
        self.queue
            .iter()
            .rev()
            .filter_map(|request| request.bundle.as_ref())
            .find(|bundle| bundle.id == id)
            .map(|bundle| &bundle.contents)
            .or_else(|| self.bundles.get(&id))
            .map(Vec::as_slice)
    }

    /// The items a bundle holds, by its dynamic container id, including unanswered gestures.
    #[must_use]
    pub fn bundle_contents(&self, dynamic_id: u32) -> Option<&[NetworkItemStack]> {
        let slots = self.bundle_slots(dynamic_id)?;
        let len = slots
            .iter()
            .rposition(|stack| !stack.is_empty())
            .map_or(0, |last| last + 1);
        Some(&slots[..len])
    }

    /// Commits the slots an accepted response restates, keeping their predicted items.
    /// Returns whether `container` is the bundle `request` changed.
    pub(super) fn settle_bundle(
        &mut self,
        request: &PendingRequest,
        container: &StackResponseContainer,
    ) -> bool {
        let Some(bundle) = request.bundle.as_ref().filter(|bundle| {
            container.container.slot_type == Some(CONTAINER_NAME_DYNAMIC)
                && container.container.dynamic_id == Some(bundle.id)
        }) else {
            return false;
        };
        for correction in container.slots.iter() {
            let stack = match bundle.contents.get(usize::from(correction.slot)) {
                _ if correction.count == 0 => NetworkItemStack::empty(),
                Some(item) if !item.is_empty() && correction.item_stack_id > 0 => {
                    NetworkItemStack {
                        count: u16::from(correction.count),
                        stack_network_id: correction.item_stack_id,
                        ..item.clone()
                    }
                }
                _ => {
                    self.note_unrouted_container();
                    continue;
                }
            };
            self.apply_bundle_slot(bundle.id, u16::from(correction.slot), &stack);
            // Later requests that left this slot alone still name it by the settled request.
            for later in self
                .queue
                .iter_mut()
                .filter_map(|later| later.bundle.as_mut())
            {
                if later.id == bundle.id
                    && let Some(copy) = later.contents.get_mut(usize::from(correction.slot))
                    && copy.stack_network_id == request.request_id
                {
                    *copy = stack.clone();
                }
            }
        }
        true
    }

    /// Every slot of the bundle item `bundle`; none when it is no bundle or its contents are unknown.
    fn slots_in(&self, bundle: &NetworkItemStack) -> &[NetworkItemStack] {
        item_bundle_id(&bundle.extra_data)
            .and_then(|id| self.bundle_slots(id))
            .unwrap_or_default()
    }

    /// The tooltip cells of `bundle` that show a stack, each with its contents slot. Cells run
    /// from the newest stack to the oldest and start after the blanks of a partly filled first row.
    fn bundle_cells(&self, bundle: &NetworkItemStack) -> Vec<(usize, usize)> {
        let slots = self.slots_in(bundle);
        let filled: Vec<usize> = (0..slots.len())
            .rev()
            .filter(|slot| !slots[*slot].is_empty())
            .collect();
        let (columns, shown) = tooltip_grid(filled.len(), self.viewable_slots(bundle));
        let blanks = (columns - filled.len() % columns) % columns;
        (blanks..).zip(filled).take(shown).collect()
    }

    /// Whether `stack` is a bundle, even one never filled. Vanilla's own need no component data.
    #[must_use]
    pub fn is_bundle(&self, stack: &NetworkItemStack) -> bool {
        self.negotiated_item_entry(stack.network_id)
            .is_some_and(|entry| {
                let components = entry.components.as_ref();
                components.is_some_and(|components| components.storage_container)
                    || is_native_bundle(entry)
            })
    }

    /// How many stacks the tooltip of `bundle` lists before it counts the rest.
    fn viewable_slots(&self, bundle: &NetworkItemStack) -> usize {
        self.negotiated_item_entry(bundle.network_id)
            .and_then(|entry| entry.components.as_ref()?.storage_viewable_slots)
            .unwrap_or(DEFAULT_VIEWABLE_SLOTS)
            .max(1) as usize
    }

    /// The grid of `bundle`'s tooltip, whose cells [`Self::bundle_tooltip`] fills.
    #[must_use]
    pub fn bundle_grid(&self, bundle: &NetworkItemStack) -> BundleGrid {
        let slots = self.slots_in(bundle);
        let stacks = slots.iter().filter(|stack| !stack.is_empty()).count();
        let (columns, shown) = tooltip_grid(stacks, self.viewable_slots(bundle));
        let hidden = stacks - shown;
        BundleGrid {
            columns,
            rows: (shown + usize::from(hidden > 0)).div_ceil(columns),
            hidden,
        }
    }

    /// The weight `bundle` holds and the most it can hold.
    #[must_use]
    pub fn bundle_fill(&self, bundle: &NetworkItemStack) -> (u32, u32) {
        let held = item_bundle_id(&bundle.extra_data).map_or(0, |id| self.bundle_weight(id));
        (held, self.weight_limit(bundle))
    }

    /// The most `bundle` can hold.
    fn weight_limit(&self, bundle: &NetworkItemStack) -> u32 {
        self.negotiated_item_entry(bundle.network_id)
            .and_then(|entry| entry.components.as_ref()?.storage_weight_limit)
            .unwrap_or(FULL_STACK_WEIGHT)
    }

    /// The stacks the tooltip of `bundle` shows, newest first, each with the cell that
    /// [`Self::step_bundle_cell`] and [`Self::begin_bundle_extract`] name it by.
    pub fn bundle_tooltip(
        &self,
        bundle: &NetworkItemStack,
    ) -> impl Iterator<Item = (usize, &NetworkItemStack)> {
        let slots = self.slots_in(bundle);
        self.bundle_cells(bundle)
            .into_iter()
            .map(move |(cell, slot)| (cell, &slots[slot]))
    }

    /// The tooltip cell after or before `cell` in the bundle in `bundle`, wrapping at both ends.
    /// With nothing selected, the next is the newest stack and the previous the oldest shown.
    #[must_use]
    pub fn step_bundle_cell(
        &self,
        bundle: InventoryTarget,
        cell: Option<usize>,
        next: bool,
    ) -> Option<usize> {
        let cells = self.bundle_cells(self.target_stack(bundle)?);
        let (first, last) = (cells.first()?.0, cells.last()?.0);
        cell.and_then(|cell| {
            if next {
                cell.checked_add(1)
            } else {
                cell.checked_sub(1)
            }
        })
        .filter(|cell| (first..=last).contains(cell))
        .or(Some(if next { first } else { last }))
    }

    /// The dynamic container id of the bundle in `target`, if it holds one.
    #[must_use]
    pub fn bundle_id_at(&self, target: InventoryTarget) -> Option<u32> {
        item_bundle_id(&self.target_stack(target)?.extra_data)
    }

    /// The id a request names a contents slot by: a server's, an earlier request's, or `0` when
    /// the slot is empty.
    fn contents_id(&self, stack: &NetworkItemStack) -> Result<i32, InventoryGestureError> {
        let id = stack.stack_network_id;
        let earlier_request = id < -1 && id & 1 != 0 && id > self.next_request_id;
        if id > 0 || earlier_request {
            Ok(id)
        } else if stack.is_empty() {
            Ok(0)
        } else {
            Err(InventoryGestureError::AwaitingIdentity)
        }
    }

    /// How many of `item` a contents slot can take: all of them when it is empty.
    fn slot_room(&self, item: &NetworkItemStack, into: &NetworkItemStack) -> u16 {
        let Some(from) = Held::new(item) else {
            return 0;
        };
        let Some(into) = Held::new(into) else {
            return item.count;
        };
        let OccupiedStackRelation::Compatible { capacity } = self.merge_item_relation(&from, &into)
        else {
            return 0;
        };
        capacity.saturating_sub(into.stack.count)
    }

    /// What one of `stack` weighs in a bundle, leaving out anything it holds itself.
    fn unit_weight(&self, stack: &NetworkItemStack) -> u32 {
        let entry = self.negotiated_item_entry(stack.network_id);
        entry
            .and_then(|entry| entry.components.as_ref())
            .filter(|components| components.storage_container)
            .and_then(|components| components.storage_weight_modifier)
            .or_else(|| {
                entry
                    .is_some_and(is_native_bundle)
                    .then_some(NATIVE_BUNDLE_WEIGHT)
            })
            .unwrap_or_else(|| {
                let capacity = entry
                    .and_then(entry_capacity)
                    .unwrap_or(protocol::ITEM_DEFAULT_MAX_STACK_SIZE);
                FULL_STACK_WEIGHT / u32::from(capacity.max(1))
            })
    }

    /// The weight bundle `id` holds, including what its nested bundles hold. A nested bundle
    /// whose contents are unknown counts as full.
    fn bundle_weight(&self, id: u32) -> u32 {
        let mut ids = vec![id];
        let mut next = 0;
        let mut weight = 0_u32;
        while let Some(&id) = ids.get(next) {
            next += 1;
            for stack in self.bundle_slots(id).unwrap_or_default() {
                if stack.is_empty() {
                    continue;
                }
                let nested = item_bundle_id(&stack.extra_data);
                let unit_weight = if nested.is_some_and(|id| self.bundle_slots(id).is_none()) {
                    FULL_STACK_WEIGHT
                } else {
                    self.unit_weight(stack)
                };
                weight = weight.saturating_add(unit_weight.saturating_mul(u32::from(stack.count)));
                // Each container counts once, so bundles naming each other cannot loop.
                if let Some(nested) = nested
                    && !ids.contains(&nested)
                {
                    ids.push(nested);
                }
            }
        }
        weight
    }

    /// The weight the bundle in `target`, whose contents are `id`, can still take.
    fn bundle_room(&self, target: InventoryTarget, id: u32) -> u32 {
        self.target_stack(target)
            .map_or(FULL_STACK_WEIGHT, |stack| self.weight_limit(stack))
            .saturating_sub(self.bundle_weight(id))
    }

    /// Submits a request that leaves bundle `id` holding `contents`. Only stack requests can name
    /// a bundle's slots, so client-authoritative sessions are refused.
    fn submit_bundle(
        &mut self,
        id: u32,
        contents: Vec<NetworkItemStack>,
        actions: Vec<StackRequestAction>,
        groups: Vec<DeltaGroup>,
        personal_generation: Option<u64>,
    ) -> Result<i32, InventoryGestureError> {
        if self.session.authority != Some(protocol::InventoryAuthority::Server) {
            return Err(InventoryGestureError::LegacyActionUnavailable);
        }
        self.ensure_queue_capacity()?;
        let request_id = self.submit(Submission {
            actions,
            groups,
            personal_generation,
            registry_bound_merge: false,
        })?;
        if let Some(pending) = self.queue.back_mut() {
            pending.bundle = Some(BundlePrediction { id, contents });
        }
        Ok(request_id)
    }

    /// The next `(from, into, amount)` move that tidies `contents`: matching stacks merge into
    /// the earliest with room, and only then do stacks fill earlier gaps.
    fn next_tidy_move(&self, contents: &[NetworkItemStack]) -> Option<(usize, usize, u16)> {
        [false, true].into_iter().find_map(|filling_gaps| {
            (0..contents.len())
                .filter(|into| contents[*into].is_empty() == filling_gaps)
                .find_map(|into| {
                    (into + 1..contents.len()).find_map(|from| {
                        let amount = self
                            .slot_room(&contents[from], &contents[into])
                            .min(contents[from].count);
                        (amount != 0).then_some((from, into, amount))
                    })
                })
        })
    }

    /// Merges split stacks and closes gaps, sending each move as its own request.
    fn tidy_bundle(
        &mut self,
        id: u32,
        personal_generation: Option<u64>,
    ) -> Result<(), InventoryGestureError> {
        loop {
            let mut contents = self.bundle_slots(id).unwrap_or_default().to_vec();
            let Some((from, into, amount)) = self.next_tidy_move(&contents) else {
                return Ok(());
            };
            let request_id = self.peek_request_id()?;
            let action = StackRequestAction::Place {
                amount: action_amount(amount)?,
                source: dynamic_slot(id, from, self.contents_id(&contents[from])?),
                destination: dynamic_slot(id, into, self.contents_id(&contents[into])?),
            };
            let item = contents[from].clone();
            add_items(&mut contents[into], &item, amount, request_id);
            contents[from].count -= amount;
            contents[from].stack_network_id = request_id;
            self.submit_bundle(id, contents, vec![action], Vec::new(), personal_generation)?;
        }
    }

    /// Puts as much of the held stack into the bundle in `bundle` as its weight limit allows.
    /// The items join the first matching stack with room, which then moves to the end, or take
    /// the first empty slot; the rest stay held. A bundle whose contents are unknown takes nothing.
    pub fn begin_bundle_insert(
        &mut self,
        bundle: InventoryTarget,
    ) -> Result<i32, InventoryGestureError> {
        let personal_generation = self.gesture_preflight(true)?;
        let id = self
            .bundle_id_at(bundle)
            .filter(|id| self.bundle_slots(*id).is_some())
            .ok_or(InventoryGestureError::InvalidRequest)?;
        let held = self
            .named(self.view().get(Cell::Cursor).cloned())?
            .ok_or(InventoryGestureError::EmptyGesture)?
            .stack;
        let room = self.bundle_room(bundle, id);
        if room == 0 {
            return Err(InventoryGestureError::InvalidRequest);
        }
        self.tidy_bundle(id, personal_generation)?;
        let mut contents = self.bundle_slots(id).unwrap_or_default().to_vec();
        let slot = contents
            .iter()
            .position(|into| self.slot_room(&held, into) != 0)
            .unwrap_or(contents.len());
        if slot >= MAX_BUNDLE_SLOTS {
            return Err(InventoryGestureError::InvalidRequest);
        }
        if slot == contents.len() {
            contents.push(NetworkItemStack::empty());
        }
        let fitting = room.checked_div(self.unit_weight(&held)).unwrap_or(0);
        let amount = u16::try_from(fitting)
            .unwrap_or(u16::MAX)
            .min(self.slot_room(&held, &contents[slot]))
            .min(held.count);
        let request_id = self.peek_request_id()?;
        let mut actions = vec![StackRequestAction::Take {
            amount: action_amount(amount)?,
            source: request_slot(Cell::Cursor, held.stack_network_id, None)?,
            destination: dynamic_slot(id, slot, self.contents_id(&contents[slot])?),
        }];
        let merged = !contents[slot].is_empty();
        add_items(&mut contents[slot], &held, amount, request_id);
        if merged {
            // The last stack is the one an extraction takes.
            for next in slot + 1..contents.len() {
                if contents[next].is_empty() {
                    break;
                }
                actions.push(StackRequestAction::Swap {
                    source: dynamic_slot(id, next - 1, request_id),
                    destination: dynamic_slot(id, next, self.contents_id(&contents[next])?),
                });
                contents.swap(next - 1, next);
                contents[next - 1].stack_network_id = request_id;
            }
        }
        let shrink = DeltaGroup::Shrink {
            source: Cell::Cursor,
            amount,
            source_id: held.stack_network_id,
        };
        self.submit_bundle(id, contents, actions, vec![shrink], personal_generation)
    }

    /// Takes the stack in tooltip cell `cell`, or else the newest, out of the bundle in `bundle`
    /// into an empty cursor. The stacks after it then move down one slot each, up to the next gap.
    pub fn begin_bundle_extract(
        &mut self,
        bundle: InventoryTarget,
        cell: Option<usize>,
    ) -> Result<i32, InventoryGestureError> {
        let personal_generation = self.gesture_preflight(true)?;
        let id = self
            .bundle_id_at(bundle)
            .ok_or(InventoryGestureError::InvalidRequest)?;
        if self.view().get(Cell::Cursor).is_some() {
            return Err(InventoryGestureError::InvalidRequest);
        }
        let mut contents = self.bundle_slots(id).unwrap_or_default().to_vec();
        let mut slot = match cell {
            None => contents.iter().rposition(|stack| !stack.is_empty()),
            Some(cell) => self
                .target_stack(bundle)
                .and_then(|bundle| {
                    self.bundle_cells(bundle)
                        .into_iter()
                        .find(|(at, _)| *at == cell)
                })
                .map(|(_, slot)| slot),
        }
        .ok_or(InventoryGestureError::EmptyGesture)?;
        let request_id = self.peek_request_id()?;
        let stack = contents[slot].clone();
        let mut actions = vec![StackRequestAction::Take {
            amount: action_amount(stack.count)?,
            source: dynamic_slot(id, slot, self.contents_id(&stack)?),
            destination: request_slot(Cell::Cursor, 0, None)?,
        }];
        while let Some(next) = contents.get(slot + 1).filter(|next| !next.is_empty()) {
            actions.push(StackRequestAction::Take {
                amount: action_amount(next.count)?,
                source: dynamic_slot(id, slot + 1, self.contents_id(next)?),
                destination: dynamic_slot(id, slot, request_id),
            });
            contents.swap(slot, slot + 1);
            contents[slot].stack_network_id = request_id;
            slot += 1;
        }
        contents[slot].count = 0;
        contents[slot].stack_network_id = request_id;
        let set = DeltaGroup::Set {
            cell: Cell::Cursor,
            held: Held {
                source_stack_id: Some(stack.stack_network_id),
                source_origin: None,
                stack,
                overlay: None,
                acknowledged_request_id: None,
            },
        };
        self.submit_bundle(id, contents, actions, vec![set], personal_generation)
    }
}
