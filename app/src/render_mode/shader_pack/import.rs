//! Shader packs dropped onto the window while the Shaders tab lists them, or picked from its
//! import target, are copied into the shader-pack folder off the frame, as Iris's shader pack
//! screen does; the list then refreshes and a toast reports the outcome with Iris's wording.
//! Unlike Iris, an added pack is not selected, since picking a pack here applies it at once.

use std::{
    path::PathBuf,
    sync::{Arc, OnceLock},
};

use bevy::{prelude::*, time::Real, window::FileDragAndDrop};
use client_shell::ui_resources::UiRuntimeResource;
use launcher_host::desktop::picker::{self, Filter};
use shaderpack::DropOutcome;

use super::{MenuRuntime, RenderModeConfig, refresh};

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

/// What an import worker finished.
enum Finished {
    /// One frame's dropped files.
    Dropped(DropOutcome),
    /// The import target's picker: nothing when cancelled, or the picker's error.
    Picked(Result<Option<DropOutcome>, String>),
    Catalog(Result<DropOutcome, String>),
}

/// Outcomes of import workers and the picker they open.
#[derive(Resource)]
struct ShaderPackImports {
    results: OnceLock<(
        crossbeam_channel::Sender<Finished>,
        crossbeam_channel::Receiver<Finished>,
    )>,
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

    /// Creates the result queue on the first import and shares it with later workers.
    fn sender(&self) -> crossbeam_channel::Sender<Finished> {
        self.results
            .get_or_init(crossbeam_channel::unbounded)
            .0
            .clone()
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
pub(in crate::render_mode) fn configure(app: &mut App) {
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
    let dir = dirs.packs.clone();
    let sender = imports.sender();
    let spawned = std::thread::Builder::new()
        .name("shader pack import".into())
        .spawn(move || {
            let _ = sender.send(Finished::Dropped(shaderpack::add_dropped_packs(
                &paths, &dir,
            )));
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
    let dir = dirs.packs.clone();
    let sender = imports.sender();
    let pick = Arc::clone(&imports.pick);
    let spawned = std::thread::Builder::new()
        .name("shader pack picker".into())
        .spawn(move || {
            let picked = pick(&PACK_FILES).map(|paths| {
                (!paths.is_empty()).then(|| {
                    let sources: Vec<_> = paths
                        .iter()
                        .map(|file| file.as_ref().to_path_buf())
                        .collect();
                    shaderpack::add_dropped_packs(&sources, &dir)
                })
            });
            let _ = sender.send(Finished::Picked(picked));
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
    let dir = dirs.packs.clone();
    let cache = dirs.cache.clone();
    let sender = imports.sender();
    let completion = sender.clone();
    let spawned = std::thread::Builder::new()
        .name("shader catalog install".into())
        .spawn(move || {
            let result = (|| -> anyhow::Result<_> {
                std::fs::create_dir_all(&cache)?;
                let staging = tempfile::tempdir_in(cache)?;
                launcher_host::shader_catalog::download_pack(
                    id,
                    staging.path(),
                    shaderpack::MAX_ARCHIVE_BYTES,
                )?;
                Ok(shaderpack::add_dropped_packs(
                    &[staging.path().join(release.filename)],
                    &dir,
                ))
            })();
            let _ = sender.send(Finished::Catalog(result.map_err(|error| error.to_string())));
        });
    if let Err(error) = spawned {
        let _ = completion.send(Finished::Catalog(Err(error.to_string())));
    }
}

/// Re-lists the pack folder and toasts each finished import.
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
    for finished in receiver.try_iter() {
        let message = match finished {
            Finished::Dropped(outcome) => Some(Ok(outcome)),
            Finished::Picked(picked) => {
                if let Some(menu) = menu.as_deref_mut() {
                    menu.finish_shader_pack_import();
                }
                picked.transpose()
            }
            Finished::Catalog(result) => {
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
                if let Some(menu) = menu.as_deref_mut() {
                    refresh(&mut config, menu);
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
