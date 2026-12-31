//! Explicit cross-crate UI fixtures, enabled only for development dependencies.

use crate::ui_runtime::{UiRuntime, presentation::UiPresentationRuntime};
use assets::{
    HudTexture, HudTextureRole, RuntimeFontCatalog, RuntimeHudCatalog, RuntimeUiAssets,
    UiAtlasPage, UiFile, UiTexturePlacement, encode_hud_catalog, encode_ui_catalog,
};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use ui_engine::test_support::fixture_font;

pub use crate::ui_runtime::presentation::forms::pack_harness;
pub use crate::ui_runtime::presentation::forms::snapshot::{rasterize, write as write_snapshot};

/// Builds every required HUD texture with deterministic synthetic pixels.
pub fn fixture_hud() -> Arc<RuntimeHudCatalog> {
    let textures = HudTextureRole::ALL
        .into_iter()
        .map(|role| {
            let [width, height] = role.expected_size();
            let rgba8 = [role as u8, 2, 3, 255]
                .repeat(width as usize * height as usize)
                .into_boxed_slice();
            HudTexture {
                role,
                source_bytes: rgba8.len() as u32,
                source_sha256: Sha256::digest(&rgba8).into(),
                pixels_sha256: Sha256::digest(&rgba8).into(),
                width,
                height,
                rgba8,
            }
        })
        .collect::<Vec<_>>();
    let manifest = assets::hud_source_manifest_sha256();
    let bytes = encode_hud_catalog(manifest, &textures).unwrap();
    Arc::new(RuntimeHudCatalog::decode(&bytes).unwrap())
}

/// A vanilla-shaped server form screen: a content factory selecting a long form
/// whose buttons come from the `form_buttons` collection.
const SERVER_FORM: &str = r##"{
  "namespace": "server_form",
  "third_party_server_screen": { "type": "screen", "$screen_content": "server_form.main_screen_content" },
  "main_screen_content": { "type": "panel", "size": [0, 0], "controls": [
    { "server_form_factory": { "type": "factory", "control_ids": { "long_form": "@server_form.long_form" } } } ] },
  "long_form": { "type": "stack_panel", "size": [200, "100%c"], "collection_name": "form_buttons",
    "factory": { "name": "buttons", "control_ids": { "button": "@server_form.form_button" } } },
  "form_button": { "type": "button", "size": ["100%", 30],
    "button_mappings": [ { "from_button_id": "button.menu_select", "to_button_id": "button.form_button_click", "mapping_type": "pressed" } ],
    "bindings": [ { "binding_type": "collection_details", "binding_collection_name": "form_buttons" } ],
    "controls": [ { "label": { "type": "label", "text": "#form_button_text", "bindings": [
      { "binding_type": "collection", "binding_collection_name": "form_buttons", "binding_name": "#form_button_text" } ] } },
      { "image": { "type": "image", "size": [16, 16], "bindings": [
        { "binding_type": "collection", "binding_collection_name": "form_buttons",
          "binding_name": "#form_button_texture", "binding_name_override": "#texture" },
        { "binding_type": "collection", "binding_collection_name": "form_buttons",
          "binding_name": "#form_button_texture_file_system", "binding_name_override": "#texture_file_system" } ] } } ] }
}"##;

/// Builds a minimal in-memory server-form carrier.
pub fn mini_carrier() -> Arc<RuntimeUiAssets> {
    mini_carrier_with_textures(&[])
}

pub(crate) fn mini_carrier_with_textures(textures: &[UiTexturePlacement]) -> Arc<RuntimeUiAssets> {
    carrier(&[("ui/server_form.json", SERVER_FORM)], textures)
}

/// The built-in chat pack needs a listed document and a root to host its editor.
pub fn frame_reuse_carrier() -> Arc<RuntimeUiAssets> {
    let common = r#"{"namespace":"common","base_screen":{"type":"screen",
        "controls":[{"root_screen_panel@$screen_content":{}}]}}"#;
    carrier(
        &[
            ("ui/chat_screen.json", r#"{"namespace":"chat"}"#),
            ("ui/server_form.json", SERVER_FORM),
            ("ui/ui_common.json", common),
        ],
        &[],
    )
}

/// Encodes `documents`, sorted by path as the format requires, with the index that lists them.
fn carrier(documents: &[(&str, &str)], textures: &[UiTexturePlacement]) -> Arc<RuntimeUiAssets> {
    let paths: Vec<_> = documents.iter().map(|(path, _)| *path).collect();
    let index = serde_json::json!({ "ui_defs": paths }).to_string();
    let files: Vec<_> = [
        ("ui/_global_variables.json", "{}"),
        ("ui/_ui_defs.json", index.as_str()),
    ]
    .iter()
    .chain(documents)
    .map(|(path, text)| UiFile {
        path: (*path).into(),
        bytes: text.as_bytes().into(),
    })
    .collect();
    let page = UiAtlasPage {
        width: 4,
        height: 4,
        rgba8: vec![255; 64].into(),
    };
    let bytes = encode_ui_catalog([1; 32], &[page], textures, &[], &files).unwrap();
    Arc::new(RuntimeUiAssets::decode(&bytes).unwrap())
}

/// A fixture grid of item cells: its collection, `[columns, rows]` and top-left corner in GUI px.
type CellGrid = (&'static str, [u32; 2], [u32; 2]);

/// The width and height of a fixture item cell in GUI px.
const CELL: u32 = 18;

/// A screen document in vanilla's collections. Each item cell is a button that draws its icon and
/// stack count, and presses between the grids reach nothing.
fn container_document(namespace: &str, screens: &[(&str, &[CellGrid])]) -> String {
    let mut document = serde_json::Map::new();
    document.insert("namespace".into(), namespace.into());
    for (screen, grids) in screens {
        let mut controls = Vec::new();
        for (collection, [columns, rows], offset) in *grids {
            let binding = |name: &str| {
                serde_json::json!([{"binding_type": "collection",
                    "binding_collection_name": collection, "binding_name": name}])
            };
            document.insert(
                format!("{collection}_cell"),
                serde_json::json!({"type": "button", "size": [CELL, CELL], "controls": [
                    {"icon": {"type": "custom", "renderer": "inventory_item_renderer",
                        "size": [16, 16], "bindings": binding("#item_renderer_data")}},
                    {"count": {"type": "label", "text": "#inventory_stack_count",
                        "localize": false, "bindings": binding("#inventory_stack_count")}}
                ]}),
            );
            controls.push(serde_json::json!({(*collection): {
                "type": "grid", "size": [columns * CELL, rows * CELL], "offset": offset,
                "anchor_from": "top_left", "anchor_to": "top_left",
                "grid_dimensions": [columns, rows], "collection_name": collection,
                "grid_item_template": format!("{namespace}.{collection}_cell")
            }}));
        }
        document.insert(
            (*screen).into(),
            serde_json::json!({"type": "screen", "controls": controls}),
        );
    }
    serde_json::Value::Object(document).to_string()
}

/// A carrier holding the personal inventory, crafting table and chest screens, so container tests
/// draw and press real engine cells without the installed carriers.
pub fn container_carrier() -> Arc<RuntimeUiAssets> {
    const INVENTORY: CellGrid = ("inventory_items", [9, 3], [20, 140]);
    const HOTBAR: CellGrid = ("hotbar_items", [9, 1], [20, 200]);
    const RESULT: CellGrid = ("crafting_output_items", [1, 1], [180, 30]);
    let chest = container_document(
        "chest",
        &[
            (
                "small_chest_screen",
                &[("container_items", [9, 3], [20, 20]), INVENTORY, HOTBAR],
            ),
            (
                "large_chest_screen",
                &[("container_items", [9, 6], [20, 20]), INVENTORY, HOTBAR],
            ),
        ],
    );
    let crafting = container_document(
        "crafting",
        &[
            (
                "inventory_screen",
                &[
                    ("armor_items", [1, 4], [20, 20]),
                    ("offhand_items", [1, 1], [60, 20]),
                    ("crafting_input_items", [2, 2], [100, 20]),
                    RESULT,
                    INVENTORY,
                    HOTBAR,
                ],
            ),
            (
                "crafting_screen",
                &[
                    ("crafting_input_items", [3, 3], [100, 20]),
                    RESULT,
                    INVENTORY,
                    HOTBAR,
                ],
            ),
        ],
    );
    carrier(
        &[
            ("ui/chest.json", chest.as_str()),
            ("ui/crafting.json", crafting.as_str()),
        ],
        &[],
    )
}

/// A presentation over [`container_carrier`] that has drawn nothing, as in gameplay.
pub fn undrawn_container() -> UiPresentationRuntime {
    let mut presentation = UiPresentationRuntime::new(fixture_font()).unwrap();
    presentation
        .enable_json_ui_inline(container_carrier())
        .unwrap();
    presentation
}

/// A presentation that last drew a throwaway session's container at `size`: a chest with
/// `storage` slots, else the personal inventory. Input tests press its cells.
pub fn drawn_container(storage: Option<usize>, size: [u32; 2]) -> UiPresentationRuntime {
    use protocol::{
        ContainerIdentity, ContainerOpenEvent, InventoryContentEvent, InventoryEvent,
        NetworkItemStack,
    };
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = inventory_session(&mut player);
    if let Some(slots) = storage {
        let window = ContainerIdentity::window(7);
        let open = InventoryEvent::Open(ContainerOpenEvent {
            container: window,
            window_type: protocol::WINDOW_TYPE_CONTAINER,
            position: [0, 64, 0],
            runtime_entity_id: -1,
        });
        let content = InventoryEvent::Content(InventoryContentEvent {
            container: ContainerIdentity {
                slot_type: Some(protocol::CONTAINER_NAME_LEVEL_ENTITY),
                ..window
            },
            slots: vec![NetworkItemStack::empty(); slots].into(),
            storage_item: NetworkItemStack::empty(),
        });
        for (sequence, event) in [(1, open), (2, content)] {
            runtime
                .enqueue_inventory_event(&mut player, 1, sequence, event)
                .unwrap();
        }
        runtime.drain_pending_inventory(&mut player);
    } else {
        runtime.toggle_inventory(&mut player, None);
    }
    let mut presentation = undrawn_container();
    presentation
        .build(&player, &runtime, 0, size, ui::DpiScale::new(1.0).unwrap())
        .unwrap();
    assert!(
        presentation.engine_container_frame().is_some(),
        "the fixture draws its container"
    );
    presentation
}

/// The window-logical point that presses `cell` in the container `presentation` last drew.
pub fn container_cell_point(
    presentation: &UiPresentationRuntime,
    cell: ui_screens::container_actions::InventoryCellHit,
) -> [f32; 2] {
    let (_, gui) = presentation
        .inventory_screen_cells()
        .into_iter()
        .find(|(hit, _)| *hit == cell)
        .unwrap_or_else(|| panic!("{cell:?} is not drawn"));
    presentation.engine_container_logical_point(gui).unwrap()
}

/// Enables the minimal carrier on a deterministic font fixture.
pub fn mini_engine_presentation() -> UiPresentationRuntime {
    let mut presentation = UiPresentationRuntime::new(fixture_font()).unwrap();
    presentation.enable_json_ui_inline(mini_carrier()).unwrap();
    presentation
}

/// Supplies HUD and toast scenes with the deterministic in-memory carrier.
pub fn mini_hud_presentation() -> UiPresentationRuntime {
    let mut presentation = mini_engine_presentation();
    presentation.set_server_ui_pack(&crate::ui_runtime::presentation::ServerUiPack {
        ui_layers: vec![vec![
            (
                "ui/_ui_defs.json".into(),
                br#"{"ui_defs":["ui/hud_screen.json","ui/toast_screen.json"]}"#.to_vec(),
            ),
            (
                "ui/hud_screen.json".into(),
                br#"{"namespace":"hud","hud_screen":{"type":"screen","controls":[]}}"#.to_vec(),
            ),
            (
                "ui/toast_screen.json".into(),
                br##"{"namespace":"toast_screen","toast_screen":{"type":"screen","controls":[
                    {"message":{"type":"label","text":"#toast_subtitle","localize":false,
                        "bindings":[{"binding_name":"#toast_subtitle"}]}}
                ]}}"##
                    .to_vec(),
            ),
        ]],
        ..Default::default()
    });
    presentation
}

/// A presentation with the fixture HUD carrier and the real UI carrier.
pub fn engine_presentation() -> Option<UiPresentationRuntime> {
    engine_presentation_with(fixture_font())
}

/// Builds an engine HUD fixture with the supplied font.
pub fn engine_presentation_with(font: Arc<RuntimeFontCatalog>) -> Option<UiPresentationRuntime> {
    let carrier = ui_engine::test_support::carrier()?;
    let mut presentation =
        UiPresentationRuntime::with_hud(font, fixture_hud()).expect("build fixture HUD");
    presentation
        .enable_json_ui_inline(carrier)
        .expect("enable installed UI fixture");
    Some(presentation)
}

pub use crate::ui_runtime::presentation::{
    gui_models::test_support::assert_installed_geometry,
    player_preview::geometry::assert_installed_shield,
};

/// Creates a server-authoritative inventory fixture with installed translations.
pub fn inventory_session(player_runtime: &mut player_state::PlayerState) -> UiRuntime {
    *player_runtime = player_state::PlayerState::new(1);
    let mut runtime = UiRuntime::new(1);
    runtime.publish_inventory_authority(player_runtime, protocol::InventoryAuthority::Server);
    runtime
        .publish_local_runtime_id(player_runtime, 1, 42)
        .unwrap();
    let lang = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("../.local/assets/compiled/vanilla-v1.mcbelang");
    if let Some(lang) = std::fs::read(lang)
        .ok()
        .and_then(|bytes| assets::RuntimeLangCatalog::decode(&bytes).ok())
    {
        runtime.set_lang_catalog(std::sync::Arc::new(lang));
    }
    runtime
}

/// Opens the personal inventory over a bundle in the first hotbar slot. It holds one stack of
/// stones for each of `counts`, oldest first.
pub fn bundle_session(player_runtime: &mut player_state::PlayerState, counts: &[u16]) -> UiRuntime {
    use protocol::{
        ContainerIdentity, InventoryContentEvent, InventoryEvent, ItemComponents,
        ItemRegistryEntry, ItemRegistryVersion, NetworkItemStack,
    };
    const BUNDLE: i32 = 9000;
    const STONE: i32 = 9001;
    const CONTENTS: u32 = 7;

    let entry = |identifier: &str, network_id, components: Option<ItemComponents>| {
        let canonical_empty_component_data = components.is_none();
        ItemRegistryEntry {
            components: components.map(Arc::new),
            identifier: identifier.into(),
            network_id,
            component_based: false,
            version: ItemRegistryVersion::Legacy,
            component_digest: [0; 32],
            negotiated_max_stack_size: Some(64),
            canonical_empty_component_data,
            item_tags: Arc::from([]),
        }
    };
    let stack = |network_id, stack_network_id, count| NetworkItemStack {
        network_id,
        stack_network_id,
        count,
        ..NetworkItemStack::empty()
    };
    let mut extra_data = vec![255, 255, 1, 10, 0, 0, 3, 9, 0];
    extra_data.extend(b"bundle_id");
    extra_data.extend(CONTENTS.to_le_bytes());
    extra_data.push(0);
    let bundle = NetworkItemStack {
        extra_data: extra_data.into(),
        ..stack(BUNDLE, 90, 1)
    };
    let mut slots = vec![NetworkItemStack::empty(); protocol::PLAYER_INVENTORY_SLOTS as usize];
    slots[0] = bundle.clone();

    let mut runtime = inventory_session(player_runtime);
    let ledger = runtime.inventory_ledger_mut(player_runtime);
    ledger.apply_registry(&protocol::ItemRegistryEvent {
        entries: Arc::from([
            entry(
                "fixture:bundle",
                BUNDLE,
                Some(ItemComponents {
                    storage_container: true,
                    ..ItemComponents::default()
                }),
            ),
            entry("fixture:stone", STONE, None),
        ]),
    });
    ledger.apply(&InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity::window(0),
        slots: slots.into(),
        storage_item: NetworkItemStack::empty(),
    }));
    runtime.toggle_inventory(player_runtime, None);
    let ledger = runtime.inventory_ledger_mut(player_runtime);
    assert!(ledger.mark_transport_enqueued(0));
    ledger.apply(&InventoryEvent::Open(protocol::ContainerOpenEvent {
        container: ContainerIdentity::window(2),
        window_type: inventory::inventory_ledger::PERSONAL_INVENTORY_WINDOW_TYPE,
        position: [0, 0, 0],
        runtime_entity_id: -1,
    }));
    ledger.apply(&InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity {
            window_id: Some(protocol::DYNAMIC_STORAGE_WINDOW_ID),
            slot_type: Some(protocol::CONTAINER_NAME_DYNAMIC),
            dynamic_id: Some(CONTENTS),
        },
        slots: (100..)
            .zip(counts)
            .map(|(id, count)| stack(STONE, id, *count))
            .collect(),
        storage_item: bundle,
    }));
    runtime
}

/// Creates a creative inventory with a deterministic grouped catalog.
pub fn creative_with(player_runtime: &mut player_state::PlayerState, count: u32) -> UiRuntime {
    use protocol::{CreativeCategory, CreativeContentEvent, CreativeGroup, CreativeItem};
    let mut runtime = inventory_session(player_runtime);
    player_runtime
        .facts
        .publish_player_game_mode(protocol::PlayerGameMode::Creative);
    let categories = [
        CreativeCategory::Construction,
        CreativeCategory::Nature,
        CreativeCategory::Equipment,
        CreativeCategory::Items,
    ];
    let stack = |network_id| protocol::NetworkItemStack {
        network_id,
        count: 1,
        ..protocol::NetworkItemStack::empty()
    };
    let group = |category: CreativeCategory, name: &str, icon: Option<i32>| CreativeGroup {
        category,
        name: name.into(),
        icon: icon.map(stack),
    };
    let mut groups: Vec<CreativeGroup> = categories
        .iter()
        .map(|category| group(*category, "", None))
        .collect();
    groups.push(group(
        CreativeCategory::Construction,
        "itemGroup.name.planks",
        Some(1),
    ));
    groups.push(group(
        CreativeCategory::Construction,
        "itemGroup.name.stone",
        Some(21),
    ));
    let items = (0..count)
        .map(|index| CreativeItem {
            creative_network_id: index + 1,
            stack: stack(1 + index as i32),
            group: match index {
                0..20 if index % 4 == 0 => 4,
                20..40 if index % 4 == 0 => 5,
                _ => index % 4,
            },
        })
        .collect::<Vec<_>>();
    runtime
        .inventory_ledger_mut(player_runtime)
        .apply(&protocol::InventoryEvent::Creative(CreativeContentEvent {
            groups: groups.into(),
            items: items.into(),
            skipped: 0,
        }));
    runtime.screen_state_mut().creative_expanded.insert(5);
    runtime.toggle_inventory(player_runtime, None);
    runtime
}

pub use crate::ui_runtime::presentation::forms::test_support::{
    draw_menu_actions, settings_section_index, settings_view, snapshot_menu,
};

pub use crate::ui_runtime::presentation::{
    forms::scene_policy::test_support::menu_settings, publish::item_icons::test_support::stack_icon,
};

pub(crate) mod play_flow;
pub use play_flow::fixture_view;

pub use crate::ui_runtime::presentation::forms::test_support::{menu_hit_targets, screen_settings};

pub use crate::ui_runtime::presentation::forms::test_support::{text_metrics, text_scale};

/// Constructs a named UI fixture item with unrelated registry traits explicitly unresolved.
pub fn fixture_item(identifier: &str) -> client_world::CanonicalItemStack {
    client_world::CanonicalItemStack {
        trim: None,
        identifier: Some(identifier.into()),
        use_animation: assets::item_use::ItemUseAnimation::None,
        grip: assets::item::grip::ItemGrip::Unresolved,
        glint: assets::item::glint::ItemGlint::Unresolved,
        identity: assets::ItemStackIdentity::empty(),
        visual: assets::ItemVisualRoute::Missing,
        charged_projectile: None,
        charged_projectile_role: assets::item_use::ItemProjectileRole::None,
        damage: None,
        durability: assets::item::durability::ItemDurability::NotDamageable,
        enchanted: false,
        map_id: None,
        shield_pattern: None,
    }
}
