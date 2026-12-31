use bevy::render::render_phase::AddRenderCommand;
use bevy::render::render_resource::ShaderType;
use bevy::{
    asset::{load_internal_asset, uuid_handle},
    core_pipeline::core_3d::{CORE_3D_DEPTH_FORMAT, Transparent3d},
    ecs::{
        query::ROQueryItem,
        system::{
            SystemParamItem,
            lifetimeless::{Read, SRes},
        },
    },
    prelude::*,
    render::{
        Render, RenderApp, RenderStartup, RenderSystems,
        render_phase::{
            DrawFunctions, PhaseItem, PhaseItemExtraIndex, RenderCommand, RenderCommandResult,
            SetItemPipeline, TrackedRenderPass, ViewSortedRenderPhases,
        },
        render_resource::{
            AddressMode, BindGroup, BindGroupEntry, BindGroupLayoutDescriptor,
            BindGroupLayoutEntry, BindingResource, BindingType, BlendState, Buffer,
            BufferBindingType, BufferId, BufferInitDescriptor, BufferSize, BufferUsages, Canonical,
            ColorTargetState, ColorWrites, CompareFunction, DepthStencilState, FilterMode,
            FragmentState, PipelineCache, RenderPipeline, RenderPipelineDescriptor, Sampler,
            SamplerBindingType, SamplerDescriptor, ShaderStages, Specializer, SpecializerKey,
            Texture, TextureSampleType, TextureView, TextureViewDimension, Variants, VertexState,
        },
        renderer::{RenderDevice, RenderQueue},
        sync_world::MainEntity,
        view::{ExtractedView, ViewUniform, ViewUniformOffset, ViewUniforms},
    },
};

use {
    crate::atmosphere_render::{AtmosphereGpu, textures::upload_rgba},
    render_model::{
        MAX_PRECIPITATION_LAYERS, OCCLUSION_SIDE, PrecipitationLayerRecord, particle_mesh,
    },
    render_scene::{
        AtmosphereFrame, PrecipitationScene, WeatherTextureAssets, WorldFullbright, WorldLighting,
    },
};

const WEATHER_SHADER_HANDLE: Handle<Shader> = uuid_handle!("5b0f2f6e-6c1d-4a58-9f0a-3f1d7a9e2c11");
const LAYER_BYTES: usize = std::mem::size_of::<PrecipitationLayerRecord>();
const PARAMS_BYTES: usize = std::mem::size_of::<WeatherParamsGpu>();
const OCCLUSION_BYTES: usize = 2 * (OCCLUSION_SIDE * OCCLUSION_SIDE) as usize * 4;
/// Fixed seed so the particle mesh is identical across runs.
pub(crate) const PARTICLE_MESH_SEED: u64 = 0x5745_4154_4845_5231;

/// Precipitation box offset, sheet flag, grid origin and unquantized sky light.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct WeatherParamsGpu {
    forward: [f32; 4],
    grid: [i32; 4],
    light: [f32; 4],
}

pub(crate) fn install_weather_render(app: &mut App) {
    crate::upload_staging::install(app);
    crate::pipeline_warmup::register::<WeatherPipeline>(app);
    load_internal_asset!(
        app,
        WEATHER_SHADER_HANDLE,
        "weather.wesl",
        crate::shader_safety::from_wesl
    );
    crate::transparent_phase::install(app.sub_app_mut(RenderApp));
    crate::world_passes::install(app.sub_app_mut(RenderApp));
    app.sub_app_mut(RenderApp)
        .init_resource::<WeatherPipeline>()
        .add_render_command::<Transparent3d, DrawWeatherCommands>()
        .add_systems(RenderStartup, init_weather_gpu)
        .configure_sets(Render, WeatherSystems.run_if(has_precipitation))
        .add_systems(
            Render,
            (
                prepare_weather_records
                    .run_if(crate::fast_replay::full_frame)
                    .in_set(RenderSystems::PrepareResources),
                prepare_weather_bind_group.in_set(RenderSystems::PrepareBindGroups),
                queue_weather
                    .in_set(crate::world_passes::WorldPassSystems)
                    .in_set(RenderSystems::Queue),
            )
                .in_set(WeatherSystems),
        );
}

/// The precipitation systems: they upload layer records and queue draws only for layers.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
struct WeatherSystems;

/// Without layers the precipitation systems queue nothing, and the sheet upload and bind group
/// they cache are rebuilt from the scene on the next frame with layers.
fn has_precipitation(scene: Res<PrecipitationScene>) -> bool {
    !scene.layers.is_empty()
}

#[derive(Resource)]
pub(crate) struct WeatherGpu {
    record_buffer: Buffer,
    params_buffer: Buffer,
    particle_buffer: Buffer,
    occlusion_buffer: Buffer,
    occlusion_generation: Option<u64>,
    uploaded_layers: Vec<PrecipitationLayerRecord>,
    uploaded_params: Option<WeatherParamsGpu>,
    layer_count: u32,
    max_particles: u32,
    _sheet: Texture,
    sheet_view: TextureView,
    sheet_identity: Option<[u8; 32]>,
    sampler: Sampler,
    bind_group: Option<BindGroup>,
    view_buffer_id: Option<BufferId>,
    atmosphere_buffer_id: Option<BufferId>,
}

fn init_weather_gpu(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
) {
    let record_buffer = render_device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("precipitation layer records"),
        contents: &vec![0_u8; MAX_PRECIPITATION_LAYERS * LAYER_BYTES],
        usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
    });
    let particle_buffer = render_device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("precipitation particle mesh"),
        contents: bytemuck::cast_slice(&particle_mesh(PARTICLE_MESH_SEED)),
        usage: BufferUsages::STORAGE,
    });
    let occlusion_buffer = render_device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("precipitation occlusion grid"),
        contents: &vec![0_u8; OCCLUSION_BYTES],
        usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
    });
    let params_buffer = render_device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("precipitation parameters"),
        contents: bytemuck::bytes_of(&WeatherParamsGpu::default()),
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
    });
    let (sheet, sheet_view) = upload_rgba(
        &render_device,
        &render_queue,
        1,
        1,
        &[255; 4],
        "absent precipitation sheet fallback",
    );
    let sampler = render_device.create_sampler(&SamplerDescriptor {
        label: Some("precipitation sheet clamp sampler"),
        address_mode_u: AddressMode::ClampToEdge,
        address_mode_v: AddressMode::ClampToEdge,
        mag_filter: FilterMode::Nearest,
        min_filter: FilterMode::Nearest,
        ..default()
    });
    commands.insert_resource(WeatherGpu {
        record_buffer,
        params_buffer,
        particle_buffer,
        occlusion_buffer,
        occlusion_generation: None,
        uploaded_layers: Vec::new(),
        uploaded_params: None,
        layer_count: 0,
        max_particles: 0,
        _sheet: sheet,
        sheet_view,
        sheet_identity: None,
        sampler,
        bind_group: None,
        view_buffer_id: None,
        atmosphere_buffer_id: None,
    });
}

/// Weather only reads raw light at block 0, sky 15. Keep the float result in its frame parameters.
fn weather_light(lighting: &WorldLighting, fullbright: &WorldFullbright) -> [f32; 4] {
    let Some(inputs) = crate::lighting::world_lightmap_inputs(lighting, fullbright) else {
        return [1.0; 4];
    };
    let [r, g, b] = inputs.colour(inputs.ramp[0], inputs.ramp[15]);
    [r, g, b, 1.0]
}

pub(crate) fn prepare_weather_records(
    scene: Res<PrecipitationScene>,
    lighting: Res<WorldLighting>,
    fullbright: Res<WorldFullbright>,
    textures: Option<Res<WeatherTextureAssets>>,
    uploads: crate::upload_staging::FrameUploads,
    mut gpu: ResMut<WeatherGpu>,
) {
    let sheet = textures.as_deref().and_then(|assets| {
        assets
            .textures()
            .map(|textures| (assets.identity(), textures))
    });
    if gpu.sheet_identity != sheet.map(|(identity, _)| identity) {
        gpu.sheet_identity = sheet.map(|(identity, _)| identity);
        let (texture, view) = match sheet {
            Some((_, textures)) => upload_rgba(
                &uploads.device,
                &uploads.queue,
                textures.weather.width,
                textures.weather.height,
                &textures.weather.rgba8,
                "vanilla precipitation sheet",
            ),
            None => upload_rgba(
                &uploads.device,
                &uploads.queue,
                1,
                1,
                &[255; 4],
                "absent precipitation sheet fallback",
            ),
        };
        gpu._sheet = texture;
        gpu.sheet_view = view;
        gpu.bind_group = None;
    }
    let has_sheet = f32::from(u8::from(sheet.is_some()));
    let count = scene.layers.len().min(MAX_PRECIPITATION_LAYERS);
    gpu.layer_count = u32::try_from(count).expect("bounded precipitation layer count");
    gpu.max_particles = scene.layers[..count]
        .iter()
        .map(|layer| layer.particle_count)
        .max()
        .unwrap_or(0);
    if count == 0 {
        return;
    }
    #[cfg(feature = "tracy")]
    let _span = bevy::log::info_span!(
        "weather.frame_upload",
        layers = count,
        occlusion_generation = scene.occlusion_generation,
        upload_occlusion = gpu.occlusion_generation != Some(scene.occlusion_generation),
    )
    .entered();
    let layers = &scene.layers[..count];
    let bytes = bytemuck::cast_slice::<_, u8>(layers);
    if bytemuck::cast_slice::<_, u8>(&gpu.uploaded_layers) != bytes {
        uploads.write(&gpu.record_buffer, 0, bytes);
        gpu.uploaded_layers.clear();
        gpu.uploaded_layers.extend_from_slice(layers);
    }
    if gpu.occlusion_generation != Some(scene.occlusion_generation) {
        gpu.occlusion_generation = Some(scene.occlusion_generation);
        uploads.write(
            &gpu.occlusion_buffer,
            0,
            bytemuck::cast_slice::<i32, u8>(&scene.occlusion.heights),
        );
    }
    let [x, y, z] = scene.forward_offset;
    let [origin_x, origin_z] = scene.occlusion.origin;
    let params = WeatherParamsGpu {
        forward: [x, y, z, has_sheet],
        grid: [origin_x, origin_z, 0, 0],
        light: weather_light(&lighting, &fullbright),
    };
    if gpu.uploaded_params.as_ref().map(bytemuck::bytes_of) != Some(bytemuck::bytes_of(&params)) {
        uploads.write(&gpu.params_buffer, 0, bytemuck::bytes_of(&params));
        gpu.uploaded_params = Some(params);
    }
}

struct WeatherPipelineSpecializer;

#[derive(Resource)]
struct WeatherPipeline {
    variants: Variants<RenderPipeline, WeatherPipelineSpecializer>,
    bind_group_layout: BindGroupLayoutDescriptor,
}

impl FromWorld for WeatherPipeline {
    fn from_world(_world: &mut World) -> Self {
        let uniform = |binding: u32, size: BufferSize, dynamic: bool| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::VERTEX | ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: dynamic,
                min_binding_size: Some(size),
            },
            count: None,
        };
        let storage = |binding: u32, visibility: ShaderStages, size: usize| BindGroupLayoutEntry {
            binding,
            visibility,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(size as u64),
            },
            count: None,
        };
        let bind_group_layout = BindGroupLayoutDescriptor::new(
            "precipitation bind group layout",
            &[
                uniform(0, ViewUniform::min_size(), true),
                uniform(1, AtmosphereFrame::min_size(), false),
                storage(2, ShaderStages::VERTEX, LAYER_BYTES),
                uniform(
                    3,
                    BufferSize::new(PARAMS_BYTES as u64).expect("non-zero params size"),
                    false,
                ),
                BindGroupLayoutEntry {
                    binding: 4,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 5,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
                storage(6, ShaderStages::VERTEX, 16),
                storage(7, ShaderStages::FRAGMENT, 4),
            ],
        );
        let descriptor = RenderPipelineDescriptor {
            label: Some("precipitation pipeline".into()),
            layout: vec![bind_group_layout.clone()],
            vertex: VertexState {
                shader: WEATHER_SHADER_HANDLE,
                entry_point: Some("weather_vertex".into()),
                buffers: Vec::new(),
                ..default()
            },
            fragment: Some(FragmentState {
                shader: WEATHER_SHADER_HANDLE,
                entry_point: Some("weather_fragment".into()),
                targets: vec![Some(ColorTargetState {
                    format: render_scene::SCENE_COLOR_FORMAT,
                    blend: Some(BlendState::ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
                ..default()
            }),
            depth_stencil: Some(DepthStencilState {
                format: CORE_3D_DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(CompareFunction::GreaterEqual),
                stencil: default(),
                bias: default(),
            }),
            ..default()
        };
        Self {
            variants: Variants::new(WeatherPipelineSpecializer, descriptor),
            bind_group_layout,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, SpecializerKey)]
struct WeatherPipelineKey {
    msaa: Msaa,
    format: wgpu::TextureFormat,
}

impl Specializer<RenderPipeline> for WeatherPipelineSpecializer {
    type Key = WeatherPipelineKey;

    fn specialize(
        &self,
        key: Self::Key,
        descriptor: &mut RenderPipelineDescriptor,
    ) -> Result<Canonical<Self::Key>, BevyError> {
        descriptor.multisample.count = key.msaa.samples();
        descriptor.fragment.as_mut().unwrap().targets[0]
            .as_mut()
            .unwrap()
            .format = key.format;
        Ok(key)
    }
}

fn prepare_weather_bind_group(
    render_device: Res<RenderDevice>,
    pipeline_cache: Res<PipelineCache>,
    pipeline: Res<WeatherPipeline>,
    view_uniforms: Res<ViewUniforms>,
    atmosphere: Res<AtmosphereGpu>,
    mut gpu: ResMut<WeatherGpu>,
) {
    let Some(view_binding) = view_uniforms.uniforms.binding() else {
        gpu.bind_group = None;
        return;
    };
    let view_buffer = view_uniforms
        .uniforms
        .buffer()
        .expect("a dynamic view binding always owns a GPU buffer");
    if gpu.bind_group.is_some()
        && gpu.view_buffer_id == Some(view_buffer.id())
        && gpu.atmosphere_buffer_id == Some(atmosphere.buffer.id())
    {
        return;
    }
    gpu.bind_group = Some(render_device.create_bind_group(
        "precipitation bind group",
        &pipeline_cache.get_bind_group_layout(&pipeline.bind_group_layout),
        &[
            BindGroupEntry {
                binding: 0,
                resource: view_binding,
            },
            BindGroupEntry {
                binding: 1,
                resource: atmosphere.buffer.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 2,
                resource: gpu.record_buffer.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 3,
                resource: gpu.params_buffer.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 4,
                resource: BindingResource::TextureView(&gpu.sheet_view),
            },
            BindGroupEntry {
                binding: 5,
                resource: BindingResource::Sampler(&gpu.sampler),
            },
            BindGroupEntry {
                binding: 6,
                resource: gpu.particle_buffer.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 7,
                resource: gpu.occlusion_buffer.as_entire_binding(),
            },
        ],
    ));
    gpu.view_buffer_id = Some(view_buffer.id());
    gpu.atmosphere_buffer_id = Some(atmosphere.buffer.id());
}

#[allow(
    clippy::too_many_arguments,
    reason = "a queue system's render-world inputs"
)]
fn queue_weather(
    pipeline_cache: Res<PipelineCache>,
    mut pipeline: ResMut<WeatherPipeline>,
    gpu: Res<WeatherGpu>,
    scene: Res<PrecipitationScene>,
    mut phases: ResMut<ViewSortedRenderPhases<Transparent3d>>,
    draw_functions: Res<DrawFunctions<Transparent3d>>,
    views: Query<(
        Entity,
        &MainEntity,
        &ExtractedView,
        &bevy::render::camera::ExtractedCamera,
        &Msaa,
    )>,
    pack: render_scene::shaderpack::ShaderPackDrawnEffects,
) {
    if gpu.layer_count == 0 || gpu.max_particles == 0 || scene.layers.is_empty() {
        return;
    }
    let draw_function = draw_functions.read().id::<DrawWeatherCommands>();
    for (view_entity, main_entity, view, _, msaa) in &views {
        if pack.replaces(view_entity, |drawn| drawn.weather) {
            continue;
        }
        let Some(phase) = phases.get_mut(&view.retained_view_entity) else {
            continue;
        };
        let Ok(pipeline_id) = pipeline.variants.specialize(
            &pipeline_cache,
            WeatherPipelineKey {
                msaa: *msaa,
                format: view.target_format,
            },
        ) else {
            continue;
        };
        crate::transparent_phase::add(
            phase,
            Transparent3d {
                sorting_info: bevy::core_pipeline::core_3d::TransparentSortingInfo3d::AlwaysOnTop,
                entity: (view_entity, *main_entity),
                pipeline: pipeline_id,
                draw_function,
                distance: view
                    .rangefinder3d()
                    .distance(&view.world_from_view.translation()),
                batch_range: 0..1,
                extra_index: PhaseItemExtraIndex::None,
                indexed: false,
            },
        );
    }
}

type DrawWeatherCommands = (SetItemPipeline, SetWeatherBindGroup<0>, DrawWeather);

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
/// Retain the precipitation bind group and instance bounds for native replay.
pub(crate) fn replay<'a>(
    world: &'a World,
    item: &Transparent3d,
    f: &bevy::render::render_phase::DrawFunctionsInternal<Transparent3d>,
) -> Option<(
    &'a wgpu::BindGroup,
    std::ops::Range<u32>,
    std::ops::Range<u32>,
)> {
    if Some(item.draw_function) != f.get_id::<DrawWeatherCommands>() {
        return None;
    }
    let gpu = world.get_resource::<WeatherGpu>()?;
    if gpu.layer_count == 0
        || gpu.max_particles == 0
        || gpu.view_buffer_id
            != world
                .get_resource::<ViewUniforms>()?
                .uniforms
                .buffer()
                .map(|b| b.id())
        || gpu.atmosphere_buffer_id != Some(world.get_resource::<AtmosphereGpu>()?.buffer.id())
    {
        return None;
    }
    let vertices = gpu.max_particles.checked_mul(6)?;
    Some((gpu.bind_group.as_ref()?, 0..vertices, 0..gpu.layer_count))
}

struct SetWeatherBindGroup<const I: usize>;

impl<P: PhaseItem, const I: usize> RenderCommand<P> for SetWeatherBindGroup<I> {
    type Param = SRes<WeatherGpu>;
    type ViewQuery = Read<ViewUniformOffset>;
    type ItemQuery = ();

    fn render<'w>(
        _item: &P,
        view_offset: ROQueryItem<'w, '_, Self::ViewQuery>,
        _item_query: Option<ROQueryItem<'w, '_, Self::ItemQuery>>,
        gpu: SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let Some(bind_group) = &gpu.into_inner().bind_group else {
            return RenderCommandResult::Skip;
        };
        pass.set_bind_group(I, bind_group, &[view_offset.offset]);
        RenderCommandResult::Success
    }
}

struct DrawWeather;

impl<P: PhaseItem> RenderCommand<P> for DrawWeather {
    type Param = SRes<WeatherGpu>;
    type ViewQuery = ();
    type ItemQuery = ();

    fn render<'w>(
        _item: &P,
        _view: ROQueryItem<'w, '_, Self::ViewQuery>,
        _item_query: Option<ROQueryItem<'w, '_, Self::ItemQuery>>,
        gpu: SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let gpu = gpu.into_inner();
        pass.draw(0..gpu.max_particles.saturating_mul(6), 0..gpu.layer_count);
        RenderCommandResult::Success
    }
}

impl crate::pipeline_warmup::PrewarmPipelines for WeatherPipeline {
    fn prewarm(
        &mut self,
        cache: &PipelineCache,
        view: crate::pipeline_warmup::WarmView,
        ids: &mut crate::pipeline_warmup::WarmupIds,
    ) -> Result<(), BevyError> {
        ids.push(self.variants.specialize(
            cache,
            WeatherPipelineKey {
                msaa: view.msaa,
                format: view.format,
            },
        )?);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{LAYER_BYTES, OCCLUSION_BYTES, PARAMS_BYTES};

    #[test]
    fn frame_uploads_stage_weather_records_parameters_and_occlusion() {
        use super::*;
        use crate::upload_staging::BufferUploadStaging;
        use bevy::ecs::system::RunSystemOnce;
        let (mut app, _) = crate::queue_review_support::app();
        let world = app.world_mut();
        let staging = BufferUploadStaging::new(world.resource());
        world.insert_resource(staging);
        world.insert_resource(PrecipitationScene {
            layers: vec![PrecipitationLayerRecord::default()],
            ..Default::default()
        });
        crate::lighting::init_inputs(world);
        world.run_system_once(init_weather_gpu).unwrap();
        world.run_system_once(prepare_weather_records).unwrap();
        let stats = world.resource::<BufferUploadStaging>().stats();
        assert_eq!(stats.staged_writes, 3);
        assert_eq!(stats.fallback_writes, 0);
        let prepare = |world: &mut World| {
            world.run_system_once(prepare_weather_records).unwrap();
            world
                .resource::<BufferUploadStaging>()
                .stats()
                .staged_writes
        };
        assert_eq!(prepare(world), 3);
        world.resource_mut::<PrecipitationScene>().forward_offset[0] = -0.0;
        assert_eq!(prepare(world), 4);
        world.resource_mut::<PrecipitationScene>().layers[0].particle_count = 1;
        assert_eq!(prepare(world), 5);
        world
            .resource_mut::<PrecipitationScene>()
            .occlusion_generation += 1;
        assert_eq!(prepare(world), 6);
        world.run_system_once(init_weather_gpu).unwrap();
        assert_eq!(prepare(world), 9);
    }

    /// Without layers the precipitation systems stage nothing, so the frame skips them.
    #[test]
    fn a_scene_without_layers_skips_the_precipitation_systems() {
        use super::*;
        use crate::upload_staging::BufferUploadStaging;
        use bevy::ecs::system::RunSystemOnce;
        let (mut app, _) = crate::queue_review_support::app();
        let world = app.world_mut();
        let staging = BufferUploadStaging::new(world.resource());
        world.insert_resource(staging);
        world.insert_resource(PrecipitationScene::default());
        crate::lighting::init_inputs(world);
        world.run_system_once(init_weather_gpu).unwrap();
        world.run_system_once(prepare_weather_records).unwrap();
        assert_eq!(
            world
                .resource::<BufferUploadStaging>()
                .stats()
                .staged_writes,
            0
        );
        assert!(!world.run_system_once(has_precipitation).unwrap());
        world.resource_mut::<PrecipitationScene>().layers =
            vec![PrecipitationLayerRecord::default()];
        assert!(world.run_system_once(has_precipitation).unwrap());
    }

    #[test]
    fn precipitation_preserves_the_full_precision_sky_sample() {
        use super::*;
        let inputs = render_model::LightmapInputs {
            sky_darken: 0.37,
            brightness: 0.65,
            ambient_adjustment: true,
            ..Default::default()
        };
        let lighting = WorldLighting(inputs);
        assert_eq!(
            weather_light(&lighting, &WorldFullbright(false)),
            inputs.build()[240]
        );
        assert_eq!(weather_light(&lighting, &WorldFullbright(true)), [1.0; 4]);
    }

    #[test]
    fn gpu_records_match_the_wgsl_layouts() {
        assert_eq!(LAYER_BYTES, 80);
        assert_eq!(PARAMS_BYTES, 48);
        assert_eq!(OCCLUSION_BYTES, 2 * 64 * 64 * 4);
    }
}
