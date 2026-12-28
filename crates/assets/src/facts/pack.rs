//! Typed pack rules shared by registry validation and cold asset compilation.

use super::rules::BLOCK_POLICY_BYTES;
use crate::{
    Animation, BLOCK_VISUAL_VARIANT_COVERED_GRASS, BLOCK_VISUAL_VARIANT_MATERIAL_MASK,
    BLOCK_VISUAL_VARIANT_NONSEASONAL_LEAF, BLOCK_VISUAL_VARIANT_SEASONAL_LEAF, DIAGNOSTIC_MATERIAL,
    EntityRenderMaterial, Material, ModelQuad, ModelTemplate, NO_ANIMATION,
    SEASONAL_LEAF_DEEP_OFFSET, SEASONAL_LEAF_EXPOSED_OFFSET, SEASONAL_LEAF_MATERIAL_COUNT,
    TextureRef, VisualKind, model_template_parts, whole_sheet_model_template,
};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};

/// Pinned full cubes whose textures come from behavior-pack block definitions.
pub const PINNED_BEHAVIOR_CUBES: [&str; 6] = [
    "minecraft:polished_calcite_bricks",
    "minecraft:polished_calcite",
    "minecraft:snow_bricks",
    "minecraft:chiseled_packed_ice",
    "minecraft:chiseled_soulshale",
    "minecraft:packed_ice_bricks",
];

/// Pinned non-cube visuals that require behavior-pack block definitions.
pub const PINNED_BEHAVIOR_NON_CUBES: [(&str, VisualKind); 2] = [
    ("minecraft:red_shrub", VisualKind::Cross),
    ("minecraft:shelf_mushroom", VisualKind::Model),
];

/// Checks the base texture and flipbook frames of a material in valid carrier tables.
pub fn material_texture_refs<'a>(
    material: Material,
    animations: &[Animation],
    frames: &'a [TextureRef],
) -> impl Iterator<Item = TextureRef> + 'a {
    let frames = if material.animation == NO_ANIMATION {
        &[]
    } else {
        let animation = animations[material.animation as usize];
        &frames[animation.frame_start as usize..][..animation.frame_count as usize]
    };
    std::iter::once(material.texture).chain(frames.iter().copied())
}

/// Yields a material's own ID and each positional alternative in a valid table.
fn material_with_variations(materials: &[Material], id: u32) -> impl Iterator<Item = u32> {
    let material = materials[id as usize];
    std::iter::once(id)
        .chain(material.variation_start..material.variation_start + material.variation_count)
}

/// Checks the sampled textures of a material and all positional alternatives in valid tables.
pub fn uses_invalid_texture(
    materials: &[Material],
    animations: &[Animation],
    frames: &[TextureRef],
    id: u32,
    is_invalid: impl Fn(TextureRef) -> bool,
) -> bool {
    material_with_variations(materials, id).any(|id| {
        id == DIAGNOSTIC_MATERIAL
            || material_texture_refs(materials[id as usize], animations, frames)
                .any(|texture| texture == TextureRef::DIAGNOSTIC || is_invalid(texture))
    })
}

/// Yields the extra materials selected by a valid cube variant during meshing.
pub fn cube_variant_materials(variant: u32) -> impl Iterator<Item = u32> {
    let base = variant & BLOCK_VISUAL_VARIANT_MATERIAL_MASK;
    let ranges = if variant & BLOCK_VISUAL_VARIANT_SEASONAL_LEAF != 0 {
        [base..base + SEASONAL_LEAF_MATERIAL_COUNT, 0..0]
    } else if variant & BLOCK_VISUAL_VARIANT_NONSEASONAL_LEAF != 0 {
        let deep = base + SEASONAL_LEAF_DEEP_OFFSET;
        [
            base..base + SEASONAL_LEAF_EXPOSED_OFFSET,
            deep..deep + SEASONAL_LEAF_EXPOSED_OFFSET,
        ]
    } else if variant & BLOCK_VISUAL_VARIANT_COVERED_GRASS != 0 {
        [base..base + 1, 0..0]
    } else {
        [0..0, 0..0]
    };
    ranges.into_iter().flatten()
}

/// Requires textured quads on the drawn model and its source sheet, if it was repacked.
pub fn model_quads_are_textured(
    templates: &[ModelTemplate],
    quads: &[ModelQuad],
    template: u32,
    is_fallback: impl Fn(u32) -> bool,
) -> bool {
    let whole_sheet = whole_sheet_model_template(templates, template);
    std::iter::once(template)
        .chain((whole_sheet != template).then_some(whole_sheet))
        .all(|template| {
            let Some(parts) = model_template_parts(templates, template) else {
                return false;
            };
            let mut quads = parts
                .iter()
                .flat_map(|part| &quads[part.quad_start as usize..][..part.quad_count as usize])
                .peekable();
            quads.peek().is_some() && !quads.any(|quad| is_fallback(quad.material))
        })
}

macro_rules! domain {
    ($name:ident { $($variant:ident),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
        pub enum $name { $($variant),+ }
        impl $name {
            /// Every contract slot, used to reject an incomplete policy.
            pub const ALL: &[Self] = &[$(Self::$variant),+];
        }
    };
}

domain!(PackTexture {
    Missing,
    PaleMossCarpetSide,
    BambooFenceGate,
    BeaconCore,
    BeaconShell,
    BeeNestSide,
    BeeNestBottom,
    BeeNestTop,
    BeeNestFront,
    BeehiveSide,
    BeehiveTop,
    BeehiveFront,
    ChiseledBookshelfSide,
    ChiseledBookshelfTop,
    ChiseledBookshelfFront,
    CactusSide,
    CactusBottom,
    CactusTop,
    CakeSide,
    CakeBottom,
    CakeTop,
    CakeWest,
    FarmlandSide,
    Farmland,
    GrassSide,
    MyceliumSide,
    ResinClump,
    PowderSnow,
    StrawBed,
    IcicleTop,
    IcicleSide,
    IcicleTip,
    IcicleFrustum,
    IcicleMiddle,
    IcicleBase,
    IcicleTipMerge,
});
domain!(PackBlock {
    RedstoneTorch,
    RedstoneWire,
    UnlitRedstoneTorch,
    Beacon,
    Obsidian,
    Glass,
    GlassPane,
    BeeNest,
    Beehive,
    ChiseledBookshelf,
    Cactus,
    Sunflower,
    Cake,
    Farmland,
    ResinClump,
    Dirt,
    ChorusPlant,
    EndStone,
    SporeBlossom,
    CarvedPumpkin,
    ChorusFlower,
    PointedDripstone,
    Icicle,
    SulfurSpike,
    WeepingVines,
    TwistingVines,
    CobblestoneWall,
    Air,
    Stone,
    HeavyCore,
    Crafter,
    DriedGhast,
    TurtleEgg,
    TripWire,
    SculkSensor,
    CalibratedSculkSensor,
    SculkShrieker,
    BigDripleaf,
    SmallDripleaf,
    StrawBed,
    Observer
});
domain!(TextureSelector {
    Door,
    Flower,
    Sapling,
    Powered,
    FrostedIce,
    Wheat,
    Stem,
    CropStages,
    Torchflower
});

/// How a built-in block's world faces pick its authored face slots.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FaceSlots {
    /// The front on the cardinal face reads south, or east when lit; other sides read north.
    Furnace { lit: bool },
    /// The front on the cardinal face reads south, other sides north and both caps up.
    Pumpkin,
}

/// Selects cardinal face-slot rules, deriving furnace membership from the registry policy.
pub fn face_slots(identifier: &str) -> Option<FaceSlots> {
    match super::block_render_fact(identifier).kind {
        super::BlockRenderKind::Furnace => Some(FaceSlots::Furnace { lit: false }),
        super::BlockRenderKind::LitFurnace => Some(FaceSlots::Furnace { lit: true }),
        _ => match identifier {
            "minecraft:pumpkin" | "minecraft:carved_pumpkin" | "minecraft:lit_pumpkin" => {
                Some(FaceSlots::Pumpkin)
            }
            _ => None,
        },
    }
}

/// A built-in material's declared states and defines, as the generated table records them.
/// Entity material resolution lowers it to a complete definition.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NativeMaterialState {
    /// `ALPHA_TEST` is defined.
    pub alpha_test: bool,
    /// `DisableCulling` is absent.
    pub cull: bool,
    /// `Blending` is present.
    pub blend: bool,
    /// `DisableDepthWrite` is absent.
    pub depth_write: bool,
    /// `USE_EMISSIVE` is defined.
    #[serde(default)]
    pub emissive: bool,
    /// `USE_ONLY_EMISSIVE` is defined.
    #[serde(default)]
    pub only_emissive: bool,
    /// Blending adds to the destination (`One`, `One`).
    #[serde(default)]
    pub additive: bool,
    /// Additive blending weights the source by its alpha (`SourceAlpha`, `One`).
    #[serde(default)]
    pub additive_alpha: bool,
    /// `USE_OVERLAY` is absent.
    #[serde(default)]
    pub disable_overlay: bool,
    /// `depthFunc` is `Always`.
    #[serde(default)]
    pub depth_always: bool,
    /// `depthFunc` is `Equal`.
    #[serde(default)]
    pub depth_equal: bool,
    /// `depthFunc` is `LessEqual`: the layer draws over an earlier one at the same depth.
    #[serde(default)]
    pub depth_less_equal: bool,
    /// `DisableAlphaWrite` is present.
    #[serde(default)]
    pub disable_alpha_write: bool,
    /// `DisableColorWrite` is present.
    #[serde(default)]
    pub disable_color_write: bool,
    /// `MASKED_MULTITEXTURE` is defined.
    #[serde(default)]
    pub masked_multitexture: bool,
}

impl NativeMaterialState {
    /// The complete definition these declared states, defines, comparison and blend factors
    /// resolve to.
    #[must_use]
    pub fn definition(self) -> crate::entity::material::EntityMaterialDefinition {
        use crate::entity::material::{
            EntityMaterialBlendFactor as Factor, EntityMaterialCompare, EntityMaterialDefinition,
            EntityMaterialState as State,
        };
        let states: BTreeSet<_> = [
            (!self.cull, State::DisableCulling),
            (self.blend, State::Blending),
            (!self.depth_write, State::DisableDepthWrite),
            (self.disable_alpha_write, State::DisableAlphaWrite),
            (self.disable_color_write, State::DisableColorWrite),
        ]
        .into_iter()
        .filter_map(|(enabled, state)| enabled.then_some(state))
        .collect();
        let defines: BTreeSet<&str> = [
            (self.alpha_test, "ALPHA_TEST"),
            (self.emissive, "USE_EMISSIVE"),
            (self.only_emissive, "USE_ONLY_EMISSIVE"),
            (!self.disable_overlay, "USE_OVERLAY"),
            (self.masked_multitexture, "MASKED_MULTITEXTURE"),
        ]
        .into_iter()
        .filter_map(|(enabled, define)| enabled.then_some(define))
        .collect();
        let mut definition = EntityMaterialDefinition {
            states: states.into_iter().collect(),
            defines: defines.into_iter().map(Box::from).collect(),
            ..Default::default()
        };
        if self.depth_always {
            definition.depth_func = EntityMaterialCompare::Always;
        } else if self.depth_equal {
            definition.depth_func = EntityMaterialCompare::Equal;
        } else if self.depth_less_equal {
            definition.depth_func = EntityMaterialCompare::LessEqual;
        }
        if self.additive {
            let source = if self.additive_alpha {
                Factor::SourceAlpha
            } else {
                Factor::One
            };
            definition.blend = [source, Factor::One, source, Factor::One];
        }
        definition
    }
}

/// Material used by the missing harness attachables supplied by the compiler.
pub const HARNESS_MATERIAL: &str = "harness";

/// The alpha-tested entity material that compiler-completed bindings draw with.
pub const ALPHA_TEST_MATERIAL: &str = "entity_alphatest";

/// Native material aliases whose names overlap actor and item identifiers.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
pub enum MaterialKind {
    /// A referenced material without an admitted declaration.
    Provisional,
    Actor,
    UnmaskedArmor,
    /// `USE_COLOR_MASK`: texture alpha weights the dye multiplier.
    ColorMask,
    /// `USE_MULTITEXTURE`: three textures draw together.
    Multitexture,
    Dragon,
    DissolveDepth,
    DissolveColor,
}

/// The precedence of a block item over its legacy sprite.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
pub enum ItemVisualKind {
    EmptyHand,
    BlockModel,
    Sprite,
}

/// A pinned mineral's native texture and wire identity.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MineralRule {
    pub network_hash: u32,
    pub identifier: String,
    pub key: String,
    pub path: String,
}

/// The exact blocks.json texture form admitted by a retained cube route.
#[derive(Debug, Deserialize, Eq, PartialEq)]
pub enum AliasCubeSource {
    Scalar(String),
    Pillar([String; 3]),
}

/// Pack-derived names and ordered native selectors with one checked policy owner.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackRules {
    alias_cubes: BTreeMap<String, AliasCubeSource>,
    alias_paths: BTreeMap<String, String>,
    textures: BTreeMap<PackTexture, String>,
    alpha_textures: Vec<PackTexture>,
    blocks: BTreeMap<PackBlock, String>,
    selectors: BTreeMap<String, TextureSelector>,
    variants: BTreeMap<TextureSelector, Vec<String>>,
    mushrooms: BTreeMap<String, String>,
    powered_prefix: String,
    materials: BTreeMap<String, MaterialKind>,
    egg_aliases: BTreeMap<String, String>,
    superseded_eggs: BTreeMap<String, String>,
    pub minerals: Vec<MineralRule>,
    item_visuals: BTreeMap<String, ItemVisualKind>,
    default_item_tints: BTreeMap<String, [u8; 3]>,
    empty_hand: PackBlock,
    /// Render controllers vanilla entities reference but the pinned samples omit, each mapped
    /// to the pack controller it is completed from.
    omitted_render_controllers: BTreeMap<String, String>,
}

/// The pinned vanilla pack's names by domain (`material`, `actor`, `terrain_texture`, ...).
fn vocabulary() -> &'static BTreeMap<&'static str, BTreeSet<&'static str>> {
    static VOCABULARY: OnceLock<BTreeMap<&str, BTreeSet<&str>>> = OnceLock::new();
    VOCABULARY.get_or_init(|| {
        let mut vocabulary = BTreeMap::<&str, BTreeSet<&str>>::new();
        for row in include_str!("../../data/vanilla-pack-vocabulary-1.26.70.tsv").lines() {
            let (domain, name) = row
                .split_once('\t')
                .expect("pack vocabulary rows are tabbed");
            vocabulary.entry(domain).or_default().insert(name);
        }
        vocabulary
    })
}

/// Loads the compiler's embedded pack contracts once for asset admission.
pub fn rules() -> &'static PackRules {
    #[derive(Deserialize)]
    struct Policy {
        pack_rules: PackRules,
    }
    static RULES: OnceLock<PackRules> = OnceLock::new();
    RULES.get_or_init(|| {
        serde_json::from_slice::<Policy>(BLOCK_POLICY_BYTES)
            .expect("valid pack policy")
            .pack_rules
    })
}

impl PackTexture {
    /// Resolves a typed terrain slot through its checked pack rule.
    pub fn key(self) -> &'static str {
        &rules().textures[&self]
    }
}
impl PackBlock {
    /// Returns the canonical registry identity required by this pack contract.
    pub fn identifier(self) -> &'static str {
        &rules().blocks[&self]
    }
    /// Returns the unnamespaced blocks.json key for this contract.
    pub fn bare(self) -> &'static str {
        self.identifier()
            .strip_prefix("minecraft:")
            .expect("vanilla block namespace")
    }
}
impl PackRules {
    /// Returns the default RGB for an item whose sprite alpha stores a dye mask.
    pub fn default_item_tint(&self, identifier: &str) -> Option<[u8; 3]> {
        self.default_item_tints.get(identifier).copied()
    }
    /// Resolves the exact source shape of a retained selector-alias cube.
    pub fn alias_cube(&self, identifier: &str) -> Option<&AliasCubeSource> {
        self.alias_cubes.get(identifier)
    }
    /// Resolves its validated terrain key to the pinned texture path.
    pub fn alias_path(&self, key: &str) -> Option<&str> {
        self.alias_paths.get(key).map(String::as_str)
    }
    /// Resolves a texture array's declared selector before any state is read.
    pub fn selector(&self, key: &str) -> Option<TextureSelector> {
        self.selectors.get(key).copied()
    }
    /// Gives a split registry identity its retained legacy array index.
    pub fn variant(&self, selector: TextureSelector, identifier: &str) -> Option<usize> {
        self.variants.get(&selector)?.iter().position(|name| {
            name.strip_prefix("minecraft:").unwrap_or(name)
                == identifier.strip_prefix("minecraft:").unwrap_or(identifier)
        })
    }
    /// Finds the huge-mushroom family bound to an authored face key.
    pub fn mushroom_block(&self, key: &str) -> Option<&str> {
        self.mushrooms.iter().find_map(|(prefix, block)| {
            key.strip_prefix(prefix)
                .filter(|face| {
                    matches!(
                        *face,
                        "west" | "east" | "bottom" | "top" | "north" | "south"
                    )
                })
                .map(|_| block.as_str())
        })
    }
    /// Retains the legacy powered-array prefix during cold state admission.
    pub fn is_powered(&self, identifier: &str) -> bool {
        identifier
            .strip_prefix("minecraft:")
            .unwrap_or(identifier)
            .starts_with(&self.powered_prefix)
    }
    /// Tests native alpha consumers beyond the material's authored flags.
    pub fn supports_alpha(&self, key: &str) -> bool {
        self.alpha_textures
            .iter()
            .any(|slot| self.textures[slot] == key)
    }
    /// Resolves a material class while keeping undeclared aliases explicit.
    pub fn material(&self, name: &str) -> Option<MaterialKind> {
        let name = material_name(name);
        self.materials.get(name).copied().or_else(|| {
            if material_states().contains_key(name) {
                return Some(MaterialKind::Actor);
            }
            vocabulary()
                .get("material")?
                .iter()
                .any(|known| *known == name || known.strip_suffix(".skinning") == Some(name))
                .then_some(MaterialKind::Provisional)
        })
    }
    /// Selects the shader contract for exact authored native material targets.
    pub fn raster(&self, name: &str) -> EntityRenderMaterial {
        match self.material(name) {
            Some(MaterialKind::Dragon) => EntityRenderMaterial::Dragon,
            Some(MaterialKind::DissolveDepth) => EntityRenderMaterial::DissolveDepth,
            Some(MaterialKind::DissolveColor) => EntityRenderMaterial::DissolveColor,
            _ => EntityRenderMaterial::Default,
        }
    }
    /// Resolves generated declaration states, including their skinning aliases.
    pub fn material_state(&self, name: &str) -> Option<NativeMaterialState> {
        if matches!(
            self.raster(name),
            EntityRenderMaterial::DissolveDepth | EntityRenderMaterial::DissolveColor
        ) {
            // Paired passes retain the dedicated renderer's comparison and write contracts.
            return None;
        }
        material_states().get(material_name(name)).copied()
    }
    /// Every generated declaration state by name, including the paired dissolve passes that
    /// [`Self::material_state`] leaves to their dedicated renderer contracts.
    pub fn generated_material_states(
        &self,
    ) -> impl Iterator<Item = (&'static str, NativeMaterialState)> {
        material_states()
            .iter()
            .map(|(name, state)| (name.as_str(), *state))
    }
    /// Enumerates generated states so pipeline preparation follows the material catalog.
    pub fn material_states(&self) -> impl Iterator<Item = (&str, NativeMaterialState)> {
        material_states().keys().filter_map(|name| {
            self.material_state(name)
                .map(|state| (name.as_str(), state))
        })
    }
    /// Resolves the actor-to-retail egg rename, retaining ordinary suffix routing.
    pub fn egg_identifier(&self, actor: &str) -> String {
        self.egg_aliases
            .get(actor)
            .cloned()
            .unwrap_or_else(|| format!("{actor}{}", super::SPAWN_EGG_SUFFIX))
    }
    /// Returns the newer actor definition that supersedes a compatibility egg.
    pub fn superseding_egg(&self, actor: &str) -> Option<&str> {
        self.superseded_eggs.get(actor).map(String::as_str)
    }
    /// Resolves the exact legacy item presentation exceptions at compile time.
    pub fn item_visual(&self, identifier: &str) -> Option<ItemVisualKind> {
        if identifier == self.empty_hand() {
            Some(ItemVisualKind::EmptyHand)
        } else {
            self.item_visuals.get(identifier).copied()
        }
    }
    /// Each omitted render controller and the pack controller that completes it.
    pub fn omitted_render_controllers(&self) -> impl Iterator<Item = (&str, &str)> {
        self.omitted_render_controllers
            .iter()
            .map(|(name, template)| (name.as_str(), template.as_str()))
    }
    /// Returns the canonical empty-hand item identity for constructing its route.
    pub fn empty_hand(&self) -> &str {
        &self.blocks[&self.empty_hand]
    }
    /// Finds a pinned mineral contract without copying its identity list.
    pub fn mineral(&self, identifier: &str) -> Option<&MineralRule> {
        self.minerals
            .iter()
            .find(|rule| rule.identifier == identifier)
    }
}

/// Loads generated declaration states independently of pack-authored overrides.
fn material_states() -> &'static BTreeMap<String, NativeMaterialState> {
    static STATES: OnceLock<BTreeMap<String, NativeMaterialState>> = OnceLock::new();
    STATES.get_or_init(|| {
        serde_json::from_str(include_str!("../../data/entity-material-states.json"))
            .expect("valid entity material states")
    })
}

/// Normalizes skinning variants and the material used by synthesized harness bindings.
fn material_name(name: &str) -> &str {
    match name.strip_suffix(".skinning").unwrap_or(name) {
        HARNESS_MATERIAL => ALPHA_TEST_MATERIAL,
        name => name,
    }
}

/// Derives native leather sprite tinting from the admitted item material.
pub fn leather_sprite(path: &str) -> bool {
    let Some(stem) = path.strip_prefix("textures/items/").and_then(|name| {
        name.strip_suffix(".png")
            .or_else(|| name.strip_suffix(".tga"))
    }) else {
        return false;
    };
    leather_item(&format!("minecraft:{stem}"))
}

/// Whether `identifier` is a dyeable leather item, whose artwork the client tints with the
/// stack's dye or the default leather colour.
pub fn leather_item(identifier: &str) -> bool {
    super::ItemFacts::builtin()
        .expect("valid item facts")
        .by_identifier(identifier)
        .is_some_and(|fact| fact.is_leather())
}

/// How a built-in block's native class picks its terrain texture array entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TextureVariant {
    /// One entry for every state of the block.
    Fixed(usize),
    /// Entry one while the boolean state is set, else entry zero.
    Flag(super::BlockProperty),
}

/// The class-selected terrain array entry of a built-in block; entries past an array draw its first.
pub fn texture_variant(identifier: &str) -> Option<TextureVariant> {
    use TextureVariant::{Fixed, Flag};
    Some(match identifier {
        "minecraft:carved_pumpkin" | "minecraft:cave_vines" => Fixed(0),
        "minecraft:lit_pumpkin"
        | "minecraft:cave_vines_body_with_berries"
        | "minecraft:cave_vines_head_with_berries" => Fixed(1),
        "minecraft:pumpkin" => Fixed(2),
        "minecraft:pale_hanging_moss" => Flag(super::BlockProperty::Tip),
        "minecraft:mangrove_propagule" => Flag(super::BlockProperty::Hanging),
        _ => return None,
    })
}

#[cfg(test)]
mod tests;
/// Resolves the candle paired with a registered composite cake route.
pub fn candle_companion(identifier: &str) -> Option<&str> {
    (super::block_render_fact(identifier).kind == super::BlockRenderKind::CandleCake)
        .then(|| identifier.strip_suffix("_cake"))
        .flatten()
}

mod validation;
