//! Persists video settings after their Bevy adapters publish applied values.
use super::MenuRuntime;
use bevy::prelude::ResMut;
use launcher::menu::settings_options::persistence::writer::RETRY_DELAY;
use launcher::menu::view::VsyncView;
use launcher_host::video_settings::{SavedVideoSettings, save, writer};
use std::time::Instant;

/// GUI scale and window settings with their pending save.
#[derive(Debug)]
pub(super) struct MenuDisplay {
    pub(super) gui_scale_preference: Option<u8>,
    pub(super) gui_scale: ui::GuiScaleModifier,
    pub(super) desktop_scale: Option<ui::DesktopGuiScale>,
    pub(super) fullscreen: bool,
    pub(super) fullscreen_change: Option<bool>,
    pub(super) video_settings_writer: Option<writer::Writer>,
    pub(super) last_saved_video_settings: SavedVideoSettings,
    pub(super) failed_video_settings_save: Option<(SavedVideoSettings, Instant)>,
    pub(super) vsync: VsyncView,
}

impl MenuRuntime {
    /// The launch override and support shown by the Video row.
    pub fn reflex_view(
        &self,
    ) -> (
        Option<render_api::ReflexPreference>,
        Option<render_api::ReflexPreference>,
    ) {
        let view = &self.preferences.settings;
        (view.reflex_override, view.reflex_support)
    }

    /// Updates only the transient controls, preserving the player's saved choice.
    pub fn set_reflex_view(
        &mut self,
        forced: Option<render_api::ReflexPreference>,
        support: Option<render_api::ReflexPreference>,
    ) {
        self.preferences.settings.reflex_override = forced;
        self.preferences.settings.reflex_support = support;
    }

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
    if menu.external.is_some() || menu.preferences.transfer.saving() || menu.settings_slider_held()
    {
        return;
    }
    sync_video_settings(&mut menu);
}

/// Submits and drains pending video preferences during orderly shutdown, even while a drag is held.
pub(super) fn flush_video_settings(menu: &mut MenuRuntime) -> std::io::Result<()> {
    if menu.external.is_some() || menu.preferences.transfer.saving() {
        return Ok(());
    }
    let settings = menu.video_preferences();
    let result = if let Some(mut writer) = menu.display.video_settings_writer.take() {
        writer.submit(settings).and_then(|()| writer.finish())
    } else if settings != menu.display.last_saved_video_settings {
        save(&menu.layout.user_config_root, settings).map_err(|error| format!("{error:#}"))
    } else {
        return Ok(());
    };
    result.map_err(|error| std::io::Error::other(format!("video settings: {error}")))?;
    menu.display.last_saved_video_settings = settings;
    menu.display.failed_video_settings_save = None;
    Ok(())
}

/// Also queues edits that overtook a confirmed import during the last frame.
pub(super) fn sync_video_settings(menu: &mut MenuRuntime) {
    let settings = menu.video_preferences();
    if let Some(writer) = menu.display.video_settings_writer.as_mut() {
        let results = writer.poll();
        for (saved, result) in results {
            match result {
                Ok(()) => {
                    menu.display.last_saved_video_settings = saved;
                    menu.display.failed_video_settings_save = None;
                }
                Err(error) => {
                    menu.display.failed_video_settings_save =
                        Some((saved, Instant::now() + RETRY_DELAY));
                    menu.message = Some(format!("Video settings could not be saved: {error}"));
                }
            }
        }
    }
    if (settings == menu.display.last_saved_video_settings
        && menu.display.video_settings_writer.is_none())
        || menu
            .display
            .failed_video_settings_save
            .is_some_and(|(failed, due)| failed == settings && Instant::now() < due)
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
        menu.display.video_settings_writer = None;
        menu.display.failed_video_settings_save = Some((settings, Instant::now() + RETRY_DELAY));
        menu.message = Some(format!("Video settings could not be saved: {error}"));
    }
}

#[cfg(test)]
mod tests;
