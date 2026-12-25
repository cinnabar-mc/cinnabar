//! One broken server-pack container screen leaves JSON-UI containers working, on that server and
//! on later ones.

use super::*;
use crate::ui_runtime::presentation::forms::ServerUiPack;

/// Opens a small chest under a pack whose chest screen is `definition`, or under no pack, and
/// counts the cells JSON-UI draws.
fn chest_cells(presentation: &mut UiPresentationRuntime, definition: Option<&str>) -> usize {
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = opened(&mut player, protocol::WINDOW_TYPE_CONTAINER, 27);
    runtime.set_server_ui(definition.map(|definition| {
        let chest = format!(r#"{{"namespace":"chest","small_chest_screen":{definition}}}"#);
        Arc::new(ServerUiPack {
            ui_layers: vec![vec![
                (
                    "ui/_ui_defs.json".into(),
                    br#"{"ui_defs":["ui/chest.json"]}"#.to_vec(),
                ),
                ("ui/chest.json".into(), chest.into_bytes()),
            ]],
            ..Default::default()
        })
    }));
    presentation
        .build(
            &player,
            &runtime,
            0,
            [1280, 720],
            DpiScale::new(1.0).unwrap(),
        )
        .unwrap();
    presentation.engine_container_cells().len()
}

#[test]
fn a_broken_pack_chest_draws_vanilla_and_spares_later_servers() {
    /// A chest screen of its own that shows only the nine hotbar cells.
    const HOTBAR_ONLY: &str = r#"{"controls":[{"hotbar":{
        "type":"grid","size":[162,18],"grid_dimensions":[9,1],
        "collection_name":"hotbar_items","grid_item_template":"chest.hotbar_items_cell"}}]}"#;
    let mut presentation = crate::test_support::drawn_container(None, [1280, 720]);
    let vanilla = chest_cells(&mut presentation, None);
    assert_eq!(vanilla, 27 + 36);
    assert_eq!(
        chest_cells(&mut presentation, Some(r#"{"ignored":true}"#)),
        vanilla,
        "the broken chest draws vanilla's"
    );
    assert_eq!(
        chest_cells(&mut presentation, Some(HOTBAR_ONLY)),
        9,
        "the next server's own chest draws"
    );
    assert_eq!(chest_cells(&mut presentation, None), vanilla);
}
