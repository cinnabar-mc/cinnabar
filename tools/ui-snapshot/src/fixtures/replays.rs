//! Saved clips, the recording switch and the offline editor.

use super::{Arc, Fixture, MenuView, SettingId};
use launcher::{
    menu::{MenuDialog, MenuScreen},
    replays::{Camera, ClipCard, Editor, Library, Panel},
};
use std::time::Duration;

fn menu(screen: MenuScreen, clips: &[(&str, &str)]) -> MenuView {
    let mut view = MenuView::new(true, "Player".into());
    view.screen = screen;
    view.focused_action = None;
    view.replays = Arc::new(Library {
        available: true,
        clips: clips
            .iter()
            .map(|(title, caption)| ClipCard {
                title: (*title).into(),
                caption: (*caption).into(),
            })
            .collect(),
        ..Library::default()
    });
    view
}

fn saved() -> MenuView {
    let mut view = menu(
        MenuScreen::Replays,
        &[
            ("4 minutes ago", "0:30.0 · 2.1 MB"),
            ("2 hours ago", "0:18.4 · 1.6 MB"),
            (
                "12/3/2026",
                "0:30.0 · 1.9 MB · Recorded with another game version",
            ),
        ],
    );
    record(&mut view);
    view
}

fn record(view: &mut MenuView) {
    Arc::make_mut(&mut view.settings_options).set(SettingId::RecordReplays.index(), 1);
}

pub(super) fn home() -> Fixture {
    Fixture::Menu(Box::new(menu(MenuScreen::Home, &[])))
}

pub(super) fn library() -> Fixture {
    Fixture::Menu(Box::new(saved()))
}

pub(super) fn empty() -> Fixture {
    Fixture::Menu(Box::new(menu(MenuScreen::Replays, &[])))
}

pub(super) fn delete() -> Fixture {
    let mut view = saved();
    view.dialog = Some(MenuDialog::RemoveReplay(1));
    Fixture::Menu(Box::new(view))
}

pub(super) fn pause() -> Fixture {
    let mut view = menu(MenuScreen::Pause, &[]);
    view.over_world = true;
    record(&mut view);
    Fixture::Menu(Box::new(view))
}

fn edit(panel: Option<Panel>) -> Editor {
    Editor {
        at: Duration::from_millis(12_400),
        length: Duration::from_secs(30),
        playing: false,
        speed: 0.5,
        camera: Camera::Path,
        keyframes: [2_000, 8_500, 12_400, 24_000]
            .map(Duration::from_millis)
            .into(),
        time_of_day: 0.46,
        raining: true,
        shader: Some(true),
        can_export: true,
        exporting: false,
        panel,
        message: None,
    }
}

pub(super) fn editor() -> Fixture {
    Fixture::ReplayEditor(Box::new(edit(None)))
}

pub(super) fn editor_scene() -> Fixture {
    Fixture::ReplayEditor(Box::new(edit(Some(Panel::Scene))))
}

pub(super) fn editor_export() -> Fixture {
    Fixture::ReplayEditor(Box::new(edit(Some(Panel::Export))))
}

pub(super) fn exporting() -> Fixture {
    Fixture::ReplayEditor(Box::new(Editor {
        exporting: true,
        ..edit(None)
    }))
}
