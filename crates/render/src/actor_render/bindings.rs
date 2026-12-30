//! Actor bind groups: one over the frame's buffers and one per artwork page, so a new mesh
//! rebinds only the buffers it replaced.

use super::*;
use bevy::render::render_resource::BindGroupLayout;

/// The uniform shared by every draw of one bound page, laid out as `ActorMaterialClass`.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct MaterialClass {
    neutral: u32,
    pad: u32,
    multitexture: u32,
    /// Nonzero for the player's layers drawn with the first-person hand.
    hand: u32,
    world_from_hand: [[f32; 4]; 3],
    clip_scale: [f32; 4],
}

/// Words of the actor shader's material class uniform, for fixtures that bind it.
pub const ACTOR_MATERIAL_CLASS_WORDS: usize = size_of::<MaterialClass>() / size_of::<u32>();

impl MaterialClass {
    pub(super) const NEUTRAL: Self = Self::page(false);
    pub(super) const MULTITEXTURE: Self = Self::page(true);

    /// The class of an artwork page's draws.
    pub(super) const fn page(multitexture: bool) -> Self {
        Self {
            neutral: !multitexture as u32,
            pad: 0,
            multitexture: multitexture as u32,
            hand: 0,
            world_from_hand: [[0.0; 4]; 3],
            clip_scale: [0.0; 4],
        }
    }

    /// Draws this page from the hand's camera space, scaling the view's projection to the hand's
    /// field of view. `world_from_hand` only lights and fogs it.
    pub(super) const fn in_hand(
        self,
        world_from_hand: [[f32; 4]; 3],
        [horizontal, vertical]: [f32; 2],
    ) -> Self {
        Self {
            hand: 1,
            world_from_hand,
            clip_scale: [horizontal, vertical, 1.0, 1.0],
            ..self
        }
    }
}

/// What every artwork group binds beside its own page: samplers and the glint sheets.
pub(super) struct ArtworkBindings<'a> {
    device: &'a RenderDevice,
    layout: BindGroupLayout,
    gpu: &'a ActorGpu,
    glint: &'a TextureView,
    item_glint: &'a TextureView,
}

impl<'a> ArtworkBindings<'a> {
    /// `None` until the glint sheets are uploaded.
    pub(super) fn new(
        device: &'a RenderDevice,
        cache: &PipelineCache,
        pipeline: &ActorPipeline,
        gpu: &'a ActorGpu,
    ) -> Option<Self> {
        Some(Self {
            device,
            layout: cache.get_bind_group_layout(&pipeline.artwork_layout),
            gpu,
            glint: &gpu.artwork.glint.texture.as_ref()?.1,
            item_glint: &gpu.artwork.item_glint.texture.as_ref()?.1,
        })
    }

    /// Binds one artwork page, which has no skin classes, with a material uniform.
    pub(super) fn page(
        &self,
        label: &'static str,
        page: &TextureView,
        material: &Buffer,
    ) -> BindGroup {
        self.group(label, page, material, [&self.gpu.skins.placeholder; 3])
    }

    /// `skins` holds the 64, 128 and 256 texel classes.
    fn group(
        &self,
        label: &'static str,
        page: &TextureView,
        material: &Buffer,
        skins: [&TextureView; 3],
    ) -> BindGroup {
        self.device.create_bind_group(
            label,
            &self.layout,
            &[
                BindGroupEntry {
                    binding: 6,
                    resource: BindingResource::TextureView(page),
                },
                BindGroupEntry {
                    binding: 7,
                    resource: BindingResource::Sampler(&self.gpu.sampler),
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
                    resource: BindingResource::TextureView(self.glint),
                },
                BindGroupEntry {
                    binding: 13,
                    resource: BindingResource::Sampler(&self.gpu.glint_sampler),
                },
                BindGroupEntry {
                    binding: 14,
                    resource: BindingResource::TextureView(self.item_glint),
                },
            ],
        )
    }
}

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
    // Clear even on a reused frame. A pipeline or a whole phase may be unavailable this time.
    gpu.submitted.clear();
    gpu.submitted.resize_with(gpu.spans.len(), Default::default);
    let (Some(view_buffer), Some(vertices), Some(spans)) = (
        view_uniforms.uniforms.buffer(),
        gpu.geometry_vertices.buffer(),
        gpu.geometry_spans.buffer(),
    ) else {
        gpu.bind_group = None;
        return;
    };
    let buffers = [view_buffer.id(), vertices.id(), spans.id()];
    let frame_stale = gpu.bind_group.is_none() || gpu.bound_buffers != Some(buffers);
    let player_stale = gpu.artwork.player_bind_group.is_none();
    if !frame_stale && !player_stale && !gpu.artwork.pages_dirty {
        return;
    }
    let (Some(view_binding), Some(artwork)) = (
        view_uniforms.uniforms.binding(),
        ArtworkBindings::new(&render_device, &pipeline_cache, &pipeline, gpu),
    ) else {
        gpu.bind_group = None;
        return;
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
                        binding: 15,
                        resource: gpu.clock_buffer.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 5,
                        resource: gpu.current_bone_buffer.as_entire_binding(),
                    },
                ]),
            )
        });
        let player_group = player_stale.then(|| {
            artwork.group(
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
                artwork.page(
                    "actor artwork page bind group",
                    &page.view,
                    if page.multitexture {
                        &gpu.multitexture_material
                    } else {
                        &gpu.neutral_material
                    },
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
    gpu.artwork.pages_dirty = false;
}

/// Resource preparation still runs behind opaque screens. A suppressed world pass
/// draws no bodies even if the frame's buffers and artwork are ready.
pub(super) fn publish_draw_outcome(
    gpu: Res<ActorGpu>,
    frame: Res<ActorRenderFrame>,
    outcome: Res<render_scene::ActorDrawOutcome>,
    coverage: crate::shaderpack::native_actors::NativeActorCoverage,
    views: Query<Entity, bevy::prelude::With<ExtractedView>>,
    panorama: Option<Res<render_scene::panorama::PanoramaScene>>,
) {
    if !render_scene::panorama::world_passes_enabled(panorama) {
        outcome.publish(false, []);
        return;
    }
    if frame.rig.instances.is_empty() {
        return;
    }
    if gpu.instance_count == 0 || gpu.spans.is_empty() {
        outcome.publish(false, []);
        return;
    }
    // The pack can replace a native draw. Otherwise require the command to have
    // reached its draw with the actual view's target format, MSAA and material.
    let pack = views.iter().any(|view| coverage.actors(view));
    outcome.publish(
        true,
        gpu.spans
            .iter()
            .zip(&gpu.submitted)
            .filter_map(|(span, submitted)| {
                let native = submitted.load(std::sync::atomic::Ordering::Relaxed);
                let drawn = native
                    || (pack
                        && (span.page == 0 || gpu.artwork_current)
                        && gpu.pack_supports_span(span));
                (!drawn).then_some(span.page)
            }),
    );
}
