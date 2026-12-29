//! Menu input, launcher services, desktop settings and Discord presence.
#[cfg(not(target_arch = "wasm32"))]
pub mod discord_presence;
#[cfg(not(target_arch = "wasm32"))]
pub mod fullscreen;
pub mod input_activity;
#[cfg(target_os = "ios")]
mod ios_scene;
#[cfg(not(target_arch = "wasm32"))]
pub mod local_worlds;
#[cfg(not(target_arch = "wasm32"))]
pub mod menu;
#[cfg(not(target_arch = "wasm32"))]
mod mobile_input;
pub mod physical_input;
#[cfg(not(target_arch = "wasm32"))]
pub mod platform_text;
pub mod player_skin;
#[cfg(not(target_arch = "wasm32"))]
mod plugin;
#[cfg(not(target_arch = "wasm32"))]
pub mod presence_target;
#[cfg(not(target_arch = "wasm32"))]
pub mod screen_policy;
#[cfg(not(target_arch = "wasm32"))]
pub mod settings_runtime;
#[cfg(not(target_arch = "wasm32"))]
pub mod touch_travel;
pub mod ui_resources;
#[cfg(not(target_arch = "wasm32"))]
pub use plugin::ClientShellPlugin;

/// Background transitions for hosts that check live sessions on return.
/// Even phases are active, odd phases are backgrounded. A round trip can span zero frames.
#[inline]
pub fn scene_phase() -> Option<u64> {
    #[cfg(target_os = "ios")]
    {
        Some(ios_scene::scene_phase())
    }
    #[cfg(not(target_os = "ios"))]
    {
        None
    }
}
