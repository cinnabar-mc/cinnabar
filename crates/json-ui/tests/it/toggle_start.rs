//! The state a toggle starts in when nothing answers its binding.

use json_ui::{Catalog, Context, DataSource, EmptyLibrary, bind, resolve};
use serde_json::{Value, json};

/// Whether a toggle with `properties` starts checked.
fn starts_checked(properties: Value) -> Value {
    let mut toggle = json!({"type": "toggle", "toggle_name": "spin"});
    for (name, value) in properties.as_object().unwrap() {
        toggle[name] = value.clone();
    }
    let mut catalog = Catalog::default();
    catalog.overlay_text(
        "ui/start.json",
        &json!({"namespace": "start", "toggle": toggle}).to_string(),
    );
    let root = resolve(&catalog, "start.toggle", &Context::default())
        .control
        .unwrap();
    bind(&root, &DataSource::new(), &EmptyLibrary).properties["#toggle_state"].clone()
}

/// Vanilla's `common.toggle` always puts a checked placeholder in its bag and states the real
/// start beside it, so a pack's own toggles built on it began checked.
#[test]
fn an_authored_default_state_outranks_the_bag_placeholder() {
    let placeholder = json!({"#toggle_state": true});
    for (properties, checked) in [
        (
            json!({"toggle_default_state": false, "property_bag": placeholder}),
            false,
        ),
        (
            json!({"toggle_default_state": true, "property_bag": placeholder}),
            true,
        ),
        (json!({"toggle_default_state": true}), true),
        (json!({"property_bag": placeholder}), true),
        (json!({}), false),
    ] {
        assert_eq!(
            starts_checked(properties.clone()),
            json!(checked),
            "{properties}"
        );
    }
}
