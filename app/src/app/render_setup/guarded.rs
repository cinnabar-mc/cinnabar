//! Collects guarded adapter probes before creating the best available renderer.

use std::{
    path::Path,
    sync::{Arc, Mutex, PoisonError},
};

use super::device::{
    backends, draws_to_windows, dxc_failed, flags, force_fallback, identity, instance, log,
    meets_requirements, request_device, requested_adapter_name,
};
use super::selection::{
    Candidate, VideoFallback, eligible, probe_backend, rank, summary, try_candidates,
    with_recovery, with_video_fallback,
};
use anyhow::{Context, Result};
use bevy::{
    app::OnAppExitSystems,
    prelude::{
        App, AppExit, Commands, IntoScheduleConfigs, Last, Local, MessageReader, Res, ResMut,
        Resource, Update, resource_exists,
    },
    render::{
        RenderPlugin,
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
    let defaults = platform.automatic_backends();
    let requested_name = requested_adapter_name(&settings);
    let software = force_fallback(&settings);
    let windowed = app
        .world()
        .contains_resource::<bevy::winit::DisplayHandleWrapper>();
    let crashed = guard.recovery.crashed_choice();
    let automatic = candidates(defaults, &supported, None, None, &[]);
    let ((creation, chosen), fallback) = with_video_fallback(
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
                let mut adapters = Vec::new();
                let mut failures = Vec::new();
                for backend in order {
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
                        if windowed {
                            draws_to_windows(&instance, &native)?;
                        }
                        let mut found = Vec::new();
                        for adapter in native {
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
                            if eligible(
                                &candidate,
                                platform,
                                requested_name.as_deref(),
                                software,
                                explicit,
                            ) {
                                found.push(candidate);
                            }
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
                    bevy::tasks::block_on(create_renderer(instance, adapter, &settings))
                        .map(|creation| (creation, backend))
                })
                .with_context(|| {
                    if failures.is_empty() {
                        "No compatible graphics adapter could be initialized".to_owned()
                    } else {
                        format!(
                            "Graphics adapters lack required capabilities: {}",
                            failures.join("; ")
                        )
                    }
                })
            })
        },
    )?;
    log(format_args!(
        "{}",
        summary(environment.as_deref(), video, chosen, fallback.as_ref())
    ));
    install_guard(app, guard);
    if let Some(fallback) = fallback {
        install_notice(app, notice(&fallback, chosen, platform));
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
        .add_systems(Update, (mark_presented, record_gpu_failure).chain())
        .add_systems(Last, cancel_on_exit.in_set(OnAppExitSystems));
}

/// Persists confirmed device loss, or any failure that kept an explicit API from presenting,
/// before orderly shutdown clears a pending startup.
fn record_gpu_failure(
    failure: Option<Res<render::GpuFailure>>,
    mut guard: ResMut<RendererGuard>,
    mut recorded: Local<bool>,
) {
    let Some(failure) = failure.filter(|failure| !*recorded && failure.message().is_some()) else {
        return;
    };
    *recorded = true;
    let record = if failure.is_device_lost() {
        StartupGuard::device_lost
    } else {
        StartupGuard::explicit_startup_failed
    };
    if let Err(error) = guard.settled(record) {
        log(format_args!(
            "Renderer could not save GPU failure recovery: {error:#}"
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
