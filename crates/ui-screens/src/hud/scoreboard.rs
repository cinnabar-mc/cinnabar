//! Gives server scoreboard layers vanilla's sidebar to patch, as on Bedrock, in place of the
//! Java one, whose control tree differs.

use json_ui::{Catalog, RawControl};
use serde_json::Value;

const NAMESPACE: &str = "scoreboard";
const SCORE_LABEL: &str = "scoreboard_sidebar_score";
const SCORE_COLOR: &str = "player_score_color";

/// Whether the layer authors any control of the scoreboard namespace.
pub(super) fn authored(catalog: &Catalog, files: &[(String, Vec<u8>)]) -> bool {
    catalog
        .overlay_controls(
            files
                .iter()
                .map(|(path, bytes)| (path.as_str(), bytes.as_slice())),
        )
        .iter()
        .any(|control| control.namespace == NAMESPACE)
}

/// Replaces the built-in pack's scoreboard definitions with the carrier's.
pub(super) fn restore(catalog: &mut Catalog, base: &Catalog) {
    for control in base
        .controls()
        .filter(|control| control.owner_ns == NAMESPACE)
    {
        catalog.insert(control.clone());
        catalog.reset_accumulated_modifications(&control.owner_ns, &control.name);
    }
}

/// Lets a pack that changes the global score colour recolour the Java sidebar's red scores.
pub(super) fn follow_score_color(catalog: &mut Catalog, builtin: &Catalog) -> Vec<RawControl> {
    let java = builtin.lookup(NAMESPACE, SCORE_LABEL);
    if catalog.global(SCORE_COLOR) != builtin.global(SCORE_COLOR)
        && catalog.lookup(NAMESPACE, SCORE_LABEL) == java
        && let Some(label) = catalog.lookup_mut(NAMESPACE, SCORE_LABEL)
    {
        label
            .props
            .insert("color".to_owned(), Value::from(format!("${SCORE_COLOR}")));
    }
    Vec::new()
}
