//! Replay only first-person draws actually encoded for this view. The mask's private
//! depth is free until the first actor dissolve prepass clears it again.
use super::*;
use bevy::render::render_resource::CachedPipelineState;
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
    pub(super) Mutex<HashMap<(CachedRenderPipelineId, Output), CachedRenderPipelineId>>,
);

impl Pipelines {
    /// Each native variant has at most three selections. Keep its raster, depth,
    /// sample count, bind layouts and alpha rejection, replacing colour alone.
    pub(super) fn get<'a>(
        &self,
        cache: &'a PipelineCache,
        id: CachedRenderPipelineId,
        output: Output,
    ) -> Option<&'a RenderPipeline> {
        // The cache holds a descriptor only once it has started on the native pipeline.
        if matches!(
            cache.get_render_pipeline_state(id),
            CachedPipelineState::Queued
        ) {
            return None;
        }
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
                    if let Some(blend) = &mut target.blend {
                        let (color, light) = layer_blend(blend.color, selected);
                        blend.color = color;
                        if light {
                            fragment.shader_defs.push("MASK_LAYER_LIGHT".into());
                        }
                    }
                }
            }
            cache.queue_render_pipeline(descriptor)
        });
        cache.get_render_pipeline(mask)
    }

    /// Whether no named subject has needed a pipeline yet.
    fn is_empty(&self) -> bool {
        self.0.lock().is_ok_and(|ids| ids.is_empty())
    }
}

/// The blend of a translucent layer's coverage, and whether the layer outputs its native
/// brightness instead of full coverage. Coverage below keeps the share of its colour the native
/// blend keeps. A selected layer adds what it covers, or its light when it only brightens.
fn layer_blend(native: wgpu::BlendComponent, selected: bool) -> (wgpu::BlendComponent, bool) {
    use wgpu::BlendFactor as Factor;
    let tints = native.src_factor == Factor::Dst;
    let keep = match (native.src_factor, native.dst_factor) {
        (Factor::OneMinusDst, Factor::One) => Factor::OneMinusSrc,
        // The scene is opaque, and scaling it by its own colour does not hide it.
        (_, Factor::Dst | Factor::OneMinusDst | Factor::DstAlpha) => Factor::One,
        (_, Factor::OneMinusDstAlpha) => Factor::Zero,
        (_, factor) => factor,
    };
    let (src_factor, dst_factor, light) = if !selected {
        let tint = if tints { Factor::Dst } else { Factor::Zero };
        (tint, keep, true)
    } else {
        match keep {
            Factor::One | Factor::OneMinusSrc if !tints => {
                let weight = match native.src_factor {
                    factor @ (Factor::Zero | Factor::Src | Factor::SrcAlpha)
                        if keep == Factor::One =>
                    {
                        factor
                    }
                    _ => Factor::One,
                };
                (weight, keep, true)
            }
            Factor::OneMinusSrcAlpha => (Factor::SrcAlpha, keep, false),
            Factor::SrcAlpha => (Factor::OneMinusSrcAlpha, keep, false),
            Factor::Zero if !tints => (Factor::One, keep, false),
            // A tint covers its own surface and leaves the selection below it visible.
            _ => (Factor::SrcAlpha, Factor::One, false),
        }
    };
    let blend = wgpu::BlendComponent {
        src_factor,
        dst_factor,
        operation: wgpu::BlendOperation::Add,
    };
    (blend, light)
}

/// Compiles every selection of the first-person draws a view can make, so that changing the
/// named subjects never waits on a pipeline. Nothing compiles before a mask first names one.
pub(super) fn warm(
    masks: Res<MaskGpu>,
    cache: Res<PipelineCache>,
    actors: Res<ActorPipeline>,
    gpu: Option<Res<ActorGpu>>,
    rig: Option<Res<crate::hand_rig_render::HandRigGpu>>,
    fallback: Option<Res<crate::viewmodel_render::HandGpu>>,
    views: Query<(&ExtractedView, &Msaa), bevy::prelude::With<ViewDepthStencilTexture>>,
) {
    if masks.hands.is_empty() && masks.hand_pipelines.is_empty() {
        return;
    }
    let queue = |id, output| {
        masks.hand_pipelines.get(&cache, id, output);
    };
    if let Some(id) = fallback.and_then(|fallback| fallback.pipeline) {
        queue(id, Output::Static);
    }
    for (view, msaa) in &views {
        for id in rig
            .iter()
            .flat_map(|rig| rig.draws(msaa.samples(), view.target_format))
        {
            for (hand, item) in [(true, false), (false, true), (true, true)] {
                queue(id, Output::Rig(Subjects { hand, item }));
            }
        }
        for span in gpu.iter().flat_map(|gpu| &gpu.hand_spans) {
            if let Some(id) =
                actors.draw_variant(*msaa, view.target_format, span.material, span.raster)
            {
                queue(id, Output::Layer(false));
                queue(id, Output::Layer(true));
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Output {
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

    /// Finds every pipeline this selection replays with, or `None` while one still compiles.
    pub(super) fn replay<'a>(
        &'a self,
        cache: &'a PipelineCache,
        pipelines: &Pipelines,
        subjects: Subjects,
    ) -> Option<Replay<'a>> {
        let selected = |item| if item { subjects.item } else { subjects.hand };
        let draw = match &self.draw {
            Some(Draw::Rig { pipeline, .. }) => {
                Some(pipelines.get(cache, *pipeline, Output::Rig(subjects))?)
            }
            Some(Draw::Static { pipeline, item, .. }) if selected(*item) => {
                Some(pipelines.get(cache, *pipeline, Output::Static)?)
            }
            _ => None,
        };
        let layers = self
            .layers
            .iter()
            .map(|layer| pipelines.get(cache, layer.pipeline, Output::Layer(selected(layer.item))))
            .collect::<Option<_>>()?;
        Some(Replay {
            frame: self,
            draw,
            layers,
        })
    }
}

/// One selection of a captured frame, ready to draw.
pub(super) struct Replay<'a> {
    frame: &'a Frame,
    /// Absent when an unselected static viewmodel is the whole draw.
    draw: Option<&'a RenderPipeline>,
    layers: Vec<&'a RenderPipeline>,
}

impl Replay<'_> {
    /// Starts the union in hand space. Unselected surfaces still occlude selected
    /// ones. The following actor pass takes the maximum against world depth.
    pub(super) fn encode(
        &self,
        world: &World,
        context: &mut RenderContext,
        target: &MaskTarget,
        offset: u32,
    ) -> Option<()> {
        let gpu = world.resource::<ActorGpu>();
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
        if let Some(pipeline) = self.draw {
            pass.set_render_pipeline(pipeline);
            match &self.frame.draw {
                Some(Draw::Rig {
                    binding,
                    vertices,
                    instances,
                    ..
                }) => {
                    pass.set_bind_group(0, binding, &[]);
                    pass.set_bind_group(1, &lightmap.bind_group, &[]);
                    pass.draw(0..*vertices, 0..*instances);
                }
                Some(Draw::Static {
                    binding,
                    vertices,
                    count,
                    ..
                }) => {
                    pass.set_bind_group(0, binding, &[]);
                    pass.set_vertex_buffer(0, vertices.slice(..));
                    pass.draw(0..*count, 0..1);
                }
                None => {}
            }
        }
        for (layer, pipeline) in self.frame.layers.iter().zip(&self.layers) {
            pass.set_render_pipeline(pipeline);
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
