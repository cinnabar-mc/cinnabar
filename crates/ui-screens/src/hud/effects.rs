//! Gives server HUD layers vanilla's effects control, as on Bedrock, in place of the Java rows
//! that would cover a server's own top bar.

use json_ui::Catalog;

/// Whether the layer authors any control of the HUD namespace.
pub(super) fn authored(catalog: &Catalog, files: &[(String, Vec<u8>)]) -> bool {
    catalog
        .overlay_controls(
            files
                .iter()
                .map(|(path, bytes)| (path.as_str(), bytes.as_slice())),
        )
        .iter()
        .any(|control| control.namespace == "hud")
}

/// Replaces the built-in pack's effects control with the carrier's.
pub(super) fn restore(catalog: &mut Catalog, base: &Catalog) {
    let vanilla = base.lookup("hud", "root_panel").and_then(|panel| {
        let mut children = panel.children.iter();
        children.find(|child| child.name == "mob_effects_renderer")
    });
    let mut replaced = false;
    if let (Some(vanilla), Some(panel)) = (vanilla, catalog.lookup_mut("hud", "root_panel")) {
        for child in &mut panel.children {
            if child.name == vanilla.name {
                *child = vanilla.clone();
                replaced = true;
            }
        }
    }
    if replaced {
        catalog.reset_accumulated_modifications("hud", "root_panel/mob_effects_renderer");
    }
}
