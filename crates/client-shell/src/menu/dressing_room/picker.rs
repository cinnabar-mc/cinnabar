//! Platform skin and cape chooser, called only by the skin worker.

use crate::player_skin::catalog::MAX_PNG_BYTES;
use launcher_host::desktop::picker::{self, Filter};

/// The largest file a skin import reads: a skin pack, a PNG or a geometry JSON.
const MAX_SKIN_BYTES: u64 = larger(
    larger(resource_pack::MAX_ARCHIVE_BYTES as u64, MAX_PNG_BYTES),
    render_api::MAX_SKIN_GEOMETRY_SOURCE_BYTES as u64,
);

const SKINS: Filter = Filter {
    title: "Import a .mcpack or a skin PNG with optional matching JSON",
    name: "Skins",
    extensions: &["png", "json", "mcpack"],
    unavailable_hint: "",
    max_bytes: Some(MAX_SKIN_BYTES),
};

const CAPES: Filter = Filter {
    title: "Import cape PNG",
    name: "PNG images",
    extensions: &["png"],
    unavailable_hint: "",
    max_bytes: Some(MAX_PNG_BYTES),
};

/// The larger of two limits, usable in constants.
const fn larger(a: u64, b: u64) -> u64 {
    if a > b { a } else { b }
}

/// A loose model can be picked alongside its texture even on document providers.
pub(super) fn skins() -> Result<Vec<picker::PickedFile>, String> {
    picker::pick_group(&SKINS, launcher::skin_import::picked::MAX_PICKED_FILES)
}

/// Capes accept one PNG per import.
pub(super) fn cape() -> Result<Option<picker::PickedFile>, String> {
    picker::pick(&CAPES)
}
