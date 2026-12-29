use super::{args::ClientArgs, logging, render_setup};
use crate::{
    present_mode::{startup_preference, unprobed_present_mode},
    runtime::shutdown::{TerminalCause, exit_on_gpu_failure},
};
use anyhow::{Context, Result, bail};
use assets::carriers::startup::{
    load_menu_assets, load_world_assets_observed, require_hud_assets,
    select_asset_path_from_environment,
};
use bevy::{
    prelude::{App, DefaultPlugins, First, PluginGroup, Update, default},
    window::{PresentMode, WindowPlugin},
};
use client_ui::ui_runtime::presentation::standalone::StandalonePainter;
use launcher::install_layout::InstallLayout;
use render_api::VsyncMode;
use render_model::PresentationIntent;
use render_scene::{
    AtmosphereTextureAssets, ChunkTextureAssets,
    shaderpack::{ShaderPackCompilerExecutable, ShaderPackRequest},
};
use std::{num::NonZeroU32, path::Path, sync::Arc};

pub(super) fn run(args: &ClientArgs, path: &Path) -> Result<()> {
    #[cfg(feature = "developer-control")]
    crate::developer_control::prepare_native_application(false)?;
    let layout = InstallLayout::discover().context("resolve replay assets and user data")?;
    let selection =
        select_asset_path_from_environment(args.assets.as_deref(), &layout.world_assets());
    let carriers = load_menu_assets(&selection.path, &())
        .context("load replay carriers; run `make assets` to rebuild")?;
    require_hud_assets(&selection.path)
        .context("load the HUD carrier; run `make assets` to rebuild")?;
    client_ui::ui_runtime::json_ui_assets::require_ui_assets(&selection.path)
        .context("load the JSON-UI carrier; run `make assets` to rebuild")?;
    let world_assets = selection.path.clone();
    let assets = load_world_assets_observed(selection, carriers, &())
        .context("load replay terrain carrier; run `make assets` to rebuild")?;
    let (atmosphere, identity) = assets.atmosphere.into_parts();
    let settings = launcher::menu::settings_options::SettingsOptions::load(
        &layout
            .server_file()
            .with_file_name(launcher::menu::settings_options::SETTINGS_FILE),
    );
    let (mode, latency) = presentation(args, settings.user_settings().video.vsync);
    let window =
        render_setup::primary_window(format!("{} Replay", launcher::PRODUCT_NAME), mode, latency);
    #[cfg(feature = "developer-control")]
    let window = crate::developer_control::primary_window(window);
    let renderer = render_setup::RendererSetup {
        data_root: layout.user_data_root.clone(),
        pipeline_cache_dir: layout.pipeline_cache_dir(),
        graphics_api_revision: settings.graphics_api_revision(),
        video_override: settings.graphics_api(),
    };
    let compiled = world_assets.parent().unwrap_or(Path::new("."));
    let painter = StandalonePainter::new(
        oreui::fonts::install(assets.fonts.into_runtime(), compiled),
        oreui::images::load_optional_oreui_images(compiled),
        args.gui_scale,
        launcher_host::video_settings::load(&layout.user_config_root)
            .unwrap_or_default()
            .gui_scale,
    )
    .context("prepare the replay interface")?;
    let mut app = App::new();
    crate::thread_budget::ThreadBudget::configure_global_rayon();
    crate::replay::viewer::install(
        &mut app,
        path,
        Arc::clone(&assets.runtime),
        layout.user_data_root.join(crate::replay::DIRECTORY),
        args.replay_export,
        Arc::new(settings),
        painter,
    )?;
    logging::add_default_plugins(
        &mut app,
        DefaultPlugins
            .set(WindowPlugin {
                primary_window: Some(window),
                ..default()
            })
            .set(crate::thread_budget::ThreadBudget::task_pool_plugin())
            .add_before::<bevy::render::RenderPlugin>(renderer)
            .disable::<bevy::render::RenderPlugin>(),
    );
    render_setup::finish(&mut app)?;
    app.add_plugins((
        render::ChunkRenderPlugin::default(),
        render::AtmospherePlugin,
        render::startup_presentation::StartupPresentationPlugin,
        render::UiRenderPlugin,
    ))
    .insert_resource(crate::runtime::world::startup_biome_tints(&assets.runtime))
    .insert_resource(ChunkTextureAssets::new(assets.runtime))
    .insert_resource(AtmosphereTextureAssets::new(atmosphere, identity))
    // Replays load the whole world first, so renderer recovery waits only for its pipelines.
    .insert_resource(super::startup::world::WorldReady)
    .add_systems(First, crate::lifecycle::acknowledge_startup)
    .add_systems(Update, exit_on_gpu_failure);
    crate::replay::viewer::prepare_export_rendering(&mut app);
    if let Some(pack) = &args.shader_pack {
        app.add_plugins(render::ShaderPackRenderPlugin)
            .insert_resource(ShaderPackCompilerExecutable(
                layout.shaderpack_worker.clone(),
            ))
            .insert_resource(ShaderPackRequest {
                pack: Some(pack.clone()),
                cache_dir: Some(layout.shader_pack_cache_dir()),
                options: shaderpack::option_file(pack),
                ..default()
            });
    }
    #[cfg(feature = "developer-control")]
    crate::hud_tools::configure_replay_capture(&mut app);
    let cause = TerminalCause::install(&mut app);
    if app.run().is_error() {
        bail!("{}", cause.exit_message());
    }
    Ok(())
}

/// The replay window's present mode and queue depth for the launch flags and saved VSync choice.
fn presentation(args: &ClientArgs, saved: VsyncMode) -> (PresentMode, NonZeroU32) {
    let intent = startup_preference(args.force_vsync, args.no_vsync, saved).intent();
    (
        unprobed_present_mode(intent),
        render::frame_latency_for_vsync(intent == PresentationIntent::Synchronized),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use VsyncMode::{Off, OffNoTearing, On};

    /// The no-tearing choice must not collapse into Off, which tears.
    #[test]
    fn replays_follow_the_saved_vsync_choice_unless_a_launch_flag_overrides_it() {
        for (saved, force_vsync, no_vsync, mode, vsync) in [
            (On, false, false, PresentMode::Fifo, true),
            (Off, false, false, PresentMode::AutoNoVsync, false),
            (OffNoTearing, false, false, PresentMode::Mailbox, false),
            (Off, true, false, PresentMode::Fifo, true),
            (OffNoTearing, true, false, PresentMode::Fifo, true),
            (On, false, true, PresentMode::AutoNoVsync, false),
            (OffNoTearing, false, true, PresentMode::AutoNoVsync, false),
            (On, true, true, PresentMode::AutoNoVsync, false),
        ] {
            let args = ClientArgs {
                force_vsync,
                no_vsync,
                ..ClientArgs::default()
            };
            assert_eq!(
                presentation(&args, saved),
                (mode, render::frame_latency_for_vsync(vsync)),
                "{saved:?} --vsync={force_vsync} --no-vsync={no_vsync}"
            );
        }
    }
}
