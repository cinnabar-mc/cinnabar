//! Players replayed from a recording, posed exactly where each tick puts them.

use super::*;
use actor_animation::LocalSwingProgress;

/// The player flags a recording keeps; a flag's place here is its bit in
/// [`RecordedPlayerTick::flags`].
const RECORDED_FLAGS: [ActorFlag; 9] = [
    ActorFlag::Sneaking,
    ActorFlag::Sprinting,
    ActorFlag::UsingItem,
    ActorFlag::Invisible,
    ActorFlag::Gliding,
    ActorFlag::Swimming,
    ActorFlag::DamageNearbyMobs,
    ActorFlag::Blocking,
    ActorFlag::Crawling,
];

/// Every bit [`RecordedPlayerTick::flags`] may carry.
pub const RECORDED_FLAG_MASK: u16 = (1 << RECORDED_FLAGS.len()) - 1;

/// What one recorded player shows at the end of a tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RecordedPlayerTick {
    pub position: [f32; 3],
    pub pitch: f32,
    pub yaw: f32,
    pub head_yaw: f32,
    /// Zero hides the player.
    pub scale: f32,
    /// Bits of [`RECORDED_FLAG_MASK`].
    pub flags: u16,
    pub on_ground: bool,
    /// Swing progress at the start and end of the tick; 0 at rest.
    pub swing: [f32; 2],
    /// Places the player without moving it there.
    pub teleported: bool,
}

/// The parts of a held or worn stack that a recording keeps for drawing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedItem {
    pub identifier: std::sync::Arc<str>,
    pub metadata: u32,
    pub enchanted: bool,
    pub dye_rgb: Option<u32>,
    pub trim: Option<render_api::ItemTrim>,
    /// The held block in the stream's block palette; zero for other items.
    pub block_runtime_id: i32,
}

/// Main hand, off hand, helmet, chestplate, leggings and boots.
pub type RecordedEquipment = [Option<RecordedItem>; 6];

impl ActorSnapshot {
    /// The flags a recording keeps for this player.
    #[must_use]
    pub fn recorded_flags(&self) -> u16 {
        RECORDED_FLAGS
            .iter()
            .enumerate()
            .filter(|(_, flag)| match flag {
                ActorFlag::Invisible => self.is_invisible(),
                flag => self.flag(flag.wire_value()),
            })
            .fold(0, |bits, (index, _)| bits | 1 << index)
    }
}

impl ActorStore {
    /// Lets every player wear its own skin when the recording bounds the memory they share, which
    /// the live limit counts again for each player.
    pub(crate) fn share_recorded_skins(&mut self) {
        self.max_player_skin_bytes = usize::MAX;
    }

    /// Publishes new and changed appearances whether or not time passes; true while any remain.
    pub(crate) fn prepare_recorded_appearances(&mut self) -> bool {
        self.prepare_appearances(true) > 0 || self.appearance_preparation_pending()
    }

    /// Sets where the next interpolation tick leaves a recorded player, without easing.
    pub(crate) fn feed_recorded_player(&mut self, runtime_id: u64, tick: &RecordedPlayerTick) {
        let revision = self.latest_sequence;
        let Some(actor) = self.actors.get_mut(&runtime_id) else {
            return;
        };
        let mut words = [0_u64; 2];
        for (index, flag) in RECORDED_FLAGS.iter().enumerate() {
            if tick.flags & 1 << index != 0 {
                let bit = flag.wire_value();
                words[(bit / u64::BITS) as usize] |= 1 << (bit % u64::BITS);
            }
        }
        actor.apply_metadata(
            &[
                (ActorDataKey::Flags, ActorMetadataValue::Flags(words[0])),
                (
                    ActorDataKey::FlagsTwo,
                    ActorMetadataValue::FlagsExtended(words[1]),
                ),
                (ActorDataKey::Scale, ActorMetadataValue::Float(tick.scale)),
            ]
            .map(|(key, value)| protocol::ActorMetadata {
                key: key.wire_value(),
                value,
            }),
            revision,
            &mut self.hitbox_budget,
        );
        let pose = ActorPose {
            y_origin: Default::default(),
            position: tick.position,
            pitch: tick.pitch,
            yaw: tick.yaw,
            head_yaw: tick.head_yaw,
        };
        actor.received_pose = pose;
        // Without a received movement or remaining ticks, a tick lands on the pose exactly.
        actor.status.movement_interpolation = Default::default();
        actor.interpolation_ticks_remaining = 0;
        actor.on_ground = Some(tick.on_ground);
        actor.teleported = tick.teleported;
        if tick.teleported {
            actor.previous_pose = pose;
            actor.set_current_pose(pose);
        }
        self.effect_members.update(actor);
        if tick.teleported {
            self.animation.mark_reset(runtime_id);
        }
        self.animation.sync_local_swing(
            runtime_id,
            LocalSwingProgress {
                bedrock: tick.swing,
                java: tick.swing,
                frame_alpha: None,
            },
        );
    }

    /// Dresses a recorded player; an item the registry does not name draws nothing.
    pub(crate) fn dress_recorded_player(&mut self, runtime_id: u64, equipment: &RecordedEquipment) {
        if let Some(lifetime) = self.lifetime(runtime_id) {
            self.items
                .dress_recorded(lifetime, self.latest_sequence, equipment);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actor_store::tests::spawn;

    const PLAYER: u64 = 7;

    fn store() -> ActorStore {
        let mut store = ActorStore::new(1, 0);
        let ActorEvent::Spawn(mut event) = spawn(PLAYER, -7) else {
            unreachable!()
        };
        event.kind = ActorKind::Player {
            uuid: [7; 16],
            username: "".into(),
        };
        store.apply(1, 1, ActorEvent::Spawn(event));
        store
    }

    fn tick(x: f32) -> RecordedPlayerTick {
        RecordedPlayerTick {
            position: [x, 64.0 - 0.005, 0.0],
            pitch: 10.0,
            yaw: 170.0,
            head_yaw: -170.0,
            scale: 1.0,
            flags: 0,
            on_ground: true,
            swing: [0.0; 2],
            teleported: false,
        }
    }

    #[test]
    fn a_recorded_tick_lands_on_its_pose_and_blends_from_the_one_before() {
        let mut store = store();
        store.feed_recorded_player(
            PLAYER,
            &RecordedPlayerTick {
                teleported: true,
                ..tick(2.0)
            },
        );
        for x in [2.0, 5.0, 9.0] {
            store.feed_recorded_player(PLAYER, &tick(x));
            store.advance_interpolation_frame(1);
            let actor = store.get(PLAYER).unwrap();
            assert_eq!(actor.position, tick(x).position);
            assert_eq!([actor.pitch, actor.yaw], [10.0, 170.0]);
            assert_eq!(actor.head_yaw, -170.0);
        }
        let actor = store.get(PLAYER).unwrap();
        assert_eq!(actor.interpolated_position(0.25).unwrap()[0], 6.0);
    }

    #[test]
    fn recorded_flags_survive_their_round_trip_and_a_zero_scale_hides_the_player() {
        let mut store = store();
        for flags in [0, 1, RECORDED_FLAG_MASK, 1 << 7, 1 << 8] {
            store.feed_recorded_player(
                PLAYER,
                &RecordedPlayerTick {
                    flags,
                    scale: 0.0,
                    ..tick(0.0)
                },
            );
            let actor = store.get(PLAYER).unwrap();
            assert_eq!(actor.recorded_flags(), flags);
            assert_eq!(actor.render_scale(), 0.0);
        }
    }

    #[test]
    fn recorded_equipment_keeps_what_draws_and_drops_unknown_items() {
        let mut store = store();
        let item = |identifier: &str| {
            Some(RecordedItem {
                identifier: identifier.into(),
                metadata: 0,
                enchanted: true,
                dye_rgb: Some(0x12_34_56),
                trim: None,
                block_runtime_id: 0,
            })
        };
        store.dress_recorded_player(
            PLAYER,
            &[
                item("minecraft:diamond_sword"),
                item("custom:unknown"),
                item("minecraft:leather_helmet"),
                None,
                None,
                None,
            ],
        );
        let held = |hand| {
            store
                .equipment_in_hand(PLAYER, hand)
                .and_then(|equipment| equipment.item.identifier.clone())
        };
        assert_eq!(
            held(protocol::ActorHandedness::Right).as_deref(),
            Some("minecraft:diamond_sword")
        );
        assert_eq!(held(protocol::ActorHandedness::Left), None);
        let helmet = &store.armor(PLAYER).unwrap().helmet;
        assert_eq!(helmet.dye_rgb, Some(0x12_34_56));
        assert!(helmet.item.enchanted);
    }
}
