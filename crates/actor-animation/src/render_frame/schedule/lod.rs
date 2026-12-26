//! Paces frame samples of distant and crowded remote actors.
//!
//! A skipped frame draws the tick's last sample or its completed pose pair, which the renderer
//! still blends every frame. Ticks, placement, hit boxes and picks never read a tier.
use super::*;
use std::hash::{DefaultHasher, Hash, Hasher};

/// Actors this close keep full rate wherever the camera looks and however many there are.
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
    /// Frames per sample. The low stride shares no factor with 60 FPS's three frames per tick,
    /// so its samples do not keep landing on one tick fraction.
    const fn stride(self) -> u64 {
        match self {
            Self::High => 1,
            Self::Medium => 2,
            Self::LowFrequency => 5,
        }
    }

    /// Whether `id` samples on `frame`; ids spread evenly over the stride's frames.
    fn due(self, id: u64, frame: u64) -> bool {
        let stride = self.stride();
        let phase = ((id.wrapping_mul(ID_SPREAD) >> 32) * stride) >> 32;
        frame.wrapping_add(phase).is_multiple_of(stride)
    }
}

/// The caller's frame index and the actors its previous frame sampled.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AnimationLod {
    pub frame: u64,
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
    state: u64,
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
        let drawn = Paced {
            java: request == layers::Request::Java,
            frame: pacing.lod.frame,
            state: pose_state(actor, state, context),
        };
        let last = frame.cache.lock().unwrap().paced.replace(drawn);
        let woken = last.is_none_or(|last| {
            last.java != drawn.java
                || last.state != drawn.state
                || last.frame.wrapping_add(1) < drawn.frame
        });
        let subject = subject(actor, state, context, self.camera_position, pacing.forward);
        let tier = pacing.lod.tier(subject, &pacing.work);
        match tier {
            AnimationTier::High => pacing.work.high += 1,
            AnimationTier::Medium => pacing.work.medium += 1,
            AnimationTier::LowFrequency => pacing.work.low_frequency += 1,
        }
        if !woken && !tier.due(id, drawn.frame) {
            pacing.work.held += 1;
            return if drawn.java {
                layers::Request::HeldJava
            } else {
                layers::Request::Held
            };
        }
        match request {
            layers::Request::Remote(_) if subject.urgent => layers::Request::Layers,
            layers::Request::Layers if tier != AnimationTier::High => layers::Request::Paced,
            request => request,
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
