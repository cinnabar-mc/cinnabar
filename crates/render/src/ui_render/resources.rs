//! Shared UI GPU resource creation, publication admission and arena accounting.

use render_scene::{UiGlintSettings, UiRenderSceneResource, UiRenderStatsResource};

use super::*;

/// Creates the shared viewport uniform and samplers for this render device.
pub(super) fn init_ui_gpu(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
    profile: Option<Res<profile::UiProfile>>,
    tick: SystemChangeTick,
) {
    let viewport_buffer = render_device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("shared UI viewport uniform"),
        contents: bytemuck::bytes_of(&UiViewportUniform {
            viewport_size: [1.0, 1.0],
            time_seconds: 0.0,
            glint_strength: UiGlintSettings::default().strength,
        }),
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
    });
    let sampler_with = |label, filter| {
        render_device.create_sampler(&SamplerDescriptor {
            label: Some(label),
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            address_mode_w: AddressMode::ClampToEdge,
            mag_filter: filter,
            min_filter: filter,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..default()
        })
    };
    let sampler = sampler_with("shared nearest UI texture sampler", FilterMode::Nearest);
    let linear_sampler = sampler_with("shared bilinear UI texture sampler", FilterMode::Linear);
    commands.insert_resource(UiGpu {
        device: render_device.wgpu_device().clone(),
        device_observation: DeviceObservation::new(tick.this_run()),
        vertex_buffer: None,
        index_buffer: None,
        vertex_capacity: 0,
        index_capacity: 0,
        vertex_arena_id: 0,
        index_arena_id: 0,
        viewport_buffer,
        models: super::models::UiModels::new(&render_device),
        viewport_uploads: viewport::ViewportUploads::default(),
        #[cfg(test)]
        geometry_writes: [0; 2],
        #[cfg(test)]
        world_passes: default(),
        viewport_size: [1, 1],
        started: web_time::Instant::now(),
        textures: UiGpuTextures::default(),
        sampler,
        linear_sampler,
        item_glint: item_glint::GpuItemGlint::new(
            &render_device,
            &render_queue,
            profile.as_deref(),
        ),
        batches: Arc::from([]),
        screen: default(),
        accepted_revision: None,
        animated: false,
        backdrop_blur: 0.,
        animation_damage: Arc::from([]),
        last_admitted_revision: None,
        last_admitted_publication: Weak::new(),
        index_count: 0,
        uploads: uploads::BufferUploads::default(),
        view_pipelines: std::collections::BTreeMap::new(),
        composite_pipelines: std::collections::BTreeMap::new(),
        world_view_pipelines: std::collections::BTreeMap::new(),
        model_view_pipelines: std::collections::BTreeMap::new(),
    });
}

/// Optional preparation inputs share one system parameter without requiring diagnostics.
type UiPreparationOptions<'w> = (
    Option<Res<'w, UiHandCoverage>>,
    Option<Res<'w, UiGlintSettings>>,
    Option<Res<'w, profile::UiProfile>>,
);

/// Stops drawing a publication and preserves the empty slices across idle frames.
fn clear_publication(gpu: &mut UiGpu) {
    gpu.screen.take();
    gpu.accepted_revision = None;
    if !gpu.batches.is_empty() {
        gpu.batches = Arc::from([]);
    }
    if !gpu.animation_damage.is_empty() {
        gpu.animation_damage = Arc::from([]);
    }
}

/// Admits a publication and updates its shared GPU storage without waiting for readback.
pub(crate) fn prepare_ui_resources(
    scene: Res<UiRenderSceneResource>,
    uploads: crate::upload_staging::FrameUploads,
    mut gpu: ResMut<UiGpu>,
    stats: Res<UiRenderStatsResource>,
    tick: SystemChangeTick,
    (coverage, glint, profile): UiPreparationOptions<'_>,
) {
    let same_device = &gpu.device == uploads.device.wgpu_device();
    let device_valid =
        gpu.device_observation
            .observe(uploads.device.last_changed(), tick.this_run(), same_device);
    if let Some(coverage) = coverage {
        coverage.clear();
    }
    let Some(input) = scene.input.as_ref() else {
        clear_publication(&mut gpu);
        stats.update(|s| {
            s.accepted_revision = None;
            s.draw_calls = 0;
            s.drawn_vertices = 0;
        });
        return;
    };
    if !device_valid {
        clear_publication(&mut gpu);
        record_render_rejection(
            &stats,
            input.revision,
            UiRenderRejectReason::InvalidTextureExtent,
        );
        return;
    }
    // The same revision only needs the viewport, publication identity and residency checks.
    let previous = if gpu.accepted_revision == Some(input.revision) {
        None
    } else {
        gpu.last_admitted_publication.upgrade()
    };
    let resident = gpu.accepted_revision.is_some()
        && previous
            .as_ref()
            .is_some_and(|old| Arc::ptr_eq(&old.textures, &input.textures))
        && gpu.textures.shared_resident(&input.textures);
    let retained_geometry = resident
        && previous
            .as_deref()
            .is_some_and(|old| input.shares_draw_buffers(old));
    let dirty = previous
        .as_ref()
        .filter(|_| {
            resident
                && gpu.vertex_buffer.is_some()
                && (input.indices.is_empty() || gpu.index_buffer.is_some())
        })
        .and_then(|old| scene.dirty_vertices(old));
    let glints = |v: &UiRenderVertex| v.style_flags & render_model::UI_STYLE_GLINT != 0;
    // A single changed digit can re-emit a whole label. Restrict triangle
    // damage, atlas remapping and staging to the actual changed runs.
    let mut edits = Vec::<std::ops::Range<usize>>::new();
    let mut same_glint = dirty.is_some();
    if let Some((ranges, old)) = dirty.zip(previous.as_ref()) {
        for i in ranges.iter().cloned().flatten() {
            let (a, b) = (&old.vertices[i], &input.vertices[i]);
            if a.color == b.color && bytemuck::bytes_of(a) == bytemuck::bytes_of(b) {
                continue;
            }
            same_glint &= glints(a) == glints(b);
            if let Some(last) = edits.last_mut()
                && last.end == i
            {
                last.end += 1;
            } else {
                edits.push(i..i + 1);
            }
        }
    }
    let dirty = dirty.map(|_| edits.as_slice());
    let animated =
        if gpu.accepted_revision == Some(input.revision) || retained_geometry || same_glint {
            gpu.animated
        } else {
            input.vertices.iter().any(glints)
        };
    let started = gpu.started;
    let UiGpu {
        viewport_uploads,
        viewport_buffer,
        ..
    } = &mut *gpu;
    viewport_uploads.upload(
        input.viewport_size,
        glint.as_deref().copied().unwrap_or_default(),
        animated,
        || started.elapsed().as_secs_f32(),
        |uniform| {
            #[cfg(feature = "tracy")]
            let _span =
                bevy::log::info_span!("ui.viewport_write", bytes = size_of::<UiViewportUniform>())
                    .entered();
            uploads.write(&*viewport_buffer, 0, bytemuck::bytes_of(uniform));
            if let Some(profile) = profile.as_deref() {
                profile.record_upload(
                    profile::UploadKind::Viewport,
                    size_of::<UiViewportUniform>() as u64,
                );
            }
        },
    );
    if let Some(previous) = gpu.last_admitted_revision {
        let reason = if input.revision < previous {
            Some(UiRenderRejectReason::StaleRevision {
                current: previous,
                rejected: input.revision,
            })
        } else if input.revision == previous
            && !std::ptr::eq(gpu.last_admitted_publication.as_ptr(), Arc::as_ptr(input))
        {
            Some(UiRenderRejectReason::RevisionConflict {
                revision: input.revision,
            })
        } else {
            None
        };
        if let Some(reason) = reason {
            clear_publication(&mut gpu);
            record_render_rejection(&stats, input.revision, reason);
            return;
        }
    }
    if gpu.accepted_revision == Some(input.revision) {
        if (!input.vertices.is_empty() && gpu.vertex_buffer.is_none())
            || (!input.indices.is_empty() && gpu.index_buffer.is_none())
        {
            clear_publication(&mut gpu);
            record_render_rejection(
                &stats,
                input.revision,
                UiRenderRejectReason::InvalidTextureExtent,
            );
            return;
        }
        if gpu.textures.shared_resident(&input.textures) {
            return;
        }
    }
    // A verified patch can re-emit the same glyphs. With identical poses the admitted
    // endpoints already prove the resident geometry and bindings need no work.
    if dirty.is_some_and(<[_]>::is_empty)
        && previous
            .as_ref()
            .is_some_and(|old| Arc::ptr_eq(&old.models, &input.models))
    {
        gpu.accepted_revision = Some(input.revision);
        gpu.last_admitted_revision = Some(input.revision);
        gpu.last_admitted_publication = Arc::downgrade(input);
        gpu.uploads.patch = None;
        stats.update(|stats| {
            stats.accepted_revision = Some(input.revision);
            stats.uploaded_vertices = 0;
            stats.uploaded_indices = 0;
            stats.rejected_revision = None;
            stats.rejected_reason = None;
        });
        return;
    }
    if retained_geometry {
        let prepared = input
            .validate_update(previous.as_deref().expect("retained publication"))
            .and_then(|()| {
                gpu.models
                    .prepare(&input.models, &uploads, profile.as_deref())
            });
        match prepared {
            Ok(replaced) => {
                if replaced {
                    gpu.textures.invalidate_bindings();
                }
                if gpu.animated && !input.models.is_empty() {
                    gpu.screen.take();
                    super::damage::update_model_animation_damage(
                        input,
                        Arc::make_mut(&mut gpu.animation_damage),
                    );
                }
                gpu.accepted_revision = Some(input.revision);
                gpu.last_admitted_revision = Some(input.revision);
                gpu.last_admitted_publication = Arc::downgrade(input);
                stats.update(|stats| {
                    stats.accepted_revision = Some(input.revision);
                    stats.uploaded_vertices = 0;
                    stats.uploaded_indices = 0;
                    stats.rejected_revision = None;
                    stats.rejected_reason = None;
                });
            }
            Err(reason) => {
                clear_publication(&mut gpu);
                record_render_rejection(&stats, input.revision, reason);
            }
        }
        return;
    }
    if dirty.is_none()
        && let Err(reason) = input.validate()
    {
        clear_publication(&mut gpu);
        record_render_rejection(&stats, input.revision, reason);
        return;
    }
    if !resident
        && let Err(reason) = gpu.textures.prepare(
            &input.textures,
            &uploads.device,
            &uploads.queue,
            profile.as_deref(),
            started.elapsed(),
        )
        && !matches!(reason, UiRenderRejectReason::TextureAllocationFailed { .. })
    {
        clear_publication(&mut gpu);
        record_render_rejection(&stats, input.revision, reason);
        return;
    }

    let patch = dirty
        .zip(previous.as_ref())
        .map(|(ranges, old)| gpu.uploads.touches.patch(old, input, ranges));
    let patched = dirty.filter(|ranges| {
        let gpu = &mut *gpu;
        match &patch {
            Some(patch) if patch.glyph_uv => gpu.textures.fonts.patch_resident_glyphs(
                input,
                ranges,
                &gpu.uploads.touches.glyph_triangles,
            ),
            Some(_) => gpu.textures.fonts.patch_vertices(input, ranges),
            None => false,
        }
    });
    let patch = patch.filter(|_| patched.is_some());
    if patched.is_none()
        && let Err(reason) = gpu.textures.prepare_fonts(
            input,
            &uploads.device,
            &uploads.queue,
            profile.as_deref(),
            started.elapsed(),
        )
        && !matches!(reason, UiRenderRejectReason::TextureAllocationFailed { .. })
    {
        clear_publication(&mut gpu);
        record_render_rejection(&stats, input.revision, reason);
        return;
    }

    let recount = dirty.is_none();
    let patched = patched.is_some().then_some(edits);
    let upload = match prepare_geometry(&mut gpu, input, &uploads, profile.as_deref(), patched) {
        Ok(upload) => upload,
        Err(reason) => {
            // A replacement or queued write may have changed either arena before failure.
            gpu.uploads.invalidate();
            clear_publication(&mut gpu);
            record_render_rejection(&stats, input.revision, reason);
            return;
        }
    };
    match gpu
        .models
        .prepare(&input.models, &uploads, profile.as_deref())
    {
        Ok(true) => gpu.textures.invalidate_bindings(),
        Ok(false) => {}
        Err(reason) => {
            clear_publication(&mut gpu);
            record_render_rejection(&stats, input.revision, reason);
            return;
        }
    }
    gpu.viewport_size = input.viewport_size;

    if patch.as_ref().is_none_or(|patch| patch.glint) || animated != gpu.animated {
        gpu.screen.take();
        gpu.animation_damage = super::damage::animated_batches(input).into();
    } else if animated && !input.models.is_empty() {
        gpu.screen.take();
        super::damage::update_model_animation_damage(
            input,
            Arc::make_mut(&mut gpu.animation_damage),
        );
    }
    // Checked patches share batches and resident pages. Binding replacements
    // invalidate the resolved plan separately during bind-group preparation.
    if !Arc::ptr_eq(&gpu.batches, &input.batches) {
        gpu.batches = Arc::clone(&input.batches);
    }
    gpu.animated = animated;
    gpu.index_count = input.indices.len();
    gpu.accepted_revision = Some(input.revision);
    gpu.last_admitted_revision = Some(input.revision);
    if patch.as_ref().is_none_or(|patch| patch.backdrop) {
        gpu.backdrop_blur = super::backdrop_levels::maximum(input);
    }
    gpu.uploads.patch = patch;
    gpu.last_admitted_publication = Arc::downgrade(input);
    let draw_calls =
        recount.then(|| draw_count(&input.batches, input.textures.resident_plan().locations()));
    stats.update(|stats| {
        stats.accepted_revision = Some(input.revision);
        stats.uploaded_vertices = upload.vertices.iter().map(|span| span.len() as u32).sum();
        stats.uploaded_indices = upload.indices.iter().map(|span| span.len() as u32).sum();
        if let Some(count) = draw_calls {
            stats.draw_calls = count as u32;
        }
        stats.drawn_vertices = input.vertices.len() as u32;
        stats.vertex_arena_capacity = gpu.vertex_capacity as u32;
        stats.index_arena_capacity = gpu.index_capacity as u32;
        stats.per_node_gpu_allocations = 0;
        stats.retained_gpu_bytes = retained_gpu_bytes(
            gpu.vertex_capacity,
            gpu.index_capacity,
            gpu.textures.bytes + gpu.item_glint.bytes + gpu.models.bytes(),
        );
        stats.rejected_revision = None;
        stats.rejected_reason = None;
    });
}

/// Checks arena growth and staging before committing the publication's resident geometry.
fn prepare_geometry(
    gpu: &mut UiGpu,
    input: &UiRenderInput,
    uploads: &crate::upload_staging::FrameUploads<'_>,
    profile: Option<&profile::UiProfile>,
    patched: Option<Vec<std::ops::Range<usize>>>,
) -> Result<uploads::UploadPlan, UiRenderRejectReason> {
    let fresh_vertices = gpu.vertex_capacity < input.vertices.len();
    let fresh_indices = gpu.index_capacity < input.indices.len();
    if fresh_vertices {
        let capacity = arena_capacity(input.vertices.len(), MAX_UI_VERTICES);
        #[cfg(feature = "tracy")]
        let _span = bevy::log::info_span!(
            "ui.vertex_allocate",
            bytes = arena_bytes(capacity, size_of::<FontAtlasVertex>())
        )
        .entered();
        gpu.vertex_buffer = Some(
            crate::gpu_allocation::buffer(
                &uploads.device,
                &BufferDescriptor {
                    label: Some("shared bounded UI vertex arena"),
                    size: arena_bytes(capacity, size_of::<FontAtlasVertex>()),
                    usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                },
            )
            .ok_or(UiRenderRejectReason::GeometryAllocationFailed {
                bytes: arena_bytes(capacity, size_of::<FontAtlasVertex>()),
            })?,
        );
        gpu.vertex_capacity = capacity;
        gpu.vertex_arena_id = gpu.vertex_arena_id.saturating_add(1);
    }
    if fresh_indices {
        let capacity = arena_capacity(input.indices.len(), MAX_UI_INDICES);
        #[cfg(feature = "tracy")]
        let _span = bevy::log::info_span!(
            "ui.index_allocate",
            bytes = arena_bytes(capacity, size_of::<u32>())
        )
        .entered();
        gpu.index_buffer = Some(
            crate::gpu_allocation::buffer(
                &uploads.device,
                &BufferDescriptor {
                    label: Some("shared bounded UI index arena"),
                    size: arena_bytes(capacity, size_of::<u32>()),
                    usage: BufferUsages::INDEX | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                },
            )
            .ok_or(UiRenderRejectReason::GeometryAllocationFailed {
                bytes: arena_bytes(capacity, size_of::<u32>()),
            })?,
        );
        gpu.index_capacity = capacity;
        gpu.index_arena_id = gpu.index_arena_id.saturating_add(1);
    }
    let full = patched.is_none();
    let (upload, vertices) = if let Some(ranges) = patched {
        (
            uploads::UploadPlan {
                vertices: ranges,
                indices: Vec::new(),
            },
            &gpu.textures.fonts.previous_vertices,
        )
    } else {
        (
            gpu.uploads
                .plan(input, &gpu.textures.fonts, fresh_vertices, fresh_indices),
            &gpu.textures.fonts.vertices,
        )
    };
    for (buffer, spans, data, stride, label, _index) in [
        (
            gpu.vertex_buffer.as_ref(),
            &upload.vertices,
            bytemuck::cast_slice::<_, u8>(vertices),
            size_of::<FontAtlasVertex>(),
            "UI vertex upload",
            0usize,
        ),
        (
            gpu.index_buffer.as_ref(),
            &upload.indices,
            bytemuck::cast_slice::<_, u8>(&input.indices),
            size_of::<u32>(),
            "UI index upload",
            1usize,
        ),
    ] {
        if spans.is_empty() {
            continue;
        }
        let buffer = buffer.expect("allocated geometry buffer");
        let bytes = spans.iter().map(|span| span.len() * stride).sum::<usize>() as u64;
        #[cfg(feature = "tracy")]
        let _span = if _index == 0 {
            bevy::log::info_span!(
                "ui.vertex_write",
                revision = input.revision,
                vertices = bytes / stride as u64,
                bytes
            )
        } else {
            bevy::log::info_span!(
                "ui.index_write",
                revision = input.revision,
                indices = bytes / stride as u64,
                bytes
            )
        }
        .entered();
        crate::gpu_allocation::checked(&uploads.device, label, bytes, || {
            uploads.write_generated(spans.len(), |index| {
                let span = &spans[index];
                let range = span.start * stride..span.end * stride;
                (buffer, range.start as u64, &data[range])
            });
        })
        .ok_or(UiRenderRejectReason::GeometryAllocationFailed { bytes })?;
        if let Some(profile) = profile {
            for span in spans {
                profile.record_upload(profile::UploadKind::Geometry, (span.len() * stride) as u64);
            }
        }
        #[cfg(test)]
        {
            gpu.geometry_writes[_index] += spans.len();
        }
    }
    if full {
        gpu.uploads.commit(input);
        gpu.textures.fonts.commit_vertices();
    }
    Ok(upload)
}

/// Counts rejected publications without discarding the admission watermark.
fn record_render_rejection(stats: &UiRenderStats, revision: u64, reason: UiRenderRejectReason) {
    static REJECTIONS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let count = REJECTIONS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    if count.is_power_of_two() {
        bevy::log::warn!(count, revision, ?reason, "UI frame rejected");
    }
    stats.update(|stats| {
        stats.accepted_revision = None;
        stats.draw_calls = 0;
        stats.drawn_vertices = 0;
        stats.rejected_revision = Some(revision);
        stats.rejected_reason = Some(reason);
        stats.rejection_count = stats.rejection_count.saturating_add(1);
    });
}

/// Bounds arena growth to the shared vertex or index limit.
pub(super) fn arena_capacity(required: usize, limit: usize) -> usize {
    if required == 0 {
        return 0;
    }
    required
        .checked_next_power_of_two()
        .unwrap_or(limit)
        .min(limit)
}

/// Keeps empty buffer descriptors nonzero with a bounded byte conversion.
fn arena_bytes(capacity: usize, stride: usize) -> u64 {
    u64::try_from(capacity.saturating_mul(stride).max(4)).expect("bounded UI arena byte count")
}

/// Counts shared vertex, index, texture and viewport buffer storage.
pub(super) fn retained_gpu_bytes(vertices: usize, indices: usize, texture_bytes: usize) -> u64 {
    let bytes = vertices
        .saturating_mul(size_of::<FontAtlasVertex>())
        .saturating_add(indices.saturating_mul(size_of::<u32>()))
        .saturating_add(texture_bytes)
        .saturating_add(size_of::<UiViewportUniform>());
    bytes as u64
}
