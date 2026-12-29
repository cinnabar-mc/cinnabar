use super::*;
use serde_json::{Value, json};

/// Names a control in the private JSON-UI catalog.
fn named(name: &str, value: Value) -> Value {
    json!({name:value})
}
/// Defines bounded editor chrome through the native rectangle renderer.
fn rect(size: [f64; 2], offset: [f64; 2], color: [f64; 4]) -> Value {
    json!({"type":"custom","renderer":"cinnabar_rounded_rectangle","radius":0,
        "size":size,"max_size":["100%","100%"],"offset":offset,"color":color,"anchor_from":"top_left","anchor_to":"top_left"})
}
/// Creates a literal, clipped editor label using the active carrier font.
fn label(style: EditorStyle, text: &str, size: [f64; 2], offset: [f64; 2]) -> Value {
    json!({"type":"label","text":text,"size":[size[0],"default"],"max_size":size,
        "offset":[offset[0],offset[1]+size[1]*0.5-1.],"localize":false,
        "font_type":"default","font_scale_factor":style.text_scale,"color":[1,1,1,1],"shadow":true,"text_alignment":"left",
        "anchor_from":"top_left","anchor_to":"left_middle","clip_children":true})
}
/// Gives native hit-testing a host-owned pressed action.
fn button(action: &str, size: [f64; 2], offset: [f64; 2], controls: Vec<Value>) -> Value {
    json!({"type":"button","size":size,"offset":offset,"controls":controls,
        "anchor_from":"top_left","anchor_to":"top_left",
        "button_mappings":[{"from_button_id":"button.menu_select","to_button_id":action,"mapping_type":"pressed"}]})
}

/// Builds stable card previews and a bounded grid with editor controls.
pub(super) fn catalog(
    hud: &Hud,
    viewport: [f64; 2],
    toolbar_scale: f64,
) -> Result<Catalog, String> {
    let style = EditorStyle::default();
    let color = |value: [f32; 4]| value.map(f64::from);
    let mut controls = vec![named("shade", rect(viewport, [0.; 2], [0., 0., 0., 0.32]))];
    // A bounded grid. Larger virtual viewports keep the same drag increment and fewer drawn lines.
    let mut lines = Vec::new();
    for axis in 0..2 {
        let spacing = snapping::GRID * (viewport[axis] / (192. * snapping::GRID)).ceil().max(1.);
        for n in 1..=(viewport[axis] / spacing) as usize {
            let mut size = viewport;
            size[axis] = 0.5;
            let mut offset = [0.; 2];
            offset[axis] = n as f64 * spacing;
            lines.push(named(
                &format!("line_{axis}_{n}"),
                rect(size, offset, color(style.grid)),
            ));
        }
    }
    controls.push(named(
        "grid",
        json!({"type":"panel","size":viewport,"max_size":viewport,"controls":lines,
        "bindings":[{"binding_name":"#grid_visible","binding_name_override":"#visible"}]}),
    ));
    for axis in 0..2 {
        let mut size = viewport;
        size[axis] = GUIDE_WIDTH;
        let mut node = rect(size, [0.; 2], color(style.guide));
        node["bindings"] = json!([
            {"binding_name":format!("#guide_{axis}_visible"),"binding_name_override":"#visible"},
            {"binding_name":format!("#guide_{axis}_offset"),"binding_name_override":"#offset"}
        ]);
        node["layer"] = json!(10);
        controls.push(named(&format!("guide_{axis}"), node));
    }
    for axis in 0..2 {
        let visible = json!({"binding_name":format!("#measurement_{axis}_visible"), "binding_name_override":"#visible"});
        let mut line = rect([1.; 2], [0.; 2], color(style.guide));
        line["layer"] = json!(10);
        line["bindings"] = json!([visible.clone(),
            {"binding_name":format!("#measurement_{axis}_offset"), "binding_name_override":"#offset"},
            {"binding_name":format!("#measurement_{axis}_width"), "binding_name_override":"#size_binding_x_absolute"},
            {"binding_name":format!("#measurement_{axis}_height"), "binding_name_override":"#size_binding_y_absolute"}]);
        controls.push(named(&format!("measurement_{axis}"), line));
        // The pill width follows its label; the label is centred in it at its natural height.
        let widest = feedback::pill_size("00000");
        let width = json!({"binding_name":format!("#measurement_{axis}_pill_width"),
            "binding_name_override":"#size_binding_x_absolute"});
        let mut text = label(
            style,
            &format!("#measurement_{axis}_label"),
            widest,
            [0.; 2],
        );
        text["offset"] = json!([0, 0]);
        text["size"][1] = json!("default");
        text["max_size"] = json!(widest);
        text["anchor_from"] = json!("center");
        text["anchor_to"] = json!("center");
        text["font_scale_factor"] = json!(MEASUREMENT_FONT_SCALE);
        text["clip_children"] = json!(false);
        text["text_alignment"] = json!("center");
        text["bindings"] = json!([{"binding_name":format!("#measurement_{axis}_label")}]);
        let mut background = rect(widest, [0.; 2], color(style.measurement));
        background["radius"] = json!(MEASUREMENT_PILL_HEIGHT * 0.5);
        background["bindings"] = json!([width.clone()]);
        controls.push(named(&format!("measurement_{axis}_pill"), json!({
            "type":"panel", "size":widest, "anchor_from":"top_left", "anchor_to":"top_left", "layer":11,
            "bindings":[visible, width, {"binding_name":format!("#measurement_{axis}_pill"),"binding_name_override":"#offset"}],
            "controls":[named("background",background),named("label",text)]
        })));
    }
    for (index, card) in hud.cards.iter().enumerate() {
        controls.push(named(&format!("card_{index}"), cards::card(card, index)));
        let size = cards::dimensions(card);
        let edges = [
            ([size[0], 0.5], [0., 0.]),
            ([size[0], 0.5], [0., size[1] - 0.5]),
            ([0.5, size[1]], [0., 0.]),
            ([0.5, size[1]], [size[0] - 0.5, 0.]),
        ];
        let border:Vec<_>=edges.into_iter().enumerate().map(|(n,(size,offset))| {
            let mut node=rect(size,offset,[1.;4]);
            node["bindings"]=json!([{"binding_name":format!("#bounds_{index}_color"),"binding_name_override":"#color"}]);
            named(&format!("edge_{n}"),node)
        }).collect();
        let mut bounds = button(&format!("hud.card:{index}"), size, [0.; 2], border);
        let offset = json!([{"binding_name":format!("#card_{index}_offset"),"binding_name_override":"#offset"}]);
        bounds["bindings"] = offset.clone();
        controls.push(named(&format!("bounds_{index}"), bounds));
        if hud.resizable {
            for corner in 0..4 {
                let at: [f64; 2] = std::array::from_fn(|axis| {
                    if corner & (1 << axis) == 0 {
                        0.
                    } else {
                        size[axis] - 8.
                    }
                });
                let mut visual = rect([5.; 2], [1.5; 2], color(style.handle));
                visual["radius"] = json!(style.handle_radius);
                let mut handle = button(
                    &format!("hud.resize:{index}:{corner}"),
                    [8.; 2],
                    at,
                    vec![named("square", visual)],
                );
                handle["layer"] = json!(20);
                handle["default_control"] = json!("square");
                handle["hover_control"] = json!("hover");
                handle["pressed_control"] = json!("pressed");
                // The hit target keeps the mark's proportions, so round marks stay round.
                let feedback = |value| {
                    let mut node = rect([8.; 2], [0.; 2], color(value));
                    node["radius"] = json!(style.handle_radius * 8. / 5.);
                    node
                };
                handle["controls"].as_array_mut().unwrap().extend([
                    named("hover", feedback(style.handle_hover)),
                    named("pressed", feedback(style.handle_pressed)),
                ]);
                let mut group = json!({"type":"panel","size":size,"controls":[named("handle",handle)],"anchor_from":"top_left","anchor_to":"top_left","layer":20});
                group["bindings"] = offset.clone();
                controls.push(named(&format!("resize_{index}_{corner}"), group));
            }
        }
    }
    append_toolbar(&mut controls, viewport, toolbar_scale);
    // At small HUD scales the virtual viewport exceeds JSON-UI's default maximum size.
    let definition = json!({"namespace":"cinnabar_hud_editor","layout":{
        "type":"panel","size":viewport,"max_size":viewport,"controls":controls
    }})
    .to_string();
    let catalog = Catalog::from_files([
        ("ui/_global_variables.json", b"{}".as_slice()),
        (
            "ui/_ui_defs.json",
            br#"{"ui_defs":["ui/hud_editor.json"]}"#.as_slice(),
        ),
        ("ui/hud_editor.json", definition.as_bytes()),
    ])
    .map_err(|e| e.to_string())?
    .with_paint_transforms();
    if !catalog.diagnostics().is_empty() {
        return Err(format!(
            "invalid HUD editor catalog: {}",
            catalog.diagnostics().join("; ")
        ));
    }
    Ok(catalog)
}

/// Lays out the toolbar in menu pixels and converts it to the draft's coordinate system.
fn append_toolbar(controls: &mut Vec<Value>, viewport: [f64; 2], scale: f64) {
    let viewport = viewport.map(|side| side / scale);
    let units = |x: f64, y: f64| [x * scale, y * scale];
    let mut style = EditorStyle::default();
    style.text_scale *= scale as f32;
    let actions = [
        ("save", "Save"),
        ("cancel", "Cancel"),
        ("undo", "Undo"),
        ("redo", "Redo"),
        ("reset", "Reset"),
        ("grid", "#grid_label"),
        ("snap", "#snap_label"),
    ];
    let slot = 53_f64.min((viewport[0] - 8.).max(0.) / actions.len() as f64);
    let width = actions.len() as f64 * slot + 8.;
    let size = units(width, 28.);
    let x = ((viewport[0] - width) * 0.5).max(0.);
    let y = viewport[1] - 32.;
    let mut toolbar = vec![named(
        "surface",
        rect(size, [0.; 2], [0.055, 0.065, 0.08, 0.97]),
    )];
    for (index, (action, text)) in actions.into_iter().enumerate() {
        let mut textnode = label(style, text, units((slot - 4.).max(0.), 12.), units(4., 7.));
        if matches!(action, "grid" | "snap") {
            textnode["bindings"] = json!([{"binding_name":text}]);
        }
        let mut control = button(
            &format!("hud.{action}"),
            units(slot, 24.),
            units(4. + index as f64 * slot, 2.),
            vec![named("text", textnode)],
        );
        if matches!(action, "undo" | "redo") {
            control["bindings"] = json!([
                {"binding_name":format!("#hud_can_{action}"),"binding_name_override":"#enabled"},
                {"binding_name":format!("#hud_{action}_alpha"),"binding_name_override":"#alpha"}]);
        }
        toolbar.push(named(action, control));
    }
    controls.push(named(
        "toolbar",
        json!({"type":"panel","size":size,"max_size":size,"offset":units(x,y),
        "anchor_from":"top_left","anchor_to":"top_left","controls":toolbar}),
    ));
    let line = |text: &str, up: f64| {
        label(
            style,
            text,
            units(390_f64.min(viewport[0] - 12.), 12.),
            units(((viewport[0] - 390.) * 0.5).max(6.), viewport[1] - up),
        )
    };
    let mut caption = line("#editor_label", 61.);
    caption["text_alignment"] = json!("center");
    caption["bindings"] = json!([{"binding_name":"#editor_label"}]);
    controls.push(named("selection_label", caption));
    controls.push(named(
        "help",
        line(
            "Drag / Shift bypasses snapping / Enter saves / Esc cancels",
            46.,
        ),
    ));
}
