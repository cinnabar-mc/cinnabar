use super::*;

/// Per-view pipeline, frustum-culled draws and bind group, rebuilt only when inputs change.
#[derive(Component)]
pub(crate) struct FarTerrainView {
    pub(in crate::far_terrain) pipeline: CachedRenderPipelineId,
    pub(in crate::far_terrain) visible: Vec<FarDraw>,
    pub(in crate::far_terrain) bind_group: Option<(BindGroupKey, BindGroup)>,
}

impl FarTerrainView {
    /// Drops the draws and the bind group, which would otherwise keep released storage alive.
    pub(in crate::far_terrain) fn release(&mut self) {
        self.visible.clear();
        self.bind_group = None;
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

/// Culls tiles to each view's frustum and keeps its pipeline and bind group current. Shader
/// pack cameras whose pack draws terrain get no tiles: the pack shows its own sky and fog
/// beyond its terrain.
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
    let fading = !gpu.tile_handoffs.is_empty() || !gpu.column_handoffs.is_empty();
    for (entity, view, msaa, scene, state) in &mut views {
        let steady = gpu.pipeline(&cache, scene.format(), msaa.samples(), false);
        // An uncompiled transition variant must never drop the pass: steady still covers.
        let pipeline = Some(gpu.pipeline(&cache, scene.format(), msaa.samples(), true))
            .filter(|id| fading && cache.get_render_pipeline(*id).is_some())
            .unwrap_or(steady);
        let mut state = match state {
            Some(state) => state,
            None => {
                commands.entity(entity).insert(FarTerrainView {
                    pipeline,
                    visible: Vec::new(),
                    bind_group: None,
                });
                continue;
            }
        };
        state.pipeline = pipeline;
        let clip_from_world = view
            .clip_from_world
            .unwrap_or_else(|| view.clip_from_view * view.world_from_view.to_matrix().inverse());
        let frustum = Frustum(bevy::shape::ViewFrustum::from_clip_from_world(
            &clip_from_world,
        ));
        state.visible.clear();
        if pack.replaces(entity, |drawn| drawn.terrain) {
            continue;
        }
        state.visible.extend(
            gpu.draws
                .iter()
                .filter(|draw| {
                    frustum.intersects_obb(&draw.bounds, &Affine3A::IDENTITY, true, false)
                })
                .cloned(),
        );
        if state.visible.is_empty()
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
