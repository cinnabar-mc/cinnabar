use super::*;
use crate::{review_tests::paint, test_support::solids};
use launcher::{
    graphics_backend::{Backend, Platform},
    menu::{
        MenuAction, MenuView,
        settings_options::{notes, restart::RendererState},
    },
};
use std::{collections::HashMap, sync::Arc};

/// One row's visible text, presses, slider track and amber fills.
struct Row {
    text: String,
    actions: Vec<MenuAction>,
    track: Option<ui::UiRect>,
    amber: usize,
}

fn row(view: &MenuView, id: SettingId) -> Row {
    let mut track = None;
    let (_, hits, nodes) = paint(HashMap::new(), |canvas| {
        let mut content = Content {
            canvas,
            view,
            span: [100.0, 900.0],
            column_width: 800.0,
            y: 100.0,
            translate: &|_| None,
            nested: false,
        };
        content.option(id).unwrap();
        track = content
            .canvas
            .slider_tracks
            .first()
            .map(|(_, track, _)| *track);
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
    Row {
        text,
        actions: hits.into_iter().map(|(action, _)| action).collect(),
        track,
        amber: solids(&nodes)
            .iter()
            .filter(|(_, color)| *color == theme::CAUTION_TINT)
            .count(),
    }
}

fn squashed(text: &str) -> String {
    text.split_whitespace().collect()
}

fn windows_view() -> MenuView {
    let mut view = MenuView::new(true, "Player".into());
    Arc::make_mut(&mut view.settings_options).set_platform(Platform::Windows);
    view
}

/// A note above the slider would push it away from the pointer dragging it.
#[test]
fn a_caution_appears_below_the_slider_without_moving_it() {
    let mut view = windows_view();
    let set = |view: &mut MenuView, chunks| {
        Arc::make_mut(&mut view.settings_options).set(SettingId::RenderDistance.index(), chunks);
    };
    set(&mut view, 96);
    let calm = row(&view, SettingId::RenderDistance);
    set(&mut view, 97);
    let warned = row(&view, SettingId::RenderDistance);
    let note = squashed(notes::FAR_RENDER_DISTANCE);
    assert!(!calm.text.contains(&note));
    assert_eq!(warned.text.matches(&note).count(), 1, "{}", warned.text);
    assert_eq!(calm.track.unwrap(), warned.track.unwrap());
    assert_eq!(calm.amber, 0);
    assert!(warned.amber > 1, "the bar and the icon are amber");
}

#[test]
fn an_informative_note_is_not_amber() {
    let mut view = windows_view();
    view.vsync.held_at_refresh = true;
    Arc::make_mut(&mut view.settings_options).set(SettingId::Vsync.index(), 0);
    let held = row(&view, SettingId::Vsync);
    assert_eq!(held.text.matches(&squashed(notes::REFRESH_CAP)).count(), 1);
    assert_eq!(held.amber, 0);
}

#[test]
fn an_environment_override_locks_the_graphics_api_and_names_it() {
    let id = SettingId::GraphicsApi;
    let mut view = windows_view();
    Arc::make_mut(&mut view.settings_options).set(id.index(), Backend::Dx12 as i32 + 1);
    let edits = |action: &MenuAction| match action {
        MenuAction::SettingsOption(index, _) | MenuAction::SettingsDropdown(index) => {
            usize::from(*index) == id.index()
        }
        MenuAction::SettingsResetOption(reset) => *reset == id,
        _ => false,
    };
    assert!(row(&view, id).actions.iter().any(edits));
    view.settings.renderer.launch = Some(RendererState::new(Backend::Gl, None, 0, true));
    let locked = row(&view, id);
    assert!(!locked.actions.iter().any(edits), "{:?}", locked.actions);
    assert!(locked.text.contains("WGPU_BACKEND"), "{}", locked.text);
    assert!(locked.text.contains("UsingOpenGLnow"), "{}", locked.text);
}
