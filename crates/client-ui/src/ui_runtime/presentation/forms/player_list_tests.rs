//! The held roster draws, follows roster changes and hides behind chat.

use std::sync::Arc;

use crate::test_support::mini_hud_presentation;
use crate::ui_runtime::UiRuntime;
use crate::ui_runtime::presentation::UiPresentationRuntime;
use ui::DpiScale;

fn names(count: usize) -> Vec<(Arc<str>, Arc<str>, [u8; 16])> {
    (0..count)
        .map(|index| {
            (
                Arc::from(format!("Player{index:02}")),
                Arc::from(""),
                [0; 16],
            )
        })
        .collect()
}

/// Builds until the badge images, which decode in the background, are drawn and nothing is left to
/// load: the third build.
fn settled(
    presentation: &mut UiPresentationRuntime,
    player: &player_state::PlayerState,
    runtime: &UiRuntime,
    now: u64,
) -> render_model::UiRenderInput {
    let [.., input] = [(); 3].map(|()| {
        let input = presentation.build(
            player,
            runtime,
            now,
            [1280, 720],
            DpiScale::new(1.0).unwrap(),
        );
        let engine = presentation.engine.as_deref().unwrap();
        test_time::eventually("badge image", || !engine.image_work_in_flight());
        input.unwrap()
    });
    input
}

/// The held list redraws for a contributor's sparkle without a new layout, and holds between them.
#[test]
fn a_contributors_badge_sparkles_without_laying_out_again() {
    use ui_screens::contributor_badge::{STEP_MILLIS, next_change};
    let mut presentation = mini_hud_presentation();
    let player = player_state::PlayerState::new(1);
    let mut runtime = UiRuntime::new(1);
    let roster = &mut runtime.session.player_roster;
    roster.set_entries(vec![("Player00".into(), "11".into(), [0; 16])]);
    let reported = Arc::new(std::collections::HashSet::from(["11".to_owned()]));
    roster.set_cinnabar(Arc::clone(&reported));
    runtime.set_player_list_held(true);
    let mut frame = |runtime: &UiRuntime, now| {
        let input = settled(&mut presentation, &player, runtime, now);
        let holds = presentation.time.clock.clone();
        let passes = presentation.screens.player_list.as_ref().unwrap().passes();
        (input.vertices, holds, passes)
    };
    let rest = 1_000;
    let sparkle = next_change(rest / STEP_MILLIS) * STEP_MILLIS;
    let (gem, holds, _) = frame(&runtime, rest);
    assert!(holds.holds_at(sparkle), "a plain gem waits for no sparkle");
    runtime.session.player_roster.set_contributors(reported);
    let (own, holds, passes) = frame(&runtime, rest);
    assert_ne!(own, gem);
    assert!(holds.holds_at(sparkle - 1) && !holds.holds_at(sparkle));
    let (lit, holds, sparkled) = frame(&runtime, sparkle);
    assert_ne!(lit, own);
    assert_eq!(sparkled, passes);
    assert!(!holds.holds_at(sparkle + STEP_MILLIS));
}

/// Only contributors among the rows the list draws make it redraw for a sparkle.
#[test]
fn a_contributor_the_list_leaves_out_schedules_no_sparkle() {
    use ui_screens::contributor_badge::{STEP_MILLIS, next_change};
    let mut presentation = mini_hud_presentation();
    let player = player_state::PlayerState::new(1);
    let mut runtime = UiRuntime::new(1);
    let mut entries = names(81);
    entries[79].1 = "79".into();
    entries[80].1 = "80".into();
    let roster = &mut runtime.session.player_roster;
    roster.set_entries(entries);
    roster.set_cinnabar(Arc::new(["79", "80"].map(str::to_owned).into()));
    runtime.set_player_list_held(true);
    let rest = 1_000;
    let sparkle = next_change(rest / STEP_MILLIS) * STEP_MILLIS;
    let mut waits = |xuid: &str| {
        let roster = &mut runtime.session.player_roster;
        roster.set_contributors(Arc::new([xuid.to_owned()].into()));
        settled(&mut presentation, &player, &runtime, rest);
        let clock = &presentation.time.clock;
        assert!(clock.holds_at(sparkle - 1), "nothing else redraws");
        !clock.holds_at(sparkle)
    };
    assert!(waits("79"), "the last drawn row sparkles");
    assert!(!waits("80"), "a row past the list has no badge to redraw");
}

#[test]
fn hold_release_roster_changes_and_chat_focus_drive_the_rendered_overlay() {
    let mut presentation = mini_hud_presentation();
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = UiRuntime::new(1);
    runtime.session.player_roster.set_entries(names(2));
    runtime
        .session
        .player_roster
        .set_level_name("Example World".into());
    let frame = |presentation: &mut UiPresentationRuntime,
                 player: &player_state::PlayerState,
                 runtime: &UiRuntime| {
        presentation
            .build(player, runtime, 0, [1280, 720], DpiScale::new(1.0).unwrap())
            .unwrap()
    };
    let hidden = frame(&mut presentation, &player, &runtime);
    runtime.set_player_list_held(true);
    let shown = frame(&mut presentation, &player, &runtime);
    assert_ne!(hidden.vertices, shown.vertices);
    assert_eq!(shown, frame(&mut presentation, &player, &runtime));
    assert_eq!(
        presentation.screens.player_list.as_ref().unwrap().passes(),
        1
    );
    runtime
        .session
        .player_roster
        .set_level_name("New World".into());
    let renamed = frame(&mut presentation, &player, &runtime);
    assert_ne!(shown.vertices, renamed.vertices);
    runtime.session.player_roster.set_entries(names(3));
    let changed = frame(&mut presentation, &player, &runtime);
    assert_ne!(shown.vertices, changed.vertices);
    runtime.set_player_list_held(false);
    let released = frame(&mut presentation, &player, &runtime);
    assert_eq!(hidden.vertices, released.vertices);
    assert_eq!(hidden.indices, released.indices);
    runtime.set_player_list_held(true);
    runtime.open_chat(&mut player);
    let passes = presentation.screens.player_list.as_ref().unwrap().passes();
    frame(&mut presentation, &player, &runtime);
    assert_eq!(
        presentation.screens.player_list.as_ref().unwrap().passes(),
        passes
    );
    runtime.begin_session(2);
    assert!(!runtime.player_list_held());
    assert!(runtime.session.player_roster.level_name().is_empty());
    assert!(runtime.known_player_names().is_empty());
    frame(&mut presentation, &player, &runtime);
    assert!(presentation.screens.player_list.is_none());
}

#[test]
fn touch_toggle_survives_keyboard_release_and_resets_with_the_session() {
    let mut runtime = UiRuntime::new(1);
    runtime.toggle_touch_player_list();
    runtime.set_player_list_held(false);
    assert!(runtime.player_list_held());
    runtime.toggle_touch_player_list();
    assert!(!runtime.player_list_held());
    runtime.set_player_list_held(true);
    runtime.toggle_touch_player_list();
    runtime.toggle_touch_player_list();
    assert!(runtime.player_list_held());
    runtime.set_player_list_held(false);
    assert!(!runtime.player_list_held());
    runtime.toggle_touch_player_list();
    runtime.begin_session(2);
    assert!(!runtime.player_list_held());
}

#[test]
fn touch_roster_heading_stays_below_utility_buttons_on_first_paint() {
    for size in [[1280, 720], [1080, 1920]] {
        let mut presentation = mini_hud_presentation();
        let safe = ui::SafeArea::new(12., 8., 14., 6.).unwrap();
        presentation.set_safe_area(safe);
        presentation.enable_touch_controls(true);
        let mut runtime = UiRuntime::new(1);
        runtime.session.player_roster.set_entries(names(8));
        runtime
            .session
            .player_roster
            .set_level_name("Example World".into());
        runtime.toggle_touch_player_list();
        let dpi = DpiScale::new(1.).unwrap();
        presentation
            .build(&player_state::PlayerState::new(1), &runtime, 0, size, dpi)
            .unwrap();
        let scale = ui_engine::text_metrics::TextMetrics::for_viewport(size, dpi, None).gui_scale;
        let chat = presentation
            .gameplay_touch_region(
                [
                    (safe.left() + (size[0] as f32 - safe.left() - safe.right()) / 2.)
                        / size[0] as f32,
                    (safe.top() + 12. * scale) / size[1] as f32,
                ],
                size.map(|v| v as f32),
            )
            .expect("chat button is reachable");
        assert_eq!(chat.hit_id, semantic_input::touch::CHAT);
        let nodes = &presentation.publication.last_frame.as_ref().unwrap().nodes;
        let mut tree = ui::UiTree::new(nodes.clone()).unwrap();
        let viewport = ui::UiRect::new(
            ui::UiPoint::new(0., 0.).unwrap(),
            ui::UiPoint::new(size[0] as f32, size[1] as f32).unwrap(),
        )
        .unwrap();
        let laid = tree.layout(viewport, ui::UiScale::default(), safe).unwrap();
        let text_top = nodes
            .iter()
            .filter(|node| matches!(node.visual(), ui::UiVisual::Text { .. }))
            .map(|node| laid.bounds(node.id()).unwrap().min().y())
            .min_by(f32::total_cmp)
            .expect("roster has text");
        assert!(
            text_top >= chat.bounds.max[1] * size[1] as f32,
            "roster text at {text_top} overlaps the touch utility row"
        );
    }
}

#[test]
fn saved_utility_positions_leave_a_visible_clear_roster_region() {
    for size in [[1280, 720], [1080, 1920]] {
        let mut presentation = mini_hud_presentation();
        let safe = ui::SafeArea::new(12., 8., 14., 6.).unwrap();
        presentation.set_safe_area(safe);
        presentation.enable_touch_controls(true);
        let mut runtime = UiRuntime::new(1);
        runtime.session.player_roster.set_entries(names(80));
        runtime.toggle_touch_player_list();
        let dpi = DpiScale::new(1.).unwrap();
        for at in [0.12, 0.95, 0.2] {
            presentation.screens.touch.saved.set("chat", [0.5, at]);
            presentation
                .build(&player_state::PlayerState::new(1), &runtime, 0, size, dpi)
                .unwrap();
            let scale =
                ui_engine::text_metrics::TextMetrics::for_viewport(size, dpi, None).gui_scale;
            let height = size[1] as f32 - safe.top() - safe.bottom();
            let chat_top = safe.top() + at * (height - 18. * scale);
            let chat = presentation
                .gameplay_touch_region(
                    [
                        (safe.left() + (size[0] as f32 - safe.left() - safe.right()) / 2.)
                            / size[0] as f32,
                        (chat_top + 9. * scale) / size[1] as f32,
                    ],
                    size.map(|v| v as f32),
                )
                .unwrap();
            assert_eq!(chat.hit_id, semantic_input::touch::CHAT);
            let nodes = &presentation.publication.last_frame.as_ref().unwrap().nodes;
            let mut tree = ui::UiTree::new(nodes.clone()).unwrap();
            let viewport = ui::UiRect::new(
                ui::UiPoint::new(0., 0.).unwrap(),
                ui::UiPoint::new(size[0] as f32, size[1] as f32).unwrap(),
            )
            .unwrap();
            let laid = tree.layout(viewport, ui::UiScale::default(), safe).unwrap();
            for node in nodes
                .iter()
                .filter(|node| matches!(node.visual(), ui::UiVisual::Text { .. }))
            {
                let bounds = laid.bounds(node.id()).unwrap();
                assert!(
                    bounds.max().y() <= chat.bounds.min[1] * size[1] as f32
                        || bounds.min().y() >= chat.bounds.max[1] * size[1] as f32,
                    "roster overlaps saved chat position {at}"
                );
                assert!(
                    bounds.min().y() >= safe.top()
                        && bounds.max().y() <= size[1] as f32 - safe.bottom()
                );
            }
        }
    }
}
