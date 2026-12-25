//! Turns live particles into camera-facing GPU instances: culling, tinting, lighting, sorting.

use bytemuck::{Pod, Zeroable};

use super::{
    def::{Billboard, DirectionMode, EffectDef, Facing, TextureSource, Tint},
    emitter::{Emitter, transform},
    material::{Material, ParticleBlend},
    molang::{Program, Queries, Rng},
    system::ParticleSystem,
    world::ParticleWorld,
};

/// One particle quad. `axis_*` are half-extent edge vectors; `axis_x.w` is 1 for
/// alpha-tested opaque particles; `center_light.w` packs block/sky nibbles,
/// and `axis_y.w` enables the shared world lightmap.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct ParticleInstance {
    pub center_light: [f32; 4],
    pub axis_x: [f32; 4],
    pub axis_y: [f32; 4],
    /// Atlas `u0, v0, du, dv`.
    pub uv: [f32; 4],
    /// Static texture rectangle for local edge clamping; zero keeps atlas-relative terrain UVs.
    pub texture_bounds: [f32; 4],
    /// Native gamma RGB tint plus alpha.
    pub color: [f32; 4],
}

/// Camera basis the draw list is built against.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParticleView {
    pub position: [f32; 3],
    pub right: [f32; 3],
    pub up: [f32; 3],
    pub forward: [f32; 3],
    /// Half of the frustum's diagonal angle in radians.
    pub half_diagonal: f32,
}

impl ParticleView {
    /// Retains the draw path's angular guard around the frustum diagonal.
    pub(crate) fn cos_limit(&self) -> f32 {
        (self.half_diagonal + 0.15).min(3.0).cos()
    }
}

#[derive(Clone, Debug, Default)]
pub struct DrawLists {
    /// Cutout materials, which write depth, sorted far to near.
    pub opaque: Vec<ParticleInstance>,
    /// Blended materials, sorted far to near.
    pub blend: Vec<ParticleInstance>,
    /// Additive materials, sorted far to near, then the instances of each `custom_blends` run.
    pub add: Vec<ParticleInstance>,
    /// Pack-chosen blend modes and how many instances at the end of `add` each one draws.
    pub custom_blends: Vec<(ParticleBlend, u32)>,
    /// Drawable particles omitted because the caller proved their whole quad hidden.
    pub cave_hidden: usize,
    /// World light queries for distinct visible, lit cells this frame.
    pub light_lookups: usize,
    /// Visible, lit particles that reused another particle's cell sample.
    pub light_cache_hits: usize,
}

pub const MAX_DRAW_DISTANCE: f32 = 128.0;

/// Uses the draw path's distance and guarded view cone without evaluating particle expressions.
pub(super) fn particle_may_draw(view: &ParticleView, cos_limit: f32, position: [f32; 3]) -> bool {
    let relative = sub(position, view.position);
    let distance_sq = dot(relative, relative);
    !(distance_sq > MAX_DRAW_DISTANCE * MAX_DRAW_DISTANCE
        || (distance_sq > 4.0 && dot(relative, view.forward) < cos_limit * distance_sq.sqrt()))
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn unit(v: [f32; 3]) -> Option<[f32; 3]> {
    let length = dot(v, v).sqrt();
    (length > 1e-6).then(|| v.map(|c| c / length))
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// Screen-plane axes for a facing mode; `direction` is the particle's travel direction.
fn basis_for(
    facing: Facing,
    view: &ParticleView,
    emitter_basis: &[[f32; 3]; 3],
    position: [f32; 3],
    direction: Option<[f32; 3]>,
) -> ([f32; 3], [f32; 3]) {
    let to_camera = unit(sub(view.position, position)).unwrap_or(view.forward.map(|c| -c));
    let world_up = [0.0, 1.0, 0.0];
    let facing_axes = |up: [f32; 3]| {
        let right = unit(cross(up, to_camera)).unwrap_or(view.right);
        (right, cross(to_camera, right))
    };
    match facing {
        Facing::RotateXyz => (view.right, view.up),
        // Faces the camera with its up kept toward world Y.
        Facing::LookatXyz => facing_axes(world_up),
        Facing::RotateY => {
            let right = unit([view.right[0], 0.0, view.right[2]]).unwrap_or([1.0, 0.0, 0.0]);
            (right, world_up)
        }
        Facing::LookatY => {
            let flat = [to_camera[0], 0.0, to_camera[2]];
            let right = unit(cross(world_up, flat)).unwrap_or(view.right);
            (right, world_up)
        }
        Facing::DirectionY => match direction {
            Some(up) => {
                let right = unit(cross(up, to_camera)).unwrap_or(view.right);
                (right, up)
            }
            None => facing_axes(view.up),
        },
        // `lookat_direction` lays the quad's width along the direction, then rolls it to face
        // the camera, so beams sized `[length, thickness]` stretch along their travel.
        Facing::LookatDirection | Facing::DirectionX => match direction {
            Some(right) => {
                let up = unit(cross(to_camera, right)).unwrap_or(view.up);
                (right, up)
            }
            None => facing_axes(view.up),
        },
        Facing::DirectionZ => match direction {
            Some(normal) => {
                let right = unit(cross(world_up, normal)).unwrap_or(view.right);
                (right, cross(normal, right))
            }
            None => facing_axes(view.up),
        },
        Facing::EmitterTransformXy => (emitter_basis[0], emitter_basis[1]),
        // The emitter frame turned a quarter about its own X or Y axis.
        Facing::EmitterTransformXz => (emitter_basis[0], emitter_basis[2].map(|c| -c)),
        Facing::EmitterTransformYz => (emitter_basis[2].map(|c| -c), emitter_basis[1]),
    }
}

fn eval_color(
    programs: &[Program; 4],
    vars: &mut Vec<f32>,
    rng: &mut Rng,
    queries: &Queries,
) -> [f32; 4] {
    std::array::from_fn(|i| programs[i].eval(vars, rng, queries))
}

fn tint_of(tint: &Tint, vars: &mut Vec<f32>, rng: &mut Rng, queries: &Queries) -> [f32; 4] {
    match tint {
        Tint::White => [1.0; 4],
        Tint::Fixed(color) => eval_color(color, vars, rng, queries),
        Tint::Gradient { stops, interpolant } => {
            let t = interpolant.eval(vars, rng, queries);
            let next = stops.partition_point(|stop| stop.0 <= t);
            if next == 0 {
                return eval_color(&stops[0].1, vars, rng, queries);
            }
            if next >= stops.len() {
                return eval_color(&stops[stops.len() - 1].1, vars, rng, queries);
            }
            let (low, high) = (&stops[next - 1], &stops[next]);
            let span = (high.0 - low.0).max(1e-6);
            let f = ((t - low.0) / span).clamp(0.0, 1.0);
            let a = eval_color(&low.1, vars, rng, queries);
            let b = eval_color(&high.1, vars, rng, queries);
            std::array::from_fn(|i| a[i] + (b[i] - a[i]) * f)
        }
    }
}

/// Atlas-normalized `(u0, v0, du, dv)` for the current flipbook frame.
fn uv_of(
    billboard: &Billboard,
    def: &EffectDef,
    placement: [f32; 4],
    age_fraction: (f32, f32),
    vars: &mut Vec<f32>,
    rng: &mut Rng,
    queries: &Queries,
) -> [f32; 4] {
    let uv = &billboard.uv;
    let mut origin = [
        uv.uv[0].eval(vars, rng, queries),
        uv.uv[1].eval(vars, rng, queries),
    ];
    let mut extent = [
        uv.size[0].eval(vars, rng, queries),
        uv.size[1].eval(vars, rng, queries),
    ];
    if let Some(flipbook) = &uv.flipbook {
        let base = [
            flipbook.base[0].eval(vars, rng, queries),
            flipbook.base[1].eval(vars, rng, queries),
        ];
        let step = [
            flipbook.step[0].eval(vars, rng, queries),
            flipbook.step[1].eval(vars, rng, queries),
        ];
        extent = [
            flipbook.size[0].eval(vars, rng, queries),
            flipbook.size[1].eval(vars, rng, queries),
        ];
        let frames = flipbook.max_frame.eval(vars, rng, queries).max(1.0).floor();
        let raw = if flipbook.stretch_to_lifetime {
            age_fraction.0 / age_fraction.1.max(1e-6) * frames
        } else {
            age_fraction.0 * flipbook.fps.eval(vars, rng, queries)
        };
        let mut frame = raw.floor().max(0.0);
        frame = if flipbook.looping {
            frame % frames
        } else {
            frame.min(frames - 1.0)
        };
        origin = [base[0] + step[0] * frame, base[1] + step[1] * frame];
    }
    if matches!(
        def.texture,
        TextureSource::Path(_) | TextureSource::Cosmetic
    ) {
        let [tw, th] = uv.texture_size;
        let [pu, pv, pw, ph] = placement;
        [
            pu + origin[0] / tw * pw,
            pv + origin[1] / th * ph,
            extent[0] / tw * pw,
            extent[1] / th * ph,
        ]
    } else {
        [origin[0], origin[1], extent[0], extent[1]]
    }
}

/// Packs the cell's clamped light channels without changing their values.
fn light_sample(world: &dyn ParticleWorld, cell: [i32; 3]) -> f32 {
    let (block, sky) = world.light(cell);
    f32::from(block.min(15) | (sky.min(15) << 4))
}

/// Samples each visible lit cell once, writing the packed light back without reordering instances.
/// `cells` is caller-owned scratch; its previous contents are discarded.
fn sample_particle_light(
    world: &dyn ParticleWorld,
    instances: &mut [(f32, ParticleInstance, Material)],
    cells: &mut Vec<([i32; 3], usize)>,
) -> (usize, usize) {
    cells.clear();
    cells.extend(
        instances
            .iter()
            .enumerate()
            .filter(|(_, (_, instance, _))| instance.axis_y[3] != 0.0)
            .map(|(index, (_, instance, _))| {
                let [x, y, z, _] = instance.center_light;
                ([x, y, z].map(|c| c.floor() as i32), index)
            }),
    );
    cells.sort_unstable_by_key(|&(cell, _)| cell);
    let mut last = None;
    let mut lookups = 0;
    for &(cell, index) in cells.iter() {
        let sample = match last {
            Some((previous, sample)) if previous == cell => sample,
            _ => {
                lookups += 1;
                light_sample(world, cell)
            }
        };
        instances[index].1.center_light[3] = sample;
        last = Some((cell, sample));
    }
    (lookups, cells.len() - lookups)
}

/// Evaluates one emitter in particle order and appends its visible instances.
fn emit_emitter(
    emitter: &mut Emitter,
    view: &ParticleView,
    cos_limit: f32,
    out: &mut Vec<(f32, ParticleInstance, Material)>,
    hides_box: &mut impl FnMut([f32; 3], [f32; 3]) -> bool,
    cave_hidden: &mut usize,
) {
    let def = std::sync::Arc::clone(&emitter.def);
    let local = def.emitter.local_position;
    let placement = emitter.texture.normalized();
    let (origin, basis, queries) = (emitter.pos, emitter.basis, emitter.queries.clone());
    let alpha_test = if def.material == Material::Alpha {
        1.0
    } else {
        0.0
    };
    let rng = &mut emitter.rng;
    for p in &mut emitter.particles {
        let position: [f32; 3] = if local {
            let rotated = transform(&basis, p.pos);
            std::array::from_fn(|i| origin[i] + rotated[i])
        } else {
            p.pos
        };
        let relative = sub(position, view.position);
        if !particle_may_draw(view, cos_limit, position) {
            continue;
        }
        if let Some(per_render) = &def.particle.per_render {
            per_render.eval(&mut p.vars, rng, &queries);
        }
        let size = [
            def.particle.billboard.size[0].eval(&mut p.vars, rng, &queries),
            def.particle.billboard.size[1].eval(&mut p.vars, rng, &queries),
        ];
        if !(size[0].abs() > 1e-5 && size[1].abs() > 1e-5) {
            continue;
        }
        let direction = match &def.particle.billboard.direction {
            DirectionMode::DeriveFromVelocity => {
                let velocity = if def.emitter.local_velocity {
                    transform(&basis, p.vel)
                } else {
                    p.vel
                };
                let speed_sq = dot(velocity, velocity);
                let threshold = def.particle.billboard.min_speed_threshold;
                (speed_sq > threshold * threshold)
                    .then(|| unit(velocity))
                    .flatten()
            }
            DirectionMode::Custom(vector) => unit([
                vector[0].eval(&mut p.vars, rng, &queries),
                vector[1].eval(&mut p.vars, rng, &queries),
                vector[2].eval(&mut p.vars, rng, &queries),
            ]),
        };
        let (mut right, mut up) = basis_for(
            def.particle.billboard.facing,
            view,
            &basis,
            position,
            direction,
        );
        if p.rotation != 0.0
            && !matches!(
                def.particle.billboard.facing,
                Facing::DirectionX | Facing::DirectionY | Facing::DirectionZ
            )
        {
            let (sin, cos) = p.rotation.to_radians().sin_cos();
            let (r, u) = (right, up);
            right = std::array::from_fn(|i| r[i] * cos + u[i] * sin);
            up = std::array::from_fn(|i| u[i] * cos - r[i] * sin);
        }
        let mut color = tint_of(&def.particle.tint, &mut p.vars, rng, &queries);
        let uv = uv_of(
            &def.particle.billboard,
            &def,
            placement,
            (p.age, p.lifetime),
            &mut p.vars,
            rng,
            &queries,
        );
        // Cutout coverage comes from the sprite, not tint alpha. Native dust and
        // explosion definitions deliberately author zero-alpha RGB gradients.
        color[3] = if def.material == Material::Alpha {
            1.0
        } else {
            color[3].clamp(0.0, 1.0)
        };
        // The stock blends scale colour by alpha; pack-chosen factors show it at zero alpha.
        if color[3] <= 0.0 && !matches!(def.material, Material::Custom(_)) {
            continue;
        }
        // Each effect draws independent quads, including beam and trail pieces. The sum
        // of the absolute edge vectors encloses every corner, even after rotation or scale.
        let extent: [f32; 3] =
            std::array::from_fn(|i| (right[i] * size[0]).abs() + (up[i] * size[1]).abs());
        // Round outward so a corner on a section boundary cannot lose its neighbour.
        let low = std::array::from_fn(|i| (position[i] - extent[i]).next_down());
        let high = std::array::from_fn(|i| (position[i] + extent[i]).next_up());
        if low.iter().chain(&high).all(|value| value.is_finite()) && hides_box(low, high) {
            *cave_hidden += 1;
            continue;
        }
        let instance = ParticleInstance {
            center_light: [position[0], position[1], position[2], 0.0],
            axis_x: [
                right[0] * size[0],
                right[1] * size[0],
                right[2] * size[0],
                alpha_test,
            ],
            axis_y: [
                up[0] * size[1],
                up[1] * size[1],
                up[2] * size[1],
                f32::from(def.particle.lit),
            ],
            uv,
            texture_bounds: if matches!(
                def.texture,
                TextureSource::Path(_) | TextureSource::Cosmetic
            ) {
                placement
            } else {
                [0.0; 4]
            },
            color: [
                color[0].clamp(0.0, 1.0),
                color[1].clamp(0.0, 1.0),
                color[2].clamp(0.0, 1.0),
                color[3],
            ],
        };
        let depth = dot(relative, view.forward);
        out.push((depth, instance, def.material));
    }
}

/// Frame-to-frame buffers for draw-list building; contents never outlive one build.
#[derive(Default)]
pub(super) struct DrawScratch {
    instances: Vec<(f32, ParticleInstance, Material)>,
    cells: Vec<([i32; 3], usize)>,
    lists: DrawLists,
    retention: [render_model::CapacityRetention; 5],
}

impl ParticleSystem {
    /// Builds the frame's draw lists against `view`, evaluating per-render expressions.
    pub fn build_draw(&mut self, view: &ParticleView, world: &dyn ParticleWorld) -> DrawLists {
        self.build_draw_with_visibility(view, world, |_, _| false)
    }

    /// Builds instances, omitting a quad only when `hides_box` proves its entire world
    /// bounds hidden. Simulation and per-render expressions still advance normally.
    pub fn build_draw_with_visibility(
        &mut self,
        view: &ParticleView,
        world: &dyn ParticleWorld,
        hides_box: impl FnMut([f32; 3], [f32; 3]) -> bool,
    ) -> DrawLists {
        let mut lists = DrawLists::default();
        self.build_draw_into_with_visibility(view, world, hides_box, &mut lists);
        lists
    }

    /// Rebuilds system-owned output without discarding its capacity between rendered frames.
    pub fn build_draw_reusing_with_visibility(
        &mut self,
        view: &ParticleView,
        world: &dyn ParticleWorld,
        hides_box: impl FnMut([f32; 3], [f32; 3]) -> bool,
    ) -> &DrawLists {
        let mut lists = std::mem::take(&mut self.draw_scratch.lists);
        self.build_draw_into_with_visibility(view, world, hides_box, &mut lists);
        self.draw_scratch.lists = lists;
        &self.draw_scratch.lists
    }

    /// Replaces caller-owned lists, preserving expression evaluation and material order.
    pub fn build_draw_into_with_visibility(
        &mut self,
        view: &ParticleView,
        world: &dyn ParticleWorld,
        mut hides_box: impl FnMut([f32; 3], [f32; 3]) -> bool,
        lists: &mut DrawLists,
    ) {
        let cos_limit = view.cos_limit();
        let mut scratch = std::mem::take(&mut self.draw_scratch);
        let collected = &mut scratch.instances;
        collected.clear();
        let mut cave_hidden = 0;
        for emitter in self.emitters_mut() {
            emit_emitter(
                emitter,
                view,
                cos_limit,
                collected,
                &mut hides_box,
                &mut cave_hidden,
            );
        }
        let (light_lookups, light_cache_hits) =
            sample_particle_light(world, collected, &mut scratch.cells);
        collected.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
        let (mut opaque, mut add) = (0, 0);
        lists.custom_blends.clear();
        for (_, _, material) in collected.iter() {
            match *material {
                Material::Alpha => opaque += 1,
                Material::Blend => {}
                Material::Add => add += 1,
                Material::Custom(blend) => {
                    add += 1;
                    match lists.custom_blends.iter_mut().find(|run| run.0 == blend) {
                        Some((_, count)) => *count += 1,
                        None => lists.custom_blends.push((blend, 1)),
                    }
                }
            }
        }
        for (list, count) in [
            (&mut lists.opaque, opaque),
            (&mut lists.blend, collected.len() - opaque - add),
            (&mut lists.add, add),
        ] {
            list.clear();
            list.reserve(count);
        }
        lists.cave_hidden = cave_hidden;
        lists.light_lookups = light_lookups;
        lists.light_cache_hits = light_cache_hits;
        for &(_, instance, material) in collected.iter() {
            match material {
                Material::Alpha => lists.opaque.push(instance),
                Material::Blend => lists.blend.push(instance),
                Material::Add => lists.add.push(instance),
                Material::Custom(_) => {}
            }
        }
        for &(blend, _) in &lists.custom_blends {
            lists.add.extend(
                collected
                    .iter()
                    .filter(|(_, _, material)| *material == Material::Custom(blend))
                    .map(|&(_, instance, _)| instance),
            );
        }
        trim(collected, &mut scratch.retention[0]);
        trim(&mut scratch.cells, &mut scratch.retention[1]);
        for (list, retention) in [&mut lists.opaque, &mut lists.blend, &mut lists.add]
            .into_iter()
            .zip(&mut scratch.retention[2..])
        {
            trim(list, retention);
        }
        self.draw_scratch = scratch;
    }
}

/// Releases an oversized draw allocation only after consecutive low-use frames.
fn trim<T>(values: &mut Vec<T>, retention: &mut render_model::CapacityRetention) {
    let target = retention.target(values.capacity(), values.len(), 0);
    if target < values.capacity() {
        values.shrink_to(target);
    }
}

const _: () = assert!(std::mem::size_of::<ParticleInstance>() == 96);

#[cfg(test)]
#[path = "draw/reuse_tests.rs"]
mod reuse_tests;

#[cfg(test)]
mod blend_tests;

#[cfg(test)]
mod facing_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{emitter::SpawnRequest, world::EmptyWorld};

    pub(super) fn view() -> ParticleView {
        ParticleView {
            position: [0.0, 0.0, 0.0],
            right: [1.0, 0.0, 0.0],
            up: [0.0, 1.0, 0.0],
            forward: [0.0, 0.0, -1.0],
            half_diagonal: 1.0,
        }
    }

    pub(super) const EFFECT: &str = r#"{"particle_effect":{"description":{"identifier":"minecraft:quad","basic_render_parameters":{"material":"particles_alpha","texture":"textures/none"}},
      "components":{
        "minecraft:emitter_lifetime_once":{"active_time":1},
        "minecraft:emitter_rate_instant":{"num_particles":1},
        "minecraft:emitter_shape_point":{},
        "minecraft:particle_lifetime_expression":{"max_lifetime":2},
        "minecraft:particle_appearance_billboard":{"size":[0.5,0.25],"facing_camera_mode":"rotate_xyz","uv":{"texture_width":16,"texture_height":16,"uv":[8,0],"uv_size":[8,8]}},
        "minecraft:particle_appearance_tinting":{"color":[1,0.5,0,0.5]}}}}"#;

    fn system_with_particle(z: f32) -> ParticleSystem {
        let mut system = ParticleSystem::default();
        assert!(system.register_effect(EFFECT.as_bytes()));
        system.spawn(&SpawnRequest {
            effect: "minecraft:quad".into(),
            position: [0.0, 0.0, z],
            ..SpawnRequest::default()
        });
        system.tick(0.02, &EmptyWorld);
        system
    }

    #[test]
    fn instance_carries_size_uv_and_tint() {
        let mut system = system_with_particle(-5.0);
        let lists = system.build_draw(&view(), &EmptyWorld);
        assert_eq!(lists.opaque.len(), 1);
        let instance = lists.opaque[0];
        assert_eq!(instance.axis_x[0], 0.5);
        assert_eq!(instance.axis_y[1], 0.25);
        assert_eq!(instance.color[3], 1.0);
        assert_eq!(instance.color[..3], [1.0, 0.5, 0.0]);
        assert_eq!(
            instance.axis_y[3], 0.0,
            "unlit effect bypasses the lightmap"
        );
        // Missing texture falls back to the 1x1 white texel: u origin is half of a 1px placement.
        assert!(instance.uv[2] > 0.0);
    }

    #[test]
    fn cutout_particles_ignore_tint_alpha_while_blended_particles_keep_it() {
        for material in ["particles_alpha", "particles_blend", "particles_add"] {
            for alpha in [0.0, 0.5, 1.0] {
                for gradient in [false, true] {
                    let mut definition: serde_json::Value = serde_json::from_str(EFFECT).unwrap();
                    let effect = &mut definition["particle_effect"];
                    effect["description"]["basic_render_parameters"]["material"] = material.into();
                    let color = serde_json::json!([1.0, 0.5, 0.0, alpha]);
                    effect["components"]["minecraft:particle_appearance_tinting"]["color"] =
                        if gradient {
                            serde_json::json!({"gradient": {"0.0": color}, "interpolant": 0})
                        } else {
                            color
                        };
                    // Immediate expression expiry still emits its initial burst, as in dust.
                    if gradient {
                        effect["components"]
                            .as_object_mut()
                            .unwrap()
                            .remove("minecraft:emitter_lifetime_once");
                        effect["components"]["minecraft:emitter_lifetime_expression"] =
                            serde_json::json!({"expiration_expression": 1});
                    }
                    let mut system = ParticleSystem::default();
                    assert!(system.register_effect(&serde_json::to_vec(&definition).unwrap()));
                    system.spawn(&SpawnRequest {
                        effect: "minecraft:quad".into(),
                        position: [0.0, 0.0, -5.0],
                        ..SpawnRequest::default()
                    });
                    system.tick(0.02, &EmptyWorld);
                    assert_eq!(system.live_particles(), 1);
                    let lists = system.build_draw(&view(), &EmptyWorld);
                    let instances = match material {
                        "particles_alpha" => &lists.opaque,
                        "particles_blend" => &lists.blend,
                        _ => &lists.add,
                    };
                    let cutout = material == "particles_alpha";
                    assert_eq!(
                        instances.len(),
                        usize::from(cutout || alpha > 0.0),
                        "{material}, alpha={alpha}, gradient={gradient}"
                    );
                    if let Some(instance) = instances.first() {
                        assert_eq!(
                            instance.color,
                            [1.0, 0.5, 0.0, if cutout { 1.0 } else { alpha }]
                        );
                        assert_eq!(
                            instance.axis_x[3],
                            f32::from(cutout),
                            "cutout texture coverage must still be tested by the shader"
                        );
                    }
                    for _ in 0..41 {
                        system.tick(0.05, &EmptyWorld);
                    }
                    assert_eq!((system.emitter_count(), system.live_particles()), (0, 0));
                }
            }
        }
    }

    #[test]
    fn captured_cutout_effect_reaches_the_draw_list() {
        let Some(path) = std::env::var_os("CINNABAR_CUTOUT_PARTICLE_FIXTURE") else {
            eprintln!("SKIP cutout particle fixture: CINNABAR_CUTOUT_PARTICLE_FIXTURE is unset");
            return;
        };
        let Ok(bytes) = std::fs::read(&path) else {
            eprintln!(
                "SKIP cutout particle fixture: missing {}",
                std::path::Path::new(&path).display()
            );
            return;
        };
        let def = crate::def::parse_effect(&bytes).unwrap();
        assert_eq!(def.material, Material::Alpha);
        let mut system = ParticleSystem::default();
        assert!(system.register_effect(&bytes));
        system.spawn(&crate::named_request(
            &def.identifier,
            [0.0, 0.0, -5.0],
            None,
        ));
        system.tick(0.02, &EmptyWorld);
        assert!(system.live_particles() > 0, "fixture must emit its burst");
        let lists = system.build_draw(&view(), &EmptyWorld);
        assert!(
            !lists.opaque.is_empty(),
            "{} must reach the renderer",
            def.identifier
        );
        assert!(
            lists
                .opaque
                .iter()
                .all(|instance| instance.color[3] == 1.0 && instance.axis_x[3] == 1.0)
        );
    }

    #[test]
    fn material_selects_depth_writing_and_translucent_draws() {
        for (material, depth_writing, additive, alpha_test) in [
            ("particles_alpha", true, false, 1.0),
            ("particles_opaque", true, false, 1.0),
            ("particles_blend", false, false, 0.0),
            ("particles_add", false, true, 0.0),
        ] {
            let mut system = ParticleSystem::default();
            assert!(system.register_effect(EFFECT.replace("particles_alpha", material).as_bytes()));
            system.spawn(&SpawnRequest {
                effect: "minecraft:quad".into(),
                position: [0.0, 0.0, -5.0],
                ..SpawnRequest::default()
            });
            system.tick(0.02, &EmptyWorld);
            let lists = system.build_draw(&view(), &EmptyWorld);
            assert_eq!(lists.opaque.len(), usize::from(depth_writing));
            assert_eq!(lists.blend.len(), usize::from(!depth_writing && !additive));
            assert_eq!(lists.add.len(), usize::from(additive));
            let instance = lists
                .opaque
                .iter()
                .chain(&lists.blend)
                .chain(&lists.add)
                .next()
                .unwrap();
            assert_eq!(instance.axis_x[3], alpha_test);
        }
    }

    #[test]
    fn translucent_particles_sort_by_view_depth_when_radial_distance_disagrees() {
        for material in ["particles_blend", "particles_add"] {
            let mut system = ParticleSystem::default();
            assert!(system.register_effect(EFFECT.replace("particles_alpha", material).as_bytes()));
            for position in [[3.0, 0.0, -4.0], [0.0, 0.0, -4.5]] {
                system.spawn(&SpawnRequest {
                    effect: "minecraft:quad".into(),
                    position,
                    ..SpawnRequest::default()
                });
            }
            system.tick(0.02, &EmptyWorld);
            let lists = system.build_draw(&view(), &EmptyWorld);
            let depths = lists
                .blend
                .iter()
                .chain(&lists.add)
                .map(|particle| particle.center_light[2])
                .collect::<Vec<_>>();
            assert_eq!(depths, [-4.5, -4.0], "{material}");
        }
    }

    #[test]
    fn lit_particles_publish_both_light_channels_without_a_brightness_floor() {
        struct CellLight(u8, u8);
        impl ParticleWorld for CellLight {
            fn solid_boxes(&self, _: [f32; 3], _: [f32; 3], _: &mut Vec<[f32; 6]>) {}
            fn light(&self, cell: [i32; 3]) -> (u8, u8) {
                assert_eq!(cell, [0, 0, -5]);
                (self.0, self.1)
            }
            fn fluid(&self, _: [i32; 3]) -> super::super::world::Fluid {
                super::super::world::Fluid::None
            }
        }
        let effect = EFFECT.replace(
            "\"minecraft:particle_appearance_tinting\"",
            "\"minecraft:particle_appearance_lighting\":{},\"minecraft:particle_appearance_tinting\"",
        );
        let mut system = ParticleSystem::default();
        assert!(system.register_effect(effect.as_bytes()));
        system.spawn(&SpawnRequest {
            effect: "minecraft:quad".into(),
            position: [0.0, 0.0, -5.0],
            ..SpawnRequest::default()
        });
        system.tick(0.02, &EmptyWorld);
        for (block, sky) in [(0, 0), (0, 15), (10, 0), (7, 12), (255, 255)] {
            let instance = system.build_draw(&view(), &CellLight(block, sky)).opaque[0];
            assert_eq!(
                instance.center_light[3],
                f32::from(block.min(15) | (sky.min(15) << 4))
            );
            assert_eq!(instance.axis_y[3], 1.0);
        }
    }

    #[test]
    fn hidden_particles_keep_simulating_and_retire_normally() {
        let effect = EFFECT.replace(
            "\"minecraft:emitter_shape_point\":{}",
            "\"minecraft:emitter_shape_point\":{},\"minecraft:particle_initial_speed\":[1,0,0],\"minecraft:particle_motion_dynamic\":{},\"minecraft:particle_initialization\":{\"per_render_expression\":\"variable.draw_random = math.random(0,1);\"}",
        ).replace("[1,0.5,0,0.5]", "[\"math.random(0,1)\",0.5,0,0.5]");
        let spawn = || {
            let mut system = ParticleSystem::default();
            assert!(system.register_effect(effect.as_bytes()));
            system.spawn(&SpawnRequest {
                effect: "minecraft:quad".into(),
                position: [0.0, 0.0, -5.0],
                ..SpawnRequest::default()
            });
            system.tick(0.02, &EmptyWorld);
            system
        };
        let mut hidden = spawn();
        let mut visible = spawn();
        for _ in 0..10 {
            let lists = hidden.build_draw_with_visibility(&view(), &EmptyWorld, |_, _| true);
            assert_eq!(lists.cave_hidden, 1);
            assert!(lists.opaque.is_empty());
            assert_eq!(visible.build_draw(&view(), &EmptyWorld).opaque.len(), 1);
            hidden.tick(0.02, &EmptyWorld);
            visible.tick(0.02, &EmptyWorld);
            let a = &hidden.emitters_mut()[0].particles[0];
            let b = &visible.emitters_mut()[0].particles[0];
            assert_eq!((a.age, a.pos, a.vel), (b.age, b.pos, b.vel));
            assert_eq!(
                a.vars.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                b.vars.iter().map(|v| v.to_bits()).collect::<Vec<_>>()
            );
        }
        assert!(hidden.emitters_mut()[0].particles[0].age > 0.1);
        assert!(hidden.emitters_mut()[0].particles[0].pos[0] > 0.1);
        assert_eq!(
            hidden.build_draw(&view(), &EmptyWorld).opaque,
            visible.build_draw(&view(), &EmptyWorld).opaque
        );
        for _ in 0..10 {
            hidden.tick(0.25, &EmptyWorld);
        }
        assert_eq!(hidden.live_particles(), 0);
    }

    #[test]
    fn visibility_bounds_enclose_rotated_scaled_local_quads() {
        let mut system = ParticleSystem::default();
        let effect = EFFECT.replace(
            "\"minecraft:emitter_shape_point\":{}",
            "\"minecraft:emitter_local_space\":{\"position\":true},\"minecraft:emitter_shape_point\":{}",
        ).replace("rotate_xyz", "emitter_transform_xy");
        assert!(system.register_effect(effect.as_bytes()));
        system.spawn(&SpawnRequest {
            effect: "minecraft:quad".into(),
            position: [0.0, 0.0, -5.0],
            basis: Some([[2.0, 0.0, 0.0], [0.0, 3.0, 0.0], [0.0, 0.0, 1.0]]),
            ..SpawnRequest::default()
        });
        system.tick(0.02, &EmptyWorld);
        system.emitters_mut()[0].particles[0].rotation = 45.0;
        let mut bounds = None;
        let lists = system.build_draw_with_visibility(&view(), &EmptyWorld, |low, high| {
            bounds = Some((low, high));
            false
        });
        let (low, high) = bounds.unwrap();
        let instance = lists.opaque[0];
        for x in [-1.0, 1.0] {
            for y in [-1.0, 1.0] {
                for i in 0..3 {
                    let corner =
                        instance.center_light[i] + x * instance.axis_x[i] + y * instance.axis_y[i];
                    assert!(corner >= low[i] - 1e-5 && corner <= high[i] + 1e-5);
                }
            }
        }
        assert!(high[0] - low[0] > 1.0);
        assert!(high[1] - low[1] > 1.5);
    }

    #[test]
    fn particles_behind_the_camera_are_culled() {
        let mut system = system_with_particle(8.0);
        assert!(system.build_draw(&view(), &EmptyWorld).opaque.is_empty());
    }

    #[test]
    fn far_particles_are_culled() {
        let mut system = system_with_particle(-100.0);
        let mut far = view();
        far.position = [0.0, 0.0, 100.0];
        assert!(system.build_draw(&far, &EmptyWorld).opaque.is_empty());
    }

    /// A beam whose emitter sits at its midpoint, sized `[half length, half thickness]` and
    /// facing along a supplied unit axis.
    const BEAM: &str = r#"{"particle_effect":{"description":{"identifier":"test:beam","basic_render_parameters":{"material":"particles_add","texture":"textures/none"}},
      "components":{
        "minecraft:emitter_rate_instant":{"num_particles":1},
        "minecraft:emitter_lifetime_once":{"active_time":1},
        "minecraft:emitter_shape_point":{"offset":[
          "variable.axis_x * variable.half_length","variable.axis_y * variable.half_length","variable.axis_z * variable.half_length"]},
        "minecraft:particle_lifetime_expression":{"max_lifetime":1},
        "minecraft:particle_appearance_billboard":{"size":["variable.half_length","variable.thickness"],
          "facing_camera_mode":"lookat_direction",
          "direction":{"mode":"custom","custom_direction":["variable.axis_x","variable.axis_y","variable.axis_z"]}}}}}"#;

    #[test]
    fn lookat_direction_stretches_the_width_along_the_direction() {
        let mut system = ParticleSystem::default();
        assert!(system.register_effect(BEAM.as_bytes()));
        system.spawn(&SpawnRequest {
            effect: "test:beam".into(),
            position: [0.0, -1.5, -6.0],
            variables: vec![
                ("axis_x".into(), 0.0),
                ("axis_y".into(), 1.0),
                ("axis_z".into(), 0.0),
                ("half_length".into(), 1.5),
                ("thickness".into(), 0.25),
            ],
            ..SpawnRequest::default()
        });
        system.tick(0.02, &EmptyWorld);
        let lists = system.build_draw(&view(), &EmptyWorld);
        assert_eq!(lists.add.len(), 1);
        let instance = lists.add[0];
        let close = |a: [f32; 3], b: [f32; 3]| (0..3).all(|i| (a[i] - b[i]).abs() < 1e-4);
        let [x, y, z, _] = instance.center_light;
        assert!(close([x, y, z], [0.0, 0.0, -6.0]), "{instance:?}");
        let [x, y, z, _] = instance.axis_x;
        assert!(close([x, y, z], [0.0, 1.5, 0.0]), "{instance:?}");
        let [x, y, z, _] = instance.axis_y;
        assert!(close([x.abs(), y, z], [0.25, 0.0, 0.0]), "{instance:?}");
    }

    #[test]
    fn lookat_basis_is_orthonormal_toward_the_camera() {
        let (right, up) = basis_for(
            Facing::LookatXyz,
            &view(),
            &[[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            [3.0, 1.0, -4.0],
            None,
        );
        assert!(dot(right, up).abs() < 1e-5);
        assert!((dot(right, right) - 1.0).abs() < 1e-4);
    }

    #[test]
    fn lookat_quads_stay_upright_under_a_pitched_camera() {
        use std::f32::consts::FRAC_1_SQRT_2;

        let pitched = ParticleView {
            up: [0.0, FRAC_1_SQRT_2, -FRAC_1_SQRT_2],
            forward: [0.0, -FRAC_1_SQRT_2, -FRAC_1_SQRT_2],
            ..view()
        };
        let (right, up) = basis_for(
            Facing::LookatXyz,
            &pitched,
            &[[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            [4.0, -5.0, -3.0],
            None,
        );
        assert!(right[1].abs() < 1e-5, "{right:?}");
        assert!(up[1] > 0.0, "{up:?}");
    }
}

#[cfg(test)]
#[path = "draw/light_tests.rs"]
mod light_tests;
