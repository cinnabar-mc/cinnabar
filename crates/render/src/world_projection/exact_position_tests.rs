//! Entities, items, name tags and particles appear at their exact places. Far from the origin 32-bit
//! positions lie up to 1/64 block apart, so what rounding took from an eye and from a drawn thing has
//! to reach the picture through their remainders.
use crate::actor_raster::{RasterBatch, RasterScene, cube, raster_batch};
use crate::gpu_snapshot::{self, Draw, Gpu, SNAPSHOT_SIDE};
use crate::{nametag_render::shader as nametag_shader, shader_source};
use bevy::math::{DVec2, DVec3, Vec3};

/// Blocks between the eye and what it looks at. Through this narrow lens a step between 32-bit
/// positions is several pixels wide.
const DISTANCE: f64 = 1.5;
const FOV_RADIANS: f32 = 0.35;

/// An eye and a thing in front of it.
#[derive(Clone, Copy)]
struct Scene {
    eye: DVec3,
    thing: DVec3,
    /// Whether remainders reach the shader. Without them it draws the rounded positions.
    exact: bool,
}

impl Scene {
    /// The view uniform for a lens looking along `forward`.
    fn view(&self, gpu: &Gpu, forward: Vec3, up: Vec3) -> wgpu::Buffer {
        gpu.buffer(&self.view_words(forward, up), wgpu::BufferUsages::UNIFORM)
    }

    fn view_words(&self, forward: Vec3, up: Vec3) -> Vec<f32> {
        let lens = glam::camera::rh::proj::directx::perspective_infinite_reverse(
            FOV_RADIANS,
            1.0,
            render_api::CAMERA_NEAR_PLANE_BLOCKS,
        ) * glam::camera::rh::view::look_to_mat4(Vec3::ZERO, forward, up);
        let eye = if self.exact {
            self.eye
        } else {
            self.eye.as_vec3().as_dvec3()
        };
        gpu_snapshot::exact_view(lens, eye)
    }

    /// The thing's 32-bit position and what rounding took from it.
    fn position(&self) -> ([f32; 3], [f32; 3]) {
        let rounded = self.thing.as_vec3();
        let remainder = (self.thing - rounded.as_dvec3()).as_vec3();
        (
            rounded.to_array(),
            if self.exact { remainder } else { Vec3::ZERO }.to_array(),
        )
    }
}

/// Draws the top of a small post from above.
fn actor(gpu: &Gpu, scene: Scene) -> Vec<u8> {
    let vertices = cube([4, 1, 4], true, false);
    let ([x, y, z], position_remainder) = scene.position();
    let instance = render_model::ActorGpuInstance {
        world_from_actor: [[1.0, 0.0, 0.0, x], [0.0, 1.0, 0.0, y], [0.0, 0.0, 1.0, z]],
        position_remainder,
        partial_tick: 1.0,
        uv_anim: render_model::IDENTITY_UV_ANIM,
        light: render_model::pack_actor_light(15, 15),
        multitexture_layers: [u32::MAX; 2],
        material: render_model::ActorMaterial::default().gpu_word(),
        ..Default::default()
    };
    let count = vertices.len() as u32;
    raster_batch(
        gpu,
        RasterBatch {
            vertices: &vertices,
            geometry: &[render_model::ActorRigGeometrySpan {
                first_vertex: 0,
                vertex_count: count,
            }],
            instances: &[instance],
            draws: &[(0..count, 0..1)],
        },
        RasterScene {
            view: &scene.view_words(Vec3::NEG_Y, Vec3::NEG_Z),
            world_from_actor: instance.world_from_actor,
            texture_size: [2, 1],
            texels: &[[255; 4]; 2],
        },
    )
}

/// Draws a sprite standing upright before the eye.
fn dropped_item(gpu: &Gpu, scene: Scene) -> Vec<u8> {
    let mut source = shader_source::standalone(include_str!("../dropped_item.wesl"), &[])
        .replace("@vertex\nfn item_vertex", "fn item_vertex");
    source.push_str(
        r#"
@group(0) @binding(19) var<uniform> placed: array<vec4<f32>, 2>;
@vertex fn placed_item_vertex(@builtin(vertex_index) index: u32) -> VertexOutput {
    let corners = array(vec2(-1.0, -1.0), vec2(1.0, -1.0), vec2(1.0, 1.0), vec2(-1.0, -1.0), vec2(1.0, 1.0), vec2(-1.0, 1.0));
    return item_vertex(VertexInput(
        vec3(corners[index] * 0.1, 0.0), vec2(0.5), vec3(0.0, 1.0, 0.0),
        vec4(1.0, 0.0, 0.0, placed[0].x), vec4(0.0, 1.0, 0.0, placed[0].y), vec4(0.0, 0.0, 1.0, placed[0].z),
        vec4(0u, 15u, 15u, 0u), 0u, vec4(1.0), vec4(0.0, placed[1].xyz), vec2(0.0),
    ));
}
"#,
    );
    let source = one_group(&source);
    let ([x, y, z], [rx, ry, rz]) = scene.position();
    let placed = gpu.buffer(
        &[x, y, z, 0.0, rx, ry, rz, 0.0],
        wgpu::BufferUsages::UNIFORM,
    );
    let environment = gpu.buffer(&[1.0_f32, 0.0, 0.0, 0.0], wgpu::BufferUsages::UNIFORM);
    let mut atmosphere = [0.0; 40];
    atmosphere[19] = 100.0;
    atmosphere[20] = 200.0;
    let atmosphere = gpu.buffer(&atmosphere, wgpu::BufferUsages::UNIFORM);
    let view = scene.view(gpu, Vec3::NEG_Z, Vec3::Y);
    let sprite = white(gpu, wgpu::TextureViewDimension::D2Array);
    let glint = gpu.blank_texture_view();
    let lightmap = gpu.lightmap(&[1.0; 256 * 4]);
    let sampler = gpu.device.create_sampler(&Default::default());
    let texture = wgpu::BindingResource::TextureView;
    let bindings = [
        (0, view.as_entire_binding()),
        (1, texture(&sprite)),
        (2, wgpu::BindingResource::Sampler(&sampler)),
        (3, environment.as_entire_binding()),
        (4, texture(&glint)),
        (5, wgpu::BindingResource::Sampler(&sampler)),
        (19, placed.as_entire_binding()),
        (20, wgpu::BindingResource::TextureView(&lightmap)),
        (21, atmosphere.as_entire_binding()),
    ];
    draw(
        gpu,
        &source,
        ["placed_item_vertex", "item_fragment"],
        bindings,
    )
}

/// Draws a label's plate, which always faces the eye.
fn nametag(gpu: &Gpu, scene: Scene) -> Vec<u8> {
    let shader = nametag_shader::from_wesl(include_str!("../nametag.wesl"), "far nametag");
    let source = shader_source::standalone(shader.source.as_str(), &[]);
    let (anchor, anchor_remainder) = scene.position();
    let plate = render_model::NametagRecord {
        anchor,
        anchor_remainder,
        rect: [-4.0, -4.0, 4.0, 4.0],
        uv: [0.0, 0.0, -1.0, -1.0],
        color: [1.0; 4],
        ..Default::default()
    };
    let view = scene.view(gpu, Vec3::NEG_Z, Vec3::Y);
    let records = gpu.buffer(bytemuck::cast_slice(&[plate]), wgpu::BufferUsages::STORAGE);
    let atlas = white(gpu, wgpu::TextureViewDimension::D2);
    let sampler = gpu.device.create_sampler(&Default::default());
    let clock = gpu.buffer(
        bytemuck::bytes_of(&[0.0_f32; 2]),
        wgpu::BufferUsages::UNIFORM,
    );
    let bindings = [
        (0, view.as_entire_binding()),
        (1, records.as_entire_binding()),
        (2, wgpu::BindingResource::TextureView(&atlas)),
        (3, wgpu::BindingResource::Sampler(&sampler)),
        (4, clock.as_entire_binding()),
    ];
    draw(
        gpu,
        &source,
        ["nametag_vertex", "nametag_fragment"],
        bindings,
    )
}

fn particle(gpu: &Gpu, scene: Scene) -> Vec<u8> {
    let source = one_group(&shader_source::standalone(
        include_str!("../particles.wesl"),
        &[],
    ));
    let ([x, y, z], [rx, _, rz]) = scene.position();
    let record = particles::ParticleInstance {
        center_light: [x, y, z, 0.0],
        axis_x: [0.1, 0.0, 0.0, rx],
        axis_y: [0.0, 0.1, 0.0, rz],
        uv: [0.0, 0.0, 1.0, 1.0],
        texture_bounds: [0.0; 4],
        color: [1.0; 4],
    };
    let view = scene.view(gpu, Vec3::NEG_Z, Vec3::Y);
    let records = gpu.buffer(bytemuck::cast_slice(&[record]), wgpu::BufferUsages::STORAGE);
    let atlas = white(gpu, wgpu::TextureViewDimension::D2);
    let lightmap = gpu.lightmap(&[1.0; 256 * 4]);
    let sampler = gpu.device.create_sampler(&Default::default());
    let bindings = [
        (0, view.as_entire_binding()),
        (1, records.as_entire_binding()),
        (2, wgpu::BindingResource::TextureView(&atlas)),
        (3, wgpu::BindingResource::Sampler(&sampler)),
        (20, wgpu::BindingResource::TextureView(&lightmap)),
    ];
    draw(
        gpu,
        &source,
        ["particle_vertex", "particle_fragment"],
        bindings,
    )
}

/// The harness binds a single group; the shared lighting uniforms move into it.
fn one_group(source: &str) -> String {
    source
        .replace("@group(1) @binding(0)", "@group(0) @binding(20)")
        .replace("@group(1) @binding(1)", "@group(0) @binding(21)")
}

/// A single opaque white texel.
fn white(gpu: &Gpu, dimension: wgpu::TextureViewDimension) -> wgpu::TextureView {
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("white texel"),
        size: wgpu::Extent3d::default(),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        texture_binding_view_dimension: None,
        view_formats: &[],
    });
    gpu.queue.write_texture(
        texture.as_image_copy(),
        &[255; 4],
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4),
            rows_per_image: Some(1),
        },
        texture.size(),
    );
    texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(dimension),
        ..Default::default()
    })
}

fn draw<const N: usize>(
    gpu: &Gpu,
    source: &str,
    [vertex, fragment]: [&str; 2],
    bindings: [(u32, wgpu::BindingResource<'_>); N],
) -> Vec<u8> {
    let bindings = bindings.map(|(binding, resource)| wgpu::BindGroupEntry { binding, resource });
    gpu.render(
        source,
        vertex,
        &[Draw {
            fragment,
            vertices: 0..6,
            bindings: &bindings,
            blend: None,
            write_depth: true,
        }],
    )
}

/// The middle of everything drawn of `name`, in pixels.
fn middle(name: &str, pixels: &[u8]) -> DVec2 {
    let mut sum = DVec2::ZERO;
    let mut drawn = 0.0;
    for (index, pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
        if *pixel != pixels[..4] {
            let index = index as u32;
            sum += DVec2::new(
                f64::from(index % SNAPSHOT_SIDE),
                f64::from(index / SNAPSHOT_SIDE),
            );
            drawn += 1.0;
        }
    }
    assert!(
        drawn > 1000.0,
        "only {drawn} pixels of the {name} were drawn"
    );
    sum / drawn
}

#[test]
fn things_far_from_the_origin_are_drawn_where_they_are_drawn_beside_it() {
    let Some(gpu) = Gpu::for_fixture("things far from the origin") else {
        return;
    };
    let far = DVec3::new(150_000.0, 64.0, -150_000.0);
    // Where each thing lies from the eye, before the eye and the thing move by different amounts.
    let before = DVec3::new(0.0, 0.0, -DISTANCE);
    // The post stands 0.375 blocks off its origin, towards +X because rigs mirror authored X.
    let below = DVec3::new(-0.375, -DISTANCE, 0.375);
    for (name, render, ahead) in [
        ("entity", actor as fn(&Gpu, Scene) -> Vec<u8>, below),
        ("item", dropped_item, before),
        ("name tag", nametag, before),
        ("particle", particle, before),
    ] {
        let mut rounded_error: f64 = 0.0;
        for step in 0..6 {
            let step = f64::from(step);
            let eye = DVec3::new(0.0023, 0.0, -0.0017) * step;
            let thing = ahead + DVec3::new(-0.0031, 0.0007, 0.0029) * step;
            let drawn = |origin: DVec3, exact| {
                let scene = Scene {
                    eye: origin + eye,
                    thing: origin + thing,
                    exact,
                };
                middle(name, &render(&gpu, scene))
            };
            let near = drawn(DVec3::ZERO, true);
            let error = near.distance(drawn(far, true));
            assert!(error < 0.1, "{name}, step {step}: {error} px off");
            rounded_error = rounded_error.max(near.distance(drawn(far, false)));
        }
        assert!(
            rounded_error > 1.0,
            "{name}: rounded positions must be visibly off, {rounded_error} px"
        );
    }
}
