//! Startup carriers and a single-use environment handoff for the current player stack.
use super::*;
use client_presentation::presentation::equipment::BlockItemPreparer;
use pack_runtime::reload_diff::{Dependencies, Subscriber};

#[derive(Clone)]
pub(crate) struct JoinLayers {
    pub(crate) stack: Arc<ValidatedPackStack>,
    carriers: Option<Carriers>,
}

#[derive(Clone)]
struct Carriers {
    assets: Arc<assets::RuntimeAssets>,
    environment: EnvironmentBase,
    blocks: Option<BlockItemPreparer>,
    has_equipment: bool,
    ready: Arc<Mutex<Option<Joined>>>,
}

struct Joined {
    generation: u64,
    dependencies: std::sync::Weak<Dependencies>,
    environment: PreparedEnvironment,
    assets: std::sync::Weak<assets::RuntimeAssets>,
    compiled_under: resource_packs::reuse::CompileEnvironment,
    elapsed: Duration,
}

impl std::fmt::Debug for JoinLayers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JoinLayers")
            .field("stack", &self.stack)
            .finish_non_exhaustive()
    }
}

impl JoinLayers {
    /// A new selection cannot adopt work from the previous selection.
    pub(crate) fn new(stack: Arc<ValidatedPackStack>) -> Self {
        Self {
            stack,
            carriers: None,
        }
    }

    /// Captures the immutable startup resources once they are installed.
    pub(super) fn capture(
        &mut self,
        assets: &Arc<assets::RuntimeAssets>,
        environment: &EnvironmentPublication<'_, '_>,
        equipment: Option<&client_presentation::presentation::equipment::EquipmentRuntime>,
    ) {
        if self.carriers.as_ref().is_some_and(|base| {
            Arc::ptr_eq(&base.assets, assets) && base.has_equipment == equipment.is_some()
        }) {
            return;
        }
        if let Some(environment) = environment.base() {
            self.carriers = Some(Carriers {
                assets: Arc::clone(assets),
                environment,
                has_equipment: equipment.is_some(),
                blocks: equipment.and_then(|equipment| equipment.block_item_preparer()),
                ready: Arc::default(),
            });
        }
    }

    /// Finishes the terrain overlay before registry preparation selects the session carrier.
    pub(crate) fn prepare(
        &self,
        packs: &mut PackApplication,
        context: &CompileContext,
    ) -> Option<PreparedEnvironment> {
        let base = self.carriers.as_ref()?;
        let stack = match &packs.admission {
            // No layers still needs a fresh environment built from the startup carriers.
            PackAdmission::None => empty_stack(),
            // Optional layers sharing the server allocation failed to compose. Reload reports it.
            PackAdmission::Validated(stack)
                if !packs.inputs.stack_required
                    && matches!(&packs.server, PackAdmission::Validated(server) if Arc::ptr_eq(stack, server)) =>
            {
                return None;
            }
            PackAdmission::Validated(stack) => Arc::clone(stack),
        };
        let prepare = |packs: &mut PackApplication| {
            let view = resource_pack::LayeredPackView::new(stack.clone());
            let (environment, ()) = parallel(
                || {
                    prepare_environment(
                        &view,
                        &base.environment,
                        context.vanilla_refs.as_deref(),
                        true,
                        true,
                    )
                },
                || prepare_biomes(packs, &stack, &base.assets),
            );
            Arc::make_mut(&mut packs.dependencies).extend(environment.dependencies.clone());
            packs.terrain_identity = resource_packs::terrain_identity(&stack, &packs.dependencies);
            environment
        };
        #[cfg(not(target_arch = "wasm32"))]
        let environment = chunk_pipeline::on_idle_world_cores(|| prepare(packs));
        #[cfg(target_arch = "wasm32")]
        let environment = prepare(packs);
        Some(environment)
    }

    /// Keeps the environment only for this bootstrap's exact dependencies and asset allocation.
    pub(crate) fn finish(
        &self,
        packs: &mut PackApplication,
        generation: u64,
        current: Option<&render_model::ActorArtworkPages>,
        environment: PreparedEnvironment,
        compiled_under: resource_packs::reuse::CompileEnvironment,
        started: Instant,
    ) {
        let base = self.carriers.as_ref().expect("prepared join");
        let assets = &packs
            .registries
            .as_ref()
            .expect("prepared registries")
            .assets;
        let weak = Arc::downgrade(assets);
        if let Some(blocks) = base
            .blocks
            .as_ref()
            .and_then(|preparer| preparer.prepare(assets))
        {
            let artwork = current.map(|art| {
                resource_packs::entity_artwork_base(art, packs.entity_artwork.as_deref()).clone()
            });
            packs.prepare_actor_artwork(artwork.as_ref(), Some(blocks));
        }
        let mut ready = base.ready.lock().unwrap_or_else(|error| error.into_inner());
        if ready
            .as_ref()
            .is_none_or(|previous| previous.generation <= generation)
        {
            *ready = Some(Joined {
                generation,
                dependencies: Arc::downgrade(&packs.dependencies),
                environment,
                assets: weak,
                compiled_under,
                elapsed: started.elapsed(),
            });
        }
    }
}

impl PackReload {
    /// Detaches the handoff so even a worker finishing after cancellation cannot refill it.
    pub(crate) fn discard_join(&mut self) {
        let Some(base) = self.globals.carriers.as_mut() else {
            return;
        };
        let ready = std::mem::take(&mut base.ready);
        let result = ready
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        if let Some(result) = result {
            client_runtime::session::release_off_frame(result);
        }
    }

    /// Publishes the remaining join resources through the usual atomic publication boundary.
    pub(crate) fn adopt_join(
        &mut self,
        packs: &PackApplication,
        assets: &Arc<assets::RuntimeAssets>,
    ) {
        let Some(base) = self.globals.carriers.as_ref() else {
            return;
        };
        let Some(result) = base
            .ready
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
        else {
            return;
        };
        if result.generation != self.scope.generation()
            || !result
                .dependencies
                .ptr_eq(&Arc::downgrade(&packs.dependencies))
            || !result.assets.ptr_eq(&Arc::downgrade(assets))
            || result.compiled_under
                != resource_packs::reuse::CompileEnvironment::current(&self.entity_context)
        {
            client_runtime::session::release_off_frame(result);
            return;
        }
        self.geometry = Default::default();
        self.await_gpu(Box::new(Prepared {
            ticket: self.ticket(),
            application: packs.clone(),
            assets: Arc::clone(assets),
            environment: Some(result.environment),
            elapsed: result.elapsed,
        }));
    }
}

/// Tracks biome reads alongside block reads for subsequent incremental reloads.
pub(super) fn prepare_biomes(
    application: &mut PackApplication,
    stack: &Arc<ValidatedPackStack>,
    base: &assets::RuntimeAssets,
) {
    let _zone = bevy::log::info_span!("pack_apply.biome_overlay").entered();
    let mut biome_overlay = assets::BlockOverlay::default();
    let biome_view = resource_pack::LayeredPackView::tracked(stack.clone());
    apply_biome_overlay(&biome_view, base, &mut biome_overlay);
    Arc::make_mut(&mut application.dependencies)
        .entry(Subscriber::Blocks)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::network::session::Preparation;
    use client_packs::test_support::{archive, overlay_cache, registry_base};
    use simulation_clock::identity::SessionGeneration;

    /// Captures a worker before its bootstrap can finish or be cancelled.
    fn joining() -> (PackReload, impl FnOnce() -> PackApplication) {
        joining_with(
            protocol::ResourcePackHandoff::from_archives(vec![archive(
                0x659,
                &[("texts/en_US.lang", b"test.join=ok")],
            )]),
            Default::default(),
        )
    }

    /// Captures the carriers for a join with an explicit server stack and StartGame.
    fn joining_with(
        handoff: protocol::ResourcePackHandoff,
        game: protocol::GameData,
    ) -> (PackReload, impl FnOnce() -> PackApplication) {
        let mut reload = PackReload::default();
        reload.globals.carriers = Some(Carriers {
            assets: Arc::new(assets::RuntimeAssets::diagnostic()),
            environment: EnvironmentBase::new(Default::default(), None, Default::default()),
            blocks: None,
            has_equipment: false,
            ready: Arc::default(),
        });
        let preparation = Preparation {
            registry_base: registry_base(),
            session_generation: SessionGeneration::new(3),
            globals: Some(reload.globals.clone()),
            actor_artwork: None,
            ui_catalog: None,
            entity_context: CompileContext::default(),
            physical_memory_bytes: u64::MAX,
        };
        (reload, move || {
            preparation
                .run(handoff, &game, &|| false)
                .unwrap()
                .unwrap()
                .packs
        })
    }

    #[test]
    fn packless_join_adopts_custom_block_visuals_with_the_environment() {
        let _guard = overlay_cache();
        let game = protocol::GameData {
            custom_blocks: protocol::CustomBlocks::from_definitions([(
                "test:block",
                [10, 0, 0].as_slice(),
            )]),
            ..Default::default()
        };
        let (mut reload, prepare) = joining_with(Default::default(), game);
        let mut packs = prepare();
        let registries = packs.registries.take().unwrap();
        reload.begin_session(3, &packs);
        reload.adopt_join(&packs, &registries.assets);
        let Some(Finished::Ready(result)) = reload.take_result() else {
            panic!("missing packless join resources")
        };
        assert!(result.environment.is_some());
        let blocks = result
            .application
            .block_overlay
            .as_ref()
            .expect("custom block overlay");
        assert_eq!(blocks.overlay.visuals.len(), 1);
    }

    #[test]
    fn packless_and_required_joins_prepare_their_own_environment() {
        let _guard = overlay_cache();
        for handoff in [
            protocol::ResourcePackHandoff::default(),
            protocol::ResourcePackHandoff::from_archives(vec![archive(0x660, &[])])
                .with_required(true),
        ] {
            let (mut reload, prepare) = joining_with(handoff, Default::default());
            let mut packs = prepare();
            let registries = packs.registries.take().unwrap();
            reload.begin_session(3, &packs);
            reload.adopt_join(&packs, &registries.assets);
            assert!(
                matches!(reload.take_result(), Some(Finished::Ready(result)) if result.environment.is_some())
            );
        }
    }

    #[test]
    fn cancellation_discards_ready_and_late_join_environments() {
        let _guard = overlay_cache();
        for late in [false, true] {
            let (mut reload, prepare) = joining();
            let mut packs = if late {
                crate::game_session::EndCause::UserLeft.retire_packs(&mut reload, true, false);
                prepare()
            } else {
                let packs = prepare();
                reload.end_session();
                packs
            };
            let registries = packs.registries.take().unwrap();
            reload.begin_session(3, &packs);
            reload.adopt_join(&packs, &registries.assets);
            assert!(reload.take_result().is_none());
        }
    }

    #[test]
    fn join_hands_off_environment_and_the_exact_registry_carrier_once() {
        let _guard = overlay_cache();
        for stale in [false, true] {
            let (mut reload, prepare) = joining();
            let mut packs = prepare();
            let registries = packs.registries.take().unwrap();
            for subscriber in [
                Subscriber::Atmosphere,
                Subscriber::Particles,
                Subscriber::Blocks,
            ] {
                assert!(packs.dependencies.contains_key(&subscriber));
            }
            if stale {
                reload.request_globals(empty_stack());
            }
            reload.begin_session(3, &packs);
            reload.adopt_join(&packs, &registries.assets);
            if !stale {
                let Some(Finished::Ready(prepared)) = reload.take_result() else {
                    panic!("missing join resources")
                };
                assert!(prepared.environment.is_some());
                assert!(Arc::ptr_eq(&prepared.assets, &registries.assets));
            }
            reload.adopt_join(&packs, &registries.assets);
            assert!(reload.take_result().is_none());
        }
    }
}
