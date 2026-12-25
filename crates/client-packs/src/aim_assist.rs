//! Aim-assist highlight art that packs may override.

use render_scene::AimAssistTexture;
use std::sync::Arc;

/// Pack paths in the order `render_scene::AimAssistHighlight::texture` indexes them: block, actor.
pub const AIM_ASSIST_TEXTURES: [&str; 2] = [
    "textures/ui/aimassist_block_highlight",
    "textures/ui/aimassist_entity_highlight",
];

/// Pack decoding happens on the preparation worker and records exact texture dependencies.
pub fn prepare_pack_textures(
    view: &resource_pack::LayeredPackView,
) -> [Option<Arc<AimAssistTexture>>; 2] {
    AIM_ASSIST_TEXTURES.map(|name| {
        let texture = pack_runtime::pack_textures::decode_pack_texture(view, name)?;
        AimAssistTexture::new([texture.width, texture.height], texture.rgba8.into()).map(Arc::new)
    })
}
