use std::sync::Arc;

use crate::runtime::{
    network::{
        pack_reload::PackReload,
        pack_reload_tests::{app_with_assets, settle},
    },
    world::ClientWorld,
};
use client_packs::{
    resource_packs::{
        join::{JoinBases, prepare_join_with},
        reuse::CompiledStacks,
    },
    test_support::{every_subscriber_archive, overlay_cache},
};
use client_shell::ui_resources::UiRuntimeResource;
use pack_runtime::entity_pack::CompileContext;

/// Whether both hold the very same compiled output.
fn same<T>(left: &Option<Arc<T>>, right: &Option<Arc<T>>) -> bool {
    matches!((left, right), (Some(left), Some(right)) if Arc::ptr_eq(left, right))
}

// The reload every join starts publishes the join's outputs, so the UI keeps its packed atlases.
#[test]
fn the_post_join_reload_publishes_the_join_outputs() {
    let _cache = overlay_cache();
    let _sounds = client_audio::audio::SERVER_SOUNDS_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let kept: &'static CompiledStacks = Box::leak(Box::new(CompiledStacks::new()));
    let game_data = protocol::GameData::default();
    let preparation = pack_runtime::prepare_session_packs(
        protocol::ResourcePackHandoff::from_archives(vec![every_subscriber_archive(47, b"a=b")]),
        &game_data,
        u64::MAX,
    );
    let joined = prepare_join_with(
        kept,
        &preparation,
        &game_data,
        &CompileContext::default(),
        &|| false,
        JoinBases::default(),
    )
    .expect("an uncancelled join completes")
    .expect("optional packs never refuse the join");
    let mut app = app_with_assets(Arc::new(assets::RuntimeAssets::diagnostic()));
    app.insert_resource(PackReload::with_kept_stacks(kept));
    app.world_mut()
        .resource_mut::<PackReload>()
        .begin_session(1, &joined);
    settle(&mut app, 1);
    assert!(app.world().resource::<PackReload>().error().is_none());
    let ui = app.world().resource::<UiRuntimeResource>();
    assert!(same(
        &Some(ui.session_glyphs().clone()),
        &joined.glyph_sheets
    ));
    assert!(same(&ui.server_ui().cloned(), &joined.server_ui));
    let world = app.world().resource::<ClientWorld>();
    assert!(same(&world.connection.pack_entities, &joined.entities));
}
