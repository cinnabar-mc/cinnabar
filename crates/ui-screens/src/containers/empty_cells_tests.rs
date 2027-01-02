use std::sync::Arc;

use json_ui::{BindState, DataSource, EmptyLibrary, ResolvedControl, bind_stateful};
use serde_json::{Value, json};

use {
    super::{Cells, NetworkItemStack},
    ui::IconRef,
};

#[test]
fn same_item_menu_cells_keep_distinct_custom_names_including_empty_names() {
    let names = [((1, 0), Arc::from("Diamond"))].into();
    let mut icons = Vec::new();
    let mut cells = Cells {
        names: &names,
        facts: &inventory::SessionItemFacts::default(),
        icons: &mut icons,
    };
    for (name, hover) in [
        (Some("Market"), "§o§fMarket§r§r§r"),
        (Some("Next page"), "§o§fNext page§r§r§r"),
        (Some(""), "§o§f§r§r§r"),
        (None, "§fDiamond§r§r§r"),
    ] {
        let extra_data = protocol::edit_item_extra(
            &[],
            &protocol::ItemNbtEdit {
                custom_name: name.map(|name| Some(name.to_owned())),
                ..Default::default()
            },
        )
        .unwrap();
        let stack = NetworkItemStack {
            network_id: 1,
            count: 1,
            extra_data,
            ..NetworkItemStack::empty()
        };
        let cell = cells.cell(Some(&stack), None, None);
        assert_eq!(
            cell.values["#hover_text"],
            json_ui::Scalar::Text(hover.to_owned()),
        );
    }
}

#[test]
fn stack_lore_follows_its_name_in_the_hover_text() {
    let mut extra_data = vec![0xff, 0xff, 1, 10, 0, 0, 10, 7, 0];
    extra_data.extend_from_slice(b"display");
    extra_data.extend_from_slice(&[8, 4, 0]);
    extra_data.extend_from_slice(b"Name");
    extra_data.extend_from_slice(&3u16.to_le_bytes());
    extra_data.extend_from_slice(b"Buy");
    extra_data.extend_from_slice(&[9, 4, 0]);
    extra_data.extend_from_slice(b"Lore");
    extra_data.push(8);
    extra_data.extend_from_slice(&2i32.to_le_bytes());
    for line in ["two iron", "or gold"] {
        extra_data.extend_from_slice(&(line.len() as u16).to_le_bytes());
        extra_data.extend_from_slice(line.as_bytes());
    }
    extra_data.extend_from_slice(&[0, 0]);
    extra_data.extend_from_slice(&[0; 8]);
    let stack = NetworkItemStack {
        network_id: 1,
        count: 1,
        extra_data: extra_data.into(),
        ..NetworkItemStack::empty()
    };
    let names = Default::default();
    let mut icons = Vec::new();
    let mut cells = Cells {
        names: &names,
        facts: &inventory::SessionItemFacts::default(),
        icons: &mut icons,
    };
    assert_eq!(
        cells.cell(Some(&stack), None, None).values["#hover_text"],
        json_ui::Scalar::Text("§o§fBuy§r\n§5§otwo iron\n§5§oor gold§r§r".to_owned()),
    );
}

// Server packs carry page data in the trim of a menu item: it has no formatting codes and no tooltip.
#[test]
fn cells_answer_the_trim_material_as_the_item_carries_it() {
    let names = Default::default();
    let mut icons = Vec::new();
    let mut cells = Cells {
        names: &names,
        facts: &inventory::SessionItemFacts::default(),
        icons: &mut icons,
    };
    let mut material = |material: Option<&str>| {
        let extra_data = material.map_or_else(Default::default, |material| {
            protocol::apply_item_trim(
                &[],
                &render_api::ItemTrim {
                    material: material.into(),
                    pattern: "coast".into(),
                },
            )
            .unwrap()
        });
        let stack = NetworkItemStack {
            network_id: 1,
            count: 1,
            extra_data,
            ..NetworkItemStack::empty()
        };
        cells.cell(Some(&stack), None, None).values["#armor_trim_material"].clone()
    };
    for text in ["quartz", "page 3 of 8"] {
        assert_eq!(material(Some(text)), json_ui::Scalar::Text(text.to_owned()));
    }
    assert_eq!(material(None), json_ui::Scalar::Text(String::new()));
    assert_eq!(
        cells.cell(None, None, None).values["#armor_trim_material"],
        json_ui::Scalar::Text(String::new()),
    );
}

// Plutonium's market pack pads `price` to 20 bytes and `count` to 6 in one custom name, then cuts
// them out of the hover text by byte offset, counting the six bytes before the name.
#[test]
fn server_packs_slice_custom_names_after_their_six_byte_prefix() {
    let label = format!("§r§f{:<20}{:^6}market_listing", "1500", "x16");
    let extra_data = protocol::edit_item_extra(
        &[],
        &protocol::ItemNbtEdit {
            custom_name: Some(Some(label)),
            ..Default::default()
        },
    )
    .unwrap();
    let stack = NetworkItemStack {
        network_id: 1,
        count: 1,
        extra_data,
        ..NetworkItemStack::empty()
    };
    let text = super::hover_text(&Default::default(), &stack);
    assert_eq!(text.find("§r§f"), Some(6));
    assert_eq!(text[12..32].trim(), "1500");
    assert_eq!(text[32..38].trim(), "x16");
}

/// Any `ench` list colours the name, including the empty one servers send for a plain glint.
#[test]
fn an_enchantment_list_colours_the_hover_name_even_when_empty() {
    let names = [((1, 0), Arc::from("Stone"))].into();
    let sharpness = b"\x02\x02\0id\x09\0\x02\x03\0lvl\x01\0\0";
    for (count, entries) in [(0i32, &[][..]), (1, &sharpness[..])] {
        let mut extra_data = vec![0xff, 0xff, 1, 10, 0, 0, 9, 4, 0];
        extra_data.extend_from_slice(b"ench");
        extra_data.push(10);
        extra_data.extend_from_slice(&count.to_le_bytes());
        extra_data.extend_from_slice(entries);
        extra_data.push(0);
        extra_data.extend_from_slice(&[0; 8]);
        let stack = NetworkItemStack {
            network_id: 1,
            count: 1,
            extra_data: extra_data.into(),
            ..NetworkItemStack::empty()
        };
        assert_eq!(
            protocol::item_display(&stack.extra_data).enchantments.len(),
            entries.len().min(1)
        );
        assert_eq!(super::hover_text(&names, &stack), "§bStone§r§r§r");
    }
}

fn cell_control() -> Arc<ResolvedControl> {
    Arc::new(ResolvedControl {
        name: "inventory".into(),
        control_type: Some("panel".into()),
        base: None,
        unresolved_base: None,
        properties: [("collection_name".into(), json!("inventory_items"))].into(),
        children: vec![ResolvedControl {
            name: "item".into(),
            control_type: Some("custom".into()),
            base: None,
            unresolved_base: None,
            properties: [
                ("collection_index".into(), json!(0)),
                ("renderer".into(), json!("inventory_item_renderer")),
                (
                    "bindings".into(),
                    json!([{
                        "binding_type": "collection",
                        "binding_collection_name": "inventory_items",
                        "binding_name": "#item_renderer_data"
                    }]),
                ),
            ]
            .into(),
            children: Vec::new(),
            factory: None,
        }],
        factory: None,
    })
}

#[test]
fn retained_inventory_cell_answers_empty_after_occupied_and_can_be_refilled() {
    let root = cell_control();
    let mut state = BindState::new();
    let names = std::collections::HashMap::new();
    let mut stack = NetworkItemStack::empty();
    stack.network_id = 1;
    stack.stack_network_id = 1;
    stack.count = 1;
    let icon = IconRef {
        color_mask: None,
        page: 0,
        uv: [0, 0, 16, 16],
        glint: false,
    };
    for (occupied, expected) in [
        (true, json!(0.0)),
        (false, Value::Null),
        (false, Value::Null),
        (true, json!(0.0)),
    ] {
        let mut icons = Vec::new();
        let mut cells = Cells {
            names: &names,
            facts: &inventory::SessionItemFacts::default(),
            icons: &mut icons,
        };
        let cell = cells.cell(occupied.then_some(&stack), occupied.then_some(icon), None);
        let mut data = DataSource::new();
        data.set_collection("inventory_items", vec![cell]);
        let (bound, diagnostics) = bind_stateful(&root, &data, &EmptyLibrary, &mut state);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(
            bound.children[0].properties["#item_renderer_data"],
            expected
        );
        assert_eq!(icons.len(), 1, "empty cells reserve their stable entry");
        if occupied {
            assert_eq!(icons[0], icon);
        }
    }
}

#[test]
fn emptying_a_cell_keeps_other_cells_icon_bindings() {
    let names = std::collections::HashMap::new();
    let mut stack = NetworkItemStack::empty();
    stack.network_id = 1;
    stack.count = 1;
    let icon = IconRef {
        color_mask: None,
        page: 0,
        uv: [0, 0, 16, 16],
        glint: false,
    };
    let mut reference = None;
    for occupied in [true, false] {
        let mut icons = Vec::new();
        let mut cells = Cells {
            names: &names,
            facts: &inventory::SessionItemFacts::default(),
            icons: &mut icons,
        };
        cells.cell(occupied.then_some(&stack), occupied.then_some(icon), None);
        let other = cells.cell(Some(&stack), Some(icon), None);
        let binding = &other.values["#item_renderer_data"];
        if let Some(reference) = &reference {
            assert_eq!(
                binding, reference,
                "moving one item must not change another cell's binding"
            );
        } else {
            reference = Some(binding.clone());
        }
    }
}

#[test]
fn occupied_cell_without_art_explicitly_clears_the_old_icon() {
    let names = std::collections::HashMap::new();
    let mut stack = NetworkItemStack::empty();
    stack.network_id = 1;
    stack.count = 1;
    let mut icons = Vec::new();
    let mut cells = Cells {
        names: &names,
        facts: &inventory::SessionItemFacts::default(),
        icons: &mut icons,
    };
    let cell = cells.cell(Some(&stack), None, None);
    assert_eq!(
        cell.values["#item_renderer_data"],
        json_ui::Scalar::Json(Value::Null)
    );
    assert_eq!(icons.len(), 1);
}

/// A label lays out a bounded prefix of its text, so the hover text stops growing there.
#[test]
fn hover_text_stops_once_one_label_is_full() {
    let mut extra_data = vec![0xff, 0xff, 1, 10, 0, 0, 10, 7, 0];
    extra_data.extend_from_slice(b"display");
    extra_data.extend_from_slice(&[9, 4, 0]);
    extra_data.extend_from_slice(b"Lore");
    extra_data.push(8);
    extra_data.extend_from_slice(&500i32.to_le_bytes());
    for _ in 0..500 {
        extra_data.extend_from_slice(&4_000u16.to_le_bytes());
        extra_data.resize(extra_data.len() + 4_000, b'x');
    }
    extra_data.extend_from_slice(&[0; 10]);
    let stack = NetworkItemStack {
        network_id: 1,
        count: 1,
        extra_data: extra_data.into(),
        ..NetworkItemStack::empty()
    };
    let text = super::hover_text(&Default::default(), &stack);
    let limit = ui::UiLimits::MAX_LAYOUT_TEXT_BYTES;
    assert!(
        (limit..limit + 5_000).contains(&text.len()),
        "{}",
        text.len()
    );
    assert!(text.ends_with("§r§r"));
}
