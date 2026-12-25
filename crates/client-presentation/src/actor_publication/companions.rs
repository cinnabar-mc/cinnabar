//! World collision adapter and per-wearer pose smoothing for ground cosmetics.
use glam::{Mat4, Quat, Vec3};
use render_model::{ActorRigSubmission, RenderBoneTransform, hats};
use sim::CollisionWorld;
use std::{cell::RefCell, ops::ControlFlow, sync::Arc};

#[derive(Default)]
pub(super) struct State {
    follower: hats::companion::Follower,
    pose: Arc<[RenderBoneTransform]>,
    lifetime: Option<(u64, i32, u64, u64)>,
    scanned: sim::ColliderCache,
}

/// How far a terrain scan reaches past the query that needs it. Wider scans last a running
/// companion longer, but every later query filters more colliders.
const REACH: sim::Vec3 = sim::Vec3::new(1.5, 1.25, 1.5);

/// The world as one companion queries it, through the terrain it already scanned.
struct Nearby<'a> {
    world: &'a sim::PaletteWorld<'a>,
    scanned: RefCell<&'a mut sim::ColliderCache>,
}

impl CollisionWorld for Nearby<'_> {
    fn collision_boxes(
        &self,
        query: sim::Aabb,
    ) -> Result<sim::CollisionQuery<Vec<sim::Aabb>>, sim::WorldQueryError> {
        self.world.collision_boxes(query)
    }

    fn visit_colliders(
        &self,
        query: sim::Aabb,
        visitor: &mut dyn FnMut(sim::Aabb) -> ControlFlow<()>,
    ) -> Result<(), sim::WorldQueryError> {
        let mut scanned = self.scanned.borrow_mut();
        self.world
            .visit_colliders_cached(query, REACH, &mut scanned, visitor)
    }
}

type Frame = ([[f32; 4]; 3], Arc<[RenderBoneTransform]>);

impl State {
    /// Retains movement across body pose and perspective resets, but not actor lifetimes.
    fn retain_owner(&mut self, body: &render_model::ActorRigRenderInput) {
        let lifetime = (
            body.identity.session_id,
            body.identity.dimension,
            body.identity.runtime_id,
            body.identity.spawn_revision.get(),
        );
        if self.lifetime != Some(lifetime) {
            *self = Self {
                lifetime: Some(lifetime),
                ..Default::default()
            };
        }
    }

    /// Resolves an independent world placement against current authoritative block shapes.
    pub(super) fn advance(
        &mut self,
        item: cosmetics::Item,
        body: &ActorRigSubmission,
        _yaw: f32,
        seconds: f32,
        world: &sim::PaletteWorld<'_>,
    ) -> Option<Frame> {
        self.retain_owner(&body.input);
        let world = Nearby {
            world,
            scanned: RefCell::new(&mut self.scanned),
        };
        let model = hats::rig(item);
        let rig = model.companion()?;
        let owner = hats::cloth::placement(body.world_from_actor).transform_point3(Vec3::ZERO);
        let owner_heading = body.world_from_actor[0][2].atan2(-body.world_from_actor[2][2]);
        let result = self.follower.advance(
            rig,
            owner,
            owner_heading,
            seconds,
            |feet, rise, drop| floor(&world, feet, rise, drop),
            |feet, yaw, delta| clip_body_motion(&world, feet, yaw, delta, rig.clearance()),
            |feet, yaw| clear_body(&world, feet, yaw, rig.clearance()),
        );
        if let Some(feet) = self.follower.position() {
            tracing::trace!(
                target: "cinnabar::companion",
                dt = seconds,
                owner_x = owner.x, owner_y = owner.y, owner_z = owner.z, owner_yaw = owner_heading,
                feet_x = feet.x, feet_y = feet.y, feet_z = feet.z,
                visible = result.is_some(),
                yaw = result.as_ref().map(|frame| frame.yaw), gait = ?result.as_ref().map(|frame| frame.pose.gait),
                body_clear = result.as_ref().is_some_and(|frame| clear_body(&world, feet, frame.yaw, rig.clearance())),
                "companion motion"
            );
        }
        let frame = result?;
        let current = model.companion_pose(frame.pose);
        let weight = 1.0 - (-18.0 * seconds.max(0.0)).exp();
        let smoothed: Arc<[RenderBoneTransform]> = current
            .iter()
            .enumerate()
            .map(|(index, current)| {
                let Some(previous) = self.pose.get(index) else {
                    return *current;
                };
                let mut pose = *current;
                pose.rotation = Quat::from_array(previous.rotation)
                    .slerp(Quat::from_array(current.rotation), weight)
                    .to_array();
                for axis in 0..3 {
                    pose.translation_scale[axis] = previous.translation_scale[axis]
                        + (current.translation_scale[axis] - previous.translation_scale[axis])
                            * weight;
                }
                pose
            })
            .collect();
        self.pose = Arc::clone(&smoothed);
        let placement = Mat4::from_rotation_translation(
            Quat::from_rotation_y(std::f32::consts::PI - frame.yaw),
            frame.feet,
        );
        let cols = placement.to_cols_array_2d();
        Some((
            [0, 1, 2].map(|row| [cols[0][row], cols[1][row], cols[2][row], cols[3][row]]),
            smoothed,
        ))
    }
}

/// Finds a support top intersecting the collision footprint with room for the companion above it.
/// Unknown chunks remain unavailable rather than becoming safe ground.
fn floor(world: &impl CollisionWorld, feet: Vec3, rise: f32, drop: f32) -> Option<f32> {
    let vector = |p: Vec3| sim::Vec3::new(f64::from(p.x), f64::from(p.y), f64::from(p.z));
    let min = feet - Vec3::new(RADIUS, drop + 0.01, RADIUS);
    let max = feet + Vec3::new(RADIUS, rise + HEIGHT + 0.01, RADIUS);
    let boxes = colliders(world, sim::Aabb::new(vector(min), vector(max)))?;
    let mut below = f32::INFINITY;
    loop {
        let y = boxes
            .iter()
            .map(|bounds| bounds.max.y as f32)
            .filter(|&y| y < below && y <= feet.y + rise + 0.001 && y >= feet.y - drop - 0.001)
            .max_by(f32::total_cmp)?;
        let body = sim::Aabb::new(
            vector(Vec3::new(min.x, y + 0.001, min.z)),
            vector(Vec3::new(max.x, y + HEIGHT, max.z)),
        );
        if !boxes.iter().any(|bounds| bounds.intersects(body)) {
            return Some(y);
        }
        below = y;
    }
}

/// Collects the colliders meeting `query`, or nothing when its terrain is unavailable.
fn colliders(world: &impl CollisionWorld, query: sim::Aabb) -> Option<Vec<sim::Aabb>> {
    let mut found = Vec::new();
    world
        .visit_colliders(query, &mut |bounds| {
            found.push(bounds);
            ControlFlow::Continue(())
        })
        .ok()?;
    Some(found)
}

#[cfg(test)]
mod tests;

/// Horizontal half-width and standing body height used by support and sweep queries.
const RADIUS: f32 = 0.23;
const HEIGHT: f32 = 0.85;

/// Clips the actual airborne body against floor, wall and ceiling collision shapes.
#[cfg(test)]
fn clip_motion(world: &impl CollisionWorld, feet: Vec3, delta: Vec3) -> Vec3 {
    clip_body_motion(world, feet, 0.0, delta, &[])
}

/// Sweeps the support body together with all protruding animated body sections.
fn clip_body_motion(
    world: &impl CollisionWorld,
    feet: Vec3,
    yaw: f32,
    delta: Vec3,
    sections: &[hats::companion::Clearance],
) -> Vec3 {
    let vector = |p: Vec3| sim::Vec3::new(f64::from(p.x), f64::from(p.y), f64::from(p.z));
    let mut bodies = collision_bodies(feet, yaw, sections);
    let movement = vector(delta);
    let query = enclosing(&bodies).swept(movement).grown(0.001);
    let Some(boxes) = colliders(world, query) else {
        return Vec3::ZERO;
    };
    let mut result = sim::Vec3::ZERO;
    for axis in [0, 1, 2] {
        if movement[axis] == 0.0 {
            continue;
        }
        let mut step = sim::Vec3::ZERO;
        step[axis] = movement[axis];
        for body in &bodies {
            for bounds in &boxes {
                if body.intersects(*bounds) {
                    // Changed terrain may overlap an existing body. Permit bounded escape
                    // without increasing its intersection with any of the changed shapes.
                    let overlap = |body: sim::Aabb| {
                        let min = body.min.component_max(bounds.min);
                        let max = body.max.component_min(bounds.max);
                        (max.x - min.x).max(0.0)
                            * (max.y - min.y).max(0.0)
                            * (max.z - min.z).max(0.0)
                    };
                    if overlap(body.translated(step)) > overlap(*body) + 1e-8 {
                        step[axis] = 0.0;
                    }
                } else {
                    // Sweeps own only their selected axis, including near touching faces.
                    step[axis] = body.clip_against(*bounds, step)[axis];
                }
            }
        }
        for body in &mut bodies {
            *body = body.translated(step);
        }
        result += step;
    }
    Vec3::new(result.x as f32, result.y as f32, result.z as f32)
}

/// Builds the support body first, followed by the model's protruding clearance sections.
fn collision_bodies(
    feet: Vec3,
    yaw: f32,
    sections: &[hats::companion::Clearance],
) -> Vec<sim::Aabb> {
    let vector = |p: Vec3| sim::Vec3::new(f64::from(p.x), f64::from(p.y), f64::from(p.z));
    let mut bodies = Vec::with_capacity(sections.len() + 1);
    bodies.push(sim::Aabb::new(
        vector(feet - Vec3::new(RADIUS, 0.0, RADIUS)),
        vector(feet + Vec3::new(RADIUS, HEIGHT, RADIUS)),
    ));
    let rotation = Quat::from_rotation_y(std::f32::consts::PI - yaw);
    for section in sections {
        let centre = feet + rotation * Vec3::new(section.centre[0], 0.0, section.centre[1]);
        bodies.push(sim::Aabb::new(
            vector(centre + Vec3::new(-section.radius, section.bottom, -section.radius)),
            vector(centre + Vec3::new(section.radius, section.top, section.radius)),
        ));
    }
    bodies
}

/// The smallest box around every body.
fn enclosing(bodies: &[sim::Aabb]) -> sim::Aabb {
    bodies.iter().skip(1).fold(bodies[0], |whole, body| {
        sim::Aabb::new(
            whole.min.component_min(body.min),
            whole.max.component_max(body.max),
        )
    })
}

/// Rejects standing destinations where any body section is embedded in a block.
fn clear_body(
    world: &impl CollisionWorld,
    feet: Vec3,
    yaw: f32,
    sections: &[hats::companion::Clearance],
) -> bool {
    let bodies = collision_bodies(feet, yaw, sections);
    let embeds = |query: sim::Aabb, bodies: &[sim::Aabb]| {
        let mut embedded = false;
        let scan = world.visit_colliders(query, &mut |bounds| {
            embedded = bodies.iter().any(|body| bounds.intersects(*body));
            if embedded {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        scan.map(|()| embedded)
    };
    match embeds(enclosing(&bodies), &bodies) {
        Ok(embedded) => !embedded,
        // Terrain between the sections may be unavailable without touching any of them.
        Err(_) => bodies
            .iter()
            .all(|body| embeds(*body, std::slice::from_ref(body)) == Ok(false)),
    }
}

/// Samples the companion's own ground and upper body, identically in every perspective.
pub(super) fn lighting(
    placement: [[f32; 4]; 3],
    mut sample: impl FnMut([f32; 3]) -> Option<(u8, u8)>,
) -> u32 {
    let feet = placement.map(|row| row[3]);
    let bottom = sample([feet[0], feet[1] + 0.01, feet[2]]);
    let top = sample([feet[0], feet[1] + HEIGHT + 0.01, feet[2]]);
    let light = match (bottom, top) {
        (Some(a), Some(b)) => Some((a.0.max(b.0), a.1.max(b.1))),
        (a, b) => a.or(b),
    };
    light.map_or(0, |(block, sky)| render_model::pack_actor_light(block, sky))
}
