//! Paces remote pose samples by display refresh, action, distance and crowding.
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
const HIGH_BLOCKS: f32 = 48.0;
const MEDIUM_BLOCKS: f32 = 80.0;
/// Above this many sampled actors, the high tier favours the forward hemisphere.
const CROWD: usize = 24;
/// Wide fields of view can put visible actors close to the camera plane.
const CENTRE_COSINE: f32 = 0.0;
/// An actor whose centre is this near the view ray counts as targeted.
const AIM_BLOCKS: f32 = 1.5;
/// Minimum combat cadence, also used when the display refresh is unknown.
const FAST_HZ: u32 = 240;
/// Allow jitter around a refresh draw without repeating its predecessor's pose.
const HIGH_HOLD_FRACTION: f64 = 0.5;
/// Actors per tier before the rest, sampled later and so farther away, drop a tier.
const HIGH_BUDGET: usize = 64;
const MEDIUM_BUDGET: usize = 64;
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
    /// Samples per second. The high tier follows the replay cadence, or assumes a fast display.
    fn hertz(self, lod: &AnimationLod) -> f64 {
        match self {
            Self::High => lod.refresh.map_or(f64::from(FAST_HZ), |rate| {
                f64::from(AnimationLod::sample_millihertz(rate)) / 1_000.0
            }),
            Self::Medium => 60.0,
            Self::LowFrequency => 30.0,
        }
    }

    /// Whether a draw this soon after the last may hold its pose. Near the refresh rate, jitter
    /// puts two draws in one high slot, and holding the second would repeat a refresh.
    fn may_hold(self, elapsed: Duration, lod: &AnimationLod) -> bool {
        self != Self::High || elapsed.as_secs_f64() * lod.guard_hertz() < HIGH_HOLD_FRACTION
    }

    /// Absolute slots avoid drift from late frames. Each id keeps its phase across ticks.
    fn slot(self, id: u64, lod: &AnimationLod) -> u64 {
        // Centre each phase away from slot edges so rounding frame times to ns cannot skip a draw.
        let phase = Self::phase(id);
        (lod.now.as_secs_f64() * self.hertz(lod) + phase) as u64
    }

    /// Stable placement of this actor within each sampling period.
    fn phase(id: u64) -> f64 {
        ((id.wrapping_mul(ID_SPREAD) >> 48) as f64 + 0.5) / 65_536.0
    }

    /// Conservative end of this slot, including the high-tier jitter guard.
    fn wakeup(self, id: u64, lod: &AnimationLod, slot: u64) -> Duration {
        let hz = self.hertz(lod);
        let boundary = (slot as f64 + 1.0 - Self::phase(id)) / hz;
        let end = if self == Self::High {
            boundary.min(lod.now.as_secs_f64() + HIGH_HOLD_FRACTION / lod.guard_hertz())
        } else {
            boundary
        };
        Duration::try_from_secs_f64(end)
            .unwrap_or(lod.now)
            .saturating_sub(Duration::from_nanos(1))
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

impl Subject {
    /// Combat and close poses follow tick boundaries even inside a display slot.
    fn follows_tick(self) -> bool {
        self.urgent
            || !self.distance_squared.is_finite()
            || self.distance_squared <= CLOSE_BLOCKS * CLOSE_BLOCKS
    }
}

impl AnimationLod {
    /// Match the display's refresh cadence within the replay sampling bounds.
    #[must_use]
    pub fn sample_millihertz(refresh: FrameRate) -> u32 {
        refresh.millihertz().clamp(60_000, FAST_HZ * 1_000)
    }

    /// Guard short draws even when the display exceeds the sampling ceiling.
    fn guard_hertz(&self) -> f64 {
        let hz = AnimationTier::High.hertz(self);
        self.refresh
            .map_or(hz, |rate| hz.max(f64::from(rate.millihertz()) / 1_000.0))
    }

    /// Crowd fixtures can place an actor immediately past the high tier.
    #[cfg(any(test, feature = "test-support"))]
    pub const HIGH_CAPACITY: usize = HIGH_BUDGET;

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
        if subject.follows_tick() {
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
    camera: [f32; 3],
    forward: [f32; 3],
    work: AnimationWork,
    wakeup: Duration,
    last_held_draw: Option<Duration>,
}

/// When a rig was last drawn, and the pose-changing state it was drawn with.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Paced {
    frame: u64,
    now: Duration,
    slot: u64,
    tier: AnimationTier,
    /// Crossing into close range or changing combat cadence also wakes the pose.
    fresh: Option<(u64, bool)>,
    state: u64,
    /// Authored frame outputs need independent source edits even in distant tiers.
    live: bool,
    source: (Option<u64>, rig_map::Stamp),
    /// A bulk stamp advanced without refreshing the pose digest.
    recheck: bool,
    java: bool,
}

impl ActorRigState {
    /// A fixed tick stamps the whole world. Recheck the digest on the next draw, but only
    /// an independent snapshot or rig edit should interrupt a slot between ticks.
    pub(crate) fn expect_tick_source(&mut self, motion_revision: Option<u64>) {
        if let Some(frame) = &mut self.render_frame
            && let Some(last) = &mut frame.cache.get_mut().unwrap().paced
            && (last.tier == AnimationTier::High || last.live)
            && last.fresh.is_none()
        {
            last.source = (
                motion_revision.or(last.source.0),
                self.presentation_revision,
            );
            last.recheck = true;
        }
    }
}

impl ActorRenderFrame<'_> {
    /// Paces remote actors' samples by distance and crowding. Sample actors nearest first, so
    /// tier budgets favour the closest; without this call every actor samples exactly.
    pub fn set_animation_lod(&mut self, lod: AnimationLod) {
        let [pitch, yaw] = self.camera_rotation.map(f32::to_radians);
        self.pacing = Some(Pacing {
            lod,
            camera: self.camera_position,
            forward: [
                -yaw.sin() * pitch.cos(),
                -pitch.sin(),
                yaw.cos() * pitch.cos(),
            ],
            work: AnimationWork::default(),
            wakeup: Duration::MAX,
            last_held_draw: None,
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

    /// A retained scene drew the previous sample again without visiting individual rigs.
    /// The high tier measures refresh jitter from that draw, not the last CPU sample.
    pub fn note_held_draw(&mut self, now: Duration) {
        if let Some(pacing) = &mut self.pacing {
            pacing.last_held_draw = Some(now);
        }
    }

    /// View-dependent tier boundaries for a held draw. A camera-driven controller
    /// always uses the high tier and keeps its sample until that slot ends.
    pub fn admission_tier_key(&self, id: u64) -> Option<[bool; 5]> {
        let pacing = self.pacing.as_ref()?;
        let (state, actor) = self.body_and_actor(id)?;
        let frame = state.render_frame.as_ref()?;
        let subject = subject(
            actor,
            state,
            &frame.motion.context,
            pacing.camera,
            pacing.forward,
        );
        Some([
            subject.urgent,
            subject.follows_tick(),
            subject.centred && pacing.lod.crowd > CROWD,
            subject.distance_squared <= HIGH_BLOCKS * HIGH_BLOCKS,
            subject.distance_squared <= MEDIUM_BLOCKS * MEDIUM_BLOCKS,
        ])
    }

    /// First time a paced actor may need a fresh sample with unchanged inputs.
    #[must_use]
    pub fn next_animation_wakeup(&self) -> Option<Duration> {
        self.pacing.as_ref().map(|pacing| pacing.wakeup)
    }

    /// Decides once per actor and frame whether `request` samples now or reuses a pose.
    pub(in super::super) fn pace(&mut self, id: u64, request: layers::Request) -> layers::Request {
        let Some(pacing) = &mut self.pacing else {
            return request;
        };
        pacing.request(
            self.store,
            self.actors,
            id,
            self.actors.animated_actor(id),
            request,
        )
    }
}

impl Pacing {
    /// Borrows only pacing state so a vacant layer entry can schedule its own sample.
    pub(in super::super) fn request(
        &mut self,
        store: &ActorAnimationStore,
        actors: &dyn AnimatedActors,
        id: u64,
        actor: Option<&dyn AnimatedActor>,
        request: layers::Request,
    ) -> layers::Request {
        let Some(actor) = actor else {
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
        if context.is_local || context.is_local_player || context.is_local_first_person {
            return match request {
                layers::Request::Java => request,
                _ => layers::Request::Layers,
            };
        }
        let mut cache = frame.cache.lock().unwrap();
        let timing = *cache
            .layer_timing
            .get_or_insert_with(|| layer_timing(store, state, frame));
        let camera = timing == camera::LayerTiming::Camera
            || frame.samples_camera_poses()
            || frame
                .motion
                .sampling
                .as_ref()
                .is_some_and(|plan| plan.camera_output);
        let live = camera
            || state.pack
            || timing == camera::LayerTiming::Frame
            || state.samples_worn_setup(context)
            || frame.samples_rig_scale(actor);
        // Even distant billboards turn at display refresh. Crossing the view ray does not
        // start a second sampling clock while the camera is moving.
        let subject = (!camera).then(|| subject(actor, state, context, self.camera, self.forward));
        let tier = subject.map_or(AnimationTier::High, |subject| {
            self.lod.tier(subject, &self.work)
        });
        match tier {
            AnimationTier::High => self.work.high += 1,
            AnimationTier::Medium => self.work.medium += 1,
            AnimationTier::LowFrequency => self.work.low_frequency += 1,
        }
        // Combat poses keep their minimum cadence on slower displays.
        let mut lod = self.lod;
        let urgent = subject.is_some_and(|subject| subject.urgent);
        if urgent && !live && lod.refresh.is_some() {
            lod.refresh = lod.refresh.max(FrameRate::from_hz(FAST_HZ));
        }
        let remote = match request {
            layers::Request::Remote(revision) => Some(revision),
            _ => None,
        };
        let source = (
            remote.or_else(|| actors.snapshot_revision(id)),
            state.presentation_revision,
        );
        let paced = &mut cache.paced;
        let digest = || pose_state(actor, state, context);
        let known =
            paced.filter(|last| !last.recheck && source.0.is_some() && last.source == source);
        let drawn = Paced {
            java: request == layers::Request::Java,
            frame: lod.frame,
            now: lod.now,
            slot: tier.slot(id, &lod),
            tier,
            live,
            fresh: subject
                .filter(|subject| subject.follows_tick())
                .map(|subject| (state.completed_tick, subject.urgent)),
            state: known.map_or_else(digest, |last| last.state),
            source,
            recheck: false,
        };
        self.wakeup = self.wakeup.min(tier.wakeup(id, &lod, drawn.slot));
        debug_assert_eq!(drawn.state, digest(), "a reused pose digest went stale");
        #[cfg(test)]
        tests::REUSED_DIGESTS.set(tests::REUSED_DIGESTS.get() + usize::from(known.is_some()));
        if paced.replace(drawn).is_some_and(|last| {
            last.frame.wrapping_add(1) == drawn.frame
                && last.java == drawn.java
                && last.fresh == drawn.fresh
                && last.live == live
                && ((!live && tier != AnimationTier::High) || last.source == drawn.source)
                && last.state == drawn.state
                && last.tier == drawn.tier
                && last.slot == drawn.slot
                && tier.may_hold(
                    drawn
                        .now
                        .saturating_sub(self.last_held_draw.unwrap_or(last.now)),
                    &lod,
                )
        }) {
            self.work.held += 1;
            return if drawn.java {
                layers::Request::HeldJava
            } else {
                layers::Request::Held
            };
        }
        // Keep the snapshot stamp, but never apply a second pacing window to a due sample.
        match request {
            layers::Request::Java => request,
            layers::Request::Remote(stamp)
                if !live
                    && !urgent
                    && cache
                        .retained
                        .as_ref()
                        .is_some_and(|sample| sample.likely_idle_hit(stamp)) =>
            {
                layers::Request::Idle(stamp)
            }
            layers::Request::Remote(stamp) => layers::Request::Paced(Some(stamp)),
            _ => layers::Request::Paced(None),
        }
    }
}

/// Uses the catalog that supplied the completed tick's layers and clips.
fn layer_timing(
    store: &ActorAnimationStore,
    state: &ActorRigState,
    frame: &FrameState,
) -> camera::LayerTiming {
    let catalog = if state.pack {
        store.pack.as_ref().map(|pack| (&pack.assets, &pack.layout))
    } else {
        store.assets.as_ref().map(|assets| (assets, &store.layout))
    };
    catalog.map_or(camera::LayerTiming::Tick, |(assets, layout)| {
        camera::layer_timing(assets, layout, &frame.motion.clips, &state.render)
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
    let position = actor.position();
    let mut offset: [f32; 3] = std::array::from_fn(|axis| position[axis] - camera[axis]);
    offset[1] += half_height;
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let distance_squared = dot(offset, offset);
    let along = dot(offset, forward);
    let targeted = along > 0.0 && distance_squared - along * along <= AIM_BLOCKS * AIM_BLOCKS;
    Subject {
        distance_squared,
        centred: along >= CENTRE_COSINE * distance_squared.sqrt(),
        urgent: targeted
            || state.motion.swing_start().is_some()
            || state.urgent_pose(actor, context),
    }
}

/// Digests the discrete state that changes a pose at once: actor flags such as sneaking,
/// swimming and gliding, sleep, resets, and held and worn items.
fn pose_state(actor: &dyn AnimatedActor, state: &ActorRigState, context: &ActorTickContext) -> u64 {
    let mut hasher = DefaultHasher::new();
    let metadata = actor.metadata();
    for key in [
        protocol_ids::ActorDataKey::Flags.wire_value(),
        protocol_ids::ActorDataKey::FlagsTwo.wire_value(),
        protocol_ids::ActorDataKey::FlagsThird.wire_value(),
    ] {
        metadata
            .get(&key)
            .and_then(|value| match value {
                ActorMetadataValue::Flags(flags) | ActorMetadataValue::FlagsExtended(flags) => {
                    Some(*flags)
                }
                _ => None,
            })
            .hash(&mut hasher);
    }
    actor.is_sleeping().hash(&mut hasher);
    actor.on_ground().hash(&mut hasher);
    actor.is_using_item().hash(&mut hasher);
    actor.is_dead().hash(&mut hasher);
    actor.overlay_alpha().to_bits().hash(&mut hasher);
    actor.hurt_time().hash(&mut hasher);
    context.is_riding.hash(&mut hasher);
    state.motion.swing_start().hash(&mut hasher);
    state.reset_pending.hash(&mut hasher);
    state.reset_generation.hash(&mut hasher);
    context.main_hand.hash(&mut hasher);
    context.off_hand.hash(&mut hasher);
    context.held_variants.hash(&mut hasher);
    for worn in &context.armor {
        worn.as_ref().map(|worn| &worn.item).hash(&mut hasher);
    }
    hasher.finish()
}

#[test]
fn high_tier_samples_just_before_refresh() {
    for hz in [60, 75, 120] {
        let lod = AnimationLod {
            refresh: FrameRate::from_hz(hz),
            ..AnimationLod::at_fps(1, 1, hz)
        };
        let elapsed = Duration::from_secs_f64(1.0 / f64::from(hz)) - Duration::from_nanos(1);
        assert!(!AnimationTier::High.may_hold(elapsed, &lod));
    }
}

#[test]
fn edge_of_screen_actors_stay_in_high_tier_while_behind_camera_drops_in_crowds() {
    let (mut store, mut actors) = super::tests::crowd(1, 0);
    let context = ActorTickContext::default();
    // Let the opening swing finish so urgency cannot override the view test.
    for _ in 0..8 {
        store.advance_tick(&actors, None, None, true, false, |_| context.clone());
    }
    let mut edge = actors.remove(&1).unwrap();
    // 60 degrees off-axis (16:9 screen edge) stays in the forward hemisphere.
    edge.position = [17.32, -DEFAULT_HALF_HEIGHT, 10.0];
    let mut behind = edge.clone();
    behind.position = [0.0, -DEFAULT_HALF_HEIGHT, -10.0];
    let state = store.rigs.values().next().unwrap();
    let edge_subject = subject(&edge, state, &context, [0.0; 3], [0.0, 0.0, 1.0]);
    let behind_subject = subject(&behind, state, &context, [0.0; 3], [0.0, 0.0, 1.0]);
    assert!(edge_subject.centred && !edge_subject.urgent);
    assert!(!behind_subject.centred && !behind_subject.urgent);
    let crowded = AnimationLod {
        crowd: CROWD + 1,
        ..Default::default()
    };
    let empty = AnimationWork::default();
    assert_eq!(crowded.tier(edge_subject, &empty), AnimationTier::High);
    assert_eq!(crowded.tier(behind_subject, &empty), AnimationTier::Medium);
}

#[cfg(test)]
mod tests;
