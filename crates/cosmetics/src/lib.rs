//! Bounded catalog admission, immutable item handles and slot loadouts.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{
        LazyLock, OnceLock, RwLock,
        atomic::{AtomicU64, Ordering},
    },
};

pub mod emotes;
mod ownership;
pub use ownership::{owns, set_ownership};
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;

/// Number of supported slots, checked against the pinned wire schema.
pub const SLOT_COUNT: usize = 7;
pub const MAX_ITEMS: usize = 256;
pub const MAX_ASSET_BYTES: usize = 1024 * 1024;
pub type Slots = BTreeMap<String, Option<String>>;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Catalog {
    pub version: u64,
    pub items: Vec<Descriptor>,
    #[serde(default)]
    pub emotes: Vec<emotes::Descriptor>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Asset {
    pub url: String,
    pub sha256: String,
    pub bytes: usize,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Assets {
    pub geometry: Asset,
    pub texture: Asset,
    pub animation: Option<Asset>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct RenderFlags {
    pub double_sided: bool,
    /// Draws every opaque texel fullbright in the world; previews keep the authored texture.
    #[serde(default, skip_serializing_if = "is_false")]
    pub emissive: bool,
}

/// Omits disabled optional flags so catalogs written before they existed round-trip unchanged.
fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Descriptor {
    pub id: String,
    pub slot: String,
    pub display_name: String,
    pub tags: Vec<String>,
    pub free: bool,
    pub assets: Assets,
    pub geometry_id: String,
    pub attachment_bone: String,
    pub offset: [f32; 3],
    pub render_flags: RenderFlags,
}

impl Descriptor {
    /// Returns the wardrobe and render lane while retaining the published catalog slot.
    pub fn equipment_slot(&self) -> &str {
        let cape = cloth_cape_slot();
        if self.slot == cape.legacy_slot && self.tags.iter().any(|tag| *tag == cape.tag) {
            &cape.equipment_slot
        } else {
            &self.slot
        }
    }

    /// Reports whether a verified cloth controller can classify a legacy catalog entry.
    pub fn needs_cloth_classification(&self) -> bool {
        let cape = cloth_cape_slot();
        self.slot == cape.legacy_slot && self.equipment_slot() == self.slot
    }
}

/// An immutable admitted item; handles remain valid when a catalog refreshes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Item(u16);
static ITEMS: RwLock<Vec<&'static Descriptor>> = RwLock::new(Vec::new());

/// Until the first activation, every newest admitted revision is visible.
#[derive(Default)]
struct Visible {
    activated: bool,
    ordered: Vec<Item>,
    by_id: HashMap<&'static str, Item>,
}

static ACTIVE: LazyLock<RwLock<Visible>> = LazyLock::new(RwLock::default);
static GENERATION: AtomicU64 = AtomicU64::new(0);

impl Item {
    /// Finds an immutable revision even if a newer one is active.
    pub fn admitted(descriptor: &Descriptor) -> Option<Self> {
        ITEMS
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .iter()
            .position(|item| *item == descriptor)
            .map(|index| Self(index as u16))
    }

    /// Installs metadata after its renderer has admitted every asset; bounds lifetime allocations.
    pub fn admit(descriptor: Descriptor) -> Option<Self> {
        let mut items = ITEMS.write().unwrap_or_else(|error| error.into_inner());
        if let Some(index) = items.iter().position(|item| **item == descriptor) {
            return Some(Self(index as u16));
        }
        if items.len() == MAX_ITEMS {
            return None;
        }
        let item = Self(items.len() as u16);
        let descriptor: &'static Descriptor = Box::leak(Box::new(descriptor));
        items.push(descriptor);
        let mut active = ACTIVE.write().unwrap_or_else(|error| error.into_inner());
        if !active.activated {
            if let Some(old) = active.by_id.insert(&descriptor.id, item) {
                active.ordered.retain(|entry| *entry != old);
            }
            active.ordered.push(item);
        }
        GENERATION.fetch_add(1, Ordering::Release);
        Some(item)
    }

    /// Identifies catalog changes without copying its items on unchanged frames.
    pub fn generation() -> u64 {
        GENERATION.load(Ordering::Acquire)
    }

    /// Resolves the newest admitted revision of an identifier, ignoring unknown items.
    pub fn from_id(id: &str) -> Option<Self> {
        ACTIVE
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .by_id
            .get(id)
            .copied()
    }

    /// Lists the currently admitted metadata in catalog order, excluding superseded revisions.
    pub fn all() -> Vec<Self> {
        ACTIVE
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .ordered
            .clone()
    }

    /// Returns immutable metadata shared by the gallery, renderer and wire selection.
    pub fn descriptor(self) -> &'static Descriptor {
        #[cfg(test)]
        tests::DESCRIPTOR_READS.set(tests::DESCRIPTOR_READS.get() + 1);
        ITEMS.read().unwrap_or_else(|error| error.into_inner())[usize::from(self.0)]
    }

    /// Returns the namespaced wire and persistence identifier.
    pub fn id(self) -> &'static str {
        &self.descriptor().id
    }
    /// Returns the catalog's player-facing name.
    pub fn name(self) -> &'static str {
        &self.descriptor().display_name
    }
    /// Reports whether the free flag or current authenticated session permits wearing this item.
    pub fn is_owned(self) -> bool {
        self.descriptor().free || owns(self.id())
    }
    /// Returns the artwork cache key for the admitted texture revision.
    pub fn texture_key(self) -> String {
        format!(
            "cosmetic-texture:{}:{}",
            self.id(),
            self.descriptor().assets.texture.sha256
        )
    }
    /// Returns the artwork cache key for this geometry revision.
    pub fn thumbnail_key(self) -> String {
        format!("cosmetic-thumbnail:{}:{}", self.id(), self.0)
    }
    /// Returns a renderer-local stable geometry index.
    pub fn index(self) -> u16 {
        self.0
    }
}

/// Replaces the visible catalog after all supported assets have been admitted.
pub fn activate(ids: &[String]) {
    let items = ITEMS.read().unwrap_or_else(|error| error.into_inner());
    let active: Vec<_> = ids
        .iter()
        .filter_map(|id| {
            items
                .iter()
                .rposition(|item| item.id == *id)
                .map(|index| Item(index as u16))
        })
        .collect();
    let mut current = ACTIVE.write().unwrap_or_else(|error| error.into_inner());
    if !current.activated || current.ordered != active {
        current.by_id = active
            .iter()
            .map(|&item| (items[usize::from(item.0)].id.as_str(), item))
            .collect();
        current.ordered = active;
        current.activated = true;
        GENERATION.fetch_add(1, Ordering::Release);
    }
}

impl Asset {
    /// Checks declared size and digest before decoding or reading an object from the disk cache.
    pub fn verifies(&self, bytes: &[u8]) -> bool {
        self.bytes <= MAX_ASSET_BYTES
            && self.bytes == bytes.len()
            && format!("{:x}", Sha256::digest(bytes)) == self.sha256
    }
}

/// Reads the supported slot vocabulary from the pinned server schema.
pub fn known_slot(slot: &str) -> bool {
    slot_index(slot).is_some()
}

/// Returns a stable slot index from the pinned schema for attachment layers.
pub fn slot_index(slot: &str) -> Option<usize> {
    known_slots().iter().position(|known| known == slot)
}

/// Lists the pinned schema's slot vocabulary in its stable attachment-layer order.
pub fn known_slots() -> &'static [String] {
    static SLOTS: OnceLock<Vec<String>> = OnceLock::new();
    SLOTS.get_or_init(|| {
        let schema: serde_json::Value =
            serde_json::from_str(include_str!("../../../core/cinnabarapi/schema/v1.json"))
                .expect("pinned API schema");
        schema["$defs"]["CosmeticSlot"]["x-known-slots"]
            .as_array()
            .expect("slot vocabulary")
            .iter()
            .map(|slot| slot.as_str().expect("slot name").to_owned())
            .collect()
    })
}

#[derive(Deserialize)]
struct ClothCapeSlot {
    tag: String,
    legacy_slot: String,
    equipment_slot: String,
}

/// Reads the alias and the new lane from the server schema.
fn cloth_cape_slot() -> &'static ClothCapeSlot {
    static SLOT: OnceLock<ClothCapeSlot> = OnceLock::new();
    SLOT.get_or_init(|| {
        let schema: serde_json::Value =
            serde_json::from_str(include_str!("../../../core/cinnabarapi/schema/v1.json"))
                .expect("pinned API schema");
        serde_json::from_value(schema["$defs"]["CosmeticSlot"]["x-cloth-cape"].clone())
            .expect("cloth cape equipment slot")
    })
}

/// The reserved catalog tag for items assigned to the independent cloth cape slot.
pub fn cloth_cape_tag() -> &'static str {
    &cloth_cape_slot().tag
}

/// Uses the legacy wire slot for a solo cape so an older peer can still draw it.
pub fn wire_slot(item: Item, items: &[Item]) -> &'static str {
    let descriptor = item.descriptor();
    let slot = descriptor.equipment_slot();
    if slot == cloth_cape_slot().equipment_slot
        && !items
            .iter()
            .any(|other| other.descriptor().equipment_slot() == descriptor.slot)
    {
        &descriptor.slot
    } else {
        slot
    }
}

/// Moves an old cloth cape selection once the catalog can identify it.
pub fn normalize_slots(slots: &mut Slots) {
    let cape = cloth_cape_slot();
    if slots
        .get(&cape.legacy_slot)
        .and_then(Option::as_deref)
        .and_then(Item::from_id)
        .is_some_and(|item| item.descriptor().equipment_slot() == cape.equipment_slot)
    {
        let selection = slots
            .remove(&cape.legacy_slot)
            .expect("recognized legacy selection");
        slots
            .entry(cape.equipment_slot.clone())
            .or_insert(selection);
    }
}

/// Returns one currently owned selection, accepting an old cape saved in the back slot.
pub fn worn_in(slots: &Slots, slot: &str) -> Option<Item> {
    let cape = cloth_cape_slot();
    let saved = slots.get(slot).or_else(|| {
        (slot == cape.equipment_slot)
            .then(|| slots.get(&cape.legacy_slot))
            .flatten()
    })?;
    let item = Item::from_id(saved.as_deref()?)?;
    (item.descriptor().equipment_slot() == slot && item.is_owned()).then_some(item)
}

/// Rejects unsafe metadata while ignoring item kinds this client cannot render.
pub fn supported(item: &Descriptor) -> bool {
    known_slot(&item.slot)
        && item.id.len() <= 128
        && item
            .id
            .split_once(':')
            .is_some_and(|(namespace, name)| !namespace.is_empty() && !name.is_empty())
        && item.display_name.len() <= 80
        && !item.display_name.is_empty()
        && item.attachment_bone.len() <= 64
        && !item.attachment_bone.is_empty()
        && item
            .offset
            .iter()
            .all(|value| value.is_finite() && value.abs() <= 4.0)
        && [&item.assets.geometry, &item.assets.texture]
            .into_iter()
            .chain(item.assets.animation.iter())
            .all(valid_asset)
}

/// Checks common content-addressed asset metadata before any disk or network access.
pub fn valid_asset(asset: &Asset) -> bool {
    asset.bytes > 0
        && asset.bytes <= MAX_ASSET_BYTES
        && asset.sha256.len() == 64
        && asset
            .sha256
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Resolves compatible selections, giving an explicit cape choice precedence over the alias.
pub fn resolve(slots: &Slots, owns: impl Fn(&str) -> bool) -> Vec<Item> {
    slots
        .iter()
        .filter_map(|(slot, id)| {
            if !known_slot(slot) {
                return None;
            }
            let item = Item::from_id(id.as_deref()?)?;
            let descriptor = item.descriptor();
            let equipment_slot = descriptor.equipment_slot();
            let matches_slot = equipment_slot == slot
                || (descriptor.slot == *slot && !slots.contains_key(equipment_slot));
            (matches_slot && (descriptor.free || owns(&descriptor.id))).then_some(item)
        })
        .collect()
}

#[cfg(test)]
mod tests;
