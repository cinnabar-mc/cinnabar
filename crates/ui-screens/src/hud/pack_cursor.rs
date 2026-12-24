//! Cursors that server packs draw inside the HUD, beside the crosshair overlay.
//!
//! The overlay already draws the crosshair. Both invert what is under them, so a pack cursor
//! over the overlay's restores the world and hides it. Packs that show their cursor from the
//! server's title text use that to switch the crosshair off, as add-on weapons do. An older
//! pack's own always-on cursor is only a second copy of the crosshair, so it is left out.
use json_ui::{Draw, DrawNode, ResolvedControl};
use serde_json::Value;

use crate::hud_renderers::CURSOR_RENDERER;

/// The HUD screen's root control, whose tree holds the pack cursors.
const HUD_ROOT: &str = "hud_screen";
/// Global text a server sets at will.
const SERVER_TEXT: [&str; 3] = [
    "#hud_title_text_string",
    "#hud_subtitle_text_string",
    "#hud_actionbar_text_string",
];

/// Removes the HUD's cursors that no server text shows or hides.
pub(super) fn drop_fixed(root: &mut ResolvedControl) {
    if root.name == HUD_ROOT {
        let mut sources = Vec::new();
        server_text_controls(root, &mut sources);
        retain_switched(root, false, &sources);
    }
}

/// Collects the names of controls that bind server text, for bindings that read them.
fn server_text_controls(control: &ResolvedControl, names: &mut Vec<String>) {
    if binds_server_text(control) {
        names.push(control.name.clone());
    }
    for child in &control.children {
        server_text_controls(child, names);
    }
}

/// Drops cursor children unless they or a holder follow server text.
fn retain_switched(control: &mut ResolvedControl, switched: bool, sources: &[String]) {
    let switched = switched || follows_server_text(control, sources);
    control.children.retain(|child| {
        switched
            || child.properties.get("renderer").and_then(Value::as_str) != Some(CURSOR_RENDERER)
            || follows_server_text(child, sources)
    });
    for child in &mut control.children {
        retain_switched(child, switched, sources);
    }
}

fn bindings(control: &ResolvedControl) -> impl Iterator<Item = &Value> {
    control
        .properties
        .get("bindings")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

fn text<'a>(binding: &'a Value, key: &str) -> Option<&'a str> {
    binding.get(key).and_then(Value::as_str)
}

fn binds_server_text(control: &ResolvedControl) -> bool {
    bindings(control)
        .filter_map(|binding| text(binding, "binding_name"))
        .any(|name| SERVER_TEXT.contains(&name))
}

/// Whether `control` computes its visibility from server text it or a named control binds.
fn follows_server_text(control: &ResolvedControl, sources: &[String]) -> bool {
    let own = binds_server_text(control);
    bindings(control)
        .filter(|binding| text(binding, "target_property_name") == Some("#visible"))
        .any(|binding| {
            text(binding, "source_control_name").map_or(own, |name| {
                sources.iter().any(|source| source.as_str() == name)
            })
        })
}

/// Whether the HUD's laid-out `hud` nodes hold a pack cursor covering the overlay's crosshair.
/// `shift` moves the HUD's layout onto the overlay's, in GUI pixels.
pub fn cancels_crosshair(hud: &[DrawNode], overlay: &[DrawNode], shift: [f64; 2]) -> bool {
    let cursors = |nodes: &'_ [DrawNode]| -> Vec<[f64; 4]> {
        nodes
            .iter()
            .filter(|node| {
                matches!(&node.draw, Draw::Custom { renderer, .. } if renderer == CURSOR_RENDERER)
            })
            .map(|node| [node.dest.x, node.dest.y, node.dest.w, node.dest.h])
            .collect()
    };
    let overlay = cursors(overlay);
    cursors(hud)
        .into_iter()
        .filter(|[x, y, width, height]| {
            let moved = [x + shift[0], y + shift[1], *width, *height];
            overlay.iter().any(|cursor| {
                cursor
                    .iter()
                    .zip(moved)
                    .all(|(cursor, moved)| (cursor - moved).abs() < 0.5)
            })
        })
        .count()
        % 2
        == 1
}
