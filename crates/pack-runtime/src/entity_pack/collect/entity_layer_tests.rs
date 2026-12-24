//! How a pack's client entity definitions load over vanilla's.

use serde_json::json;

/// Bedrock compares the minimum engine of a pack's definition with the loaded one.
#[test]
fn a_definition_loads_over_vanilla_by_its_minimum_engine_version() {
    let vanilla = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(vanilla.path().join("entity")).unwrap();
    let definition = |minimum: serde_json::Value, extra: &str| {
        json!({"format_version": "1.10.0", "minecraft:client_entity": {"description": {
            "identifier": "minecraft:cow",
            "min_engine_version": minimum,
            "geometry": {extra: "geometry.fixture"},
            "textures": {"default": format!("textures/{extra}")}
        }}})
        .to_string()
    };
    std::fs::write(
        vanilla.path().join("entity/cow.entity.json"),
        definition(json!("1.8.0"), "vanilla"),
    )
    .unwrap();
    for (minimum, texture, geometries) in [
        (json!(null), None, vec![]),
        (json!("1.2.0"), None, vec![]),
        (
            json!("1.8.0"),
            Some("textures/pack"),
            vec!["pack", "vanilla"],
        ),
        (json!("1.12.0"), Some("textures/pack"), vec!["pack"]),
        (json!("99.0.0"), None, vec![]),
    ] {
        let source = definition(minimum.clone(), "pack");
        let view = resource_pack::LayeredPackView::new(crate::test_support::stack(&[(
            "entity/cow.entity.json",
            source.as_bytes(),
        )]));
        let files = super::super::collect_files(&view, None, Some(vanilla.path()));
        let description = files
            .iter()
            .find(|(path, _)| path.as_ref() == "entity/cow.entity.json")
            .map(|(_, bytes)| {
                serde_json::from_slice::<serde_json::Value>(bytes).unwrap()
                    ["minecraft:client_entity"]["description"]
                    .take()
            });
        assert_eq!(
            description
                .as_ref()
                .and_then(|value| value["textures"]["default"].as_str()),
            texture,
            "{minimum}"
        );
        assert_eq!(
            description
                .as_ref()
                .and_then(|value| value["geometry"].as_object())
                .map(|value| value.keys().map(String::as_str).collect::<Vec<_>>())
                .unwrap_or_default(),
            geometries,
            "{minimum}"
        );
    }
}
