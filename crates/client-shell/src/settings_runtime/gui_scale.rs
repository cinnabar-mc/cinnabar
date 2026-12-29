use crate::menu::MenuRuntime;
use crate::ui_resources::UiPresentationResource;
use bevy::{
    prelude::{Query, ResMut, With},
    window::{PrimaryWindow, Window},
};

pub fn apply_gui_scale_setting(
    mut menu: ResMut<MenuRuntime>,
    mut presentation: ResMut<UiPresentationResource>,
    windows: Query<&Window, With<PrimaryWindow>>,
) {
    let Ok(window) = windows.single() else {
        return;
    };
    let physical = [window.physical_width(), window.physical_height()];
    let desktop = ui::DesktopGuiScale::for_window(physical);
    if menu.displayed_desktop_scale() != Some(desktop) {
        menu.sync_gui_scale(desktop);
    }
    let preference = menu.gui_scale_preference();
    if presentation.gui_scale_preference() != preference {
        presentation.set_gui_scale_preference(preference);
    }
    let modifier = menu.gui_scale_modifier();
    if presentation.gui_scale_modifier() != modifier {
        presentation.set_gui_scale_modifier(modifier);
    }
}
