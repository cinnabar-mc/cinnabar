//! Nonblocking GPU timing measures how long each stage had passes running, not active work.
//! Metal times whole frames with marker command buffers and owned passes with queries; shared
//! draws stay absent.
//! Frames that nothing inspects pass by pass record only the whole-frame span. Outside Metal, marks
//! go straight into the encoder where the device allows it; otherwise each is its own pass, and
//! two per frame cost far less than two per timed node.

use bevy::prelude::IntoSystemSet;
mod categories;
pub(crate) use categories::draw_categories;
mod health;
mod memory;
pub(crate) use health::requested as query_health_requested;
#[cfg(target_os = "macos")]
mod metal_frame;
#[cfg(target_os = "macos")]
mod metal_queue;
mod systems;
pub(crate) use systems::{profiled, profiled_dynamic};
#[cfg(all(test, target_os = "macos"))]
mod metal_tests;
#[cfg(feature = "tracy")]
mod nodes;
mod overdraw;
mod pass;
#[cfg(any(target_os = "windows", test))]
pub(crate) mod queue_pacing;
pub(crate) mod readback;
#[cfg(test)]
pub(crate) mod tests;
#[cfg(feature = "tracy")]
mod tracy;

use bevy::{
    core_pipeline::{Core3d, Core3dSystems},
    ecs::system::{SystemParamItem, lifetimeless::SRes},
    prelude::{
        App, Commands, IntoScheduleConfigs, Plugin, Res, ResMut, Resource, SystemSet, World, info,
    },
    render::{
        Render, RenderApp, RenderStartup, RenderSystems,
        extract_resource::{ExtractResource, ExtractResourcePlugin},
        render_phase::{PhaseItem, RenderCommand, RenderCommandResult, TrackedRenderPass},
        renderer::{RenderContext, RenderDevice, RenderQueue},
    },
};
use readback::{ReadbackRing, SLOTS};
use render_scene::{RuntimeStage, RuntimeStageProfiler};
use std::{
    marker::PhantomData,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering},
    },
};

#[cfg(feature = "tracy")]
pub(crate) use nodes::SectionSpan;
pub(crate) use pass::{
    compute_pass_timestamps, render_pass_timestamps, ui_pass_timestamps, ui_profiling_requested,
};

/// Records `record` into `encoder` between `span`'s marks when one was claimed. Claim spans
/// while the node runs, so deferred command-buffer tasks still land in the frame's resolve.
pub(crate) fn within_span<R>(
    span: Option<&SectionSpan<'_>>,
    encoder: &mut wgpu::CommandEncoder,
    record: impl FnOnce(&mut wgpu::CommandEncoder) -> R,
) -> R {
    if let Some(span) = span {
        span.begin(encoder);
    }
    let result = record(encoder);
    if let Some(span) = span {
        span.end(encoder);
    }
    result
}

/// Brackets `record` with its own span of `stage` on frames that time every node; other
/// frames record it untimed, inside the whole-frame span.
pub(crate) fn within_stage<R>(
    timestamps: Option<&GpuTimestamps>,
    stage: RuntimeStage,
    encoder: &mut wgpu::CommandEncoder,
    record: impl FnOnce(&mut wgpu::CommandEncoder) -> R,
) -> R {
    let span = timestamps
        .filter(|timestamps| timestamps.pass_detail && timestamps.graph_span_enabled(stage))
        .and_then(|timestamps| timestamps.open_pass(stage));
    if let Some(span) = &span {
        mark(encoder, span.queries, span.begin, span.in_encoder);
    }
    let result = record(encoder);
    if let Some(span) = &span {
        mark(encoder, span.queries, span.begin + 1, span.in_encoder);
    }
    result
}

/// Without Tracy, no section span is ever claimed; see `nodes::SectionSpan`.
#[cfg(not(feature = "tracy"))]
#[derive(Clone, Copy)]
pub(crate) struct SectionSpan<'w>(PhantomData<&'w ()>);

#[cfg(not(feature = "tracy"))]
impl SectionSpan<'_> {
    pub(crate) fn claim<'w>(_: &'w World, _: &'static str) -> Option<SectionSpan<'w>> {
        None
    }

    pub(crate) fn begin(&self, _: &mut wgpu::CommandEncoder) {}

    pub(crate) fn end(&self, _: &mut wgpu::CommandEncoder) {}
}
use render_scene::GpuFrameTimes;
use render_scene::gpu_times::{SpanValidity, decode_spans, span_validity, ticks_to_duration};

/// Node-level spans per frame, ahead of the draw pool so draws can never starve them.
const PASS_SPANS: u32 = 64;
/// Per-draw spans per frame; a frame that needs more drops its draw categories.
const DRAW_SPANS: u32 = 448;
const SLOT_SPANS: u32 = PASS_SPANS + DRAW_SPANS;
const SLOT_BYTES: u64 = SLOT_SPANS as u64 * 2 * TIMESTAMP_BYTES;
const TIMESTAMP_BYTES: u64 = 8;

/// The used prefix ends at the last pass pair unless the separate draw region is populated.
fn readback_bytes(passes: u32, draws: u32) -> u64 {
    let end = if draws == 0 {
        passes
    } else {
        PASS_SPANS + draws
    };
    u64::from(end) * 2 * TIMESTAMP_BYTES
}

const NO_SLOT: u32 = u32::MAX;
const NO_SPAN: u32 = u32::MAX;
const NOT_RECORDED: u64 = u64::MAX;

/// The slot awaits GPU completion or buffer mapping.
const PENDING: u8 = 0;
const MAPPED: u8 = 1;
const FAILED: u8 = 2;
/// Metal samples are complete and may be copied by a later frame.
const WRITTEN: u8 = 3;
/// A later frame encoded the copy; mapping starts after that frame's submission.
const RESOLVED: u8 = 4;

/// Feeds `gpu_*` stages into the [`RuntimeStageProfiler`] already present in the app.
pub struct GpuTimingPlugin;

impl Plugin for GpuTimingPlugin {
    fn build(&self, app: &mut App) {
        let Some(profiler) = app.world().get_resource::<RuntimeStageProfiler>().cloned() else {
            return;
        };
        app.init_resource::<DetailedGpuTiming>()
            .add_plugins(ExtractResourcePlugin::<DetailedGpuTiming>::default());
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };
        crate::device_poll::install(render_app);
        memory::install(render_app);
        #[cfg(target_os = "macos")]
        metal_frame::install(render_app);
        #[cfg(target_os = "windows")]
        queue_pacing::install(render_app);
        if overdraw::requested() {
            overdraw::install(render_app);
        }
        if categories::requested() {
            render_app.insert_resource(categories::CategoryProfiling);
        }
        render_app
            .insert_resource(profiler)
            // RenderStartup runs inside the render app after every plugin has built the graph,
            // and still reaches it after pipelined rendering moves the app to its own thread.
            .add_systems(
                RenderStartup,
                (
                    init_gpu_timestamps,
                    install_builtin_timing,
                    install_readback,
                )
                    .chain(),
            )
            .add_systems(
                Render,
                (
                    begin_gpu_frame.in_set(RenderSystems::PrepareResources),
                    request_gpu_frame_readback.in_set(crate::device_poll::FrameSubmissions),
                ),
            );
        #[cfg(feature = "tracy")]
        {
            tracy::install(render_app);
            if nodes::requested() {
                nodes::install(render_app);
            }
        }
    }
}

/// Asks for per-pass GPU spans in the next rendered frame when the stage profiler does not
/// already record them, such as when a developer overlay refreshes its slowest passes.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq, ExtractResource)]
#[extract_app(bevy::render::RenderApp)]
pub struct DetailedGpuTiming(pub bool);

/// Whether opt-in category profiling splits the opaque scene into one pass per category.
pub(crate) fn splits_opaque_pass(world: &World) -> bool {
    world.contains_resource::<categories::CategoryProfiling>()
}

/// Bevy prepares this pipeline only for views that run the pass, which include SDR image targets.
/// Check before opening a marker pair.
fn separate_tonemapping(
    view: bevy::render::renderer::ViewQuery<
        bevy::prelude::Has<bevy::core_pipeline::tonemapping::ViewTonemappingPipeline>,
    >,
) -> bool {
    view.into_inner()
}

/// An absent or disabled FXAA component should cost no pass markers.
fn fxaa_enabled(
    view: bevy::render::renderer::ViewQuery<Option<&bevy::anti_alias::fxaa::Fxaa>>,
) -> bool {
    view.into_inner().is_some_and(|settings| settings.enabled)
}

/// Adds markers to stock post-processing systems while keeping their schedule boundaries.
fn install_builtin_timing(world: &mut World) {
    if world.contains_resource::<categories::CategoryProfiling>()
        || cfg!(target_os = "macos")
            && world
                .get_resource::<RenderDevice>()
                .is_some_and(|device| device.features().contains(wgpu::Features::TIMESTAMP_QUERY))
    {
        crate::scene_target::install_graph(world);
    }
    let _ = world.try_schedule_scope(Core3d, |world, schedule| {
        use bevy::anti_alias::fxaa::fxaa;
        use bevy::core_pipeline::tonemapping::tonemapping;
        use bevy::ecs::schedule::ScheduleCleanupPolicy;
        for (set, system) in [
            (
                tonemapping.into_system_set().intern(),
                profiled(
                    tonemapping,
                    Some(RuntimeStage::GpuTonemapping),
                    "Tonemapping",
                )
                .run_if(separate_tonemapping),
            ),
            (
                fxaa.into_system_set().intern(),
                profiled(fxaa, Some(RuntimeStage::GpuFxaa), "Fxaa")
                    .run_if(fxaa_enabled)
                    .after(tonemapping),
            ),
        ] {
            if schedule
                .remove_systems_in_set(set, world, ScheduleCleanupPolicy::RemoveSystemsOnly)
                .is_ok_and(|count| count != 0)
            {
                schedule.add_systems(system.in_set(Core3dSystems::PostProcess));
            }
        }
    });
}

/// Brackets the non-Metal root graph, including uploads before the first camera.
fn install_readback(world: &mut World) {
    let _ = world.try_schedule_scope(bevy::render::renderer::RenderGraph, |_, schedule| {
        #[cfg(target_os = "macos")]
        schedule.add_systems(
            encode_readback
                .after(bevy::core_pipeline::schedule::camera_driver)
                .in_set(bevy::render::renderer::RenderGraphSystems::Render),
        );
        #[cfg(not(target_os = "macos"))]
        {
            use bevy::render::renderer::RenderGraphSystems;
            schedule.add_systems((
                begin_coarse_graph
                    .after(RenderGraphSystems::Begin)
                    .before(RenderGraphSystems::Render),
                encode_readback
                    .after(RenderGraphSystems::Render)
                    .before(RenderGraphSystems::Submit),
            ));
        }
    });
}

/// Opens ordinary frame timing before any upload or camera command buffer is recorded.
#[cfg(not(target_os = "macos"))]
fn begin_coarse_graph(world: &World, mut context: RenderContext) {
    let Some(timestamps) = world.get_resource::<GpuTimestamps>() else {
        return;
    };
    if timestamps.pass_detail {
        return;
    }
    if let Some((span, false)) = timestamps.open_graph_span(RuntimeStage::GpuFrame) {
        mark(
            context.command_encoder(),
            span.queries,
            span.begin,
            span.in_encoder,
        );
        timestamps
            .frame
            .graph_coverage
            .store(true, Ordering::Release);
    }
}

/// Copies completed pass and draw queries into this frame's nonblocking readback slot.
fn encode_readback(world: &World, mut context: RenderContext) {
    let Some(timestamps) = world.get_resource::<GpuTimestamps>() else {
        return;
    };
    let frame = &timestamps.frame;
    let current = frame.slot.load(Ordering::Acquire) != NO_SLOT
        && (frame.passes.load(Ordering::Relaxed) != 0 || frame.draws.load(Ordering::Relaxed) != 0);
    let completed = cfg!(target_os = "macos")
        && timestamps
            .slots
            .iter()
            .any(|slot| slot.state.load(Ordering::Acquire) == WRITTEN);
    if current || completed {
        timestamps.encode_readback(context.command_encoder());
    }
}

/// Times `record` as one node-level span of `stage`, for nodes that record several passes.
pub(crate) fn timed<'w, R>(
    world: &World,
    context: &mut RenderContext<'w, '_>,
    stage: RuntimeStage,
    record: impl FnOnce(&mut RenderContext<'w, '_>) -> R,
) -> R {
    let span = world
        .get_resource::<GpuTimestamps>()
        .and_then(|timestamps| timestamps.open_graph_span(stage));
    if let Some((span, _)) = &span {
        mark(
            context.command_encoder(),
            span.queries,
            span.begin,
            span.in_encoder,
        );
    }
    let result = record(context);
    if let Some((span, true)) = &span {
        mark(
            context.command_encoder(),
            span.queries,
            span.begin + 1,
            span.in_encoder,
        );
    }
    result
}

/// Writes one timestamp between passes: directly into the encoder when `in_encoder` (see
/// [`encoder_timestamps`]), otherwise with an empty compute pass, which every timestamp-capable
/// device accepts but which costs a pass's barriers and backend calls.
fn mark(
    encoder: &mut wgpu::CommandEncoder,
    queries: &wgpu::QuerySet,
    index: u32,
    in_encoder: bool,
) {
    if in_encoder {
        encoder.write_timestamp(queries, index);
        return;
    }
    #[cfg(test)]
    tests::MARKER_PASSES.with(|passes| passes.set(passes.get() + 1));
    encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
        label: Some("gpu timestamp"),
        timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
            query_set: queries,
            beginning_of_pass_write_index: None,
            end_of_pass_write_index: Some(index),
        }),
    });
}

/// Times draw command `C` as stage `STAGE` (a [`RuntimeStage`] index) inside its pass.
pub(crate) struct GpuDrawSpan<const STAGE: usize, C>(PhantomData<fn() -> C>);

impl<P: PhaseItem, const STAGE: usize, C: RenderCommand<P>> RenderCommand<P>
    for GpuDrawSpan<STAGE, C>
{
    type Param = (Option<SRes<GpuTimestamps>>, C::Param);
    type ViewQuery = C::ViewQuery;
    type ItemQuery = C::ItemQuery;

    fn render<'w>(
        item: &P,
        view: bevy::ecs::query::ROQueryItem<'w, '_, Self::ViewQuery>,
        entity: Option<bevy::ecs::query::ROQueryItem<'w, '_, Self::ItemQuery>>,
        (timestamps, param): SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        time_draw(
            timestamps.map(|timestamps| timestamps.into_inner()),
            RuntimeStage::ALL[STAGE],
            pass,
            |pass| C::render(item, view, entity, param, pass),
        )
    }
}

/// Brackets `draw` with an in-pass span for `stage` when draw spans are recording this frame.
pub(crate) fn time_draw<'w, R>(
    timestamps: Option<&GpuTimestamps>,
    stage: RuntimeStage,
    pass: &mut TrackedRenderPass<'w>,
    draw: impl FnOnce(&mut TrackedRenderPass<'w>) -> R,
) -> R {
    let span = timestamps.and_then(|timestamps| timestamps.open_draw(stage));
    if let Some(span) = &span {
        pass.wgpu_pass().write_timestamp(span.queries, span.begin);
    }
    let result = draw(pass);
    if let Some(span) = &span {
        pass.wgpu_pass()
            .write_timestamp(span.queries, span.begin + 1);
    }
    result
}

/// Whether between-pass marks may be written straight into the encoder. Metal keeps marker
/// passes: its whole-frame timing comes from command buffers, and encoder timestamps between
/// passes are unreliable on Apple GPUs.
fn encoder_timestamps(features: wgpu::Features) -> bool {
    !cfg!(target_os = "macos") && features.contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS)
}

/// A begin/end query pair; the end index is `begin + 1`.
struct Span<'a> {
    queries: &'a wgpu::QuerySet,
    begin: u32,
    /// [`GpuTimestamps::encoder_marks`].
    in_encoder: bool,
}

/// Lock-free span allocation for the frame being recorded, shared by graph threads.
struct FrameSpans {
    slot: AtomicU32,
    passes: AtomicU32,
    draws: AtomicU32,
    stages: [AtomicU8; SLOT_SPANS as usize],
    /// Whether the frame's first timed node has run.
    started: AtomicBool,
    /// Begin query of a whole-frame span that [`GpuTimestamps::encode_readback`] still has to close.
    open_frame: AtomicU32,
    /// The opening marker precedes the root graph's upload prefix, not only its cameras.
    graph_coverage: AtomicBool,
    /// Pass and draw span counts retained for readback, packed high and low, or `NOT_RECORDED`.
    recorded: AtomicU64,
}

struct ReadbackSlot {
    buffer: wgpu::Buffer,
    state: Arc<AtomicU8>,
    passes: u32,
    draws: u32,
    stages: [RuntimeStage; SLOT_SPANS as usize],
    /// [`GpuTimestamps::frames`] when the slot was claimed, to pair consecutive frames.
    frame: u64,
    /// Render schedule that recorded these queries, retained across asynchronous mapping.
    frame_id: u64,
    /// Input pacing's number for the frame, when it paces this renderer.
    #[cfg(any(target_os = "windows", test))]
    paced_frame: Option<u64>,
    graph_coverage: bool,
}

#[derive(Resource)]
pub(crate) struct GpuTimestamps {
    queries: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    slots: [ReadbackSlot; SLOTS],
    ring: ReadbackRing,
    period_ns: f32,
    draw_spans: bool,
    ui_categories: bool,
    /// Whether this frame times every timed node rather than only the whole frame.
    pass_detail: bool,
    /// Marks between passes use encoder timestamps instead of marker passes.
    encoder_marks: bool,
    frame: FrameSpans,
    health: Option<health::QueryHealth>,
    /// Frames begun so far.
    frames: u64,
    /// The last decoded frame's number and final timestamp, for [`RuntimeStage::GpuIdle`].
    previous_end: Option<(u64, u64)>,
    /// The newest decoded frame that input pacing has not consumed.
    #[cfg(any(target_os = "windows", test))]
    settled: Option<queue_pacing::SettledFrame>,
}

impl GpuTimestamps {
    /// `None` when the device lacks `TIMESTAMP_QUERY`.
    fn new(device: &RenderDevice, queue: &RenderQueue, profiling: bool) -> Option<Self> {
        let features = device.features();
        if !features.contains(wgpu::Features::TIMESTAMP_QUERY) {
            return None;
        }
        #[cfg(feature = "tracy")]
        tracy::initialize();
        let device = device.wgpu_device();
        let buffer = |label, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: SLOT_BYTES,
                usage,
                mapped_at_creation: false,
            })
        };
        Some(Self {
            queries: device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("gpu timestamps"),
                ty: wgpu::QueryType::Timestamp,
                count: SLOTS as u32 * SLOT_SPANS * 2,
            }),
            resolve: buffer(
                "gpu timestamp resolve",
                wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            ),
            slots: std::array::from_fn(|_| ReadbackSlot {
                buffer: buffer(
                    "gpu timestamp readback",
                    wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                ),
                state: Arc::new(AtomicU8::new(PENDING)),
                passes: 0,
                draws: 0,
                stages: [RuntimeStage::GpuFrame; SLOT_SPANS as usize],
                frame: 0,
                frame_id: 0,
                #[cfg(any(target_os = "windows", test))]
                paced_frame: None,
                graph_coverage: false,
            }),
            ring: ReadbackRing::default(),
            period_ns: queue.get_timestamp_period(),
            draw_spans: profiling
                && features.contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES),
            ui_categories: ui_profiling_requested(),
            pass_detail: profiling,
            encoder_marks: encoder_timestamps(features),
            frame: FrameSpans {
                slot: AtomicU32::new(NO_SLOT),
                passes: AtomicU32::new(0),
                draws: AtomicU32::new(0),
                stages: std::array::from_fn(|_| AtomicU8::new(0)),
                started: AtomicBool::new(false),
                open_frame: AtomicU32::new(NO_SPAN),
                graph_coverage: AtomicBool::new(false),
                recorded: AtomicU64::new(NOT_RECORDED),
            },
            health: health::QueryHealth::requested("pass_queries"),
            frames: 0,
            previous_end: None,
            #[cfg(any(target_os = "windows", test))]
            settled: None,
        })
    }

    fn open_pass(&self, stage: RuntimeStage) -> Option<Span<'_>> {
        self.open(stage, &self.frame.passes, 0, PASS_SPANS)
    }

    /// A timed node's span and whether the node closes it. With pass detail every node owns a
    /// span; otherwise the first node opens the whole-frame span and later nodes record nothing.
    fn open_graph_span(&self, stage: RuntimeStage) -> Option<(Span<'_>, bool)> {
        if !self.graph_span_enabled(stage) {
            return None;
        }
        if self.pass_detail {
            return self.open_pass(stage).map(|span| (span, true));
        }
        // The root bracket normally owns this span already. Only contenders for the first
        // marker need to modify the shared cache line.
        if self.frame.started.load(Ordering::Acquire)
            || self.frame.started.swap(true, Ordering::AcqRel)
        {
            return None;
        }
        let span = self.open_pass(RuntimeStage::GpuFrame)?;
        self.frame.open_frame.store(span.begin, Ordering::Release);
        Some((span, false))
    }

    fn open_draw(&self, stage: RuntimeStage) -> Option<Span<'_>> {
        self.draw_spans
            .then(|| self.open(stage, &self.frame.draws, PASS_SPANS, DRAW_SPANS))
            .flatten()
    }

    fn open(
        &self,
        stage: RuntimeStage,
        counter: &AtomicU32,
        offset: u32,
        capacity: u32,
    ) -> Option<Span<'_>> {
        let slot = self.frame.slot.load(Ordering::Acquire);
        if slot == NO_SLOT {
            return None;
        }
        let index = counter.fetch_add(1, Ordering::Relaxed);
        if index >= capacity {
            return None;
        }
        let span = offset + index;
        self.frame.stages[span as usize].store(stage as u8, Ordering::Relaxed);
        Some(Span {
            queries: &self.queries,
            begin: (slot * SLOT_SPANS + span) * 2,
            in_encoder: self.encoder_marks,
        })
    }

    /// Hands mapped frames to `sink` oldest first, then claims a slot for this frame.
    fn begin(&mut self, frame_id: u64, mut sink: impl FnMut(u64, &GpuFrameTimes, bool)) {
        #[cfg(feature = "tracy")]
        let _zone = bevy::log::info_span!("gpu.timestamps.readback").entered();
        while let Some(index) = self.ring.oldest_in_flight() {
            let slot = &self.slots[index];
            match slot.state.load(Ordering::Acquire) {
                PENDING | WRITTEN | RESOLVED => break,
                // A lost device destroys mapped buffers; that readback counts as failed.
                MAPPED
                    if let Ok(bytes) = slot
                        .buffer
                        .slice(..readback_bytes(slot.passes, slot.draws))
                        .get_mapped_range() =>
                {
                    if let Some(health) = &mut self.health {
                        health.readback();
                    }
                    let tick = |query: u32| {
                        let start = query as usize * TIMESTAMP_BYTES as usize;
                        u64::from_le_bytes(
                            bytes[start..start + TIMESTAMP_BYTES as usize]
                                .try_into()
                                .expect("timestamp is eight bytes"),
                        )
                    };
                    let passes = (0..slot.passes).map(|span| span * 2);
                    let draws = (0..slot.draws).map(|span| (PASS_SPANS + span) * 2);
                    let mut bounds: Option<(u64, u64)> = None;
                    let mut frame = decode_spans(
                        passes.chain(draws).map(|query| {
                            let stage = slot.stages[query as usize / 2];
                            let (begin, end) = (tick(query), tick(query + 1));
                            if let Some(health) = &mut self.health {
                                health.sample(stage, begin, end);
                            }
                            if span_validity(begin, end) == SpanValidity::Valid {
                                bounds = Some(bounds.map_or((begin, end), |(first, last)| {
                                    (first.min(begin), last.max(end))
                                }));
                            }
                            (stage, begin, end)
                        }),
                        self.period_ns,
                        !cfg!(target_os = "macos"),
                    );
                    drop(bytes);
                    slot.buffer.unmap();
                    if let (Some((first, _)), Some((previous, end))) = (bounds, self.previous_end)
                        && previous + 1 == slot.frame
                        && first >= end
                    {
                        frame = frame.with_idle(ticks_to_duration(first - end, self.period_ns));
                    }
                    self.previous_end = bounds.map(|(_, last)| (slot.frame, last));
                    #[cfg(any(target_os = "windows", test))]
                    if let (Some(frame), Some((begin, end))) = (slot.paced_frame, bounds) {
                        self.settled = Some(queue_pacing::SettledFrame { frame, begin, end });
                    }
                    #[cfg(feature = "tracy")]
                    tracy::record(&frame);
                    let whole_frame = slot.graph_coverage
                        && slot.passes == 1
                        && slot.draws == 0
                        && slot.stages[0] == RuntimeStage::GpuFrame;
                    sink(slot.frame_id, &frame, whole_frame);
                }
                _ => {
                    if let Some(health) = &mut self.health {
                        health.map_failure();
                    }
                    sink(slot.frame_id, &GpuFrameTimes::default(), false);
                }
            }
            slot.state.store(PENDING, Ordering::Relaxed);
            self.ring.release(index);
        }
        let slot = self.ring.acquire().map_or(NO_SLOT, |slot| slot as u32);
        if let Some(claimed) = self.slots.get_mut(slot as usize) {
            claimed.frame = self.frames;
            claimed.frame_id = frame_id;
            #[cfg(any(target_os = "windows", test))]
            {
                claimed.paced_frame = None;
            }
        }
        self.frames += 1;
        if let Some(health) = &mut self.health {
            health.frame(slot == NO_SLOT);
        }
        self.frame.passes.store(0, Ordering::Relaxed);
        self.frame.draws.store(0, Ordering::Relaxed);
        self.frame.started.store(false, Ordering::Relaxed);
        self.frame.open_frame.store(NO_SPAN, Ordering::Relaxed);
        self.frame.graph_coverage.store(false, Ordering::Relaxed);
        self.frame.recorded.store(NOT_RECORDED, Ordering::Relaxed);
        self.frame.slot.store(slot, Ordering::Release);
    }

    /// Records this frame's query ranges and copies readable spans without an extra submission.
    /// Metal counter resolves can overtake fragment samples, so only completed frames are copied.
    fn encode_readback(&self, encoder: &mut wgpu::CommandEncoder) {
        #[cfg(feature = "tracy")]
        let _zone = bevy::log::info_span!("gpu.timestamps.resolve").entered();
        if cfg!(target_os = "macos") {
            for (index, target) in self.slots.iter().enumerate() {
                if target.state.load(Ordering::Acquire) == WRITTEN {
                    self.resolve_slot(encoder, index, target.passes, target.draws);
                    target.state.store(RESOLVED, Ordering::Release);
                }
            }
        }
        let slot = self.frame.slot.load(Ordering::Acquire);
        if slot == NO_SLOT {
            return;
        }
        let passes = self.frame.passes.load(Ordering::Relaxed).min(PASS_SPANS);
        let draws = self.frame.draws.load(Ordering::Relaxed);
        let draws = if draws > DRAW_SPANS { 0 } else { draws };
        if passes == 0 && draws == 0 {
            return;
        }
        let open_frame = self.frame.open_frame.swap(NO_SPAN, Ordering::AcqRel);
        if open_frame != NO_SPAN {
            mark(encoder, &self.queries, open_frame + 1, self.encoder_marks);
        }
        if !cfg!(target_os = "macos") {
            self.resolve_slot(encoder, slot as usize, passes, draws);
        }
        self.frame.recorded.store(
            u64::from(passes) << 32 | u64::from(draws),
            Ordering::Release,
        );
    }

    /// Copies one slot's retained query ranges into its own readback buffer.
    fn resolve_slot(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        slot: usize,
        passes: u32,
        draws: u32,
    ) {
        let base = slot as u32 * SLOT_SPANS * 2;
        if passes > 0 {
            encoder.resolve_query_set(&self.queries, base..base + passes * 2, &self.resolve, 0);
        }
        if draws > 0 {
            let first = base + PASS_SPANS * 2;
            encoder.resolve_query_set(
                &self.queries,
                first..first + draws * 2,
                &self.resolve,
                u64::from(PASS_SPANS) * 2 * TIMESTAMP_BYTES,
            );
        }
        let target = &self.slots[slot];
        encoder.copy_buffer_to_buffer(
            &self.resolve,
            0,
            &target.buffer,
            0,
            readback_bytes(passes, draws),
        );
    }

    /// Maps submitted copies and retains Metal query slots until their writing submission completes.
    /// A frame that recorded no queries gives its slot back; rendering never waits on the GPU.
    fn request_readback(&mut self, completion: &crate::device_poll::FrameWork) {
        if cfg!(target_os = "macos") {
            for target in &self.slots {
                if target.state.load(Ordering::Acquire) == RESOLVED {
                    map_readback(target, completion);
                }
            }
        }
        let slot = self.frame.slot.swap(NO_SLOT, Ordering::AcqRel);
        if slot == NO_SLOT {
            return;
        }
        let index = slot as usize;
        let recorded = self.frame.recorded.swap(NOT_RECORDED, Ordering::AcqRel);
        if recorded == NOT_RECORDED {
            self.ring.release(index);
            return;
        }
        let (passes, draws) = ((recorded >> 32) as u32, recorded as u32);
        let target = &mut self.slots[index];
        target.passes = passes;
        target.draws = draws;
        target.graph_coverage = self.frame.graph_coverage.load(Ordering::Acquire);
        for span in (0..passes).chain(PASS_SPANS..PASS_SPANS + draws) {
            let stage = self.frame.stages[span as usize].load(Ordering::Relaxed);
            target.stages[span as usize] = RuntimeStage::ALL[stage as usize];
        }
        if cfg!(target_os = "macos") {
            target.state.store(PENDING, Ordering::Relaxed);
            let state = target.state.clone();
            completion.on_frame_complete(move || {
                state.store(WRITTEN, Ordering::Release);
            });
        } else {
            map_readback(target, completion);
        }
        self.ring.submit(index);
    }
}

/// Maps a submitted copy and publishes completion only after its bytes are readable.
fn map_readback(target: &ReadbackSlot, completion: &crate::device_poll::FrameWork) {
    #[cfg(feature = "tracy")]
    let _zone = bevy::log::info_span!("gpu.timestamps.map_request").entered();
    target.state.store(PENDING, Ordering::Relaxed);
    let state = target.state.clone();
    let buffer = target.buffer.clone();
    let bytes = readback_bytes(target.passes, target.draws);
    completion.after_submit(move || {
        buffer
            .slice(..bytes)
            .map_async(wgpu::MapMode::Read, move |result| {
                state.store(
                    if result.is_ok() { MAPPED } else { FAILED },
                    Ordering::Release,
                );
            });
    });
}

fn init_gpu_timestamps(
    mut commands: Commands,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    profiler: Res<RuntimeStageProfiler>,
    categories: Option<Res<categories::CategoryProfiling>>,
) {
    match GpuTimestamps::new(&device, &queue, profiler.enabled()) {
        Some(mut timestamps) => {
            // Category passes already split the opaque phase; in-pass spans would double count.
            timestamps.draw_spans &= categories.is_none();
            commands.insert_resource(timestamps);
        }
        None => info!("GPU pass timestamps unsupported by this adapter"),
    }
}

fn begin_gpu_frame(
    timestamps: Option<ResMut<GpuTimestamps>>,
    profiler: Res<RuntimeStageProfiler>,
    detail: Option<Res<DetailedGpuTiming>>,
    categories: Option<Res<categories::CategoryProfiling>>,
    #[cfg(any(target_os = "windows", test))] mut adaptive: Option<
        ResMut<crate::present_mode::frame_latency::adaptive::AdaptiveFrameLatency>,
    >,
    #[cfg(any(target_os = "windows", test))] policy: Option<
        Res<crate::present_mode::PresentModePolicy>,
    >,
) {
    let Some(mut timestamps) = timestamps else {
        return;
    };
    timestamps.pass_detail = profiler.enabled()
        || timestamps.ui_categories
        || categories.is_some()
        || detail.is_some_and(|detail| detail.0);
    // Reads slots mapped by the previous frame's device poll.
    #[cfg(any(target_os = "windows", test))]
    let frame_id = adaptive
        .as_ref()
        .map_or_else(|| profiler.frame_id(), |adaptive| adaptive.frame());
    #[cfg(not(any(target_os = "windows", test)))]
    let frame_id = profiler.frame_id();
    timestamps.begin(frame_id, |id, frame, whole_frame| {
        profiler.record_gpu_frame(frame);
        #[cfg(any(target_os = "windows", test))]
        if let (Some(adaptive), Some(policy)) = (adaptive.as_mut(), policy.as_ref()) {
            adaptive.record_gpu(
                id,
                whole_frame
                    .then(|| frame.get(RuntimeStage::GpuFrame))
                    .flatten(),
                std::time::Instant::now(),
                policy,
            );
        }
        #[cfg(not(any(target_os = "windows", test)))]
        let _ = (id, whole_frame);
    });
}

fn request_gpu_frame_readback(
    timestamps: Option<ResMut<GpuTimestamps>>,
    completion: crate::device_poll::FrameCompletion,
) {
    if let Some(mut timestamps) = timestamps
        // Metal can also have older resolved slots waiting to be mapped.
        && (cfg!(target_os = "macos") || timestamps.frame.slot.load(Ordering::Acquire) != NO_SLOT)
    {
        timestamps.request_readback(&completion.work());
    }
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
/// Detail captures and already claimed queries require tracked graph recording.
pub(crate) fn requires_graph(world: &World) -> bool {
    #[cfg(feature = "tracy")]
    if nodes::requested() {
        return true;
    }
    world.get_resource::<GpuTimestamps>().is_some_and(|t| {
        t.pass_detail
            || t.draw_spans
            || t.frame.passes.load(Ordering::Acquire) != 0
            || t.frame.draws.load(Ordering::Acquire) != 0
    })
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
/// Release the empty reservation before the independently scheduled coarse bracket opens.
pub(crate) fn raw_submitted(world: &mut World) {
    if let Some(mut t) = world.get_resource_mut::<GpuTimestamps>() {
        let slot = t.frame.slot.swap(NO_SLOT, Ordering::AcqRel);
        if slot != NO_SLOT {
            t.ring.release(slot as usize);
        }
    }
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
#[test]
fn raw_frames_return_coarse_slots_before_the_graph_bracket() {
    use bevy::ecs::system::RunSystemOnce;
    let (device, queue) = tests::noop_device(wgpu::Features::TIMESTAMP_QUERY);
    let mut world = World::new();
    world.insert_resource(device.clone());
    world.init_resource::<bevy::render::renderer::PendingCommandBuffers>();
    world.insert_resource(GpuTimestamps::new(&device, &queue, false).unwrap());
    for id in 0..2 * SLOTS {
        let mut t = world.resource_mut::<GpuTimestamps>();
        t.begin(id as u64, |_, _, _| unreachable!());
        assert_ne!(t.frame.slot.load(Ordering::Acquire), NO_SLOT);
        #[cfg(not(feature = "tracy"))]
        assert!(!requires_graph(&world));
        raw_submitted(&mut world);
        world.run_system_once(begin_coarse_graph).unwrap();
        assert!(tests::run_readback(&mut world, &device).is_empty());
        let timestamps = world.resource::<GpuTimestamps>();
        assert!(timestamps.ring.oldest_in_flight().is_none());
    }
    world.resource_mut::<GpuTimestamps>().pass_detail = true;
    assert!(requires_graph(&world));
    world.resource_mut::<GpuTimestamps>().pass_detail = false;
    world.resource_mut::<GpuTimestamps>().draw_spans = true;
    assert!(requires_graph(&world));
}
