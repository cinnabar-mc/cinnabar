//! Limits on one tick's move request. They leave the actor's own velocity untouched.

use crate::Vec3;

/// Blocks per tick. A request beyond this, or not a number, on any axis does not move at all.
const MAX_REQUEST_AXIS: f32 = 500.0;
/// Longer requests are shortened to this many blocks along their direction.
const MAX_MOVE_DISTANCE: f32 = 16.0;

/// Turns `velocity` into this tick's move request, returning the original velocity when the
/// request no longer matches it.
pub(super) fn limit_request(
    velocity: &mut Vec3,
    stuck: Option<[f32; 3]>,
    no_clip: bool,
) -> Option<Vec3> {
    let original = *velocity;
    if [original.x, original.y, original.z]
        .into_iter()
        .map(|axis| (axis as f32).abs())
        .any(|axis| axis.is_nan() || axis > MAX_REQUEST_AXIS)
    {
        *velocity = Vec3::ZERO;
    }
    if let Some(multiplier) = stuck {
        super::inside::slow_request(velocity, multiplier);
    }
    // The length limit belongs to collision, which a no-clip move skips.
    if !no_clip {
        let request = [velocity.x as f32, velocity.y as f32, velocity.z as f32];
        let shortened = shorten(request);
        if shortened != request {
            let [x, y, z] = shortened.map(f64::from);
            *velocity = Vec3::new(x, y, z);
        }
    }
    (*velocity != original).then_some(original)
}

/// Divides each axis before scaling it, which decides the last bit.
pub(super) fn shorten(request: [f32; 3]) -> [f32; 3] {
    let length_squared = request.iter().map(|axis| axis * axis).sum::<f32>();
    if length_squared > MAX_MOVE_DISTANCE * MAX_MOVE_DISTANCE {
        let length = length_squared.sqrt();
        request.map(|axis| axis / length * MAX_MOVE_DISTANCE)
    } else {
        request
    }
}
