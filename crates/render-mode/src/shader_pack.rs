//! The Shader pack renderer's inputs: the packs listed in the Shaders tab and the
//! [`ShaderPackRequest`] the render host loads from.

use std::path::{Component, Path, PathBuf};

use bevy::prelude::*;
use launcher::{install_layout::InstallLayout, menu::shader_catalog::PackId};
use render_scene::shaderpack::ShaderPackRequest;
use ui::RenderMode;

use super::{MenuRuntime, RenderModeConfig, RuntimeSettings};

pub(super) mod import;
pub(super) mod reload;
pub(super) mod removal;
pub(super) mod status;
#[cfg(test)]
mod tests;

/// Shader settings and requests share one scheduling condition.
#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct ShaderPackUiSystems;

/// Installs shader settings work separately from the always-available renderer controls.
pub(super) fn configure(app: &mut App) {
    app.add_message::<bevy::window::WindowFocused>()
        .init_resource::<reload::ShaderPackReloadReport>()
        .init_resource::<super::shader_options::ShaderOptionsHost>()
        .configure_sets(Update, ShaderPackUiSystems.run_if(work_pending))
        .add_systems(
            Update,
            (
                (
                    refresh_shader_packs,
                    reload::reload_on_key,
                    reload::apply_reload,
                )
                    .chain()
                    .before(super::apply_menu_render_mode),
                (
                    sync_shader_pack_request,
                    sync_catalog,
                    status::sync_shader_pack_status,
                    reload::report_reload,
                )
                    .chain()
                    .after(super::apply_menu_render_mode)
                    .before(super::cameras::apply_render_mode_to_cameras),
                super::shader_options::drive_shader_options.after(super::apply_menu_render_mode),
            )
                .in_set(ShaderPackUiSystems),
        );
    import::configure(app);
    removal::configure(app);
}

/// Reads existing selection and worker state, retaining one screen-close frame for discovery.
/// The local value only lets discovery observe closing; it never owns load or worker state.
pub(super) fn work_pending(world: &World, mut screen_was_open: Local<bool>) -> bool {
    let screen_open = world
        .get_resource::<MenuRuntime>()
        .is_some_and(MenuRuntime::takes_shader_pack_drops);
    let closing = *screen_was_open && !screen_open;
    *screen_was_open = screen_open;
    closing
        || world
            .get_resource::<MenuRuntime>()
            .is_some_and(MenuRuntime::has_shader_pack_work)
        || world
            .get_resource::<ShaderPackRequest>()
            .is_some_and(|request| request.pack.is_some() || request.preview)
        || world
            .get_resource::<RuntimeSettings>()
            .is_some_and(|settings| {
                settings.user_settings_update().1.video.render_mode == RenderMode::ShaderPack
            })
        || world
            .get_resource::<Messages<bevy::window::FileDragAndDrop>>()
            .is_some_and(|drops| !drops.is_empty())
        || import::work_pending(world)
        || removal::work_pending(world)
        || reload::work_pending(world)
        || super::shader_options::work_pending(world)
}

/// The install's shader-pack folders and the packs last listed from them.
pub(super) struct ShaderPackDirs {
    /// Player-supplied packs.
    packs: PathBuf,
    /// Private translation cache.
    cache: PathBuf,
    /// `(name, path to open)` of each discovered pack, in picker order.
    discovered: Vec<(String, PathBuf)>,
    /// Listed on the frame, so a worker still has to find the catalog releases among them.
    releases_unread: bool,
}

impl ShaderPackDirs {
    /// The layout's shader-pack folders, before anything is listed.
    pub(super) fn new(layout: &InstallLayout) -> Self {
        Self {
            packs: layout.shader_packs_dir(),
            cache: layout.shader_pack_cache_dir(),
            discovered: Vec::new(),
            releases_unread: false,
        }
    }

    /// Replaces the listed packs, telling the menu when they changed.
    fn list(&mut self, discovered: Vec<(String, PathBuf)>, menu: &mut MenuRuntime) {
        if self.discovered != discovered {
            menu.sync_shader_packs(discovered.iter().map(|(name, _)| name.clone()).collect());
            self.discovered = discovered;
        }
    }

    /// Where the pack saved as `name` opens from: its discovered path (which may be a nested
    /// folder), else `name` inside the pack folder. Names that are not one plain path
    /// component, such as `..` from a hand-edited file, resolve to nothing.
    fn pack_path(&self, name: &str) -> Option<PathBuf> {
        if let Some((_, path)) = self.discovered.iter().find(|(listed, _)| listed == name) {
            return Some(path.clone());
        }
        let mut components = Path::new(name).components();
        matches!(
            (components.next(), components.next()),
            (Some(Component::Normal(_)), None)
        )
        .then(|| self.packs.join(name))
    }
}

/// `(name, path to open)` of each shader pack in `dir`.
fn discover(dir: &Path) -> Vec<(String, PathBuf)> {
    shaderpack::discover_packs(dir)
        .into_iter()
        .map(|pack| (pack.name, pack.path))
        .collect()
}

/// The pack folder as a worker found it.
struct Listing {
    /// `(name, path to open)` of each pack, in picker order.
    packs: Vec<(String, PathBuf)>,
    /// The listed name of each catalog release found intact.
    releases: Vec<(PackId, String)>,
}

impl Listing {
    /// Lists `dir` and checks which packs are catalog releases. Blocking file work: run it off
    /// the frame.
    fn read(dir: &Path) -> Self {
        let packs = discover(dir);
        let releases = packs
            .iter()
            .filter_map(|(name, path)| {
                let release = launcher_host::shader_catalog::installed_release(path)?;
                Some((release, name.clone()))
            })
            .collect();
        Self { packs, releases }
    }

    /// Publishes the packs and releases to the menu.
    fn publish(self, dirs: &mut ShaderPackDirs, menu: &mut MenuRuntime) {
        dirs.list(self.packs, menu);
        menu.sync_shader_releases(&self.releases);
    }
}

/// Where Iris saves the options of the pack at `entry` (its zip or folder in the pack folder).
fn option_file(entry: &Path) -> Option<PathBuf> {
    shaderpack::option_file(entry)
}

/// The pack the settings select, by the name the player sees.
pub(super) struct SelectedPack {
    pub(super) name: String,
    /// What the render host opens.
    pub(super) path: PathBuf,
    /// The pack's Iris option file.
    pub(super) options: Option<PathBuf>,
}

/// The launch `--shader-pack`, else the selected pack in the shader-pack folder, while
/// Shader pack is the requested renderer.
pub(super) fn selected_pack(
    config: &RenderModeConfig,
    video: &ui::VideoSettings,
) -> Option<SelectedPack> {
    if video.render_mode != RenderMode::ShaderPack {
        return None;
    }
    if let Some(path) = &config.cli_shader_pack {
        return Some(SelectedPack {
            name: path.file_name().map_or_else(
                || path.display().to_string(),
                |name| name.to_string_lossy().into_owned(),
            ),
            path: path.clone(),
            options: option_file(path),
        });
    }
    let name = video.shader_pack.as_deref()?;
    let dirs = config.shader_packs.as_ref()?;
    let path = dirs.pack_path(name)?;
    Some(SelectedPack {
        name: name.to_owned(),
        path,
        options: option_file(&dirs.packs.join(name)),
    })
}

/// Re-lists the shader-pack folder into the menu's picker when the install layout is known. A
/// worker then finds the catalog releases, since that reads whole archives.
pub(super) fn refresh(config: &mut RenderModeConfig, menu: &mut MenuRuntime) {
    let Some(dirs) = config.shader_packs.as_mut() else {
        return;
    };
    dirs.list(discover(&dirs.packs), menu);
    dirs.releases_unread = true;
}

/// Re-lists packs when Shaders opens, and again when the window regains focus on it so
/// packs copied in from a file manager appear. Other settings pages never scan the pack
/// folder. A saved shader-pack renderer also lists its packs at startup.
pub(super) fn refresh_shader_packs(
    mut config: ResMut<RenderModeConfig>,
    menu: Option<ResMut<MenuRuntime>>,
    mut focus: MessageReader<bevy::window::WindowFocused>,
    mut settings_open: Local<bool>,
) {
    let mut regained = false;
    for event in focus.read() {
        regained |= event.focused;
    }
    let Some(mut menu) = menu else {
        return;
    };
    let open = menu.takes_shader_pack_drops();
    if open && (!*settings_open || regained) {
        refresh(&mut config, &mut menu);
    }
    *settings_open = open;
}

/// Requests the selected pack, or what a comparison shows without touching the selection.
pub(super) fn sync_shader_pack_request(
    config: Res<RenderModeConfig>,
    settings: Res<RuntimeSettings>,
    mut request: ResMut<ShaderPackRequest>,
    menu: Option<Res<MenuRuntime>>,
) {
    let preview = menu.as_deref().and_then(MenuRuntime::shader_preview);
    let comparing = preview.is_some() || request.preview;
    if !comparing && !config.is_changed() && !settings.is_changed() && !request.is_added() {
        return;
    }
    let (pack, options) = match preview {
        Some((name, view)) if view.after => {
            let dirs = config.shader_packs.as_ref();
            (
                dirs.and_then(|dirs| dirs.pack_path(name)),
                dirs.and_then(|dirs| option_file(&dirs.packs.join(name))),
            )
        }
        Some(_) => (None, None),
        None => {
            let selected = selected_pack(&config, &settings.user_settings_update().1.video);
            (
                selected.as_ref().map(|pack| pack.path.clone()),
                selected.and_then(|pack| pack.options),
            )
        }
    };
    request.set_if_neq(ShaderPackRequest {
        pack,
        cache_dir: config.shader_packs.as_ref().map(|dirs| dirs.cache.clone()),
        options,
        revision: config.shader_pack_revision,
        preview: preview.is_some(),
    });
}

/// Reports the current device prerequisite and the exact preview request's pipeline state.
fn sync_catalog(
    menu: Option<ResMut<MenuRuntime>>,
    device: Option<Res<bevy::render::renderer::RenderDevice>>,
    request: Res<ShaderPackRequest>,
    status: Option<Res<render_scene::shaderpack::ShaderPackStatus>>,
    mut capability: Local<Option<launcher::menu::shader_catalog::Device>>,
) {
    use launcher::menu::shader_catalog::{Device, PreviewLoad};
    use render_scene::shaderpack::ShaderPackStatus;

    let Some(mut menu) = menu.filter(|menu| menu.takes_shader_pack_drops()) else {
        return;
    };
    let current = match device {
        None => Device::Unknown,
        Some(device)
            if device.is_changed()
                || capability.is_none()
                || *capability == Some(Device::Unknown) =>
        {
            if render::validate_shader_pack_device(&device.limits()).is_ok() {
                Device::MeetsMinimum
            } else {
                Device::Blocked
            }
        }
        Some(_) => capability.unwrap_or_default(),
    };
    if capability.replace(current) != Some(current) {
        menu.sync_shader_catalog_device(current);
    }
    if let Some((_, preview)) = menu.shader_preview()
        && preview.after
    {
        let load = match (status.as_deref(), request.pack.as_ref()) {
            (Some(ShaderPackStatus::Ready(path)), Some(wanted)) if path == wanted => {
                PreviewLoad::Ready
            }
            (Some(ShaderPackStatus::Failed { pack, .. }), Some(wanted)) if pack == wanted => {
                PreviewLoad::Failed
            }
            _ => PreviewLoad::Loading,
        };
        if load != preview.load {
            menu.sync_shader_preview_load(load);
        }
    }
}
