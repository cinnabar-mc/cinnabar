//! Particle materials, including those resource packs declare in `materials/particles.material`.

use std::collections::HashMap;

use assets::entity::material::EntityMaterialBlendFactor as Factor;
use serde_json::Value;

/// The pack file particle materials are read from.
pub const PARTICLE_MATERIAL_PATH: &str = "materials/particles.material";

/// Longest parent chain followed; a longer or cyclic one keeps its last reached parent.
const MAX_PARENTS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Material {
    Alpha,
    Blend,
    Opaque,
    Add,
    /// Blended with factors a resource pack chose.
    Custom(ParticleBlend),
}

/// How a pack-declared material combines a particle with the scene behind it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ParticleBlend {
    pub source: Factor,
    pub destination: Factor,
}

const ALPHA_BLEND: ParticleBlend = ParticleBlend {
    source: Factor::SourceAlpha,
    destination: Factor::OneMinusSrcAlpha,
};
const ADDITIVE: ParticleBlend = ParticleBlend {
    source: Factor::SourceAlpha,
    destination: Factor::One,
};

#[derive(Debug, Default)]
struct Declaration {
    parent: Option<Box<str>>,
    source: Option<Factor>,
    destination: Option<Factor>,
    blending: bool,
}

/// Materials declared by the active packs, by name.
#[derive(Debug, Default)]
pub struct ParticleMaterials {
    declared: HashMap<Box<str>, Declaration>,
}

impl ParticleMaterials {
    /// Reads one pack's material file; its names replace those of the packs read before it.
    pub fn insert(&mut self, file: &Value) {
        let Some(materials) = file["materials"].as_object() else {
            return;
        };
        for (target, fields) in materials {
            let Some(fields) = fields.as_object() else {
                continue;
            };
            let (name, parent) = match target.split_once(':') {
                Some((name, parent)) => (name, Some(parent.into())),
                None => (target.as_str(), None),
            };
            let factor = |key: &str| fields.get(key)?.as_str().and_then(Factor::from_name);
            let blending = ["states", "+states"].iter().any(|key| {
                fields
                    .get(*key)
                    .and_then(Value::as_array)
                    .is_some_and(|states| {
                        states
                            .iter()
                            .any(|state| state.as_str() == Some("Blending"))
                    })
            });
            self.declared.insert(
                name.into(),
                Declaration {
                    parent,
                    source: factor("blendSrc"),
                    destination: factor("blendDst"),
                    blending,
                },
            );
        }
    }

    /// The material an effect names, following declared parents to a native one.
    pub(crate) fn resolve(&self, name: &str) -> Material {
        let (mut source, mut destination, mut blending) = (None, None, false);
        let mut base = name;
        for _ in 0..MAX_PARENTS {
            let Some(declared) = self.declared.get(base) else {
                break;
            };
            source = source.or(declared.source);
            destination = destination.or(declared.destination);
            blending |= declared.blending;
            match declared.parent.as_deref() {
                Some(parent) if parent != base => base = parent,
                _ => break,
            }
        }
        let native = native(base);
        let inherited = match native {
            Material::Add => ADDITIVE,
            Material::Alpha | Material::Opaque if !blending => return native,
            _ => ALPHA_BLEND,
        };
        match (ParticleBlend {
            source: source.unwrap_or(inherited.source),
            destination: destination.unwrap_or(inherited.destination),
        }) {
            ALPHA_BLEND => Material::Blend,
            ADDITIVE => Material::Add,
            blend => Material::Custom(blend),
        }
    }
}

fn native(name: &str) -> Material {
    if name.contains("blend") {
        Material::Blend
    } else if name.contains("opaque") {
        Material::Opaque
    } else if name.contains("add") {
        Material::Add
    } else {
        Material::Alpha
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn materials(json: &str) -> ParticleMaterials {
        let mut materials = ParticleMaterials::default();
        materials.insert(&serde_json::from_str(json).unwrap());
        materials
    }

    #[test]
    fn undeclared_names_keep_their_native_material() {
        let none = ParticleMaterials::default();
        assert_eq!(none.resolve("particles_alpha"), Material::Alpha);
        assert_eq!(none.resolve("particles_blend"), Material::Blend);
        assert_eq!(none.resolve("particles_add"), Material::Add);
        assert_eq!(none.resolve("particles_opaque"), Material::Opaque);
        assert_eq!(none.resolve(""), Material::Alpha);
    }

    #[test]
    fn declared_factors_apply_through_their_parents() {
        let declared = materials(
            r#"{"materials": {"version": "1.0.0",
                "tint:particles_blend": {"blendSrc": "DestColor", "blendDst": "SourceColor"},
                "tint_child:tint": {"blendDst": "Zero"},
                "glow:particles_blend": {"blendSrc": "SourceAlpha", "blendDst": "One"},
                "plain:particles_blend": {},
                "cutout:particles_alpha": {"blendSrc": "One"},
                "loop:loop": {"blendSrc": "One"}}}"#,
        );
        let custom = |source, destination| {
            Material::Custom(ParticleBlend {
                source,
                destination,
            })
        };
        assert_eq!(
            declared.resolve("tint"),
            custom(Factor::DestColor, Factor::SourceColor)
        );
        assert_eq!(
            declared.resolve("tint_child"),
            custom(Factor::DestColor, Factor::Zero)
        );
        assert_eq!(declared.resolve("glow"), Material::Add);
        assert_eq!(declared.resolve("plain"), Material::Blend);
        assert_eq!(declared.resolve("cutout"), Material::Alpha);
        assert_eq!(declared.resolve("loop"), Material::Alpha);
    }

    #[test]
    fn a_later_pack_replaces_a_declaration() {
        let mut declared =
            materials(r#"{"materials": {"x:particles_blend": {"blendDst": "Zero"}}}"#);
        declared.insert(&serde_json::json!({"materials": {"x:particles_add": {}}}));
        assert_eq!(declared.resolve("x"), Material::Add);
    }
}
