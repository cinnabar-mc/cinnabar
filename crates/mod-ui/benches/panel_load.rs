//! Loading a mod's panel: parsing, validating and preparing a synthetic bundle of large routes.

use std::{hint::black_box, sync::Arc};

use criterion::{Criterion, criterion_group, criterion_main};
use mod_ui::PreparedPanelUi;
use serde_json::{Value, json};
use ui::mod_panel::{PanelBundle, ValidPanelBundle};

const ROUTES: usize = 48;
const ROWS: usize = 60;

/// One settings row: a plate, a caption and a button bound to its declared control.
fn row(route: usize, index: usize) -> Value {
    json!({ format!("row_{index}"): {
        "type": "panel", "size": [280, 24], "offset": [0, index * 24], "controls": [
            {"plate": {"type": "custom", "renderer": "cinnabar_rounded_rectangle", "size": [280, 22],
                "radius": 4, "color": [0.1, 0.1, 0.12, 0.9]}},
            {"caption": {"type": "label", "text": format!("Route {route} setting {index}"),
                "size": [180, 10], "offset": [8, 6], "color": [1, 1, 1, 1]}},
            {"action": {"type": "button", "size": [40, 18], "offset": [230, 2],
                "button_mappings": [{"from_button_id": "button.menu_select",
                    "to_button_id": format!("mod.control:{index}"), "mapping_type": "pressed"}],
                "controls": [{"face": {"type": "custom", "renderer": "cinnabar_rounded_rectangle",
                    "size": [40, 18], "radius": 9, "color": [0.9, 0.3, 0.3, 1]}}]}}
        ]
    }})
}

/// A bundle as a guest ships it: every route repeats a page of rows under nested frames.
fn bundle() -> String {
    let surface = |route: usize| {
        let rows: Vec<Value> = (0..ROWS).map(|index| row(route, index)).collect();
        let document = json!({"namespace": "sample", "page": {
            "type": "screen", "size": ["100%", "100%"], "controls": [{"frame": {
                "type": "panel", "size": [320, 200], "controls": [{"list": {
                    "type": "panel", "size": [300, 180], "controls": rows
                }}]
            }}]
        }});
        json!({"screen": "sample.page", "document": document.to_string()})
    };
    let controls: Vec<Value> = (0..ROWS)
        .map(|index| json!({"kind": "button", "id": format!("control_{index}"), "label": "Set"}))
        .collect();
    let surfaces: serde_json::Map<_, _> = (0..ROUTES)
        .map(|route| (format!("route_{route}"), surface(route)))
        .collect();
    json!({"panel": {"surface": surface(0), "controls": controls}, "surfaces": surfaces})
        .to_string()
}

/// Parses and validates like a first load; `PanelBundle::parse` validates the same text once.
fn load(json: &str) -> ValidPanelBundle {
    serde_json::from_str::<PanelBundle>(json)
        .unwrap()
        .validated()
        .unwrap()
}

fn panel_load(c: &mut Criterion) {
    let json = bundle();
    let mut group = c.benchmark_group("panel_load");
    group.sample_size(10);
    group.bench_function("parse", |b| {
        b.iter(|| black_box(load(&json)));
    });
    group.bench_function("parse_and_prepare", |b| {
        b.iter(|| {
            let bundle = load(&json);
            black_box(PreparedPanelUi::prepare(Arc::new(bundle)).unwrap())
        });
    });
    group.finish();
}

criterion_group!(benches, panel_load);
criterion_main!(benches);
