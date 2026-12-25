//! The main-world load lifecycle: starting workers, caching dimension results and publishing
//! the requested pack.

use super::loader::{BuiltPack, PackGpu, load};
use super::pipelines::GpuContext;
use super::plugin::{JAVA_DIMENSIONS, LoadedShaderPack};
use super::resources::vanilla::VanillaTextures;
use assets::facts::java_mapping::JavaDimension;
use bevy::{
    ecs::system::SystemParam,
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
    aside: Vec<Aside>, // taken off screen by a comparison: the player's pack and the compared one
}

/// A pack kept whole while a comparison shows something else, so showing it again loads nothing.
struct Aside {
    loader: Loader,
    pack: Option<Arc<PackGpu>>,
    status: ShaderPackStatus,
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

/// The pack on screen and what the loader publishes about it.
#[derive(SystemParam)]
pub(super) struct Shown<'w> {
    loaded: ResMut<'w, LoadedShaderPack>,
    status: ResMut<'w, ShaderPackStatus>,
    warnings: Option<ResMut<'w, ShaderPackWarnings>>,
    far_terrain: Option<ResMut<'w, ShaderPackFarTerrain>>,
}

impl Shown<'_> {
    /// Shows `pack`, or Vanilla without one, touching only what changes.
    fn show(&mut self, pack: Option<Arc<PackGpu>>, status: ShaderPackStatus) {
        let warning = pack.as_ref().map_or("", |pack| pack.warnings.as_str());
        if let Some(warnings) = &mut self.warnings
            && warnings.0 != warning
        {
            warnings.0 = warning.to_owned();
        }
        if let Some(far_terrain) = &mut self.far_terrain
            && let Some(pack) = &pack
        {
            far_terrain.set_if_neq(ShaderPackFarTerrain(pack.far_terrain));
        }
        if self.loaded.0.as_ref().map(Arc::as_ptr) != pack.as_ref().map(Arc::as_ptr) {
            self.loaded.0 = pack;
        }
        self.status.set_if_neq(status);
    }
}

impl Loader {
    /// Whether the player's pack, or one a comparison keeps, still needs the loader to run.
    pub(super) fn has_request(&self) -> bool {
        self.key.is_some() || !self.aside.is_empty()
    }

    /// Whether this loader already works on what `request` asks for.
    fn serves(&self, request: &ShaderPackRequest) -> bool {
        self.key
            .as_ref()
            .map_or_else(|| request.pack.is_none(), |key| key.matches(request))
    }

    /// Switches to `request`, returning what to show when a comparison had set its pack aside.
    /// A comparison also sets aside the pack it leaves, with any load that pack still runs.
    fn turn_to(
        &mut self,
        request: &ShaderPackRequest,
        textures: Option<[u8; 32]>,
        shown: &Shown,
        progress: &mut ResMut<ShaderPackLoadProgress>,
    ) -> Option<(Option<Arc<PackGpu>>, ShaderPackStatus)> {
        let mut aside = std::mem::take(&mut self.aside);
        let resumed = aside
            .iter()
            .position(|aside| aside.loader.serves(request))
            .map(|index| aside.swap_remove(index));
        if request.preview && self.key.is_some() {
            if self.job.is_some() && self.foreground {
                progress.set_aside();
            }
            aside.push(Aside {
                loader: std::mem::take(self),
                pack: shown.loaded.0.clone(),
                status: shown.status.clone(),
            });
        } else {
            self.retire_job(progress);
        }
        let (next, again) = match resumed {
            Some(Aside {
                loader,
                pack,
                status,
            }) => (loader, Some((pack, status))),
            None => {
                let fresh = Self {
                    key: request.pack.clone().map(|path| PackKey {
                        path,
                        options: request.options.clone(),
                        revision: request.revision,
                    }),
                    textures,
                    foreground: true,
                    ..default()
                };
                (fresh, None)
            }
        };
        *self = next;
        self.aside = aside;
        if self.foreground
            && let Some(job) = &self.job
        {
            progress.resume(Arc::clone(&job.progress));
        }
        again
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
/// new textures drop the cached packs and restart a running build. Packs a comparison set aside
/// are freed by the first request outside it.
#[expect(
    clippy::too_many_arguments,
    reason = "a Bevy system reading each resource the load starts from and publishes to"
)]
pub(super) fn drive_loader(
    request: Res<ShaderPackRequest>,
    inputs: Res<ShaderPackFrameInputs>,
    mut shown: Shown,
    mut settled: ResMut<ShaderPackSettledRevision>,
    mut progress: ResMut<ShaderPackLoadProgress>,
    mut loader: ResMut<Loader>,
    gpu: MainWorldGpu,
    atmosphere: Option<Res<AtmosphereTextureAssets>>,
    compiler: Option<Res<render_scene::shaderpack::ShaderPackCompilerExecutable>>,
) {
    let textures = atmosphere.as_deref().map(AtmosphereTextureAssets::identity);
    if !loader.serves(&request) {
        let again = loader.turn_to(&request, textures, &shown, &mut progress);
        let reloads = matches!(
            (&*shown.status, &request.pack),
            (ShaderPackStatus::Ready(ready), Some(path)) if ready == path
        );
        if let Some((pack, status)) = again {
            shown.show(pack, status);
        } else if !reloads {
            let status = request
                .pack
                .clone()
                .map_or(ShaderPackStatus::Idle, ShaderPackStatus::Loading);
            shown.show(None, status);
        }
    }
    if !request.preview && !loader.aside.is_empty() {
        loader.aside.clear();
    }
    if loader.textures != textures {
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
            // A load that finished during a comparison settles once the comparison ends.
            if !request.preview {
                settled.set_if_neq(ShaderPackSettledRevision(request.revision));
            }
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
    if !request.preview {
        settled.set_if_neq(ShaderPackSettledRevision(request.revision));
    }
    match outcome {
        Ok(pack) => shown.show(Some(pack), ShaderPackStatus::Ready(path.clone())),
        Err(reason) => {
            let pack = path.clone();
            shown.show(None, ShaderPackStatus::Failed { pack, reason });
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
