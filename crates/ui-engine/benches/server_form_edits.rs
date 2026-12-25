//! Main-thread cost of opening a server form, of each value edit made in it, of scrolling a
//! long one and of each frame of a size animation, over the local vanilla templates alone and
//! under server packs with title-selected layouts or a growing control.
#![expect(
    clippy::print_stdout,
    reason = "reports each edit's allocations and time"
)]

use std::{
    hint::black_box,
    path::PathBuf,
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

use json_ui::{Catalog, Context, CustomElement, CustomForm, FormModel, ViewState};
use serde_json::json;
use ui::{DpiScale, SafeArea, TextLayoutCache};
use ui_engine::{
    engine::{
        FormEngine,
        screen::{PaintFrame, ScreenRegistry},
    },
    frame::EngineFrame,
    sources::{ImageWork, RemoteImage, RemoteSource},
    test_support::fixture_font,
    text_metrics::TextMetrics,
};

#[global_allocator]
static ALLOCATOR: test_alloc::CountingAllocator = test_alloc::CountingAllocator;

const EDITS: usize = 32;
const PACK_LAYOUTS: usize = 12;
/// Copies of the settings elements in the scrolled form.
const SCROLL_REPEATS: usize = 8;
/// Virtual pixels each scroll step moves.
const SCROLL_STEP: f64 = 6.0;
/// How long a pack's size animation runs.
const GROW_SECONDS: f64 = 1.0;

struct Offline;
impl RemoteSource for Offline {
    fn state(&self, _: &str) -> RemoteImage {
        RemoteImage::Loading
    }
}

/// The extracted pinned templates, located by `assets/vanilla-source.json`.
fn vanilla_ui() -> PathBuf {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(root.join("assets/vanilla-source.json")).unwrap())
            .unwrap();
    root.join(manifest["cache_dir"].as_str().unwrap())
        .join("resource_pack/ui")
}

/// A pack that shows one of several dialog layouts by the form's title.
fn title_selected_pack() -> Vec<(String, Vec<u8>)> {
    let layout = |name: String, visible: String| {
        json!({ format!("{name}@server_form.pack_dialog"): {
            "visible": false,
            "bindings": [
                { "binding_name": "#title_text" },
                { "binding_type": "view", "source_property_name": visible,
                  "target_property_name": "#visible" }
            ]
        }})
    };
    let layouts: Vec<_> = (0..PACK_LAYOUTS)
        .map(|index| {
            layout(
                format!("layout_{index}"),
                format!("(not ((#title_text - '|{index}|') = #title_text))"),
            )
        })
        .chain([layout("standard".into(), "(not (#title_text = ''))".into())])
        .collect();
    let file = json!({
        "namespace": "server_form",
        "pack_dialog@common_dialogs.main_panel_no_buttons": {
            "$title_panel": "common_dialogs.standard_title_label",
            "$title_size": ["100% - 15px", 10],
            "size": [225, 200],
            "$text_name": "#title_text",
            "$title_text_binding_type": "none",
            "$child_control": "server_form.custom_form_panel"
        },
        "pack_custom_form": { "type": "panel", "controls": layouts },
        "main_screen_content/server_form_factory": {
            "control_ids": {
                "long_form": "@server_form.long_form",
                "custom_form": "@server_form.pack_custom_form"
            }
        }
    });
    vec![("ui/server_form.json".into(), file.to_string().into_bytes())]
}

/// A pack that grows the control `case` names: a small button beside the form (`grow_leaf`,
/// `grow_fitted`, `settled_scroll`), the first item of its scrolled stack or the whole dialog.
fn growing_pack(case: &str) -> Vec<(String, Vec<u8>)> {
    let grow = |from: [u32; 2], to: [u32; 2]| json!({"anim_type": "size", "from": from, "to": to, "duration": GROW_SECONDS});
    let (screen, grow) = match case {
        "grow_page" => (
            json!({"form@server_form.custom_form": {"size": "@server_form.grow"}}),
            grow([112, 100], [225, 200]),
        ),
        "grow_stack_item" => (
            json!({"form@server_form.custom_form": {"$child_control": "server_form.grow_panel"}}),
            grow([20, 4], [20, 40]),
        ),
        _ => (
            json!({"form@server_form.custom_form": {}}),
            grow([4, 4], [24, 24]),
        ),
    };
    let mut controls = vec![screen];
    if !matches!(case, "grow_page" | "grow_stack_item") {
        controls.push(json!({"leaf": {
            "type": "button", "size": "@server_form.grow",
            "anchor_from": "top_left", "anchor_to": "top_left",
            "controls": [{"fill": {"type": "image", "color": [1, 1, 1]}}]
        }}));
    }
    let file = json!({
        "namespace": "server_form",
        "grow": grow,
        "grow_panel@server_form.custom_form_panel": {
            "$scrolling_content": "server_form.grow_content"
        },
        "grow_content": {
            "type": "stack_panel", "size": ["100% - 4px", "100%c"], "orientation": "vertical",
            "anchor_from": "top_left", "anchor_to": "top_left",
            "controls": [
                {"first": {"type": "panel", "size": "@server_form.grow"}},
                {"generated_form@server_form.generated_contents": {}}
            ]
        },
        "grow_screen": {"type": "panel", "size": ["100%", "100%"], "controls": controls},
        "main_screen_content/server_form_factory": {
            "control_ids": {
                "long_form": "@server_form.long_form",
                "custom_form": "@server_form.grow_screen"
            }
        }
    });
    vec![("ui/server_form.json".into(), file.to_string().into_bytes())]
}

fn engine(catalog: Catalog) -> FormEngine {
    static REGISTRY: OnceLock<ScreenRegistry> = OnceLock::new();
    let bytes = assets::encode_ui_catalog([1; 32], &[], &[], &[], &[]).unwrap();
    FormEngine::new(
        Arc::new(assets::RuntimeUiAssets::decode(&bytes).unwrap()),
        catalog,
        0,
        REGISTRY.get_or_init(|| ScreenRegistry::new(Context::desktop())),
        Arc::new(Offline),
        ImageWork::inline(),
    )
}

/// An ordinary settings form a server opens.
fn settings_form() -> CustomForm {
    let toggle = |text: &str| CustomElement::Toggle {
        text: text.into(),
        enabled: true,
        on: false,
        tooltip: String::new(),
    };
    let slider = |text: &str| CustomElement::Slider {
        text: text.into(),
        enabled: true,
        fraction: 0.0,
        timeout: 0.0,
        tooltip: String::new(),
    };
    CustomForm {
        title: "Settings".into(),
        icon: None,
        elements: vec![
            slider("Volume: 0"),
            CustomElement::Input {
                text: "Nickname".into(),
                enabled: true,
                value: String::new(),
                placeholder: "Name".into(),
                tooltip: String::new(),
            },
            toggle("Show scoreboard"),
            CustomElement::Label {
                text: "Changes apply when you submit.".into(),
            },
            toggle("Show players"),
            toggle("Private messages"),
            slider("Particles: 0"),
            CustomElement::Dropdown {
                text: "Language".into(),
                options: ["English", "French", "German", "Spanish"]
                    .map(str::to_owned)
                    .to_vec(),
                index: 0,
                open: false,
                tooltip: String::new(),
            },
        ],
        submit_text: "Submit".into(),
        submit_visible: true,
    }
}

/// Applies the player's `step`th edit of the kind `edit` names.
fn apply(form: &mut CustomForm, edit: &str, step: usize) {
    for element in &mut form.elements {
        match (edit, element) {
            ("slider", CustomElement::Slider { text, fraction, .. }) => {
                *fraction = (step % 101) as f64 / 100.0;
                *text = format!("Volume: {}", step % 101);
                return;
            }
            ("keystroke", CustomElement::Input { value, .. }) => {
                value.push(char::from(b'a' + (step % 26) as u8));
                return;
            }
            ("toggle", CustomElement::Toggle { on, .. }) => {
                *on = !*on;
                return;
            }
            _ => {}
        }
    }
}

/// The measured frame, kept out of line so an instruction profiler can select it.
#[inline(never)]
fn measured_render(
    engine: &mut FormEngine,
    model: &FormModel,
    view: &ViewState,
    frame: &mut PaintFrame<'_>,
) -> EngineFrame {
    black_box(engine.render(model, view, frame).unwrap()).expect("form draws")
}

/// The key and range of the frame's longest scroll view.
fn longest_scroll(frame: &EngineFrame) -> (String, f64) {
    frame
        .report
        .scrolls
        .iter()
        .map(|(key, metrics)| (key.clone(), metrics.max_offset()))
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .filter(|(_, range)| *range > 0.0)
        .expect("the long form scrolls")
}

fn run(name: &str, edit: &str, engine: &mut FormEngine) {
    let font = fixture_font();
    let metrics = TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), None);
    let mut layouts = TextLayoutCache::new(256, 4 * 1024 * 1024);
    let mut nodes = Vec::new();
    let mut paint =
        |engine: &mut FormEngine, model: &FormModel, view: &ViewState, now: f64, measured: bool| {
            nodes.clear();
            let mut frame = PaintFrame {
                layouts: &mut layouts,
                font: &font,
                metrics,
                solid_page: 0,
                safe_area: SafeArea::ZERO,
                content: [1280.0, 720.0],
                translate: &|_| None,
                language: [0; 3],
                now,
                nodes: &mut nodes,
                next: &mut 1,
                renderers: &mut [],
            };
            let drawn = if measured {
                measured_render(engine, model, view, &mut frame)
            } else {
                engine
                    .render(model, view, &mut frame)
                    .unwrap()
                    .expect("form draws")
            };
            engine.animator().end_frame();
            drawn
        };
    let mut form = settings_form();
    let (grows, scrolls) = (
        edit.starts_with("grow_"),
        matches!(edit, "scroll" | "settled_scroll"),
    );
    if grows || edit == "settled_scroll" {
        // A dropdown's short list hides its bar, which alone keeps a frame from being spliced.
        form.elements
            .retain(|element| !matches!(element, CustomElement::Dropdown { .. }));
    }
    if edit == "grow_fitted" {
        form.elements.truncate(1);
    } else if grows || scrolls {
        form.elements = vec![form.elements; SCROLL_REPEATS].concat();
    }
    let now = |step: usize| match edit {
        _ if grows => step as f64 * GROW_SECONDS / (EDITS + 2) as f64,
        "settled_scroll" if step > 0 => 2.0 * GROW_SECONDS,
        _ => 0.0,
    };
    let mut view = ViewState::default();
    let mut scrolled = None;
    let mut first = Vec::new();
    let catalog = Arc::clone(engine.catalog());
    engine.install_pack_catalog(Arc::clone(&catalog), None);
    for step in 0..2 {
        apply(&mut form, edit, step);
        let model = FormModel::Custom(form.clone());
        let drawn = paint(engine, &model, &view, now(step), false);
        scrolled = scrolls.then(|| longest_scroll(&drawn));
        first = drawn.hits.to_vec();
    }
    let (mut elapsed, mut allocations) = (Duration::ZERO, 0);
    for step in 2..2 + EDITS {
        if edit == "open" {
            engine.install_pack_catalog(Arc::clone(&catalog), None);
        }
        apply(&mut form, edit, step);
        if let Some((key, range)) = &scrolled {
            let offset = step as f64 * SCROLL_STEP % range;
            view.scroll.insert(key.clone(), offset);
        }
        let model = FormModel::Custom(form.clone());
        let before = test_alloc::thread_allocations();
        let started = Instant::now();
        let drawn = paint(engine, &model, &view, now(step), true);
        elapsed += started.elapsed();
        allocations += test_alloc::thread_allocations() - before;
        assert!(
            !grows || *drawn.hits != *first,
            "{edit} must move something each frame"
        );
    }
    println!(
        "{name}/{edit}: {} allocations and {:.1} us per frame",
        allocations / EDITS as u64,
        elapsed.as_secs_f64() * 1e6 / EDITS as f64,
    );
}

fn main() {
    let filter = std::env::args().skip(1).find(|arg| !arg.starts_with('-'));
    let ui = vanilla_ui();
    if !ui.is_dir() {
        println!("skipping server form edits: missing {}", ui.display());
        return;
    }
    let mut engine = engine(Catalog::load_dir(&ui).unwrap());
    for (name, layers) in [
        ("vanilla", vec![]),
        ("server_pack", vec![title_selected_pack()]),
    ] {
        engine.set_server_pack(&layers);
        for edit in ["slider", "keystroke", "toggle", "open", "scroll"] {
            if filter
                .as_ref()
                .is_none_or(|filter| format!("{name}/{edit}").contains(filter))
            {
                run(name, edit, &mut engine);
            }
        }
    }
    for edit in [
        "grow_leaf",
        "grow_stack_item",
        "grow_page",
        "grow_fitted",
        "settled_scroll",
    ] {
        if filter
            .as_ref()
            .is_none_or(|filter| format!("growing_pack/{edit}").contains(filter))
        {
            engine.set_server_pack(&[growing_pack(edit)]);
            run("growing_pack", edit, &mut engine);
        }
    }
}
