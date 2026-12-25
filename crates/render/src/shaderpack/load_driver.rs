//! The main-world load lifecycle: starting workers, caching dimension results and publishing
//! the requested pack.

use super::loader::{BuiltPack, PackGpu, load};
use super::pipelines::GpuContext;
use super::plugin::{JAVA_DIMENSIONS, LoadedShaderPack};
use super::resources::vanilla::VanillaTextures;
use assets::facts::java_mapping::JavaDimension;
use bevy::{
    prelude::*,
    render::renderer::{RenderAdapter, RenderDevice, RenderQueue},
};
use render_scene::{
    AtmosphereTextureAssets,
    shaderpack::{
        LoadProgress, ShaderPackFarTerrain, ShaderPackFrameInputs, ShaderPackLoadProgress,
        ShaderPackRequest, ShaderPackSettledRevision, ShaderPackStatus, ShaderPackWarnings,
    },
};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
};

type LoadResult = Result<BuiltPack, String>;

#[derive(Resource, Default)]
pub(super) struct Loader {
    key: Option<PackKey>,
    textures: Option<[u8; 32]>, // identity of the vanilla textures baked into the cache and job
    dimension: Option<usize>,
    cache: [Option<Arc<PackGpu>>; JavaDimension::ALL.len()],
    foreground: bool, // the player asked for this load, so it reports progress
    job: Option<LoadJob>,
}

struct PackKey {
    path: PathBuf,
    options: Option<PathBuf>,
    revision: u64,
}

impl PackKey {
    fn matches(&self, request: &ShaderPackRequest) -> bool {
        request.pack.as_ref() == Some(&self.path)
            && request.options == self.options
            && request.revision == self.revision
    }
}

struct LoadJob {
    receive: Mutex<mpsc::Receiver<LoadResult>>,
    progress: Arc<LoadProgress>,
}

impl Drop for LoadJob {
    fn drop(&mut self) {
        self.progress.cancel();
    }
}

impl Loader {
    pub(super) fn has_request(&self) -> bool {
        self.key.is_some()
    }

    /// Forgets a pack the renderer rejected in every dimension that shares it.
    pub(super) fn evict(&mut self, failed: &Arc<PackGpu>) {
        for entry in &mut self.cache {
            if entry.as_ref().is_some_and(|pack| Arc::ptr_eq(pack, failed)) {
                *entry = None;
            }
        }
    }

    fn retire_job(&mut self, progress: &mut ResMut<ShaderPackLoadProgress>) {
        if self.job.take().is_some() && self.foreground {
            progress.finish();
        }
    }

    /// Cancels a running build so the current dimension is looked up or built again.
    fn restart_job(&mut self, progress: &mut ResMut<ShaderPackLoadProgress>) {
        if self.job.is_some() {
            self.retire_job(progress);
            self.dimension = None;
        }
    }

    /// Shares a build with every dimension it serves. A failure may be temporary, so it frees
    /// the idle packs and leaves its dimension to build again on the next switch to it.
    fn cache_result(&mut self, path: &Path, outcome: LoadResult) -> Result<Arc<PackGpu>, String> {
        match outcome {
            Ok(BuiltPack { gpu, dimensions }) => {
                let pack = Arc::new(gpu);
                for (entry, matches) in self.cache.iter_mut().zip(dimensions) {
                    if matches {
                        *entry = Some(Arc::clone(&pack));
                    }
                }
                Ok(pack)
            }
            Err(reason) => {
                warn!(
                    target: "cinnabar::shaderpack",
                    pack = %path.display(),
                    "shader pack unavailable, rendering Vanilla: {reason}"
                );
                self.cache = default();
                Err(reason)
            }
        }
    }
}

type MainWorldGpu<'w> = (
    Option<Res<'w, RenderDevice>>,
    Option<Res<'w, RenderQueue>>,
    Option<Res<'w, RenderAdapter>>,
);

/// Keeps the shown pack drawing while it reloads or another dimension builds. Each worker
/// captures the current vanilla textures for its pack's `minecraft:` references at launch, so
/// new textures drop the cached packs and restart a running build.
#[expect(
    clippy::too_many_arguments,
    reason = "a Bevy system reading each resource the load starts from and publishes to"
)]
pub(super) fn drive_loader(
    request: Res<ShaderPackRequest>,
    inputs: Res<ShaderPackFrameInputs>,
    mut status: ResMut<ShaderPackStatus>,
    mut warnings: Option<ResMut<ShaderPackWarnings>>,
    mut far_terrain: Option<ResMut<ShaderPackFarTerrain>>,
    mut settled: ResMut<ShaderPackSettledRevision>,
    mut loaded: ResMut<LoadedShaderPack>,
    mut progress: ResMut<ShaderPackLoadProgress>,
    mut loader: ResMut<Loader>,
    gpu: MainWorldGpu,
    atmosphere: Option<Res<AtmosphereTextureAssets>>,
    compiler: Option<Res<render_scene::shaderpack::ShaderPackCompilerExecutable>>,
) {
    let textures = atmosphere.as_deref().map(AtmosphereTextureAssets::identity);
    let same_request = loader
        .key
        .as_ref()
        .map_or_else(|| request.pack.is_none(), |key| key.matches(&request));
    if !same_request {
        loader.retire_job(&mut progress);
        *loader = Loader {
            key: request.pack.clone().map(|path| PackKey {
                path,
                options: request.options.clone(),
                revision: request.revision,
            }),
            textures,
            foreground: true,
            ..default()
        };
        if !matches!((&*status, &request.pack), (ShaderPackStatus::Ready(shown), Some(path)) if shown == path)
        {
            loaded.0 = None;
            if let Some(warnings) = warnings.as_deref_mut() {
                warnings.0.clear();
            }
            status.set_if_neq(
                request
                    .pack
                    .clone()
                    .map_or(ShaderPackStatus::Idle, ShaderPackStatus::Loading),
            );
        }
    } else if loader.textures != textures {
        loader.textures = textures;
        loader.cache = default();
        loader.restart_job(&mut progress);
    }

    let Some(path) = request.pack.as_ref() else {
        return;
    };
    let dimension = inputs
        .dimension
        .clamp(0, (JAVA_DIMENSIONS.len() - 1) as i32) as usize;
    let outcome = if loader.dimension == Some(dimension) {
        let Some(job) = &mut loader.job else {
            return;
        };
        let result = match job
            .receive
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .try_recv()
        {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err("the load worker stopped".to_owned()),
        };
        loader.retire_job(&mut progress);
        loader.cache_result(path, result)
    } else {
        loader.restart_job(&mut progress);
        if let Some(pack) = loader.cache[dimension].clone() {
            loader.dimension = Some(dimension);
            Ok(pack)
        } else {
            let (Some(device), Some(queue), Some(adapter)) = gpu else {
                return;
            };
            loader.dimension = Some(dimension);
            let worker_progress = if loader.foreground {
                progress.start()
            } else {
                Arc::default()
            };
            let result = super::kernels::validate_device(&device.limits()).and_then(|()| {
                let gpu = GpuContext {
                    device: device.wgpu_device().clone(),
                    queue: (**queue).clone(),
                    adapter: (**adapter).clone(),
                };
                start_job(
                    path,
                    &request,
                    JAVA_DIMENSIONS[dimension],
                    gpu,
                    atmosphere.as_deref(),
                    compiler.as_deref(),
                    worker_progress,
                )
            });
            match result {
                Ok(job) => {
                    loader.job = Some(job);
                    return;
                }
                Err(reason) => {
                    if loader.foreground {
                        progress.finish();
                    }
                    loader.cache_result(path, Err(reason))
                }
            }
        }
    };

    loader.foreground = false;
    settled.set_if_neq(ShaderPackSettledRevision(request.revision));
    match outcome {
        Ok(pack) => {
            if !loaded
                .0
                .as_ref()
                .is_some_and(|shown| Arc::ptr_eq(shown, &pack))
            {
                if let Some(warnings) = warnings.as_deref_mut() {
                    warnings.0.clone_from(&pack.warnings);
                }
                if let Some(far_terrain) = far_terrain.as_deref_mut() {
                    far_terrain.0 = pack.far_terrain;
                }
                loaded.0 = Some(pack);
            }
            status.set_if_neq(ShaderPackStatus::Ready(path.clone()));
        }
        Err(reason) => {
            if let Some(warnings) = warnings.as_deref_mut() {
                warnings.0.clear();
            }
            if loaded.0.is_some() {
                loaded.0 = None;
            }
            status.set_if_neq(ShaderPackStatus::Failed {
                pack: path.clone(),
                reason,
            });
        }
    }
}

fn start_job(
    path: &Path,
    request: &ShaderPackRequest,
    dimension: &'static str,
    gpu: GpuContext,
    atmosphere: Option<&AtmosphereTextureAssets>,
    compiler: Option<&render_scene::shaderpack::ShaderPackCompilerExecutable>,
    progress: Arc<LoadProgress>,
) -> Result<LoadJob, String> {
    let path = path.to_owned();
    let cache_dir = request.cache_dir.clone();
    let options = request.options.clone();
    let compiler = compiler.map(|compiler| compiler.0.clone());
    let vanilla = atmosphere
        .map(VanillaTextures::from_atmosphere)
        .unwrap_or_default();
    let (send, receive) = mpsc::channel();
    let worker_progress = Arc::clone(&progress);
    std::thread::Builder::new()
        .name("shader pack load".into())
        .spawn(move || {
            let outcome = load(
                &path,
                options.as_deref(),
                dimension,
                cache_dir.as_deref(),
                &gpu,
                &vanilla,
                &worker_progress,
                compiler.as_deref(),
            );
            let _ = send.send(outcome);
        })
        .map_err(|error| error.to_string())?;
    Ok(LoadJob {
        receive: Mutex::new(receive),
        progress,
    })
}

#[cfg(test)]
mod tests;
