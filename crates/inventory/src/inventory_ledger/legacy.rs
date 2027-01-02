use std::collections::VecDeque;

use protocol::{
    NetworkItemStack, NormalInventoryChange, NormalInventorySource, Packet, StackRequestAction,
    VerifiedNetworkItemStack, inventory_drop_transaction_packet,
    normal_inventory_transaction_packet,
};

use super::cells::{Cells, Held};
use super::crafting::CraftingGrid;
use super::gesture::Submission;
use super::overlay::DeltaGroup;
use super::queue::RollbackAuthority;
use super::{
    Cell, InventoryGestureError, InventoryPendingState, PendingRequest, PlayerInventoryLedger,
};

impl PlayerInventoryLedger {
    /// Cancels unsent transactions whose exact source was authoritatively rewritten.
    pub(super) fn retire_legacy_write(&mut self, cell: Cell) {
        let client_authority = self.session.authority == Some(protocol::InventoryAuthority::Client);
        let cancels = |request: &PendingRequest| {
            request.state == InventoryPendingState::AwaitingTransport
                && request.touches(cell)
                && (client_authority || request.world_drop.is_some())
        };
        if self.queue.iter().any(cancels) {
            self.abandon_requests(cancels);
        }
    }

    /// Retires obsolete transactions and rollback sources before a server writes this cell.
    /// A started craft still finishes, but stops predicting what the server restated.
    pub(super) fn prepare_authoritative_cell(&mut self, cell: Cell) {
        self.retire_legacy_write(cell);
        self.invalidate_request_sources(cell, i32::MIN);
        for prediction in self
            .queue
            .iter_mut()
            .filter(|request| !request.unsent.is_empty())
            .flat_map(|request| &mut request.predicted)
            .filter(|prediction| !prediction.current)
        {
            prediction.active = false;
        }
    }

    /// Writes backing authority and records which personal observation cells changed.
    pub(super) fn set_authoritative_cell(&mut self, cell: Cell, held: Option<Held>) -> bool {
        self.prepare_authoritative_cell(cell);
        let written = self.confirmed.set(cell, held);
        if written {
            if let Some(index) = cell.personal_index() {
                self.personal_writes |= 1 << index;
            }
            self.note_observed_gear(cell);
        }
        written
    }

    pub(super) fn validate_legacy_submission(
        &self,
        submission: &Submission,
    ) -> Result<(), InventoryGestureError> {
        let created = creative_creation(&submission.actions, &submission.groups);
        let crafts = self.crafts_items(&submission.actions);
        let supported = submission.actions.iter().all(|action| match action {
            StackRequestAction::Take { .. }
            | StackRequestAction::Place { .. }
            | StackRequestAction::Swap { .. }
            | StackRequestAction::Drop { .. } => true,
            StackRequestAction::CraftRecipe { .. }
            | StackRequestAction::AutoCraft { .. }
            | StackRequestAction::CraftResultsDeprecated { .. }
            | StackRequestAction::Consume { .. }
            | StackRequestAction::Create { .. }
                if crafts =>
            {
                true
            }
            // The client balances a transaction from the catalog only in Creative.
            StackRequestAction::Destroy { .. } => self.permissions.creative,
            StackRequestAction::CraftCreative { .. }
            | StackRequestAction::CraftResultsDeprecated { .. } => {
                self.permissions.creative && created.is_some()
            }
            _ => false,
        });
        if !supported {
            return Err(InventoryGestureError::LegacyActionUnavailable);
        }
        for group in &submission.groups {
            if let DeltaGroup::Set { held, .. } = group {
                verified(Some(held))?;
            }
        }
        let creates = crafts || created.is_some();
        for cell in submission
            .groups
            .iter()
            .flat_map(DeltaGroup::touched)
            .filter(|cell| !creates || *cell != Cell::CreatedOutput)
        {
            self.legacy_cell_address(cell)?;
            verified(self.view().get(cell))?;
        }
        Ok(())
    }

    pub(super) fn legacy_pending_packet(&self) -> Result<Option<Packet>, InventoryGestureError> {
        let Some(request) = self.queue.iter().find(|request| {
            request.mining.is_none() && request.state == InventoryPendingState::AwaitingTransport
        }) else {
            return Ok(None);
        };
        if self.personal_request_waits_for_open(request) {
            return Ok(None);
        }
        Ok(self.legacy_packets(request)?.into_iter().next())
    }

    /// The packets `request` leaves as: one transaction, or several for a craft.
    fn legacy_packets(
        &self,
        request: &PendingRequest,
    ) -> Result<Vec<Packet>, InventoryGestureError> {
        let transactions = if self.crafts_items(&request.actions) {
            self.craft_transactions(request)?
        } else {
            vec![self.legacy_changes(request, None)?]
        };
        transactions
            .into_iter()
            .map(|changes| {
                normal_inventory_transaction_packet(changes)
                    .map_err(|_| InventoryGestureError::InvalidRequest)
            })
            .collect()
    }

    /// Whether `actions` craft from the grid or the recipe book. Station results and trades
    /// share the craft actions but consume other inputs.
    fn crafts_items(&self, actions: &[StackRequestAction]) -> bool {
        match actions.first() {
            Some(StackRequestAction::AutoCraft { .. }) => true,
            Some(StackRequestAction::CraftRecipe { .. }) => {
                actions.iter().all(|action| match action {
                    StackRequestAction::Consume { source, .. } => {
                        self.request_cell(*source).and_then(grid_index).is_some()
                    }
                    _ => true,
                })
            }
            _ => false,
        }
    }

    /// The transactions a craft leaves as. The native client sends each step as soon as it
    /// balances: one per consumed stack in grid order, one for the main result, then one for each
    /// place an extra result goes. A recipe-book craft names no grid cell and sends each result
    /// whole. Legs go by ascending source, so the balancing one is last.
    fn craft_transactions(
        &self,
        request: &PendingRequest,
    ) -> Result<Vec<Vec<NormalInventoryChange>>, InventoryGestureError> {
        let from_book = matches!(
            request.actions.first(),
            Some(StackRequestAction::AutoCraft { .. })
        );
        let mut cells = self.confirmed.clone();
        for prediction in &request.predicted {
            cells.set(prediction.cell, prediction.before.clone());
        }
        let creates = |group: &DeltaGroup| matches!(group, DeltaGroup::Set { .. });
        let first_result = request.groups.iter().position(creates);
        let (consumed, results) = request
            .groups
            .split_at(first_result.ok_or(InventoryGestureError::InvalidRequest)?);
        let mut consumed: Vec<_> = consumed.iter().collect();
        if !from_book {
            consumed.sort_by_key(|group| group.touched().next().and_then(grid_index));
        }
        let mut transactions = Vec::new();
        for group in consumed {
            let DeltaGroup::Shrink { source, amount, .. } = group else {
                return Err(InventoryGestureError::InvalidRequest);
            };
            let mut used = cells.get(*source).cloned();
            if let Some(used) = &mut used {
                used.stack.count = *amount;
            }
            let slot = if from_book { None } else { grid_index(*source) };
            transactions.push(vec![
                self.apply_craft_step(group, &mut cells)?,
                leg(
                    NormalInventorySource::CraftingIngredient,
                    slot.unwrap_or(0),
                    None,
                    used.as_ref(),
                )?,
            ]);
        }
        let results: Vec<_> = results.chunk_by(|_, next| !creates(next)).collect();
        // The recipe book creates the main result last, a manual craft first.
        let main = if from_book { results.len() - 1 } else { 0 };
        for (index, result) in results.into_iter().enumerate() {
            let (created, placements) = result.split_first().expect("chunks are never empty");
            created.apply(&mut cells);
            let whole = from_book || index == main;
            for step in placements.chunk_by(|left, right| {
                whole || extra_destination(left) == extra_destination(right)
            }) {
                let created = cells.get(Cell::CreatedOutput).cloned();
                let mut changes = step
                    .iter()
                    .map(|group| self.apply_craft_step(group, &mut cells))
                    .collect::<Result<Vec<_>, _>>()?;
                let source = if index == main {
                    NormalInventorySource::CraftingResult
                } else {
                    NormalInventorySource::CraftingIngredient
                };
                let slot = if whole {
                    None
                } else {
                    grid_index(extra_destination(&step[0]))
                };
                // Each place takes its own amount down to empty. The native client counts the
                // rest down instead, which Nukkit refuses or reads as an ingredient.
                let placed = taken(created, cells.get(Cell::CreatedOutput));
                changes.push(leg(source, slot.unwrap_or(0), placed.as_ref(), None)?);
                transactions.push(changes);
            }
        }
        Ok(transactions)
    }

    /// Applies one consume or placement to `cells` and returns the leg of the slot it changes,
    /// or the world leg of a dropped result.
    fn apply_craft_step(
        &self,
        group: &DeltaGroup,
        cells: &mut Cells,
    ) -> Result<NormalInventoryChange, InventoryGestureError> {
        let changed = match group {
            DeltaGroup::Shrink { source, .. } => *source,
            DeltaGroup::Transfer { destination, .. } => *destination,
            DeltaGroup::Swap { .. } | DeltaGroup::Set { .. } => {
                return Err(InventoryGestureError::InvalidRequest);
            }
        };
        let before = cells.get(changed).cloned();
        if !group.apply(cells) {
            return Err(InventoryGestureError::InvalidRequest);
        }
        let after = cells.get(changed);
        if changed == Cell::CreatedOutput {
            let world = NormalInventorySource::World { randomly: false };
            return leg(world, 0, None, taken(before, after).as_ref());
        }
        let (window_id, slot) = self.legacy_cell_address(changed)?;
        let source = NormalInventorySource::Container(window_id as i8);
        leg(source, slot, before.as_ref(), after)
    }

    /// A drop key press as the native client sends it even to a server that owns the
    /// inventory: a normal transaction whose remainder carries the drop's legacy id.
    pub(super) fn world_drop_packet(
        &self,
        request: &PendingRequest,
    ) -> Result<Packet, InventoryGestureError> {
        let Some(Cell::Inventory(slot)) = request.predicted.first().map(|p| p.cell) else {
            return Err(InventoryGestureError::InvalidRequest);
        };
        let remainder = request.predicted[0].held.as_ref().map_or(0, |_| {
            request.world_drop.expect("world drop").legacy_request_id
        });
        let changes = self.legacy_changes(request, Some(remainder))?;
        inventory_drop_transaction_packet(slot, (remainder != 0).then_some(remainder), changes)
            .map_err(|_| InventoryGestureError::InvalidRequest)
    }

    /// The transaction legs of `request`: each predicted cell's old and new stack, its new
    /// stacks renamed `stamp` when given, a world leg for each drop, and a creative leg for each
    /// deleted or created stack.
    pub(super) fn legacy_changes(
        &self,
        request: &PendingRequest,
        stamp: Option<i32>,
    ) -> Result<Vec<NormalInventoryChange>, InventoryGestureError> {
        let created = creative_creation(&request.actions, &request.groups);
        let mut changes = Vec::with_capacity(request.predicted.len() + request.actions.len());
        for prediction in &request.predicted {
            // The created stack goes straight to its destination, so no slot ever held it.
            if created.is_some() && prediction.cell == Cell::CreatedOutput {
                continue;
            }
            let (window_id, slot) = self.legacy_cell_address(prediction.cell)?;
            changes.push(NormalInventoryChange {
                source: NormalInventorySource::Container(window_id as i8),
                slot,
                from: descriptor(prediction.before.as_ref(), None)?,
                to: descriptor(prediction.held.as_ref(), stamp)?,
            });
        }
        for action in &request.actions {
            let (amount, source, destination, slot) = match action {
                StackRequestAction::Drop {
                    amount,
                    source,
                    randomly,
                } => (
                    *amount,
                    *source,
                    NormalInventorySource::World {
                        randomly: *randomly,
                    },
                    0,
                ),
                StackRequestAction::Destroy { amount, source } => (
                    *amount,
                    *source,
                    NormalInventorySource::Creative,
                    protocol::CREATIVE_DELETE_SLOT,
                ),
                _ => continue,
            };
            let cell = self
                .request_cell(source)
                .ok_or(InventoryGestureError::InvalidRequest)?;
            let before = match cell {
                Cell::CreatedOutput => created,
                cell => request
                    .predicted
                    .iter()
                    .find(|prediction| prediction.cell == cell)
                    .and_then(|prediction| prediction.before.as_ref()),
            };
            let mut removed = before
                .cloned()
                .ok_or(InventoryGestureError::InvalidRequest)?;
            removed.stack.count = u16::from(amount);
            changes.push(NormalInventoryChange {
                source: destination,
                slot,
                from: verified(None)?,
                to: descriptor(Some(&removed), None)?,
            });
        }
        if let Some(created) = created {
            changes.push(NormalInventoryChange {
                source: NormalInventorySource::Creative,
                slot: protocol::CREATIVE_CREATE_SLOT,
                from: descriptor(Some(created), None)?,
                to: verified(None)?,
            });
        }
        Ok(changes)
    }

    fn legacy_cell_address(&self, cell: Cell) -> Result<(i32, u32), InventoryGestureError> {
        Ok(match cell {
            Cell::Inventory(slot) => (protocol::PLAYER_INVENTORY_WINDOW_ID, u32::from(slot)),
            Cell::Cursor => (protocol::UI_INVENTORY_WINDOW_ID, 0),
            Cell::Armor(slot) => (protocol::ARMOR_WINDOW_ID, u32::from(slot)),
            Cell::Offhand => (protocol::OFFHAND_WINDOW_ID, 0),
            Cell::Craft(slot) => (protocol::UI_INVENTORY_WINDOW_ID, u32::from(slot)),
            Cell::Storage(slot) => (
                self.storage
                    .as_ref()
                    .ok_or(InventoryGestureError::InvalidRequest)?
                    .window_id,
                u32::from(slot),
            ),
            Cell::CreatedOutput => return Err(InventoryGestureError::LegacyActionUnavailable),
        })
    }

    /// Commits a normal drop in place, retaining even empty results as supersession history.
    pub(super) fn commit_world_drop(&mut self, index: usize) -> bool {
        let request = &mut self.queue[index];
        let remainder = request.world_drop.expect("world drop").legacy_request_id;
        request.state = InventoryPendingState::AwaitingResponse;
        request.transport_deadline_millis = None;
        // Admission transfers this player's transaction to gameplay backing.
        request.storage_generation = None;
        request.storage_identity = None;
        request.personal_generation = None;
        let request_id = request.request_id;
        let prediction = &mut request.predicted[0];
        let from = prediction.held.clone();
        if let Some(held) = &mut prediction.held {
            held.stack.stack_network_id = remainder;
        }
        let cell = prediction.cell;
        let to = prediction.held.clone();
        self.confirmed.set(cell, to.clone());
        self.rebase_predictions(
            request_id,
            cell,
            from.as_ref(),
            to,
            RollbackAuthority::Known,
        );
        self.refold();
        self.finish_closing();
        true
    }

    /// Publishes admitted consumption or book initialization before exact drop descriptors are built.
    /// The caller's slot revision and source must still match the backing inventory.
    pub fn settle_use_slot_change(
        &mut self,
        slot: u8,
        revision: u64,
        change: &protocol::PredictedSlotChange,
    ) -> bool {
        self.settle_hand_change(protocol::ItemUseHand::Mainhand, slot, revision, change)
    }

    /// Applies a consumed stack to the hand that sent the transaction, never to the other hand.
    pub fn settle_hand_change(
        &mut self,
        hand: protocol::ItemUseHand,
        slot: u8,
        revision: u64,
        change: &protocol::PredictedSlotChange,
    ) -> bool {
        let (cell, current) = match hand {
            protocol::ItemUseHand::Mainhand => {
                if change.from.count() == change.to.count() {
                    return self.settle_book_init_slot_change(slot, revision, change);
                }
                (
                    Cell::Inventory(slot),
                    self.authoritative_slot_revision(slot),
                )
            }
            protocol::ItemUseHand::Offhand => (
                Cell::Offhand,
                self.offhand_for_use().map(|(_, revision)| revision),
            ),
        };
        if current != Some(revision)
            || !protocol::is_legacy_request_id(change.legacy_request_id)
            || change.to != change.from.less_one(change.legacy_request_id)
        {
            return false;
        }
        let Some(before) = self.confirmed.get(cell).cloned() else {
            return false;
        };
        if verified(Some(&before)).ok().as_ref() != Some(&change.from) {
            return false;
        }
        self.consume_retained_source(cell, &before, change.legacy_request_id);
        true
    }

    /// Settles the current writable book's empty-pages update, preserving sparse screen ownership.
    fn settle_book_init_slot_change(
        &mut self,
        slot: u8,
        revision: u64,
        change: &protocol::PredictedSlotChange,
    ) -> bool {
        let cell = Cell::Inventory(slot);
        if self.authoritative_slot_revision(slot) != Some(revision)
            || !protocol::is_legacy_request_id(change.legacy_request_id)
            || self.slot_backing_transport_pending(slot)
            || self
                .negotiated_item_entry(change.from.network_id())
                .and_then(|entry| {
                    assets::facts::ItemFacts::builtin()
                        .ok()?
                        .book_editable(&entry.identifier)
                })
                != Some(true)
            || protocol::writable_book_init_change(&change.from, change.legacy_request_id).as_ref()
                != Some(change)
        {
            return false;
        }
        let Some(mut held) = self.confirmed.get(cell).cloned() else {
            return false;
        };
        if verified(Some(&held)).ok().as_ref() != Some(&change.from) {
            return false;
        }
        let before = held.clone();
        held.stack.extra_data = change.to.extra_data().into();
        held.stack.nbt_digest = change.to.nbt_digest();
        self.confirmed.set(cell, Some(held.clone()));
        self.rebase_predictions(
            i32::MAX,
            cell,
            Some(&before),
            Some(held),
            RollbackAuthority::Known,
        );
        self.refold();
        true
    }

    /// The next transaction of a started craft.
    pub(super) fn started_craft_packet(&self) -> Option<&Packet> {
        self.queue.iter().find_map(|request| request.unsent.front())
    }

    /// Admits a started craft's next transaction; the last one settles the craft.
    pub(super) fn mark_craft_packet_enqueued(&mut self) -> bool {
        let Some(index) = self
            .queue
            .iter()
            .position(|request| !request.unsent.is_empty())
        else {
            return false;
        };
        let unsent = &mut self.queue[index].unsent;
        unsent.pop_front();
        if unsent.is_empty() {
            self.commit_legacy_request(index);
        }
        true
    }

    /// Admits the oldest unsent request's first transaction, which settles all but a craft with
    /// more to send. That one finishes whatever the server restates before its last transaction.
    pub(super) fn commit_legacy_transport(&mut self) -> bool {
        let Some(index) = self.queue.iter().position(|request| {
            request.mining.is_none() && request.state == InventoryPendingState::AwaitingTransport
        }) else {
            return false;
        };
        if self.crafts_items(&self.queue[index].actions) {
            let packets = self
                .legacy_packets(&self.queue[index])
                .expect("the ledger retains only validated protocol requests");
            let rest: VecDeque<_> = packets.into_iter().skip(1).collect();
            if !rest.is_empty() {
                let request = &mut self.queue[index];
                request.state = InventoryPendingState::AwaitingResponse;
                request.transport_deadline_millis = None;
                request.unsent = rest;
                return true;
            }
        }
        self.commit_legacy_request(index);
        true
    }

    /// Makes a fully sent request local truth, except where the server restated a cell since;
    /// later slot/content pushes correct it.
    fn commit_legacy_request(&mut self, index: usize) {
        let request: PendingRequest = self.queue.remove(index).expect("index observed");
        if self.request_is_current(&request) {
            self.accept_trade_purchase(&request);
            for prediction in request.predicted.iter().filter(|p| p.current) {
                let held = request.transaction_result(prediction);
                self.confirmed.set(prediction.cell, held.clone());
                self.rebase_predictions(
                    request.request_id,
                    prediction.cell,
                    prediction.held.as_ref(),
                    held,
                    RollbackAuthority::Known,
                );
            }
        }
        self.finish_request_retirement(request.request_id, false);
        self.refold();
        self.finish_closing();
        self.reconcile_personal();
    }
}

/// `cell`'s row-major index in its crafting grid; `None` outside both grids.
fn grid_index(cell: Cell) -> Option<u32> {
    match cell {
        Cell::Craft(slot) => CraftingGrid::cell_index(slot).map(|index| index as u32),
        _ => None,
    }
}

/// Where one placement of an extra result goes: its own grid cell, the inventory as a whole
/// under its first slot, or the created output itself for a drop.
fn extra_destination(group: &DeltaGroup) -> Cell {
    match group {
        DeltaGroup::Transfer {
            destination: destination @ Cell::Craft(_),
            ..
        } => *destination,
        DeltaGroup::Transfer { .. } => Cell::Inventory(0),
        _ => Cell::CreatedOutput,
    }
}

/// What left a cell that held `before` and now holds `after`.
fn taken(mut before: Option<Held>, after: Option<&Held>) -> Option<Held> {
    if let Some(held) = &mut before {
        held.stack.count -= after.map_or(0, |left| left.stack.count);
    }
    before
}

/// One transaction leg whose stacks keep their own ids.
fn leg(
    source: NormalInventorySource,
    slot: u32,
    from: Option<&Held>,
    to: Option<&Held>,
) -> Result<NormalInventoryChange, InventoryGestureError> {
    Ok(NormalInventoryChange {
        source,
        slot,
        from: descriptor(from, None)?,
        to: descriptor(to, None)?,
    })
}

/// The stack a creative take creates; `None` for a request that takes nothing from the catalog.
fn creative_creation<'a>(
    actions: &[StackRequestAction],
    groups: &'a [DeltaGroup],
) -> Option<&'a Held> {
    if !actions
        .iter()
        .any(|action| matches!(action, StackRequestAction::CraftCreative { .. }))
    {
        return None;
    }
    groups.iter().find_map(|group| match group {
        DeltaGroup::Set {
            cell: Cell::CreatedOutput,
            held,
        } => Some(held),
        _ => None,
    })
}

/// `held` as a transaction leg named `name`, else by its own id, which may be a pending
/// request's or a sent drop's rather than a server stack id.
fn descriptor(
    held: Option<&Held>,
    name: Option<i32>,
) -> Result<VerifiedNetworkItemStack, InventoryGestureError> {
    let Some(held) = held else {
        return verified(None);
    };
    let name = name.unwrap_or(held.stack.stack_network_id);
    if name >= -1 && name == held.stack.stack_network_id {
        return verified(Some(held));
    }
    // Validate the retained item bytes before applying a pending request's client-side name.
    let mut unnamed = held.clone();
    unnamed.stack.stack_network_id = -1;
    Ok(verified(Some(&unnamed))?.renamed(name))
}

fn verified(held: Option<&Held>) -> Result<VerifiedNetworkItemStack, InventoryGestureError> {
    let stack = held.map_or_else(NetworkItemStack::empty, |held| held.stack.clone());
    let digest = stack.nbt_digest;
    VerifiedNetworkItemStack::try_new(stack, digest)
        .map_err(|_| InventoryGestureError::InvalidRequest)
}
