//! Pause keeps full-height actions and a clear character area in short windows.

use super::*;
use crate::{review_tests::paint, theme::GUI_PIXELS_PER_REM};
use ui_engine::text_metrics::TextMetrics;

#[test]
fn pause_scales_actions_together_at_the_window_minimum() {
    for size in [ui::MIN_WINDOW_LOGICAL_SIZE, [480.0, 270.0], [1000.0, 560.0]] {
        let metrics = TextMetrics::for_viewport(
            size.map(|value| value as u32),
            ui::DpiScale::new(1.0).unwrap(),
            Some(2),
        );
        let rem = metrics.scale.get() * ui::FONT_DESIGN_PIXEL_TEXELS as f32 * GUI_PIXELS_PER_REM;
        let view = MenuView::new(true, "Fixture".into());
        let mut preview = None;
        let (_, hits, _) = paint(Default::default(), |c| {
            c.metrics = metrics;
            c.rem = rem;
            c.title_artwork = Some(ui::IconRef {
                color_mask: None,
                page: 18,
                uv: [0, 0, 400, 80],
                glint: false,
            });
            preview = draw(c, &view, size, &|_| None).unwrap();
            assert_eq!(c.rem, rem);
            assert_eq!(c.metrics.scale, metrics.scale);
        });
        let compact = preview.is_none();
        let margin = (rem * 2.4).min(size[0] * 0.04).min(size[1] * 0.025);
        let scale =
            ((size[1] - margin * 2.0) / (rem * minimum_height(compact, true, false))).min(1.0);
        for action in [
            MenuAction::PauseResume,
            MenuAction::PauseSettings,
            MenuAction::Navigate(MenuScreen::Friends),
            MenuAction::PauseDisconnect,
            MenuAction::Navigate(MenuScreen::DressingRoom),
        ] {
            let bounds = hits.iter().find(|(found, _)| *found == action).unwrap().1;
            assert!(
                (bounds.height() - rem * scale * ACTION_HEIGHT).abs() < 0.001,
                "{action:?} must share the group scale at {size:?}"
            );
            assert!(bounds.min().x() >= 0.0 && bounds.max().x() <= size[0]);
            assert!(bounds.min().y() >= 0.0 && bounds.max().y() <= size[1]);
        }
        if let Some(preview) = preview {
            assert!(preview.control[3] > preview.control[1]);
            let wardrobe = hits
                .iter()
                .find(|(action, _)| *action == MenuAction::Navigate(MenuScreen::DressingRoom))
                .unwrap()
                .1;
            assert!(preview.control[3] < wardrobe.min().y());
        }
    }
}

#[test]
fn recording_keeps_social_and_save_reachable_in_compact_and_wide_layouts() {
    let mut view = MenuView::new(true, "Fixture".into());
    std::sync::Arc::make_mut(&mut view.settings_options).set(SettingId::RecordReplays.index(), 1);
    for size in [ui::MIN_WINDOW_LOGICAL_SIZE, [480.0, 270.0], [1280.0, 720.0]] {
        let (_, hits, _) = paint(Default::default(), |c| {
            draw(c, &view, size, &|_| None).unwrap();
        });
        let mut bottom = 0.0;
        for action in [
            MenuAction::PauseResume,
            MenuAction::PauseSettings,
            MenuAction::Navigate(MenuScreen::Friends),
            MenuAction::Replays(launcher::replays::Action::SaveRecent),
            MenuAction::PauseDisconnect,
        ] {
            let bounds = hits.iter().find(|(found, _)| *found == action).unwrap().1;
            assert!(bounds.min().y() >= bottom && bounds.height() > 0.0);
            assert!(bounds.min().x() >= 0.0 && bounds.max().x() <= size[0]);
            bottom = bounds.max().y();
        }
        assert!(bottom <= size[1]);
    }
}

#[test]
fn pause_keeps_existing_geometry_at_short_desktop_and_normal_sizes() {
    let view = MenuView::new(true, "Fixture".into());
    for size in [[1000.0, 560.0], [1920.0, 1080.0]] {
        let (_, hits, _) = paint(Default::default(), |c| {
            c.title_artwork = Some(ui::IconRef {
                color_mask: None,
                page: 18,
                uv: [0, 0, 400, 80],
                glint: false,
            });
            draw(c, &view, size, &|_| None).unwrap();
        });
        let resume = hits
            .iter()
            .find(|(action, _)| *action == MenuAction::PauseResume)
            .unwrap()
            .1;
        assert!((resume.min().x() - ((size[0] - 780.0) * 0.5 + 24.0)).abs() < 0.001);
        assert!((resume.min().y() - ((size[1] - 496.0) * 0.5 + 236.0)).abs() < 0.001);
        assert!((resume.height() - 48.0).abs() < 0.001);
    }
}

#[test]
fn pause_compact_layout_preserves_actions_without_manual_input_toggle() {
    let mut view = MenuView::new(true, "Fixture".into());
    view.touch_available = true;
    let (_, hits, _) = paint(Default::default(), |c| {
        draw(c, &view, [480.0, 320.0], &|_| None).unwrap();
    });
    assert!(
        hits.iter()
            .any(|(action, _)| *action == MenuAction::PauseResume),
        "Compact pause menu must preserve Resume"
    );
    assert!(
        hits.iter()
            .any(|(action, _)| *action == MenuAction::PauseSettings),
        "Compact pause menu must preserve Settings"
    );
    assert!(
        hits.iter()
            .any(|(action, _)| *action == MenuAction::Navigate(MenuScreen::DressingRoom)),
        "Compact pause menu must preserve Dressing Room"
    );
    assert!(
        hits.iter()
            .any(|(action, _)| *action == MenuAction::PauseDisconnect),
        "Compact pause menu must preserve Save & Quit"
    );
}

/// An invite that arrives during play shows on the button that opens it, while signed in.
#[test]
fn the_social_button_counts_pending_invites() {
    let mut view = MenuView::new(true, "Fixture".into());
    view.auth_state = launcher::menu::auth::AuthState::Authenticated;
    let label = |view: &MenuView| {
        let (_, hits, nodes) = paint(Default::default(), |c| {
            draw(c, view, [1280.0, 720.0], &|_| None).unwrap();
        });
        let social = MenuAction::Navigate(MenuScreen::Friends);
        let bounds = hits.iter().find(|(found, _)| *found == social).unwrap().1;
        crate::destructive_tests::label(&nodes, bounds)
    };
    assert_eq!(label(&view), "CinnabarSocial");
    std::sync::Arc::make_mut(&mut view.social).invites =
        vec![launcher::menu::social::WorldInvite {
            id: 1,
            gamertag: "Sender".into(),
            xuid: String::new(),
            expires: None,
        }];
    assert_eq!(label(&view), "CinnabarSocial(1)");
    view.auth_state = launcher::menu::auth::AuthState::SignedOut;
    assert_eq!(label(&view), "CinnabarSocial");
}
