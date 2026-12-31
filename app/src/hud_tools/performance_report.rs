//! Samples the client for the performance report and copies it to the clipboard.

use super::debug_overlay::top_gpu_passes;
use crate::camera::dynamic_resolution;
use bevy::{
    prelude::*,
    time::Real,
    window::{PrimaryWindow, WindowMode},
};
use client_shell::{
    fullscreen::NativeFullscreen,
    menu::{MenuClipboard, MenuRuntime},
    ui_resources::UiRuntimeResource,
};
use crossbeam_channel::{Receiver, TryRecvError};
use diagnostics::performance_report::{
    Adapter, Build, Display, FrameMap, FrameTimes, HardHitchMeans, Hardware, LaneStages,
    MenuFrames, Percentiles, PerformanceReport, Recent, ReplayCounts, Settings, StageRow,
};
use launcher::menu::settings_options::SettingId;
use render_scene::{
    ChunkOcclusionCulling, FrameLane, GpuFrameTimes, RecentPerformance, RuntimeStage,
    RuntimeStageProfiler, TerrainCulling, TerrainDrawPath, device_memory::GraphicsMemory,
    shaderpack::ShaderPackStatus,
};
use std::{
    sync::{Arc, LazyLock},
    time::Duration,
};

const COPIED: &str = "Performance report copied to the clipboard";
const NOT_COPIED: &str = "Could not copy the performance report to the clipboard";

<<<<<<< ours
/// F3+P and the touch utilities request a copy during gameplay. Settings asks through the menu.
#[derive(Resource, Default, Debug, PartialEq, Eq)]
pub(crate) enum ReportRequest {
    #[default]
    Idle,
    Keyboard,
    Touch,
}

impl session_scope::ProcessScoped for ReportRequest {}

pub(crate) fn configure(app: &mut App) {
=======
/// Set by the F3 chord; the settings button asks through the menu.
#[derive(Resource, Default)]
pub(super) struct ReportRequest(pub bool, pub Option<Receiver<bool>>);

impl session_scope::ProcessScoped for ReportRequest {}

/// Last configured primary surface depth, or zero before configuration.
#[derive(Resource, Clone, Default)]
struct SurfaceLatency(Arc<std::sync::atomic::AtomicU32>);

impl session_scope::ProcessScoped for SurfaceLatency {}

/// Reads back the configuration after surface overrides and acquisition.
fn record_surface_latency(
    windows: Query<&bevy::render::view::window::SurfaceData, With<PrimaryWindow>>,
    latency: Res<SurfaceLatency>,
) {
    let depth = windows.single().map_or(0, |surface| {
        surface.configuration().desired_maximum_frame_latency
    });
    latency.0.store(depth, std::sync::atomic::Ordering::Relaxed);
}

pub(super) fn configure(app: &mut App) {
    use bevy::render::{Render, RenderApp, RenderSystems};
    if let Some(renderer) = app.get_sub_app_mut(RenderApp) {
        let latency = SurfaceLatency::default();
        renderer.insert_resource(latency.clone()).add_systems(
            Render,
            record_surface_latency.in_set(RenderSystems::Cleanup),
        );
        app.insert_resource(latency);
    }
>>>>>>> theirs
    app.init_resource::<ReportRequest>()
        .add_systems(Last, answer_requests);
}

/// Queues the exclusive sampling pass only for a request, so ordinary frames never wait for it.
fn answer_requests(
    mut request: ResMut<ReportRequest>,
    menu: Option<ResMut<MenuRuntime>>,
    mut commands: Commands,
) {
    if let Some(result) = request.1.as_ref() {
        let copied = match result.try_recv() {
            Ok(copied) => copied,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => false,
        };
        request.1 = None;
        commands.queue(move |world: &mut World| show_result(world, copied));
    }
    let pressed = menu.is_some_and(|mut menu| {
        menu.bypass_change_detection()
            .take_performance_report_request()
    });
<<<<<<< ours
    if pressed || *request != ReportRequest::Idle {
        let source = std::mem::take(&mut *request);
        commands.queue(move |world: &mut World| copy_report(world, source));
    }
}

fn copy_report(world: &mut World, source: ReportRequest) {
    let text = sample(world).text(crash_report::redact::home().as_deref());
    let copied = world
        .get_resource_mut::<MenuClipboard>()
        .is_some_and(|mut clipboard| clipboard.write_performance_report(text));
=======
    if pressed || request.0 {
        request.0 = false;
        let (send, receive) = crossbeam_channel::bounded(1);
        request.1 = Some(receive);
        commands.queue(move |world: &mut World| {
            let Some(mut writer) = world
                .get_resource::<MenuClipboard>()
                .map(MenuClipboard::report_writer)
            else {
                return;
            };
            // Capture the requested frame before a worker can observe later settings or history.
            let report = sample(world);
            bevy::tasks::IoTaskPool::get()
                .spawn(async move {
                    let text = report_text(report);
                    let _ = send.send(writer.write_performance_report(text));
                })
                .detach();
        });
    }
}

struct Machine {
    os: String,
    cpu: Option<String>,
    memory_bytes: Option<u64>,
}

#[cfg(test)]
static PROBES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Reads stable machine facts once on the worker, but samples power and CPU availability per copy.
fn report_text(mut report: PerformanceReport) -> String {
    static MACHINE: LazyLock<Machine> = LazyLock::new(|| {
        #[cfg(test)]
        PROBES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Machine {
            os: launcher_host::hardware::os_version(),
            cpu: launcher_host::hardware::cpu_name(),
            memory_bytes: Some(launcher_host::memory::physical_bytes()).filter(|bytes| *bytes > 0),
        }
    });
    report.build.os.clone_from(&MACHINE.os);
    report.hardware.cpu.clone_from(&MACHINE.cpu);
    report.hardware.memory_bytes = MACHINE.memory_bytes;
    report.hardware.threads = std::thread::available_parallelism().ok().map(usize::from);
    report.hardware.power = launcher_host::hardware::on_external_power()
        .map(|external| if external { "AC" } else { "battery" }.to_owned());
    report.text(crash_report::redact::home().as_deref())
}

/// Routes the actual write result to the surface visible when the worker finishes.
fn show_result(world: &mut World, copied: bool) {
>>>>>>> theirs
    let outcome = if copied { COPIED } else { NOT_COPIED };
    // A visible menu covers chat, and a notice would replace a dialog already open there.
    if let Some(mut menu) = world.get_resource_mut::<MenuRuntime>()
        && menu.is_visible()
        && !menu.dialog_open()
    {
        menu.show_notice(outcome);
        return;
    }
    let now = world.get_resource::<Time<Real>>().map_or(0, |time| {
        u64::try_from(time.elapsed().as_millis()).unwrap_or(u64::MAX)
    });
    let touch_chat_hidden = source == ReportRequest::Touch
        && world.get_resource::<MenuRuntime>().is_some_and(|menu| {
            let settings = menu.settings_snapshot().0;
            settings.value(SettingId::HideChat) != 0
                || settings.value(SettingId::HideHud) != 0
                || settings.value(SettingId::InterfaceOpacity) == 0
        });
    if let Some(mut ui) = world.get_resource_mut::<UiRuntimeResource>() {
        ui.push_local_chat_line(Arc::from(format!("[Debug] {outcome}")), now);
        if touch_chat_hidden {
            ui.push_client_toast(launcher::PRODUCT_NAME.into(), outcome.into(), now);
        }
    }
}

fn sample(world: &mut World) -> PerformanceReport {
    PerformanceReport {
        build: Build {
            product: launcher::PRODUCT_NAME.to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            commit: diagnostics::session::COMMIT.chars().take(12).collect(),
            profile: diagnostics::session::BUILD_PROFILE.to_owned(),
            os: String::new(),
            arch: std::env::consts::ARCH.to_owned(),
        },
        hardware: hardware(world),
        display: display(world),
        settings: settings(world),
        recent: world
            .get_resource::<RuntimeStageProfiler>()
            .and_then(recent),
    }
}

fn hardware(world: &World) -> Hardware {
    let selection = world.get_resource::<crate::app::RendererSelection>();
    Hardware {
        adapters: selection.map_or_else(Vec::new, |selection| {
            selection.adapters.iter().map(adapter).collect()
        }),
        chosen: selection.map(|selection| adapter(&selection.chosen)),
        selection: selection.map(|selection| selection.reason.clone()),
        video_memory_bytes: world
            .get_resource::<GraphicsMemory>()
            .map(|memory| memory.dedicated_bytes)
            .filter(|bytes| *bytes > 0),
        ..default()
    }
}

fn adapter(info: &wgpu::AdapterInfo) -> Adapter {
    Adapter {
        name: info.name.clone(),
        backend: format!("{:?}", info.backend),
        kind: format!("{:?}", info.device_type),
        pci: [info.vendor, info.device],
        driver: info.driver.clone(),
        driver_info: info.driver_info.clone(),
        software: info.device_type == wgpu::DeviceType::Cpu,
        metal: info.backend == wgpu::Backend::Metal,
    }
}

fn display(world: &mut World) -> Display {
    use bevy::window::PresentMode;
    let vrr = world
        .get_resource::<client_state::RuntimeSettings>()
        .map(|settings| settings.user_settings_update().1.video.vrr)
        .unwrap_or_default();
    let timing = world
        .get_resource::<crate::present_mode::DisplayRefresh>()
        .map(|display| display.0)
        .unwrap_or_default();
    let limit = world
        .get_resource::<render::FramePacing>()
        .and_then(|pacing| pacing.rate);
    let mut windows = world.query_filtered::<&Window, With<PrimaryWindow>>();
    let window = windows.single(world).ok();
    let synchronized = window.is_some_and(|window| {
        matches!(
            window.present_mode,
            PresentMode::Fifo | PresentMode::FifoRelaxed | PresentMode::AutoVsync
        )
    });
    let native = world.get_resource::<NativeFullscreen>();
    Display {
        refresh_hz: timing
            .refresh
            .map(|rate| f64::from(rate.millihertz()) / 1e3),
        resolution: window.map(|window| [window.physical_width(), window.physical_height()]),
        window_mode: window_mode(
            window.map(|window| window.mode),
            native.is_some_and(NativeFullscreen::borderless),
            native.is_some_and(NativeFullscreen::space),
            cfg!(target_os = "macos"),
        )
        .to_owned(),
        present_mode: window
            .map_or_else(String::new, |window| format!("{:?}", window.present_mode)),
        frame_latency: window
            .and_then(|window| {
                world
                    .get_resource::<SurfaceLatency>()
                    .and_then(|depth| {
                        std::num::NonZeroU32::new(
                            depth.0.load(std::sync::atomic::Ordering::Relaxed),
                        )
                    })
                    .or(window.desired_maximum_frame_latency)
            })
            .map(std::num::NonZeroU32::get),
        vrr: format!("{} (setting {vrr:?})", timing.vrr.label()),
        frame_cap: timing
            .refresh
            .filter(|_| synchronized)
            .into_iter()
            .chain(limit)
            .map(|rate| Duration::from_nanos(rate.period_nanos()))
            .max(),
        held_at_refresh: world
            .get_resource::<crate::frame_pacing::refresh_cap::RefreshCapWatch>()
            .is_some_and(crate::frame_pacing::refresh_cap::RefreshCapWatch::held),
    }
}

/// Names the mode as Settings does. On macOS, Bevy's borderless mode opens a native Space, while
/// in-place `borderless` and a `space` entered from the title bar leave Bevy reporting Windowed.
fn window_mode(
    mode: Option<WindowMode>,
    borderless: bool,
    space: bool,
    macos: bool,
) -> &'static str {
    match mode {
        None => "no window",
        Some(_) if macos && borderless => "borderless fullscreen",
        Some(WindowMode::Fullscreen(..)) => "exclusive fullscreen",
        Some(WindowMode::BorderlessFullscreen(_)) if macos => "fullscreen",
        Some(WindowMode::BorderlessFullscreen(_)) => "borderless fullscreen",
        Some(WindowMode::Windowed) if macos && space => "fullscreen",
        Some(WindowMode::Windowed) => "windowed",
    }
}

fn settings(world: &mut World) -> Settings {
    let mut cameras = world.query_filtered::<&Msaa, With<client_presentation::camera::FlyCamera>>();
    let actual_msaa = cameras.iter(world).next().map(Msaa::samples);
    let stream = world
        .get_resource::<session_world::ClientWorld>()
        .and_then(|client| client.stream());
    let video = world
        .get_resource::<client_state::RuntimeSettings>()
        .map(|settings| &settings.user_settings_update().1.video);
    Settings {
        in_world: stream.is_some(),
        requested_render_distance: video.map(|video| i32::from(video.render_distance_chunks)),
        granted_render_distance: stream.and_then(|stream| stream.stats().received_radius_chunks),
        requested_msaa: video.map(|video| video.anti_aliasing_samples),
        actual_msaa,
        render_scale_percent: dynamic_resolution::effective_percent(world),
        dynamic_render_scale_maximum: world
            .get_resource::<dynamic_resolution::LiveRenderScale>()
            .and_then(|live| live.0.and(video))
            .map(|video| video.render_scale_percent),
        active_mods: world
            .get_resource::<MenuRuntime>()
            .map_or(0, |menu| menu.content.mods.library.active.len()),
        renderer: video.map_or_else(String::new, |video| {
            renderer(video, world.get_resource::<ShaderPackStatus>())
        }),
        terrain: world.get_resource::<TerrainDrawPath>().map(|path| {
            terrain(
                *path,
                world
                    .get_resource::<ChunkOcclusionCulling>()
                    .is_some_and(|culling| culling.0),
            )
        }),
    }
}

/// Names the render mode, with the selected shader pack and whether it is drawing.
fn renderer(video: &ui::VideoSettings, status: Option<&ShaderPackStatus>) -> String {
    let mode = video.render_mode.as_str();
    if video.render_mode != ui::RenderMode::ShaderPack {
        return format!("{mode} | shader pack off");
    }
    let status = match status {
        None | Some(ShaderPackStatus::Idle) => "idle",
        Some(ShaderPackStatus::Loading(_)) => "loading",
        Some(ShaderPackStatus::Ready(_)) => "ready",
        Some(ShaderPackStatus::Failed { .. }) => "failed",
    };
    // The archive extension would read as a host name and be redacted.
    let pack = video.shader_pack.as_deref().unwrap_or("none");
    format!(
        "{mode} | shader pack {} ({status})",
        pack.trim_end_matches(".zip")
    )
}

fn terrain(path: TerrainDrawPath, caves: bool) -> String {
    let draws = match path.draw_mode {
        render_model::OpaqueDrawMode::Direct => "direct draws",
        render_model::OpaqueDrawMode::MultiDrawIndirect => "multi-draw indirect",
        render_model::OpaqueDrawMode::Unsupported => "unsupported draws",
    };
    let culling = match path.culling {
        TerrainCulling::Gpu => "GPU culling",
        TerrainCulling::GpuReadback => "CPU culling with GPU occlusion readback",
        TerrainCulling::Cpu => "CPU culling",
    };
    let caves = if caves { "on" } else { "off" };
    format!("{draws} | {culling} | occlusion culling {caves}")
}

fn times(times: render_scene::Percentiles) -> Percentiles {
    Percentiles {
        median: times.median,
        p99: times.p99,
    }
}

/// Copies every lane the profiler sums or lists, so a new stage or lane needs no change here.
fn frame_map(recent: &RecentPerformance) -> FrameMap {
    let spread = |spread: render_scene::FrameTimes| FrameTimes {
        frames: spread.frames,
        mean: spread.mean,
        times: times(spread.times),
    };
    FrameMap {
        main_non_tick: recent.main_non_tick.map(spread),
        main_tick: recent.main_tick.map(spread),
        tick_stages: recent
            .tick_stages
            .iter()
            .map(|(stage, mean)| (stage.name().to_owned(), *mean))
            .collect(),
        between_updates: recent.between_updates.map(spread),
        lanes: FrameLane::ALL
            .into_iter()
            // Ordinary play times GPU passes on few frames, so their means would mislead; the
            // report lists the last timed frame's passes instead.
            .filter(|lane| *lane != FrameLane::Gpu)
            .map(|lane| LaneStages {
                name: lane.name().to_owned(),
                stages: recent
                    .stage_means
                    .rows(lane)
                    .into_iter()
                    .map(|row| StageRow {
                        name: row.name.to_owned(),
                        depth: row.depth,
                        mean: row.mean,
                    })
                    .collect(),
                unattributed: recent.stage_means.unattributed(lane),
            })
            .collect(),
    }
}

/// The slowest passes, then the opaque world pass if it was timed but is not among them.
fn reported_gpu_passes(frame: &GpuFrameTimes) -> Vec<(RuntimeStage, Duration)> {
    let mut passes: Vec<_> = top_gpu_passes(frame.iter()).into_iter().flatten().collect();
    if let Some(opaque) = frame.get(RuntimeStage::GpuOpaque)
        && passes
            .iter()
            .all(|(stage, _)| *stage != RuntimeStage::GpuOpaque)
    {
        passes.push((RuntimeStage::GpuOpaque, opaque));
    }
    passes
}

fn recent(profiler: &RuntimeStageProfiler) -> Option<Recent> {
    let recent = profiler.recent_performance()?;
    let frames = recent.frames?;
    let frame_map = frame_map(&recent);
    let named = |(stage, elapsed): (RuntimeStage, Duration)| (stage.name().to_owned(), elapsed);
    let replay = |counts: render_scene::ReplayCounts| ReplayCounts {
        hits: counts.hits,
        misses: counts.misses,
    };
    Some(Recent {
        fast_replay: replay(recent.fast_replay),
        raw_hal: replay(recent.raw_hal),
        menus_only: recent.context == render_model::FrameRateContext::Menus,
        menus: recent.menus.map(|menus| MenuFrames {
            covered: menus.covered,
            average_fps: menus.intervals.average_fps,
            one_percent_low_fps: menus.intervals.one_percent_low_fps,
            frame: times(menus.intervals.times),
        }),
        covered: recent.covered,
        average_fps: frames.average_fps,
        one_percent_low_fps: frames.one_percent_low_fps,
        frame: times(frames.times),
        main: recent.main.map(times),
        render: recent.render.map(times),
        gpu: recent.gpu.map(times),
        slowest_stages: recent.slowest_stages.into_iter().map(named).collect(),
        gpu_passes: profiler.latest_pass_frame().map_or_else(Vec::new, |frame| {
            reported_gpu_passes(&frame).into_iter().map(named).collect()
        }),
        slow_frames: recent.slow_frames.slow,
        hitches: recent.slow_frames.hitches,
        hard_hitches: recent.slow_frames.hard_hitches,
        hard_hitch_means: recent.hard_hitch_means.map(|means| HardHitchMeans {
            main: means.main,
            between_updates: means.between_updates,
            surface_wait: means.surface_wait,
            slowest_stages: means.slowest_stages.into_iter().map(named).collect(),
            stages_after_main: means.stages_after_main.into_iter().map(named).collect(),
        }),
        ui_publications: recent.ui_publications,
        frame_map,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use launcher::menu::{MenuAction, settings_support::SupportAction};
    use std::sync::Mutex;

    #[test]
    fn report_prefers_configured_depth_and_tracks_withdrawal() {
        let mut world = World::new();
        world.spawn((
            PrimaryWindow,
            Window {
                present_mode: bevy::window::PresentMode::Immediate,
                desired_maximum_frame_latency: std::num::NonZeroU32::new(2),
                ..default()
            },
        ));
        let depth = SurfaceLatency::default();
        world.insert_resource(depth.clone());
        for (configured, expected) in [(0, 2), (1, 1), (3, 3), (2, 2)] {
            depth
                .0
                .store(configured, std::sync::atomic::Ordering::Relaxed);
            assert_eq!(display(&mut world).frame_latency, Some(expected));
        }
    }

    /// An Auto launch; the report never reads it.
    fn renderer_state() -> launcher::menu::settings_options::restart::RendererState {
        launcher::menu::settings_options::restart::RendererState::new(
            launcher::graphics_backend::Backend::Vulkan,
            None,
            0,
            false,
        )
    }

    /// Builds the report systems with a captured clipboard, and `menu` when given.
    fn report_app(menu: Option<MenuRuntime>) -> (App, Arc<Mutex<Vec<String>>>) {
        bevy::tasks::IoTaskPool::get_or_init(bevy::tasks::TaskPool::new);
        let copied = Arc::new(Mutex::new(Vec::new()));
        let writer = Arc::clone(&copied);
        let mut app = App::new();
        app.insert_resource(MenuClipboard::with_access(
            |_| None,
            move |text| {
                writer.lock().unwrap().push(text);
                true
            },
        ))
        .insert_resource(UiRuntimeResource(client_ui::ui_runtime::UiRuntime::new(1)));
        if let Some(menu) = menu {
            app.insert_resource(menu);
        }
        configure(&mut app);
        (app, copied)
    }

    /// Drives completion through the same Last schedule as a live copy.
    fn await_notice(app: &mut App) {
        test_time::eventually("performance report result", || {
            app.update();
            app.world()
                .get_resource::<MenuRuntime>()
                .is_some_and(MenuRuntime::dialog_open)
                || !app
                    .world()
                    .resource::<UiRuntimeResource>()
                    .chat()
                    .messages()
                    .is_empty()
        });
    }

    #[test]
    fn a_request_copies_one_report_and_confirms_in_chat() {
        let (mut app, copied) = report_app(None);
        app.update();
        assert!(copied.lock().unwrap().is_empty());
        *app.world_mut().resource_mut::<ReportRequest>() = ReportRequest::Keyboard;
        app.update();
        await_notice(&mut app);
        let copied = copied.lock().unwrap();
        assert_eq!(copied.len(), 1);
        assert!(copied[0].contains(env!("CARGO_PKG_VERSION")));
        let ui = app.world().resource::<UiRuntimeResource>();
        let messages = ui.chat().messages();
        assert_eq!(messages.len(), 1);
        assert_eq!(
            messages[0].message.as_ref(),
            "[Debug] Performance report copied to the clipboard"
        );
    }

<<<<<<< ours
    /// A keyboard copy on a touch device still uses the debug chat line alone.
    #[test]
    fn keyboard_copy_does_not_trigger_the_gem_toast() {
        use client_shell::ui_resources::UiPresentationResource;

        let mut menu = MenuRuntime::new(false, 2, "Player".into());
        menu.set_session_option(SettingId::HideChat, Some(1));
        let (mut app, _) = report_app(Some(menu));
        let mut view = client_ui::test_support::mini_hud_presentation();
        view.enable_touch_controls(true);
        app.insert_resource(UiPresentationResource(Box::new(view)));
        *app.world_mut().resource_mut::<ReportRequest>() = ReportRequest::Keyboard;
        app.update();
        let ui = app.world().resource::<UiRuntimeResource>();
        assert_eq!(ui.chat().messages().len(), 1);
        assert!(ui.hud().toasts().is_empty());
=======
    #[test]
    fn two_copies_share_one_machine_probe() {
        let (mut app, copied) = report_app(None);
        for count in 1..=2 {
            app.world_mut().resource_mut::<ReportRequest>().0 = true;
            test_time::eventually("clipboard write", || {
                app.update();
                copied.lock().unwrap().len() == count
            });
        }
        assert_eq!(copied.lock().unwrap().len(), 2);
        assert_eq!(PROBES.load(std::sync::atomic::Ordering::Relaxed), 1);
    }

    #[test]
    fn a_pending_writer_leaves_frames_free_and_delays_confirmation() {
        let (mut app, _) = report_app(None);
        let (release, wait) = crossbeam_channel::bounded(1);
        let (started, writing) = crossbeam_channel::bounded(1);
        let main = std::thread::current().id();
        app.insert_resource(MenuClipboard::with_access(
            |_| None,
            move |_| {
                started.send(()).unwrap();
                std::thread::current().id() != main && wait.recv().is_ok()
            },
        ));
        app.world_mut().resource_mut::<ReportRequest>().0 = true;
        app.update();
        test_time::eventually("background clipboard write", || writing.try_recv().is_ok());
        app.update();
        assert!(
            app.world()
                .resource::<UiRuntimeResource>()
                .chat()
                .messages()
                .is_empty()
        );
        release.send(()).unwrap();
        await_notice(&mut app);
        assert!(
            app.world()
                .resource::<UiRuntimeResource>()
                .chat()
                .messages()[0]
                .message
                .ends_with(COPIED)
        );
>>>>>>> theirs
    }

    /// Bevy's mode alone mislabels both macOS fullscreen settings.
    #[test]
    fn the_window_mode_follows_native_state_only_on_macos() {
        use bevy::window::{MonitorSelection, VideoModeSelection};
        let monitor = MonitorSelection::Current;
        let windowed = Some(WindowMode::Windowed);
        let borderless = Some(WindowMode::BorderlessFullscreen(monitor));
        let exclusive = Some(WindowMode::Fullscreen(monitor, VideoModeSelection::Current));
        for (mode, in_place, space, macos, elsewhere) in [
            (None, false, false, "no window", "no window"),
            (windowed, false, false, "windowed", "windowed"),
            (windowed, true, false, "borderless fullscreen", "windowed"),
            (windowed, false, true, "fullscreen", "windowed"),
            (
                borderless,
                false,
                false,
                "fullscreen",
                "borderless fullscreen",
            ),
            (
                borderless,
                false,
                true,
                "fullscreen",
                "borderless fullscreen",
            ),
            (
                exclusive,
                false,
                true,
                "exclusive fullscreen",
                "exclusive fullscreen",
            ),
        ] {
            for (is_macos, expected) in [(true, macos), (false, elsewhere)] {
                assert_eq!(
                    window_mode(mode, in_place, space, is_macos),
                    expected,
                    "{mode:?}, in place {in_place}, space {space}, macOS {is_macos}"
                );
            }
        }
    }

    /// A report must name the size actually drawn, not only the saved maximum.
    #[test]
    fn the_report_separates_the_dynamic_size_from_its_maximum() {
        let mut world = World::new();
        let mut user = ui::UserSettings::default();
        user.video.render_scale_percent = 90;
        let mut saved = client_state::RuntimeSettings::default();
        saved.replace_user_settings(user);
        world.insert_resource(saved);
        for (live, expected) in [(None, (90, None)), (Some(65), (65, Some(90)))] {
            world.insert_resource(dynamic_resolution::LiveRenderScale(live));
            let settings = settings(&mut world);
            assert_eq!(settings.render_scale_percent, Some(expected.0));
            assert_eq!(settings.dynamic_render_scale_maximum, expected.1);
        }
    }

    /// Chat is hidden behind the settings screen, so its button confirms with a notice.
    #[test]
    fn the_settings_button_copies_and_confirms_with_a_notice() {
        let (mut app, copied) = report_app(Some(MenuRuntime::new(true, 2, "Player".into())));
        app.world_mut()
            .resource_mut::<MenuRuntime>()
            .activate(MenuAction::SettingsSupport(
                SupportAction::CopyPerformanceReport,
            ));
        app.update();
        await_notice(&mut app);
        let copied = copied.lock().unwrap();
        assert_eq!(copied.len(), 1);
        assert!(copied[0].contains(env!("CARGO_PKG_VERSION")));
        let menu = app.world().resource::<MenuRuntime>();
        assert!(menu.dialog_open());
        assert_eq!(menu.view().message.as_deref(), Some(COPIED));
        assert!(
            app.world()
                .resource::<UiRuntimeResource>()
                .chat()
                .messages()
                .is_empty()
        );
    }

    /// A rejected clipboard write must be visible while Settings covers chat.
    #[test]
    fn failed_settings_copy_shows_a_failure_notice() {
        let (mut app, _) = report_app(Some(MenuRuntime::new(true, 2, "Player".into())));
        app.insert_resource(MenuClipboard::with_access(|_| None, |_| false));
        app.world_mut()
            .resource_mut::<MenuRuntime>()
            .activate(MenuAction::SettingsSupport(
                SupportAction::CopyPerformanceReport,
            ));
        await_notice(&mut app);
        let menu = app.world().resource::<MenuRuntime>();
        assert!(menu.dialog_open());
        assert_eq!(menu.view().message.as_deref(), Some(NOT_COPIED));
    }

    /// Platforms without a clipboard must not claim the report was copied.
    #[test]
    fn a_failed_copy_is_reported_as_a_failure() {
        let (mut app, _) = report_app(None);
        app.insert_resource(MenuClipboard::with_access(|_| None, |_| false));
<<<<<<< ours
        *app.world_mut().resource_mut::<ReportRequest>() = ReportRequest::Keyboard;
        app.update();
=======
        app.world_mut().resource_mut::<ReportRequest>().0 = true;
        await_notice(&mut app);
>>>>>>> theirs
        let ui = app.world().resource::<UiRuntimeResource>();
        let messages = ui.chat().messages();
        assert_eq!(messages.len(), 1);
        assert_eq!(
            messages[0].message.as_ref(),
            "[Debug] Could not copy the performance report to the clipboard"
        );
    }

    #[test]
    fn sampled_frames_adapters_and_limits_reach_the_report() {
        let (mut app, _) = report_app(None);
        let info = wgpu::AdapterInfo {
            name: "WARP".into(),
            driver: "10.0.26100.1".into(),
            vendor: 0x1414,
            device: 0x8c,
            ..wgpu::AdapterInfo::new(wgpu::DeviceType::Cpu, wgpu::Backend::Dx12)
        };
        let profiler = RuntimeStageProfiler::for_gameplay(false, None);
        profiler.begin_frame(true, false);
        profiler.begin_frame(true, false);
        app.insert_resource(profiler)
            .insert_resource(crate::app::RendererSelection {
                adapters: vec![info.clone()],
                chosen: info,
                reason: "Renderer API: requested Auto; used as a last resort despite its driver \
                         rule: Intel(R) UHD Graphics 620 (Dx12): Intel drivers older than \
                         31.0.101.3430 are avoided; skipped Intel(R) UHD Graphics 620 (Vulkan)"
                    .into(),
                state: renderer_state(),
            })
            .insert_resource(crate::present_mode::DisplayRefresh(
                render_model::DisplayTiming {
                    refresh: render_model::FrameRate::from_hz(144),
                    ..default()
                },
            ));
        app.world_mut().spawn((
            Window {
                present_mode: bevy::window::PresentMode::Fifo,
                ..default()
            },
            PrimaryWindow,
        ));
        let text = sample(app.world_mut()).text(None);
        for expected in [
            "- WARP | Dx12 | Cpu | PCI 0x1414/0x008c | driver 10.0.26100.1\n",
            "; used as a last resort despite its driver rule: Intel(R) UHD Graphics 620 (Dx12): \
             Intel drivers older than 31.0.101.3430 are avoided; \
             skipped Intel(R) UHD Graphics 620 (Vulkan)\n",
            "Refresh rate: 144.00 Hz",
            "Present mode: Fifo",
            "Frame cap: 144 FPS\n",
            "Frame: ",
            "[Bottleneck]\nSoftware rendering\n",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
        }
    }

    /// Slower passes once pushed the opaque world pass off the line.
    #[test]
    fn the_opaque_gpu_pass_is_always_listed_once_and_metal_marks_overlap() {
        use RuntimeStage::{GpuFrame, GpuHand, GpuOpaque, GpuTransparent, GpuUi};
        const PLAIN: &str = "GPU passes (last timed frame)";
        const METAL: &str = "GPU passes (last timed frame, overlapping on Metal)";
        let fourth = [
            (GpuFrame, 16),
            (GpuUi, 14),
            (GpuHand, 12),
            (GpuTransparent, 11),
            (GpuOpaque, 9),
        ];
        let second = [
            (GpuFrame, 16),
            (GpuUi, 14),
            (GpuHand, 8),
            (GpuTransparent, 7),
            (GpuOpaque, 9),
        ];
        let fourth_line =
            "gpu_ui 14.00 ms, gpu_hand 12.00 ms, gpu_transparent 11.00 ms, gpu_opaque 9.00 ms";
        let second_line = "gpu_ui 14.00 ms, gpu_opaque 9.00 ms, gpu_hand 8.00 ms";
        let untimed_line = "gpu_ui 14.00 ms, gpu_hand 12.00 ms, gpu_transparent 11.00 ms";
        for (backend, passes, heading, expected) in [
            (wgpu::Backend::Metal, &fourth[..], METAL, fourth_line),
            (wgpu::Backend::Metal, &second[..], METAL, second_line),
            (wgpu::Backend::Vulkan, &fourth[..], PLAIN, fourth_line),
            (wgpu::Backend::Dx12, &second[..], PLAIN, second_line),
            (wgpu::Backend::Dx12, &fourth[..4], PLAIN, untimed_line),
        ] {
            let profiler = RuntimeStageProfiler::for_gameplay(false, None);
            profiler.begin_frame(true, false);
            profiler.begin_frame(true, false);
            // One tick is a millisecond, and every pass starts on the first.
            profiler.record_gpu_frame(&render_scene::gpu_times::decode_spans(
                passes.iter().map(|&(stage, millis)| (stage, 1, 1 + millis)),
                1e6,
                false,
            ));
            let info = wgpu::AdapterInfo::new(wgpu::DeviceType::IntegratedGpu, backend);
            let mut world = World::new();
            world.insert_resource(profiler);
            world.insert_resource(crate::app::RendererSelection {
                adapters: vec![info.clone()],
                chosen: info,
                reason: String::new(),
                state: renderer_state(),
            });
            let text = sample(&mut world).text(None);
            let expected = format!("\n{heading}: {expected}\n");
            assert!(text.contains(&expected), "missing {expected:?} in:\n{text}");
        }
    }

    /// Turning the VRR setting off must not print an undetected display as confirmed inactive.
    #[test]
    fn an_undetected_vrr_state_and_a_driver_cap_are_named() {
        let mut world = World::new();
        let profiler = RuntimeStageProfiler::for_gameplay(false, None);
        profiler.begin_frame(true, false);
        profiler.begin_frame(true, false);
        world.insert_resource(profiler);
        world.insert_resource(crate::present_mode::DisplayRefresh(
            render_model::DisplayTiming {
                refresh: render_model::FrameRate::from_hz(165),
                vrr: render_model::VrrStatus::Unknown,
            },
        ));
        world.insert_resource(crate::frame_pacing::refresh_cap::tests::held_watch(165));
        for (preference, setting) in [
            (render_api::VrrPreference::Off, "Off"),
            (render_api::VrrPreference::On, "On"),
        ] {
            let mut user = ui::UserSettings::default();
            user.video.vrr = preference;
            let mut saved = client_state::RuntimeSettings::default();
            saved.replace_user_settings(user);
            world.insert_resource(saved);
            let text = sample(&mut world).text(None);
            for expected in [
                format!("| VRR: not detected (setting {setting})\n"),
                "[Bottleneck]\nDisplay/driver-capped (".to_owned(),
            ] {
                assert!(text.contains(&expected), "missing {expected:?} in:\n{text}");
            }
        }
    }

    /// The map comes from the profiler's own stage table, including work no stage names.
    #[test]
    fn profiled_stages_reach_the_frame_map() {
        let profiler = RuntimeStageProfiler::for_gameplay(false, None);
        // Makes any measurable frame a hard hitch.
        profiler.set_frame_interval(Duration::from_nanos(1));
        profiler.begin_frame(true, false);
        profiler.mark_simulation_tick();
        profiler.record_ui_publication(render_model::UiPublication::Built(
            render_model::UiRebuildCause::PlayerState.into(),
        ));
        for (stage, millis) in [
            (RuntimeStage::ActorAnimation, 2),
            (RuntimeStage::ActorPublication, 3),
            (RuntimeStage::ActorPoseSampling, 1),
            (RuntimeStage::ActorBodySampling, 2),
            (RuntimeStage::ActorEquipment, 3),
            (RuntimeStage::ActorEffects, 1),
            (RuntimeStage::ActorAttachments, 1),
            (RuntimeStage::ActorPreparation, 6),
            (RuntimeStage::UpdateGameplay, 1),
            (RuntimeStage::MainUpdate, 10),
            (RuntimeStage::MainFrame, 12),
            (RuntimeStage::SurfacePreparation, 7),
            (RuntimeStage::RenderSubmission, 3),
            (RuntimeStage::RenderFrame, 5),
            (RuntimeStage::RenderTail, 4),
            (RuntimeStage::RenderPresent, 2),
            (RuntimeStage::RenderSubmit, 1),
        ] {
            profiler.record(
                stage,
                std::time::Instant::now(),
                Duration::from_millis(millis),
            );
        }
        profiler.begin_frame(true, false);
        let mut world = World::new();
        world.insert_resource(profiler);
        let text = sample(&mut world).text(None);
        for expected in [
            "Render thread: 9.00 ms median | 9.00 ms p99",
            "Main (non-tick): none | Main (tick): 12.00 ms median / 12.00 ms p99 / 12.00 ms mean (1 frames)\n",
            "Tick stages (mean per tick): main_update 10.000 ms, actor_preparation 6.000 ms",
            "Main stages (mean per frame)\n\
             - main_update 10.00 ms\n\
             \x20 - actor_preparation 6.00 ms\n\
             \x20   - actor_equipment 3.00 ms\n\
             \x20   - actor_body_sampling 2.00 ms\n\
             \x20     - actor_pose_sampling 1.00 ms\n\
             \x20   - actor_effects 1.00 ms\n\
             \x20     - actor_attachments 1.00 ms\n\
             \x20 - actor_publication 3.00 ms\n\
             \x20   - actor_animation 2.00 ms\n\
             \x20 - update_gameplay 1.00 ms\n\
             - unattributed 2.00 ms\n",
            "Render stages (mean per frame)\n\
             - render_tail 4.00 ms\n\
             \x20 - render_present 2.00 ms\n\
             \x20 - render_submit 1.00 ms\n\
             - render_submission 3.00 ms\n\
             - unattributed 2.00 ms\n",
            "HUD publication: 1 built / 0 repeated / 0 pose-only (top rebuild causes: player_state 1)\n",
            " | surface wait 7.00 ms\n",
            "Stages after main ended (mean per hard hitch): render_tail 4.00 ms, \
             render_submission 3.00 ms, render_present 2.00 ms, render_submit 1.00 ms\n",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
        }
    }

    #[test]
    fn archive_shader_packs_keep_their_name_through_redaction() {
        let video = ui::VideoSettings {
            render_mode: ui::RenderMode::ShaderPack,
            shader_pack: Some("BSL_v8.2.09.zip".into()),
            ..default()
        };
        let report = PerformanceReport {
            settings: Settings {
                renderer: renderer(&video, None),
                ..default()
            },
            ..default()
        };
        assert!(
            report
                .text(None)
                .contains("shaderpack | shader pack BSL_v8.2.09 (idle)")
        );
    }
}
