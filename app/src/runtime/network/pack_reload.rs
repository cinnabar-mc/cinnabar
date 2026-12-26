//! Cinnabar extension: optional resource packs can change without leaving a world.
#[cfg(target_arch = "wasm32")]
use client_packs::compile_execution::join;
#[cfg(not(target_arch = "wasm32"))]
use rayon::join;

use bevy::prelude::{Res, ResMut, Resource};
use client_packs::reload_environment::{
    EnvironmentBase, EnvironmentPublication, PreparedEnvironment, apply_biome_overlay,
    prepare_environment,
};
use client_packs::resource_packs::{self, PackApplication};
use client_shell::ui_resources::{UiPresentationResource, UiRuntimeResource};
use client_ui::ui_runtime::item_facts::SessionItemComponents;
use resource_pack::{PackAdmission, ValidatedPackStack};
use session_world::ClientWorld;
use std::{
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};
use web_time::Instant;

use pack_runtime::PackInputs;
use pack_runtime::entity_pack::CompileContext;

#[cfg(test)]
mod leave_tests;

#[cfg(test)]
mod publication_tests;

#[cfg(test)]
mod phase_tests;

#[cfg(test)]
mod post_join_tests;

#[cfg(test)]
mod saved_globals_tests;

/// The request a result answers; a result for any other ticket is stale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Ticket {
    revision: u64,
    generation: u64,
}

struct Prepared {
    ticket: Ticket,
    application: PackApplication,
    assets: Arc<assets::RuntimeAssets>,
    environment: Option<PreparedEnvironment>,
    elapsed: Duration,
}

struct Pending {
    ticket: Ticket,
    result: Mutex<mpsc::Receiver<Result<Prepared, String>>>,
    /// The block carrier, sent before artwork and UI finish so meshing can start against it.
    carrier: Mutex<mpsc::Receiver<Arc<assets::RuntimeAssets>>>,
    early: Option<Arc<assets::RuntimeAssets>>,
}

impl Pending {
    /// The worker's outcome once it finishes; a worker that died without one has failed.
    fn poll(&self) -> Option<Result<Prepared, String>> {
        match self
            .result
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .try_recv()
        {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                Some(Err("Resource pack worker stopped".to_owned()))
            }
        }
    }
}

/// Where the current attempt stands. Attempts in flight keep the failure before them, which
/// stays reported until a publication or a new global stack replaces it.
#[derive(Default)]
enum ReloadPhase {
    #[default]
    Idle,
    Compiling {
        pending: Pending,
        prior_failure: Option<String>,
    },
    AwaitingGpu {
        prepared: Box<Prepared>,
        prior_failure: Option<String>,
    },
    Failed(String),
}

impl ReloadPhase {
    /// The phase with nothing in flight that still reports `failure`.
    fn at_rest(failure: Option<String>) -> Self {
        failure.map_or(Self::Idle, Self::Failed)
    }

    fn is_at_rest(&self) -> bool {
        matches!(self, Self::Idle | Self::Failed(_))
    }

    fn failure(&self) -> Option<&str> {
        match self {
            Self::Idle => None,
            Self::Compiling { prior_failure, .. } | Self::AwaitingGpu { prior_failure, .. } => {
                prior_failure.as_deref()
            }
            Self::Failed(failure) => Some(failure),
        }
    }

    fn into_failure(self) -> Option<String> {
        match self {
            Self::Idle => None,
            Self::Compiling { prior_failure, .. } | Self::AwaitingGpu { prior_failure, .. } => {
                prior_failure
            }
            Self::Failed(failure) => Some(failure),
        }
    }

    /// Stops reporting a failure without disturbing work in flight.
    fn forget_failure(&mut self) {
        match self {
            Self::Idle => {}
            Self::Compiling { prior_failure, .. } | Self::AwaitingGpu { prior_failure, .. } => {
                *prior_failure = None;
            }
            Self::Failed(_) => *self = Self::Idle,
        }
    }
}

/// A finished attempt. Only `Ready` holds packs, so none reach a scope that did not ask for them.
enum Finished {
    /// Answers an older request or an ended session.
    Stale,
    Failed(String),
    Ready(Box<Prepared>),
}

/// Whose packs a reload composes above the player's, with the server facts it compiles against.
enum ReloadScope {
    Menu,
    /// Server layers have retired, but the next join may supersede the menu entirely.
    Transfer,
    Session {
        generation: u64,
        server: Arc<ValidatedPackStack>,
        inputs: Arc<PackInputs>,
        items: Option<Arc<SessionItemComponents>>,
    },
}

impl ReloadScope {
    /// The session generation, or zero in the menus.
    fn generation(&self) -> u64 {
        match self {
            Self::Menu | Self::Transfer => 0,
            Self::Session { generation, .. } => *generation,
        }
    }

    /// The server's stack, which is empty in the menus.
    fn server(&self) -> Arc<ValidatedPackStack> {
        match self {
            Self::Menu | Self::Transfer => empty_stack(),
            Self::Session { server, .. } => server.clone(),
        }
    }

    /// The server's compile inputs, which are empty in the menus.
    fn inputs(&self) -> Arc<PackInputs> {
        match self {
            Self::Menu | Self::Transfer => Arc::default(),
            Self::Session { inputs, .. } => inputs.clone(),
        }
    }

    /// The server's item components, if a session declared any.
    fn items(&self) -> Option<Arc<SessionItemComponents>> {
        match self {
            Self::Menu | Self::Transfer => None,
            Self::Session { items, .. } => items.clone(),
        }
    }
}

fn empty_stack() -> Arc<ValidatedPackStack> {
    resource_pack::validate_handoff(protocol::ResourcePackHandoff::default())
}

/// A bounded worker transaction; only the newest requested stack may be published.
#[derive(Resource)]
pub(crate) struct PackReload {
    geometry: client_runtime::pack_geometry::GeometryPreparation,
    globals: Arc<ValidatedPackStack>,
    scope: ReloadScope,
    phase: ReloadPhase,
    /// The newest request.
    revision: u64,
    /// The newest request that published or failed.
    applied: u64,
    /// The revision a user-facing global-pack change requested. Session handoffs supersede it
    /// and use the normal world-entry cover instead.
    covered_revision: Option<u64>,
    last_duration: Option<Duration>,
    /// When the newest global stack was requested; the publication log reports latency from it.
    requested_at: Option<Instant>,
    previous: Option<PackApplication>,
    aim_assist_textures: [Option<Arc<render_scene::AimAssistTexture>>; 2],
    previous_assets: Option<Arc<assets::RuntimeAssets>>,
    /// Recently joined stacks, which stand in for a missing previous application.
    kept: &'static resource_packs::reuse::CompiledStacks,
    /// Startup carriers entity compiles resolve against, for joins as well as reloads.
    entity_context: CompileContext,
}

impl Default for PackReload {
    fn default() -> Self {
        Self {
            geometry: Default::default(),
            globals: empty_stack(),
            scope: ReloadScope::Menu,
            phase: ReloadPhase::Idle,
            revision: 0,
            applied: 0,
            covered_revision: None,
            last_duration: None,
            requested_at: None,
            previous: None,
            aim_assist_textures: Default::default(),
            previous_assets: None,
            kept: resource_packs::compiled_stacks(),
            entity_context: CompileContext::default(),
        }
    }
}

impl PackReload {
    /// A reload that consults `kept` instead of the stacks joins keep.
    #[cfg(test)]
    pub(super) fn with_kept_stacks(kept: &'static resource_packs::reuse::CompiledStacks) -> Self {
        Self {
            kept,
            ..Self::default()
        }
    }

    /// Waits for the compile in flight and takes its result without publishing it.
    #[cfg(test)]
    fn finish_compile(&mut self) -> Prepared {
        let phase = std::mem::take(&mut self.phase);
        let ReloadPhase::Compiling {
            pending,
            prior_failure,
        } = phase
        else {
            panic!("no compile is in flight");
        };
        self.phase = ReloadPhase::at_rest(prior_failure);
        let result = pending.result.into_inner().unwrap();
        result.recv().unwrap().unwrap()
    }

    /// Prepared texture overrides remain owned by the currently accepted pack application.
    pub(crate) fn aim_assist_textures(&self) -> &[Option<Arc<render_scene::AimAssistTexture>>; 2] {
        &self.aim_assist_textures
    }

    /// Queues a global stack; importing or reordering never touches the network connection.
    pub(crate) fn request_globals(&mut self, stack: Arc<ValidatedPackStack>) -> u64 {
        self.request_globals_with_cover(stack, true)
    }

    /// Queues the persisted global stack during startup without showing an in-session cover.
    pub(crate) fn request_globals_initial(&mut self, stack: Arc<ValidatedPackStack>) -> u64 {
        self.request_globals_with_cover(stack, false)
    }

    fn request_globals_with_cover(
        &mut self,
        stack: Arc<ValidatedPackStack>,
        show_cover: bool,
    ) -> u64 {
        self.globals = stack;
        self.requested_at = Some(Instant::now());
        self.revision += 1;
        self.covered_revision = show_cover.then_some(self.revision);
        self.phase.forget_failure();
        self.revision
    }

    /// The player's active packs, for a join to compile below the server's.
    pub(crate) fn globals(&self) -> &Arc<ValidatedPackStack> {
        &self.globals
    }

    /// Installs the startup carriers later joins and reloads compile entities against.
    pub(crate) fn set_entity_context(&mut self, context: CompileContext) {
        self.entity_context = context;
    }

    /// The startup carriers a join compiles entities against.
    pub(crate) fn entity_context(&self) -> &CompileContext {
        &self.entity_context
    }

    /// The settings host shows this while a worker prepares a replacement.
    pub(crate) fn progress(&self) -> Option<&str> {
        (self.applied != self.revision).then_some("Applying resource packs…")
    }

    /// Whether a global-pack change needs its own full-screen cover.
    pub(crate) fn loading_screen(&self) -> bool {
        self.covered_revision == Some(self.revision) && self.applied != self.revision
    }

    /// Reports the latest preparation failure separately from pending work.
    pub(crate) fn error(&self) -> Option<&str> {
        self.phase.failure()
    }

    /// The last completed request; `error` distinguishes failed preparation from publication.
    pub(crate) fn completed_revision(&self) -> u64 {
        self.applied
    }

    /// CPU preparation duration for the last successful publication.
    pub(crate) fn last_duration(&self) -> Option<Duration> {
        self.last_duration
    }

    /// Retains server-owned facts while keeping user packs below the server stack.
    pub(super) fn begin_session(&mut self, generation: u64, packs: &PackApplication) {
        self.aim_assist_textures = packs.aim_assist_textures.clone();
        self.replace_previous(Some(packs.clone()));
        self.previous_assets = None;
        self.scope = ReloadScope::Session {
            generation,
            server: match &packs.server {
                PackAdmission::Validated(stack) => stack.clone(),
                PackAdmission::None => empty_stack(),
            },
            inputs: packs.inputs.clone(),
            items: packs.item_components.clone(),
        };
        self.revision += 1;
    }

    /// Whether a joined session's server layers are in effect.
    pub(crate) fn has_active_session(&self) -> bool {
        matches!(self.scope, ReloadScope::Session { .. })
    }

    /// A replacement login can fail before the launcher becomes visible.
    pub(crate) fn end_session(&mut self) {
        if matches!(self.scope, ReloadScope::Transfer) {
            return;
        }
        self.scope = ReloadScope::Menu;
        self.aim_assist_textures = Default::default();
        self.replace_previous(None);
        self.revision += 1;
    }

    /// Fences the old ticket immediately, including transfers before login completes.
    pub(crate) fn transfer(&mut self) {
        self.end_session();
        self.scope = ReloadScope::Transfer;
    }

    /// A failed or cancelled transfer needs the globals once the launcher is visible again.
    pub(crate) fn show_menu(&mut self) {
        if matches!(self.scope, ReloadScope::Transfer) {
            self.scope = ReloadScope::Menu;
        }
    }

    /// Retires the previous application's metadata off the frame.
    fn replace_previous(&mut self, application: Option<PackApplication>) {
        if let Some(retired) = std::mem::replace(&mut self.previous, application) {
            client_runtime::session::release_off_frame(retired);
        }
    }

    /// The request a result must answer to be published.
    fn ticket(&self) -> Ticket {
        Ticket {
            revision: self.revision,
            generation: self.scope.generation(),
        }
    }

    /// Takes a finished compile or a replacement waiting on the GPU, leaving nothing in flight.
    /// A compile still running stays in place.
    fn take_result(&mut self) -> Option<Finished> {
        let (ticket, result) = match std::mem::take(&mut self.phase) {
            ReloadPhase::Compiling {
                pending,
                prior_failure,
            } => {
                let Some(result) = pending.poll() else {
                    self.phase = ReloadPhase::Compiling {
                        pending,
                        prior_failure,
                    };
                    return None;
                };
                self.phase = ReloadPhase::at_rest(prior_failure);
                (pending.ticket, result.map(Box::new))
            }
            ReloadPhase::AwaitingGpu {
                prepared,
                prior_failure,
            } => {
                self.phase = ReloadPhase::at_rest(prior_failure);
                (prepared.ticket, Ok(prepared))
            }
            at_rest => {
                self.phase = at_rest;
                return None;
            }
        };
        Some(match result {
            _ if ticket != self.ticket() => Finished::Stale,
            Ok(prepared) => Finished::Ready(prepared),
            Err(error) => Finished::Failed(error),
        })
    }

    /// Holds a compiled replacement until its geometry and GPU resources are staged.
    fn await_gpu(&mut self, prepared: Box<Prepared>) {
        self.phase = ReloadPhase::AwaitingGpu {
            prepared,
            prior_failure: std::mem::take(&mut self.phase).into_failure(),
        };
    }

    /// Settles the current request as failed, dropping its staged work and keeping the packs
    /// already published.
    fn fail(
        &mut self,
        error: String,
        gpu: Option<&render_scene::ChunkTextureReload>,
        current: Option<&render_scene::ChunkTextureAssets>,
    ) {
        self.geometry = Default::default();
        cancel_staged(gpu, current);
        self.phase = ReloadPhase::Failed(error);
        self.applied = self.revision;
    }

    /// Settles the current request as published.
    fn complete(&mut self, elapsed: Duration) {
        self.phase = ReloadPhase::Idle;
        self.applied = self.revision;
        self.last_duration = Some(elapsed);
    }

    /// Starts one worker at a time, coalescing edits made during an existing build.
    fn start(
        &mut self,
        base: Arc<assets::RuntimeAssets>,
        catalog: Option<Arc<json_ui::Catalog>>,
        environment_base: Option<EnvironmentBase>,
        current_artwork: Option<render_model::ActorArtworkPages>,
        block_items: Option<client_presentation::presentation::equipment::BlockItemPreparer>,
    ) {
        let globals = self.globals.clone();
        let server = self.scope.server();
        let inputs = self.scope.inputs();
        let items = self.scope.items();
        let previous = self.previous.clone();
        let previous_assets = self.previous_assets.clone();
        let kept = self.kept;
        let entity_context = self.entity_context.clone();
        let ticket = self.ticket();
        let in_session = self.has_active_session();
        let (tx, rx) = mpsc::sync_channel(1);
        let (carrier_tx, carrier_rx) = mpsc::sync_channel(1);
        self.phase = ReloadPhase::Compiling {
            pending: Pending {
                ticket,
                result: Mutex::new(rx),
                carrier: Mutex::new(carrier_rx),
                early: None,
            },
            prior_failure: std::mem::take(&mut self.phase).into_failure(),
        };
        let work = move || {
            let start = Instant::now();
            let _zone = bevy::log::info_span!("pack_apply.prepare").entered();
            let result = ValidatedPackStack::compose_session(&globals, &server)
                .map_err(|error| error.to_string())
                .map(|stack| {
                    let changes = {
                        let _zone = bevy::log::info_span!("pack_apply.diff").entered();
                        pack_runtime::reload_diff::Changes::between(
                            &stack,
                            previous
                                .as_ref()
                                .map(|old| (&old.admission, old.dependencies.as_ref())),
                        )
                    };
                    let stack = Arc::new(stack);
                    let view = resource_pack::LayeredPackView::new(stack.clone());
                    // Environment layers and the other subscribers read the stack independently.
                    let (environment, mut application) = join(
                        || {
                            let _zone = bevy::log::info_span!("pack_apply.environment").entered();
                            environment_base
                                .as_ref()
                                .filter(|_| changes.atmosphere || changes.particles)
                                .map(|base| {
                                    prepare_environment(
                                        &view,
                                        base,
                                        entity_context.vanilla_refs.as_deref(),
                                        changes.atmosphere,
                                        changes.particles,
                                    )
                                })
                        },
                        || {
                            let _zone = bevy::log::info_span!("pack_apply.compile").entered();
                            resource_packs::prepare_diffed_application(
                                kept,
                                stack.clone(),
                                inputs,
                                &entity_context,
                                previous.as_ref().map(|old| (old, changes)),
                            )
                        },
                    );
                    if let Some(environment) = &environment {
                        Arc::make_mut(&mut application.dependencies)
                            .extend(environment.dependencies.clone());
                    }
                    application.item_components = items;
                    // Material changes can replace the overlay without changing pack inputs.
                    let biomes_changed = changes.blocks
                        || previous_assets.is_none()
                        || previous.as_ref().is_none_or(|old| {
                            !same_optional(&old.block_overlay, &application.block_overlay)
                        });
                    if biomes_changed {
                        let _zone = bevy::log::info_span!("pack_apply.biome_overlay").entered();
                        let mut biome_overlay = assets::BlockOverlay::default();
                        let biome_view =
                            resource_pack::LayeredPackView::tracked(view.shared_stack());
                        apply_biome_overlay(&biome_view, &base, &mut biome_overlay);
                        Arc::make_mut(&mut application.dependencies)
                            .entry(pack_runtime::reload_diff::Subscriber::Blocks)
                            .or_default()
                            .extend(biome_view.dependencies().expect("tracked view").snapshot());
                        if biome_overlay.biomes.is_some() {
                            let overlay = application.block_overlay.get_or_insert_with(|| {
                                Arc::new(block_overlay::CompiledBlockOverlay {
                                    overlay: assets::BlockOverlay {
                                        base_texture_pages: base.texture_pages().len() as u32,
                                        ..Default::default()
                                    },
                                    gaps: Default::default(),
                                    vanilla_carried: Vec::new(),
                                })
                            });
                            Arc::make_mut(overlay).overlay.biomes = biome_overlay.biomes;
                        }
                    }
                    let ids = application.block_overlay.as_ref().map(|overlay| {
                        let start = base.visual_count() as u32;
                        start..start + overlay.overlay.visuals.len() as u32
                    });
                    let unchanged = previous.as_ref().is_some_and(|old| {
                        same_optional(&old.block_overlay, &application.block_overlay)
                    });
                    let assets = previous_assets.filter(|_| unchanged).unwrap_or_else(|| {
                        let _zone = bevy::log::info_span!("pack_apply.carrier").entered();
                        resource_packs::session_runtime_assets(
                            &base,
                            ids.as_ref(),
                            application.block_overlay.as_ref(),
                        )
                    });
                    // The frame meshes against the carrier while artwork and UI finish here.
                    let _ = carrier_tx.send(assets.clone());
                    {
                        let _zone = bevy::log::info_span!("pack_apply.actor_artwork").entered();
                        let artwork = current_artwork.as_ref().map(|current| {
                            resource_packs::entity_artwork_base(
                                current,
                                application.entity_artwork.as_deref(),
                            )
                            .clone()
                        });
                        let blocks =
                            block_items
                                .as_ref()
                                .filter(|_| in_session)
                                .and_then(|preparer| {
                                    previous
                                        .as_ref()
                                        .and_then(|old| old.prepared_actor_artwork.as_ref())
                                        .and_then(|prepared| prepared.block_items_for(&assets))
                                        .or_else(|| preparer.prepare(&assets))
                                });
                        application
                            .prepare_actor_artwork(artwork.as_ref().filter(|_| in_session), blocks);
                    }
                    if let (Some(pack), Some(catalog)) =
                        (application.server_ui.as_ref(), catalog.as_ref())
                    {
                        let unchanged = previous.as_ref().is_some_and(|old| {
                            same_optional(&old.server_ui, &application.server_ui)
                        });
                        if !unchanged {
                            let _zone = bevy::log::info_span!("pack_apply.ui_catalog").entered();
                            application.server_ui =
                                Some(resource_packs::ui_catalog::prepare(pack, catalog));
                        }
                    }
                    if biomes_changed {
                        application.terrain_identity =
                            resource_packs::terrain_identity(&stack, &application.dependencies);
                    }
                    let elapsed = start.elapsed();
                    bevy::log::debug!(
                        prepare_ms = elapsed.as_millis() as u64,
                        blocks = changes.blocks,
                        entities = changes.entities,
                        ui = changes.ui,
                        "resource pack preparation finished"
                    );
                    Prepared {
                        ticket,
                        application,
                        assets,
                        environment,
                        elapsed,
                    }
                });
            // Without a previous application the compile may have read a kept stack instead.
            let compiled = result.as_ref().ok().map(|prepared| &prepared.application);
            resource_packs::reuse::release_reads(
                [globals.as_ref(), server.as_ref()].into_iter().chain(
                    [previous.as_ref(), compiled]
                        .into_iter()
                        .flatten()
                        .filter_map(|application| application.admission.stack()),
                ),
            );
            let _ = tx.send(result);
        };
        #[cfg(not(target_arch = "wasm32"))]
        std::thread::spawn(move || {
            if let Err(error) = on_reload_workers(work) {
                bevy::log::error!("could not start resource pack workers: {error}");
            }
        });
        #[cfg(target_arch = "wasm32")]
        client_runtime::pack_jobs::reload(work);
    }
}

/// Keep nested joins and parallel archive reads off the frame's Rayon pool.
#[cfg(not(target_arch = "wasm32"))]
fn on_reload_workers<T: Send>(
    work: impl FnOnce() -> T + Send,
) -> Result<T, rayon::ThreadPoolBuildError> {
    rayon::ThreadPoolBuilder::new()
        .num_threads(chunk_pipeline::logical_cores().min(2))
        .thread_name(|index| format!("pack-reload-{index}"))
        .build_scoped(|thread| thread.run(), |pool| pool.install(work))
}

/// Retires replacement work the renderer holds beside the published atlas.
fn cancel_staged(
    gpu: Option<&render_scene::ChunkTextureReload>,
    current: Option<&render_scene::ChunkTextureAssets>,
) {
    if let (Some(gpu), Some(current)) = (gpu, current) {
        gpu.cancel_except(current.binding_identity());
    }
}

/// Publishes one complete CPU snapshot before rendering extracts the next frame.
#[allow(clippy::too_many_arguments)]
pub(crate) fn reload_resource_packs(
    mut reload: ResMut<PackReload>,
    mut world: ResMut<ClientWorld>,
    mut ui: ResMut<UiRuntimeResource>,
    mut textures: Option<ResMut<render_scene::ChunkTextureAssets>>,
    presentation: Option<Res<UiPresentationResource>>,
    mut environment: EnvironmentPublication,
    mut block_entity_scene: Option<ResMut<render_scene::BlockEntitySceneResource>>,
    mut entity_artwork: Option<ResMut<render_scene::ActorArtworkResource>>,
    equipment: Option<Res<client_presentation::presentation::equipment::EquipmentRuntime>>,
    gpu_reload: Option<Res<render_scene::ChunkTextureReload>>,
    mut chunks: client_runtime::pack_geometry::ResidentChunkInstances,
    chunk_changes: Option<Res<render_scene::ChunkInstanceChanges>>,
    mut render_queue: Option<ResMut<render_scene::ChunkRenderQueue>>,
    mut biome_tints: Option<ResMut<render_scene::ChunkBiomeTints>>,
    profiler: Option<Res<render_scene::RuntimeStageProfiler>>,
) {
    let _timer = profiler
        .as_deref()
        .map(|profiler| profiler.time(render_scene::RuntimeStage::PackReload));
    let gpu_reload = gpu_reload.as_deref();
    if let (Some(gpu), Some(current)) = (gpu_reload, textures.as_deref()) {
        start_early_geometry(&mut reload, world.stream(), current, &chunks, gpu);
    }
    let result = reload.take_result();
    match result {
        None => {}
        Some(Finished::Stale) => cancel_staged(gpu_reload, textures.as_deref()),
        Some(Finished::Failed(error)) => reload.fail(error, gpu_reload, textures.as_deref()),
        Some(Finished::Ready(prepared)) => {
            let candidate = render_scene::ChunkTextureAssets::with_revision(
                prepared.assets.clone(),
                prepared.ticket.revision,
            );
            if let (Some(gpu), Some(current)) = (gpu_reload, textures.as_deref())
                && !Arc::ptr_eq(current.assets(), &prepared.assets)
            {
                let staged =
                    reload
                        .geometry
                        .request(&candidate, current, world.stream(), &chunks, gpu);
                let status = match staged {
                    Ok(true) => gpu.status(candidate.binding_identity()),
                    Ok(false) => None,
                    Err(error) => Some(Err(error)),
                };
                match status {
                    None => {
                        reload.await_gpu(prepared);
                        return;
                    }
                    Some(Err(error)) => {
                        reload.fail(error, gpu_reload, Some(current));
                        return;
                    }
                    Some(Ok(())) => {}
                }
            } else {
                cancel_staged(gpu_reload, textures.as_deref());
            }
            let prepared = *prepared;
            let art_changed = reload.previous.as_ref().is_none_or(|old| {
                !same_optional(
                    &old.block_entity_art,
                    &prepared.application.block_entity_art,
                )
            });
            if art_changed
                && let (Some(scene), Some(art)) = (
                    block_entity_scene.as_mut(),
                    prepared.application.block_entity_art.as_ref(),
                )
                && !scene.reload_prepared_assets(art)
            {
                reload.fail(
                    "Block-entity artwork cannot fit cached canvases and sign capacity".to_owned(),
                    gpu_reload,
                    textures.as_deref(),
                );
                return;
            }
            if let Some(gpu) = gpu_reload
                && reload
                    .geometry
                    .publish(&mut chunks, chunk_changes.as_deref(), gpu)
                && textures.as_ref().is_some_and(|current| {
                    !current.assets().has_same_geometry(&prepared.assets)
                        || current.assets().biome_assets() != prepared.assets.biome_assets()
                })
                && let Some(queue) = render_queue.as_mut()
            {
                queue.discard_resource_work();
            }
            let entities_changed = reload
                .previous
                .as_ref()
                .is_none_or(|old| !same_optional(&old.entities, &prepared.application.entities));
            let sounds_changed = reload.previous.as_ref().is_none_or(|old| {
                !same_optional(&old.server_sounds, &prepared.application.server_sounds)
            });
            let items_changed = reload.previous.as_ref().is_none_or(|old| {
                !same_optional(&old.item_icons, &prepared.application.item_icons)
                    || !same_optional(&old.item_components, &prepared.application.item_components)
            });
            reload.aim_assist_textures = prepared.application.aim_assist_textures.clone();
            reload.replace_previous(Some(prepared.application.clone()));
            reload.previous_assets = Some(prepared.assets.clone());
            if let Some(prepared) = prepared.environment {
                environment.publish(prepared);
            }
            let packs = prepared.application;
            let terrain_identity_changed =
                world.terrain_resource_identity != packs.terrain_identity;
            world.terrain_resource_identity = packs.terrain_identity;
            if let (Some(current), Some(next)) =
                (entity_artwork.as_mut(), packs.entity_artwork.as_ref())
                && current.identity() != next.identity()
            {
                current.0 = (**next).clone();
            }
            if let Some(stream) = world.stream_mut() {
                if terrain_identity_changed
                    && Arc::ptr_eq(stream.runtime_assets(), &prepared.assets)
                {
                    stream.reload_far_terrain_resources();
                } else {
                    stream.reload_resource_assets(prepared.assets.clone());
                }
                if let Some(tints) = biome_tints.as_mut() {
                    session_world::synchronize_biome_tints(stream, tints);
                }
                if entities_changed {
                    stream.set_pack_entities(packs.entities.as_ref().map(|pack| {
                        (
                            pack.assets.clone(),
                            pack.bindings
                                .iter()
                                .map(|binding| binding.geometry_candidate)
                                .collect(),
                        )
                    }));
                }
            }
            if let Some(textures) = textures.as_mut()
                && !Arc::ptr_eq(textures.assets(), &prepared.assets)
            {
                **textures = candidate;
            }
            world.connection.pack_entities = packs.entities.clone();
            if let Some(session) = world.session.as_mut() {
                session.prepared_actor_artwork = packs.prepared_actor_artwork.clone();
                if items_changed {
                    session.session_items = Some(Arc::new(
                        client_presentation::session_assets::SessionItems {
                            components: packs.item_components.clone().unwrap_or_default(),
                            icons: packs.item_icons.clone(),
                        },
                    ));
                }
            }
            ui.set_server_lang(packs.server_lang);
            ui.set_session_icons(packs.item_icons);
            ui.set_session_items(packs.item_components);
            ui.set_session_glyphs(packs.glyph_sheets);
            ui.set_server_ui(packs.server_ui);
            if sounds_changed {
                client_audio::audio::publish_server_sounds(packs.server_sounds);
            }
            bevy::log::info!(
                prepare_ms = prepared.elapsed.as_millis() as u64,
                since_request_ms = ?reload
                    .requested_at
                    .take()
                    .map(|requested| requested.elapsed().as_millis() as u64),
                "resource packs published"
            );
            reload.complete(prepared.elapsed);
        }
    }
    if reload.phase.is_at_rest()
        && reload.applied != reload.revision
        && !matches!(reload.scope, ReloadScope::Transfer)
    {
        reload.start(
            world.runtime_assets.clone(),
            presentation
                .as_deref()
                .and_then(|presentation| presentation.pack_catalog_base()),
            environment.base(),
            entity_artwork.as_deref().map(|artwork| artwork.0.clone()),
            equipment
                .as_deref()
                .and_then(|equipment| equipment.block_item_preparer()),
        );
    }
}

/// Meshes the current request's carrier once the worker sends it, ahead of its artwork and UI.
/// Publication repeats the request for the same identity, which also surfaces its errors.
fn start_early_geometry(
    reload: &mut PackReload,
    stream: Option<&chunk_pipeline::WorldStream>,
    current: &render_scene::ChunkTextureAssets,
    chunks: &client_runtime::pack_geometry::ResidentChunkInstances,
    gpu: &render_scene::ChunkTextureReload,
) {
    let ticket = reload.ticket();
    let ReloadPhase::Compiling { pending, .. } = &mut reload.phase else {
        return;
    };
    if pending.ticket != ticket {
        return;
    }
    if pending.early.is_none() {
        pending.early = pending
            .carrier
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .try_recv()
            .ok();
    }
    if let Some(assets) = pending.early.clone()
        && !Arc::ptr_eq(current.assets(), &assets)
    {
        let candidate = render_scene::ChunkTextureAssets::with_revision(assets, ticket.revision);
        let _ = reload
            .geometry
            .request(&candidate, current, stream, chunks, gpu);
    }
}

/// Shared compiled resources retain their identity when their source files are unchanged.
fn same_optional<T>(left: &Option<Arc<T>>, right: &Option<Arc<T>>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => Arc::ptr_eq(left, right),
        (None, None) => true,
        _ => false,
    }
}

#[cfg(test)]
#[path = "pack_reload_failures.rs"]
mod failures;

#[cfg(test)]
#[path = "pack_reload_armor.rs"]
mod armor_tests;
