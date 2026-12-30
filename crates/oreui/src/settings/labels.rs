//! Displayed option labels and help text shared by category rows and search.

use super::Content;
use launcher::graphics_backend::Platform;
use launcher::menu::settings_options::SettingId;

/// Follows the VSync help while frames are held at the refresh rate with VSync off.
pub(super) const REFRESH_CAP_HINT: &str =
    "Your display or graphics driver appears to limit FPS to the refresh rate even with VSync off.";

impl Content<'_, '_> {
    /// Resolves the same translated labels and client help text used by editable rows.
    pub(super) fn option_text(&self, id: SettingId) -> (String, String) {
        if id == SettingId::FullScreen {
            if !cfg!(target_arch = "wasm32")
                && matches!(Platform::current(), Platform::Linux | Platform::Windows)
            {
                return (
                    self.word(SettingId::BorderlessFullscreen.definition().label),
                    self.word("options.borderlessFullscreen.displayDescription"),
                );
            }
            return (
                self.word(id.definition().label),
                self.word("options.fullscreen.description"),
            );
        }
        if id == SettingId::BorderlessFullscreen {
            return (
                self.word(id.definition().label),
                self.word("options.borderlessFullscreen.description"),
            );
        }
        let option = id.definition();
        let label_key = if id == SettingId::GuiScale {
            "options.guiScale.optionName.name"
        } else {
            option.oreui_label.unwrap_or(option.label)
        };
        let title = self.word(label_key);
        let base_key = label_key.strip_suffix(".name").unwrap_or(label_key);
        let description_key = match id {
            SettingId::KeyboardMouseInvertYAxis => {
                "options.invertYAxis.Mouse.description".to_owned()
            }
            SettingId::ControllerInvertYAxis => "options.invertYAxis.description".to_owned(),
            SettingId::TouchControlMode => {
                launcher::menu::settings_options::touch_control_mode::description_key(
                    self.view.settings_options.touch_control_mode(),
                )
                .to_owned()
            }
            _ => format!("{base_key}.description"),
        };
        let description = super::localization::locale_text(
            &description_key,
            self.view.settings_options.language(),
        )
        .map(str::to_owned)
        .or_else(|| (self.translate)(&description_key).map(|text| text.to_string()))
        .unwrap_or_default();
        let description = if id == SettingId::Vsync && self.view.vsync.forced.is_some() {
            self.word(
                "Controlled by the launch options. Remove the VSync override to change it here.",
            )
        } else if id == SettingId::ChunkOcclusionCulling {
            "Skip terrain hidden behind other blocks. Visible terrain stays available.".to_owned()
        } else if id == SettingId::EntityDistance {
            "How far away mobs, dropped items and other entities are drawn. Players are never hidden.".to_owned()
        } else if id == SettingId::DynamicLights {
            launcher::menu::settings_options::DYNAMIC_LIGHTS_DESCRIPTION.to_owned()
        } else if id == SettingId::FarTerrain {
            "Draw simplified terrain received from this world. Off by default. Auto enables it above this device's full-detail distance.".to_owned()
        } else if id == SettingId::FullDetailDistance {
            "Chunks around you drawn with every block while Far Terrain is enabled. Auto chooses for this device.".to_owned()
        } else if id == SettingId::RenderResolution {
            launcher::menu::settings_options::render_resolution::DESCRIPTION.to_owned()
        } else if id == SettingId::GraphicsApi {
            "Restart required. Auto checks driver stability before choosing an API. WGPU_BACKEND takes priority over this setting.".to_owned()
        } else if id == SettingId::ViewBobbing {
            "Minimal bobs only the hand; Full also bobs the camera.".to_owned()
        } else if id == SettingId::CinnabarVisible {
            "Let other Cinnabar players see a Cinnabar badge next to your name.".to_owned()
        } else if id == SettingId::CountServerPlay {
            "Count your play on servers in Cinnabar's public list toward Popular on Cinnabar. Only the listing's ID is sent, never an address. Servers that aren't on that list, including private ones, are never reported. Nothing is counted while you are hidden.".to_owned()
        } else if id == SettingId::CinnabarBadges {
            "Show Cinnabar badges beside player names and in the player list.".to_owned()
        } else if id == SettingId::AutoUpdateEnabled {
            "Check and download updates in the background. Changing channels always checks immediately.".to_owned()
        } else if id == SettingId::InstallUpdatesOnQuit {
            "Install newer updates when you quit. Older channel switches require Restart and switch.".to_owned()
        } else if id == SettingId::UpdateChannel {
            "Changing this checks for the latest release, even with automatic checks off."
                .to_owned()
        } else if id == SettingId::ScreenAnimations {
            "Smooth highlights, button presses and screen transitions. Turn off for an instant interface.".to_owned()
        } else if id == SettingId::VerboseLogging {
            "Write detailed network, session, core and resource pack logs. Applies now and at launch. CINNABAR_LOG or RUST_LOG take priority when set.".to_owned()
        } else if id == SettingId::CustomPackHotbar {
            "Use custom hotbar textures from active resource packs when available. Turn off to keep the vanilla hotbar.".to_owned()
        } else if id == SettingId::RecordNetworkSession {
            "Save each new server session's packets to the logs folder. The recording contains chat messages and player names. It stays on this device and is never uploaded.".to_owned()
        } else if description.is_empty() {
            let fallback = super::localization::fallback(&description_key);
            if fallback == description_key {
                String::new()
            } else {
                fallback.to_owned()
            }
        } else {
            description
        };
        let description = if id == SettingId::Vsync && self.view.refresh_cap_hint_shown() {
            let hint = self.word(REFRESH_CAP_HINT);
            if description.is_empty() {
                hint
            } else {
                format!("{description}\n{hint}")
            }
        } else {
            description
        };
        if id == SettingId::Reflex {
            let mut help = description;
            if self.view.settings.reflex_override.is_some() {
                help.push(' ');
                help.push_str(&self.word("Set by --reflex for this session."));
            }
            if let Some(maximum) = self.view.settings.reflex_support
                && maximum != render_api::ReflexPreference::OnBoost
            {
                help.push(' ');
                help.push_str(&self.word(if maximum == render_api::ReflexPreference::On {
                    "Boost is unavailable. On + Boost uses On."
                } else {
                    "Unavailable on this graphics device or backend."
                }));
            }
            return (title, help);
        }
        (title, description)
    }
}
