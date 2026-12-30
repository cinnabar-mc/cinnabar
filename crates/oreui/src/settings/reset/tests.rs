use super::*;
use crate::{review_tests::paint, test_support::settings_view};
use launcher::{
    graphics_backend::{Backend, Platform},
    menu::settings_options::{
        SettingId, layout::SettingsFilter, layout::VideoTab, reset::Reset, restart::RendererState,
        restart::RestartAction,
    },
};
use std::{collections::HashMap, sync::Arc};

const UNDO: MenuAction = MenuAction::SettingsUndoReset(UndoAction::Undo);
const DISMISS: MenuAction = MenuAction::SettingsUndoReset(UndoAction::Dismiss);

/// The presses and the text, without spaces, of the whole Settings screen.
fn screen(view: &MenuView, size: [f32; 2]) -> (Vec<(MenuAction, ui::UiRect)>, String) {
    let (_, hits, nodes) = paint(HashMap::new(), |canvas| {
        super::super::draw(canvas, view, size, &|_| None, None, &mut Default::default()).unwrap();
    });
    let text = nodes
        .iter()
        .filter_map(|node| match node.visual() {
            ui::UiVisual::Text { layout, .. } => Some(
                layout
                    .glyphs()
                    .iter()
                    .map(|glyph| glyph.codepoint)
                    .filter(|glyph| !glyph.is_whitespace())
                    .collect::<String>(),
            ),
            _ => None,
        })
        .collect();
    (hits, text)
}

fn offers(view: &MenuView, action: MenuAction) -> bool {
    screen(view, [1280.0, 20000.0])
        .0
        .iter()
        .any(|(hit, _)| *hit == action)
}

fn set(view: &mut MenuView, id: SettingId, value: i32) {
    Arc::make_mut(&mut view.settings_options).set(id.index(), value);
}

/// Video's reset once also restored the theme, which is on another page.
#[test]
fn each_page_resets_itself_and_only_general_resets_everything() {
    let reset = |group| MenuAction::SettingsResetGroup(group);
    let mut view = settings_view("video_forced_index");
    for tab in VideoTab::ALL {
        view.settings.video_tab = tab;
        let group = if tab == VideoTab::Overview {
            SettingsGroup::VIDEO
        } else {
            SettingsGroup::VideoTab(tab)
        };
        assert!(offers(&view, reset(group)), "{tab:?}");
        assert!(!offers(&view, reset(SettingsGroup::APPEARANCE)), "{tab:?}");
        assert!(!offers(&view, reset(SettingsGroup::All)), "{tab:?}");
    }
    let appearance = settings_view("cinnabar_appearance_index");
    assert!(offers(&appearance, reset(SettingsGroup::APPEARANCE)));
    assert!(!offers(&appearance, reset(SettingsGroup::VIDEO)));
    let general = settings_view("general_forced_index");
    assert!(offers(&general, reset(SettingsGroup::All)));
    for (page, section) in [
        ("general_forced_index", SettingSection::General),
        ("creator_forced_index", SettingSection::Creator),
        (
            "global_texture_pack_forced_index",
            SettingSection::GlobalTexturePack,
        ),
    ] {
        let group = SettingsGroup::Section(section);
        assert!(offers(&settings_view(page), reset(group)), "{page}");
    }
    // Resetting this page could change the release channel.
    let updates = settings_view("cinnabar_updates_index");
    let group = SettingsGroup::Section(SettingSection::Updates);
    assert!(!offers(&updates, reset(group)));
}

#[test]
fn counts_follow_the_page_and_the_whole_of_settings() {
    let mut view = settings_view("video_forced_index");
    view.settings.video_tab = VideoTab::Camera;
    let size = [1280.0, 4000.0];
    assert!(!screen(&view, size).1.contains("Modified("));
    set(&mut view, SettingId::FieldOfView, 85);
    set(&mut view, SettingId::MaxFramerate, 60);
    set(&mut view, SettingId::MainVolume, 40);
    let (_, text) = screen(&view, size);
    assert!(text.contains("Modified(3)"), "{text}");
    assert!(text.contains("Modified(1)"), "the Camera tab: {text}");
    view.settings.video_tab = VideoTab::Overview;
    assert!(screen(&view, size).1.contains("Modified(2)"));
    Arc::make_mut(&mut view.settings_options).reset(Reset::Settings(SettingsGroup::VIDEO));
    let (_, text) = screen(&view, size);
    assert!(text.contains("Modified(1)"), "{text}");
    assert!(!text.contains("Modified(2)"), "{text}");
}

/// A page counts what it shows, even a Privacy choice that its own reset leaves alone.
#[test]
fn every_page_with_settings_counts_its_changes() {
    for (page, id) in [
        ("general_forced_index", SettingId::CinnabarVisible),
        ("cinnabar_updates_index", SettingId::ModAutoUpdate),
        (
            "global_texture_pack_forced_index",
            SettingId::CustomPackHotbar,
        ),
        ("creator_forced_index", SettingId::CopyCoordinateUi),
        ("cinnabar_privacy_index", SettingId::CountServerPlay),
    ] {
        let mut view = settings_view(page);
        let default = id.definition().default;
        set(&mut view, id, 1 - default);
        let (_, text) = screen(&view, [1280.0, 4000.0]);
        assert_eq!(text.matches("Modified(1)").count(), 2, "{page}: {text}");
    }
}

/// The count names exactly the rows that pressing it lists.
#[test]
fn the_total_matches_the_rows_the_filter_lists() {
    let mut view = settings_view("video_forced_index");
    view.settings.filter = SettingsFilter::Modified;
    set(&mut view, SettingId::FieldOfView, 85);
    set(&mut view, SettingId::HideHand, 1);
    set(&mut view, SettingId::OreuiDarkMode, 1);
    assert!(Arc::make_mut(&mut view.settings_options).unbind_key(0));
    assert!(Arc::make_mut(&mut view.settings_options).set_macro_command(0, "time set day"));
    let (hits, _) = screen(&view, [1280.0, 20000.0]);
    let rows = hits
        .iter()
        .filter(|(action, _)| {
            matches!(
                action,
                MenuAction::SettingsLocate(..) | MenuAction::SettingsLocateKey(_)
            )
        })
        .count();
    assert_eq!(rows, view.modified_total());
    assert!(offers(
        &view,
        MenuAction::SettingsResetGroup(SettingsGroup::All)
    ));
}

#[test]
fn the_undo_bar_stays_above_a_waiting_restart_and_below_the_page() {
    let mut view = settings_view("video_forced_index");
    let options = Arc::make_mut(&mut view.settings_options);
    options.set_platform(Platform::Windows);
    options.set(SettingId::GraphicsApi.index(), Backend::Vulkan as i32 + 1);
    view.settings.renderer.launch = Some(RendererState::new(
        Backend::Vulkan,
        options.graphics_api(),
        options.graphics_api_revision(),
        false,
    ));
    assert!(!offers(&view, UNDO));
    let reset = Reset::Settings(SettingsGroup::VIDEO);
    Arc::make_mut(&mut view.settings_options).reset(reset);
    view.settings.undo = Some(reset);
    assert!(view.unanswered_restart().is_some(), "back to Auto");
    for size in [[1280.0, 720.0], [640.0, 360.0], [376.0, 250.0]] {
        for language in ["en_US", "fr_FR"] {
            Arc::make_mut(&mut view.settings_options).set_language(language);
            let (hits, _) = screen(&view, size);
            let bounds = |action| {
                hits.iter()
                    .find_map(|(hit, bounds)| (*hit == action).then_some(*bounds))
                    .unwrap_or_else(|| panic!("{action:?} at {size:?} in {language}"))
            };
            let later = bounds(MenuAction::SettingsRestart(RestartAction::Later));
            for action in [UNDO, DISMISS] {
                let button = bounds(action);
                assert!(button.max().y() <= later.min().y());
                assert!(button.max().x() <= size[0]);
                for (other, page) in &hits {
                    assert!(
                        matches!(
                            other,
                            MenuAction::SettingsUndoReset(_) | MenuAction::SettingsRestart(_)
                        ) || page.max().y() <= button.min().y()
                            || page.max().x() <= button.min().x(),
                        "{other:?} reaches under {action:?} at {size:?}"
                    );
                }
            }
        }
    }
}

/// Every setting a player can see explains itself, in both languages with built-in text.
#[test]
fn every_client_setting_has_help_in_english_and_french() {
    use launcher::menu::settings_options::SETTINGS_OPTIONS;
    let client_owned = [
        SettingId::AlwaysSprint,
        SettingId::Animations,
        SettingId::CinnabarBedrockHotbar,
        SettingId::InvertCrosshair,
        SettingId::MacroModifier,
        SettingId::ModAutoUpdate,
        SettingId::ModUpdateChecks,
        SettingId::MotionBlur,
        SettingId::NativeSkyboxOffset,
        SettingId::OpenPlainInventory,
        SettingId::RecordReplays,
        SettingId::ShowCustomItemModels,
        SettingId::Smaa,
        SettingId::ThirdPersonCrosshair,
        SettingId::TouchAutoJump,
        SettingId::TouchControlsOpacity,
        SettingId::TouchSensitivity,
        SettingId::TouchToggleSneak,
        SettingId::TouchToggleSprint,
        SettingId::Vsync,
    ];
    let help = |locale: &str, id| {
        let mut view = MenuView::new(true, "Player".into());
        Arc::make_mut(&mut view.settings_options).set_language(locale);
        let mut help = String::new();
        paint(HashMap::new(), |canvas| {
            let content = Content {
                canvas,
                view: &view,
                span: [0.0, 1000.0],
                column_width: 1000.0,
                y: 0.0,
                translate: &|_| None,
                nested: false,
            };
            help = content.option_text(id).1;
        });
        help
    };
    for id in client_owned {
        let [english, french] = ["en_US", "fr_CA"].map(|locale| help(locale, id));
        assert!(!english.is_empty(), "{id:?}");
        assert_ne!(english, french, "{id:?}");
    }
    // Labels that are plain English belong to the client, so no catalog describes them.
    for option in SETTINGS_OPTIONS {
        let label = option.oreui_label.unwrap_or(option.label);
        if !label.contains('.') {
            assert!(!help("en_US", option.id).is_empty(), "{:?}", option.id);
        }
    }
}
