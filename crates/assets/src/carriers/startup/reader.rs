//! Bounded reads for startup carriers whose decoders need the whole file.

use std::{
    fs::File,
    io::{self, Read},
};

/// Returns `None` for oversized contents. Metadata is only a size hint for these readers.
pub fn read_carrier_bytes(file: File, limit: u64) -> io::Result<Option<Vec<u8>>> {
    let length = file.metadata().map_or(0, |metadata| metadata.len());
    read_with_hint(file, limit, length)
}

/// Preserves the upfront metadata check required by the world and actor loaders.
pub(super) fn read_sized_carrier(file: File, limit: u64) -> io::Result<Option<Vec<u8>>> {
    let length = file.metadata()?.len();
    if length > limit {
        return Ok(None);
    }
    read_with_hint(file, limit, length)
}

/// Reads through EOF or the first excess byte even if the file changed after the size check.
fn read_with_hint(reader: impl Read, limit: u64, length: u64) -> io::Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    // Large local actor files can exceed the delivery budget. Grow those on demand, as
    // before, and fall back to incremental reads if a speculative reservation fails.
    if length <= limit && length <= super::delivery::MAX_DELIVERY_ENTRY_BYTES {
        let _ = bytes.try_reserve_exact(length as usize);
    }
    reader
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)?;
    Ok((bytes.len() as u64 <= limit).then_some(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn stable_file_uses_its_actual_length_for_both_metadata_policies() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("carrier");
        let input = vec![42; 100_003];
        std::fs::write(&path, &input).unwrap();
        for read in [read_carrier_bytes, read_sized_carrier] {
            let bytes = read(File::open(&path).unwrap(), input.len() as u64)
                .unwrap()
                .unwrap();
            assert_eq!(bytes, input);
            assert_eq!(bytes.capacity(), input.len());
        }
    }

    #[test]
    fn stale_length_neither_truncates_growth_nor_pads_a_short_read() {
        for hint in [0, 1, 4, 8, u64::MAX] {
            let bytes = read_with_hint(&b"data"[..], 8, hint).unwrap().unwrap();
            assert_eq!(bytes, b"data");
        }
        let mut grown = Cursor::new(b"too long");
        assert!(read_with_hint(&mut grown, 4, 4).unwrap().is_none());
        assert_eq!(grown.position(), 5);
    }

    #[test]
    fn only_readers_requiring_metadata_reject_oversize_before_a_read_error() {
        let directory = tempfile::tempdir().unwrap();
        let write_only = File::create(directory.path().join("carrier")).unwrap();
        write_only.set_len(5).unwrap();
        assert!(
            read_sized_carrier(write_only.try_clone().unwrap(), 4)
                .unwrap()
                .is_none()
        );
        assert!(read_carrier_bytes(write_only, 4).is_err());
    }

    #[test]
    fn a_large_actor_hint_alone_cannot_allocate_the_full_carrier() {
        let limit = crate::MAX_ACTOR_CARRIER_BYTES as u64;
        let bytes = read_with_hint(io::empty(), limit, limit).unwrap().unwrap();
        assert!(bytes.is_empty());
        assert!(bytes.capacity() < super::super::delivery::MAX_DELIVERY_ENTRY_BYTES as usize);
    }
}
