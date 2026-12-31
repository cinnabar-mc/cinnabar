use crate::lightmap_texture;
use bevy::prelude::{DetectChanges, IntoScheduleConfigs};
use bevy::{
    asset::{load_internal_asset, uuid_handle},
    ecs::{
        query::ROQueryItem,
        system::{SystemParamItem, lifetimeless::SRes},
    },
    prelude::{App, Commands, Handle, Res, ResMut, Resource, Shader, World},
    render::{
        Render, RenderApp, RenderSystems,
        render_phase::{PhaseItem, RenderCommand, RenderCommandResult, TrackedRenderPass},
        render_resource::{
            BindGroup, BindGroupEntry, BindGroupLayoutDescriptor, BindGroupLayoutEntry,
            BindingType, Buffer, BufferBindingType, BufferInitDescriptor, BufferSize, BufferUsages,
            PipelineCache, ShaderStages, ShaderType,
        },
        renderer::RenderDevice,
    },
};
use render_model::{LightmapInputs, native_lightmap_texels};
use render_scene::{WorldFullbright, WorldLighting, WorldPointLight, WorldPointLightSource};

use crate::atmosphere_render::AtmosphereUniform;

#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
struct PointLightUniform {
    enabled: [f32; 4],
    color: [f32; 4],
    sources: [[f32; 4]; 8],
    strengths: [[f32; 4]; 2],
}

impl From<WorldPointLight> for PointLightUniform {
    fn from(light: WorldPointLight) -> Self {
        let sources = [
            light.local,
            light.additional[0],
            light.additional[1],
            light.additional[2],
            light.additional[3],
            light.additional[4],
            light.additional[5],
            light.additional[6],
        ]
        .map(|source| source_uniform(source, light.enabled));
        let active = sources
            .iter()
            .filter(|(_, strength)| *strength > 0.0)
            .count();
        Self {
            enabled: [
                if light.enabled { 1.0 } else { 0.0 },
                active as f32,
                0.0,
                0.0,
            ],
            color: [
                finite_channel(light.color[0]),
                finite_channel(light.color[1]),
                finite_channel(light.color[2]),
                0.0,
            ],
            sources: std::array::from_fn(|index| sources[index].0),
            strengths: std::array::from_fn(|group| {
                std::array::from_fn(|channel| sources[group * 4 + channel].1)
            }),
        }
    }
}

fn source_uniform(source: WorldPointLightSource, enabled: bool) -> ([f32; 4], f32) {
    let radius = finite_nonnegative(source.radius);
    let strength = finite_channel(source.intensity);
    let active = enabled && radius > 0.0 && strength > 0.0;
    (
        [
            finite_position(source.position[0]),
            finite_position(source.position[1]),
            finite_position(source.position[2]),
            if active { radius } else { 0.0 },
        ],
        if active { strength } else { 0.0 },
    )
}

fn finite_nonnegative(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

fn finite_channel(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn finite_position(value: f32) -> f32 {
    if value.is_finite() { value } else { 0.0 }
}

#[derive(Resource)]
pub(crate) struct LightmapGpu {
    view: wgpu::TextureView,
    sampler: wgpu::Sampler,
    texels: [[u8; 4]; 256],
    pub(crate) bind_group: BindGroup,
    inputs: Option<LightmapInputs>,
    atmosphere: Buffer,
    point_light: Buffer,
    point_light_input: PointLightUniform,
}

/// Describes group one shared by every ordinary lit world pipeline.
pub(crate) fn layout() -> BindGroupLayoutDescriptor {
    BindGroupLayoutDescriptor::new(
        "world RGB lightmap",
        &[
            BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::VERTEX_FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 1,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: Some(AtmosphereUniform::min_size()),
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 2,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: BufferSize::new(
                        std::mem::size_of::<PointLightUniform>() as u64
                    ),
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 3,
                visibility: ShaderStages::VERTEX_FRAGMENT,
                ty: BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    )
}

#[derive(Resource)]
struct LightingInstalled;

/// Initializes every environment input [`prepare`] reads. [`install`] runs it on the main
/// world, which extracts them; a render world assembled without extraction runs it directly.
pub(crate) fn init_inputs(world: &mut World) {
    world.init_resource::<WorldLighting>();
    world.init_resource::<WorldFullbright>();
    world.init_resource::<WorldPointLight>();
}

/// Installs one lightmap upload, independent of terrain or actor publication revisions.
pub(crate) fn install(app: &mut App) {
    init_inputs(app.world_mut());
    let Some(render_app) = app.get_sub_app(RenderApp) else {
        return;
    };
    if render_app.world().contains_resource::<LightingInstalled>() {
        return;
    }
    app.sub_app_mut(RenderApp)
        .insert_resource(LightingInstalled)
        .add_systems(
            bevy::render::ExtractSchedule,
            crate::extraction::resources!(
                lighting: WorldLighting,
                fullbright: WorldFullbright,
                point: WorldPointLight,
            ),
        );
    const MATERIAL_SHADER: Handle<Shader> = uuid_handle!("40309d5a-76a4-4e3b-aed0-d5c76aa5d52e");

    const SHADER: Handle<Shader> = uuid_handle!("4562a3ce-92ab-46f2-823f-af9faf2cc5c8");
    load_internal_asset!(app, SHADER, "lighting.wesl", |source, path| {
        crate::shader_safety::from_wesl(crate::material_shader::source(source), path)
    });
    load_internal_asset!(app, MATERIAL_SHADER, "material.wesl", |source, path| {
        crate::shader_safety::from_wesl(crate::material_shader::source(source), path)
    });
    const GLINT_SHADER: Handle<Shader> = uuid_handle!("37986856-18a5-4a74-a721-30d08bf0b1d6");
    load_internal_asset!(app, GLINT_SHADER, "glint.wesl", |source, path| {
        crate::shader_safety::from_wesl(crate::material_shader::source(source), path)
    });
    crate::world_projection::install_shader(app);
    app.sub_app_mut(RenderApp).add_systems(
        Render,
        prepare
            .run_if(crate::fast_replay::full_frame)
            .in_set(RenderSystems::PrepareResources),
    );
}

/// Rebuilds the small table only when an environment input changes.
fn prepare(
    mut commands: Commands,
    (input, fullbright, point_light): (
        Res<WorldLighting>,
        Res<WorldFullbright>,
        Res<WorldPointLight>,
    ),
    uploads: crate::upload_staging::FrameUploads,
    cache: Res<PipelineCache>,
    gpu: Option<ResMut<LightmapGpu>>,
    atmosphere: Option<Res<crate::atmosphere_render::AtmosphereGpu>>,
) {
    let device = &uploads.device;
    let inputs = world_lightmap_inputs(&input, &fullbright);
    if let Some(mut gpu) = gpu {
        if gpu.inputs != inputs {
            // Small changes to the sky or an effect can leave every byte unchanged.
            let texels = native_lightmap_texels(&light_table(inputs));
            if texels != gpu.texels {
                lightmap_texture::upload(&uploads.queue, &gpu.view, &texels);
                gpu.texels = texels;
            }
            gpu.inputs = inputs;
        }
        if point_light.is_changed() || gpu.is_added() {
            let point_light_uniform = PointLightUniform::from(*point_light);
            if bytemuck::bytes_of(&gpu.point_light_input)
                != bytemuck::bytes_of(&point_light_uniform)
            {
                uploads.write(
                    &gpu.point_light,
                    0,
                    bytemuck::bytes_of(&point_light_uniform),
                );
                gpu.point_light_input = point_light_uniform;
            }
        }
        if let Some(atmosphere) = atmosphere.as_deref()
            && gpu.atmosphere.id() != atmosphere.buffer.id()
        {
            gpu.atmosphere = atmosphere.buffer.clone();
            gpu.bind_group = bind_group(
                device,
                &cache,
                &gpu.view,
                &gpu.sampler,
                &gpu.atmosphere,
                &gpu.point_light,
            );
        }
        return;
    }
    let view = lightmap_texture::create(device.wgpu_device());
    let sampler = lightmap_texture::sampler(device.wgpu_device());
    let texels = native_lightmap_texels(&light_table(inputs));
    lightmap_texture::upload(&uploads.queue, &view, &texels);
    let atmosphere = atmosphere.map(|gpu| gpu.buffer.clone()).unwrap_or_else(|| {
        device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("fallback world atmosphere"),
            contents: bytemuck::bytes_of(&AtmosphereUniform::from(
                render_scene::AtmosphereFrame::default(),
            )),
            usage: BufferUsages::UNIFORM,
        })
    });
    let point_light_uniform = PointLightUniform::from(*point_light);
    let point_light = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("world point light"),
        contents: bytemuck::bytes_of(&point_light_uniform),
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
    });
    let bind_group = bind_group(device, &cache, &view, &sampler, &atmosphere, &point_light);
    commands.insert_resource(LightmapGpu {
        view,
        sampler,
        texels,
        bind_group,
        inputs,
        atmosphere,
        point_light,
        point_light_input: point_light_uniform,
    });
}

/// The lightmap inputs ordinary world passes light with this frame; `None` while a personal
/// mod forces full brightness.
pub(crate) fn world_lightmap_inputs(
    lighting: &WorldLighting,
    fullbright: &WorldFullbright,
) -> Option<LightmapInputs> {
    (!fullbright.0).then_some(lighting.0)
}

/// Every sky/block pair's light colour, indexed `sky << 4 | block`; all white under full
/// brightness.
pub(crate) fn light_table(inputs: Option<LightmapInputs>) -> [[f32; 4]; 256] {
    inputs.map_or([[1.0; 4]; 256], LightmapInputs::build)
}

/// Binds the shared environment resources for ordinary world passes.
fn bind_group(
    device: &RenderDevice,
    cache: &PipelineCache,
    view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    atmosphere: &Buffer,
    point_light: &Buffer,
) -> BindGroup {
    device.create_bind_group(
        "world lighting and fog",
        &cache.get_bind_group_layout(&layout()),
        &[
            BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(view),
            },
            BindGroupEntry {
                binding: 1,
                resource: atmosphere.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 2,
                resource: point_light.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    )
}

pub(crate) struct SetWorldLightmap;
impl<P: PhaseItem> RenderCommand<P> for SetWorldLightmap {
    type Param = SRes<LightmapGpu>;
    type ViewQuery = ();
    type ItemQuery = ();

    fn render<'w>(
        _: &P,
        _: ROQueryItem<'w, '_, Self::ViewQuery>,
        _: Option<ROQueryItem<'w, '_, Self::ItemQuery>>,
        gpu: SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        pass.set_bind_group(1, &gpu.into_inner().bind_group, &[]);
        RenderCommandResult::Success
    }
}

#[cfg(test)]
mod prepared_fog_tests {
    use super::*;
    use crate::shader_test_support::{loads_uniform_field, uniform_span};

    /// The WESL source a checked shader constructor registers.
    fn wesl(shader: Shader) -> String {
        let bevy::shader::Source::Wesl(source) = shader.source else {
            panic!("shader constructor produces WESL");
        };
        source.into_owned()
    }

    /// Fog is one colour per frame, so no lit world fragment may load the linear value to encode it.
    #[test]
    fn lit_world_shaders_read_the_prepared_encoded_fog() {
        let uniform_size = AtmosphereUniform::min_size();
        let BindingType::Buffer {
            min_binding_size, ..
        } = layout().entries[1].ty
        else {
            panic!("lighting binding 1 is the atmosphere buffer");
        };
        assert_eq!(min_binding_size, Some(uniform_size));

        let actor = wesl(crate::shader_safety::from_actor_wesl(
            include_str!("actor.wesl"),
            "actor.wesl",
            render_model::ACTOR_GPU_INSTANCE_WORDS,
            render_model::ACTOR_RIG_VERTEX_WORDS,
        ));
        let block_entity = wesl(crate::shader_safety::from_block_entity_wesl(
            include_str!("block_entity/block_entity.wesl"),
            "block_entity.wesl",
            render_model::BLOCK_ENTITY_VERTEX_WORDS,
            render_model::BLOCK_SELECTION_VERTICES_PER_EDGE,
        ));
        for (name, source) in [
            ("actor", actor.as_str()),
            ("block entity", block_entity.as_str()),
            ("dropped item", include_str!("dropped_item.wesl")),
            ("far terrain", include_str!("far_terrain.wesl")),
            ("terrain marker", include_str!("terrain_markers.wesl")),
        ] {
            for definitions in [
                &[][..],
                &["ALPHA_TO_COVERAGE"][..],
                &["ACTOR_GAMMA_BLEND"][..],
            ] {
                let source = crate::shader_source::composed(source, definitions);
                let module = naga::front::wgsl::parse_str(&source).unwrap();
                assert_eq!(
                    uniform_span(&module, 1, 1),
                    uniform_size.get(),
                    "{name} {definitions:?} declares the whole uploaded uniform"
                );
                assert!(
                    loads_uniform_field(&module, 1, 1, "fog_gamma"),
                    "{name} {definitions:?}"
                );
                assert!(
                    !loads_uniform_field(&module, 1, 1, "fog_color_start"),
                    "{name} {definitions:?}"
                );
            }
        }
    }
}

#[cfg(test)]
mod fullbright_tests {
    use super::*;

    /// Counts the real queue writes across environment, quantization and fullbright changes.
    #[test]
    fn lightmap_writes_only_changed_texels_and_reuses_the_binding() {
        use bevy::ecs::system::RunSystemOnce;
        use render_scene::runtime_profile_uploads::measure;

        let (mut app, _) = crate::queue_review_support::app();
        let world = app.world_mut();
        init_inputs(world);
        let frame = |world: &mut World| measure(|| world.run_system_once(prepare).unwrap()).1;
        assert_eq!(frame(world), (1, 1024));
        let gpu = world.resource::<LightmapGpu>();
        let group = gpu.bind_group.id();
        assert_eq!(gpu.view.texture().format(), wgpu::TextureFormat::Rgba8Unorm);
        assert_eq!(gpu.view.texture().width(), 16);
        assert_eq!(gpu.view.texture().height(), 16);
        assert_eq!(frame(world), (0, 0));
        // A sub-byte brightness change rebuilds the table but leaves its bytes untouched.
        world.resource_mut::<WorldLighting>().0.brightness = f32::MIN_POSITIVE;
        assert_eq!(frame(world), (0, 0));
        world.resource_mut::<WorldLighting>().0.sky_darken = 0.2;
        assert_eq!(frame(world), (1, 1024));
        world.resource_mut::<WorldFullbright>().0 = true;
        assert_eq!(frame(world), (1, 1024));
        world.resource_mut::<WorldLighting>().0.night_vision = 0.75;
        assert_eq!(frame(world), (0, 0));
        world.resource_mut::<WorldFullbright>().0 = false;
        assert_eq!(frame(world), (1, 1024));
        assert_eq!(frame(world), (0, 0));
        let gpu = world.resource::<LightmapGpu>();
        assert_eq!(gpu.bind_group.id(), group);
        assert_eq!(
            gpu.texels,
            native_lightmap_texels(&world.resource::<WorldLighting>().0.build())
        );
    }

    #[test]
    fn fullbright_lights_every_sample_and_disabling_restores_current_environment() {
        let dark = LightmapInputs {
            sky_darken: 0.0,
            darkness: 1.0,
            ..Default::default()
        };
        let ordinary = dark.build();
        assert!(ordinary[0][0] < 1.0);
        assert_eq!(light_table(None), [[1.0; 4]; 256]);
        assert_eq!(light_table(Some(dark)), ordinary);
        let day = LightmapInputs {
            brightness: 1.0,
            ..Default::default()
        };
        assert_eq!(light_table(Some(day)), day.build());
    }

    #[test]
    fn point_light_uniform_sanitizes_config_and_keeps_zero_radius_off() {
        let uniform = PointLightUniform::from(WorldPointLight {
            enabled: true,
            color: [2.0, f32::NAN, 0.25],
            local: WorldPointLightSource {
                position: [f32::INFINITY, -64.0, 2.0],
                intensity: 1.0,
                radius: f32::NAN,
            },
            additional: [
                WorldPointLightSource {
                    position: [1.0, 2.0, 3.0],
                    intensity: 2.0,
                    radius: 9.0,
                },
                WorldPointLightSource {
                    position: [4.0, 5.0, 6.0],
                    intensity: f32::NAN,
                    radius: 7.0,
                },
                WorldPointLightSource::default(),
                WorldPointLightSource::default(),
                WorldPointLightSource::default(),
                WorldPointLightSource::default(),
                WorldPointLightSource::default(),
            ],
        });
        assert_eq!(uniform.enabled, [1.0, 1.0, 0.0, 0.0]);
        let empty = PointLightUniform::from(WorldPointLight {
            enabled: true,
            ..WorldPointLight::default()
        });
        assert_eq!(empty.enabled[1], 0.0);
        assert_eq!(uniform.color, [1.0, 0.0, 0.25, 0.0]);
        assert_eq!(
            uniform.sources,
            [
                [0.0, -64.0, 2.0, 0.0],
                [1.0, 2.0, 3.0, 9.0],
                [4.0, 5.0, 6.0, 0.0],
                [0.0; 4],
                [0.0; 4],
                [0.0; 4],
                [0.0; 4],
                [0.0; 4],
            ]
        );
        assert_eq!(uniform.strengths[0], [0.0, 1.0, 0.0, 0.0]);

        let active = PointLightUniform::from(WorldPointLight::default());
        assert_eq!(active.enabled[0], 0.0);
        assert_eq!(active.sources, [[0.0; 4]; 8]);

        let remote_only = PointLightUniform::from(WorldPointLight {
            enabled: true,
            additional: [
                WorldPointLightSource {
                    position: [1.0, 2.0, 3.0],
                    intensity: 0.5,
                    radius: 5.0,
                },
                WorldPointLightSource::default(),
                WorldPointLightSource::default(),
                WorldPointLightSource::default(),
                WorldPointLightSource::default(),
                WorldPointLightSource::default(),
                WorldPointLightSource::default(),
            ],
            ..WorldPointLight::default()
        });
        assert_eq!(remote_only.enabled[1], 1.0);
        assert_eq!(remote_only.sources[1], [1.0, 2.0, 3.0, 5.0]);
        assert_eq!(remote_only.strengths[0][1], 0.5);
        assert_eq!(remote_only.sources.len(), 8);
    }
}

#[cfg(test)]
mod point_light_gain_tests {
    use super::*;
    use crate::gpu_snapshot::{Draw, Gpu, SNAPSHOT_SIDE};

    /// Evaluates every packed light sample at increasing distance from the light at the origin.
    /// Red marks a wrong gain and green a gain other than one.
    fn raster(gpu: &Gpu, light: WorldPointLight) -> Vec<[u8; 4]> {
        let mut source = crate::shader_source::standalone(include_str!("lighting.wesl"), &[])
            .replace("@group(1) @binding(0)", "@group(0) @binding(0)")
            .replace("@group(1) @binding(2)", "@group(0) @binding(2)");
        source.push_str(
            r#"
@vertex fn gain_vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    return vec4(vec2(f32((index << 1u) & 2u), f32(index & 2u)) * 2.0 - vec2(1.0), 0.5, 1.0);
}
@fragment fn gain_fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let light = u32(position.x);
    let world = vec3(position.y / 16.0, 0.0, 0.0);
    let vertex_lit = actor_light_colour(light);
    let gain = point_light_actor_gain(light, world);
    let expected = vertex_lit * (point_lit_actor_light_colour(light, world) / max(vertex_lit, vec3(0.0001)));
    let wrong = any(abs(vertex_lit * gain - expected) > vec3(0.00001));
    return select(vec4(0.0), vec4(1.0), vec4(wrong, any(gain != vec3(1.0)), false, true));
}
"#,
        );
        let table = gpu.lightmap(bytemuck::cast_slice(&light_table(Some(
            LightmapInputs::default(),
        ))));
        let uniform = PointLightUniform::from(light);
        let point_light = gpu.buffer(
            bytemuck::cast_slice(bytemuck::bytes_of(&uniform)),
            BufferUsages::UNIFORM,
        );
        gpu.render(
            &source,
            "gain_vertex",
            &[Draw {
                fragment: "gain_fragment",
                vertices: 0..3,
                bindings: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&table),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: point_light.as_entire_binding(),
                    },
                ],
                blend: None,
                write_depth: false,
            }],
        )
        .as_chunks::<4>()
        .0
        .to_vec()
    }

    #[test]
    fn point_light_gain_is_one_until_a_light_outshines_block_light() {
        let Some(gpu) = Gpu::for_fixture("point light actor gain") else {
            return;
        };
        let lit = WorldPointLight {
            enabled: true,
            local: WorldPointLightSource {
                position: [0.0; 3],
                intensity: 1.0,
                radius: 8.0,
            },
            ..Default::default()
        };
        let unlit = WorldPointLight {
            enabled: false,
            ..lit
        };
        let side = SNAPSHOT_SIDE as usize;
        for (light, scaled) in [(lit, true), (unlit, false)] {
            let pixels = raster(&gpu, light);
            assert!(
                pixels.iter().all(|pixel| pixel[0] == 0),
                "gain must match the point-lit light"
            );
            assert_eq!(pixels[..side * side / 4].iter().any(|p| p[1] != 0), scaled);
            assert!(
                pixels[side * side / 2..].iter().all(|pixel| pixel[1] == 0),
                "light past its radius adds nothing"
            );
        }
    }
}
