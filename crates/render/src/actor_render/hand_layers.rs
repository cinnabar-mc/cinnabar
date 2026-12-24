//! The local player's model layers in first person: what a pack's render controllers draw on
//! the player besides its skin, such as a gun. The hand pass draws them with the actor shader
//! and the hand's own depth and field of view.

use super::{
    bindings::{ArtworkBindings, MaterialClass},
    *,
};
use crate::actor::gpu::ActorDrawSpan;
use bevy::{
    math::Mat4,
    render::{
        camera::ExtractedCamera,
        render_resource::{
            LoadOp, Operations, RenderPassDepthStencilAttachment, StoreOp, TextureView,
        },
        renderer::RenderContext,
        view::ViewTarget,
    },
};
use render_model::ActorArtworkPageId;

/// The bindings of this frame's hand layers.
#[derive(Resource, Default)]
pub(crate) struct HandLayers {
    /// Ordinary and multitexture page classes, placed at the hand.
    materials: Option<[Buffer; 2]>,
    /// One binding per artwork page the layers sample; empty draws nothing.
    pages: Vec<(ActorArtworkPageId, BindGroup)>,
}

/// Takes the hand's layers, which the published frame lists last, out of the scene's spans.
pub(super) fn split_spans(
    spans: &mut Vec<ActorDrawSpan>,
    manifest: &[render_model::ActorDrawManifestEntry],
) -> Vec<ActorDrawSpan> {
    let layers = manifest
        .iter()
        .rev()
        .take_while(|entry| entry.identity.runtime_id == render_model::hand::HAND_LAYER_RUNTIME_ID)
        .count();
    let first = (manifest.len() - layers) as u32;
    let mut hand = Vec::new();
    spans.retain_mut(|span| {
        let end = span.first + span.count;
        if end <= first {
            return true;
        }
        let start = span.first.max(first);
        hand.push(ActorDrawSpan {
            first: start,
            count: end - start,
            ..*span
        });
        span.count = start - span.first;
        span.count != 0
    });
    hand
}

/// Binds the layers' artwork with their placement in the widest view, which the hand draws in.
#[allow(clippy::too_many_arguments)]
pub(super) fn prepare(
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    cache: Res<PipelineCache>,
    pipeline: Res<ActorPipeline>,
    gpu: Res<ActorGpu>,
    scene: Option<Res<render_scene::HandRigScene>>,
    views: Query<&ExtractedView, bevy::prelude::With<ExtractedCamera>>,
    mut layers: ResMut<HandLayers>,
) {
    layers.pages.clear();
    let Some(fov) = scene.and_then(|scene| scene.model_layers()) else {
        return;
    };
    if gpu.hand_spans.is_empty() || gpu.instance_count == 0 || !gpu.artwork_current {
        return;
    }
    let widest = views
        .iter()
        .filter(|view| view.viewport.z != 0 && view.viewport.w != 0)
        .max_by_key(|view| u64::from(view.viewport.z) * u64::from(view.viewport.w));
    let (Some(view), Some(artwork)) = (
        widest,
        ArtworkBindings::new(&device, &cache, &pipeline, &gpu),
    ) else {
        return;
    };
    let aspect = view.viewport.z as f32 / view.viewport.w as f32;
    let (world_from_hand, scale) = placement(
        view.world_from_view.to_matrix(),
        view.clip_from_view,
        fov,
        aspect,
    );
    let classes = [MaterialClass::NEUTRAL, MaterialClass::MULTITEXTURE]
        .map(|class| class.in_hand(world_from_hand, scale));
    let layers = &mut *layers;
    if let Some(materials) = &layers.materials {
        for (buffer, class) in materials.iter().zip(&classes) {
            queue.write_buffer(buffer, 0, bytemuck::bytes_of(class));
        }
    } else {
        let [Some(neutral), Some(multitexture)] = classes.map(|class| {
            gpu_allocation::buffer_with_data(
                &device,
                &queue,
                "first-person model layer class",
                bytemuck::bytes_of(&class),
                BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            )
        }) else {
            return;
        };
        layers.materials = Some([neutral, multitexture]);
    }
    let Some(materials) = &layers.materials else {
        return;
    };
    for span in &gpu.hand_spans {
        if layers.pages.iter().any(|(page, _)| *page == span.page) {
            continue;
        }
        let bound = usize::from(span.page)
            .checked_sub(1)
            .and_then(|page| gpu.artwork.page(page))
            .map(|page| {
                artwork.page(
                    "first-person model layer bind group",
                    &page.view,
                    &materials[usize::from(page.multitexture)],
                )
            });
        if let Some(group) = bound {
            layers.pages.push((span.page, group));
        }
    }
}

/// Rows placing the hand's camera space in the world, and the scale taking the view's
/// projection to a hand's of `fov` radians.
fn placement(
    world_from_view: Mat4,
    clip_from_view: Mat4,
    fov: f32,
    aspect: f32,
) -> ([[f32; 4]; 3], [f32; 2]) {
    let [x, y, z, _] = world_from_view.transpose().to_cols_array_2d();
    let vertical = 1.0 / (fov * 0.5).tan();
    (
        [x, y, z],
        [
            vertical / aspect / clip_from_view.x_axis.x,
            vertical / clip_from_view.y_axis.y,
        ],
    )
}

/// The view a hand pass draws in.
pub(crate) struct HandLayerView<'a> {
    pub target: &'a ViewTarget,
    pub scene_target: &'a crate::scene_target::SceneTarget,
    pub msaa: Msaa,
    pub hdr: bool,
    pub enhanced: bool,
    pub offset: u32,
    pub depth: &'a TextureView,
}

impl HandLayers {
    /// Whether this frame has layers to draw.
    pub(crate) fn is_empty(&self) -> bool {
        self.pages.is_empty()
    }

    /// Draws solid layers, then blended ones, each in the order the pack lists them. The hand's
    /// depth is kept when `keep_depth` and cleared otherwise.
    pub(crate) fn draw(
        &self,
        world: &World,
        context: &mut RenderContext,
        view: &HandLayerView<'_>,
        keep_depth: bool,
    ) {
        let (Some(gpu), Some(pipeline), Some(cache), Some(lightmap)) = (
            world.get_resource::<ActorGpu>(),
            world.get_resource::<ActorPipeline>(),
            world.get_resource::<PipelineCache>(),
            world.get_resource::<crate::lighting::LightmapGpu>(),
        ) else {
            return;
        };
        let Some((frame, _)) = gpu.bind_groups(0) else {
            return;
        };
        let mut keep_depth = keep_depth;
        for sorted in [false, true] {
            let spans = || {
                gpu.hand_spans
                    .iter()
                    .filter(move |span| phase::sorted(span.material, &span.raster) == sorted)
            };
            if spans().next().is_none() {
                continue;
            }
            let encoded = sorted
                && crate::chunk::transparent::gamma_pass::admitted(
                    view.hdr,
                    view.msaa,
                    view.enhanced,
                );
            let mut pass = context.begin_tracked_render_pass(RenderPassDescriptor {
                label: Some("first-person model layers"),
                color_attachments: &[Some(
                    view.scene_target.color_attachment(view.target, encoded),
                )],
                depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                    view: view.depth,
                    depth_ops: Some(Operations {
                        load: if keep_depth {
                            LoadOp::Load
                        } else {
                            LoadOp::Clear(0.0)
                        },
                        store: StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            keep_depth = true;
            pass.set_bind_group(1, &lightmap.bind_group, &[]);
            for span in spans() {
                let Some((_, group)) = self.pages.iter().find(|(page, _)| *page == span.page)
                else {
                    continue;
                };
                let Some(variant) = pipeline
                    .draw_variant(
                        view.msaa,
                        view.hdr,
                        view.enhanced,
                        span.material,
                        span.raster,
                    )
                    .and_then(|id| cache.get_render_pipeline(id))
                else {
                    continue;
                };
                pass.set_render_pipeline(variant);
                pass.set_bind_group(0, frame, &[view.offset]);
                pass.set_bind_group(2, group, &[]);
                pass.draw(0..span.vertex_count, span.first..span.first + span.count);
            }
        }
    }
}

#[cfg(test)]
#[path = "hand_layers_tests.rs"]
mod tests;
