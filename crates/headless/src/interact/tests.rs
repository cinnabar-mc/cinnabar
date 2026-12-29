//! Presses reach the server through the shared owners, in their packet order.

use super::*;
use crate::terrain::{
    Terrain,
    tests::{fixture_with, load_air_column, registries},
};
use client_session::CapturedPackets;
use developer_control::protocol::{InputCommand, Look};
use protocol::{
    ActorEvent, ActorKind, ActorSpawnEvent, ActorUseAction, BlockUpdateEvent, Packet,
    PhysicsSendIdentity, PlayerGameMode, WorldEvent,
    test_support::{
        packets::{entity_hover, predicted_block_breaks, swing},
        transactions::{ItemUseAction, TransactionBody, observe_transaction},
    },
};
use simulation_clock::PhysicsTick;

mod uses;

/// The actor [`Rig::spawn`] adds.
const TARGET: u64 = 7;
const LOCAL_PLAYER: u64 = 1;

/// A player standing on stone in otherwise empty terrain, over a network the test reads.
pub(crate) struct Rig {
    pub terrain: Terrain,
    pub physics: PhysicsCollisionRegistries,
    pub net: NetworkHandle<usize>,
    pub sent: CapturedPackets,
}

impl Rig {
    pub fn new(items: Items) -> Result<Self> {
        let (net, sent) = NetworkHandle::stub_capturing_packets();
        let session = items.player.inventory.session_id();
        let mut rig = Self {
            terrain: fixture_with(items)?,
            physics: registries()?,
            net: net.for_session(session),
            sent,
        };
        for x in -1..=1 {
            for z in -1..=1 {
                load_air_column(&mut rig.terrain, x, z)?;
                rig.place_stone([x, -1, z])?;
            }
        }
        // The first step after an anchor discards its elapsed time and sends no input.
        rig.terrain.step(&rig.physics, &rig.net)?;
        rig.step(3)?;
        Ok(rig)
    }

    pub fn stone(&self) -> Result<u32> {
        self.physics
            .block_default_runtime_id(self.terrain.authority.network_id_mode(), "minecraft:stone")
            .ok_or_else(|| anyhow::anyhow!("no stone in the pinned registry"))
    }

    fn place_stone(&mut self, position: [i32; 3]) -> Result<()> {
        self.place("minecraft:stone", position)
    }

    /// Has the server set a cell of the current dimension to `name`'s default state.
    fn place(&mut self, name: &str, position: [i32; 3]) -> Result<()> {
        let world = &self.terrain.authority;
        let block = self
            .physics
            .block_default_runtime_id(world.network_id_mode(), name);
        let update = BlockUpdateEvent {
            dimension: world.current_dimension(),
            position,
            layer: 0,
            network_id: block.ok_or_else(|| anyhow::anyhow!("no {name} in the registry"))?,
        };
        self.receive(WorldEvent::BlockUpdates(vec![update]))
    }

    /// Adds a still `identifier` two blocks south of the player.
    fn spawn(&mut self, identifier: &str) -> Result<()> {
        self.receive(WorldEvent::Actor(ActorEvent::Spawn(ActorSpawnEvent {
            dimension: 0,
            unique_id: TARGET as i64,
            runtime_id: TARGET,
            kind: ActorKind::Entity {
                identifier: identifier.into(),
            },
            position: [0.5, 0., 2.5],
            velocity: [0.; 3],
            pitch: 0.,
            yaw: 0.,
            head_yaw: 0.,
            body_yaw: 0.,
            held_item: Default::default(),
            metadata: [].into(),
            attributes: [].into(),
            properties: [].into(),
            links: [].into(),
        })))
    }

    fn receive(&mut self, event: WorldEvent) -> Result<()> {
        self.terrain.motion.sequence += 1;
        self.terrain.apply(event, &self.physics)
    }

    /// Runs `ticks`, acknowledging each input, and returns everything sent.
    pub fn step(&mut self, ticks: u32) -> Result<Vec<Packet>> {
        for _ in 0..ticks {
            self.terrain.step(&self.physics, &self.net)?;
            let ticker = &mut self.terrain.motion.ticker;
            let identity = PhysicsSendIdentity {
                session_generation: ticker.interaction_authority_identity().0,
                tick: PhysicsTick::new(ticker.completed_tick()),
                admission_id: 0,
                reanchor_epoch: ticker.reanchor_epoch(),
            };
            let acknowledged = (0..256).any(|admission_id| {
                ticker.acknowledge_physics_send(PhysicsSendIdentity {
                    admission_id,
                    ..identity
                })
            });
            assert!(acknowledged, "one input per tick");
        }
        Ok(self.sent.drain())
    }

    fn press(&mut self, control: &str) -> Result<()> {
        self.input(InputCommand {
            press: vec![control.into()],
            ..Default::default()
        })
    }

    fn input(&mut self, input: InputCommand) -> Result<()> {
        let motion = &mut self.terrain.motion;
        motion.controls.apply(&input, motion.rotation)
    }

    /// Turns the view and lets one tick publish it.
    fn face(&mut self, pitch: f32, yaw: f32) -> Result<()> {
        self.terrain.motion.rotation = [pitch, yaw];
        self.step(1).map(drop)
    }

    fn set_mode(&mut self, mode: PlayerGameMode) {
        self.terrain
            .items
            .player
            .facts
            .publish_player_game_mode(mode);
    }

    fn target(&self) -> Option<serde_json::Value> {
        let view = self.terrain.view(&self.physics);
        self.terrain.interactions.target(&view).report(&view)
    }
}

fn is_input(packet: &Packet) -> bool {
    format!("{:?}", packet.kind()) == "PlayerAuthInputPacket"
}

fn holding(count: u16) -> Items {
    crate::items::tests::holding(count)
}

/// Names every packet of a step in send order.
fn order(sent: &[Packet]) -> Vec<String> {
    let name = |packet: &Packet| match observe_transaction(packet).map(|sent| sent.body) {
        Some(TransactionBody::ItemUseOnActor(_)) => "interact".to_owned(),
        Some(TransactionBody::ItemUse(_)) => "use".to_owned(),
        _ if swing(packet).is_some() => "swing".to_owned(),
        _ if entity_hover(packet).is_some() => "hover".to_owned(),
        _ if is_input(packet) => "input".to_owned(),
        _ => format!("{:?}", packet.kind()),
    };
    sent.iter().map(name).collect()
}

/// An actor press swings and attacks once, ahead of the tick's input; a held button does not.
#[test]
fn an_attack_press_hits_the_actor_in_view_once() -> Result<()> {
    let mut rig = Rig::new(holding(1))?;
    rig.spawn("minecraft:cow")?;
    rig.face(20., 0.)?;
    assert_eq!(rig.target().unwrap()["runtime_id"], TARGET);
    rig.press("key.attack")?;
    let packets = rig.step(1)?;
    let attack = packets.iter().position(|packet| {
        observe_transaction(packet).is_some_and(|transaction| {
            transaction.actor_use().is_some_and(|used| {
                used.runtime_id == TARGET && used.action == Some(ActorUseAction::Attack)
            })
        })
    });
    let input = packets.iter().position(is_input);
    assert!(attack.is_some() && attack < input, "{packets:?}");
    assert!(
        packets
            .iter()
            .filter_map(swing)
            .any(|(actor, _)| actor == LOCAL_PLAYER)
    );
    let later = rig.step(3)?;
    assert!(later.iter().all(|p| observe_transaction(p).is_none()));
    Ok(())
}

/// The open inventory owns a click even when the inventory key closes it before the next tick.
#[test]
fn a_click_in_the_inventory_does_not_reach_the_actor_behind_it() -> Result<()> {
    let mut rig = Rig::new(holding(1))?;
    rig.spawn("minecraft:cow")?;
    rig.face(20., 0.)?;
    rig.press("key.inventory")?;
    rig.step(1)?;
    assert_eq!(rig.terrain.screen(), "Container");
    rig.press("key.attack")?;
    rig.press("key.inventory")?;
    let packets = rig.step(3)?;
    assert_eq!(rig.terrain.screen(), "Gameplay");
    assert!(packets.iter().all(|p| observe_transaction(p).is_none()));
    Ok(())
}

/// A break is reported to the server and removed locally without waiting for its update.
#[test]
fn a_creative_attack_breaks_the_block_in_view() -> Result<()> {
    let mut rig = Rig::new(holding(1))?;
    rig.set_mode(PlayerGameMode::Creative);
    rig.place_stone([0, 1, 2])?;
    rig.face(0., 0.)?;
    assert_eq!(
        rig.target().unwrap()["position"],
        serde_json::json!([0, 1, 2])
    );
    rig.press("MouseLeft")?;
    let broken: Vec<_> = rig
        .step(2)?
        .iter()
        .flat_map(predicted_block_breaks)
        .collect();
    assert_eq!(broken, [[0, 1, 2]]);
    assert!(rig.target().is_none());
    Ok(())
}

/// A turn in the press's own tick must not move the break off the block the press hit.
#[test]
fn an_attack_press_breaks_the_block_seen_before_a_same_tick_turn() -> Result<()> {
    let mut rig = Rig::new(holding(1))?;
    rig.set_mode(PlayerGameMode::Creative);
    let (south, east) = ([0, 1, 2], [2, 1, 0]);
    rig.place_stone(south)?;
    rig.place_stone(east)?;
    rig.face(0., 0.)?;
    let motion = &mut rig.terrain.motion;
    motion.controls.apply(
        &InputCommand {
            press: vec!["key.attack".into()],
            look: Some(Look {
                yaw: -90.,
                pitch: 0.,
                relative: false,
                frames: 0,
            }),
            ..Default::default()
        },
        motion.rotation,
    )?;
    let broken: Vec<_> = rig
        .step(2)?
        .iter()
        .flat_map(predicted_block_breaks)
        .collect();
    assert_eq!(broken, [south]);
    assert_eq!(rig.target().unwrap()["position"], serde_json::json!(east));
    Ok(())
}

/// A placement sends one predicted click, spends an item and shows the block at once.
#[test]
fn a_use_press_places_the_held_block() -> Result<()> {
    let mut rig = Rig::new(holding(1))?;
    let stone = rig.stone()?;
    let mut held = protocol::NetworkItemStack::empty();
    held.network_id = 1;
    held.stack_network_id = 41;
    held.count = 3;
    held.block_runtime_id = i32::try_from(stone)?;
    rig.terrain
        .items
        .player
        .inventory
        .ledger_mut()
        .apply(&protocol::InventoryEvent::Slot(
            protocol::InventorySlotEvent {
                identity: protocol::SlotIdentity {
                    container: protocol::ContainerIdentity::window(
                        protocol::PLAYER_INVENTORY_WINDOW_ID,
                    ),
                    slot: 0,
                },
                stack: held,
                storage_item: None,
            },
        ));
    rig.place_stone([0, 1, 2])?;
    rig.face(0., 0.)?;
    rig.press("key.use")?;
    let packets = rig.step(1)?;
    let clicks: Vec<_> = packets
        .iter()
        .filter_map(observe_transaction)
        .filter_map(|transaction| transaction.item_use().cloned())
        .collect();
    assert_eq!(clicks.len(), 1, "{clicks:?}");
    assert_eq!(clicks[0].action, ItemUseAction::ClickBlock);
    assert_eq!((clicks[0].position, clicks[0].face), ([0, 1, 2], 2));
    assert!(clicks[0].predicted_success);
    assert_eq!(rig.terrain.items.held().unwrap()["count"], 2);
    assert_eq!(
        rig.target().unwrap()["position"],
        serde_json::json!([0, 1, 1])
    );
    Ok(())
}

/// A freeze must keep the view it cleared cleared, or the first tick after it acts on a target
/// from before.
#[test]
fn a_frozen_player_aims_at_nothing() -> Result<()> {
    let mut rig = Rig::new(holding(1))?;
    rig.receive(WorldEvent::ChangeDimension(
        protocol::ChangeDimensionEvent {
            dimension: 1,
            position: [0.5, 1.62, 0.5],
            ..Default::default()
        },
    ))?;
    for x in -1..=1 {
        for z in -1..=1 {
            load_air_column(&mut rig.terrain, x, z)?;
        }
    }
    for y in 0..4 {
        rig.place_stone([0, y, 2])?;
    }
    rig.terrain.motion.rotation = [0.; 2];
    for _ in 0..2 {
        rig.terrain.step(&rig.physics, &rig.net)?;
        assert!(rig.terrain.lifecycle.transferring());
        assert!(rig.target().is_none());
        assert!(rig.terrain.interactions.mining_target().is_none());
    }
    // The stone is in view, so only the freeze hides it.
    rig.terrain.interactions.finish(&rig.terrain.motion);
    assert!(rig.target().is_some());
    Ok(())
}

/// Server abilities reach movement: a double jump in Creative starts flight.
#[test]
fn a_double_jump_flies_only_where_the_game_mode_allows_it() -> Result<()> {
    for (mode, flies) in [
        (PlayerGameMode::Survival, false),
        (PlayerGameMode::Creative, true),
    ] {
        let mut rig = Rig::new(holding(1))?;
        rig.set_mode(mode);
        for _ in 0..2 {
            rig.press("key.jump")?;
            rig.step(3)?;
        }
        let flying = rig.terrain.motion.physics.mode() == sim::MovementMode::Flying;
        assert_eq!(flying, flies, "{mode:?}");
    }
    Ok(())
}

/// The drop key throws from the selected slot and swings with it.
#[test]
fn a_drop_press_throws_one_held_item() -> Result<()> {
    let mut rig = Rig::new(holding(3))?;
    rig.press("key.drop")?;
    let packets = rig.step(1)?;
    assert_eq!(rig.terrain.items.held().unwrap()["count"], 2);
    let thrown = packets
        .iter()
        .position(|packet| observe_transaction(packet).is_some());
    let swung = packets.iter().position(|packet| swing(packet).is_some());
    assert!(thrown.is_some() && thrown < swung, "{packets:?}");
    Ok(())
}
