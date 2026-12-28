//! Free height below a box that falls by itself.

use super::{CollisionWorld, WorldQueryError};
use crate::{Aabb, Vec3};

/// The height in blocks that `body` can fall before it lands, at most `reach`, or zero where the
/// world is not readable. Boxes it already overlaps do not hold it.
pub fn free_drop(world: &impl CollisionWorld, body: Aabb, reach: f64) -> f32 {
    let path = Aabb::new(
        body.min - Vec3::new(0.0, reach, 0.0),
        Vec3::new(body.max.x, body.min.y, body.max.z),
    );
    let feet = Vec3::new(
        (body.min.x + body.max.x) * 0.5,
        body.min.y,
        (body.min.z + body.max.z) * 0.5,
    );
    let floors = world
        .ensure_movement_origin(feet)
        .and_then(|()| world.collision_boxes(path));
    let drop: Result<_, WorldQueryError> = floors.map(|floor| {
        floor
            .value
            .iter()
            .filter(|floor| floor.max.y <= body.min.y)
            .map(|floor| body.min.y - floor.max.y)
            .fold(reach, f64::min)
    });
    drop.unwrap_or(0.0) as f32
}
