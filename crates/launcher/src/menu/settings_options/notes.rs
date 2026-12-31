//! The note under a setting: what its current value costs, or why it does nothing.
//!
//! Defaults and the presets up to Quality never show a caution on any device.

use render_api::{VrrPreference, far_terrain::FarTerrainMode};

use super::restart::RendererState;
use super::vulkan_driver::VulkanDriver;
use super::{SettingId, SettingsOptions};
use crate::graphics_backend::{Backend, Platform};
use crate::menu::view::VsyncView;

#[cfg(test)]
mod tests;

pub const RESTART: &str = "Restart to switch to %1$s. Using %2$s now.";
pub const LOCKED_BY_ENVIRONMENT: &str =
    "Controlled by the WGPU_BACKEND environment variable. Using %1$s now.";
pub const OPENGL_ON_WINDOWS: &str = "Caution: OpenGL on Windows is experimental and may lower FPS or cause instability. Use Auto unless troubleshooting.";
pub const GLES_ON_ANDROID: &str = "Caution: OpenGL ES is slower and lacks Vulkan shader caching. Use Auto unless troubleshooting.";
pub const TURNIP_ON_ANDROID: &str =
    "Caution: Turnip is experimental. If it fails to start, choose System and restart.";
pub const DRIVER_NEEDS_VULKAN: &str = "No effect while Graphics API is %1$s.";
pub const DRIVER_NOT_IN_USE: &str =
    "No effect: this launch uses %1$s. Choose a driver again and restart to retry Vulkan.";
pub const VULKAN_ON_WINDOWS: &str = "Caution: DirectX 12 (Auto) is recommended on Windows. Vulkan lacks GPU frame pacing and can lower FPS.";
/// The driver rule itself stays in English, as in the logs.
pub const DRIVER_RULE: &str =
    "Caution: %1$s Update your graphics driver or use Auto unless troubleshooting.";
pub const FAR_RENDER_DISTANCE: &str =
    "Caution: Keeping this much terrain in memory can lower FPS or cause stutters.";
pub const MSAA_8X: &str =
    "Caution: 8x MSAA uses significantly more graphics memory with minimal visual gain over 4x.";
pub const HIGH_RESOLUTION: &str =
    "Caution: Above the %1$s% recommended for your hardware. Lower it for higher FPS.";
pub const CULLING_OFF: &str =
    "Caution: Turning this off draws hidden terrain and caves, lowering FPS.";
pub const LOW_FRAME_RATE: &str =
    "Caution: Limits below 30 FPS slow menus and make controls feel delayed.";
pub const SHADER_PACK_DISABLES: &str = "Disabled while a shader pack is active.";
pub const SHADER_PACK_BLOCKS_FAR_TERRAIN: &str = "Disabled by the active shader pack.";
pub const NEEDS_FAR_TERRAIN: &str = "No effect while Far Terrain is off.";
pub const FAR_TERRAIN_BLOCKED: &str = "No effect: the active shader pack turns Far Terrain off.";
pub const FAR_TERRAIN_NOT_REACHED: &str =
    "No effect up to %1$s chunks of Render Distance, where Auto keeps Far Terrain off.";
pub const NEEDS_LOWER_RESOLUTION: &str =
    "No effect at 100% Render Resolution while Dynamic Resolution is off.";
pub const SHADER_PACK_STOPS_UPSCALING: &str =
    "No effect at 100% Render Resolution: the active shader pack turns Dynamic Resolution off.";
pub const VSYNC_REPLACES_VRR: &str = "No effect while VSync is on.";
pub const VRR_CAP: &str =
    "Caps FPS just below refresh rate. Use only with a G-SYNC or FreeSync display.";
pub const NEEDS_CLOUDS: &str = "No effect while clouds are off.";
/// Shown while frames are held at the refresh rate with VSync off.
pub const REFRESH_CAP: &str =
    "Your display or graphics driver appears to limit FPS to the refresh rate even with VSync off.";
pub const REFRESH_CAP_ON_VULKAN: &str = "Your display or graphics driver appears to limit FPS to the refresh rate even with VSync off. Try Graphics API: Auto.";
pub const RECORDING_SESSION: &str =
    "New sessions are being recorded. Recordings grow while you play, so turn this off when done.";
pub const HIGH_SIMULATION_DISTANCE: &str =
    "High values use more processor time and memory while the world runs.";
/// The Shaders tab's banner; `%1$s` is the product name.
pub const SHADER_PACKS: &str = "Shader packs are experimental, lower FPS, and use more graphics memory. If a pack fails to load, %1$s falls back to Vanilla rendering.";

/// Fixed limits below this delay menus and controls noticeably.
const LOW_FRAMES_PER_SECOND: i32 = 30;
/// Simulation distances from here on get a note; worlds start at 4.
const HIGH_SIMULATION_CHUNKS: i32 = 8;

/// What a note says; a row shows only the first kind that applies, in this order.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum NoteKind {
    Restart,
    Locked,
    Caution,
    NoEffect,
    Info,
}

/// One note; `text` is English and also its localization key.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Note {
    pub kind: NoteKind,
    pub text: &'static str,
    values: Vec<String>,
}

impl Note {
    fn new(kind: NoteKind, text: &'static str) -> Self {
        Self::with(kind, text, [])
    }

    fn with<const N: usize>(kind: NoteKind, text: &'static str, values: [String; N]) -> Self {
        Self {
            kind,
            text,
            values: values.into(),
        }
    }

    /// Puts this note's values into `template`, its text in the player's language.
    pub fn fill(&self, template: &str) -> String {
        self.values
            .iter()
            .enumerate()
            .fold(template.to_owned(), |text, (index, value)| {
                text.replace(&format!("%{}$s", index + 1), value)
            })
    }
}

/// What a note depends on beyond the saved settings.
#[derive(Clone, Copy, Debug, Default)]
pub struct Session {
    pub renderer: Option<RendererState>,
    /// A shader pack draws the world.
    pub shader_pack: bool,
    /// That pack turns Far Terrain off.
    pub far_terrain_blocked: bool,
    pub vsync: VsyncView,
    /// The launch environment turns packet recording off whatever its setting says.
    pub capture_disabled: bool,
}

/// The note under a local world's simulation distance.
pub fn simulation_distance(chunks: i32) -> Option<Note> {
    (chunks >= HIGH_SIMULATION_CHUNKS).then(|| Note::new(NoteKind::Info, HIGH_SIMULATION_DISTANCE))
}

impl SettingsOptions {
    /// The most important note for `id`'s current value.
    pub fn note(&self, id: SettingId, session: &Session) -> Option<Note> {
        use NoteKind::{Caution, Info, NoEffect};
        let value = self.value(id);
        let on = |id: SettingId| self.value(id) != 0;
        let notes: &[(bool, NoteKind, &'static str)] = match id {
            SettingId::GraphicsApi => return self.graphics_api_note(session.renderer.as_ref()),
            SettingId::VulkanDriver => return self.vulkan_driver_note(session.renderer.as_ref()),
            SettingId::RenderResolution => return self.render_resolution_note(),
            SettingId::RenderDistance => &[(
                value > i32::from(self.comfortable_render_distance()),
                Caution,
                FAR_RENDER_DISTANCE,
            )],
            SettingId::Msaa => &[
                (
                    value > 1 && session.shader_pack,
                    NoEffect,
                    SHADER_PACK_DISABLES,
                ),
                (value >= 8 && !session.shader_pack, Caution, MSAA_8X),
            ],
            SettingId::DynamicResolution => &[(
                value != 0 && session.shader_pack,
                NoEffect,
                SHADER_PACK_DISABLES,
            )],
            SettingId::ChunkOcclusionCulling => &[(value == 0, Caution, CULLING_OFF)],
            SettingId::MaxFramerate => &[(value < LOW_FRAMES_PER_SECOND, Caution, LOW_FRAME_RATE)],
            SettingId::FarTerrain => &[(
                self.far_terrain_mode() != FarTerrainMode::Off && session.far_terrain_blocked,
                NoEffect,
                SHADER_PACK_BLOCKS_FAR_TERRAIN,
            )],
            SettingId::FullDetailDistance => return self.full_detail_note(session),
            SettingId::Upscaling => {
                let full = self.value(SettingId::RenderResolution)
                    >= i32::from(ui::MAX_RENDER_SCALE_PERCENT);
                let dynamic = on(SettingId::DynamicResolution);
                &[
                    (full && !dynamic, NoEffect, NEEDS_LOWER_RESOLUTION),
                    (
                        full && dynamic && session.shader_pack,
                        NoEffect,
                        SHADER_PACK_STOPS_UPSCALING,
                    ),
                ]
            }
            SettingId::Vrr => &[
                (self.vsync_in_use(session), NoEffect, VSYNC_REPLACES_VRR),
                (
                    VrrPreference::from_value(value) == VrrPreference::On,
                    Info,
                    VRR_CAP,
                ),
            ],
            SettingId::CloudDistance => &[(!on(SettingId::RenderClouds), NoEffect, NEEDS_CLOUDS)],
            SettingId::Vsync => {
                let held = session.vsync.held_at_refresh && !self.vsync_in_use(session);
                &[
                    (
                        held && self.auto_would_leave_vulkan(session.renderer.as_ref()),
                        Info,
                        REFRESH_CAP_ON_VULKAN,
                    ),
                    (held, Info, REFRESH_CAP),
                ]
            }
            SettingId::RecordNetworkSession => &[(
                value != 0 && !session.capture_disabled,
                Info,
                RECORDING_SESSION,
            )],
            _ => &[],
        };
        notes
            .iter()
            .filter(|(applies, ..)| *applies)
            .min_by_key(|(_, kind, _)| *kind)
            .map(|&(_, kind, text)| Note::new(kind, text))
    }

    fn far_terrain_mode(&self) -> FarTerrainMode {
        FarTerrainMode::from_index(self.value(SettingId::FarTerrain))
    }

    /// Why the full-detail radius does nothing while Far Terrain draws nothing beyond it.
    fn full_detail_note(&self, session: &Session) -> Option<Note> {
        let mode = self.far_terrain_mode();
        let tier = self.detected_hardware().tier;
        let distance = u32::try_from(self.value(SettingId::RenderDistance)).unwrap_or_default();
        if mode == FarTerrainMode::Off {
            Some(Note::new(NoteKind::NoEffect, NEEDS_FAR_TERRAIN))
        } else if session.far_terrain_blocked {
            Some(Note::new(NoteKind::NoEffect, FAR_TERRAIN_BLOCKED))
        } else if !mode.enabled(distance, tier) {
            Some(Note::with(
                NoteKind::NoEffect,
                FAR_TERRAIN_NOT_REACHED,
                [tier.auto_full_detail_chunks().to_string()],
            ))
        } else {
            None
        }
    }

    /// Whether VSync paces this session, launch overrides included.
    fn vsync_in_use(&self, session: &Session) -> bool {
        session
            .vsync
            .forced
            .unwrap_or_else(|| self.vsync().enabled())
    }

    /// Whether the player's saved Vulkan replaces another API that Auto would use here.
    fn vulkan_replaces_auto(&self, renderer: Option<&RendererState>) -> bool {
        self.platform() == Platform::Windows
            && self.graphics_api() == Some(Backend::Vulkan)
            && renderer.and_then(|renderer| renderer.preferred) != Some(Backend::Vulkan)
    }

    /// Whether this session runs the player's saved Vulkan, so that choosing Auto would change it.
    fn auto_would_leave_vulkan(&self, renderer: Option<&RendererState>) -> bool {
        renderer.is_some_and(|renderer| {
            renderer.active == Backend::Vulkan && !renderer.environment_locked
        }) && self.vulkan_replaces_auto(renderer)
    }

    fn graphics_api_note(&self, renderer: Option<&RendererState>) -> Option<Note> {
        let platform = self.platform();
        if let Some(renderer) = renderer {
            if renderer.environment_locked {
                let active = renderer.active.label(platform).to_owned();
                return Some(Note::with(
                    NoteKind::Locked,
                    LOCKED_BY_ENVIRONMENT,
                    [active],
                ));
            }
            if let Some(pending) = self
                .pending_restart(renderer)
                .filter(|pending| pending.setting == SettingId::GraphicsApi)
            {
                let labels = [
                    pending.target_label(platform).to_owned(),
                    pending.active_label(platform).to_owned(),
                ];
                return Some(Note::with(NoteKind::Restart, RESTART, labels));
            }
        }
        let choice = self.graphics_api()?;
        if let Some(rule) = renderer.and_then(|renderer| renderer.driver_rule(choice)) {
            return Some(Note::with(
                NoteKind::Caution,
                DRIVER_RULE,
                [rule.to_owned()],
            ));
        }
        let text = match (platform, choice) {
            (Platform::Windows, Backend::Gl) => OPENGL_ON_WINDOWS,
            (Platform::Android, Backend::Gl) => GLES_ON_ANDROID,
            _ if self.vulkan_replaces_auto(renderer) => VULKAN_ON_WINDOWS,
            _ => return None,
        };
        Some(Note::new(NoteKind::Caution, text))
    }

    /// Asks for a restart after a driver change, explains a driver that no launch or this one does
    /// not use, and otherwise warns that Turnip can fail.
    fn vulkan_driver_note(&self, renderer: Option<&RendererState>) -> Option<Note> {
        let platform = self.platform();
        if let Some(pending) = renderer
            .and_then(|renderer| self.pending_restart(renderer))
            .filter(|pending| pending.setting == SettingId::VulkanDriver)
        {
            let labels = [
                pending.target_label(platform).to_owned(),
                pending.active_label(platform).to_owned(),
            ];
            return Some(Note::with(NoteKind::Restart, RESTART, labels));
        }
        let unused = |text, backend: Backend| {
            Some(Note::with(
                NoteKind::NoEffect,
                text,
                [backend.label(platform).to_owned()],
            ))
        };
        if let Some(api) = self.graphics_api().filter(|api| *api != Backend::Vulkan) {
            return unused(DRIVER_NEEDS_VULKAN, api);
        }
        if let Some(renderer) = renderer.filter(|renderer| renderer.active != Backend::Vulkan) {
            return unused(DRIVER_NOT_IN_USE, renderer.active);
        }
        (self.vulkan_driver() == VulkanDriver::Turnip)
            .then(|| Note::new(NoteKind::Caution, TURNIP_ON_ANDROID))
    }

    /// Cautions from 1.5 times the pixels recommended for this device and window, once known.
    fn render_resolution_note(&self) -> Option<Note> {
        let recommended = i32::from(self.render_resolution_default()?);
        let chosen = self.value(SettingId::RenderResolution);
        (2 * chosen * chosen >= 3 * recommended * recommended).then(|| {
            Note::with(
                NoteKind::Caution,
                HIGH_RESOLUTION,
                [recommended.to_string()],
            )
        })
    }
}
