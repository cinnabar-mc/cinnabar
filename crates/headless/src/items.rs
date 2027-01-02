use crate::controls::Throw;
use anyhow::{Context, Result, bail, ensure};
use client_session::{NetworkHandle, PacketSendError};
use client_world::ui_read::InventoryUi;
use developer_control::protocol::{ClickButton, InventoryClick, InventoryContainer};
use inventory::inventory_ledger::{CellGesture, InventoryTarget};
use player_state::PlayerState;
use protocol::{NetworkItemStack, WindowKind};
use serde_json::{Value, json};

/// The player's inventory and server-written facts for one session.
pub struct Items {
    pub player: PlayerState,
    /// Current and maximum health in half hearts, once the server has sent it.
    pub health: Option<[f32; 2]>,
}

/// Names an inventory error for the controller.
fn refused(error: impl std::fmt::Debug) -> anyhow::Error {
    anyhow::anyhow!("{error:?}")
}

impl Items {
    pub fn new(player: PlayerState) -> Self {
        Self {
            player,
            health: None,
        }
    }

    pub fn select(&mut self, slot: u8, net: &NetworkHandle<usize>) -> Result<()> {
        ensure!(
            (1..=protocol::HOTBAR_SLOT_COUNT).contains(&slot),
            "invalid hotbar slot"
        );
        let target = slot - 1;
        if self.player.selected_hotbar_slot() == Some(target) {
            return Ok(());
        }
        let mode = self.player.facts.player_game_mode();
        let session = &mut self.player.inventory;
        let packet = session.hotbar_packet(target).map_err(refused)?;
        let ready = packet.is_some();
        if let Some(packet) = packet {
            net.send_hotbar_packet(packet)?;
        }
        session.queue_local_hotbar_selection(target, mode);
        if ready {
            session.clear_pending_hotbar_selection(target);
        }
        Ok(())
    }

    /// Sends what inventory owes the server; `now_millis` is session time for its timeouts.
    pub fn flush(&mut self, net: &NetworkHandle<usize>, now_millis: u64) -> Result<()> {
        let mode = self.player.facts.player_game_mode();
        let session = &mut self.player.inventory;
        match session.flush_inventory_send(now_millis, |packet| net.send_inventory_packet(packet)) {
            Ok(_) => {}
            Err(PacketSendError::Full(_)) => return Ok(()),
            Err(error) => bail!(error),
        }
        if let Some((slot, packet)) = session
            .changed_held_equipment_packet(mode)
            .map_err(refused)?
        {
            match net.send_hotbar_packet(packet) {
                Ok(()) => {
                    session.clear_pending_hotbar_selection(slot);
                }
                Err(PacketSendError::Full(_)) => return Ok(()),
                Err(e) => bail!(e),
            }
        }
        if let Some(packet) = session
            .changed_offhand_equipment_packet()
            .map_err(refused)?
        {
            match net.send_hotbar_packet(packet) {
                Ok(()) => session.acknowledge_offhand_equipment(),
                Err(PacketSendError::Full(_)) => {}
                Err(e) => bail!(e),
            }
        }
        Ok(())
    }

    pub fn open(&mut self) -> Result<()> {
        let id = self
            .player
            .inventory
            .local_runtime_id()
            .context("missing player")?;
        ensure!(
            self.player.inventory_commands().request_personal_open(id),
            "cannot open inventory"
        );
        Ok(())
    }

    /// Closes the open window, or the personal inventory without one.
    pub fn close(&mut self) {
        let ledger = self.player.inventory_commands();
        if ledger.window_kind().is_some() {
            ledger.request_storage_close();
        } else {
            ledger.request_personal_close();
        }
    }

    /// Applies a controller click using current actor facts for a mount window.
    pub fn click(&mut self, click: InventoryClick, world: Option<InventoryUi<'_>>) -> Result<i32> {
        let ledger = self.player.inventory_commands();
        ensure!(ledger.screen_accepts_gestures(), "inventory is not ready");
        let target = match click.container {
            InventoryContainer::Inventory
                if click.slot < u16::from(protocol::PLAYER_INVENTORY_SLOTS) =>
            {
                InventoryTarget::Player(click.slot as u8)
            }
            InventoryContainer::Armor if click.slot < u16::from(protocol::ARMOR_SLOTS) => {
                InventoryTarget::Armor(click.slot as u8)
            }
            InventoryContainer::Offhand if click.slot == 0 => InventoryTarget::Offhand,
            InventoryContainer::Container => InventoryTarget::Storage(click.slot),
            InventoryContainer::CraftingInput => InventoryTarget::Craft(
                ledger
                    .crafting_grid()
                    .slots()
                    .nth(usize::from(click.slot))
                    .context("no such crafting cell")?,
            ),
            InventoryContainer::CraftingOutput if click.slot == 0 => {
                let session = &mut self.player.inventory;
                let crafted = if click.shift {
                    session.begin_crafting_all()
                } else {
                    session.begin_crafting()
                };
                return crafted.map_err(refused);
            }
            _ => bail!("no such inventory cell"),
        };
        if click.shift {
            if let (Some(WindowKind::Horse(rules)), Some(actor_id), Some(world)) =
                (ledger.window_kind(), ledger.window_actor(), world)
            {
                let mount = world.actor_mount_equipment(actor_id);
                let chest = world
                    .container_actor(actor_id)
                    .map(|actor| actor.mount_chest_slots(rules.slots()));
                return ledger
                    .begin_quick_move_with_mount(target, mount, chest)
                    .map_err(refused);
            }
            return ledger.begin_quick_move(target).map_err(refused);
        }
        let gesture = match click.button {
            ClickButton::Left => CellGesture::Click,
            ClickButton::Right if ledger.cursor_stack().is_some() => CellGesture::PlaceCount(1),
            ClickButton::Right => CellGesture::TakeCount(
                ledger
                    .target_stack(target)
                    .context("empty cell")?
                    .count
                    .div_ceil(2),
            ),
        };
        ledger
            .begin_target_gesture(target, gesture)
            .map_err(refused)
    }

    /// Throws from the selected slot as the in-world drop key does; false when it does nothing.
    pub fn throw(&mut self, amount: Throw) -> bool {
        let Some(slot) = self.player.selected_hotbar_slot() else {
            return false;
        };
        let amount = match amount {
            Throw::One => Some(1),
            Throw::Stack => None,
        };
        !self.is_open()
            && self
                .player
                .inventory_commands()
                .begin_world_drop(slot, amount)
                .is_ok()
    }

    /// Whether the player sees the inventory or a container.
    pub fn is_open(&self) -> bool {
        let ledger = self.player.inventory.ledger();
        ledger.personal_inventory_desired_open()
            || ledger.window_kind().is_some() && !ledger.window_closing()
    }

    fn report(&self, stack: Option<&NetworkItemStack>) -> Option<Value> {
        stack
            .filter(|s| s.count > 0)
            .map(|s| json!({"identifier":self.identifier(s),"count":s.count}))
    }

    fn identifier(&self, stack: &NetworkItemStack) -> Option<&str> {
        self.player
            .inventory
            .ledger()
            .negotiated_item_entry(stack.network_id)
            .map(|entry| entry.identifier.as_ref())
    }

    /// The selected hotbar stack as the player sees it.
    pub fn held(&self) -> Option<Value> {
        self.report(self.player.selected_stack())
    }

    /// The selected stack's identity, named as in the graphical client's `player_motion`. Its use
    /// profile needs compiled item assets, which this client does not load.
    pub fn selected(&self) -> Option<Value> {
        self.player
            .selected_stack()
            .filter(|stack| stack.count > 0)
            .map(|stack| json!({"network_id": stack.network_id, "identifier": self.identifier(stack)}))
    }

    /// How many items in the player's own slots have an identifier containing `matches`.
    pub fn count(&self, matches: &str) -> u32 {
        let ledger = self.player.inventory.ledger();
        let inventory = (0..protocol::PLAYER_INVENTORY_SLOTS).map(InventoryTarget::Player);
        let armor = (0..protocol::ARMOR_SLOTS).map(InventoryTarget::Armor);
        inventory
            .chain(armor)
            .chain([InventoryTarget::Offhand])
            .filter_map(|target| ledger.target_stack(target))
            .filter(|stack| {
                self.identifier(stack)
                    .is_some_and(|name| name.contains(matches))
            })
            .map(|stack| u32::from(stack.count))
            .sum()
    }

    pub fn snapshot(&self) -> Value {
        let ledger = self.player.inventory.ledger();
        let window = ledger.window_kind().filter(|_| self.is_open());
        let screen = match window {
            Some(WindowKind::Workbench) => Some("crafting_table"),
            Some(WindowKind::Storage) => Some("container"),
            Some(_) => Some("window"),
            None => self.is_open().then_some("inventory"),
        };
        let cell = |target| self.report(ledger.target_stack(target));
        let grid = ledger.crafting_grid();
        json!({
            "open":self.is_open(),
            "screen":screen,
            "window":window.map(|kind| format!("{kind:?}")),
            "selected_hotbar_slot":self.player.selected_hotbar_slot(),
            "ready":ledger.screen_accepts_gestures(),
            "cursor":self.report(ledger.cursor_stack()),
            "pending_requests":ledger.pending_request_count(),
            "inventory":(0..protocol::PLAYER_INVENTORY_SLOTS).map(|i| cell(InventoryTarget::Player(i))).collect::<Vec<_>>(),
            "armor":(0..protocol::ARMOR_SLOTS).map(|i| cell(InventoryTarget::Armor(i))).collect::<Vec<_>>(),
            "offhand":cell(InventoryTarget::Offhand),
            "crafting":{
                "width":grid.width(),
                "input":grid.slots().map(|slot| cell(InventoryTarget::Craft(slot))).collect::<Vec<_>>(),
            },
            "container":ledger.storage_slot_count().map(|cells| {
                (0..cells)
                    .map(|slot| u16::try_from(slot).ok().and_then(|slot| cell(InventoryTarget::Storage(slot))))
                    .collect::<Vec<_>>()
            }),
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use client_session::CapturedPackets;
    use protocol::{
        ContainerIdentity, ContainerOpenEvent, InventoryAuthority, InventoryContentEvent,
        InventoryEvent, PlayerGameMode,
    };

    const CHEST_WINDOW: i32 = 5;
    const CHEST_CELLS: usize = 27;

    /// A Survival player whose hotbar slot 0 holds `count` of item 1 and whose cells are known.
    pub(crate) fn holding(count: u16) -> Items {
        let mut player = PlayerState::new(1);
        player
            .inventory
            .publish_local_runtime_id(1, 1)
            .expect("fresh identity");
        player
            .facts
            .publish_player_game_mode(PlayerGameMode::Survival);
        assert!(player.inventory.publish_bootstrap_inventory(
            None,
            InventoryEvent::Authority(InventoryAuthority::Server)
        ));
        player.inventory.set_local_selected_slot(0);
        let mut slots =
            vec![NetworkItemStack::empty(); usize::from(protocol::PLAYER_INVENTORY_SLOTS)];
        slots[0] = NetworkItemStack {
            network_id: 1,
            stack_network_id: 41,
            count,
            ..NetworkItemStack::empty()
        };
        let ledger = player.inventory.ledger_mut();
        ledger.apply(&content(protocol::PLAYER_INVENTORY_WINDOW_ID, slots));
        Items::new(player)
    }

    fn content(window: i32, slots: Vec<NetworkItemStack>) -> InventoryEvent {
        InventoryEvent::Content(InventoryContentEvent {
            container: ContainerIdentity::window(window),
            slots: slots.into(),
            storage_item: NetworkItemStack::empty(),
        })
    }

    fn open_chest(items: &mut Items) {
        let ledger = items.player.inventory.ledger_mut();
        ledger.apply(&InventoryEvent::Open(ContainerOpenEvent {
            container: ContainerIdentity::window(CHEST_WINDOW),
            window_type: protocol::WINDOW_TYPE_CONTAINER,
            position: [1, 2, 3],
            runtime_entity_id: -1,
        }));
        ledger.apply(&content(
            CHEST_WINDOW,
            vec![NetworkItemStack::empty(); CHEST_CELLS],
        ));
    }

    fn sent(packets: &mut CapturedPackets, kind: &str) -> usize {
        packets
            .drain()
            .iter()
            .filter(|packet| format!("{:?}", packet.kind()) == kind)
            .count()
    }

    #[test]
    fn a_rejected_hotbar_command_does_not_leave_a_prediction() -> Result<()> {
        let (net, _receiver) = NetworkHandle::with_command_capacity(1);
        let mut items = holding(1);
        items.select(2, &net)?;
        let err = items.select(3, &net).unwrap_err();
        assert!(
            err.downcast_ref::<PacketSendError>()
                .is_some_and(|error| !error.is_closed())
        );
        assert_eq!(items.snapshot()["selected_hotbar_slot"], 1);
        assert!(items.player.inventory.pending_hotbar_selection().is_none());
        Ok(())
    }

    #[test]
    fn open_survives_a_full_queue_until_transport_accepts_it() -> Result<()> {
        let (full, _receiver) = NetworkHandle::with_command_capacity(1);
        let mut items = holding(1);
        items.select(2, &full)?;
        items.open()?;
        items.flush(&full, 0)?;
        assert!(!items.player.inventory.ledger().screen_accepts_gestures());
        let (empty, _receiver) = NetworkHandle::with_command_capacity(4);
        items.flush(&empty, 0)?;
        assert!(items.player.inventory.ledger().screen_accepts_gestures());
        Ok(())
    }

    /// Shift-click moves the stack into the open container through one stack request.
    #[test]
    fn a_shift_click_quick_moves_into_the_open_container() -> Result<()> {
        let (net, mut packets) = NetworkHandle::stub_capturing_packets();
        let mut items = holding(3);
        items.flush(&net, 0)?;
        packets.drain();
        open_chest(&mut items);
        let before = items.snapshot();
        assert_eq!(before["screen"], "container");
        assert_eq!(
            before["container"].as_array().map(Vec::len),
            Some(CHEST_CELLS)
        );
        items.click(
            InventoryClick {
                container: InventoryContainer::Inventory,
                slot: 0,
                button: ClickButton::Left,
                shift: true,
            },
            None,
        )?;
        items.flush(&net, 0)?;
        assert_eq!(sent(&mut packets, "ItemStackRequestPacket"), 1);
        let after = items.snapshot();
        assert_eq!(after["inventory"][0], Value::Null);
        assert_eq!(after["container"][0]["count"], 3);
        assert_eq!(after["pending_requests"], 1);
        // The closed chest is off screen while the server still owes the move's answer.
        items.close();
        assert_eq!(items.snapshot()["pending_requests"], 1);
        assert!(!items.is_open());
        Ok(())
    }

    #[test]
    fn clicks_outside_the_open_screen_are_refused() {
        let mut items = holding(1);
        let click = |container, slot| InventoryClick {
            container,
            slot,
            button: ClickButton::Left,
            shift: false,
        };
        assert!(
            items
                .click(click(InventoryContainer::Inventory, 0), None)
                .is_err()
        );
        open_chest(&mut items);
        for (container, slot) in [
            (InventoryContainer::Inventory, 36),
            (InventoryContainer::Offhand, 1),
            (InventoryContainer::Container, CHEST_CELLS as u16),
            (InventoryContainer::CraftingInput, 4),
            (InventoryContainer::CraftingOutput, 1),
        ] {
            assert!(
                items.click(click(container, slot), None).is_err(),
                "{container:?}"
            );
        }
        assert_eq!(items.snapshot()["pending_requests"], 0);
    }

    #[test]
    fn a_drop_takes_one_item_unless_the_whole_stack_is_asked_for() {
        for (throw, left) in [(Throw::One, 2), (Throw::Stack, 0)] {
            let mut items = holding(3);
            assert!(items.throw(throw));
            let held = items
                .held()
                .map_or(Value::from(0), |held| held["count"].clone());
            assert_eq!(held, left, "{throw:?}");
        }
        let mut open = holding(3);
        open_chest(&mut open);
        assert!(!open.throw(Throw::One), "a screen owns the drop key");
    }
}
