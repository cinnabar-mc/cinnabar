//! Random access into inflated `__brarchive` containers.

use std::{
    ops::Range,
    sync::{Arc, Mutex},
};

use miniz_oxide::{
    DataFormat, MZFlush,
    inflate::stream::{InflateState, inflate},
};
use zip::CompressionMethod;

use crate::{
    AdmissionError,
    pack::PackZip,
    read_cache::{CachedEntry, ReadCache},
};

/// Inflated bytes decoded and cached together. Deflated containers keep about 43 KiB of
/// resumable decoder state per additional block.
const BLOCK_BYTES: usize = 1024 * 1024;

/// One `__brarchive` container shared by all of its member entries.
///
/// Blocks inflate independently once their starting decoder state is known, so a member
/// read never repeats the inflation of everything stored before it.
pub(crate) struct ContainerEntry {
    archive_index: usize,
    /// Inflated container length.
    len: usize,
    pub(crate) blocks: Box<[Arc<CachedEntry>]>,
    /// Decoder states at the start of every reached block after the first.
    checkpoints: Mutex<Vec<Cursor>>,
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
            checkpoints: Mutex::default(),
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
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(len)
            .map_err(|_| AdmissionError::FileTooLarge)?;
        for index in start / BLOCK_BYTES..end.div_ceil(BLOCK_BYTES) {
            let block = cache.read(&self.blocks[index], || self.load_block(zip, index))?;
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

    /// Decodes one block from the archive without consulting the block cache.
    fn load_block(&self, zip: &PackZip, index: usize) -> Result<Box<[u8]>, AdmissionError> {
        let mut zip = zip.clone();
        let (compression, data_start, compressed) = {
            let raw = zip
                .by_index_raw(self.archive_index)
                .map_err(|_| AdmissionError::InvalidFileData)?;
            (raw.compression(), raw.data_start(), raw.compressed_size())
        };
        let archive = zip.into_inner().into_inner();
        let data = usize::try_from(data_start)
            .ok()
            .zip(usize::try_from(compressed).ok())
            .and_then(|(start, len)| archive.as_ref().get(start..start.checked_add(len)?))
            .ok_or(AdmissionError::InvalidFileData)?;
        match compression {
            CompressionMethod::Stored => data
                .get(self.block_range(index))
                .map(Into::into)
                .ok_or(AdmissionError::InvalidFileData),
            CompressionMethod::Deflated => self.inflate_block(data, index),
            _ => Err(AdmissionError::UnsupportedCompression),
        }
    }

    /// Inflates one block, first recording any checkpoints missing before it.
    fn inflate_block(&self, data: &[u8], index: usize) -> Result<Box<[u8]>, AdmissionError> {
        let mut cursor = {
            let mut checkpoints = self.checkpoints.lock().unwrap_or_else(|e| e.into_inner());
            while checkpoints.len() < index {
                let mut cursor = checkpoints.last().cloned().unwrap_or_else(Cursor::start);
                self.advance(&mut cursor, data, checkpoints.len())?;
                checkpoints.push(cursor);
            }
            match index.checked_sub(1) {
                Some(previous) => checkpoints[previous].clone(),
                None => Cursor::start(),
            }
        };
        let block = self.advance(&mut cursor, data, index)?;
        if index + 1 < self.blocks.len() {
            let mut checkpoints = self.checkpoints.lock().unwrap_or_else(|e| e.into_inner());
            if checkpoints.len() == index {
                checkpoints.push(cursor);
            }
        }
        Ok(block)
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

impl Cursor {
    /// Positions a fresh decoder at the beginning of the stream.
    fn start() -> Self {
        Self {
            state: InflateState::new_boxed(DataFormat::Raw),
            consumed: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

    use super::*;
    use crate::pack::ArchiveBytes;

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
                assert!(work <= LEN, "the first read visits each block once");
            } else {
                assert!(work <= 2 * BLOCK_BYTES, "offset {offset} inflated {work}");
            }
        }
    }

    #[test]
    fn ascending_member_reads_inflate_the_container_once() {
        let payload = payload();
        let zip = archive(&payload, CompressionMethod::Deflated);
        let cache = ReadCache::new(2 * BLOCK_BYTES);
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
    fn overstated_container_lengths_fail_without_losing_earlier_blocks() {
        let payload = payload();
        for compression in [CompressionMethod::Deflated, CompressionMethod::Stored] {
            let zip = archive(&payload, compression);
            let cache = ReadCache::new(0);
            let container = ContainerEntry::new(0, LEN + BLOCK_BYTES, &cache);
            assert_eq!(
                container.read(&zip, &cache, LEN as u64, 1),
                Err(AdmissionError::InvalidFileData)
            );
            assert_eq!(
                container.read(&zip, &cache, 0, 4).unwrap().as_ref(),
                &payload[..4]
            );
        }
    }
}
