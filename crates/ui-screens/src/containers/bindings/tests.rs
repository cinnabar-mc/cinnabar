use super::*;
use crate::container_data::banner_tests::{LoomSource, loom_fixture};
use crate::container_kinds::storage_kind;
use crate::containers::held_stack_tests::Offline;
use protocol::{ContainerIdentity, InventoryEvent, InventorySlotEvent, SlotIdentity};
use ui_engine::{engine::screen::ScreenRegistry, sources::ImageWork, text_metrics::TextMetrics};

/// Small pack screens that expose the controller's slot bindings.
fn engine() -> FormEngine {
    let mut catalog = json_ui::Catalog::default();
    catalog.overlay_text("ui/chest.json", r##"{
        "namespace":"chest","large_chest_screen":{"type":"screen","controls":[
            {"grid":{"type":"panel","collection_name":"container_items","controls":[
                {"name":{"type":"label","size":[120,12],"collection_index":2,"text":"#text",
                    "bindings":[{"binding_type":"collection","binding_collection_name":"container_items",
                        "binding_name":"#hover_text","binding_name_override":"#text"}]}},
                {"cell":{"type":"button","size":[16,16],"hover_control":"over","controls":[
                    {"over":{"type":"label","size":[16,12],"text":"2"}}
                ]}}
            ]}}
        ]}
    }"##);
    catalog.overlay_text("ui/crafting.json", r##"{
        "namespace":"crafting","inventory_screen":{"type":"screen","controls":[
            {"offhand":{"type":"panel","collection_name":"offhand_items","controls":[
                {"count":{"type":"label","size":[24,12],"collection_index":0,"text":"#text",
                    "bindings":[{"binding_type":"collection","binding_collection_name":"offhand_items",
                        "binding_name":"#inventory_stack_count","binding_name_override":"#text"}]}}
            ]}},
            {"armor":{"type":"panel","collection_name":"armor_items","controls":[
                {"name":{"type":"label","size":[120,12],"collection_index":0,"text":"#text",
                    "bindings":[{"binding_type":"collection","binding_collection_name":"armor_items",
                        "binding_name":"#hover_text","binding_name_override":"#text"}]}},
                {"icon":{"type":"custom","renderer":"inventory_item_renderer","size":[16,16],
                    "collection_index":0,"bindings":[{"binding_type":"collection",
                        "binding_collection_name":"armor_items","binding_name":"#item_id_aux"}]}}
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

/// A server-authoritative inventory without an open station.
fn source() -> LoomSource {
    let mut source = loom_fixture();
    source.player = player_state::PlayerState::new(1);
    source
        .player
        .inventory
        .publish_inventory_authority(protocol::InventoryAuthority::Server);
    source
}

/// Shared inputs stay fixed across successive paints.
#[derive(Default)]
struct Inputs {
    crafting: crate::inventory_capture::CraftingFrame,
    entries: Arc<[Option<IconRef>]>,
    clocks: BTreeMap<String, f64>,
    names: std::collections::HashMap<(i32, u32), Arc<str>>,
}

impl Inputs {
    /// Opens a screen without any live overlays.
    fn input(&self, layout: ScreenLayout) -> ContainerInput<'_> {
        ContainerInput {
            layout,
            title: "Storage",
            previous: None,
            pointer: None,
            controller: false,
            tooltip: None,
            clocks: &self.clocks,
            id_aux: &[],
            dynamic_renderer: |_| false,
        }
    }

    /// No slot has artwork until the test supplies it.
    fn items(&self) -> ContainerFrame<'_> {
        ContainerFrame {
            item_names: &self.names,
            inventory_icons: &[None; 36],
            player_durability: &[None; 36],
            hotbar_durability: &[None; 9],
            storage_icons: &[],
            storage_durability: &[],
            ui_icons: &[],
            ui_durability: &[],
            crafting: &self.crafting,
            armor_icons: &[None; 4],
            armor_durability: &[None; 4],
            offhand_icon: None,
            offhand_durability: None,
            cursor_icon: None,
            cursor_durability: None,
            recipe_icons: &[],
            recipe_output: None,
            book_entries: &[],
            furnace_entries: &self.entries,
        }
    }
}

/// Draws consecutive frames with the same font and layout cache.
fn painter() -> impl FnMut(
    &mut ContainerScreen,
    &dyn ContainerSource,
    &ContainerFrame<'_>,
    ContainerInput<'_>,
) -> (Vec<ui::UiNode>, EngineFrame) {
    let engine = engine();
    let font = ui_engine::test_support::fixture_font();
    let mut layouts = ui::TextLayoutCache::new(128, 1024 * 1024);
    move |screen, source, items, input| {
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
        (nodes, frame)
    }
}

/// A single open personal screen reflects equipment writes even when its icons stay identical.
#[test]
fn hidden_book_refreshes_offhand_counts_and_armor_nbt() {
    let mut source = source();
    let mut screen = ContainerScreen::default();
    let mut paint = painter();
    let inputs = Inputs::default();
    let icon = IconRef {
        page: 1,
        color_mask: None,
        glint: false,
        uv: [0, 0, 1, 1],
    };
    let items = ContainerFrame {
        armor_icons: &[Some(icon), None, None, None],
        offhand_icon: Some(icon),
        ..inputs.items()
    };
    let helmet = NetworkItemStack {
        network_id: 1,
        count: 1,
        stack_network_id: 7,
        ..NetworkItemStack::empty()
    };
    let enchanted = NetworkItemStack {
        nbt_digest: [9; 32],
        extra_data: protocol::edit_item_extra(
            &[],
            &protocol::ItemNbtEdit {
                custom_name: Some(Some("Guard".into())),
                enchantments: Some(vec![(0, 1)]),
                ..Default::default()
            },
        )
        .unwrap(),
        ..helmet.clone()
    };
    let key = i64::from(protocol::item_id_aux(&enchanted, true));
    let input = ContainerInput {
        id_aux: &[(key, icon)],
        ..inputs.input(ScreenLayout::Personal { book: false })
    };
    let equip = |source: &mut LoomSource, window, stack| {
        source
            .player
            .inventory
            .ledger_mut()
            .apply(&InventoryEvent::Content(protocol::InventoryContentEvent {
                container: ContainerIdentity::window(window),
                slots: Arc::from([stack]),
                storage_item: NetworkItemStack::empty(),
            }));
    };
    let shows = |nodes: &[ui::UiNode], text: &str| {
        nodes.iter().any(|node| {
            matches!(node.visual(), ui::UiVisual::Text { layout, .. } if layout.lays_out(text))
        })
    };
    let shows_icon = |nodes: &[ui::UiNode]| {
        nodes
            .iter()
            .any(|node| node.visual() == &icon.visual([255; 4]))
    };
    equip(&mut source, protocol::ARMOR_WINDOW_ID, helmet);
    for count in [64, 32] {
        equip(
            &mut source,
            protocol::OFFHAND_WINDOW_ID,
            NetworkItemStack {
                network_id: 2,
                stack_network_id: 8,
                count,
                ..NetworkItemStack::empty()
            },
        );
        let (nodes, _) = paint(&mut screen, &source, &items, input);
        assert!(shows(&nodes, &count.to_string()), "offhand count {count}");
        assert!(!shows_icon(&nodes));
    }
    equip(&mut source, protocol::ARMOR_WINDOW_ID, enchanted);
    let (nodes, _) = paint(&mut screen, &source, &items, input);
    assert!(shows(&nodes, "§o§bGuard§r§r§r"));
    assert!(
        shows_icon(&nodes),
        "the renderer received the enchanted #item_id_aux"
    );
}

/// Stationary and pointer-only frames rebuild no rows. A server correction replaces just one.
#[test]
fn double_chest_retains_rows_and_replays_only_static_paint() {
    let mut source = source();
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
    let mut screen = ContainerScreen::default();
    let inputs = Inputs {
        names: [((1, 0), Arc::from("Item"))].into(),
        ..Default::default()
    };
    let input = inputs.input(ScreenLayout::Station(storage_kind(54, None)));
    let mut items = inputs.items();
    let mut paint = painter();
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
    let output = |(nodes, frame): (Vec<ui::UiNode>, EngineFrame)| (nodes, frame.hits, frame.report);
    assert_eq!(
        output(paint(&mut screen, &source, &items, input)),
        output(first.clone())
    );
    assert_eq!(screen.paint.retained.paints, 1);
    let cell = first.1.hits.iter().find(|hit| hit.name == "cell").unwrap();
    let mouse = ContainerInput {
        pointer: Some([(cell.rect.x + 4.0) as f32, (cell.rect.y + 4.0) as f32]),
        previous: Some(&first.1),
        ..input
    };
    let highlighted = paint(&mut screen, &source, &items, mouse);
    assert_ne!(highlighted.0, first.0);
    assert_eq!(screen.paint.retained.paints, 2);
    assert_eq!(
        output(paint(&mut screen, &source, &items, mouse)),
        output(highlighted)
    );
    assert_eq!(
        screen.paint.retained.paints, 2,
        "a stationary mouse replays"
    );
    let moved = ContainerInput {
        pointer: mouse.pointer.map(|[x, y]| [x + 1.0, y]),
        ..mouse
    };
    paint(&mut screen, &source, &items, moved);
    assert_eq!(
        screen.paint.retained.paints, 3,
        "pack tooltips can follow the pointer within a cell"
    );
    let hover = ContainerInput {
        pointer: Some([25., 25.]),
        tooltip: Some("Item"),
        ..input
    };
    let hovered = paint(&mut screen, &source, &items, hover);
    assert_eq!(screen.paint.retained.rebuilt_controls(), 0);
    let paints = screen.paint.retained.paints;
    let changed_tooltip = ContainerInput {
        tooltip: Some("Replacement"),
        ..hover
    };
    paint(&mut screen, &source, &items, changed_tooltip);
    assert_eq!(screen.paint.retained.paints, paints);
    assert_eq!(
        output(hovered),
        output(paint(
            &mut ContainerScreen::default(),
            &source,
            &items,
            hover
        ))
    );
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
        output(changed),
        output(paint(
            &mut ContainerScreen::default(),
            &source,
            &items,
            input
        ))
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

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn detached_double_chest_matches_live_nodes_and_hits() {
    let mut source = source();
    let container = ContainerIdentity::window(7);
    let ledger = source.player.inventory.ledger_mut();
    ledger.apply(&InventoryEvent::Open(protocol::ContainerOpenEvent {
        container,
        window_type: protocol::WINDOW_TYPE_CONTAINER,
        position: [0, 64, 0],
        runtime_entity_id: -1,
    }));
    ledger.apply(&InventoryEvent::Content(protocol::InventoryContentEvent {
        container,
        slots: vec![NetworkItemStack::empty(); 54].into(),
        storage_item: NetworkItemStack::empty(),
    }));
    let inputs = Inputs::default();
    let input = inputs.input(ScreenLayout::Station(storage_kind(54, None)));
    let items = inputs.items();
    let engine = engine();
    let font = ui_engine::test_support::fixture_font();
    let mut layouts = ui::TextLayoutCache::new(128, 1024 * 1024);
    let mut nodes = Vec::new();
    let mut next = 1;
    let mut frame = PaintFrame {
        layouts: &mut layouts,
        font: &font,
        metrics: TextMetrics::for_viewport([320, 240], ui::DpiScale::new(1.).unwrap(), Some(1)),
        solid_page: 0,
        safe_area: ui::SafeArea::ZERO,
        content: [320., 240.],
        translate: &|_| None,
        language: [0; 3],
        now: 0.,
        nodes: &mut nodes,
        next: &mut next,
        renderers: &mut [],
    };
    let mut screen = ContainerScreen::default();
    assert!(
        screen.opening_pending(&engine, &source, &items, input, &frame, || {
            LayoutResources {
                font: Arc::clone(&font),
                layouts: ui::TextLayoutCache::new(128, 1024 * 1024),
                translate: Arc::new(|_| None),
            }
        })
    );
    assert!(frame.nodes.is_empty());
    screen.finish_station(&engine);
    assert!(
        !screen.opening_pending(&engine, &source, &items, input, &frame, || panic!(
            "warm open started another worker"
        ))
    );
    let drawn = screen
        .paint(&engine, &source, &items, input, &mut frame)
        .unwrap();
    assert_eq!(screen.layouts(), 1);
    let (expected, fresh) = painter()(&mut ContainerScreen::default(), &source, &items, input);
    assert_eq!(nodes, expected);
    assert!(!drawn.hits.is_empty());
    assert_eq!(drawn.hits, fresh.hits);
}
