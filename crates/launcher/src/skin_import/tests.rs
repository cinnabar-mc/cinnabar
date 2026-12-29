use super::*;
use std::io::Write;
use zip::{ZipWriter, write::SimpleFileOptions};

/// Makes an original, drawable non-humanoid model for import tests.
fn geometry(name: &str) -> Vec<u8> {
    serde_json::json!({"format_version":"1.12.0","minecraft:geometry":[{
        "description":{"identifier":name,"texture_width":64,"texture_height":64},
        "bones":[{"name":"body","cubes":[{"origin":[-12,0,-4],"size":[24,8,8],"uv":[0,0]}]}]
    }]})
    .to_string()
    .into_bytes()
}

/// Builds a small ZIP from exact paths without relying on local game assets.
fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in files {
        zip.start_file(*name, SimpleFileOptions::default()).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// Supplies the metadata required by a skin-pack import.
fn manifest() -> Vec<u8> {
    serde_json::json!({"format_version":1,"header":{"name":"Fixture","min_engine_version":[1,21,0]},"modules":[{"type":"skin_pack"}]}).to_string().into_bytes()
}

/// Makes a declaration pointing to one explicit texture and geometry.
fn catalog(name: &str, texture: &str) -> Vec<u8> {
    serde_json::json!({"skins":[{"localization_name":"Fixture","texture":texture,"geometry":name,"type":"free"}]}).to_string().into_bytes()
}

#[test]
fn pack_preserves_named_geometry_and_engine_version_in_a_wrapped_root() {
    let name = "geometry.import.fixture";
    let bytes = archive(&[
        ("pack/manifest.json", &manifest()),
        ("pack/skins.json", &catalog(name, "textures/body.png")),
        ("pack/geometry.json", &geometry(name)),
        ("pack/textures/body.png", b"fixture PNG"),
    ]);
    let entries = parse_skin_pack(&bytes).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].model, SkinModel::Custom);
    assert_eq!(entries[0].engine_version.as_ref(), "1.21.0");
    assert_eq!(entries[0].png, b"fixture PNG");
    assert_eq!(
        assets::skin_geometry_name(&entries[0].geometry.as_ref().unwrap().resource_patch)
            .as_deref(),
        Some(name)
    );
}

#[test]
fn custom_pack_resolves_mixed_case_members_and_keeps_shared_animation_images_on_reload() {
    let name = "geometry.import.fixture";
    let mut skins: Value = serde_json::from_slice(&catalog(name, "textures/body.png")).unwrap();
    skins["skins"][0]["animations"] = serde_json::json!([
        {"type":1,"image":"Face.png","frames":2},
        {"type":2,"image":"face.png","frames":2}
    ]);
    let png = strip(64, 1);
    let bytes = archive(&[
        ("Pack/Manifest.json", &manifest()),
        ("Pack/Skins.json", skins.to_string().as_bytes()),
        ("Pack/Geometry.json", &geometry(name)),
        ("Pack/Textures/Body.PNG", &png),
        ("Pack/FACE.PNG", &strip(32, 2)),
    ]);
    let entry = parse_skin_pack(&bytes).unwrap().pop().unwrap();
    assert_eq!(entry.model, SkinModel::Custom);
    assert_eq!(entry.png, png);
    let saved = entry.animated_pack.unwrap();
    let restored = parse_skin_pack(&saved).unwrap().pop().unwrap();
    assert_eq!(restored.geometry, entry.geometry);
    assert_eq!(restored.png, png);
}

#[test]
fn legacy_geometry_resolves_inheritance_without_changing_its_source() {
    let data = serde_json::json!({"format_version":"1.8.0","geometry.base":{"texturewidth":64,"textureheight":64,"bones":[{"name":"body","cubes":[{"origin":[0,0,0],"size":[8,8,8],"uv":[0,0]}]}]},"geometry.fixture:geometry.base":{"bones":[{"name":"body","cubes":[{"origin":[8,0,0],"size":[8,8,8],"uv":[0,0]}]}]}}).to_string();
    let source = parse_skin_geometry(data.as_bytes(), Some("geometry.fixture")).unwrap();
    assert_eq!(source.geometry_data.as_ref(), data);
    let model = assets::parse_skin_geometry(&source.resource_patch, &source.geometry_data)
        .unwrap()
        .unwrap();
    assert_eq!(model.bones[0].cubes.len(), 2);
    assert!(
        parse_skin_geometry(data.as_bytes(), None).is_err(),
        "ambiguous loose models need a pack declaration"
    );
}

#[test]
fn malformed_missing_cyclic_and_oversized_geometry_are_rejected() {
    for data in [
        b"{broken".as_slice(),
        b"null",
        b"{}",
        br#"{"geometry.fixture":{"bones":[{"name":"a","parent":"b"},{"name":"b","parent":"a"}]}}"#,
    ] {
        assert!(parse_skin_geometry(data, None).is_err());
    }
    assert!(parse_skin_geometry(&geometry("geometry.fixture"), Some("geometry.missing")).is_err());
    assert!(matches!(
        parse_skin_geometry(
            &vec![b' '; render_api::MAX_SKIN_GEOMETRY_SOURCE_BYTES + 1],
            None
        ),
        Err(SkinImportError::TooLarge)
    ));
    let bones = (0..=assets::MAX_SKIN_GEOMETRY_BONES)
        .map(|i| serde_json::json!({"name":format!("bone{i}")}))
        .collect::<Vec<_>>();
    let data = serde_json::json!({"geometry.fixture":{"bones":bones}}).to_string();
    assert!(parse_skin_geometry(data.as_bytes(), None).is_err());
}

#[test]
fn malformed_archives_and_unsafe_or_duplicate_paths_are_rejected() {
    assert!(parse_skin_pack(b"not a ZIP").is_err());
    for path in [
        "../outside.png",
        "/outside.png",
        "drive:outside.png",
        "folder\\outside.png",
    ] {
        let bytes = archive(&[
            ("manifest.json", &manifest()),
            ("skins.json", &catalog(SkinModel::Classic.geometry(), path)),
            (path, b"fixture"),
        ]);
        assert!(parse_skin_pack(&bytes).is_err());
    }
    let bytes = archive(&[
        ("manifest.json", &manifest()),
        (
            "skins.json",
            &catalog(SkinModel::Classic.geometry(), "skin.png"),
        ),
        ("skin.png", b"one"),
        ("SKIN.PNG", b"two"),
    ]);
    assert!(matches!(
        parse_skin_pack(&bytes),
        Err(SkinImportError::Archive)
    ));
}

#[test]
fn oversized_compressed_sources_and_declared_members_are_rejected() {
    assert!(matches!(
        parse_skin_pack(&vec![0; resource_pack::MAX_ARCHIVE_BYTES + 1]),
        Err(SkinImportError::TooLarge)
    ));
    let oversized = vec![0; resource_pack::MAX_INLINE_TEXTURE_BYTES as usize + 1];
    let bytes = archive(&[
        ("manifest.json", &manifest()),
        (
            "skins.json",
            &catalog(SkinModel::Classic.geometry(), "skin.png"),
        ),
        ("skin.png", &oversized),
    ]);
    assert!(matches!(
        parse_skin_pack(&bytes),
        Err(SkinImportError::TooLarge)
    ));
}

/// Declares `count` classic skins that share one texture.
fn classic_pack(count: usize) -> Vec<u8> {
    let skin = serde_json::json!({"localization_name":"Fixture","texture":"skin.png",
        "geometry":SkinModel::Classic.geometry(),"type":"free"});
    let catalog = serde_json::json!({ "skins": vec![skin; count] }).to_string();
    archive(&[
        ("manifest.json", &manifest()),
        ("skins.json", catalog.as_bytes()),
        ("skin.png", b"fixture"),
    ])
}

#[test]
fn packs_past_256_skins_are_read_whole_and_oversized_ones_name_the_limit() {
    assert_eq!(parse_skin_pack(&classic_pack(300)).unwrap().len(), 300);
    let count = MAX_IMPORTED_SKINS + 1;
    let error = parse_skin_pack(&classic_pack(count)).unwrap_err();
    assert!(matches!(error, SkinImportError::TooManySkins(listed) if listed == count));
    let message = error.to_string();
    for number in [count, MAX_IMPORTED_SKINS] {
        assert!(message.contains(&number.to_string()), "{message}");
    }
}

#[test]
fn missing_models_and_non_skin_pack_modules_are_rejected() {
    let bytes = archive(&[
        ("manifest.json", &manifest()),
        ("skins.json", &catalog("geometry.missing", "skin.png")),
        ("skin.png", b"fixture"),
    ]);
    assert!(matches!(
        parse_skin_pack(&bytes),
        Err(SkinImportError::MissingFile)
    ));
    let manifest = serde_json::json!({"modules":[{"type":"resources"}]}).to_string();
    let bytes = archive(&[
        ("manifest.json", manifest.as_bytes()),
        (
            "skins.json",
            &catalog(SkinModel::Classic.geometry(), "skin.png"),
        ),
        ("skin.png", b"fixture"),
    ]);
    assert!(matches!(
        parse_skin_pack(&bytes),
        Err(SkinImportError::Unsupported)
    ));
}

#[test]
fn mixed_pack_builtin_entries_use_the_catalog_and_authored_overrides_stay_custom() {
    let name = "geometry.import.fixture";
    let mut entries: serde_json::Value =
        serde_json::from_slice(&catalog(name, "custom.png")).unwrap();
    entries["skins"].as_array_mut().unwrap().push(serde_json::json!({
        "localization_name":"Classic","texture":"classic.png","geometry":SkinModel::Classic.geometry(),"type":"free"
    }));
    let declarations = entries.to_string();
    let bytes = archive(&[
        ("manifest.json", &manifest()),
        ("skins.json", declarations.as_bytes()),
        ("geometry.json", &geometry(name)),
        ("custom.png", b"fixture"),
        ("classic.png", b"fixture"),
    ]);
    let skins = parse_skin_pack(&bytes).unwrap();
    assert_eq!(skins[0].model, SkinModel::Custom);
    assert_eq!(skins[1].model, SkinModel::Classic);
    assert!(skins[1].geometry.is_none());
    let bytes = archive(&[
        ("manifest.json", &manifest()),
        (
            "skins.json",
            &catalog(SkinModel::Classic.geometry(), "skin.png"),
        ),
        ("geometry.json", &geometry(SkinModel::Classic.geometry())),
        ("skin.png", b"fixture"),
    ]);
    assert_eq!(parse_skin_pack(&bytes).unwrap()[0].model, SkinModel::Custom);
}

/// Makes a strip with a distinct first channel per frame, including transparent pixels.
fn strip(side: u32, frames: u32) -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    image::RgbaImage::from_fn(side, side * frames, |_, y| {
        image::Rgba([(y / side) as u8, 20, 30, 0])
    })
    .write_to(&mut bytes, image::ImageFormat::Png)
    .unwrap();
    bytes.into_inner()
}

/// A wrapped skin pack exercises relative texture lookup and the built-in model fallback.
fn animated(animations: Value, texture: &[u8]) -> Vec<u8> {
    let mut catalog: Value =
        serde_json::from_slice(&catalog(SkinModel::Classic.geometry(), "skin.png")).unwrap();
    catalog["skins"][0]["animations"] = animations;
    archive(&[
        ("pack/manifest.json", &manifest()),
        ("pack/skins.json", catalog.to_string().as_bytes()),
        ("pack/skin.png", &strip(64, 1)),
        ("pack/face.png", texture),
        ("pack/textures/body.png", &strip(128, 2)),
    ])
}

#[test]
fn legacy_animation_charges_the_pack_once_at_the_archive_limit() {
    let model = serde_json::json!({"geometry.fixture":{
        "animationArmsOutFront":true,
        "bones":[{"name":"body","cubes":[{"origin":[0,0,0],"size":[8,8,8],"uv":[0,0]}]}]
    }});
    let bytes = archive(&[
        ("manifest.json", &manifest()),
        ("skins.json", &catalog("geometry.fixture", "skin.png")),
        ("geometry.json", model.to_string().as_bytes()),
        ("skin.png", &strip(64, 1)),
    ]);
    let entry = parse_skin_pack(&bytes).unwrap().pop().unwrap();
    let remaining = entry.animated_pack.unwrap().len();
    let mut reader = SkinPackReader::new(&bytes).unwrap();
    reader.retained = resource_pack::MAX_ARCHIVE_BYTES - remaining;
    reader.next().unwrap().unwrap();
    let mut reader = SkinPackReader::new(&bytes).unwrap();
    reader.retained = resource_pack::MAX_ARCHIVE_BYTES - remaining + 1;
    assert!(matches!(
        reader.next(),
        Some(Err(SkinImportError::TooLarge))
    ));
}

#[test]
fn saved_animated_pack_keeps_uninterpreted_skin_fields() {
    let mut catalog: Value =
        serde_json::from_slice(&catalog(SkinModel::Classic.geometry(), "skin.png")).unwrap();
    let skin = &mut catalog["skins"][0];
    skin["animations"] = serde_json::json!({"move.arms":"animation.fixture"});
    skin["hide_armor"] = true.into();
    skin["enable_attachables"] = false.into();
    skin["held_item_ignores_lighting"] = true.into();
    let bytes = archive(&[
        ("manifest.json", &manifest()),
        ("skins.json", catalog.to_string().as_bytes()),
        ("skin.png", &strip(64, 1)),
    ]);
    let entry = parse_skin_pack(&bytes).unwrap().pop().unwrap();
    let mut zip = ZipArchive::new(Cursor::new(entry.animated_pack.unwrap())).unwrap();
    let saved: Value = serde_json::from_reader(zip.by_name("skins.json").unwrap()).unwrap();
    assert_eq!(saved, catalog);
}

#[test]
fn imported_clip_aliases_and_legacy_model_overrides_reach_the_resource_patch() {
    let mut catalog: Value =
        serde_json::from_slice(&catalog("geometry.fixture", "skin.png")).unwrap();
    catalog["skins"][0]["animations"] = serde_json::json!({
        "move.arms":"animation.fixture", "head":"animation.fixture.head"
    });
    let mut model = serde_json::json!({"geometry.fixture":{
        "animationArmsOutFront":true,
        "bones":[{"name":"body","cubes":[{"origin":[0,0,0],"size":[8,8,8],"uv":[0,0]}]}]
    }});
    for legacy in [true, false] {
        model["geometry.fixture"]["animationArmsOutFront"] = legacy.into();
        let bytes = archive(&[
            ("manifest.json", &manifest()),
            ("skins.json", catalog.to_string().as_bytes()),
            ("geometry.json", model.to_string().as_bytes()),
            ("skin.png", &strip(64, 1)),
        ]);
        let entry = parse_skin_pack(&bytes).unwrap().pop().unwrap();
        let geometry = entry.geometry.unwrap();
        let patch: Value = serde_json::from_str(&geometry.resource_patch).unwrap();
        let clips = &patch["animations"];
        assert_eq!(clips["head"], "animation.fixture.head");
        if legacy {
            assert_eq!(clips["move.arms"], "animation.player.move.arms.zombie");
            assert_eq!(clips["holding"], "animation.player.holding.zombie");
        } else {
            assert_eq!(clips["move.arms"], "animation.fixture");
        }
        assert!(geometry.animations.is_empty());
    }
}

#[test]
fn all_three_texture_slots_keep_their_frames_expression_and_alpha() {
    use render_api::SkinAnimationKind;
    let bytes = animated(
        serde_json::json!([
            {"type":1,"image":"face.png","frames":2.0,"expression_type":1,"image_width":32,"image_height":64},
            {"type":2,"image":"face.png","frames":2,"expression_type":"linear"},
            {"type":3,"image":"textures/body.png","frames":2}
        ]),
        &strip(32, 2),
    );
    let entry = parse_skin_pack(&bytes).unwrap().pop().unwrap();
    let source = entry.geometry.as_ref().unwrap();
    let [head, body, large] = &source.animations[..] else {
        panic!("missing layers")
    };
    assert_eq!(head.kind, SkinAnimationKind::Face);
    assert!(head.blinking);
    assert_eq!((head.width, head.height, head.frames), (32, 64, 2));
    assert_eq!(&head.rgba8[32 * 32 * 4..][..4], &[1, 20, 30, 0]);
    assert_eq!(body.kind, SkinAnimationKind::Body32);
    assert_eq!(large.kind, SkinAnimationKind::Body128);
    assert_eq!((large.width, large.height), (128, 256));
    assert!(!body.blinking && !large.blinking);
    let restored = parse_skin_pack(entry.animated_pack.as_ref().unwrap())
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(restored.geometry, entry.geometry);
    assert_eq!(restored.animated_pack, entry.animated_pack);
}

#[test]
fn invalid_animations_cannot_fall_back_to_a_static_skin() {
    use serde_json::json;
    let png = strip(32, 2);
    let valid = json!({"type":1,"image":"face.png","frames":2});
    for (field, value) in [
        ("image", json!("../face.png")),
        ("image", json!("absent.png")),
        ("image", json!("skins.json")),
        ("image_width", json!(31)),
        ("image_height", json!(32)),
        ("type", json!(0)),
        ("type", json!(4)),
        ("type", json!("unknown")),
        ("expression_type", json!(2)),
        ("expression_type", Value::Null),
        ("image_width", Value::Null),
        ("expression_type", json!("unknown")),
        ("frames", json!(0)),
        ("frames", json!(-1)),
        ("frames", json!(2.25)),
        ("frames", json!(4)),
        ("frames", json!(u32::MAX)),
        ("geometry", json!("geometry.absent")),
    ] {
        let mut descriptor = valid.clone();
        descriptor[field] = value;
        assert!(
            parse_skin_pack(&animated(json!([descriptor]), &png)).is_err(),
            "{field}"
        );
    }
    for metadata in [
        json!({"move":false}),
        json!({"move":""}),
        json!({"animated_face":{"image":"face.png","frames":2,"type":2}}),
        json!([valid, valid]),
        json!([{"image":"face.png","frames":2}]),
        json!([{"type":1,"frames":2}]),
        json!([{"type":1,"image":"face.png"}]),
    ] {
        assert!(parse_skin_pack(&animated(metadata, &png)).is_err());
    }
    for pixels in [vec![0, 1], strip(64, 2), strip(32, 1)] {
        assert!(parse_skin_pack(&animated(json!([valid]), &pixels)).is_err());
    }
    let three = json!([{"type":"head","image":"face.png","frames":3}]);
    assert!(parse_skin_pack(&animated(three, &strip(32, 3))).is_err());
}

#[test]
fn static_entries_keep_their_original_png_and_no_extra_model() {
    for metadata in [Value::Null, serde_json::json!({}), serde_json::json!([])] {
        let entry = parse_skin_pack(&animated(metadata, b"unused"))
            .unwrap()
            .pop()
            .unwrap();
        assert_eq!(entry.model, SkinModel::Classic);
        assert_eq!(entry.png, strip(64, 1));
        assert!(entry.geometry.is_none() && entry.animated_pack.is_none());
    }
}
