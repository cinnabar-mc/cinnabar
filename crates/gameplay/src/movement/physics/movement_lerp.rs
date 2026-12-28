//! Bedrock's movement interpolation of server moves for the local player.

use super::*;

/// A native height and the collision feet it produced, before an offset round trip.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct NetworkHeight {
    native: f32,
}

impl NetworkHeight {
    /// Retains the exact network height alongside its collision origin.
    pub(super) fn new(native: f32) -> Self {
        Self { native }
    }

    /// Converts the retained height to the collision origin once in packet precision.
    pub(super) fn feet(self) -> f64 {
        f64::from(self.native - PLAYER_NETWORK_OFFSET)
    }

    /// Preserves the native height while travel leaves its feet height unchanged.
    pub(super) fn at(self, feet: f64) -> f32 {
        if self.matches(feet) {
            self.native
        } else {
            feet as f32 + PLAYER_NETWORK_OFFSET
        }
    }

    /// Whether travel has kept the collision height represented by this native value.
    pub(super) fn matches(self, feet: f64) -> bool {
        feet == self.feet()
    }

    /// Encodes collision feet without rounding an unchanged native height twice.
    pub(super) fn position(height: Option<Self>, feet: Vec3) -> [f32; 3] {
        [
            feet.x as f32,
            height.map_or_else(|| feet.y as f32 + PLAYER_NETWORK_OFFSET, |h| h.at(feet.y)),
            feet.z as f32,
        ]
    }
}

/// A position to ease to, in network-position space, and the steps left to reach it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct PositionEase {
    target: [f32; 3],
    remaining: u32,
}

/// An aim to ease to, which counts its own steps.
#[derive(Debug, Clone, Copy, PartialEq)]
struct RotationEase {
    target: [f32; 2],
    remaining: u32,
}

/// A target waiting for an ease that must complete first.
#[derive(Debug, Clone, Copy, PartialEq)]
struct QueuedEase {
    position: PositionEase,
    rotation: Option<[f32; 2]>,
}

/// An eased aim and the `[yaw, pitch]` the view reads while it shows that aim.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ShownAim {
    aim: [f32; 2],
    view: [f32; 2],
}

/// One in-flight ease toward a server move.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct MovementLerp {
    position: PositionEase,
    /// Holds later unforced targets in `queued` until this position is reached.
    must_complete: bool,
    queued: Option<QueuedEase>,
    rotation: Option<RotationEase>,
}

impl MovementLerp {
    /// Whether every replay of a tick that started with this ease takes it up. Bedrock does so
    /// only while a full default duration remains; a shorter one counts only for a replay that
    /// starts at that tick.
    pub(super) fn is_retained(&self) -> bool {
        self.position.remaining >= client_world::ACTOR_INTERPOLATION_TICKS
    }

    /// Whether the next step moves the position rather than only the aim.
    pub(super) fn moves(&self) -> bool {
        self.position.remaining > 0
    }

    /// Advances the physical aim one step.
    pub(super) fn step_rotation(self, current: [f32; 2]) -> Option<[f32; 2]> {
        let RotationEase { target, remaining } = self.rotation?;
        Some(std::array::from_fn(|axis| {
            let next = if remaining > 1 {
                current[axis]
                    + sim::wrap_degrees(target[axis] - current[axis]) * (1.0 / remaining as f32)
            } else {
                target[axis]
            };
            sim::wrap_degrees(next)
        }))
    }

    /// Runs one interpolation step at the start of a tick, before travel, and returns the
    /// ease still in flight afterwards.
    ///
    /// As in Bedrock, every position step clears velocity and closes `1/remaining` of the gap
    /// in the packet's float precision; the last step lands exactly on the target.
    pub(super) fn step(
        self,
        state: &mut PlayerState,
        height: &mut Option<NetworkHeight>,
    ) -> Option<Self> {
        let mut next = self;
        if self.position.remaining > 0 {
            state.velocity = Vec3::ZERO;
            self.position.step(state, height);
            next.position.remaining -= 1;
        }
        next.rotation = self.rotation.and_then(|rotation| {
            let remaining = rotation.remaining.saturating_sub(1);
            (remaining > 0).then_some(RotationEase {
                remaining,
                ..rotation
            })
        });
        if next.position.remaining > 0 {
            // Waiting shortens a queued ease, though never below one step.
            if let Some(QueuedEase { position, .. }) = &mut next.queued {
                position.remaining = position.remaining.max(2) - 1;
            }
        } else if let Some(QueuedEase { position, rotation }) = next.queued.take() {
            next.position = position;
            next.must_complete = false;
            next.rotation = rotation.map(|target| RotationEase {
                target,
                remaining: position.remaining,
            });
        }
        (next.position.remaining > 0 || next.rotation.is_some()).then_some(next)
    }
}

impl PositionEase {
    fn step(self, state: &mut PlayerState, height: &mut Option<NetworkHeight>) {
        let position = if self.remaining > 1 {
            let fraction = 1.0 / self.remaining as f32;
            let axis = |current: f32, target: f32| current + (target - current) * fraction;
            [
                axis(state.position.x as f32, self.target[0]),
                axis(
                    NetworkHeight::position(*height, state.position)[1],
                    self.target[1],
                ),
                axis(state.position.z as f32, self.target[2]),
            ]
        } else {
            self.target
        };
        let next_height = NetworkHeight::new(position[1]);
        state.set_position(Vec3::new(
            f64::from(position[0]),
            next_height.feet(),
            f64::from(position[2]),
        ));
        *height = Some(next_height);
    }
}

impl MoveEasing {
    /// The aim a frame's ticks start from when the view reads `view`. An aim still waiting for the
    /// view comes first. The view is upright and rounded, so until it turns they then take the
    /// exact aim it shows; a turn while that aim is past vertical stays on the same side, or the
    /// ease would swing around to it.
    pub(super) fn tick_aim(&mut self, view: [f32; 2]) -> [f32; 2] {
        self.settle_aims();
        match (self.eased_rotation, self.shown_aim) {
            (Some(aim), _) => aim,
            (_, Some(shown)) if shown.view == view => shown.aim,
            (_, Some(shown)) if shown.aim[1].abs() > 90.0 => sim::mirrored_aim(view),
            _ => view,
        }
    }

    /// How an aim carries to the next tick: as it is while an ease turns it, then upright.
    pub(super) fn carried_aim(&self, aim: [f32; 2]) -> [f32; 2] {
        if self
            .movement_lerp
            .is_some_and(|lerp| lerp.rotation.is_some())
        {
            aim
        } else {
            sim::upright_aim(aim)
        }
    }

    /// Turns the retained aims upright once no ease turns them. One left past vertical would
    /// mirror the view a later ease starts from.
    pub(super) fn settle_aims(&mut self) {
        self.eased_rotation = self.eased_rotation.map(|aim| self.carried_aim(aim));
        self.shown_aim = self.shown_aim.map(|shown| ShownAim {
            aim: self.carried_aim(shown.aim),
            ..shown
        });
    }
}

impl LocalPhysicsController {
    /// Discards an ease and its retained steps when a teleport supersedes them.
    pub(in crate::movement) fn discard_server_movement_lerp(&mut self) {
        self.easing.movement_lerp = None;
        self.easing.eased_rotation = None;
        self.easing.shown_aim = None;
        for frame in &mut self.retained.controller_history {
            frame.movement_lerp = None;
        }
    }

    /// Sets the filtered rotation target without turning the view at packet arrival.
    pub fn set_server_movement_lerp_rotation(&mut self, rotation: [f32; 2]) {
        if rotation.into_iter().all(f32::is_finite)
            && let Some(lerp) = self.easing.movement_lerp.as_mut()
        {
            if let Some(queued) = &mut lerp.queued {
                queued.rotation = Some(rotation);
            }
            lerp.rotation = Some(RotationEase {
                target: rotation,
                remaining: client_world::ACTOR_INTERPOLATION_TICKS,
            });
        }
    }

    /// Passes a newly eased physical aim to `show`, which turns the view to it and returns the
    /// `[yaw, pitch]` later frames read back while the view stays there.
    pub fn publish_eased_rotation(&mut self, show: impl FnOnce([f32; 2]) -> [f32; 2]) {
        if let Some(aim) = self.easing.eased_rotation.take() {
            let view = show(aim);
            self.easing.shown_aim = Some(ShownAim { aim, view });
        }
    }

    /// Starts easing toward a server move instead of rewinding or snapping, adopting the
    /// packet's ground flag at once.
    ///
    /// `interpolation` may lengthen Bedrock's default duration but never shorten it. A newer
    /// target replaces one in flight, or waits for it when only the older one must complete.
    /// Returns `false` and changes nothing without local state, for a non-finite target, or
    /// when the target's terrain is not resident, which Bedrock places directly instead of
    /// easing.
    pub fn start_server_movement_lerp(
        &mut self,
        network_position: [f32; 3],
        on_ground: bool,
        interpolation: protocol::ActorInterpolation,
        world: &impl CollisionWorld,
    ) -> bool {
        if !network_position.into_iter().all(f32::is_finite) {
            return false;
        }
        if self.state.is_none() {
            return false;
        }
        let target = Vec3::new(
            f64::from(network_position[0]),
            f64::from(network_position[1] - PLAYER_NETWORK_OFFSET),
            f64::from(network_position[2]),
        );
        if world.ensure_movement_origin(target).is_err() {
            return false;
        }
        self.apply_server_ground(on_ground);
        // Before the replacement, which takes over the aim of an ease still turning it.
        self.easing.settle_aims();
        let position = PositionEase {
            target: network_position,
            remaining: u32::try_from(interpolation.ticks)
                .unwrap_or(u32::MAX)
                .max(client_world::ACTOR_INTERPOLATION_TICKS),
        };
        match &mut self.easing.movement_lerp {
            Some(active)
                if active.must_complete
                    && active.position.remaining > 0
                    && !interpolation.force_completion =>
            {
                active.queued = Some(QueuedEase {
                    position,
                    rotation: None,
                });
            }
            lerp => {
                *lerp = Some(MovementLerp {
                    position,
                    must_complete: interpolation.force_completion,
                    queued: None,
                    rotation: None,
                });
            }
        }
        true
    }
}
