//! Templates kept between form edits belong to the catalog that resolved them.

use super::*;

/// A form screen whose content draws `color` over the title and whose Escape presses `cancel`.
fn form_file(color: [f32; 3], cancel: &str) -> Vec<u8> {
    json!({
        "namespace": "server_form",
        "third_party_server_screen": {
            "type": "screen", "$screen_content": "server_form.content",
            "button_mappings": [{ "from_button_id": "button.menu_cancel",
                                  "to_button_id": cancel, "mapping_type": "global" }]
        },
        "content": { "type": "panel", "controls": [
            { "server_form_factory": { "type": "factory",
                "control_ids": { "long_form": "@server_form.long_form" } } }
        ]},
        "long_form": { "type": "panel", "controls": [
            { "title": { "type": "label", "text": "#title_text",
                "bindings": [{ "binding_name": "#title_text" }] } },
            { "fill": { "type": "image", "size": [20, 20], "color": color } }
        ]}
    })
    .to_string()
    .into_bytes()
}

fn titled(title: &str) -> FormModel {
    FormModel::Action(json_ui::ActionForm {
        title: title.into(),
        ..Default::default()
    })
}

fn draw(engine: &mut FormEngine, model: &FormModel) -> (Option<String>, Vec<UiNode>) {
    let (frame, nodes) = paint(engine, 0.0, |engine, frame| {
        engine.render(model, &ViewState::default(), frame)
    });
    (frame.cancel_target, nodes)
}

#[test]
fn replacing_the_pack_retires_the_templates_an_open_form_kept() {
    let carrier = || {
        let mut catalog = Catalog::default();
        catalog.overlay_text(
            "ui/server_form.json",
            std::str::from_utf8(&form_file([1.0, 0.0, 0.0], "carrier.exit")).unwrap(),
        );
        catalog
    };
    let layers = [vec![
        (
            json_ui::UI_DEFS_PATH.to_owned(),
            br#"{"ui_defs":["ui/server_form.json"]}"#.to_vec(),
        ),
        (
            "ui/server_form.json".to_owned(),
            form_file([0.0, 1.0, 0.0], "pack.exit"),
        ),
    ]];
    let mut open = engine(carrier());
    let mut previous = None;
    for (layers, cancel) in [
        (&[][..], "carrier.exit"),
        (&layers[..], "pack.exit"),
        (&[][..], "carrier.exit"),
    ] {
        open.set_server_pack(layers);
        for title in ["0", "02"] {
            let mut fresh = engine(carrier());
            fresh.set_server_pack(layers);
            let model = titled(title);
            let drawn = draw(&mut open, &model);
            assert_eq!(drawn, draw(&mut fresh, &model), "{cancel} {title}");
            assert_eq!(drawn.0.as_deref(), Some(cancel));
            assert_ne!(Some(&drawn), previous.as_ref());
            previous = Some(drawn);
        }
    }
}
