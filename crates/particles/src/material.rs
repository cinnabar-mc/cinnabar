//! Particle materials, including those resource packs declare in `materials/particles.material`.

use std::collections::HashMap;

use assets::entity::material::EntityMaterialBlendFactor as Factor;
use serde_json::{Value, json};

/// The pack file particle materials are read from.
pub const PARTICLE_MATERIAL_PATH: &str = "materials/particles.material";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Material {
    /// Unblended, cut out by the sprite's alpha.
    Alpha,
    Blend,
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

const fn pair(source: Factor, destination: Factor) -> ParticleBlend {
    ParticleBlend {
        source,
        destination,
    }
}

const ALPHA_BLEND: ParticleBlend = pair(Factor::SourceAlpha, Factor::OneMinusSrcAlpha);
const ADDITIVE: ParticleBlend = pair(Factor::SourceAlpha, Factor::One);

/// The only factor pairs Bedrock blends particles with.
pub(crate) const SUPPORTED_BLENDS: [ParticleBlend; 8] = [
    pair(Factor::One, Factor::Zero),
    ALPHA_BLEND,
    pair(Factor::One, Factor::OneMinusSrcAlpha),
    pair(Factor::OneMinusDestColor, Factor::OneMinusSrcColor),
    pair(Factor::One, Factor::One),
    ADDITIVE,
    pair(Factor::DestColor, Factor::Zero),
    pair(Factor::DestColor, Factor::SourceColor),
];

/// The inherited fields that decide how a material draws.
#[derive(Clone, Copy)]
struct Inherited {
    blending: bool,
    blend: ParticleBlend,
}

const ROOT: Inherited = Inherited {
    blending: false,
    blend: ALPHA_BLEND,
};

impl Inherited {
    /// Applies one declaration over its parent.
    fn declare(self, fields: &Value) -> Self {
        let factor = |key: &str| fields[key].as_str().and_then(Factor::from_name);
        Self {
            blending: blends(fields, self.blending),
            blend: ParticleBlend {
                source: factor("blendSrc").unwrap_or(self.blend.source),
                destination: factor("blendDst").unwrap_or(self.blend.destination),
            },
        }
    }

    fn material(self) -> Material {
        match self.blend {
            _ if !self.blending => Material::Alpha,
            // Bedrock turns blending off here but keeps the particle translucent.
            blend if !SUPPORTED_BLENDS.contains(&blend) => {
                Material::Custom(pair(Factor::One, Factor::Zero))
            }
            ALPHA_BLEND => Material::Blend,
            ADDITIVE => Material::Add,
            blend => Material::Custom(blend),
        }
    }
}

/// Whether a declaration blends when its parent does if `inherited`. `states` replaces the
/// inherited list; without it `+states` adds and `-states` removes. Legacy files only add.
fn blends(fields: &Value, inherited: bool) -> bool {
    let holds = |key: &str| {
        let list = fields.get(key).filter(|list| !list.is_null())?;
        Some(
            list.as_array()
                .is_some_and(|list| list.iter().any(|value| value == "Blending")),
        )
    };
    let own = holds("states");
    if fields["version"] == LEGACY {
        return inherited || own == Some(true);
    }
    own.unwrap_or_else(|| {
        (inherited || holds("+states") == Some(true)) && holds("-states") != Some(true)
    })
}

const VERSION_1: &str = "1.0.0";
const LEGACY: &str = "0.0.0";

/// The stock materials' drawing fields. Every pack's file merges over them.
fn stock() -> Value {
    json!({"materials": {
        "version": VERSION_1,
        "particles_base": {},
        "particles_opaque:particles_base": {},
        "particles_alpha:particles_base": {},
        "particles_effects:particles_alpha": {},
        "particles_random_test": {},
        "particles_blend:particles_base": {"+states": ["Blending"]},
        "particles_add:particles_blend": {"blendSrc": "SourceAlpha", "blendDst": "One"},
    }})
}

/// One file's declarations, each stamped with the file's version. Only a file holding nothing
/// but a version 1 `materials` object is version 1; any other is legacy, declaring at its root.
fn declarations(file: Value) -> Value {
    let Value::Object(mut root) = file else {
        return Value::Null;
    };
    let mut version = LEGACY;
    if root.len() == 1
        && root
            .get("materials")
            .is_some_and(|materials| materials["version"] == VERSION_1)
        && let Some(Value::Object(materials)) = root.remove("materials")
    {
        root = materials;
        version = VERSION_1;
    }
    root.retain(|_, fields| {
        let Some(fields) = fields.as_object_mut() else {
            return false;
        };
        fields.insert("version".into(), version.into());
        true
    });
    Value::Object(root)
}

/// Merges an upper pack's document over a lower one's, field by field. Keys match up to their
/// first `:`, so an upper declaration's parent wins and the last of several matching lower keys
/// supplies the inherited fields. A longer lower list keeps its extra entries.
fn merge(lower: Value, upper: &mut Value) {
    fn prefix(key: &str) -> &str {
        key.split_once(':').map_or(key, |(prefix, _)| prefix)
    }
    match (lower, upper) {
        (Value::Object(lower), Value::Object(upper)) => {
            let mut targets: HashMap<String, String> = upper
                .keys()
                .rev()
                .map(|key| (prefix(key).to_owned(), key.clone()))
                .collect();
            let mut inherited = HashMap::new();
            for (key, value) in lower {
                let target = targets.entry(prefix(&key).to_owned()).or_insert_with(|| {
                    upper.insert(key.clone(), Value::Null);
                    key.clone()
                });
                inherited.insert(target.clone(), value);
            }
            for (target, value) in inherited {
                merge(value, &mut upper[target.as_str()]);
            }
        }
        (Value::Array(lower), Value::Array(upper)) => {
            let own = upper.len();
            upper.extend(lower.into_iter().skip(own));
        }
        (lower, upper) if upper.is_null() => *upper = lower,
        _ => {}
    }
}

/// The materials the stock file and the active packs declare, by name.
#[derive(Debug)]
pub struct ParticleMaterials {
    declared: HashMap<Box<str>, Material>,
}

impl Default for ParticleMaterials {
    /// The stock materials alone.
    fn default() -> Self {
        Self::from_files([])
    }
}

impl ParticleMaterials {
    /// Resolves the packs' material files, given from the lowest pack up.
    pub fn from_files(files: impl IntoIterator<Item = Value>) -> Self {
        let mut merged = Value::Null;
        for file in std::iter::once(stock()).chain(files) {
            let mut file = declarations(file);
            merge(merged, &mut file);
            merged = file;
        }
        // Resolving down from the root never reaches a cycle or an undeclared parent's children.
        let mut children: HashMap<&str, Vec<(&str, &Value)>> = HashMap::new();
        for (target, fields) in merged.as_object().into_iter().flatten() {
            let (name, parent) = target.rsplit_once(':').unwrap_or((target.as_str(), ""));
            children.entry(parent).or_default().push((name, fields));
        }
        let mut declared: HashMap<Box<str>, Material> = HashMap::new();
        let mut pending = vec![("", ROOT)];
        while let Some((parent, inherited)) = pending.pop() {
            for (name, fields) in children.remove(parent).into_iter().flatten() {
                let inherited = inherited.declare(fields);
                declared.insert(name.into(), inherited.material());
                pending.push((name, inherited));
            }
        }
        Self { declared }
    }

    /// The material an effect names; an undeclared name is classified by its text.
    pub(crate) fn resolve(&self, name: &str) -> Material {
        self.declared
            .get(name)
            .copied()
            .unwrap_or_else(|| native(name))
    }
}

fn native(name: &str) -> Material {
    if name.contains("blend") {
        Material::Blend
    } else if name.contains("add") && !name.contains("opaque") {
        Material::Add
    } else {
        Material::Alpha
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Resolves version 1 packs, lowest first.
    fn materials<const N: usize>(packs: [Value; N]) -> ParticleMaterials {
        ParticleMaterials::from_files(packs.map(|mut pack| {
            pack["version"] = VERSION_1.into();
            json!({"materials": pack})
        }))
    }

    fn custom(source: Factor, destination: Factor) -> Material {
        Material::Custom(pair(source, destination))
    }

    #[test]
    fn stock_and_undeclared_names_keep_their_material() {
        let none = ParticleMaterials::default();
        for (name, material) in [
            ("particles_base", Material::Alpha),
            ("particles_opaque", Material::Alpha),
            ("particles_alpha", Material::Alpha),
            ("particles_effects", Material::Alpha),
            ("particles_blend", Material::Blend),
            ("particles_add", Material::Add),
            ("my_additive", Material::Add),
            ("my_opaque_additive", Material::Alpha),
            ("", Material::Alpha),
        ] {
            assert_eq!(none.resolve(name), material, "{name}");
        }
    }

    #[test]
    fn declared_factors_apply_through_their_parents() {
        let declared = materials([json!({
            "tint:particles_blend": {"blendSrc": "DestColor", "blendDst": "SourceColor"},
            "tint_child:tint": {"blendDst": "Zero"},
            "glow:particles_blend": {"blendSrc": "SourceAlpha", "blendDst": "One"},
            "plain:particles_blend": {},
            "cutout:particles_alpha": {"blendSrc": "One"},
            "loop:loop": {"blendSrc": "One"},
        })]);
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

    /// Other pairs replace the scene's colour in the translucent pass, which writes no depth.
    #[test]
    fn only_supported_factor_pairs_blend() {
        let glow = |blend: ParticleBlend| {
            materials([json!({"glow_add:particles_add": {
                "blendSrc": blend.source.name(),
                "blendDst": blend.destination.name(),
            }})])
            .resolve("glow_add")
        };
        for blend in SUPPORTED_BLENDS {
            let expected = match blend {
                ALPHA_BLEND => Material::Blend,
                ADDITIVE => Material::Add,
                blend => Material::Custom(blend),
            };
            assert_eq!(glow(blend), expected);
        }
        for (source, destination) in [
            (Factor::SourceAlpha, Factor::Zero),
            (Factor::DestColor, Factor::One),
            (Factor::DestAlpha, Factor::One),
            (Factor::Zero, Factor::One),
        ] {
            let blend = pair(source, destination);
            assert_eq!(glow(blend), custom(Factor::One, Factor::Zero), "{blend:?}");
        }
    }

    #[test]
    fn long_parent_chains_reach_their_root() {
        let mut pack = json!({"link0:particles_add": {}});
        for link in 1..40 {
            pack[format!("link{link}:link{}", link - 1)] = json!({});
        }
        assert_eq!(materials([pack]).resolve("link39"), Material::Add);
    }

    #[test]
    fn a_namespaced_name_splits_from_its_parent_at_the_last_colon() {
        let declared = materials([json!({"foo:bar:particles_add": {}})]);
        assert_eq!(declared.resolve("foo:bar"), Material::Add);
    }

    /// The upper pack's parent and fields win, and the lower pack's other fields stay.
    #[test]
    fn a_later_pack_merges_into_a_declaration() {
        let declared = materials([
            json!({
                "x:particles_blend": {"blendSrc": "DestColor", "blendDst": "Zero"},
                "y:particles_base": {"states": ["DisableCulling", "Blending"]},
                "z:particles_base": {"+states": ["Blending"]},
            }),
            json!({
                "x:particles_add": {"blendDst": "SourceColor"},
                "y:particles_base": {"states": ["DisableDepthWrite"]},
                "z:particles_base": {"-states": ["Blending"]},
                "particles_add:particles_blend": {"blendSrc": "One"},
            }),
        ]);
        assert_eq!(
            declared.resolve("x"),
            custom(Factor::DestColor, Factor::SourceColor)
        );
        assert_eq!(declared.resolve("y"), Material::Blend);
        assert_eq!(declared.resolve("z"), Material::Alpha);
        assert_eq!(
            declared.resolve("particles_add"),
            custom(Factor::One, Factor::One)
        );

        let reparented = materials([
            json!({"x:particles_blend": {"blendSrc": "One"}}),
            json!({"x:particles_add": {}}),
        ]);
        assert_eq!(reparented.resolve("x"), custom(Factor::One, Factor::One));
    }

    /// Only the first segment of a name identifies it across packs.
    #[test]
    fn packs_match_names_up_to_the_first_colon() {
        let lower = json!({
            "foo:bar:particles_add": {"blendSrc": "One"},
            "foo:baz:particles_add": {"blendSrc": "DestColor", "blendDst": "Zero"},
        });
        let alone = materials([lower.clone()]);
        assert_eq!(alone.resolve("foo:bar"), custom(Factor::One, Factor::One));
        assert_eq!(
            alone.resolve("foo:baz"),
            custom(Factor::DestColor, Factor::Zero)
        );

        let stacked = materials([lower, json!({"other:particles_add": {}})]);
        assert_eq!(
            stacked.resolve("foo:bar"),
            custom(Factor::DestColor, Factor::Zero)
        );
        assert_eq!(stacked.resolve("foo:baz"), Material::Alpha);
    }

    #[test]
    fn states_replace_or_remove_inherited_blending() {
        let declared = materials([json!({
            "add_removed:particles_add": {"-states": ["Blending"]},
            "add_emptied:particles_add": {"states": []},
            "blend_replaced:particles_blend": {"states": ["DisableCulling"]},
            "restored:add_removed": {"+states": ["Blending"]},
            "kept:particles_add": {"states": ["Blending"], "-states": ["Blending"]},
        })]);
        for (name, material) in [
            ("add_removed", Material::Alpha),
            ("add_emptied", Material::Alpha),
            ("blend_replaced", Material::Alpha),
            ("restored", Material::Add),
            ("kept", Material::Add),
        ] {
            assert_eq!(declared.resolve(name), material, "{name}");
        }
    }

    /// A file without the version 1 wrapper declares at its root, where lists only add.
    #[test]
    fn legacy_files_only_add_states() {
        let declared = ParticleMaterials::from_files([json!({
            "emptied:particles_blend": {"states": []},
            "removed:particles_blend": {"-states": ["Blending"]},
            "added:particles_base": {"states": ["Blending"]},
        })]);
        for name in ["emptied", "removed", "added"] {
            assert_eq!(declared.resolve(name), Material::Blend, "{name}");
        }
    }

    /// Unblended particles are cutouts whether or not their material defines `ALPHA_TEST`.
    #[test]
    fn redeclared_stock_names_keep_their_material() {
        let declared = materials([json!({
            "particles_base": {"msaaSupport": "Both"},
            "particles_opaque:particles_base": {"+defines": ["ENABLE_FOG"]},
            "particles_alpha:particles_base": {"+defines": ["ALPHA_TEST", "ENABLE_FOG"]},
            "particles_blend:particles_base": {"+states": ["Blending", "DisableCulling"]},
            "particles_add:particles_blend": {},
            "solid:particles_opaque": {},
        })]);
        for (name, material) in [
            ("particles_opaque", Material::Alpha),
            ("particles_alpha", Material::Alpha),
            ("particles_blend", Material::Blend),
            ("particles_add", Material::Add),
            ("solid", Material::Alpha),
        ] {
            assert_eq!(declared.resolve(name), material, "{name}");
        }
    }
}
