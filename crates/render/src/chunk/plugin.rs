use crate::chunk::gpu::graphics_metadata::{
    GraphicsMetadataPublication, GraphicsMetadataPublicationState,
    configure_graphics_metadata_publication, publish_graphics_runtime_metadata,
};
use crate::chunk::*;
use crate::chunk::{
    draw::{queue_chunks, queue_transparent_chunks},
    extract::install_chunk_extraction,
    pipeline::{
        batches::{
            RetainedTerrainBatches, prepare_chunk_indirect_batches, track_terrain_batch_changes,
        },
        install_chunk_commands,
    },
};
use bevy::render::GpuResourceAppExt;
use render_scene::RuntimeStageProfiler;
use render_scene::{
    ChunkAnimationClock, ChunkBiomeTints, ChunkRenderApplySet, ChunkRenderQueue,
    ChunkTextureAssets, ChunkTextureReload, ChunkUploadAcknowledgements, ChunkUploadBudget,
    ModelWitnessEvidence, ModelWitnessRequest, ModelWorkloadMetrics, PresentedFrameGate,
    TransparentSortMetrics, TransparentWitnessEvidence, TransparentWitnessRequest,
    VisibilityDiagnostics, VisibilityDiagnosticsInput,
};

pub(crate) mod publication_schedule;
use publication_schedule::{ChunkPublicationStage, configure_chunk_publication};

#[derive(Resource, Default)]
pub(in crate::chunk) struct ChunkEntities(pub(in crate::chunk) HashMap<SubChunkKey, Entity>);

/// Installs the capped main-world queue and the vertex-pulled Camera3d chunk
/// draw path. The renderer adds non-mesh items to Bevy's built-in opaque
/// phase, sharing its depth attachment without allocating a `Mesh` or
/// `StandardMaterial` per sub-chunk.
#[derive(Debug, Clone, Copy, Default)]
pub struct ChunkRenderPlugin {
    pub(in crate::chunk) upload_budget: ChunkUploadBudget,
}

impl ChunkRenderPlugin {
    #[must_use]
    pub const fn new(max_uploads_per_frame: usize) -> Self {
        Self {
            upload_budget: ChunkUploadBudget::new(
                max_uploads_per_frame,
                DEFAULT_RENDER_QUEUE_BYTES,
            ),
        }
    }

    #[must_use]
    pub const fn with_budget(upload_budget: ChunkUploadBudget) -> Self {
        Self { upload_budget }
    }
}

impl Plugin for ChunkRenderPlugin {
    fn build(&self, app: &mut App) {
        install_atmosphere(app);
        app.init_resource::<render_scene::ChunkOcclusionCulling>()
            .add_plugins(bevy::render::extract_resource::ExtractResourcePlugin::<
                render_scene::ChunkOcclusionCulling,
            >::default());
        app.init_resource::<render_scene::chunk::capacity::ChunkArenaCapacityHint>()
            .init_resource::<ChunkRenderQueue>()
            .init_resource::<crate::dropped_item_render::terrain_items::ImmediateTerrainMeshPublications>()
            .init_resource::<ChunkUploadAcknowledgements>()
            .init_resource::<ChunkGpuRemovalQueue>()
            .init_resource::<PresentedFrameGate>()
            .init_resource::<VisibilityDiagnosticsInput>()
            .init_resource::<VisibilityDiagnostics>()
            .init_resource::<ChunkEntities>()
            .init_resource::<ChunkTextureAssets>()
            .init_resource::<ChunkAnimationClock>()
            .init_resource::<ChunkBiomeTints>()
            .init_resource::<TransparentSortMetrics>()
            .init_resource::<ModelWorkloadMetrics>()
            .init_resource::<TransparentWitnessRequest>()
            .init_resource::<TransparentWitnessEvidence>()
            .init_resource::<ModelWitnessRequest>()
            .init_resource::<ModelWitnessEvidence>()
            .insert_resource(self.upload_budget)
            .add_systems(
                Update,
                (
                    apply_chunk_render_queue.in_set(ChunkRenderApplySet),
                    update_chunk_animation_clock,
                ),
            );
        super::visibility::install(app);
        super::markers::install(app);

        if app.get_sub_app(RenderApp).is_none() {
            return;
        }

        app.init_resource::<ChunkTextureReload>();
        install_chunk_extraction(app);
        crate::upload_staging::install_terrain(app);

        crate::upload_staging::install(app);
        load_shaders(app);

        let acknowledgements = app
            .world()
            .resource::<ChunkUploadAcknowledgements>()
            .clone();
        let presented_frame_gate = app.world().resource::<PresentedFrameGate>().clone();
        let transparent_sort_metrics = app.world().resource::<TransparentSortMetrics>().clone();
        let model_workload_metrics = app.world().resource::<ModelWorkloadMetrics>().clone();
        let visibility_diagnostics = app.world().resource::<VisibilityDiagnostics>().clone();
        let runtime_stage_profiler = app.world().get_resource::<RuntimeStageProfiler>().cloned();
        let transparent_witness_evidence =
            app.world().resource::<TransparentWitnessEvidence>().clone();

        crate::pipeline_warmup::register::<ChunkPipeline>(app);
        crate::pipeline_warmup::register_pending::<ChunkGpuTextureAssets>(app);
        let render_app = app.sub_app_mut(RenderApp);
        crate::device_poll::install(render_app);
        render_app
            .init_resource::<super::coverage::TerrainCoverage>()
            .insert_resource(self.upload_budget)
            .insert_resource(acknowledgements)
            .insert_resource(presented_frame_gate)
            .insert_resource(transparent_sort_metrics)
            .insert_resource(model_workload_metrics)
            .insert_resource(visibility_diagnostics)
            .insert_resource(transparent_witness_evidence)
            .init_gpu_resource::<ChunkPipeline>()
            .init_resource::<super::gpu::compact::CompactTerrain>()
            .init_resource::<GraphicsMetadataPublicationState>()
            .init_resource::<crate::dropped_item_render::terrain_items::TerrainItemMeshGenerations>(
            )
            .init_resource::<ChunkGpuUploadStats>()
            .init_resource::<GpuUpdateFairness>()
            .init_resource::<ChunkGpuTextureAssets>()
            .init_resource::<ChunkGpuBiomeTints>()
            .init_resource::<ChunkTextureUploadStats>()
            .init_resource::<pipeline::solid::ChunkSolidIndirectBatches>()
            .init_resource::<ChunkIndirectBatches>()
            .init_resource::<ChunkModelIndirectBatches>()
            .init_resource::<ChunkDepthLiquidIndirectBatches>()
            .init_resource::<RetainedTerrainBatches>()
            .init_resource::<ActiveFrameProbe>()
            .init_resource::<ActiveVisibilityFrameProbe>()
            .init_resource::<VisibilityCompletionFence>()
            .init_resource::<ExtractedCameraIdentityTracker>()
            .init_resource::<TransparentSortRuntime>()
            .init_resource::<TransparentModelSortRuntime>()
            .init_resource::<TransparentUploadBudget>()
            .init_resource::<TransparentPresentationFence>()
            .init_resource::<TransparentRetirementFence>();
        if let Some(runtime_stage_profiler) = runtime_stage_profiler {
            render_app.insert_resource(runtime_stage_profiler);
            crate::runtime_profile_trace::install_surface_trace(render_app);
        }
        install_chunk_commands(render_app);
        install_visible_transparent_tracking(render_app.world_mut());
        transparent::gamma_pass::install(app);
        let render_app = app.sub_app_mut(RenderApp);
        render_app.edit_schedule(Render, configure_chunk_publication);
        render_app.edit_schedule(Render, configure_graphics_metadata_publication);
        crate::surface_capabilities::install(render_app);
        crate::world_passes::install(render_app);
        render_app
            .add_systems(
                RenderStartup,
                (
                    bevy::render::init_gpu_resource::<super::gpu::tint_cache::TintBakePipeline>
                        .after(bevy::render::init_gpu_resource::<ChunkPipeline>),
                    init_chunk_gpu_arena,
                    init_chunk_gpu_animation_clock,
                    super::gpu::compact::install,
                ),
            )
            .add_systems(
                Render,
                (
                    super::recovery::begin_recovery
                        .in_set(ChunkPublicationStage::CoverageBegin)
                        .before(super::coverage::begin_terrain_coverage),
                    super::recovery::finish_publication
                        .after(crate::upload_staging::UploadGrowth)
                        .after(RenderSystems::PrepareBindGroups)
                        .before(crate::swap_chain::AcquisitionTimers::LateStart)
                        .before(RenderSystems::Render),
                    super::coverage::begin_terrain_coverage
                        .in_set(ChunkPublicationStage::CoverageBegin),
                    super::coverage::publish_terrain_coverage
                        .in_set(ChunkPublicationStage::Coverage),
                    publish_graphics_runtime_metadata.in_set(GraphicsMetadataPublication),
                    track_terrain_batch_changes
                        .in_set(RenderSystems::Queue)
                        .before(queue_chunks),
                    queue_chunks
                        .run_if(opaque_terrain_passes_enabled)
                        .in_set(RenderSystems::Queue),
                    queue_transparent_chunks
                        .in_set(crate::world_passes::WorldPassSystems)
                        .in_set(RenderSystems::Queue),
                    transparent::batching::batch_adjacent_water
                        .in_set(RenderSystems::PhaseSort)
                        .after(crate::transparent_phase::sort),
                    prepare_chunk_texture_assets
                        .in_set(ChunkPublicationStage::Attributes)
                        .run_if(render_scene::startup_work::world_work_allowed),
                    prepare_chunk_animation_clock.in_set(ChunkPublicationStage::Attributes),
                    prepare_chunk_biome_tints
                        .in_set(ChunkPublicationStage::Attributes)
                        .after(prepare_chunk_texture_assets),
                    prepare_gpu_chunks
                        .in_set(ChunkPublicationStage::Geometry)
                        .after(crate::dropped_item_render::terrain_items::TerrainItemSessionSet)
                        .after(prepare_chunk_texture_assets),
                    prepare_transparent_sorts.in_set(ChunkPublicationStage::LiquidSort),
                    track_visible_transparent_chunks
                        .in_set(ChunkPublicationStage::ModelSort)
                        .before(prepare_transparent_model_sorts),
                    prepare_transparent_model_sorts.in_set(ChunkPublicationStage::ModelSort),
                    prepare_chunk_indirect_batches
                        .in_set(RenderSystems::PrepareResources)
                        .after(prepare_gpu_chunks),
                    prepare_chunk_bind_group.in_set(RenderSystems::PrepareBindGroups),
                    submit_presented_frame_probe.in_set(crate::device_poll::FrameSubmissions),
                ),
            );
    }

    fn finish(&self, app: &mut App) {
        install_atmosphere(app);
        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            let _ = render_app.world_mut().try_schedule_scope(
                bevy::render::renderer::RenderGraph,
                |_, schedule| {
                    schedule.add_systems(
                        super::gpu::tint_cache::record_tint_bake
                            .run_if(super::gpu::tint_cache::tint_bake_owed)
                            .after(crate::upload_staging::BufferUploads)
                            .before(bevy::core_pipeline::schedule::camera_driver)
                            .in_set(bevy::render::renderer::RenderGraphSystems::Render),
                    );
                },
            );
        }
        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            transparent::gamma_pass::install_graph(render_app.world_mut());
        }
        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            let device = render_app.world().resource::<RenderDevice>();
            let recovery = super::recovery::TerrainGpuRecovery::new(device);
            render_app.insert_resource(recovery);
        }
        gpu_cull::install(app);
    }
}

/// Startup needs real opaque submissions even while a replacement background covers the world.
fn opaque_terrain_passes_enabled(
    scene: Option<Res<render_scene::PanoramaScene>>,
    diagnostics: Res<VisibilityDiagnosticsInput>,
) -> bool {
    diagnostics.startup_probe_enabled() || render_scene::panorama::world_passes_enabled(scene)
}

/// Registers the native terrain modules and their shared imports in the asset collection.
pub(crate) fn load_shaders(app: &mut App) {
    crate::lighting::install(app);
    const TERRAIN_TABLES: bevy::asset::Handle<bevy::shader::Shader> =
        bevy::asset::uuid_handle!("9740edc2-a972-4501-b23a-f2303206ad4a");
    load_internal_asset!(
        app,
        TERRAIN_TABLES,
        "../terrain_tables.wesl",
        |source, path| { crate::shader_safety::from_wesl(source, path) }
    );
    const CHUNK_RECORDS: bevy::asset::Handle<bevy::shader::Shader> =
        bevy::asset::uuid_handle!("15409134-b00f-453e-bd85-bd7a9536e34d");
    load_internal_asset!(
        app,
        CHUNK_RECORDS,
        "../chunk_records.wesl",
        |source, path| {
            crate::shader_safety::from_wesl(crate::material_shader::source(source), path)
        }
    );
    load_internal_asset!(
        app,
        BIOME_TINT_SHADER_HANDLE,
        "../biome_tint.wesl",
        |source, path| crate::shader_safety::from_wesl(
            crate::material_shader::bind_biome_tables(&meshing::biome_lattice::shader_source(
                source
            )),
            path
        )
    );
    crate::enhanced::load_shader_imports(app);
    load_internal_asset!(
        app,
        CHUNK_BINDINGS_SHADER_HANDLE,
        "../chunk_bindings.wesl",
        |source, path| crate::shader_safety::from_wesl(
            crate::material_shader::source(source),
            path
        )
    );
    load_internal_asset!(app, CHUNK_SHADER_HANDLE, "../chunk.wesl", |source, path| {
        crate::shader_safety::from_wesl(crate::material_shader::source(source), path)
    });
    load_internal_asset!(app, MODEL_SHADER_HANDLE, "../model.wesl", |source, path| {
        crate::shader_safety::from_wesl(crate::material_shader::source(source), path)
    });
    load_internal_asset!(
        app,
        LIQUID_SHADER_HANDLE,
        "../liquid.wesl",
        |source, path| crate::shader_safety::from_wesl(
            crate::material_shader::source(source),
            path
        )
    );
    load_internal_asset!(
        app,
        TINT_BAKE_SHADER_HANDLE,
        "../terrain_tint_bake.wesl",
        |source, path| crate::shader_safety::from_wesl(
            super::gpu::tint_bake_plan::shader_source(source),
            path
        )
    );
    load_internal_asset!(
        app,
        TRANSPARENT_SHADER_HANDLE,
        "../transparent_terrain.wesl",
        |source, path| crate::shader_safety::from_wesl(
            crate::material_shader::source(source),
            path
        )
    );
}
