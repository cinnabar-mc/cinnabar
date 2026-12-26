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
        textures: artwork.legacy_status_icons(
            assets::HudTextureRole::Crosshair.source_path(),
            ServerUiPack::image_extensions(),
        ),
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
                        resource_pack::MAX_PACK_TEXTURE_BYTES,
                    );
                }
            } else if path
                .get(.."textures/".len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("textures/"))
                && is_json(path)
            {
                view.track_file(path, resource_pack::MAX_PACK_TEXTURE_BYTES);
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
    use ui_engine::atlas::ServerAtlas;

    /// Paints distinct cells in an otherwise empty legacy sheet.
    fn icons(scale: u32, cells: &[(u32, u32, u8)]) -> (String, Vec<u8>) {
        let [width, height] = assets::HUD_ICONS_SHEET_SIZE;
        let mut sheet = image::RgbaImage::new(width * scale, height * scale);
        for &(x, y, color) in cells {
            let cell =
                image::RgbaImage::from_pixel(9 * scale, 9 * scale, image::Rgba([color, 0, 0, 255]));
            image::imageops::replace(&mut sheet, &cell, (x * scale).into(), (y * scale).into());
        }
        (
            assets::HudTextureRole::Crosshair.source_path().into(),
            encode(&sheet),
        )
    }

    /// Returns a PNG suitable for an admitted pack.
    fn encode(image: &image::RgbaImage) -> Vec<u8> {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    /// Installs the collected pack artwork in player-to-server order.
    fn status_atlas(layers: &[&[(String, Vec<u8>)]]) -> ServerAtlas {
        let view = resource_pack::test_support::layered_pack_view(layers);
        let pack = collect_server_ui(&view).unwrap();
        ServerAtlas::new(&pack.textures, pack.view.clone(), 2)
            .with_image_work(ui_engine::sources::ImageWork::inline())
    }

    /// Checks the actual pixels and scale the renderer would sample.
    fn assert_icon(atlas: &mut ServerAtlas, key: &str, side: u16, color: u8) {
        atlas.require([key]);
        let sprite = atlas.placement(key).expect(key);
        let [x, y, w, h] = sprite.rect;
        assert_eq!([w, h], [side; 2], "{key}");
        let page = &atlas.images()[usize::from(sprite.page)];
        for row in y..y + h {
            let start = (u32::from(row) * page.dimensions()[0] + u32::from(x)) as usize * 4;
            assert_eq!(
                &page.pixels()[start..start + usize::from(w) * 4],
                [color, 0, 0, 255].repeat(usize::from(w)),
                "{key}"
            );
        }
    }

    #[test]
    fn legacy_status_icons_follow_the_sheet_scale_and_leave_unrelated_art_alone() {
        let cells = [
            (16, 0, "heart_background"),
            (25, 0, "heart_blink"),
            (52, 0, "heart"),
            (61, 0, "heart_half"),
            (106, 0, "poison_heart_flash"),
            (133, 0, "wither_heart_half"),
            (160, 0, "absorption_heart"),
            (178, 0, "freeze_heart"),
            (52, 45, "hardcore/heart"),
            (115, 45, "hardcore/poison_heart_flash_half"),
            (16, 27, "hunger_background"),
            (52, 27, "hunger_full"),
            (61, 27, "hunger_half"),
            (88, 27, "hunger_effect_full"),
            (97, 27, "hunger_effect_half"),
            (133, 27, "hunger_effect_background"),
        ];
        let mut painted: Vec<_> = cells
            .iter()
            .enumerate()
            .map(|(i, &(x, y, _))| (x, y, i as u8 + 1))
            .collect();
        painted.extend([(34, 9, 90), (88, 9, 91)]);
        for scale in [1, 2] {
            let mut atlas = status_atlas(&[&[icons(scale, &painted)]]);
            for (i, (_, _, name)) in cells.iter().enumerate() {
                assert_icon(
                    &mut atlas,
                    &format!("textures/ui/{name}"),
                    9 * scale as u16,
                    i as u8 + 1,
                );
            }
            assert!(atlas.has_image("textures/gui/icons"));
            assert!(!atlas.has_image("textures/ui/armor_full"));
            assert!(!atlas.has_image("textures/ui/horse_heart"));
            assert!(!atlas.has_image("textures/ui/freeze_heart_half"));
        }
    }

    #[test]
    fn status_icons_choose_layer_before_format_and_fall_through_empty_cells() {
        let direct = |name: &str, color| {
            let image = image::RgbaImage::from_pixel(9, 9, image::Rgba([color, 0, 0, 255]));
            (format!("textures/ui/{name}.png"), encode(&image))
        };
        let player = [
            icons(1, &[(52, 0, 1), (61, 0, 2), (52, 27, 3)]),
            direct("heart", 4),
            direct("hunger_half", 5),
        ];
        let server = [
            icons(2, &[(52, 0, 6), (52, 27, 7)]),
            direct("hunger_full", 8),
        ];
        let mut atlas = status_atlas(&[&player, &server]);
        assert_icon(&mut atlas, "textures/ui/heart", 18, 6);
        assert_icon(&mut atlas, "textures/ui/heart_half", 9, 2);
        assert_icon(&mut atlas, "textures/ui/hunger_full", 9, 8);
        assert_icon(&mut atlas, "textures/ui/hunger_half", 9, 5);

        let mut restored = status_atlas(&[&player]);
        assert_icon(&mut restored, "textures/ui/heart", 9, 4);
        assert_icon(&mut restored, "textures/ui/hunger_full", 9, 3);
        let crosshair = status_atlas(&[&[icons(1, &[(0, 0, 9)])]]);
        assert!(!crosshair.has_image("textures/ui/heart"));
        assert!(!crosshair.has_image("textures/ui/hunger_full"));
    }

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
