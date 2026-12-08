//! Random access into inflated `__brarchive` containers.

use std::{
    ops::Range,
    sync::{Arc, OnceLock},
};

use miniz_oxide::{
    DataFormat, MZFlush, MZStatus,
    inflate::stream::{InflateState, inflate},
};
use zip::CompressionMethod;

use crate::{
    AdmissionError,
    pack::{ArchiveBytes, PackZip},
    read_cache::{CachedEntry, ReadCache},
};

/// Inflated bytes decoded and cached together. Deflated containers keep about 43 KiB of
/// resumable decoder state per additional block.
const BLOCK_BYTES: usize = 1024 * 1024;

/// One `__brarchive` container shared by all of its member entries.
///
/// The first read checks the whole container against its ZIP checksum and records where
/// each block starts, so later reads never repeat the inflation of earlier members.
pub(crate) struct ContainerEntry {
    archive_index: usize,
    /// Inflated container length.
    len: usize,
    pub(crate) blocks: Box<[Arc<CachedEntry>]>,
    /// Decoder states at the start of every block after the first, once the checksum has
    /// passed. Stored containers have none.
    verified: OnceLock<Result<Box<[Cursor]>, AdmissionError>>,
    #[cfg(test)]
    inflated: std::sync::atomic::AtomicUsize,
}

/// A resumable position in a raw deflate stream.
#[derive(Clone)]
struct Cursor {
    state: Box<InflateState>,
    consumed: usize,
}

impl std::fmt::Debug for ContainerEntry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ContainerEntry")
            .field("archive_index", &self.archive_index)
            .field("len", &self.len)
            .finish_non_exhaustive()
    }
}

impl PartialEq for ContainerEntry {
    fn eq(&self, other: &Self) -> bool {
        self.archive_index == other.archive_index && self.len == other.len
    }
}

impl Eq for ContainerEntry {}

impl ContainerEntry {
    /// Describes the ZIP entry at `archive_index`, which inflates to `len` bytes, without
    /// reading it. Later reads must use the same `cache`.
    pub(crate) fn new(archive_index: usize, len: usize, cache: &ReadCache) -> Self {
        Self {
            archive_index,
            len,
            blocks: (0..len.div_ceil(BLOCK_BYTES))
                .map(|_| cache.entry())
                .collect(),
            verified: OnceLock::new(),
            #[cfg(test)]
            inflated: Default::default(),
        }
    }

    /// Copies `len` inflated bytes starting at `offset`.
    pub(crate) fn read(
        &self,
        zip: &PackZip,
        cache: &ReadCache,
        offset: u64,
        len: u64,
    ) -> Result<Box<[u8]>, AdmissionError> {
        let start = usize::try_from(offset).map_err(|_| AdmissionError::InvalidFileData)?;
        let len = usize::try_from(len).map_err(|_| AdmissionError::FileTooLarge)?;
        let end = start
            .checked_add(len)
            .filter(|end| *end <= self.len)
            .ok_or(AdmissionError::InvalidFileData)?;
        let source = Source::open(zip, self.archive_index)?;
        // Verification locks cached blocks, so it must run before this read holds one.
        let checkpoints = self
            .verified
            .get_or_init(|| self.verify(&source, cache))
            .as_deref()
            .map_err(|error| *error)?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(len)
            .map_err(|_| AdmissionError::FileTooLarge)?;
        for index in start / BLOCK_BYTES..end.div_ceil(BLOCK_BYTES) {
            let block = cache.read(&self.blocks[index], || {
                let mut cursor = match index.checked_sub(1).and_then(|i| checkpoints.get(i)) {
                    Some(checkpoint) => checkpoint.clone(),
                    None => Cursor::start(),
                };
                self.load_block(&source, &mut cursor, index)
            })?;
            let Range { start: base, .. } = self.block_range(index);
            bytes.extend_from_slice(
                &block[start.saturating_sub(base)..(end - base).min(block.len())],
            );
        }
        Ok(bytes.into_boxed_slice())
    }

    /// Inflated byte range covered by one block.
    fn block_range(&self, index: usize) -> Range<usize> {
        let start = index * BLOCK_BYTES;
        start..(start + BLOCK_BYTES).min(self.len)
    }

    /// Decodes every block once, checking the ZIP checksum and caching what fits.
    fn verify(&self, source: &Source, cache: &ReadCache) -> Result<Box<[Cursor]>, AdmissionError> {
        let mut checksum = crc32fast::Hasher::new();
        let mut cursor = Cursor::start();
        let mut checkpoints = Vec::new();
        for (index, entry) in self.blocks.iter().enumerate() {
            if index != 0 && source.compression == CompressionMethod::Deflated {
                checkpoints.push(cursor.clone());
            }
            let block = self.load_block(source, &mut cursor, index)?;
            checksum.update(&block);
            cache.read(entry, || Ok(block))?;
        }
        let data = source.data()?;
        let complete = match source.compression {
            CompressionMethod::Deflated => cursor.finished(data),
            _ => data.len() == self.len,
        };
        if !complete || checksum.finalize() != source.crc32 {
            return Err(AdmissionError::InvalidFileData);
        }
        Ok(checkpoints.into_boxed_slice())
    }

    /// Decodes one block without consulting the cache. Deflated blocks start at `cursor`,
    /// which is left at the block's end.
    fn load_block(
        &self,
        source: &Source,
        cursor: &mut Cursor,
        index: usize,
    ) -> Result<Box<[u8]>, AdmissionError> {
        let data = source.data()?;
        match source.compression {
            CompressionMethod::Stored => data
                .get(self.block_range(index))
                .map(Into::into)
                .ok_or(AdmissionError::InvalidFileData),
            CompressionMethod::Deflated => self.advance(cursor, data, index),
            _ => Err(AdmissionError::UnsupportedCompression),
        }
    }

    /// Inflates block `index` from a cursor at its start, leaving the cursor at its end.
    fn advance(
        &self,
        cursor: &mut Cursor,
        data: &[u8],
        index: usize,
    ) -> Result<Box<[u8]>, AdmissionError> {
        let mut block = vec![0; self.block_range(index).len()].into_boxed_slice();
        let mut written = 0;
        while written < block.len() {
            let step = inflate(
                &mut cursor.state,
                &data[cursor.consumed..],
                &mut block[written..],
                MZFlush::None,
            );
            if step.status.is_err() || (step.bytes_consumed == 0 && step.bytes_written == 0) {
                return Err(AdmissionError::InvalidFileData);
            }
            cursor.consumed += step.bytes_consumed;
            written += step.bytes_written;
        }
        #[cfg(test)]
        self.inflated
            .fetch_add(written, std::sync::atomic::Ordering::Relaxed);
        Ok(block)
    }
}

/// The container's compressed bytes and the ZIP fields that describe them.
struct Source {
    archive: ArchiveBytes,
    range: Option<Range<usize>>,
    compression: CompressionMethod,
    crc32: u32,
}

impl Source {
    /// Locates one ZIP entry's data without inflating it.
    fn open(zip: &PackZip, archive_index: usize) -> Result<Self, AdmissionError> {
        let mut zip = zip.clone();
        let raw = zip
            .by_index_raw(archive_index)
            .map_err(|_| AdmissionError::InvalidFileData)?;
        let end = raw.data_start().checked_add(raw.compressed_size());
        let range = usize::try_from(raw.data_start())
            .ok()
            .zip(end.and_then(|end| usize::try_from(end).ok()))
            .map(|(start, end)| start..end);
        let (compression, crc32) = (raw.compression(), raw.crc32());
        drop(raw);
        Ok(Self {
            archive: zip.into_inner().into_inner(),
            range,
            compression,
            crc32,
        })
    }

    /// Borrows the compressed bytes, rejecting ranges outside the archive.
    fn data(&self) -> Result<&[u8], AdmissionError> {
        self.range
            .clone()
            .and_then(|range| self.archive.as_ref().get(range))
            .ok_or(AdmissionError::InvalidFileData)
    }
}

impl Cursor {
    /// Positions a fresh decoder at the beginning of the stream.
    fn start() -> Self {
        Self {
            state: InflateState::new_boxed(DataFormat::Raw),
            consumed: 0,
        }
    }

    /// Reports whether the stream ends here without producing more output.
    fn finished(&mut self, data: &[u8]) -> bool {
        loop {
            let step = inflate(
                &mut self.state,
                &data[self.consumed..],
                &mut [0],
                MZFlush::None,
            );
            if step.bytes_written != 0 {
                return false;
            }
            match step.status {
                Ok(MZStatus::StreamEnd) => return true,
                Ok(_) if step.bytes_consumed != 0 => self.consumed += step.bytes_consumed,
                _ => return false,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

    use super::*;

    const MEMBER_BYTES: usize = 48 * 1024;
    const LEN: usize = 3 * BLOCK_BYTES + BLOCK_BYTES / 2;

    /// Builds partly compressible bytes whose deflate blocks straddle container blocks.
    fn payload() -> Vec<u8> {
        let mut state = 1u32;
        (0..LEN)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state >> 28) as u8
            })
            .collect()
    }

    fn archive(payload: &[u8], compression: CompressionMethod) -> PackZip {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        writer
            .start_file(
                "container",
                SimpleFileOptions::default().compression_method(compression),
            )
            .unwrap();
        writer.write_all(payload).unwrap();
        let bytes = writer.finish().unwrap().into_inner();
        ZipArchive::new(Cursor::new(ArchiveBytes(Arc::new(bytes)))).unwrap()
    }

    fn inflated(container: &ContainerEntry) -> usize {
        container
            .inflated
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Member offsets from last to first, the worst order for a forward-only decoder.
    fn offsets() -> impl Iterator<Item = usize> {
        (0..LEN).step_by(MEMBER_BYTES).rev()
    }

    #[test]
    fn member_reads_larger_than_the_cache_inflate_a_bounded_prefix() {
        let payload = payload();
        let zip = archive(&payload, CompressionMethod::Deflated);
        let cache = ReadCache::new(0);
        let container = ContainerEntry::new(0, LEN, &cache);
        for offset in offsets() {
            let len = MEMBER_BYTES.min(LEN - offset);
            let before = inflated(&container);
            let bytes = container
                .read(&zip, &cache, offset as u64, len as u64)
                .unwrap();
            assert_eq!(bytes.as_ref(), &payload[offset..offset + len]);
            let work = inflated(&container) - before;
            if before == 0 {
                assert!(work <= LEN + 2 * BLOCK_BYTES, "one pass plus the member");
            } else {
                assert!(work <= 2 * BLOCK_BYTES, "offset {offset} inflated {work}");
            }
        }
    }

    #[test]
    fn containers_that_fit_the_cache_inflate_once() {
        let payload = payload();
        let zip = archive(&payload, CompressionMethod::Deflated);
        let cache = ReadCache::new(LEN);
        let container = ContainerEntry::new(0, LEN, &cache);
        for offset in (0..LEN).step_by(MEMBER_BYTES) {
            let len = MEMBER_BYTES.min(LEN - offset);
            let bytes = container
                .read(&zip, &cache, offset as u64, len as u64)
                .unwrap();
            assert_eq!(bytes.as_ref(), &payload[offset..offset + len]);
        }
        assert_eq!(inflated(&container), LEN);
    }

    #[test]
    fn stored_containers_read_without_inflating() {
        let payload = payload();
        let zip = archive(&payload, CompressionMethod::Stored);
        let cache = ReadCache::new(0);
        let container = ContainerEntry::new(0, LEN, &cache);
        let bytes = container.read(&zip, &cache, 0, LEN as u64).unwrap();
        assert_eq!(bytes.as_ref(), payload);
        assert_eq!(inflated(&container), 0);
    }

    #[test]
    fn containers_must_end_at_their_declared_length() {
        let payload = payload();
        let len = BLOCK_BYTES + 7;
        for compression in [CompressionMethod::Deflated, CompressionMethod::Stored] {
            let zip = archive(&payload, compression);
            let mut bytes = zip.into_inner().into_inner().0.as_ref().clone();
            let directory = bytes
                .windows(4)
                .rposition(|window| window == b"PK\x01\x02")
                .unwrap();
            let prefix_checksum = crc32fast::hash(&payload[..len]);
            bytes[directory + 16..directory + 20].copy_from_slice(&prefix_checksum.to_le_bytes());
            let zip = ZipArchive::new(Cursor::new(ArchiveBytes(Arc::new(bytes)))).unwrap();
            let cache = ReadCache::new(LEN);
            let container = ContainerEntry::new(0, len, &cache);
            assert_eq!(
                container.read(&zip, &cache, 0, 4),
                Err(AdmissionError::InvalidFileData)
            );
        }
    }

    #[test]
    fn corrupt_containers_never_return_members() {
        let payload = payload();
        for compression in [CompressionMethod::Deflated, CompressionMethod::Stored] {
            let zip = archive(&payload, compression);
            let cache = ReadCache::new(LEN);
            let overstated = ContainerEntry::new(0, LEN + 1, &cache);
            assert_eq!(
                overstated.read(&zip, &cache, 0, 4),
                Err(AdmissionError::InvalidFileData)
            );

            let mut bytes = zip.into_inner().into_inner().0.as_ref().clone();
            let middle = bytes.len() / 2;
            bytes[middle] ^= 1;
            let corrupt = ZipArchive::new(Cursor::new(ArchiveBytes(Arc::new(bytes)))).unwrap();
            let container = ContainerEntry::new(0, LEN, &cache);
            for _ in 0..2 {
                assert_eq!(
                    container.read(&corrupt, &cache, 0, 4),
                    Err(AdmissionError::InvalidFileData)
                );
            }
        }
    }
}
