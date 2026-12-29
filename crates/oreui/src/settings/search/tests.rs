//! Search regressions use the production painter and real menu actions.

use super::*;
use crate::test_support::settings_view;
use launcher::menu::settings_options::{KEY_BINDINGS, SettingId, SettingsOptions};
use std::collections::HashMap;

/// Paints a full settings screen with translated labels, retaining all published controls.
fn actions(query: &str, translate: Translate<'_>) -> Vec<MenuAction> {
    let mut view = settings_view("accessibility_forced_index");
    view.touch_input = true;
    view.settings_query = query.to_owned();
    rendered_actions(&view, translate)
}

fn rendered_actions(view: &MenuView, translate: Translate<'_>) -> Vec<MenuAction> {
    let (_, hits, _) = crate::review_tests::paint(HashMap::new(), |canvas| {
        super::super::draw(
            canvas,
            view,
            [1280.0, 20000.0],
            translate,
            None,
            &mut Default::default(),
        )
        .unwrap();
    });
    hits.into_iter().map(|(action, _)| action).collect()
}

/// Lists the search links offered for a query, in displayed order.
fn located(view: &mut MenuView, query: &str) -> Vec<(SettingPanel, SettingId)> {
    view.settings_query = query.to_owned();
    rendered_actions(view, &|_| None)
        .into_iter()
        .filter_map(|action| match action {
            MenuAction::SettingsLocate(panel, id) => Some((panel, id)),
            _ => None,
        })
        .collect()
}

#[test]
fn search_finds_controls_across_categories_and_deduplicates_shared_rows() {
    for query in ["vsync", "  VSYNC  "] {
        let actions = actions(query, &|_| None);
        assert_eq!(actions.iter().filter(|action| matches!(action, MenuAction::SettingsOption(index, _) if usize::from(*index) == SettingId::Vsync.index())).count(), render_api::VsyncMode::ALL.len());
        assert!(!actions.iter().any(|action| matches!(action, MenuAction::SettingsOption(index, _) if usize::from(*index) == SettingId::MainVolume.index())));
        assert!(actions.contains(&MenuAction::SearchSettings));
        assert!(actions.contains(&MenuAction::ClearSettingsSearch));
    }
}

#[test]
fn search_matches_translations_help_text_and_unordered_terms() {
    let translate = |key: &str| match key {
        "options.vsync" => Some("Synchronisation verticale".into()),
        "options.vsync.description" => Some("Limiter les images".into()),
        _ => None,
    };
    for query in ["VERTICALE synchronisation", "limiter images"] {
        assert!(actions(query, &translate).iter().any(|action| matches!(action, MenuAction::SettingsOption(index, _) if usize::from(*index) == SettingId::Vsync.index())));
    }
}

#[test]
fn search_exposes_bindings_and_category_navigation() {
    let jump = KEY_BINDINGS
        .iter()
        .position(|(_, label)| *label == "key.jump")
        .unwrap();
    assert!(actions("jump", &|_| None).contains(&MenuAction::SettingsKey(jump as u16)));
    assert!(
        actions("language", &|_| None).contains(&MenuAction::SettingsSearchSection(
            SettingSection::Language.definition().index
        ))
    );
}

#[test]
fn no_matches_keeps_the_editor_and_clear_action_without_unrelated_controls() {
    let actions = actions("no-such-setting-xyz", &|_| None);
    assert!(actions.contains(&MenuAction::SearchSettings));
    assert!(actions.contains(&MenuAction::ClearSettingsSearch));
    assert!(!actions.iter().any(|action| matches!(
        action,
        MenuAction::SettingsOption(..) | MenuAction::SettingsKey(_)
    )));
}

#[test]
fn search_offers_recording_only_where_replays_can_open() {
    let mut view = settings_view("general_forced_index");
    view.settings_query = "background recording".into();
    for available in [false, true] {
        view.replays = launcher::replays::Library {
            available,
            ..Default::default()
        }
        .into();
        let offered = rendered_actions(&view, &|_| None).iter().any(|action| {
            matches!(action, MenuAction::SettingsOption(index, _)
                if usize::from(*index) == SettingId::RecordReplays.index())
        });
        assert_eq!(offered, available);
    }
}

#[test]
fn whitespace_query_keeps_the_selected_category() {
    let actions = actions("  ", &|_| None);
    assert!(actions.contains(&MenuAction::SettingsResetGroup(
        launcher::menu::settings_options::SettingsGroup::Accessibility
    )));
}

/// The declared category ownership must agree with the normal settings controls.
#[test]
fn panel_categories_match_the_controls_rendered_by_each_section() {
    for section in SECTION_DEFINITIONS
        .iter()
        .filter(|section| section.tab_title.is_some())
    {
        let mut view = settings_view(section.name);
        view.touch_available = true;
        view.updates.active = true;
        if !view.settings_section_shown(section.id) {
            continue;
        }
        let (_, hits, _) = crate::review_tests::paint(HashMap::new(), |canvas| {
            super::super::draw(
                canvas,
                &view,
                [1280.0, 50000.0],
                &|_| None,
                None,
                &mut Default::default(),
            )
            .unwrap();
        });
        for (action, _) in hits {
            let index = match action {
                MenuAction::SettingsOption(index, _) | MenuAction::SettingsDropdown(index) => index,
                _ => continue,
            };
            let option = &SETTINGS_OPTIONS[usize::from(index)];
            assert!(
                option
                    .section
                    .iter()
                    .any(|(panel, _)| panel.section() == section.id),
                "{:?} is displayed in {:?}",
                option.id,
                section.id
            );
        }
    }
}

#[test]
fn aliases_link_to_the_detailed_tab_once() {
    for (query, panel, id) in [
        ("zoom", SettingPanel::VideoCamera, SettingId::FieldOfView),
        ("vsync", SettingPanel::VideoPerformance, SettingId::Vsync),
        ("brightness", SettingPanel::VideoGraphics, SettingId::Gamma),
        (
            "fps",
            SettingPanel::VideoPerformance,
            SettingId::MaxFramerate,
        ),
        (
            "lag",
            SettingPanel::VideoPerformance,
            SettingId::RenderDistance,
        ),
        (
            "ui size",
            SettingPanel::AccessibilityUi,
            SettingId::GuiScale,
        ),
    ] {
        let actions = actions(query, &|_| None);
        assert!(
            actions.contains(&MenuAction::SettingsLocate(panel, id)),
            "{query}"
        );
        assert_eq!(
            actions
                .iter()
                .filter(|action| **action == MenuAction::SettingsFavorite(id))
                .count(),
            1
        );
    }
}

#[test]
fn dynamic_resolution_is_found_by_name_alias_and_french_text() {
    let row = (SettingPanel::VideoPerformance, SettingId::DynamicResolution);
    let mut view = settings_view("accessibility_forced_index");
    for query in ["dynamic resolution", "drs", "adaptive", "restores it"] {
        assert!(located(&mut view, query).contains(&row), "{query}");
    }
    assert!(std::sync::Arc::make_mut(&mut view.settings_options).set_language("fr_FR"));
    for query in ["résolution dynamique", "carte graphique"] {
        assert!(located(&mut view, query).contains(&row), "{query}");
    }
}

/// Players looking for the former FSR Sharpness toggle reach the setting that replaced it.
#[test]
fn upscaling_is_found_by_name_choice_former_name_and_french_text() {
    let row = (SettingPanel::VideoPerformance, SettingId::Upscaling);
    let mut view = settings_view("accessibility_forced_index");
    for query in ["upscaling", "fast", "fsr", "FSR Sharpness", "bilinear"] {
        assert!(located(&mut view, query).contains(&row), "{query}");
    }
    assert!(std::sync::Arc::make_mut(&mut view.settings_options).set_language("fr_FR"));
    for query in ["échelle", "rapide", "netteté"] {
        assert!(located(&mut view, query).contains(&row), "{query}");
    }
}

#[test]
fn filters_intersect_the_query_and_offer_reset_only_for_edits() {
    let mut view = settings_view("video_forced_index");
    let options = std::sync::Arc::make_mut(&mut view.settings_options);
    options.toggle_favorite(SettingId::Gamma);
    options.set(SettingId::FieldOfView.index(), 80);
    view.settings.filter = SettingsFilter::Favorites;
    let favorites = rendered_actions(&view, &|_| None);
    assert!(favorites.contains(&MenuAction::SettingsFavorite(SettingId::Gamma)));
    assert!(!favorites.iter().any(|action| matches!(
        action,
        MenuAction::SettingsResetOption(_) | MenuAction::SettingsKey(_)
    )));
    view.settings.filter = SettingsFilter::Modified;
    let modified = rendered_actions(&view, &|_| None);
    assert!(modified.contains(&MenuAction::SettingsResetOption(SettingId::FieldOfView)));
    assert!(!modified.contains(&MenuAction::SettingsFavorite(SettingId::Gamma)));
    view.settings_query = "brightness".into();
    assert!(
        !rendered_actions(&view, &|_| None)
            .iter()
            .any(|action| matches!(action, MenuAction::SettingsFavorite(_)))
    );
}

#[test]
fn every_available_video_row_can_be_reached_from_its_tab() {
    use launcher::menu::settings_options::layout::VideoTab;
    let mut view = settings_view("video_forced_index");
    view.touch_input = true;
    view.settings.advanced_graphics = true;
    for tab in VideoTab::ALL {
        view.settings.video_tab = tab;
        let rows = rendered_actions(&view, &|_| None);
        for other in VideoTab::ALL {
            assert!(rows.contains(&MenuAction::SettingsTab(other)));
        }
        for option in SETTINGS_OPTIONS
            .iter()
            .filter(|option| option.section.iter().any(|(p, _)| p.video_tab().is_some()))
        {
            if matches!(
                option.id,
                SettingId::BorderlessFullscreen | SettingId::GraphicsApi
            ) {
                continue;
            }
            assert_eq!(
                rows.contains(&MenuAction::SettingsFavorite(option.id)),
                option
                    .section
                    .iter()
                    .any(|(p, _)| p.video_tab() == Some(tab)),
                "{:?} on {tab:?}",
                option.id
            );
        }
    }
}

#[test]
fn settings_jump_reveals_the_row_once_and_restores_each_tab_after_leaving() {
    use super::super::{State, draw, page_key};
    use launcher::menu::settings_options::layout::VideoTab;
    let mut state = State::default();
    let mut scrolls = ui_engine::menu_scroll::MenuScrolls::default();
    let mut view = settings_view("video_forced_index");
    let section = SettingSection::Video;
    let key = page_key(&view, section);
    scrolls.begin_frame("settings".to_owned());
    scrolls.restore_offset(&key, 80.0);
    crate::review_tests::paint(HashMap::new(), |canvas| {
        state.prepare(canvas, &view, &mut scrolls, section);
        view.settings.video_tab = VideoTab::Hud;
        let hud = page_key(&view, section);
        let id = SettingId::ShowExactServerPing;
        view.settings.record_activation(
            MenuAction::SettingsLocate(SettingPanel::VideoHud, id),
            false,
        );
        let focus = state.prepare(canvas, &view, &mut scrolls, section);
        draw(canvas, &view, [1280.0, 400.0], &|_| None, None, &mut state).unwrap();
        assert!(crate::scroll_focus::reveal_action(
            canvas,
            &mut scrolls,
            &view,
            focus
        ));
        let offset = scrolls.offsets()[&hud];
        assert!(offset > 0.0);
        assert_eq!(
            state.prepare(canvas, &view, &mut scrolls, section),
            view.focused_action
        );
        scrolls.begin_frame("home".to_owned());
        scrolls.begin_frame("settings".to_owned());
        state.prepare(canvas, &view, &mut scrolls, section);
        assert_eq!(scrolls.offsets()[&hud], offset);
        view.settings.video_tab = VideoTab::Overview;
        state.prepare(canvas, &view, &mut scrolls, section);
        assert_eq!(scrolls.offsets()[&key], 80.0);
    });
}

#[test]
fn settings_search_ranks_an_exact_label_above_an_alias() {
    let matches = actions("zoom", &|key| {
        (key == "options.vsync").then(|| "Zoom".into())
    });
    let order: Vec<_> = matches
        .into_iter()
        .filter_map(|action| match action {
            MenuAction::SettingsLocate(_, id) => Some(id),
            _ => None,
        })
        .collect();
    assert_eq!(order.first(), Some(&SettingId::Vsync));
    assert!(order.contains(&SettingId::FieldOfView));
}

#[test]
fn modified_slider_stays_editable_while_crossing_default() {
    let mut view = settings_view("video_forced_index");
    view.settings.filter = SettingsFilter::Modified;
    let id = SettingId::Gamma;
    let index = id.index() as u16;
    for pointer in [true, false] {
        view.settings.slider_pointer =
            pointer.then_some(launcher::menu::view::SettingsSliderPointer {
                option: index,
                fraction: 0.5,
                mouse_input: true,
                captured_track: None,
            });
        view.settings.slider_selected = (!pointer).then_some(index);
        for value in [75, 50, 25, 50] {
            std::sync::Arc::make_mut(&mut view.settings_options).set(id.index(), value);
            let actions = rendered_actions(&view, &|_| None);
            assert!(
                actions.contains(&MenuAction::SettingsOption(index, 25)),
                "{value}"
            );
            assert_eq!(
                actions.contains(&MenuAction::SettingsResetOption(id)),
                value != 50
            );
        }
    }
    view.settings.slider_selected = None;
    assert!(!rendered_actions(&view, &|_| None).contains(&MenuAction::SettingsFavorite(id)));
}

#[test]
fn modified_bindings_keep_their_edit_and_reset_actions() {
    let mut view = settings_view("video_forced_index");
    view.settings.filter = SettingsFilter::Modified;
    let jump = KEY_BINDINGS
        .iter()
        .position(|(_, label)| *label == "key.jump")
        .unwrap();
    assert!(std::sync::Arc::make_mut(&mut view.settings_options).unbind_key(jump));
    let pad = launcher::menu::settings_options::BindingId::Jump
        .row(true)
        .unwrap();
    assert!(
        std::sync::Arc::make_mut(&mut view.settings_options)
            .remap(pad, semantic_input::PhysicalControl::GamepadButton(3))
    );
    let actions = rendered_actions(&view, &|_| None);
    for index in [jump, pad] {
        assert!(actions.contains(&MenuAction::SettingsLocateKey(index as u16)));
        assert!(actions.contains(&MenuAction::SettingsKey(index as u16)));
        assert!(actions.contains(&MenuAction::SettingsResetKey(index as u16)));
    }
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, MenuAction::SettingsSearchSection(_)))
    );
    view.settings_query = "not-a-binding".into();
    assert!(!rendered_actions(&view, &|_| None).contains(&MenuAction::SettingsKey(jump as u16)));
}

#[test]
fn jump_reveals_the_bottom_of_a_modified_slider() {
    use super::super::{State, draw, page_key};
    use launcher::menu::settings_options::layout::VideoTab;
    let mut state = State::default();
    let mut scrolls = ui_engine::menu_scroll::MenuScrolls::default();
    let mut view = settings_view("video_forced_index");
    view.settings.video_tab = VideoTab::Graphics;
    let id = SettingId::CloudDistance;
    std::sync::Arc::make_mut(&mut view.settings_options).set(id.index(), 32);
    view.settings.record_activation(
        MenuAction::SettingsLocate(SettingPanel::VideoClouds, id),
        false,
    );
    let key = page_key(&view, SettingSection::Video);
    crate::review_tests::paint(HashMap::new(), |canvas| {
        let focus = state.prepare(canvas, &view, &mut scrolls, SettingSection::Video);
        draw(canvas, &view, [1280.0, 400.0], &|_| None, None, &mut state).unwrap();
        assert!(crate::scroll_focus::reveal_action(
            canvas,
            &mut scrolls,
            &view,
            focus
        ));
        let reset = canvas
            .focus_hits
            .iter()
            .find(|(a, _)| *a == MenuAction::SettingsResetOption(id))
            .unwrap()
            .1;
        assert!(reset.max().y() - scrolls.offsets()[&key] <= 400.01);
    });
}

#[test]
fn modified_bindings_include_removed_secondary_keys() {
    use launcher::menu::settings_options::BindingId;
    let mut view = settings_view("keyboard_and_mouse_forced_index");
    for id in [BindingId::Chat, BindingId::Sneak, BindingId::Sprint] {
        let index = id.row(false).unwrap();
        let options = std::sync::Arc::make_mut(&mut view.settings_options);
        let primary = options.key_control(index).unwrap();
        assert!(options.remap(index, primary));
        let reset = MenuAction::SettingsResetKey(index as u16);
        view.settings.filter = SettingsFilter::Modified;
        assert!(
            rendered_actions(&view, &|_| None).contains(&reset),
            "{id:?}"
        );
        view.settings.filter = SettingsFilter::All;
        assert!(rendered_actions(&view, &|_| None).contains(&reset));
        assert!(std::sync::Arc::make_mut(&mut view.settings_options).reset_key(index));
        assert!(!rendered_actions(&view, &|_| None).contains(&reset));
    }
}

#[test]
fn modified_bindings_exclude_global_controller_swaps() {
    let mut view = settings_view("video_forced_index");
    view.settings.filter = SettingsFilter::Modified;
    for id in [
        SettingId::SwapGamepadAbButtons,
        SettingId::SwapGamepadXyButtons,
    ] {
        assert!(std::sync::Arc::make_mut(&mut view.settings_options).set(id.index(), 1));
        let actions = rendered_actions(&view, &|_| None);
        assert!(actions.contains(&MenuAction::SettingsResetOption(id)));
        assert!(!actions.iter().any(|action| matches!(
            action,
            MenuAction::SettingsKey(_) | MenuAction::SettingsResetKey(_)
        )));
    }
    let index = launcher::menu::settings_options::BindingId::Jump
        .row(true)
        .unwrap();
    let reset = MenuAction::SettingsResetKey(index as u16);
    let options = std::sync::Arc::make_mut(&mut view.settings_options);
    let original = SettingsOptions::default().key_control(index).unwrap();
    assert_ne!(options.key_control(index), Some(original));
    assert!(options.remap(index, original));
    assert!(rendered_actions(&view, &|_| None).contains(&reset));
    assert!(std::sync::Arc::make_mut(&mut view.settings_options).reset_key(index));
    assert!(!rendered_actions(&view, &|_| None).contains(&reset));
}

#[test]
fn compact_jump_keeps_the_switch_in_view_when_help_wraps() {
    use super::super::{State, draw, page_key};
    use launcher::menu::settings_options::layout::VideoTab;
    let mut state = State::default();
    let mut scrolls = ui_engine::menu_scroll::MenuScrolls::default();
    let mut view = settings_view("video_forced_index");
    view.settings.video_tab = VideoTab::Performance;
    let id = SettingId::DynamicResolution;
    view.settings.record_activation(
        MenuAction::SettingsLocate(SettingPanel::VideoPerformance, id),
        false,
    );
    let key = page_key(&view, SettingSection::Video);
    crate::review_tests::paint(HashMap::new(), |canvas| {
        let focus = state.prepare(canvas, &view, &mut scrolls, SettingSection::Video);
        canvas
            .with_scale(1.5, |canvas| {
                draw(canvas, &view, [480.0, 384.0], &|_| None, None, &mut state)
            })
            .unwrap();
        assert!(crate::scroll_focus::reveal_action(
            canvas,
            &mut scrolls,
            &view,
            focus
        ));
        let viewport = canvas
            .scrolls
            .iter()
            .find(|area| area.key == key)
            .unwrap()
            .viewport;
        let row = canvas.focus_hits.iter().find(|(a, _)| {
            matches!(a, MenuAction::SettingsOption(i, _) if usize::from(*i) == id.index())
        }).unwrap().1;
        let switch_y = (row.min().y() + row.max().y()) * 0.5 - scrolls.offsets()[&key];
        assert!(
            (viewport.min().y()..=viewport.max().y()).contains(&switch_y),
            "{switch_y} outside {viewport:?}"
        );
    });
}

#[test]
fn hovering_a_visible_pin_above_a_clipped_reset_keeps_the_pin_under_the_pointer() {
    let mut view = settings_view("video_forced_index");
    let id = SettingId::Gamma;
    std::sync::Arc::make_mut(&mut view.settings_options).set(id.index(), 75);
    let pin = MenuAction::SettingsFavorite(id);
    view.hovered = Some(pin);
    view.focused_action = Some(pin);
    let mut scrolls = ui_engine::menu_scroll::MenuScrolls::default();
    crate::review_tests::paint(HashMap::new(), |canvas| {
        canvas.capture_focus = true;
        let scroll = canvas
            .begin_scroll("row", [0.0, 0.0, 800.0, 200.0])
            .unwrap();
        canvas.hit(pin, [750.0, 160.0, 800.0, 200.0]).unwrap();
        canvas
            .hit(
                MenuAction::SettingsResetOption(id),
                [750.0, 200.0, 800.0, 240.0],
            )
            .unwrap();
        canvas.end_scroll(scroll, 400.0).unwrap();
        assert!(!crate::scroll_focus::reveal(canvas, &mut scrolls, &view));
    });
}

#[test]
fn wrapped_macro_jump_includes_the_label_and_the_key() {
    use launcher::menu::settings_options::{COMMAND_MACRO_COUNT, macro_row_index};
    let mut view = settings_view("keyboard_and_mouse_forced_index");
    let slot = COMMAND_MACRO_COUNT - 1;
    let options = std::sync::Arc::make_mut(&mut view.settings_options);
    options.remap_macro(slot, semantic_input::PhysicalControl::KeyboardUsage(10));
    options.set(SettingId::GuiAccessibilityScaling.index(), 1);
    let action = MenuAction::SettingsKey(macro_row_index(slot) as u16);
    let mut highlight = None;
    let (_, hits, _) = crate::review_tests::paint(HashMap::new(), |canvas| {
        super::super::draw(
            canvas,
            &view,
            [560.0, 20000.0],
            &|_| None,
            None,
            &mut Default::default(),
        )
        .unwrap();
        highlight = crate::scroll_focus::target_bounds(canvas, action);
    });
    let highlight = highlight.unwrap();
    let key = hits.iter().find(|(a, _)| *a == action).unwrap().1;
    assert!(highlight.min().y() < key.min().y());
    assert!(highlight.max().y() > key.max().y());
}

#[test]
fn fog_start_follows_fog_in_graphics_search_and_favorites_without_losing_its_value() {
    use launcher::menu::settings_options::layout::VideoTab;
    let mut view = settings_view("video_forced_index");
    view.settings.video_tab = VideoTab::Graphics;
    let id = SettingId::FogStart;
    let options = std::sync::Arc::make_mut(&mut view.settings_options);
    options.set(id.index(), 3);
    options.toggle_favorite(id);
    for enabled in [true, false, true] {
        std::sync::Arc::make_mut(&mut view.settings_options)
            .set(SettingId::RenderFog.index(), i32::from(enabled));
        view.settings.filter = SettingsFilter::All;
        view.settings_query.clear();
        let rows = rendered_actions(&view, &|_| None);
        assert!(rows.contains(&MenuAction::SettingsOption(
            SettingId::RenderFog.index() as u16,
            i32::from(!enabled),
        )));
        assert_eq!(rows.contains(&MenuAction::SettingsFavorite(id)), enabled);
        assert_eq!(
            located(&mut view, "fog start").contains(&(SettingPanel::VideoClouds, id)),
            enabled
        );
        for filter in [SettingsFilter::Favorites, SettingsFilter::Modified] {
            view.settings.filter = filter;
            assert_eq!(
                located(&mut view, "").contains(&(SettingPanel::VideoClouds, id)),
                enabled
            );
        }
        assert_eq!(view.settings_options.value(id), 3);
    }
}

#[test]
fn video_performance_switches_and_particle_levels_are_searchable() {
    let mut view = settings_view("video_forced_index");
    for (query, panel, id) in [
        (
            "fast math",
            SettingPanel::VideoPerformance,
            SettingId::FastMath,
        ),
        (
            "fast render",
            SettingPanel::VideoPerformance,
            SettingId::FastRender,
        ),
        (
            "background fps",
            SettingPanel::VideoPerformance,
            SettingId::BackgroundFramerate,
        ),
        ("minimal", SettingPanel::VideoGraphics, SettingId::Particles),
        (
            "entity shadows",
            SettingPanel::VideoGraphics,
            SettingId::EntityShadows,
        ),
        ("fog start", SettingPanel::VideoClouds, SettingId::FogStart),
        (
            "sun and moon",
            SettingPanel::VideoClouds,
            SettingId::SunMoon,
        ),
        (
            "animated textures",
            SettingPanel::VideoGraphics,
            SettingId::AnimatedTextures,
        ),
    ] {
        assert!(located(&mut view, query).contains(&(panel, id)), "{query}");
    }
    assert!(std::sync::Arc::make_mut(&mut view.settings_options).set_language("fr_FR"));
    for (query, panel, id) in [
        (
            "fast-render",
            SettingPanel::VideoPerformance,
            SettingId::FastRender,
        ),
        (
            "fps en arrière-plan",
            SettingPanel::VideoPerformance,
            SettingId::BackgroundFramerate,
        ),
        (
            "calcul rapide",
            SettingPanel::VideoPerformance,
            SettingId::FastMath,
        ),
        (
            "particules réduites",
            SettingPanel::VideoGraphics,
            SettingId::Particles,
        ),
        (
            "ombres des entités",
            SettingPanel::VideoGraphics,
            SettingId::EntityShadows,
        ),
        (
            "brouillard",
            SettingPanel::VideoClouds,
            SettingId::RenderFog,
        ),
        (
            "début du brouillard",
            SettingPanel::VideoClouds,
            SettingId::FogStart,
        ),
        (
            "pluie et neige",
            SettingPanel::VideoClouds,
            SettingId::RainSnow,
        ),
        ("étoiles", SettingPanel::VideoClouds, SettingId::Stars),
        (
            "textures animées",
            SettingPanel::VideoGraphics,
            SettingId::AnimatedTextures,
        ),
    ] {
        assert!(located(&mut view, query).contains(&(panel, id)), "{query}");
    }
}

#[test]
fn choice_labels_find_the_setting_in_its_tab() {
    let mut view = settings_view("accessibility_forced_index");
    let animations = (SettingPanel::VideoCamera, SettingId::Animations);
    for query in [
        "java",
        "Java 1.7",
        "1.7",
        "bedrock",
        "Bedrock 1.12",
        "Latest Bedrock",
        "camera java",
        "video java",
    ] {
        assert!(located(&mut view, query).contains(&animations), "{query}");
    }
    assert!(!located(&mut view, "sound java").contains(&animations));
}

#[test]
fn translated_choice_labels_are_searchable() {
    let actions = actions("détaillés", &|key| {
        (key == "options.graphicsMode.fancy").then(|| "Graphismes détaillés".into())
    });
    assert!(actions.contains(&MenuAction::SettingsLocate(
        SettingPanel::VideoGraphics,
        SettingId::GraphicsMode
    )));
}

#[test]
fn hidden_choice_labels_do_not_match() {
    use launcher::graphics_backend::{Backend, Platform};
    use launcher::menu::updates;
    let mut view = settings_view("video_forced_index");
    for published in [false, true] {
        view.updates = updates::View::with_publications(|_| published);
        assert_eq!(
            located(&mut view, "nightly")
                .contains(&(SettingPanel::Updates, SettingId::UpdateChannel)),
            published
        );
    }
    let platform = Platform::current();
    let offered = platform.backends();
    for &backend in Backend::ALL {
        assert_eq!(
            located(&mut view, backend.label(platform))
                .contains(&(SettingPanel::VideoAdvanced, SettingId::GraphicsApi)),
            offered.len() > 1 && offered.contains(&backend),
            "{backend:?}"
        );
    }
}

#[test]
fn panel_headings_find_their_settings() {
    let mut view = settings_view("accessibility_forced_index");
    let perspective = located(&mut view, "perspective");
    for option in SettingPanel::VideoCamera.options() {
        assert!(
            perspective.contains(&(SettingPanel::VideoCamera, option.id)),
            "{:?}",
            option.id
        );
    }
    assert!(
        located(&mut view, "sky").contains(&(SettingPanel::VideoClouds, SettingId::CloudDistance))
    );
    let advanced = located(&mut view, "advanced");
    assert!(advanced.contains(&(SettingPanel::GeneralAdvanced, SettingId::VerboseLogging)));
    // Only platforms with several graphics APIs show the Video row.
    assert_eq!(
        advanced.contains(&(SettingPanel::VideoAdvanced, SettingId::GraphicsApi)),
        launcher::graphics_backend::Platform::current()
            .backends()
            .len()
            > 1
    );
}

/// A row placed only in Overview would be unreachable because search skips that panel.
#[test]
fn every_displayed_video_row_is_searchable_outside_overview() {
    use launcher::menu::settings_options::layout::VideoTab;
    let mut view = settings_view("video_forced_index");
    view.touch_input = true;
    view.settings.advanced_graphics = true;
    for tab in VideoTab::ALL {
        view.settings.video_tab = tab;
        view.settings_query.clear();
        for action in rendered_actions(&view, &|_| None) {
            let MenuAction::SettingsFavorite(id) = action else {
                continue;
            };
            let query = id.name().replace('_', " ");
            let panel = located(&mut view, &query)
                .into_iter()
                .find_map(|(panel, found)| (found == id).then_some(panel));
            assert!(
                panel.is_some_and(|panel| panel != SettingPanel::VideoOverview
                    && id.definition().section.iter().any(|(p, _)| *p == panel)),
                "{id:?} on {tab:?}: {panel:?}"
            );
        }
    }
}
