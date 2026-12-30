//! Checkout-pinned registry bytes and content identity shared by startup and observations.
use crate::{BlobProvenance, canonical_source_manifest_sha256};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, sync::OnceLock};

const BEDROCK_TARGET_JSON: &str = include_str!("../../../assets/bedrock-target.json");

#[derive(Deserialize)]
struct BedrockTarget {
    wire_protocol: u32,
    hashes: BTreeMap<Box<str>, Box<str>>,
    artifacts: BTreeMap<Box<str>, Box<str>>,
}

/// The one checkout-wide authority for the active content registry wire
/// protocol, decoded from the cross-language target manifest.
///
/// Every production startup gate that consumes a content registry artifact
/// derives its expectation from this single value: the world-carrier
/// provenance gate below verifies that the pinned registry inputs stamp it,
/// and the collision binding (`movement`'s
/// `PhysicsCollisionRegistries::bind_coherent_assets`) rejects any installed
/// physics registry whose stamped header protocol differs. Raising this
/// constant therefore fails startup closed on both gates until the matching
/// carrier set is regenerated together, so a partial version flip can never
/// recreate the cross-carrier block-identity aliasing mechanism under zero
/// decode errors.
/// The active content registry protocol every startup gate binds to.
pub fn active_content_registry_protocol() -> u32 {
    target().wire_protocol
}

/// Decode and validate the checkout's shared target manifest once.
fn target() -> &'static BedrockTarget {
    static TARGET: OnceLock<BedrockTarget> = OnceLock::new();
    TARGET.get_or_init(|| {
        let target: BedrockTarget =
            serde_json::from_str(BEDROCK_TARGET_JSON).expect("valid Bedrock target manifest");
        let provenance = pinned_world_provenance();
        for (name, digest) in [
            ("block_registry", provenance.block_registry_sha256),
            ("light_registry", provenance.light_registry_sha256),
            ("biome_registry", provenance.biome_registry_sha256),
        ] {
            let actual = format!("{:x}", sha2::digest::Output::<Sha256>::from(digest));
            assert_eq!(
                target.hashes.get(name).map(AsRef::as_ref),
                Some(actual.as_str())
            );
        }
        target
    })
}

/// The checkout-relative physics carrier path owned by the target manifest.
pub(crate) fn physics_registry_source() -> &'static str {
    target()
        .artifacts
        .get("physics_registry")
        .expect("target manifest names the physics registry")
}

const VANILLA_SOURCE_JSON: &str = crate::VANILLA_SOURCE_MANIFEST;
const BLOCK_REGISTRY_BYTES: &[u8] = include_bytes!("../data/block-registry-v2259.bin");
pub(crate) const LIGHT_REGISTRY_BYTES: &[u8] =
    include_bytes!("../data/block-light-registry-v2259.bin");
const BIOME_REGISTRY_BYTES: &[u8] = include_bytes!("../data/biome-registry-v2259.bin");

/// The checked-in protocol-2259 block registry, shared with the collision
/// consumer so one embed feeds both physics and provenance validation.
pub const fn pinned_block_registry_bytes() -> &'static [u8] {
    BLOCK_REGISTRY_BYTES
}

/// Resolves pinned identities when the optional world carrier is unavailable.
pub fn pinned_block_sequential_id(network_hash: u32) -> Option<u32> {
    static IDS: std::sync::LazyLock<crate::NetworkHashIndex> = std::sync::LazyLock::new(|| {
        crate::NetworkHashIndex::build(
            crate::registry::pinned_block_identities()
                .iter()
                .map(|record| (record.network_hash, record.sequential_id)),
        )
        .expect("unique pinned network hashes")
    });
    IDS.get(network_hash)
}

/// The exact world-carrier identity this checkout pins: the canonical
/// vanilla source manifest plus each consumed protocol-2259 registry input.
#[must_use]
pub fn pinned_world_provenance() -> &'static BlobProvenance {
    static PINNED: OnceLock<BlobProvenance> = OnceLock::new();
    PINNED.get_or_init(|| BlobProvenance {
        source_manifest_sha256: canonical_source_manifest_sha256(VANILLA_SOURCE_JSON.as_bytes()),
        block_registry_sha256: Sha256::digest(BLOCK_REGISTRY_BYTES).into(),
        light_registry_sha256: Sha256::digest(LIGHT_REGISTRY_BYTES).into(),
        biome_registry_sha256: Sha256::digest(BIOME_REGISTRY_BYTES).into(),
    })
}
