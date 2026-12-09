//! Material-instance selection and the compact flags each selected instance produces.

use assets::{
    MATERIAL_FLAG_BIRCH_FOLIAGE, MATERIAL_FLAG_DISABLE_AO, MATERIAL_FLAG_DISABLE_FACE_DIMMING,
    MATERIAL_FLAG_DRY_FOLIAGE, MATERIAL_FLAG_EVERGREEN_FOLIAGE, MATERIAL_FLAG_FOLIAGE_TINT,
    MATERIAL_FLAG_GRASS_TINT, MATERIAL_FLAG_ISOTROPIC, MATERIAL_FLAG_WATER_TINT, Material,
    TextureRef,
};
use pack_compiler::block_geometry::FACE_NAMES;
use protocol::CustomVisualComponents;

use super::{Builder, DIAGNOSTIC_MATERIAL};

impl Builder<'_> {
    /// Returns the face's material id, coverage flags and sidedness; diagnostic fallback keeps
    /// the selected instance's sidedness.
    pub(super) fn face_material(
        &mut self,
        components: &CustomVisualComponents,
        face: &str,
        instance: Option<&str>,
        uv_flags: u32,
    ) -> (u32, u32, bool) {
        let Some(chosen) = material_instance(components, face, instance) else {
            return (DIAGNOSTIC_MATERIAL, 0, false);
        };
        let two_sided = chosen.render_method.two_sided();
        let mut flags = assets::compiled::block_render_method_flags(chosen.render_method);
        let alpha_flags = flags;
        let tint = tint_flags(chosen.tint_method.as_deref());
        flags |= uv_flags | tint;
        // Alpha-masked tint weights the tint by texture alpha on an opaque face.
        if chosen.alpha_masked_tint() && tint != 0 {
            flags |= assets::MATERIAL_FLAG_OVERLAY_MASK;
        }
        let ao_exponent = match ao_exponent(chosen.ambient_occlusion) {
            Some(exponent) => exponent,
            // The shader cannot raise AO to a non-finite power; draw the default exponent.
            None => {
                self.gaps.approximated_materials += 1;
                assets::compiled::DEFAULT_AO_EXPONENT
            }
        };
        if ao_exponent == 0.0 {
            flags |= MATERIAL_FLAG_DISABLE_AO;
        }
        let ao_exponent = ao_exponent.to_bits();
        if !chosen.face_dimming() {
            flags |= MATERIAL_FLAG_DISABLE_FACE_DIMMING;
        }
        if chosen.isotropic() {
            flags |= MATERIAL_FLAG_ISOTROPIC;
        }
        let texture = chosen.texture.to_string();
        // Enabled variations select a weighted positional texture per block, as vanilla terrain.
        if chosen.texture_variations()
            && self
                .catalog
                .choices(&texture, 0)
                .is_some_and(|choices| choices.len() > 1)
        {
            return match self.terrain_material(self.base_keys, &texture, 0, (flags, ao_exponent)) {
                Some(material) => (material, alpha_flags, two_sided),
                None => (DIAGNOSTIC_MATERIAL, 0, two_sided),
            };
        }
        let masks = self.face_masks(&chosen.name);
        if let Some(&material) = self
            .materials
            .get(&(texture.clone(), flags, ao_exponent, masks))
        {
            return (material, alpha_flags, two_sided);
        }
        if !self.can_admit_materials(1) {
            return (DIAGNOSTIC_MATERIAL, 0, two_sided);
        }
        let Some(slot) = self.texture_slot(&texture) else {
            return (DIAGNOSTIC_MATERIAL, 0, two_sided);
        };
        let material = self.overlay.materials.len() as u32;
        self.overlay.materials.push(Material {
            texture: TextureRef::new(slot.page, slot.layer).expect("bounded layer"),
            flags,
            animation: slot.animation,
            glow_mask: masks[0],
            emissive_mask: masks[1],
            mask_strength: masks[2],
            ao_exponent,
            ..assets::Material::unvaried()
        });
        self.materials
            .insert((texture, flags, ao_exponent, masks), material);
        (material, alpha_flags, two_sided)
    }

    /// Raw glow and emissive mask references and strength bits that bindings give material
    /// instance `name` in the current state; an unresolvable mask texture is left out.
    fn face_masks(&mut self, name: &str) -> [u32; 3] {
        let Some(masks) = self.state_masks.for_instance(name).cloned() else {
            return [assets::NO_MASK, assets::NO_MASK, 0];
        };
        let mut reference = |key: Option<&str>| self.mask_reference(key);
        [
            reference(masks.glow.as_deref()),
            reference(masks.emissive.as_deref()),
            masks.strength.to_bits(),
        ]
    }
}

/// The exponent a material instance's `ambient_occlusion` draws with: the network float
/// unchanged, as Bedrock carries it, with 0 drawing faces unshaded. `None` for non-finite values,
/// which no exponent draws.
fn ao_exponent(exponent: f32) -> Option<f32> {
    exponent.is_finite().then_some(exponent)
}

/// Resolves a face's material instance: an explicit geometry name, then the face, then `side`
/// for horizontal faces, then `*`.
fn material_instance<'c>(
    components: &'c CustomVisualComponents,
    face: &str,
    instance: Option<&str>,
) -> Option<&'c protocol::CustomMaterialInstance> {
    let materials = components.materials.as_deref()?;
    let horizontal = !matches!(face, "up" | "down");
    instance
        .into_iter()
        .chain(std::iter::once(face))
        .chain(horizontal.then_some("side"))
        .chain(std::iter::once("*"))
        .find_map(|name| {
            materials
                .iter()
                .find(|material| material.name.as_ref() == name)
        })
}

/// Whether both faces of the built-in cross resolve to a render method drawn from both sides.
pub(super) fn cross_two_sided(components: &CustomVisualComponents) -> bool {
    ["north", "south"].iter().all(|face| {
        material_instance(components, face, Some("cross"))
            .is_some_and(|material| material.render_method.two_sided())
    })
}

/// Whether any face of a full cube resolves to a blending render method.
pub(super) fn cube_blends(components: &CustomVisualComponents) -> bool {
    FACE_NAMES.iter().any(|face| {
        material_instance(components, face, None)
            .is_some_and(|material| material.render_method.blends())
    })
}

/// Biome tint of a material instance's `tint_method`; unknown methods do not tint.
fn tint_flags(method: Option<&str>) -> u32 {
    match method {
        Some("default_foliage") => MATERIAL_FLAG_FOLIAGE_TINT,
        Some("birch_foliage") => MATERIAL_FLAG_FOLIAGE_TINT | MATERIAL_FLAG_BIRCH_FOLIAGE,
        Some("evergreen_foliage") => MATERIAL_FLAG_FOLIAGE_TINT | MATERIAL_FLAG_EVERGREEN_FOLIAGE,
        Some("dry_foliage") => MATERIAL_FLAG_FOLIAGE_TINT | MATERIAL_FLAG_DRY_FOLIAGE,
        Some("grass") => MATERIAL_FLAG_GRASS_TINT,
        Some("water") => MATERIAL_FLAG_WATER_TINT,
        _ => 0,
    }
}
