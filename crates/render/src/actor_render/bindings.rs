//! Actor bind groups: one over the frame's buffers and one per artwork page, so a new mesh
//! rebinds only the buffers it replaced.

use super::*;

impl ActorGpu {
    /// The frame and artwork groups a span on `page` draws with, once both are built.
    pub(super) fn bind_groups(
        &self,
        page: render_model::ActorArtworkPageId,
    ) -> Option<(&BindGroup, &BindGroup)> {
        let artwork = match usize::from(page).checked_sub(1) {
            None => self.artwork.player_bind_group.as_ref(),
            Some(index) => self.artwork.page(index)?.bind_group.as_ref(),
        };
        self.bind_group.as_ref().zip(artwork)
    }
}

/// Rebuilds the frame group when a buffer it binds was replaced, and each missing artwork group.
pub(crate) fn prepare_actor_bind_group(
    render_device: Res<RenderDevice>,
    pipeline_cache: Res<PipelineCache>,
    pipeline: Res<ActorPipeline>,
    view_uniforms: Res<ViewUniforms>,
    mut gpu: ResMut<ActorGpu>,
) {
    // Bindings matter only to draws: without instances they wait instead of being rebuilt every
    // frame, as a rig with no player skins resident (or no actors at all) would otherwise do.
    if gpu.instance_count == 0 {
        return;
    }
    let gpu = &mut *gpu;
    let (
        Some(view_binding),
        Some(view_buffer),
        Some(vertices),
        Some(spans),
        Some((_, glint_view)),
        Some((_, item_glint_view)),
    ) = (
        view_uniforms.uniforms.binding(),
        view_uniforms.uniforms.buffer(),
        gpu.geometry_vertices.buffer(),
        gpu.geometry_spans.buffer(),
        gpu.artwork.glint.texture.as_ref(),
        gpu.artwork.item_glint.texture.as_ref(),
    )
    else {
        gpu.bind_group = None;
        return;
    };
    let buffers = [view_buffer.id(), vertices.id(), spans.id()];
    let frame_stale = gpu.bind_group.is_none() || gpu.bound_buffers != Some(buffers);
    let player_stale = gpu.artwork.player_bind_group.is_none();
    if !frame_stale
        && !player_stale
        && gpu
            .artwork
            .pages
            .iter()
            .flatten()
            .all(|page| page.bind_group.is_some())
    {
        return;
    }
    let artwork_layout = pipeline_cache.get_bind_group_layout(&pipeline.artwork_layout);
    // `skins` holds the 64, 128 and 256 texel classes.
    let artwork_group =
        |label: &'static str, page: &TextureView, material: &Buffer, skins: [&TextureView; 3]| {
            render_device.create_bind_group(
                label,
                &artwork_layout,
                &[
                    BindGroupEntry {
                        binding: 6,
                        resource: BindingResource::TextureView(page),
                    },
                    BindGroupEntry {
                        binding: 7,
                        resource: BindingResource::Sampler(&gpu.sampler),
                    },
                    BindGroupEntry {
                        binding: 8,
                        resource: material.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 9,
                        resource: BindingResource::TextureView(skins[0]),
                    },
                    BindGroupEntry {
                        binding: 10,
                        resource: BindingResource::TextureView(skins[1]),
                    },
                    BindGroupEntry {
                        binding: 11,
                        resource: BindingResource::TextureView(skins[2]),
                    },
                    BindGroupEntry {
                        binding: 12,
                        resource: BindingResource::TextureView(glint_view),
                    },
                    BindGroupEntry {
                        binding: 13,
                        resource: BindingResource::Sampler(&gpu.glint_sampler),
                    },
                    BindGroupEntry {
                        binding: 14,
                        resource: BindingResource::TextureView(item_glint_view),
                    },
                ],
            )
        };
    let built = gpu_allocation::checked(&render_device, "actor bindings", 0, || {
        let frame_group = frame_stale.then(|| {
            render_device.create_bind_group(
                "actor frame bind group",
                &pipeline_cache.get_bind_group_layout(&pipeline.bind_group_layout),
                &pipeline.entries(&[
                    BindGroupEntry {
                        binding: 0,
                        resource: view_binding,
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: gpu.instance_buffer.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: vertices.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 3,
                        resource: spans.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 4,
                        resource: gpu.previous_bone_buffer.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 5,
                        resource: gpu.current_bone_buffer.as_entire_binding(),
                    },
                ]),
            )
        });
        let player_group = player_stale.then(|| {
            artwork_group(
                "player skin bind group",
                gpu.skins.view(0),
                &gpu.player_material,
                [gpu.skins.view(1), gpu.skins.view(2), gpu.skins.view(3)],
            )
        });
        let page_groups: Vec<_> = gpu
            .artwork
            .pages
            .iter()
            .flatten()
            .filter(|page| page.bind_group.is_none())
            .map(|page| {
                artwork_group(
                    "actor artwork page bind group",
                    &page.view,
                    if page.multitexture {
                        &gpu.multitexture_material
                    } else {
                        &gpu.neutral_material
                    },
                    [&gpu.skins.placeholder; 3],
                )
            })
            .collect();
        (frame_group, player_group, page_groups)
    });
    let Some((frame_group, player_group, page_groups)) = built else {
        gpu.bind_group = None;
        gpu.artwork.invalidate_bindings();
        gpu.instance_count = 0;
        return;
    };
    if frame_group.is_some() {
        gpu.bind_group = frame_group;
        gpu.bound_buffers = Some(buffers);
    }
    if player_group.is_some() {
        gpu.artwork.player_bind_group = player_group;
    }
    for (page, group) in gpu
        .artwork
        .pages
        .iter_mut()
        .flatten()
        .filter(|page| page.bind_group.is_none())
        .zip(page_groups)
    {
        page.bind_group = Some(group);
    }
}
