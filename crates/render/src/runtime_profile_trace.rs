use render_scene::RuntimeStage;
/// Brackets surface preparation to distinguish drawable waits from game work.
pub(crate) fn install_surface_trace(app: &mut bevy::app::SubApp) {
    use bevy::prelude::*;
    use bevy::render::{
        Render, RenderSystems,
        renderer::render_system,
        view::{
            prepare_view_attachments,
            window::{SurfaceData, create_surfaces, prepare_windows},
        },
    };
    const SUBMISSION: usize = RuntimeStage::RenderSubmission as usize;
    const SURFACE: usize = RuntimeStage::SurfacePreparation as usize;
    const FRAME: usize = RuntimeStage::RenderFrame as usize;
    app.add_systems(bevy::render::ExtractSchedule, extract_frame_identity)
        .init_resource::<render_scene::RuntimeStageSpans>()
        .add_systems(
            Render,
            (
                render_scene::begin_stage_span::<SURFACE>
                    .after(create_surfaces)
                    .before(prepare_windows)
                    .run_if(|windows: Query<&SurfaceData>| {
                        windows.iter().any(|data| data.surface().is_some())
                    }),
                render_scene::end_stage_span::<SURFACE>
                    .after(prepare_windows)
                    .before(prepare_view_attachments),
            )
                .in_set(RenderSystems::PrepareViews),
        )
        // Spans all render-world work; the acquisition wait is subtracted at the end.
        .add_systems(
            Render,
            (
                render_scene::begin_stage_span::<FRAME>.before(RenderSystems::ExtractCommands),
                render_scene::runtime_profile::end_render_frame_span.in_set(RenderSystems::Cleanup),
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

/// Adds diagnostic boundaries on the render thread only for an explicit profile run.
pub fn install_frame_detail(app: &mut bevy::app::App) {
    use bevy::prelude::*;
    use bevy::render::{Render, RenderApp, RenderSystems, renderer::render_system};

    let Some(app) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    #[cfg(target_os = "windows")]
    surface_detail::install(app);
    // The outer handoff also waits for the render app. Time the inner extract separately.
    if let Some(mut extract) = app.take_extract() {
        app.set_extract(move |main, render| {
            let profiler = main
                .get_resource::<render_scene::RuntimeStageProfiler>()
                .filter(|p| p.enabled())
                .cloned();
            let _span = profiler
                .as_ref()
                .map(|p| p.time(RuntimeStage::RenderExtraction));
            extract(main, render);
        });
    }
    app.add_systems(
        Render,
        (
            begin_tail
                .before(render_system)
                .in_set(RenderSystems::Render),
            end_tail.in_set(crate::device_poll::FrameSubmissions),
        ),
    );
}

/// Capture evidence even for joins that fall out of the rolling frame trace.
#[cfg(target_os = "windows")]
mod surface_detail;

/// The render thread runs this marker before any deferred submission or presentation.
fn begin_tail(
    tail: Option<bevy::prelude::Res<bevy::render::renderer::RenderFrameTail>>,
    threaded: Option<bevy::prelude::Res<bevy::render::renderer::FrameTailOnRenderThread>>,
    profiler: Option<bevy::prelude::Res<render_scene::RuntimeStageProfiler>>,
) {
    if let (Some(tail), Some(_), Some(profiler)) = (tail, threaded, profiler) {
        let profiler = profiler.for_frame();
        tail.defer(move || {
            profiler.trace_marker("render_tail_start");
        });
    }
}

/// A synchronous submission marks completion before the tail starts. With deferred
/// submission, the interval between markers includes presentation and any remaining
/// submission callbacks. Neither marker measures a display or GPU completion time.
fn end_tail(
    tail: Option<bevy::prelude::Res<bevy::render::renderer::RenderFrameTail>>,
    threaded: Option<bevy::prelude::Res<bevy::render::renderer::FrameTailOnRenderThread>>,
    submission: Option<bevy::prelude::Res<bevy::render::renderer::FrameSubmission>>,
    profiler: Option<bevy::prelude::Res<render_scene::RuntimeStageProfiler>>,
) {
    if let (Some(tail), Some(_), Some(profiler)) = (tail, threaded, profiler) {
        if let Some(submission) = submission {
            let profiler = profiler.for_frame();
            submission.after_submit(move || {
                profiler.trace_marker("graph_submitted");
            });
        }
        let profiler = profiler.for_frame();
        tail.defer(move || {
            profiler.trace_marker("render_tail_before_poll");
        });
    }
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

    /// The profiling wrapper keeps the original extraction and ignores unprofiled frames.
    #[test]
    fn detailed_extraction_preserves_work_and_counts_only_enabled_frames() {
        use bevy::{
            app::{App, SubApp},
            prelude::{Resource, World},
            render::RenderApp,
        };
        #[derive(Resource, Default)]
        struct Extractions(usize);

        let mut app = App::new();
        let mut render = SubApp::new();
        render.set_extract(|_, world| {
            world.get_resource_or_init::<Extractions>().0 += 1;
        });
        app.insert_sub_app(RenderApp, render);
        super::install_frame_detail(&mut app);

        let mut main = World::new();
        let render = app.sub_app_mut(RenderApp);
        render.extract(&mut main);
        let profiler = RuntimeStageProfiler::new(true);
        main.insert_resource(profiler.clone());
        render.extract(&mut main);
        assert_eq!(render.world().resource::<Extractions>().0, 2);
        let samples = profiler.stage_samples().unwrap();
        assert_eq!(samples[RuntimeStage::RenderExtraction as usize].count, 1);
    }

    /// The deferred submission and presentation belong to the extracted frame even
    /// when the main world has already admitted new input.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn tail_markers_keep_the_extracted_frame_and_execution_order() {
        use bevy::prelude::*;
        use bevy::render::renderer::{
            FrameSubmission, FrameTailOnRenderThread, PendingCommandBuffers, RenderDevice,
            RenderFrameTail, RenderQueue,
        };

        // Use the same submission queue as the renderer, with a stand-in for the window.
        let submit_and_present =
            |device: Res<RenderDevice>,
             queue: Res<RenderQueue>,
             tail: Res<RenderFrameTail>,
             submission: Res<FrameSubmission>,
             profiler: Res<RuntimeStageProfiler>| {
                let mut commands = PendingCommandBuffers::default();
                commands
                    .command_encoder(&device)
                    .insert_debug_marker("frame");
                commands.submit_in_tail(&queue, &tail, &submission);
                let frame = profiler.for_frame();
                tail.defer(move || {
                    frame.trace_marker("present");
                });
            };
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("tail.json");
        let profiler = RuntimeStageProfiler::with_trace(true, Some(path.clone()));
        profiler.begin_frame(true, false);
        let tail = RenderFrameTail::default();
        let (mut app, _) = crate::queue_review_support::app();
        app.insert_resource(profiler.for_frame())
            .insert_resource(tail.clone())
            .init_resource::<FrameSubmission>()
            .insert_resource(FrameTailOnRenderThread)
            .add_systems(
                Update,
                (super::begin_tail, submit_and_present, super::end_tail).chain(),
            );
        app.update();
        profiler.begin_frame(true, false);
        profiler.trace_marker("next_input");
        tail.run();
        profiler.flush_trace();
        profiler.wait_for_trace_export();
        let trace: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let marks: Vec<_> = trace["traceEvents"]
            .as_array()
            .unwrap()
            .iter()
            .map(|event| {
                (
                    event["name"].as_str().unwrap(),
                    event["frame_id"].as_u64().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            marks,
            [
                ("next_input", 2),
                ("render_tail_start", 1),
                ("graph_submitted", 1),
                ("present", 1),
                ("render_tail_before_poll", 1)
            ]
        );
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
        assert_eq!(
            snapshot.samples[RuntimeStage::SurfacePreparation as usize].count,
            0,
            "offscreen frames have no surface wait to subtract"
        );
    }
}
