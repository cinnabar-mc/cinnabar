use crate::{carriers, fixtures, render};

#[test]
fn tiled_image_capture_covers_the_viewport_with_the_original_checker() {
    let state = fixtures::states()
        .find(|state| state.name == "jsonui-tiled-image")
        .unwrap();
    let png = render::png(state, std::path::Path::new("unused")).unwrap();
    let pixels = image::load_from_memory(&png).unwrap().to_rgba8();
    let colors = [*pixels.get_pixel(0, 0), *pixels.get_pixel(1, 0)];
    assert_ne!(colors[0], colors[1]);
    assert!(colors.iter().all(|pixel| pixel[3] == 255));
    for (x, y, pixel) in pixels.enumerate_pixels() {
        assert_eq!(*pixel, colors[((x + y) % 2) as usize], "checker at {x},{y}");
    }
}

#[test]
fn extreme_tiled_image_capture_covers_every_pixel() {
    let state = fixtures::states()
        .find(|state| state.name == "jsonui-tiled-image-extreme")
        .unwrap();
    let png = render::png(state, std::path::Path::new("unused")).unwrap();
    let pixels = image::load_from_memory(&png).unwrap().to_rgba8();
    assert!(pixels.pixels().all(|pixel| pixel[3] == 255));
}

#[test]
fn every_registered_state_renders_identical_png_bytes() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.local/assets/compiled");
    let mut names = std::collections::HashSet::new();
    for state in fixtures::states() {
        assert!(names.insert(state.name), "duplicate fixture {}", state.name);
        let first = match render::png(state, &dir) {
            Ok(png) => png,
            Err(carriers::Error::Missing(message)) => {
                eprintln!("skipping {}: missing fixture {message}", state.name);
                continue;
            }
            Err(error) => panic!("{}: {error:?}", state.name),
        };
        let second = render::png(state, &dir).unwrap();
        assert_eq!(first, second, "{} PNG bytes changed", state.name);
        let image = image::load_from_memory(&first).unwrap().to_rgba8();
        assert_eq!([image.width(), image.height()], state.size);
        assert!(
            image.pixels().any(|pixel| pixel[3] != 0),
            "{} is blank",
            state.name
        );
    }
}

#[test]
fn absent_and_broken_carriers_have_different_outcomes() {
    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(
        carriers::load(dir.path(), false),
        Err(carriers::Error::Missing(_))
    ));
    std::fs::write(dir.path().join(assets::carriers::FONT.output), b"invalid").unwrap();
    assert!(matches!(
        carriers::load(dir.path(), false),
        Err(carriers::Error::Invalid(_))
    ));
}

#[test]
fn oreui_artwork_requires_an_authenticated_pinned_carrier() {
    use assets::oreui_icons::{
        OREUI_ICONS_SOURCE_MANIFEST, OreUiIcon, OreUiIconFrame, encode_oreui_icons,
    };

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(assets::carriers::OREUI_ICONS.output);
    assert!(matches!(
        carriers::validate_oreui(dir.path()),
        Err(carriers::Error::Missing(_))
    ));
    let icon = OreUiIcon {
        key: "fixture".into(),
        width: 1,
        height: 1,
        frames: vec![OreUiIconFrame {
            millis: 0,
            rgba8: vec![255; 4].into(),
        }],
    };
    let manifest = assets::canonical_source_manifest_sha256(OREUI_ICONS_SOURCE_MANIFEST);
    let valid = encode_oreui_icons(manifest, std::slice::from_ref(&icon)).unwrap();
    std::fs::write(&path, &valid).unwrap();
    carriers::validate_oreui(dir.path()).unwrap();

    let mut damaged = valid;
    *damaged.last_mut().unwrap() ^= 1;
    let unpinned = encode_oreui_icons([0; 32], &[icon]).unwrap();
    for bytes in [b"invalid".to_vec(), damaged, unpinned] {
        std::fs::write(&path, bytes).unwrap();
        let Err(carriers::Error::Invalid(message)) = carriers::validate_oreui(dir.path()) else {
            panic!("broken artwork must fail before the optional loader can supply fallback art");
        };
        assert!(message.contains(assets::carriers::OREUI_ICONS.output));
        assert!(message.contains("make assets"));
    }
}

#[test]
fn snapshot_settings_painter_samples_the_attached_original_artwork() {
    use oreui::menu_screen::{MenuGeometry, MenuInput};
    use ui_engine::engine::screen::{PaintFrame, Screen};

    let font = ui_engine::test_support::fixture_font();
    let solid_page = font.pages().len() as u16;
    let first = solid_page + 1;
    let mut screen = render::oreui_screen(first, oreui::test_support::settings_icon_images());
    let view = fixtures::settings("video_forced_index");
    let size = [1280.0, 720.0];
    let artwork = Default::default();
    let mut nodes = Vec::new();
    let mut layouts = ui::TextLayoutCache::new(4096, 32 * 1024 * 1024);
    let mut scrolls = ui_engine::menu_scroll::MenuScrolls::default();
    for now in [0.0, render::CAPTURE_SECONDS] {
        nodes.clear();
        let mut next = 1;
        let mut frame = PaintFrame {
            layouts: &mut layouts,
            font: &font,
            metrics: ui_engine::text_metrics::TextMetrics::for_viewport(
                size.map(|value| value as u32),
                ui::DpiScale::new(1.0).unwrap(),
                Some(2),
            ),
            solid_page,
            safe_area: ui::SafeArea::ZERO,
            content: size,
            translate: &|_| None,
            language: [0; 3],
            now,
            nodes: &mut nodes,
            next: &mut next,
            renderers: &mut [],
        };
        screen
            .paint(
                MenuInput {
                    view: &view,
                    size,
                    portrait: None,
                    translate: frame.translate,
                    artwork: &artwork,
                    title_artwork: None,
                    scrolls: &mut scrolls,
                    geometry: MenuGeometry::default(),
                },
                &mut frame,
            )
            .unwrap();
        screen
            .take_paint()
            .unwrap()
            .apply_entrance(frame.nodes, size)
            .unwrap();
    }
    let mut tree = ui::UiTree::new(nodes).unwrap();
    tree.layout(
        ui_engine::engine::rect(0.0, 0.0, size[0], size[1]).unwrap(),
        ui::UiScale::default(),
        ui::SafeArea::ZERO,
    )
    .unwrap();
    let list = tree.build_draw_list().unwrap();
    assert!(
        list.batches.iter().any(|batch| batch.texture_page == first),
        "settings icons must sample their registered artwork page"
    );
}

/// Optional bundle failures must remain visible when the standalone tool falls back.
#[test]
fn missing_artwork_carrier_warning_reaches_stderr() {
    const CHILD: &str = "CINNABAR_SNAPSHOT_LOG_TEST";
    if let Some(dir) = std::env::var_os(CHILD) {
        super::init_logging();
        oreui::images::load_optional_oreui_images(std::path::Path::new(&dir));
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "tests::missing_artwork_carrier_warning_reaches_stderr",
            "--nocapture",
        ])
        .env(CHILD, dir.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "child test failed: {output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("shipped artwork unavailable"),
        "the missing carrier warning was lost: {output:?}"
    );
}

#[test]
fn world_tab_snapshots_cover_the_shared_category_catalog() {
    use crate::fixtures::Fixture;
    use launcher::local_worlds::Tab;
    for &tab in Tab::ALL {
        let name = format!(
            "world-create-{}",
            tab.label().to_ascii_lowercase().replace(' ', "-")
        );
        let state = crate::fixtures::states()
            .find(|state| state.name == name)
            .expect("world tab fixture");
        let Fixture::Menu(view) = (state.fixture)() else {
            panic!("world tab menu");
        };
        assert_eq!(view.local.tab, tab);
    }
}

#[test]
fn non_inverted_cursor_capture_leaves_opaque_black_texels_uncovered() {
    for (name, fixed) in [
        ("crosshair-coverage-before", false),
        ("crosshair-coverage", true),
    ] {
        let state = fixtures::states().find(|state| state.name == name).unwrap();
        let bytes = render::png(state, std::path::Path::new("unused")).unwrap();
        let image = image::load_from_memory(&bytes).unwrap().to_rgba8();
        for x in [106, 320, 533] {
            assert_eq!(image.get_pixel(x, 120).0, [255; 4]);
            let background = image.get_pixel(x, 0).0;
            assert_eq!(
                image.get_pixel(x - 40, 80).0,
                if fixed { background } else { [0, 0, 0, 255] }
            );
        }
    }
}

#[test]
fn named_cursor_capture_uses_the_requested_resource_pack() {
    let pack = tempfile::tempdir().unwrap();
    let path = pack
        .path()
        .join(assets::HudTextureRole::Crosshair.source_path());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let [width, height] = assets::HUD_ICONS_SHEET_SIZE;
    image::RgbaImage::from_pixel(width, height, image::Rgba([255u8; 4]))
        .save(path)
        .unwrap();
    let state = fixtures::states()
        .find(|s| s.name == "crosshair-coverage")
        .unwrap();
    let bytes = render::png_at(
        state,
        std::path::Path::new("unused"),
        1.,
        Some(pack.path()),
        &mut render::Capture::default(),
    )
    .unwrap();
    let image = image::load_from_memory(&bytes).unwrap().to_rgba8();
    assert_eq!(
        image.get_pixel(66, 80).0,
        [255; 4],
        "the pack's solid cursor replaces the built-in plus"
    );
}

#[test]
fn coverage_font_expansion_does_not_consume_extra_fixed_texture_capacity() {
    let font = ui_engine::test_support::fixture_font()
        .as_ref()
        .clone()
        .with_coverage_pages();
    let mut pages: Vec<_> = font
        .pages()
        .iter()
        .map(|page| jsonui_editor::raster::Page {
            repeat_content: None,
            width: page.width,
            height: page.height,
            rgba: vec![255; page.width as usize * page.height as usize * 4].into(),
        })
        .collect();
    pages.push(jsonui_editor::raster::Page::white());
    let font_bytes = font
        .pages()
        .iter()
        .map(|page| page.pixels.bytes().len())
        .sum::<usize>();
    assert!(pages.iter().map(|page| page.rgba.len()).sum::<usize>() > font_bytes + 4);
    assert_eq!(carriers::fixed_texture_bytes(&font, &pages), font_bytes + 4);
}

#[test]
fn server_form_exports_the_painted_layout_without_installed_assets() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("form.png");
    let dump = dir.path().join("rects.json");
    let render = || {
        super::run(
            [
                "--state",
                "server_form_parity",
                "--carriers",
                dir.path().to_str().unwrap(),
                "--calibration-font",
                "--dump-rects",
                dump.to_str().unwrap(),
                "--out",
                out.to_str().unwrap(),
            ]
            .into_iter()
            .map(str::to_owned),
        )
        .unwrap();
        (std::fs::read(&out).unwrap(), std::fs::read(&dump).unwrap())
    };
    let first = render();
    assert_eq!(first, render());
    let metadata: serde_json::Value =
        serde_json::from_slice(&std::fs::read(out.with_extension("json")).unwrap()).unwrap();
    assert_eq!(metadata["calibration_font"], true);
    let pixels = image::load_from_memory(&first.0).unwrap().to_rgba8();
    assert_eq!(pixels.get_pixel(0, 0)[3], 0);
    assert!(pixels.pixels().any(|pixel| (1..255).contains(&pixel[3])));
    let rects: Vec<serde_json::Value> = serde_json::from_slice(&first.1).unwrap();
    for (index, node) in rects.iter().enumerate() {
        assert_eq!(node["index"], index);
        assert!(node["control_id"].as_str().is_some_and(|id| !id.is_empty()));
        for field in ["dest", "clip"] {
            for axis in ["x", "y", "w", "h"] {
                assert!(node[field][axis].is_number());
            }
        }
    }
    assert!(
        rects
            .windows(2)
            .all(|pair| pair[0]["layer"].as_i64().unwrap() <= pair[1]["layer"].as_i64().unwrap())
    );
    let count = |name: &str| {
        rects
            .iter()
            .filter(|node| node["control_id"].as_str().unwrap().contains(name))
            .count()
    };
    assert_eq!(count("/frame"), 9);
    assert_eq!(count("/caption"), 2);
    let stripe = rects
        .iter()
        .find(|node| node["control_id"].as_str().unwrap().ends_with("/stripe"))
        .unwrap();
    assert_eq!(stripe["alpha"], 0.5);
    assert!(stripe["dest"]["w"].as_f64().unwrap() > stripe["clip"]["w"].as_f64().unwrap());
    assert!(stripe["dest"]["h"].as_f64().unwrap() > stripe["clip"]["h"].as_f64().unwrap());

    let state = fixtures::states()
        .find(|s| s.name == "server_form_parity")
        .unwrap();
    assert_ne!(render::png(state, dir.path()).unwrap(), first.0);
}

#[test]
fn rectangle_dump_cannot_replace_snapshot_metadata() {
    let result = super::run(
        [
            "--state",
            "server_form_parity",
            "--out",
            "form.png",
            "--dump-rects",
            "./form.json",
        ]
        .into_iter()
        .map(str::to_owned),
    );
    assert!(result.unwrap_err().contains("distinct"));
}
