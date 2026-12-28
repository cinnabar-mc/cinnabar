//! Checkout-pinned world-carrier identity expectations.
//!
//! Startup validates every compiled world blob against these expectations so
//! structurally valid carriers built from stale or foreign sources fail
//! closed instead of reaching gameplay. The registry bytes are embedded at
//! compile time from the checked-in protocol-2259 inputs, exactly like the
//! collision consumer, so validation never depends on the process working
//! directory or installed layout.

use sha2::{Digest, Sha256};
use std::path::Path;

use crate::{
    BlockFace, DIAGNOSTIC_MATERIAL, NetworkIdMode, RuntimeAssets, RuntimeAtmosphereAssets,
    TextureRef, VisualKind, canonical_source_manifest_sha256,
    facts::{
        block::RESERVED_BLOCK_NAME,
        pack::{
            PINNED_BEHAVIOR_CUBES, PINNED_BEHAVIOR_NON_CUBES, cube_variant_materials,
            model_quads_are_textured, uses_invalid_texture,
        },
    },
    pinned_block_state_by_name,
    registry::pinned_block_identities,
    registry_header_protocol,
};

use super::{ATMOSPHERE_COMPILE_COMMAND, AssetStartupError, COMPILE_COMMAND, format_sha256};

use crate::pinned_world_provenance;
use crate::{active_content_registry_protocol, pinned_block_registry_bytes};
const VANILLA_SOURCE_JSON: &str = crate::VANILLA_SOURCE_MANIFEST;
/// SHA-256 of the pinned terrain catalog's missing_tile raster decoded to RGBA8.
const PINNED_MISSING_TILE_SHA256: [u8; 32] = [
    0xf7, 0x50, 0xc0, 0x38, 0x00, 0x2c, 0xcd, 0xa0, 0xb9, 0xd3, 0xa8, 0x80, 0x1e, 0xf4, 0xe4, 0x32,
    0xf8, 0xfd, 0x30, 0xfb, 0x97, 0xfa, 0x57, 0xc5, 0xc7, 0x72, 0x76, 0xc6, 0xc1, 0x87, 0xf9, 0x0c,
];
/// Physics reads the block registry and icons read the world carrier, so one target is not enough.
const REGISTRY_REBUILD_COMMAND: &str =
    "make assets (make world-assets alone can leave block physics and item icons stale)";

/// Fails closed unless the decoded world carrier was compiled from exactly
/// the checkout-pinned manifest and registry inputs.
pub(crate) fn verify_world_carrier(
    path: &Path,
    runtime: &RuntimeAssets,
) -> Result<(), AssetStartupError> {
    verify_world_carrier_with_fallback(path, runtime, PINNED_MISSING_TILE_SHA256)
}

/// Checks provenance and texture admission against the expected fallback art.
pub(super) fn verify_world_carrier_with_fallback(
    path: &Path,
    runtime: &RuntimeAssets,
    missing_tile_sha256: [u8; 32],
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
    verify_world_textures(path, runtime, missing_tile_sha256)
}

/// Rejects incomplete pinned block textures even when their input hashes match.
fn verify_world_textures(
    path: &Path,
    runtime: &RuntimeAssets,
    missing_tile_sha256: [u8; 32],
) -> Result<(), AssetStartupError> {
    let error = |block, detail| AssetStartupError::WorldBlockTexture {
        path: path.to_path_buf(),
        block,
        detail,
    };
    let fallback_material = pinned_block_state_by_name(RESERVED_BLOCK_NAME)
        .and_then(|id| runtime.resolve_known(NetworkIdMode::Sequential, id))
        .filter(|block| block.kind() == VisualKind::Cube)
        .ok_or_else(|| error(RESERVED_BLOCK_NAME, "no known cube visual"))?
        .face(BlockFace::Down)
        .material_id();
    // Validate the reference against the pinned art before using it to classify other faces.
    let fallback = runtime.material(fallback_material).texture;
    let missing_tile = (fallback_material != DIAGNOSTIC_MATERIAL)
        .then(|| tile_pixels(runtime, fallback))
        .flatten()
        .filter(|pixels| <[u8; 32]>::from(Sha256::digest(pixels)) == missing_tile_sha256)
        .ok_or_else(|| {
            error(
                RESERVED_BLOCK_NAME,
                "no pinned missing_tile fallback texture",
            )
        })?;
    let is_missing_tile =
        |texture| texture == fallback || tile_pixels(runtime, texture) == Some(missing_tile);
    let identities = pinned_block_identities();
    for state in identities {
        if runtime.sequential_id_for_hash(state.network_hash) != Some(state.sequential_id) {
            return Err(error(
                state.name,
                "a missing or incorrect network hash binding",
            ));
        }
    }
    for (name, kind) in std::iter::once((RESERVED_BLOCK_NAME, VisualKind::Cube))
        .chain(PINNED_BEHAVIOR_CUBES.map(|name| (name, VisualKind::Cube)))
        .chain(PINNED_BEHAVIOR_NON_CUBES)
    {
        let mut states = identities
            .iter()
            .filter(|state| state.name == name)
            .peekable();
        if states.peek().is_none() {
            return Err(error(name, "no pinned registry state"));
        }
        let reserved = name == RESERVED_BLOCK_NAME;
        let rejects = |id| {
            uses_invalid_texture(
                runtime.materials(),
                runtime.animations(),
                runtime.animation_frames(),
                id,
                |texture| is_missing_tile(texture) != reserved,
            )
        };
        for state in states {
            let block = runtime
                .resolve_known(NetworkIdMode::Sequential, state.sequential_id)
                .filter(|block| block.kind() == kind)
                .ok_or_else(|| error(name, "no known visual of the expected kind"))?;
            if kind == VisualKind::Cube {
                if BlockFace::ALL
                    .into_iter()
                    .any(|face| rejects(block.face(face).material_id()))
                {
                    let detail = if reserved {
                        "a face that does not draw the missing_tile fallback texture"
                    } else {
                        "a fallback face texture"
                    };
                    return Err(error(name, detail));
                }
                if cube_variant_materials(block.variant()).any(rejects) {
                    return Err(error(name, "an invalid cube variant texture"));
                }
            } else if !block.model_template().is_some_and(|template| {
                model_quads_are_textured(
                    runtime.model_templates(),
                    runtime.model_quads(),
                    template,
                    rejects,
                )
            }) {
                return Err(error(name, "a missing or fallback model texture"));
            }
        }
    }
    Ok(())
}

/// Borrows the first mip of a real terrain layer from a decoded carrier.
fn tile_pixels(runtime: &RuntimeAssets, texture: TextureRef) -> Option<&[u8]> {
    if texture == TextureRef::DIAGNOSTIC {
        return None;
    }
    let mip = runtime
        .texture_pages()
        .get(texture.page() as usize)?
        .texture
        .mips
        .first()?;
    let layer_bytes = (mip.size * mip.size * 4) as usize;
    let start = texture.layer() as usize * layer_bytes;
    mip.rgba8.get(start..start + layer_bytes)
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
