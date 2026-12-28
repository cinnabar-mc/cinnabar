//! The live world a session plays and the facts its adapters read from it.
#![forbid(unsafe_code)]

pub mod block_ray_cache;
mod camera;
pub mod colliders;
pub mod digger_registry;
pub mod interaction_authority;
mod live_world;
#[cfg(any(target_os = "ios", test))]
pub mod resume;
pub mod visibility;

pub use camera::{bedrock_camera_rotation, camera_sub_chunk_key, server_view_rotation};
pub use live_world::{
    ClientWorld, ConnectionFacts, FatalError, TransferNotice, WorldSession, WorldStreamFramePoll,
    record_fatal_error, synchronize_biome_tints, world_stream_fatal_message,
};

#[cfg(test)]
#[global_allocator]
static ALLOCATOR: test_alloc::CountingAllocator = test_alloc::CountingAllocator;
