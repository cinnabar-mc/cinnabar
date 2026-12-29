//! Emitter lifecycle and particle spawning.

use std::{collections::VecDeque, sync::Arc};

use super::{
    atlas::Placement,
    def::{Direction, EffectDef, EmitterDef, Lifetime, Rate, Shape, TextureSource},
    event_budget::EventBudget,
    molang::{
        Program, Queries, Rng, V_EMITTER_AGE, V_EMITTER_LIFETIME, V_EMITTER_RANDOM, V_PARTICLE_AGE,
        V_PARTICLE_LIFETIME, V_PARTICLE_RANDOM, Variables,
    },
    particle::{Particle, ParticleVars, offset_exact},
};

mod events;
mod manual;

pub(super) use events::EventSource;

#[cfg(test)]
mod lifetime_tests;
#[cfg(test)]
mod placement_tests;

// Expand every alias from one coordinate/size pair, preserving append order.
macro_rules! tile_variable_names {
    ($($coordinate:literal, $size:literal);* $(;)?) => {
        [$([concat!($coordinate, ".u"), concat!($coordinate, ".v"),
            concat!($size, ".u"), concat!($size, ".v")]),*]
    };
}
const TILE_VARIABLE_NAMES: [[&str; 4]; 5] = tile_variable_names! {
    "emitter_texture_coordinate", "emitter_texture_size";
    "emittertexturecoord", "emittertexturesize";
    "dig_particle_texture_coordinate", "dig_particle_texture_size";
    "ground_particle_texture_coordinate", "ground_particle_texture_size";
    "surface_particle_texture_coordinate", "surface_particle_texture_size";
};

/// Pixels for one dynamic terrain tile.
#[derive(Clone, Debug)]
pub struct TileRequest {
    pub key: u64,
    pub size: u32,
    pub pixels: Arc<[u8]>,
}

/// Everything needed to start one emitter.
#[derive(Clone, Debug, Default)]
pub struct SpawnRequest {
    pub effect: String,
    /// A compiled native route; server-authored effects retain their named path.
    pub native_effect: Option<assets::facts::ParticleEffect>,
    pub position: [f32; 3],
    /// What 32-bit rounding took from `position`, for drawing only.
    pub position_remainder: [f32; 3],
    /// Independent uniform offsets around the emitter origin, sampled once at creation.
    pub position_spread: [f32; 3],
    /// Emitter x, y, z axes in world space; identity when absent.
    pub basis: Option<[[f32; 3]; 3]>,
    /// Molang variables (`variable.` prefix already stripped, lowercase).
    pub variables: Vec<(String, f32)>,
    pub queries: Queries,
    /// Compiled controller initialization, run once after the emitter has its own context.
    pub initialization: Option<Arc<crate::actor::ActorInitialization>>,
    pub tile: Option<TileRequest>,
    /// World-space velocity of the particle that triggered this spawn.
    pub inherit_velocity: Option<[f32; 3]>,
    /// Emit exactly this many particles from a manual-rate emitter.
    pub manual_count: Option<u32>,
    /// Follows an actor (`runtime_id`, offset from its feet) through
    /// [`ParticleSystem::update_bound_emitters`], which the host calls each frame.
    pub bound: Option<(u64, [f32; 3])>,
    pub actor_attachment: Option<crate::actor::ActorAttachment>,
    pub depth: u8,
    pub seed: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ParticleSound {
    pub name: Box<str>,
    pub position: [f32; 3],
}

#[derive(Default)]
pub struct Outputs {
    pub spawns: Vec<SpawnRequest>,
    pub sounds: VecDeque<ParticleSound>,
    pub(crate) budget: EventBudget,
    pub(crate) thinning: Thinning,
}

/// Keeps one requested spawn in `stride`, carrying the remainder across emitters and steps.
/// A stride of 0 or 1 keeps everything.
#[derive(Clone, Copy, Default)]
pub(crate) struct Thinning {
    stride: u8,
    remainder: u8,
}

impl Thinning {
    /// Accepts 2 and 8; any other value keeps everything. A real change restarts the count.
    pub(crate) fn set_stride(&mut self, stride: u8) {
        let stride = if matches!(stride, 2 | 8) { stride } else { 1 };
        if stride != self.stride {
            *self = Self {
                stride,
                remainder: 0,
            };
        }
    }

    pub(crate) fn reset(&mut self) {
        self.remainder = 0;
    }

    fn keep(&mut self, requested: usize) -> usize {
        if self.stride <= 1 || requested == 0 {
            return requested;
        }
        let stride = usize::from(self.stride);
        let total = usize::from(self.remainder) + requested;
        self.remainder = (total % stride) as u8;
        total / stride
    }
}

pub const MAX_SPAWN_DEPTH: u8 = 4;
const MAX_AUTOMATIC_PARTICLES: f32 = 1000.0;
const MAX_MANUAL_PARTICLES: f32 = 2000.0;

pub struct Emitter {
    pub id: u64,
    pub def: Arc<EffectDef>,
    pub texture: Placement,
    pub pos: [f32; 3],
    /// What 32-bit rounding took from `pos`; the particles are placed around their sum.
    pub remainder: [f32; 3],
    pub basis: [[f32; 3]; 3],
    pub age: f32,
    pub vars: Vec<f32>,
    pub rng: Rng,
    pub queries: Queries,
    pub particles: VecDeque<Particle>,
    pub inherit_velocity: [f32; 3],
    pub depth: u8,
    pub done: bool,
    pub bound: Option<(u64, [f32; 3])>,
    pub actor_attachment: Option<crate::actor::ActorAttachment>,
    active_time: f32,
    sleep_time: f32,
    cycle: u64,
    was_active: bool,
    accum: f32,
    manual_pending: u32,
    /// Native biome-tinted effects share a manual emitter for each effect/RGBA8 pair.
    pub(super) biome_tinted_key: Option<[u8; 4]>,
    pub(super) tick_source: Option<(u64, u64)>,
}

pub(super) fn transform(basis: &[[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|i| basis[0][i] * v[0] + basis[1][i] * v[1] + basis[2][i] * v[2])
}

pub(super) fn normalized(v: [f32; 3]) -> Option<[f32; 3]> {
    let length = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    (length > 1e-6).then(|| v.map(|c| c / length))
}

impl EmitterDef {
    /// Position-only attachments follow translations without turning the particle.
    pub(super) fn world_offset(&self, basis: &[[f32; 3]; 3], offset: [f32; 3]) -> [f32; 3] {
        if self.local_rotation {
            transform(basis, offset)
        } else {
            offset
        }
    }

    /// A rotating particle carries its velocity in the same frame as its position.
    pub(super) fn uses_local_velocity(&self) -> bool {
        self.local_rotation || self.local_velocity
    }

    /// Returns the motion seen by world-space events and billboards.
    pub(super) fn world_velocity(&self, basis: &[[f32; 3]; 3], velocity: [f32; 3]) -> [f32; 3] {
        if self.uses_local_velocity() {
            transform(basis, velocity)
        } else {
            velocity
        }
    }
}

impl Emitter {
    pub fn new(
        id: u64,
        def: Arc<EffectDef>,
        texture: Placement,
        request: &SpawnRequest,
        seed: u64,
    ) -> Self {
        let mut rng = Rng::new(seed);
        let mut vars = vec![f32::NAN; def.interner.len()];
        for (name, value) in &request.variables {
            if let Some(slot) = def.interner.get(name) {
                vars.set(slot, *value);
            }
        }
        // Tile aliases override caller variables before the creation expression runs.
        if request.tile.is_some()
            && matches!(def.texture, TextureSource::Terrain | TextureSource::Items)
        {
            let uv = texture.normalized();
            for names in TILE_VARIABLE_NAMES {
                for (name, value) in names.into_iter().zip(uv) {
                    if let Some(slot) = def.interner.get(name) {
                        vars.set(slot, value);
                    }
                }
            }
        }
        for index in 0..4u16 {
            let value = rng.unit();
            vars.set(V_EMITTER_RANDOM + index, value);
        }
        let mut queries = request.queries.clone();
        queries.frame_alpha = 1.0;
        if let Some(creation) = &def.emitter.creation {
            creation.eval(&mut vars, &mut rng, &queries);
        }
        let (active_time, sleep_time) = match &def.emitter.lifetime {
            Lifetime::Once { active } => (active.eval(&mut vars, &mut rng, &queries), 0.0),
            Lifetime::Looping { active, sleep } => (
                active.eval(&mut vars, &mut rng, &queries),
                sleep.eval(&mut vars, &mut rng, &queries),
            ),
            Lifetime::Expression { .. } => (f32::INFINITY, 0.0),
        };
        vars.set(V_EMITTER_LIFETIME, active_time);
        vars.set(V_EMITTER_AGE, 0.0);
        if let Some(initialization) = &request.initialization {
            queries.frame_alpha = request.queries.frame_alpha;
            initialization.apply(&def.interner, &mut vars, &mut rng, &queries);
        }
        let pos = std::array::from_fn(|i| {
            let spread = request.position_spread[i];
            request.position[i]
                + if spread > 0.0 {
                    rng.range(-spread, spread)
                } else {
                    0.0
                }
        });
        let mut actor_attachment = request.actor_attachment.clone();
        if let Some(attachment) = &mut actor_attachment {
            attachment.require(def.interner.actor_queries());
        }
        let basis = request
            .basis
            .unwrap_or(glam::Mat3::IDENTITY.to_cols_array_2d());
        // Combine both velocities in the child's simulation space. Locator axes can carry
        // scale, so transposing the basis would change the speed inherited from the parent.
        let inherit_velocity = match request.inherit_velocity {
            Some(world) if def.emitter.uses_local_velocity() => {
                (glam::Mat3::from_cols_array_2d(&basis).inverse_or_zero() * glam::Vec3::from(world))
                    .to_array()
            }
            Some(world) => world,
            None => [0.; 3],
        };
        Self {
            id,
            def,
            texture,
            pos,
            remainder: request.position_remainder,
            basis,
            age: 0.0,
            vars,
            rng,
            queries,
            particles: VecDeque::new(),
            inherit_velocity,
            depth: request.depth,
            done: false,
            bound: request.bound,
            actor_attachment,
            active_time: active_time.max(0.0),
            sleep_time: sleep_time.max(0.0),
            cycle: u64::MAX,
            was_active: false,
            accum: 0.0,
            manual_pending: request.manual_count.unwrap_or(1),
            biome_tinted_key: None,
            tick_source: None,
        }
    }

    /// True once the emitter will emit no more and every particle has died.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        let burst_spent = matches!(self.def.emitter.rate, Rate::Instant { .. })
            && self.cycle != u64::MAX
            && matches!(self.def.emitter.lifetime, Lifetime::Once { .. });
        self.particles.is_empty() && (self.done || burst_spent)
    }

    fn eval(&mut self, program: &Program) -> f32 {
        program.eval(&mut self.vars, &mut self.rng, &self.queries)
    }

    /// Advances the emitter clock, lifetime and spawning by `dt` seconds.
    pub fn advance(&mut self, dt: f32, output: &mut Outputs, live_budget: usize) {
        self.age += dt;
        self.vars.set(V_EMITTER_AGE, self.age);
        let def = Arc::clone(&self.def);
        if let Some(per_update) = &def.emitter.per_update {
            self.eval(per_update);
        }
        let (active, cycle) = match &def.emitter.lifetime {
            Lifetime::Once { .. } => (self.age <= self.active_time, 0),
            Lifetime::Looping { .. } => {
                let period = (self.active_time + self.sleep_time).max(1e-3);
                // Repeating lifetime resets require a live actor binding. Unbound effects
                // finish their first active/sleep cycle while existing particles drain.
                if self.bound.is_none()
                    && self.actor_attachment.is_none()
                    && self.age >= self.active_time + self.sleep_time
                {
                    self.done = true;
                }
                let cycle = (self.age / period) as u64;
                (self.age - cycle as f32 * period <= self.active_time, cycle)
            }
            Lifetime::Expression { activation, .. } => {
                let active = !self.done && self.eval(activation) != 0.0;
                (active, 0)
            }
        };
        let active = active && !self.done;
        let starting = active && (!self.was_active || cycle != self.cycle);
        if starting {
            self.cycle = cycle;
        }
        self.was_active = active;
        let mut to_spawn = 0.0f32;
        match &def.emitter.rate {
            Rate::Instant { count } => {
                if starting {
                    to_spawn = self.eval(count).clamp(0.0, MAX_AUTOMATIC_PARTICLES);
                }
            }
            Rate::Steady { per_second, max } => {
                if active {
                    let max = self.eval(max).clamp(0.0, MAX_AUTOMATIC_PARTICLES);
                    self.accum += self.eval(per_second).max(0.0) * dt;
                    let room = (max - self.particles.len() as f32).max(0.0);
                    to_spawn = self.accum.floor().min(room);
                    // Capacity drops whole attempts. Only the fractional interval carries over.
                    self.accum = self.accum.fract();
                }
            }
            Rate::Manual { max } => {
                if active {
                    let max = self.eval(max).clamp(0.0, MAX_MANUAL_PARTICLES);
                    let room = (max - self.particles.len() as f32).max(0.0);
                    to_spawn = (self.manual_pending as f32).min(room);
                    self.manual_pending = 0;
                    // Ordinary manual bursts finish after one request. Native cached
                    // biome-tinted emitters remain available for later block origins.
                    if self.biome_tinted_key.is_none() {
                        self.done = true;
                    }
                }
            }
        }
        let count = output
            .thinning
            .keep(to_spawn as usize)
            .min(live_budget.max(1));
        for _ in 0..count {
            self.spawn_particle(output);
        }
        // Expression expiration follows the active instant burst, including
        // portal emitters that expire immediately.
        if let Lifetime::Expression { expiration, .. } = &def.emitter.lifetime
            && self.eval(expiration) != 0.0
        {
            self.done = true;
        }
        if self.age > self.active_time
            && !matches!(def.emitter.lifetime, Lifetime::Looping { .. })
            && !matches!(def.emitter.lifetime, Lifetime::Expression { .. })
        {
            self.done = true;
        }
    }

    fn eval3(&mut self, vars: &mut ParticleVars, programs: &[Program; 3]) -> [f32; 3] {
        std::array::from_fn(|i| programs[i].eval(vars, &mut self.rng, &self.queries))
    }

    fn spawn_particle(&mut self, output: &mut Outputs) {
        let def = Arc::clone(&self.def);
        let mut vars = ParticleVars::copy_from(&self.vars);
        for index in 0..4u16 {
            let value = self.rng.unit();
            vars.set(V_PARTICLE_RANDOM + index, value);
        }
        vars.set(V_PARTICLE_AGE, 0.0);
        let lifetime = def
            .particle
            .max_lifetime
            .as_ref()
            .map_or(1_000_000.0, |program| {
                program.eval(&mut vars, &mut self.rng, &self.queries)
            })
            .max(1e-3);
        vars.set(V_PARTICLE_LIFETIME, lifetime);

        let (offset, direction) = self.sample_shape(&mut vars);
        // Position-only particles keep the orientation the shape had at emission.
        let offset = if def.emitter.local_rotation {
            offset
        } else {
            transform(&self.basis, offset)
        };
        // Local-space velocity stays in the emitter frame and is rotated as the particle moves.
        let local_velocity = def.emitter.uses_local_velocity();
        let direction = if local_velocity {
            direction
        } else {
            transform(&self.basis, direction)
        };
        let mut velocity = if let Some(velocity) = &def.particle.initial_velocity {
            let vector = self.eval3(&mut vars, velocity);
            if local_velocity {
                vector
            } else {
                transform(&self.basis, vector)
            }
        } else {
            let speed = match &def.particle.initial_speed {
                Some(speed) => speed.eval(&mut vars, &mut self.rng, &self.queries),
                None => 0.0,
            };
            direction.map(|c| c * speed)
        };
        for (component, extra) in velocity.iter_mut().zip(self.inherit_velocity) {
            *component += extra;
        }
        let (rotation, rotation_rate) = match &def.particle.spin {
            Some(spin) => (
                spin.rotation.eval(&mut vars, &mut self.rng, &self.queries),
                spin.rate.eval(&mut vars, &mut self.rng, &self.queries),
            ),
            None => (0.0, 0.0),
        };
        let (pos, remainder) = if def.emitter.local_position {
            (offset, [0.0; 3])
        } else {
            offset_exact(self.pos, self.remainder, offset)
        };
        let mut particle = Particle::new(pos, velocity, lifetime, vars);
        particle.remainder = remainder;
        particle.rotation = rotation;
        particle.rotation_rate = rotation_rate;
        if let Some(plane) = def.particle.kill_plane {
            particle.plane_side =
                plane[0] * offset[0] + plane[1] * offset[1] + plane[2] * offset[2] + plane[3];
        }
        self.particles.push_back(particle);
        let (position, remainder) = self.world_position(self.particles.len() - 1);
        let source = EventSource {
            position,
            remainder,
            velocity: def.emitter.world_velocity(&self.basis, velocity),
        };
        for (index, event) in def.particle.creation_events.iter().enumerate() {
            if !self.run_event(event, source, output) {
                output
                    .budget
                    .skip_work(def.particle.creation_events.len() - index - 1);
                break;
            }
        }
    }

    /// Whether the emitter still needs its actor's transform: to emit, or to place particles that
    /// live in the actor's space.
    pub(super) fn follows_actor(&self) -> bool {
        !self.done || (self.def.emitter.local_position && !self.particles.is_empty())
    }

    /// Stops emission because the actor is gone, and ends the particles that lived in its space.
    pub(super) fn lose_actor(&mut self) {
        self.done = true;
        if self.def.emitter.local_position {
            self.particles.clear();
        }
    }

    /// A particle's world position and what 32-bit rounding took from it.
    pub fn world_position(&self, index: usize) -> ([f32; 3], [f32; 3]) {
        let particle = &self.particles[index];
        if self.def.emitter.local_position {
            let offset = self.def.emitter.world_offset(&self.basis, particle.pos);
            offset_exact(self.pos, self.remainder, offset)
        } else {
            (particle.pos, particle.remainder)
        }
    }

    /// Moves the emitter to `position`, from which 32-bit rounding took `remainder`.
    pub(super) fn place(&mut self, position: [f32; 3], remainder: [f32; 3], basis: [[f32; 3]; 3]) {
        self.pos = position;
        self.remainder = remainder;
        self.basis = basis;
    }

    fn sample_shape(&mut self, vars: &mut ParticleVars) -> ([f32; 3], [f32; 3]) {
        let def = Arc::clone(&self.def);
        let shape = &def.emitter.shape;
        let base = self.eval3(vars, &shape.common.offset);
        let (point, outwards): ([f32; 3], Option<[f32; 3]>) = match &shape.kind {
            Shape::Point | Shape::Custom => ([0.0; 3], None),
            Shape::Sphere { radius } => {
                let radius = radius.eval(vars, &mut self.rng, &self.queries);
                let direction = self.random_unit();
                let distance = if shape.common.surface_only {
                    radius
                } else {
                    radius * self.rng.unit().cbrt()
                };
                (direction.map(|c| c * distance), Some(direction))
            }
            Shape::Box { half } => {
                let half = self.eval3(vars, half);
                (self.sample_box(half, shape.common.surface_only), None)
            }
            Shape::EntityAabb => {
                let dimension = |vars: &[f32], name: &str, default: f32| {
                    def.interner
                        .get(name)
                        .and_then(|slot| vars.get(slot as usize).copied())
                        .filter(|value| !value.is_nan())
                        .unwrap_or(default)
                };
                let half = [
                    dimension(vars, "aabb.x", 0.6) * 0.5,
                    dimension(vars, "aabb.y", 1.8) * 0.5,
                    dimension(vars, "aabb.z", 0.6) * 0.5,
                ];
                let mut p = self.sample_box(half, shape.common.surface_only);
                p[1] += half[1];
                (p, None)
            }
            Shape::Disc { radius, normal } => {
                let radius = radius.eval(vars, &mut self.rng, &self.queries);
                let normal = self.eval3(vars, normal);
                let normal = normalized(normal).unwrap_or([0.0, 1.0, 0.0]);
                let helper = if normal[1].abs() < 0.9 {
                    [0.0, 1.0, 0.0]
                } else {
                    [1.0, 0.0, 0.0]
                };
                let u = normalized(cross(helper, normal)).unwrap_or([1.0, 0.0, 0.0]);
                let v = cross(normal, u);
                let angle = self.rng.unit() * std::f32::consts::TAU;
                let distance = if shape.common.surface_only {
                    radius
                } else {
                    radius * self.rng.unit().sqrt()
                };
                let p: [f32; 3] =
                    std::array::from_fn(|i| (u[i] * angle.cos() + v[i] * angle.sin()) * distance);
                (p, normalized(p))
            }
        };
        let position: [f32; 3] = std::array::from_fn(|i| base[i] + point[i]);
        let outwards = outwards
            .or_else(|| normalized(point))
            .unwrap_or_else(|| self.random_unit());
        let direction = match &shape.common.direction {
            Direction::Outwards => outwards,
            Direction::Inwards => outwards.map(|c| -c),
            Direction::Vector(vector) => normalized(self.eval3(vars, vector)).unwrap_or([0.0; 3]),
        };
        (position, direction)
    }

    fn random_unit(&mut self) -> [f32; 3] {
        let z = self.rng.range(-1.0, 1.0);
        let angle = self.rng.unit() * std::f32::consts::TAU;
        let ring = (1.0 - z * z).max(0.0).sqrt();
        [ring * angle.cos(), z, ring * angle.sin()]
    }

    fn sample_box(&mut self, half: [f32; 3], surface_only: bool) -> [f32; 3] {
        let mut p = [
            self.rng.range(-half[0], half[0]),
            self.rng.range(-half[1], half[1]),
            self.rng.range(-half[2], half[2]),
        ];
        if surface_only {
            let axis = (self.rng.next_u32() % 3) as usize;
            p[axis] = if self.rng.next_u32() & 1 == 0 {
                -half[axis]
            } else {
                half[axis]
            };
        }
        p
    }
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{atlas::ParticleAtlas, def::parse_effect};

    pub(crate) fn effect(json: &str) -> Arc<EffectDef> {
        Arc::new(parse_effect(json.as_bytes()).expect("test effect parses"))
    }

    fn emitter(json: &str, seed: u64) -> Emitter {
        let atlas = ParticleAtlas::default();
        Emitter::new(
            1,
            effect(json),
            atlas.fallback(),
            &SpawnRequest::default(),
            seed,
        )
    }

    const INSTANT: &str = r#"{"particle_effect":{"description":{"identifier":"t","basic_render_parameters":{"material":"particles_alpha","texture":"x"}},
      "components":{
        "minecraft:emitter_lifetime_once":{"active_time":1},
        "minecraft:emitter_rate_instant":{"num_particles":5},
        "minecraft:emitter_shape_sphere":{"radius":1,"direction":"outwards"},
        "minecraft:particle_initial_speed":2,
        "minecraft:particle_lifetime_expression":{"max_lifetime":1},
        "minecraft:particle_appearance_billboard":{"size":[0.1,0.1],"facing_camera_mode":"lookat_xyz","uv":{"uv":[0,0],"uv_size":[1,1]}}}}}"#;

    #[test]
    fn instant_rate_bursts_once_at_activation() {
        let mut e = emitter(INSTANT, 3);
        let mut out = Outputs::default();
        e.advance(0.05, &mut out, 1000);
        assert_eq!(e.particles.len(), 5);
        e.advance(0.05, &mut out, 1000);
        assert_eq!(e.particles.len(), 5);
    }

    /// Checks the first burst and that its count is consumed only once.
    fn assert_instant_burst_count(requested: usize, expected: usize) {
        let json = INSTANT.replace(
            r#""num_particles":5"#,
            &format!(r#""num_particles":{requested}"#),
        );
        let mut e = emitter(&json, 3);
        let mut out = Outputs::default();
        e.advance(0.05, &mut out, 2000);
        assert_eq!(e.particles.len(), expected);
        e.advance(0.05, &mut out, 2000);
        assert_eq!(e.particles.len(), expected);
    }

    #[test]
    fn instant_rate_emits_513_particles() {
        assert_instant_burst_count(513, 513);
    }

    #[test]
    fn instant_rate_emits_600_particles() {
        assert_instant_burst_count(600, 600);
    }

    #[test]
    fn instant_rate_emits_1000_particles() {
        assert_instant_burst_count(1000, 1000);
    }

    #[test]
    fn instant_rate_caps_1001_particles_at_1000() {
        assert_instant_burst_count(1001, 1000);
    }

    #[test]
    fn instant_rate_still_obeys_the_live_budget() {
        let json = INSTANT.replace(r#""num_particles":5"#, r#""num_particles":1000"#);
        let mut e = emitter(&json, 3);
        e.advance(0.05, &mut Outputs::default(), 600);
        assert_eq!(e.particles.len(), 600);
    }

    #[test]
    fn full_steady_emitter_does_not_bank_missed_emissions() {
        let json = INSTANT.replace(
            r#""minecraft:emitter_rate_instant":{"num_particles":5}"#,
            r#""minecraft:emitter_rate_steady":{"spawn_rate":8,"max_particles":1}"#,
        );
        let mut e = emitter(&json, 3);
        let mut out = Outputs::default();
        e.advance(0.125, &mut out, 10);
        e.advance(0.1875, &mut out, 10);
        assert_eq!(e.particles.len(), 1);
        e.particles.clear();
        e.advance(0.03125, &mut out, 10);
        assert!(e.particles.is_empty());
        e.advance(0.03125, &mut out, 10);
        assert_eq!(e.particles.len(), 1);
    }

    #[test]
    fn steady_rate_honors_authored_counts_up_to_one_thousand() {
        let json = INSTANT.replace(
            r#""minecraft:emitter_rate_instant":{"num_particles":5}"#,
            r#""minecraft:emitter_rate_steady":{"spawn_rate":40000,"max_particles":3000}"#,
        );
        let mut e = emitter(&json, 3);
        e.advance(0.05, &mut Outputs::default(), 3000);
        assert_eq!(e.particles.len(), 1000);
    }

    #[test]
    fn manual_rate_allows_up_to_two_thousand_particles() {
        let json = INSTANT.replace(
            r#""minecraft:emitter_rate_instant":{"num_particles":5}"#,
            r#""minecraft:emitter_rate_manual":{"max_particles":3000}"#,
        );
        let mut e = emitter(&json, 3);
        e.manual_pending = 3000;
        e.advance(0.05, &mut Outputs::default(), 3000);
        assert_eq!(e.particles.len(), 2000);
    }

    #[test]
    fn immediate_expression_expiration_emits_its_instant_burst_and_preserves_live_particles() {
        let json = INSTANT.replace(
            r#""minecraft:emitter_lifetime_once":{"active_time":1}"#,
            r#""minecraft:emitter_lifetime_expression":{"expiration_expression":1}"#,
        );
        let mut e = emitter(&json, 3);
        let mut out = Outputs::default();
        e.advance(0.05, &mut out, 1000);
        assert_eq!(e.particles.len(), 5);
        assert!(e.done);
        assert!(!e.is_finished());
        e.advance(0.05, &mut out, 1000);
        assert_eq!(e.particles.len(), 5);
    }

    #[test]
    fn immediate_expiration_does_not_override_an_inactive_emitter() {
        let json = INSTANT.replace(
            r#""minecraft:emitter_lifetime_once":{"active_time":1}"#,
            r#""minecraft:emitter_lifetime_expression":{"activation_expression":0,"expiration_expression":1}"#,
        );
        let mut e = emitter(&json, 3);
        e.advance(0.05, &mut Outputs::default(), 1000);
        assert!(e.done);
        assert!(e.is_finished());
        assert!(e.particles.is_empty());
    }

    #[test]
    fn outwards_velocity_has_the_initial_speed_magnitude() {
        let mut e = emitter(INSTANT, 9);
        e.advance(0.01, &mut Outputs::default(), 1000);
        for p in &e.particles {
            let speed = p.vel.iter().map(|c| c * c).sum::<f32>().sqrt();
            assert!((speed - 2.0).abs() < 1e-3, "{speed}");
        }
    }

    #[test]
    fn emitter_finishes_after_its_active_time() {
        let mut e = emitter(INSTANT, 3);
        e.advance(1.5, &mut Outputs::default(), 1000);
        assert!(e.done);
    }

    #[test]
    fn spawning_is_deterministic_per_seed() {
        let positions = |seed| {
            let mut e = emitter(INSTANT, seed);
            e.advance(0.01, &mut Outputs::default(), 1000);
            e.particles.iter().map(|p| p.pos).collect::<Vec<_>>()
        };
        assert_eq!(positions(5), positions(5));
        assert_ne!(positions(5), positions(6));
    }
}
