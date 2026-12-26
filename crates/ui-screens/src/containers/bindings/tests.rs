use super::*;
use crate::container_data::banner_tests::loom_fixture;
use crate::container_kinds::storage_kind;
use crate::containers::held_stack_tests::Offline;
use protocol::{ContainerIdentity, InventoryEvent, InventorySlotEvent, SlotIdentity};
use ui_engine::{engine::screen::ScreenRegistry, sources::ImageWork, text_metrics::TextMetrics};

/// A storage screen that shows one of the real controller's 54 bound names.
fn engine() -> FormEngine {
    let mut catalog = json_ui::Catalog::default();
    catalog.overlay_text("ui/chest.json", r##"{
        "namespace":"chest","large_chest_screen":{"type":"screen","controls":[
            {"grid":{"type":"panel","collection_name":"container_items","controls":[
                {"name":{"type":"label","size":[120,12],"collection_index":2,"text":"#text",
                    "bindings":[{"binding_type":"collection","binding_collection_name":"container_items",
                        "binding_name":"#hover_text","binding_name_override":"#text"}]}},
                {"cell":{"type":"button","size":[16,16]}}
            ]}}
        ]}
    }"##);
    let bytes = assets::encode_ui_catalog([1; 32], &[], &[], &[], &[]).unwrap();
    FormEngine::new(
        Arc::new(assets::RuntimeUiAssets::decode(&bytes).unwrap()),
        catalog,
        0,
        Box::leak(Box::new(ScreenRegistry::new(json_ui::Context::desktop()))),
        Arc::new(Offline),
        ImageWork::inline(),
    )
}

/// Stationary and pointer-only frames rebuild no rows. A server correction replaces just one.
#[test]
fn double_chest_retains_rows_and_replays_only_static_paint() {
    let mut source = loom_fixture();
    source.player = player_state::PlayerState::new(1);
    source
        .player
        .inventory
        .publish_inventory_authority(protocol::InventoryAuthority::Server);
    let ledger = source.player.inventory.ledger_mut();
    let container = ContainerIdentity::window(7);
    ledger.apply(&InventoryEvent::Open(protocol::ContainerOpenEvent {
        container,
        window_type: protocol::WINDOW_TYPE_CONTAINER,
        position: [0, 64, 0],
        runtime_entity_id: -1,
    }));
    let stack = |id| NetworkItemStack {
        network_id: 1,
        count: 1,
        stack_network_id: id,
        ..NetworkItemStack::empty()
    };
    ledger.apply(&InventoryEvent::Content(protocol::InventoryContentEvent {
        container,
        slots: (1..=54).map(stack).collect(),
        storage_item: NetworkItemStack::empty(),
    }));
    assert_eq!(ledger.storage_slot_count(), Some(54));
    let engine = engine();
    let font = ui_engine::test_support::fixture_font();
    let mut layouts = ui::TextLayoutCache::new(128, 1024 * 1024);
    let mut screen = ContainerScreen::default();
    let crafting = crate::inventory_capture::CraftingFrame::default();
    let entries: Arc<[Option<IconRef>]> = Arc::from([]);
    let clocks = BTreeMap::new();
    let input = ContainerInput {
        layout: ScreenLayout::Station(storage_kind(54, None)),
        title: "Storage",
        previous: None,
        pointer: None,
        controller: false,
        tooltip: None,
        clocks: &clocks,
        id_aux: &[],
        dynamic_renderer: |_| false,
    };
    let names = [((1, 0), Arc::from("Item"))].into();
    let mut items = ContainerFrame {
        item_names: &names,
        inventory_icons: &[None; 36],
        player_durability: &[None; 36],
        hotbar_durability: &[None; 9],
        storage_icons: &[],
        storage_durability: &[],
        ui_icons: &[],
        ui_durability: &[],
        crafting: &crafting,
        armor_icons: &[None; 4],
        armor_durability: &[None; 4],
        offhand_icon: None,
        offhand_durability: None,
        cursor_icon: None,
        cursor_durability: None,
        recipe_icons: &[],
        recipe_output: None,
        book_entries: &[],
        furnace_entries: &entries,
    };
    let mut paint = |screen: &mut ContainerScreen,
                     source: &dyn ContainerSource,
                     items: &ContainerFrame<'_>,
                     input| {
        let (mut nodes, mut next) = (Vec::new(), 1);
        let frame = screen
            .paint(
                &engine,
                source,
                items,
                input,
                &mut PaintFrame {
                    layouts: &mut layouts,
                    font: &font,
                    metrics: TextMetrics::for_viewport(
                        [320, 240],
                        ui::DpiScale::new(1.0).unwrap(),
                        Some(1),
                    ),
                    solid_page: 0,
                    safe_area: ui::SafeArea::ZERO,
                    content: [320.0, 240.0],
                    translate: &|_| None,
                    language: [0; 3],
                    now: 0.0,
                    nodes: &mut nodes,
                    next: &mut next,
                    renderers: &mut [],
                },
            )
            .unwrap();
        engine.animator().end_frame();
        (nodes, frame.hits, frame.report)
    };
    let work = |screen: &ContainerScreen| {
        (
            screen.bindings.builds,
            screen.bindings.rows.built,
            screen.bindings.rows.hovers,
            screen.cache.as_ref().unwrap().binding.rebuilt_total(),
        )
    };
    let first = paint(&mut screen, &source, &items, input);
    assert!(!first.0.is_empty());
    let before = work(&screen);
    assert_eq!((before.0, before.1, before.2), (1, 90, 54));
    assert_eq!(paint(&mut screen, &source, &items, input), first);
    assert_eq!(screen.paint.retained.paints, 1);
    let hover = ContainerInput {
        pointer: Some([25., 25.]),
        tooltip: Some("Item"),
        ..input
    };
    paint(&mut screen, &source, &items, hover);
    assert_eq!(work(&screen), before);
    let mut correction = stack(3);
    correction.nbt_digest = [9; 32];
    correction.extra_data = protocol::edit_item_extra(
        &[],
        &protocol::ItemNbtEdit {
            custom_name: Some(Some("Renamed".into())),
            ..Default::default()
        },
    )
    .unwrap();
    source
        .player
        .inventory
        .ledger_mut()
        .apply(&InventoryEvent::Slot(InventorySlotEvent {
            identity: SlotIdentity { container, slot: 2 },
            stack: correction,
            storage_item: None,
        }));
    let changed = paint(&mut screen, &source, &items, input);
    assert_ne!(changed.0, first.0);
    assert_eq!(
        changed,
        paint(&mut ContainerScreen::default(), &source, &items, input)
    );
    assert_eq!((work(&screen).1, work(&screen).2), (91, 55));
    items.storage_durability = &[None, Some(0.5)];
    items.storage_icons = &[Some(IconRef {
        page: 1,
        color_mask: None,
        glint: false,
        uv: [0, 0, 1, 1],
    })];
    paint(&mut screen, &source, &items, input);
    assert_eq!(work(&screen).1, 93);
    let renamed = [((1, 0), Arc::from("Localized"))].into();
    items.item_names = &renamed;
    paint(&mut screen, &source, &items, input);
    let mut icons = Vec::new();
    let expected = screen_data(
        &source,
        &items,
        input.layout,
        input.title,
        &mut icons,
        (&mut None, &mut None),
    );
    assert_eq!(screen.bindings.icons, icons);
    assert_eq!(
        screen.cache.as_ref().unwrap().data.as_deref(),
        Some(&expected)
    );
}
