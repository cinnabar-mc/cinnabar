//! Inventory and local-player facts shared by UI and gameplay.

use client_world::ingestion::NetworkItemStack;
use std::sync::Arc;

/// Domain authority shared synchronously by network input, UI commands and movement.
#[derive(Clone, Debug)]
pub struct PlayerState {
    pub inventory: inventory::InventorySession,
    pub facts: client_world::LocalPlayerFacts,
}

impl PlayerState {
    /// Starts both domain owners at the same session generation.
    pub fn new(session: u64) -> Self {
        let mut state = Self {
            inventory: inventory::InventorySession::new(session),
            facts: client_world::LocalPlayerFacts::new(session),
        };
        state.refresh_inventory_permissions();
        state
    }

    /// Retires both owners together when the network session changes.
    pub fn begin_session(&mut self, session: u64) {
        self.inventory.begin_session(session);
        self.facts.begin_session(session);
        self.refresh_inventory_permissions();
    }

    /// Refreshes command permissions from current facts before exposing the mutable ledger.
    pub fn inventory_commands(&mut self) -> &mut inventory::PlayerInventoryLedger {
        self.refresh_inventory_permissions();
        self.inventory.ledger_mut()
    }

    /// Gives the ledger the permissions current facts allow; whether they changed.
    pub fn refresh_inventory_permissions(&mut self) -> bool {
        let permissions = inventory::inventory_ledger::InventoryPermissions {
            creative: self
                .facts
                .game_mode_capabilities()
                .is_some_and(|caps| caps.creative_inventory),
            instabuild: self.facts.instabuild(),
        };
        if self.inventory.ledger().permissions() == permissions {
            return false;
        }
        self.inventory.ledger_mut().set_permissions(permissions);
        true
    }

    /// The selected hotbar slot under the current game mode.
    pub fn selected_hotbar_slot(&self) -> Option<u8> {
        self.inventory
            .selected_hotbar_slot(self.facts.player_game_mode())
    }

    /// The selected slot and its tri-state stack authority.
    pub fn selected_stack_snapshot(&self) -> Option<inventory::SelectedStackSnapshot<'_>> {
        self.inventory
            .selected_stack_snapshot(self.facts.player_game_mode())
    }

    /// The selected stack, when one is present.
    pub fn selected_stack(&self) -> Option<&NetworkItemStack> {
        self.inventory.selected_stack(self.facts.player_game_mode())
    }

    /// Borrows the selected backing item once local backing mutations have entered transport.
    pub fn selected_backing_stack(&self) -> Option<&NetworkItemStack> {
        let selected = self
            .inventory
            .selected_backing_stack_snapshot(self.facts.player_game_mode())?;
        if self
            .inventory
            .ledger()
            .slot_backing_transport_pending(selected.slot)
        {
            return None;
        }
        match selected.state {
            inventory::PlayerInventorySlot::Present(stack) => Some(stack),
            _ => None,
        }
    }

    /// The custom name the selected hotbar cell presents, following the predicted stack.
    pub fn selected_stack_custom_name(&self) -> Option<Arc<str>> {
        self.inventory
            .selected_stack_custom_name(self.facts.player_game_mode())
    }

    /// The stack presented in one hotbar cell.
    pub fn presented_hotbar_stack(&self, slot: u8) -> Option<&NetworkItemStack> {
        self.inventory
            .presented_hotbar_stack(slot, self.facts.player_game_mode())
    }

    /// Captures the ledger as painting must show it, before this frame's sends.
    #[must_use]
    pub fn capture_ledger(&self) -> CapturedLedger {
        CapturedLedger(self.inventory.ledger_snapshot())
    }

    /// Returns a read-only presentation of this state showing `captured` in place of the live ledger.
    #[must_use]
    pub fn present(&self, captured: CapturedLedger) -> PresentedPlayer {
        PresentedPlayer(Self {
            inventory: self.inventory.with_ledger(captured.0),
            facts: self.facts.clone(),
        })
    }
}

/// Shared immutable ledger cells taken at a frame boundary; opaque until handed back to [`PlayerState::present`].
pub struct CapturedLedger(Arc<inventory::PlayerInventoryLedger>);

/// Player state for painting; it can be read but never feeds back into authority.
pub struct PresentedPlayer(PlayerState);

impl std::ops::Deref for PresentedPlayer {
    type Target = PlayerState;

    fn deref(&self) -> &PlayerState {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::PlayerState;

    #[test]
    fn unchanged_frames_share_the_captured_ledger_and_authority_detaches_on_write() {
        let mut live = PlayerState::new(1);
        let first = live.capture_ledger();
        let next = live.capture_ledger();
        assert!(std::sync::Arc::ptr_eq(&first.0, &next.0));
        live.inventory.ledger_mut().begin_session(2);
        let changed = live.capture_ledger();
        assert!(!std::sync::Arc::ptr_eq(&first.0, &changed.0));
        let before = live.present(first);
        assert!(!std::ptr::eq(
            before.inventory.ledger(),
            live.inventory.ledger()
        ));
    }

    /// A held use refreshes these every frame, so only a real change may report one.
    #[test]
    fn refreshing_inventory_permissions_reports_only_changes() {
        let mut live = PlayerState::new(1);
        assert!(!live.refresh_inventory_permissions());
        let current = live.inventory.ledger().permissions();
        live.inventory.ledger_mut().set_permissions(
            inventory::inventory_ledger::InventoryPermissions {
                creative: !current.creative,
                ..current
            },
        );
        assert!(live.refresh_inventory_permissions());
        assert_eq!(live.inventory.ledger().permissions(), current);
        assert!(!live.refresh_inventory_permissions());
    }

    // Painting sees the captured ledger beside live session state; authority keeps its ledger.
    #[test]
    fn presented_player_shows_captured_ledger_without_touching_authority() {
        let mut live = PlayerState::new(1);
        let captured = live.capture_ledger();
        let before_send = format!("{:?}", live.inventory.ledger());
        live.inventory.ledger_mut().begin_session(2);
        live.inventory.set_local_selected_slot(3);
        let after_send = format!("{:?}", live.inventory.ledger());
        assert_ne!(before_send, after_send);

        let presented = live.present(captured);
        assert_eq!(format!("{:?}", presented.inventory.ledger()), before_send);
        assert_eq!(presented.inventory.selected_hotbar_slot(None), Some(3));
        assert_eq!(format!("{:?}", live.inventory.ledger()), after_send);
    }
}
