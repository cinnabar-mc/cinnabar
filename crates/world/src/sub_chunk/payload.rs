use super::{BlockIds, Reader, SubChunk};
use std::{
    any::Any,
    sync::{Arc, Mutex},
};
use xxhash_rust::xxh3::xxh3_128;

pub(super) struct InlinePayload {
    length: usize,
    hash: u128, // Process-local only.
    y_index: Option<i8>,
    context: Arc<dyn Any + Send + Sync>,
}

/// A cache update never changes block values or the section's shared Arc identity.
#[derive(Debug, Default)]
pub(super) struct InlinePayloadCache(Mutex<Option<Arc<InlinePayload>>>);

impl Clone for InlinePayloadCache {
    /// Clones the identity into an independent cache so mutations cannot invalidate older snapshots.
    fn clone(&self) -> Self {
        Self(Mutex::new(self.snapshot()))
    }
}

impl InlinePayloadCache {
    /// Releases the lock before registry checks and hashing.
    fn snapshot(&self) -> Option<Arc<InlinePayload>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Keeps the resident section shared when only its wire encoding changed.
    fn replace(&self, payload: Option<Arc<InlinePayload>>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = payload;
    }

    /// Decoding and block edits already have exclusive access.
    fn slot(&mut self) -> &mut Option<Arc<InlinePayload>> {
        self.0.get_mut().unwrap_or_else(|e| e.into_inner())
    }

    /// Clears only the exclusively owned section before mutation.
    pub(super) fn clear(&mut self) {
        *self.slot() = None;
    }
}

impl std::fmt::Debug for InlinePayload {
    /// Shows cache size without dumping the retained registry snapshot.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("InlinePayload")
            .field("length", &self.length)
            .finish_non_exhaustive()
    }
}

impl SubChunk {
    /// Skips exactly the bytes consumed by an earlier complete decode with matching registries.
    /// Truncated decodes have no cache entry because appended bytes could change their result.
    /// The cached wire Y must fit the slot even if an equivalent encoding kept an older header.
    pub(crate) fn reuse_inline(
        &self,
        reader: &mut Reader<'_>,
        ids: &dyn BlockIds,
        slot_y: i32,
    ) -> bool {
        let Some(payload) = self.inline_payload.snapshot() else {
            return false;
        };
        if payload
            .y_index
            .is_some_and(|actual| i32::from(actual) != slot_y)
            || !ids.inline_cache_context_matches(payload.context.as_ref())
        {
            return false;
        }
        let Some(bytes) = reader.remaining().get(..payload.length) else {
            return false;
        };
        if xxh3_128(bytes) != payload.hash {
            return false;
        }
        reader.read_exact(payload.length);
        true
    }

    /// Transfers a freshly decoded wire identity when equal block values keep the resident Arc.
    pub(crate) fn retain_inline_identity_from(&self, decoded: &Self) {
        self.inline_payload
            .replace(decoded.inline_payload.snapshot());
    }

    /// Retains the consumed byte length, digest, wire Y, and registry identity after a complete decode.
    pub(crate) fn read_inline(
        reader: &mut Reader<'_>,
        ids: &dyn BlockIds,
        context: Option<&Arc<dyn Any + Send + Sync>>,
    ) -> Self {
        let bytes = reader.remaining();
        let start = reader.position();
        let mut section = Self::read(reader, ids);
        if !reader.failed_read
            && !section.has_no_storages()
            && let Some(context) = context
        {
            let length = reader.position() - start;
            let payload = InlinePayload {
                length,
                hash: xxh3_128(&bytes[..length]),
                y_index: section.y_index(),
                context: Arc::clone(context),
            };
            *section.inline_payload.slot() = Some(Arc::new(payload));
        }
        section
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RawBlockIds;

    #[test]
    fn replacing_a_wire_identity_leaves_cloned_snapshots_independent() {
        let ids = RawBlockIds { air: 0 };
        let context = ids.inline_cache_context();
        let read =
            |bytes: &[u8]| SubChunk::read_inline(&mut Reader::new(bytes), &ids, context.as_ref());
        let old = [8, 1, 1, 2];
        let new = [9, 1, 0, 1, 2];
        let section = read(&old);
        let snapshot = section.clone();
        let decoded = read(&new);
        assert!(section.blocks_match(&decoded));
        section.retain_inline_identity_from(&decoded);
        for (section, expected, changed) in [
            (&section, new.as_slice(), [9, 1, 0, 1, 4].as_slice()),
            (&snapshot, old.as_slice(), [8, 1, 1, 4].as_slice()),
        ] {
            let mut reader = Reader::new(changed);
            assert!(!section.reuse_inline(&mut reader, &ids, 0));
            assert_eq!(reader.position(), 0);
            let mut reader = Reader::new(expected);
            assert!(section.reuse_inline(&mut reader, &ids, 0));
            assert_eq!(reader.position(), expected.len());
        }
    }
}
