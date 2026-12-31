//! Renderer setup shared by direct and launcher sessions.

use std::num::NonZeroU32;

mod device;
#[cfg(windows)]
mod direct_display;
mod guarded;
mod selection;
#[cfg(any(target_os = "android", all(test, target_os = "linux")))]
mod turnip;
#[cfg(windows)]
mod windows_output;
pub(crate) use guarded::RendererSelection;

use bevy::{
    render::settings::WgpuSettings,
    window::{PresentMode, Window, WindowResizeConstraints},
};

/// The primary window; `frame_latency` must suit the session's VSync choice from the start.
/// Platforms that only show the app full screen get a full-screen window from the start.
pub(super) fn primary_window(
    title: String,
    present_mode: PresentMode,
    frame_latency: NonZeroU32,
) -> Window {
    #[cfg(windows)]
    windows_output::configure();
    Window {
        title,
        // Crostini needs a Wayland app ID to grant pointer lock. Leave X11's WM_CLASS alone.
        #[cfg(target_os = "linux")]
        name: ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"]
            .into_iter()
            .any(|key| std::env::var(key).is_ok_and(|value| !value.is_empty()))
            .then(|| env!("CARGO_PKG_NAME").to_owned()),
        present_mode,
        mode: client_shell::fullscreen::window_mode(false),
        desired_maximum_frame_latency: Some(frame_latency),
        resize_constraints: WindowResizeConstraints {
            min_width: ui::MIN_WINDOW_LOGICAL_SIZE[0],
            min_height: ui::MIN_WINDOW_LOGICAL_SIZE[1],
            ..Default::default()
        },
        ..Default::default()
    }
}

/// Initializes the renderer after winit has supplied the real display connection.
pub(super) struct RendererSetup {
    pub data_root: std::path::PathBuf,
    pub pipeline_cache_dir: std::path::PathBuf,
    pub graphics_api_revision: u64,
    pub video_override: Option<launcher::graphics_backend::Backend>,
    /// The Vulkan driver the player saved.
    pub vulkan_driver: launcher::menu::settings_options::vulkan_driver::VulkanDriver,
}

impl bevy::prelude::Plugin for RendererSetup {
    /// Keeps GL on the same display as Bevy's windows and installs first-frame recovery.
    fn build(&self, app: &mut bevy::prelude::App) {
        let mut settings = WgpuSettings::default();
        render::device_settings::configure(&mut settings);
        let result = guarded::render_plugin(
            app,
            &self.data_root,
            self.video_override,
            self.vulkan_driver,
            self.graphics_api_revision,
            settings,
        );
        install_result(app, result);
        app.add_plugins(render::PipelineCompilationPlugin {
            cache_dir: self.pipeline_cache_dir.clone(),
        });
    }
}

/// Carries a plugin-build failure back to the fallible application entry point.
#[derive(bevy::prelude::Resource)]
struct StartupFailure(anyhow::Error);

/// Installs a successful renderer or retains its error without unwinding plugin setup.
fn install_result(
    app: &mut bevy::prelude::App,
    result: anyhow::Result<bevy::render::RenderPlugin>,
) {
    match result {
        Ok(renderer) => {
            app.add_plugins(renderer);
            render::install_error_policy(app);
        }
        Err(error) => {
            app.insert_resource(StartupFailure(error));
            // Later default plugins still register shader assets before the caller returns.
            app.add_plugins(bevy::render::RenderPlugin {
                render_creation: WgpuSettings {
                    backends: None,
                    ..Default::default()
                }
                .into(),
                ..Default::default()
            });
        }
    }
}

/// Returns renderer failures before application systems can require GPU resources.
pub(super) fn finish(app: &mut bevy::prelude::App) -> anyhow::Result<()> {
    match app.world_mut().remove_resource::<StartupFailure>() {
        Some(failure) => Err(failure.0.context("Renderer startup failed")),
        None => Ok(()),
    }
}

/// Preserves graphics recovery when a non-renderer prerequisite fails before the event loop.
pub(super) fn finish_prerequisite<T>(
    app: &mut bevy::prelude::App,
    result: anyhow::Result<T>,
) -> anyhow::Result<T> {
    if result.is_err() {
        guarded::cancel_startup(app);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn wayland_window_identifies_itself_for_pointer_lock() {
        const CHILD: &str = "CINNABAR_TEST_WINDOW_ID";
        if let Ok(expected) = std::env::var(CHILD) {
            let title = "Custom title";
            let window = primary_window(
                title.into(),
                PresentMode::Fifo,
                render::frame_latency_for_vsync(true),
            );
            let app_id = (expected == "wayland").then_some(env!("CARGO_PKG_NAME"));
            assert_eq!(window.name.as_deref(), app_id);
            assert_eq!(window.title, title);
            return;
        }
        // Isolate the display variables from other tests in this process.
        for (display, socket, backend) in [
            ("wayland-0", "", "wayland"),
            ("", "3", "wayland"),
            ("", "", "x11"),
        ] {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .arg("wayland_window_identifies_itself_for_pointer_lock")
                .env(CHILD, backend)
                .env("DISPLAY", ":0")
                .env("WAYLAND_DISPLAY", display)
                .env("WAYLAND_SOCKET", socket)
                .status()
                .unwrap();
            assert!(status.success(), "{backend}");
        }
    }

    #[test]
    fn no_candidate_returns_a_startup_error_without_panicking() {
        let mut app = bevy::prelude::App::new();
        app.add_plugins((
            bevy::prelude::MinimalPlugins,
            bevy::asset::AssetPlugin::default(),
        ));
        install_result(&mut app, Err(anyhow::anyhow!("GPU lacks VERTEX_STORAGE")));
        let error = finish(&mut app).unwrap_err();
        assert!(format!("{error:#}").contains("GPU lacks VERTEX_STORAGE"));
    }

    #[cfg(target_arch = "wasm32")]
    #[test]
    fn browser_requests_portable_webgpu_device_settings() {
        let mut settings = WgpuSettings::default();
        render::device_settings::configure(&mut settings);
        assert!(matches!(
            settings.priority,
            bevy::render::settings::WgpuSettingsPriority::WebGPU
        ));
        assert_eq!(settings.backends, Some(wgpu::Backends::BROWSER_WEBGPU));
    }

    #[test]
    fn primary_window_requests_the_vsync_frame_latency() {
        for vsync in [true, false] {
            let latency = render::frame_latency_for_vsync(vsync);
            let window = primary_window(String::new(), PresentMode::Fifo, latency);
            assert_eq!(window.desired_maximum_frame_latency, Some(latency));
            assert_eq!(window.present_mode, PresentMode::Fifo);
            assert_eq!(
                window.resize_constraints.min_width,
                ui::MIN_WINDOW_LOGICAL_SIZE[0]
            );
            assert_eq!(
                window.resize_constraints.min_height,
                ui::MIN_WINDOW_LOGICAL_SIZE[1]
            );
        }
    }
}
