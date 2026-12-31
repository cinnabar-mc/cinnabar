use super::*;
use bevy::{
    camera::MainPassResolutionOverride, ecs::entity::EntityHashMap,
    platform::collections::hash_map::Entry, render::camera::TemporalJitter,
};
use render_scene::{AtmosphereFrame, EntityShadowScene};

/// The exact inputs to the last completed cull. A new scene can reuse a revision.
struct Visibility {
    source: std::sync::Weak<[EntityShadow]>,
    revision: u64,
    projection: bevy::math::Mat4,
    eye: bevy::math::Vec3,
    viewport: [u32; 4],
}

impl Visibility {
    /// A weak reference rules out address reuse without retaining retired scene data.
    fn matches(&self, next: &Self) -> bool {
        self.revision == next.revision
            && self.source.ptr_eq(&next.source)
            && self.projection == next.projection
            && self.eye == next.eye
            && self.viewport == next.viewport
    }
}

/// Each camera retains its own caster order and upload until its visible set changes.
pub(super) struct ShadowBatch {
    pub(super) instances: Buffer,
    pub(super) uploaded: Vec<EntityShadow>,
    pub(super) rect: Option<[u32; 4]>,
    visibility: Option<Visibility>,
    #[cfg(test)]
    pub(super) culls: u64,
}

#[derive(Resource)]
pub(crate) struct EntityShadowGpu {
    pub(super) mesh: Buffer,
    pub(super) indices: Buffer,
    pub(super) views: EntityHashMap<ShadowBatch>,
    pub(super) params: Buffer,
    pub(super) params_value: Option<EntityShadowParams>,
    pub(super) layouts: [BindGroupLayoutDescriptor; 2],
    /// Pipelines match both the scene format and its coverage samples.
    pub(super) pipelines: Vec<((TextureFormat, u32), CachedRenderPipelineId)>,
    /// Instance and parameter uploads, for the unchanged-frame contract.
    pub(crate) uploads: u64,
}

impl EntityShadowGpu {
    /// Allocates persistent caster geometry, parameters, and depth-layout variants.
    pub(super) fn new(device: &RenderDevice) -> Self {
        let (vertices, indices) = shadow_volume_mesh();
        let mesh =
            device.create_buffer_with_data(&bevy::render::render_resource::BufferInitDescriptor {
                label: Some("entity shadow volume"),
                contents: bytemuck::cast_slice(&vertices),
                usage: BufferUsages::VERTEX,
            });
        let indices =
            device.create_buffer_with_data(&bevy::render::render_resource::BufferInitDescriptor {
                label: Some("entity shadow indices"),
                contents: bytemuck::cast_slice(&indices),
                usage: BufferUsages::INDEX,
            });
        let fragment = ShaderStages::FRAGMENT;
        let entry = |binding, visibility, ty| BindGroupLayoutEntry {
            binding,
            visibility,
            ty,
            count: None,
        };
        let layouts = [false, true].map(|multisampled| {
            BindGroupLayoutDescriptor::new(
                "entity shadow bind group layout",
                &[
                    entry(
                        0,
                        ShaderStages::VERTEX_FRAGMENT,
                        BindingType::Buffer {
                            ty: BufferBindingType::Uniform,
                            has_dynamic_offset: true,
                            min_binding_size: Some(ViewUniform::min_size()),
                        },
                    ),
                    entry(
                        1,
                        fragment,
                        BindingType::Texture {
                            sample_type: TextureSampleType::Depth,
                            view_dimension: TextureViewDimension::D2,
                            multisampled,
                        },
                    ),
                    entry(
                        3,
                        ShaderStages::VERTEX_FRAGMENT,
                        BindingType::Buffer {
                            ty: BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: NonZeroU64::new(INSTANCE_BYTES),
                        },
                    ),
                    entry(
                        4,
                        ShaderStages::VERTEX_FRAGMENT,
                        BindingType::Buffer {
                            ty: BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: NonZeroU64::new(
                                size_of::<EntityShadowParams>() as u64
                            ),
                        },
                    ),
                ],
            )
        });
        Self {
            mesh,
            indices,
            views: default(),
            params: device.create_buffer(&BufferDescriptor {
                label: Some("entity shadow parameters"),
                size: size_of::<EntityShadowParams>() as u64,
                usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            params_value: None,
            layouts,
            pipelines: Vec::new(),
            uploads: 0,
        }
    }

    /// Reuses pipelines until the attachment format or sample count changes.
    pub(super) fn pipeline(
        &mut self,
        cache: &PipelineCache,
        format: TextureFormat,
        samples: u32,
    ) -> CachedRenderPipelineId {
        let key = (format, samples);
        if let Some((_, id)) = self.pipelines.iter().find(|(known, _)| *known == key) {
            return *id;
        }
        let layout = self.layouts[usize::from(samples > 1)].clone();
        let id = cache.queue_render_pipeline(pipeline_descriptor(layout, format, samples));
        self.pipelines.push((key, id));
        id
    }
}

impl crate::pipeline_warmup::PrewarmPipelines for EntityShadowGpu {
    /// Uses the view's format and sample count, as `prepare_shadow_views` does.
    fn prewarm(
        &mut self,
        cache: &PipelineCache,
        view: crate::pipeline_warmup::WarmView,
        ids: &mut crate::pipeline_warmup::WarmupIds,
    ) -> Result<(), bevy::prelude::BevyError> {
        let format = view.format;
        ids.push(self.pipeline(cache, format.remove_srgb_suffix(), view.msaa.samples()));
        Ok(())
    }
}

/// Allocates storage only when the caster capacity grows.
fn instance_descriptor(capacity: u64) -> BufferDescriptor<'static> {
    BufferDescriptor {
        label: Some("entity shadow casters"),
        size: capacity * INSTANCE_BYTES,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    }
}

/// Multiplies each covered sample once, even when several shadow volumes overlap.
pub(super) fn pipeline_descriptor(
    layout: BindGroupLayoutDescriptor,
    format: TextureFormat,
    samples: u32,
) -> RenderPipelineDescriptor {
    let shader_defs = if samples > 1 {
        vec!["MULTISAMPLED".into()]
    } else {
        Vec::new()
    };
    RenderPipelineDescriptor {
        label: Some("entity shadow pipeline".into()),
        layout: vec![layout],
        vertex: VertexState {
            constants: Default::default(),
            shader: SHADER,
            shader_defs: shader_defs.clone(),
            entry_point: Some("shadow_vertex".into()),
            buffers: vec![VertexBufferLayout {
                array_stride: 12,
                step_mode: VertexStepMode::Vertex,
                attributes: vec![VertexAttribute {
                    format: VertexFormat::Float32x3,
                    offset: 0,
                    shader_location: 0,
                }],
            }],
        },
        fragment: Some(FragmentState {
            constants: Default::default(),
            shader: SHADER,
            shader_defs,
            entry_point: Some("shadow_fragment".into()),
            targets: vec![Some(ColorTargetState {
                format,
                blend: Some(BlendState {
                    color: BlendComponent {
                        src_factor: BlendFactor::Zero,
                        dst_factor: BlendFactor::Src,
                        operation: BlendOperation::Add,
                    },
                    alpha: BlendComponent {
                        src_factor: BlendFactor::Zero,
                        dst_factor: BlendFactor::One,
                        operation: BlendOperation::Add,
                    },
                }),
                write_mask: ColorWrites::COLOR,
            })],
        }),
        multisample: MultisampleState {
            count: samples,
            ..default()
        },
        depth_stencil: Some(DepthStencilState {
            format: TextureFormat::Stencil8,
            depth_write_enabled: Some(false),
            depth_compare: Some(CompareFunction::Always),
            stencil: StencilState {
                front: shadow_stencil(),
                back: shadow_stencil(),
                read_mask: 0xff,
                write_mask: 0xff,
            },
            bias: default(),
        }),
        primitive: PrimitiveState {
            cull_mode: Some(Face::Front),
            ..default()
        },
        ..default()
    }
}

/// The first accepted volume marks its sample so later volumes cannot darken it again.
fn shadow_stencil() -> StencilFaceState {
    StencilFaceState {
        compare: CompareFunction::NotEqual,
        fail_op: StencilOperation::Keep,
        depth_fail_op: StencilOperation::Keep,
        pass_op: StencilOperation::Replace,
    }
}

/// The colour multiplier for this frame's sky; Nether and End have no sunrise glow.
pub(super) fn shadow_params(atmosphere: &AtmosphereFrame) -> EntityShadowParams {
    let sunrise = if atmosphere.sky_kind() == SkyKind::Overworld {
        render_model::celestial::raw_sunrise_band(atmosphere.celestial_angle())
    } else {
        [0.0; 4]
    };
    let sky = atmosphere.sky_zenith().map(linear_to_srgb);
    EntityShadowParams::new(entity_shadow_colour(sky, sunrise))
}

/// Converts the sky tint to the encoded space used by ordinary shadow blending.
pub(super) fn linear_to_srgb(value: f32) -> f32 {
    if value <= 0.003_130_8 {
        value * 12.92
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    }
}

pub(super) type CasterViews<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static ExtractedView,
        Option<&'static TemporalJitter>,
        Option<&'static MainPassResolutionOverride>,
    ),
    With<Camera3d>,
>;

/// Matches the view uniform and the camera-relative translation in shadow_vertex.
fn shadow_projection(
    view: &ExtractedView,
    jitter: Option<&TemporalJitter>,
    resolution: Option<&MainPassResolutionOverride>,
) -> bevy::math::Mat4 {
    let mut projection = view.clip_from_view;
    if let Some(jitter) = jitter {
        let size = resolution.map_or_else(
            || bevy::math::Vec2::new(view.viewport.z as f32, view.viewport.w as f32),
            |size| size.0.as_vec2(),
        );
        jitter.jitter_projection(&mut projection, size);
    }
    let mut clip = view
        .clip_from_world
        .filter(|_| jitter.is_none())
        .unwrap_or_else(|| projection * view.world_from_view.to_matrix().inverse());
    clip.w_axis = projection.w_axis;
    clip
}

/// Camera motion can change visibility even when the frame revision stays fixed.
pub(crate) fn prepare_shadow_buffers(
    scene: Res<EntityShadowScene>,
    atmosphere: Option<Res<AtmosphereFrame>>,
    uploads: crate::upload_staging::FrameUploads,
    mut gpu: ResMut<EntityShadowGpu>,
    views: CasterViews,
    mut states: Query<&mut EntityShadowView>,
    mut visible: bevy::prelude::Local<Vec<EntityShadow>>,
) {
    let shadows = &scene.0.shadows;
    gpu.views.retain(|entity, batch| {
        let live = views.contains(*entity);
        if !live || shadows.is_empty() {
            // Keep the live camera's capacity so resuming needs no allocation.
            batch.uploaded.clear();
            batch.rect = None;
            batch.visibility = None;
            if let Ok(mut state) = states.get_mut(*entity) {
                state.bind_group = None;
            }
        }
        live
    });
    if shadows.is_empty() && gpu.params_value.is_some() {
        return;
    }
    for (entity, view, jitter, resolution) in &views {
        let inputs = Visibility {
            source: std::sync::Arc::downgrade(shadows),
            revision: scene.0.revision,
            projection: shadow_projection(view, jitter, resolution),
            eye: view.world_from_view.translation(),
            viewport: view.viewport.to_array(),
        };
        let entry = gpu.views.entry(entity);
        if let Entry::Occupied(batch) = &entry
            && batch
                .get()
                .visibility
                .as_ref()
                .is_some_and(|old| old.matches(&inputs))
        {
            continue;
        }
        let rect = visible_shadows(
            inputs.projection,
            inputs.eye,
            shadows,
            inputs.viewport,
            &mut visible,
        );
        let batch = match entry {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(_) if rect.is_none() => continue,
            Entry::Vacant(entry) => {
                let Some(instances) =
                    crate::gpu_allocation::buffer(&uploads.device, &instance_descriptor(64))
                else {
                    continue;
                };
                entry.insert(ShadowBatch {
                    instances,
                    uploaded: Vec::new(),
                    rect: None,
                    visibility: None,
                    #[cfg(test)]
                    culls: 0,
                })
            }
        };
        #[cfg(test)]
        {
            batch.culls += 1;
        }
        batch.rect = rect;
        batch.visibility = Some(inputs);
        if rect.is_none() {
            continue;
        }
        let needed = visible.len() as u64;
        let capacity = batch.instances.size() / INSTANCE_BYTES;
        if needed > capacity {
            if let Some(instances) = crate::gpu_allocation::buffer(
                &uploads.device,
                &instance_descriptor(needed.next_power_of_two()),
            ) {
                batch.instances = instances;
                batch.uploaded.clear();
            } else {
                // Draw the fitting prefix and retry growth next frame.
                batch.visibility = None;
                visible.truncate(capacity as usize);
            }
        }
        let bytes = bytemuck::cast_slice::<_, u8>(&visible);
        if bytemuck::cast_slice::<_, u8>(&batch.uploaded) != bytes {
            uploads.write(&batch.instances, 0, bytes);
            batch.uploaded.clone_from(&visible);
            gpu.uploads += 1;
        }
    }
    let params = shadow_params(&atmosphere.map(|frame| *frame).unwrap_or_default());
    if gpu.params_value.as_ref().map(bytemuck::bytes_of) != Some(bytemuck::bytes_of(&params)) {
        uploads.write(&gpu.params, 0, bytemuck::bytes_of(&params));
        gpu.params_value = Some(params);
        gpu.uploads += 1;
    }
}
