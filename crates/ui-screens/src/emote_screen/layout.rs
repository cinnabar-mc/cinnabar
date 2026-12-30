//! Cinnabar's layers over the vanilla emote wheel, below server packs.

use json_ui::{Catalog, ResolvedControl, SelectionWheelMeta};
use serde_json::{Value, json};

use super::{
    EMOTE_EQUIP_POPUP, EMOTE_PICKER_SCREEN, EMOTE_SCREEN, PICKER_COLUMNS, PICKER_ROWS, SLOT_CELLS,
    context, find_wheel,
};
use crate::menu_screens::retail_context;

/// The vanilla wheel [`install`] extends.
const NAMESPACE: &str = "persona_common";
const WHEEL: &str = "emote_selection_wheel";
/// The namespace of the controls it adds.
const ADDED_PREFIX: &str = "cinnabar_emotes.";
/// What the states of its corner slots are called, before the slot.
const STATE_PREFIX: &str = "cinnabar_corner_slot_";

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
    let size = json!([percent(TILE_PIXELS), percent(TILE_PIXELS)]);
    let mut controls: Vec<_> = corners
        .iter()
        .map(|&slot| {
            json!({ (format!("emote_slot_{slot}_content@cinnabar_emotes.corner_slot")): {
                "$emote_slot_index": slot,
                "$emote_slot_name": slot_state(slot),
                "$corner_size": size,
                "$corner_offset": tile_offset(slot),
            }})
        })
        .collect();
    controls.extend((0..SLOT_CELLS.len()).map(|slot| {
        json!({ (format!("emote_slot_{slot}_key@cinnabar_emotes.slot_key")): {
            "size": size,
            "offset": tile_offset(slot),
            "$slot_key": (slot + 1).to_string(),
        }})
    }));
    let states: Vec<_> = corners
        .iter()
        .map(|&slot| json!({ "control_name": slot_state(slot) }))
        .collect();
    json!({
        "namespace": NAMESPACE,
        (WHEEL): {
            "$slice_count": SLOT_CELLS.len(),
            "modifications": [
                { "array_name": "controls", "operation": "insert_back", "value": controls },
                { "array_name": "state_controls", "operation": "insert_back", "value": states },
            ],
        },
    })
}

/// Whether a server layer replaces the wheel's slots or slices, having been authored over vanilla's
/// four. A layer that restyles the wheel or adds to it does not.
pub fn replaced(catalog: &Catalog, files: &[(String, Vec<u8>)]) -> bool {
    let files = || {
        files
            .iter()
            .map(|(path, bytes)| (path.as_str(), bytes.as_slice()))
    };
    let namespaces = catalog.overlay_namespaces(files());
    if !namespaces.iter().any(|name| name.starts_with("persona_")) {
        return false;
    }
    let mut layered = catalog.clone();
    layered.apply_pack(files());
    let context = context(&retail_context());
    [EMOTE_SCREEN, EMOTE_EQUIP_POPUP, EMOTE_PICKER_SCREEN]
        .iter()
        .any(|reference| {
            let screen = json_ui::resolve(&layered, reference, &context).control;
            let wheel = screen.as_ref().and_then(find_wheel);
            wheel.is_some_and(|wheel| !is_tiled(wheel))
        })
}

/// Takes the parts [`install`] adds back out of the wheel, so that a server layer inherits
/// vanilla's slices. What lower layers changed stays.
pub fn uninstall(catalog: &mut Catalog, _: &Catalog) {
    let Some(wheel) = catalog.lookup_mut(NAMESPACE, WHEEL) else {
        return;
    };
    wheel.children.retain(|child| {
        let base = child.base.as_deref();
        !base.is_some_and(|base| base.starts_with(ADDED_PREFIX))
    });
    if let Some(Value::Array(states)) = wheel.props.get_mut("state_controls") {
        states.retain(|state| {
            let name = state["control_name"].as_str();
            !name.is_some_and(|name| name.starts_with(STATE_PREFIX))
        });
    }
    let slices = Value::from(VANILLA_SLOTS);
    wheel.props.insert("$slice_count".to_owned(), slices);
}

/// Whether the resolved `wheel` is the one [`install`] extends, with every corner slot and its
/// state, and not a server pack's own.
pub(super) fn is_tiled(wheel: &ResolvedControl) -> bool {
    let states = wheel.properties.get("state_controls");
    SelectionWheelMeta::read(wheel).slice_count == SLOT_CELLS.len()
        && (VANILLA_SLOTS..SLOT_CELLS.len()).all(|slot| {
            let name = slot_state(slot);
            let state = states.and_then(|states| states[1 + slot]["control_name"].as_str());
            state == Some(&name) && wheel.find(&|one| one.name == name).is_some()
        })
}

/// The control the wheel shows while it highlights the corner `slot`.
fn slot_state(slot: usize) -> String {
    format!("{STATE_PREFIX}{slot}")
}

/// Where `slot`'s tile sits, from the wheel's centre.
fn tile_offset(slot: usize) -> Value {
    json!(SLOT_CELLS[slot].map(|cell| percent((cell as f64 - 1.0) * TILE_PITCH_PIXELS)))
}

/// Pixels of the wheel art as a share of the wheel.
fn percent(pixels: f64) -> String {
    format!("{:.4}%", pixels / WHEEL_PIXELS * 100.0)
}
