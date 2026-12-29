//! Settings screens at fixed, anonymous states.

use super::*;
use launcher::menu::settings_options::layout::{SettingPanel, SettingsFilter, VideoTab};

/// Opens a settings category by its registered name rather than a copied index.
pub fn settings(section: &str) -> MenuView {
    let mut view = MenuView::new(true, "Player".into());
    view.screen = MenuScreen::Settings;
    view.settings.section = launcher::menu::settings_sections::SETTINGS_SECTIONS
        .iter()
        .find_map(|(name, index)| (*name == section).then_some(*index))
        .expect("registered settings category");
    view
}

/// Global resources while applying and with an empty library, search results, an empty result
/// and the compact settings viewport.
pub(super) const SEARCH_STATES: &[State] = &[
    State {
        name: "settings-video-stars",
        size: [1280, 920],
        gui_scale: GUI_SCALE,
        fixture: || {
            let mut view = settings(SettingSection::Video.definition().name);
            let options = Arc::make_mut(&mut view.settings_options);
            options.toggle_favorite(SettingId::FieldOfView);
            options.set(SettingId::Gamma.index(), 75);
            view.settings.pointer = Some([500.0, 480.0]);
            Fixture::Menu(Box::new(view))
        },
    },
    State {
        name: "settings-favorites",
        size: [1280, 800],
        gui_scale: GUI_SCALE,
        fixture: || filtered(SettingsFilter::Favorites),
    },
    State {
        name: "settings-modified",
        size: [1280, 720],
        gui_scale: GUI_SCALE,
        fixture: || filtered(SettingsFilter::Modified),
    },
    State {
        name: "settings-search-fps",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || settings_search("fps"),
    },
    State {
        name: "settings-global-resources-applying",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || {
            let mut view = settings(SettingSection::GlobalTexturePack.definition().name);
            let packs = Arc::make_mut(&mut view.global_resources);
            packs.busy = true;
            packs.message = oreui::loading_screen::RESOURCE_PACK_WORDS[0].to_owned();
            Fixture::Menu(Box::new(view))
        },
    },
    State {
        name: "settings-global-resources-empty",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || {
            let mut view = settings(SettingSection::GlobalTexturePack.definition().name);
            Arc::make_mut(&mut view.global_resources).available_expanded = true;
            Fixture::Menu(Box::new(view))
        },
    },
    State {
        name: "settings-framerate",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || {
            let mut view = settings(SettingSection::Video.definition().name);
            view.settings_query = "framerate".to_owned();
            Fixture::Menu(Box::new(view))
        },
    },
    State {
        name: "settings-search",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || settings_search("vsync"),
    },
    State {
        name: "settings-vsync-refresh-cap",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || {
            let Fixture::Menu(mut view) = settings_search("vsync") else {
                unreachable!("settings search is a menu fixture");
            };
            view.vsync.held_at_refresh = true;
            Arc::make_mut(&mut view.settings_options)
                .set(SettingId::Vsync.index(), render_api::VsyncMode::Off as i32);
            Fixture::Menu(view)
        },
    },
    State {
        name: "settings-search-empty",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || settings_search("no-such-setting"),
    },
    State {
        name: "settings-search-small",
        size: [640, 360],
        gui_scale: GUI_SCALE,
        fixture: || settings_search("vsync"),
    },
    State {
        name: "settings-storage-loading",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || {
            let Fixture::Menu(mut view) = out_of_game::settings_storage() else {
                unreachable!()
            };
            Arc::make_mut(&mut view.storage).loading = true;
            Fixture::Menu(view)
        },
    },
    State {
        name: "settings-storage-search",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || storage_search("harbor"),
    },
    State {
        name: "settings-storage-empty-search",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || storage_search("no matching downloaded pack"),
    },
    State {
        name: "settings-storage-small",
        size: [640, 360],
        gui_scale: GUI_SCALE,
        fixture: out_of_game::settings_storage,
    },
];

/// Restored terrain controls with the default, an explicit enabled choice and its near radius.
pub(super) const FAR_TERRAIN_STATES: &[State] = &[
    State {
        name: "settings-video-far-terrain-off",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || settings_far_terrain(render_api::far_terrain::FarTerrainMode::Off, false),
    },
    State {
        name: "settings-video-far-terrain-on",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || settings_far_terrain(render_api::far_terrain::FarTerrainMode::On, false),
    },
    State {
        name: "settings-video-full-detail",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || settings_far_terrain(render_api::far_terrain::FarTerrainMode::On, true),
    },
];

/// Focuses the selected terrain control using only anonymous, in-memory settings.
fn settings_far_terrain(
    mode: render_api::far_terrain::FarTerrainMode,
    full_detail: bool,
) -> Fixture {
    let mut view = settings(SettingSection::Video.definition().name);
    view.settings.video_tab = VideoTab::Performance;
    let options = Arc::make_mut(&mut view.settings_options);
    options.set(SettingId::FarTerrain.index(), mode.index());
    let (id, value) = if full_detail {
        let id = SettingId::FullDetailDistance;
        options.set(
            id.index(),
            render_api::far_terrain::MIN_FULL_DETAIL_CHUNKS as i32,
        );
        (id, options.value(id))
    } else {
        (SettingId::FarTerrain, mode.index())
    };
    view.focused_action = Some(MenuAction::SettingsOption(id.index() as u16, value));
    Fixture::Menu(Box::new(view))
}

/// Settings' Game section while the host plays their own local world, with cheats off and on.
pub(super) const WORLD_STATES: &[State] = &[
    State {
        name: "settings-world-game",
        size: [1280, 3200],
        gui_scale: GUI_SCALE,
        fixture: || settings_world_game(false),
    },
    State {
        name: "settings-world-game-cheats",
        size: [1280, 3200],
        gui_scale: GUI_SCALE,
        fixture: || settings_world_game(true),
    },
    State {
        name: "settings-world-game-unastar",
        size: [1280, 3200],
        gui_scale: GUI_SCALE,
        fixture: || settings_world_game_on(bridge::Backend::Unastar, true),
    },
    State {
        name: "settings-world-game-live-failed",
        size: [1280, 3200],
        gui_scale: GUI_SCALE,
        fixture: settings_world_game_live_failed,
    },
    State {
        name: "settings-world-game-save-failed",
        size: [1280, 3200],
        gui_scale: GUI_SCALE,
        fixture: settings_world_game_save_failed,
    },
];

/// An unsaved change with its confirmed value restored and a retry message.
fn settings_world_game_save_failed() -> Fixture {
    let Fixture::Menu(mut view) = settings_world_game(false) else {
        unreachable!("world settings are a menu fixture");
    };
    Arc::make_mut(view.world_settings.as_mut().unwrap()).error =
        Some("The local world request failed".into());
    Fixture::Menu(view)
}

/// A saved setting that could not be sent to the running world.
fn settings_world_game_live_failed() -> Fixture {
    let Fixture::Menu(mut view) = settings_world_game(false) else {
        unreachable!("world settings are a menu fixture");
    };
    Arc::make_mut(view.world_settings.as_mut().unwrap()).missed = true;
    Fixture::Menu(view)
}

/// The Game section of an anonymous dedicated-server world.
fn settings_world_game(cheats: bool) -> Fixture {
    settings_world_game_on(bridge::Backend::Bds, cheats)
}

/// The Game section of an anonymous world running on `backend`.
fn settings_world_game_on(backend: bridge::Backend, cheats: bool) -> Fixture {
    use launcher::local_worlds::{in_world, options::WorldOptions, world::World};
    let mut view = settings(SettingSection::Game.definition().name);
    view.over_world = true;
    let mut options = WorldOptions::default();
    options.restore_cheats(cheats);
    let world = World {
        id: "0123456789abcdef".to_owned(),
        name: "My World".to_owned(),
        game_mode: Default::default(),
        generator: Default::default(),
        difficulty: Default::default(),
        backend,
        seed: 1_234_567,
        options,
        options_unavailable: false,
        created_unix: 0,
        last_played_unix: 0,
        size_bytes: 0,
    };
    view.world_settings = in_world::View::of(&world).map(Arc::new);
    Fixture::Menu(Box::new(view))
}

/// Whole settings pages, tall enough to show every row at once.
pub(super) const PAGE_STATES: &[State] = &[
    State {
        name: "settings-video-french-page",
        size: [1280, 1050],
        gui_scale: GUI_SCALE,
        fixture: settings_video_french,
    },
    State {
        name: "settings-accessibility-page",
        size: [1280, 1700],
        gui_scale: GUI_SCALE,
        fixture: || settings_page(SettingSection::Accessibility, false),
    },
    State {
        name: "settings-controller-page",
        size: [1280, 1500],
        gui_scale: GUI_SCALE,
        fixture: || settings_page(SettingSection::ControllerAndSwitch, false),
    },
    State {
        name: "settings-general-page",
        size: [1280, 1500],
        gui_scale: GUI_SCALE,
        fixture: || settings_page(SettingSection::General, false),
    },
    State {
        name: "settings-creator-page",
        size: [1280, 1300],
        gui_scale: GUI_SCALE,
        fixture: || settings_page(SettingSection::Creator, false),
    },
    State {
        name: "settings-account-page",
        size: [1280, 900],
        gui_scale: GUI_SCALE,
        fixture: || settings_page(SettingSection::Account, true),
    },
    State {
        name: "settings-appearance",
        size: [1280, 800],
        gui_scale: GUI_SCALE,
        fixture: || settings_page(SettingSection::Appearance, false),
    },
    State {
        name: "settings-video-display",
        size: [1280, 720],
        gui_scale: GUI_SCALE,
        fixture: || video_tab(VideoTab::Display),
    },
    State {
        name: "settings-video-performance",
        size: [1280, 1100],
        gui_scale: GUI_SCALE,
        fixture: || video_tab(VideoTab::Performance),
    },
    State {
        name: "settings-video-vsync",
        size: [1280, 720],
        gui_scale: GUI_SCALE,
        fixture: || {
            let mut view = settings(SettingSection::Video.definition().name);
            view.settings.video_tab = VideoTab::Performance;
            Arc::make_mut(&mut view.settings_options)
                .set(SettingId::Vsync.index(), render_api::VsyncMode::On as i32);
            Fixture::Menu(Box::new(view))
        },
    },
    State {
        name: "settings-video-camera",
        size: [1280, 1150],
        gui_scale: GUI_SCALE,
        fixture: || video_tab(VideoTab::Camera),
    },
    State {
        name: "settings-video-fog-off",
        size: [1280, 900],
        gui_scale: GUI_SCALE,
        fixture: || {
            let mut view = settings(SettingSection::Video.definition().name);
            view.settings_query = "fog".to_owned();
            Arc::make_mut(&mut view.settings_options).set(SettingId::RenderFog.index(), 0);
            Fixture::Menu(Box::new(view))
        },
    },
    State {
        name: "settings-video-graphics",
        size: [1280, 1450],
        gui_scale: GUI_SCALE,
        fixture: || video_tab(VideoTab::Graphics),
    },
    State {
        name: "settings-video-hud",
        size: [1280, 1300],
        gui_scale: GUI_SCALE,
        fixture: || video_tab(VideoTab::Hud),
    },
    State {
        name: "settings-video-page",
        size: [1280, 950],
        gui_scale: GUI_SCALE,
        fixture: || settings_page(SettingSection::Video, false),
    },
];

fn filtered(filter: SettingsFilter) -> Fixture {
    let mut view = settings(SettingSection::Video.definition().name);
    view.settings.filter = filter;
    if filter == SettingsFilter::Modified {
        view.hovered = Some(MenuAction::SettingsResetOption(SettingId::Gamma));
    }
    let options = Arc::make_mut(&mut view.settings_options);
    for id in [
        SettingId::FieldOfView,
        SettingId::MaxFramerate,
        SettingId::MainVolume,
        SettingId::Gamma,
    ] {
        options.toggle_favorite(id);
    }
    options.set(SettingId::FieldOfView.index(), 85);
    options.set(SettingId::MainVolume.index(), 60);
    options.set(SettingId::Gamma.index(), 75);
    Fixture::Menu(Box::new(view))
}

fn video_tab(tab: VideoTab) -> Fixture {
    let mut view = settings(SettingSection::Video.definition().name);
    view.settings.video_tab = tab;
    view.settings.advanced_graphics = tab == VideoTab::Display;
    Fixture::Menu(Box::new(view))
}

/// Shows French video labels and help text with their accented glyphs.
fn settings_video_french() -> Fixture {
    let mut view = settings(SettingSection::Video.definition().name);
    Arc::make_mut(&mut view.settings_options).set_language("fr_FR");
    Fixture::Menu(Box::new(view))
}

/// One settings page, optionally signed in, with the sidebar beside it.
fn settings_page(section: SettingSection, signed_in: bool) -> Fixture {
    let mut view = settings(section.definition().name);
    if signed_in {
        view.auth_state = launcher::menu::auth::AuthState::Authenticated;
    }
    Fixture::Menu(Box::new(view))
}

/// Shows the keyboard options and command macro modifier without a live session.
pub(super) fn settings_keyboard() -> Fixture {
    Fixture::Menu(Box::new(settings("keyboard_and_mouse_forced_index")))
}

/// Scrolls the General section to toggle `id` through the client's focus scrolling; a toggle's
/// action carries the value it switches to.
pub(super) fn settings_general_toggle(id: SettingId) -> Fixture {
    let mut view = settings(SettingSection::General.definition().name);
    view.focused_action = Some(MenuAction::SettingsOption(
        id.index() as u16,
        1 - view.settings_options.value(id),
    ));
    Fixture::Menu(Box::new(view))
}

/// The General section with its Advanced toggles on.
pub(super) fn settings_general_diagnostics_on() -> Fixture {
    let mut view = settings(SettingSection::General.definition().name);
    let mut options = (*view.settings_options).clone();
    for row in SettingPanel::GeneralAdvanced.options() {
        options.set(row.id.index(), 1);
    }
    view.settings_options = Arc::new(options);
    view.focused_action = Some(MenuAction::SettingsOption(
        SettingId::RecordNetworkSession.index() as u16,
        0,
    ));
    Fixture::Menu(Box::new(view))
}

/// Scrolls the General section to its last row, the Copy performance report button.
pub(super) fn settings_general_performance_report() -> Fixture {
    let mut view = settings(SettingSection::General.definition().name);
    view.focused_action = Some(MenuAction::SettingsSupport(
        launcher::menu::settings_support::SupportAction::CopyPerformanceReport,
    ));
    Fixture::Menu(Box::new(view))
}

/// Shows the same physical hotbar binding with a fallback or an observed AZERTY label.
pub(super) fn settings_keyboard_layout(observed: bool) -> Fixture {
    use launcher::menu::settings_options::{
        BindingId, KEY_BINDINGS, control_bindings::decode_control,
    };

    let mut view = settings("keyboard_and_mouse_forced_index");
    let row = KEY_BINDINGS
        .iter()
        .position(|(_, name)| *name == BindingId::Hotbar1.name())
        .unwrap();
    let settings = Arc::make_mut(&mut view.settings_options);
    assert!(settings.remap(row, decode_control(0x14).unwrap()));
    if observed {
        settings.set_key_label(0x14, "a");
    }
    Fixture::Menu(Box::new(view))
}

/// Shows editable matches from outside the selected settings category.
fn settings_search(query: &str) -> Fixture {
    let mut view = settings("accessibility_forced_index");
    view.settings_query = query.to_owned();
    view.field = Some(launcher::menu::MenuField::SettingsQuery);
    view.focused_action = Some(MenuAction::SearchSettings);
    view.caret.byte = query.len();
    Fixture::Menu(Box::new(view))
}

/// Shows the Accessibility GUI-scale slider above its default.
pub(super) fn settings_gui_scale() -> Fixture {
    let mut view = settings("accessibility_forced_index");
    view.gui_scale_percent = ui::GuiScalePercent::new(135).unwrap();
    view.gui_scale_modified = true;
    Fixture::Menu(Box::new(view))
}

/// Focuses the occlusion toggle at its saved value in the Video settings viewport.
pub(super) fn settings_video_culling(enabled: bool) -> Fixture {
    let mut view = settings("video_forced_index");
    view.settings.video_tab = VideoTab::Performance;
    Arc::make_mut(&mut view.settings_options)
        .set(SettingId::ChunkOcclusionCulling.index(), i32::from(enabled));
    view.focused_action = Some(MenuAction::SettingsOption(
        SettingId::ChunkOcclusionCulling.index() as u16,
        i32::from(!enabled),
    ));
    Fixture::Menu(Box::new(view))
}

/// Filters an anonymous cache inventory without changing its original row indices.
fn storage_search(query: &str) -> Fixture {
    let Fixture::Menu(mut view) = out_of_game::settings_storage() else {
        unreachable!()
    };
    view.storage_query = query.into();
    Fixture::Menu(view)
}
