//! Compiles server-defined block visuals into an overlay on the vanilla carrier, without Bevy.

mod blocks;
mod compiler;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;

#[cfg(any(test, feature = "test-support"))]
pub use compiler::compile_block_overlay;
pub use compiler::{
    CarriedBlock, CompiledBlockOverlay, OverlayGaps, SharedTextures, compile_block_item_overlay,
    compile_block_overlay_with_textures,
};
