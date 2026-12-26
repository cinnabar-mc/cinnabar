use super::*;

/// Frustum-culled draws sharing one pipeline.
pub(in crate::far_terrain) struct FarBatch {
    pub(in crate::far_terrain) pipeline: CachedRenderPipelineId,
    pub(in crate::far_terrain) draws: Vec<FarDraw>,
}

impl FarBatch {
    pub(super) const fn new(pipeline: CachedRenderPipelineId) -> Self {
        Self {
            pipeline,
            draws: Vec::new(),
        }
    }
}

/// Per-view draws by pipeline and their bind group, rebuilt only when inputs change.
#[derive(Component)]
pub(crate) struct FarTerrainView {
    pub(in crate::far_terrain) solid: FarBatch,
    pub(in crate::far_terrain) steady: FarBatch,
    /// Tiles whose depth rank needs fragment depth.
    pub(in crate::far_terrain) handoff: FarBatch,
    /// Water, ice and glass of the tiles above, farthest first.
    pub(in crate::far_terrain) translucent: FarBatch,
    /// Whether `translucent` blends encoded colour.
    pub(in crate::far_terrain) gamma: bool,
    pub(in crate::far_terrain) bind_group: Option<(BindGroupKey, BindGroup)>,
}

impl FarTerrainView {
    /// Drops the draws and the bind group, which would otherwise keep released storage alive.
    pub(in crate::far_terrain) fn release(&mut self) {
        self.clear_draws();
        self.bind_group = None;
    }

    fn clear_draws(&mut self) {
        self.solid.draws.clear();
        self.steady.draws.clear();
        self.handoff.draws.clear();
        self.translucent.draws.clear();
    }

    pub(in crate::far_terrain) fn is_empty(&self) -> bool {
        self.solid.draws.is_empty() && self.steady.draws.is_empty() && self.handoff.draws.is_empty()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::far_terrain) struct BindGroupKey {
    pub(super) view_uniforms: BufferId,
    pub(super) quads: BufferId,
    pub(super) records: BufferId,
    pub(super) colours: TextureViewId,
    pub(super) mask: BufferId,
}

type FarViews<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static ExtractedView,
        &'static Msaa,
        &'static crate::scene_target::SceneTarget,
        Option<&'static mut FarTerrainView>,
    ),
    With<Camera3d>,
>;

/// Culls tiles to each view's frustum and keeps its pipelines and bind group current. Cameras
/// of a shader pack that did not opt in get no tiles: the pack shows its own sky and fog beyond
/// its terrain.
pub(crate) fn prepare_far_terrain_views(
    mut commands: Commands,
    device: Res<RenderDevice>,
    cache: Res<PipelineCache>,
    view_uniforms: Res<ViewUniforms>,
    mut gpu: ResMut<FarTerrainGpu>,
    mut views: FarViews,
    pack: render_scene::shaderpack::ShaderPackDrawnViews,
) {
    // With nothing to draw no pipeline is compiled and no bind group is made.
    if gpu.draws.is_empty() {
        for (.., state) in &mut views {
            if let Some(mut state) = state {
                state.release();
            }
        }
        return;
    }
    let (Some(uniforms), Some(binding)) = (
        view_uniforms.uniforms.buffer(),
        view_uniforms.uniforms.binding(),
    ) else {
        return;
    };
    let key = BindGroupKey {
        view_uniforms: uniforms.id(),
        quads: gpu.quads.id(),
        records: gpu.records.id(),
        colours: gpu.colours_view.id(),
        mask: gpu.mask.id(),
    };
    for (entity, view, msaa, scene, state) in &mut views {
        let gamma = FarPass::blends_gamma(scene.format(), *msaa);
        let [solid, steady, handoff, translucent] = [
            FarPass::Solid,
            FarPass::Steady,
            FarPass::Fading,
            FarPass::Translucent { gamma },
        ]
        .map(|pass| gpu.pipeline(&cache, scene.format(), msaa.samples(), pass));
        let mut state = match state {
            Some(state) => state,
            None => {
                commands.entity(entity).insert(FarTerrainView {
                    solid: FarBatch::new(solid),
                    steady: FarBatch::new(steady),
                    handoff: FarBatch::new(handoff),
                    translucent: FarBatch::new(translucent),
                    gamma,
                    bind_group: None,
                });
                continue;
            }
        };
        let state = &mut *state;
        state.solid.pipeline = solid;
        state.steady.pipeline = steady;
        state.handoff.pipeline = handoff;
        state.translucent.pipeline = translucent;
        state.gamma = gamma;
        let clip_from_world = view
            .clip_from_world
            .unwrap_or_else(|| view.clip_from_view * view.world_from_view.to_matrix().inverse());
        let frustum = Frustum(bevy::shape::ViewFrustum::from_clip_from_world(
            &clip_from_world,
        ));
        state.clear_draws();
        if pack.replaces(entity, |drawn| drawn.far_terrain) {
            continue;
        }
        // An uncompiled transition variant must never drop a tile: steady still covers.
        let compiled = cache.get_render_pipeline(handoff).is_some();
        gpu.batch_draws(
            |draw| frustum.intersects_obb(&draw.bounds, &Affine3A::IDENTITY, true, false),
            &mut state.steady.draws,
            compiled.then_some(&mut state.handoff.draws),
        );
        FarTerrainGpu::batch_translucent(
            state.steady.draws.iter().chain(&state.handoff.draws),
            view.world_from_view.translation(),
            &mut state.translucent.draws,
        );
        // The translucent queue keeps its own tie order. Until both variants compile,
        // overlapping handoffs must retain their original fallback order.
        if compiled && cache.get_render_pipeline(solid).is_some() {
            gpu.split_solid(
                &mut state.steady.draws,
                &mut state.solid.draws,
                view.world_from_view.translation(),
            );
        }
        if state.is_empty()
            || state
                .bind_group
                .as_ref()
                .is_some_and(|(known, _)| *known == key)
        {
            continue;
        }
        let group = device.create_bind_group(
            "far terrain bind group",
            &cache.get_bind_group_layout(&gpu.layout),
            &[
                BindGroupEntry {
                    binding: 0,
                    resource: binding.clone(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: gpu.quads.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: gpu.records.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::TextureView(&gpu.colours_view),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: gpu.mask.as_entire_binding(),
                },
            ],
        );
        state.bind_group = Some((key, group));
    }
}

impl FarTerrainGpu {
    /// Only settled tiles with no fragment coverage test can use the early-depth pipeline.
    pub(super) fn split_solid(
        &self,
        steady: &mut Vec<FarDraw>,
        solid: &mut Vec<FarDraw>,
        eye: Vec3,
    ) {
        steady.retain(|draw| {
            if self.resident.get(&draw.key).is_some_and(|r| r.settled)
                && vertex_mask_suffices(draw.key, self.applied_mask.as_deref())
            {
                solid.push(draw.clone());
                false
            } else {
                true
            }
        });
        let distance = |draw: &FarDraw| {
            let [x, z] = draw.key.origin().map(|v| v as f32);
            let width = draw.key.width_blocks() as f32;
            let dx = (x - eye.x).max(eye.x - (x + width)).max(0.0);
            let dz = (z - eye.z).max(eye.z - (z + width)).max(0.0);
            (dx * dx + dz * dz).to_bits()
        };
        solid.sort_unstable_by_key(|draw| (distance(draw), draw.key));
    }
}

/// Finest quads are masked in the vertex shader. Allow a border for interpolated edge pixels.
pub(super) fn vertex_mask_suffices(key: TileKey, mask: Option<&NearMask>) -> bool {
    if key.level == 0 {
        return true;
    }
    let Some(mask) = mask else {
        return false;
    };
    let column = far_terrain::COLUMN_SIDE as i32;
    let width = key.width_blocks() / column;
    key.origin()
        .into_iter()
        .zip(mask.origin())
        .any(|(block, low)| {
            let start = block.div_euclid(column);
            start + width < low || start > low + mask.side() as i32
        })
}
