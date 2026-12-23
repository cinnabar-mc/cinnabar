//! Optional distant terrain and the radius drawn in full detail in the in-game Video screen.

use json_ui::Catalog;
use launcher::menu::settings_options::SettingId;
use serde_json::json;

/// Adds both registry-backed controls after render distance using the installed pack templates.
pub fn install(catalog: &mut Catalog) {
    let far = SettingId::FarTerrain.definition();
    super::settings_controls::install_video_dropdown(
        catalog,
        far.id,
        "video_section",
        "render_distance_slider",
    );
    let full = SettingId::FullDetailDistance.definition();
    let name = full.name;
    catalog.overlay_text(
        "ui/cinnabar_full_detail_distance.json",
        &json!({
            "namespace": "general_section",
            "video_section": {"modifications": [{
                "array_name": "controls", "operation": "insert_after", "control_name": far.name,
                "value": [{format!("{name}@settings_common.option_slider"): {
                    "$option_label": format!("#{name}_slider_label"),
                    "$slider_name": name,
                    "$slider_value_binding_name": format!("#{name}"),
                    "$slider_tts_text_value": format!("#{name}_text_value"),
                    "$option_enabled_binding_name": format!("#{name}_enabled"),
                    "$slider_steps_binding_name": format!("#{name}_steps"),
                    "$label_bindings": [{"binding_name": "$option_label"}]
                }}]
            }]}
        })
        .to_string(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both controls directly follow render distance in the installed in-game Video screen.
    #[test]
    fn far_terrain_controls_follow_render_distance() {
        let Some(carrier) = ui_engine::test_support::carrier() else {
            eprintln!(
                "skipping far_terrain_controls_follow_render_distance: missing installed UI carrier; make assets"
            );
            return;
        };
        let files = carrier.ui_files();
        let mut catalog =
            Catalog::from_files(files.iter().map(|file| (&*file.path, &*file.bytes))).unwrap();
        crate::occlusion_setting::install(&mut catalog);
        install(&mut catalog);
        let section = json_ui::resolve(
            &catalog,
            "general_section.video_section",
            &json_ui::Context::retail(false),
        )
        .control
        .expect("video options");
        let names: Vec<_> = section
            .children
            .iter()
            .map(|child| child.name.as_str())
            .collect();
        let at = names
            .iter()
            .position(|name| *name == "render_distance_slider")
            .expect("render distance");
        assert_eq!(
            names[at + 1..at + 3],
            [
                SettingId::FarTerrain.name(),
                SettingId::FullDetailDistance.name()
            ]
        );
    }
}
