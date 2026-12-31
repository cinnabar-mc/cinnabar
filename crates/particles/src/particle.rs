//! Per-particle state and its per-tick update: curves, motion, collision, kill conditions.

use std::sync::Arc;

use super::{
    def::{Curve, CurveKind, DynamicMotion, ParametricMotion},
    emitter::{Emitter, EventSource, Outputs, transform},
    molang::{Program, Queries, Rng, V_PARTICLE_AGE, Variables},
    world::{CollisionBoxes, Fluid, ParticleWorld},
};

/// The built-ins plus four authored variables fit in the particle itself.
const INLINE_SLOTS: usize = 16;

#[derive(Clone)]
pub(super) enum ParticleVars {
    Inline([f32; INLINE_SLOTS], u8),
    Heap(Vec<f32>),
}

impl ParticleVars {
    /// Copies emitter variables once, including any unassigned slots.
    pub(super) fn copy_from(values: &[f32]) -> Self {
        if values.len() > INLINE_SLOTS {
            return Self::Heap(values.to_vec());
        }
        let mut slots = [f32::NAN; INLINE_SLOTS];
        slots[..values.len()].copy_from_slice(values);
        Self::Inline(slots, values.len() as u8)
    }
}

impl std::ops::Deref for ParticleVars {
    type Target = [f32];

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Inline(values, len) => &values[..usize::from(*len)],
            Self::Heap(values) => values,
        }
    }
}

impl Variables for ParticleVars {
    fn set(&mut self, slot: u16, value: f32) {
        match self {
            Self::Inline(values, len) if usize::from(slot) < INLINE_SLOTS => {
                *len = (*len).max(slot as u8 + 1);
                values[usize::from(slot)] = value;
            }
            Self::Inline(..) => {
                let mut values = self.to_vec();
                values.set(slot, value);
                *self = Self::Heap(values);
            }
            Self::Heap(values) => values.set(slot, value),
        }
    }
}

#[cfg(test)]
#[test]
fn variable_spill_preserves_nan_gaps_and_the_emitter_copy() {
    let emitter = [2.0; 12];
    let (mut vars, allocations) = test_alloc::count(|| ParticleVars::copy_from(&emitter));
    assert_eq!(allocations, 0);
    vars.set(15, 8.0);
    vars.set(0, -3.0);
    assert!(matches!(vars, ParticleVars::Inline(..)));
    vars.set(255, 1.0);
    assert_eq!(emitter[0], 2.0);
    assert_eq!((vars[0], vars[15], vars[255]), (-3.0, 8.0, 1.0));
    assert!(
        vars[12..15]
            .iter()
            .chain(&vars[16..255])
            .all(|v| v.is_nan())
    );
    let copy = ParticleVars::copy_from(&vars);
    assert_eq!(copy[255], 1.0);
}

pub struct Particle {
    /// World position, or emitter-local when the effect uses local-space positions.
    pub pos: [f32; 3],
    /// What 32-bit rounding took from `pos`. Motion continues from their sum, because a frame's
    /// step can be smaller than the spacing of 32-bit positions far from the origin.
    pub remainder: [f32; 3],
    pub vel: [f32; 3],
    pub age: f32,
    pub lifetime: f32,
    /// Degrees.
    pub rotation: f32,
    pub rotation_rate: f32,
    pub vars: ParticleVars,
    pub plane_side: f32,
    pub timeline_next: usize,
    pub travelled: f32,
    pub travel_next: usize,
    /// Consumed occurrences of each looping travel event, including refused scheduling.
    pub loop_counts: Vec<u32>,
    /// Prefix of looping definitions scanned during the previous particle update.
    pub loop_scanned: usize,
}

impl Particle {
    #[must_use]
    pub fn new(pos: [f32; 3], vel: [f32; 3], lifetime: f32, vars: ParticleVars) -> Self {
        Self {
            pos,
            remainder: [0.0; 3],
            vel,
            age: 0.0,
            lifetime,
            rotation: 0.0,
            rotation_rate: 0.0,
            vars,
            plane_side: 0.0,
            timeline_next: 0,
            travelled: 0.0,
            travel_next: 0,
            loop_counts: Vec::new(),
            loop_scanned: 0,
        }
    }
}

/// `position` before 32-bit rounding took `remainder` from it.
pub(super) fn exact(position: [f32; 3], remainder: [f32; 3]) -> [f64; 3] {
    std::array::from_fn(|axis| f64::from(position[axis]) + f64::from(remainder[axis]))
}

/// `exact` rounded to 32 bits, and what that rounding took away.
fn split(exact: [f64; 3]) -> ([f32; 3], [f32; 3]) {
    let rounded = exact.map(|value| value as f32);
    let remainder = std::array::from_fn(|axis| (exact[axis] - f64::from(rounded[axis])) as f32);
    (rounded, remainder)
}

/// `position + remainder + offset`, rounded to 32 bits, and what that rounding took away.
pub(super) fn offset_exact(
    position: [f32; 3],
    remainder: [f32; 3],
    offset: [f32; 3],
) -> ([f32; 3], [f32; 3]) {
    let from = exact(position, remainder);
    split(std::array::from_fn(|axis| {
        from[axis] + f64::from(offset[axis])
    }))
}

/// `end - start`, each a rounded position with what that rounding took away.
pub(super) fn span_exact(start: ([f32; 3], [f32; 3]), end: ([f32; 3], [f32; 3])) -> [f32; 3] {
    let (start, end) = (exact(start.0, start.1), exact(end.0, end.1));
    std::array::from_fn(|axis| (end[axis] - start[axis]) as f32)
}

/// Smaller authored direction vectors do not define a stable orientation.
const PARAMETRIC_DIRECTION_MIN_LENGTH: f32 = 1e-4;

const CONTACT_EPSILON: f64 = 1e-4;

pub(super) fn eval3(
    programs: &[Program; 3],
    vars: &mut ParticleVars,
    rng: &mut Rng,
    queries: &Queries,
) -> [f32; 3] {
    [
        programs[0].eval(vars, rng, queries),
        programs[1].eval(vars, rng, queries),
        programs[2].eval(vars, rng, queries),
    ]
}

/// Evaluates a definition curve at normalized position `t`.
pub(super) fn curve_value(curve: &Curve, t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let nodes = &curve.nodes;
    match curve.kind {
        CurveKind::Linear => {
            if nodes.len() < 2 {
                return nodes.first().copied().unwrap_or(0.0);
            }
            let x = t * (nodes.len() - 1) as f32;
            let i = (x.floor() as usize).min(nodes.len() - 2);
            let f = x - i as f32;
            nodes[i] + (nodes[i + 1] - nodes[i]) * f
        }
        CurveKind::Bezier => {
            if nodes.len() < 4 {
                return nodes.first().copied().unwrap_or(0.0);
            }
            let u = 1.0 - t;
            u * u * u * nodes[0]
                + 3.0 * u * u * t * nodes[1]
                + 3.0 * u * t * t * nodes[2]
                + t * t * t * nodes[3]
        }
        CurveKind::CatmullRom => {
            if nodes.len() < 4 {
                return nodes.first().copied().unwrap_or(0.0);
            }
            let x = t * (nodes.len() - 3) as f32;
            let i = (x.floor() as usize).min(nodes.len() - 4);
            let f = x - i as f32;
            let (p0, p1, p2, p3) = (nodes[i], nodes[i + 1], nodes[i + 2], nodes[i + 3]);
            0.5 * (2.0 * p1
                + (p2 - p0) * f
                + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * f * f
                + (3.0 * p1 - p0 - 3.0 * p2 + p3) * f * f * f)
        }
        CurveKind::BezierChain => {
            let chain = &curve.chain;
            let (Some(first), Some(last)) = (chain.first(), chain.last()) else {
                return 0.0;
            };
            if t <= first.0 {
                return first.1;
            }
            if t >= last.0 {
                return last.1;
            }
            let i = chain.partition_point(|node| node.0 <= t).saturating_sub(1);
            let ((t0, v0, s0), (t1, v1, s1)) = (chain[i], chain[(i + 1).min(chain.len() - 1)]);
            let dt = (t1 - t0).max(1e-6);
            let f = (t - t0) / dt;
            let (f2, f3) = (f * f, f * f * f);
            (2.0 * f3 - 3.0 * f2 + 1.0) * v0
                + (f3 - 2.0 * f2 + f) * dt * s0
                + (-2.0 * f3 + 3.0 * f2) * v1
                + (f3 - f2) * dt * s1
        }
    }
}

pub(super) fn eval_curves(
    curves: &[Curve],
    vars: &mut ParticleVars,
    rng: &mut Rng,
    queries: &Queries,
) {
    for curve in curves {
        let range = curve.range.eval(vars, rng, queries);
        let input = curve.input.eval(vars, rng, queries);
        let t = if range.abs() < 1e-6 {
            0.0
        } else {
            input / range
        };
        vars.set(curve.slot, curve_value(curve, t));
    }
}

/// Dynamic motion integrates velocity before advancing position.
fn integrate(velocity: f32, acceleration: f32, drag: f32, dt: f32) -> (f32, f32) {
    let velocity = if drag.abs() <= f32::EPSILON {
        velocity + acceleration * dt
    } else {
        let growth = (drag * dt).exp();
        if growth >= f32::MAX {
            0.0
        } else {
            let terminal = acceleration / drag;
            (terminal * growth + (velocity - terminal)) / growth
        }
    };
    (velocity, velocity * dt)
}

/// Where a particle of radius `r` touches the two faces of `b` on `axis`. These are 32-bit
/// positions, so a particle resting on a face has no remainder there and is not inside the box.
fn contacts(b: &[f32; 6], axis: usize, r: f32) -> [f64; 2] {
    [b[axis] - r, b[axis + 3] + r].map(f64::from)
}

/// Whether a particle of radius `r` centred at `c` reaches between the faces of `b` on `axis`.
fn overlaps(b: &[f32; 6], axis: usize, c: [f64; 3], r: f32) -> bool {
    let [min, max] = contacts(b, axis, r);
    c[axis] > min + CONTACT_EPSILON && c[axis] < max - CONTACT_EPSILON
}

/// Sweeps the particle's step from `start`, its previous exact position, axis by axis against
/// solid boxes; returns the impact speed on contact.
fn resolve_collision(
    particle: &mut Particle,
    start: [f64; 3],
    radius: f32,
    restitution: f32,
    world: &dyn ParticleWorld,
    boxes: &mut CollisionBoxes<'_>,
) -> Option<f32> {
    boxes.clear();
    let end = exact(particle.pos, particle.remainder);
    let reach = f64::from(radius);
    // Round outward so that a box the particle only just reaches is not left out.
    let min = std::array::from_fn(|i| ((start[i].min(end[i]) - reach) as f32).next_down());
    let max = std::array::from_fn(|i| ((start[i].max(end[i]) + reach) as f32).next_up());
    world.sweep_boxes(min, max, boxes);
    match boxes.as_slice() {
        [] => None,
        [b] => resolve_contacts(
            particle,
            start,
            end,
            radius,
            restitution,
            std::iter::once(b),
        ),
        many => resolve_contacts(particle, start, end, radius, restitution, many.iter()),
    }
}

/// A single contact uses the same clipping arithmetic without a variable-length inner loop.
#[inline]
fn resolve_contacts<'a>(
    particle: &mut Particle,
    start: [f64; 3],
    end: [f64; 3],
    radius: f32,
    restitution: f32,
    boxes: impl ExactSizeIterator<Item = &'a [f32; 6]> + Clone,
) -> Option<f32> {
    let mut current = start;
    let mut impact: Option<f32> = None;
    for [axis, u, v] in [[1, 0, 2], [0, 1, 2], [2, 0, 1]] {
        let target = end[axis];
        if axis != 1 && target == start[axis] {
            current[axis] = target;
            continue;
        }
        let mut limit = target;
        for b in boxes.clone() {
            if !overlaps(b, u, current, radius) || !overlaps(b, v, current, radius) {
                continue;
            }
            let [near, far] = contacts(b, axis, radius);
            // The first pass still has the complete starting position. Reject containment
            // before committing any of the candidate floor contacts.
            if axis == 1
                && start[axis] > near + CONTACT_EPSILON
                && start[axis] < far - CONTACT_EPSILON
            {
                return None;
            }
            if target > start[axis] {
                if near < limit && near >= start[axis] - CONTACT_EPSILON {
                    limit = near;
                }
            } else if target < start[axis] && far > limit && far <= start[axis] + CONTACT_EPSILON {
                limit = far;
            }
        }
        current[axis] = limit;
        if limit != target {
            let speed = particle.vel[axis].abs();
            impact = Some(impact.map_or(speed, |best| best.max(speed)));
            particle.vel[axis] = -particle.vel[axis] * restitution;
            // No remaining axis can overlap the only box after reaching its face.
            if boxes.len() == 1 && end.iter().all(|v| v.is_finite()) {
                current = end;
                current[axis] = limit;
                break;
            }
        }
    }
    (particle.pos, particle.remainder) = split(current);
    impact
}

/// The block that holds `position` before 32-bit rounding took `remainder` from it. Like a contact,
/// a position a hair below a face lies on it, so noise never puts an effect on the ground into the
/// block below.
pub(super) fn cell(position: [f32; 3], remainder: [f32; 3]) -> [i32; 3] {
    exact(position, remainder).map(|value| (value + CONTACT_EPSILON).floor() as i32)
}

impl Emitter {
    /// Advances every particle by `dt` seconds, firing events into `output`.
    pub fn update_particles(
        &mut self,
        dt: f32,
        world: &dyn ParticleWorld,
        boxes: &mut Vec<[f32; 6]>,
        output: &mut Outputs,
    ) {
        // Actor-bound emitters keep the actor's water fact rather than their locator's cell.
        if self.def.reads_in_water && self.actor_attachment.is_none() {
            let fluid = world.fluid(cell(self.pos, self.remainder));
            self.queries.is_in_water = f32::from(fluid == Fluid::Water);
        }
        if self.particles.is_empty() {
            return;
        }
        let mut boxes = CollisionBoxes::new(boxes);
        let def = Arc::clone(&self.def);
        let local = def.emitter.local_position;
        let checks_blocks =
            !def.particle.expire_if_not_in.is_empty() || !def.particle.expire_if_in.is_empty();
        let has_events = !def.particle.timeline.is_empty()
            || !def.particle.travel_events.is_empty()
            || !def.particle.looping_travel_events.is_empty()
            || !def.particle.expiration_events.is_empty();
        let mut last_block = None;
        let (origin, basis, queries) = (self.pos, self.basis, &self.queries);
        let origin_remainder = self.remainder;
        let mut particles = std::mem::take(&mut self.particles);
        // Event names borrow the definition; firing them must not allocate per particle.
        let mut pending: Vec<(&str, EventSource)> = Vec::new();
        let rng = &mut self.rng;
        particles.retain_mut(|p| {
            let previous_travelled = p.travelled;
            let previously_scanned = std::mem::take(&mut p.loop_scanned);
            p.age += dt;
            p.vars.set(V_PARTICLE_AGE, p.age);
            eval_curves(&def.curves, &mut p.vars, rng, queries);
            if let Some(update) = &def.particle.per_update {
                update.eval(&mut p.vars, rng, queries);
            }
            let start = exact(p.pos, p.remainder);
            if let Some(DynamicMotion {
                acceleration,
                drag,
                rotation_acceleration,
                rotation_drag,
            }) = def.particle.dynamic.as_deref()
            {
                let acc = eval3(acceleration, &mut p.vars, rng, queries);
                let drag = drag.eval(&mut p.vars, rng, queries);
                let mut shifts = [0.0f32; 3];
                for (axis, acceleration) in acc.into_iter().enumerate() {
                    let (velocity, shift) = integrate(p.vel[axis], acceleration, drag, dt);
                    p.vel[axis] = velocity;
                    shifts[axis] = shift;
                }
                if def.emitter.local_velocity && !local {
                    shifts = transform(&basis, shifts);
                }
                (p.pos, p.remainder) = offset_exact(p.pos, p.remainder, shifts);
                let spin_acc = rotation_acceleration.eval(&mut p.vars, rng, queries);
                let spin_drag = rotation_drag.eval(&mut p.vars, rng, queries);
                let rate = p.rotation_rate + (spin_acc - spin_drag * p.rotation_rate) * dt;
                p.rotation_rate = rate;
                p.rotation += rate * dt;
            }
            if let Some(ParametricMotion {
                position,
                direction,
                rotation,
            }) = def.particle.parametric.as_deref()
            {
                if let Some(position) = position {
                    let relative = eval3(position, &mut p.vars, rng, queries);
                    (p.pos, p.remainder) = if local {
                        (relative, [0.0; 3])
                    } else {
                        offset_exact(origin, origin_remainder, transform(&basis, relative))
                    };
                }
                if let Some(direction) = direction {
                    let authored = eval3(direction, &mut p.vars, rng, queries);
                    let authored = if def.emitter.uses_local_velocity() {
                        authored
                    } else {
                        transform(&basis, authored)
                    };
                    let speed = p.vel.iter().map(|v| v * v).sum::<f32>().sqrt();
                    let length = authored.iter().map(|v| v * v).sum::<f32>().sqrt();
                    p.vel = if speed < f32::EPSILON {
                        authored
                    } else if length < PARAMETRIC_DIRECTION_MIN_LENGTH {
                        [0.0; 3]
                    } else {
                        authored.map(|v| v * speed / length)
                    };
                }
                if let Some(rotation) = rotation {
                    p.rotation = rotation.eval(&mut p.vars, rng, queries);
                }
            }

            let expired = def
                .particle
                .expiration
                .as_ref()
                .is_some_and(|expression| expression.eval(&mut p.vars, rng, queries) != 0.0);
            let mut alive = p.age < p.lifetime && !expired;
            if let Some(collision) = def.particle.collision.as_ref().filter(|_| !local)
                && collision.enabled.eval(&mut p.vars, rng, queries) != 0.0
                && (def.particle.dynamic.is_some() || def.particle.parametric.is_none())
            {
                let radius = collision.radius.eval(&mut p.vars, rng, queries).max(0.0);
                let restitution = collision
                    .restitution
                    .eval(&mut p.vars, rng, queries)
                    .clamp(0.0, 1.0);
                if let Some(speed) =
                    resolve_collision(p, start, radius, restitution, world, &mut boxes)
                {
                    let drag = collision.drag.eval(&mut p.vars, rng, queries).max(0.0);
                    let damp = (1.0 - drag * dt).max(0.0);
                    p.vel = p.vel.map(|c| c * damp);
                    for (index, event) in collision.events.iter().enumerate() {
                        if !output.budget.charge(1) {
                            output.budget.skip_deferred(collision.events.len() - index);
                            break;
                        }
                        let source = EventSource {
                            position: p.pos,
                            remainder: p.remainder,
                            velocity: def.emitter.world_velocity(&basis, p.vel),
                        };
                        if speed >= event.min_speed
                            && !defer(output, &mut pending, &event.event, source)
                        {
                            output
                                .budget
                                .skip_deferred(collision.events.len() - index - 1);
                            break;
                        }
                    }
                    if collision.expire_on_contact {
                        alive = false;
                    }
                }
            }
            if let Some(plane) = def.particle.kill_plane {
                let rel = if local {
                    p.pos
                } else {
                    span_exact((origin, origin_remainder), (p.pos, p.remainder))
                };
                let side = plane[0] * rel[0] + plane[1] * rel[1] + plane[2] * rel[2] + plane[3];
                if p.plane_side * side < 0.0 {
                    alive = false;
                }
            }
            // Collision events are already queued. Plain particles need no world-space
            // transform or event source until drawing.
            if !has_events && !checks_blocks {
                return alive;
            }
            let (position, remainder) = if local {
                offset_exact(
                    origin,
                    origin_remainder,
                    def.emitter.world_offset(&basis, p.pos),
                )
            } else {
                (p.pos, p.remainder)
            };
            if alive && checks_blocks {
                // Siblings share one definition and an immutable world for just this step.
                let block = cell(position, remainder);
                alive = match last_block {
                    Some((previous, survives)) if previous == block => survives,
                    _ => {
                        let identity = world.block_identity(block);
                        let survives = (def.particle.expire_if_not_in.is_empty()
                            || identity
                                .is_some_and(|id| def.particle.expire_if_not_in.contains(id)))
                            && !identity.is_some_and(|id| def.particle.expire_if_in.contains(id));
                        last_block = Some((block, survives));
                        survives
                    }
                };
            }
            if !has_events {
                return alive;
            }
            let source = EventSource {
                position,
                remainder,
                velocity: def.emitter.world_velocity(&basis, p.vel),
            };

            // Only distance-triggered events consume the accumulated path length.
            if p.travel_next < def.particle.travel_events.len()
                || !def.particle.looping_travel_events.is_empty()
            {
                let end = exact(p.pos, p.remainder);
                p.travelled += (0..3)
                    .map(|i| (end[i] - start[i]).powi(2))
                    .sum::<f64>()
                    .sqrt() as f32;
            }
            while let Some((distance, event)) = def.particle.travel_events.get(p.travel_next) {
                if *distance > p.travelled {
                    break;
                }
                p.travel_next += 1;
                if !defer(output, &mut pending, event, source) {
                    let skipped = def.particle.travel_events[p.travel_next..]
                        .partition_point(|(distance, _)| *distance <= p.travelled);
                    p.travel_next += skipped;
                    output.budget.skip_deferred(skipped);
                    break;
                }
            }
            if !def.particle.looping_travel_events.is_empty() {
                for (index, (interval, event)) in
                    def.particle.looping_travel_events.iter().enumerate()
                {
                    if !output.budget.charge(1) {
                        output
                            .budget
                            .skip_deferred(def.particle.looping_travel_events.len() - index);
                        break;
                    }
                    p.loop_scanned = index + 1;
                    if *interval <= 1e-4 {
                        continue;
                    }
                    if index >= p.loop_counts.len() {
                        p.loop_counts.resize(index + 1, 0);
                    }
                    if index >= previously_scanned {
                        // A skipped suffix is consumed lazily, without walking it on refusal.
                        p.loop_counts[index] =
                            p.loop_counts[index].max((previous_travelled / interval) as u32);
                    }
                    let crossed = (p.travelled / interval) as u32;
                    let due = crossed.min(p.loop_counts[index].saturating_add(8));
                    while p.loop_counts[index] < due {
                        p.loop_counts[index] += 1;
                        if !defer(output, &mut pending, event, source) {
                            output.budget.skip_deferred(
                                crossed.saturating_sub(p.loop_counts[index]) as usize,
                            );
                            p.loop_counts[index] = crossed;
                            break;
                        }
                    }
                }
            }
            while let Some((time, event)) = def.particle.timeline.get(p.timeline_next) {
                if *time > p.age {
                    break;
                }
                p.timeline_next += 1;
                if !defer(output, &mut pending, event, source) {
                    let skipped = def.particle.timeline[p.timeline_next..]
                        .partition_point(|(time, _)| *time <= p.age);
                    p.timeline_next += skipped;
                    output.budget.skip_deferred(skipped);
                    break;
                }
            }
            if !alive {
                for (index, event) in def.particle.expiration_events.iter().enumerate() {
                    if !defer(output, &mut pending, event, source) {
                        output
                            .budget
                            .skip_deferred(def.particle.expiration_events.len() - index - 1);
                        break;
                    }
                }
            }
            alive
        });
        self.particles = particles;
        let mut pending = pending.into_iter();
        while let Some((event, source)) = pending.next() {
            if !self.run_event(event, source, output) {
                output.budget.skip_deferred(pending.len() + 1);
                output.budget.skip_work(pending.len());
                break;
            }
        }
    }
}

/// Reserves scheduling work and storage before borrowing a name into the after-retain queue.
fn defer<'a>(
    output: &mut Outputs,
    pending: &mut Vec<(&'a str, EventSource)>,
    event: &'a str,
    source: EventSource,
) -> bool {
    if !output.budget.defer() {
        return false;
    }
    pending.push((event, source));
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        atlas::ParticleAtlas, def::parse_effect, emitter::SpawnRequest, world::EmptyWorld,
    };

    struct Floor;

    impl ParticleWorld for Floor {
        fn solid_boxes(&self, _min: [f32; 3], _max: [f32; 3], out: &mut Vec<[f32; 6]>) {
            out.push([-100.0, -1.0, -100.0, 100.0, 0.0, 100.0]);
        }
        fn light(&self, _block: [i32; 3]) -> (u8, u8) {
            (0, 15)
        }
        fn fluid(&self, _block: [i32; 3]) -> Fluid {
            Fluid::None
        }
    }

    /// Repeating the only box must give the same impacts, signed zeros and position remainders.
    #[test]
    fn single_contacts_match_the_ordered_loop() {
        let b = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let positions = [-0.5_f32, -0.1, 0.5, 1.1, 1.5];
        for x in positions {
            for y in positions {
                for z in positions {
                    let start = [x, y, z].map(f64::from);
                    for target in [[0.5; 3], [1.25, -0.25, 1.25], [-0.25, 1.25, -0.25]] {
                        let run = |single| {
                            let mut p = Particle::new(
                                target,
                                [-0.0, -1.25, 2.0],
                                1.0,
                                ParticleVars::copy_from(&[]),
                            );
                            p.remainder = [1e-9, -1e-9, -0.0];
                            let end = exact(p.pos, p.remainder);
                            let impact = if single {
                                resolve_contacts(&mut p, start, end, 0.1, 0.6, std::iter::once(&b))
                            } else {
                                resolve_contacts(&mut p, start, end, 0.1, 0.6, [b, b].iter())
                            };
                            (
                                impact.map(f32::to_bits),
                                [p.pos, p.remainder, p.vel].map(|v| v.map(f32::to_bits)),
                            )
                        };
                        assert_eq!(run(true), run(false), "{start:?} to {target:?}");
                    }
                }
            }
        }
    }

    /// Containment in a later box cancels a pending floor hit before any velocity changes.
    #[test]
    fn inside_a_second_box_preserves_the_whole_step() {
        struct Corner;
        impl ParticleWorld for Corner {
            fn solid_boxes(&self, min: [f32; 3], max: [f32; 3], out: &mut Vec<[f32; 6]>) {
                Floor.solid_boxes(min, max, out);
                out.push([0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
            }

            fn light(&self, _: [i32; 3]) -> (u8, u8) {
                (0, 0)
            }

            fn fluid(&self, _: [i32; 3]) -> Fluid {
                Fluid::None
            }
        }
        let pos = [1.5, -0.25, 0.5];
        let vel = [2.0, -1.5, -0.0];
        let mut particle = Particle::new(pos, vel, 1.0, ParticleVars::copy_from(&[]));
        let start = [0.5; 3];
        let mut spill = Vec::new();
        let mut boxes = CollisionBoxes::new(&mut spill);
        let speed = resolve_collision(&mut particle, start, 0.1, 0.5, &Corner, &mut boxes);
        assert_eq!(speed, None);
        assert_eq!(particle.pos.map(f32::to_bits), pos.map(f32::to_bits));
        assert_eq!(particle.vel.map(f32::to_bits), vel.map(f32::to_bits));
        let speed = resolve_collision(&mut particle, start, 0.1, 0.5, &Floor, &mut boxes);
        assert_eq!(speed, Some(1.5));
        assert_eq!(particle.pos, [1.5, 0.1, 0.5]);
        assert_eq!(
            particle.vel.map(f32::to_bits),
            [2.0, 0.75, -0.0].map(f32::to_bits)
        );
    }

    fn falling(collision: &str) -> Emitter {
        let json = format!(
            r#"{{"particle_effect":{{"description":{{"identifier":"t","basic_render_parameters":{{"material":"particles_alpha","texture":"x"}}}},
          "components":{{
            "minecraft:emitter_lifetime_once":{{"active_time":1}},
            "minecraft:emitter_rate_instant":{{"num_particles":1}},
            "minecraft:emitter_shape_point":{{"offset":[0,2,0],"direction":[0,0,0]}},
            "minecraft:particle_lifetime_expression":{{"max_lifetime":5}},
            "minecraft:particle_motion_dynamic":{{"linear_acceleration":[0,-10,0]}},
            {collision}
            "minecraft:particle_appearance_billboard":{{"size":[0.1,0.1],"facing_camera_mode":"lookat_xyz","uv":{{"uv":[0,0],"uv_size":[1,1]}}}}}}}}}}"#
        );
        let def = Arc::new(parse_effect(json.as_bytes()).unwrap());
        let mut emitter = Emitter::new(
            1,
            def,
            ParticleAtlas::default().fallback(),
            &SpawnRequest::default(),
            1,
        );
        emitter.advance(0.001, &mut Outputs::default(), 100);
        emitter
    }

    #[test]
    fn particles_rest_on_the_floor_and_do_not_fall_through() {
        let mut emitter = falling(
            r#""minecraft:particle_motion_collision":{"collision_radius":0.1,"coefficient_of_restitution":0},"#,
        );
        let mut boxes = Vec::new();
        for _ in 0..240 {
            emitter.update_particles(1.0 / 60.0, &Floor, &mut boxes, &mut Outputs::default());
        }
        let y = emitter.particles[0].pos[1];
        assert!((y - 0.1).abs() < 1e-3, "{y}");
    }

    #[test]
    fn without_collision_particles_fall_freely() {
        let mut emitter = falling("");
        let mut boxes = Vec::new();
        for _ in 0..120 {
            emitter.update_particles(1.0 / 60.0, &EmptyWorld, &mut boxes, &mut Outputs::default());
        }
        assert!(emitter.particles[0].pos[1] < -10.0);
    }

    #[test]
    fn expire_on_contact_removes_the_particle() {
        let mut emitter = falling(
            r#""minecraft:particle_motion_collision":{"collision_radius":0.1,"expire_on_contact":true},"#,
        );
        let mut boxes = Vec::new();
        for _ in 0..240 {
            emitter.update_particles(1.0 / 60.0, &Floor, &mut boxes, &mut Outputs::default());
        }
        assert!(emitter.particles.is_empty());
    }

    #[test]
    fn linear_curve_interpolates_evenly() {
        let curve = Curve {
            slot: 0,
            kind: CurveKind::Linear,
            nodes: vec![0.0, 10.0, 0.0],
            chain: Vec::new(),
            input: Program::constant(0.0),
            range: Program::constant(1.0),
        };
        assert_eq!(curve_value(&curve, 0.25), 5.0);
        assert_eq!(curve_value(&curve, 0.5), 10.0);
        assert_eq!(curve_value(&curve, 1.0), 0.0);
    }

    #[test]
    fn drag_integration_approaches_terminal_velocity() {
        let (velocity, _) = integrate(0.0, -10.0, 5.0, 10.0);
        assert!((velocity + 2.0).abs() < 1e-3);
    }

    #[test]
    fn dynamic_acceleration_moves_with_the_updated_velocity() {
        let (velocity, shift) = integrate(1.0, -1.5, 0.0, 0.05);
        assert!((velocity - 0.925).abs() < 1e-6);
        assert!((shift - 0.04625).abs() < 1e-6);
        let mut particle =
            Particle::new([0.0; 3], [1.0, 0.0, 0.0], 1.0, ParticleVars::copy_from(&[]));
        for _ in 0..20 {
            let (velocity, shift) = integrate(particle.vel[0], -1.5, 0.0, 0.05);
            particle.vel[0] = velocity;
            particle.pos[0] += shift;
        }
        assert!((particle.pos[0] - 0.2125).abs() < 1e-5);
        assert!((particle.vel[0] + 0.5).abs() < 1e-5);
    }

    #[test]
    fn dynamic_drag_uses_the_updated_velocity_and_native_overflow_retirement() {
        let (velocity, shift) = integrate(2.0, 0.0, 1.0, 0.5);
        let expected_velocity = 2.0 * (-0.5_f32).exp();
        assert!((velocity - expected_velocity).abs() < 1e-6);
        assert!((shift - expected_velocity * 0.5).abs() < 1e-6);
        assert_eq!(integrate(2.0, 1.5, 1000.0, 1.0), (0.0, 0.0));
    }

    #[test]
    fn dynamic_spin_updates_angular_rate_before_angle_with_euler_drag() {
        let mut emitter = falling("");
        let DynamicMotion {
            rotation_acceleration,
            rotation_drag,
            ..
        } = Arc::get_mut(&mut emitter.def)
            .unwrap()
            .particle
            .dynamic
            .as_deref_mut()
            .unwrap();
        *rotation_acceleration = Program::constant(3.0);
        *rotation_drag = Program::constant(2.0);
        emitter.particles[0].rotation_rate = 4.0;
        emitter.update_particles(0.25, &EmptyWorld, &mut Vec::new(), &mut Outputs::default());
        assert_eq!(emitter.particles[0].rotation_rate, 2.75);
        assert_eq!(emitter.particles[0].rotation, 0.6875);
    }
    #[test]
    fn review_render_collision_detects_a_segment_crossing_the_whole_floor() {
        let mut particle = Particle::new(
            [0.0, -2.0, 0.0],
            [0.0, -4.0, 0.0],
            1.0,
            ParticleVars::copy_from(&[]),
        );
        let start = [0.0, 2.0, 0.0];
        assert_eq!(
            resolve_collision(
                &mut particle,
                start,
                0.1,
                0.0,
                &Floor,
                &mut CollisionBoxes::new(&mut Vec::new())
            ),
            Some(4.0)
        );
        assert!((particle.pos[1] - 0.1).abs() < 1e-6);
        assert_eq!(particle.vel[1], 0.0);
    }
}

#[cfg(test)]
#[path = "particle/lifecycle_tests.rs"]
mod lifecycle_tests;
