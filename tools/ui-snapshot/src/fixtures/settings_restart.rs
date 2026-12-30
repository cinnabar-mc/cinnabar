//! The restart flow and setting notes, shown as Windows and Android players see them.

use super::{
    Arc, Fixture, GUI_SCALE, MenuAction, MenuView, SIZE, SMALL_SETTINGS_SIZE, SettingId,
    SettingSection, State, settings,
};
use launcher::{
    graphics_backend::{Backend, Platform},
    menu::{
        MenuDialog,
        settings_options::{
            layout::VideoTab,
            restart::{RendererState, RestartPrompt},
        },
    },
};

pub(super) const STATES: &[State] = &[
    State {
        name: "settings-graphics-api",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || menu(display(Platform::Windows, Backend::Dx12)),
    },
    State {
        name: "settings-restart",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || menu(waiting(Platform::Windows, Backend::Dx12, Backend::Vulkan)),
    },
    State {
        name: "settings-restart-later",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || {
            let mut view = waiting(Platform::Windows, Backend::Dx12, Backend::Vulkan);
            view.settings.renderer.answered = view.pending_restart().map(|change| change.revision);
            menu(view)
        },
    },
    State {
        name: "settings-restart-small",
        size: SMALL_SETTINGS_SIZE,
        gui_scale: GUI_SCALE,
        fixture: || {
            let mut view = waiting(Platform::Windows, Backend::Dx12, Backend::Vulkan);
            view.settings.video_tab = VideoTab::Overview;
            menu(view)
        },
    },
    State {
        name: "settings-restart-android",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || menu(waiting(Platform::Android, Backend::Vulkan, Backend::Gl)),
    },
    State {
        name: "settings-restart-french-phone",
        size: [376, 250],
        gui_scale: 1,
        fixture: || {
            let mut view = waiting(Platform::Android, Backend::Vulkan, Backend::Gl);
            Arc::make_mut(&mut view.settings_options).set_language("fr_FR");
            menu(view)
        },
    },
    State {
        name: "settings-restart-question-french",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || {
            let mut view = waiting(Platform::Windows, Backend::Dx12, Backend::Vulkan);
            Arc::make_mut(&mut view.settings_options).set_language("fr_FR");
            view.over_world = true;
            view.dialog = Some(MenuDialog::SettingsRestart(RestartPrompt::LeavingSettings));
            menu(view)
        },
    },
    State {
        name: "settings-restart-question",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || {
            let mut view = waiting(Platform::Windows, Backend::Dx12, Backend::Vulkan);
            view.dialog = Some(MenuDialog::SettingsRestart(RestartPrompt::LeavingSettings));
            menu(view)
        },
    },
    State {
        name: "settings-restart-in-world",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || {
            let mut view = waiting(Platform::Windows, Backend::Dx12, Backend::Vulkan);
            view.over_world = true;
            view.dialog = Some(MenuDialog::SettingsRestart(RestartPrompt::LeavingWorld));
            menu(view)
        },
    },
    State {
        name: "settings-graphics-api-locked",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || {
            let mut view = display(Platform::Windows, Backend::Vulkan);
            if let Some(renderer) = &mut view.settings.renderer.launch {
                renderer.environment_locked = true;
            }
            menu(view)
        },
    },
    State {
        name: "settings-graphics-api-caution",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || {
            let mut view = waiting(Platform::Windows, Backend::Gl, Backend::Gl);
            view.focused_action = None;
            menu(view)
        },
    },
    State {
        name: "settings-reflex-en",
        size: [1280, 960],
        gui_scale: GUI_SCALE,
        fixture: || reflex("en_US"),
    },
    State {
        name: "settings-reflex-fr",
        size: [1280, 960],
        gui_scale: GUI_SCALE,
        fixture: || reflex("fr_FR"),
    },
    State {
        name: "settings-performance-notes",
        size: [1280, 1900],
        gui_scale: GUI_SCALE,
        fixture: performance_notes,
    },
    State {
        name: "settings-shader-pack-notes",
        size: [1280, 1500],
        gui_scale: GUI_SCALE,
        fixture: shader_pack_notes,
    },
];

fn menu(view: MenuView) -> Fixture {
    Fixture::Menu(Box::new(view))
}

/// Video's Display tab on `platform` after a launch on Auto that runs `active`.
fn display(platform: Platform, active: Backend) -> MenuView {
    let mut view = settings(SettingSection::Video.definition().name);
    view.settings.video_tab = VideoTab::Display;
    view.settings.renderer.launch = Some(RendererState::new(active, None, 0, false));
    Arc::make_mut(&mut view.settings_options).set_platform(platform);
    view
}

/// [`display`] after the player picked `chosen`.
fn waiting(platform: Platform, active: Backend, chosen: Backend) -> MenuView {
    let mut view = display(platform, active);
    let value = chosen as i32 + 1;
    Arc::make_mut(&mut view.settings_options).set(SettingId::GraphicsApi.index(), value);
    view.focused_action = Some(MenuAction::SettingsOption(
        SettingId::GraphicsApi.index() as u16,
        value,
    ));
    view
}

/// Performance controls for a compatible Windows display.
fn reflex(language: &str) -> Fixture {
    let mut view = display(Platform::Windows, Backend::Dx12);
    view.settings.video_tab = VideoTab::Performance;
    view.settings.renderer.reflex_available = true;
    let options = Arc::make_mut(&mut view.settings_options);
    options.set_language(language);
    options.set(SettingId::Reflex.index(), render_api::ReflexMode::On as i32);
    menu(view)
}

/// The Performance tab with every value past its caution.
fn performance_notes() -> Fixture {
    let mut view = display(Platform::Windows, Backend::Dx12);
    view.settings.video_tab = VideoTab::Performance;
    let options = Arc::make_mut(&mut view.settings_options);
    options.set_render_resolution_default(Some(65));
    for (id, value) in [
        (SettingId::MaxFramerate, 20),
        (SettingId::Vsync, render_api::VsyncMode::OffNoTearing as i32),
        (SettingId::Vrr, render_api::VrrPreference::On as i32),
        (SettingId::RenderDistance, 128),
        (SettingId::RenderResolution, 100),
        (SettingId::ChunkOcclusionCulling, 0),
    ] {
        options.set(id.index(), value);
    }
    menu(view)
}

/// The Graphics tab while a shader pack replaces the renderer that MSAA belongs to.
fn shader_pack_notes() -> Fixture {
    let mut view = display(Platform::Windows, Backend::Dx12);
    view.settings.video_tab = VideoTab::Graphics;
    view.render_mode = ui::RenderMode::ShaderPack;
    view.shader_pack = Some("Sample Shaders.zip".into());
    let options = Arc::make_mut(&mut view.settings_options);
    options.set(SettingId::Msaa.index(), 4);
    options.set(SettingId::RenderClouds.index(), 0);
    menu(view)
}
