use serde::{Deserialize, Serialize};

use super::{MovementEffects, MovementMode, SimulationError, SneakProfile, VerticalPhysics};
use crate::Vec3;

/// A body height that stays until the pose changes, however the height came about.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeptBody {
    pub height: f64,
    /// Whether the body is in a spin attack, whose start or end sizes it anew.
    pub spinning: bool,
    /// The server sizes the body, so a spin that starts in the tick does not.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub server_sized: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MovementInput {
    /// One released trident, retaining its facing independently of this tick's look.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub riptide: Option<super::RiptideLaunch>,
    /// Spectator travel ignores terrain collision and block contact effects.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub spectator: bool,
    /// Bypasses terrain clipping and block movement slowdowns while preserving
    /// the selected travel physics.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_clip: bool,
    /// Server actor flag that replaces ejection from overlapped blocks with a gentle push.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub push_towards_closest_space: bool,
    /// Independent pose flags request a compact body even when flight owns travel.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub horizontal_pose: bool,
    /// The body size this tick keeps because its pose is the previous one. `None` sizes the
    /// body for its pose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_body: Option<KeptBody>,
    /// The swimming flag, which ability flight keeps and still steers by in water.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub swim_flag: bool,
    /// The swim-or-crawl flag after this tick's pose producers have run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swim_pose_active: Option<bool>,
    pub strafe: f64,
    pub forward: f64,
    pub yaw_degrees: f64,
    pub jumping: bool,
    pub jump_pressed: bool,
    pub sprinting: bool,
    pub sneaking: bool,
    /// Level sneaking dimensions, retained with each tick for deterministic replay.
    #[serde(default, skip_serializing_if = "SneakProfile::is_current")]
    pub sneak_profile: SneakProfile,
    /// Tick-captured authority that disables travel without discarding device input.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub immobile: bool,
    /// The terrain around the player is not loaded, so this tick samples no block: the body
    /// holds its place, velocity, jump delay and last collisions.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub terrain_wait: bool,
    /// Suppresses this tick's travel while jump state and block contacts still update.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skip_travel: bool,
    /// A server move still has to ease the body or its aim in later ticks, so no block nudges it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub eased: bool,
    /// Where the body stood before a server move eased it in this tick. Bedrock reads liquids
    /// there, and the ease clears the speed their current added.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eased_from: Option<Vec3>,
    /// Axes precede item and pose slowdown. False preserves historical
    /// already-processed input clamping; true retains partial-axis magnitude.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub move_vector_is_raw: bool,
    /// Whether the selected item is actively in its consumable-use phase.
    #[serde(default)]
    pub using_consumable: bool,
    /// Effective item-use factor applied once after pose slowdown. None
    /// preserves consumable flags; explicit zero and one are meaningful.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_use_movement_modifier: Option<f64>,
    /// Effective non-sprinting `minecraft:movement` value captured for this
    /// fixed tick, retaining custom/effect speed. Sprint is applied separately
    /// once. Absence selects the vanilla default; zero is valid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub movement_speed: Option<f64>,
    #[serde(default, skip_serializing_if = "MovementEffects::is_empty")]
    pub effects: MovementEffects,
    /// Client-selected locomotion mode; `Walking` runs the oracle-validated path.
    #[serde(default, skip_serializing_if = "is_walking")]
    pub mode: MovementMode,
    /// Mode whose physics this tick runs. A local flight toggle reaches the vertical controls and
    /// hover through `mode` at once but travel only on the next tick; `None` uses `mode`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub travel_mode: Option<MovementMode>,
    /// Look pitch, degrees positive downward. Read by gliding and by the swim
    /// steering that a flyer keeps.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub pitch_degrees: f64,
    /// Tick-captured height of the pose-adjusted eye anchor above the feet. The
    /// caller retains its pose-offset transition in prediction input; absence
    /// leaves the swimming surface guard unspecified for legacy traces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub liquid_attach_height: Option<f64>,
    /// Height of the preceding collision pose at this tick's current feet.
    /// Native liquid sensing runs before pose selection; replay retains this
    /// height while resampling water/lava at the corrected position.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub liquid_contact_height: Option<f64>,
    /// Flow policy is sensed before this tick's flight trigger. Retaining its
    /// preceding flying state keeps toggle ticks and correction replay aligned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub liquid_flow_enabled: Option<bool>,
    /// Effective `minecraft:underwater_movement` current; `None` selects its vanilla default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub underwater_movement_speed: Option<f64>,
    /// Effective `minecraft:lava_movement` current; `None` selects its vanilla default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lava_movement_speed: Option<f64>,
    /// Depth Strider level on the boots; scales water travel toward ground travel.
    #[serde(default, skip_serializing_if = "is_zero_level")]
    pub depth_strider: u8,
    /// Soul Speed level on the boots; replaces the soul sand slowdown.
    #[serde(default, skip_serializing_if = "is_zero_level")]
    pub soul_speed: u8,
    /// Swift Sneak level on the leggings, captured for this tick and replay.
    #[serde(default, skip_serializing_if = "is_zero_level")]
    pub swift_sneak: u8,
    /// Whether the sneak control is held, whatever the pose: flight descends, water sinks and
    /// edges are guarded by the control alone. `None` uses `sneaking`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sneak_control: Option<bool>,
    /// Factor the preceding tick's pose applies to the move vector. `None` derives it from this
    /// tick's `sneaking` and `mode`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pose_speed_factor: Option<f32>,
    /// The input mode's request to descend through a climbable block, as
    /// vanilla's descent action reads it; `None` uses `sneaking`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub descent_request: Option<bool>,
    /// Snow-standing capability (leather boots): powder snow climbs like a
    /// ladder and counts as a block-climber ascending and descending block.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_stand_on_snow: bool,
    /// Ability vertical flight speed (per-tick acceleration scale); `None` selects 1.0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vertical_fly_speed: Option<f64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fly_up_slow: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fly_down_slow: bool,
    /// Creative flight hovers with stronger damping than other flying modes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub creative_flight: bool,
    /// Ability flight speed; `None` selects the vanilla default. Read only when flying.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fly_speed: Option<f64>,
    #[serde(default, skip_serializing_if = "VerticalPhysics::is_default")]
    pub vertical_physics: VerticalPhysics,
    /// An Instabuild glider is holding jump after the glide's first ten ticks,
    /// so the glide input pushes it upward before this tick's travel.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub glide_ascent: bool,
    /// Mobs within [`super::PlayerState::spin_reach`] when the tick ran live. Replay reuses the
    /// count instead of searching for mobs that have moved since.
    #[serde(default, skip_serializing_if = "is_zero_count")]
    pub struck_mobs: u32,
    /// How a rider drives the mob this input moves; absence moves a player.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mount: Option<super::MountTravel>,
}

impl MovementInput {
    pub(super) fn sneak_control(&self) -> bool {
        self.sneak_control.unwrap_or(self.sneaking)
    }

    pub(super) fn travel(&self) -> MovementMode {
        self.travel_mode.unwrap_or(self.mode)
    }

    pub(super) fn flight_controls(&self) -> bool {
        self.mode == MovementMode::Flying
    }

    /// Flight climbs ledges from midair, every other mode has to start on the ground.
    pub(super) fn can_step(&self, grounded: bool) -> bool {
        grounded || self.flight_controls()
    }

    /// Returns the item- and pose-adjusted controls used by the simulator for this input.
    #[must_use]
    pub fn processed_controls(self) -> super::ProcessedControls {
        super::controls::process(self)
    }
}

fn is_walking(mode: &MovementMode) -> bool {
    mode.is_walking()
}

fn is_zero_level(value: &u8) -> bool {
    *value == 0
}

fn is_zero_count(value: &u32) -> bool {
    *value == 0
}

fn is_zero(value: &f64) -> bool {
    *value == 0.0
}

pub(super) fn validate(input: MovementInput) -> Result<(), SimulationError> {
    for (field, value) in [
        ("strafe", input.strafe),
        ("forward", input.forward),
        ("yaw_degrees", input.yaw_degrees),
        ("pitch_degrees", input.pitch_degrees),
    ] {
        if !value.is_finite() {
            return Err(SimulationError::NonFiniteInput { field });
        }
    }
    if input
        .liquid_attach_height
        .is_some_and(|height| !height.is_finite())
    {
        return Err(SimulationError::NonFiniteInput {
            field: "liquid_attach_height",
        });
    }
    if input
        .liquid_contact_height
        .is_some_and(|height| !height.is_finite() || height <= 0.0)
    {
        return Err(SimulationError::InvalidLiquidContactHeight);
    }
    for (field, modifier) in [
        (
            "air_drag_modifier",
            input.vertical_physics.air_drag_modifier,
        ),
        (
            "friction_modifier",
            input.vertical_physics.friction_modifier,
        ),
        ("bounciness", input.vertical_physics.bounciness),
    ] {
        if modifier.is_some_and(|modifier| !modifier.is_finite()) {
            return Err(SimulationError::NonFiniteInput { field });
        }
    }
    if input
        .item_use_movement_modifier
        .is_some_and(|value| !value.is_finite() || value < 0.0)
    {
        return Err(SimulationError::InvalidItemUseMovementModifier);
    }
    if [
        input.movement_speed,
        input.underwater_movement_speed,
        input.lava_movement_speed,
    ]
    .into_iter()
    .flatten()
    .any(|value| !value.is_finite() || value < 0.0)
    {
        return Err(SimulationError::InvalidMovementSpeed);
    }
    if [input.fly_speed, input.vertical_fly_speed]
        .into_iter()
        .flatten()
        .any(|value| !value.is_finite())
        || input.fly_speed.is_some_and(|value| value < 0.0)
    {
        return Err(SimulationError::InvalidMovementSpeed);
    }
    Ok(())
}
