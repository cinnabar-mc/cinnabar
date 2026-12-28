//! Checkout-pinned world-carrier identity expectations.
//!
//! Startup validates every compiled world blob against these expectations so
//! structurally valid carriers built from stale or foreign sources fail
//! closed instead of reaching gameplay. The registry bytes are embedded at
//! compile time from the checked-in protocol-2259 inputs, exactly like the
//! collision consumer, so validation never depends on the process working
//! directory or installed layout.

use std::path::Path;

use crate::{
    BlockFace, DIAGNOSTIC_MATERIAL, NetworkIdMode, RuntimeAssets, RuntimeAtmosphereAssets,
    VisualKind, canonical_source_manifest_sha256,
    facts::{
        block::RESERVED_BLOCK_NAME,
        pack::{
            PINNED_BEHAVIOR_CUBES, PINNED_BEHAVIOR_NON_CUBES, model_quads_are_textured,
            uses_fallback_texture,
        },
    },
    pinned_block_state_by_name, registry_header_protocol,
};

use super::{ATMOSPHERE_COMPILE_COMMAND, AssetStartupError, COMPILE_COMMAND, format_sha256};

use crate::pinned_world_provenance;
use crate::{active_content_registry_protocol, pinned_block_registry_bytes};
const VANILLA_SOURCE_JSON: &str = crate::VANILLA_SOURCE_MANIFEST;
/// Physics reads the block registry and icons read the world carrier, so one target is not enough.
const REGISTRY_REBUILD_COMMAND: &str =
    "make assets (make world-assets alone can leave block physics and item icons stale)";

/// Fails closed unless the decoded world carrier was compiled from exactly
/// the checkout-pinned manifest and registry inputs.
pub(crate) fn verify_world_carrier(
    path: &Path,
    runtime: &RuntimeAssets,
) -> Result<(), AssetStartupError> {
    verify_pinned_registries_bind(active_content_registry_protocol())?;
    let expected = pinned_world_provenance();
    let actual = runtime.provenance();
    for (component, expected, actual, rebuild_command) in [
        (
            "source manifest",
            expected.source_manifest_sha256,
            actual.source_manifest_sha256,
            COMPILE_COMMAND,
        ),
        (
            "block registry",
            expected.block_registry_sha256,
            actual.block_registry_sha256,
            REGISTRY_REBUILD_COMMAND,
        ),
        (
            "light registry",
            expected.light_registry_sha256,
            actual.light_registry_sha256,
            REGISTRY_REBUILD_COMMAND,
        ),
        (
            "biome registry",
            expected.biome_registry_sha256,
            actual.biome_registry_sha256,
            REGISTRY_REBUILD_COMMAND,
        ),
    ] {
        if expected != actual {
            return Err(AssetStartupError::WorldAssetsProvenance {
                path: path.to_path_buf(),
                component,
                expected: format_sha256(expected),
                actual: format_sha256(actual),
                rebuild_command,
            });
        }
    }
    verify_world_textures(path, runtime)
}

/// Rejects incomplete pinned block textures even when their input hashes match.
fn verify_world_textures(path: &Path, runtime: &RuntimeAssets) -> Result<(), AssetStartupError> {
    let error = |block, detail| AssetStartupError::WorldBlockTexture {
        path: path.to_path_buf(),
        block,
        detail,
    };
    let resolve = |name, kind| {
        let detail = if kind == VisualKind::Cube {
            "no known cube visual"
        } else {
            "no known model visual"
        };
        pinned_block_state_by_name(name)
            .and_then(|id| runtime.resolve_known(NetworkIdMode::Sequential, id))
            .filter(|block| block.kind() == kind)
            .ok_or_else(|| error(name, detail))
    };
    let fallback = resolve(RESERVED_BLOCK_NAME, VisualKind::Cube)?
        .face(BlockFace::Down)
        .material_id();
    if fallback == DIAGNOSTIC_MATERIAL {
        return Err(error(
            RESERVED_BLOCK_NAME,
            "no missing_tile fallback texture",
        ));
    }
    let missing_tile = runtime.material(fallback).texture;
    let is_fallback =
        |id| uses_fallback_texture(runtime.materials(), id, |texture| texture == missing_tile);
    for name in PINNED_BEHAVIOR_CUBES {
        let block = resolve(name, VisualKind::Cube)?;
        if BlockFace::ALL
            .into_iter()
            .any(|face| is_fallback(block.face(face).material_id()))
        {
            return Err(error(name, "a fallback face texture"));
        }
    }
    for (name, kind) in PINNED_BEHAVIOR_NON_CUBES {
        let block = resolve(name, kind)?;
        if !block.model_template().is_some_and(|template| {
            model_quads_are_textured(
                runtime.model_templates(),
                runtime.model_quads(),
                template,
                is_fallback,
            )
        }) {
            return Err(error(name, "a missing or fallback model texture"));
        }
    }
    Ok(())
}

/// Derives the provenance gate's protocol expectation from the shared
/// authority instead of assuming the embedded pins already match it.
///
/// The byte-level pins below enforce carrier identity transitively (a
/// carrier compiled from any other protocol's registries carries different
/// input hashes), but only this check ties those pins to
/// the Bedrock target manifest explicitly: a future authority bump
/// with stale embedded registry inputs fails here, naming both protocols,
/// before any carrier comparison can misattribute the mismatch.
fn verify_pinned_registries_bind(authority_protocol: u32) -> Result<(), AssetStartupError> {
    match registry_header_protocol(pinned_block_registry_bytes()) {
        Ok(stamped) if stamped == authority_protocol => Ok(()),
        Ok(stamped) => Err(AssetStartupError::PinnedRegistryProtocolMismatch {
            expected: authority_protocol,
            actual: stamped,
        }),
        Err(source) => Err(AssetStartupError::PinnedRegistryHeader {
            source: Box::new(source),
        }),
    }
}

/// Fails closed unless the decoded atmosphere carrier was compiled from the
/// checkout-pinned vanilla source manifest.
pub(crate) fn verify_atmosphere_carrier(
    path: &Path,
    runtime: &RuntimeAtmosphereAssets,
) -> Result<(), AssetStartupError> {
    let expected = canonical_source_manifest_sha256(VANILLA_SOURCE_JSON.as_bytes());
    let actual = runtime.source_manifest_sha256();
    if actual != expected {
        return Err(AssetStartupError::AtmosphereAssetsProvenance {
            path: path.to_path_buf(),
            expected: format_sha256(expected),
            actual: format_sha256(actual),
            rebuild_command: ATMOSPHERE_COMPILE_COMMAND,
        });
    }
    Ok(())
}

#[cfg(test)]
mod offline_tests;

#[cfg(test)]
mod tests {
    use {
        super::verify_pinned_registries_bind,
        crate::{active_content_registry_protocol, pinned_world_provenance},
    };

    #[test]
    fn pinned_world_identity_is_complete_and_deterministic() {
        let pinned = pinned_world_provenance();
        assert!(pinned.is_complete(), "every identity slot must be bound");
        assert_eq!(pinned, pinned_world_provenance());
    }

    /// Consolidation witness: driving the gate with a mutated authority value
    /// flips its decision on the identical embedded pins, so the world gate's
    /// expectation provably hangs off the one shared knob.
    #[test]
    fn mutating_the_authority_flips_the_pinned_registry_expectation() {
        verify_pinned_registries_bind(active_content_registry_protocol())
            .expect("the checked-in pins must satisfy the shipped authority");

        let error = verify_pinned_registries_bind(1001)
            .expect_err("a legacy authority must reject the protocol-2259 pins");
        assert!(
            matches!(
                error,
                crate::carriers::startup::AssetStartupError::PinnedRegistryProtocolMismatch {
                    expected: 1001,
                    actual: 2259
                }
            ),
            "unexpected error {error:?}"
        );
    }
}
