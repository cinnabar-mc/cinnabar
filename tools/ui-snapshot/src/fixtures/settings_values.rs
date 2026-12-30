//! Slider readouts, modified counts, resets and the offer to undo one.

use super::{
    Arc, Fixture, GUI_SCALE, MenuAction, MenuView, SIZE, SettingId, SettingSection, State, settings,
};
use launcher::{
    graphics_backend::{Backend, Platform},
    menu::{
        MenuDialog, MenuField,
        settings_options::{
            SettingsGroup, SettingsOptions,
            layout::{SettingsFilter, VideoTab},
            reset::Reset,
            restart::RendererState,
        },
        view::MenuCaret,
    },
};

pub(super) const STATES: &[State] = &[
    State {
        name: "settings-slider-stops",
        size: [1280, 1300],
        gui_scale: GUI_SCALE,
        fixture: || menu(performance(100)),
    },
    State {
        name: "settings-slider-typing",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || menu(typing(SettingId::MaxFramerate, "100")),
    },
    State {
        name: "settings-slider-typing-french",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || {
            let mut view = typing(SettingId::MaxFramerate, "100");
            options(&mut view).set_language("fr_FR");
            menu(view)
        },
    },
    State {
        name: "settings-slider-typing-narrow",
        size: [376, 250],
        gui_scale: 1,
        fixture: || menu(typing(SettingId::MaxFramerate, "100")),
    },
    State {
        name: "settings-reset-undo",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || menu(after_reset(false)),
    },
    State {
        name: "settings-reset-undo-restart",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || menu(after_reset(true)),
    },
    State {
        name: "settings-reset-undo-french-phone",
        size: [376, 250],
        gui_scale: 1,
        fixture: || {
            let mut view = after_reset(true);
            options(&mut view).set_language("fr_FR");
            menu(view)
        },
    },
    State {
        name: "settings-reset-all",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || {
            let mut view = modified();
            view.dialog = Some(MenuDialog::SettingsResetGroup(SettingsGroup::All));
            menu(view)
        },
    },
    State {
        name: "settings-modified-list",
        size: [1280, 920],
        gui_scale: GUI_SCALE,
        fixture: || menu(modified()),
    },
    State {
        name: "settings-modified-narrow",
        size: [800, 720],
        gui_scale: GUI_SCALE,
        fixture: || menu(modified()),
    },
    State {
        name: "settings-touch-help",
        size: [1280, 1200],
        gui_scale: GUI_SCALE,
        fixture: || {
            let mut view = settings(SettingSection::Touch.definition().name);
            view.touch_available = true;
            menu(view)
        },
    },
    State {
        name: "settings-camera-french",
        size: [1280, 1300],
        gui_scale: GUI_SCALE,
        fixture: || {
            let mut view = video(VideoTab::Camera);
            options(&mut view).set_language("fr_FR");
            menu(view)
        },
    },
];

fn menu(view: MenuView) -> Fixture {
    Fixture::Menu(Box::new(view))
}

fn options(view: &mut MenuView) -> &mut SettingsOptions {
    Arc::make_mut(&mut view.settings_options)
}

fn video(tab: VideoTab) -> MenuView {
    let mut view = settings(SettingSection::Video.definition().name);
    view.settings.video_tab = tab;
    view
}

/// The Performance tab with a cap of `fps`, which need not be one of the slider's stops.
fn performance(fps: i32) -> MenuView {
    let mut view = video(VideoTab::Performance);
    options(&mut view).set(SettingId::MaxFramerate.index(), fps);
    options(&mut view).set(SettingId::RenderDistance.index(), 16);
    view
}

/// `id`'s readout with `text` typed into it.
fn typing(id: SettingId, text: &str) -> MenuView {
    let mut view = performance(144);
    view.field = Some(MenuField::SettingValue(id));
    view.focused_action = Some(MenuAction::SettingsValue(id));
    view.setting_value = text.into();
    view.caret = MenuCaret {
        byte: text.len(),
        shown: true,
        ..Default::default()
    };
    view
}

/// Changed settings from several categories, listed by the Modified filter.
fn modified() -> MenuView {
    let mut view = video(VideoTab::Overview);
    view.settings.filter = SettingsFilter::Modified;
    for (id, value) in [
        (SettingId::FieldOfView, 85),
        (SettingId::MaxFramerate, 144),
        (SettingId::OreuiDarkMode, 0),
        (SettingId::MainVolume, 60),
        (SettingId::HideHand, 1),
    ] {
        options(&mut view).set(id.index(), value);
    }
    view
}

/// Video just after its reset; `restart` also returns the Graphics API to Auto.
fn after_reset(restart: bool) -> MenuView {
    let mut view = video(VideoTab::Overview);
    let options = options(&mut view);
    options.set_platform(Platform::Windows);
    options.set(SettingId::FieldOfView.index(), 85);
    if restart {
        options.set(SettingId::GraphicsApi.index(), Backend::Vulkan as i32 + 1);
    }
    let launch = options.graphics_api();
    let active = launch.unwrap_or(Backend::Dx12);
    let revision = options.graphics_api_revision();
    let reset = Reset::Settings(SettingsGroup::VIDEO);
    options.reset(reset);
    view.settings.renderer.launch = Some(RendererState::new(active, launch, revision, false));
    view.settings.undo = Some(reset);
    view
}
