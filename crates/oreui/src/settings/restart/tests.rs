use super::*;
use crate::{review_tests::paint, test_support::settings_view, test_support::solids};
use launcher::{
    graphics_backend::{Backend, Platform},
    menu::{
        settings_options::{SettingId, layout::VideoTab, restart::RendererState},
        settings_sections::SETTINGS_TABS,
    },
};
use std::{collections::HashMap, sync::Arc};

const NOW_ACTION: MenuAction = MenuAction::SettingsRestart(RestartAction::Now);
const LATER_ACTION: MenuAction = MenuAction::SettingsRestart(RestartAction::Later);

/// `section` with OpenGL chosen after a launch that runs Vulkan.
fn waiting(section: &str, platform: Platform) -> MenuView {
    let mut view = settings_view(section);
    view.settings.renderer.launch = Some(RendererState::new(Backend::Vulkan, None, 0, false));
    let options = Arc::make_mut(&mut view.settings_options);
    options.set_platform(platform);
    options.set(SettingId::GraphicsApi.index(), Backend::Gl as i32 + 1);
    view
}

/// The presses, scroll areas and nodes of the whole Settings screen.
fn screen(
    view: &MenuView,
    size: [f32; 2],
) -> (
    Vec<ui_engine::scroll::ScrollArea>,
    Vec<(MenuAction, ui::UiRect)>,
    Vec<ui::UiNode>,
) {
    paint(HashMap::new(), |canvas| {
        super::super::draw(canvas, view, size, &|_| None, None, &mut Default::default()).unwrap();
    })
}

fn bounds(hits: &[(MenuAction, ui::UiRect)], action: MenuAction) -> Option<ui::UiRect> {
    hits.iter()
        .find_map(|(hit, bounds)| (*hit == action).then_some(*bounds))
}

#[test]
fn every_settings_tab_offers_the_restart_below_its_page() {
    for size in [[1280.0, 720.0], [640.0, 360.0], [360.0, 240.0]] {
        for (section, _) in SETTINGS_TABS {
            let (_, hits, _) = screen(&waiting(section, Platform::Windows), size);
            for action in [NOW_ACTION, LATER_ACTION] {
                let button = bounds(&hits, action)
                    .unwrap_or_else(|| panic!("{section} at {size:?} lacks {action:?}"));
                assert!(button.max().x() <= size[0] && button.max().y() <= size[1]);
                for (other, page) in &hits {
                    assert!(
                        *other == NOW_ACTION
                            || *other == LATER_ACTION
                            || page.max().y() <= button.min().y()
                            || page.max().x() <= button.min().x(),
                        "{section}: {other:?} reaches under {action:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn an_answered_change_hides_the_bar_and_keeps_the_dots() {
    let mut view = waiting("video_forced_index", Platform::Windows);
    view.settings.video_tab = VideoTab::Overview;
    let size = [1280.0, 1600.0];
    let dots = |view: &MenuView| {
        let (_, _, nodes) = screen(view, size);
        solids(&nodes)
            .iter()
            .filter(|([left, top, right, bottom], color)| {
                *color == theme::CAUTION_TINT && ((right - left) - (bottom - top)).abs() < 0.01
            })
            .count()
    };
    let shown = dots(&view);
    let pending = view.pending_restart().unwrap();
    view.settings.renderer.answered = Some(pending.revision);
    let (_, hits, _) = screen(&view, size);
    assert_eq!(bounds(&hits, NOW_ACTION), None);
    assert_eq!(bounds(&hits, LATER_ACTION), None);
    assert_eq!(dots(&view), 2, "Video in the sidebar and its Display tab");
    assert!(shown >= 2);
    Arc::make_mut(&mut view.settings_options).set(SettingId::GraphicsApi.index(), 0);
    assert_eq!(dots(&view), 0);
}

/// Mobile systems do not let an app start itself again.
#[test]
fn mobile_asks_the_player_to_reopen_the_app() {
    let view = waiting("video_forced_index", Platform::Android);
    let (_, hits, nodes) = screen(&view, [1280.0, 720.0]);
    assert_eq!(bounds(&hits, NOW_ACTION), None);
    assert!(bounds(&hits, LATER_ACTION).is_some());
    let reopen: String = REOPEN.split_whitespace().collect();
    assert!(nodes.iter().any(|node| matches!(
        node.visual(),
        ui::UiVisual::Text { layout, .. } if layout
            .glyphs()
            .iter()
            .map(|glyph| glyph.codepoint)
            .filter(|glyph| !glyph.is_whitespace())
            .collect::<String>()
            .contains(&reopen)
    )));
}
