use std::{error::Error, path::Path};

/// Rejects a block or light registry from another protocol with an error that names its file.
///
/// Both formats store the protocol after an eight-byte magic. A header too short to hold one passes,
/// because the strict readers reject it.
pub(super) fn require_active_protocol(path: &Path, bytes: &[u8]) -> Result<u32, Box<dyn Error>> {
    let active = assets::active_content_registry_protocol();
    match bytes.get(8..12) {
        Some(field) if field != active.to_le_bytes() => Err(format!(
            "{} declares registry protocol {}, expected {active}",
            path.display(),
            u32::from_le_bytes(field.try_into()?)
        )
        .into()),
        _ => Ok(active),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pinned_registry_declares_the_active_protocol() {
        let bytes = assets::pinned_block_registry_bytes();
        let protocol = require_active_protocol(Path::new("block.bin"), bytes).unwrap();
        assert_eq!(protocol, assets::active_content_registry_protocol());
    }

    #[test]
    fn another_protocol_fails_naming_the_file_and_both_protocols() {
        let mut bytes = assets::pinned_block_registry_bytes()[..12].to_vec();
        bytes[8..].copy_from_slice(&9999_u32.to_le_bytes());
        let message = require_active_protocol(Path::new("future.bin"), &bytes)
            .unwrap_err()
            .to_string();
        let active = assets::active_content_registry_protocol().to_string();
        for part in ["future.bin", "9999", active.as_str()] {
            assert!(message.contains(part), "{message}");
        }
    }

    #[test]
    fn a_truncated_header_is_left_to_the_strict_readers() {
        assert!(require_active_protocol(Path::new("short.bin"), b"BREG").is_ok());
    }
}
