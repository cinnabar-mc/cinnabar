//! The launcher's play flow against fixture service data (Realms, friends, featured servers,
//! pings, saved servers). Skips without the gitignored carrier.

use ui::{DpiScale, UiVisual};

use super::pack_harness::engine_presentation;
use crate::ui_runtime::UiRuntime;
use launcher::menu::MenuAction;
use launcher::menu::MenuScreen;
use launcher::menu::server_list::{ServerGroup, ServerRow};

// The connecting screen advances the installed loader without rebuilding text
// layouts or moving the status card.
#[test]
fn the_connecting_loader_animates_over_its_cached_layout() {
    let player_runtime = player_state::PlayerState::new(1);

    let Some(mut presentation) = engine_presentation() else {
        eprintln!(
            "skipping the_connecting_loader_animates_over_its_cached_layout: fixture unavailable; requires installed local carriers (make assets)"
        );
        return;
    };
    let Some(images) =
        oreui::images::load_optional_oreui_images(&oreui::images::checkout_compiled_dir())
            .filter(|images| !images.loading_frames.is_empty())
    else {
        eprintln!(
            "skipping the_connecting_loader_animates_over_its_cached_layout: fixture unavailable; requires the installed OreUI loading animation"
        );
        return;
    };
    let mut elapsed = 0_u64;
    let frames: Vec<_> = images
        .loading_frames
        .iter()
        .filter_map(|(key, millis)| {
            let start = elapsed;
            elapsed += u64::from(*millis);
            (*millis > 0).then(|| (start + u64::from(*millis) / 2, images.sprites[key]))
        })
        .collect();
    let first_frame = frames
        .first()
        .expect("installed loading animation has positive frame durations");
    let first_sprite = first_frame.1;
    let later_frame = frames
        .iter()
        .find(|(_, sprite)| *sprite != first_sprite)
        .expect("installed loading animation has distinct frames");
    let page = presentation.images.textures.dynamic_start() as u16;
    presentation.enable_oreui_originals(images).unwrap();
    let mut view = launcher::menu::MenuView::new(true, "Test".into());
    view.connecting = true;
    view.message = Some("Connecting...".to_owned());
    let runtime = UiRuntime::new(1);
    let dpi = DpiScale::new(1.0).unwrap();
    let frame = |presentation: &mut super::super::UiPresentationRuntime, now_millis| {
        presentation.set_menu_view(Some(view.clone()));
        presentation
            .build(&player_runtime, &runtime, now_millis, [1280, 720], dpi)
            .unwrap()
    };
    frame(&mut presentation, 0);
    let cycle_start = (1_000 / elapsed + 1) * elapsed;
    let loader_bounds = |presentation: &super::super::UiPresentationRuntime,
                         sprite: oreui::images::OreUiSprite| {
        super::pack_harness::menu_nodes(presentation)
            .iter()
            .find_map(|node| match node.visual() {
                UiVisual::Sprite {
                    texture_page, uv, ..
                } if *texture_page == page + sprite.page && *uv == sprite.bounds => {
                    Some(node.bounds())
                }
                _ => None,
            })
            .expect("the selected installed loader frame is painted")
    };
    let text_layouts = |presentation: &super::super::UiPresentationRuntime| {
        super::pack_harness::menu_nodes(presentation)
            .iter()
            .filter_map(|node| match node.visual() {
                UiVisual::Text { layout, .. } => Some(layout.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let first = frame(&mut presentation, cycle_start + first_frame.0);
    let first_bounds = loader_bounds(&presentation, first_sprite);
    let first_text = text_layouts(&presentation);
    let later = frame(&mut presentation, cycle_start + later_frame.0);
    assert_eq!(first_bounds, loader_bounds(&presentation, later_frame.1));
    let later_text = text_layouts(&presentation);
    assert!(!first_text.is_empty());
    assert_eq!(first_text.len(), later_text.len());
    assert!(
        first_text
            .iter()
            .zip(&later_text)
            .all(|(first, later)| std::sync::Arc::ptr_eq(first, later)),
        "loader animation reuses unchanged text layouts"
    );
    let positions = |input: &render_model::UiRenderInput| {
        input
            .vertices
            .iter()
            .map(|vertex| vertex.position)
            .collect::<Vec<_>>()
    };
    let uvs = |input: &render_model::UiRenderInput| {
        input
            .vertices
            .iter()
            .map(|vertex| vertex.uv)
            .collect::<Vec<_>>()
    };
    assert_eq!(positions(&first), positions(&later), "one layout");
    let pages = |input: &render_model::UiRenderInput| {
        input
            .batches
            .iter()
            .map(|batch| batch.texture_page)
            .collect::<Vec<_>>()
    };
    assert_ne!(
        (uvs(&first), pages(&first)),
        (uvs(&later), pages(&later)),
        "another frame of the installed loader"
    );
}

// The disconnect screen words the failure as vanilla does and offers OK, which
// leaves it for the menu.
#[test]
fn the_disconnect_screen_has_a_way_back() {
    let player_runtime = player_state::PlayerState::new(1);

    let Some(mut presentation) = engine_presentation() else {
        eprintln!(
            "skipping the_disconnect_screen_has_a_way_back: fixture unavailable; requires installed local carriers (make assets)"
        );
        return;
    };
    let dir = std::env::temp_dir().join("cinnabar-play-flow-art");
    std::fs::create_dir_all(&dir).unwrap();
    let mut view = fixture_view(&dir);
    view.screen = MenuScreen::Play;
    view.disconnect_message =
        Some("network session failed: Bedrock session failed: Connection closed".to_owned());
    snapshot(&player_runtime, &view, "flow-disconnect");
    presentation.set_menu_view(Some(view));
    let runtime = UiRuntime::new(1);
    let dpi = DpiScale::new(1.0).unwrap();
    let metrics = ui_engine::text_metrics::TextMetrics::for_viewport([1280, 720], dpi, None);
    let mut nodes = Vec::new();
    let mut next = 1;
    let hits = presentation
        .append_menu(&runtime, &mut nodes, &mut next, metrics, 1280.0, 720.0)
        .unwrap();
    assert!(
        hits.iter()
            .any(|(action, _)| *action == launcher::menu::MenuAction::DismissDialog),
        "{hits:?}"
    );
    let texts = super::pack_harness::drawn_texts(&nodes);
    assert!(
        !texts.iter().any(|text| text.contains("session failed")),
        "the raw chain stays in the log: {texts:?}"
    );
}

// An overflowing server list scrolls under the wheel, bringing hidden rows into reach.
#[test]
fn the_server_list_scrolls_under_the_wheel() {
    let player_runtime = player_state::PlayerState::new(1);

    let Some(mut presentation) = engine_presentation() else {
        eprintln!(
            "skipping the_server_list_scrolls_under_the_wheel: fixture unavailable; requires installed local carriers (make assets)"
        );
        return;
    };
    let dir = std::env::temp_dir().join("cinnabar-play-flow-art");
    std::fs::create_dir_all(&dir).unwrap();
    let mut view = fixture_view(&dir);
    view.screen = MenuScreen::Servers;
    view.featured = (0..20)
        .map(|index| {
            let address = format!("s{index}.example.net:19132");
            server(
                &format!("Server {index}"),
                &address,
                "Minigames",
                String::new(),
            )
        })
        .collect();
    let runtime = UiRuntime::new(1);
    let dpi = DpiScale::new(1.0).unwrap();
    let frame = |presentation: &mut super::super::UiPresentationRuntime, millis| {
        presentation.set_menu_view(Some(view.clone()));
        let input = presentation
            .build(&player_runtime, &runtime, millis, [1280, 720], dpi)
            .unwrap();
        (presentation.menu.menu_hit_targets.clone(), input)
    };
    let row = |hits: &[(MenuAction, ui::UiRect)], index| {
        hits.iter()
            .find(|(action, _)| {
                *action == MenuAction::SelectServer(ServerRow::new(ServerGroup::Featured, index))
            })
            .map(|(_, bounds)| *bounds)
    };
    let (before, input) = frame(&mut presentation, 0);
    super::snapshot::write(&input, "flow-servers-top");
    assert!(
        row(&before, 19).is_none(),
        "the last row starts below the fold"
    );
    let first = row(&before, 0).unwrap().min();
    let point = ui::UiPoint::new(first.x() + 4.0, first.y() + 4.0).unwrap();
    assert!(presentation.scroll_menu(point, -100.0, false));
    let (start, _) = frame(&mut presentation, 0);
    assert!(
        row(&start, 19).is_none(),
        "wheel input starts a transition instead of jumping"
    );
    let (after, input) = frame(&mut presentation, 200);
    super::snapshot::write(&input, "flow-servers-scrolled");
    assert!(row(&after, 19).is_some(), "the last row scrolled into view");
    assert!(row(&after, 0).is_none(), "the first row scrolled out");
}

// The settings panes take the wheel like the server list.
#[test]
fn the_settings_panes_take_the_wheel() {
    let player_runtime = player_state::PlayerState::new(1);

    let Some(mut presentation) = engine_presentation() else {
        eprintln!(
            "skipping the_settings_panes_take_the_wheel: fixture unavailable; requires installed local carriers (make assets)"
        );
        return;
    };
    let dir = std::env::temp_dir().join("cinnabar-play-flow-art");
    std::fs::create_dir_all(&dir).unwrap();
    let mut view = fixture_view(&dir);
    view.screen = MenuScreen::Settings;
    let runtime = UiRuntime::new(1);
    let dpi = DpiScale::new(1.0).unwrap();
    presentation.set_menu_view(Some(view.clone()));
    presentation
        .build(&player_runtime, &runtime, 0, [1280, 720], dpi)
        .unwrap();
    let left = ui::UiPoint::new(200.0, 400.0).unwrap();
    assert!(presentation.scroll_menu(left, -40.0, false));
    presentation.set_menu_view(Some(view));
    let input = presentation
        .build(&player_runtime, &runtime, 0, [1280, 720], dpi)
        .unwrap();
    super::snapshot::write(&input, "flow-settings-scrolled");
}

#[test]
fn review_artwork_fixtures_are_immutable_across_calls() {
    let dir = std::env::temp_dir().join(format!(
        "cinnabar-art-fixture-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let first = art(&dir, "same", [8, 8], [100, 0, 0]);
    let expected = std::fs::read(&first).unwrap();
    let second = art(&dir, "same", [8, 8], [0, 100, 0]);
    assert_ne!(first, second);
    assert_eq!(std::fs::read(first).unwrap(), expected);
    std::fs::remove_dir_all(dir).unwrap();
}

pub(super) use crate::test_support::snapshot_menu as snapshot;

pub(super) use crate::test_support::fixture_view;
use crate::test_support::play_flow::{art, server};
