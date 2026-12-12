//! Compiled item thumbnails and raw sprite sources from the pinned pack.
//! Processed thumbnails use the entity carrier's `(identifier, metadata)` keys;
//! source-filename bindings preserve unprocessed pixels for pack inheritance.
//!
//! Like the HUD and localization carriers, the carrier is provenance-pinned
//! to the canonical `assets/vanilla-source.json` identity and required at
//! startup: hotbar and offhand icons are player-facing pixels, so a missing,
//! malformed, oversized, or stale carrier is a fatal, actionable error
//! rather than a silent degrade. Alias keys reference deduplicated sprite
//! records so metadata variants never duplicate pixels.

use std::sync::Arc;

use sha2::{Digest, Sha256};

use crate::AssetError;

mod atlas;
mod block;
mod sources;
pub use atlas::{SpawnEggAtlas, spawn_egg_atlas};
pub use sources::IconSource;
pub mod dial;
pub use block::{
    BLOCK_ITEM_FACE_SIDE, BLOCK_ITEM_SHEET_GRID, BLOCK_ITEM_SHEET_SIZE, IconBlockModel,
    IconBlockSheet, MAX_ICON_BLOCK_SHEETS, compose_block_item_sheet,
};

pub const ICON_CARRIER_MAGIC: [u8; 8] = *b"MCBEICO1";
pub const ICON_CARRIER_VERSION: u32 = 1;
const BLOCK_ICON_CARRIER_MAGIC: [u8; 8] = *b"MCBEICO2";
const BLOCK_ICON_CARRIER_VERSION: u32 = 2;
/// Adds the block model thumbnail table after the carried sheets.
const MODEL_ICON_CARRIER_MAGIC: [u8; 8] = *b"MCBEICO3";
const MODEL_ICON_CARRIER_VERSION: u32 = 3;
const SOURCE_ICON_CARRIER_MAGIC: [u8; 8] = *b"MCBEICO4";
const SOURCE_ICON_CARRIER_VERSION: u32 = 4;
/// Separates carried sprites from their GUI model thumbnails.
const HELD_ICON_CARRIER_MAGIC: [u8; 8] = *b"MCBEICO5";
const HELD_ICON_CARRIER_VERSION: u32 = 5;
/// Adds independent GUI cube artwork after the raw source bindings.
const GUI_ICON_CARRIER_MAGIC: [u8; 8] = *b"MCBEICO6";
const GUI_ICON_CARRIER_VERSION: u32 = 6;
mod gui_sheets;
const MODEL_ROW_BYTES: usize = 8;
const HELD_MODEL_ROW_BYTES: usize = MODEL_ROW_BYTES + std::mem::size_of::<u32>();
const NO_HELD_ICON: u32 = u32::MAX;
/// Shared sprite budget for item thumbnails, carried artwork and raw source bindings.
pub const MAX_ICON_SPRITES: usize = crate::item::MAX_ITEM_VISUALS;
/// One entry per item visual plus one per alias at most.
pub const MAX_ICON_ENTRIES: usize =
    crate::item::MAX_ITEM_VISUALS + crate::item::MAX_ITEM_VISUAL_ALIASES;
pub const MAX_ICON_KEY_BYTES: usize = crate::item::MAX_ITEM_IDENTIFIER_BYTES;
/// Vanilla item sprites are 16x16 with a handful of 32x32 outliers; anything
/// larger is not a flat inventory icon.
pub const MAX_ICON_SIDE: u32 = 64;
pub const MAX_ICON_CARRIER_BYTES: usize = 16 * 1024 * 1024;
const HEADER_BYTES: usize = 64;
const HASH_BYTES: usize = 32;

/// One deduplicated RGBA8 sprite.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IconSprite {
    pub width: u16,
    pub height: u16,
    pub rgba8: Arc<[u8]>,
}

/// One `(identifier, metadata)` key resolving to a sprite index.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IconEntry {
    pub identifier: Box<str>,
    pub metadata: u32,
    pub sprite: u32,
}

/// Decoded, validated icon catalog with binary-search lookup.
pub struct RuntimeIconCatalog {
    carrier_identity: [u8; 32],
    source_manifest_sha256: [u8; 32],
    sprites: Arc<[IconSprite]>,
    entries: Arc<[IconEntry]>,
    block_sheets: Arc<[IconBlockSheet]>,
    gui_block_sheets: Arc<[IconBlockSheet]>,
    block_models: Arc<[IconBlockModel]>,
    sources: Option<Arc<[IconSource]>>,
}

impl std::fmt::Debug for RuntimeIconCatalog {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RuntimeIconCatalog")
            .field("sprites", &self.sprites.len())
            .field("entries", &self.entries.len())
            .field("block_sheets", &self.block_sheets.len())
            .field("block_models", &self.block_models.len())
            .finish_non_exhaustive()
    }
}

impl RuntimeIconCatalog {
    pub fn decode(bytes: &[u8]) -> Result<Self, AssetError> {
        if bytes.len() > MAX_ICON_CARRIER_BYTES {
            return Err(invalid("icon carrier exceeds bound"));
        }
        if bytes.len() < HEADER_BYTES + HASH_BYTES {
            return Err(invalid("unsupported icon carrier header"));
        }
        let version = read_u32(bytes, 8)?;
        let gui_routed =
            bytes[..8] == GUI_ICON_CARRIER_MAGIC && version == GUI_ICON_CARRIER_VERSION;
        let held_routed = gui_routed
            || (bytes[..8] == HELD_ICON_CARRIER_MAGIC && version == HELD_ICON_CARRIER_VERSION);
        let source_routed = held_routed
            || (bytes[..8] == SOURCE_ICON_CARRIER_MAGIC && version == SOURCE_ICON_CARRIER_VERSION);
        let modelled = source_routed
            || (bytes[..8] == MODEL_ICON_CARRIER_MAGIC && version == MODEL_ICON_CARRIER_VERSION);
        let carried = modelled
            || (bytes[..8] == BLOCK_ICON_CARRIER_MAGIC && version == BLOCK_ICON_CARRIER_VERSION);
        if !carried && (bytes[..8] != ICON_CARRIER_MAGIC || version != ICON_CARRIER_VERSION) {
            return Err(invalid("unsupported icon carrier header"));
        }
        let sprite_count = read_u32(bytes, 12)? as usize;
        let entry_count = read_u32(bytes, 16)? as usize;
        let block_sheet_count = read_u32(bytes, 20)? as usize;
        if !carried && block_sheet_count != 0 {
            return Err(invalid("noncanonical icon carrier padding"));
        }
        let source_manifest_sha256 = read_array::<32>(bytes, 24)?;
        let payload_end = usize::try_from(u64::from_le_bytes(read_array(bytes, 56)?))
            .map_err(|_| invalid("icon carrier payload exceeds platform"))?;
        if sprite_count > MAX_ICON_SPRITES
            || entry_count > MAX_ICON_ENTRIES
            || block_sheet_count > MAX_ICON_BLOCK_SHEETS
            || payload_end < HEADER_BYTES
            || bytes.len()
                != payload_end
                    .checked_add(HASH_BYTES)
                    .ok_or_else(|| invalid("icon carrier length overflow"))?
        {
            return Err(invalid("noncanonical icon carrier layout"));
        }
        let carrier_identity: [u8; 32] = Sha256::digest(&bytes[..payload_end]).into();
        if carrier_identity[..] != bytes[payload_end..] {
            return Err(invalid("icon carrier envelope hash mismatch"));
        }

        let mut cursor = HEADER_BYTES;
        let mut sprites = Vec::with_capacity(sprite_count);
        for _ in 0..sprite_count {
            let width = read_u16(bytes, cursor)?;
            let height = read_u16(bytes, cursor + 2)?;
            cursor += 4;
            if width == 0
                || height == 0
                || u32::from(width) > MAX_ICON_SIDE
                || u32::from(height) > MAX_ICON_SIDE
            {
                return Err(invalid("icon sprite dimensions exceed bounds"));
            }
            let pixel_bytes = usize::from(width) * usize::from(height) * 4;
            let end = cursor
                .checked_add(pixel_bytes)
                .filter(|end| *end <= payload_end)
                .ok_or_else(|| invalid("icon sprite pixels run past the payload"))?;
            sprites.push(IconSprite {
                width,
                height,
                rgba8: Arc::from(&bytes[cursor..end]),
            });
            cursor = end;
        }

        let mut entries: Vec<IconEntry> = Vec::with_capacity(entry_count);
        for _ in 0..entry_count {
            let key_length = usize::from(read_u16(bytes, cursor)?);
            cursor += 2;
            if key_length == 0 || key_length > MAX_ICON_KEY_BYTES {
                return Err(invalid("icon entry key exceeds bounds"));
            }
            let key_end = cursor
                .checked_add(key_length)
                .filter(|end| *end <= payload_end)
                .ok_or_else(|| invalid("icon entry key runs past the payload"))?;
            let identifier = std::str::from_utf8(&bytes[cursor..key_end])
                .map_err(|_| invalid("icon entry key is not UTF-8"))?;
            cursor = key_end;
            let metadata = read_u32(bytes, cursor)?;
            let sprite = read_u32(bytes, cursor + 4)?;
            cursor += 8;
            if sprite as usize >= sprites.len() {
                return Err(invalid("icon entry references a missing sprite"));
            }
            // Strictly ascending keys give canonical bytes and binary search.
            if entries.last().is_some_and(|previous| {
                (previous.identifier.as_ref(), previous.metadata) >= (identifier, metadata)
            }) {
                return Err(invalid("icon entries are not strictly sorted"));
            }
            entries.push(IconEntry {
                identifier: identifier.into(),
                metadata,
                sprite,
            });
        }
        let mut block_sheets = Vec::with_capacity(block_sheet_count);
        for _ in 0..block_sheet_count {
            block_sheets.push(IconBlockSheet {
                visual: crate::BlockVisualId(read_u32(bytes, cursor)?),
                sprite: read_u32(bytes, cursor + 4)?,
            });
            cursor += 8;
        }
        block::validate(&block_sheets, &sprites)?;
        let mut block_models = Vec::new();
        if modelled {
            let count = read_u32(bytes, cursor)? as usize;
            cursor += 4;
            if count > MAX_ICON_SPRITES {
                return Err(invalid("block model thumbnail count exceeds bound"));
            }
            block_models.reserve(count);
            for _ in 0..count {
                block_models.push(IconBlockModel {
                    sprite: read_u32(bytes, cursor)?,
                    visual: crate::BlockVisualId(read_u32(bytes, cursor + 4)?),
                    held_sprite: if held_routed {
                        let sprite = read_u32(bytes, cursor + MODEL_ROW_BYTES)?;
                        (sprite != NO_HELD_ICON).then_some(sprite)
                    } else {
                        None
                    },
                });
                cursor += if held_routed {
                    HELD_MODEL_ROW_BYTES
                } else {
                    MODEL_ROW_BYTES
                };
            }
            block::validate_models(&block_models, &sprites)?;
        }
        let sources = if source_routed {
            Some(sources::decode(bytes, &mut cursor, payload_end, sprites.len())?.into())
        } else {
            None
        };
        let gui_block_sheets = if gui_routed {
            gui_sheets::decode(bytes, &mut cursor, payload_end, &sprites)?
        } else {
            Vec::new()
        };
        if cursor != payload_end {
            return Err(invalid("trailing icon carrier payload"));
        }
        Ok(Self {
            carrier_identity,
            source_manifest_sha256,
            sprites: sprites.into(),
            entries: entries.into(),
            block_sheets: block_sheets.into(),
            gui_block_sheets: gui_block_sheets.into(),
            block_models: block_models.into(),
            sources,
        })
    }

    /// Identifies all decoded routes, sheets, models and pixels for persistent subscribers.
    pub const fn carrier_identity(&self) -> [u8; 32] {
        self.carrier_identity
    }

    #[must_use]
    pub const fn source_manifest_sha256(&self) -> [u8; 32] {
        self.source_manifest_sha256
    }

    #[must_use]
    pub fn sprites(&self) -> &[IconSprite] {
        &self.sprites
    }

    #[must_use]
    pub fn entries(&self) -> &[IconEntry] {
        &self.entries
    }

    /// Raw sprite-source bindings, independent of processed item thumbnails and atlas indices.
    #[must_use]
    pub fn sources(&self) -> Option<&[IconSource]> {
        self.sources.as_deref()
    }

    /// Native carried faces, already resolved from the pack's item-specific texture colors.
    #[must_use]
    pub fn block_sheets(&self) -> &[IconBlockSheet] {
        &self.block_sheets
    }

    /// Independent inventory face sheets; held rendering continues to use `block_sheets`.
    pub fn gui_block_sheets(&self) -> &[IconBlockSheet] {
        &self.gui_block_sheets
    }

    /// Thumbnails rasterised from world block geometry, by sprite index.
    #[must_use]
    pub fn block_models(&self) -> &[IconBlockModel] {
        &self.block_models
    }

    /// Resolves carried artwork independently of a block's processed GUI thumbnail.
    #[must_use]
    pub fn lookup_held_index(&self, identifier: &str, metadata: u32) -> Option<usize> {
        let sprite = self.lookup_index(identifier, metadata)?;
        let held = self
            .block_models
            .binary_search_by_key(&(sprite as u32), |model| model.sprite)
            .ok()
            .and_then(|index| self.block_models[index].held_sprite);
        Some(held.map_or(sprite, |index| index as usize))
    }

    /// The sprite for one `(identifier, metadata)` item-visual key, falling
    /// back to the metadata-0 variant exactly like the visual-route lookup.
    #[must_use]
    pub fn lookup(&self, identifier: &str, metadata: u32) -> Option<&IconSprite> {
        self.lookup_index(identifier, metadata)
            .map(|index| &self.sprites[index])
    }

    /// Returns the canonical sprite index for one `(identifier, metadata)`
    /// visual key, falling back to metadata 0 when the exact variant is not
    /// carried. The index is stable with the carrier and can be paired with
    /// a render-time atlas reference.
    #[must_use]
    pub fn lookup_index(&self, identifier: &str, metadata: u32) -> Option<usize> {
        self.lookup_exact_index(identifier, metadata).or_else(|| {
            (metadata != 0)
                .then(|| self.lookup_exact_index(identifier, 0))
                .flatten()
        })
    }

    fn lookup_exact_index(&self, identifier: &str, metadata: u32) -> Option<usize> {
        self.entries
            .binary_search_by(|entry| {
                (entry.identifier.as_ref(), entry.metadata).cmp(&(identifier, metadata))
            })
            .ok()
            .map(|index| self.entries[index].sprite as usize)
    }
}

/// Encodes deduplicated sprites and sorted entries into canonical bytes.
pub fn encode_icon_catalog(
    source_manifest_sha256: [u8; 32],
    sprites: &[IconSprite],
    entries: &[IconEntry],
) -> Result<Vec<u8>, AssetError> {
    encode_icon_catalog_with_block_sheets(source_manifest_sha256, sprites, entries, &[])
}

/// Extends the provenance-pinned sprite pool with held-block face-sheet bindings.
/// An empty binding table retains the legacy sprite-only carrier layout.
pub fn encode_icon_catalog_with_block_sheets(
    source_manifest_sha256: [u8; 32],
    sprites: &[IconSprite],
    entries: &[IconEntry],
    block_sheets: &[IconBlockSheet],
) -> Result<Vec<u8>, AssetError> {
    encode_icon_catalog_with_blocks(source_manifest_sha256, sprites, entries, block_sheets, &[])
}

/// Also binds block model thumbnails to the world states they were rasterised from. Empty
/// tables keep the earlier layouts byte for byte.
pub fn encode_icon_catalog_with_blocks(
    source_manifest_sha256: [u8; 32],
    sprites: &[IconSprite],
    entries: &[IconEntry],
    block_sheets: &[IconBlockSheet],
    block_models: &[IconBlockModel],
) -> Result<Vec<u8>, AssetError> {
    encode(
        source_manifest_sha256,
        sprites,
        entries,
        block_sheets,
        block_models,
        None,
        &[],
    )
}

/// Encodes raw source-filename bindings alongside independently processed item thumbnails.
pub fn encode_icon_catalog_with_sources(
    source_manifest_sha256: [u8; 32],
    sprites: &[IconSprite],
    entries: &[IconEntry],
    block_sheets: &[IconBlockSheet],
    block_models: &[IconBlockModel],
    sources: &[IconSource],
) -> Result<Vec<u8>, AssetError> {
    encode(
        source_manifest_sha256,
        sprites,
        entries,
        block_sheets,
        block_models,
        Some(sources),
        &[],
    )
}

/// Encodes independent inventory cube sheets alongside held artwork and source bindings.
pub fn encode_icon_catalog_with_gui_cube_sheets(
    source_manifest_sha256: [u8; 32],
    sprites: &[IconSprite],
    entries: &[IconEntry],
    block_sheets: &[IconBlockSheet],
    block_models: &[IconBlockModel],
    sources: &[IconSource],
    gui_block_sheets: &[IconBlockSheet],
) -> Result<Vec<u8>, AssetError> {
    encode(
        source_manifest_sha256,
        sprites,
        entries,
        block_sheets,
        block_models,
        Some(sources),
        gui_block_sheets,
    )
}

/// Shares bounded sprite and binding serialization across supported carrier versions.
fn encode(
    source_manifest_sha256: [u8; 32],
    sprites: &[IconSprite],
    entries: &[IconEntry],
    block_sheets: &[IconBlockSheet],
    block_models: &[IconBlockModel],
    sources: Option<&[IconSource]>,
    gui_block_sheets: &[IconBlockSheet],
) -> Result<Vec<u8>, AssetError> {
    if sprites.len() > MAX_ICON_SPRITES || entries.len() > MAX_ICON_ENTRIES {
        return Err(invalid("icon sprite or entry count exceeds bound"));
    }
    block::validate(block_sheets, sprites)?;
    block::validate_models(block_models, sprites)?;
    block::validate(gui_block_sheets, sprites)?;
    let gui_routed = !gui_block_sheets.is_empty();
    let held_routed = gui_routed || block_models.iter().any(|model| model.held_sprite.is_some());
    let mut payload = Vec::new();
    for sprite in sprites {
        if sprite.width == 0
            || sprite.height == 0
            || u32::from(sprite.width) > MAX_ICON_SIDE
            || u32::from(sprite.height) > MAX_ICON_SIDE
            || sprite.rgba8.len() != usize::from(sprite.width) * usize::from(sprite.height) * 4
        {
            return Err(invalid("icon sprite dimensions or pixels exceed bounds"));
        }
        crate::encoding::append_bounded(
            &mut payload,
            &sprite.width.to_le_bytes(),
            MAX_ICON_CARRIER_BYTES,
            HEADER_BYTES + HASH_BYTES,
        )
        .ok_or_else(|| invalid("icon carrier exceeds bound"))?;
        crate::encoding::append_bounded(
            &mut payload,
            &sprite.height.to_le_bytes(),
            MAX_ICON_CARRIER_BYTES,
            HEADER_BYTES + HASH_BYTES,
        )
        .ok_or_else(|| invalid("icon carrier exceeds bound"))?;
        crate::encoding::append_bounded(
            &mut payload,
            &sprite.rgba8,
            MAX_ICON_CARRIER_BYTES,
            HEADER_BYTES + HASH_BYTES,
        )
        .ok_or_else(|| invalid("icon carrier exceeds bound"))?;
    }
    let mut previous: Option<(&str, u32)> = None;
    for entry in entries {
        if entry.identifier.is_empty()
            || entry.identifier.len() > MAX_ICON_KEY_BYTES
            || entry.sprite as usize >= sprites.len()
        {
            return Err(invalid("icon entry key or sprite reference exceeds bounds"));
        }
        if previous.is_some_and(|previous| previous >= (entry.identifier.as_ref(), entry.metadata))
        {
            return Err(invalid("icon entries are not strictly sorted"));
        }
        crate::encoding::append_bounded(
            &mut payload,
            &(entry.identifier.len() as u16).to_le_bytes(),
            MAX_ICON_CARRIER_BYTES,
            HEADER_BYTES + HASH_BYTES,
        )
        .ok_or_else(|| invalid("icon carrier exceeds bound"))?;
        crate::encoding::append_bounded(
            &mut payload,
            entry.identifier.as_bytes(),
            MAX_ICON_CARRIER_BYTES,
            HEADER_BYTES + HASH_BYTES,
        )
        .ok_or_else(|| invalid("icon carrier exceeds bound"))?;
        crate::encoding::append_bounded(
            &mut payload,
            &entry.metadata.to_le_bytes(),
            MAX_ICON_CARRIER_BYTES,
            HEADER_BYTES + HASH_BYTES,
        )
        .ok_or_else(|| invalid("icon carrier exceeds bound"))?;
        crate::encoding::append_bounded(
            &mut payload,
            &entry.sprite.to_le_bytes(),
            MAX_ICON_CARRIER_BYTES,
            HEADER_BYTES + HASH_BYTES,
        )
        .ok_or_else(|| invalid("icon carrier exceeds bound"))?;
        previous = Some((entry.identifier.as_ref(), entry.metadata));
    }
    for sheet in block_sheets {
        crate::encoding::append_bounded(
            &mut payload,
            &sheet.visual.0.to_le_bytes(),
            MAX_ICON_CARRIER_BYTES,
            HEADER_BYTES + HASH_BYTES,
        )
        .ok_or_else(|| invalid("icon carrier exceeds bound"))?;
        crate::encoding::append_bounded(
            &mut payload,
            &sheet.sprite.to_le_bytes(),
            MAX_ICON_CARRIER_BYTES,
            HEADER_BYTES + HASH_BYTES,
        )
        .ok_or_else(|| invalid("icon carrier exceeds bound"))?;
    }
    if held_routed || !block_models.is_empty() || sources.is_some() {
        let row_bytes = if held_routed {
            HELD_MODEL_ROW_BYTES
        } else {
            MODEL_ROW_BYTES
        };
        let mut table = Vec::with_capacity(4 + block_models.len() * row_bytes);
        table.extend_from_slice(&(block_models.len() as u32).to_le_bytes());
        for model in block_models {
            table.extend_from_slice(&model.sprite.to_le_bytes());
            table.extend_from_slice(&model.visual.0.to_le_bytes());
            if held_routed {
                table.extend_from_slice(&model.held_sprite.unwrap_or(NO_HELD_ICON).to_le_bytes());
            }
        }
        crate::encoding::append_bounded(
            &mut payload,
            &table,
            MAX_ICON_CARRIER_BYTES,
            HEADER_BYTES + HASH_BYTES,
        )
        .ok_or_else(|| invalid("icon carrier exceeds bound"))?;
    }
    if held_routed || sources.is_some() {
        sources::encode(&mut payload, sources.unwrap_or_default(), sprites.len())?;
    }
    if gui_routed {
        gui_sheets::encode(&mut payload, gui_block_sheets)?;
    }
    let payload_end = HEADER_BYTES
        .checked_add(payload.len())
        .filter(|end| end + HASH_BYTES <= MAX_ICON_CARRIER_BYTES)
        .ok_or_else(|| invalid("icon carrier exceeds bound"))?;
    let mut bytes = vec![0u8; HEADER_BYTES];
    let (magic, version) = if gui_routed {
        (GUI_ICON_CARRIER_MAGIC, GUI_ICON_CARRIER_VERSION)
    } else if held_routed {
        (HELD_ICON_CARRIER_MAGIC, HELD_ICON_CARRIER_VERSION)
    } else if sources.is_some() {
        (SOURCE_ICON_CARRIER_MAGIC, SOURCE_ICON_CARRIER_VERSION)
    } else if !block_models.is_empty() {
        (MODEL_ICON_CARRIER_MAGIC, MODEL_ICON_CARRIER_VERSION)
    } else if block_sheets.is_empty() {
        (ICON_CARRIER_MAGIC, ICON_CARRIER_VERSION)
    } else {
        (BLOCK_ICON_CARRIER_MAGIC, BLOCK_ICON_CARRIER_VERSION)
    };
    bytes[..8].copy_from_slice(&magic);
    bytes[8..12].copy_from_slice(&version.to_le_bytes());
    bytes[12..16].copy_from_slice(&(sprites.len() as u32).to_le_bytes());
    bytes[16..20].copy_from_slice(&(entries.len() as u32).to_le_bytes());
    bytes[20..24].copy_from_slice(&(block_sheets.len() as u32).to_le_bytes());
    bytes[24..56].copy_from_slice(&source_manifest_sha256);
    bytes[56..64].copy_from_slice(&(payload_end as u64).to_le_bytes());
    bytes.extend_from_slice(&payload);
    let digest = Sha256::digest(&bytes);
    bytes.extend_from_slice(&digest);
    Ok(bytes)
}

fn read_u16(bytes: &[u8], offset: usize) -> Result<u16, AssetError> {
    Ok(u16::from_le_bytes(read_array(bytes, offset)?))
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, AssetError> {
    Ok(u32::from_le_bytes(read_array(bytes, offset)?))
}

fn read_array<const N: usize>(bytes: &[u8], offset: usize) -> Result<[u8; N], AssetError> {
    bytes
        .get(
            offset
                ..offset
                    .checked_add(N)
                    .ok_or_else(|| invalid("icon carrier field overflow"))?,
        )
        .ok_or_else(|| invalid("truncated icon carrier field"))?
        .try_into()
        .map_err(|_| invalid("invalid icon carrier field"))
}

fn invalid(detail: impl Into<Box<str>>) -> AssetError {
    AssetError::InvalidCompiledAssets {
        detail: detail.into(),
    }
}
