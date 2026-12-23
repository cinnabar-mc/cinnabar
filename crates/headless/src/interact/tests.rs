//! Presses reach the server through the shared owners, in their packet order.

use super::*;
use crate::terrain::{
    Terrain, registries,
    tests::{fixture_with, load_air_column},
};
use client_session::CapturedPackets;
use developer_control::protocol::{InputCommand, Look};
use protocol::{
    ActorEvent, ActorKind, ActorSpawnEvent, ActorUseAction, BlockUpdateEvent, Packet,
    PhysicsSendIdentity, PlayerGameMode, WorldEvent,
    test_support::{
        packets::{predicted_block_breaks, swing},
        transactions::{ItemUseAction, observe_transaction},
    },
};
use simulation_clock::PhysicsTick;

const COW: u64 = 7;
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
        let mut rig = Self {
            terrain: fixture_with(items)?,
            physics: registries()?,
            net,
            sent,
        };
        for x in -1..=1 {
            for z in -1..=1 {
                load_air_column(&mut rig.terrain, x, z)?;
                rig.place_stone([x, -1, z])?;
            }
        }
        rig.step(3)?;
        Ok(rig)
    }

    pub fn stone(&self) -> Result<u32> {
        self.physics
            .block_default_runtime_id(self.terrain.authority.network_id_mode(), "minecraft:stone")
            .ok_or_else(|| anyhow::anyhow!("no stone in the pinned registry"))
    }

    fn place_stone(&mut self, position: [i32; 3]) -> Result<()> {
        let update = BlockUpdateEvent {
            dimension: 0,
            position,
            layer: 0,
            network_id: self.stone()?,
        };
        self.receive(WorldEvent::BlockUpdates(vec![update]))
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
        let motion = &mut self.terrain.motion;
        motion.controls.apply(
            &InputCommand {
                press: vec![control.into()],
                ..Default::default()
            },
            motion.rotation,
        )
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

/// An actor press swings and attacks once, ahead of the tick's input; a held button does not.
#[test]
fn an_attack_press_hits_the_actor_in_view_once() -> Result<()> {
    let mut rig = Rig::new(holding(1))?;
    rig.receive(WorldEvent::Actor(ActorEvent::Spawn(ActorSpawnEvent {
        dimension: 0,
        unique_id: COW as i64,
        runtime_id: COW,
        kind: ActorKind::Entity {
            identifier: "minecraft:cow".into(),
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
    })))?;
    rig.face(20., 0.)?;
    assert_eq!(rig.target().unwrap()["runtime_id"], COW);
    rig.press("key.attack")?;
    let packets = rig.step(1)?;
    let attack = packets.iter().position(|packet| {
        observe_transaction(packet).is_some_and(|transaction| {
            transaction.actor_use().is_some_and(|used| {
                used.runtime_id == COW && used.action == Some(ActorUseAction::Attack)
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

/// A use whose outcome is not modeled is reported and never sent as a wrong prediction.
#[test]
fn an_unmodeled_use_is_counted_and_not_sent() -> Result<()> {
    let mut rig = Rig::new(holding(1))?;
    rig.terrain.replace_items(protocol::ItemRegistryEvent {
        entries: [protocol::ItemRegistryEntry {
            identifier: "minecraft:water_bucket".into(),
            network_id: 1,
            component_based: false,
            version: protocol::ItemRegistryVersion::Legacy,
            components: None,
            component_digest: [0; 32],
            negotiated_max_stack_size: None,
            canonical_empty_component_data: true,
            item_tags: [].into(),
        }]
        .into(),
    });
    rig.place_stone([0, 1, 2])?;
    rig.face(0., 0.)?;
    rig.press("key.use")?;
    let packets = rig.step(2)?;
    assert!(packets.iter().all(|p| observe_transaction(p).is_none()));
    let unsupported = &rig.terrain.interactions.unsupported;
    assert_eq!(unsupported.get("use:minecraft:water_bucket"), Some(&1));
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
