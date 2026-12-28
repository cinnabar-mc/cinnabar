//! Per-face terrain bindings for fence posts and their connection variants.

use super::{Builder, MaterialKeys, legacy::TextureBindings};
use assets::{BlockFace, NetworkIdMode, material_keys::BlockTextureSource};

impl Builder<'_> {
    /// Resolves all six faces together so a missing tile keeps the original fence intact.
    pub(super) fn rebind_fence(
        &mut self,
        keys: &MaterialKeys,
        bindings: &TextureBindings,
        source: &BlockTextureSource,
    ) {
        let Some(base) = self.base_assets else { return };
        let block = base.resolve(NetworkIdMode::Sequential, source.visual);
        let names = BlockFace::ALL
            .map(|face| bindings.texture(&source.name, &source.binding_name, face as usize, false));
        if names.iter().any(Option::is_none)
            || BlockFace::ALL.iter().all(|&face| {
                keys.material_source(block.face(face).material_id())
                    .is_some_and(|source| Some(source.key.as_ref()) == names[face as usize])
            })
        {
            return;
        }
        let checkpoint = self.texture_checkpoint();
        let faces = BlockFace::ALL.map(|face| {
            let id = block.face(face).material_id();
            let material = base.material(id);
            let variant = keys.material_source(id).map_or(0, |source| source.variant);
            self.terrain_material(
                Some(keys),
                names[face as usize]?,
                variant,
                (material.flags, material.ao_exponent),
            )
        });
        if faces.iter().all(Option::is_some) {
            self.overlay.face_overrides.push((source.visual, faces));
        } else {
            self.rollback_textures(checkpoint);
        }
    }

    /// Copies the entire connection group. Other fence types can share the original templates.
    pub(super) fn copy_retextured_fences(&mut self) {
        let Some(base) = self.base_assets else { return };
        for &(visual, faces) in &self.overlay.face_overrides {
            let Some(head) = base
                .resolve(NetworkIdMode::Sequential, visual)
                .model_template()
            else {
                continue;
            };
            let templates = base.model_templates();
            if !matches!(
                templates[head as usize].flags,
                assets::MODEL_TEMPLATE_FLAG_FENCE_WOOD | assets::MODEL_TEMPLATE_FLAG_FENCE_NETHER
            ) {
                continue;
            }
            let Some(span) = assets::model_template_span(templates, head) else {
                continue;
            };
            let copy = self.overlay.model_templates.len() as u32;
            for part in &templates[head as usize..][..span as usize] {
                self.overlay.model_templates.push(assets::ModelTemplate {
                    quad_start: self.overlay.model_quads.len() as u32,
                    ..*part
                });
                let quads =
                    &base.model_quads()[part.quad_start as usize..][..part.quad_count as usize];
                self.overlay.model_quads.extend(quads.iter().map(|quad| {
                    let id = quad.flags & assets::MODEL_QUAD_FLAG_FACE_MASK;
                    let face = BlockFace::ALL
                        .into_iter()
                        .find(|face| face.model_quad_face_id() == id)
                        .unwrap_or(BlockFace::South);
                    assets::ModelQuad {
                        material: faces[face as usize].expect("complete fence binding"),
                        ..*quad
                    }
                }));
            }
            self.overlay.template_overrides.push((visual, copy));
        }
    }
}
