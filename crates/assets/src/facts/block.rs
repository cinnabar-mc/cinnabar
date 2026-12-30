//! Numeric block identity and interaction lookups.

use crate::{
    AssetError,
    compiled::block_destroy::ToolKind,
    registry::{BlockTraits, ModelFamily, RegistryRecord, SurvivalRule},
};

/// A compiled palette identity, or a named descriptor arriving at an admission boundary.
#[derive(Debug, Clone, Copy)]
pub enum BlockStateIdentity<'a> {
    Compiled(u32),
    Named(&'a str),
}
/// Canonical empty-block identity checked against the pinned air trait.
pub const AIR_IDENTIFIER: &str = "minecraft:air";
/// The block that lets non-builders edit the column above it.
pub const ALLOW_BLOCK_IDENTIFIER: &str = "minecraft:allow";
/// The block that stops non-builders editing the column above it.
pub const DENY_BLOCK_IDENTIFIER: &str = "minecraft:deny";
/// The poured liquids' source blocks.
pub const WATER_IDENTIFIER: &str = "minecraft:water";
pub const LAVA_IDENTIFIER: &str = "minecraft:lava";
/// The block a powder snow bucket holds.
pub const POWDER_SNOW_IDENTIFIER: &str = "minecraft:powder_snow";
/// Water whose bucket pickup also clears the main layer.
pub const BUBBLE_COLUMN_IDENTIFIER: &str = "minecraft:bubble_column";
/// The block a water bottle leaves on wetted dirt.
pub const MUD_IDENTIFIER: &str = "minecraft:mud";
/// The block that collides over the whole height of its column.
pub const BORDER_IDENTIFIER: &str = "minecraft:border_block";
/// The solid block that fills a section the client still waits for.
pub const UNLOADED_SECTION_IDENTIFIER: &str = "minecraft:client_request_placeholder_block";
/// The piston whose head wears the sticky art when its actor data does not say.
pub const STICKY_PISTON_IDENTIFIER: &str = "minecraft:sticky_piston";

/// Native block tags queried by actor animations even on palettes without explicit tags.
pub const AIR_TAG: &str = "air";
pub const LAVA_TAG: &str = "lava";
pub const WATER_TAG: &str = "water";

/// Placeholder identity for a block state the client has not admitted.
pub const RESERVED_BLOCK_NAME: &str = "cinnabar:reserved";

/// Whether a water bottle turns this block into mud.
pub fn becomes_mud(identifier: &str) -> bool {
    matches!(
        identifier,
        "minecraft:dirt" | "minecraft:coarse_dirt" | "minecraft:dirt_with_roots"
    )
}

/// Native placement replacements missing from the compiled block traits.
pub fn replaceable_on_placement(identifier: &str) -> bool {
    matches!(
        identifier,
        "minecraft:bush"
            | "minecraft:leaf_litter"
            | "minecraft:short_dry_grass"
            | "minecraft:tall_dry_grass"
            | "minecraft:sculk_vein"
            | "minecraft:resin_clump"
            | BUBBLE_COLUMN_IDENTIFIER
    )
}

impl ToolKind {
    /// The native block tag the generated table's effective-tool column records for this family.
    /// Sword and shears effectiveness also folds in older evidence, so it identifies no tag.
    pub const fn native_destructible_tag(self) -> Option<&'static str> {
        match self {
            Self::Pickaxe => Some("minecraft:is_pickaxe_item_destructible"),
            Self::Axe => Some("minecraft:is_axe_item_destructible"),
            Self::Shovel => Some("minecraft:is_shovel_item_destructible"),
            Self::Hoe => Some("minecraft:is_hoe_item_destructible"),
            Self::Sword | Self::Shears => None,
        }
    }
}

/// Resolves the ordinary digging tools a custom block's declared tags accelerate.
pub fn custom_block_effective_tools<'a>(tags: impl IntoIterator<Item = &'a str>) -> u8 {
    tags.into_iter().fold(0, |mask, tag| {
        let shared = [ToolKind::Pickaxe, ToolKind::Shovel, ToolKind::Hoe]
            .into_iter()
            .find(|kind| kind.native_destructible_tag() == Some(tag));
        mask | match shared {
            Some(kind) => kind.bit(),
            None if tag == "minecraft:is_hatchet_item_destructible" => ToolKind::Axe.bit(),
            None => 0,
        }
    })
}

/// Identity, placement and support metadata for one runtime ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockFact {
    /// Whether this runtime ID has readable block metadata, including custom and reserved entries.
    pub readable: bool,
    pub traits: BlockTraits,
    pub family: ModelFamily,
    pub survival: SurvivalRule,
    pub render: super::BlockRenderFact,
    pub ambient: super::presentation::AmbientBlock,
    /// Species-authored falling leaves; ordinary biome-tinted leaves use their world material.
    pub leaf_particle: Option<super::ParticleEffect>,
    pub placement: super::PlacementRule,
    pub support: super::SupportKind,
    /// Sequential identity of the admitted double slab or matching sign.
    pub alternate: Option<u32>,
    /// First sequential state of this block identity, shared by its variants.
    pub identity: Option<u32>,
    /// Domains this block's states narrow, in key order; other keys use the shared domain.
    pub narrowed_domains: &'static [(super::BlockProperty, super::PropertyDomain)],
}

impl Default for BlockFact {
    /// Unknown runtime ids retain unresolved placement support.
    fn default() -> Self {
        Self {
            readable: false,
            traits: BlockTraits::empty(),
            family: ModelFamily::Unknown,
            survival: SurvivalRule::Unresolved,
            render: super::BlockRenderFact::default(),
            ambient: super::presentation::AmbientBlock::Other,
            leaf_particle: None,
            placement: super::PlacementRule::Unresolved,
            support: super::SupportKind::Unresolved,
            alternate: None,
            identity: None,
            narrowed_domains: &[],
        }
    }
}

impl BlockFact {
    /// Returns the values this block's own states admit for `key`.
    pub fn domain(&self, key: super::BlockProperty) -> super::PropertyDomain {
        super::properties::narrowed_domain(self.narrowed_domains, key)
    }

    /// Retains readable custom support without inventing a compiled placement identity.
    pub fn custom(identifier: &str) -> Self {
        Self {
            readable: true,
            support: super::SupportKind::for_identifier(identifier),
            ..Self::default()
        }
    }
}

/// A compact array indexed by the carrier's sequential runtime id.
#[derive(Debug, Clone)]
pub struct BlockFacts {
    records: Box<[BlockFact]>,
}

impl BlockFacts {
    /// Copies facts after requiring a dense, ordered runtime-id palette.
    pub fn new(records: &[RegistryRecord]) -> Result<Self, AssetError> {
        Self::project(records, |_, _| {})
    }

    /// Shares each placement decode with other state consumers.
    pub fn project(
        records: &[RegistryRecord],
        mut visit: impl FnMut(&RegistryRecord, &serde_json::Map<String, serde_json::Value>),
    ) -> Result<Self, AssetError> {
        let mut rules = Vec::with_capacity(records.len());
        for record in records {
            let state = serde_json::from_str(&record.canonical_state)
                .map_err(|_| AssetError::InvalidRegistryFlags(0xff))?;
            rules.push(Self::placement(record, &state)?);
            visit(record, &state);
        }
        Self::from_placements(records, &rules)
    }

    /// Reserved states have no placement selector.
    pub(crate) fn placement(
        record: &RegistryRecord,
        fields: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<super::PlacementRule, AssetError> {
        if record.name.as_ref() == RESERVED_BLOCK_NAME {
            return Ok(super::PlacementRule::Unresolved);
        }
        super::placement::rule(record, &super::rules::policy().placement_rules, fields)
    }

    /// Binds the rules produced in the same pass as the records.
    pub(crate) fn from_placements(
        records: &[RegistryRecord],
        rules: &[super::PlacementRule],
    ) -> Result<Self, AssetError> {
        if records
            .iter()
            .enumerate()
            .any(|(id, r)| r.sequential_id as usize != id)
        {
            return Err(AssetError::InvalidRegistryFlags(0xff));
        }
        let catalog = super::placement::catalog_with(records, |record| {
            Ok(rules[record.sequential_id as usize])
        })?;
        let mut names = std::collections::BTreeMap::new();
        for record in records
            .iter()
            .filter(|r| r.name.as_ref() != RESERVED_BLOCK_NAME)
        {
            names
                .entry(record.name.as_ref())
                .or_insert(record.sequential_id);
        }
        Ok(Self {
            records: records
                .iter()
                .map(|r| {
                    let render = super::block_render_fact(&r.name);
                    let mut fact = BlockFact {
                        readable: true,
                        traits: r.traits,
                        family: r.model_family,
                        survival: r.survival,
                        render,
                        ambient: super::presentation::ambient_callback(&r.name, render.kind),
                        leaf_particle: (r.model_family == ModelFamily::Leaves)
                            .then(|| super::presentation::leaf_particle(&r.name))
                            .flatten(),
                        ..BlockFact::default()
                    };
                    fact.identity = names.get(r.name.as_ref()).copied();
                    fact.narrowed_domains =
                        super::property_domains_generated::block_domains(&r.name);
                    if let Some(entry) = catalog.get(r.name.as_ref()) {
                        fact.placement = entry.rule;
                        fact.support = if entry.support == super::SupportKind::Water
                            && r.property(super::BlockProperty::LiquidDepth)
                                == Some(&super::StateValue::Int(0))
                        {
                            super::SupportKind::WaterSource
                        } else {
                            entry.support
                        };
                        fact.alternate = entry
                            .alternate
                            .as_deref()
                            .and_then(|name| names.get(name).copied());
                    }
                    fact
                })
                .collect(),
        })
    }

    /// Returns one array entry, or unresolved facts for an unknown runtime id.
    pub fn get(&self, state: u32) -> BlockFact {
        self.records
            .get(state as usize)
            .copied()
            .unwrap_or_default()
    }

    /// Reports the number of admitted runtime ids.
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Reports whether the palette contains no runtime ids.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
}
