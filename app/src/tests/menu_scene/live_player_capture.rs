//! When a session with a server entity pack captures the live player for the UI's player models.

use super::{hud_visibility::fixture_world, *};
use crate::ui_runtime::presentation::prepare_ui_runtime;
use launcher::menu::settings_options::SettingId;

/// A session whose server pack supplies entities, with the HUD paper doll turned off.
fn pack_world() -> World {
    let mut world = fixture_world();
    let mut client = world.resource_mut::<ClientWorld>();
    let entities = client.entity_assets.clone().expect("fixture entities");
    client.connection.pack_entities = Some(Arc::new(assets::SessionEntityPack {
        assets: entities,
        textures: Arc::from([]),
        bindings: Arc::from([]),
        equipment: None,
        material_report: None,
    }));
    world
        .resource_mut::<MenuRuntime>()
        .set_session_option(SettingId::HidePaperdoll, Some(1));
    world.resource_scope(|world, mut player: Mut<PlayerRuntime>| {
        player
            .inventory
            .ledger_mut()
            .apply(&protocol::InventoryEvent::Authority(
                protocol::InventoryAuthority::Server,
            ));
        world
            .resource_mut::<UiRuntimeResource>()
            .publish_local_runtime_id(&mut player, 1, 1)
            .unwrap();
    });
    world
}

/// Prepares one frame; whether it captured the live player.
fn captures(world: &mut World) -> bool {
    world.run_system_cached(prepare_ui_runtime).unwrap();
    world
        .resource::<UiPresentationResource>()
        .live_model_captured()
}

/// Presses the inventory key; whether the inventory is then open.
fn toggle_inventory(world: &mut World) -> bool {
    world.resource_scope(|world, mut player: Mut<PlayerRuntime>| {
        let mut runtime = world.resource_mut::<UiRuntimeResource>();
        runtime.toggle_inventory(&mut player, None);
        runtime.inventory_open()
    })
}

/// A server entity pack alone captures nothing; the first frame of a container screen does,
/// before any frame has drawn its model.
#[test]
fn a_pack_session_captures_the_player_only_from_the_first_frame_that_may_show_it() {
    let mut world = pack_world();
    for _ in 0..3 {
        assert!(!captures(&mut world), "no player model is up");
    }
    assert!(toggle_inventory(&mut world));
    assert!(captures(&mut world), "the inventory's first frame");
    assert!(!toggle_inventory(&mut world));
    assert!(!captures(&mut world), "the closed inventory");
}

/// A pack HUD's own player model may show on any frame, so it is captured even while hidden.
#[test]
fn a_pack_hud_model_is_captured_before_it_first_shows() {
    let mut world = pack_world();
    assert!(!captures(&mut world));
    let file = |path: &str, text: &str| (path.to_owned(), text.as_bytes().to_vec());
    world
        .resource_mut::<UiPresentationResource>()
        .set_server_ui_pack(&ServerUiPack {
            ui_layers: vec![vec![
                file("ui/_ui_defs.json", r#"{"ui_defs":["ui/hud_screen.json"]}"#),
                file(
                    "ui/hud_screen.json",
                    r#"{"namespace":"hud","hud_screen":{"type":"screen","controls":[
                        {"doll":{"type":"custom","renderer":"paper_doll_renderer",
                            "size":[40,78],"visible":false}}]}}"#,
                ),
            ]],
            ..Default::default()
        });
    assert!(captures(&mut world));
}
