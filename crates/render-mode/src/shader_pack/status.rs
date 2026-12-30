//! Hands the render host's shader-pack load state to the menu, which raises its toasts and
//! explains a failure in the Shaders tab.

use std::path::Path;

use bevy::prelude::*;
use client_shell::ui_resources::UiRuntimeResource;
use launcher::menu::shader_pack_status::PackLoad;
use render_scene::shaderpack::{
    ShaderPackFarTerrain, ShaderPackLoadProgress, ShaderPackRequest, ShaderPackStatus,
};

use super::super::{MenuRuntime, RenderModeConfig};

/// The picker's name for the pack at `path`: its listed name, else its file or folder name
/// (a launch `--shader-pack` outside the folder).
fn pack_name<'a>(config: &'a RenderModeConfig, path: &'a Path) -> &'a str {
    config
        .shader_packs
        .as_ref()
        .and_then(|dirs| dirs.discovered.iter().find(|(_, listed)| listed == path))
        .map(|(name, _)| name.as_str())
        .or_else(|| path.file_name()?.to_str())
        .unwrap_or_default()
}

/// The menu's view of `status`, with the running load's progress.
fn pack_load<'a>(
    config: &'a RenderModeConfig,
    status: &'a ShaderPackStatus,
    progress: Option<&ShaderPackLoadProgress>,
    warnings: Option<&'a render_scene::shaderpack::ShaderPackWarnings>,
) -> PackLoad<'a> {
    match status {
        ShaderPackStatus::Idle => PackLoad::Idle,
        ShaderPackStatus::Loading(path) | ShaderPackStatus::Ready(path) => {
            let pack = pack_name(config, path);
            if matches!(status, ShaderPackStatus::Loading(_))
                || progress.is_some_and(ShaderPackLoadProgress::is_loading)
            {
                PackLoad::Loading {
                    pack,
                    programs: progress.and_then(ShaderPackLoadProgress::programs),
                    pipelines: progress.and_then(ShaderPackLoadProgress::pipelines),
                }
            } else {
                PackLoad::Ready {
                    pack,
                    warnings: warnings.map(|w| w.0.as_str()).filter(|s| !s.is_empty()),
                }
            }
        }
        ShaderPackStatus::Failed { pack, reason } => PackLoad::Failed {
            pack: pack_name(config, pack),
            reason,
        },
    }
}

/// Whether `status` answers `request`, not the one the host has yet to leave.
fn answers(status: &ShaderPackStatus, request: &ShaderPackRequest) -> bool {
    match status {
        ShaderPackStatus::Idle => request.pack.is_none(),
        ShaderPackStatus::Loading(pack)
        | ShaderPackStatus::Ready(pack)
        | ShaderPackStatus::Failed { pack, .. } => request.pack.as_ref() == Some(pack),
    }
}

/// Mirrors the load state into the menu each frame; a missing host status stays on Vanilla.
/// The comparison panel shows its own loads, so only their failures, which carry a reason, are
/// mirrored.
#[expect(
    clippy::too_many_arguments,
    reason = "Bevy supplies the pack state, load feedback and menu resources"
)]
pub(in super::super) fn sync_shader_pack_status(
    config: Res<RenderModeConfig>,
    request: Res<ShaderPackRequest>,
    status: Option<Res<ShaderPackStatus>>,
    progress: Option<Res<ShaderPackLoadProgress>>,
    warnings: Option<Res<render_scene::shaderpack::ShaderPackWarnings>>,
    far_terrain: Option<Res<ShaderPackFarTerrain>>,
    menu: Option<ResMut<MenuRuntime>>,
    runtime: Option<ResMut<UiRuntimeResource>>,
    time: Res<Time<Real>>,
    mut seen: Local<Option<u64>>,
) {
    let (Some(status), Some(mut menu), Some(mut runtime)) = (status, menu, runtime) else {
        return;
    };
    let revision = progress
        .as_deref()
        .map_or(0, ShaderPackLoadProgress::revision);
    let shown_by_panel = request.preview && !matches!(*status, ShaderPackStatus::Failed { .. });
    if shown_by_panel || !answers(&status, &request) {
        *seen = Some(revision);
        return;
    }
    menu.sync_pack_far_terrain(far_terrain.is_some_and(|drawn| drawn.0));
    let load = pack_load(&config, &status, progress.as_deref(), warnings.as_deref());
    if seen
        .replace(revision)
        .is_some_and(|previous| previous != revision)
        && let PackLoad::Ready { pack, .. } | PackLoad::Failed { pack, .. } = load
    {
        menu.sync_shader_pack_status(
            PackLoad::Loading {
                pack,
                programs: None,
                pipelines: None,
            },
            &mut runtime,
            time.elapsed(),
        );
    }
    menu.sync_shader_pack_status(load, &mut runtime, time.elapsed());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A renderer configuration without install paths or launch overrides.
    fn config() -> RenderModeConfig {
        RenderModeConfig {
            cli: None,
            attributable: false,
            path: None,
            cli_shader_pack: None,
            shader_packs: None,
            shader_pack_revision: 0,
        }
    }

    #[test]
    fn a_ready_pack_keeps_program_diagnostics_visible() {
        let config = config();
        let status = ShaderPackStatus::Ready("Dusk.zip".into());
        let warnings = render_scene::shaderpack::ShaderPackWarnings(
            "shadow: geometry output unsupported".into(),
        );
        assert_eq!(
            pack_load(&config, &status, None, Some(&warnings)),
            PackLoad::Ready {
                pack: "Dusk.zip",
                warnings: Some(warnings.0.as_str())
            }
        );
    }

    #[test]
    fn ready_pack_reload_reports_loading_until_the_worker_finishes() {
        let config = config();
        let status = ShaderPackStatus::Ready("Dusk.zip".into());
        let mut progress = ShaderPackLoadProgress::default();
        assert_eq!(
            pack_load(&config, &status, Some(&progress), None),
            PackLoad::Ready {
                pack: "Dusk.zip",
                warnings: None
            }
        );
        let worker = progress.start();
        worker.record(3, 7);
        assert_eq!(
            pack_load(&config, &status, Some(&progress), None),
            PackLoad::Loading {
                pack: "Dusk.zip",
                programs: Some((3, 7)),
                pipelines: None,
            }
        );
        worker.record_built(2, 5);
        assert_eq!(
            pack_load(&config, &status, Some(&progress), None),
            PackLoad::Loading {
                pack: "Dusk.zip",
                programs: Some((3, 7)),
                pipelines: Some((2, 5)),
            }
        );
        progress.finish();
        assert_eq!(
            pack_load(&config, &status, Some(&progress), None),
            PackLoad::Ready {
                pack: "Dusk.zip",
                warnings: None
            }
        );
    }
    #[test]
    fn completed_reload_reports_its_outcome_without_a_loading_frame() {
        let mut app = App::new();
        app.insert_resource(config())
            .insert_resource(ShaderPackStatus::Ready("Dusk.zip".into()))
            .insert_resource(ShaderPackRequest {
                pack: Some("Dusk.zip".into()),
                ..default()
            })
            .init_resource::<ShaderPackLoadProgress>()
            .insert_resource(MenuRuntime::new(true, 2, "Test".into()))
            .insert_resource(UiRuntimeResource(client_ui::ui_runtime::UiRuntime::new(1)))
            .init_resource::<Time<Real>>()
            .add_systems(Update, sync_shader_pack_status);
        app.update();
        let before = app
            .world()
            .resource::<UiRuntimeResource>()
            .hud()
            .toasts()
            .len();
        {
            let mut progress = app.world_mut().resource_mut::<ShaderPackLoadProgress>();
            progress.start();
            progress.finish();
        }
        app.update();
        assert_eq!(
            app.world()
                .resource::<UiRuntimeResource>()
                .hud()
                .toasts()
                .len(),
            before + 1
        );
        app.update();
        assert_eq!(
            app.world()
                .resource::<UiRuntimeResource>()
                .hud()
                .toasts()
                .len(),
            before + 1
        );
    }

    #[test]
    fn a_comparison_toasts_only_its_failures() {
        let mut app = App::new();
        app.insert_resource(config())
            .init_resource::<ShaderPackLoadProgress>()
            .insert_resource(MenuRuntime::new(true, 2, "Test".into()))
            .insert_resource(UiRuntimeResource(client_ui::ui_runtime::UiRuntime::new(1)))
            .init_resource::<Time<Real>>()
            .add_systems(Update, sync_shader_pack_status);
        let ready = |pack: &str| ShaderPackStatus::Ready(pack.into());
        let loading = |pack: &str| ShaderPackStatus::Loading(pack.into());
        let mut toasts = |pack: Option<&str>, preview: bool, status: ShaderPackStatus| {
            let starts = matches!(status, ShaderPackStatus::Loading(_));
            app.insert_resource(ShaderPackRequest {
                pack: pack.map(Into::into),
                preview,
                ..default()
            })
            .insert_resource(status);
            app.update();
            if starts {
                let mut progress = app.world_mut().resource_mut::<ShaderPackLoadProgress>();
                progress.start();
                progress.finish();
            }
            let runtime = app.world().resource::<UiRuntimeResource>();
            runtime.hud().toasts().len()
        };
        let before = toasts(Some("Dusk.zip"), false, ready("Dusk.zip"));
        for (pack, preview, status) in [
            (None, true, ready("Dusk.zip")),
            (None, true, ShaderPackStatus::Idle),
            (Some("Lumen"), true, loading("Lumen")),
            (Some("Lumen"), true, ready("Lumen")),
            (Some("Dusk.zip"), false, ready("Lumen")),
            (Some("Dusk.zip"), false, ready("Dusk.zip")),
        ] {
            assert_eq!(toasts(pack, preview, status), before);
        }
        let failed = ShaderPackStatus::Failed {
            pack: "Lumen".into(),
            reason: "no shaders folder".into(),
        };
        assert_eq!(toasts(Some("Lumen"), true, failed), before + 1);
    }
}
