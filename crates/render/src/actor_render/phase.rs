use super::*;
use render_scene::{ActorDrawFrame, ActorRuntimeWitness};

/// Camera identity and settings used to select actor render phases.
type ActorQueueView = (
    Entity,
    &'static MainEntity,
    &'static ExtractedView,
    &'static bevy::render::camera::ExtractedCamera,
    &'static Msaa,
    Option<&'static render_scene::EnhancedRendering>,
    bevy::ecs::query::Has<render_scene::shaderpack::ShaderPackRendering>,
);

#[derive(SystemParam)]
pub(super) struct QueueActorParams<'w, 's> {
    pipeline: Res<'w, ActorPipeline>,
    gpu: ResMut<'w, ActorGpu>,
    phases: ResMut<'w, ViewBinnedRenderPhases<Opaque3d>>,
    draw_functions: Res<'w, DrawFunctions<Opaque3d>>,
    transparent_phases: ResMut<'w, ViewSortedRenderPhases<Transparent3d>>,
    transparent_functions: Res<'w, DrawFunctions<Transparent3d>>,
    views: Query<'w, 's, ActorQueueView>,
    draw_tracker: Res<'w, ActorDrawTracker>,
    witness: Res<'w, ActorRuntimeWitness>,
}

/// Phase distance of closing masks: before every drawn distance, so water and other transparency
/// meet the masked depth.
const CLOSING_MASK_DISTANCE: f32 = -65536.0;

/// Phase distance of a sorted span: closing masks before every drawn distance, and the layers
/// of their riders before the masks, back to front.
fn distance(span: &crate::actor::gpu::ActorDrawSpan, distance: f32) -> f32 {
    if span.material & crate::actor::material::CLOSING_MASK != 0 {
        CLOSING_MASK_DISTANCE
    } else if span.material & crate::actor::material::BEFORE_CLOSING_MASKS != 0 {
        2.0 * CLOSING_MASK_DISTANCE + distance
    } else {
        distance
    }
}

pub(super) fn queue_actors(
    mut params: QueueActorParams<'_, '_>,

    mut next_draw_generation: Local<u64>,
) {
    params.draw_tracker.clear();
    params.gpu.queued_draw = None;
    params
        .gpu
        .executed_instances
        .store(0, std::sync::atomic::Ordering::Relaxed);
    let view_count = params.views.iter().count();
    if params.gpu.instance_count == 0 {
        params.witness.observe_queue(ActorQueueWitness {
            prepared_instances: params.gpu.instance_count,
            bind_group: params.gpu.bind_group.is_some(),
            view_count,
            queued: false,
        });
        return;
    }
    let draw_function = params.draw_functions.read().id::<DrawActorCommands>();
    let transparent_draw = params
        .transparent_functions
        .read()
        .id::<DrawTransparentActorCommands>();
    let mut queued = false;
    let mut intended_view = None;
    for (view_entity, main_entity, view, extracted_camera, msaa, enhanced, _pack_view) in
        &params.views
    {
        let Some(phase) = params.phases.get_mut(&view.retained_view_entity) else {
            continue;
        };
        let Some(pipeline_id) = params.pipeline.draw_variant(
            *msaa,
            extracted_camera.hdr,
            enhanced.is_some(),
            assets::EntityRenderMaterial::Default as u32,
            assets::entity::material::UNAUTHORED_RENDER_STATE,
        ) else {
            continue;
        };

        let mut view_queued = false;
        if params
            .gpu
            .spans
            .iter()
            .any(|span| !sorted(span.material, &span.raster))
        {
            phase.add(
                Opaque3dBatchSetKey {
                    draw_function,
                    pipeline: pipeline_id,
                    material_bind_group_index: None,
                    lightmap_slab: None,
                    slabs: default(),
                },
                Opaque3dBinKey {
                    asset_id: AssetId::<Shader>::default().untyped(),
                },
                (view_entity, *main_entity),
                InputUniformIndex::default(),
                BinnedRenderPhaseType::NonMesh,
            );
            view_queued = true;
        }
        if let Some(transparent) = params
            .transparent_phases
            .get_mut(&view.retained_view_entity)
        {
            let rangefinder = view.rangefinder3d();
            for (index, range) in params.gpu.sorted.ranges.iter().enumerate() {
                let span = &params.gpu.spans[params.gpu.sorted.indices[range.start]];
                let Some(instance) = params.gpu.instances.get(span.first as usize) else {
                    continue;
                };
                let Some(pipeline) = params.pipeline.draw_variant(
                    *msaa,
                    extracted_camera.hdr,
                    enhanced.is_some(),
                    span.material,
                    span.raster,
                ) else {
                    continue;
                };
                let position = Vec3::new(
                    instance.world_from_actor[0][3],
                    instance.world_from_actor[1][3],
                    instance.world_from_actor[2][3],
                );
                crate::transparent_phase::add(
                    transparent,
                    Transparent3d {
                        sorting_info:
                            bevy::core_pipeline::core_3d::TransparentSortingInfo3d::AlwaysOnTop,
                        entity: (view_entity, *main_entity),
                        pipeline,
                        draw_function: transparent_draw,
                        distance: distance(span, rangefinder.distance(&position)),
                        batch_range: 0..1,
                        extra_index: PhaseItemExtraIndex::IndirectParametersIndex {
                            range: index as u32..index as u32 + 1,
                            batch_set_index: None,
                        },
                        indexed: false,
                    },
                );
                view_queued = true;
            }
        }
        if !view_queued {
            continue;
        }
        queued = true;
        intended_view = Some(intended_view.map_or(view_entity.to_bits(), |current: u64| {
            current.min(view_entity.to_bits())
        }));
    }
    if queued {
        let Some(draw_generation) = next_draw_generation.checked_add(1) else {
            return;
        };
        *next_draw_generation = draw_generation;
        params.gpu.queued_draw = params.draw_tracker.begin(
            ActorDrawFrame {
                artwork_identity: params.gpu.artwork_identity,
                skin_revision: params.gpu.skin_revision,
                geometry_revision: params.gpu.geometry_revision,
                frame_generation: params.gpu.frame_generation,
                draw_generation,
                manifest: std::sync::Arc::clone(&params.gpu.main_manifest),
            },
            intended_view.expect("queued view exists"),
            &params.gpu.spans,
        );
    }
    params.witness.observe_queue(ActorQueueWitness {
        prepared_instances: params.gpu.instance_count,
        bind_group: params.gpu.bind_group.is_some(),
        view_count,
        queued,
    });
}

pub(super) type DrawActorCommands = crate::gpu_timing::GpuDrawSpan<
    { render_scene::RuntimeStage::GpuActors as usize },
    (
        SetItemPipeline,
        crate::lighting::SetWorldLightmap,
        DrawActors<false>,
    ),
>;

pub(crate) type DrawTransparentActorCommands = crate::gpu_timing::GpuDrawSpan<
    { render_scene::RuntimeStage::GpuActors as usize },
    (
        SetItemPipeline,
        crate::lighting::SetWorldLightmap,
        DrawActors<true>,
    ),
>;

/// Draws blending, always-depth spans and their companion color layers after terrain.
/// Whether a draw belongs to the sorted pass: its raster blends or ignores stored depth, it is a
/// dissolve colour layer routed after its mask, or it is a closing mask.
pub(super) fn sorted(material: u32, raster: &render_api::render_state::RenderState) -> bool {
    crate::actor::material::raster_sorted(raster)
        || material
            & (crate::actor::material::LATE_DISSOLVE_COLOR | crate::actor::material::CLOSING_MASK)
            != 0
}

/// The opaque-phase test behind [`ActorGpu::opaque_draw_needs_sky_first`]: a late sky is only
/// equivalent when every opaque span both writes depth (a disabled test disables writes too)
/// and replaces RGB. Depth-only spans, including dissolve depth layers, would otherwise leave
/// the clear colour where the sky used to show through.
fn opaque_spans_need_sky_first(spans: &[crate::actor::gpu::ActorDrawSpan]) -> bool {
    spans.iter().any(|span| {
        let depth_only = span.material & assets::EntityRenderMaterialState::KIND_MASK
            == assets::EntityRenderMaterial::DissolveDepth as u32;
        !sorted(span.material, &span.raster)
            && (depth_only
                || !span.raster.write_color
                || !(span.raster.depth.write && span.raster.depth.compare.is_some()))
    })
}

/// Whether every opaque-phase actor span draws through a pipeline variant `replaces` accepts.
/// The actor draw command binds each span's own material variant, not its batch's pipeline.
fn opaque_spans_replace_samples(
    spans: &[crate::actor::gpu::ActorDrawSpan],
    variant: impl Fn(&crate::actor::gpu::ActorDrawSpan) -> Option<CachedRenderPipelineId>,
    replaces: impl Fn(CachedRenderPipelineId) -> bool,
) -> bool {
    spans
        .iter()
        .filter(|span| !sorted(span.material, &span.raster))
        .all(|span| variant(span).is_some_and(&replaces))
}

/// Whether every actor `view` would draw in the opaque phase binds a pipeline that `replaces`
/// accepts. True when no actor is prepared, since nothing is then queued.
pub(crate) fn opaque_draws_replace_samples(
    world: &World,
    view: Entity,
    replaces: impl Fn(CachedRenderPipelineId) -> bool,
) -> bool {
    let (Some(gpu), Some(pipeline)) = (
        world.get_resource::<ActorGpu>(),
        world.get_resource::<ActorPipeline>(),
    ) else {
        return true;
    };
    if gpu.instance_count == 0 {
        return true;
    }
    let (Some(msaa), Some(camera)) = (
        world.get::<Msaa>(view),
        world.get::<bevy::render::camera::ExtractedCamera>(view),
    ) else {
        return false;
    };
    let enhanced = world.get::<render_scene::EnhancedRendering>(view).is_some();
    opaque_spans_replace_samples(
        &gpu.spans,
        |span| pipeline.draw_variant(*msaa, camera.hdr, enhanced, span.material, span.raster),
        replaces,
    )
}

impl ActorGpu {
    /// Whether an actor draw queued in the opaque phase skips depth or colour writes, so a sky
    /// drawn after that phase would change the image where the actor meets open sky.
    pub(crate) fn opaque_draw_needs_sky_first(&self) -> bool {
        opaque_spans_need_sky_first(&self.spans)
    }

    /// Uses the same material and artwork admission for native and pack draws.
    pub(super) fn pack_supports_span(&self, span: &crate::actor::gpu::ActorDrawSpan) -> bool {
        let page = (span.page != 0)
            .then(|| self.artwork.page(usize::from(span.page) - 1))
            .flatten();
        // A pack vertex shader may move a depth producer away from its native overlay.
        // Keep the complete actor frame native while that dependency exists.
        !self.pack_depth_dependency
            && (span.page == 0 || page.is_some_and(|page| page.raw_texture().is_some()))
            && crate::shaderpack::actors::raster_supported(&span.raster)
            && (span.first..span.first + span.count).all(|index| {
                self.instances
                    .get(index as usize)
                    .is_some_and(crate::shaderpack::actors::instance_supported)
            })
    }

    /// Captures a queued receipt identity only while every prepared revision and manifest match.
    /// A mismatch disables acknowledgement; commands must still encode their ordinary draws.
    pub(super) fn draw_batch(&self, view: u64) -> Option<ActorDrawBatch> {
        let batch = self.queued_draw.as_ref()?;
        let draw = batch.frame(view)?;
        (draw.artwork_identity == self.artwork_identity
            && draw.skin_revision == self.skin_revision
            && draw.geometry_revision == self.geometry_revision
            && draw.frame_generation == self.frame_generation
            && std::sync::Arc::ptr_eq(&draw.manifest, &self.main_manifest))
        .then(|| batch.clone())
    }
}

pub(crate) struct DrawActors<const SORTED: bool>;

impl<P: PhaseItem, const SORTED: bool> RenderCommand<P> for DrawActors<SORTED> {
    type Param = (
        SRes<ActorGpu>,
        SRes<ActorDrawTracker>,
        SRes<ActorRuntimeWitness>,
        SRes<ActorPipeline>,
        SRes<PipelineCache>,
        crate::shaderpack::native_actors::NativeActorCoverage<'static>,
    );
    type ViewQuery = (
        Entity,
        Read<ViewUniformOffset>,
        Read<Msaa>,
        Read<ExtractedView>,
        Option<Read<render_scene::EnhancedRendering>>,
        Read<bevy::render::camera::ExtractedCamera>,
    );
    type ItemQuery = ();

    fn render<'w>(
        item: &P,
        view: ROQueryItem<'w, '_, Self::ViewQuery>,
        _item_query: Option<ROQueryItem<'w, '_, Self::ItemQuery>>,
        params: SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let (gpu, tracker, witness, pipeline, cache, coverage) = params;
        let gpu = gpu.into_inner();
        if gpu.instance_count == 0 {
            return RenderCommandResult::Skip;
        }
        let tracker = tracker.into_inner();
        let pipeline = pipeline.into_inner();
        let cache = cache.into_inner();
        let pack_actors = coverage.actors(view.0);
        let mut executed_instances = 0;
        let mut bound_page = None;
        let span_indices = if SORTED {
            let PhaseItemExtraIndex::IndirectParametersIndex { range, .. } = item.extra_index()
            else {
                return RenderCommandResult::Skip;
            };
            if range.is_empty() {
                return RenderCommandResult::Skip;
            }
            let (Some(first), Some(last)) = (
                gpu.sorted.ranges.get(range.start as usize),
                gpu.sorted.ranges.get(range.end as usize - 1),
            ) else {
                return RenderCommandResult::Skip;
            };
            let Some(indices) = gpu.sorted.indices.get(first.start..last.end) else {
                return RenderCommandResult::Skip;
            };
            Some(indices)
        } else {
            None
        };
        let span_count = span_indices.map_or(gpu.spans.len(), |indices| indices.len());
        let mut receipts = gpu
            .draw_batch(view.0.to_bits())
            .filter(|_| span_count <= render_model::MAX_ACTOR_RENDER_INSTANCES)
            .map(|batch| {
                let mut scratch = gpu
                    .receipt_scratch
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                scratch.clear();
                (batch, scratch)
            });
        for ordinal in 0..span_count {
            let index = span_indices.map_or(ordinal, |indices| indices[ordinal]);
            let span = &gpu.spans[index];
            if (pack_actors && gpu.pack_supports_span(span))
                || sorted(span.material, &span.raster) != SORTED
            {
                continue;
            }
            if span.page != 0 && !gpu.artwork_current {
                continue;
            }
            let Some(id) = pipeline.draw_variant(
                *view.2,
                view.5.hdr,
                view.4.is_some(),
                span.material,
                span.raster,
            ) else {
                continue;
            };
            let Some(variant) = cache.get_render_pipeline(id) else {
                continue;
            };
            pass.set_render_pipeline(variant);
            if bound_page != Some(span.page) {
                let bind_group = if span.page == 0 {
                    gpu.bind_group.as_ref()
                } else {
                    gpu.artwork
                        .page(usize::from(span.page) - 1)
                        .and_then(|page| page.bind_group.as_ref())
                };
                let Some(bind_group) = bind_group else {
                    continue;
                };
                pass.set_bind_group(0, bind_group, &[view.1.offset]);
                bound_page = Some(span.page);
            }
            pass.draw(0..span.vertex_count, span.first..span.first + span.count);
            if let Some((_, spans)) = &mut receipts {
                spans.push(*span);
            }
            executed_instances += span.count;
        }
        if let Some((batch, mut spans)) = receipts {
            tracker.record_batch(&batch, view.0.to_bits(), &spans);
            spans.record_usage();
        }
        witness.into_inner().observe_draw(ActorDrawWitness {
            executed: executed_instances != 0,
            instances: gpu
                .executed_instances
                .fetch_add(executed_instances, std::sync::atomic::Ordering::Relaxed)
                + executed_instances,
            maximum_vertices: gpu.maximum_vertex_count,
        });
        RenderCommandResult::Success
    }
}

#[cfg(test)]
mod replaces_samples_tests {
    use super::{ActorPipeline, opaque_spans_replace_samples};
    use crate::actor::{gpu::ActorDrawSpan, test_material::TestMaterial};
    use bevy::prelude::{Msaa, Mut};
    use bevy::render::render_resource::PipelineCache;

    /// Opaque actors draw their own material variants; one whose authored state disables alpha
    /// writes must keep the scene clear even though the batch's default pipeline writes RGBA.
    #[test]
    fn alpha_masked_actor_variants_keep_the_scene_clear() {
        let (mut app, _) = crate::queue_review_support::app();
        let world = app.world_mut();
        world.init_resource::<ActorPipeline>();
        let msaa = Msaa::Sample4;
        let opaque = TestMaterial {
            depth_write: true,
            ..Default::default()
        };
        let rgb_only = TestMaterial {
            disable_alpha_write: true,
            ..opaque
        };
        let span = |material: TestMaterial| ActorDrawSpan {
            material: material.word(assets::EntityRenderMaterial::Default),
            raster: material.raster(),
            page: Default::default(),
            first: 0,
            count: 1,
            vertex_count: 36,
        };
        let spans = [span(opaque), span(rgb_only)];
        world.resource_scope(|world, mut pipeline: Mut<ActorPipeline>| {
            let cache = world.resource::<PipelineCache>();
            for span in &spans {
                pipeline
                    .prewarm_rasters(cache, (msaa, false, false), [(span.material, span.raster)])
                    .unwrap();
            }
        });
        bevy::tasks::AsyncComputeTaskPool::get_or_init(bevy::tasks::TaskPool::default);
        world.resource_mut::<PipelineCache>().process_queue();
        let pipeline = world.resource::<ActorPipeline>();
        let cache = world.resource::<PipelineCache>();
        let replaces = |spans: &[ActorDrawSpan]| {
            opaque_spans_replace_samples(
                spans,
                |span| pipeline.draw_variant(msaa, false, false, span.material, span.raster),
                |id| crate::scene_target::clear::replaces_samples(cache, id),
            )
        };
        assert!(replaces(&spans[..1]));
        assert!(!replaces(&spans));
        assert!(replaces(&[]));
    }
}

#[cfg(test)]
mod sky_order_tests {
    use super::opaque_spans_need_sky_first;
    use crate::actor::gpu::ActorDrawSpan;
    use render_api::render_state::{BlendState, DepthState, RenderState};

    fn span(material: assets::EntityRenderMaterial, raster: RenderState) -> ActorDrawSpan {
        ActorDrawSpan {
            material: material as u32,
            raster,
            page: Default::default(),
            first: 0,
            count: 1,
            vertex_count: 36,
        }
    }

    fn plain(raster: RenderState) -> ActorDrawSpan {
        span(assets::EntityRenderMaterial::Default, raster)
    }

    /// A depth-tested, unblended actor that disables depth writes stays in the opaque phase and
    /// leaves open-sky depth at the far plane, so a late sky would cover it.
    #[test]
    fn opaque_actor_without_depth_writes_keeps_the_sky_first() {
        let no_write = RenderState {
            depth: DepthState {
                write: false,
                ..DepthState::default()
            },
            ..RenderState::default()
        };
        assert!(opaque_spans_need_sky_first(&[
            plain(RenderState::default()),
            plain(no_write)
        ]));
    }

    /// Depth-only actors reject a late sky without drawing colour, which would leave the clear
    /// colour where the sky showed through before.
    #[test]
    fn depth_only_actors_keep_the_sky_first() {
        let no_colour = RenderState {
            write_color: false,
            ..RenderState::default()
        };
        assert!(opaque_spans_need_sky_first(&[plain(no_colour)]));
        assert!(opaque_spans_need_sky_first(&[span(
            assets::EntityRenderMaterial::DissolveDepth,
            RenderState::default()
        )]));
    }

    /// Depth- and colour-writing opaque actors and sorted (blended) actors let the sky follow
    /// geometry.
    #[test]
    fn writing_and_sorted_actors_allow_a_late_sky() {
        let blended = RenderState {
            blend: Some(BlendState::ALPHA),
            depth: DepthState {
                write: false,
                ..DepthState::default()
            },
            ..RenderState::default()
        };
        assert!(!opaque_spans_need_sky_first(&[
            plain(RenderState::default()),
            plain(blended)
        ]));
        assert!(!opaque_spans_need_sky_first(&[]));
    }
}
