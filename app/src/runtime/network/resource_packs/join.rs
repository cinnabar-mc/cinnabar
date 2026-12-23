//! Prepares a join's packs on the session worker over the carriers its host captured.

use std::sync::Arc;

use pack_runtime::entity_pack::CompileContext;
use resource_pack::{LayeredPackView, PackAdmission};

use super::{PackApplication, entity_artwork_base, reuse, terrain_identity};
use crate::runtime::network::entity_pack::pack_property_defaults;

/// The carrier snapshots and player packs a join is prepared over on the session worker.
#[derive(Clone, Copy, Default)]
pub(in crate::runtime::network) struct JoinBases<'a> {
    pub(in crate::runtime::network) actor_artwork: Option<&'a render_model::ActorArtworkPages>,
    pub(in crate::runtime::network) ui_catalog: Option<&'a Arc<json_ui::Catalog>>,
    /// The player's active packs, which lie below the server's.
    pub(in crate::runtime::network) globals: Option<&'a resource_pack::ValidatedPackStack>,
}

/// Prepares a validated join on idle world cores, reusing an equivalent recent stack.
/// Keeps the compiled result for the next join; returns None after cancellation.
pub(in crate::runtime::network) fn prepare_join(
    preparation: &pack_runtime::PackPreparation,
    game_data: &protocol::GameData,
    entity_context: &CompileContext,
    cancelled: &(dyn Fn() -> bool + Sync),
    bases: JoinBases<'_>,
) -> Option<Result<PackApplication, pack_runtime::RequiredPackRejected>> {
    let profile = bridge::join_profile::JoinProfile::current();
    let prepare = || {
        profile.run(|| {
            prepare_join_with(
                &reuse::LATEST,
                preparation,
                game_data,
                entity_context,
                cancelled,
                bases,
            )
        })
    };
    #[cfg(not(target_arch = "wasm32"))]
    if preparation.has_packs() || bases.globals.is_some_and(|stack| !stack.packs().is_empty()) {
        return chunk_pipeline::on_idle_world_cores(prepare);
    }
    prepare()
}

/// [`prepare_join`] against an explicit set of kept stacks.
pub(super) fn prepare_join_with(
    kept: &reuse::CompiledStacks,
    preparation: &pack_runtime::PackPreparation,
    game_data: &protocol::GameData,
    entity_context: &CompileContext,
    cancelled: &(dyn Fn() -> bool + Sync),
    bases: JoinBases<'_>,
) -> Option<Result<PackApplication, pack_runtime::RequiredPackRejected>> {
    let environment = reuse::CompileEnvironment::current(entity_context);
    let server = match &preparation.admission {
        PackAdmission::None => resource_pack::validate_handoff(Default::default()),
        PackAdmission::Validated(stack) => Arc::clone(stack),
    };
    // Packs that together exceed the stack bounds are left to the reload, which reports it.
    let stack = bases
        .globals
        .and_then(|globals| resource_pack::ValidatedPackStack::compose(globals, &server).ok())
        .map_or_else(|| Arc::clone(&server), Arc::new);
    let composed = !Arc::ptr_eq(&stack, &server);
    let packs = preparation.prepare_application(
        |preparation| {
            let inputs = Arc::clone(&preparation.inputs);
            if stack.packs().is_empty() && stack.rejections().is_empty() {
                return Some(PackApplication {
                    inputs,
                    ..Default::default()
                });
            }
            reuse::compile_reusing(kept, Arc::clone(&stack), inputs, &environment, cancelled)
        },
        |packs| {
            // A reused compile holds its own copy of the server's archives; keep only that one.
            packs.server = match &packs.admission {
                PackAdmission::Validated(compiled)
                    if composed && !Arc::ptr_eq(compiled, &stack) =>
                {
                    PackAdmission::Validated(Arc::new(compiled.top_layers_of(&server)))
                }
                _ if composed => preparation.admission.clone(),
                admission => admission.clone(),
            };
            // Only the server may offer an experience or declare entity property defaults.
            let view = LayeredPackView::new(server);
            packs.extension_marker = view
                .read_capped(
                    server_experience::policy::MARKER_PATH,
                    server_experience::policy::MAX_MARKER_BYTES as u64,
                )
                .map(Arc::from);
            packs.property_defaults = pack_property_defaults(&view);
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
        let now = reuse::CompileEnvironment::current(entity_context);
        kept.keep_join(environment, &now, &packs, source_ui, cancelled);
        packs
    }))
}
