//! Compiles a join's server and player packs into its first presentation.

use std::sync::Arc;

use resource_pack::{LayeredPackView, PackAdmission};

use super::{PackApplication, entity_artwork_base, reuse, server_facts, terrain_identity};

/// The carrier snapshots and player packs a join's presentation is prepared over on the session
/// worker.
#[derive(Clone, Copy, Default)]
pub(in crate::runtime::network) struct JoinBases<'a> {
    pub(in crate::runtime::network) actor_artwork: Option<&'a render_model::ActorArtworkPages>,
    pub(in crate::runtime::network) ui_catalog: Option<&'a Arc<json_ui::Catalog>>,
    /// The player's active packs, which lie below the server's.
    pub(in crate::runtime::network) globals: Option<&'a resource_pack::ValidatedPackStack>,
}

impl JoinBases<'_> {
    /// The player's packs below `server`'s, so the session's first frame already shows them.
    /// `None` without any, or when both exceed the stack bounds; the reload after the join then
    /// reports that.
    fn compose(
        &self,
        server: &resource_pack::ValidatedPackStack,
    ) -> Option<Arc<resource_pack::ValidatedPackStack>> {
        let globals = self.globals.filter(|globals| !globals.packs().is_empty())?;
        resource_pack::ValidatedPackStack::compose(globals, server)
            .ok()
            .map(Arc::new)
    }
}

/// Prepares a validated join on idle world cores, reusing an equivalent recent stack.
/// Keeps the compiled result for the next join; returns None after cancellation.
pub(in crate::runtime::network) fn prepare_join(
    preparation: &pack_runtime::PackPreparation,
    game_data: &protocol::GameData,
    cancelled: &(dyn Fn() -> bool + Sync),
    bases: JoinBases<'_>,
) -> Option<Result<PackApplication, pack_runtime::RequiredPackRejected>> {
    let profile = bridge::join_profile::JoinProfile::current();
    let prepare = || {
        profile.run(|| prepare_join_with(&reuse::LATEST, preparation, game_data, cancelled, bases))
    };
    #[cfg(not(target_arch = "wasm32"))]
    if preparation.has_packs()
        || bases
            .globals
            .is_some_and(|globals| !globals.packs().is_empty())
    {
        return chunk_pipeline::on_idle_world_cores(prepare);
    }
    prepare()
}

/// [`prepare_join`] against an explicit set of kept stacks.
pub(super) fn prepare_join_with(
    kept: &reuse::CompiledStacks,
    preparation: &pack_runtime::PackPreparation,
    game_data: &protocol::GameData,
    cancelled: &(dyn Fn() -> bool + Sync),
    bases: JoinBases<'_>,
) -> Option<Result<PackApplication, pack_runtime::RequiredPackRejected>> {
    let environment = reuse::CompileEnvironment::current();
    let server = match &preparation.admission {
        PackAdmission::None => {
            resource_pack::validate_handoff(protocol::ResourcePackHandoff::default())
        }
        PackAdmission::Validated(stack) => Arc::clone(stack),
    };
    let composed = bases.compose(&server);
    let packs = preparation.prepare_application(
        |preparation| {
            let stack = match (&composed, &preparation.admission) {
                (Some(stack), _) | (None, PackAdmission::Validated(stack)) => Arc::clone(stack),
                (None, PackAdmission::None) => {
                    return Some(PackApplication {
                        inputs: Arc::clone(&preparation.inputs),
                        ..Default::default()
                    });
                }
            };
            let mut packs = reuse::compile_reusing(
                kept,
                stack,
                Arc::clone(&preparation.inputs),
                &environment,
                cancelled,
            )?;
            if composed.is_some() {
                (packs.extension_marker, packs.property_defaults) =
                    server_facts(&LayeredPackView::new(Arc::clone(&server)));
                packs.server_packs = Some(Arc::clone(&server));
            }
            Some(packs)
        },
        |packs| {
            packs.item_components =
                client_ui::ui_runtime::item_facts::SessionItemComponents::from_game_data(game_data);
        },
    )?;
    Some(packs.map(|mut packs| {
        if let PackAdmission::Validated(stack) = &packs.admission {
            packs.terrain_identity = terrain_identity(stack, &packs.dependencies);
        }
        let stack_artwork = packs.entity_artwork.clone();
        let artwork = bases
            .actor_artwork
            .map(|current| entity_artwork_base(current, stack_artwork.as_deref()));
        packs.prepare_actor_artwork(artwork, None);
        let source_ui = packs.server_ui.clone();
        packs.prepare_ui_catalog(bases.ui_catalog);
        let now = reuse::CompileEnvironment::current();
        kept.keep_join(environment, &now, &packs, source_ui, cancelled);
        packs
    }))
}
