//! Collects guarded adapter probes before creating the best available renderer.

use std::{
    path::Path,
    sync::{Arc, Mutex, PoisonError},
};

use super::device::{
    backends, dxc_failed, flags, force_fallback, identity, instance, log, luid, meets_requirements,
    request_device, requested_adapter_name,
};
use super::selection::{
    AutoPolicy, Candidate, ProbedAdapters, VideoFallback, matches_request, probe_backend, rank,
    summary, try_apis, try_candidates, with_recovery, with_video_fallback,
};
use crate::app::startup::world::WorldReady;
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
use launcher::{
    graphics_backend::{Backend, Platform, candidates},
    menu::settings_options::{
        restart::RendererState,
        vulkan_driver::{self, VulkanDriver},
    },
};
use launcher_host::renderer_startup::StartupGuard;
use session_world::FatalError;

/// The startup guard and the worker, if any, that is saving the working renderer with it.
#[derive(Resource)]
struct RendererGuard {
    guard: Arc<Mutex<StartupGuard>>,
    saving: Option<std::thread::JoinHandle<()>>,
    /// The platform whose world pipelines still have to compile before startup is confirmed.
    warmup: Option<Platform>,
}

impl session_scope::ProcessScoped for RendererGuard {}

impl RendererGuard {
    fn new(guard: StartupGuard, warmup: Option<Platform>) -> Self {
        Self {
            guard: Arc::new(Mutex::new(guard)),
            saving: None,
            warmup,
        }
    }

    /// Whether an error may still come from compiling Windows Vulkan's world pipelines.
    fn warming_windows(&self) -> bool {
        self.warmup == Some(Platform::Windows)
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
    /// The requested API, the API in use, why, and which other choices were ruled out.
    pub reason: String,
    /// What Settings needs to tell whether a saved API still waits for a restart.
    pub state: RendererState,
}

impl session_scope::ProcessScoped for RendererSelection {}

/// Adds an adapter once, since a retry probes the same API again.
fn list_adapter(listed: &mut Vec<wgpu::AdapterInfo>, info: wgpu::AdapterInfo) {
    if !listed.contains(&info) {
        listed.push(info);
    }
}

/// Applies explicit overrides, platform defaults and crash recovery before device creation.
pub(super) fn render_plugin(
    app: &mut App,
    root: &Path,
    video: Option<Backend>,
    saved_driver: VulkanDriver,
    graphics_api_revision: u64,
    settings: WgpuSettings,
) -> Result<RenderPlugin> {
    let mut guard = StartupGuard::open(root)?;
    guard.refresh_settings(graphics_api_revision, video.is_some())?;
    if let Some(previous) = &guard.interrupted {
        log(format_args!("Renderer startup interrupted: {previous:?}"));
    }
    // Settings hides the choice where Turnip cannot run, so a saved one cannot apply there either.
    let driver_choice = turnip_available().then_some(saved_driver);
    let driver = driver_choice.unwrap_or_default();
    if driver_choice.is_some() {
        log(format_args!("Renderer Vulkan driver: {}", driver.label()));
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
    let probed = std::cell::RefCell::new(ProbedAdapters::default());
    let policy = std::cell::RefCell::new(AutoPolicy::default());
    let turnip_failure = std::cell::RefCell::new(None::<String>);
    let turnip_failed = |backend, error: &dyn std::fmt::Display| {
        if uses_turnip(backend, driver) {
            turnip_failure.replace(Some(format!("{error:#}")));
        }
    };
    let ((creation, chosen, info, selected), fallback) = with_video_fallback(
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
                policy.borrow_mut().exclude(&allowed, &order);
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
                        let create =
                            |compiler| backend_instance(app, backend, driver, &settings, compiler);
                        let mut instance = create(compiler.clone())?;
                        if dxc_failed(backend, &compiler, &instance) {
                            log(format_args!(
                                "Renderer could not load DX12 with {compiler:?}; using FXC"
                            ));
                            *dx12_shader_compiler.borrow_mut() = wgpu::Dx12Compiler::Fxc;
                            instance = create(wgpu::Dx12Compiler::Fxc)?;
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
                            instance = create(wgpu::Dx12Compiler::Fxc)?;
                            native =
                                bevy::tasks::block_on(instance.enumerate_adapters(flags(backend)));
                        }
                        let mut found = Vec::new();
                        for adapter in native {
                            list_adapter(&mut listed.borrow_mut(), adapter.get_info());
                            if let Err(error) = meets_requirements(&adapter) {
                                let failure =
                                    format!("{} ({backend:?}): {error:#}", adapter.get_info().name);
                                turnip_failed(backend, &failure);
                                policy.borrow_mut().unusable(&failure);
                                failures.push(failure);
                                log(format_args!(
                                    "Renderer skipping incompatible adapter {:?}: {error:#}",
                                    adapter.get_info()
                                ));
                                continue;
                            }
                            let mut candidate = Candidate {
                                backend,
                                identity: identity(&adapter),
                                device_type: adapter.get_info().device_type,
                                luid: luid(&adapter),
                                driver_rule: None,
                                preference: None,
                                native: (instance.clone(), adapter),
                            };
                            if !matches_request(&candidate, requested_name.as_deref(), software) {
                                continue;
                            }
                            probed.borrow_mut().add(&candidate);
                            policy.borrow_mut().apply(&mut candidate, platform, explicit);
                            failures.extend(candidate.driver_rule.clone());
                            found.push(candidate);
                        }
                        Ok(found)
                    });
                    match found {
                        Ok(found) => adapters.extend(found),
                        Err(error) => {
                            turnip_failed(backend, &error);
                            let failure = format!("{backend:?}: {error:#}");
                            policy.borrow_mut().unusable(&failure);
                            failures.push(failure);
                            log(format_args!("Renderer {backend:?} probe failed: {error:#}"));
                        }
                    }
                }
                rank(&mut adapters, platform, settings.power_preference);
                try_candidates(adapters, guard, explicit, |candidate| {
                    policy.borrow_mut().trying(&candidate);
                    let backend = candidate.backend;
                    let selected = candidate.identity.clone();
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
                        .inspect_err(|error| turnip_failed(backend, error))
                        .map(|creation| (creation, backend, info, selected))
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
        &policy.into_inner(),
    );
    log(format_args!("{reason}"));
    #[cfg(windows)]
    super::direct_display::configure(app, &creation);
    let mut state = RendererState::new(chosen, video, graphics_api_revision, environment.is_some());
    state.vulkan_driver = driver_choice;
    probed
        .into_inner()
        .describe(platform, &selected, &mut state);
    app.insert_resource(RendererSelection {
        adapters: listed.into_inner(),
        chosen: info,
        reason,
        state,
    });
    let notice = launch_notice(
        fallback.as_ref(),
        turnip_failure.into_inner().as_deref(),
        guard.crashed.filter(|_| video.is_none()),
        chosen,
        platform,
    );
    install_recovery(
        app,
        guard,
        environment.is_some(),
        video,
        fallback.as_ref(),
        (platform, chosen),
    );
    if let Some(notice) = notice {
        install_notice(app, notice);
    }
    Ok(RenderPlugin {
        render_creation: creation,
        synchronous_pipeline_compilation: false,
        ..Default::default()
    })
}

/// Whether this build ships a Turnip driver that can run on this device.
fn turnip_available() -> bool {
    #[cfg(target_os = "android")]
    return super::turnip::available();
    #[cfg(not(target_os = "android"))]
    false
}

/// Whether `backend` runs on Turnip when the player chose `driver`.
fn uses_turnip(backend: Backend, driver: VulkanDriver) -> bool {
    (backend, driver) == (Backend::Vulkan, VulkanDriver::Turnip)
}

/// Builds one API's instance on the display winit opened, so surfaces share its connection.
/// `driver` applies to Android's Vulkan; a driver that cannot load is an error, so another API
/// runs instead of the driver the player chose to avoid.
fn backend_instance(
    app: &App,
    backend: Backend,
    driver: VulkanDriver,
    settings: &WgpuSettings,
    compiler: wgpu::Dx12Compiler,
) -> Result<wgpu::Instance> {
    if uses_turnip(backend, driver) {
        #[cfg(target_os = "android")]
        return super::turnip::instance(settings);
        #[cfg(not(target_os = "android"))]
        anyhow::bail!("Turnip is available only on Android");
    }
    let display = app
        .world()
        .get_resource::<bevy::winit::DisplayHandleWrapper>()
        .map(|display| Box::new(display.0.clone()) as Box<dyn wgpu::wgt::WgpuHasDisplayHandle>);
    Ok(instance(backend, settings, compiler, display))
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
    let instance = backend_instance(
        app,
        candidate.backend,
        VulkanDriver::System,
        settings,
        wgpu::Dx12Compiler::Fxc,
    )?;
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

/// What to tell the player when this launch runs another API than they expect: Turnip or a saved
/// choice failed, or Auto on Android left an API that just crashed for the slower GLES.
fn launch_notice(
    fallback: Option<&VideoFallback>,
    turnip_failure: Option<&str>,
    crashed: Option<Backend>,
    chosen: Backend,
    platform: Platform,
) -> Option<String> {
    if let Some(reason) = turnip_failure.filter(|_| chosen != Backend::Vulkan) {
        return Some(vulkan_driver::failure_notice(chosen, platform, reason));
    }
    if let Some(fallback) = fallback {
        return Some(notice(fallback, chosen, platform));
    }
    crashed
        .filter(|crashed| platform == Platform::Android && *crashed != chosen)
        .map(|crashed| launcher::graphics_backend::crash_notice(crashed, chosen, platform))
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

/// Whether Auto stays ready to leave `chosen` for driver failures that appear only after selection:
/// any API on Android, and Vulkan on Windows, where DX12 is the default.
fn recovers_late(platform: Platform, chosen: Backend) -> bool {
    match platform {
        Platform::Android => true,
        Platform::Windows => chosen == Backend::Vulkan,
        Platform::Linux | Platform::Macos | Platform::Ios => false,
    }
}

/// Installs crash recovery for the API in use. A `fallback` means Auto chose it after the saved
/// `video` choice failed; `environment` means WGPU_BACKEND forced it.
fn install_recovery(
    app: &mut App,
    guard: StartupGuard,
    environment: bool,
    video: Option<Backend>,
    fallback: Option<&VideoFallback>,
    (platform, chosen): (Platform, Backend),
) {
    let video = video.filter(|_| fallback.is_none());
    let automatic = !environment && video.is_none();
    // An Android driver that ends the process here would otherwise crash every launch of a saved API.
    let watched = automatic || (platform == Platform::Android && !environment);
    let warmup = (watched && recovers_late(platform, chosen)).then_some(platform);
    install_guard(app, guard, warmup);
    if !environment {
        install_choice_recovery(app, video, platform, chosen);
    }
}

/// Tracks presentation and device loss before cancelling controlled exits during teardown.
/// `warmup` keeps the attempt pending until the world pipelines behind the menu have compiled too,
/// since a Vulkan driver can end the process there.
fn install_guard(app: &mut App, guard: StartupGuard, warmup: Option<Platform>) {
    let mark = if warmup.is_some() {
        mark_presented.run_if(warmup_settled)
    } else {
        mark_presented.into_configs()
    };
    app.insert_resource(RendererGuard::new(guard, warmup))
        .add_systems(Update, (mark, record_device_loss).chain())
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

/// Watches a saved Video choice, or an automatic one that [`recovers_late`], for driver failures
/// that appear only after selection. Auto otherwise keeps its API unless the device is lost.
fn install_choice_recovery(
    app: &mut App,
    video: Option<Backend>,
    platform: Platform,
    chosen: Backend,
) {
    if video.is_none() && !recovers_late(platform, chosen) {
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
/// A failed swap can still complete its GPU work during startup. Other validation errors count
/// before the first completed frame and while Windows Vulkan warms up, and render-thread panics only
/// before that frame.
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
            guard.warming_windows()
                || !feedback.has_presented()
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

/// Whether the world's pipelines have finished compiling. Readiness trails the render world by up
/// to two updates, so it must hold for one more once the last world resources are installed.
fn warmup_settled(
    world: Option<Res<WorldReady>>,
    pipelines: Option<Res<render_scene::PipelineWarmupReadiness>>,
    mut ready_updates: Local<u8>,
) -> bool {
    const SETTLED_UPDATES: u8 = 3;
    let ready = world.is_some() && pipelines.is_some_and(|pipelines| pipelines.is_ready());
    *ready_updates = if ready {
        ready_updates.saturating_add(1)
    } else {
        0
    };
    *ready_updates >= SETTLED_UPDATES
}

/// Clears the guard after a GPU-completed primary-window presentation. The save syncs files to
/// storage (a full flush on macOS, tens of milliseconds), so it runs on a worker.
fn mark_presented(
    feedback: Res<render_scene::startup_presentation::StartupPresentation>,
    failure: Option<Res<render::GpuFailure>>,
    mut guard: ResMut<RendererGuard>,
    mut done: Local<bool>,
) {
    if *done || !feedback.has_presented() {
        return;
    }
    // A pipeline can settle by failing, and that failure ends the client later in this update.
    if guard.warming_windows() && failure.is_some_and(|failure| failure.kind().is_some()) {
        return;
    }
    *done = true;
    guard.warmup = None;
    let elapsed = crate::lifecycle::launched_at().elapsed();
    let shared = Arc::clone(&guard.guard);
    let save = move || {
        let result = shared
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .presented();
        match result {
            Ok(()) => log(format_args!(
                "Renderer startup confirmed {:.1} ms after launch; saved working backend and adapter",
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
