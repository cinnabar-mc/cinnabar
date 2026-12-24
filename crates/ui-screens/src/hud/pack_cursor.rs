//! Cursors that server packs draw inside the HUD, beside the crosshair overlay.
//!
//! The overlay already draws the crosshair. Both invert what is under them, so a pack cursor
//! over the overlay's restores the world and hides it. Packs that show their cursor from the
//! server's title text use that to switch the crosshair off, as add-on weapons do. An older
//! pack's own always-on cursor is only a second copy of the crosshair, so it is left out.
use json_ui::ResolvedControl;
use serde_json::Value;
use ui::{UiNode, UiVisual};

use crate::hud_renderers::{CURSOR_RENDERER, PaintedCursor};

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
    if root.name == HUD_ROOT && holds_cursor(root) {
        let mut follows = json_ui::derives_from(root, "#visible", &SERVER_TEXT).into_iter();
        let switched = follows.next().unwrap_or(false);
        retain_switched(root, switched, &mut follows);
    }
}

fn is_cursor(control: &ResolvedControl) -> bool {
    control.properties.get("renderer").and_then(Value::as_str) == Some(CURSOR_RENDERER)
}

fn holds_cursor(control: &ResolvedControl) -> bool {
    is_cursor(control) || control.children.iter().any(holds_cursor)
}

/// Drops cursors below `control` unless they or a holder are `switched` by server text;
/// `follows` tells which controls are, in tree order.
fn retain_switched(
    control: &mut ResolvedControl,
    switched: bool,
    follows: &mut impl Iterator<Item = bool>,
) {
    control.children.retain_mut(|child| {
        let switched = follows.next().unwrap_or(false) || switched;
        retain_switched(child, switched, follows);
        switched || !is_cursor(child)
    });
}

/// Blanks each `overlay` cursor in `nodes` that an odd number of `hud` cursors share a center
/// with, whatever their controls' sizes: the art keeps its own size around that center.
/// `shift` moves the HUD's layout onto the overlay's and `reach` is how far apart two centers
/// still count as one, in logical pixels.
pub(super) fn blank_cancelled(
    hud: &[PaintedCursor],
    overlay: &[PaintedCursor],
    shift: [f32; 2],
    reach: f32,
    nodes: &mut [UiNode],
) {
    for cursor in overlay {
        let covers = hud
            .iter()
            .filter(|cover| {
                (0..2).all(|axis| {
                    (cover.center[axis] + shift[axis] - cursor.center[axis]).abs() < reach
                })
            })
            .count();
        if covers % 2 == 1 {
            for node in nodes
                .iter_mut()
                .filter(|node| cursor.nodes.contains(&node.id().get()))
            {
                *node = node.clone().with_visual(UiVisual::None);
            }
        }
    }
}
