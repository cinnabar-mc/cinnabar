use {super::*, launcher::install_layout::InstallLayout};

pub(super) fn layout() -> InstallLayout {
    let mut layout = launcher::test_support::scratch("dressing-room-catalog");
    layout.resource_root = layout.user_data_root.join("runtime");
    fs::create_dir_all(&layout.user_data_root).unwrap();
    layout
}

/// Decodes a PNG file as an imported classic skin.
fn read_png(path: &Path) -> Result<render_api::StandardSkin, String> {
    decode_png_with_model(&png_bytes(path)?, SkinModel::Classic)
}

fn png(path: &Path, color: [u8; 4]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    image::RgbaImage::from_pixel(
        render_api::CLASSIC_SKIN_SIDE as u32,
        render_api::CLASSIC_SKIN_SIDE as u32,
        image::Rgba(color),
    )
    .save(path)
    .unwrap();
}

/// A skin of one color, shaped like a starter skin.
pub(super) fn fixture_skin(color: [u8; 4]) -> render_api::StandardSkin {
    let side = assets::starter_skins::STARTER_SKIN_SIDE;
    standard_skin(
        side,
        side,
        color.repeat((side * side) as usize),
        SkinModel::Classic,
    )
    .unwrap()
}

/// Writes a starter-skin carrier holding red Steve and blue Alex.
pub(super) fn native_fixture(layout: &InstallLayout) {
    let models = [SkinModel::Classic, SkinModel::Slim].map(|model| serde_json::json!({
        "description":{"identifier":model.geometry(), "texture_width":render_api::CLASSIC_SKIN_SIDE,"texture_height":render_api::CLASSIC_SKIN_SIDE},
        "bones":[{"name":"body","pivot":[0,24,0],"cubes":[{"origin":[-4,12,-2],"size":[8,12,4],"uv":[16,16]}]}]
    }));
    let side = assets::starter_skins::STARTER_SKIN_SIDE as usize;
    let carrier = assets::starter_skins::StarterSkins {
        geometry: serde_json::json!({"format_version":"1.12.0","minecraft:geometry":models})
            .to_string()
            .into(),
        skins: assets::starter_skins::STARTER_SKIN_SOURCES
            .iter()
            .zip([[255, 0, 0, 255], [0, 0, 255, 255]])
            .map(|(source, color)| assets::starter_skins::StarterSkin {
                name: source.name.into(),
                slim: source.slim,
                rgba8: color.repeat(side * side).into(),
            })
            .collect(),
    };
    let path = layout.starter_skins_asset();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        path,
        assets::starter_skins::encode_starter_skins(&carrier).unwrap(),
    )
    .unwrap();
}

#[test]
fn native_roster_uses_declared_models_and_matches_existing_default_without_duplicate() {
    let layout = layout();
    native_fixture(&layout);
    let skin = fixture_skin([255, 0, 0, 255]);
    let mut local = LocalPlayerSkin::generated_default("fixture");
    local.set_selection(&skin, SkinModel::Classic);
    let view = load(&layout, &local);
    assert_eq!(
        view.skins.len(),
        launcher::dressing_room::STARTER_SKIN_NAMES.len()
    );
    assert_eq!(view.selected, Some(0));
    assert_eq!(view.skins[1].model, SkinModel::Slim);
    assert!(Arc::ptr_eq(
        &view.skins[0].skin.geometry.as_ref().unwrap().geometry_data,
        &view.skins[1].skin.geometry.as_ref().unwrap().geometry_data
    ));
    assert!(view.skins.iter().all(|skin| !skin.imported));
}

#[test]
fn removed_starter_selection_restores_steve_without_a_duplicate_current_entry() {
    let layout = layout();
    native_fixture(&layout);
    fs::create_dir_all(&layout.user_config_root).unwrap();
    fs::write(
        layout.skin_selection_file(),
        r#"{"selected":"vanilla:Ari","imported":[]}"#,
    )
    .unwrap();
    let mut local = LocalPlayerSkin::generated_default("fixture");
    local.set_selection(&fixture_skin([0, 255, 0, 255]), SkinModel::Classic);
    let view = load(&layout, &local);
    assert_eq!(
        view.skins.len(),
        launcher::dressing_room::STARTER_SKIN_NAMES.len()
    );
    assert_eq!(
        view.selected_skin().unwrap().name,
        launcher::dressing_room::STARTER_SKIN_NAMES[0]
    );
    assert_eq!(
        LocalPlayerSkin::load(&layout, "fixture").standard_skin(),
        view.selected_skin().unwrap().skin
    );
}

#[test]
fn imported_rename_and_delete_keep_startup_skin_and_original_file_correct() {
    let layout = layout();
    native_fixture(&layout);
    let local = LocalPlayerSkin::generated_default("fixture");
    let mut view = load(&layout, &local);
    let first = layout.user_data_root.join("first-import.png");
    let second = layout.user_data_root.join("second-import.png");
    png(&first, [1, 25, 150, 255]);
    png(&second, [180, 50, 80, 255]);
    import(&layout, &mut view, &first).unwrap();
    let first_index = view.selected.unwrap();
    let private_first = view.selected_skin().unwrap().path.clone();
    let skin_before = view.selected_skin().unwrap().skin.clone();
    assert!(Arc::ptr_eq(
        skin_before.geometry.as_ref().unwrap(),
        view.skins[0].skin.geometry.as_ref().unwrap()
    ));
    rename(&layout, &mut view, first_index, "  My renamed skin  ").unwrap();
    assert_eq!(view.selected_skin().unwrap().name, "My renamed skin");
    assert_eq!(view.selected_skin().unwrap().skin, skin_before);
    assert_eq!(load(&layout, &local).selected_skin(), view.selected_skin());
    import(&layout, &mut view, &second).unwrap();
    let selected_id = view.selected_skin().unwrap().id.clone();
    delete(&layout, &mut view, first_index).unwrap();
    assert_eq!(view.selected_skin().unwrap().id, selected_id);
    assert_eq!(view.selected, Some(first_index));
    assert!(!Path::new(&private_first).exists());
    assert!(first.exists());
    let active = view.selected.unwrap();
    let private_second = view.selected_skin().unwrap().path.clone();
    delete(&layout, &mut view, active).unwrap();
    assert_eq!(
        view.selected_skin().unwrap().name,
        launcher::dressing_room::STARTER_SKIN_NAMES[0]
    );
    assert!(!Path::new(&private_second).exists());
    assert!(second.exists());
    assert_eq!(
        LocalPlayerSkin::load(&layout, "fixture").standard_skin(),
        view.selected_skin().unwrap().skin
    );
    assert!(
        load(&layout, &local)
            .skins
            .iter()
            .all(|entry| !entry.imported)
    );
}

#[test]
fn imported_edits_refuse_native_skins_and_restore_files_when_saving_fails() {
    let layout = layout();
    native_fixture(&layout);
    let local = LocalPlayerSkin::generated_default("fixture");
    let mut view = load(&layout, &local);
    assert!(rename(&layout, &mut view, 0, "custom").is_err());
    assert!(delete(&layout, &mut view, 0).is_err());
    let source = layout.user_data_root.join("import.png");
    png(&source, [20, 40, 60, 255]);
    import(&layout, &mut view, &source).unwrap();
    let before = view.clone();
    let index = view.selected.unwrap();
    let private = view.selected_skin().unwrap().path.clone();
    assert!(rename(&layout, &mut view, index, " \n ").is_err());
    fs::remove_file(layout.skin_selection_file()).unwrap();
    fs::create_dir(layout.skin_selection_file()).unwrap();
    assert!(rename(&layout, &mut view, index, "new").is_err());
    assert_eq!(view, before);
    assert!(delete(&layout, &mut view, index).is_err());
    assert_eq!(view, before);
    assert!(Path::new(&private).exists());
    assert!(source.exists());
}

#[test]
fn imported_skin_and_model_survive_restart_and_deleted_original() {
    let layout = layout();
    native_fixture(&layout);
    let local = LocalPlayerSkin::generated_default("fixture");
    let mut view = load(&layout, &local);
    let source = layout.user_data_root.join("original.png");
    png(&source, [120, 60, 240, 255]);
    import(&layout, &mut view, &source).unwrap();
    set_model(&layout, &mut view, SkinModel::Slim).unwrap();
    let expected = view.selected_skin().unwrap().clone();
    fs::remove_file(source).unwrap();
    let loaded = load(&layout, &local);
    assert_eq!(loaded.selected_skin(), Some(&expected));
    let startup = LocalPlayerSkin::load(&layout, "fixture");
    assert_eq!(startup.standard_skin(), expected.skin);
    assert_eq!(
        startup.to_client_skin().arm_size,
        SkinModel::Slim.arm_size()
    );
    let mut again = loaded.clone();
    import(&layout, &mut again, Path::new(&expected.path)).unwrap();
    assert_eq!(again.skins.len(), loaded.skins.len());
}

#[test]
fn invalid_import_and_native_model_edit_preserve_saved_selection() {
    let layout = layout();
    native_fixture(&layout);
    let local = LocalPlayerSkin::generated_default("fixture");
    let mut view = load(&layout, &local);
    select(&layout, &mut view, 0).unwrap();
    let before = fs::read(layout.skin_selection_file()).unwrap();
    assert!(set_model(&layout, &mut view, SkinModel::Slim).is_err());
    let source = layout.user_data_root.join("invalid.png");
    fs::write(&source, b"not a PNG").unwrap();
    assert!(import(&layout, &mut view, &source).is_err());
    assert_eq!(view.selected, Some(0));
    assert_eq!(fs::read(layout.skin_selection_file()).unwrap(), before);
}

#[test]
fn skin_png_decode_rejects_images_outside_classic_upload_limit() {
    let layout = layout();
    let path = layout.user_data_root.join("large.png");
    fs::create_dir_all(&layout.user_data_root).unwrap();
    image::RgbaImage::new(
        render_api::MAX_CLASSIC_SKIN_SIDE as u32 + 1,
        render_api::CLASSIC_SKIN_SIDE as u32,
    )
    .save(&path)
    .unwrap();
    assert!(read_png(&path).is_err());
}

#[test]
fn imported_classic_alpha_matches_the_appearance_recipients_receive() {
    let layout = layout();
    let path = layout.user_data_root.join("partial.png");
    png(&path, [120, 60, 240, 56]);
    let skin = read_png(&path).unwrap();
    let side = render_api::CLASSIC_SKIN_SIDE;
    assert_eq!(
        skin.rgba8[(8 * side) * 4 + 3],
        255,
        "body sides become opaque"
    );
    assert_eq!(
        skin.rgba8[32 * 4 + 3],
        255,
        "hat alpha exceeds the native cutoff"
    );
    png(&path, [120, 60, 240, 0]);
    let transparent = read_png(&path).unwrap();
    assert_eq!(
        transparent.rgba8[(8 * side) * 4 + 3],
        255,
        "classic body coverage is protected"
    );
    assert_eq!(
        transparent.rgba8[32 * 4 + 3],
        0,
        "transparent hat remains transparent"
    );
}

#[test]
fn imported_skin_capacity_never_acknowledges_an_unrestorable_selection() {
    let layout = layout();
    let local = LocalPlayerSkin::generated_default("fixture");
    let mut view = load(&layout, &local);
    let source = layout.user_data_root.join("first.png");
    png(&source, [10, 20, 30, 255]);
    import(&layout, &mut view, &source).unwrap();
    let first = view.selected_skin().unwrap().clone();
    view.skins = (0..MAX_IMPORTED_SKINS)
        .map(|index| {
            let mut entry = first.clone();
            if index != 0 {
                entry.id = format!("capacity:{index}");
            }
            entry
        })
        .collect();
    view.selected = Some(0);
    save(&layout, &view).unwrap();
    let before = fs::read(layout.skin_selection_file()).unwrap();
    let second = layout.user_data_root.join("second.png");
    png(&second, [40, 50, 60, 255]);
    let error = import(&layout, &mut view, &second)
        .expect_err("a full catalog rejects a new unique import");
    assert!(
        error.starts_with(&format!(
            "The skin library already contains {MAX_IMPORTED_SKINS} "
        )),
        "{error}"
    );
    assert_eq!(fs::read(layout.skin_selection_file()).unwrap(), before);
    assert_eq!(view.selected, Some(0));
    import(&layout, &mut view, &source).unwrap();
    assert_eq!(
        view.skins.len(),
        MAX_IMPORTED_SKINS,
        "an existing import can still be selected"
    );
}

/// Builds a pack of `count` distinct classic skins.
fn classic_pack(path: &Path, count: usize) {
    use std::io::Write;
    let skins = (0..count)
        .map(|index| {
            serde_json::json!({"localization_name":format!("Skin {index}"),
                "texture":format!("{index}.png"),"geometry":SkinModel::Classic.geometry(),
                "type":"free"})
        })
        .collect::<Vec<_>>();
    let mut files = vec![
        (
            "manifest.json".to_owned(),
            br#"{"modules":[{"type":"skin_pack"}]}"#.to_vec(),
        ),
        (
            "skins.json".to_owned(),
            serde_json::json!({ "skins": skins })
                .to_string()
                .into_bytes(),
        ),
    ];
    for index in 0..count {
        let mut png = Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(
            render_api::CLASSIC_SKIN_SIDE as u32,
            render_api::CLASSIC_SKIN_SIDE as u32,
            image::Rgba([index as u8, (index >> 8) as u8, 7, 255]),
        )
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
        files.push((format!("{index}.png"), png.into_inner()));
    }
    let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
    for (name, bytes) in files {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(&bytes).unwrap();
    }
    zip.finish().unwrap();
}

#[test]
fn a_pack_of_more_than_256_skins_imports_whole_and_survives_a_restart() {
    const SKINS: usize = 300;
    /// Leaves out the unsaved "Current skin" entry, which a restart drops.
    fn imported(view: &DressingRoomView) -> Vec<&DressingRoomSkin> {
        view.skins.iter().filter(|entry| entry.imported).collect()
    }
    let layout = layout();
    native_fixture(&layout);
    let local = LocalPlayerSkin::generated_default("fixture");
    let mut view = load(&layout, &local);
    let source = layout.user_data_root.join("large.mcpack");
    classic_pack(&source, SKINS);
    import(&layout, &mut view, &source).unwrap();
    assert_eq!(imported(&view).len(), SKINS);
    let restored = load(&layout, &local);
    assert!(
        imported(&restored) == imported(&view),
        "every imported skin is restored"
    );
    assert_eq!(restored.selected_skin(), view.selected_skin());
    let startup = load_equipped(&layout, &local);
    assert_eq!(
        imported(&startup).len(),
        1,
        "startup decodes the equipped skin only"
    );
    assert_eq!(startup.selected_skin(), view.selected_skin());
}

#[test]
fn a_pack_that_would_overfill_the_library_says_so_and_changes_nothing() {
    let layout = layout();
    let local = LocalPlayerSkin::generated_default("fixture");
    let mut view = load(&layout, &local);
    let source = layout.user_data_root.join("first.png");
    png(&source, [10, 20, 30, 255]);
    import(&layout, &mut view, &source).unwrap();
    let first = view.selected_skin().unwrap().clone();
    let held = MAX_IMPORTED_SKINS - 1;
    view.skins = (0..held)
        .map(|index| {
            let mut entry = first.clone();
            entry.id = format!("capacity:{index}");
            entry
        })
        .collect();
    view.selected = Some(0);
    let before = view.clone();
    let pack = layout.user_data_root.join("two.mcpack");
    classic_pack(&pack, 2);
    let error = import(&layout, &mut view, &pack).unwrap_err();
    assert!(
        error.contains("would exceed") && error.contains(&format!("already contains {held}.")),
        "{error}"
    );
    assert!(view == before, "the library keeps its skins and selection");
    assert_eq!(
        fs::read_dir(layout.dressing_room_dir()).unwrap().count(),
        1,
        "the skin that fitted is rolled back"
    );
}

#[test]
fn importing_a_skin_with_geometry_keeps_the_custom_model_across_restarts() {
    let layout = layout();
    native_fixture(&layout);
    let local = LocalPlayerSkin::generated_default("fixture");
    let mut view = load(&layout, &local);
    let source = layout.user_data_root.join("custom.png");
    png(&source, [20, 160, 230, 255]);
    let name = "geometry.import.fixture";
    let data = serde_json::json!({
        "format_version":"1.12.0",
        "minecraft:geometry":[{
            "description":{"identifier":name,"texture_width":64,"texture_height":64},
            "bones":[{"name":"body","cubes":[{"origin":[-12,0,-4],"size":[24,8,8],"uv":[0,0]}]}]
        }]
    });
    fs::write(source.with_extension("json"), data.to_string()).unwrap();
    import(&layout, &mut view, &source).unwrap();
    let selected = view.selected_skin().unwrap();
    assert_eq!(
        assets::skin_geometry_name(&selected.skin.geometry.as_ref().unwrap().resource_patch)
            .as_deref(),
        Some(name)
    );
    let restored = load(&layout, &local);
    assert_eq!(
        restored.selected_skin().unwrap().skin.geometry,
        selected.skin.geometry
    );
}

#[test]
fn picked_skin_pair_uses_both_chosen_paths_in_either_order() {
    let layout = layout();
    let local = LocalPlayerSkin::generated_default("fixture");
    let mut view = load(&layout, &local);
    let image = layout.user_data_root.join("0/Robot.png");
    let model = layout.user_data_root.join("1/robot.geo.JSON");
    png(&image, [20, 160, 230, 255]);
    fs::create_dir_all(model.parent().unwrap()).unwrap();
    let data = serde_json::json!({"geometry.robot":{
        "texturewidth":64,"textureheight":64,
        "bones":[{"name":"body","cubes":[{"origin":[0,0,0],"size":[8,8,8],"uv":[0,0]}]}]
    }})
    .to_string();
    fs::write(&model, &data).unwrap();
    fs::write(image.with_extension("json"), b"unselected").unwrap();

    for paths in [[&image, &model], [&model, &image]] {
        import_picked(&layout, &mut view, &paths).unwrap();
        let selected = view.selected_skin().unwrap();
        assert_eq!(selected.model, SkinModel::Custom);
        assert_eq!(
            selected
                .skin
                .geometry
                .as_ref()
                .unwrap()
                .geometry_data
                .as_ref(),
            data
        );
    }
    let saved = view.clone();
    let other = model.with_file_name("other.json");
    fs::rename(&model, &other).unwrap();
    for paths in [[&image, &other], [&image, &image]] {
        assert!(import_picked(&layout, &mut view, &paths).is_err());
        assert_eq!(view, saved);
    }
    assert_eq!(load(&layout, &local).selected_skin(), saved.selected_skin());
}

#[test]
fn invalid_loose_geometry_does_not_replace_the_selection_or_preferences() {
    let layout = layout();
    native_fixture(&layout);
    let local = LocalPlayerSkin::generated_default("fixture");
    let mut view = load(&layout, &local);
    select(&layout, &mut view, 0).unwrap();
    let before = fs::read(layout.skin_selection_file()).unwrap();
    let source = layout.user_data_root.join("broken.png");
    png(&source, [20, 160, 230, 255]);
    fs::write(source.with_extension("json"), b"{broken").unwrap();
    assert!(import(&layout, &mut view, &source).is_err());
    assert_eq!(view.selected, Some(0));
    assert_eq!(fs::read(layout.skin_selection_file()).unwrap(), before);
}

#[test]
fn native_import_sizes_exclude_128_by_64_and_custom_alpha_preserves_transparency() {
    let mut bytes = Cursor::new(Vec::new());
    image::RgbaImage::new(
        render_api::MAX_CLASSIC_SKIN_SIDE as u32,
        render_api::CLASSIC_SKIN_SIDE as u32,
    )
    .write_to(&mut bytes, image::ImageFormat::Png)
    .unwrap();
    assert!(decode_png_with_model(bytes.get_ref(), SkinModel::Classic).is_err());
    assert!(decode_png_with_model(bytes.get_ref(), SkinModel::Custom).is_err());
    let mut bytes = Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(
        render_api::CLASSIC_SKIN_SIDE as u32,
        render_api::CLASSIC_SKIN_SIDE as u32,
        image::Rgba([10, 20, 30, 0]),
    )
    .write_to(&mut bytes, image::ImageFormat::Png)
    .unwrap();
    let skin = decode_png_with_model(bytes.get_ref(), SkinModel::Custom).unwrap();
    assert!(
        skin.rgba8
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| pixel[3] == 0)
    );
}

/// Builds an original two-entry skin pack, with an optional broken second texture.
fn skin_pack(path: &Path, broken_second: bool) {
    use std::io::Write;
    let name = "geometry.pack.fixture";
    let geometry = serde_json::json!({"format_version":"1.12.0","minecraft:geometry":[{
        "description":{"identifier":name,"texture_width":64,"texture_height":64},
        "bones":[{"name":"body","cubes":[{"origin":[-12,0,-4],"size":[24,8,8],"uv":[0,0]}]}]
    }]})
    .to_string();
    let catalog = serde_json::json!({"skins":[
        {"localization_name":"First","texture":"first.png","geometry":name,"type":"free"},
        {"localization_name":"Second","texture":"second.png","geometry":name,"type":"free"}
    ]})
    .to_string();
    let manifest = serde_json::json!({"modules":[{"type":"skin_pack"}],"header":{"min_engine_version":[1,21,0]}}).to_string();
    let mut png = Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(64, 64, image::Rgba([20, 160, 230, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
    for (name, bytes) in [
        ("manifest.json", manifest.as_bytes()),
        ("skins.json", catalog.as_bytes()),
        ("geometry.json", geometry.as_bytes()),
        ("first.png", png.get_ref().as_slice()),
        (
            "second.png",
            if broken_second {
                b"broken".as_slice()
            } else {
                png.get_ref().as_slice()
            },
        ),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap();
}

#[test]
fn pack_import_keeps_custom_model_and_engine_version_for_startup_login_and_deletion() {
    let layout = layout();
    native_fixture(&layout);
    let local = LocalPlayerSkin::generated_default("fixture");
    let mut view = load(&layout, &local);
    let source = layout.user_data_root.join("fixture.mcpack");
    skin_pack(&source, false);
    import_picked(&layout, &mut view, &[&source]).unwrap();
    let selected = view.selected_skin().unwrap().clone();
    assert_eq!(selected.model, SkinModel::Custom);
    assert_eq!(selected.engine_version.as_ref(), "1.21.0");
    assert!(set_model(&layout, &mut view, SkinModel::Slim).is_err());
    fs::remove_file(source).unwrap();
    let restored = LocalPlayerSkin::load(&layout, "fixture");
    assert_eq!(restored.model(), SkinModel::Custom);
    assert_eq!(restored.standard_skin(), selected.skin);
    let upload = restored.to_client_skin();
    let geometry = upload.geometry.unwrap();
    assert_eq!(geometry.engine_version, selected.engine_version.as_ref());
    assert_eq!(
        geometry.geometry_data,
        selected
            .skin
            .geometry
            .as_ref()
            .unwrap()
            .geometry_data
            .as_ref()
    );
    assert_eq!(
        geometry.resource_patch,
        selected
            .skin
            .geometry
            .as_ref()
            .unwrap()
            .resource_patch
            .as_ref()
    );
    let index = view.selected.unwrap();
    delete(&layout, &mut view, index).unwrap();
    assert!(!Path::new(&selected.path).exists());
    assert!(!Path::new(&selected.path).with_extension("json").exists());
}

#[test]
fn a_bad_pack_member_rolls_back_all_new_files_and_preserves_existing_imports() {
    let layout = layout();
    native_fixture(&layout);
    let local = LocalPlayerSkin::generated_default("fixture");
    let mut view = load(&layout, &local);
    let source = layout.user_data_root.join("old.png");
    png(&source, [180, 50, 80, 255]);
    import(&layout, &mut view, &source).unwrap();
    let before = view.clone();
    let preferences = fs::read(layout.skin_selection_file()).unwrap();
    let source = layout.user_data_root.join("broken.mcpack");
    skin_pack(&source, true);
    assert!(import(&layout, &mut view, &source).is_err());
    assert_eq!(view, before);
    assert_eq!(fs::read(layout.skin_selection_file()).unwrap(), preferences);
    assert_eq!(fs::read_dir(layout.dressing_room_dir()).unwrap().count(), 1);
    assert!(Path::new(&before.selected_skin().unwrap().path).exists());
}

#[test]
fn saved_custom_entries_with_missing_model_metadata_or_invalid_engine_versions_are_skipped() {
    let layout = layout();
    native_fixture(&layout);
    let local = LocalPlayerSkin::generated_default("fixture");
    let mut view = load(&layout, &local);
    let source = layout.user_data_root.join("fixture.mcpack");
    skin_pack(&source, false);
    import(&layout, &mut view, &source).unwrap();
    let mut preferences: serde_json::Value =
        serde_json::from_slice(&fs::read(layout.skin_selection_file()).unwrap()).unwrap();
    preferences["imported"][0]["engine_version"] = "invalid".into();
    fs::write(layout.skin_selection_file(), preferences.to_string()).unwrap();
    assert!(
        load(&layout, &local)
            .skins
            .iter()
            .all(|entry| !entry.imported)
    );
    preferences["imported"][0]["geometry"] = serde_json::Value::Null;
    fs::write(layout.skin_selection_file(), preferences.to_string()).unwrap();
    assert!(
        load(&layout, &local)
            .skins
            .iter()
            .all(|entry| !entry.imported)
    );
}

#[test]
fn custom_models_without_a_renderable_mesh_do_not_replace_the_selection() {
    let layout = layout();
    native_fixture(&layout);
    let local = LocalPlayerSkin::generated_default("fixture");
    let mut view = load(&layout, &local);
    select(&layout, &mut view, 0).unwrap();
    let before = fs::read(layout.skin_selection_file()).unwrap();
    let source = layout.user_data_root.join("hidden.png");
    png(&source, [20, 160, 230, 255]);
    let geometry = serde_json::json!({"format_version":"1.12.0","minecraft:geometry":[{
        "description":{"identifier":"geometry.hidden.fixture","texture_width":64,"texture_height":64},
        "bones":[{"name":"body","neverRender":true,"cubes":[{"origin":[0,0,0],"size":[8,8,8],"uv":[0,0]}]}]
    }]}).to_string();
    fs::write(source.with_extension("json"), geometry).unwrap();
    assert!(import(&layout, &mut view, &source).is_err());
    assert_eq!(view.selected, Some(0));
    assert_eq!(fs::read(layout.skin_selection_file()).unwrap(), before);
}

#[test]
fn saved_custom_models_without_drawable_geometry_are_skipped() {
    let layout = layout();
    native_fixture(&layout);
    let local = LocalPlayerSkin::generated_default("fixture");
    let mut view = load(&layout, &local);
    let source = layout.user_data_root.join("fixture.mcpack");
    skin_pack(&source, false);
    import(&layout, &mut view, &source).unwrap();
    let model_file = Path::new(&view.selected_skin().unwrap().path).with_extension("json");
    let mut geometry: serde_json::Value =
        serde_json::from_slice(&fs::read(&model_file).unwrap()).unwrap();
    geometry["minecraft:geometry"][0]["bones"][0]["neverRender"] = true.into();
    fs::write(model_file, geometry.to_string()).unwrap();
    assert!(
        load(&layout, &local)
            .skins
            .iter()
            .all(|entry| !entry.imported)
    );
}

/// Builds an original static pack with a built-in model and an explicit minimum engine version.
fn built_in_skin_pack(path: &Path, model: SkinModel, version: [u16; 3]) {
    use std::io::Write;
    let manifest = serde_json::json!({"modules":[{"type":"skin_pack"}],
        "header":{"min_engine_version":version}})
    .to_string();
    let catalog = serde_json::json!({"skins":[{"localization_name":"Built-in",
        "texture":"skin.png","geometry":model.geometry(),"type":"free"}]})
    .to_string();
    let mut png = Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(
        render_api::CLASSIC_SKIN_SIDE as u32,
        render_api::CLASSIC_SKIN_SIDE as u32,
        image::Rgba([20, 160, 230, 255]),
    )
    .write_to(&mut png, image::ImageFormat::Png)
    .unwrap();
    let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
    for (name, bytes) in [
        ("manifest.json", manifest.as_bytes()),
        ("skins.json", catalog.as_bytes()),
        ("skin.png", png.get_ref().as_slice()),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap();
}

#[test]
fn built_in_pack_engine_version_survives_restart() {
    for model in [SkinModel::Classic, SkinModel::Slim] {
        let layout = layout();
        native_fixture(&layout);
        let local = LocalPlayerSkin::generated_default("fixture");
        let mut view = load(&layout, &local);
        let source = layout.user_data_root.join("built-in.mcpack");
        built_in_skin_pack(&source, model, [1, 21, 0]);
        import(&layout, &mut view, &source).unwrap();
        let selected = view.selected_skin().unwrap();
        assert_eq!(selected.model, model);
        assert_eq!(selected.engine_version.as_ref(), "1.21.0");
        fs::remove_file(source).unwrap();
        let restored = LocalPlayerSkin::load(&layout, "fixture");
        assert_eq!(restored.model(), model);
        assert_eq!(restored.engine_version.as_ref(), "1.21.0");
        assert_eq!(
            restored.to_client_skin().geometry.unwrap().engine_version,
            "1.21.0"
        );
    }
}

#[test]
fn built_in_pack_import_retains_distinct_engine_versions() {
    let layout = layout();
    native_fixture(&layout);
    let local = LocalPlayerSkin::generated_default("fixture");
    let mut view = load(&layout, &local);
    let source = layout.user_data_root.join("built-in.mcpack");
    let mut ids = Vec::new();
    for (version, expected) in [([1, 21, 0], "1.21.0"), ([1, 22, 0], "1.22.0")] {
        built_in_skin_pack(&source, SkinModel::Classic, version);
        import(&layout, &mut view, &source).unwrap();
        let selected = view.selected_skin().unwrap();
        assert_eq!(selected.engine_version.as_ref(), expected);
        ids.push(selected.id.clone());
    }
    assert_ne!(ids[0], ids[1]);
}

#[test]
fn legacy_png_preferences_restore_without_engine_metadata() {
    let layout = layout();
    native_fixture(&layout);
    let local = LocalPlayerSkin::generated_default("fixture");
    let mut view = load(&layout, &local);
    let source = layout.user_data_root.join("old.png");
    png(&source, [10, 20, 30, 255]);
    import(&layout, &mut view, &source).unwrap();
    let selected = view.selected_skin().unwrap().skin.clone();
    let path = layout.skin_selection_file();
    let mut preferences: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    preferences["imported"][0]
        .as_object_mut()
        .unwrap()
        .remove("engine_version");
    fs::write(path, preferences.to_string()).unwrap();
    let restored = LocalPlayerSkin::load(&layout, "fixture");
    assert_eq!(restored.standard_skin(), selected);
    assert_eq!(
        restored.engine_version.as_ref(),
        render_api::DEFAULT_SKIN_GEOMETRY_ENGINE_VERSION
    );
}

#[test]
fn cosmetics_persist_independently_of_the_selected_skin_and_can_be_removed() {
    let layout = layout();
    native_fixture(&layout);
    let fallback = LocalPlayerSkin::generated_default("fixture");
    let mut view = load(&layout, &fallback);
    let original = view.active_skin();
    select_cosmetic(
        &layout,
        &mut view,
        Some(render_model::hats::fixture::bunny()),
    )
    .unwrap();
    assert_eq!(
        view.active_skin(),
        original,
        "headwear does not alter the skin payload"
    );
    let mut reloaded = load(&layout, &fallback);
    assert_eq!(
        cosmetics::resolve(&reloaded.selected_cosmetics, |_| false),
        vec![render_model::hats::fixture::bunny()]
    );
    select(&layout, &mut reloaded, 1).unwrap();
    assert_eq!(
        cosmetics::resolve(&load(&layout, &fallback).selected_cosmetics, |_| false),
        vec![render_model::hats::fixture::bunny()]
    );
    select_cosmetic(&layout, &mut reloaded, None).unwrap();
    assert!(load(&layout, &fallback).selected_cosmetics.is_empty());
    fs::remove_dir_all(layout.user_data_root).unwrap();
}

/// The two skins have identical base pixels. Only the second carries a clip and face texture.
fn animated_pack(texture: &[u8]) -> Vec<u8> {
    let model = SkinModel::Classic.geometry();
    let catalog = serde_json::json!({"skins":[
        {"localization_name":"Static","texture":"skin.png","geometry":model,"type":"free"},
        {"localization_name":"Blink","texture":"skin.png","geometry":model,"type":"free",
        "animations":{"move.arms":"animation.player.move.arms.zombie"},
        "animated_face":{"image":"eyes.png","frames":2,"expression_type":"blinking","geometry":"geometry.eyes"}}
    ]}).to_string();
    let geometry = serde_json::json!({"format_version":"1.12.0","minecraft:geometry":[{
        "description":{"identifier":"geometry.eyes","texture_width":32,"texture_height":64},
        "bones":[{"name":"head","cubes":[{"origin":[-4,24,-4],"size":[8,8,8],"uv":[0,0]}]}]
    }]})
    .to_string();
    animation_archive(&catalog, &geometry, Some(texture))
}

/// Packages a base skin and optional face strip with the supplied metadata.
fn animation_archive(catalog: &str, geometry: &str, face: Option<&[u8]>) -> Vec<u8> {
    use std::io::Write;
    let mut png = Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(64, 64, image::Rgba([20, 160, 230, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let manifest =
        br#"{"modules":[{"type":"skin_pack"}],"header":{"min_engine_version":[1,21,1]}}"#;
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in [
        ("manifest.json", manifest.as_slice()),
        ("skins.json", catalog.as_bytes()),
        ("geometry.json", geometry.as_bytes()),
        ("skin.png", png.get_ref().as_slice()),
    ]
    .into_iter()
    .chain(face.map(|texture| ("eyes.png", texture)))
    {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// Saves one animated entry as if an earlier importer had prepared it.
fn save_animation(
    layout: &InstallLayout,
    local: &LocalPlayerSkin,
    input: launcher::skin_import::SkinPackEntry,
) -> (DressingRoomView, PathBuf) {
    assert!(input.animated_pack.is_some());
    let view = load(layout, local);
    let prepared = custom::prepare_entry(input, |model| geometry(layout, model)).unwrap();
    let path = layout.dressing_room_dir().join(&prepared.entry.path);
    fs::create_dir_all(layout.dressing_room_dir()).unwrap();
    fs::write(&path, prepared.file).unwrap();
    let mut library = custom::Additions::new(&view);
    library.push(prepared.entry);
    let saved = library.finish(&view);
    save(layout, &saved).unwrap();
    (saved, path)
}

#[test]
fn saved_legacy_animation_keeps_its_id_when_the_resource_patch_changes() {
    let layout = layout();
    let local = LocalPlayerSkin::generated_default("fixture");
    let catalog = r#"{"skins":[{"localization_name":"Legacy","texture":"skin.png",
        "geometry":"geometry.legacy","type":"free"}]}"#;
    let model = r#"{"geometry.legacy":{"animationArmsOutFront":true,
        "bones":[{"name":"body","cubes":[{"origin":[0,0,0],"size":[8,8,8],"uv":[0,0]}]}]}}"#;
    let bytes = animation_archive(catalog, model, None);
    let mut input = launcher::skin_import::parse_skin_pack(&bytes)
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(input.model, SkinModel::Custom);
    let source = Arc::make_mut(input.geometry.as_mut().unwrap());
    let patch = source.resource_patch.clone();
    source.resource_patch = format!(" {patch}").into();
    let (saved, path) = save_animation(&layout, &local, input);

    let mut restored = load_equipped(&layout, &local);
    let selected = restored.selected_skin().unwrap();
    assert_eq!(selected.id, saved.selected_skin().unwrap().id);
    assert_eq!(
        selected.skin.geometry.as_ref().unwrap().resource_patch,
        patch
    );
    let count = restored.skins.len();
    import(&layout, &mut restored, &path).unwrap();
    assert_eq!(restored.skins.len(), count);
}

#[test]
fn saved_animation_identity_uses_the_original_zip_framing() {
    let layout = layout();
    native_fixture(&layout);
    let local = LocalPlayerSkin::generated_default("fixture");
    let mut atlas = Cursor::new(Vec::new());
    image::RgbaImage::new(32, 64)
        .write_to(&mut atlas, image::ImageFormat::Png)
        .unwrap();
    let mut input = launcher::skin_import::parse_skin_pack(&animated_pack(atlas.get_ref()))
        .unwrap()
        .pop()
        .unwrap();
    let original = input.animated_pack.take().unwrap();
    let mut zip = zip::ZipWriter::new_append(Cursor::new(original.clone())).unwrap();
    zip.set_comment("earlier writer");
    input.animated_pack = Some(zip.finish().unwrap().into_inner());
    let (saved, path) = save_animation(&layout, &local, input);

    let restored = load_equipped(&layout, &local);
    assert_eq!(
        restored.selected_skin().unwrap().id,
        saved.selected_skin().unwrap().id
    );
    assert_eq!(restored.active_skin(), saved.active_skin());
    fs::write(path, original).unwrap();
    assert!(
        load(&layout, &local)
            .skins
            .iter()
            .all(|skin| !skin.imported)
    );
}

#[test]
fn animation_survives_reselection_restart_arm_changes_and_upload() {
    let layout = layout();
    native_fixture(&layout);
    let local = LocalPlayerSkin::generated_default("fixture");
    let mut view = load(&layout, &local);
    let path = layout.user_data_root.join("blink.mcpack");
    let mut atlas = Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(32, 64, image::Rgba([17, 55, 99, 123]))
        .write_to(&mut atlas, image::ImageFormat::Png)
        .unwrap();
    let bytes = animated_pack(atlas.get_ref());
    let mut session = memory::Import::begin(
        &view,
        vec![launcher::skin_import::picked::PickedFile {
            name: "blink.mcpack".into(),
            bytes: bytes.clone(),
        }],
    )
    .unwrap();
    while !session.step().unwrap() {}
    let session = session.finish();
    fs::write(&path, bytes).unwrap();
    import(&layout, &mut view, &path).unwrap();
    import(&layout, &mut view, &path).unwrap();
    fs::remove_file(&path).unwrap();
    let imported: Vec<_> = view.skins.iter().filter(|skin| skin.imported).collect();
    assert_eq!(imported.len(), 2);
    assert_ne!(imported[0].id, imported[1].id);
    assert_eq!(imported[0].skin.rgba8, imported[1].skin.rgba8);
    assert!(
        imported[0]
            .skin
            .geometry
            .as_ref()
            .unwrap()
            .animations
            .is_empty()
    );
    assert_eq!(session.active_skin(), view.active_skin());
    assert_eq!(session.selected_skin().unwrap().id, imported[1].id);
    let selected = view.selected.unwrap();
    let saved_path = PathBuf::from(&imported[1].path);
    rename(&layout, &mut view, selected, "Animated").unwrap();
    set_model(&layout, &mut view, SkinModel::Slim).unwrap();
    let restarted = load(&layout, &local);
    let entry = restarted.selected_skin().unwrap();
    assert_eq!(entry.name, "Animated");
    assert_eq!(entry.model, SkinModel::Slim);
    assert_eq!(restarted.active_skin(), view.active_skin());
    let restored = LocalPlayerSkin::load(&layout, "fixture");
    assert_eq!(restored.standard_skin(), entry.skin);
    let login = restored.to_client_skin().geometry.unwrap();
    assert_eq!(login.engine_version, "1.21.1");
    let patch: serde_json::Value = serde_json::from_str(&login.resource_patch).unwrap();
    assert_eq!(patch["geometry"]["default"], SkinModel::Slim.geometry());
    assert_eq!(patch["geometry"]["animated_face"], "geometry.eyes");
    assert_eq!(
        patch["animations"]["move.arms"],
        "animation.player.move.arms.zombie"
    );
    assert_eq!(login.animations.len(), 1);
    assert!(login.animations[0].blinking);
    assert_eq!(
        login.animations[0].rgba8.as_ref(),
        [17, 55, 99, 123].repeat(32 * 64)
    );
    fs::write(&saved_path, b"damaged archive").unwrap();
    assert!(
        load(&layout, &local)
            .skins
            .iter()
            .all(|skin| skin.id != entry.id)
    );
    select(&layout, &mut view, 0).unwrap();
    assert!(
        load(&layout, &local)
            .active_skin()
            .unwrap()
            .geometry
            .unwrap()
            .animations
            .is_empty()
    );
    delete(&layout, &mut view, selected).unwrap();
    assert!(!saved_path.exists());
}

#[test]
fn invalid_animation_does_not_save_the_preceding_static_skin() {
    let layout = layout();
    native_fixture(&layout);
    let local = LocalPlayerSkin::generated_default("fixture");
    let mut view = load(&layout, &local);
    let before = view.clone();
    let path = layout.user_data_root.join("broken.mcpack");
    fs::write(&path, animated_pack(b"not an image")).unwrap();
    assert!(import(&layout, &mut view, &path).is_err());
    assert_eq!(view, before);
    assert!(!layout.skin_selection_file().exists());
}
