use anyhow::{Context, Result, bail, ensure};
use client_session::{NetworkHandle, PacketSendError};
use developer_control::protocol::{ClickButton, InventoryClick, InventoryContainer};
use inventory::{
    InventorySession,
    inventory_ledger::{CellGesture, InventoryTarget},
};
use protocol::{NetworkItemStack, PlayerGameMode};
use serde_json::{Value, json};
use std::time::Instant;

pub struct Items {
    pub session: InventorySession,
    pub mode: PlayerGameMode,
    start: Instant,
}

impl Items {
    pub fn new(session: InventorySession, mode: PlayerGameMode) -> Self {
        Self {
            session,
            mode,
            start: Instant::now(),
        }
    }

    pub fn select(&mut self, slot: u8, net: &NetworkHandle<usize>) -> Result<()> {
        ensure!(
            (1..=protocol::HOTBAR_SLOT_COUNT).contains(&slot),
            "invalid hotbar slot"
        );
        self.session
            .queue_local_hotbar_selection(slot - 1, Some(self.mode));
        self.flush(net)
    }

    pub fn flush(&mut self, net: &NetworkHandle<usize>) -> Result<()> {
        self.session
            .flush_inventory_send(self.start.elapsed().as_millis() as u64, |packet| {
                net.send_inventory_packet(packet)
            })
            .map_err(|e| anyhow::anyhow!("{e:?}"))?;
        if let Some((slot, packet)) = self
            .session
            .pending_hotbar_packet(Some(self.mode))
            .map_err(|e| anyhow::anyhow!("{e:?}"))?
        {
            match net.send_hotbar_packet(packet) {
                Ok(()) => {
                    self.session.clear_pending_hotbar_selection(slot);
                }
                Err(PacketSendError::Full(_)) => {}
                Err(e) => bail!(e),
            }
        }
        Ok(())
    }

    pub fn open(&mut self) -> Result<()> {
        let id = self.session.local_runtime_id().context("missing player")?;
        ensure!(
            self.session.ledger_mut().request_personal_open(id),
            "cannot open inventory"
        );
        Ok(())
    }

    pub fn click(&mut self, click: InventoryClick) -> Result<i32> {
        let ledger = self.session.ledger_mut();
        ensure!(ledger.screen_accepts_gestures(), "inventory is not ready");
        ensure!(!click.shift, "shift click unsupported");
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
            _ => bail!("unsupported inventory cell"),
        };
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
            .map_err(|e| anyhow::anyhow!("{e:?}"))
    }

    pub fn is_open(&self) -> bool {
        let ledger = self.session.ledger();
        ledger.personal_inventory_desired_open() || ledger.window_kind().is_some()
    }

    pub fn snapshot(&self) -> Value {
        let ledger = self.session.ledger();
        let item = |stack: Option<&NetworkItemStack>| {
            stack.filter(|s| s.count > 0).map(|s| {
                let identifier = ledger
                    .negotiated_item_entry(s.network_id)
                    .map(|e| e.identifier.as_ref());
                json!({"identifier":identifier,"count":s.count})
            })
        };
        json!({
            "open":self.is_open(),
            "selected_hotbar_slot":self.session.selected_hotbar_slot(Some(self.mode)),
            "ready":ledger.screen_accepts_gestures(),
            "cursor":item(ledger.cursor_stack()),
            "pending_requests":ledger.pending_request_count(),
            "inventory":(0..protocol::PLAYER_INVENTORY_SLOTS).map(|i| item(ledger.displayed_stack(i))).collect::<Vec<_>>(),
            "armor":(0..protocol::ARMOR_SLOTS).map(|i| item(ledger.target_stack(InventoryTarget::Armor(i)))).collect::<Vec<_>>(),
            "offhand":item(ledger.target_stack(InventoryTarget::Offhand)),
        })
    }
}
