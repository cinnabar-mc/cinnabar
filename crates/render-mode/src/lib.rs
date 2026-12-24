//! Render-mode setting: saved choice, session overrides, and the per-camera
//! Enhanced and shader-pack opt-ins. Vanilla stays the default and the evidence-run mode.

use std::{ffi::OsStr, path::PathBuf};

use bevy::prelude::*;
use client_shell::menu::MenuRuntime;
use client_state::RuntimeSettings;
use render::{EnhancedRenderPlugin, ShaderPackRenderPlugin};
use render_model::enhanced_rendering_enabled;
use render_scene::shaderpack::ShaderPackRequest;
use ui::RenderMode;

pub mod authored_textures;
mod cameras;
mod graphics_file;
mod shader_options;
mod shader_pack;
#[cfg(test)]
mod tests;

use cameras::{apply_render_mode_to_cameras, sync_enhanced_bloom};
use graphics_file::{GraphicsSettings, load_graphics_settings, save_graphics_settings};

#[cfg(test)]
#[global_allocator]
static ALLOCATOR: test_alloc::CountingAllocator = test_alloc::CountingAllocator;

const RENDER_MODE_ENV: &str = "CINNABAR_RENDER_MODE";

/// The mode itself when this build compiles it, else Vanilla.
fn compiled_render_mode(mode: RenderMode) -> RenderMode {
    match mode {
        RenderMode::Enhanced if enhanced_rendering_enabled() => mode,
        RenderMode::ShaderPack => mode,
        _ => RenderMode::Vanilla,
    }
}

/// CLI beats environment beats the saved file. Attributable evidence runs
/// ignore the environment and saved file so captures stay vanilla. A mode this
/// build does not compile resolves to Vanilla.
fn startup_render_mode(
    cli: Option<RenderMode>,
    env: Option<&OsStr>,
    saved: Option<RenderMode>,
    attributable: bool,
) -> RenderMode {
    let requested = if cli.is_some() {
        cli
    } else if attributable {
        None
    } else {
        env.and_then(OsStr::to_str)
            .and_then(RenderMode::parse)
            .or(saved)
    };
    compiled_render_mode(requested.unwrap_or_default())
}

/// Applies the saved, launch or menu-picked render mode and hosts shader packs and authored maps.
pub struct RenderModePlugin {
    cli: Option<RenderMode>,
    attributable: bool,
    shader_pack: Option<PathBuf>,
}

impl RenderModePlugin {
    /// Configure session overrides and deterministic evidence runs.
    pub const fn new(cli: Option<RenderMode>, attributable: bool) -> Self {
        Self {
            cli,
            attributable,
            shader_pack: None,
        }
    }

    /// Draws this `--shader-pack` path instead of the saved selection while the session's
    /// mode is Shader pack; it is never saved.
    #[must_use]
    pub fn with_shader_pack(mut self, shader_pack: Option<PathBuf>) -> Self {
        self.shader_pack = shader_pack;
        self
    }
}

#[derive(Resource)]
struct RenderModeConfig {
    cli: Option<RenderMode>,
    attributable: bool,
    path: Option<PathBuf>,
    /// The launch `--shader-pack`, until the player picks a renderer in the menu.
    cli_shader_pack: Option<PathBuf>,
    /// Shader-pack folders, known once the menu supplies the install layout.
    shader_packs: Option<shader_pack::ShaderPackDirs>,
    /// Bumped by each shader-pack reload; see [`ShaderPackRequest::revision`].
    shader_pack_revision: u64,
}

impl Plugin for RenderModePlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins((EnhancedRenderPlugin, ShaderPackRenderPlugin))
            .insert_resource(RenderModeConfig {
                cli: self.cli,
                attributable: self.attributable,
                path: None,
                cli_shader_pack: self.shader_pack.clone(),
                shader_packs: None,
                shader_pack_revision: 0,
            })
            .init_resource::<ShaderPackRequest>()
            .add_systems(Startup, seed_render_mode)
            .add_systems(
                Update,
                (
                    apply_menu_render_mode,
                    authored_textures::update_authored_textures,
                    apply_render_mode_to_cameras,
                    sync_enhanced_bloom,
                )
                    .chain(),
            );
        shader_pack::configure(app);
    }
}

/// Resolve the saved choice and session overrides at startup, and list the shader packs.
fn seed_render_mode(
    mut config: ResMut<RenderModeConfig>,
    mut menu: Option<ResMut<MenuRuntime>>,
    mut settings: ResMut<RuntimeSettings>,
) {
    config.path = menu.as_deref().map(MenuRuntime::graphics_file);
    config.shader_packs = menu
        .as_deref()
        .map(|menu| shader_pack::ShaderPackDirs::new(menu.layout()));
    let saved = config.path.as_deref().and_then(load_graphics_settings);
    let mode = startup_render_mode(
        config.cli,
        std::env::var_os(RENDER_MODE_ENV).as_deref(),
        saved.as_ref().map(|saved| saved.mode),
        config.attributable,
    );
    set_graphics_settings(
        &mut settings,
        &GraphicsSettings {
            mode,
            shader_pack: saved.and_then(|saved| saved.shader_pack),
        },
    );
    if mode == RenderMode::ShaderPack
        && let Some(menu) = menu.as_deref_mut()
    {
        shader_pack::refresh(&mut config, menu);
    }
}

/// Update the shared settings authority only when a choice changes; modes this build does
/// not compile fall back to Vanilla.
fn set_graphics_settings(settings: &mut RuntimeSettings, graphics: &GraphicsSettings) {
    let mode = compiled_render_mode(graphics.mode);
    let (_, current) = settings.user_settings_update();
    if current.video.render_mode != mode || current.video.shader_pack != graphics.shader_pack {
        let mut next = current.clone();
        next.video.render_mode = mode;
        next.video.shader_pack.clone_from(&graphics.shader_pack);
        settings.replace_user_settings(next);
    }
}

/// Changes render mode while retaining the selected pack.
#[cfg(test)]
fn set_render_mode(settings: &mut RuntimeSettings, mode: RenderMode) {
    let graphics = GraphicsSettings {
        mode,
        ..GraphicsSettings::of(&settings.user_settings_update().1.video)
    };
    set_graphics_settings(settings, &graphics);
}

/// Persist menu changes and keep the displayed choices synchronized. A renderer pick ends
/// the `--shader-pack` session override.
fn apply_menu_render_mode(
    mut config: ResMut<RenderModeConfig>,
    menu: Option<ResMut<MenuRuntime>>,
    mut settings: ResMut<RuntimeSettings>,
) {
    let Some(mut menu) = menu else {
        return;
    };
    let mode_request = menu.take_render_mode_request();
    let pack_request = menu.take_shader_pack_request();
    if pack_request.is_some() {
        config.shader_pack_revision = config.shader_pack_revision.wrapping_add(1);
    }
    if mode_request.is_some() || pack_request.is_some() {
        if config.cli_shader_pack.is_some() {
            config.cli_shader_pack = None;
        }
        let current = GraphicsSettings::of(&settings.user_settings_update().1.video);
        let next = GraphicsSettings {
            mode: mode_request.unwrap_or(current.mode),
            shader_pack: pack_request.or(current.shader_pack),
        };
        set_graphics_settings(&mut settings, &next);
        let applied = GraphicsSettings::of(&settings.user_settings_update().1.video);
        if let Some(path) = &config.path
            && let Err(error) = save_graphics_settings(path, &applied)
        {
            warn!(?error, "graphics settings could not be saved");
        }
    }
    let video = &settings.user_settings_update().1.video;
    menu.sync_render_mode(video.render_mode);
    let requested = shader_pack::selected_pack(&config, video);
    menu.sync_shader_pack(
        requested
            .as_ref()
            .map(|pack| pack.name.as_str())
            .or(video.shader_pack.as_deref()),
    );
}
