use super::*;
use crate::container_data::banner_tests::{LoomSource, loom_fixture};
use crate::container_kinds::storage_kind;
use crate::containers::held_stack_tests::Offline;
use protocol::{ContainerIdentity, InventoryEvent, InventorySlotEvent, SlotIdentity};
use ui_engine::{engine::screen::ScreenRegistry, sources::ImageWork, text_metrics::TextMetrics};

/// Small pack screens that expose the controller's slot bindings.
fn engine() -> FormEngine {
    engine_with(|_| ())
}

/// [`engine`] with what `overlay` adds to its screens.
fn engine_with(overlay: impl FnOnce(&mut json_ui::Catalog)) -> FormEngine {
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
    catalog.overlay_text("ui/gameplay_common.json", r##"{
        "namespace":"gameplay","bundle_tooltip":{"type":"panel","size":[80,40],"controls":[
            {"grid":{"type":"grid","size":[80,20],"anchor_from":"top_left","anchor_to":"top_left",
                "collection_name":"bundle_items","grid_item_template":"gameplay.bundle_slot",
                "grid_dimension_binding":"#bundle_tooltip_grid_dimensions"}},
            {"footer":{"type":"label","size":[80,10],"anchor_from":"bottom_left","anchor_to":"bottom_left",
                "text":"#more_hidden_items_text","bindings":[{"binding_name":"#more_hidden_items_text"}]}}
        ]},
        "bundle_slot":{"type":"panel","size":[20,20],"controls":[
            {"icon":{"type":"custom","renderer":"inventory_item_renderer","size":[20,20],
                "bindings":[
                    {"binding_type":"collection","binding_collection_name":"bundle_items",
                        "binding_name":"#show_bundle_item_slot","binding_name_override":"#visible"},
                    {"binding_type":"collection","binding_collection_name":"bundle_items",
                        "binding_name":"#item_renderer_data"}]}}
        ]}
    }"##);
    catalog.overlay_text(
        "ui/horse.json",
        r##"{
        "namespace":"horse",
        "cell":{"type":"button","size":[16,16]},
        "horse_screen":{"type":"screen","controls":[
            {"chest":{"type":"grid","collection_name":"container_items",
                "grid_item_template":"horse.cell","grid_dimension_binding":"#inv_grid_dimensions",
                "bindings":[{"binding_name":"#inv_grid_dimensions"}]}}
        ]}
    }"##,
    );
    overlay(&mut catalog);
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
            bundle: None,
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
    let mut paint = painter_of(engine());
    move |screen, source, items, input| paint(screen, source, items, input, 0.0)
}

/// Paints `engine`'s screens at the given time.
fn painter_of(
    engine: impl std::borrow::Borrow<FormEngine>,
) -> impl FnMut(
    &mut ContainerScreen,
    &dyn ContainerSource,
    &ContainerFrame<'_>,
    ContainerInput<'_>,
    f64,
) -> (Vec<ui::UiNode>, EngineFrame) {
    let font = ui_engine::test_support::fixture_font();
    let mut layouts = ui::TextLayoutCache::new(128, 1024 * 1024);
    move |screen, source, items, input, now| {
        let engine = engine.borrow();
        let (mut nodes, mut next) = (Vec::new(), 1);
        let frame = screen
            .paint(
                engine,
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
                    now,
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
    let enchanted_icon = IconRef {
        glint: true,
        ..icon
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
    let input = inputs.input(ScreenLayout::Personal { book: false });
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
    let shows_icon = |nodes: &[ui::UiNode], icon: IconRef| {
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
        assert!(shows_icon(&nodes, icon));
    }
    equip(&mut source, protocol::ARMOR_WINDOW_ID, enchanted);
    let items = ContainerFrame {
        armor_icons: &[Some(enchanted_icon), None, None, None],
        ..items
    };
    let (nodes, _) = paint(&mut screen, &source, &items, input);
    assert!(shows(&nodes, "§o§bGuard§r§r§r"));
    assert!(
        shows_icon(&nodes, enchanted_icon) && !shows_icon(&nodes, icon),
        "the #item_id_aux renderer follows the cell's icon"
    );
}

/// Packs replace the shared item renderer with one bound to the older collection names.
#[test]
fn an_older_item_renderer_draws_a_container_cells_own_icon() {
    for condition in ["none", "visible"] {
        let mut source = source();
        let mut screen = ContainerScreen::default();
        let mut paint = painter_of(engine_with(|catalog| {
            catalog.overlay_text(
                "ui/legacy.json",
                &r##"{"namespace":"crafting","inventory_screen":{"type":"screen","controls":[
                    {"armor":{"type":"panel","collection_name":"armor_items","controls":[
                        {"icon":{"type":"custom","renderer":"inventory_item_renderer","size":[16,16],
                            "collection_index":0,"bindings":[
                                {"binding_type":"collection","binding_collection_name":"armor_items",
                                    "binding_name":"#item_id_aux","binding_condition":"CONDITION"},
                                {"binding_type":"collection","binding_collection_name":"armor_items",
                                    "binding_name":"#show_item","binding_name_override":"#visible",
                                    "binding_condition":"CONDITION"}]}}
                    ]}}
                ]}}"##
                    .replace("CONDITION", condition),
            );
        }));
        let inputs = Inputs::default();
        let icon = |x| IconRef {
            page: 1,
            color_mask: None,
            glint: false,
            uv: [x, 0, x + 1, 1],
        };
        for (id, artwork) in [
            (0, None),
            (1, Some(1)),
            (1, Some(2)),
            (0, None),
            (2, Some(3)),
        ] {
            source
                .player
                .inventory
                .ledger_mut()
                .apply(&InventoryEvent::Content(protocol::InventoryContentEvent {
                    container: ContainerIdentity::window(protocol::ARMOR_WINDOW_ID),
                    slots: Arc::from([if id == 0 {
                        NetworkItemStack::empty()
                    } else {
                        NetworkItemStack {
                            network_id: id,
                            count: 1,
                            stack_network_id: 7,
                            ..NetworkItemStack::empty()
                        }
                    }]),
                    storage_item: NetworkItemStack::empty(),
                }));
            let items = ContainerFrame {
                armor_icons: &[artwork.map(icon), None, None, None],
                ..inputs.items()
            };
            let input = inputs.input(ScreenLayout::Personal { book: false });
            let (nodes, _) = paint(&mut screen, &source, &items, input, 0.0);
            let drawn: Vec<u16> = (1..4)
                .filter(|x| {
                    nodes
                        .iter()
                        .any(|node| node.visual() == &icon(*x).visual([255; 4]))
                })
                .collect();
            assert_eq!(drawn, Vec::from_iter(artwork), "{condition}: item {id}");
        }
    }
}

/// The tooltip follows the pointer without another layout, stays on the screen and draws icons.
#[test]
fn a_bundle_tooltip_draws_its_icons_at_the_pointer() {
    use crate::containers::bundle_tooltip::{BundleCell, BundleTooltip};
    let source = source();
    let mut screen = ContainerScreen::default();
    let mut paint = painter();
    let inputs = Inputs::default();
    let icon = |x| IconRef {
        page: 1,
        color_mask: None,
        glint: false,
        uv: [x, 0, x + 1, 1],
    };
    let cell = |index, x| BundleCell {
        index,
        stack: NetworkItemStack {
            network_id: 1,
            count: 1,
            ..NetworkItemStack::empty()
        },
        icon: Some(icon(x)),
        durability: None,
    };
    let mut tooltip = BundleTooltip {
        name: "Bundle".to_owned(),
        grid: inventory::inventory_ledger::BundleGrid {
            columns: 4,
            rows: 1,
            hidden: 0,
        },
        cells: vec![cell(2, 1), cell(3, 2)],
        selected: None,
        caption: String::new(),
        fill: (2, 64),
        empty_description: String::new(),
    };
    let mut corners = |screen: &mut ContainerScreen, tooltip: &BundleTooltip, pointer| {
        let input = ContainerInput {
            pointer: Some(pointer),
            bundle: Some(tooltip),
            ..inputs.input(ScreenLayout::Personal { book: false })
        };
        let (nodes, frame) = paint(screen, &source, &inputs.items(), input);
        [1, 2].map(|x| {
            let drawn = nodes
                .iter()
                .find(|node| node.visual() == &icon(x).visual([255; 4]))?;
            let [left, top] = [drawn.bounds().min().x(), drawn.bounds().min().y()];
            Some([left / frame.scale, top / frame.scale])
        })
    };
    let at = |x: f32, y| [Some([x + 40.0, y]), Some([x + 60.0, y])];
    assert_eq!(
        corners(&mut screen, &tooltip, [100.0, 50.0]),
        at(100.0, 50.0)
    );
    assert_eq!(
        corners(&mut screen, &tooltip, [120.5, 60.5]),
        at(120.0, 60.0)
    );
    // The 80 by 40 box moves back inside the 320 by 240 screen.
    assert_eq!(
        corners(&mut screen, &tooltip, [319.0, 239.0]),
        at(240.0, 200.0)
    );
    assert_eq!(screen.bundle.as_ref().unwrap().layouts, 1);
    tooltip.selected = Some(3);
    corners(&mut screen, &tooltip, [100.0, 50.0]);
    assert_eq!(screen.bundle.as_ref().unwrap().layouts, 2);

    screen.hide_item_tooltip = Some(true);
    assert_eq!(corners(&mut screen, &tooltip, [100.0, 50.0]), [None, None]);
}

/// A bundle's tooltip whose last cell shows `icon`.
fn one_icon_tooltip(icon: IconRef) -> bundle_tooltip::BundleTooltip {
    use crate::containers::bundle_tooltip::{BundleCell, BundleTooltip};
    BundleTooltip {
        name: "Bundle".to_owned(),
        grid: inventory::inventory_ledger::BundleGrid {
            columns: 4,
            rows: 1,
            hidden: 0,
        },
        cells: vec![BundleCell {
            index: 3,
            stack: NetworkItemStack {
                network_id: 1,
                count: 1,
                ..NetworkItemStack::empty()
            },
            icon: Some(icon),
            durability: None,
        }],
        selected: None,
        caption: String::new(),
        fill: (1, 64),
        empty_description: String::new(),
    }
}

/// What a panel holds is sized from it, so the tooltip must be laid out again as a pack grows the
/// panel from nothing, though its data and the pointer stay the same. Frames are painted only when
/// the host would paint them: when the tooltip changed or the last paint no longer holds.
#[test]
fn a_bundle_tooltip_follows_its_size_animations() {
    use crate::containers::bundle_tooltip::BundleTooltip;
    let engine = engine_with(|catalog| {
        catalog.overlay_text(
            "ui/gameplay_common.json",
            r##"{"namespace":"gameplay","bundle_slot":{"type":"panel","size":[20,20],"controls":[
                {"grown":{"type":"panel",
                    "size":{"anim_type":"size","from":[0,0],"to":[20,20],"duration":1},"controls":[
                    {"icon":{"type":"custom","renderer":"inventory_item_renderer","size":["100%","100%"],
                        "bindings":[{"binding_type":"collection","binding_collection_name":"bundle_items",
                            "binding_name":"#item_renderer_data"}]}}
                ]}}
            ]}}"##,
        );
    });
    let icon = IconRef {
        page: 1,
        color_mask: None,
        glint: false,
        uv: [1, 0, 2, 1],
    };
    let mut tooltip = one_icon_tooltip(icon);
    let (source, inputs) = (source(), Inputs::default());
    let (mut screen, mut paint) = (ContainerScreen::default(), painter_of(&engine));
    let mut width = |tooltip: &BundleTooltip, changed: bool, now| {
        if !changed
            && screen
                .retained_paint()
                .is_some_and(|paint| engine.repeat_retained(paint, now))
        {
            engine.animator().end_frame();
            return None;
        }
        let input = ContainerInput {
            pointer: Some([100.0, 50.0]),
            bundle: Some(tooltip),
            ..inputs.input(ScreenLayout::Personal { book: false })
        };
        let (nodes, frame) = paint(&mut screen, &source, &inputs.items(), input, now);
        let drawn = nodes
            .iter()
            .find(|node| node.visual() == &icon.visual([255; 4]));
        Some(drawn.map_or(0.0, |drawn| {
            (drawn.bounds().max().x() - drawn.bounds().min().x()) / frame.scale
        }))
    };
    let mut grows_from = |tooltip: &BundleTooltip, start: f64| {
        width(tooltip, true, start);
        assert_eq!(
            [0.5, 1.0, 1.5].map(|after| width(tooltip, false, start + after)),
            [Some(10.0), Some(20.0), None],
            "from {start}"
        );
    };
    grows_from(&tooltip, 0.0);
    // A cell that appears over the settled screen grows too.
    tooltip.grid.rows = 2;
    tooltip.cells[0].index = 7;
    grows_from(&tooltip, 2.0);
}

/// A pack's animation may remove what it animates; the paint after its last one leaves it out.
#[test]
fn a_bundle_tooltip_drops_what_its_animations_destroy() {
    let engine = engine_with(|catalog| {
        catalog.overlay_text(
            "ui/gameplay_common.json",
            r##"{"namespace":"gameplay","bundle_slot":{"type":"panel","size":[20,20],"controls":[
                {"icon":{"type":"custom","renderer":"inventory_item_renderer","size":[20,20],
                    "alpha":{"anim_type":"alpha","from":1,"to":1,"duration":1,"destroy_at_end":"icon"},
                    "bindings":[{"binding_type":"collection","binding_collection_name":"bundle_items",
                        "binding_name":"#item_renderer_data"}]}}
            ]}}"##,
        );
    });
    let icon = IconRef {
        page: 1,
        color_mask: None,
        glint: false,
        uv: [1, 0, 2, 1],
    };
    let tooltip = one_icon_tooltip(icon);
    let (source, inputs) = (source(), Inputs::default());
    let (mut screen, mut paint) = (ContainerScreen::default(), painter_of(engine));
    let shown = [0.0, 0.5, 1.0, 1.5].map(|now| {
        let input = ContainerInput {
            pointer: Some([100.0, 50.0]),
            bundle: Some(&tooltip),
            ..inputs.input(ScreenLayout::Personal { book: false })
        };
        let (nodes, _) = paint(&mut screen, &source, &inputs.items(), input, now);
        nodes
            .iter()
            .any(|node| node.visual() == &icon.visual([255; 4]))
    });
    assert_eq!(shown, [true, true, true, false]);
}

#[test]
fn a_bundle_is_full_only_at_its_limit() {
    let engine = engine_with(|catalog| {
        catalog.overlay_text(
            "ui/gameplay_common.json",
            r##"{"namespace":"gameplay","bundle_slot":{"type":"panel","size":[20,20],"controls":[
                {"icon":{"type":"custom","renderer":"inventory_item_renderer","size":[20,20],"bindings":[
                    {"binding_type":"collection","binding_collection_name":"bundle_items",
                        "binding_name":"#item_renderer_data"},
                    {"binding_name":"#is_selected_bundle_full","binding_name_override":"#visible"}]}}
            ]}}"##,
        );
    });
    let icon = IconRef {
        page: 1,
        color_mask: None,
        glint: false,
        uv: [1, 0, 2, 1],
    };
    let mut tooltip = one_icon_tooltip(icon);
    let (source, inputs) = (source(), Inputs::default());
    let (mut screen, mut paint) = (ContainerScreen::default(), painter_of(engine));
    let full = [63, 64, 105].map(|held| {
        tooltip.fill = (held, 64);
        let input = ContainerInput {
            pointer: Some([100.0, 50.0]),
            bundle: Some(&tooltip),
            ..inputs.input(ScreenLayout::Personal { book: false })
        };
        let (nodes, _) = paint(&mut screen, &source, &inputs.items(), input, 0.0);
        nodes
            .iter()
            .any(|node| node.visual() == &icon.visual([255; 4]))
    });
    assert_eq!(full, [false, true, false]);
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

mod mount;
