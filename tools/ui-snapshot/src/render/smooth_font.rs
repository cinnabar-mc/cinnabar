//! A module arraylist in the smooth face, as a server pack's HUD rows draw it.

use json_ui::{Catalog, Context, ViewState, render_bound, resolve};
use ui_engine::engine::{FormEngine, ScreenArt, screen::PaintFrame};

use crate::carriers::Error;

/// Rows sorted by their smooth-face widths, each on a plate sized to its label.
/// Without the smooth carrier the labels draw in the default face instead.
pub(super) fn paint(engine: &FormEngine, frame: &mut PaintFrame<'_>) -> Result<(), Error> {
    let alias = assets::carriers::FONT_SMOOTH
        .font_face
        .unwrap()
        .json_ui_alias
        .unwrap();
    let names = [
        "ContainerItemESP",
        "Anti Forced Packs",
        "AutoReconnect",
        "ProjectilePath",
        "ItemKeeper",
        "No Invisible",
        "Auto Totem",
        "GhostHand",
        "PearlCatch",
        "Fast Break",
        "FastThrow",
        "Fullbright",
        "Free Cam",
        "AirPlace",
        "Search",
        "Tracer",
        "Java",
    ];
    let rows: Vec<serde_json::Value> = names
        .iter()
        .enumerate()
        .map(|(index, name)| {
            let panel = serde_json::json!({
                "type": "panel",
                "size": [200, 11.4],
                "offset": [0, index as f64 * 12.0],
                "anchor_from": "top_right",
                "anchor_to": "top_right",
                "controls": [
                    {
                        "plate": {
                            "type": "image",
                            "texture": "textures/ui/Black",
                            "size": ["100%sm + 10px", 11.4],
                            "offset": [0, -1],
                            "anchor_from": "top_right",
                            "anchor_to": "top_right",
                            "layer": 0,
                            "alpha": 0.94
                        }
                    },
                    {
                        "text": {
                            "type": "label",
                            "offset": [-5, 0],
                            "anchor_from": "top_right",
                            "anchor_to": "top_right",
                            "text_alignment": "right",
                            "font_type": alias,
                            "font_size": "normal",
                            "font_scale_factor": 1.2,
                            "color": [0.94, 0.5, 1.0],
                            "shadow": false,
                            "layer": 2,
                            "size": ["default", "default"],
                            "text": name,
                            "localize": false
                        }
                    }
                ]
            });
            serde_json::Value::Object(
                [(format!("module_row_{index:03}"), panel)]
                    .into_iter()
                    .collect(),
            )
        })
        .collect();
    let json = serde_json::json!({
        "namespace": "smooth_font",
        "screen": {"type": "panel", "size": [260, 220], "controls": rows}
    })
    .to_string();
    let catalog = Catalog::from_files([
        ("ui/_global_variables.json", b"{}".as_slice()),
        (
            "ui/_ui_defs.json",
            br#"{"ui_defs":["ui/smooth_font.json"]}"#.as_slice(),
        ),
        ("ui/smooth_font.json", json.as_bytes()),
    ])
    .map_err(|error| error.to_string())?;
    let root = resolve(&catalog, "smooth_font.screen", &Context::desktop())
        .control
        .ok_or_else(|| Error::Invalid("smooth rows did not resolve".into()))?;
    engine
        .draw(ScreenArt::default(), frame, |env, size| {
            Some(render_bound(root, size, env, &ViewState::default()))
        })
        .map_err(|error| error.to_string())?
        .ok_or_else(|| Error::Invalid("smooth rows did not paint".into()))?;
    Ok(())
}
