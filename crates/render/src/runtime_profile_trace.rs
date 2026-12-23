use bevy::{
    prelude::{Res, Resource},
    render::renderer::{FrameTailOnRenderThread, RenderFrameTail},
};
use render_scene::{RuntimeStage, RuntimeStageProfiler};
use std::sync::{Arc, Mutex, PoisonError};
use web_time::Instant;

/// Brackets surface acquisition to distinguish drawable waits from game work.
pub(crate) fn install_surface_trace(app: &mut bevy::app::SubApp) {
    use bevy::prelude::*;
    use bevy::render::{Render, RenderSystems, renderer::render_system};
    const SUBMISSION: usize = RuntimeStage::RenderSubmission as usize;
    const SURFACE: usize = RuntimeStage::SurfacePreparation as usize;
    const FRAME: usize = RuntimeStage::RenderFrame as usize;
    crate::swap_chain::time_acquisition(
        app,
        render_scene::begin_stage_span::<SURFACE>,
        render_scene::end_stage_span::<SURFACE>,
    );
    app.add_systems(bevy::render::ExtractSchedule, extract_frame_identity)
        .init_resource::<render_scene::RuntimeStageSpans>()
        .init_resource::<FrameTailStart>()
        // Spans all render-world work; the acquisition wait is subtracted at the end.
        .add_systems(
            Render,
            (
                render_scene::begin_stage_span::<FRAME>.before(RenderSystems::ExtractCommands),
                render_scene::runtime_profile::end_render_frame_span.in_set(RenderSystems::Cleanup),
            ),
        )
        // Queued before and after everything the frame defers, so they bracket the whole tail.
        .add_systems(
            Render,
            (
                open_frame_tail
                    .before(RenderSystems::ExtractCommands)
                    .before(RenderSystems::Render),
                close_frame_tail
                    .in_set(RenderSystems::Cleanup)
                    .after(RenderSystems::Render)
                    .after(open_frame_tail),
            ),
        )
        .add_systems(
            Render,
            (
                render_scene::begin_stage_span::<SUBMISSION>.before(render_system),
                render_scene::end_stage_span::<SUBMISSION>.after(render_system),
            )
                .in_set(RenderSystems::Render),
        );
}

/// When the frame tail now running began.
#[derive(Resource, Default)]
struct FrameTailStart(Arc<Mutex<Option<Instant>>>);

/// Starts timing the frame tail. Without a render thread its work runs inside the render frame,
/// which already times it.
fn open_frame_tail(
    tail: Option<Res<RenderFrameTail>>,
    on_render_thread: Option<Res<FrameTailOnRenderThread>>,
    start: Res<FrameTailStart>,
) {
    if let Some(tail) = tail.filter(|_| on_render_thread.is_some()) {
        let start = Arc::clone(&start.0);
        tail.defer(move || {
            *start.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
        });
    }
}

/// Records the tail under this frame's identity once its submission, `Present` and poll are done.
fn close_frame_tail(
    tail: Option<Res<RenderFrameTail>>,
    on_render_thread: Option<Res<FrameTailOnRenderThread>>,
    start: Res<FrameTailStart>,
    profiler: Option<Res<RuntimeStageProfiler>>,
) {
    let (Some(tail), Some(profiler)) = (tail.filter(|_| on_render_thread.is_some()), profiler)
    else {
        return;
    };
    let (start, profiler) = (Arc::clone(&start.0), profiler.clone());
    tail.defer(move || {
        let started = start.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(started) = started {
            profiler.record(RuntimeStage::RenderTail, started, started.elapsed());
        }
    });
}

/// Carries the input identity into the render world before its queued commands run.
fn extract_frame_identity(
    mut commands: bevy::prelude::Commands,
    profiler: bevy::render::Extract<bevy::prelude::Res<render_scene::RuntimeStageProfiler>>,
) {
    commands.insert_resource(profiler.for_frame());
}

#[cfg(test)]
mod tests {
    use render_scene::{RuntimeStage, RuntimeStageProfiler, RuntimeStageSpans};
    use std::time::Duration;

    /// The render-frame span is open from asset preparation through rendering, closed by Cleanup.
    #[test]
    fn render_frame_span_covers_asset_preparation_through_cleanup() {
        use bevy::prelude::*;
        use bevy::render::{Render, RenderSystems};
        const FRAME: usize = RuntimeStage::RenderFrame as usize;
        #[derive(Resource, Default)]
        struct Open(Vec<bool>);
        /// Records whether the frame span covers the current render stage.
        fn probe(spans: Res<RuntimeStageSpans>, mut open: ResMut<Open>) {
            open.0.push(spans.is_open(RuntimeStage::RenderFrame));
        }
        let profiler = RuntimeStageProfiler::new(true);
        let mut app = App::new();
        app.add_schedule(Render::base_schedule())
            .insert_resource(profiler.clone())
            .init_resource::<Open>();
        crate::runtime_profile_trace::install_surface_trace(app.main_mut());
        app.add_systems(
            Render,
            (
                probe.in_set(RenderSystems::PrepareAssets),
                probe.in_set(RenderSystems::Render),
                probe.in_set(RenderSystems::PostCleanup),
            )
                .chain(),
        );
        app.world_mut().run_schedule(Render);
        assert_eq!(app.world().resource::<Open>().0, [true, true, false]);
        let snapshot = profiler.take_snapshot_if_due(Duration::ZERO).unwrap();
        assert_eq!(snapshot.samples[FRAME].count, 1);
    }

    /// A frame records one acquisition sample, closed before rendering whether it waits early or late.
    #[test]
    fn the_surface_span_covers_only_the_system_that_acquires() {
        use crate::swap_chain::{AcquisitionTimers, tests::surface};
        use bevy::prelude::*;
        use bevy::render::{
            Render, RenderSystems,
            view::window::{acquire_deferred_swap_chains, prepare_windows},
        };
        const SURFACE: usize = RuntimeStage::SurfacePreparation as usize;
        #[derive(Resource, Default)]
        struct Open(Vec<bool>);
        /// Records whether the surface span is open here.
        fn probe(spans: Res<RuntimeStageSpans>, mut open: ResMut<Open>) {
            open.0.push(spans.is_open(RuntimeStage::SurfacePreparation));
        }
        for late in [true, false] {
            let profiler = RuntimeStageProfiler::new(true);
            let mut app = surface::render_app(|| {});
            if !late {
                surface::capture_window(app.world_mut());
            }
            app.insert_resource(profiler.clone())
                .init_resource::<Open>();
            super::install_surface_trace(&mut app);
            app.add_systems(
                Render,
                (
                    probe
                        .after(AcquisitionTimers::EarlyStart)
                        .before(prepare_windows),
                    probe
                        .after(AcquisitionTimers::LateStart)
                        .before(acquire_deferred_swap_chains),
                    probe.in_set(RenderSystems::Render),
                )
                    .chain(),
            );
            app.world_mut().run_schedule(Render);
            assert_eq!(app.world().resource::<Open>().0, [!late, late, false]);
            let snapshot = profiler.take_snapshot_if_due(Duration::ZERO).unwrap();
            assert_eq!(snapshot.samples[SURFACE].count, 1);
        }
    }

    /// The tail runs after the render frame closed, so its work needs a span of its own.
    #[test]
    fn the_render_tail_span_covers_deferred_work_after_the_frame() {
        use super::FrameTailStart;
        use bevy::prelude::*;
        use bevy::render::{
            Render, RenderSystems,
            renderer::{FrameTailOnRenderThread, RenderFrameTail},
        };
        use std::sync::{Arc, Mutex};
        #[derive(Resource, Default)]
        struct Timed(Arc<Mutex<Vec<bool>>>);
        /// Defers work, as presentation does, that records whether the tail's span is open.
        fn defer_work(tail: Res<RenderFrameTail>, start: Res<FrameTailStart>, timed: Res<Timed>) {
            let (start, timed) = (Arc::clone(&start.0), Arc::clone(&timed.0));
            tail.defer(move || timed.lock().unwrap().push(start.lock().unwrap().is_some()));
        }
        let profiler = RuntimeStageProfiler::new(true);
        let mut app = App::new();
        app.add_schedule(Render::base_schedule())
            .insert_resource(profiler.clone())
            .init_resource::<RenderFrameTail>()
            .init_resource::<Timed>();
        super::install_surface_trace(app.main_mut());
        app.add_systems(Render, defer_work.in_set(RenderSystems::Render));
        let tail = app.world().resource::<RenderFrameTail>().clone();
        let timed = Arc::clone(&app.world().resource::<Timed>().0);
        let counts = || {
            let samples = profiler.stage_samples().unwrap();
            [RuntimeStage::RenderFrame, RuntimeStage::RenderTail]
                .map(|stage| samples[stage as usize].count)
        };

        app.world_mut().run_schedule(Render);
        tail.run();
        assert_eq!(counts(), [1, 0], "without a render thread there is no tail");

        app.world_mut().insert_resource(FrameTailOnRenderThread);
        app.world_mut().run_schedule(Render);
        assert_eq!(counts(), [2, 0], "the frame closes before its tail runs");
        tail.run();
        assert_eq!(counts(), [2, 1]);
        assert_eq!(*timed.lock().unwrap(), [false, true]);
    }
}
