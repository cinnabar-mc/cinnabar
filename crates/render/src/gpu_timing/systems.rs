//! GPU markers bracket the command buffers of one render system in submission order.

use super::{GpuTimestamps, NO_SPAN, mark};
use bevy::prelude::IntoScheduleConfigs;
use bevy::{
    ecs::{
        schedule::ScheduleConfigs,
        system::{CombinatorSystem, Combine, IntoSystem, RunSystemError, ScheduleSystem, System},
    },
    prelude::World,
    render::renderer::RenderContext,
};
use render_scene::RuntimeStage;
use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};

/// Brackets a render system while preserving its conditions, access and function sets.
pub(crate) fn profiled<S, M>(
    system: S,
    stage: Option<RuntimeStage>,
    name: &'static str,
) -> ScheduleConfigs<ScheduleSystem>
where
    S: IntoSystem<(), (), M>,
{
    // Without node plots, an unlabelled system never needs a timing context. Metal uses
    // timestamps on owned passes instead of graph markers, even with detailed timing.
    #[cfg(not(feature = "tracy"))]
    if stage.is_none() {
        return system.into_configs();
    }
    profiled_dynamic(system, move |_| stage, name)
}

/// Choose the stage after view planning so direct presentation can identify the work it records.
pub(crate) fn profiled_dynamic<S, M>(
    system: S,
    stage: impl Fn(&World) -> Option<RuntimeStage> + Send + Sync + 'static,
    name: &'static str,
) -> ScheduleConfigs<ScheduleSystem>
where
    S: IntoSystem<(), (), M>,
{
    #[cfg(not(feature = "tracy"))]
    if cfg!(target_os = "macos") {
        return system.into_configs();
    }
    let marker = Arc::new(AtomicU32::new(NO_SPAN));
    let begin_marker = marker.clone();
    #[cfg(feature = "tracy")]
    let node_marker = Arc::new(AtomicU32::new(NO_SPAN));
    #[cfg(feature = "tracy")]
    let begin_node_marker = node_marker.clone();
    #[cfg(not(feature = "tracy"))]
    let _ = name;
    let begin = move |world: &World, mut context: RenderContext| {
        let mut closing = NO_SPAN;
        if let Some(timestamps) = world.get_resource::<GpuTimestamps>()
            && let Some(stage) = stage(world)
            && let Some((span, close)) = timestamps.open_graph_span(stage)
        {
            mark(
                context.command_encoder(),
                span.queries,
                span.begin,
                span.in_encoder,
            );
            if close {
                closing = span.begin;
            }
        }
        // Each invocation runs begin, draw and end sequentially. Begin replaces the previous
        // value even when the timing ring is full or detail was switched off.
        begin_marker.store(closing, Ordering::Relaxed);
        #[cfg(feature = "tracy")]
        {
            let node = if let Some(span) = super::nodes::open_node(world, name) {
                span.begin(context.command_encoder());
                span.begin
            } else {
                NO_SPAN
            };
            begin_node_marker.store(node, Ordering::Relaxed);
        }
    };
    let end = move |world: &World, mut context: RenderContext| {
        let begin = marker.load(Ordering::Relaxed);
        if begin != NO_SPAN
            && let Some(timestamps) = world.get_resource::<GpuTimestamps>()
        {
            mark(
                context.command_encoder(),
                &timestamps.queries,
                begin + 1,
                timestamps.encoder_marks,
            );
        }
        #[cfg(feature = "tracy")]
        super::nodes::close_node(world, &mut context, node_marker.load(Ordering::Relaxed));
    };
    let system = IntoSystem::into_system(system);
    let name = system.name();
    let finish =
        CombinatorSystem::<AlwaysFinish, _, _>::new(system, IntoSystem::into_system(end), name);
    IntoSystem::into_system(begin).pipe(finish).into_configs()
}

/// Closes a claimed span even when a view query skips its draw system.
struct AlwaysFinish;

impl<A: System<In = (), Out = ()>, B: System<In = (), Out = ()>> Combine<A, B> for AlwaysFinish {
    type In = ();
    type Out = ();

    fn combine<T>(
        _: (),
        data: &mut T,
        run: impl FnOnce((), &mut T) -> Result<(), RunSystemError>,
        finish: impl FnOnce((), &mut T) -> Result<(), RunSystemError>,
    ) -> Result<(), RunSystemError> {
        let result = run((), data);
        finish((), data)?;
        result
    }
}
