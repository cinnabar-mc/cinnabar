use super::*;

/// Publishes matching geometry and material tables only after their physical dependencies retire.
#[allow(clippy::too_many_arguments)]
pub(in crate::chunk) fn prepare_chunk_texture_assets(
    mut commands: Commands,
    instances: Query<(Entity, &ChunkRenderInstance)>,
    views: Query<(Entity, &ExtractedView), With<ExtractedCamera>>,
    mut arena: ResMut<ChunkGpuArena>,
    assets: Res<ChunkTextureAssets>,
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
    mut gpu_assets: ResMut<ChunkGpuTextureAssets>,
    mut stats: ResMut<ChunkTextureUploadStats>,
    reload: Res<ChunkTextureReload>,
    admission: Option<Res<render_scene::startup_work::WorldWorkAdmission>>,
    mut coverage: Option<ResMut<TerrainCoverage>>,
    worker_gate: Option<Res<crate::device_poll::WorkerSubmitGate>>,
) {
    let identity = assets.binding_identity();
    poll_bootstrap_atlas(&assets, &mut gpu_assets, &mut stats);
    if gpu_assets
        .pending
        .as_ref()
        .is_some_and(|pending| !reload.accepts(&pending.request, identity))
    {
        gpu_assets.pending = None;
    }
    if gpu_assets
        .staged
        .as_ref()
        .is_some_and(|staged| !reload.accepts(&staged.request, identity))
    {
        gpu_assets.staged = None;
    }
    let completed = gpu_assets.pending.as_ref().and_then(|pending| {
        match pending
            .result
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .try_recv()
        {
            Ok(result) => Some(result),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(None),
        }
    });
    if let Some(completed) = completed {
        let pending = gpu_assets.pending.take().expect("completed worker");
        if reload.is_current(&pending.request) {
            if let Some(replacement) = completed {
                gpu_assets.staged = Some(StagedTextures {
                    request: pending.request,
                    replacement,
                });
            } else {
                reload.finish(&pending.request, false);
            }
        }
    }
    let requested = reload.preparation();
    let ready = gpu_assets.staged.as_ref().is_some_and(|staged| {
        let geometry = &staged.replacement.2;
        if let Some(geometry) = geometry {
            geometry.ready(&instances, &arena)
        } else {
            // Atlas-only publication waits for every physical draw.
            arena.allocations.is_empty() && arena.retired_allocations.is_empty()
        }
    });
    if let Some(staged) = gpu_assets.staged.as_ref() {
        if ready {
            reload.finish(&staged.request, true);
        }
        if staged.replacement.0.identity == identity {
            if !ready {
                return;
            }
            let StagedTextures {
                request,
                replacement: (prepared, uploaded, geometry),
            } = gpu_assets.staged.take().expect("matching staged atlas");
            if let Some(geometry) = geometry
                && let Err(geometry) = geometry.publish(
                    &mut commands,
                    &instances,
                    &mut arena,
                    coverage.as_deref_mut(),
                )
            {
                gpu_assets.staged = Some(StagedTextures {
                    request,
                    replacement: (prepared, uploaded, Some(geometry)),
                });
                return;
            }
            gpu_assets.prepared = Some(prepared);
            gpu_assets.attempted_identity = Some(identity);
            gpu_assets._attempted_assets = Some(Arc::clone(assets.assets()));
            *stats = uploaded;
            reload.published(&request);
        }
    }
    // Bootstrap may publish without an optional reload transaction.
    if texture_asset_needs_rebuild(gpu_assets.attempted_identity, identity)
        && requested
            .as_ref()
            .is_none_or(|candidate| candidate.assets().binding_identity() != identity)
        && (gpu_assets.prepared.is_none()
            || arena.allocations.is_empty() && arena.retired_allocations.is_empty())
    {
        gpu_assets.attempted_identity = Some(identity);
        gpu_assets._attempted_assets = Some(Arc::clone(assets.assets()));
        #[cfg(not(target_arch = "wasm32"))]
        if admission
            .as_ref()
            .is_some_and(|admission| admission.prepares_in_background())
        {
            let assets = assets.clone();
            let device = render_device.clone();
            let queue = render_queue.clone();
            gpu_assets.bootstrap = Some(BootstrapTextures {
                identity,
                worker: std::thread::spawn(move || {
                    build_chunk_texture_assets(&assets, &device, &queue)
                }),
            });
            return;
        }
        let _ = &admission;
        rebuild_bootstrap_atlas(
            &assets,
            &mut gpu_assets,
            &mut stats,
            &render_device,
            &render_queue,
        );
    }
    let Some(candidate) = reload.preparation() else {
        return;
    };
    if gpu_assets.staged.is_some()
        || gpu_assets.pending.is_some()
        || reload
            .status(candidate.assets().binding_identity())
            .is_some()
    {
        return;
    }
    let device = render_device.clone();
    let queue = render_queue.clone();
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    let geometry = candidate.geometry().cloned();
    let assets = candidate.assets().clone();
    gpu_assets.pending = Some(PendingTextures {
        request: candidate,
        result: std::sync::Mutex::new(receiver),
    });
    let candidate = assets;
    let view = views
        .iter()
        .min_by_key(|(entity, _)| *entity)
        .map(
            |(entity, view)| super::super::resource_sorts::ResourceView {
                entity,
                transform: view.world_from_view,
            },
        );
    let work = move || {
        let result =
            build_chunk_texture_assets(&candidate, &device, &queue).and_then(|(atlas, stats)| {
                let geometry = match geometry {
                    Some(instances) => Some({
                        let _zone = bevy::log::info_span!(
                            "pack_apply.gpu_geometry",
                            chunks = instances.len()
                        )
                        .entered();
                        PreparedResourceGeometry::build(&instances, candidate, device, queue, view)?
                    }),
                    None => None,
                };
                Some((atlas, stats, geometry))
            });
        let _ = sender.send(result);
    };
    // The worker's submissions wait while the render thread defers the frame's own.
    #[cfg(not(target_arch = "wasm32"))]
    {
        let gate = worker_gate.map(|gate| gate.clone()).unwrap_or_default();
        std::thread::spawn(move || crate::device_poll::worker_gate::with_gate(gate, work));
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = worker_gate;
        crate::browser_jobs::submit(crate::browser_jobs::Lane::Textures, work);
    }
}

/// One finite bootstrap worker and the immutable atlas identity it is allowed to publish.
pub(super) struct BootstrapTextures {
    identity: ChunkTextureBindingIdentity,
    worker: std::thread::JoinHandle<Option<(PreparedChunkTextureAssets, ChunkTextureUploadStats)>>,
}

/// Publishes a complete matching bootstrap atlas without waiting for its worker.
fn poll_bootstrap_atlas(
    assets: &ChunkTextureAssets,
    gpu_assets: &mut ChunkGpuTextureAssets,
    stats: &mut ChunkTextureUploadStats,
) {
    if !gpu_assets
        .bootstrap
        .as_ref()
        .is_some_and(|pending| pending.worker.is_finished())
    {
        return;
    }
    let pending = gpu_assets.bootstrap.take().expect("finished atlas worker");
    let result = pending
        .worker
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
    if pending.identity != assets.binding_identity() {
        return;
    }
    if let Some((prepared, uploaded)) = result {
        gpu_assets.prepared = Some(prepared);
        *stats = uploaded;
    }
}

/// Installs the current atlas without a reload transaction.
fn rebuild_bootstrap_atlas(
    assets: &ChunkTextureAssets,
    gpu_assets: &mut ChunkGpuTextureAssets,
    stats: &mut ChunkTextureUploadStats,
    render_device: &RenderDevice,
    render_queue: &RenderQueue,
) {
    if let Some((prepared, uploaded)) =
        build_chunk_texture_assets(assets, render_device, render_queue)
    {
        gpu_assets.prepared = Some(prepared);
        *stats = uploaded;
    }
}

#[cfg(test)]
mod tests;
