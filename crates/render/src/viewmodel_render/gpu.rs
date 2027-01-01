//! Retained GPU resources, uploads and pipeline variants for the camera-local hand.

use crate::scene_target::HAND_VARIANTS;
use crate::upload_staging::FrameUploads;
use render_scene::{
    ViewmodelCompletionGate, ViewmodelScene, ViewmodelToken, viewmodel_depth_bytes,
};

use super::*;

#[derive(Default, Resource)]
pub(super) struct HandDrawn(pub(super) Mutex<Option<ViewmodelToken>>);
pub(super) struct PixelGpu {
    pub(super) _texture: Texture,
    pub(super) view: TextureView,
    pub(super) identity: [u8; 32],
    pub(super) geometry: [u8; 32],
    pub(super) pixels: std::sync::Arc<[u8]>,
}
pub(super) struct DepthGpu {
    pub(super) _texture: Texture,
    pub(super) view: TextureView,
    pub(super) size: [u32; 2],
    pub(super) samples: u32,
}
#[derive(Resource)]
pub(crate) struct HandGpu {
    pub(super) device: wgpu::Device,
    pub(super) device_observation: DeviceObservation,
    pub(super) projection: Buffer,
    projection_bits: Option<[u32; 16]>,
    #[cfg(test)]
    pub(super) projection_writes: usize,
    pub(super) sampler: Sampler,
    pub(super) layout: BindGroupLayoutDescriptor,
    pub(super) vertices: Option<Buffer>,
    pub(super) geometry: Option<[u8; 32]>,
    pub(super) skin: Option<PixelGpu>,
    pub(super) depth: Option<DepthGpu>,
    failed_depth: crate::gpu_allocation::FailedRequests<([u32; 2], u32)>,
    pub(super) bind_group: Option<BindGroup>,
    pub(super) token: Option<ViewmodelToken>,
    pub(crate) pipeline: Option<CachedRenderPipelineId>,
    pub(super) pipeline_variants: [Option<CachedRenderPipelineId>; HAND_VARIANTS],
    pub(super) vertex_count: u32,
}

/// Allocates device-owned hand resources and resets publication completion state.
pub(super) fn init_gpu(
    mut commands: Commands,
    device: Res<RenderDevice>,
    tick: SystemChangeTick,
    gate: Res<ViewmodelCompletionGate>,
    drawn: Res<HandDrawn>,
    coverage: Option<Res<crate::ui_render::UiHandCoverage>>,
) {
    gate.select(None);
    *drawn.0.lock().expect("hand drawn lock") = None;
    if let Some(coverage) = coverage {
        coverage.clear();
    }
    commands.insert_resource(HandGpu {
        device: device.wgpu_device().clone(),
        device_observation: DeviceObservation::new(tick.this_run()),
        #[cfg(test)]
        projection_writes: 0,
        projection_bits: None,
        projection: device.create_buffer(&BufferDescriptor {
            label: Some("neutral hand projection"),
            size: 64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }),
        sampler: device.create_sampler(&SamplerDescriptor {
            label: Some("neutral binary-alpha hand nearest"),
            mag_filter: FilterMode::Nearest,
            min_filter: FilterMode::Nearest,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            ..default()
        }),
        layout: hand_layout(),
        vertices: None,
        geometry: None,
        skin: None,
        depth: None,
        failed_depth: default(),
        bind_group: None,
        token: None,
        pipeline: None,
        pipeline_variants: [None; HAND_VARIANTS],
        vertex_count: 0,
    });
}

/// Carries the native output identity alongside the current scaled hand attachments.
type HandPrepareView = (
    &'static MainEntity,
    &'static ExtractedView,
    &'static bevy::render::camera::ExtractedCamera,
    &'static Msaa,
    &'static bevy::render::view::ViewTarget,
    Option<&'static crate::render_scale::RenderScaleOutput>,
);

#[derive(SystemParam)]
pub(super) struct PrepareViewmodel<'w, 's> {
    pub(super) scene: Res<'w, ViewmodelScene>,
    pub(super) background: Option<Res<'w, render_scene::PanoramaScene>>,
    pub(super) uploads: FrameUploads<'w>,
    pub(super) adapter: Res<'w, RenderAdapter>,
    pub(super) cache: Res<'w, PipelineCache>,
    pub(super) gpu: ResMut<'w, HandGpu>,
    pub(super) gate: Res<'w, ViewmodelCompletionGate>,
    pub(super) drawn: Res<'w, HandDrawn>,
    pub(super) views: Query<'w, 's, HandPrepareView>,
    pub(super) coverage: Option<Res<'w, crate::ui_render::UiHandCoverage>>,
    pub(super) tick: SystemChangeTick,
}

/// Admits the current hand frame and retains unchanged geometry, textures and pipelines.
pub(super) fn prepare(params: PrepareViewmodel) {
    let PrepareViewmodel {
        scene,
        background,
        uploads,
        adapter,
        cache,
        mut gpu,
        gate,
        drawn,
        views,
        coverage,
        tick,
    } = params;
    let device = &uploads.device;
    let same_device = &gpu.device == device.wgpu_device();
    let device_valid =
        gpu.device_observation
            .observe(device.last_changed(), tick.this_run(), same_device);
    if let Some(coverage) = coverage {
        coverage.clear();
    }
    *drawn.0.lock().expect("hand drawn lock") = None;
    if !device_valid {
        if let Some(frame) = &scene.frame {
            gate.reject(frame.token);
        }
        invalidate_hand_resources(&mut gpu);
        return;
    }
    if background.is_some_and(|background| !background.game_visible()) {
        deactivate_hand(&mut gpu);
        return;
    }
    let Some(frame) = &scene.frame else {
        deactivate_hand(&mut gpu);
        return;
    };
    let token = frame.token;
    if frame.fallback.is_none() {
        gate.reject(token);
        gpu.token = None;
        return;
    }
    if gpu.skin.as_ref().is_some_and(|old| {
        old.identity == token.skin
            && !std::sync::Arc::ptr_eq(&old.pixels, &frame.skin.rgba8)
            && old.pixels != frame.skin.rgba8
    }) {
        gate.reject(token);
        gpu.token = None;
        return;
    }
    let render_size = views
        .iter()
        .find_map(|(owner, view, camera, msaa, target, scaled)| {
            if owner.id() != token.owner
                || camera.hdr != token.hdr
                || msaa.samples() != token.samples
            {
                return None;
            }
            let main = target.main_texture().size();
            hand_render_extent(
                token,
                view.viewport,
                target.out_texture_size().map(|output| output.to_array()),
                scaled.map(|scaled| scaled.0.to_array()),
                [main.width, main.height],
            )
            .map(|size| (size, target.main_texture_format()))
        });
    let Some((render_size, format)) = render_size else {
        gate.reject(token);
        gpu.token = None;
        gpu.depth = None;
        return;
    };
    // The admitted token already passed these device and adapter checks.
    if gpu.token == Some(token)
        && !adapter.is_changed()
        && !device.is_changed()
        && crate::scene_target::hand_slot(token.samples, format)
            .is_some_and(|slot| gpu.pipeline_variants[slot] == gpu.pipeline)
        && gpu
            .depth
            .as_ref()
            .is_some_and(|depth| depth.size == render_size && depth.samples == token.samples)
    {
        return;
    }
    let features = adapter.get_texture_format_features(TextureFormat::Depth32Float);
    let max_size = device.limits().max_texture_dimension_2d;
    if render_size.iter().any(|v| *v > max_size)
        || !features.flags.sample_count_supported(token.samples)
        || !features
            .allowed_usages
            .contains(TextureUsages::RENDER_ATTACHMENT)
    {
        gate.reject(token);
        gpu.token = None;
        gpu.depth = None;
        return;
    }
    if !ensure_skin(&mut gpu, device, &uploads.queue, token, &frame.skin)
        || !ensure_depth(&mut gpu, device, token.owner, render_size, token.samples)
    {
        gate.reject(token);
        gpu.token = None;
        return;
    }
    if gpu.geometry != Some(token.geometry) {
        gpu.vertices = None;
        gpu.vertices = Some(device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("validated neutral arm and sleeve"),
            contents: bytemuck::cast_slice(&frame.geometry.vertices),
            usage: BufferUsages::VERTEX,
        }));
        gpu.geometry = Some(token.geometry);
        gpu.vertex_count = frame.geometry.vertices.len() as u32;
    }
    // Projection depends on output size, even when internal render scale changes.
    if gpu.token.is_none_or(|old| old.viewport != token.viewport) {
        let projection = hand_projection(token.viewport)
            .to_cols_array()
            .map(f32::to_bits);
        if gpu.projection_bits != Some(projection) {
            uploads.write(&gpu.projection, 0, bytemuck::cast_slice(&projection));
            gpu.projection_bits = Some(projection);
            #[cfg(test)]
            {
                gpu.projection_writes += 1;
            }
        }
    }
    if gpu.bind_group.is_none() {
        gpu.bind_group = Some(device.create_bind_group(
            "neutral hand binding",
            &cache.get_bind_group_layout(&gpu.layout),
            &[
                BindGroupEntry {
                    binding: 0,
                    resource: gpu.projection.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&gpu.skin.as_ref().unwrap().view),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Sampler(&gpu.sampler),
                },
            ],
        ));
    }
    let gpu = &mut *gpu;
    let layout = &gpu.layout;
    gpu.pipeline =
        memoized_hand_pipeline(&mut gpu.pipeline_variants, token.samples, format, || {
            cache.queue_render_pipeline(specialized_hand_pipeline(
                layout.clone(),
                token.samples,
                format,
            ))
        });
    if gpu.pipeline.is_none() {
        gate.reject(token);
        gpu.token = None;
        return;
    }
    gpu.token = Some(token);
}

/// Keeps the last usable skin and binding until the requested replacement is ready.
pub(super) fn ensure_skin(
    gpu: &mut HandGpu,
    device: &RenderDevice,
    queue: &RenderQueue,
    token: ViewmodelToken,
    skin: &render_model::ViewmodelSkin,
) -> bool {
    if gpu
        .skin
        .as_ref()
        .is_some_and(|skin| skin.identity == token.skin && skin.geometry == token.geometry)
    {
        return true;
    }
    let Some((texture, view)) = crate::gpu_allocation::texture_with_data(
        device,
        queue,
        &TextureDescriptor {
            label: Some("validated neutral hand skin"),
            size: Extent3d {
                width: render_model::viewmodel::VIEWMODEL_TEXTURE_SIDE,
                height: render_model::viewmodel::VIEWMODEL_TEXTURE_SIDE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8UnormSrgb,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            texture_binding_view_dimension: None,
            view_formats: &[],
        },
        TextureDataOrder::LayerMajor,
        &skin.rgba8,
        &TextureViewDescriptor::default(),
    ) else {
        return false;
    };
    gpu.skin = Some(PixelGpu {
        _texture: texture,
        view,
        identity: token.skin,
        geometry: token.geometry,
        pixels: std::sync::Arc::clone(&skin.rgba8),
    });
    gpu.bind_group = None;
    true
}

/// Keeps the published output identity while admitting a bounded internal hand attachment.
pub(super) fn hand_render_extent(
    token: ViewmodelToken,
    viewport: UVec4,
    output: Option<[u32; 2]>,
    scaled_output: Option<[u32; 2]>,
    main: [u32; 2],
) -> Option<[u32; 2]> {
    (scaled_output.unwrap_or(main) == token.viewport
        && output.is_none_or(|output| output == token.viewport)
        && main[0] <= token.viewport[0]
        && main[1] <= token.viewport[1]
        && viewport == UVec4::new(0, 0, main[0], main[1])
        && viewmodel_depth_bytes(token.viewport, token.samples).is_some()
        && viewmodel_depth_bytes(main, token.samples).is_some())
    .then_some(main)
}

/// Retains matching hand depth and backs off allocation failures at the scaled extent.
pub(super) fn ensure_depth(
    gpu: &mut HandGpu,
    device: &RenderDevice,
    owner: Entity,
    size: [u32; 2],
    samples: u32,
) -> bool {
    gpu.failed_depth.retain(|previous| previous == owner);
    if gpu
        .depth
        .as_ref()
        .is_some_and(|depth| depth.size == size && depth.samples == samples)
    {
        return true;
    }
    gpu.depth = None;
    let label = "bounded private hand reverse-Z depth";
    let bytes = viewmodel_depth_bytes(size, samples).expect("validated hand depth extent");
    let texture = gpu.failed_depth.attempt(owner, (size, samples), || {
        crate::gpu_allocation::checked(device, label, bytes, || {
            device.create_texture(&TextureDescriptor {
                label: Some(label),
                size: Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: samples,
                dimension: TextureDimension::D2,
                format: TextureFormat::Depth32Float,
                usage: TextureUsages::RENDER_ATTACHMENT,
                texture_binding_view_dimension: None,
                view_formats: &[],
            })
        })
    });
    gpu.depth = texture.map(|texture| DepthGpu {
        view: texture.create_view(&TextureViewDescriptor::default()),
        _texture: texture,
        size,
        samples,
    });
    gpu.depth.is_some()
}

/// Drops device-owned state when its device observation no longer matches.
pub(super) fn invalidate_hand_resources(gpu: &mut HandGpu) {
    gpu.failed_depth = default();
    gpu.token = None;
    gpu.depth = None;
    gpu.bind_group = None;
    gpu.vertices = None;
    gpu.skin = None;
    gpu.geometry = None;
    gpu.pipeline = None;
    gpu.pipeline_variants = [None; HAND_VARIANTS];
    gpu.vertex_count = 0;
}

/// Releases inactive per-view state while retaining bounded pipeline variants.
pub(super) fn deactivate_hand(gpu: &mut HandGpu) {
    gpu.token = None;
    gpu.depth = None;
    // Immutable pipeline variants remain bounded and reusable on re-enable.
}

/// Keeps one pipeline per supported sample count and colour format.
pub(super) fn memoized_hand_pipeline<T: Copy>(
    entries: &mut [Option<T>; HAND_VARIANTS],
    samples: u32,
    format: TextureFormat,
    create: impl FnOnce() -> T,
) -> Option<T> {
    let entry = &mut entries[crate::scene_target::hand_slot(samples, format)?];
    Some(*entry.get_or_insert_with(create))
}

/// Matches the hand pipeline to its camera colour and depth attachments.
pub(super) fn specialized_hand_pipeline(
    layout: BindGroupLayoutDescriptor,
    samples: u32,
    format: TextureFormat,
) -> RenderPipelineDescriptor {
    let mut descriptor = hand_pipeline_descriptor(layout);
    descriptor.multisample.count = samples;
    descriptor.fragment.as_mut().unwrap().targets[0]
        .as_mut()
        .unwrap()
        .format = format;
    descriptor
}

/// Declares the hand projection and immutable nearest-sampled skin bindings.
pub(super) fn hand_layout() -> BindGroupLayoutDescriptor {
    BindGroupLayoutDescriptor::new(
        "neutral hand layout",
        &[
            BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::VERTEX,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: BufferSize::new(64),
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 1,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 2,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Sampler(SamplerBindingType::Filtering),
                count: None,
            },
        ],
    )
}
/// Defines binary-alpha skin drawing with private reverse-Z depth.
pub(super) fn hand_pipeline_descriptor(
    layout: BindGroupLayoutDescriptor,
) -> RenderPipelineDescriptor {
    RenderPipelineDescriptor {
        label: Some("neutral static empty hand".into()),
        layout: vec![layout],
        vertex: VertexState {
            shader: HAND_SHADER,
            entry_point: Some("hand_vertex".into()),
            buffers: vec![VertexBufferLayout {
                array_stride: size_of::<HandVertex>() as u64,
                step_mode: VertexStepMode::Vertex,
                attributes: vec![
                    VertexAttribute {
                        format: VertexFormat::Float32x3,
                        offset: 0,
                        shader_location: 0,
                    },
                    VertexAttribute {
                        format: VertexFormat::Float32x2,
                        offset: 12,
                        shader_location: 1,
                    },
                ],
            }],
            ..default()
        },
        fragment: Some(FragmentState {
            shader: HAND_SHADER,
            entry_point: Some("hand_fragment".into()),
            targets: vec![Some(ColorTargetState {
                format: render_scene::SCENE_COLOR_FORMAT,
                blend: None,
                write_mask: ColorWrites::ALL,
            })],
            ..default()
        }),
        depth_stencil: Some(DepthStencilState {
            format: TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(CompareFunction::GreaterEqual),
            stencil: default(),
            bias: default(),
        }),
        ..default()
    }
}

/// Publishes hand coverage once the frame's device poll sees its encoded draw complete.
pub(super) fn submit_completion(
    completion: crate::device_poll::FrameCompletion,
    drawn: Res<HandDrawn>,
    gate: Res<ViewmodelCompletionGate>,
    gpu: Res<HandGpu>,
) {
    let token = drawn.0.lock().expect("hand drawn lock").take();
    if token.is_none()
        && let Some(expected) = gpu.token
        && !gate.rejected(expected)
    {
        // Coverage is per current intended view, never accumulated from earlier
        // frames. A previously completed draw cannot authorize a missing pass.
        // This render-stage rejection restores CPU at the next UI publication;
        // it cannot retroactively restore a UI frame already encoded this frame.
        gate.reject(expected);
    }
    if let Some(reservation) = token.and_then(|token| gate.reserve(token)) {
        let callback = gate.clone();
        completion.on_frame_complete(move || {
            #[cfg(feature = "tracy")]
            let _span = bevy::log::info_span!("viewmodel.completion_callback").entered();
            callback.complete(reservation);
        });
    }
}
