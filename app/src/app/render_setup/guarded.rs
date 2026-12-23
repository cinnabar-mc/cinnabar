//! Collects guarded adapter probes before creating the best available renderer.

use std::{
    path::Path,
    sync::{Arc, Mutex, PoisonError},
};

use super::device::{
    backends, dxc_failed, flags, force_fallback, identity, instance, log, meets_requirements,
    request_device, requested_adapter_name,
};
use super::selection::{
    Candidate, VideoFallback, driver_skip, matches_request, probe_backend, rank, summary, try_apis,
    try_candidates, with_recovery, with_video_fallback,
};
use crate::runtime::shutdown::FatalError;
use anyhow::{Context, Result};
use bevy::{
    app::OnAppExitSystems,
    prelude::{
        App, AppExit, Commands, IntoScheduleConfigs, Last, Local, MessageReader, Res, ResMut,
        Resource, Update, resource_exists,
    },
    render::{
        RenderPlugin,
        error_handler::ErrorType,
        renderer::{RenderAdapter, RenderAdapterInfo, RenderDevice, RenderInstance, RenderQueue},
        settings::{RenderCreation, WgpuSettings},
    },
};
use launcher::graphics_backend::{Backend, Platform, candidates};
use launcher_host::renderer_startup::StartupGuard;

/// The startup guard and the worker, if any, that is saving the working renderer with it.
#[derive(Resource)]
struct RendererGuard {
    guard: Arc<Mutex<StartupGuard>>,
    saving: Option<std::thread::JoinHandle<()>>,
}

impl RendererGuard {
    fn new(guard: StartupGuard) -> Self {
        Self {
            guard: Arc::new(Mutex::new(guard)),
            saving: None,
        }
    }

    /// Runs `change` after any background save, so cancellation never overtakes a success.
    fn settled<T>(&mut self, change: impl FnOnce(&mut StartupGuard) -> T) -> T {
        if let Some(worker) = self.saving.take() {
            let _ = worker.join();
        }
        change(&mut self.guard.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// The adapters startup found and the one it settled on.
#[derive(Resource, Clone, Debug)]
pub(crate) struct RendererSelection {
    /// Every adapter of every probed API, including incompatible ones.
    pub adapters: Vec<wgpu::AdapterInfo>,
    pub chosen: wgpu::AdapterInfo,
    /// The requested API, the API in use, why, and the drivers Auto skipped.
    pub reason: String,
}

/// Adds an entry once, since a retry probes the same API again.
fn list_once<T: PartialEq>(listed: &mut Vec<T>, entry: T) {
    if !listed.contains(&entry) {
        listed.push(entry);
    }
}

/// Applies explicit overrides, platform defaults and crash recovery before device creation.
pub(super) fn render_plugin(
    app: &mut App,
    root: &Path,
    video: Option<Backend>,
    graphics_api_revision: u64,
    settings: WgpuSettings,
) -> Result<RenderPlugin> {
    let mut guard = StartupGuard::open(root)?;
    guard.refresh_settings(graphics_api_revision, video.is_some())?;
    if let Some(previous) = &guard.interrupted {
        log(format_args!("Renderer startup interrupted: {previous:?}"));
    }
    // Only Windows has a bundled DXC location; DX12 runs nowhere else.
    if let (wgpu::Dx12Compiler::Fxc, Some(dxc)) = (
        &settings.dx12_shader_compiler,
        render::device_settings::bundled_dxc(),
    ) {
        if dxc.is_file() {
            log(format_args!(
                "Renderer DX12 shader compiler: FXC, as WGPU_DX12_COMPILER requests"
            ));
        } else {
            log(format_args!(
                "Renderer DX12 shader compiler: FXC, since {} is missing",
                dxc.display()
            ));
        }
    }
    // Every probe shares it, so DXC that fails to load is logged once and later probes use FXC.
    let dx12_shader_compiler = std::cell::RefCell::new(settings.dx12_shader_compiler.clone());
    let platform = Platform::current();
    let supported: Vec<_> = backends(wgpu::Instance::enabled_backend_features())
        .into_iter()
        .filter(|backend| platform.backends().contains(backend))
        .collect();
    let environment =
        std::env::var_os("WGPU_BACKEND").map(|_| backends(settings.backends.unwrap_or_default()));
    if environment.is_some() {
        guard.use_environment_override();
    }
    let defaults = platform.automatic_backends();
    let requested_name = requested_adapter_name(&settings);
    let software = force_fallback(&settings);
    let crashed = guard.recovery.crashed_choice();
    let automatic = candidates(defaults, &supported, None, None, &[]);
    let listed = std::cell::RefCell::new(Vec::<wgpu::AdapterInfo>::new());
    let skipped = std::cell::RefCell::new(Vec::<String>::new());
    let ((creation, chosen, info), fallback) = with_video_fallback(
        environment.is_some(),
        video,
        crashed,
        &automatic,
        |video, excluded| {
            let explicit = environment.is_some() || video.is_some();
            let allowed = candidates(
                defaults,
                &supported,
                environment.as_deref(),
                video,
                excluded,
            );
            with_recovery(&mut guard, &allowed, explicit, |guard| {
                let failed = guard.recovery.failed_backends();
                let order = candidates(&allowed, &allowed, environment.as_deref(), video, failed);
                log(format_args!(
                    "Renderer trying {order:?} (allowed {allowed:?}; excluded after renderer failures: {failed:?})"
                ));
                let mut failures = Vec::new();
                try_apis(platform, &order, |apis| {
                let mut adapters = Vec::new();
                for &backend in apis {
                    let found = probe_backend(guard, backend, explicit, || {
                        let compiler = dx12_shader_compiler.borrow().clone();
                        log(format_args!(
                            "Renderer probing {backend:?}; DX12 shader compiler: {compiler:?}"
                        ));
                        let create = |compiler| backend_instance(app, backend, &settings, compiler);
                        let mut instance = create(compiler.clone());
                        if dxc_failed(backend, &compiler, &instance) {
                            log(format_args!(
                                "Renderer could not load DX12 with {compiler:?}; using FXC"
                            ));
                            *dx12_shader_compiler.borrow_mut() = wgpu::Dx12Compiler::Fxc;
                            instance = create(wgpu::Dx12Compiler::Fxc);
                        }
                        let mut native =
                            bevy::tasks::block_on(instance.enumerate_adapters(flags(backend)));
                        let current = dx12_shader_compiler.borrow().clone();
                        if let Some(legacy) = render::device_settings::adapter_requiring_fxc(
                            &current,
                            native.iter().map(wgpu::Adapter::get_info),
                        ) {
                            log(format_args!(
                                "Renderer DX12 shader compiler: FXC, since {} driver {} loses the device with DXC",
                                legacy.name, legacy.driver
                            ));
                            *dx12_shader_compiler.borrow_mut() = wgpu::Dx12Compiler::Fxc;
                            instance = create(wgpu::Dx12Compiler::Fxc);
                            native =
                                bevy::tasks::block_on(instance.enumerate_adapters(flags(backend)));
                        }
                        let mut found = Vec::new();
                        for adapter in native {
                            list_once(&mut listed.borrow_mut(), adapter.get_info());
                            if let Err(error) = meets_requirements(&adapter) {
                                failures.push(format!(
                                    "{} ({backend:?}): {error:#}",
                                    adapter.get_info().name
                                ));
                                log(format_args!(
                                    "Renderer skipping incompatible adapter {:?}: {error:#}",
                                    adapter.get_info()
                                ));
                                continue;
                            }
                            let candidate = Candidate {
                                backend,
                                identity: identity(&adapter),
                                device_type: adapter.get_info().device_type,
                                native: (instance.clone(), adapter),
                            };
                            if !matches_request(&candidate, requested_name.as_deref(), software) {
                                continue;
                            }
                            if let Some(skip) = driver_skip(&candidate, platform, explicit) {
                                log(format_args!(
                                    "Renderer skipping driver {}: {skip}",
                                    candidate.identity.driver_version
                                ));
                                list_once(&mut skipped.borrow_mut(), skip.clone());
                                failures.push(skip);
                                continue;
                            }
                            found.push(candidate);
                        }
                        Ok(found)
                    });
                    match found {
                        Ok(found) => adapters.extend(found),
                        Err(error) => {
                            failures.push(format!("{backend:?}: {error:#}"));
                            log(format_args!("Renderer {backend:?} probe failed: {error:#}"));
                        }
                    }
                }
                rank(&mut adapters, platform, settings.power_preference);
                try_candidates(adapters, guard, explicit, |candidate| {
                    let backend = candidate.backend;
                    let compiler = dx12_shader_compiler.borrow().clone();
                    let (instance, adapter) = fxc_on_warp(app, &settings, &compiler, candidate)?;
                    let info = adapter.get_info();
                    if backend == Backend::Dx12 {
                        let fxc = matches!(compiler, wgpu::Dx12Compiler::Fxc)
                            || render::device_settings::software_adapter_requires_fxc(
                                &compiler,
                                &info,
                            );
                        log(format_args!(
                            "{} {}",
                            render_api::DX12_COMPILER_LOG,
                            if fxc { "fxc" } else { "dxc" }
                        ));
                    }
                    bevy::tasks::block_on(create_renderer(instance, adapter, &settings))
                        .map(|creation| (creation, backend, info))
                })
                })
                .with_context(|| {
                    if failures.is_empty() {
                        "No compatible graphics adapter could be initialized".to_owned()
                    } else {
                        format!(
                            "No usable graphics adapter: {}",
                            failures.join("; ")
                        )
                    }
                })
            })
        },
    )?;
    let reason = summary(
        environment.as_deref(),
        video,
        chosen,
        fallback.as_ref(),
        &skipped.into_inner(),
    );
    log(format_args!("{reason}"));
    app.insert_resource(RendererSelection {
        adapters: listed.into_inner(),
        chosen: info,
        reason,
    });
    install_guard(app, guard);
    if let Some(fallback) = fallback {
        install_notice(app, notice(&fallback, chosen, platform));
    } else if environment.is_none() {
        install_choice_recovery(app, video, platform);
    }
    Ok(RenderPlugin {
        render_creation: creation,
        synchronous_pipeline_compilation: false,
        ..Default::default()
    })
}

/// Builds one API's instance on the display winit opened, so surfaces share its connection.
fn backend_instance(
    app: &App,
    backend: Backend,
    settings: &WgpuSettings,
    compiler: wgpu::Dx12Compiler,
) -> wgpu::Instance {
    let display = app
        .world()
        .get_resource::<bevy::winit::DisplayHandleWrapper>()
        .map(|display| Box::new(display.0.clone()) as Box<dyn wgpu::wgt::WgpuHasDisplayHandle>);
    instance(backend, settings, compiler, display)
}

/// Returns the candidate's instance and adapter, first rebuilding the instance with FXC and
/// finding the same adapter again when the candidate is WARP, which faults compiling DXC's output.
fn fxc_on_warp(
    app: &App,
    settings: &WgpuSettings,
    compiler: &wgpu::Dx12Compiler,
    candidate: Candidate<(wgpu::Instance, wgpu::Adapter)>,
) -> Result<(wgpu::Instance, wgpu::Adapter)> {
    let (instance, adapter) = candidate.native;
    let info = adapter.get_info();
    if !render::device_settings::software_adapter_requires_fxc(compiler, &info) {
        return Ok((instance, adapter));
    }
    log(format_args!(
        "Renderer DX12 shader compiler: FXC, since {} faults compiling DXC's output",
        info.name
    ));
    drop((adapter, instance));
    let instance = backend_instance(app, candidate.backend, settings, wgpu::Dx12Compiler::Fxc);
    let adapter = bevy::tasks::block_on(instance.enumerate_adapters(flags(candidate.backend)))
        .into_iter()
        .find(|rebuilt| identity(rebuilt) == candidate.identity)
        .with_context(|| format!("{} is missing after rebuilding DX12 with FXC", info.name))?;
    Ok((instance, adapter))
}

/// A failed saved Graphics API, shown once the menu is on screen.
#[derive(Resource)]
struct FallbackNotice(String);

/// Tells the player which API replaced their saved choice and why.
fn notice(fallback: &VideoFallback, chosen: Backend, platform: Platform) -> String {
    launcher::graphics_backend::fallback_notice(
        fallback.requested,
        chosen,
        platform,
        &fallback.reason,
    )
}

/// Queues the fallback notice for the menu.
fn install_notice(app: &mut App, message: String) {
    app.insert_resource(FallbackNotice(message)).add_systems(
        Update,
        show_fallback_notice.run_if(resource_exists::<FallbackNotice>),
    );
}

/// Opens the notice once the menu is visible and no other dialog would be replaced.
fn show_fallback_notice(
    mut commands: Commands,
    notice: Res<FallbackNotice>,
    menu: Option<ResMut<client_shell::menu::MenuRuntime>>,
) {
    if let Some(mut menu) = menu.filter(|menu| menu.is_visible() && !menu.dialog_open()) {
        menu.show_notice(&notice.0);
        commands.remove_resource::<FallbackNotice>();
    }
}

/// Tracks presentation and device loss before cancelling controlled exits during teardown.
fn install_guard(app: &mut App, guard: StartupGuard) {
    app.insert_resource(RendererGuard::new(guard))
        .add_systems(Update, (mark_presented, record_device_loss).chain())
        .add_systems(Last, cancel_on_exit.in_set(OnAppExitSystems));
}

/// Persists confirmed device loss before orderly shutdown clears a pending startup.
fn record_device_loss(
    failure: Option<Res<render::GpuFailure>>,
    mut guard: ResMut<RendererGuard>,
    mut recorded: Local<bool>,
) {
    if *recorded || !failure.is_some_and(|failure| failure.is_device_lost()) {
        return;
    }
    *recorded = true;
    if let Err(error) = guard.settled(StartupGuard::device_lost) {
        log(format_args!(
            "Renderer could not save device-loss recovery: {error:#}"
        ));
    }
}

/// Watches a saved Video choice, or Auto on Android, for driver failures that appear only after
/// selection. Auto elsewhere keeps its API unless the device is lost.
fn install_choice_recovery(app: &mut App, video: Option<Backend>, platform: Platform) {
    if video.is_none() && platform != Platform::Android {
        return;
    }
    app.add_systems(
        Last,
        record_rejected_choice
            .in_set(OnAppExitSystems)
            .before(cancel_on_exit),
    );
}

/// Persists an API the driver rejected, so the next launch tries another.
/// A failed swap can still complete its GPU work during startup. Other validation errors and
/// render-thread panics count only before the first completed frame.
fn record_rejected_choice(
    mut exits: MessageReader<AppExit>,
    failure: Option<Res<render::GpuFailure>>,
    session_failure: Option<Res<FatalError>>,
    feedback: Res<render_scene::startup_presentation::StartupPresentation>,
    mut guard: ResMut<RendererGuard>,
) {
    if !exits.read().any(AppExit::is_error) {
        return;
    }
    let rejected = match failure.as_deref().and_then(render::GpuFailure::kind) {
        Some(ErrorType::Internal) => true,
        Some(ErrorType::Validation) => {
            !feedback.has_presented()
                || (!feedback.is_complete()
                    && failure.is_some_and(|failure| failure.presentation_failed()))
        }
        Some(ErrorType::DeviceLost | ErrorType::OutOfMemory) => false,
        None => {
            !feedback.has_presented() && session_failure.is_none_or(|failure| failure.0.is_none())
        }
    };
    if rejected && let Err(error) = guard.settled(StartupGuard::device_lost) {
        log(format_args!(
            "Renderer could not save the rejected Graphics API: {error:#}"
        ));
    }
}

/// Cancels this app's pending presentation marker after an orderly pre-loop failure.
pub(super) fn cancel_startup(app: &mut App) {
    if let Some(mut guard) = app.world_mut().get_resource_mut::<RendererGuard>()
        && let Err(error) = guard.settled(StartupGuard::cancel)
    {
        log(format_args!(
            "Renderer could not cancel startup sentinel: {error:#}"
        ));
    }
}

/// Leaves crash recovery untouched when the application requests an orderly shutdown.
fn cancel_on_exit(mut exits: MessageReader<AppExit>, mut guard: ResMut<RendererGuard>) {
    if exits.read().next().is_some()
        && let Err(error) = guard.settled(StartupGuard::cancel)
    {
        log(format_args!(
            "Renderer could not cancel startup sentinel: {error:#}"
        ));
    }
}

/// Builds the renderer from a candidate already guarded by the selection loop.
async fn create_renderer(
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    settings: &WgpuSettings,
) -> Result<RenderCreation> {
    let info = adapter.get_info();
    log(format_args!("Renderer creating device: {info:?}"));
    let started = std::time::Instant::now();
    let (device, queue) = request_device(&adapter, settings).await?;
    if let Some(timing) = render_scene::startup_timing::current() {
        timing.record("device", started.elapsed());
    }
    log(format_args!(
        "Renderer device ready; awaiting first presentation: {info:?}"
    ));
    Ok(RenderCreation::manual(
        RenderDevice::from(device),
        RenderQueue::new(queue),
        RenderAdapterInfo::new(info),
        RenderAdapter::new(adapter),
        RenderInstance::new(instance),
    ))
}

/// Clears the guard after a GPU-completed primary-window presentation. The save syncs files to
/// storage (a full flush on macOS, tens of milliseconds), so it runs on a worker.
fn mark_presented(
    feedback: Res<render_scene::startup_presentation::StartupPresentation>,
    mut guard: ResMut<RendererGuard>,
    mut done: Local<bool>,
) {
    if *done || !feedback.has_presented() {
        return;
    }
    *done = true;
    let elapsed = crate::lifecycle::launched_at().elapsed();
    let shared = Arc::clone(&guard.guard);
    let save = move || {
        let result = shared
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .presented();
        match result {
            Ok(()) => log(format_args!(
                "Renderer first frame completed {:.1} ms after launch; saved working backend and adapter",
                elapsed.as_secs_f64() * 1e3
            )),
            Err(error) => log(format_args!(
                "Renderer could not clear startup sentinel: {error:#}"
            )),
        }
    };
    match std::thread::Builder::new()
        .name("renderer-choice".into())
        .spawn(save.clone())
    {
        Ok(worker) => guard.saving = Some(worker),
        Err(_) => save(),
    }
}

#[cfg(test)]
mod tests;
