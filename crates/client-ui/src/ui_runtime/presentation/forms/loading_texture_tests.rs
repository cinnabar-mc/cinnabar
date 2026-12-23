//! Loading-screen texture residency across artwork replacement and pack reloads.

use std::io::Cursor;

use ui::DpiScale;

use super::super::UiPresentationRuntime;
use super::{pack_harness, snapshot};
use crate::ui_runtime::UiRuntime;
use ui::LoadingStage;

mod carrier;

/// Encodes a test texture with a distinctive opaque color.
fn png(size: [u32; 2], color: [u8; 4]) -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(size[0], size[1], image::Rgba(color))
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

/// Builds an overworld loading frame with a fixed animation clock.
fn frame(
    player_runtime: &player_state::PlayerState,
    presentation: &mut UiPresentationRuntime,
) -> render_model::UiRenderInput {
    presentation
        .build(
            player_runtime,
            &UiRuntime::new(1),
            0,
            [1280, 720],
            DpiScale::new(1.0).unwrap(),
        )
        .unwrap()
}

#[test]
fn loading_screen_keeps_artwork_uvs_with_the_pixels_they_address() {
    let player_runtime = player_state::PlayerState::new(1);

    let Some(mut presentation) = pack_harness::engine_presentation() else {
        eprintln!(
            "skipping loading_screen_keeps_artwork_uvs_with_the_pixels_they_address: fixture unavailable; requires installed local carriers (make assets)"
        );
        return;
    };
    let title = ui_engine::textures::TITLE_KEY;
    presentation.set_server_ui_pack(&super::ServerUiPack {
        textures: vec![(format!("{title}.png"), png([900, 300], [220, 20, 30, 255]))],
        ..Default::default()
    });
    presentation.set_loading_stage(Some(LoadingStage::BuildingTerrain));
    let before = snapshot::rasterize(&settled(&player_runtime, &mut presentation));
    let [title_x, title_y] = carrier::center(&presentation);

    // A completed worker atlas is installed while the next frame is being built.
    let path = std::env::temp_dir().join(format!("loading-repack-{}.png", std::process::id()));
    std::fs::write(&path, png([512, 512], [20, 220, 30, 255])).unwrap();
    let mut set = presentation.menu.menu_artwork_set.clone();
    set.paths.push((path.to_string_lossy().into_owned(), 512));
    presentation.menu.menu_artwork_set = set.clone();
    presentation.menu.menu_artwork_loader.request(set);
    presentation.menu.menu_artwork_loader.wait();
    let transition = frame(&player_runtime, &mut presentation);
    snapshot::write(&transition, "artwork-transition");
    let after = snapshot::rasterize(&transition);
    std::fs::remove_file(path).unwrap();
    assert_eq!(
        before.get_pixel(title_x, title_y),
        after.get_pixel(title_x, title_y),
        "the title sampled another artwork's region"
    );
    presentation.set_server_ui_pack(&super::ServerUiPack {
        textures: vec![(format!("{title}.png"), png([900, 300], [20, 30, 220, 255]))],
        ..Default::default()
    });
    let replaced = snapshot::rasterize(&settled(&player_runtime, &mut presentation));
    assert_eq!(
        *replaced.get_pixel(title_x, title_y),
        image::Rgba([20, 30, 220, 255]),
        "same-key pack replacement kept old artwork"
    );
}

/// Waits for the loading backdrop and title, then installs their artwork atlas.
fn settled(
    player_runtime: &player_state::PlayerState,
    presentation: &mut UiPresentationRuntime,
) -> render_model::UiRenderInput {
    test_time::eventually("loading backdrop and title become available", || {
        frame(player_runtime, presentation);
        let engine = presentation.engine.as_ref().unwrap();
        let atlas = engine.textures.lock();
        let backdrop_ready = !atlas.has_image("textures/blocks/dirt")
            || atlas.placement("textures/blocks/dirt").is_some();
        let has_title = atlas.has_image(ui_engine::textures::TITLE_KEY);
        drop(atlas);
        backdrop_ready
            && (!has_title
                || presentation
                    .title_icon(&presentation.menu.menu_artwork.refs)
                    .is_some())
    });
    presentation.finish_menu_artwork();
    frame(player_runtime, presentation)
}

/// Reads the pinned vanilla texture used as the pixel reference.
fn vanilla_image(path: &str) -> image::RgbaImage {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("../.local")
        .join(launcher::install_layout::vanilla_pack_relative());
    image::open(root.join(format!("{path}.png")))
        .unwrap()
        .into_rgba8()
}

#[test]
fn zeqa_loading_pixels_survive_artwork_repacking_and_pack_reload() {
    let player_runtime = player_state::PlayerState::new(1);

    let Some(pack) = pack_harness::env_pack() else {
        eprintln!(
            "skipping zeqa_loading_pixels_survive_artwork_repacking_and_pack_reload: fixture unavailable; requires installed local carriers (make assets)"
        );
        return;
    };
    let mut presentation = pack_harness::engine_presentation().expect("real UI carrier required");
    assert!(
        pack.textures
            .iter()
            .any(|(key, _)| key == &format!("{}.png", ui_engine::textures::TITLE_KEY))
    );
    presentation.set_server_ui_pack(&pack);
    // Only the in-session dimension change keeps the pack's JSON-UI backdrop.
    presentation.set_loading_stage(Some(LoadingStage::ChangingDimension));
    let cold = frame(&player_runtime, &mut presentation);
    let cold_pixels = snapshot::rasterize(&cold);
    assert!(
        cold_pixels.get_pixel(0, 0)[0] > 0,
        "cold frame lost its dirt backdrop"
    );
    let before = settled(&player_runtime, &mut presentation);
    snapshot::write(&before, "zeqa-warm");
    let pixels = snapshot::rasterize(&before);
    let dirt = vanilla_image("textures/blocks/dirt");
    // progress_screen.json:1215-1228: 2x dirt and black alpha 0.5 -> 0.7.
    for (x, y) in [(0, 0), (16, 0), (64, 0), (0, 640)] {
        let texel = dirt.get_pixel((x % 64) / 4, (y % 64) / 4);
        let shade = 0.5 - 0.2 * (y as f32 + 0.5) / 720.0;
        let source = std::array::from_fn(|channel| {
            if channel == 3 {
                255
            } else {
                (f32::from(texel[channel]) * shade).round() as u8
            }
        });
        let expected = snapshot::loading_backdrop_texel(&presentation, source, [x, y]);
        for channel in 0..3 {
            assert!(
                pixels.get_pixel(x, y)[channel].abs_diff(expected[channel]) <= 1,
                "dirt/gradient pixel ({x},{y}): {:?}, expected {expected:?}",
                pixels.get_pixel(x, y)
            );
        }
    }
    let bar_bytes = &pack
        .textures
        .iter()
        .find(|(key, _)| key == "textures/ui/loading_bar.png")
        .unwrap()
        .1;
    let bar = image::load_from_memory(bar_bytes).unwrap().into_rgba8();
    assert!(
        bar.pixels().all(|pixel| pixel[3] == 0),
        "Zeqa hides its loading bar"
    );
    before.validate().unwrap();
    let title_icon = presentation
        .title_icon(&presentation.menu.menu_artwork.refs)
        .expect("the pack title is ready for loading-screen painting");
    carrier::title_bounds(&presentation);
    let title_bytes = &pack
        .textures
        .iter()
        .find(|(key, _)| key == &format!("{}.png", ui_engine::textures::TITLE_KEY))
        .unwrap()
        .1;
    let title = image::load_from_memory(title_bytes).unwrap().into_rgba8();
    assert_eq!(
        title_icon.uv[2..],
        [title.width() as u16, title.height() as u16]
    );
    let page = &before.textures.pages()[usize::from(title_icon.page)];
    for (y, row) in title
        .as_raw()
        .chunks_exact(title.width() as usize * 4)
        .enumerate()
    {
        let at = ((usize::from(title_icon.uv[1]) + y) * page.dimensions()[0] as usize
            + usize::from(title_icon.uv[0]))
            * 4;
        assert_eq!(&page.pixels()[at..at + row.len()], row);
    }
    let path = std::env::temp_dir().join(format!("zeqa-repack-{}.png", std::process::id()));
    std::fs::write(&path, png([512, 512], [20, 220, 30, 255])).unwrap();
    let mut set = presentation.menu.menu_artwork_set.clone();
    set.paths.push((path.to_string_lossy().into_owned(), 512));
    presentation.menu.menu_artwork_set = set.clone();
    presentation.menu.menu_artwork_loader.request(set);
    presentation.menu.menu_artwork_loader.wait();
    let after = frame(&player_runtime, &mut presentation);
    snapshot::write(&after, "zeqa-after");
    assert!(
        pixels == snapshot::rasterize(&after),
        "repacking changed loading-screen pixels"
    );
    presentation.set_server_ui_pack(&pack);
    let reloaded = settled(&player_runtime, &mut presentation);
    assert!(
        pixels == snapshot::rasterize(&reloaded),
        "same pack reload changed loading-screen pixels"
    );
    std::fs::remove_file(path).unwrap();
}

#[test]
fn zeqa_loading_screen_keeps_native_progress_when_the_legacy_bar_is_absent() {
    let player_runtime = player_state::PlayerState::new(1);

    let Some(mut pack) = pack_harness::env_pack() else {
        eprintln!(
            "skipping zeqa_loading_screen_animates_the_vanilla_bar_when_not_overridden: fixture unavailable; requires installed local carriers (make assets)"
        );
        return;
    };
    // This offline variant removes only Zeqa's intentionally transparent image.
    pack.textures
        .retain(|(key, _)| key != "textures/ui/loading_bar.png");
    let mut presentation = pack_harness::engine_presentation().expect("real UI carrier required");
    presentation.set_server_ui_pack(&pack);
    presentation.set_loading_stage(Some(LoadingStage::BuildingTerrain));
    let first = settled(&player_runtime, &mut presentation);
    first.validate().unwrap();
    let animated = presentation
        .build(
            &player_runtime,
            &UiRuntime::new(1),
            100,
            [1280, 720],
            DpiScale::new(1.0).unwrap(),
        )
        .unwrap();
    animated.validate().unwrap();
    assert_ne!(
        first.vertices, animated.vertices,
        "native progress must advance without a legacy sprite"
    );
}
