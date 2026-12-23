//! The non-player entity draw distance in the in-game Video screen.

use json_ui::Catalog;
use launcher::menu::settings_options::SettingId;
use serde_json::json;

/// Adds the shared slider after chunk occlusion, whose control must already be installed.
pub fn install(catalog: &mut Catalog) {
    let name = SettingId::EntityDistance.name();
    catalog.overlay_text(
        "ui/cinnabar_entity_distance.json",
        &json!({
            "namespace": "general_section",
            "video_section": {"modifications": [{
                "array_name": "controls", "operation": "insert_after",
                "control_name": SettingId::ChunkOcclusionCulling.name(),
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

    #[test]
    fn entity_distance_follows_chunk_occlusion() {
        let Some(carrier) = ui_engine::test_support::carrier() else {
            eprintln!(
                "skipping entity_distance_follows_chunk_occlusion: missing installed UI carrier; make assets"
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
            .position(|name| *name == SettingId::ChunkOcclusionCulling.name())
            .expect("chunk occlusion");
        assert_eq!(names[at + 1], SettingId::EntityDistance.name());
    }
}
