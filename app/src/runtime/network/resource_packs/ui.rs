//! Pack UI definitions follow the index's paths, including custom extensions.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use assets::SPLASH_RESOURCE_PATH;
use resource_pack::LayeredPackView;

use super::ServerUiPack;
use ui_screens::menu_renderers::splashes::{MAX_SPLASH_SOURCE_BYTES, SplashSource};

/// Bound on definition bytes handed to the form engine across the whole stack.
///
/// The game's definition loader applies no stack-wide byte budget, and generated
/// server HUD packs already ship more than 16 MiB of definitions. Every document
/// is parsed and kept eagerly, so the stack still needs a bound; it matches the
/// largest single file admission accepts.
pub(super) const MAX_SERVER_UI_BYTES: usize = 64 * 1024 * 1024;
use json_ui::UI_DEFS_PATH as INDEX;

/// Collects indexed definitions and records dependencies for lazily loaded artwork.
pub(super) fn collect_server_ui(view: &LayeredPackView) -> Option<Arc<ServerUiPack>> {
    let mut total = 0usize;
    let mut declared = BTreeSet::new();
    let mut index_bytes = 0usize;
    for index in view.read_layers_capped(INDEX, MAX_SERVER_UI_BYTES as u64) {
        index_bytes += index.len();
        if index_bytes > MAX_SERVER_UI_BYTES {
            break;
        }
        if let Ok(paths) = json_ui::Catalog::declared_paths(&index) {
            declared.extend(paths);
        }
    }
    let mut pack = ServerUiPack {
        item_glint: pack_runtime::pack_textures::decode_pack_texture(
            view,
            assets::entity::ITEM_GLINT_TEXTURE_IDENTIFIER,
        )
        .and_then(|image| {
            render_model::UiTexturePage::owned([image.width, image.height], image.rgba8.into()).ok()
        })
        .map(Arc::new),
        blank_effect_icons: blank_effect_icons(view),
        splashes: view
            .read_layers_capped(SPLASH_RESOURCE_PATH, MAX_SPLASH_SOURCE_BYTES)
            .filter_map(|bytes| {
                total += bytes.len();
                (total <= MAX_SERVER_UI_BYTES)
                    .then(|| pack_runtime::pack_textures::parse_pack_json(&bytes))
                    .flatten()
                    .and_then(|root| SplashSource::from_json(&root))
            })
            .collect::<Vec<_>>()
            .into(),
        ..Default::default()
    };
    for layer in view.layers() {
        let mut paths = BTreeMap::new();
        for path in ["ui/", "UI/"]
            .into_iter()
            .flat_map(|prefix| layer.files_under(prefix).into_vec())
            .filter(|path| {
                path.rsplit_once('.')
                    .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("json"))
            })
            .map(str::to_owned)
            .chain(declared.iter().cloned())
        {
            paths.entry(path.to_ascii_lowercase()).or_insert(path);
        }
        let mut files = Vec::new();
        for (_, path) in paths {
            let remaining = MAX_SERVER_UI_BYTES.saturating_sub(total) as u64;
            let Some(bytes) = layer.read_file_with_limit(&path, remaining).ok().flatten() else {
                continue;
            };
            total += bytes.len();
            files.push((path, bytes.into_vec()));
        }
        pack.ui_layers.push(files);
    }
    // Art may live anywhere in the admitted archive. Its image and sidecar
    // bytes are consumed later by the renderer, so record them for reloads.
    view.track_contents("textures/");
    let mut has_images = false;
    for path in view.list_with_suffixes("", ServerUiPack::image_extensions()) {
        if ServerUiPack::is_image_path(path) {
            has_images = true;
            view.track_contents(path);
            if let Some((stem, _)) = path.rsplit_once('.') {
                view.track_contents(&format!("{stem}.json"));
            }
        }
    }
    if pack.is_empty() && !has_images && view.list("textures/").is_empty() {
        return None;
    }
    pack.view = Some(view.clone());
    Some(Arc::new(pack))
}

/// The effects whose HUD icon the pack stack replaces with a fully transparent image, by ID.
fn blank_effect_icons(view: &LayeredPackView) -> BTreeSet<i32> {
    let decode = |path| pack_runtime::pack_textures::decode_pack_texture(view, path);
    assets::EFFECT_DESCRIPTORS
        .iter()
        .filter(|effect| {
            // The HUD prefers a `.png` from any layer over every other image format.
            effect
                .icon_path
                .and_then(|path| {
                    decode(path).or_else(|| decode(path.strip_suffix(".png").unwrap_or(path)))
                })
                .is_some_and(|image| image.rgba8.chunks_exact(4).all(|pixel| pixel[3] == 0))
        })
        .map(|effect| effect.id)
        .collect()
}
