//! Shader packs dropped onto the window while the Shaders tab lists them, or picked from its
//! import target, are copied into the shader-pack folder off the frame, as Iris's shader pack
//! screen does; the list then refreshes and a toast reports the outcome with Iris's wording.
//! Unlike Iris, an added pack is not selected, since picking a pack here applies it at once.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

use bevy::{prelude::*, time::Real, window::FileDragAndDrop};
use client_shell::ui_resources::UiRuntimeResource;
use launcher::menu::{shader_catalog::PackId, shader_pack_status::pack_label};
use launcher_host::desktop::picker::{self, Filter};
use shaderpack::DropOutcome;

use super::{Listing, MenuRuntime, RenderModeConfig, ShaderPackDirs};

const TOAST_TITLE: &str = "Shader Packs";

/// The import target's file picker. The platform picker selects files, so folder packs are
/// added by dropping them where the window takes drops.
const PACK_FILES: Filter = Filter {
    title: "Add shader packs",
    name: "Shader packs",
    extensions: &shaderpack::PACK_ARCHIVE_EXTENSIONS,
    unavailable_hint: "Try importing again from the Shaders tab.",
    max_bytes: Some(shaderpack::MAX_ARCHIVE_BYTES as u64),
};

/// Opens a file picker and returns the chosen files, none on cancel, or a visible error.
type Pick = Arc<dyn Fn(&Filter) -> Result<Vec<picker::PickedFile>, String> + Send + Sync>;

/// What a library worker did.
enum Work {
    /// Only read the pack folder.
    Read,
    /// One frame's dropped files.
    Dropped(DropOutcome),
    /// The import target's picker: nothing when cancelled, or the picker's error.
    Picked(Result<Option<DropOutcome>, String>),
    /// A catalog release, or why it could not be downloaded.
    Catalog(Result<DropOutcome, String>),
}

/// A worker's outcome and the pack folder it left behind.
struct Finished {
    work: Work,
    library: Listing,
}

/// Held while a worker reads the folder and sends, so readings arrive in the order taken.
type Results = Arc<Mutex<crossbeam_channel::Sender<Finished>>>;

/// Outcomes of library workers and the picker they open.
#[derive(Resource)]
struct ShaderPackImports {
    results: OnceLock<(Results, crossbeam_channel::Receiver<Finished>)>,
    pick: Pick,
}

impl ShaderPackImports {
    /// Prepares an import host without allocating its result queue.
    fn new(pick: Pick) -> Self {
        Self {
            results: OnceLock::new(),
            pick,
        }
    }

    /// Runs `work` on the pack folder in a thread called `name`, then queues its outcome. The
    /// first call creates the queue later workers share.
    fn run(
        &self,
        name: &str,
        dirs: &ShaderPackDirs,
        work: impl FnOnce(&Path) -> Work + Send + 'static,
    ) -> std::io::Result<()> {
        let (results, _) = self.results.get_or_init(|| {
            let (sender, receiver) = crossbeam_channel::unbounded();
            (Arc::new(Mutex::new(sender)), receiver)
        });
        let results = Arc::clone(results);
        let packs = dirs.packs.clone();
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let work = work(&packs);
                let results = results.lock().unwrap_or_else(|error| error.into_inner());
                let library = Listing::read(&packs);
                let _ = results.send(Finished { work, library });
            })
            .map(drop)
    }
}

/// Whether an import result is ready, even after the Shaders screen closed.
pub(super) fn work_pending(world: &World) -> bool {
    world
        .get_resource::<ShaderPackImports>()
        .is_some_and(|imports| {
            imports
                .results
                .get()
                .is_some_and(|(_, receiver)| !receiver.is_empty())
        })
}

/// Adds the drop and picker imports to the render-mode plugin.
pub(crate) fn configure(app: &mut App) {
    configure_with(app, Arc::new(picker::pick_files));
}

/// [`configure`] with the file picker that `pick` opens.
fn configure_with(app: &mut App, pick: Pick) {
    app.insert_resource(ShaderPackImports::new(pick))
        .add_systems(
            Update,
            (
                start_imports,
                start_picked_import,
                start_catalog_install,
                start_reading,
                finish_imports,
            )
                .chain()
                .in_set(super::ShaderPackUiSystems),
        );
}

/// Hands the files dropped this frame to a worker while the menu takes shader-pack drops.
fn start_imports(
    mut drops: MessageReader<FileDragAndDrop>,
    menu: Option<Res<MenuRuntime>>,
    config: Res<RenderModeConfig>,
    imports: Res<ShaderPackImports>,
) {
    let paths: Vec<PathBuf> = drops
        .read()
        .filter_map(|drop| match drop {
            FileDragAndDrop::DroppedFile { path_buf, .. } => Some(path_buf.clone()),
            _ => None,
        })
        .collect();
    if paths.is_empty() || !menu.is_some_and(|menu| menu.takes_shader_pack_drops()) {
        return;
    }
    let Some(dirs) = config.shader_packs.as_ref() else {
        return;
    };
    let spawned = imports.run("shader pack import", dirs, move |packs| {
        Work::Dropped(shaderpack::add_dropped_packs(&paths, packs))
    });
    if let Err(error) = spawned {
        warn!(%error, "dropped shader packs could not be added");
    }
}

/// Opens the file picker on a worker when the import target was pressed, then copies the
/// chosen packs in as a drop would.
fn start_picked_import(
    menu: Option<ResMut<MenuRuntime>>,
    config: Res<RenderModeConfig>,
    imports: Res<ShaderPackImports>,
) {
    let Some(mut menu) = menu else {
        return;
    };
    if !menu.take_shader_pack_import() {
        return;
    }
    let Some(dirs) = config.shader_packs.as_ref() else {
        menu.finish_shader_pack_import();
        return;
    };
    let pick = Arc::clone(&imports.pick);
    let spawned = imports.run("shader pack picker", dirs, move |packs| {
        Work::Picked(pick(&PACK_FILES).map(|paths| {
            (!paths.is_empty()).then(|| {
                let sources: Vec<_> = paths
                    .iter()
                    .map(|file| file.as_ref().to_path_buf())
                    .collect();
                shaderpack::add_dropped_packs(&sources, packs)
            })
        }))
    });
    if let Err(error) = spawned {
        warn!(%error, "the shader pack picker could not be opened");
        menu.finish_shader_pack_import();
    }
}

/// Downloads a pinned release off-frame, then uses the same validated import as the picker.
fn start_catalog_install(
    menu: Option<ResMut<MenuRuntime>>,
    config: Res<RenderModeConfig>,
    imports: Res<ShaderPackImports>,
) {
    let Some(mut menu) = menu else {
        return;
    };
    let Some(id) = menu.take_shader_catalog_install() else {
        return;
    };
    let Some((dirs, release)) = config.shader_packs.as_ref().zip(id.pack().release) else {
        menu.finish_shader_catalog_install();
        return;
    };
    let cache = dirs.cache.clone();
    let spawned = imports.run("shader catalog install", dirs, move |packs| {
        let installed = install_release(id, release.filename, packs, &cache, |archive| {
            launcher_host::shader_catalog::download_pack(id, archive, shaderpack::MAX_ARCHIVE_BYTES)
        });
        Work::Catalog(installed.map_err(|error| error.to_string()))
    });
    if let Err(error) = spawned {
        warn!(%error, "the shader catalog installation could not start");
        menu.finish_shader_catalog_install();
    }
}

/// Adds release `id` to `packs` under `filename`, or a numbered variant while another pack uses
/// that name. A release already there is not downloaded again.
fn install_release(
    id: PackId,
    filename: &str,
    packs: &Path,
    cache: &Path,
    download: impl FnOnce(&Path) -> anyhow::Result<()>,
) -> anyhow::Result<DropOutcome> {
    let mut releases = Listing::read(packs).releases.into_iter();
    if let Some((_, name)) = releases.find(|(held, _)| *held == id) {
        return Ok(DropOutcome::AlreadyExists(name));
    }
    std::fs::create_dir_all(cache)?;
    let staging = tempfile::tempdir_in(cache)?;
    let archive = staging.path().join(free_name(packs, filename));
    download(&archive)?;
    Ok(shaderpack::add_dropped_packs(&[archive], packs))
}

/// `filename`, or its first numbered variant that no entry of `packs` uses.
fn free_name(packs: &Path, filename: &str) -> String {
    let taken = |name: &str| std::fs::symlink_metadata(packs.join(name)).is_ok();
    let mut name = filename.to_owned();
    let mut number = 2;
    while taken(&name) {
        name = format!("{} ({number}).zip", pack_label(filename));
        number += 1;
    }
    name
}

/// Has a worker find the catalog releases after the frame re-listed the packs for the open
/// Shaders tab.
fn start_reading(
    menu: Option<Res<MenuRuntime>>,
    mut config: ResMut<RenderModeConfig>,
    imports: Res<ShaderPackImports>,
) {
    let unread = config
        .shader_packs
        .as_ref()
        .is_some_and(|dirs| dirs.releases_unread);
    if !unread || !menu.is_some_and(|menu| menu.takes_shader_pack_drops()) {
        return;
    }
    let Some(dirs) = config.shader_packs.as_mut() else {
        return;
    };
    dirs.releases_unread = false;
    if let Err(error) = imports.run("shader pack library", dirs, |_| Work::Read) {
        warn!(%error, "catalog releases in the shader pack folder could not be checked");
    }
}

/// Publishes the pack folder each worker read and toasts each finished import.
fn finish_imports(
    imports: Res<ShaderPackImports>,
    mut config: ResMut<RenderModeConfig>,
    mut menu: Option<ResMut<MenuRuntime>>,
    mut ui: Option<ResMut<UiRuntimeResource>>,
    time: Res<Time<Real>>,
) {
    let Some((_, receiver)) = imports.results.get() else {
        return;
    };
    for Finished { work, library } in receiver.try_iter() {
        if let Some(menu) = menu.as_deref_mut()
            && let Some(dirs) = config.shader_packs.as_mut()
        {
            library.publish(dirs, menu);
        }
        let message = match work {
            Work::Read => None,
            Work::Dropped(outcome) => Some(Ok(outcome)),
            Work::Picked(picked) => {
                if let Some(menu) = menu.as_deref_mut() {
                    menu.finish_shader_pack_import();
                }
                picked.transpose()
            }
            Work::Catalog(result) => {
                if let Some(menu) = menu.as_deref_mut() {
                    menu.finish_shader_catalog_install();
                }
                if let Err(error) = &result {
                    warn!(%error, "shader catalog installation failed");
                }
                Some(result.map_err(|_| {
                    "Could not download shader pack. Try again or open the creator download.".into()
                }))
            }
        };
        let Some(message) = message else {
            continue;
        };
        let text = match message {
            Ok(outcome) => {
                if let DropOutcome::CopyFailed { name, error } = &outcome {
                    warn!(pack = %name, %error, "shader pack could not be copied");
                }
                notice(&outcome)
            }
            Err(error) => {
                warn!(%error, "the shader pack picker failed");
                error
            }
        };
        if let Some(ui) = ui.as_deref_mut() {
            let now_millis = u64::try_from(time.elapsed().as_millis()).unwrap_or(u64::MAX);
            ui.0.push_client_toast(Arc::from(TOAST_TITLE), Arc::from(text), now_millis);
        }
    }
}

/// Iris's shader pack screen notification for `outcome`.
fn notice(outcome: &DropOutcome) -> String {
    match outcome {
        DropOutcome::Added(names) => match names.as_slice() {
            [name] => format!("Added Shader Pack \"{name}\""),
            names => format!("Added {} Shader Packs", names.len()),
        },
        DropOutcome::NoPacks(Some(name)) => format!("\"{name}\" is not a valid Shader Pack"),
        DropOutcome::NoPacks(None) => "Files were not valid Shader Packs".to_owned(),
        DropOutcome::AlreadyExists(name) => {
            format!("\"{name}\" is already in your Shader Packs folder!")
        }
        DropOutcome::CopyFailed { name, .. } => format!("Could not add Shader Pack \"{name}\""),
    }
}

#[cfg(test)]
mod tests;
