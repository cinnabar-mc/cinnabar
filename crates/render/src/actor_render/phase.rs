use super::*;
use crate::actor::gpu::ActorDrawSpan;

/// Splits main-pass spans at coverage-only actors; mask preparation retains the complete spans.
pub(super) fn visible_spans(
    visible: &mut Vec<ActorDrawSpan>,
    spans: &[ActorDrawSpan],
    manifest: &[render_model::ActorDrawManifestEntry],
    hidden: &[u64],
    main_count: Option<u32>,
) {
    visible.clear();
    if let Some(count) = main_count {
        visible.extend(
            spans
                .iter()
                .take_while(|span| span.first < count)
                .map(|span| ActorDrawSpan {
                    count: span.count.min(count - span.first),
                    ..*span
                }),
        );
        return;
    }
    for span in spans {
        let mut run = None;
        for first in span.first..span.first + span.count {
            if hidden.contains(&manifest[first as usize].identity.runtime_id) {
                if let Some(first_run) = run.take() {
                    visible.push(ActorDrawSpan {
                        first: first_run,
                        count: first - first_run,
                        ..*span
                    });
                }
            } else {
                run.get_or_insert(first);
            }
        }
        if let Some(first) = run {
            visible.push(ActorDrawSpan {
                first,
                count: span.first + span.count - first,
                ..*span
            });
        }
    }
}

/// Camera identity and settings used to select actor render phases.
type ActorQueueView = (
    Entity,
    &'static MainEntity,
    &'static ExtractedView,
    &'static bevy::render::camera::ExtractedCamera,
    &'static Msaa,
    bevy::ecs::query::Has<render_scene::shaderpack::ShaderPackRendering>,
);

#[derive(SystemParam)]
pub(super) struct QueueActorParams<'w, 's> {
    pipeline: Res<'w, ActorPipeline>,
    gpu: Res<'w, ActorGpu>,
    phases: ResMut<'w, ViewBinnedRenderPhases<Opaque3d>>,
    draw_functions: Res<'w, DrawFunctions<Opaque3d>>,
    transparent_phases: ResMut<'w, ViewSortedRenderPhases<Transparent3d>>,
    transparent_functions: Res<'w, DrawFunctions<Transparent3d>>,
    views: Query<'w, 's, ActorQueueView>,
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

pub(super) fn queue_actors(mut params: QueueActorParams<'_, '_>) {
    if params.gpu.instance_count == 0 || params.gpu.spans.is_empty() {
        return;
    }
    // Every sorted span occurs once in indices, even when several form one draw range.
    let opaque = (params.gpu.sorted.indices.len() < params.gpu.spans.len())
        .then(|| params.draw_functions.read().id::<DrawActorCommands>());
    let transparent_draw = (!params.gpu.sorted.ranges.is_empty()).then(|| {
        params
            .transparent_functions
            .read()
            .id::<DrawTransparentActorCommands>()
    });
    for (view_entity, main_entity, view, _, msaa, _pack_view) in &params.views {
        let Some(phase) = params.phases.get_mut(&view.retained_view_entity) else {
            continue;
        };
        let Some(pipeline_id) = params.pipeline.draw_variant(
            *msaa,
            view.target_format,
            assets::EntityRenderMaterial::Default as u32,
            assets::entity::material::UNAUTHORED_RENDER_STATE,
        ) else {
            continue;
        };

        if let Some(draw_function) = opaque {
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
        }
        if let Some(transparent_draw) = transparent_draw
            && let Some(transparent) = params
                .transparent_phases
                .get_mut(&view.retained_view_entity)
        {
            let rangefinder = view.rangefinder3d();
            let mut last = None;
            for (index, range) in params.gpu.sorted.ranges.iter().enumerate() {
                let span = &params.gpu.spans[params.gpu.sorted.indices[range.start]];
                let Some(instance) = params.gpu.instances.get(span.first as usize) else {
                    continue;
                };
                let Some(pipeline) = variant(&mut last, span, || {
                    params.pipeline.draw_variant(
                        *msaa,
                        view.target_format,
                        span.material,
                        span.raster,
                    )
                }) else {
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
            }
        }
    }
}

pub(crate) type DrawActorCommands = crate::gpu_timing::GpuDrawSpan<
    { render_scene::RuntimeStage::GpuActors as usize },
    DrawActors<false>,
>;

pub(crate) type DrawTransparentActorCommands = crate::gpu_timing::GpuDrawSpan<
    { render_scene::RuntimeStage::GpuActors as usize },
    DrawActors<true>,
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
    let (Some(msaa), Some(camera)) = (world.get::<Msaa>(view), world.get::<ExtractedView>(view))
    else {
        return false;
    };
    opaque_spans_replace_samples(
        &gpu.spans,
        |span| pipeline.draw_variant(*msaa, camera.target_format, span.material, span.raster),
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
}

/// Reuses a lookup, including a pending pipeline, within one view and one immutable cache read.
fn variant<'a, T: Copy>(
    last: &mut Option<(&'a ActorDrawSpan, Option<T>)>,
    span: &'a ActorDrawSpan,
    resolve: impl FnOnce() -> Option<T>,
) -> Option<T> {
    if let Some((old, result)) = *last
        && old.material == span.material
        && old.raster == span.raster
    {
        return result;
    }
    let result = resolve();
    *last = Some((span, result));
    result
}

/// Only remember successful binds. A missing page leaves the previous binding intact.
fn bind_if_changed<T: Copy + Eq>(
    bound: &mut Option<T>,
    next: T,
    bind: impl FnOnce(bool) -> bool,
) -> bool {
    if *bound != Some(next) {
        if !bind(bound.is_none()) {
            return false;
        }
        *bound = Some(next);
    }
    true
}

pub(super) type Resolved<'w> = (CachedRenderPipelineId, &'w RenderPipeline);

/// Tracks the pipeline of the last actual draw, including a skin with only solid faces.
pub(super) fn bind_pipeline<'w>(
    pass: &mut TrackedRenderPass<'w>,
    bound: &mut Option<CachedRenderPipelineId>,
    (id, pipeline): Resolved<'w>,
) {
    bind_if_changed(bound, id, |_| {
        pass.set_render_pipeline(pipeline);
        true
    });
}

/// Consecutive whole-model opaque layers can share one native draw while each keeps
/// its own mask, pack and publication receipt. Split faces retain their pass ordering.
fn whole_layers(
    spans: &[ActorDrawSpan],
    mut split: impl FnMut(&ActorDrawSpan) -> bool,
) -> (ActorDrawSpan, usize) {
    let mut combined = spans[0];
    let mut consumed = 1;
    for span in &spans[1..] {
        if span.first != combined.first + combined.count
            || span.page != combined.page
            || span.material != combined.material
            || span.vertex_count != combined.vertex_count
            || span.raster != combined.raster
            || split(span)
        {
            break;
        }
        combined.count += span.count;
        consumed += 1;
    }
    (combined, consumed)
}

pub(crate) struct DrawActors<const SORTED: bool>;

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
/// Snapshot a native span list, including the skin's ordered solid and cutout runs.
pub(crate) fn capture(
    out: &mut crate::fast_replay::draws::Capture,
    item: Option<&Transparent3d>,
) -> Option<()> {
    let world = out.world;
    let gpu = world.get_resource::<ActorGpu>()?;
    out.draws.actor_clock = Some(super::clock_buffer(world)?.clone());
    let variants = world.get_resource::<ActorPipeline>()?;
    let msaa = *world.get::<Msaa>(out.entity)?;
    let format = world.get::<ExtractedView>(out.entity)?.target_format;
    let cache = out.cache;
    let indices = if let Some(item) = item {
        let PhaseItemExtraIndex::IndirectParametersIndex { range, .. } = &item.extra_index else {
            return None;
        };
        let first = gpu.sorted.ranges.get(range.start as usize)?;
        let last = gpu.sorted.ranges.get(range.end.checked_sub(1)? as usize)?;
        Some(gpu.sorted.indices.get(first.start..last.end)?)
    } else {
        None
    };
    let mut ordinal = 0;
    while ordinal < indices.map_or(gpu.spans.len(), <[usize]>::len) {
        let index = indices.map_or(ordinal, |ids| ids[ordinal]);
        let span = gpu.spans.get(index)?;
        ordinal += 1;
        if item.is_none() && sorted(span.material, &span.raster) {
            continue;
        }
        let variant = |word| variants.draw_variant(msaa, format, word, span.raster);
        let resolve = |word| cache.get_render_pipeline(variant(word)?);
        let model = resolve(span.material)?;
        let (frame, artwork) = gpu.bind_groups(span.page)?;
        let groups: [&wgpu::BindGroup; 3] = [frame, out.light?, artwork];
        let split = |s: &ActorDrawSpan| gpu.skin_faces.splits(s, &gpu.artwork, &mut None);
        let buffer = gpu.skin_faces.buffer.as_ref();
        let mut emit = |pipeline: &RenderPipeline, (indices, instances): skin_faces::FaceDraw| {
            let range = indices.clone().unwrap_or(0..span.vertex_count);
            let draw = out.push(pipeline, &groups, range, instances);
            if let Some(buffer) = buffer.filter(|_| indices.is_some()) {
                draw.index = Some(((**buffer).clone(), wgpu::IndexFormat::Uint16, 0, 0));
            }
        };
        let mut consumed = 1;
        if item.is_none() && split(span) {
            buffer?;
            let word = crate::actor::material::solid_faces(span.material, &span.raster)?;
            let solid = resolve(word)?;
            gpu.skin_faces
                .for_each_face(span, |s, draw| emit(if s { solid } else { model }, draw));
        } else {
            let (combined, layers) = if item.is_none() {
                whole_layers(&gpu.spans[index..], split)
            } else {
                (*span, 1)
            };
            consumed = layers;
            ordinal += layers - 1;
            let range = combined.first..combined.first + combined.count;
            let indices = buffer.and_then(|_| gpu.model_indices(&combined));
            emit(model, (indices, range));
        }
        out.draws.receipts += consumed;
    }
    Some(())
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
impl ActorGpu {
    /// The tracked pass must reach the native draw for each captured span.
    pub(crate) fn witnessed(&self, receipts: usize) -> bool {
        use std::sync::atomic::Ordering;
        receipts == self.submitted.len() && self.submitted.iter().all(|s| s.load(Ordering::Relaxed))
    }

    /// Scheduled replay still publishes the draw outcome after the graph.
    pub(crate) fn replayed(&self) {
        for receipt in &self.submitted {
            receipt.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// Sorted items name their first span's actual variant. Opaque items name a
/// readiness gate, so only the individual span can choose the first pipeline.
fn queued_variant<'a, T: Copy>(
    spans: &'a [ActorDrawSpan],
    indices: Option<&[usize]>,
    queued: T,
) -> Option<(&'a ActorDrawSpan, Option<T>)> {
    let first = *indices?.first()?;
    Some((&spans[first], Some(queued)))
}

impl<P: CachedRenderPipelinePhaseItem, const SORTED: bool> RenderCommand<P> for DrawActors<SORTED> {
    type Param = (
        SRes<ActorGpu>,
        SRes<ActorPipeline>,
        SRes<PipelineCache>,
        SRes<crate::lighting::LightmapGpu>,
        crate::shaderpack::native_actors::NativeActorCoverage<'static>,
    );
    type ViewQuery = (
        Entity,
        Read<ViewUniformOffset>,
        Read<Msaa>,
        Read<ExtractedView>,
    );
    type ItemQuery = ();

    fn render<'w>(
        item: &P,
        view: ROQueryItem<'w, '_, Self::ViewQuery>,
        _item_query: Option<ROQueryItem<'w, '_, Self::ItemQuery>>,
        params: SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let (gpu, pipeline, cache, lightmap, coverage) = params;
        let gpu = gpu.into_inner();
        if gpu.instance_count == 0 {
            return RenderCommandResult::Skip;
        }
        let pipeline = pipeline.into_inner();
        let cache = cache.into_inner();
        let id = item.cached_pipeline();
        let Some(queued) = cache.get_render_pipeline(id) else {
            return RenderCommandResult::Skip;
        };
        let lightmap = lightmap.into_inner();
        let pack_actors = coverage.actors(view.0);
        let mut bound_page = None;
        let mut page_matches = None;
        let mut bound_pipeline = None;
        let mut solids = None;
        let resolve = |material, raster| {
            let id = pipeline.draw_variant(*view.2, view.3.target_format, material, raster)?;
            Some((id, cache.get_render_pipeline(id)?))
        };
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
        let mut regular = queued_variant(&gpu.spans, span_indices, (id, queued));
        let mut ordinal = 0;
        while ordinal < span_count {
            let index = span_indices.map_or(ordinal, |indices| indices[ordinal]);
            ordinal += 1;
            let span = &gpu.spans[index];
            if (!SORTED && sorted(span.material, &span.raster))
                || (pack_actors && gpu.pack_supports_span(span))
            {
                continue;
            }
            if span.page != 0 && !gpu.artwork_current {
                continue;
            }
            let Some(model) = variant(&mut regular, span, || resolve(span.material, span.raster))
            else {
                continue;
            };
            if !bind_if_changed(&mut bound_page, span.page, |first| {
                let Some((frame, artwork)) = gpu.bind_groups(span.page) else {
                    return false;
                };
                if first {
                    pass.set_bind_group(0, frame, &[view.1.offset]);
                    pass.set_bind_group(1, &lightmap.bind_group, &[]);
                }
                pass.set_bind_group(2, artwork, &[]);
                page_matches = None;
                true
            }) {
                continue;
            }
            // A solid pipeline still compiling leaves the whole model to the alpha-tested one.
            let split = !SORTED && gpu.skin_faces.splits(span, &gpu.artwork, &mut page_matches);
            let mut consumed = 1;
            if split
                && let Some(solid) = variant(&mut solids, span, || {
                    let word = crate::actor::material::solid_faces(span.material, &span.raster)?;
                    resolve(word, span.raster)
                })
            {
                gpu.skin_faces
                    .draw(pass, span, solid, model, &mut bound_pipeline);
            } else {
                bind_pipeline(pass, &mut bound_pipeline, model);
                if !SORTED && !pack_actors && !split && ordinal < span_count {
                    let (combined, layers) = whole_layers(&gpu.spans[index..], |next| {
                        gpu.skin_faces.splits(next, &gpu.artwork, &mut page_matches)
                    });
                    gpu.draw_model(pass, &combined);
                    consumed = layers;
                    ordinal += layers - 1;
                } else {
                    gpu.draw_model(pass, span);
                }
            }
            for receipt in index..index + consumed {
                gpu.submitted[receipt].store(true, std::sync::atomic::Ordering::Relaxed);
                #[cfg(any(test, feature = "publication-test-support"))]
                gpu.executed_instances.fetch_add(
                    gpu.spans[receipt].count,
                    std::sync::atomic::Ordering::Relaxed,
                );
                #[cfg(test)]
                gpu.drawn_spans.lock().unwrap().push(gpu.spans[receipt]);
            }
        }
        RenderCommandResult::Success
    }
}

#[cfg(test)]
mod state_tests {
    use super::*;
    use render_api::render_state::{BlendState, RenderState};

    #[test]
    fn only_sorted_ranges_reuse_the_queued_pipeline_for_their_first_material() {
        let base = ActorDrawSpan {
            material: 0,
            raster: RenderState::default(),
            page: 0,
            first: 0,
            count: 1,
            vertex_count: 36,
        };
        let spans = [
            base,
            ActorDrawSpan {
                material: 1,
                ..base
            },
        ];
        let mut opaque = queued_variant(&spans, None, 7);
        assert_eq!(variant(&mut opaque, &spans[1], || Some(9)), Some(9));
        let mut sorted = queued_variant(&spans, Some(&[1, 0]), 7);
        assert_eq!(
            variant(&mut sorted, &spans[1], || panic!("duplicate lookup")),
            Some(7)
        );
        assert_eq!(variant(&mut sorted, &spans[0], || Some(11)), Some(11));
    }

    #[test]
    fn whole_layers_join_only_touching_draws_with_the_same_state() {
        let span = ActorDrawSpan {
            material: 0,
            raster: RenderState::default(),
            page: 1,
            first: 0,
            count: 2,
            vertex_count: 36,
        };
        let spans = [0, 2, 4].map(|first| ActorDrawSpan { first, ..span });
        assert_eq!(
            whole_layers(&spans, |_| false),
            (ActorDrawSpan { count: 6, ..span }, 3)
        );
        assert_eq!(whole_layers(&spans, |next| next.first == 2), (span, 1));
        for incompatible in [
            ActorDrawSpan {
                first: 3,
                ..spans[1]
            },
            ActorDrawSpan {
                page: 2,
                ..spans[1]
            },
            ActorDrawSpan {
                material: 1,
                ..spans[1]
            },
            ActorDrawSpan {
                vertex_count: 18,
                ..spans[1]
            },
        ] {
            assert_eq!(whole_layers(&[span, incompatible], |_| false), (span, 1));
        }
    }

    #[test]
    fn page_changes_reuse_variants_but_material_raster_and_pass_changes_resolve_again() {
        let opaque = ActorDrawSpan {
            material: 0,
            raster: RenderState::default(),
            page: 0,
            first: 0,
            count: 1,
            vertex_count: 36,
        };
        let mut blended = opaque;
        blended.raster.blend = Some(BlendState::ALPHA);
        let closing = ActorDrawSpan {
            material: crate::actor::material::CLOSING_MASK,
            ..blended
        };
        let spans = [
            opaque,
            ActorDrawSpan { page: 1, ..opaque },
            blended,
            ActorDrawSpan { page: 2, ..blended },
            closing,
            closing,
        ];
        let mut lookups = Vec::new();
        let mut resolved = Vec::new();
        for sorted_pass in [false, true] {
            let mut last = None;
            for (index, span) in spans.iter().enumerate() {
                if sorted(span.material, &span.raster) == sorted_pass {
                    resolved.push(variant(&mut last, span, || {
                        lookups.push(index);
                        (span.material == 0).then_some(index)
                    }));
                }
            }
        }
        assert_eq!(lookups, [0, 2, 4]);
        assert_eq!(resolved, [Some(0), Some(0), Some(2), Some(2), None, None]);
        let mut last = None;
        assert_eq!(variant(&mut last, &closing, || Some(7)), Some(7));
        assert_eq!(variant(&mut last, &blended, || Some(8)), Some(8));
        assert_eq!(variant(&mut last, &opaque, || Some(9)), Some(9));
    }

    #[test]
    fn missing_pages_and_solid_only_runs_keep_the_actual_last_bindings() {
        let mut page = None;
        let mut pages = Vec::new();
        let mut pipeline = None;
        let mut pipelines = Vec::new();
        let model = 1;
        let solid = 2;
        let runs: &[(u16, &[u32])] = &[
            (9, &[model]),
            (0, &[solid, model]),
            (0, &[model]),
            (1, &[solid]),
            (9, &[model]),
            (1, &[solid]),
            (1, &[model]),
            (0, &[model]),
        ];
        for &(next, draws) in runs {
            if !bind_if_changed(&mut page, next, |first| {
                if next == 9 {
                    return false;
                }
                pages.push((next, first));
                true
            }) {
                continue;
            }
            for &draw in draws {
                bind_if_changed(&mut pipeline, draw, |_| {
                    pipelines.push(draw);
                    true
                });
            }
        }
        assert_eq!(pages, [(0, true), (1, false), (0, false)]);
        assert_eq!(pipelines, [solid, model, solid, model]);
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
                    .prewarm_rasters(
                        cache,
                        (msaa, render_scene::SCENE_COLOR_FORMAT),
                        [(span.material, span.raster)],
                    )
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
                |span| {
                    pipeline.draw_variant(
                        msaa,
                        render_scene::SCENE_COLOR_FORMAT,
                        span.material,
                        span.raster,
                    )
                },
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
