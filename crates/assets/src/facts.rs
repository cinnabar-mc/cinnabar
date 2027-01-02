//! Validated block and item facts compiled from the pinned registries.

pub mod block;
pub mod candle;
pub mod chorus;
pub mod connection;
pub mod liquid;
pub mod rules;
pub use block::{
    ALLOW_BLOCK_IDENTIFIER, BlockFact, BlockFacts, BlockStateIdentity, DENY_BLOCK_IDENTIFIER,
};
pub(crate) mod placement;
pub use placement::{BLOCK_PLACEMENT_SOURCE_PATH, PlacementRule, SupportKind, placement_catalog};
pub mod shape;
mod vessel;
pub use vessel::VesselKind;

pub(crate) mod family_routing;
mod properties;
mod properties_generated;
mod property_domains_generated;

pub use properties::{PropertyDomain, StateValue, block_property_domain};
pub(crate) use properties::{decode, decode_fields};
pub use properties_generated::BlockProperty;

mod block_aux;
mod dropped_item;
mod legacy_item_aux;
pub use legacy_item_aux::{LegacyColorSibling, legacy_color_sibling, legacy_color_variant};
pub mod entity;
mod item;
pub use dropped_item::{DroppedItemPresentation, dropped_item_presentation};
mod item_carrier;
pub use block_aux::block_item_has_aux_states;
mod block_use;
pub use block_use::may_use_on_block;
pub use item::{
    ARROW_IDENTIFIER, ArmourMaterial, BANNER_IDENTIFIER, BRUSH_IDENTIFIER, COMPASS_IDENTIFIER,
    ContainerRoles, EMPTY_BUCKET_IDENTIFIER, EMPTY_MAP_IDENTIFIER, ENDER_EYE_IDENTIFIER,
    FILLED_MAP_IDENTIFIER, FIREWORK_ROCKET_IDENTIFIER, FIREWORK_STAR_IDENTIFIER,
    FISHING_ROD_IDENTIFIER, FROG_SPAWN_IDENTIFIER, GLASS_BOTTLE_IDENTIFIER, GLASS_PANE_IDENTIFIER,
    GOAT_HORN_IDENTIFIER, HARNESS_TAG, ItemFact, ItemFactRecord, ItemFactsPayload,
    ItemRepairMaterial, ItemTag, ItemTagDefinition, ItemTagSet, ItemTier, ItemTraits,
    ItemUseAnimationFact, LEGACY_ITEM_ALIASES, LILY_PAD_IDENTIFIER, PAPER_IDENTIFIER, PotionForm,
    SPAWN_EGG_IDENTIFIER, SPAWN_EGG_SUFFIX, TIPPED_ARROW_ATLAS_KEY, TOTEM_IDENTIFIER,
    harness_color, has_bucket_name, is_boat_item, is_bundle_item, native_interact_text,
};
pub use item_carrier::{
    ITEM_FACTS_EXPANSION_PATH, ITEM_FACTS_FILENAME, ITEM_FACTS_INPUTS, ITEM_FACTS_SOURCE_PATH,
    ItemFacts, ItemFactsError, MAX_ITEM_FACTS_BYTES, encode_item_facts,
};

mod block_entity;
pub use block_entity::{
    BLOCK_ENTITY_FACTS_PATH, BlockEntityBacking, BlockEntityDiagnostic, BlockEntityEntry,
    BlockEntityFacts, BlockEntityFactsPayload, BlockEntityGeometry, BlockEntityMount,
    BlockEntityRenderer, BlockEntityState,
};

mod events;
mod events_generated;
pub use events::{
    legacy_particle_effect, level_event_sound, level_particle_effect, note_instrument,
};
pub use events_generated::ParticleEffect;

mod render;
pub use render::{
    BlockRenderFact, BlockRenderKind, BlockRenderRoute, BlockRenderTint, PortalAxis,
    block_render_fact,
};

mod model_variant;
pub use model_variant::{BlockModelVariant, ChestKind, CopperAge, LegacyBlockAlias};

mod identities_generated;
pub use identities_generated::{VanillaBlock, VanillaEntity, VanillaItem};
pub use item::ELYTRA_IDENTIFIER;
pub mod presentation;

mod presentation_generated;
pub use presentation_generated::{UiItemIcon, dimension_fallback_biome, dimension_id};

pub mod java_mapping;
pub use java_mapping::{JavaBlockMapping, JavaBlockState, java_biome, java_block_state};

/// Pack texture selectors and native presentation contracts checked against pinned inputs.
pub mod pack;
