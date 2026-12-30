//! A component's own requests and Mods-library metadata, read by parsing its sections only.

use crate::{
    ModGrants, SourceKind, package::embedded_manifest, packet_mod::native_capabilities, read_source,
};
use anyhow::{Result, anyhow, ensure};
use std::{io::Cursor, path::Path, sync::Arc};
use ui::mod_metadata::{MAX_VERSION_BYTES, ModMetadata};
use wasmparser::{ComponentName, KnownCustom, Name, Parser, Payload};

/// The optional top-level component custom section containing a JSON grant request.
pub const REQUESTED_GRANTS_SECTION: &str = "cinnabar:grants";
/// Largest JSON permission request accepted by the component loader and pack tool.
pub const MAX_REQUESTED_GRANTS_BYTES: usize = 16 * 1024;
/// Byte bounds of the standard metadata fields; a longer field is ignored, not truncated.
const MAX_NAME_BYTES: usize = 64;
const MAX_DESCRIPTION_BYTES: usize = 512;
const MAX_AUTHORS_BYTES: usize = 256;
const MAX_LICENSES_BYTES: usize = 128;

/// What one component file declares about itself.
pub struct Declarations {
    /// Includes what an embedded package's manifest asks for.
    /// Absence means undeclared, rather than a request for every supported capability.
    /// A malformed request stays an error so it never reads as undeclared.
    pub requested: Result<Option<ModGrants>>,
    /// Malformed or oversized fields and icons are left empty.
    pub metadata: ModMetadata,
    /// The stable identifier servers may address the mod by: the official update package, or
    /// one valid [`mod_api::MOD_ID_SECTION`]. Never derived from a display name or a path.
    pub id: Option<Arc<str>>,
}

/// Reads a component's declarations in one bounded read, without instantiating or granting it.
/// Only an unreadable file or malformed module framing is an error.
pub fn declarations(path: &Path) -> Result<Declarations> {
    let bytes = read_source(path)?;
    declarations_snapshot(&bytes)
}

/// Parses declarations from the exact bytes selected for admission.
pub fn declarations_snapshot(bytes: &[u8]) -> Result<Declarations> {
    crate::source::check_size(bytes)?;
    bounded_declarations(bytes)
}

/// Parses declarations from bytes the caller has already held to its own host's ceiling.
pub(crate) fn bounded_declarations(bytes: &[u8]) -> Result<Declarations> {
    let mut metadata = ModMetadata::default();
    // Developer text fixtures do not contain binary custom sections.
    if !bytes.starts_with(b"\0asm") {
        return Ok(Declarations {
            requested: Ok(None),
            metadata,
            id: None,
        });
    }
    let mut depth = 0usize;
    let mut grants = Vec::new();
    let mut icons = Vec::new();
    let packet = SourceKind::of(bytes) == SourceKind::Packet;
    let mut native = native_capabilities::Metadata::default();
    let mut revision_updates = Vec::new();
    let mut ids = Vec::new();
    let mut packages = Vec::new();
    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload?;
        if packet && depth == 0 {
            native.observe(&payload)?;
        }
        let section = match payload {
            Payload::ModuleSection { .. } | Payload::ComponentSection { .. } => {
                depth += 1;
                continue;
            }
            Payload::End(_) => {
                depth = depth.saturating_sub(1);
                continue;
            }
            Payload::CustomSection(section) if depth == 0 => section,
            _ => continue,
        };
        // Standard fields follow `wasm-metadata`: the last top-level occurrence wins.
        let data = section.data();
        match (section.name(), section.as_known()) {
            (_, KnownCustom::ComponentName(names)) => {
                for name in names {
                    match name {
                        Ok(ComponentName::Component { name, .. }) => {
                            metadata.name = text(name.as_bytes(), MAX_NAME_BYTES);
                        }
                        Ok(_) => {}
                        Err(_) => break,
                    }
                }
            }
            (_, KnownCustom::Name(names)) => {
                for name in names {
                    match name {
                        Ok(Name::Module { name, .. }) => {
                            metadata.name = text(name.as_bytes(), MAX_NAME_BYTES);
                        }
                        Ok(_) => {}
                        Err(_) => break,
                    }
                }
            }
            ("description", _) => metadata.description = text(data, MAX_DESCRIPTION_BYTES),
            ("version", _) => metadata.version = text(data, MAX_VERSION_BYTES),
            ("authors", _) => metadata.authors = text(data, MAX_AUTHORS_BYTES),
            ("licenses", _) => metadata.licenses = text(data, MAX_LICENSES_BYTES),
            (REQUESTED_GRANTS_SECTION, _) => grants.push(data),
            (mod_api::ICON_SECTION, _) => icons.push(data),
            (mod_api::REVISION_UPDATE_SECTION, _) => revision_updates.push(data),
            (mod_api::MOD_ID_SECTION, _) => ids.push(data),
            (mod_api::PACKAGE_SECTION, _) => packages.push(data),
            _ => {}
        }
    }
    if let [icon] = icons.as_slice() {
        metadata.icon = valid_icon(icon).then(|| Arc::from(*icon));
    }
    if let [data] = revision_updates.as_slice() {
        metadata.revision_update = ui::mod_metadata::RevisionModUpdate::parse(data);
    }
    let requested = match grants.as_slice() {
        [] if packet => Ok(Some(ModGrants {
            packets: true,
            wasi: native.needs_wasi,
            ..native.requested()?
        })),
        [] => Ok(None),
        [data] => requested(data).map(Some),
        _ => Err(anyhow!("duplicate requested grants section")),
    };
    let requested = match packages.as_slice() {
        [data] => requested.and_then(|request| {
            let mut request = request.unwrap_or_default();
            request.include(&ModGrants::from_manifest(&embedded_manifest(data)?));
            Ok(Some(request))
        }),
        _ => requested,
    };
    let declared_id = match ids.as_slice() {
        [data] => std::str::from_utf8(data)
            .ok()
            .filter(|id| mod_api::is_mod_id(id)),
        _ => None,
    };
    let id = metadata
        .revision_update
        .as_ref()
        .map(|update| update.package.as_str())
        .or(declared_id)
        .map(Arc::from);
    Ok(Declarations {
        requested,
        metadata,
        id,
    })
}

/// Parses and validates one bounded JSON grant request.
fn requested(data: &[u8]) -> Result<ModGrants> {
    ensure!(
        data.len() <= MAX_REQUESTED_GRANTS_BYTES,
        "requested grants exceed byte limit"
    );
    let grants: ModGrants = serde_json::from_slice(data)?;
    grants.validate()?;
    Ok(grants)
}

/// One display line: whitespace runs collapse, and other control characters reject the field.
fn text(data: &[u8], max: usize) -> Option<String> {
    if data.len() > max {
        return None;
    }
    let line = std::str::from_utf8(data)
        .ok()?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (!line.is_empty() && !line.chars().any(char::is_control)).then_some(line)
}

/// Whether the icon is a PNG within its byte and side limits that decodes completely.
fn valid_icon(data: &[u8]) -> bool {
    if data.len() > mod_api::MAX_ICON_BYTES {
        return false;
    }
    let side = mod_api::MAX_ICON_SIDE;
    let mut decoder = png::Decoder::new(Cursor::new(data));
    // Sixteen-bit RGBA at the largest accepted side.
    decoder.set_limits(png::Limits {
        bytes: side as usize * side as usize * 8,
    });
    let Ok(mut reader) = decoder.read_info() else {
        return false;
    };
    let (width, height) = (reader.info().width, reader.info().height);
    if width == 0 || height == 0 || width > side || height > side {
        return false;
    }
    let Some(length) = reader.output_buffer_size() else {
        return false;
    };
    let mut pixels = vec![0; length];
    reader.next_frame(&mut pixels).is_ok()
}

#[cfg(test)]
mod tests;
