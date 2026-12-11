//! Virtual container admission, title tracking, and close-handshake replies.

use std::sync::Arc;

use protocol::{
    VirtualContainerCloseCause, VirtualContainerCloseEvent, VirtualContainerCloseKind,
    VirtualContainerOpenEvent,
};

use super::cells::CellSurface;
use super::control::{ControlRequest, ControlWindow};
use super::{
    Cell, InventoryGestureError, MAX_PENDING_REQUESTS, PersonalWindow, PlayerInventoryLedger,
    StorageWindow,
};

/// Server-managed virtual container session metadata.
#[derive(Debug, Clone)]
pub(super) struct VirtualContainerState {
    pub(super) session_id: u64,
    pub(super) title: Arc<str>,
}

/// Whether `window_id` is a valid non-fixed container window for a virtual container.
const fn valid_virtual_window_id(window_id: i32) -> bool {
    matches!(window_id, 1..=255)
        && !matches!(
            window_id,
            protocol::OFFHAND_WINDOW_ID
                | protocol::ARMOR_WINDOW_ID
                | protocol::UI_INVENTORY_WINDOW_ID
                | protocol::DYNAMIC_STORAGE_WINDOW_ID
        )
}

impl PlayerInventoryLedger {
    /// Display title carried by the active virtual container, if one is open.
    #[must_use]
    pub fn virtual_container_title(&self) -> Option<&str> {
        self.storage
            .as_ref()
            .and_then(|storage| storage.virtual_container.as_ref())
            .map(|virtual_container| virtual_container.title.as_ref())
    }

    /// Admits a `VirtualContainerOpen` packet, populating its initial slots immediately.
    pub(super) fn apply_virtual_open(&mut self, open: &VirtualContainerOpenEvent) {
        let valid_window = open
            .container
            .window_id
            .filter(|id| valid_virtual_window_id(*id));
        let valid_slots =
            !open.slots.is_empty() && open.slots.len() <= protocol::MAX_VIRTUAL_CONTAINER_SLOTS;
        let Some(window_id) = valid_window.filter(|_| open.session_id != 0 && valid_slots) else {
            self.note_unrouted_container();
            if open.session_id != 0 {
                self.queue_virtual_close(
                    open.session_id,
                    VirtualContainerCloseCause::InvalidContents,
                );
            }
            return;
        };
        if self.controls.closing_virtual_session(open.session_id)
            || self
                .pending_virtual_closes
                .iter()
                .any(|(queued, _)| *queued == open.session_id)
        {
            return;
        }
        self.settle_open_request();
        if matches!(self.personal, Some(PersonalWindow::Open { .. })) {
            self.queue_virtual_close(open.session_id, VirtualContainerCloseCause::UserBusy);
            return;
        }
        // Re-receiving the active session refreshes its title and slots without closing it.
        if let Some(storage) = self.storage.as_mut().filter(|storage| {
            !storage.closing
                && storage.window_id == window_id
                && storage
                    .virtual_container
                    .as_ref()
                    .is_some_and(|vc| vc.session_id == open.session_id)
        }) {
            if let Some(vc) = storage.virtual_container.as_mut() {
                vc.title = Arc::clone(&open.title);
            }
            let total = self.confirmed.storage_len().max(open.slots.len());
            for slot in 0..total {
                self.prepare_authoritative_cell(Cell::Storage(slot as u16));
            }
            self.bind_storage_request_identity();
            if let Some(storage) = self.storage.as_mut() {
                storage.resync_required = false;
            }
            self.confirmed.replace_storage(&open.slots);
            self.surface_refreshed(CellSurface::Storage);
            return;
        }
        self.retire_replaced_windows(None);
        self.preserve_unsent_virtual_close();
        self.confirmed.clear_result();
        self.controls.personal.desired_open = false;
        self.controls.personal.confirmed = None;
        self.enchant_options = None;
        let generation = self.next_open_generation;
        self.next_open_generation = self.next_open_generation.wrapping_add(1).max(1);
        self.controls.storage.confirmed = Some(ControlWindow {
            generation,
            window_id,
            window_type: protocol::WINDOW_TYPE_VIRTUAL_CONTAINER,
            virtual_session_id: Some(open.session_id),
        });
        self.controls.storage.desired_open = true;
        self.storage = Some(StorageWindow {
            trade: None,
            virtual_container: Some(VirtualContainerState {
                session_id: open.session_id,
                title: Arc::clone(&open.title),
            }),
            window_id,
            window_type: protocol::WINDOW_TYPE_VIRTUAL_CONTAINER,
            kind: protocol::WindowKind::VirtualContainer,
            position: [0; 3],
            actor_unique_id: -1,
            data: std::collections::BTreeMap::new(),
            generation,
            identity: None,
            block_container: None,
            superseded_identity: None,
            resync_required: false,
            closing: false,
        });
        self.confirmed.clear_storage();
        self.confirmed.replace_storage(&open.slots);
        self.bind_storage_request_identity();
        self.surface_refreshed(CellSurface::Storage);
    }

    /// Processes a server-sent `VirtualContainerClose` (`Request` or `Confirmed`).
    pub(super) fn apply_virtual_close(&mut self, close: VirtualContainerCloseEvent) {
        match close.kind {
            VirtualContainerCloseKind::Confirmed => {
                if let Some(sent) = self.controls.answer_virtual_close(close.session_id) {
                    self.complete_sent_close(sent, true);
                }
            }
            VirtualContainerCloseKind::Request => {
                let Some(window) = self
                    .controls
                    .storage
                    .server_window()
                    .filter(|window| window.virtual_session_id == Some(close.session_id))
                else {
                    return;
                };
                let already_sent = self
                    .controls
                    .storage
                    .sent
                    .is_some_and(|sent| sent.request == ControlRequest::Close(window));
                self.controls.storage.desired_open = false;
                self.controls.storage.confirmed = None;
                if !already_sent {
                    let cause = if close.cause == VirtualContainerCloseCause::Unknown {
                        VirtualContainerCloseCause::ServerRequested
                    } else {
                        close.cause
                    };
                    self.queue_virtual_close(close.session_id, cause);
                }
                if self
                    .storage
                    .as_ref()
                    .is_some_and(|storage| storage.generation == window.generation)
                {
                    self.acknowledge_storage_close(true);
                }
            }
            VirtualContainerCloseKind::Closed | VirtualContainerCloseKind::Unknown(_) => {}
        }
    }

    /// Preserves an unsent user close for a virtual container before replacing the confirmed storage window.
    pub(super) fn preserve_unsent_virtual_close(&mut self) {
        if !self.controls.storage.desired_open
            && let Some(session_id) = self
                .controls
                .storage
                .confirmed
                .and_then(|window| window.virtual_session_id)
        {
            self.controls.storage.confirmed = None;
            self.queue_virtual_close(session_id, VirtualContainerCloseCause::UserClosed);
        }
    }

    /// Stages one outbound `VirtualContainerClose(Closed)` acknowledgement or rejection.
    fn queue_virtual_close(&mut self, session_id: u64, cause: VirtualContainerCloseCause) {
        if self.pending_virtual_closes.len() < MAX_PENDING_REQUESTS
            && !self
                .pending_virtual_closes
                .iter()
                .any(|(queued, _)| *queued == session_id)
        {
            self.pending_virtual_closes.push_back((session_id, cause));
        }
    }

    /// Encodes the next queued virtual close reply without consuming it until transport accepts.
    pub(super) fn pending_virtual_close_packet(
        &self,
    ) -> Result<Option<protocol::Packet>, InventoryGestureError> {
        self.pending_virtual_closes
            .front()
            .map(|&(session_id, cause)| {
                protocol::virtual_container_close_packet(
                    session_id,
                    VirtualContainerCloseKind::Closed,
                    cause,
                )
            })
            .transpose()
            .map_err(|_| InventoryGestureError::InvalidRequest)
    }

    /// Retires the front queued virtual close reply after transport accepts it.
    pub(super) fn mark_virtual_close_enqueued(&mut self) -> bool {
        self.pending_virtual_closes.pop_front().is_some()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use protocol::{
        CONTAINER_NAME_VIRTUAL_CONTAINER, ContainerCloseEvent, ContainerIdentity,
        InventoryAuthority, InventoryContentEvent, InventoryEvent, InventorySlotEvent,
        ItemStackResponseEvent, NetworkItemStack, SlotIdentity, StackRequestAction,
        StackRequestContainer, StackResponse, StackResponseContainer, StackResponseSlot,
        StackResponseStatus, VirtualContainerCloseCause, VirtualContainerCloseEvent,
        VirtualContainerCloseKind, VirtualContainerOpenEvent, WindowKind,
    };

    use super::*;
    use crate::inventory_ledger::lifecycle_tests::{ledger_with_slot_zero, personal_open};

    fn item(network_id: i32, stack_id: i32, count: u16) -> NetworkItemStack {
        NetworkItemStack {
            network_id,
            stack_network_id: stack_id,
            count,
            ..NetworkItemStack::empty()
        }
    }

    fn virtual_open(
        window_id: i32,
        session_id: u64,
        title: &str,
        slots: Vec<NetworkItemStack>,
    ) -> InventoryEvent {
        InventoryEvent::VirtualOpen(VirtualContainerOpenEvent {
            container: ContainerIdentity::window(window_id),
            session_id,
            title: Arc::from(title),
            slots: Arc::from(slots),
        })
    }

    #[test]
    fn virtual_container_populates_slots_routes_requests_and_closes_cleanly() {
        let mut ledger = ledger_with_slot_zero();
        let mut slots = vec![NetworkItemStack::empty(); 27];
        slots[4] = item(12, 77, 1);
        ledger.apply(&virtual_open(3, 501, "BedWars Shop", slots));

        assert_eq!(ledger.window_kind(), Some(WindowKind::VirtualContainer));
        assert_eq!(ledger.virtual_container_title(), Some("BedWars Shop"));
        assert_eq!(ledger.window_position(), None);
        assert_eq!(ledger.window_actor(), None);
        assert_eq!(ledger.storage_slot_count(), Some(27));
        assert_eq!(ledger.storage_stack(4).unwrap().stack_network_id, 77);
        assert!(ledger.pending_batch().unwrap().is_none());

        // Block-entity lookups at [0, 0, 0] must not relabel a virtual container.
        ledger.name_storage_block([0, 0, 0], Some("Barrel"));

        // PocketMine / InvMenu sends InventoryContent and InventorySlot updates after open.
        let mut refreshed = vec![NetworkItemStack::empty(); 27];
        refreshed[4] = item(12, 88, 2);
        ledger.apply(&InventoryEvent::Content(InventoryContentEvent {
            container: ContainerIdentity::window(3),
            slots: Arc::from(refreshed),
            storage_item: NetworkItemStack::empty(),
        }));
        ledger.apply(&InventoryEvent::Slot(InventorySlotEvent {
            identity: SlotIdentity {
                container: ContainerIdentity::window(3),
                slot: 5,
            },
            stack: item(15, 89, 1),
            storage_item: None,
        }));
        assert_eq!(ledger.storage_stack(4).unwrap().stack_network_id, 88);
        assert_eq!(ledger.storage_stack(5).unwrap().stack_network_id, 89);

        // Clicking a slot emits VirtualContainer (71) rather than LevelEntity (7).
        let req_id = ledger.begin_storage_click(4).unwrap();
        let Some(StackRequestAction::Take { source, .. }) = ledger.newest_action() else {
            panic!("expected Take action");
        };
        assert_eq!(
            source.container,
            StackRequestContainer::OpenWindow {
                name: CONTAINER_NAME_VIRTUAL_CONTAINER,
                dynamic_id: None,
            }
        );
        assert_eq!(source.slot, 4);
        assert_eq!(source.stack_network_id, 88);
        assert!(ledger.mark_transport_enqueued(10));

        // ItemStackResponse naming VirtualContainer (71) settles cleanly.
        ledger.apply(&InventoryEvent::Response(ItemStackResponseEvent {
            responses: Arc::from([StackResponse {
                status: StackResponseStatus::Accepted,
                request_id: req_id,
                containers: Arc::from([
                    StackResponseContainer {
                        container: ContainerIdentity {
                            window_id: None,
                            slot_type: Some(CONTAINER_NAME_VIRTUAL_CONTAINER),
                            dynamic_id: None,
                        },
                        slots: Arc::from([StackResponseSlot {
                            slot: 4,
                            hotbar_slot: 4,
                            count: 0,
                            item_stack_id: 0,
                            custom_name: Arc::from(""),
                            filtered_custom_name: Arc::from(""),
                            durability_correction: -1,
                        }]),
                    },
                    StackResponseContainer {
                        container: ContainerIdentity {
                            window_id: None,
                            slot_type: Some(protocol::CONTAINER_NAME_CURSOR),
                            dynamic_id: None,
                        },
                        slots: Arc::from([StackResponseSlot {
                            slot: 0,
                            hotbar_slot: 0,
                            count: 2,
                            item_stack_id: 90,
                            custom_name: Arc::from(""),
                            filtered_custom_name: Arc::from(""),
                            durability_correction: -1,
                        }]),
                    },
                ]),
            }]),
        }));
        assert!(ledger.storage_stack(4).is_none());
        assert_eq!(ledger.cursor_stack().unwrap().stack_network_id, 90);

        // Put the cursor back before closing so close emits immediately.
        let put_id = ledger.begin_storage_click(4).unwrap();
        assert!(ledger.mark_transport_enqueued(20));
        ledger.apply(&InventoryEvent::Response(ItemStackResponseEvent {
            responses: Arc::from([StackResponse {
                status: StackResponseStatus::Accepted,
                request_id: put_id,
                containers: Arc::from([
                    StackResponseContainer {
                        container: ContainerIdentity {
                            window_id: None,
                            slot_type: Some(CONTAINER_NAME_VIRTUAL_CONTAINER),
                            dynamic_id: None,
                        },
                        slots: Arc::from([StackResponseSlot {
                            slot: 4,
                            hotbar_slot: 4,
                            count: 2,
                            item_stack_id: 91,
                            custom_name: Arc::from(""),
                            filtered_custom_name: Arc::from(""),
                            durability_correction: -1,
                        }]),
                    },
                    StackResponseContainer {
                        container: ContainerIdentity {
                            window_id: None,
                            slot_type: Some(protocol::CONTAINER_NAME_CURSOR),
                            dynamic_id: None,
                        },
                        slots: Arc::from([StackResponseSlot {
                            slot: 0,
                            hotbar_slot: 0,
                            count: 0,
                            item_stack_id: 0,
                            custom_name: Arc::from(""),
                            filtered_custom_name: Arc::from(""),
                            durability_correction: -1,
                        }]),
                    },
                ]),
            }]),
        }));

        // User close emits VirtualContainerClose(Closed, UserClosed) and ignores stray ContainerClose.
        ledger.request_storage_close();
        assert!(ledger.window_kind().is_none());
        let (close_packet, count) = ledger.pending_batch().unwrap().expect("close packet");
        assert_eq!(count, 1);
        assert_eq!(
            close_packet,
            protocol::virtual_container_close_packet(
                501,
                VirtualContainerCloseKind::Closed,
                VirtualContainerCloseCause::UserClosed,
            )
            .unwrap()
        );
        assert!(ledger.mark_transport_enqueued(30));

        // Unrelated legacy ContainerClose does not settle the virtual close.
        ledger.apply(&InventoryEvent::Close(ContainerCloseEvent {
            container: ContainerIdentity::window(3),
            window_type: protocol::WINDOW_TYPE_VIRTUAL_CONTAINER,
            server_initiated: false,
        }));
        assert!(ledger.request_personal_open(42));
        assert!(ledger.pending_batch().unwrap().is_none());

        // Confirmed settles the close and allows personal inventory open to proceed.
        ledger.apply(&InventoryEvent::VirtualClose(VirtualContainerCloseEvent {
            session_id: 501,
            kind: VirtualContainerCloseKind::Confirmed,
            cause: VirtualContainerCloseCause::Unknown,
        }));
        assert_eq!(
            ledger.pending_batch().unwrap().unwrap().0,
            protocol::open_inventory_packet(42).unwrap()
        );
    }

    #[test]
    fn server_requested_close_replies_even_when_followed_immediately_by_next_virtual_open() {
        let mut ledger = ledger_with_slot_zero();
        ledger.apply(&virtual_open(
            1,
            10,
            "Main Shop",
            vec![NetworkItemStack::empty(); 27],
        ));

        // Server requests close of session 10 and immediately opens session 11 (submenu transition).
        ledger.apply(&InventoryEvent::VirtualClose(VirtualContainerCloseEvent {
            session_id: 10,
            kind: VirtualContainerCloseKind::Request,
            cause: VirtualContainerCloseCause::ServerRequested,
        }));
        assert!(ledger.window_kind().is_none());

        ledger.apply(&virtual_open(
            2,
            11,
            "Blocks",
            vec![NetworkItemStack::empty(); 54],
        ));
        assert_eq!(ledger.window_kind(), Some(WindowKind::VirtualContainer));
        assert_eq!(ledger.virtual_container_title(), Some("Blocks"));
        assert_eq!(ledger.storage_slot_count(), Some(54));

        // The queued Closed(ServerRequested) reply for session 10 still flushes intact.
        let (packet, _) = ledger
            .pending_batch()
            .unwrap()
            .expect("server-requested close reply");
        assert_eq!(
            packet,
            protocol::virtual_container_close_packet(
                10,
                VirtualContainerCloseKind::Closed,
                VirtualContainerCloseCause::ServerRequested,
            )
            .unwrap()
        );
        assert!(ledger.mark_transport_enqueued(10));
        assert!(ledger.pending_batch().unwrap().is_none());

        // Late Confirmed for session 10 leaves session 11 open.
        ledger.apply(&InventoryEvent::VirtualClose(VirtualContainerCloseEvent {
            session_id: 10,
            kind: VirtualContainerCloseKind::Confirmed,
            cause: VirtualContainerCloseCause::Unknown,
        }));
        assert_eq!(ledger.window_kind(), Some(WindowKind::VirtualContainer));
        assert_eq!(ledger.virtual_container_title(), Some("Blocks"));
    }

    #[test]
    fn virtual_open_while_personal_open_or_invalid_replies_with_closed_cause() {
        let mut ledger = ledger_with_slot_zero();
        ledger.apply(&InventoryEvent::Open(personal_open(0)));
        ledger.apply(&virtual_open(
            2,
            70,
            "Busy Menu",
            vec![NetworkItemStack::empty(); 9],
        ));
        assert!(ledger.window_kind().is_none());
        assert!(ledger.personal_inventory_desired_open());
        assert_eq!(
            ledger.pending_batch().unwrap().unwrap().0,
            protocol::virtual_container_close_packet(
                70,
                VirtualContainerCloseKind::Closed,
                VirtualContainerCloseCause::UserBusy,
            )
            .unwrap()
        );
        assert!(ledger.mark_transport_enqueued(10));

        // Fixed window ID 0 is rejected with InvalidContents.
        let mut fresh = PlayerInventoryLedger::default();
        fresh.begin_session(1);
        fresh.apply(&InventoryEvent::Authority(InventoryAuthority::Server));
        fresh.apply(&virtual_open(
            0,
            71,
            "Invalid",
            vec![NetworkItemStack::empty(); 9],
        ));
        assert!(fresh.window_kind().is_none());
        assert_eq!(fresh.skipped_unknown_containers(), 1);
        assert_eq!(
            fresh.pending_batch().unwrap().unwrap().0,
            protocol::virtual_container_close_packet(
                71,
                VirtualContainerCloseKind::Closed,
                VirtualContainerCloseCause::InvalidContents,
            )
            .unwrap()
        );
    }

    #[test]
    fn mismatched_virtual_close_request_keeps_active_virtual_container_open() {
        let mut ledger = ledger_with_slot_zero();
        ledger.apply(&virtual_open(
            2,
            80,
            "Shop",
            vec![NetworkItemStack::empty(); 9],
        ));
        ledger.apply(&InventoryEvent::VirtualClose(VirtualContainerCloseEvent {
            session_id: 999,
            kind: VirtualContainerCloseKind::Request,
            cause: VirtualContainerCloseCause::ServerRequested,
        }));
        assert_eq!(ledger.window_kind(), Some(WindowKind::VirtualContainer));
        assert!(ledger.pending_batch().unwrap().is_none());
    }

    #[test]
    fn duplicate_virtual_open_does_not_reopen_closing_session() {
        let mut ledger = ledger_with_slot_zero();
        ledger.apply(&virtual_open(
            2,
            501,
            "Shop",
            vec![NetworkItemStack::empty(); 9],
        ));
        ledger.request_storage_close();
        assert!(ledger.window_kind().is_none());

        // Duplicate open while the close is queued keeps the close intact.
        ledger.apply(&virtual_open(
            2,
            501,
            "Shop",
            vec![NetworkItemStack::empty(); 9],
        ));
        assert!(ledger.window_kind().is_none());
        assert_eq!(
            ledger.pending_batch().unwrap().unwrap().0,
            protocol::virtual_container_close_packet(
                501,
                VirtualContainerCloseKind::Closed,
                VirtualContainerCloseCause::UserClosed,
            )
            .unwrap()
        );
        assert!(ledger.mark_transport_enqueued(10));

        // Duplicate open while awaiting Confirmed(501) must not reopen session 501.
        ledger.apply(&virtual_open(
            2,
            501,
            "Shop",
            vec![NetworkItemStack::empty(); 9],
        ));
        assert!(ledger.window_kind().is_none());
        assert!(ledger.pending_batch().unwrap().is_none());

        // A different session may still open while 501's close is in flight, and a stale
        // duplicate open for 501 must not clobber it.
        ledger.apply(&virtual_open(
            2,
            502,
            "Upgrades",
            vec![NetworkItemStack::empty(); 9],
        ));
        assert_eq!(ledger.window_kind(), Some(WindowKind::VirtualContainer));
        assert_eq!(ledger.virtual_container_title(), Some("Upgrades"));
        ledger.apply(&virtual_open(
            2,
            501,
            "Shop",
            vec![NetworkItemStack::empty(); 9],
        ));
        assert_eq!(ledger.virtual_container_title(), Some("Upgrades"));

        // Confirmed(501) settles the old close and leaves 502 open.
        ledger.apply(&InventoryEvent::VirtualClose(VirtualContainerCloseEvent {
            session_id: 501,
            kind: VirtualContainerCloseKind::Confirmed,
            cause: VirtualContainerCloseCause::Unknown,
        }));
        assert_eq!(ledger.window_kind(), Some(WindowKind::VirtualContainer));
        assert_eq!(ledger.virtual_container_title(), Some("Upgrades"));

        // Once 501's close is confirmed, a later open reusing 501 is admitted normally.
        ledger.apply(&virtual_open(
            2,
            501,
            "Reopened",
            vec![NetworkItemStack::empty(); 9],
        ));
        assert_eq!(ledger.virtual_container_title(), Some("Reopened"));
    }

    #[test]
    fn unsent_virtual_close_and_queued_reply_survive_replacement_and_duplicate_open() {
        let mut ledger = ledger_with_slot_zero();
        // Server-requested close reply in pending_virtual_closes blocks duplicate reopen.
        ledger.apply(&virtual_open(
            2,
            601,
            "Shop",
            vec![NetworkItemStack::empty(); 9],
        ));
        ledger.apply(&InventoryEvent::VirtualClose(VirtualContainerCloseEvent {
            session_id: 601,
            kind: VirtualContainerCloseKind::Request,
            cause: VirtualContainerCloseCause::ServerRequested,
        }));
        ledger.apply(&virtual_open(
            2,
            601,
            "Shop",
            vec![NetworkItemStack::empty(); 9],
        ));
        assert!(ledger.window_kind().is_none());
        assert_eq!(
            ledger.pending_batch().unwrap().unwrap().0,
            protocol::virtual_container_close_packet(
                601,
                VirtualContainerCloseKind::Closed,
                VirtualContainerCloseCause::ServerRequested,
            )
            .unwrap()
        );
        assert!(ledger.mark_transport_enqueued(10));

        // User close followed immediately by another session before transport admission retains
        // the old session's Closed reply and rejects stale duplicate opens for it.
        ledger.apply(&virtual_open(
            2,
            602,
            "Main",
            vec![NetworkItemStack::empty(); 9],
        ));
        ledger.request_storage_close();
        ledger.apply(&virtual_open(
            2,
            603,
            "Next",
            vec![NetworkItemStack::empty(); 9],
        ));
        assert_eq!(ledger.window_kind(), Some(WindowKind::VirtualContainer));
        assert_eq!(ledger.virtual_container_title(), Some("Next"));
        ledger.apply(&virtual_open(
            2,
            602,
            "Main",
            vec![NetworkItemStack::empty(); 9],
        ));
        assert_eq!(ledger.virtual_container_title(), Some("Next"));
        assert_eq!(
            ledger.pending_batch().unwrap().unwrap().0,
            protocol::virtual_container_close_packet(
                602,
                VirtualContainerCloseKind::Closed,
                VirtualContainerCloseCause::UserClosed,
            )
            .unwrap()
        );
        assert!(ledger.mark_transport_enqueued(20));
        assert!(ledger.pending_batch().unwrap().is_none());
        assert_eq!(ledger.virtual_container_title(), Some("Next"));
    }
}
