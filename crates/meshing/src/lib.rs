//! Pure CPU geometry construction for chunks, liquids, biomes, and clouds.

pub mod biome;
pub mod biome_lattice;
mod chunk;
mod classifier;
pub mod occlusion;
mod output_memory;
pub use output_memory::{MeshOutputBounds, mesh_output_byte_len};
pub mod cloud;
pub mod cloud_viewport;
pub mod color;
mod connectivity;
mod contributors;
mod cube_layout;
pub mod lighting;
pub mod liquid;
mod markers;
pub use markers::PackedTerrainMarker;
mod overlays;
pub use overlays::{
    CellOverlay, MODEL_TURN_X_MASK, MODEL_TURN_X_SHIFT, MODEL_TURN_Y_MASK, overlay_model_turn,
    turn_model_position,
};
mod palette_bits;
mod publication;
mod render_settings;
mod scratch;
pub use render_settings::MeshRenderSettings;
pub use scratch::MeshScratch;
pub mod surface;
mod types;

const SIDE: usize = world::SUB_CHUNK_SIDE;

pub use biome::{
    BIOME_NEIGHBOUR_SLOT_COUNT, BiomeBlendSample, ChunkBiomeTintIdentity,
    MAX_PACKED_BIOME_RECORD_WORDS, PackedBiomeRecord, biome_neighbour_index, biome_volume_index,
};
pub use chunk::build::{
    MeshOptions, mesh_sub_chunk, mesh_sub_chunk_in_neighbourhood,
    mesh_sub_chunk_in_neighbourhood_with_lighting, mesh_sub_chunk_in_neighbourhood_with_options,
    mesh_sub_chunk_in_neighbourhood_with_scratch, mesh_sub_chunk_with_lighting,
    mesh_with_lazy_tint,
};
pub use classifier::BlockClassifier;
pub use cloud::{
    CLOUD_CELL_BLOCKS, CLOUD_MASK_SIZE, CLOUD_THICKNESS_BLOCKS, CLOUD_TOP_Y, CLOUD_UNDERSIDE_Y,
    CLOUD_WORLD_PERIOD, CloudFace, CloudMeshError, MAX_CLOUD_QUADS, cloud_face_shade,
};
pub use color::debug_color;
pub use contributors::{
    ContributorResolver, ResolvedContributors, mesh_inputs::block_changes_preserve_meshes,
};
pub use cube_layout::{
    CubeQuadLayout, FaceMask, facing_cell, is_single_sided_opaque, sub_chunk_facing_faces,
};
pub use lighting::{
    FULL_BRIGHT_BLOCK_LIGHT, FULL_BRIGHT_SKY_LIGHT, FullBrightLightSampler, MeshLightSample,
    MeshLightSampler, QuadGeometry, TemplateContributor, bake_cube_face_lighting_with_sampler,
    bake_quad_lighting, bake_quad_lighting_with_sampler, bake_template_lighting,
    bake_template_lighting_for_contributor, bake_template_lighting_with_sampler,
    mesh_dependency_mask,
};
pub use liquid::{CameraMedium, LiquidLevel, sample_camera_medium};
pub use publication::{CHUNK_PUBLICATION_ORIGIN_BYTES, chunk_publication_byte_len};
pub use types::{
    ChunkMesh, ChunkMeshStreamError, ChunkMeshStreams, DiagnosticGeometryCount,
    DiagnosticGeometrySummary, Face, FaceConnectivity, LIGHT_SAMPLE_DARKNESS_SHIFT,
    LIGHT_SAMPLE_SHADE_FACE_SHIFT, MAX_DIAGNOSTIC_IDENTITIES_PER_MESH,
    MODEL_REF_FLAG_RANDOM_OFFSET, Neighbourhood, PackedLiquidQuad, PackedModelDrawRef,
    PackedModelRef, PackedQuad, PackedQuadLighting,
};
