//! Cinnabar extension: optional resource packs can change without leaving a world.
#[cfg(target_arch = "wasm32")]
use super::compile_execution::join;
#[cfg(not(target_arch = "wasm32"))]
use rayon::join;

use super::reload_environment::{
    EnvironmentBase, EnvironmentPublication, PreparedEnvironment, apply_biome_overlay,
    prepare_environment,
};
use super::resource_packs::{self, PackApplication};
use crate::runtime::world::ClientWorld;
use bevy::prelude::{Res, ResMut, Resource};
use client_shell::ui_resources::{UiPresentationResource, UiRuntimeResource};
use resource_pack::{PackAdmission, ValidatedPackStack};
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
mod post_join_tests;

#[cfg(test)]
mod saved_globals_tests;

struct Prepared {
    revision: u64,
    generation: u64,
    application: PackApplication,
    assets: Arc<assets::RuntimeAssets>,
    environment: Option<PreparedEnvironment>,
    elapsed: Duration,
}

struct Pending {
    revision: u64,
    generation: u64,
    result: Mutex<mpsc::Receiver<Result<Prepared, String>>>,
    /// The block carrier, sent before artwork and UI finish so meshing can start against it.
    carrier: Mutex<mpsc::Receiver<Arc<assets::RuntimeAssets>>>,
    early: Option<Arc<assets::RuntimeAssets>>,
}

/// A bounded worker transaction; only the newest requested stack may be published.
#[derive(Resource)]
pub(crate) struct PackReload {
    geometry: client_runtime::pack_geometry::GeometryPreparation,
    globals: Arc<ValidatedPackStack>,
    server: Arc<ValidatedPackStack>,
    inputs: Arc<PackInputs>,
    items: Option<Arc<client_ui::ui_runtime::item_facts::SessionItemComponents>>,
    generation: u64,
    revision: u64,
    applied: u64,
    /// Whether the current revision was requested by a user-facing global-pack change.
    /// Session handoffs use the normal world-entry cover instead.
    loading_screen_requested: bool,
    pending: Option<Pending>,
    ready: Option<Prepared>,
    last_duration: Option<Duration>,
    /// When the newest global stack was requested; the publication log reports latency from it.
    requested_at: Option<Instant>,
    error: Option<String>,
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
        let empty = resource_pack::validate_handoff(protocol::ResourcePackHandoff::default());
        Self {
            geometry: Default::default(),
            globals: empty.clone(),
            server: empty,
            inputs: Arc::default(),
            items: None,
            generation: 0,
            revision: 0,
            applied: 0,
            loading_screen_requested: false,
            pending: None,
            ready: None,
            last_duration: None,
            requested_at: None,
            error: None,
            previous: None,
            aim_assist_textures: Default::default(),
            previous_assets: None,
            kept: &resource_packs::reuse::LATEST,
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
        self.loading_screen_requested = show_cover;
        self.revision += 1;
        self.error = None;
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
        self.loading_screen_requested && self.applied != self.revision
    }

    /// Reports the latest preparation failure separately from pending work.
    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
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
        self.generation = generation;
        self.loading_screen_requested = false;
        self.aim_assist_textures = packs.aim_assist_textures.clone();
        self.replace_previous(Some(packs.clone()));
        self.previous_assets = None;
        self.server = match &packs.server {
            PackAdmission::Validated(stack) => stack.clone(),
            PackAdmission::None => {
                resource_pack::validate_handoff(protocol::ResourcePackHandoff::default())
            }
        };
        self.inputs = packs.inputs.clone();
        self.items = packs.item_components.clone();
        self.revision += 1;
    }

    /// Whether a joined session's server layers are in effect.
    pub(crate) fn has_active_session(&self) -> bool {
        self.generation != 0
    }

    /// Retires server layers and republishes the globals for the menus, even when a login
    /// fails before its session begins.
    pub(crate) fn end_session(&mut self) {
        self.server = resource_pack::validate_handoff(protocol::ResourcePackHandoff::default());
        self.loading_screen_requested = false;
        self.inputs = Arc::default();
        self.items = None;
        self.generation = 0;
        self.aim_assist_textures = Default::default();
        self.replace_previous(None);
        self.revision += 1;
    }

    /// Retires the previous application's metadata off the frame.
    fn replace_previous(&mut self, application: Option<PackApplication>) {
        if let Some(retired) = std::mem::replace(&mut self.previous, application) {
            client_runtime::session::release_off_frame(retired);
        }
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
        let server = self.server.clone();
        let inputs = self.inputs.clone();
        let items = self.items.clone();
        let previous = self.previous.clone();
        let previous_assets = self.previous_assets.clone();
        let kept = self.kept;
        let entity_context = self.entity_context.clone();
        let revision = self.revision;
        let generation = self.generation;
        let (tx, rx) = mpsc::sync_channel(1);
        let (carrier_tx, carrier_rx) = mpsc::sync_channel(1);
        self.pending = Some(Pending {
            revision,
            generation,
            result: Mutex::new(rx),
            carrier: Mutex::new(carrier_rx),
            early: None,
        });
        let work = move || {
            let start = Instant::now();
            let _zone = bevy::log::info_span!("pack_apply.prepare").entered();
            let result = ValidatedPackStack::compose(&globals, &server)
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
                                Arc::new(super::block_overlay::CompiledBlockOverlay {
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
                                .filter(|_| generation != 0)
                                .and_then(|preparer| {
                                    previous
                                        .as_ref()
                                        .and_then(|old| old.prepared_actor_artwork.as_ref())
                                        .and_then(|prepared| prepared.block_items_for(&assets))
                                        .or_else(|| preparer.prepare(&assets))
                                });
                        application.prepare_actor_artwork(
                            artwork.as_ref().filter(|_| generation != 0),
                            blocks,
                        );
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
                        revision,
                        generation,
                        application,
                        assets,
                        environment,
                        elapsed,
                    }
                });
            let _ = tx.send(result);
        };
        #[cfg(not(target_arch = "wasm32"))]
        std::thread::spawn(work);
        #[cfg(target_arch = "wasm32")]
        crate::browser::jobs::reload(work);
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
    if let (Some(gpu), Some(current)) = (gpu_reload.as_ref(), textures.as_ref()) {
        start_early_geometry(&mut reload, world.stream.as_ref(), current, &chunks, gpu);
    }
    let result = reload
        .ready
        .take()
        .map(|prepared| (prepared.revision, prepared.generation, Ok(prepared)))
        .or_else(|| {
            reload.pending.as_ref().and_then(|rx| {
                match rx
                    .result
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .try_recv()
                {
                    Ok(result) => Some((rx.revision, rx.generation, result)),
                    Err(mpsc::TryRecvError::Empty) => None,
                    Err(mpsc::TryRecvError::Disconnected) => Some((
                        rx.revision,
                        rx.generation,
                        Err("Resource pack worker stopped".to_owned()),
                    )),
                }
            })
        });
    if let Some((revision, generation, result)) = result {
        reload.pending = None;
        let result = if revision == reload.revision && generation == reload.generation {
            Some(result)
        } else {
            if let (Some(gpu), Some(current)) = (gpu_reload.as_ref(), textures.as_ref()) {
                gpu.cancel_except(current.binding_identity());
            }
            None
        };
        match result {
            Some(Ok(prepared))
                if prepared.revision == reload.revision
                    && prepared.generation == reload.generation =>
            {
                let candidate = render_scene::ChunkTextureAssets::with_revision(
                    prepared.assets.clone(),
                    prepared.revision,
                );
                if let (Some(gpu), Some(current)) = (gpu_reload.as_ref(), textures.as_ref())
                    && !Arc::ptr_eq(current.assets(), &prepared.assets)
                {
                    match reload.geometry.request(
                        &candidate,
                        current,
                        world.stream.as_ref(),
                        &chunks,
                        gpu,
                    ) {
                        Ok(true) => {}
                        Ok(false) => {
                            reload.ready = Some(prepared);
                            return;
                        }
                        Err(error) => {
                            gpu.cancel_except(current.binding_identity());
                            reload.error = Some(error);
                            reload.applied = reload.revision;
                            reload.loading_screen_requested = false;
                            return;
                        }
                    }
                    match gpu.status(candidate.binding_identity()) {
                        None => {
                            reload.ready = Some(prepared);
                            return;
                        }
                        Some(Err(error)) => {
                            gpu.cancel_except(current.binding_identity());
                            reload.error = Some(error);
                            reload.applied = reload.revision;
                            reload.loading_screen_requested = false;
                            return;
                        }
                        Some(Ok(())) => {}
                    }
                } else if let (Some(gpu), Some(current)) = (gpu_reload.as_ref(), textures.as_ref())
                {
                    gpu.cancel_except(current.binding_identity());
                }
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
                    reload.geometry = Default::default();
                    if let (Some(gpu), Some(current)) = (gpu_reload.as_ref(), textures.as_ref()) {
                        gpu.cancel_except(current.binding_identity());
                    }
                    reload.error = Some(
                        "Block-entity artwork cannot fit cached canvases and sign capacity"
                            .to_owned(),
                    );
                    reload.applied = reload.revision;
                    reload.loading_screen_requested = false;
                    return;
                }
                if let Some(gpu) = gpu_reload.as_ref()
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
                let entities_changed = reload.previous.as_ref().is_none_or(|old| {
                    !same_optional(&old.entities, &prepared.application.entities)
                });
                let sounds_changed = reload.previous.as_ref().is_none_or(|old| {
                    !same_optional(&old.server_sounds, &prepared.application.server_sounds)
                });
                let items_changed = reload.previous.as_ref().is_none_or(|old| {
                    !same_optional(&old.item_icons, &prepared.application.item_icons)
                        || !same_optional(
                            &old.item_components,
                            &prepared.application.item_components,
                        )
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
                if let Some(stream) = world.stream.as_mut() {
                    if terrain_identity_changed
                        && Arc::ptr_eq(stream.runtime_assets(), &prepared.assets)
                    {
                        stream.reload_far_terrain_resources();
                    } else {
                        stream.reload_resource_assets(prepared.assets.clone());
                    }
                    if let Some(tints) = biome_tints.as_mut() {
                        crate::runtime::world::synchronize_biome_tints(stream, tints);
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
                world.pack_entities = packs.entities.clone();
                world.prepared_actor_artwork = packs.prepared_actor_artwork.clone();
                if items_changed {
                    world.session_items = Some(Arc::new(
                        client_presentation::session_assets::SessionItems {
                            components: packs.item_components.clone().unwrap_or_default(),
                            icons: packs.item_icons.clone(),
                        },
                    ));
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
                reload.applied = prepared.revision;
                reload.last_duration = Some(prepared.elapsed);
                reload.error = None;
                reload.loading_screen_requested = false;
            }
            Some(Ok(_)) | None => {}
            Some(Err(error)) => {
                if let (Some(gpu), Some(current)) = (gpu_reload.as_ref(), textures.as_ref()) {
                    gpu.cancel_except(current.binding_identity());
                }
                reload.error = Some(error);
                reload.applied = reload.revision;
                reload.loading_screen_requested = false;
            }
        }
    }
    if reload.pending.is_none() && reload.ready.is_none() && reload.applied != reload.revision {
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
    let Some(pending) = reload.pending.as_mut() else {
        return;
    };
    if pending.revision != reload.revision || pending.generation != reload.generation {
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
        let candidate = render_scene::ChunkTextureAssets::with_revision(assets, pending.revision);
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
