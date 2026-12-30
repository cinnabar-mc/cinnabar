//! Packed chunk meshing and Bevy rendering for the Bedrock client.
#[cfg(test)]
use crate as render_api;
#[cfg(test)]
#[path = "../tests/it/support/actor_raster.rs"]
mod actor_raster;
mod alpha_coverage;
mod depth_smaa;
#[cfg(any(test, feature = "publication-test-support"))]
#[path = "../tests/it/support/gpu_snapshot.rs"]
mod gpu_snapshot;
pub use depth_smaa::DepthSmaaPlugin;
mod lighting;
mod lightmap_texture;

#[cfg(test)]
mod render_test_support;
#[cfg(test)]
mod shader_test_support;

mod aim_assist;
pub use aim_assist::AimAssistHighlightPlugin;
mod actor;
mod actor_render;
#[cfg(test)]
#[global_allocator]
static ALLOCATOR: test_alloc::CountingAllocator = test_alloc::CountingAllocator;

mod atmosphere_render;
mod block_entity;

mod chunk;

mod cloud_render;
mod deferred_resource;
mod device_poll;
pub mod device_settings;

mod entity_shadow_render;
mod extraction;
pub use entity_shadow_render::EntityShadowRenderPlugin;
mod far_terrain;
pub use far_terrain::FarTerrainRenderPlugin;
mod gpu_allocation;
mod gpu_error_policy;
pub use gpu_error_policy::{GpuFailure, install_error_policy};
mod gpu_timing;
pub use gpu_timing::{DetailedGpuTiming, GpuTimingPlugin};

mod dropped_item_render;
mod frame_boundary;
mod hand_rig_render;
mod held_flipbook;
pub use device_poll::{FrameCompletion, FrameSubmissions, FrameWork};
pub use frame_boundary::{FrameEnd, FrameStart};
#[cfg(not(target_arch = "wasm32"))]
mod input_pacing;
#[cfg(not(target_arch = "wasm32"))]
pub use input_pacing::{
    FramePacing, InputPacingPlugin, ReflexLatency, ReflexRuntime, ReflexStatusSnapshot,
};

mod lightning_render;
mod media;
pub use media::{MediaTexture, MediaUpload};
mod media_screen;

mod material_shader;
#[cfg(test)]
#[path = "material_shader/shader_tests.rs"]
mod material_shader_shader_tests;
#[cfg(test)]
#[path = "material_shader/tests.rs"]
mod material_shader_tests;
mod mod_render;

pub use mod_render::{ModPassLabel, ModRenderPlugin};
pub mod motion_blur;
mod nametag_render;

mod pack_skybox;

mod panorama_render;
mod particle_render;

#[cfg(not(target_arch = "wasm32"))]
mod pipeline_compilation;
mod pipeline_warmup;
#[cfg(not(target_arch = "wasm32"))]
pub use pipeline_compilation::PipelineCompilationPlugin;
#[cfg(test)]
#[path = "pipeline_warmup/app_tests.rs"]
mod pipeline_warmup_app_tests;

mod post_process;
mod present_mode;
pub use post_process::ClientPostProcessPlugin;
mod primitive_shapes;
pub use primitive_shapes::PrimitiveShapesRenderPlugin;
mod render_bounds;
mod render_scale;
mod strict_webgpu;
pub use render_scale::{
    RenderScaleOutput, RenderScaleReserve, RenderScaleSystems, RenderScaleUpscaling,
};

mod runtime_profile_phases;

mod scene_sampling;
mod scene_target;

mod queue_writes;
mod screen_overlay_render;
mod shader_asset;
mod shader_safety;
#[cfg(test)]
#[path = "shader_safety/spirv_tests.rs"]
mod shader_spirv_tests;
pub use self::shaderpack::atlas::{ShaderpackAtlas, ShaderpackAtlasPlugin};
pub use self::shaderpack::geometry::{
    BlockEntityIdFn, CONSTANT_VERTEX_BUFFER, DEFAULT_GEOMETRY_BUDGET_BYTES,
    DRAW_ORIGIN_VERTEX_BUFFER, FRAME_EXPANSION_FACES, GEOMETRY_VERTEX_BUFFER, GeometryCategory,
    IRIS_VERTEX_STRIDE, LIGHTMAP_TEXTURE_MATRIX, ShaderpackBlockIds, ShaderpackGeometry,
    ShaderpackGeometryPlugin, ShaderpackGeometrySettings, TerrainLayout, UNASSIGNED_BLOCK_ID,
    VertexLayoutError, vertex_buffer_layouts,
};
#[cfg(test)]
#[path = "../tests/it/support/shader_source.rs"]
mod shader_source;
mod shaderpack;
pub use self::shaderpack::{ShaderPackRenderPlugin, validate_shader_pack_device};
mod surface_capabilities;
mod surface_lifecycle;
mod swap_chain;
mod transparent_phase;
mod ui_render;
pub use ui_render::presentation::UiFrameContent;
#[cfg(all(test, target_os = "macos"))]
mod upload_allocation_tests;
mod upload_staging;

mod viewmodel_render;
mod world_projection;
pub use world_projection::ExactCameraPositionPlugin;

pub use hand_rig_render::HandRigRenderPlugin;
pub use particle_render::ParticleRenderPlugin;

pub use viewmodel_render::ViewmodelRenderPlugin;

mod weather_render;

use meshing::{
    PackedLiquidQuad, PackedModelDrawRef, PackedModelRef, PackedQuad, PackedQuadLighting,
};

pub use actor::gpu::storage_binding_bytes as actor_storage_binding_bytes;
pub use actor::material::blend_state as actor_material_blend_state;
pub use actor_render::ActorRenderPlugin;
pub use actor_render::bindings::ACTOR_MATERIAL_CLASS_WORDS;
#[cfg(feature = "publication-test-support")]
pub use actor_render::equipment_test_support::{
    EquipmentPreparation, PreparedEquipmentDraw, equipment_pixels,
};
#[cfg(feature = "publication-test-support")]
pub use actor_render::publication_test_support::{
    ActorArtworkBenchmark, PublicationActorPreparation, publication_actor_frame_complete,
    publication_actor_preparation,
};

pub use atmosphere_render::AtmospherePlugin;
pub use block_entity::{BlockEntityRenderPlugin, DRAGON_DEATH_BLEND};

pub use chunk::{
    ChunkRenderPlugin, ChunkTextureUploadStats, DEFAULT_TRANSPARENT_UPLOAD_REFS_PER_FRAME,
    MAX_TRANSPARENT_DRAW_REFS, MAX_TRANSPARENT_VIEWS, PackedTransparentDrawRef,
    TRANSPARENT_REF_BUFFER_BYTES, TRANSPARENT_REF_SLOT_BYTES, TransparentAllocationIdentity,
    TransparentDrawArgs, TransparentOrderedSnapshot, TransparentSortError, TransparentSortJobGate,
    TransparentSortResult, TransparentSortState, TransparentUploadBatch, ViewSortGeneration,
    ViewSortKey, terrain_uploads_complete, validate_transparent_sort_ref_count,
};
#[cfg(feature = "publication-test-support")]
pub use chunk::{
    ChunkVisibilityBenchmark, PublicationRenderTerminalSnapshot, publication_noop_render_plugin,
    publication_render_terminal_snapshot, publication_terrain_draws, settle_publication_noop_frame,
};
pub use chunk::{minimum_vertex_storage_buffers, required_vertex_storage_buffers};

pub use dropped_item_render::DroppedItemRenderPlugin;

pub use panorama_render::PanoramaRenderPlugin;
pub use present_mode::{
    PresentModePolicy, PresentModePolicyPlugin, PresentModePreference, PresentModeRemedy,
    frame_latency_for_vsync, requested_present_mode_kind, resolve_dx12_present_mode_remedy,
    window_present_mode,
};

pub use runtime_profile_phases::install_main_phase_spans;

pub use screen_overlay_render::ScreenOverlayRenderPlugin;
pub use ui_render::UiRenderPlugin;

mod opaque_phase;
pub(crate) use opaque_phase::install_opaque_phase_reset;
mod stars;
pub mod startup_presentation;
#[cfg(test)]
#[path = "startup_presentation/timing_tests.rs"]
mod startup_timing_tests;
mod stock_systems;
pub use stock_systems::StockSystemsPlugin;
mod world_passes;

#[cfg(test)]
mod queue_review_support;

mod runtime_profile_trace;

#[cfg(feature = "publication-test-support")]
pub use actor_render::publication_test_support::{PreparedActorDraw, prepare_actor_test_frame};

#[cfg(target_arch = "wasm32")]
pub mod browser_jobs;
