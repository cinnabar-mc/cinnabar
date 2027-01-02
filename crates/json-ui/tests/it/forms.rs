//! End-to-end form rendering against the real vanilla `server_form.json` templates.
//! The `.local` pack is gitignored, so each test skips (not fails) when it is absent.
//! Assertions are structural (instance counts, order, presence of image/text nodes,
//! content sizing) — never pixels.

use crate::{incremental_bind::presentation_tree, support};

use json_ui::{
    ActionElement, ActionForm, ButtonImage, Catalog, Context, CustomElement, CustomForm, Draw,
    DrawNode, FormButton, FormModel, HitKind, InputMode, LaidOut, LayoutEnv, ModalForm,
    ResolvedControl, TextMeasure, TextureMeta, TextureSource, ViewState, layout, render_form,
    render_form_with,
};

struct ZeroText;
impl TextMeasure for ZeroText {
    fn extent(&self, _text: &str) -> [f64; 2] {
        [0.0, 0.0]
    }
}

struct NoTextures;
impl TextureSource for NoTextures {
    fn texture(&self, _path: &str) -> Option<TextureMeta> {
        None
    }
}

fn env() -> LayoutEnv<'static> {
    LayoutEnv {
        text: &ZeroText,
        textures: &NoTextures,
    }
}

/// Loads the installed UI fixture, reporting a named skip when it is absent.
fn catalog() -> Option<Catalog> {
    let dir = support::vanilla_pack().join("ui");
    if !dir.is_dir() {
        eprintln!(
            "skipping {}: missing UI fixture {}",
            std::thread::current()
                .name()
                .unwrap_or("server form rendering"),
            dir.display()
        );
        return None;
    }
    Some(Catalog::load_dir(&dir).expect("index files load"))
}

/// Depth-first search for the first descendant (or self) with `name`.
fn find<'a>(control: &'a ResolvedControl, name: &str) -> Option<&'a ResolvedControl> {
    control.find(&|node| node.name == name)
}

fn find_laid<'a>(root: &'a LaidOut<'a>, name: &str) -> Option<&'a LaidOut<'a>> {
    if root.control.name == name {
        return Some(root);
    }
    root.children
        .iter()
        .find_map(|child| find_laid(child, name))
}

fn texts(nodes: &[DrawNode]) -> Vec<String> {
    nodes
        .iter()
        .filter_map(|node| match &node.draw {
            Draw::Text { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

/// Textures of every sprite emitted by a control instance named `name`.
fn sprite_textures(nodes: &[DrawNode], name: &str) -> Vec<String> {
    nodes
        .iter()
        .filter(|node| node.name == name)
        .filter_map(|node| match &node.draw {
            Draw::Sprite { texture, .. } => Some(texture.clone()),
            _ => None,
        })
        .collect()
}

const ROOT: [f64; 2] = [512.0, 384.0];

#[test]
fn action_form_renders_a_button_per_entry_with_present_images_only() {
    let Some(catalog) = catalog() else {
        return;
    };
    let button = |text: &str, image: Option<&str>| {
        ActionElement::Button(FormButton {
            text: text.into(),
            image: image.map(|path| ButtonImage::Path(path.into())),
        })
    };
    let model = FormModel::Action(ActionForm {
        title: "Shop".into(),
        body: "Choose an item".into(),
        elements: vec![
            button("Apple", Some("textures/items/apple")),
            button("Sword", Some("textures/items/sword")),
            button("Plain", None),
        ],
    });

    let render = render_form(&model, &catalog, &Context::desktop(), ROOT, &env())
        .expect("long_form resolves");

    // The factory instantiates one control per collection index.
    let panel = find(&render.bound, "long_form_dynamic_buttons_panel").expect("buttons panel");
    assert_eq!(panel.children.len(), 3, "one button instance per entry");

    // Every button label reaches the draw tree.
    let drawn = texts(&render.nodes);
    assert!(
        drawn.iter().any(|text| text == "Shop"),
        "missing form title"
    );
    for label in ["Apple", "Sword", "Plain"] {
        assert!(
            drawn.iter().any(|t| t == label),
            "missing button text {label}"
        );
    }

    // Only the two buttons with images emit an `image` sprite, and with their paths.
    let mut images = sprite_textures(&render.nodes, "image");
    images.sort();
    images.dedup();
    assert_eq!(
        images,
        vec![
            "textures/items/apple".to_owned(),
            "textures/items/sword".to_owned()
        ],
        "the imageless button emits no image sprite"
    );
}

#[test]
fn modal_form_renders_through_the_two_button_popup() {
    let Some(catalog) = catalog() else {
        return;
    };
    let model = FormModel::Modal(ModalForm {
        title: "Confirm".into(),
        body: "Delete the world?".into(),
        button1: "Yes".into(),
        button2: "No".into(),
    });

    let render = render_form(&model, &catalog, &Context::desktop(), ROOT, &env())
        .expect("modal renders via the popup");

    let drawn = texts(&render.nodes);
    for text in ["Confirm", "Delete the world?", "Yes", "No"] {
        assert!(
            drawn.iter().any(|t| t == text),
            "missing {text} in {drawn:?}"
        );
    }
    // button1 routes to the left button, button2 to the right/cancel button.
    let pressed: Vec<&str> = render
        .hits
        .iter()
        .filter_map(|hit| hit.pressed.as_deref())
        .collect();
    assert!(pressed.contains(&"popup_dialog.left_button"));
    assert!(pressed.contains(&"popup_dialog.rightcancel_button"));
    assert_eq!(render.cancel_target.as_deref(), Some("popup_dialog.escape"));
}

/// The question a launcher notice asks, in the one-button layout.
fn notice(catalog: &Catalog) -> json_ui::FormRender {
    let model = FormModel::Modal(ModalForm {
        title: "Restart needed".into(),
        body: "Close and reopen to apply.".into(),
        button1: "OK".into(),
        button2: String::new(),
    });
    let context = json_ui::form_context(&model, &Context::desktop());
    let mut data = json_ui::form_data_source(&model, &context);
    let context = json_ui::single_button_modal(context, &mut data, "OK");
    json_ui::render_screen(
        json_ui::form_template(&model),
        catalog,
        &context,
        &data,
        ROOT,
        &env(),
        &ViewState::default(),
    )
    .expect("the popup renders")
}

/// Vanilla's one-button layout shows the middle button, which has its own label and press name.
#[test]
fn single_button_modal_labels_and_routes_the_middle_button() {
    let Some(catalog) = catalog() else {
        return;
    };
    let render = notice(&catalog);
    let drawn = texts(&render.nodes);
    for text in ["Restart needed", "Close and reopen to apply.", "OK"] {
        assert!(drawn.iter().any(|t| t == text), "missing {text}: {drawn:?}");
    }
    let pressed: Vec<&str> = render
        .hits
        .iter()
        .filter_map(|hit| hit.pressed.as_deref())
        .collect();
    assert!(pressed.contains(&"popup_dialog.middle_button"));
    for absent in [
        "popup_dialog.left_button",
        "popup_dialog.rightcancel_button",
    ] {
        assert!(!pressed.contains(&absent), "{pressed:?}");
    }
}

/// The same choice over a stand-in popup, for checkouts without the vanilla pack.
#[test]
fn single_button_modal_selects_one_button_and_servers_keep_two() {
    let label = |binding: &str| {
        serde_json::json!({
            "type": "label", "text": binding, "bindings": [{ "binding_name": binding }]
        })
    };
    let popup = serde_json::json!({
        "namespace": "popup_dialog",
        "one": { "type": "panel", "controls": [
            { "middle": label("#modal_middle_button_text") }
        ]},
        "two": { "type": "panel", "controls": [
            { "left": label("#modal_left_button_text") },
            { "right": label("#modal_rightcancel_button_text") }
        ]},
        "modal_dialog_popup": {
            "type": "panel",
            "variables": [
                { "requires": "$two_buttons_visible", "$buttons": "popup_dialog.two" },
                { "requires": "$single_button_visible", "$buttons": "popup_dialog.one" }
            ],
            "controls": [{ "buttons@$buttons": {} }]
        }
    });
    let mut catalog = Catalog::default();
    catalog.overlay_text("ui/popup_dialog.json", &popup.to_string());
    assert_eq!(texts(&notice(&catalog).nodes), ["OK"]);
    let server = FormModel::Modal(ModalForm {
        button1: "Accept".into(),
        ..Default::default()
    });
    let render = render_form(&server, &catalog, &Context::desktop(), ROOT, &env()).unwrap();
    assert!(texts(&render.nodes).contains(&"Accept".to_owned()));
    assert!(find(&render.bound, "right").is_some(), "servers keep both");
}

#[test]
fn action_form_buttons_report_their_collection_index() {
    let Some(catalog) = catalog() else {
        return;
    };
    let model = FormModel::Action(ActionForm {
        title: "Menu".into(),
        body: String::new(),
        elements: vec![
            ActionElement::Label("Intro".into()),
            ActionElement::Button(FormButton {
                text: "Go".into(),
                image: None,
            }),
        ],
    });
    let render = render_form(&model, &catalog, &Context::desktop(), ROOT, &env()).unwrap();
    let clicks: Vec<Option<usize>> = render
        .hits
        .iter()
        .filter(|hit| hit.pressed.as_deref() == Some("button.form_button_click"))
        .map(|hit| hit.collection_index)
        .collect();
    assert_eq!(
        clicks,
        [Some(1)],
        "the button is the second collection entry"
    );
    assert!(
        render
            .hits
            .iter()
            .any(|hit| hit.pressed.as_deref() == Some("button.menu_exit")),
        "the dialog close button exits"
    );
}

#[test]
fn hovering_a_button_swaps_its_state_child() {
    let Some(catalog) = catalog() else {
        return;
    };
    let model = FormModel::Action(ActionForm {
        title: "Menu".into(),
        body: String::new(),
        elements: vec![ActionElement::Button(FormButton {
            text: "Go".into(),
            image: None,
        })],
    });
    let idle = render_form(&model, &catalog, &Context::desktop(), ROOT, &env()).unwrap();
    let button = idle
        .hits
        .iter()
        .find(|hit| hit.pressed.as_deref() == Some("button.form_button_click"))
        .expect("form button hit")
        .clone();
    let state = ViewState {
        hovered: Some(button.key.clone()),
        ..ViewState::default()
    };
    let hovered =
        render_form_with(&model, &catalog, &Context::desktop(), ROOT, &env(), &state).unwrap();
    let under = |render: &json_ui::FormRender| -> Vec<String> {
        render
            .nodes
            .iter()
            .filter(|node| node.key.starts_with(&button.key))
            .filter_map(|node| match &node.draw {
                Draw::Sprite { texture, .. } => Some(texture.clone()),
                _ => None,
            })
            .collect()
    };
    assert_ne!(
        under(&idle),
        under(&hovered),
        "hover shows a different skin"
    );
}

#[test]
fn custom_form_renders_elements_in_order_with_a_submit_button() {
    let Some(catalog) = catalog() else {
        return;
    };
    let model = FormModel::Custom(CustomForm {
        icon: None,
        title: "Options".into(),
        elements: vec![
            CustomElement::Label {
                text: "Intro".into(),
            },
            CustomElement::Toggle {
                enabled: true,
                text: "Sound".into(),
                on: true,
                tooltip: String::new(),
            },
            CustomElement::Slider {
                enabled: true,
                text: "Volume: 5".into(),
                fraction: 0.5,
                timeout: 0.0,
                tooltip: String::new(),
            },
            CustomElement::Dropdown {
                text: "Mode".into(),
                options: vec!["A".into(), "B".into()],
                index: 0,
                open: false,
                tooltip: String::new(),
            },
            CustomElement::Input {
                enabled: true,
                text: "Name".into(),
                value: String::new(),
                placeholder: "type".into(),
                tooltip: String::new(),
            },
        ],
        submit_text: "Submit".into(),
        submit_visible: true,
    });

    let render = render_form(&model, &catalog, &Context::desktop(), ROOT, &env())
        .expect("custom_form resolves");

    let generated = find(&render.bound, "generated_form").expect("generated form factory");
    assert!(
        texts(&render.nodes).iter().any(|text| text == "Options"),
        "missing custom title"
    );
    let names: Vec<&str> = generated
        .children
        .iter()
        .map(|child| child.name.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "custom_label",
            "custom_toggle",
            "custom_slider",
            "custom_dropdown",
            "custom_input"
        ],
        "the factory selects each element's control in wire order"
    );

    let submit = find(&render.bound, "submit_button").expect("submit button present");
    assert_eq!(
        submit.properties.get("visible"),
        Some(&serde_json::json!(true)),
        "#submit_button_visible drives the submit button"
    );
}

#[test]
fn custom_form_hides_the_submit_button_when_not_visible() {
    let Some(catalog) = catalog() else {
        return;
    };
    let model = FormModel::Custom(CustomForm {
        icon: None,
        title: "Options".into(),
        elements: vec![CustomElement::Label {
            text: "Intro".into(),
        }],
        submit_text: "Submit".into(),
        submit_visible: false,
    });
    let render = render_form(&model, &catalog, &Context::desktop(), ROOT, &env()).unwrap();
    let submit = find(&render.bound, "submit_button").expect("submit button present");
    assert_eq!(
        submit.properties.get("visible"),
        Some(&serde_json::json!(false))
    );
}

#[test]
fn scroll_content_height_grows_with_the_button_collection() {
    let Some(catalog) = catalog() else {
        return;
    };
    let height = |count: usize| {
        let elements = (0..count)
            .map(|i| {
                ActionElement::Button(FormButton {
                    text: format!("Button {i}"),
                    image: None,
                })
            })
            .collect();
        let model = FormModel::Action(ActionForm {
            title: "Menu".into(),
            body: String::new(),
            elements,
        });
        let render = render_form(&model, &catalog, &Context::desktop(), ROOT, &env()).unwrap();
        let laid = layout(&render.bound, ROOT, &env());
        find_laid(&laid, "long_form_dynamic_buttons_panel")
            .expect("buttons panel laid out")
            .rect
            .h
    };

    // Each dynamic_button is 32 tall and the panel sizes to its `100%c` content.
    assert_eq!(height(1), 32.0);
    assert_eq!(height(3), 96.0);
}

/// A button menu that overflows the test viewport.
fn long_menu() -> FormModel {
    let elements = (0..20)
        .map(|i| {
            ActionElement::Button(FormButton {
                text: format!("Button {i}"),
                image: None,
            })
        })
        .collect();
    FormModel::Action(ActionForm {
        title: "Menu".into(),
        body: String::new(),
        elements,
    })
}

#[test]
fn long_forms_report_a_scrollable_viewport() {
    let Some(catalog) = catalog() else {
        return;
    };
    let render = render_form(&long_menu(), &catalog, &Context::desktop(), ROOT, &env()).unwrap();
    let scroll = render
        .report
        .scrolls
        .values()
        .next()
        .expect("the long form scrolls");
    assert!(scroll.content > scroll.viewport, "20 buttons overflow");
    assert!(scroll.thumb.is_some(), "an overflowing view shows its box");
    assert!(
        render
            .hits
            .iter()
            .any(|hit| hit.kind == HitKind::ScrollView),
        "the scroll view takes wheel input"
    );
}

#[test]
fn long_menu_swipes_scroll_only_in_touch_mode() {
    let Some(catalog) = catalog() else {
        return;
    };
    let model = long_menu();
    for mode in [InputMode::Touch, InputMode::Mouse, InputMode::Gamepad] {
        let context = Context::retail(false).with_input_mode(mode);
        let render = render_form(&model, &catalog, &context, ROOT, &env()).unwrap();
        let view = render
            .hits
            .iter()
            .find(|hit| hit.kind == HitKind::ScrollView)
            .unwrap();
        let scroll = &render.report.scrolls[&view.key];
        assert!(scroll.max_offset() > 0.0);
        assert!(scroll.touch_button.is_some() && scroll.touch_button == view.pressed);

        let mut state = ViewState::default();
        state.begin_scroll_touch(&view.key, scroll);
        assert!(state.end_scroll_touch(&view.key), "a tap stays a press");
        state.begin_scroll_touch(&view.key, scroll);
        for _ in 0..20 {
            state.scroll_touch_moved(&view.key, scroll, [0.0, -5.0]);
            state.step_scrolls(&render.report, 1.0 / 60.0);
        }
        let offset = state.scroll_offset(&view.key);
        let tapped = state.end_scroll_touch(&view.key);
        if mode == InputMode::Touch {
            assert!(
                offset > 0.0,
                "swiping up should scroll the menu, got {offset}"
            );
            assert!(!tapped, "a swipe must not select a button");
        } else {
            assert_eq!(offset, 0.0, "{mode:?}");
        }
    }
}

#[test]
fn custom_toggle_reports_its_name_and_index() {
    let Some(catalog) = catalog() else {
        return;
    };
    let model = FormModel::Custom(CustomForm {
        icon: None,
        title: "Options".into(),
        elements: vec![
            CustomElement::Label {
                text: "Intro".into(),
            },
            CustomElement::Toggle {
                enabled: true,
                text: "Sound".into(),
                on: false,
                tooltip: String::new(),
            },
        ],
        submit_text: "Submit".into(),
        submit_visible: true,
    });
    let render = render_form(&model, &catalog, &Context::desktop(), ROOT, &env()).unwrap();
    let toggle = render
        .hits
        .iter()
        .find(|hit| hit.kind == HitKind::Toggle)
        .expect("toggle hit");
    assert_eq!(toggle.control_name.as_deref(), Some("custom_toggle"));
    assert_eq!(toggle.collection_index, Some(1));
    assert_eq!(toggle.checked, Some(false));
    assert!(
        render
            .hits
            .iter()
            .any(|hit| hit.pressed.as_deref() == Some("button.submit_custom_form"))
    );
}

// A pack's gamepad focus outline, bound to `#is_using_gamepad`, shows only while a gamepad is
// used instead of framing every hovered button.
#[test]
fn gamepad_only_chrome_follows_the_input_mode_in_forms() {
    let screen = br##"{
        "namespace": "s",
        "card": { "type": "panel", "size": [20, 20], "controls": [
            { "outline": { "type": "image", "texture": "textures/ui/outline",
                "bindings": [ { "binding_type": "global", "binding_name": "#is_using_gamepad",
                    "binding_name_override": "#visible" } ] } } ] }
    }"##;
    let catalog = Catalog::from_files([
        ("ui/_global_variables.json", b"{}".as_slice()),
        (
            "ui/_ui_defs.json",
            br#"{"ui_defs":["ui/s.json"]}"#.as_slice(),
        ),
        ("ui/s.json", screen.as_slice()),
    ])
    .unwrap();
    let card = json_ui::resolve(&catalog, "s.card", &Context::desktop())
        .control
        .unwrap();
    let model = FormModel::Action(ActionForm {
        title: "Menu".into(),
        body: String::new(),
        elements: Vec::new(),
    });
    for (mode, shown) in [
        (InputMode::Mouse, false),
        (InputMode::Gamepad, true),
        (InputMode::Touch, false),
    ] {
        let context = Context::desktop().with_input_mode(mode);
        let data = json_ui::form_data_source(&model, &context);
        let bound = json_ui::bind(&card, &data, &json_ui::EmptyLibrary);
        let outline = find(&bound, "outline").unwrap();
        assert_eq!(
            outline.properties.get("visible"),
            Some(&serde_json::Value::Bool(shown)),
            "{mode:?}"
        );
    }
}

#[test]
fn multiselect_options_render_as_independent_scoped_checkboxes() {
    let Some(catalog) = catalog() else {
        eprintln!(
            "skipping multiselect_options_render_as_independent_scoped_checkboxes: missing installed vanilla UI pack"
        );
        return;
    };
    let model = FormModel::Custom(CustomForm {
        icon: None,
        title: "Choose".into(),
        submit_text: "Done".into(),
        submit_visible: true,
        elements: vec![
            CustomElement::MultiSelect {
                text: "First".into(),
                options: vec!["A".into(), "B".into()],
                selected: vec![1],
                open: true,
                tooltip: "First tip".into(),
            },
            CustomElement::MultiSelect {
                text: "Second".into(),
                options: vec!["C".into()],
                selected: vec![0],
                open: true,
                tooltip: "Second tip".into(),
            },
        ],
    });
    let render = render_form(&model, &catalog, &Context::desktop(), ROOT, &env()).unwrap();
    let labels = texts(&render.nodes);
    for label in ["First", "Second", "A", "B", "C"] {
        assert!(
            labels.iter().any(|text| text == label),
            "missing {label}: {labels:?}"
        );
    }
    let checks: Vec<_> = render
        .hits
        .iter()
        .filter(|hit| hit.control_name.as_deref() == Some("custom_multiselect_checkbox"))
        .collect();
    assert_eq!(checks.len(), 3, "{checks:?}");
    assert_eq!(
        checks
            .iter()
            .map(|hit| hit.collections.clone())
            .collect::<Vec<_>>(),
        vec![
            vec![("custom_form".into(), 0), ("custom_multiselect".into(), 0)],
            vec![("custom_form".into(), 0), ("custom_multiselect".into(), 1)],
            vec![("custom_form".into(), 1), ("custom_multiselect".into(), 0)],
        ]
    );
    assert_eq!(
        checks
            .iter()
            .map(|hit| hit.checked.unwrap())
            .collect::<Vec<_>>(),
        [false, true, true]
    );
}

#[test]
fn custom_slider_timeout_reaches_fake_clock_direction_dispatch() {
    let Some(catalog) = catalog() else {
        eprintln!(
            "skipping custom_slider_timeout_reaches_fake_clock_direction_dispatch: missing installed vanilla UI pack"
        );
        return;
    };
    let model = FormModel::Custom(CustomForm {
        icon: None,
        title: "Timing".into(),
        submit_text: "Submit".into(),
        submit_visible: true,
        elements: vec![CustomElement::Slider {
            enabled: true,
            text: "Volume: 0".into(),
            fraction: 0.0,
            timeout: 0.25,
            tooltip: String::new(),
        }],
    });
    let render = render_form(&model, &catalog, &Context::desktop(), ROOT, &env()).unwrap();
    let slider = render
        .hits
        .iter()
        .find(|hit| hit.kind == HitKind::Slider)
        .expect("slider");
    assert_eq!(slider.widget.slider.as_ref().unwrap().timeout, Some(0.25));
    let mut view = ViewState {
        focused: Some(slider.key.clone()),
        ..ViewState::default()
    };
    let mut dispatcher = json_ui::Dispatcher::default();
    dispatcher.button(
        &render.hits,
        &mut view,
        json_ui::ButtonInput {
            id: "button.menu_ok",
            down: true,
            point: None,
            mode: json_ui::InputMode::Gamepad,
            now: -0.1,
        },
    );
    assert_eq!(view.components.selected(), Some(slider.key.as_str()));
    let changed = |events: &[json_ui::ScreenEvent]| {
        events
            .iter()
            .any(|event| matches!(event, json_ui::ScreenEvent::Slider { .. }))
    };
    assert!(changed(
        &dispatcher
            .direction(&render.hits, &mut view, [1.0, 0.0], 0.0)
            .events
    ));
    assert!(!changed(
        &dispatcher
            .direction(&render.hits, &mut view, [1.0, 0.0], 0.24)
            .events
    ));
    assert!(changed(
        &dispatcher
            .direction(&render.hits, &mut view, [1.0, 0.0], 0.25)
            .events
    ));
}

#[test]
fn custom_icons_answer_resource_pack_bindings_for_each_image_state() {
    let mut catalog = Catalog::default();
    catalog.overlay_text("ui/icon_probe.json", &serde_json::json!({
        "namespace":"icon_probe", "root":{"type":"stack_panel","size":[200,80],"controls":[
            {"icon":{"type":"label","text":"#text","size":[200,20],"bindings":[{"binding_name":"#server_icon","binding_name_override":"#text"}]}},
            {"outline":{"type":"label","text":"#text","size":[200,20],"bindings":[{"binding_name":"#server_outline_icon","binding_name_override":"#text"}]}},
            {"source":{"type":"label","text":"#text","size":[200,20],"bindings":[{"binding_name":"#server_icon_file_system","binding_name_override":"#text"}]}}
        ]}
    }).to_string());
    let root = json_ui::resolve(&catalog, "icon_probe.root", &Context::desktop())
        .control
        .unwrap();
    for (icon, texture, source) in [
        (None, "", "InUserPackage"),
        (
            Some(ButtonImage::Path("textures/items/apple".into())),
            "textures/items/apple",
            "InUserPackage",
        ),
        (Some(ButtonImage::Loading), "loading", "InUserPackage"),
        (
            Some(ButtonImage::Url("https://example.invalid/icon.png".into())),
            "https://example.invalid/icon.png",
            "RawPath",
        ),
    ] {
        let model = FormModel::Custom(CustomForm {
            icon,
            ..CustomForm::default()
        });
        let data = json_ui::form_data_source(&model, &Context::desktop());
        let bound = json_ui::bind(&root, &data, &json_ui::EmptyLibrary);
        let laid = layout(&bound, ROOT, &env());
        let nodes = json_ui::emit(&laid, &env());
        let values = texts(&nodes);
        if !texture.is_empty() {
            assert_eq!(&values[..2], &[texture, texture]);
        }
        assert_eq!(values.last().unwrap(), source);
    }
}

#[test]
fn dropdown_options_belong_to_their_own_form_element() {
    let Some(catalog) = catalog() else {
        eprintln!(
            "skipping dropdown_options_belong_to_their_own_form_element: missing installed vanilla UI pack"
        );
        return;
    };
    let model = FormModel::Custom(CustomForm {
        icon: None,
        title: "Choose".into(),
        submit_text: "Done".into(),
        submit_visible: true,
        elements: vec![
            CustomElement::Dropdown {
                text: "First".into(),
                options: vec!["A".into(), "B".into()],
                index: 1,
                open: true,
                tooltip: "First tip".into(),
            },
            CustomElement::Dropdown {
                text: "Second".into(),
                options: vec!["C".into()],
                index: 0,
                open: true,
                tooltip: "Second tip".into(),
            },
        ],
    });
    let render = render_form(&model, &catalog, &Context::desktop(), ROOT, &env()).unwrap();
    let labels = texts(&render.nodes);
    for label in ["First", "Second", "A", "B", "C"] {
        assert!(
            labels.iter().any(|text| text == label),
            "missing {label}: {labels:?}"
        );
    }
    let checks: Vec<_> = render
        .hits
        .iter()
        .filter(|hit| {
            hit.widget.toggle.as_ref().is_some_and(|toggle| {
                toggle.name.as_deref() == Some("custom_dropdown_radio_toggle")
            })
        })
        .collect();
    assert_eq!(checks.len(), 3, "{checks:?}");
    assert_eq!(
        checks
            .iter()
            .map(|hit| hit.collections.clone())
            .collect::<Vec<_>>(),
        vec![
            vec![("custom_form".into(), 0), ("custom_dropdown".into(), 0)],
            vec![("custom_form".into(), 0), ("custom_dropdown".into(), 1)],
            vec![("custom_form".into(), 1), ("custom_dropdown".into(), 0)],
        ]
    );
    assert_eq!(
        checks
            .iter()
            .map(|hit| hit.checked.unwrap())
            .collect::<Vec<_>>(),
        [false, true, true]
    );
}

#[test]
fn vanilla_forms_bind_over_kept_templates_as_over_fresh_ones() {
    let Some(catalog) = catalog() else {
        return;
    };
    let custom = |volume: f64, name: &str, on: bool, open: bool| {
        FormModel::Custom(CustomForm {
            title: "Settings".into(),
            submit_text: "Submit".into(),
            submit_visible: true,
            icon: None,
            elements: vec![
                CustomElement::Slider {
                    text: format!("Volume: {volume}"),
                    enabled: true,
                    fraction: volume,
                    timeout: 0.0,
                    tooltip: String::new(),
                },
                CustomElement::StepSlider {
                    text: "Quality".into(),
                    enabled: true,
                    steps: 2 + usize::from(on),
                    index: 1,
                    tooltip: "Tip".into(),
                },
                CustomElement::Input {
                    text: "Name".into(),
                    enabled: true,
                    value: name.into(),
                    placeholder: "Name".into(),
                    tooltip: String::new(),
                },
                CustomElement::Toggle {
                    text: "Chat".into(),
                    enabled: true,
                    on,
                    tooltip: String::new(),
                },
                CustomElement::Dropdown {
                    text: "Language".into(),
                    options: vec!["A".into(), "B".into()],
                    index: i32::from(on),
                    open,
                    tooltip: String::new(),
                },
                CustomElement::MultiSelect {
                    text: "Channels".into(),
                    options: vec!["C".into(), "D".into()],
                    selected: vec![i32::from(on)],
                    open,
                    tooltip: String::new(),
                },
            ],
        })
    };
    let button = |image| {
        FormModel::Action(ActionForm {
            title: "Shop".into(),
            body: "Choose".into(),
            elements: vec![ActionElement::Button(FormButton {
                text: "Apple".into(),
                image,
            })],
        })
    };
    let context = Context::desktop();
    let components = json_ui::Components::default();
    let mut templates = json_ui::FormTemplates::default();
    for model in [
        custom(0.0, "", false, false),
        custom(0.5, "", false, false),
        custom(0.5, "ab", true, true),
        button(Some(ButtonImage::Loading)),
        button(Some(ButtonImage::Url("downloaded".into()))),
        FormModel::Modal(ModalForm {
            title: "Sure?".into(),
            body: "Really".into(),
            button1: "Yes".into(),
            button2: "No".into(),
        }),
        custom(0.0, "", false, false),
        button(None),
    ] {
        let kept = json_ui::bind_form_over(&model, &catalog, &context, &components, &mut templates)
            .expect("form binds");
        let fresh = json_ui::bind_form(&model, &catalog, &context).expect("form binds");
        assert_eq!(
            presentation_tree(&kept),
            presentation_tree(&fresh),
            "{model:?}"
        );
    }
}

/// A pack can use the built-in toggle template without a controller for its tab states.
#[test]
fn server_form_toggles_show_only_the_initial_page() {
    let Some(mut catalog) = catalog() else {
        return;
    };
    catalog.overlay_text("ui/server_form.json", r##"{
        "namespace": "server_form",
        "third_party_server_screen": { "$screen_content": "server_form.menu" },
        "menu": { "type": "panel", "controls": [
            { "server_form_factory": { "type": "factory", "control_ids": { "long_form": "server_form.tabs" } } }
        ] },
        "tab@common_toggles.light_text_toggle": { "$toggle_name": "tabs", "$radio_toggle_group": true },
        "page": { "type": "label", "text": "$caption", "size": [100,20], "bindings": [
            { "binding_type": "view", "source_control_name": "$source",
              "source_property_name": "#toggle_state", "target_property_name": "#visible" }
        ] },
        "tabs": { "type": "panel", "controls": [
            { "first@server_form.tab": { "$toggle_view_binding_name": "buy", "$toggle_group_forced_index": 0 } },
            { "second@server_form.tab": { "$toggle_view_binding_name": "prize", "$toggle_group_forced_index": 1 } },
            { "extra@common_toggles.light_text_toggle": { "$toggle_view_binding_name": "popup" } },
            { "purchase@server_form.page": { "$source": "buy", "$caption": "Purchase" } },
            { "prizes@server_form.page": { "$source": "prize", "$caption": "Prizes" } },
            { "money@server_form.page": { "$source": "popup", "$caption": "Get Money" } }
        ] }
    }"##);
    let model = FormModel::Action(ActionForm::default());
    let frame = render_form(&model, &catalog, &Context::desktop(), ROOT, &env()).unwrap();
    assert_eq!(texts(&frame.nodes), ["Purchase"]);
}
