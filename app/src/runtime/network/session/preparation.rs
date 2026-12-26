//! Shared pack and registry preparation at the login bootstrap boundary.
use super::PackApplication;
use std::sync::Arc;

/// Immutable inputs captured by the host before opening one session.
#[derive(Clone)]
pub(crate) struct Preparation {
    pub(crate) registry_base: client_packs::session_registries::RegistryBase,
    pub(crate) session_generation: simulation_clock::identity::SessionGeneration,
    pub(crate) actor_artwork: Option<render_model::ActorArtworkPages>,
    pub(crate) ui_catalog: Option<Arc<json_ui::Catalog>>,
    pub(crate) globals: Option<super::super::pack_reload::JoinLayers>,
    pub(crate) entity_context: pack_runtime::entity_pack::CompileContext,
    pub(crate) physical_memory_bytes: u64,
}

impl Preparation {
    /// Compiles one join against its captured carriers, abandoning superseded work.
    pub(crate) fn run(
        self,
        handoff: protocol::ResourcePackHandoff,
        game_data: &protocol::GameData,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Option<Result<client_session::PreparedSession<PackApplication>, String>> {
        let profile = bridge::join_profile::JoinProfile::current();
        let _preparation = profile.stage("pack_and_registry_preparation");
        let started = web_time::Instant::now();
        let validation = profile.stage("pack_validation");
        let preparation =
            pack_runtime::prepare_session_packs(handoff, game_data, self.physical_memory_bytes);
        drop(validation);
        if cancelled() {
            return None;
        }
        let compilation = profile.stage("pack_compilation");
        let compiled_under =
            client_packs::resource_packs::reuse::CompileEnvironment::current(&self.entity_context);
        let mut prepared = client_packs::resource_packs::join::prepare_join(
            &preparation,
            game_data,
            &self.entity_context,
            cancelled,
            client_packs::resource_packs::join::JoinBases {
                actor_artwork: self.actor_artwork.as_ref(),
                ui_catalog: self.ui_catalog.as_ref(),
                globals: self.globals.as_ref().map(|globals| globals.stack.as_ref()),
            },
        );
        let environment = prepared
            .as_mut()
            .and_then(|result| result.as_mut().ok())
            .filter(|_| !cancelled())
            .and_then(|packs| self.globals.as_ref()?.prepare(packs, &self.entity_context));
        let compiled = prepared.iter().flatten();
        // A refused or cancelled compile returns no stack, but may have read a kept one.
        let kept = client_packs::resource_packs::compiled_stacks().stacks();
        client_packs::resource_packs::reuse::release_reads(
            compiled
                // The compiled stack lacks a server pack the player's own copy replaced.
                .flat_map(|packs| [&packs.admission, &packs.server])
                .filter_map(|admission| admission.stack())
                .chain(kept.iter().map(Arc::as_ref))
                .chain(self.globals.as_ref().map(|globals| globals.stack.as_ref())),
        );
        drop(compilation);
        if preparation.has_applied_packs() && prepared.is_some() {
            bevy::log::info!(
                elapsed_ms = started.elapsed().as_secs_f64() * 1e3,
                "server resource packs prepared for the join"
            );
        }
        let mut packs = match prepared? {
            Ok(packs) => packs,
            Err(error) => return Some(Err(error.to_string())),
        };
        let _registries = profile.stage("session_registries");
        // Parse the fixed retail table here before the world seeds its item state.
        drop(protocol::vanilla_item_registry());
        packs.registries = Some(self.registry_base.prepare(
            self.session_generation,
            game_data.world.block_network_ids_are_hashes,
            &preparation.inputs.blocks,
            game_data.items.registry.as_ref().ok(),
            &packs,
            cancelled,
        )?);
        if let (Some(globals), Some(environment)) = (&self.globals, environment) {
            globals.finish(
                &mut packs,
                self.session_generation.get(),
                self.actor_artwork.as_ref(),
                environment,
                compiled_under,
                started,
            );
        }
        Some(Ok(client_session::PreparedSession {
            custom_blocks: preparation.inputs.blocks.clone(),
            packs_applied: preparation.has_applied_packs(),
            packs,
        }))
    }
}
