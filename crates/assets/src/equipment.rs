//! Bounded equipment (attachable) binding catalog.
//!
//! Maps an item identifier to the entity-catalog geometry, texture, material,
//! and render controller its `minecraft:attachable` selects, plus the display
//! transforms present as literal data in the pinned pack. This carries binding
//! data only; nothing here renders, and transforms flagged `NeedsMeasurement`
//! are Molang/engine-derived and must be measured natively before use.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::item::{ItemDisplayScalar, ItemDisplayTransform};
use crate::{AssetError, EntityDependencyResolution};

mod attack;
mod resources;
pub use resources::EquipmentResources;
mod food;
mod use_profiles;
pub use attack::{
    CompiledItemAttackCooldown, CompiledItemAttackTiming, CompiledKineticWeaponTiming,
};
pub use food::CompiledItemFood;
pub use use_profiles::CompiledItemUseOverlay;

#[cfg(test)]
#[path = "equipment/texture_tests.rs"]
mod texture_tests;

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static TEXTURE_SLICE_ACCESSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Counts texture-slice accessor calls on the current thread while `run` executes.
#[cfg(any(test, feature = "test-support"))]
pub fn count_texture_slice_accesses<T>(run: impl FnOnce() -> T) -> (T, usize) {
    let before = TEXTURE_SLICE_ACCESSES.with(std::cell::Cell::get);
    let result = run();
    let accesses = TEXTURE_SLICE_ACCESSES.with(std::cell::Cell::get) - before;
    (result, accesses)
}

pub const EQUIPMENT_CARRIER_MAGIC: [u8; 8] = *b"MCBEEQP1";
/// Includes authored use profiles, food nutrition, component durations and use-modifiers presence.
/// Older carriers need a rebuild.
pub const EQUIPMENT_CARRIER_VERSION: u32 = 5;
/// Startup carrier bound. A server pack's catalog has no binding count limit.
pub const MAX_EQUIPMENT_BINDINGS: usize = 1024;
pub const MAX_EQUIPMENT_IDENTIFIER_BYTES: usize = 256;
/// Startup carrier bound. A server pack's catalog has no texture count limit.
pub const MAX_EQUIPMENT_TEXTURES: usize = 256;
pub const MAX_EQUIPMENT_TEXTURE_SIDE: u16 = crate::MAX_ACTOR_TEXTURE_SIDE;
/// Startup carrier bound on held and worn item art.
pub const MAX_EQUIPMENT_PIXEL_BYTES: usize = 256 * 1024 * 1024;
/// Cinnabar's ceiling on the decoded attachable art held for one server pack, matching entity art.
/// No such native limit is known: native queues textures when first requested. Rasters past it
/// are counted and logged by the pack compile.
pub const MAX_PACK_EQUIPMENT_PIXEL_BYTES: usize = crate::MAX_ACTOR_PIXEL_BYTES;
const MAX_EQUIPMENT_METADATA_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_EQUIPMENT_CARRIER_BYTES: usize =
    MAX_EQUIPMENT_PIXEL_BYTES + MAX_EQUIPMENT_METADATA_BYTES;

const HEADER_BYTES: usize = 20;
const HASH_BYTES: usize = 32;

/// Identifier prefix of the pack's dedicated baby armor models, completed by the piece name.
pub const BABY_ARMOUR_GEOMETRY: &str = "geometry.humanoid.baby.armor.";

/// Material capability used by stack dye presentation.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EquipmentColorMask {
    NoMask,
    Dye,
    Unresolved,
}

/// One item's attachable binding into the entity catalog.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EquipmentBinding {
    /// Item identifier the attachable binds to (the catalog sort key).
    pub identifier: Box<str>,
    /// Authored attachable definition when it differs from the item identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachable: Option<Box<str>>,
    pub category: EquipmentCategory,
    pub geometry: EquipmentReference,
    pub texture: EquipmentReference,
    /// All authored geometry and texture aliases, retained independently of controllers.
    #[serde(default, skip_serializing_if = "EquipmentResources::is_empty")]
    pub resources: EquipmentResources,
    pub material: Box<str>,
    /// Dye support resolved at compilation, with unknown material ancestry retained explicitly.
    pub color_mask: EquipmentColorMask,
    pub render_controller: Box<str>,
    pub first_person: EquipmentTransform,
    pub third_person: EquipmentTransform,
    pub dropped: EquipmentTransform,
    /// Literal-only named poses of the attachable's own bones (elytra states); empty otherwise.
    #[serde(default)]
    pub poses: Box<[AttachablePose]>,
}

/// One literal animation of an attachable: per-bone offsets in pixels and degrees.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AttachablePose {
    /// The attachable's local animation key (for example `default`, `sneaking`).
    pub key: Box<str>,
    pub bones: Box<[AttachablePoseBone]>,
}

/// A bone's literal channels; an absent channel keeps the rest value.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AttachablePoseBone {
    pub bone: Box<str>,
    pub translation: Option<[ItemDisplayScalar; 3]>,
    pub rotation: Option<[ItemDisplayScalar; 3]>,
    pub scale: Option<[ItemDisplayScalar; 3]>,
}

impl EquipmentBinding {
    /// Returns the definition whose scripts and owner condition select this binding.
    pub fn attachable_identifier(&self) -> &str {
        self.attachable.as_deref().unwrap_or(&self.identifier)
    }

    /// The literal pose stored under `key`.
    #[must_use]
    pub fn pose(&self, key: &str) -> Option<&AttachablePose> {
        self.poses.iter().find(|pose| pose.key.as_ref() == key)
    }

    /// Returns the stack dye or the existing undyed RGB for a compiled dye mask.
    /// Unsupported and unresolved masks keep their authored texture.
    #[must_use]
    pub fn color_mask_rgb(&self, dye: Option<u32>) -> Option<u32> {
        (self.color_mask == EquipmentColorMask::Dye).then(|| dye.unwrap_or(DEFAULT_LEATHER_RGB))
    }
}

const MAX_POSES_PER_BINDING: usize = 16;
const MAX_ITEM_TIMINGS: usize = 2048;
const MAX_BONES_PER_POSE: usize = 32;

/// Equipment mount used to select a worn model or a held-item fallback.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum EquipmentCategory {
    Held,
    Armor {
        slot: ArmorSlot,
    },
    /// An attachable that has authored branches for both a worn slot and a hand.
    ArmorAndHeld {
        slot: ArmorSlot,
    },
    Shield,
    Elytra,
    /// A model worn in the separately replicated body slot.
    Body,
}

impl EquipmentCategory {
    /// Whether a model of this category draws in a hand. Worn-only models (armor, elytra and
    /// body equipment) leave a held item to its ordinary item rendering.
    pub fn draws_in_hand(self) -> bool {
        matches!(self, Self::Held | Self::ArmorAndHeld { .. } | Self::Shield)
    }

    /// The category an item draws with once its `minecraft:wearable` armor slot is applied: a
    /// declared slot routes the model as armor worn there, except that elytra and shields keep
    /// their specialized models and dual-use models keep their hand branch.
    pub fn with_wearable_slot(self, wearable: Option<ArmorSlot>) -> Self {
        match (self, wearable) {
            (Self::Elytra | Self::Shield, _) | (_, None) => self,
            (Self::ArmorAndHeld { .. }, Some(slot)) => Self::ArmorAndHeld { slot },
            (_, Some(slot)) => Self::Armor { slot },
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ArmorSlot {
    Helmet,
    Chestplate,
    Leggings,
    Boots,
}

impl ArmorSlot {
    /// The armor slot a `minecraft:wearable` slot name wears in; `None` for other slots.
    pub fn from_wearable_slot(slot: &str) -> Option<Self> {
        Some(match slot {
            "slot.armor.head" => Self::Helmet,
            "slot.armor.chest" => Self::Chestplate,
            "slot.armor.legs" => Self::Leggings,
            "slot.armor.feet" => Self::Boots,
            _ => return None,
        })
    }
}

/// A geometry or texture identifier plus whether the entity catalog retains it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EquipmentReference {
    pub identifier: Box<str>,
    pub resolution: EntityDependencyResolution,
}

/// A display transform, or a marker that the pack value is Molang/engine-derived.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "source")]
pub enum EquipmentTransform {
    Literal { transform: ItemDisplayTransform },
    NeedsMeasurement,
}

impl EquipmentTransform {
    /// The literal transform when present; `NeedsMeasurement` reads as `None`.
    #[must_use]
    pub const fn literal(self) -> Option<ItemDisplayTransform> {
        match self {
            Self::Literal { transform } => Some(transform),
            Self::NeedsMeasurement => None,
        }
    }
}

/// One attachable texture's decoded RGBA8 pixels, keyed by its pack identifier.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EquipmentTexture {
    pub identifier: Box<str>,
    pub width: u16,
    pub height: u16,
    pub rgba8: Arc<[u8]>,
}

/// The undyed leather armor tint, in RGB byte order.
pub const DEFAULT_LEATHER_RGB: u32 = 0x00a0_6540;

/// Resolves a leather material's dye mask while retaining its zero-alpha cutout.
pub fn color_mask_texel(mut texel: [u8; 4], tint: [u8; 3]) -> [u8; 4] {
    let mask = u32::from(texel[3]);
    for channel in 0..3 {
        let weight = 255 * (255 - mask) + u32::from(tint[channel]) * mask;
        texel[channel] = (u32::from(texel[channel]) * weight / (255 * 255)) as u8;
    }
    if texel[3] != 0 {
        texel[3] = 255;
    }
    texel
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct EquipmentCatalogPayload {
    item_use_overlays: Box<[CompiledItemUseOverlay]>,
    source_manifest_sha256: [u8; 32],
    entity_blob_sha256: [u8; 32],
    bindings: Box<[EquipmentBinding]>,
    #[serde(default)]
    item_use: Box<[ItemUseDuration]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    item_attack: Vec<CompiledItemAttackTiming>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    item_food: Vec<CompiledItemFood>,
}

/// How long one item can be used (eaten, drunk, drawn) before it completes.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ItemUseDuration {
    pub identifier: Box<str>,
    pub ticks: u32,
}

/// Decoded, validated equipment catalog pinned to one entity carrier build.
#[derive(Clone, Debug)]
pub struct RuntimeEquipmentCatalog {
    item_use_overlays: Arc<[CompiledItemUseOverlay]>,
    source_manifest_sha256: [u8; 32],
    entity_blob_sha256: [u8; 32],
    bindings: Arc<[EquipmentBinding]>,
    textures: Arc<[EquipmentTexture]>,
    texture_paths_sha256: [u8; 32],
    item_use: Arc<[ItemUseDuration]>,
    item_attack: Arc<[CompiledItemAttackTiming]>,
    item_food: Arc<[CompiledItemFood]>,
}

#[path = "equipment/decode.rs"]
mod decode;
mod session;
pub(crate) use session::SessionEquipmentEncoding;

impl RuntimeEquipmentCatalog {
    /// Builds a catalog in memory from a server pack's attachables, bound to `identity` (a
    /// nonzero digest of the pack sources). Bindings retain distinct authored definitions;
    /// exact duplicate definitions and texture identifiers keep their first entry.
    pub fn from_parts(
        identity: [u8; 32],
        mut bindings: Vec<EquipmentBinding>,
        mut textures: Vec<EquipmentTexture>,
    ) -> Result<Self, AssetError> {
        bindings.sort_by(|left, right| binding_key(left).cmp(&binding_key(right)));
        bindings.dedup_by(|later, earlier| binding_key(later) == binding_key(earlier));
        textures.sort_by(|left, right| left.identifier.cmp(&right.identifier));
        textures.dedup_by(|later, earlier| later.identifier == earlier.identifier);
        validate_binding_entries(&identity, &identity, &bindings)?;
        validate_texture_entries(&textures, MAX_PACK_EQUIPMENT_PIXEL_BYTES)?;
        Ok(Self {
            source_manifest_sha256: identity,
            entity_blob_sha256: identity,
            bindings: Arc::from(bindings),
            texture_paths_sha256: texture_paths_sha256(&textures),
            textures: Arc::from(textures),
            item_use_overlays: Arc::from([]),
            item_use: Arc::from(Vec::new()),
            item_attack: Arc::from(Vec::new()),
            item_food: Arc::from(Vec::new()),
        })
    }

    #[must_use]
    pub const fn source_manifest_sha256(&self) -> [u8; 32] {
        self.source_manifest_sha256
    }

    /// Identifies the loaded texture paths that equipment artwork compilation reads.
    #[must_use]
    pub const fn texture_paths_sha256(&self) -> [u8; 32] {
        self.texture_paths_sha256
    }

    /// SHA-256 the sibling entity carrier had at compile time; a consumer that
    /// loads both must confirm it before resolving `Catalog` references.
    #[must_use]
    pub const fn entity_blob_sha256(&self) -> [u8; 32] {
        self.entity_blob_sha256
    }

    #[must_use]
    pub fn bindings(&self) -> &[EquipmentBinding] {
        &self.bindings
    }

    /// Returns authored use facts without deriving consumption from their duration.
    #[must_use]
    pub fn item_use_overlays(&self) -> &[CompiledItemUseOverlay] {
        &self.item_use_overlays
    }

    /// Use durations sorted by item identifier.
    #[must_use]
    pub fn item_use(&self) -> &[ItemUseDuration] {
        &self.item_use
    }

    /// Optional attack facts sorted by item identifier.
    #[must_use]
    pub fn item_attack_timings(&self) -> &[CompiledItemAttackTiming] {
        &self.item_attack
    }

    /// Authored food components compiled from this installation's behavior pack.
    pub fn item_foods(&self) -> &[CompiledItemFood] {
        &self.item_food
    }

    /// Finds exact retained food metadata without inferring it from item names.
    pub fn item_food(&self, identifier: &str) -> Option<&CompiledItemFood> {
        self.item_food
            .binary_search_by(|entry| entry.identifier.as_ref().cmp(identifier))
            .ok()
            .map(|index| &self.item_food[index])
    }

    /// Ticks the item can be used for, when the pack states it.
    #[must_use]
    pub fn item_use_ticks(&self, identifier: &str) -> Option<u32> {
        self.item_use
            .binary_search_by(|entry| entry.identifier.as_ref().cmp(identifier))
            .ok()
            .map(|index| self.item_use[index].ticks)
    }

    /// Attachable textures sorted by identifier.
    #[must_use]
    pub fn textures(&self) -> &[EquipmentTexture] {
        #[cfg(any(test, feature = "test-support"))]
        TEXTURE_SLICE_ACCESSES.with(|accesses| accesses.set(accesses.get() + 1));
        &self.textures
    }

    #[must_use]
    pub fn texture(&self, identifier: &str) -> Option<&EquipmentTexture> {
        self.textures
            .binary_search_by(|texture| texture.identifier.as_ref().cmp(identifier))
            .ok()
            .map(|index| &self.textures[index])
    }

    #[must_use]
    pub fn binding(&self, identifier: &str) -> Option<&EquipmentBinding> {
        self.bindings_for(identifier).last()
    }

    /// Returns every owner-specific definition of an item in stable definition order.
    pub fn bindings_for(&self, identifier: &str) -> &[EquipmentBinding] {
        let start = self
            .bindings
            .partition_point(|binding| binding.identifier.as_ref() < identifier);
        let count = self.bindings[start..]
            .partition_point(|binding| binding.identifier.as_ref() == identifier);
        &self.bindings[start..start + count]
    }
}

/// Orders item definitions without discarding owner-specific variants.
fn binding_key(binding: &EquipmentBinding) -> (&str, &str) {
    (&binding.identifier, binding.attachable_identifier())
}

/// Hashes the validated, sorted texture identifiers with unambiguous length framing.
fn texture_paths_sha256(textures: &[EquipmentTexture]) -> [u8; 32] {
    let mut hash = Sha256::new();
    for texture in textures {
        hash.update((texture.identifier.len() as u64).to_le_bytes());
        hash.update(texture.identifier.as_bytes());
    }
    hash.finalize().into()
}

pub fn encode_equipment_catalog(
    source_manifest_sha256: [u8; 32],
    entity_blob_sha256: [u8; 32],
    bindings: &[EquipmentBinding],
) -> Result<Vec<u8>, AssetError> {
    encode_equipment_catalog_with_textures(
        source_manifest_sha256,
        entity_blob_sha256,
        bindings,
        &[],
    )
}

/// Encodes bindings plus a binary texture section (sorted, unique identifiers).
pub fn encode_equipment_catalog_with_textures(
    source_manifest_sha256: [u8; 32],
    entity_blob_sha256: [u8; 32],
    bindings: &[EquipmentBinding],
    textures: &[EquipmentTexture],
) -> Result<Vec<u8>, AssetError> {
    encode_equipment_catalog_full(
        source_manifest_sha256,
        entity_blob_sha256,
        bindings,
        textures,
        &[],
    )
}

/// Encodes bindings, textures, and item use durations (sorted, unique identifiers).
pub fn encode_equipment_catalog_full(
    source_manifest_sha256: [u8; 32],
    entity_blob_sha256: [u8; 32],
    bindings: &[EquipmentBinding],
    textures: &[EquipmentTexture],
    item_use: &[ItemUseDuration],
) -> Result<Vec<u8>, AssetError> {
    encode_equipment_catalog_with_attack_timings(
        source_manifest_sha256,
        entity_blob_sha256,
        bindings,
        textures,
        item_use,
        &[],
    )
}

/// Encodes the complete equipment catalog, including optional authored attack behavior.
pub fn encode_equipment_catalog_with_attack_timings(
    source_manifest_sha256: [u8; 32],
    entity_blob_sha256: [u8; 32],
    bindings: &[EquipmentBinding],
    textures: &[EquipmentTexture],
    item_use: &[ItemUseDuration],
    item_attack: &[CompiledItemAttackTiming],
) -> Result<Vec<u8>, AssetError> {
    encode_equipment_catalog_with_use_profiles(
        source_manifest_sha256,
        entity_blob_sha256,
        bindings,
        textures,
        EquipmentItemFacts {
            item_use,
            item_attack,
            ..Default::default()
        },
    )
}

/// Per-item facts carried beside the equipment bindings; empty slices mean none were authored.
#[derive(Clone, Copy, Debug, Default)]
pub struct EquipmentItemFacts<'a> {
    pub item_use: &'a [ItemUseDuration],
    pub item_attack: &'a [CompiledItemAttackTiming],
    pub item_use_overlays: &'a [CompiledItemUseOverlay],
    pub item_food: &'a [CompiledItemFood],
}

/// Encodes complete authored use facts alongside nutrition, duration and attack timing.
pub fn encode_equipment_catalog_with_use_profiles(
    source_manifest_sha256: [u8; 32],
    entity_blob_sha256: [u8; 32],
    bindings: &[EquipmentBinding],
    textures: &[EquipmentTexture],
    items: EquipmentItemFacts<'_>,
) -> Result<Vec<u8>, AssetError> {
    let EquipmentItemFacts {
        item_use,
        item_attack,
        item_use_overlays,
        item_food,
    } = items;
    validate(&source_manifest_sha256, &entity_blob_sha256, bindings)?;
    validate_textures(textures)?;
    validate_item_use(item_use)?;
    attack::validate(item_attack)?;
    use_profiles::validate(item_use_overlays)?;
    food::validate(item_food)?;
    let payload = EquipmentCatalogPayload {
        item_use_overlays: item_use_overlays.to_vec().into(),
        source_manifest_sha256,
        entity_blob_sha256,
        bindings: bindings.to_vec().into_boxed_slice(),
        item_use: item_use.to_vec().into_boxed_slice(),
        item_attack: item_attack.to_vec(),
        item_food: item_food.to_vec(),
    };
    let payload_bytes =
        serde_json::to_vec(&payload).map_err(|_| invalid("failed to encode equipment payload"))?;
    if payload_bytes.len() > MAX_EQUIPMENT_METADATA_BYTES {
        return Err(invalid("equipment metadata exceeds bound"));
    }
    let mut bytes = Vec::with_capacity(HEADER_BYTES + payload_bytes.len() + HASH_BYTES);
    bytes.extend_from_slice(&EQUIPMENT_CARRIER_MAGIC);
    bytes.extend_from_slice(&EQUIPMENT_CARRIER_VERSION.to_le_bytes());
    bytes.extend_from_slice(&(payload_bytes.len() as u64).to_le_bytes());
    bytes.extend_from_slice(&payload_bytes);
    write_textures(&mut bytes, textures).expect("writing to memory cannot fail");
    let hash = Sha256::digest(&bytes);
    bytes.extend_from_slice(&hash);
    if bytes.len() > MAX_EQUIPMENT_CARRIER_BYTES {
        return Err(invalid("equipment carrier exceeds bound"));
    }
    Ok(bytes)
}

/// Writes the texture records [`decode::read_textures`] reads back.
fn write_textures(
    out: &mut dyn std::io::Write,
    textures: &[EquipmentTexture],
) -> std::io::Result<()> {
    out.write_all(&(textures.len() as u32).to_le_bytes())?;
    for texture in textures {
        out.write_all(&(texture.identifier.len() as u16).to_le_bytes())?;
        out.write_all(texture.identifier.as_bytes())?;
        out.write_all(&texture.width.to_le_bytes())?;
        out.write_all(&texture.height.to_le_bytes())?;
        out.write_all(&texture.rgba8)?;
    }
    Ok(())
}

/// Validates a startup carrier's bindings, including its count bound.
fn validate(
    source_manifest_sha256: &[u8; 32],
    entity_blob_sha256: &[u8; 32],
    bindings: &[EquipmentBinding],
) -> Result<(), AssetError> {
    if bindings.len() > MAX_EQUIPMENT_BINDINGS {
        return Err(invalid("equipment catalog binding count is invalid"));
    }
    validate_binding_entries(source_manifest_sha256, entity_blob_sha256, bindings)
}

/// Validates provenance and each binding, without bounding how many there are.
fn validate_binding_entries(
    source_manifest_sha256: &[u8; 32],
    entity_blob_sha256: &[u8; 32],
    bindings: &[EquipmentBinding],
) -> Result<(), AssetError> {
    if source_manifest_sha256 == &[0; 32] || entity_blob_sha256 == &[0; 32] {
        return Err(invalid("equipment catalog provenance is invalid"));
    }
    let mut previous = None;
    for binding in bindings {
        validate_identifier(&binding.identifier)?;
        validate_identifier(binding.attachable_identifier())?;
        validate_identifier(&binding.geometry.identifier)?;
        validate_identifier(&binding.texture.identifier)?;
        binding.resources.validate()?;
        if previous.is_some_and(|previous| previous >= binding_key(binding))
            || binding.material.is_empty()
            || binding.material.len() > MAX_EQUIPMENT_IDENTIFIER_BYTES
            || binding.render_controller.is_empty()
            || binding.render_controller.len() > MAX_EQUIPMENT_IDENTIFIER_BYTES
            || !transform_is_canonical(binding.first_person)
            || !transform_is_canonical(binding.third_person)
            || !transform_is_canonical(binding.dropped)
            || !poses_are_valid(&binding.poses)
        {
            return Err(invalid("invalid or unordered equipment binding"));
        }
        previous = Some(binding_key(binding));
    }
    Ok(())
}

fn validate_item_use(item_use: &[ItemUseDuration]) -> Result<(), AssetError> {
    let mut previous: Option<&str> = None;
    for entry in item_use {
        validate_identifier(&entry.identifier)?;
        if previous.is_some_and(|previous| previous >= entry.identifier.as_ref())
            || entry.ticks == 0
        {
            return Err(invalid("invalid or unordered item use duration"));
        }
        previous = Some(&entry.identifier);
    }
    if item_use.len() > MAX_ITEM_TIMINGS {
        return Err(invalid("item use duration count exceeds bound"));
    }
    Ok(())
}

/// Validates a startup carrier's textures, including its count and pixel bounds.
fn validate_textures(textures: &[EquipmentTexture]) -> Result<(), AssetError> {
    if textures.len() > MAX_EQUIPMENT_TEXTURES {
        return Err(invalid("equipment texture count exceeds bound"));
    }
    validate_texture_entries(textures, MAX_EQUIPMENT_PIXEL_BYTES)
}

/// Validates each texture and their total pixels, without bounding how many there are.
fn validate_texture_entries(
    textures: &[EquipmentTexture],
    max_pixel_bytes: usize,
) -> Result<(), AssetError> {
    let mut previous: Option<&str> = None;
    let mut pixel_bytes = 0usize;
    for texture in textures {
        validate_identifier(&texture.identifier)?;
        let bytes = texture_pixel_bytes(texture.width, texture.height)
            .ok_or_else(|| invalid("equipment texture dimensions exceed bound"))?;
        pixel_bytes = pixel_bytes
            .checked_add(bytes)
            .filter(|total| *total <= max_pixel_bytes)
            .ok_or_else(|| invalid("equipment texture pixel budget exceeded"))?;
        if previous.is_some_and(|previous| previous >= texture.identifier.as_ref())
            || texture.rgba8.len() != bytes
        {
            return Err(invalid("invalid or unordered equipment texture"));
        }
        previous = Some(&texture.identifier);
    }
    Ok(())
}

fn texture_pixel_bytes(width: u16, height: u16) -> Option<usize> {
    let side_ok = |side: u16| (1..=MAX_EQUIPMENT_TEXTURE_SIDE).contains(&side);
    if !side_ok(width) || !side_ok(height) {
        return None;
    }
    usize::from(width)
        .checked_mul(usize::from(height))?
        .checked_mul(4)
}

fn poses_are_valid(poses: &[AttachablePose]) -> bool {
    let canonical = |channel: &Option<[ItemDisplayScalar; 3]>| {
        channel.is_none_or(|values| values.iter().all(|value| scalar_is_canonical(*value)))
    };
    poses.len() <= MAX_POSES_PER_BINDING
        && poses.windows(2).all(|pair| pair[0].key < pair[1].key)
        && poses.iter().all(|pose| {
            validate_identifier(&pose.key).is_ok()
                && pose.bones.len() <= MAX_BONES_PER_POSE
                && pose.bones.iter().all(|bone| {
                    validate_identifier(&bone.bone).is_ok()
                        && canonical(&bone.translation)
                        && canonical(&bone.rotation)
                        && canonical(&bone.scale)
                })
        })
}

fn transform_is_canonical(transform: EquipmentTransform) -> bool {
    match transform.literal() {
        None => true,
        Some(transform) => transform
            .translation
            .iter()
            .chain(&transform.rotation)
            .chain(&transform.scale)
            .all(|scalar| scalar_is_canonical(*scalar)),
    }
}

fn scalar_is_canonical(scalar: ItemDisplayScalar) -> bool {
    ItemDisplayScalar::new(scalar.get()) == Some(scalar)
}

fn validate_identifier(identifier: &str) -> Result<(), AssetError> {
    if identifier.is_empty()
        || identifier.len() > MAX_EQUIPMENT_IDENTIFIER_BYTES
        || identifier.chars().any(char::is_control)
    {
        return Err(invalid(
            "equipment identifier is empty or exceeds its bound",
        ));
    }
    Ok(())
}

fn invalid(detail: &str) -> AssetError {
    AssetError::InvalidCompiledAssets {
        detail: detail.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wearable_slots_map_to_armor_slots_and_others_to_none() {
        assert_eq!(
            ArmorSlot::from_wearable_slot("slot.armor.head"),
            Some(ArmorSlot::Helmet)
        );
        assert_eq!(
            ArmorSlot::from_wearable_slot("slot.armor.feet"),
            Some(ArmorSlot::Boots)
        );
        assert_eq!(ArmorSlot::from_wearable_slot("slot.weapon.offhand"), None);
    }

    fn transform(translation: [f32; 3], rotation: [f32; 3]) -> ItemDisplayTransform {
        let scalar = |value: f32| ItemDisplayScalar::new(value).unwrap();
        ItemDisplayTransform {
            translation: translation.map(scalar),
            rotation: rotation.map(scalar),
            scale: [scalar(1.0); 3],
        }
    }

    pub(super) fn sample() -> Vec<EquipmentBinding> {
        vec![
            EquipmentBinding {
                identifier: "minecraft:diamond_helmet".into(),
                attachable: None,
                category: EquipmentCategory::Armor {
                    slot: ArmorSlot::Helmet,
                },
                geometry: EquipmentReference {
                    identifier: "geometry.player.armor.helmet".into(),
                    resolution: EntityDependencyResolution::Catalog,
                },
                texture: EquipmentReference {
                    identifier: "textures/models/armor/diamond_1".into(),
                    resolution: EntityDependencyResolution::Catalog,
                },
                resources: Default::default(),
                material: "armor".into(),
                color_mask: EquipmentColorMask::NoMask,
                render_controller: "controller.render.armor".into(),
                first_person: EquipmentTransform::NeedsMeasurement,
                third_person: EquipmentTransform::NeedsMeasurement,
                dropped: EquipmentTransform::NeedsMeasurement,
                poses: Box::new([]),
            },
            EquipmentBinding {
                identifier: "minecraft:trident".into(),
                attachable: None,
                category: EquipmentCategory::Held,
                geometry: EquipmentReference {
                    identifier: "geometry.trident".into(),
                    resolution: EntityDependencyResolution::Catalog,
                },
                texture: EquipmentReference {
                    identifier: "textures/entity/trident".into(),
                    resolution: EntityDependencyResolution::Catalog,
                },
                resources: Default::default(),
                material: "entity_alphatest".into(),
                color_mask: EquipmentColorMask::NoMask,
                render_controller: "controller.render.item_default".into(),
                first_person: EquipmentTransform::Literal {
                    transform: transform([-7.0, -3.0, -2.0], [152.0, -9.0, 25.0]),
                },
                third_person: EquipmentTransform::Literal {
                    transform: transform([1.5, -2.5, -10.5], [97.0, -1.5, -49.0]),
                },
                dropped: EquipmentTransform::NeedsMeasurement,
                poses: Box::new([]),
            },
        ]
    }

    #[test]
    fn round_trips_and_looks_up_by_identifier() {
        let bytes = encode_equipment_catalog([1; 32], [2; 32], &sample()).unwrap();
        let catalog = RuntimeEquipmentCatalog::decode(&bytes).unwrap();
        assert_eq!(catalog.source_manifest_sha256(), [1; 32]);
        assert_eq!(catalog.entity_blob_sha256(), [2; 32]);
        assert_eq!(catalog.bindings().len(), 2);
        let trident = catalog.binding("minecraft:trident").unwrap();
        assert_eq!(
            trident.first_person.literal().unwrap().translation[0].get(),
            -7.0
        );
        assert!(catalog.binding("minecraft:absent").is_none());
    }

    #[test]
    fn mask_capabilities_round_trip_and_old_equipment_headers_require_a_rebuild() {
        for mask in [
            EquipmentColorMask::Dye,
            EquipmentColorMask::NoMask,
            EquipmentColorMask::Unresolved,
        ] {
            let mut bindings = sample();
            bindings[0].color_mask = mask;
            let bytes = encode_equipment_catalog([1; 32], [2; 32], &bindings).unwrap();
            let catalog = RuntimeEquipmentCatalog::decode(&bytes).unwrap();
            assert_eq!(catalog.bindings()[0].color_mask, mask);
            let mut stale = bytes;
            stale[8..12].copy_from_slice(&(EQUIPMENT_CARRIER_VERSION - 1).to_le_bytes());
            let error = RuntimeEquipmentCatalog::decode(&stale).unwrap_err();
            assert!(error.to_string().contains("rebuild with make assets"));
        }
    }

    #[test]
    fn poses_round_trip_and_must_be_sorted_by_key() {
        let scalar = |value: f32| ItemDisplayScalar::new(value).unwrap();
        let pose = |key: &str| AttachablePose {
            key: key.into(),
            bones: Box::new([AttachablePoseBone {
                bone: "left_wing".into(),
                translation: Some([scalar(4.5), scalar(4.0), scalar(-2.0)]),
                rotation: None,
                scale: Some([scalar(1.0), scalar(1.0), scalar(2.0)]),
            }]),
        };
        let mut bindings = sample();
        bindings[0].poses = Box::new([pose("default"), pose("sneaking")]);
        let bytes = encode_equipment_catalog([1; 32], [2; 32], &bindings).unwrap();
        let catalog = RuntimeEquipmentCatalog::decode(&bytes).unwrap();
        let helmet = catalog.binding("minecraft:diamond_helmet").unwrap();
        assert_eq!(helmet.pose("sneaking").unwrap().bones.len(), 1);
        assert!(helmet.pose("gliding").is_none());

        bindings[0].poses = Box::new([pose("sneaking"), pose("default")]);
        assert!(encode_equipment_catalog([1; 32], [2; 32], &bindings).is_err());
    }

    #[test]
    fn item_use_durations_round_trip_sorted_and_reject_zero_or_unordered() {
        let entry = |identifier: &str, ticks: u32| ItemUseDuration {
            identifier: identifier.into(),
            ticks,
        };
        let sorted = [
            entry("minecraft:apple", 32),
            entry("minecraft:honey_bottle", 40),
        ];
        let bytes =
            encode_equipment_catalog_full([1; 32], [2; 32], &sample(), &[], &sorted).unwrap();
        let catalog = RuntimeEquipmentCatalog::decode(&bytes).unwrap();
        assert_eq!(catalog.item_use_ticks("minecraft:honey_bottle"), Some(40));
        assert_eq!(catalog.item_use_ticks("minecraft:bow"), None);
        let unordered = [entry("minecraft:b", 1), entry("minecraft:a", 1)];
        assert!(
            encode_equipment_catalog_full([1; 32], [2; 32], &sample(), &[], &unordered).is_err()
        );
        assert!(
            encode_equipment_catalog_full(
                [1; 32],
                [2; 32],
                &sample(),
                &[],
                &[entry("minecraft:a", 0)]
            )
            .is_err()
        );
    }

    #[test]
    fn rejects_unordered_bindings_and_zero_provenance() {
        let mut reversed = sample();
        reversed.reverse();
        assert!(encode_equipment_catalog([1; 32], [2; 32], &reversed).is_err());
        assert!(encode_equipment_catalog([0; 32], [2; 32], &sample()).is_err());
    }

    #[test]
    fn rejects_tampered_envelope_and_payload() {
        let mut bytes = encode_equipment_catalog([1; 32], [2; 32], &sample()).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        assert!(RuntimeEquipmentCatalog::decode(&bytes).is_err());

        let mut unsupported = encode_equipment_catalog([1; 32], [2; 32], &sample()).unwrap();
        let next_version = EQUIPMENT_CARRIER_VERSION.checked_add(1).unwrap();
        unsupported[8..12].copy_from_slice(&next_version.to_le_bytes());
        assert!(RuntimeEquipmentCatalog::decode(&unsupported).is_err());
    }

    #[test]
    fn textures_round_trip_sorted_and_reject_bad_pixel_length() {
        let texture = |identifier: &str, width: u16, height: u16| EquipmentTexture {
            identifier: identifier.into(),
            width,
            height,
            rgba8: Arc::from(vec![7; usize::from(width) * usize::from(height) * 4]),
        };
        let textures = [texture("textures/a", 2, 1), texture("textures/b", 1, 2)];
        let bytes =
            encode_equipment_catalog_with_textures([1; 32], [2; 32], &sample(), &textures).unwrap();
        let catalog = RuntimeEquipmentCatalog::decode(&bytes).unwrap();
        assert_eq!(catalog.textures().len(), 2);
        assert_eq!(catalog.texture("textures/b").unwrap().height, 2);
        assert!(catalog.texture("textures/c").is_none());

        let mut bad = texture("textures/a", 2, 1);
        bad.rgba8 = Arc::from(vec![0; 3]);
        assert!(
            encode_equipment_catalog_with_textures([1; 32], [2; 32], &sample(), &[bad]).is_err()
        );
        let unordered = [texture("textures/b", 1, 1), texture("textures/a", 1, 1)];
        assert!(
            encode_equipment_catalog_with_textures([1; 32], [2; 32], &sample(), &unordered)
                .is_err()
        );
    }
}

#[cfg(test)]
mod wearable_category_tests {
    use super::{ArmorSlot, EquipmentCategory};

    #[test]
    fn declared_wearable_slot_routes_models_as_armor_there() {
        let head = Some(ArmorSlot::Helmet);
        let chest = ArmorSlot::Chestplate;
        assert_eq!(
            EquipmentCategory::Held.with_wearable_slot(head),
            EquipmentCategory::Armor {
                slot: ArmorSlot::Helmet
            }
        );
        assert_eq!(
            EquipmentCategory::Armor { slot: chest }.with_wearable_slot(head),
            EquipmentCategory::Armor {
                slot: ArmorSlot::Helmet
            }
        );
        assert_eq!(
            EquipmentCategory::ArmorAndHeld { slot: chest }.with_wearable_slot(head),
            EquipmentCategory::ArmorAndHeld {
                slot: ArmorSlot::Helmet
            }
        );
        for kept in [EquipmentCategory::Elytra, EquipmentCategory::Shield] {
            assert_eq!(kept.with_wearable_slot(head), kept);
        }
        assert_eq!(
            EquipmentCategory::Held.with_wearable_slot(None),
            EquipmentCategory::Held
        );
    }
}

#[cfg(test)]
#[path = "equipment/from_parts_tests.rs"]
mod from_parts_tests;
