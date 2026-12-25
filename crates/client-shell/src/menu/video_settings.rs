//! Persists video settings after their Bevy adapters publish applied values.
use super::MenuRuntime;
use bevy::prelude::ResMut;
use launcher::menu::view::VsyncView;
use launcher_host::video_settings::{SavedVideoSettings, save, writer};

/// GUI scale and window settings with their pending save.
#[derive(Debug)]
pub(super) struct MenuDisplay {
    pub(super) gui_scale_preference: Option<u8>,
    pub(super) gui_scale_offset: i8,
    pub(super) gui_scale_display_offset: i8,
    pub(super) gui_scale_choices: Vec<ui::DesktopGuiScaleChoice>,
    pub(super) fullscreen: bool,
    pub(super) fullscreen_change: Option<bool>,
    pub(super) video_settings_writer: Option<writer::Writer>,
    pub(super) last_saved_video_settings: SavedVideoSettings,
    pub(super) failed_video_settings_save: Option<SavedVideoSettings>,
    pub(super) vsync: VsyncView,
}

impl MenuRuntime {
    /// Publishes whether the driver or display holds frames at the refresh rate with VSync off.
    pub fn set_held_at_refresh(&mut self, held: bool) {
        self.display.vsync.held_at_refresh = held;
    }

    /// The last published reading, so callers can skip an unchanged write.
    #[must_use]
    pub fn held_at_refresh(&self) -> bool {
        self.display.vsync.held_at_refresh
    }
}

/// Run after the fullscreen and GUI adapters so the stored tuple is the applied
/// mode plus the raw modifier. A viewport clamp never changes the saved value.
pub fn persist_video_settings(mut menu: ResMut<MenuRuntime>) {
    if menu.external.is_some() {
        return;
    }
    let settings = SavedVideoSettings {
        fullscreen: menu.display.fullscreen,
        gui_scale_offset: menu.display.gui_scale_offset,
    };
    if let Some(writer) = menu.display.video_settings_writer.as_mut() {
        let results = writer.poll();
        for (saved, result) in results {
            match result {
                Ok(()) => {
                    menu.display.last_saved_video_settings = saved;
                    menu.display.failed_video_settings_save = None;
                }
                Err(error) => {
                    menu.display.failed_video_settings_save = Some(saved);
                    menu.message = Some(format!("Video settings could not be saved: {error}"));
                }
            }
        }
    }
    if (settings == menu.display.last_saved_video_settings
        && menu.display.video_settings_writer.is_none())
        || Some(settings) == menu.display.failed_video_settings_save
    {
        return;
    }
    if menu.display.video_settings_writer.is_none() {
        let root = menu.layout.user_config_root.clone();
        match writer::Writer::new(move |value| {
            save(&root, value).map_err(|error| format!("{error:#}"))
        }) {
            Ok(writer) => menu.display.video_settings_writer = Some(writer),
            Err(error) => {
                menu.message = Some(format!("Video settings writer could not start: {error}"));
                return;
            }
        }
    }
    if let Err(error) = menu
        .display
        .video_settings_writer
        .as_mut()
        .expect("writer started")
        .submit(settings)
    {
        menu.display.failed_video_settings_save = Some(settings);
        menu.message = Some(format!("Video settings could not be saved: {error}"));
    }
}

#[cfg(test)]
mod tests;
