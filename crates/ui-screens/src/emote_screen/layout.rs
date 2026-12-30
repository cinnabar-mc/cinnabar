//! Cinnabar's layers over the vanilla emote wheel, below server packs.

use json_ui::{Catalog, SelectionWheelMeta};
use serde_json::{Value, json};

use super::{PICKER_COLUMNS, PICKER_ROWS, SLOT_CELLS};

/// The slots vanilla's own wheel authors: top, right, bottom and left.
const VANILLA_SLOTS: usize = 4;
/// The wheel art's side, the side of one of its square tiles, and the distance between tiles.
const WHEEL_PIXELS: f64 = 143.0;
const TILE_PIXELS: f64 = 49.0;
const TILE_PITCH_PIXELS: f64 = 47.0;

const LAYOUT: &str = include_str!("layout.json");

/// Adds the picker's controls and the wheel's corner slots and slot numbers.
pub fn install(catalog: &mut Catalog) {
    catalog.overlay_text("ui/cinnabar_emotes.json", LAYOUT);
    catalog.overlay_text("ui/cinnabar_emote_wheel.json", &wheel_overlay().to_string());
}

/// The size of one choice in the picker's grid.
pub(super) fn choice_size() -> Value {
    let part = |count: usize| format!("{}%", 100.0 / count as f64);
    json!([part(PICKER_COLUMNS), part(PICKER_ROWS)])
}

/// Extends vanilla's four-slot wheel, leaving the slots it authors as they are.
fn wheel_overlay() -> Value {
    let corners: Vec<_> = (VANILLA_SLOTS..SLOT_CELLS.len()).collect();
    let mut controls: Vec<_> = corners
        .iter()
        .map(|&slot| {
            json!({ (format!("emote_slot_{slot}_content@cinnabar_emotes.corner_slot")): {
                "$emote_slot_index": slot,
                "$emote_slot_name": slot_state(slot),
                "$corner_size": tile_size(),
                "$corner_offset": tile_offset(slot),
            }})
        })
        .collect();
    controls.extend((0..SLOT_CELLS.len()).map(|slot| {
        json!({ (format!("emote_slot_{slot}_key@cinnabar_emotes.slot_key")): {
            "size": tile_size(),
            "offset": tile_offset(slot),
            "$slot_key": (slot + 1).to_string(),
        }})
    }));
    let states: Vec<_> = corners
        .iter()
        .map(|&slot| json!({ "control_name": slot_state(slot) }))
        .collect();
    json!({
        "namespace": "persona_common",
        "emote_selection_wheel": {
            "$slice_count": SLOT_CELLS.len(),
            "modifications": [
                { "array_name": "controls", "operation": "insert_back", "value": controls },
                { "array_name": "state_controls", "operation": "insert_back", "value": states },
            ],
        },
    })
}

/// Whether `wheel` is the one [`install`] extends, and not a server pack's own.
pub(super) fn is_tiled(wheel: &SelectionWheelMeta) -> bool {
    wheel.slice_count == SLOT_CELLS.len()
        && wheel.state_controls.len() == 1 + SLOT_CELLS.len()
        && (VANILLA_SLOTS..SLOT_CELLS.len())
            .all(|slot| wheel.state_controls[1 + slot] == slot_state(slot))
}

/// The control the wheel shows while it highlights the corner `slot`.
fn slot_state(slot: usize) -> String {
    format!("cinnabar_corner_slot_{slot}")
}

fn tile_size() -> Value {
    let side = percent(TILE_PIXELS);
    json!([side, side])
}

/// Where `slot`'s tile sits, from the wheel's centre.
fn tile_offset(slot: usize) -> Value {
    json!(SLOT_CELLS[slot].map(|cell| percent((cell as f64 - 1.0) * TILE_PITCH_PIXELS)))
}

/// Pixels of the wheel art as a share of the wheel.
fn percent(pixels: f64) -> String {
    format!("{:.4}%", pixels / WHEEL_PIXELS * 100.0)
}
