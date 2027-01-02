//! Borrowed identities and header facts from the hash-checked pinned block registry.

use std::{str, sync::OnceLock};

use super::{
    Reader,
    schema::{
        MAX_COLLISION_BOXES, MAX_REGISTRY_RECORDS, MAX_REGISTRY_STATE_BYTES, RECORD_HEADER_BYTES,
        REGISTRY_MAGIC, read_collision_box, read_record_header, read_registry_metadata,
    },
};
use crate::{
    AssetError, BeaconTint, BlockFlags, ContributorRole, ModelFamily, NetworkIdMode,
    RegistryRecord, registry::BlockTraits,
};

/// Borrowed identity text and header facts, without decoded collision or state facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegistryIdentity<'a> {
    pub sequential_id: u32,
    pub network_hash: u32,
    pub name: &'a str,
    pub canonical_state: &'a str,
    pub flags: BlockFlags,
    pub model_family: ModelFamily,
    pub contributor_role: ContributorRole,
    pub beacon_tint: BeaconTint,
    pub traits: BlockTraits,
}

impl<'a> From<&'a RegistryRecord> for RegistryIdentity<'a> {
    fn from(record: &'a RegistryRecord) -> Self {
        Self {
            sequential_id: record.sequential_id,
            network_hash: record.network_hash,
            name: &record.name,
            canonical_state: &record.canonical_state,
            flags: record.flags,
            model_family: record.model_family,
            contributor_role: record.contributor_role,
            beacon_tint: record.beacon_tint,
            traits: record.traits,
        }
    }
}

/// Returns exact pinned name/state text without decoding the registry's semantic facts.
/// The immutable index borrows the embedded bytes; startup remains responsible for full validation.
pub fn pinned_block_identity(sequential_id: u32) -> Option<(&'static str, &'static str)> {
    let identity = pinned_identity(sequential_id)?;
    Some((identity.name, identity.canonical_state))
}

/// Returns the pinned model family without decoding collision or state payloads.
pub fn pinned_block_model_family(sequential_id: u32) -> Option<ModelFamily> {
    Some(pinned_identity(sequential_id)?.model_family)
}

/// Shares the borrowed identity index across name, state and family lookups.
fn pinned_identity(sequential_id: u32) -> Option<&'static RegistryIdentity<'static>> {
    let identity = pinned_block_identities().get(sequential_id as usize)?;
    (identity.sequential_id == sequential_id).then_some(identity)
}

/// Returns the first pinned state of an exact block name without decoding semantic facts.
pub fn pinned_block_state_by_name(name: &str) -> Option<u32> {
    pinned_block_identities()
        .iter()
        .find(|identity| identity.name == name)
        .map(|identity| identity.sequential_id)
}

/// Returns a pinned state's network ID under the active block-ID mode.
pub fn pinned_block_network_id(
    name: &str,
    canonical_state: &str,
    mode: NetworkIdMode,
) -> Option<u32> {
    pinned_block_identities()
        .iter()
        .find(|identity| identity.name == name && identity.canonical_state == canonical_state)
        .map(|identity| match mode {
            NetworkIdMode::Sequential => identity.sequential_id,
            NetworkIdMode::Hashed => identity.network_hash,
        })
}

/// Every pinned block state in registry order, read once and shared by all pinned lookup tables.
pub fn pinned_block_identities() -> &'static [RegistryIdentity<'static>] {
    static IDENTITIES: OnceLock<Box<[RegistryIdentity<'static>]>> = OnceLock::new();
    IDENTITIES.get_or_init(|| {
        read_identities(
            crate::pinned_block_registry_bytes(),
            crate::active_content_registry_protocol(),
        )
        .expect("valid pinned block registry; rebuild with make assets")
    })
}

/// Reads borrowed text and header facts from bounded current-format framing.
pub(super) fn read_identities(
    bytes: &[u8],
    expected_protocol: u32,
) -> Result<Box<[RegistryIdentity<'_>]>, AssetError> {
    let mut reader = Reader::new(bytes);
    if reader.read_exact(REGISTRY_MAGIC.len(), "registry magic")? != REGISTRY_MAGIC {
        return Err(AssetError::InvalidRegistryMagic);
    }
    let metadata = read_registry_metadata(&mut reader)?;
    if metadata.protocol != expected_protocol {
        return Err(AssetError::InvalidRegistryMagic);
    }
    let count = metadata.canonical_states as usize;
    if count > MAX_REGISTRY_RECORDS {
        return Err(AssetError::TooManyRegistryRecords {
            count,
            max: MAX_REGISTRY_RECORDS,
        });
    }
    let minimum_bytes = count * RECORD_HEADER_BYTES;
    if reader.remaining() < minimum_bytes {
        return Err(AssetError::UnexpectedEof {
            context: "registry record headers",
            needed: minimum_bytes,
            remaining: reader.remaining(),
        });
    }
    let mut identities = Vec::with_capacity(count);
    for _ in 0..count {
        let header = read_record_header(&mut reader, false)?;
        if usize::from(header.box_count) > MAX_COLLISION_BOXES {
            return Err(AssetError::InvalidRegistryFlags(header.model_mask));
        }
        let state_len = header.state_len as usize;
        if state_len > MAX_REGISTRY_STATE_BYTES {
            return Err(AssetError::RegistryStateTooLarge {
                size: state_len,
                max: MAX_REGISTRY_STATE_BYTES,
            });
        }
        for _ in 0..header.box_count {
            let _ = read_collision_box(&mut reader)?;
        }
        let name = str::from_utf8(reader.read_exact(usize::from(header.name_len), "record name")?)
            .map_err(|source| AssetError::InvalidRegistryUtf8 {
                field: "name",
                source,
            })?;
        let canonical_state = str::from_utf8(reader.read_exact(state_len, "record state")?)
            .map_err(|source| AssetError::InvalidRegistryUtf8 {
                field: "canonical state",
                source,
            })?;
        identities.push(RegistryIdentity {
            sequential_id: header.sequential_id,
            network_hash: header.network_hash,
            name,
            canonical_state,
            flags: BlockFlags::from_bits(header.raw_flags)
                .ok_or(AssetError::InvalidRegistryFlags(header.raw_flags))?,
            model_family: ModelFamily::read(header.model_family)?,
            contributor_role: ContributorRole::read(header.contributor_role)?,
            beacon_tint: BeaconTint::read(header.beacon_tint)?,
            traits: BlockTraits::from_bits(header.raw_traits)
                .ok_or(AssetError::InvalidRegistryFlags(0xff))?,
        });
    }
    if reader.remaining() != 0 {
        return Err(AssetError::TrailingRegistryBytes {
            remaining: reader.remaining(),
        });
    }
    Ok(identities.into_boxed_slice())
}
