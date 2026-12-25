//! Pack-layer ranking for a `texture` authored beside its `uv` or `uv_size`, so a control's
//! UVs keep the image they were drawn for when another layer replaces the plain `texture`.

use serde_json::{Map, Value};

pub(crate) const PROPERTY: &str = "texture";

/// Whether `object` maps its texture through `uv` or `uv_size`.
pub(crate) fn is_uv_mapped(object: &Map<String, Value>) -> bool {
    object.contains_key("uv") || object.contains_key("uv_size")
}

/// The layer of a `texture:<layer>` property.
fn layer_of(key: &str) -> Option<usize> {
    key.strip_prefix(PROPERTY)?.strip_prefix(':')?.parse().ok()
}

/// Whether `key` holds one layer's UV-mapped texture.
pub(crate) fn is_layer_key(key: &str) -> bool {
    layer_of(key).is_some()
}

/// The property that stores `layer`'s UV-mapped texture in `object`. A path's first file
/// (layer 0) has no lower layer to outrank, so its plain texture drops the ranked ones.
pub(crate) fn layer_key(object: &mut Map<String, Value>, layer: usize) -> String {
    if layer == 0 {
        object.retain(|key, _| !is_layer_key(key));
        return PROPERTY.to_owned();
    }
    format!("{PROPERTY}:{layer}")
}

/// The highest layer's UV-mapped texture, which a UV-mapped control draws over its plain one.
pub(crate) fn selected(props: &Map<String, Value>) -> Option<&Value> {
    if !is_uv_mapped(props) {
        return None;
    }
    props
        .iter()
        .filter_map(|(key, value)| Some((layer_of(key)?, value)))
        .max_by_key(|(layer, _)| *layer)
        .map(|(_, value)| value)
}
