//! The players a recording shows, read from the live world as they are drawn.

use super::WINDOW;
use actor_animation::ActorLifetimeId;
use chunk_pipeline::WorldStream;
use client_presentation::presentation::equipment::{ActorEquipmentInput, WornItem, remote_input};
use client_world::{ActorSnapshot, PlayerProfile, RecordedEquipment, RecordedItem};
use protocol::PlayerSkin;
use render_api::StandardSkin;
use std::{collections::BTreeMap, sync::Arc, time::Duration};

/// The number every clip gives the player who recorded it.
pub(super) const RECORDER: u32 = 0;
/// Distinct players one clip holds, the recorder included.
pub(super) const MAX_PLAYERS: usize = 128;
const MAX_NEARBY: usize = 64;
/// The recorder and the nearest others.
pub(super) const MAX_PLAYERS_PER_SAMPLE: usize = MAX_NEARBY + 1;
const RADIUS_BLOCKS: f32 = 64.0;
/// Faster than a player falls or glides; anything above it is a teleport.
const TELEPORT_BLOCKS_PER_SECOND: f32 = 80.0;

/// What a player wears and holds, shared by every sample that shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Look {
    /// `None` draws the default skin.
    pub(super) skin: Option<StandardSkin>,
    pub(super) equipment: RecordedEquipment,
}

/// Where a player is and what its body is doing at one moment; angles are in degrees.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Motion {
    pub(super) position: [f32; 3],
    pub(super) pitch: f32,
    pub(super) yaw: f32,
    pub(super) head_yaw: f32,
    pub(super) scale: f32,
    /// Swing progress in `0.0..1.0`; 0 at rest.
    pub(super) swing: f32,
    pub(super) flags: u16,
    pub(super) on_ground: bool,
}

#[derive(Clone, Debug)]
pub(super) struct PlayerFrame {
    /// Identifies the player within its clip only.
    pub(super) player: u32,
    pub(super) look: Arc<Look>,
    pub(super) motion: Motion,
}

fn turn(from: f32, to: f32, alpha: f32) -> f32 {
    from + ((to - from + 180.0).rem_euclid(360.0) - 180.0) * alpha
}

impl Motion {
    /// Whether reaching `later` within `elapsed` takes more than moving there.
    pub(super) fn teleports_to(&self, later: &Self, elapsed: Duration) -> bool {
        let distance = bevy::prelude::Vec3::from(self.position).distance(later.position.into());
        distance > TELEPORT_BLOCKS_PER_SECOND * elapsed.as_secs_f32()
    }

    /// Moves towards `later`, which follows after `elapsed`. A teleport stays where it was until
    /// it arrives, and an `alpha` above one carries the movement on.
    pub(super) fn interpolate(self, later: Self, elapsed: Duration, alpha: f32) -> Self {
        if alpha >= 1.0 && self.teleports_to(&later, elapsed) {
            return later;
        }
        if alpha <= 0.0 || self.teleports_to(&later, elapsed) {
            return self;
        }
        let swung = later.swing - self.swing;
        let swung = if swung < 0.0 { swung + 1.0 } else { swung };
        Self {
            position: std::array::from_fn(|axis| {
                self.position[axis] + (later.position[axis] - self.position[axis]) * alpha
            }),
            pitch: turn(self.pitch, later.pitch, alpha),
            yaw: turn(self.yaw, later.yaw, alpha),
            head_yaw: turn(self.head_yaw, later.head_yaw, alpha),
            swing: (self.swing + swung * alpha.min(1.0)).rem_euclid(1.0),
            ..self
        }
    }

    pub(super) fn is_finite(&self) -> bool {
        self.position
            .into_iter()
            .chain([self.pitch, self.yaw, self.head_yaw, self.scale, self.swing])
            .all(f32::is_finite)
    }

    /// The body an actor draws at `partial_tick`, or `None` while it lies dead.
    fn of(stream: &WorldStream, actor: &ActorSnapshot, partial_tick: f32) -> Option<Self> {
        if actor.death_rotation_progress(partial_tick).is_some() {
            return None;
        }
        let alpha = if actor.teleported { 1.0 } else { partial_tick };
        let from = &actor.previous_pose;
        let swing = stream
            .authority()
            .actor_rig(actor.runtime_id)
            .map_or(0.0, |rig| {
                let [previous, current] = rig.item_animation;
                previous.interpolate(current, partial_tick).attack_time
            });
        Some(Self {
            position: actor.interpolated_position(alpha)?,
            pitch: turn(from.pitch, actor.pitch, alpha),
            yaw: turn(from.yaw, actor.yaw, alpha),
            head_yaw: turn(from.head_yaw, actor.head_yaw, alpha),
            scale: actor.render_scale(),
            swing: swing.rem_euclid(1.0),
            flags: actor.recorded_flags(),
            on_ground: actor.on_ground.unwrap_or(true),
        })
    }
}

struct Tracked {
    player: u32,
    look: Arc<Look>,
    last_seen: Duration,
}

/// The recorder's own body, which the live client draws from its prediction.
pub(super) struct Recorder<'a> {
    pub(super) feet: [f32; 3],
    pub(super) equipment: &'a ActorEquipmentInput,
}

/// One moment of the live world.
pub(super) struct Moment<'a> {
    pub(super) at: Duration,
    pub(super) stream: &'a WorldStream,
    pub(super) partial_tick: f32,
    pub(super) camera: [f32; 3],
    /// `None` leaves the recorder out.
    pub(super) recorder: Option<Recorder<'a>>,
}

/// Numbers the players of the rolling window and shares each unchanged look between its samples.
#[derive(Default)]
pub(super) struct PlayerCapture {
    tracked: BTreeMap<ActorLifetimeId, Tracked>,
    last: Duration,
}

impl PlayerCapture {
    /// The recorder and the players around the camera. Those already followed keep their place
    /// in a crowd, so a full clip never swaps its players back and forth.
    pub(super) fn sample(&mut self, moment: &Moment<'_>) -> Vec<PlayerFrame> {
        let Moment {
            at,
            stream,
            partial_tick,
            ..
        } = *moment;
        self.tracked
            .retain(|_, tracked| at.saturating_sub(tracked.last_seen) <= WINDOW);
        let authority = stream.authority();
        let mut frames = Vec::new();
        if let Some(recorder) = &moment.recorder {
            let runtime_id = stream.local_player_runtime_id();
            let own = authority
                .actor(runtime_id)
                .zip(authority.actor_lifetime(runtime_id));
            if let Some((actor, lifetime)) = own
                && let Some(motion) = Motion::of(stream, actor, partial_tick)
            {
                let motion = Motion {
                    position: recorder.feet,
                    ..motion
                };
                let look = look(
                    stream,
                    authority.actor_player_profile(runtime_id),
                    recorder.equipment,
                );
                frames.extend(self.follow(at, lifetime, RECORDER, motion, look));
            }
        }
        let camera = bevy::prelude::Vec3::from(moment.camera);
        let mut nearby: Vec<_> = authority
            .present_remote_players()
            .filter_map(|actor| {
                let lifetime = authority.actor_lifetime(actor.runtime_id)?;
                let motion = Motion::of(stream, actor, partial_tick)?;
                let distance = camera.distance_squared(motion.position.into());
                let followed = self
                    .tracked
                    .get(&lifetime)
                    .is_some_and(|tracked| tracked.last_seen == self.last);
                (distance <= RADIUS_BLOCKS * RADIUS_BLOCKS)
                    .then_some((!followed, distance, lifetime, motion))
            })
            .collect();
        nearby.sort_by(|left, right| left.0.cmp(&right.0).then(left.1.total_cmp(&right.1)));
        nearby.truncate(MAX_NEARBY);
        for (_, _, lifetime, motion) in nearby {
            let number = self
                .tracked
                .get(&lifetime)
                .map_or_else(|| self.free_number(), |tracked| Some(tracked.player));
            let Some(number) = number else {
                continue;
            };
            let look = look(
                stream,
                authority.actor_player_profile(lifetime.runtime_id),
                &remote_input(stream, lifetime.runtime_id),
            );
            frames.extend(self.follow(at, lifetime, number, motion, look));
        }
        self.last = at;
        frames
    }

    /// The number the clip gives an actor it is following.
    pub(super) fn number(&self, lifetime: ActorLifetimeId) -> Option<u32> {
        self.tracked.get(&lifetime).map(|tracked| tracked.player)
    }

    fn free_number(&self) -> Option<u32> {
        (RECORDER + 1..MAX_PLAYERS as u32).find(|number| {
            self.tracked
                .values()
                .all(|tracked| tracked.player != *number)
        })
    }

    fn follow(
        &mut self,
        at: Duration,
        lifetime: ActorLifetimeId,
        player: u32,
        motion: Motion,
        look: Look,
    ) -> Option<PlayerFrame> {
        if !motion.is_finite() {
            return None;
        }
        let tracked = self.tracked.entry(lifetime).or_insert_with(|| Tracked {
            player,
            look: Arc::default(),
            last_seen: at,
        });
        tracked.last_seen = at;
        if *tracked.look != look {
            tracked.look = Arc::new(look);
        }
        Some(PlayerFrame {
            player: tracked.player,
            look: Arc::clone(&tracked.look),
            motion,
        })
    }
}

fn look(
    stream: &WorldStream,
    profile: Option<&PlayerProfile>,
    equipment: &ActorEquipmentInput,
) -> Look {
    let item = |item: &Option<WornItem>| {
        item.as_ref().map(|item| RecordedItem {
            identifier: Arc::clone(&item.identifier),
            metadata: item.metadata,
            enchanted: item.enchanted,
            dye_rgb: item.dye_rgb,
            trim: item.trim.clone(),
            block_runtime_id: match item.variant.block_runtime_id {
                0 => 0,
                id => stream.resolve_block_network_id(id as u32) as i32,
            },
        })
    };
    let [helmet, chestplate, leggings, boots] = equipment.armor.each_ref().map(item);
    Look {
        skin: profile.and_then(|profile| match &profile.skin {
            PlayerSkin::Standard(skin) => Some(skin.clone()),
            PlayerSkin::Unavailable(_) => None,
        }),
        equipment: [
            item(&equipment.main),
            item(&equipment.off),
            helmet,
            chestplate,
            leggings,
            boots,
        ],
    }
}

#[cfg(test)]
mod tests;
