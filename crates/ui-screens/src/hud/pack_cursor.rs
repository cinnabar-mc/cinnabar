//! Cursors that server packs draw inside the HUD, beside the crosshair overlay.
//!
//! The overlay already draws the crosshair. Both invert what is under them, so a pack cursor
//! over the overlay's restores the world and hides it. Packs that show their cursor from the
//! server's title text use that to switch the crosshair off, as add-on weapons do. An older
//! pack's own always-on cursor is only a second copy of the crosshair, so it draws nothing.
use std::sync::Arc;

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
/// Float noise, in GUI pixels, that must not move a whole size.
const NOISE: f32 = 1.0 / 64.0;

/// Stops the HUD's cursors that no server text shows or hides from drawing, keeping their layout
/// and children. A tree without cursors stays shared.
pub(super) fn drop_fixed(root: &mut Arc<ResolvedControl>) {
    if root.name == HUD_ROOT && holds_cursor(root) {
        let mut follows = json_ui::derives_from(root, "#visible", &SERVER_TEXT).into_iter();
        blank_fixed(Arc::make_mut(root), false, &mut follows);
    }
}

fn is_cursor(control: &ResolvedControl) -> bool {
    control.properties.get("renderer").and_then(Value::as_str) == Some(CURSOR_RENDERER)
}

fn holds_cursor(control: &ResolvedControl) -> bool {
    is_cursor(control) || control.children.iter().any(holds_cursor)
}

/// Takes the renderer from each cursor in `control`'s subtree unless it or a holder is `switched`
/// by server text; `follows` tells which controls are, in tree order.
fn blank_fixed(
    control: &mut ResolvedControl,
    switched: bool,
    follows: &mut impl Iterator<Item = bool>,
) {
    let switched = follows.next().unwrap_or(false) || switched;
    if !switched && is_cursor(control) {
        control.properties.remove("renderer");
    }
    for child in &mut control.children {
        blank_fixed(child, switched, follows);
    }
}

/// Blanks each `overlay` cursor in `nodes` whose art an odd number of `hud` cursors repeat, on a
/// window of `screen` logical pixels at `px` per GUI pixel. Returns whether that hid them all.
pub(super) fn blank_cancelled(
    hud: &[PaintedCursor],
    overlay: &[PaintedCursor],
    screen: [f32; 2],
    px: f32,
    nodes: &mut [UiNode],
) -> bool {
    // Bedrock's GUI covers the window in whole pixels.
    let screen = screen.map(|extent| (extent / px - NOISE).ceil());
    let mut shown = overlay.len();
    for cursor in overlay {
        let origin = art_origin(screen, cursor.size);
        let covers = hud
            .iter()
            .filter(|cover| art_origin(screen, cover.size) == origin)
            .count();
        if covers % 2 == 1 {
            shown -= 1;
            for node in nodes
                .iter_mut()
                .filter(|node| cursor.nodes.contains(&node.id().get()))
            {
                *node = node.clone().with_visual(UiVisual::None);
            }
        }
    }
    shown == 0 && !overlay.is_empty()
}

/// Where Bedrock starts a cursor's art, in GUI pixels. The art's size is fixed, and only the
/// control's size moves it: the control's position is never read.
fn art_origin(screen: [f32; 2], size: [f32; 2]) -> [i32; 2] {
    std::array::from_fn(|axis| {
        let size = (size[axis] / NOISE).round() * NOISE;
        (screen[axis] * 0.5 - size * 0.5) as i32
    })
}
