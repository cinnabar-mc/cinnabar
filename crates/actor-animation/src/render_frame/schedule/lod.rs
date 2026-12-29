//! Paces frame samples of distant and crowded remote actors.
//!
//! A skipped frame draws the tick's last sample or its completed pose pair, which the renderer
//! still blends every frame. Ticks, placement, hit boxes and picks never read a tier.
use super::*;
use render_model::FrameRate;
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    time::Duration,
};

/// Actors this close keep the high tier regardless of view and crowd size.
const CLOSE_BLOCKS: f32 = 8.0;
const HIGH_BLOCKS: f32 = 16.0;
const MEDIUM_BLOCKS: f32 = 36.0;
/// Above this many sampled actors, near ones outside the central view drop to medium.
const CROWD: usize = 24;
/// Cosine of the central view cone's half angle, 30 degrees.
const CENTRE_COSINE: f32 = 0.866;
/// An actor whose centre is this near the view ray counts as targeted.
const AIM_BLOCKS: f32 = 1.5;
/// Actors per tier before the rest, sampled later and so farther away, drop a tier.
const HIGH_BUDGET: usize = 20;
const MEDIUM_BUDGET: usize = 32;
/// Half height assumed for an actor without a collision box.
const DEFAULT_HALF_HEIGHT: f32 = 0.9;
/// 2^64 over the golden ratio: spreads runs of ids evenly, whatever their step.
const ID_SPREAD: u64 = 0x9E37_79B9_7F4A_7C15;

/// How often a remote actor's pose is sampled between ticks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AnimationTier {
    High,
    Medium,
    LowFrequency,
}

impl AnimationTier {
    /// Absolute slots avoid drift from late frames. Each id keeps its phase across ticks.
    fn slot(self, id: u64, lod: &AnimationLod) -> u64 {
        let hz = match self {
            Self::High => {
                f64::from(lod.refresh.map_or(0, FrameRate::millihertz).max(240_000)) / 1_000.0
            }
            Self::Medium => 30.0,
            Self::LowFrequency => 12.0,
        };
        // Centre each phase away from slot edges so rounding frame times to ns cannot skip a draw.
        let phase = ((id.wrapping_mul(ID_SPREAD) >> 48) as f64 + 0.5) / 65_536.0;
        (lod.now.as_secs_f64() * hz + phase) as u64
    }
}

/// Monotonic presentation time and the previous frame's crowd size.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AnimationLod {
    /// Consecutive draws distinguish a held pose from an actor returning to view.
    pub frame: u64,
    pub now: Duration,
    pub refresh: Option<FrameRate>,
    pub crowd: usize,
}

/// Remote actors assigned to each tier this frame, and how many of them reused a pose.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AnimationWork {
    pub high: usize,
    pub medium: usize,
    pub low_frequency: usize,
    pub held: usize,
}

impl AnimationWork {
    /// Every remote actor paced this frame.
    #[must_use]
    pub const fn crowd(&self) -> usize {
        self.high + self.medium + self.low_frequency
    }
}

/// What one actor's tier depends on.
#[derive(Clone, Copy)]
struct Subject {
    distance_squared: f32,
    centred: bool,
    /// Targeted, or in an action whose timing shows.
    urgent: bool,
}

impl AnimationLod {
    /// Fixed-rate presentation time for deterministic frame sequences.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn at_fps(frame: u64, crowd: usize, fps: u32) -> Self {
        Self {
            frame,
            crowd,
            now: Duration::from_secs_f64(frame as f64 / f64::from(fps)),
            refresh: None,
        }
    }

    /// Picks a tier given the actors already assigned, which the caller orders nearest first.
    fn tier(self, subject: Subject, work: &AnimationWork) -> AnimationTier {
        let distance = subject.distance_squared;
        if subject.urgent || !distance.is_finite() || distance <= CLOSE_BLOCKS * CLOSE_BLOCKS {
            return AnimationTier::High;
        }
        let mut tier =
            if distance <= HIGH_BLOCKS * HIGH_BLOCKS && (subject.centred || self.crowd <= CROWD) {
                AnimationTier::High
            } else if distance <= MEDIUM_BLOCKS * MEDIUM_BLOCKS {
                AnimationTier::Medium
            } else {
                AnimationTier::LowFrequency
            };
        if tier == AnimationTier::High && work.high >= HIGH_BUDGET {
            tier = AnimationTier::Medium;
        }
        if tier == AnimationTier::Medium && work.medium >= MEDIUM_BUDGET {
            tier = AnimationTier::LowFrequency;
        }
        tier
    }
}

/// One frame's pacing inputs and running tier counts.
pub(in super::super) struct Pacing {
    lod: AnimationLod,
    forward: [f32; 3],
    work: AnimationWork,
}

/// When a rig was last drawn, and the pose-changing state it was drawn with.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Paced {
    frame: u64,
    slot: u64,
    tier: AnimationTier,
    /// High always samples new ticks and snapshots. Other tiers can draw the new tick's pose pair.
    fresh: Option<(u64, Option<u64>)>,
    state: u64,
    /// The actor snapshot and rig revisions behind `state`; absent when snapshots are untracked.
    source: Option<(u64, rig_map::Stamp)>,
    java: bool,
}

impl ActorRenderFrame<'_> {
    /// Paces remote actors' samples by distance and crowding. Sample actors nearest first, so
    /// tier budgets favour the closest; without this call every actor samples exactly.
    pub fn set_animation_lod(&mut self, lod: AnimationLod) {
        let [pitch, yaw] = self.camera_rotation.map(f32::to_radians);
        self.pacing = Some(Pacing {
            lod,
            forward: [
                -yaw.sin() * pitch.cos(),
                -pitch.sin(),
                yaw.cos() * pitch.cos(),
            ],
            work: AnimationWork::default(),
        });
    }

    /// Tier counts so far; empty when the frame is not paced.
    #[must_use]
    pub fn animation_work(&self) -> AnimationWork {
        self.pacing
            .as_ref()
            .map(|pacing| pacing.work)
            .unwrap_or_default()
    }

    /// Decides once per actor and frame whether `request` samples now or reuses a pose.
    pub(in super::super) fn pace(&mut self, id: u64, request: layers::Request) -> layers::Request {
        let (store, actors) = (self.store, self.actors);
        let Some(pacing) = self.pacing.as_mut() else {
            return request;
        };
        let Some(actor) = actors.animated_actor(id) else {
            return request;
        };
        let Some(state) = store
            .runtime_to_lifetime
            .get(&id)
            .filter(|lifetime| lifetime.spawn_revision == actor.spawn_revision())
            .and_then(|lifetime| store.rigs.get(lifetime))
        else {
            return request;
        };
        let Some(frame) = state.render_frame.as_ref() else {
            return request;
        };
        let context = &frame.motion.context;
        // Poses or layers that follow the camera or frame, and sampled scales, would visibly step.
        if context.is_local
            || context.is_local_player
            || context.is_local_first_person
            || frame.samples_camera_poses()
            || state.samples_worn_setup(context)
            || frame
                .motion
                .sampling
                .as_ref()
                .is_some_and(|plan| plan.camera_output)
            || frame.samples_rig_scale(actor)
            || layers_follow_frame(store, state, frame, actor)
        {
            return if request == layers::Request::Java {
                request
            } else {
                layers::Request::Layers
            };
        }
        let subject = subject(actor, state, context, self.camera_position, pacing.forward);
        let tier = pacing.lod.tier(subject, &pacing.work);
        match tier {
            AnimationTier::High => pacing.work.high += 1,
            AnimationTier::Medium => pacing.work.medium += 1,
            AnimationTier::LowFrequency => pacing.work.low_frequency += 1,
        }
        if subject.urgent {
            return match request {
                layers::Request::Remote(_) => layers::Request::Layers,
                request => request,
            };
        }
        let remote = match request {
            layers::Request::Remote(revision) => Some(revision),
            _ => None,
        };
        let source = remote
            .or_else(|| actors.snapshot_revision(id))
            .map(|snapshot| (snapshot, state.presentation_revision));
        let paced = &mut frame.cache.lock().unwrap().paced;
        let digest = || pose_state(actor, state, context);
        let known = paced.filter(|last| source.is_some() && last.source == source);
        let drawn = Paced {
            java: request == layers::Request::Java,
            frame: pacing.lod.frame,
            slot: tier.slot(id, &pacing.lod),
            tier,
            fresh: (tier == AnimationTier::High).then_some((state.completed_tick, remote)),
            state: known.map_or_else(digest, |last| last.state),
            source,
        };
        debug_assert_eq!(drawn.state, digest(), "a reused pose digest went stale");
        #[cfg(test)]
        tests::REUSED_DIGESTS.set(tests::REUSED_DIGESTS.get() + usize::from(known.is_some()));
        if paced.replace(drawn).is_some_and(|last| {
            last.frame.wrapping_add(1) == drawn.frame
                && last.java == drawn.java
                && last.fresh == drawn.fresh
                && last.state == drawn.state
                && last.tier == drawn.tier
                && last.slot == drawn.slot
        }) {
            pacing.work.held += 1;
            return if drawn.java {
                layers::Request::HeldJava
            } else {
                layers::Request::Held
            };
        }
        // Keep the snapshot stamp, but never apply a second pacing window to a due sample.
        match request {
            layers::Request::Java => request,
            layers::Request::Remote(stamp) => layers::Request::Paced(Some(stamp)),
            _ => layers::Request::Paced(None),
        }
    }
}

/// Applies [`camera::layers_follow_frame`] to the layers and clips of the completed tick.
fn layers_follow_frame(
    store: &ActorAnimationStore,
    state: &ActorRigState,
    frame: &FrameState,
    actor: &dyn AnimatedActor,
) -> bool {
    let catalog = if state.pack {
        store.pack.as_ref().map(|pack| (&pack.assets, &pack.layout))
    } else {
        store.assets.as_ref().map(|assets| (assets, &store.layout))
    };
    let moving = frame.needs_swell_sampling(actor)
        || frame.needs_rotation_sampling()
        || frame.needs_walk_sampling();
    catalog.is_some_and(|(assets, layout)| {
        camera::layers_follow_frame(assets, layout, &frame.motion.clips, &state.render, !moving)
    })
}

/// Measures an actor's body centre against the view.
fn subject(
    actor: &dyn AnimatedActor,
    state: &ActorRigState,
    context: &ActorTickContext,
    camera: [f32; 3],
    forward: [f32; 3],
) -> Subject {
    let half_height = actor
        .bounding_box()
        .map_or(DEFAULT_HALF_HEIGHT, |(low, high)| (high[1] - low[1]) * 0.5);
    let mut offset: [f32; 3] = std::array::from_fn(|axis| actor.position()[axis] - camera[axis]);
    offset[1] += half_height;
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let distance_squared = dot(offset, offset);
    let along = dot(offset, forward);
    let targeted = along > 0.0 && distance_squared - along * along <= AIM_BLOCKS * AIM_BLOCKS;
    Subject {
        distance_squared,
        centred: along >= CENTRE_COSINE * distance_squared.sqrt(),
        urgent: targeted || state.urgent_pose(actor, context),
    }
}

/// Digests the discrete state that changes a pose at once: actor flags such as sneaking,
/// swimming and gliding, sleep, resets, and held and worn items.
fn pose_state(actor: &dyn AnimatedActor, state: &ActorRigState, context: &ActorTickContext) -> u64 {
    let mut hasher = DefaultHasher::new();
    // Summed, since the metadata map has no fixed order.
    actor
        .metadata()
        .iter()
        .fold(0_u64, |sum, (&key, value)| match value {
            ActorMetadataValue::Flags(flags) | ActorMetadataValue::FlagsExtended(flags) => {
                sum.wrapping_add((flags ^ u64::from(key)).wrapping_mul(ID_SPREAD))
            }
            _ => sum,
        })
        .hash(&mut hasher);
    actor.is_sleeping().hash(&mut hasher);
    state.reset_generation.hash(&mut hasher);
    context.main_hand.hash(&mut hasher);
    context.off_hand.hash(&mut hasher);
    context.held_variants.hash(&mut hasher);
    for worn in &context.armor {
        worn.as_ref().map(|worn| &worn.item).hash(&mut hasher);
    }
    hasher.finish()
}

#[cfg(test)]
mod tests;
