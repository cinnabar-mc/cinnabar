//! Camera bounds shared by native and guest code.

/// Maximum accumulated camera change per axis in one callback, in radians.
pub const MAX_CAMERA_DELTA_RADIANS: f32 = 0.25;
/// Camera rig bounds: |right| and up/down offset, boom length, |roll| and |FOV change|.
pub const MAX_RIG_SIDE_BLOCKS: f32 = 2.0;
pub const MAX_RIG_VERTICAL_BLOCKS: f32 = 2.0;
pub const MAX_RIG_BACK_BLOCKS: f32 = 8.0;
pub const MAX_RIG_ROLL_RADIANS: f32 = 0.6;
pub const MAX_RIG_FOV_DELTA_DEGREES: f32 = 30.0;
/// Largest absolute roll or pitch a current-frame view tilt adds, in degrees.
pub const MAX_VIEW_TILT_DEGREES: f32 = 90.0;
/// Bounds of `camera.hand-motion.swing-speed`.
pub const MIN_HAND_SWING_SPEED: f32 = 0.25;
pub const MAX_HAND_SWING_SPEED: f32 = 4.0;
/// Lower bounds for current-frame FOV and routed look multipliers; their upper bound is 1.
pub const MIN_VIEW_FOV_SCALE: f32 = 0.1;
pub const MIN_VIEW_LOOK_SCALE: f32 = 0.05;
