//! The settings file rows and the question asked before an import replaces anything.

use crate::{
    OreUiScreen,
    menu_screen::{MenuGeometry, MenuInput},
    test_support::option_index,
};
use launcher::menu::{
    MenuAction, MenuDialog, MenuView,
    settings_options::EXTRA_LARGE_UI,
    settings_sections::SettingSection,
    settings_support::{SupportAction, SupportLink},
    settings_transfer::SettingsTransferAction,
};
use std::{collections::HashMap, sync::Arc};
use ui::{DpiScale, SafeArea, TextLayoutCache, UiNode, UiRect};
use ui_engine::{
    engine::screen::{PaintFrame, Screen},
    menu_scroll::MenuScrolls,
    test_support::fixture_font,
    text_metrics::TextMetrics,
};

const EXPORT: MenuAction = MenuAction::SettingsTransfer(SettingsTransferAction::Export);
const IMPORT: MenuAction = MenuAction::SettingsTransfer(SettingsTransferAction::Import);
const CONFIRM: MenuAction = MenuAction::SettingsTransfer(SettingsTransferAction::ConfirmImport);
const SIZES: [[f32; 2]; 4] = [
    [1280.0, 720.0],
    ui::MIN_WINDOW_LOGICAL_SIZE,
    [240.0, 720.0],
    [400.0, 250.0],
];

fn general(opens_folders: bool, busy: bool) -> MenuView {
    let mut view = crate::test_support::settings_view(SettingSection::General.definition().name);
    Arc::make_mut(&mut view.storage).opens_folders = opens_folders;
    view.settings_transfer.busy = busy;
    view
}

/// Runs `paint` on an in-memory frame and returns its nodes.
fn with_frame(size: [f32; 2], paint: impl FnOnce(&mut PaintFrame<'_>)) -> Vec<UiNode> {
    let (mut nodes, mut next) = (Vec::new(), 1);
    paint(&mut PaintFrame {
        layouts: &mut TextLayoutCache::new(64, 1024 * 1024),
        font: &fixture_font(),
        metrics: TextMetrics::for_viewport(
            size.map(|value| value as u32),
            DpiScale::new(1.0).unwrap(),
            Some(2),
        ),
        solid_page: 0,
        safe_area: SafeArea::ZERO,
        content: size,
        translate: &|_| None,
        language: [0; 3],
        now: 0.0,
        nodes: &mut nodes,
        next: &mut next,
        renderers: &mut [],
    });
    nodes
}

/// The whole settings screen's focusable actions in order, scrolled out of view or not.
fn focusable(view: &MenuView, size: [f32; 2]) -> Vec<(MenuAction, UiRect)> {
    let mut screen = OreUiScreen::default();
    with_frame(size, |frame| {
        screen
            .paint(
                MenuInput {
                    view,
                    size,
                    portrait: None,
                    translate: &|_| None,
                    artwork: &HashMap::new(),
                    title_artwork: None,
                    scrolls: &mut MenuScrolls::default(),
                    geometry: MenuGeometry::default(),
                },
                frame,
            )
            .unwrap();
    });
    let paint = screen.take_paint().unwrap();
    let targets = &paint.geometry.focus_targets;
    targets.iter().map(|t| (t.action, t.bounds)).collect()
}

fn drawn_text(nodes: &[UiNode]) -> String {
    nodes
        .iter()
        .filter_map(|node| match node.visual() {
            ui::UiVisual::Text { layout, .. } => Some(layout.glyphs()),
            _ => None,
        })
        .flatten()
        .map(|glyph| glyph.codepoint)
        .filter(|codepoint| !codepoint.is_whitespace())
        .collect()
}

#[test]
fn transfer_rows_follow_the_minecraft_import_in_the_launcher_and_a_world() {
    for size in SIZES {
        for extra_large in [0, 1] {
            for over_world in [false, true] {
                let mut view = general(true, false);
                view.over_world = over_world;
                Arc::make_mut(&mut view.minecraft_import).can_revert = true;
                Arc::make_mut(&mut view.settings_options)
                    .set(option_index(EXTRA_LARGE_UI), extra_large);
                let targets = focusable(&view, size);
                let row = |action| {
                    targets
                        .iter()
                        .position(|(at, _)| *at == action)
                        .unwrap_or_else(|| panic!("{size:?} xl={extra_large}: {action:?}"))
                };
                let (export, import) = (row(EXPORT), row(IMPORT));
                let help = row(MenuAction::SettingsSupport(SupportAction::Open(
                    SupportLink::Help,
                )));
                let y = |index: usize| targets[index].1.min().y();
                assert!(export < import && import < help);
                assert!(y(export) < y(import) && y(import) < y(help));
                if !over_world {
                    let revert = row(MenuAction::MinecraftImport(
                        launcher::minecraft_import::Action::Revert,
                    ));
                    assert!(revert < export && y(revert) < y(export));
                }
            }
        }
    }
}

#[test]
fn hosts_without_a_file_manager_offer_only_the_import() {
    let targets = focusable(&general(false, false), SIZES[0]);
    assert!(targets.iter().any(|(action, _)| *action == IMPORT));
    assert!(targets.iter().all(|(action, _)| *action != EXPORT));
}

#[test]
fn transfer_rows_stay_drawn_but_cannot_be_pressed_while_busy() {
    for busy in [false, true] {
        let view = general(true, busy);
        let (_, hits, nodes) = crate::review_tests::paint(HashMap::new(), |canvas| {
            let mut content = super::Content {
                canvas,
                view: &view,
                span: [100.0, 900.0],
                column_width: 800.0,
                y: 100.0,
                translate: &|_| None,
                nested: false,
            };
            super::sections::draw(&mut content, SettingSection::General).unwrap();
        });
        for action in [EXPORT, IMPORT] {
            assert_eq!(hits.iter().any(|(hit, _)| *hit == action), !busy);
            let focus = focusable(&view, SIZES[0]);
            assert_eq!(focus.iter().any(|(at, _)| *at == action), !busy);
        }
        let text = drawn_text(&nodes);
        for expected in ["Exportsettings", "Importsettings", "commandmacros"] {
            assert!(text.contains(expected), "busy={busy}: missing {expected}");
        }
    }
}

#[test]
fn import_question_names_the_file_and_keeps_both_answers_apart_at_every_size() {
    let long = format!("{}.json", "cinnabar-settings-backup-".repeat(10));
    for size in SIZES {
        for (name, shown) in [
            ("mine.json", "mine.json"),
            (long.as_str(), "cinnabar-settings"),
        ] {
            for (extra_large, over_world) in [(0, false), (0, true), (1, false), (1, true)] {
                let case = format!("{size:?} xl={extra_large} world={over_world} {shown}");
                let mut view = general(true, false);
                view.over_world = over_world;
                view.dialog = Some(MenuDialog::SettingsImport);
                view.settings_transfer.file_name = name.into();
                Arc::make_mut(&mut view.settings_options)
                    .set(option_index(EXTRA_LARGE_UI), extra_large);
                let popup =
                    launcher::menu::dialogs::dialog(&view, MenuDialog::SettingsImport, &|_| None);
                let mut output = None;
                let nodes = with_frame(size, |frame| {
                    let scrolls = MenuScrolls::default();
                    output = Some(
                        OreUiScreen::default()
                            .paint_popup(&view, &popup, size, &scrolls, frame)
                            .unwrap()
                            .0,
                    );
                });
                let output = output.unwrap();
                assert_eq!(
                    output.focus,
                    Some(vec![CONFIRM, MenuAction::DismissDialog]),
                    "{case}"
                );
                assert!(drawn_text(&nodes).contains(shown), "{case}");
                let bounds = |action| {
                    let hit = output.hits.iter().find(|(at, _)| *at == action);
                    hit.unwrap_or_else(|| panic!("{case}: {action:?}")).1
                };
                let (confirm, dismiss) = (bounds(CONFIRM), bounds(MenuAction::DismissDialog));
                for button in [confirm, dismiss] {
                    assert!(
                        button.min().x() >= 0.0
                            && button.min().y() >= 0.0
                            && button.max().x() <= size[0]
                            && button.max().y() <= size[1],
                        "{case}: {button:?}"
                    );
                }
                assert!(
                    confirm.max().x() <= dismiss.min().x()
                        || dismiss.max().x() <= confirm.min().x()
                        || confirm.max().y() <= dismiss.min().y()
                        || dismiss.max().y() <= confirm.min().y(),
                    "{case}: answers overlap"
                );
            }
        }
    }
}
