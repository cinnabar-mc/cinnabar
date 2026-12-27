use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::{depenetration::Depenetration, met_shapes::KeptShapes, raising_floor::RaisingFloor};
use crate::{Aabb, SurfaceResponse, Vec3, WorldCollisionIdentity, WorldQueryError};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlayerState {
    /// Completed ticks in the current spin attack; absence means the pose is inactive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spin_attack_ticks: Option<u8>,
    /// Ticks an ended spin still counts until the next tick clears them.
    #[serde(default, skip_serializing_if = "is_zero_ticks")]
    pub(super) stopped_spin_ticks: u8,
    pub tick: u64,
    pub position: Vec3,
    pub velocity: Vec3,
    pub movement: Vec3,
    /// Requested displacement before collision resolution, retained for controls.
    #[serde(default)]
    pub requested_movement: Vec3,
    pub on_ground: bool,
    /// The body of a mob driven by its rider; absence is a player.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) mount: Option<super::MountBody>,
    /// A swimming mount climbs ledges without standing on the ground.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) climbs_from_liquid: bool,
    /// Whether the latest tick rode a mount. The tick that boards one keeps its velocity.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) seated: bool,
    pub jump_delay: u8,
    /// Vanilla swim-amount blend retained across ticks and replay. Both
    /// the swimming and crawling flags advance it before the jump system.
    #[serde(default)]
    pub swim_amount: f32,
    /// Retained swimming-or-crawling flag observed by the swim-amount blend before
    /// this tick's local swim/pose trigger applies its new choice.
    #[serde(default)]
    pub swim_pose_active: bool,
    /// Axis collisions of the latest move, kept through ticks that do not move.
    /// Traces recorded before this field existed default to no collision.
    #[serde(default)]
    pub collisions: AxisCollisions,
    /// Previous tick's `[pitch, yaw]` in degrees. Glide steering reads the
    /// rotation interpolated from it; absence reads as the current rotation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_rotation: Option<[f32; 2]>,
    /// Resolved faces survive center rounding and deterministic replay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) collision_shape: Option<CollisionShape>,
    /// Fall distance after the previous tick, which this tick's powder snow
    /// collision reads. Replay restores it in history without replacing the live value.
    #[serde(default, skip_serializing_if = "is_zero_distance")]
    pub(super) fall_distance: f32,
    /// Block-climber contact measured after the previous tick's move, which
    /// this tick's descent action, climb jump and gravity read. Like vanilla's
    /// actor flags, it survives placements and corrections until the climber
    /// measures again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) climber: Option<super::scaffolding::ClimberContact>,
    /// Whether the block at the feet cell was climbable after the previous
    /// tick's move (`Actor::onClimbableBlock`), whatever the climbing
    /// direction. Unreadable terrain keeps the last measurement.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) on_climbable: bool,
    #[serde(default, skip_serializing_if = "Depenetration::is_default")]
    pub(super) depenetration: Depenetration,
    /// Slowing blocks touched after the previous tick's move, which this tick's move consumes.
    /// Absence measures them at the start of the tick.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) stuck: Option<super::environment::StuckContact>,
    /// Farmland and mud the preceding move ended on, which lift the body when replaced.
    #[serde(default, skip_serializing_if = "RaisingFloor::is_empty")]
    pub(super) raising_floor: RaisingFloor,
    /// Terrain effects the latest tick met when it first ran.
    #[serde(default, skip_serializing_if = "TickTerrain::is_default")]
    pub(crate) terrain: TickTerrain,
    /// Block shapes the latest tick's move met when it first ran.
    #[serde(skip)]
    pub(crate) kept_shapes: KeptShapes,
    /// Terrain effects the coming tick repeats, set only while it is replayed.
    #[serde(skip)]
    pub(crate) replayed_terrain: Option<TickTerrain>,
}

/// Effects of terrain on one tick that its replays repeat even once the blocks have changed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TickTerrain {
    /// The block that damped the body standing on it.
    pub stood_on: SurfaceResponse,
    /// Height a replaced raising floor lifted the body by before its move.
    pub lift: f64,
    /// Move multiplier of the berry bushes the body ended the tick inside.
    pub bush: Option<[f32; 3]>,
}

impl TickTerrain {
    pub(super) const NONE: Self = Self {
        stood_on: SurfaceResponse::None,
        lift: 0.0,
        bush: None,
    };

    fn is_default(&self) -> bool {
        *self == Self::NONE
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CollisionShape {
    bounds: Aabb,
    position: Vec3,
    height: f64,
}

impl PlayerState {
    /// Makes the coming tick a replay of the one that left `first`.
    pub(crate) fn repeat_terrain(&mut self, first: &Self) {
        self.replayed_terrain = Some(first.terrain);
        self.kept_shapes = first.kept_shapes.clone();
    }

    /// The height the tick keeps, or else the one its pose asks for.
    pub(super) fn hitbox_height(&self, input: super::MovementInput) -> f64 {
        if let Some(mount) = self.mount {
            f64::from(mount.height)
        } else if let Some(kept) = input
            .kept_body
            .filter(|kept| kept.spinning == self.spin_attack_ticks.is_some())
        {
            kept.height
        } else if self.spin_attack_ticks.is_some() || input.horizontal_pose {
            crate::PLAYER_WIDTH
        } else {
            input
                .mode
                .hitbox_height(input.sneaking, input.sneak_profile)
        }
    }
    #[must_use]
    pub const fn new(position: Vec3) -> Self {
        Self {
            spin_attack_ticks: None,
            stopped_spin_ticks: 0,
            tick: 0,
            position,
            velocity: Vec3::ZERO,
            movement: Vec3::ZERO,
            requested_movement: Vec3::ZERO,
            on_ground: false,
            mount: None,
            climbs_from_liquid: false,
            seated: false,
            jump_delay: 0,
            swim_amount: 0.0,
            swim_pose_active: false,
            collisions: AxisCollisions {
                x: false,
                y: false,
                z: false,
            },
            previous_rotation: None,
            collision_shape: None,
            fall_distance: 0.0,
            climber: None,
            on_climbable: false,
            depenetration: Depenetration::NONE,
            stuck: None,
            raising_floor: RaisingFloor::NONE,
            terrain: TickTerrain::NONE,
            kept_shapes: KeptShapes::NONE,
            replayed_terrain: None,
        }
    }

    /// Fall distance after the latest tick, which powder snow's collision reads.
    #[must_use]
    pub const fn fall_distance(&self) -> f32 {
        self.fall_distance
    }

    /// Whether the latest tick ended with a climbable block at the feet cell
    /// (`Actor::onClimbableBlock`), such as a ladder or vine, whether the
    /// player climbs, holds or descends it.
    #[must_use]
    pub fn on_climbable_block(&self) -> bool {
        self.on_climbable
    }

    /// Clears accumulated falling when a movement action starts or stops flight.
    pub fn clear_fall_distance(&mut self) {
        self.fall_distance = 0.0;
    }

    /// Keeps the live fall distance when a spatial correction replaces movement state.
    pub fn keep_fall_distance(&mut self, previous: &Self) {
        self.fall_distance = previous.fall_distance;
    }

    /// Restores the retained fall distance consumed at a replayed input boundary.
    pub fn restore_fall_distance(&mut self, distance: f32) {
        self.fall_distance = distance;
    }

    /// Adopts changed actor contact flags before the next local action and scan.
    pub fn update_climber_contact(
        &mut self,
        inside: Option<bool>,
        over: Option<bool>,
        ascending: Option<bool>,
        over_descending: Option<bool>,
    ) {
        let contact = self.climber.get_or_insert_default();
        contact.inside = inside.unwrap_or(contact.inside);
        contact.over = over.unwrap_or(contact.over);
        contact.ascending = ascending.unwrap_or(contact.ascending);
        contact.over_descending = over_descending.unwrap_or(contact.over_descending);
    }

    /// Keeps `previous`'s block-climber contact through a spatial reset, as
    /// vanilla's corrections and teleports leave the climber's flags untouched.
    pub fn keep_climber_contact(&mut self, previous: &PlayerState) {
        self.climber = previous.climber;
    }

    /// Keeps `previous`'s slowing contact, which a placement leaves for the next move.
    pub fn keep_stuck_contact(&mut self, previous: &PlayerState) {
        self.stuck = previous.stuck;
    }

    /// Whether a slowing block touched after the latest move waits to slow the next one.
    #[must_use]
    pub fn is_slowed(&self) -> bool {
        self.stuck != Some(super::environment::StuckContact::default())
    }

    /// Keeps `previous`'s collision contacts, which only the next move replaces.
    pub fn keep_collisions(&mut self, previous: &PlayerState) {
        self.collisions = previous.collisions;
    }

    pub fn keep_depenetration(&mut self, previous: &PlayerState) {
        self.depenetration = previous.depenetration;
    }

    /// Applies an external placement, rebuilding contact faces even at the same
    /// position. Retained climber contact and body height are kept.
    pub fn set_position(&mut self, position: Vec3) {
        self.position = position;
        if let Some(shape) = self.collision_shape {
            self.reset_collision_box(shape.height);
        }
    }

    /// Keeps `previous`'s body height, which a placement leaves for the next move to change.
    pub fn keep_body_height(&mut self, previous: &PlayerState) {
        if let Some(shape) = previous.collision_shape {
            self.reset_collision_box(shape.height);
        }
    }

    /// Height of the box the preceding tick left behind.
    ///
    /// Liquid sensing and pistons run before a pose change reshapes the box. A body that never
    /// moved takes `pose_height` at once.
    pub(super) fn moving_height(&self, pose_height: f64) -> f64 {
        self.collision_shape
            .map_or(pose_height, |shape| shape.height)
    }

    /// Rebuilds the box around the position when the pose changed its height.
    ///
    /// Recentering is observable: it discards the rounding the moved faces had accumulated.
    pub(super) fn reshape_collision_box(&mut self, height: f64) {
        if self
            .collision_shape
            .is_some_and(|shape| shape.height as f32 != height as f32)
        {
            self.reset_collision_box(height);
        }
    }

    /// Resizes the body on foot to a height the server set.
    pub fn resize_body(&mut self, height: f64) {
        if self.mount.is_none() {
            self.reshape_collision_box(height);
        }
    }

    fn reset_collision_box(&mut self, height: f64) {
        self.retain_collision_box(self.standing_box(height), height);
    }

    /// Height of the ledges the body climbs without jumping. A mount on a block that weakens
    /// jumps climbs no higher than a player.
    pub(super) fn step_height(&self, weak_jump: bool) -> f64 {
        if self.mount.is_some() && !weak_jump {
            super::mount::MOUNT_STEP_HEIGHT
        } else {
            super::STEP_HEIGHT
        }
    }

    /// Width of the body.
    pub(super) fn body_width(&self) -> f64 {
        self.mount
            .map_or(crate::PLAYER_WIDTH, |mount| f64::from(mount.width))
    }

    /// The body's box rebuilt around its position.
    pub(super) fn standing_box(&self, height: f64) -> Aabb {
        Aabb::standing_at(self.position, self.body_width(), height)
    }

    /// Returns retained contact faces, rebuilding after a position correction.
    pub(super) fn collision_box(&self, height: f64) -> Aabb {
        let Some(shape) = self
            .collision_shape
            .filter(|shape| shape.position == self.position.rounded())
        else {
            return self.standing_box(height);
        };
        let mut bounds = shape.bounds;
        if shape.height as f32 != height as f32 {
            bounds.max.y = f64::from(bounds.min.y as f32 + height as f32);
        }
        bounds
    }

    /// Records the resolved box independently of its rounded feet center.
    pub(super) fn retain_collision_box(&mut self, bounds: Aabb, height: f64) {
        self.collision_shape = Some(CollisionShape {
            bounds: Aabb::new(bounds.min.rounded(), bounds.max.rounded()),
            position: self.position.rounded(),
            height,
        });
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AxisCollisions {
    pub x: bool,
    pub y: bool,
    pub z: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MovementEnvironment {
    pub on_climbable: bool,
    pub in_water: bool,
    pub in_lava: bool,
    pub in_cobweb: bool,
    pub in_powder_snow: bool,
    /// Scaffolding at the feet layer (`InScaffolding`).
    pub in_scaffolding: bool,
    /// Scaffolding at the layer below the feet (`OverScaffolding`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub over_scaffolding: bool,
    /// A climbable block at the feet layer (`InAscendingBlock`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub in_ascending_block: bool,
    /// A climbable block at the layer below the feet (`OverDescendingBlock`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub over_descending_block: bool,
    /// This tick's descent through a climbable block (`DescendThroughBlock`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub descending_through_block: bool,
    /// No block-climber contact is known: a spectator tick, or unreadable
    /// terrain with no contact retained from earlier ticks.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub climber_unsampled: bool,
    pub horizontal_speed_factor: f64,
    pub vertical_speed_factor: f64,
    pub surface_response: SurfaceResponse,
}

impl Default for MovementEnvironment {
    fn default() -> Self {
        Self {
            on_climbable: false,
            in_water: false,
            in_lava: false,
            in_cobweb: false,
            in_powder_snow: false,
            in_scaffolding: false,
            over_scaffolding: false,
            in_ascending_block: false,
            over_descending_block: false,
            descending_through_block: false,
            climber_unsampled: false,
            horizontal_speed_factor: 1.0,
            vertical_speed_factor: 1.0,
            surface_response: SurfaceResponse::None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TickResult {
    pub tick: u64,
    pub position: Vec3,
    pub velocity: Vec3,
    pub movement: Vec3,
    pub collisions: AxisCollisions,
    pub on_ground: bool,
    pub environment: MovementEnvironment,
    pub world_identity: WorldCollisionIdentity,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SimulationError {
    #[error("player state field {field} is not finite")]
    NonFiniteState { field: &'static str },
    #[error("movement input field {field} is not finite")]
    NonFiniteInput { field: &'static str },
    #[error("movement speed authority must be finite and nonnegative")]
    InvalidMovementSpeed,
    #[error("swim amount must be finite and within [0, 1]")]
    InvalidSwimAmount,
    #[error("liquid contact height must be finite and positive")]
    InvalidLiquidContactHeight,
    #[error("item-use movement modifier must be finite and within [0, 1]")]
    InvalidItemUseMovementModifier,
    #[error(transparent)]
    World(#[from] WorldQueryError),
    #[error("movement tick overflow")]
    TickOverflow,
}

fn is_zero_ticks(value: &u8) -> bool {
    *value == 0
}

/// Omits a zero fall distance from serialized states.
fn is_zero_distance(value: &f32) -> bool {
    *value == 0.0
}

pub(super) fn validate(state: &PlayerState) -> Result<(), SimulationError> {
    if let Some(shape) = state.collision_shape {
        if !shape.bounds.min.is_finite()
            || !shape.bounds.max.is_finite()
            || !shape.position.is_finite()
            || !shape.height.is_finite()
        {
            return Err(SimulationError::NonFiniteState {
                field: "collision_shape",
            });
        }
        crate::world::validate_collision_query(shape.bounds)?;
    }
    if !state.fall_distance.is_finite() {
        return Err(SimulationError::NonFiniteState {
            field: "fall_distance",
        });
    }
    if !state.swim_amount.is_finite() || !(0.0..=1.0).contains(&state.swim_amount) {
        return Err(SimulationError::InvalidSwimAmount);
    }
    for (field, value) in [
        ("position", state.position),
        ("velocity", state.velocity),
        ("movement", state.movement),
        ("requested_movement", state.requested_movement),
    ] {
        if !value.is_finite() {
            return Err(SimulationError::NonFiniteState { field });
        }
    }
    let min_position = f64::from(i32::MIN) + 2.0;
    let max_position = f64::from(i32::MAX) - 2.0;
    if [state.position.x, state.position.y, state.position.z]
        .into_iter()
        .any(|value| value < min_position || value > max_position)
    {
        return Err(WorldQueryError::CoordinateOutOfRange.into());
    }
    Ok(())
}
