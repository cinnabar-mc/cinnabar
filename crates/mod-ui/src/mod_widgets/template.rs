use json_ui::{DataSource, Scalar};
use serde_json::{Value, json};
use ui::mod_hud::{Card, Hud};

/// Height of a card the host did not measure, in unscaled GUI pixels.
const BAND_HEIGHT: f64 = 4.;

#[cfg(test)]
mod tests;

pub(super) fn named(name: &str, node: Value) -> Value {
    json!({name: node})
}
pub(super) fn rounded(size: [f64; 2], offset: [f64; 2], radius: f64, color: [f32; 4]) -> Value {
    json!({"type":"custom","renderer":"cinnabar_rounded_rectangle","size":size,"offset":offset,
        "anchor_from":"top_left","anchor_to":"top_left","radius":radius,"color":color})
}

/// The card's preview background at its live position, drawn under the layout editor's chrome.
pub(in super::super) fn card(card: &Card, card_index: usize) -> Value {
    let size = dimensions(card);
    let mut surface = rounded(
        size,
        [0.; 2],
        f64::from(card.background_radius) * f64::from(card.scale),
        [0.045, 0.05, 0.065, card.background_opacity],
    );
    surface["bindings"] = json!([{ "binding_name":format!("#card_{card_index}_background"),"binding_name_override":"#color" }]);
    json!({"type":"panel","size":size,"offset":[0,0],
        "anchor_from":"top_left","anchor_to":"top_left","controls":[named("surface", surface)],
        "bindings":[{"binding_name":format!("#card_{card_index}_offset"),"binding_name_override":"#offset"}]})
}

/// Binds every card's placement and background without rebuilding the catalog.
pub(in super::super) fn data(hud: &Hud, viewport: [f64; 2]) -> DataSource {
    let mut data = DataSource::new();
    for (n, card) in hud.cards.iter().enumerate() {
        data.set_global(
            format!("#card_{n}_offset"),
            Scalar::Json(json!(origin(card, viewport))),
        );
        data.set_global(
            format!("#card_{n}_background"),
            Scalar::Json(json!([0.045, 0.05, 0.065, card.background_opacity])),
        );
    }
    data
}

/// Card geometry shared by preview painting, hit testing and snapping: the host-measured
/// preview size, or a thin band as wide as the card.
pub(in super::super) fn dimensions(card: &Card) -> [f64; 2] {
    if let Some(size) = card.editor_size {
        return size.map(|side| f64::from(side) * f64::from(card.scale));
    }
    [f64::from(card.width), BAND_HEIGHT].map(|side| side * f64::from(card.scale))
}
/// Resolves saved normalized travel or the authored anchored offset.
pub(in super::super) fn origin(card: &Card, viewport: [f64; 2]) -> [f64; 2] {
    let size = dimensions(card);
    let available = std::array::from_fn::<_, 2, _>(|axis| (viewport[axis] - size[axis]).max(0.));
    if let Some(position) = card.position {
        return std::array::from_fn(|axis| f64::from(position[axis]) * available[axis]);
    }
    if card.editor_size.is_some() {
        card.anchor.origin_unclamped(card.offset, size, viewport)
    } else {
        card.anchor.origin(card.offset, size, viewport)
    }
}
