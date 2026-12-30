//! Pack UI definitions follow the index's paths, including custom extensions.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use resource_pack::LayeredPackView;

use super::ServerUiPack;

/// Bound on definition bytes handed to the form engine across the whole stack.
///
/// The game's definition loader applies no stack-wide byte budget, and generated
/// server HUD packs already ship more than 16 MiB of definitions. Every document
/// is parsed and kept eagerly, so the stack still needs a bound; it matches the
/// largest single file admission accepts.
pub(super) const MAX_SERVER_UI_BYTES: usize = 64 * 1024 * 1024;
use json_ui::UI_DEFS_PATH as INDEX;

/// Collects indexed definitions and records dependencies for lazily loaded artwork.
pub fn collect_server_ui(view: &LayeredPackView) -> Option<Arc<ServerUiPack>> {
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
    let artwork = LayeredPackView::new(view.shared_stack());
    let mut pack = ServerUiPack {
        item_glint: pack_runtime::pack_textures::decode_pack_texture(
            view,
            assets::entity::ITEM_GLINT_TEXTURE_IDENTIFIER,
        )
        .and_then(|image| {
            render_model::UiTexturePage::owned([image.width, image.height], image.rgba8.into()).ok()
        })
        .map(Arc::new),
        blank_effect_icons: blank_effect_icons(&artwork),
        ..Default::default()
    };
    // The reload index folds JSON listings. Definition lookup keeps the two accepted roots.
    view.track_directory_with_suffixes("ui/", &[".json"]);
    view.track_directory_with_suffixes("textures/", &[".json"]);
    view.track_directory_with_suffixes("", ServerUiPack::image_extensions());
    let mut has_images = false;
    for (layer, archive) in view.layers().zip(view.stack().packs()) {
        // The atlas can pick an image anywhere, and a sidecar can override a built-in image.
        for path in archive.file_paths() {
            if ServerUiPack::is_image_path(path) {
                has_images = true;
                view.track_file(path, resource_pack::MAX_FILE_BYTES);
                if let Some((stem, _)) = path.rsplit_once('.') {
                    view.track_file(
                        &format!("{stem}.json"),
                        resource_pack::MAX_INLINE_TEXTURE_BYTES,
                    );
                }
            } else if path
                .get(.."textures/".len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("textures/"))
                && is_json(path)
            {
                view.track_file(path, resource_pack::MAX_INLINE_TEXTURE_BYTES);
            }
        }
        let mut paths = BTreeMap::new();
        for path in ["ui/", "UI/"]
            .into_iter()
            .flat_map(|prefix| archive.files_under(prefix).into_vec())
            .filter(|path| is_json(path))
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
    if pack.is_empty() && !has_images && view.list("textures/").is_empty() {
        return None;
    }
    pack.view = Some(artwork);
    Some(Arc::new(pack))
}

/// Definitions and frame metadata accept mixed-case JSON extensions.
fn is_json(path: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("json"))
}

/// The effects whose HUD icon the pack stack replaces with a fully transparent image, by ID.
fn blank_effect_icons(view: &LayeredPackView) -> BTreeSet<i32> {
    assets::EFFECT_DESCRIPTORS
        .iter()
        .filter(|effect| {
            effect.icon_path.is_some_and(|path| {
                let key = path.strip_suffix(".png").unwrap_or(path);
                ServerUiPack::image_draws_nothing(view, key)
            })
        })
        .map(|effect| effect.id)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resource_packs::tests::files_pack;
    use pack_runtime::reload_diff::{Changes, Dependencies, Subscriber, compile};
    use resource_pack::{PackAdmission, PackDependency};

    #[test]
    fn lazy_art_tracks_exact_files_and_independent_sidecars() {
        let image = "assets/gui/a.png";
        let sidecar = "textures/ui/builtin.json";
        let before = files_pack(&[(image, b"pixels"), (sidecar, b"old")]);
        let mut dependencies = Dependencies::new();
        compile(
            Subscriber::Ui,
            &before.shared_stack(),
            &mut dependencies,
            collect_server_ui,
        );
        let inputs = &dependencies[&Subscriber::Ui];
        assert!(inputs.contains(&PackDependency::File {
            path: image.into(),
            limit: resource_pack::MAX_FILE_BYTES
        }));
        assert!(
            !inputs
                .iter()
                .any(|input| matches!(input, PackDependency::Contents(_)))
        );
        let admission = PackAdmission::Validated(before.shared_stack());
        let changed = |files: &[(&str, &[u8])]| {
            Changes::between(files_pack(files).stack(), Some((&admission, &dependencies))).ui
        };
        for (path, expected) in [
            ("assets/gui/a.png.bak", false),
            ("assets/gui/a.json.old", false),
            ("textures/other.bin", false),
            ("ui/editor.tmp", false),
            ("ui/added.JsOn", true),
            ("Textures/UI/frames.JSON", true),
            ("textures/new.png", true),
            ("textures/ui/new.json", true),
            ("assets/gui/a.json", true),
        ] {
            assert_eq!(
                changed(&[(image, b"pixels"), (sidecar, b"old"), (path, b"new")]),
                expected,
                "{path}"
            );
        }
        assert!(changed(&[(image, b"pixels"), (sidecar, b"new")]));
        assert!(changed(&[(image, b"edited"), (sidecar, b"old")]));
    }
}
