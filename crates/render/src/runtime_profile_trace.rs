use bevy::{
    prelude::{Query, Res, ResMut, Resource},
    render::{
        renderer::{FrameSubmission, FrameTailOnRenderThread, RenderFrameTail},
        view::window::ExtractedWindow,
    },
};
use render_scene::{RenderSections, RuntimeStage, RuntimeStageProfiler};
use std::sync::{Arc, Mutex, PoisonError};
use web_time::Instant;

const SUBMISSION: usize = RuntimeStage::RenderSubmission as usize;
const FRAME: usize = RuntimeStage::RenderFrame as usize;

/// Brackets surface acquisition to distinguish drawable waits from game work.
pub(crate) fn install_surface_trace(app: &mut bevy::app::SubApp) {
    use bevy::prelude::*;
    use bevy::render::{Render, RenderSystems, renderer::render_system};
    const SURFACE: usize = RuntimeStage::SurfacePreparation as usize;
    crate::swap_chain::time_acquisition(
        app,
        render_scene::begin_stage_span::<SURFACE>,
        render_scene::end_stage_span::<SURFACE>,
    );
    // Gameplay can still attribute slow frames with aggregate profiling disabled.
    if app
        .world()
        .get_resource::<RuntimeStageProfiler>()
        .is_some_and(RuntimeStageProfiler::active)
    {
        app.init_resource::<render_scene::RuntimeStageSpans>();
    }
    app.add_systems(bevy::render::ExtractSchedule, extract_frame_identity)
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
    install_sections(app);
    let profiler = app.world().get_resource::<RuntimeStageProfiler>().cloned();
    // Ordinary play measures the tail too, so a player's report names what stalled in it.
    if profiler.as_ref().is_some_and(RuntimeStageProfiler::active) {
        install_tail_trace(app);
    }
    if profiler.is_some_and(|profiler| profiler.enabled()) {
        install_setup_trace(app);
    }
}

/// Where the setup section opens and closes, for work that must fall outside it.
#[derive(bevy::prelude::SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum SetupBoundary {
    Start,
    End,
}

/// Brackets setup only in profiling runs. The markers must not flush deferred commands.
fn install_setup_trace(app: &mut bevy::app::SubApp) {
    use bevy::prelude::*;
    use bevy::render::{Render, RenderStartup, RenderSystems, view::window::create_surfaces};
    use render_scene::{begin_stage_span, end_stage_span};
    const COMMANDS: usize = RuntimeStage::RenderExtractCommands as usize;
    const ASSETS: usize = RuntimeStage::RenderPrepareAssets as usize;
    const VIEWS: usize = RuntimeStage::RenderPrepareViews as usize;

    app.add_systems(
        Render,
        (
            begin_stage_span::<COMMANDS>
                .after_ignore_deferred(SetupBoundary::Start)
                .before_ignore_deferred(RenderSystems::ExtractCommands),
            end_stage_span::<COMMANDS>.after_ignore_deferred(RenderSystems::ExtractCommands),
            begin_stage_span::<ASSETS>.before_ignore_deferred(RenderSystems::PrepareAssets),
            end_stage_span::<ASSETS>.after_ignore_deferred(RenderSystems::PrepareAssets),
            begin_stage_span::<VIEWS>
                .before_ignore_deferred(RenderSystems::PrepareViews)
                .before_ignore_deferred(create_surfaces),
            end_stage_span::<VIEWS>
                .after_ignore_deferred(RenderSystems::PrepareViews)
                .before_ignore_deferred(SetupBoundary::End),
        )
            .chain_ignore_deferred(),
    )
    .add_systems(
        RenderStartup,
        time_surface_creation.run_if(bevy::ecs::schedule::common_conditions::run_once),
    );
}

/// Keep Bevy's run condition and UI-thread affinity so idle frames report no surface creation.
fn time_surface_creation(world: &mut bevy::prelude::World) {
    use bevy::ecs::schedule::{ScheduleCleanupPolicy, ScheduleError};
    use bevy::prelude::*;
    use bevy::render::{
        Render,
        view::window::{create_surfaces, need_surface_configuration, prepare_windows},
    };
    const CREATE: usize = RuntimeStage::RenderCreateSurfaces as usize;
    world.schedule_scope(Render, |world, schedule| {
        match schedule.remove_systems_in_set(
            create_surfaces,
            world,
            ScheduleCleanupPolicy::RemoveSystemsOnly,
        ) {
            Err(ScheduleError::SetNotFound) | Ok(0) => return,
            Err(error) => panic!("surface creation cannot be timed: {error}"),
            Ok(_) => {}
        }
        schedule.add_systems(
            render_scene::begin_stage_span::<CREATE>
                .pipe(create_surfaces)
                .pipe(render_scene::end_stage_span::<CREATE>)
                .after(crate::present_mode::SurfaceLatencySet)
                .run_if(need_surface_configuration)
                .before(prepare_windows),
        );
    });
}

/// Divides the render frame's unnamed time where the schedule already waits for the phase before,
/// so no boundary serializes work that could overlap. The render sets order only systems that
/// share data, so each boundary names what it must follow and precede.
fn install_sections(app: &mut bevy::app::SubApp) {
    use bevy::prelude::*;
    use bevy::render::{Render, RenderSystems};
    app.init_resource::<RenderSections>().add_systems(
        Render,
        (
            enter(Some(RuntimeStage::RenderSetup))
                .in_set(SetupBoundary::Start)
                .after(render_scene::begin_stage_span::<FRAME>)
                .before(RenderSystems::ExtractCommands),
            enter(Some(RuntimeStage::RenderPrepare))
                .in_set(SetupBoundary::End)
                .after(RenderSystems::PrepareViews)
                .before(RenderSystems::Queue),
            enter(Some(RuntimeStage::RenderFinish))
                .after(RenderSystems::Prepare)
                .after(crate::upload_staging::UploadGrowth)
                .before(crate::swap_chain::AcquisitionTimers::LateStart)
                .before(RenderSystems::Render),
            // An open submission would be charged to the section as well.
            enter(None)
                .in_set(RenderSystems::Cleanup)
                .after(render_scene::end_stage_span::<SUBMISSION>)
                .before(render_scene::runtime_profile::end_render_frame_span),
        )
            .chain(),
    );
}

/// Ends the open render section and starts `next`.
fn enter(
    next: Option<RuntimeStage>,
) -> impl FnMut(ResMut<RenderSections>, Option<Res<RuntimeStageProfiler>>) + Send + Sync + 'static {
    move |mut sections, profiler| {
        if let Some(profiler) = profiler {
            sections.enter(&profiler, next);
        }
    }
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
    profiler: Option<Res<RuntimeStageProfiler>>,
) {
    if !profiler
        .as_deref()
        .is_some_and(RuntimeStageProfiler::active)
    {
        return;
    }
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
    let (Some(tail), Some(profiler)) = (
        tail.filter(|_| on_render_thread.is_some()),
        profiler.filter(|profiler| profiler.active()),
    ) else {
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

/// The graph queues submission and presentation together. The poll follows all post-submit work.
fn install_tail_trace(app: &mut bevy::app::SubApp) {
    use crate::device_poll::{FrameSubmissions, FrameSubmitted, poll_device};
    use bevy::prelude::*;
    use bevy::render::{Render, RenderSystems, renderer::render_system};
    let trace = TailTrace::default();
    let times = Arc::clone(&trace.times);
    // The poll may first submit an empty batch. Start the poll clock after that submission.
    app.world_mut()
        .get_resource_or_init::<FrameSubmitted>()
        .subscribe(move || {
            times.lock().unwrap_or_else(PoisonError::into_inner).poll = Some(Instant::now());
        });
    app.insert_resource(trace).add_systems(
        Render,
        (
            before_graph
                .before(render_system)
                .after_ignore_deferred(bevy::render::view::window::prepare_windows),
            after_graph.after(render_system).before(FrameSubmissions),
            before_poll.after(FrameSubmissions).before(poll_device),
            after_poll.after(poll_device),
        )
            .chain_ignore_deferred()
            .in_set(RenderSystems::Render),
    );
}

/// Capture markers in the tail and publish them together after the GPU work.
#[derive(Resource, Default)]
pub(crate) struct TailTrace {
    times: Arc<Mutex<TailTimes>>,
    acquired: usize,
}

#[derive(Default)]
struct TailTimes {
    start: Option<Instant>,
    submitted: Option<Instant>,
    present: Option<Instant>,
    presented: Option<Instant>,
    poll: Option<Instant>,
}

impl TailTimes {
    /// A synchronous submission leaves only presentation and polling in the tail.
    fn record(self, profiler: &RuntimeStageProfiler, finished: Instant) {
        let Some(start) = self.start else { return };
        if let Some(submitted) = self.submitted {
            profiler.record(
                RuntimeStage::RenderSubmit,
                start,
                submitted.duration_since(start),
            );
        }
        if let Some(presented) = self.presented {
            let present = self.present.unwrap_or(start);
            profiler.record(
                RuntimeStage::RenderPresent,
                present,
                presented.duration_since(present),
            );
        }
        if let Some(poll) = self.poll {
            profiler.record(
                RuntimeStage::RenderDevicePoll,
                poll,
                finished.duration_since(poll),
            );
        }
    }
}

/// Counts textures Bevy can take for presentation during the render graph.
fn acquired(windows: &Query<&ExtractedWindow>) -> usize {
    windows
        .iter()
        .filter(|window| window.swap_chain_texture.is_some())
        .count()
}

/// Queues a marker immediately before the graph's deferred submissions.
pub(crate) fn before_graph(
    tail: Option<Res<RenderFrameTail>>,
    threaded: Option<Res<FrameTailOnRenderThread>>,
    windows: Query<&ExtractedWindow>,
    mut trace: ResMut<TailTrace>,
) {
    if let Some(tail) = tail.filter(|_| threaded.is_some()) {
        trace.acquired = acquired(&windows);
        let times = Arc::clone(&trace.times);
        tail.defer(move || {
            // Inline after_submit callbacks ran before this marker and belong to the graph.
            *times.lock().unwrap_or_else(PoisonError::into_inner) = TailTimes {
                start: Some(Instant::now()),
                ..Default::default()
            };
        });
    }
}

/// The first post-submit callback precedes any work registered by FrameSubmissions.
pub(crate) fn after_graph(
    threaded: Option<Res<FrameTailOnRenderThread>>,
    submission: Option<Res<FrameSubmission>>,
    trace: Res<TailTrace>,
) {
    if let Some(submission) = submission.filter(|_| threaded.is_some()) {
        let times = Arc::clone(&trace.times);
        submission.after_submit(move || {
            times
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .submitted = Some(Instant::now());
        });
    }
}

/// Brackets presentation between the last post-submit callback and the poll.
fn before_poll(
    tail: Option<Res<RenderFrameTail>>,
    threaded: Option<Res<FrameTailOnRenderThread>>,
    submission: Option<Res<FrameSubmission>>,
    windows: Query<&ExtractedWindow>,
    trace: Res<TailTrace>,
) {
    let Some(tail) = tail.filter(|_| threaded.is_some()) else {
        return;
    };
    if acquired(&windows) >= trace.acquired {
        return;
    }
    if let Some(submission) = submission {
        let times = Arc::clone(&trace.times);
        submission.after_submit(move || {
            times.lock().unwrap_or_else(PoisonError::into_inner).present = Some(Instant::now());
        });
    }
    let times = Arc::clone(&trace.times);
    tail.defer(move || {
        times
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .presented = Some(Instant::now());
    });
}

/// Closes the deferred poll on the thread that ran its callbacks and waited on the GPU.
fn after_poll(
    tail: Option<Res<RenderFrameTail>>,
    threaded: Option<Res<FrameTailOnRenderThread>>,
    trace: Res<TailTrace>,
    profiler: Res<RuntimeStageProfiler>,
) {
    if let Some(tail) = tail.filter(|_| threaded.is_some()) {
        let times = Arc::clone(&trace.times);
        let profiler = profiler.clone();
        tail.defer(move || {
            let finished = Instant::now();
            let frame = std::mem::take(&mut *times.lock().unwrap_or_else(PoisonError::into_inner));
            frame.record(&profiler, finished);
        });
    }
}

/// Carries the input identity into the render world before its queued commands run.
fn extract_frame_identity(
    mut commands: bevy::prelude::Commands,
    profiler: bevy::render::Extract<Option<Res<RuntimeStageProfiler>>>,
    current: Option<ResMut<RuntimeStageProfiler>>,
) {
    let Some(profiler) = profiler.as_ref() else {
        return;
    };
    if let Some(mut current) = current {
        current.extract_frame_from(profiler);
    } else {
        commands.insert_resource(profiler.for_frame());
    }
}

#[cfg(test)]
mod tests {
    use render_scene::{RuntimeStage, RuntimeStageProfiler, RuntimeStageSpans};
    use std::time::Duration;

    #[test]
    fn extraction_refreshes_the_identity_before_deferred_commands() {
        use bevy::{
            prelude::*,
            render::{ExtractSchedule, MainWorld},
        };
        let mut world = World::new();
        let mut main = MainWorld::default();
        let profiler = RuntimeStageProfiler::new(true);
        main.insert_resource(profiler.clone());
        world.insert_resource(main);
        let mut schedule = Schedule::new(ExtractSchedule);
        schedule.set_executor(bevy::ecs::schedule::SingleThreadedExecutor::new());
        schedule.set_apply_final_deferred(false);
        schedule.add_systems(super::extract_frame_identity);
        schedule.run(&mut world);
        assert!(!world.contains_resource::<RuntimeStageProfiler>());
        schedule.apply_deferred(&mut world);
        profiler.begin_frame(true, false);
        schedule.run(&mut world);
        profiler.begin_frame(true, false);
        assert_eq!(world.resource::<RuntimeStageProfiler>().frame_id(), 1);
        schedule.apply_deferred(&mut world);
        assert_eq!(world.resource::<RuntimeStageProfiler>().frame_id(), 1);

        world
            .resource_mut::<MainWorld>()
            .insert_resource(RuntimeStageProfiler::default());
        schedule.run(&mut world);
        let refreshed = world.resource::<RuntimeStageProfiler>();
        assert!(!refreshed.enabled());
        assert_eq!(refreshed.frame_id(), 0);
    }

    #[test]
    fn absent_and_disabled_profilers_defer_no_tail_markers() {
        use bevy::{
            prelude::*,
            render::{
                Render,
                renderer::{FrameTailOnRenderThread, RenderFrameTail},
            },
        };
        for (profiler, expected_refs) in [
            (None, 1),
            (Some(RuntimeStageProfiler::default()), 1),
            // Gameplay keeps a rolling slow-frame recorder even with aggregate profiling off.
            (Some(RuntimeStageProfiler::for_gameplay(false, None)), 3),
        ] {
            let mut app = App::new();
            app.add_schedule(Render::base_schedule())
                .init_resource::<RenderFrameTail>()
                .insert_resource(FrameTailOnRenderThread);
            let recording = profiler.as_ref().is_some_and(RuntimeStageProfiler::active);
            if let Some(profiler) = profiler {
                app.insert_resource(profiler);
            }
            super::install_surface_trace(app.main_mut());
            assert_eq!(
                app.world().contains_resource::<RuntimeStageSpans>(),
                recording
            );
            app.world_mut().run_schedule(Render);
            let start = app.world().resource::<super::FrameTailStart>();
            assert_eq!(std::sync::Arc::strong_count(&start.0), expected_refs);
            app.world().resource::<RenderFrameTail>().run();
            assert!(start.0.lock().unwrap().is_none());
        }
    }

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

    /// Each setup span covers its phase, and the ordinary gameplay recorder opens none. It still
    /// splits the frame tail, for players' reports.
    #[test]
    fn detailed_setup_is_opt_in() {
        use bevy::prelude::*;
        use bevy::render::{Render, RenderSystems};

        const STAGES: [RuntimeStage; 3] = [
            RuntimeStage::RenderExtractCommands,
            RuntimeStage::RenderPrepareAssets,
            RuntimeStage::RenderPrepareViews,
        ];
        #[derive(Resource, Default)]
        struct Open(Vec<[bool; 3]>);
        fn probe(spans: Res<RuntimeStageSpans>, mut open: ResMut<Open>) {
            open.0.push(STAGES.map(|stage| spans.is_open(stage)));
        }
        for enabled in [false, true] {
            let mut app = App::new();
            app.add_schedule(Render::base_schedule())
                .insert_resource(RuntimeStageProfiler::for_gameplay(enabled, None))
                .init_resource::<Open>();
            super::install_surface_trace(app.main_mut());
            app.add_systems(
                Render,
                (
                    probe.in_set(RenderSystems::ExtractCommands),
                    probe.in_set(RenderSystems::PrepareAssets),
                    probe.in_set(RenderSystems::PrepareViews),
                    probe.in_set(RenderSystems::Queue),
                )
                    .chain(),
            );
            app.world_mut().run_schedule(Render);
            assert!(app.world().contains_resource::<super::TailTrace>());
            assert_eq!(
                app.world().resource::<Open>().0,
                [
                    [enabled, false, false],
                    [false, enabled, false],
                    [false, false, enabled],
                    [false; 3],
                ]
            );
        }
    }

    /// Reconfiguration gets its own sample only when Bevy actually configures a surface.
    #[test]
    fn surface_configuration_is_conditional() {
        use bevy::prelude::*;
        use bevy::render::{
            Render, RenderStartup,
            view::window::{
                ExtractedWindow, create_surfaces, need_surface_configuration, prepare_windows,
            },
        };
        let profiler = RuntimeStageProfiler::new(true);
        let mut app = crate::swap_chain::tests::surface::render_app(|| {});
        app.insert_resource(profiler.clone()).add_systems(
            Render,
            create_surfaces
                .run_if(need_surface_configuration)
                .before(prepare_windows),
        );
        super::install_surface_trace(&mut app);
        let world = app.world_mut();
        world.run_schedule(RenderStartup);
        let count =
            || profiler.stage_samples().unwrap()[RuntimeStage::RenderCreateSurfaces as usize].count;
        world.run_schedule(Render);
        assert_eq!(count(), 0);
        let mut query = world.query::<&mut ExtractedWindow>();
        let mut window = query.single_mut(world).unwrap();
        window.swap_chain_texture = None;
        window.swap_chain_texture_view = None;
        window.size_changed = true;
        world.run_schedule(Render);
        assert_eq!(count(), 1);
    }

    /// Post-submit callbacks and the gap before polling belong only to the tail total.
    #[test]
    fn tail_stages_exclude_work_between_boundaries() {
        let profiler = RuntimeStageProfiler::new(true);
        let start = web_time::Instant::now();
        let ms = Duration::from_millis;
        super::TailTimes {
            start: Some(start),
            submitted: Some(start + ms(3)),
            present: Some(start + ms(8)),
            presented: Some(start + ms(19)),
            poll: Some(start + ms(21)),
        }
        .record(&profiler, start + ms(28));
        let samples = profiler.stage_samples().unwrap();
        assert_eq!(samples[RuntimeStage::RenderSubmit as usize].total, ms(3));
        assert_eq!(samples[RuntimeStage::RenderPresent as usize].total, ms(11));
        assert_eq!(
            samples[RuntimeStage::RenderDevicePoll as usize].total,
            ms(7)
        );
    }

    /// Bevy takes an acquired texture during rendering and presents it only in the tail.
    #[test]
    fn presentation_waits_for_the_tail() {
        use bevy::prelude::*;
        use bevy::render::{
            Render, RenderSystems,
            renderer::{FrameTailOnRenderThread, RenderFrameTail},
            view::window::ExtractedWindow,
        };
        fn present(mut windows: Query<&mut ExtractedWindow>, tail: Res<RenderFrameTail>) {
            windows
                .single_mut()
                .unwrap()
                .present_with(|frame| tail.defer(move || drop(frame)));
        }
        let profiler = RuntimeStageProfiler::new(true);
        let mut app = crate::swap_chain::tests::surface::render_app(|| {});
        app.insert_resource(profiler.clone())
            .init_resource::<RenderFrameTail>()
            .insert_resource(FrameTailOnRenderThread);
        super::install_surface_trace(&mut app);
        app.add_systems(
            Render,
            present
                .in_set(RenderSystems::Render)
                .after(super::before_graph)
                .before(super::after_graph),
        );
        let count =
            || profiler.stage_samples().unwrap()[RuntimeStage::RenderPresent as usize].count;
        app.world_mut().run_schedule(Render);
        assert_eq!(count(), 0);
        app.world().resource::<RenderFrameTail>().run();
        assert_eq!(count(), 1);
    }

    /// Every render phase falls in its own section, and none outlives the frame.
    #[test]
    fn render_sections_divide_the_frame_at_its_phases() {
        use bevy::prelude::*;
        use bevy::render::{Render, RenderSystems};
        use render_scene::RenderSections;
        const SECTIONS: [RuntimeStage; 3] = [
            RuntimeStage::RenderSetup,
            RuntimeStage::RenderPrepare,
            RuntimeStage::RenderFinish,
        ];
        #[derive(Resource, Default)]
        struct Open(Vec<Option<RuntimeStage>>);
        /// Records the section that would be charged for work done here.
        fn probe(sections: Res<RenderSections>, mut open: ResMut<Open>) {
            open.0.push(sections.open());
        }
        let profiler = RuntimeStageProfiler::for_gameplay(true, None);
        let mut app = App::new();
        app.add_schedule(Render::base_schedule())
            .insert_resource(profiler.clone())
            .init_resource::<Open>();
        super::install_surface_trace(app.main_mut());
        app.add_systems(
            Render,
            (
                probe.in_set(RenderSystems::PrepareAssets),
                probe.in_set(RenderSystems::PrepareViews),
                probe.in_set(RenderSystems::Queue),
                probe.in_set(RenderSystems::PrepareBindGroups),
                probe.in_set(RenderSystems::Render),
                probe.in_set(RenderSystems::PostCleanup),
            )
                .chain(),
        );
        app.world_mut().run_schedule(Render);
        let [setup, prepare, finish] = SECTIONS.map(Some);
        assert_eq!(
            app.world().resource::<Open>().0,
            [setup, setup, prepare, prepare, finish, None]
        );
        let samples = profiler.stage_samples().unwrap();
        let sections: Duration = SECTIONS
            .iter()
            .map(|stage| {
                assert_eq!(samples[*stage as usize].count, 1, "{}", stage.name());
                samples[*stage as usize].total
            })
            .sum();
        assert!(sections <= samples[RuntimeStage::RenderFrame as usize].total);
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
