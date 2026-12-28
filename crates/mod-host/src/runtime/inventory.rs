//! `inventory`: the vanilla inventory requests a player mod stages during a callback. They are
//! committed when the callback returns and handed to the client once.

use super::{Instance, State, cinnabar::extension::inventory, cinnabar::session::items};
use crate::InventoryRequest;
use anyhow::Result;
use mod_api::{MAX_INVENTORY_REQUESTS, MAX_ITEM_IDENTIFIER_BYTES};

/// This callback's staged requests and the last successful callback's.
#[derive(Default)]
pub(super) struct InventoryRequests {
    pending: Vec<InventoryRequest>,
    committed: Vec<InventoryRequest>,
}

impl InventoryRequests {
    /// Moves one frame's requests without resurrecting requests already consumed by the client.
    pub(super) fn accept(&mut self, transaction: Self, current_frame: bool) {
        if current_frame {
            self.pending = transaction.pending;
        }
    }

    /// A failed callback's requests never reach the client.
    pub(super) fn begin(&mut self) {
        self.pending.clear();
    }

    /// Queues this callback's requests behind those the client has yet to take. Its final
    /// selection replaces an earlier one; the queue's cap covers only the ledger requests.
    pub(super) fn commit(&mut self) {
        let selects =
            |request: &InventoryRequest| matches!(request, InventoryRequest::SelectHotbar { .. });
        let last = self.pending.iter().rposition(selects);
        if last.is_some() {
            self.committed.retain(|request| !selects(request));
        }
        let mut queued = self.committed.iter().filter(|r| !selects(r)).count();
        for (index, request) in self.pending.drain(..).enumerate() {
            let keep = if selects(&request) {
                Some(index) == last
            } else {
                queued += 1;
                queued <= MAX_INVENTORY_REQUESTS
            };
            if keep {
                self.committed.push(request);
            }
        }
    }

    pub(super) fn revoke(&mut self) {
        *self = Self::default();
    }
}

impl State {
    /// Gameplay inventory actions require an observed world and unblocked input.
    fn focused_inventory_frame(&self) -> Option<&crate::GameplaySnapshot> {
        let controls = &self.controls.frame;
        self.snapshot
            .as_ref()
            .filter(|_| controls.focused && controls.gameplay && !controls.panel_open)
    }

    fn stage_inventory(&mut self, request: InventoryRequest) -> Result<Result<(), String>> {
        self.charge()?;
        if !self.grants.inventory {
            return Ok(Err("inventory permission denied".into()));
        }
        let requests = &mut self.inventory.pending;
        if requests.len() >= MAX_INVENTORY_REQUESTS {
            return Ok(Err("inventory request limit reached".into()));
        }
        requests.push(request);
        Ok(Ok(()))
    }
}

impl inventory::Host for State {
    fn select_hotbar(&mut self, slot: u8) -> Result<Result<(), String>> {
        if slot >= mod_api::HOTBAR_SLOT_COUNT {
            self.charge()?;
            return Ok(Err("invalid hotbar slot".into()));
        }
        let Some(frame) = self.focused_inventory_frame() else {
            self.charge()?;
            return Ok(Err("hotbar selection requires focused gameplay".into()));
        };
        self.stage_inventory(InventoryRequest::SelectHotbar {
            session: frame.session,
            dimension: frame.dimension,
            slot,
        })
    }

    fn swap_offhand(&mut self, slot: u8) -> Result<Result<(), String>> {
        if usize::from(slot) >= mod_api::PLAYER_STATE_INVENTORY_SLOTS {
            self.charge()?;
            return Ok(Err("invalid player slot".into()));
        }
        let Some(frame) = self.focused_inventory_frame() else {
            self.charge()?;
            return Ok(Err("offhand swap requires focused gameplay".into()));
        };
        self.stage_inventory(InventoryRequest::SwapOffhand {
            session: frame.session,
            slot,
        })
    }

    fn creative_take(&mut self, key: items::ItemKey, count: u8) -> Result<Result<(), String>> {
        if key.identifier.is_empty() || key.identifier.len() > MAX_ITEM_IDENTIFIER_BYTES {
            self.charge()?;
            return Ok(Err("invalid item identifier".into()));
        }
        if count == 0 {
            self.charge()?;
            return Ok(Err("count must be at least 1".into()));
        }
        self.stage_inventory(InventoryRequest::CreativeTake {
            identifier: key.identifier,
            aux: key.aux,
            count,
        })
    }

    fn fill_recipe(&mut self, network_id: u32) -> Result<Result<(), String>> {
        self.stage_inventory(InventoryRequest::FillRecipe { network_id })
    }
}

impl Instance {
    /// Consumes the committed requests once.
    pub(crate) fn take_inventory_requests(&mut self) -> Vec<InventoryRequest> {
        std::mem::take(&mut self.store.data_mut().inventory.committed)
    }

    /// Identifies the guest while it may still change the inventory; a restarted guest differs.
    pub(crate) fn inventory_owner(&self) -> Option<u64> {
        (self.is_active() && self.store.data().grants.inventory).then_some(self.filter_identity)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ModGrants;

    fn state(inventory: bool) -> State {
        let grants = ModGrants {
            inventory,
            ..ModGrants::default()
        };
        State::new(grants, String::new(), super::super::Declared::default())
    }

    fn key(identifier: &str) -> items::ItemKey {
        items::ItemKey {
            identifier: identifier.into(),
            aux: 0,
        }
    }

    #[test]
    fn requests_need_the_grant_and_commit_only_with_their_callback() {
        let mut denied = state(false);
        assert!(
            inventory::Host::fill_recipe(&mut denied, 7)
                .unwrap()
                .is_err()
        );

        let mut granted = state(true);
        inventory::Host::creative_take(&mut granted, key("minecraft:stone"), 1)
            .unwrap()
            .unwrap();
        // A callback that fails never commits what it staged.
        granted.inventory.begin();
        assert!(granted.inventory.committed.is_empty());

        inventory::Host::fill_recipe(&mut granted, 7)
            .unwrap()
            .unwrap();
        granted.inventory.commit();
        assert_eq!(
            std::mem::take(&mut granted.inventory.committed),
            [InventoryRequest::FillRecipe { network_id: 7 }]
        );
    }

    #[test]
    fn a_callback_stages_a_bounded_number_of_valid_requests() {
        let mut granted = state(true);
        assert!(
            inventory::Host::creative_take(&mut granted, key(""), 1)
                .unwrap()
                .is_err()
        );
        assert!(
            inventory::Host::creative_take(&mut granted, key("minecraft:stone"), 0)
                .unwrap()
                .is_err()
        );
        for network_id in 0..u32::try_from(MAX_INVENTORY_REQUESTS).unwrap() {
            inventory::Host::fill_recipe(&mut granted, network_id)
                .unwrap()
                .unwrap();
        }
        assert!(
            inventory::Host::fill_recipe(&mut granted, 99)
                .unwrap()
                .is_err()
        );
        granted.inventory.commit();
        assert_eq!(granted.inventory.committed.len(), MAX_INVENTORY_REQUESTS);
    }
    /// Swap requests require focused gameplay, a valid source, and a successful callback.
    #[test]
    fn offhand_swaps_are_granted_bounded_and_transactional() {
        let mut state = state(true);
        assert!(
            inventory::Host::swap_offhand(&mut state, 0)
                .unwrap()
                .is_err()
        );
        focus(&mut state);
        assert!(
            inventory::Host::swap_offhand(&mut state, 36)
                .unwrap()
                .is_err()
        );
        state.controls.frame.panel_open = true;
        assert!(
            inventory::Host::swap_offhand(&mut state, 0)
                .unwrap()
                .is_err()
        );
        state.controls.frame.panel_open = false;
        state.grants.inventory = false;
        assert!(
            inventory::Host::swap_offhand(&mut state, 0)
                .unwrap()
                .is_err()
        );
        state.grants.inventory = true;
        inventory::Host::swap_offhand(&mut state, 20)
            .unwrap()
            .unwrap();
        state.inventory.begin();
        state.inventory.commit();
        assert!(state.inventory.committed.is_empty());
        inventory::Host::swap_offhand(&mut state, 20)
            .unwrap()
            .unwrap();
        state.inventory.commit();
        assert_eq!(
            state.inventory.committed,
            [InventoryRequest::SwapOffhand {
                session: 7,
                slot: 20
            }]
        );
        state.inventory.revoke();
        assert!(state.inventory.committed.is_empty());
    }

    /// Supplies an observed session with gameplay input.
    fn focus(state: &mut State) {
        use crate::GameplaySnapshot;
        state.snapshot = Some(GameplaySnapshot {
            session: 7,
            dimension: 0,
            eye: crate::GameplayVector3 {
                x: 0.,
                y: 0.,
                z: 0.,
            },
            yaw: 0.,
            pitch: 0.,
            attack_held: false,
            frame_seconds: 0.01,
        });
        state.controls.frame.focused = true;
        state.controls.frame.gameplay = true;
    }

    #[test]
    fn hotbar_selection_shares_the_budget_and_commits_only_the_last_accepted_slot() {
        use inventory::Host;
        let mut state = state(false);
        focus(&mut state);
        assert!(state.select_hotbar(0).unwrap().is_err());
        state.grants.inventory = true;
        state.controls.frame.panel_open = true;
        assert!(state.select_hotbar(0).unwrap().is_err());
        state.controls.frame.panel_open = false;
        assert!(state.select_hotbar(9).unwrap().is_err());
        state.select_hotbar(0).unwrap().unwrap();
        state.inventory.begin();
        state.inventory.commit();
        assert!(state.inventory.committed.is_empty());

        state.fill_recipe(1).unwrap().unwrap();
        for _ in 2..MAX_INVENTORY_REQUESTS {
            state.select_hotbar(0).unwrap().unwrap();
        }
        state.select_hotbar(8).unwrap().unwrap();
        assert!(state.select_hotbar(1).unwrap().is_err());
        state.inventory.commit();
        assert_eq!(
            state.inventory.committed,
            [
                InventoryRequest::FillRecipe { network_id: 1 },
                InventoryRequest::SelectHotbar {
                    session: 7,
                    dimension: 0,
                    slot: 8
                },
            ]
        );
        state.inventory.revoke();
        assert!(state.inventory.committed.is_empty());
    }

    /// Several callbacks can commit before the client takes the queue.
    #[test]
    fn earlier_callbacks_cannot_crowd_out_a_later_accepted_selection() {
        use inventory::Host;
        let mut state = state(true);
        focus(&mut state);
        for network_id in 0..u32::try_from(MAX_INVENTORY_REQUESTS).unwrap() {
            state.fill_recipe(network_id).unwrap().unwrap();
        }
        state.inventory.commit();

        for slot in [3, 8] {
            state.inventory.begin();
            state.fill_recipe(99).unwrap().unwrap();
            state.select_hotbar(slot).unwrap().unwrap();
            state.inventory.commit();
        }
        assert_eq!(state.inventory.committed.len(), MAX_INVENTORY_REQUESTS + 1);
        assert_eq!(
            state.inventory.committed.last(),
            Some(&InventoryRequest::SelectHotbar {
                session: 7,
                dimension: 0,
                slot: 8
            })
        );
    }
}
