use super::*;

/// Retains the overlap stencil and bindings for this view's shadow coverage.
#[derive(Component)]
pub(crate) struct EntityShadowView {
    pub(super) stencil: Texture,
    pub(super) stencil_view: TextureView,
    pub(super) format: TextureFormat,
    pub(super) pipeline: CachedRenderPipelineId,
    pub(super) bind_group: Option<(BindGroupKey, BindGroup)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct BindGroupKey {
    pub(super) depth: TextureViewId,
    pub(super) instances: BufferId,
    pub(super) view_uniforms: BufferId,
}

type ShadowViews<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static ViewTarget,
        &'static Msaa,
        Option<&'static EntityShadowView>,
    ),
    With<Camera3d>,
>;

/// Allocates a stencil only for views containing visible shadow volumes.
pub(crate) fn prepare_shadow_views(
    mut commands: Commands,
    device: Res<RenderDevice>,
    cache: Res<PipelineCache>,
    mut gpu: ResMut<EntityShadowGpu>,
    views: ShadowViews,
    mut failed: bevy::prelude::Local<
        crate::gpu_allocation::FailedRequests<(bevy::render::render_resource::Extent3d, u32)>,
    >,
) {
    failed.retain(|view| views.contains(view));
    for (entity, target, msaa, state) in &views {
        if gpu
            .views
            .get(&entity)
            .and_then(|batch| batch.rect)
            .is_none()
        {
            continue;
        }
        let main = target.main_texture();
        let format = main.format().remove_srgb_suffix();
        if let Some(state) = state
            && state.stencil.size() == main.size()
            && state.format == format
            && state.stencil.sample_count() == msaa.samples()
        {
            continue;
        }
        let bytes = u64::from(main.width()) * u64::from(main.height()) * u64::from(msaa.samples());
        let Some(stencil) = failed.attempt(entity, (main.size(), msaa.samples()), || {
            crate::gpu_allocation::checked(&device, "entity shadow overlap stencil", bytes, || {
                device.create_texture(&TextureDescriptor {
                    label: Some("entity shadow overlap stencil"),
                    size: main.size(),
                    mip_level_count: 1,
                    sample_count: msaa.samples(),
                    dimension: TextureDimension::D2,
                    format: TextureFormat::Stencil8,
                    usage: TextureUsages::RENDER_ATTACHMENT,
                    texture_binding_view_dimension: None,
                    view_formats: &[],
                })
            })
        }) else {
            // Shadows are an effect: the view draws without them until its extent changes.
            commands.entity(entity).remove::<EntityShadowView>();
            continue;
        };
        let stencil_view = stencil.create_view(&Default::default());
        let pipeline = gpu.pipeline(&cache, format, msaa.samples());
        commands.entity(entity).insert(EntityShadowView {
            stencil,
            stencil_view,
            format,
            pipeline,
            bind_group: None,
        });
    }
}

/// Rebinds only when depth or uploaded buffer storage changes.
pub(crate) fn prepare_shadow_bind_groups(
    device: Res<RenderDevice>,
    cache: Res<PipelineCache>,
    gpu: Res<EntityShadowGpu>,
    view_uniforms: Res<ViewUniforms>,
    mut views: Query<(Entity, &mut EntityShadowView, &ViewDepthStencilTexture)>,
) {
    let (Some(binding), Some(uniforms)) = (
        view_uniforms.uniforms.binding(),
        view_uniforms.uniforms.buffer(),
    ) else {
        return;
    };
    for (entity, mut state, depth) in &mut views {
        let Some(batch) = gpu.views.get(&entity) else {
            continue;
        };
        if batch.rect.is_none() || !depth_is_sampleable(depth) {
            continue;
        }
        let key = BindGroupKey {
            depth: crate::scene_sampling::view_depth(depth).id(),
            instances: batch.instances.id(),
            view_uniforms: uniforms.id(),
        };
        if state
            .bind_group
            .as_ref()
            .is_some_and(|(known, _)| *known == key)
        {
            continue;
        }
        let bind_group = device.create_bind_group(
            "entity shadow bind group",
            &cache
                .get_bind_group_layout(&gpu.layouts[usize::from(state.stencil.sample_count() > 1)]),
            &[
                BindGroupEntry {
                    binding: 0,
                    resource: binding.clone(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(crate::scene_sampling::view_depth(
                        depth,
                    )),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: batch.instances.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: gpu.params.as_entire_binding(),
                },
            ],
        );
        state.bind_group = Some((key, bind_group));
    }
}

/// Shadows read the original depth samples without an intermediate resolve.
fn depth_is_sampleable(depth: &ViewDepthStencilTexture) -> bool {
    depth
        .texture()
        .usage()
        .contains(TextureUsages::TEXTURE_BINDING)
}
