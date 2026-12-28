//! Replay only first-person draws actually encoded for this view. The mask's private
//! depth is free until the first actor dissolve prepass clears it again.
use super::*;
use std::sync::{Mutex, OnceLock};

/// Native draws are mutually exclusive: the animated rig replaces the static fallback.
pub(crate) enum Draw {
    Rig {
        pipeline: CachedRenderPipelineId,
        binding: BindGroup,
        vertices: u32,
        instances: u32,
    },
    Static {
        pipeline: CachedRenderPipelineId,
        binding: BindGroup,
        vertices: Buffer,
        count: u32,
        item: bool,
    },
}

/// A pack model rendered with the hand's placement and artwork.
pub(super) struct Layer {
    pipeline: CachedRenderPipelineId,
    span: crate::actor::gpu::ActorDrawSpan,
    item: bool,
    artwork: BindGroup,
}

#[derive(Default)]
pub(crate) struct Frame {
    pub draw: Option<Draw>,
    pub(super) layers: Vec<Layer>,
    pub(super) layer_vertices: u64,
}

/// Captures bindings only when an admitted mask requests this view.
pub(crate) fn requested(world: &World, view: Entity) -> Option<&OnceLock<Frame>> {
    world.get_resource::<MaskGpu>()?.hands.get(&view)
}

#[derive(Default)]
pub(super) struct Pipelines(
    Mutex<HashMap<(CachedRenderPipelineId, Output), CachedRenderPipelineId>>,
);

impl Pipelines {
    /// Each native variant has at most three selections. Keep its raster, depth,
    /// sample count, bind layouts and alpha rejection, replacing colour alone.
    fn get<'a>(
        &self,
        cache: &'a PipelineCache,
        id: CachedRenderPipelineId,
        output: Output,
    ) -> Option<&'a RenderPipeline> {
        let mut ids = self.0.lock().ok()?;
        let mask = *ids.entry((id, output)).or_insert_with(|| {
            let mut descriptor = cache.get_render_pipeline_descriptor(id).clone();
            let fragment = descriptor.fragment.as_mut().unwrap();
            let target = fragment.targets[0].as_mut().unwrap();
            target.format = FORMAT;
            match output {
                Output::Static => fragment.entry_point = Some("hand_mask_fragment".into()),
                Output::Rig(subjects) => {
                    if subjects.hand {
                        fragment.shader_defs.push("MASK_HAND".into());
                    }
                    if subjects.item {
                        fragment.shader_defs.push("MASK_ITEM".into());
                    }
                }
                Output::Layer(selected) => {
                    fragment.shader_defs.push("HAND_LAYER_MASK".into());
                    if selected {
                        fragment.shader_defs.push("MASK_LAYER_SELECTED".into());
                    }
                    if target.blend.is_some() {
                        target.blend = Some(wgpu::BlendState::ALPHA_BLENDING);
                    }
                }
            }
            cache.queue_render_pipeline(descriptor)
        });
        cache.get_render_pipeline(mask)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Output {
    Static,
    Rig(Subjects),
    Layer(bool),
}

impl Frame {
    /// A static viewmodel owns the whole hand draw and has no model layers.
    pub(crate) fn single(draw: Draw) -> Self {
        Self {
            draw: Some(draw),
            ..default()
        }
    }

    /// Includes a capture rejected for excessive vertex work, so it fails closed.
    pub(crate) fn recorded(&self) -> bool {
        self.draw.is_some() || self.layer_vertices != 0
    }

    /// Charge the padded rig draw and every occluder, including unselected layers.
    pub(super) fn vertices(&self) -> Option<u64> {
        let base = match self.draw {
            Some(Draw::Rig {
                vertices,
                instances,
                ..
            }) => u64::from(vertices) * u64::from(instances),
            Some(Draw::Static { count, .. }) => u64::from(count),
            None => 0,
        };
        base.checked_add(self.layer_vertices)
    }

    /// A native draw can span both player and held models. Split only the replay
    /// at those boundaries, retaining their order and bounding capture storage.
    pub(crate) fn layer(
        &mut self,
        world: &World,
        gpu: &ActorGpu,
        pipeline: CachedRenderPipelineId,
        span: &crate::actor::gpu::ActorDrawSpan,
        artwork: &BindGroup,
    ) {
        if span.vertex_count == 0 {
            return;
        }
        self.layer_vertices = self
            .layer_vertices
            .saturating_add(u64::from(span.count) * u64::from(span.vertex_count));
        if self.layer_vertices > MAX_MASK_VERTICES {
            return;
        }
        let count = world
            .resource::<render_scene::HandRigScene>()
            .player_model_count;
        let mut first = span.first;
        let end = first + span.count;
        let held = |index: u32| usize::from(gpu.manifest[index as usize].identity.layer) >= count;
        while first < end {
            let item = held(first);
            let next = (first + 1..end).find(|&i| held(i) != item).unwrap_or(end);
            self.layers.push(Layer {
                pipeline,
                span: crate::actor::gpu::ActorDrawSpan {
                    first,
                    count: next - first,
                    ..*span
                },
                item,
                artwork: artwork.clone(),
            });
            first = next;
        }
    }

    /// Starts the union in hand space. Unselected surfaces still occlude selected
    /// ones. The following actor pass takes the maximum against world depth.
    pub(super) fn encode(
        &self,
        world: &World,
        context: &mut RenderContext,
        target: &MaskTarget,
        offset: u32,
    ) -> Option<()> {
        let cache = world.resource::<PipelineCache>();
        let gpu = world.resource::<ActorGpu>();
        let pipelines = &world.resource::<MaskGpu>().hand_pipelines;
        let subjects = target.subjects;
        let lightmap = world.resource::<crate::lighting::LightmapGpu>();
        let mut pass = context.begin_tracked_render_pass(RenderPassDescriptor {
            label: Some("first-person mask coverage"),
            color_attachments: &[Some(coverage_attachment(target, 0, target.draws.len() + 1))],
            depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                view: &target.dissolve_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0.0),
                    store: wgpu::StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        match &self.draw {
            Some(Draw::Rig {
                pipeline,
                binding,
                vertices,
                instances,
            }) => {
                pass.set_render_pipeline(pipelines.get(cache, *pipeline, Output::Rig(subjects))?);
                pass.set_bind_group(0, binding, &[]);
                pass.set_bind_group(1, &lightmap.bind_group, &[]);
                pass.draw(0..*vertices, 0..*instances);
            }
            Some(Draw::Static {
                pipeline,
                binding,
                vertices,
                count,
                item,
            }) => {
                let selected = if *item { subjects.item } else { subjects.hand };
                if selected {
                    pass.set_render_pipeline(pipelines.get(cache, *pipeline, Output::Static)?);
                    pass.set_bind_group(0, binding, &[]);
                    pass.set_vertex_buffer(0, vertices.slice(..));
                    pass.draw(0..*count, 0..1);
                }
            }
            None => {}
        }
        for layer in &self.layers {
            pass.set_render_pipeline(pipelines.get(
                cache,
                layer.pipeline,
                Output::Layer(if layer.item {
                    subjects.item
                } else {
                    subjects.hand
                }),
            )?);
            pass.set_bind_group(0, gpu.bind_groups(0)?.0, &[offset]);
            pass.set_bind_group(1, &lightmap.bind_group, &[]);
            pass.set_bind_group(2, &layer.artwork, &[]);
            gpu.draw_model(&mut pass, &layer.span);
        }
        Some(())
    }
}

/// One slot per view that requested a hand. No retained draw crosses frames.
pub(super) type Views = HashMap<Entity, OnceLock<Frame>>;
