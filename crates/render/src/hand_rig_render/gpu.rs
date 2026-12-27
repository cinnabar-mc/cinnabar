//! Retained GPU resources, uploads and pipeline variants for the camera-local hand.

use {
    render_model::{ActorGpuInstance, ActorRigGeometrySpan, HandItemAtlas, HandRigLight},
    render_scene::HandRigScene,
};

use super::*;
use crate::actor::gpu::ArtworkRawViews;
mod pose;
use bevy::prelude::Entity;
use pose::PoseStreams;
pub(super) use pose::upload_pose;

const PIPELINE_VARIANTS: usize = crate::scene_target::HAND_VARIANTS * 2;

pub(super) struct HandRigDepth {
    pub(super) _texture: Texture,
    pub(super) view: TextureView,
    pub(super) size: [u32; 2],
    pub(super) samples: u32,
    pub(super) cleared: super::erase::DepthCleared,
}

pub(super) struct HandRigAtlas {
    pub(super) _texture: Texture,
    pub(super) view: TextureView,
    pub(super) pixels: render_model::PagePixels,
    pub(super) size: [u32; 3],
    pub(super) raw_views: ArtworkRawViews,
}

/// Item textures kept after leaving the hand, enough for a hotbar.
pub(super) const MAX_IDLE_ATLASES: usize = 9;
/// Bytes those textures may hold; oversized pack artwork is uploaded again instead.
pub(super) const MAX_IDLE_ATLAS_BYTES: usize = 16 * 1024 * 1024;

impl HandRigAtlas {
    /// Uploads `atlas` to a texture of its own.
    fn upload(
        device: &RenderDevice,
        queue: &RenderQueue,
        atlas: &HandItemAtlas,
        format: TextureFormat,
        raw_views: ArtworkRawViews,
    ) -> Option<Self> {
        let size = atlas_size(atlas);
        let (texture, view) = crate::gpu_allocation::texture_with_data(
            device,
            queue,
            &TextureDescriptor {
                label: Some("first-person item atlas"),
                size: Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: size[2],
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format,
                usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                texture_binding_view_dimension: None,
                view_formats: if format.has_srgb_suffix() {
                    raw_views.view_formats()
                } else {
                    &[]
                },
            },
            TextureDataOrder::LayerMajor,
            &atlas.rgba8.joined(),
            &TextureViewDescriptor {
                label: Some("first-person item atlas layers"),
                dimension: Some(TextureViewDimension::D2Array),
                ..default()
            },
        )?;
        Some(Self {
            _texture: texture,
            view,
            pixels: atlas.rgba8.clone(),
            size,
            raw_views,
        })
    }

    /// Whether this texture shows `atlas` as a new upload would. Shared pixels match by storage;
    /// only different storage is compared, up to its first different byte.
    fn holds(
        &self,
        atlas: &HandItemAtlas,
        format: TextureFormat,
        raw_views: ArtworkRawViews,
    ) -> bool {
        self.raw_views == raw_views
            && self._texture.format() == format
            && self.size == atlas_size(atlas)
            && (self.pixels.ptr_eq(&atlas.rgba8) || self.pixels.parts() == atlas.rgba8.parts())
    }
}

/// An atlas's width, height and layer count.
fn atlas_size(atlas: &HandItemAtlas) -> [u32; 3] {
    [
        u32::from(atlas.width),
        u32::from(atlas.height),
        atlas.layers,
    ]
}

/// The uploaded held-item glint, retained while its pixels are unchanged.
pub(super) struct HandRigGlint {
    pub(super) _texture: Texture,
    pub(super) view: TextureView,
    pub(super) pixels: Option<Arc<[u8]>>,
    /// Original raster dimensions, before device fitting.
    pub(super) source_size: [u32; 2],
    pub(super) raw_views: ArtworkRawViews,
}

pub(super) struct HandRigSkin {
    pub(super) _texture: Texture,
    pub(super) view: TextureView,
    pub(super) pixels: SkinRgba8,
    pub(super) raw_views: ArtworkRawViews,
}

#[derive(Resource)]
pub(super) struct HandRigGpu {
    pub(super) layout: BindGroupLayoutDescriptor,
    pub(super) sampler: Sampler,
    pub(super) view_uniform: Buffer,
    pub(super) material: Buffer,
    pub(super) light_uniform: Buffer,
    pub(super) uniforms: Option<([f32; 16], HandRigLight)>,
    #[cfg(test)]
    pub(super) uniform_uploads: [u64; 2],
    pub(super) instances: Option<Buffer>,
    pub(super) vertices: crate::actor::gpu::SegmentedVertexBuffer,
    pub(super) spans: Option<Buffer>,
    pub(super) previous_bones: Option<Buffer>,
    pub(super) current_bones: Option<Buffer>,
    /// The pose streams the buffers hold, so a publication that keeps a stream's allocation
    /// does not rewrite it.
    uploaded_pose: Option<PoseStreams>,
    /// Queue writes into existing pose buffers.
    #[cfg(test)]
    pub(super) pose_writes: u64,
    /// Reused only by the compact layout to upload both pose endpoints together.
    compact_pose: Vec<u8>,
    pub(super) skin: Option<HandRigSkin>,
    pub(super) atlases: [Option<HandRigAtlas>; 3],
    /// Artwork that recently left `atlases`, oldest first, so switching back uploads nothing.
    pub(super) idle_atlases: Vec<HandRigAtlas>,
    /// The raw-view setting new artwork textures are created with; artwork created under
    /// another setting is replaced.
    pub(super) raw_views: ArtworkRawViews,
    pub(super) glint_sampler: Sampler,
    pub(super) glint: Option<HandRigGlint>,
    pub(super) instance_count: u32,
    pub(super) depth: Option<HandRigDepth>,
    failed_depth: crate::gpu_allocation::FailedRequests<([u32; 2], u32)>,
    pub(super) bind_group: Option<BindGroup>,
    erase_admitted: bool,
    erase_variants: [Option<CachedRenderPipelineId>; PIPELINE_VARIANTS],
    pub(super) pipeline_variants: [Option<CachedRenderPipelineId>; PIPELINE_VARIANTS],
    pub(super) geometry_revision: Option<u64>,
    /// The scene publication whose pose and instances the buffers hold.
    pub(super) publication: Option<u64>,
    pub(super) maximum_vertex_count: u32,
}

/// Allocates persistent rig buffers, layouts and nearest-sampled artwork bindings.
pub(super) fn init_gpu(
    mut commands: Commands,
    device: Res<RenderDevice>,
    adapter: Option<Res<bevy::render::renderer::RenderAdapterInfo>>,
) {
    let mut layout = hand_rig_layout();
    if device.limits().max_storage_buffers_per_shader_stage
        < crate::device_settings::vertex_storage_buffers(&layout)
    {
        layout.entries.retain(|entry| entry.binding != 5);
    }
    let uniform = |label: &'static str, contents: &[u8]| {
        device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some(label),
            contents,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        })
    };
    let material = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("first-person rig texture and alpha selectors"),
        contents: bytemuck::bytes_of(&HAND_MATERIAL),
        usage: BufferUsages::UNIFORM,
    });
    commands.insert_resource(HandRigGpu {
        layout,
        sampler: device.create_sampler(&SamplerDescriptor {
            label: Some("first-person rig binary-alpha nearest"),
            mag_filter: FilterMode::Nearest,
            min_filter: FilterMode::Nearest,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            ..default()
        }),
        view_uniform: uniform("first-person rig view", &[0u8; 64]),
        material,
        light_uniform: uniform("first-person rig light", &[0u8; size_of::<HandRigLight>()]),
        uniforms: None,
        #[cfg(test)]
        uniform_uploads: [0; 2],
        instances: None,
        vertices: default(),
        spans: None,
        previous_bones: None,
        current_bones: None,
        uploaded_pose: None,
        #[cfg(test)]
        pose_writes: 0,
        compact_pose: Vec::new(),
        skin: None,
        atlases: [None, None, None],
        idle_atlases: Vec::new(),
        raw_views: ArtworkRawViews::default(),
        glint_sampler: device.create_sampler(&SamplerDescriptor {
            label: Some("first-person repeat glint sampler"),
            address_mode_u: AddressMode::Repeat,
            address_mode_v: AddressMode::Repeat,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..default()
        }),
        glint: None,
        instance_count: 0,
        depth: None,
        failed_depth: default(),
        bind_group: None,
        erase_admitted: adapter.is_some_and(|adapter| super::erase::admitted(adapter.backend)),
        erase_variants: [None; PIPELINE_VARIANTS],
        pipeline_variants: [None; PIPELINE_VARIANTS],
        geometry_revision: None,
        publication: None,
        maximum_vertex_count: 0,
    });
}

/// Retains the current rig resources and updates only changed frame inputs.
pub(super) fn prepare(
    scene: Res<HandRigScene>,
    background: Option<Res<render_scene::PanoramaScene>>,
    uploads: crate::upload_staging::FrameUploads,
    cache: Res<PipelineCache>,
    mut gpu: ResMut<HandRigGpu>,
    views: Query<(
        &ExtractedView,
        &bevy::render::camera::ExtractedCamera,
        &Msaa,
    )>,
    raw_views: Option<Res<ArtworkRawViews>>,
) {
    let raw_views = ArtworkRawViews::current(raw_views);
    if gpu.raw_views != raw_views {
        gpu.raw_views = raw_views;
    }
    if background.is_some_and(|background| !background.game_visible()) {
        deactivate(&mut gpu);
        return;
    }
    // The near-camera pass targets the widest 3d view (the main camera).
    let Some((viewport, samples, format)) = views
        .iter()
        .map(|(view, _, msaa)| (view.viewport, msaa.samples(), view.target_format))
        .filter(|(viewport, _, _)| viewport.z != 0 && viewport.w != 0)
        .max_by_key(|(viewport, _, _)| u64::from(viewport.z) * u64::from(viewport.w))
    else {
        deactivate(&mut gpu);
        return;
    };
    let size = [viewport.z, viewport.w];
    if scene.is_active() {
        ensure_depth(&mut gpu, &uploads.device, size, samples);
    }
    let Some(frame) = scene.frame() else {
        deactivate(&mut gpu);
        return;
    };
    if !upload_geometry(&mut gpu, &uploads.device, &uploads.queue, frame) {
        deactivate(&mut gpu);
        return;
    }
    // A pose that could not be resized would pair old bones with new geometry; skip the draw.
    if !upload_pose(&mut gpu, &uploads, frame) {
        deactivate(&mut gpu);
        return;
    }
    if !upload_skin(&mut gpu, &uploads.device, &uploads.queue, frame)
        || !upload_atlas(&mut gpu, &uploads.device, &uploads.queue, frame)
        || !upload_glint(&mut gpu, &uploads.device, &uploads.queue, frame)
    {
        gpu.idle_atlases.clear();
        deactivate(&mut gpu);
        return;
    }
    let aspect = viewport.z as f32 / viewport.w as f32;
    let projection = glam::camera::rh::proj::directx::perspective_infinite_reverse(
        frame.fov_radians,
        aspect,
        CAMERA_NEAR_PLANE_BLOCKS,
    );
    upload_uniforms(&mut gpu, &uploads, projection, frame.light);
    build_bind_group(&mut gpu, &uploads.device, &cache);
    let gpu = &mut *gpu;
    let encoded = bindings::hand_uses_encoded_color(&frame.light, !format.has_srgb_suffix());
    let pipelines = |gpu: &mut HandRigGpu, encoded| {
        let layout = &gpu.layout;
        let draw = || specialized_pipeline(layout.clone(), samples, format, encoded);
        let pipeline =
            memoized_pipeline(&mut gpu.pipeline_variants, samples, format, encoded, || {
                cache.queue_render_pipeline(draw())
            });
        let erase = if gpu.erase_admitted {
            memoized_pipeline(&mut gpu.erase_variants, samples, format, encoded, || {
                cache.queue_render_pipeline(super::erase::erase_pipeline(draw()))
            })
        } else {
            None
        };
        (pipeline, erase)
    };
    let (pipeline, _) = pipelines(gpu, encoded);
    if encoded && samples == 2 && super::node::opaque(&frame.rig.instances) {
        let _ = pipelines(gpu, false);
    }
    if gpu.bind_group.is_none() || pipeline.is_none() {
        gpu.maximum_vertex_count = 0;
    }
}

/// Keeps unchanged hand projection and lighting out of the staging allocation path.
pub(super) fn upload_uniforms(
    gpu: &mut HandRigGpu,
    uploads: &crate::upload_staging::FrameUploads<'_>,
    projection: Mat4,
    light: HandRigLight,
) {
    let projection = projection.to_cols_array();
    if gpu.uniforms.as_ref().is_none_or(|old| old.0 != projection) {
        #[cfg(feature = "tracy")]
        let _span = bevy::log::info_span!(
            "hand.projection_write",
            bytes = std::mem::size_of_val(&projection)
        )
        .entered();
        uploads.write(&gpu.view_uniform, 0, bytemuck::cast_slice(&projection));
        #[cfg(test)]
        {
            gpu.uniform_uploads[0] += 1;
        }
    }
    if gpu.uniforms.as_ref().is_none_or(|old| old.1 != light) {
        #[cfg(feature = "tracy")]
        let _span =
            bevy::log::info_span!("hand.light_write", bytes = std::mem::size_of_val(&light))
                .entered();
        uploads.write(&gpu.light_uniform, 0, bytemuck::bytes_of(&light));
        #[cfg(test)]
        {
            gpu.uniform_uploads[1] += 1;
        }
    }
    gpu.uniforms = Some((projection, light));
}

/// Clears draw admission while retaining reusable GPU allocations.
pub(super) fn deactivate(gpu: &mut HandRigGpu) {
    gpu.bind_group = None;
    gpu.maximum_vertex_count = 0;
    gpu.instance_count = 0;
    gpu.publication = None;
}

/// Replaces geometry storage only when the admitted geometry changes.
pub(super) fn upload_geometry(
    gpu: &mut HandRigGpu,
    device: &RenderDevice,
    queue: &RenderQueue,
    frame: &HandRigFrame,
) -> bool {
    if gpu.geometry_revision == Some(frame.rig.geometry_revision)
        && gpu.vertices.buffer().is_some()
        && gpu.spans.is_some()
    {
        return true;
    }
    if !gpu.vertices.sync(
        device,
        queue,
        "first-person rig vertices",
        &frame.rig.geometry_vertices,
    ) {
        return false;
    }
    let Some(spans) = crate::gpu_allocation::buffer_with_data(
        device,
        queue,
        "first-person rig spans",
        bytemuck::cast_slice(&frame.rig.geometry_spans),
        BufferUsages::STORAGE,
    ) else {
        return false;
    };
    gpu.spans = Some(spans);
    gpu.geometry_revision = Some(frame.rig.geometry_revision);
    gpu.bind_group = None;
    true
}

/// Reuses the skin texture until its artwork changes.
#[must_use]
pub(super) fn upload_skin(
    gpu: &mut HandRigGpu,
    device: &RenderDevice,
    queue: &RenderQueue,
    frame: &HandRigFrame,
) -> bool {
    let format = bindings::hand_artwork_format(&frame.light);
    if gpu.skin.as_ref().is_some_and(|skin| {
        skin.pixels == frame.skin
            && skin.raw_views == gpu.raw_views
            && skin._texture.format() == format
    }) {
        return true;
    }
    let side = render_model::actor_skin_side(&frame.skin).expect("admitted hand skin") as u32;
    let Some((texture, view)) = crate::gpu_allocation::texture_with_data(
        device,
        queue,
        &TextureDescriptor {
            label: Some("first-person rig skin"),
            size: Extent3d {
                width: side,
                height: side,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            texture_binding_view_dimension: None,
            view_formats: if format.has_srgb_suffix() {
                gpu.raw_views.view_formats()
            } else {
                &[]
            },
        },
        TextureDataOrder::LayerMajor,
        &frame.skin,
        &TextureViewDescriptor {
            label: Some("first-person rig skin layer"),
            dimension: Some(TextureViewDimension::D2Array),
            ..default()
        },
    ) else {
        return false;
    };
    gpu.skin = Some(HandRigSkin {
        _texture: texture,
        view,
        pixels: frame.skin.clone(),
        raw_views: gpu.raw_views,
    });
    gpu.bind_group = None;
    true
}

/// Binds each hand's atlas, uploading only artwork neither bound nor recently held.
#[must_use]
pub(super) fn upload_atlas(
    gpu: &mut HandRigGpu,
    device: &RenderDevice,
    queue: &RenderQueue,
    frame: &HandRigFrame,
) -> bool {
    let raw_views = gpu.raw_views;
    let format = bindings::hand_artwork_format(&frame.light);
    let limits = device.limits();
    for (slot, atlas) in gpu.atlases.iter_mut().zip(&frame.item_atlases) {
        let atlas = atlas.as_ref().filter(|atlas| {
            let fits = u32::from(atlas.width) <= limits.max_texture_dimension_2d
                && u32::from(atlas.height) <= limits.max_texture_dimension_2d
                && atlas.layers <= limits.max_texture_array_layers;
            if !fits {
                bevy::log::warn!("first-person item atlas exceeds device texture limits");
            }
            fits
        });
        let unchanged = match (slot.as_ref(), atlas) {
            (Some(current), Some(atlas)) => current.holds(atlas, format, raw_views),
            (None, None) => true,
            _ => false,
        };
        if unchanged {
            continue;
        }
        let next = if let Some(atlas) = atlas {
            let cached = gpu
                .idle_atlases
                .iter()
                .position(|idle| idle.holds(atlas, format, raw_views))
                .map(|index| gpu.idle_atlases.remove(index));
            let Some(next) =
                cached.or_else(|| HandRigAtlas::upload(device, queue, atlas, format, raw_views))
            else {
                return false;
            };
            Some(next)
        } else {
            None
        };
        gpu.idle_atlases.extend(std::mem::replace(slot, next));
        gpu.bind_group = None;
    }
    let mut bytes: usize = gpu.idle_atlases.iter().map(|idle| idle.pixels.len()).sum();
    while gpu.idle_atlases.len() > MAX_IDLE_ATLASES || bytes > MAX_IDLE_ATLAS_BYTES {
        bytes -= gpu.idle_atlases.remove(0).pixels.len();
    }
    true
}

/// Uploads the frame's held-item glint, or a transparent texel without one, keeping the texture
/// while its dimensions and pixels are unchanged.
#[must_use]
pub(super) fn upload_glint(
    gpu: &mut HandRigGpu,
    device: &RenderDevice,
    queue: &RenderQueue,
    frame: &HandRigFrame,
) -> bool {
    let raster = frame.item_glint.as_ref();
    let size = raster.map_or([1, 1], |raster| {
        [u32::from(raster.width), u32::from(raster.height)]
    });
    let pixels = raster.map(|raster| Arc::clone(&raster.rgba8));
    if let Some(current) = &gpu.glint
        && current.source_size == size
        && current.raw_views == gpu.raw_views
        && match (&current.pixels, &pixels) {
            (Some(current), Some(pixels)) => Arc::ptr_eq(current, pixels),
            (None, None) => true,
            _ => false,
        }
    {
        return true;
    }
    let fitted = raster.map(|raster| raster.fit_within(device.limits().max_texture_dimension_2d));
    let (width, height, data): (u32, u32, &[u8]) = match fitted.as_deref() {
        Some(raster) => (
            u32::from(raster.width),
            u32::from(raster.height),
            &raster.rgba8,
        ),
        None => (1, 1, &[0; 4]),
    };
    let Some((texture, view)) = crate::gpu_allocation::texture_with_data(
        device,
        queue,
        &TextureDescriptor {
            label: Some("first-person item glint"),
            size: Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8UnormSrgb,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            texture_binding_view_dimension: None,
            view_formats: gpu.raw_views.view_formats(),
        },
        TextureDataOrder::LayerMajor,
        data,
        &TextureViewDescriptor::default(),
    ) else {
        return false;
    };
    gpu.glint = Some(HandRigGlint {
        _texture: texture,
        view,
        pixels,
        source_size: size,
        raw_views: gpu.raw_views,
    });
    gpu.bind_group = None;
    true
}

/// Matches the private hand depth attachment to the scene extent and sample count.
pub(super) fn ensure_depth(
    gpu: &mut HandRigGpu,
    device: &RenderDevice,
    size: [u32; 2],
    samples: u32,
) {
    if gpu
        .depth
        .as_ref()
        .is_some_and(|depth| depth.size == size && depth.samples == samples)
    {
        return;
    }
    gpu.depth = None;
    let bytes = u64::from(size[0]) * u64::from(size[1]) * 4 * u64::from(samples);
    let label = "first-person rig private reverse-Z depth";
    // This resource owns one shared hand attachment, independent of camera identity.
    let Some(texture) = gpu
        .failed_depth
        .attempt(Entity::PLACEHOLDER, (size, samples), || {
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
                    format: CORE_3D_DEPTH_FORMAT,
                    usage: TextureUsages::RENDER_ATTACHMENT,
                    texture_binding_view_dimension: None,
                    view_formats: &[],
                })
            })
        })
    else {
        return;
    };
    let view = texture.create_view(&TextureViewDescriptor::default());
    gpu.depth = Some(HandRigDepth {
        _texture: texture,
        view,
        size,
        samples,
        cleared: default(),
    });
}

/// Binds the retained rig, lighting and artwork resources for drawing.
pub(super) fn build_bind_group(gpu: &mut HandRigGpu, device: &RenderDevice, cache: &PipelineCache) {
    if gpu.bind_group.is_some() {
        return;
    }
    let current = if gpu.layout.entries.iter().any(|entry| entry.binding == 5) {
        gpu.current_bones.as_ref()
    } else {
        gpu.previous_bones.as_ref()
    };
    let (
        Some(instances),
        Some(vertices),
        Some(spans),
        Some(previous),
        Some(current),
        Some(skin),
        Some(glint),
    ) = (
        gpu.instances.as_ref(),
        gpu.vertices.buffer(),
        gpu.spans.as_ref(),
        gpu.previous_bones.as_ref(),
        current,
        gpu.skin.as_ref(),
        gpu.glint.as_ref(),
    )
    else {
        return;
    };
    let mut entries = Vec::from(
        bindings::HandFragmentBindings {
            instances,
            skins: &skin.view,
            skin_sampler: &gpu.sampler,
            material: &gpu.material,
            light: &gpu.light_uniform,
            // Without an item atlas the skin view stands in; no instance selects it.
            main_atlas: gpu.atlases[0]
                .as_ref()
                .map_or(&skin.view, |atlas| &atlas.view),
            offhand_atlas: gpu.atlases[1]
                .as_ref()
                .map_or(&skin.view, |atlas| &atlas.view),
            map_background: gpu.atlases[2]
                .as_ref()
                .map_or(&skin.view, |atlas| &atlas.view),
            item_glint: &glint.view,
            glint_sampler: &gpu.glint_sampler,
        }
        .entries(),
    );
    entries.extend(
        [
            (0, &gpu.view_uniform),
            (2, vertices),
            (3, spans),
            (4, previous),
            (5, current),
        ]
        .map(|(binding, buffer)| BindGroupEntry {
            binding,
            resource: buffer.as_entire_binding(),
        }),
    );
    entries.retain(|entry| {
        gpu.layout
            .entries
            .iter()
            .any(|kept| kept.binding == entry.binding)
    });
    gpu.bind_group = Some(device.create_bind_group(
        "first-person rig bind group",
        &cache.get_bind_group_layout(&gpu.layout),
        &entries,
    ));
}

/// Keeps each supported sample count, colour format and blend space independently.
pub(super) fn memoized_pipeline<T: Copy>(
    entries: &mut [Option<T>; PIPELINE_VARIANTS],
    samples: u32,
    format: TextureFormat,
    encoded: bool,
    create: impl FnOnce() -> T,
) -> Option<T> {
    let slot = pipeline_slot(samples, format, encoded)?;
    Some(*entries[slot].get_or_insert_with(create))
}

/// Draw and erase pipelines use the same variant index.
fn pipeline_slot(samples: u32, format: TextureFormat, encoded: bool) -> Option<usize> {
    Some(
        crate::scene_target::hand_slot(samples, format)?
            + usize::from(encoded) * crate::scene_target::HAND_VARIANTS,
    )
}

impl HandRigGpu {
    /// Draw and optional erase for the exact attachment used by this view.
    pub(super) fn pair(
        &self,
        samples: u32,
        format: TextureFormat,
        encoded: bool,
    ) -> (
        Option<CachedRenderPipelineId>,
        Option<CachedRenderPipelineId>,
    ) {
        let Some(slot) = pipeline_slot(samples, format, encoded) else {
            return (None, None);
        };
        (self.pipeline_variants[slot], self.erase_variants[slot])
    }
}

/// Matches rig drawing to the camera colour format and sample count.
pub(super) fn specialized_pipeline(
    layout: BindGroupLayoutDescriptor,
    samples: u32,
    format: TextureFormat,
    encoded: bool,
) -> RenderPipelineDescriptor {
    let mut descriptor = pipeline_descriptor(layout);
    descriptor.multisample.count = samples;
    descriptor.fragment.as_mut().unwrap().targets[0]
        .as_mut()
        .unwrap()
        .format = format;
    if encoded {
        let fragment = descriptor.fragment.as_mut().unwrap();
        let target = fragment.targets[0].as_mut().unwrap();
        target.format = target.format.remove_srgb_suffix();
        fragment.shader_defs.push("ENCODED_HAND_COLOR".into());
    }
    descriptor
}

/// Defines lit rig drawing with straight-alpha blending and private reverse-Z depth.
pub(super) fn pipeline_descriptor(layout: BindGroupLayoutDescriptor) -> RenderPipelineDescriptor {
    let compact = !layout.entries.iter().any(|entry| entry.binding == 5);
    let mut descriptor = RenderPipelineDescriptor {
        label: Some("first-person animated rig".into()),
        layout: vec![layout, crate::lighting::layout()],
        vertex: VertexState {
            shader: HAND_RIG_SHADER,
            entry_point: Some("hand_vertex".into()),
            buffers: vec![],
            ..default()
        },
        fragment: Some(FragmentState {
            shader: HAND_RIG_SHADER,
            entry_point: Some("hand_fragment".into()),
            targets: vec![Some(ColorTargetState {
                format: render_scene::SCENE_COLOR_FORMAT,
                blend: Some(BlendState::ALPHA_BLENDING),
                write_mask: ColorWrites::ALL,
            })],
            ..default()
        }),
        depth_stencil: Some(DepthStencilState {
            format: CORE_3D_DEPTH_FORMAT,
            depth_write_enabled: Some(true),
            depth_compare: Some(CompareFunction::GreaterEqual),
            stencil: default(),
            bias: default(),
        }),
        ..default()
    };
    if compact {
        descriptor.vertex.shader_defs.push("COMPACT_BONES".into());
        descriptor
            .fragment
            .as_mut()
            .unwrap()
            .shader_defs
            .push("COMPACT_BONES".into());
    }
    descriptor
}

/// Declares the rig, pose, lighting and hand artwork bindings.
pub(super) fn hand_rig_layout() -> BindGroupLayoutDescriptor {
    let storage_entry = |binding: u32, min: u64| BindGroupLayoutEntry {
        binding,
        visibility: ShaderStages::VERTEX,
        ty: BindingType::Buffer {
            ty: BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: BufferSize::new(min),
        },
        count: None,
    };
    BindGroupLayoutDescriptor::new(
        "first-person rig bind group layout",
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
            // The fragment stage reads glint words of item instances.
            BindGroupLayoutEntry {
                visibility: ShaderStages::VERTEX_FRAGMENT,
                ..storage_entry(1, size_of::<ActorGpuInstance>() as u64)
            },
            storage_entry(2, size_of::<ActorRigVertex>() as u64),
            storage_entry(3, size_of::<ActorRigGeometrySpan>() as u64),
            storage_entry(4, size_of::<[[f32; 4]; 3]>() as u64),
            storage_entry(5, size_of::<[[f32; 4]; 3]>() as u64),
            BindGroupLayoutEntry {
                binding: 6,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 7,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Sampler(SamplerBindingType::Filtering),
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 8,
                visibility: ShaderStages::VERTEX_FRAGMENT,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: BufferSize::new(size_of::<HandMaterialUniform>() as u64),
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 9,
                visibility: ShaderStages::VERTEX_FRAGMENT,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: BufferSize::new(size_of::<HandRigLight>() as u64),
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 10,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 11,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 14,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 12,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 13,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Sampler(SamplerBindingType::Filtering),
                count: None,
            },
        ],
    )
}

impl crate::pipeline_warmup::PrewarmPipelines for HandRigGpu {
    fn prewarm(
        &mut self,
        cache: &PipelineCache,
        view: crate::pipeline_warmup::WarmView,
        ids: &mut crate::pipeline_warmup::WarmupIds,
    ) -> Result<(), BevyError> {
        let layout = &self.layout;
        let samples = view.msaa.samples();
        for encoded in [false, true]
            .into_iter()
            .filter(|encoded| !encoded || view.format.has_srgb_suffix())
        {
            let id = memoized_pipeline(
                &mut self.pipeline_variants,
                samples,
                view.format,
                encoded,
                || {
                    cache.queue_render_pipeline(specialized_pipeline(
                        layout.clone(),
                        samples,
                        view.format,
                        encoded,
                    ))
                },
            )
            .ok_or("unsupported hand rig pipeline sample count")?;
            ids.push(id);
        }
        Ok(())
    }
}
