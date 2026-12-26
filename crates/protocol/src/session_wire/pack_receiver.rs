//! Admission and integrity checks shared by inline and independent archive delivery.

use std::path::Path;

use bridge::{
    BridgeError,
    contract::{KIND_PACK_DATA, PACK_CHUNK_BYTES},
};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt};

use super::{CoreMessage, SessionHandoff, decode_core_message, invalid};

/// One complete archive and the SHA-256 this client checked over exactly these bytes, if any.
/// Only [`HandoffPackReceiver`] records a digest, and the bytes cannot change while it is held.
#[derive(Clone)]
pub struct HandoffArchive {
    bytes: Vec<u8>,
    verified_sha256: Option<[u8; 32]>,
}

impl HandoffArchive {
    /// The digest checked when these bytes were received; `None` when nothing was declared.
    #[must_use]
    pub fn verified_sha256(&self) -> Option<[u8; 32]> {
        self.verified_sha256
    }

    /// Releases the bytes without their digest.
    #[must_use]
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

impl From<Vec<u8>> for HandoffArchive {
    /// Wraps bytes whose digest was never checked.
    fn from(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            verified_sha256: None,
        }
    }
}

impl std::ops::Deref for HandoffArchive {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.bytes
    }
}

/// One admitted archive, with its digest updated as bytes arrive.
struct Archive {
    size: u64,
    bytes: Vec<u8>,
    digest: Option<(Sha256, [u8; 32])>,
    verified_sha256: Option<[u8; 32]>,
}

/// Loads cached archives and reassembles streamed ones in handoff order.
pub struct HandoffPackReceiver {
    archives: Vec<Archive>,
    next: usize,
}

impl HandoffPackReceiver {
    /// Checks the whole selection before loading any cache or accepting archive bytes.
    /// Cache reads belong on a blocking worker and use only the caller's trusted root.
    pub fn new(handoff: &SessionHandoff, cache_root: Option<&Path>) -> Result<Self, BridgeError> {
        for pack in &handoff.packs {
            if usize::try_from(pack.size).map_or(true, |size| size > isize::MAX as usize) {
                return Err(invalid("handoff archive size cannot be represented"));
            }
        }
        let mut archives = Vec::with_capacity(handoff.packs.len());
        let load = |pack: &super::HandoffPack| -> Result<Archive, BridgeError> {
            let bytes = match &pack.cache {
                Some(reference) => reference.read(cache_root, pack.size)?,
                None => Vec::new(),
            };
            let verified_sha256 = pack.cache.as_ref().map(|reference| reference.sha256);
            // A cached body has already passed the reference digest. Keep the second
            // declaration for the same ordered completion check as a streamed body.
            let digest = pack.sha256.map(|expected| (Sha256::new(), expected));
            Ok(Archive {
                size: pack.size,
                bytes,
                digest,
                verified_sha256,
            })
        };
        for batch in handoff.packs.chunks(2) {
            #[cfg(not(target_arch = "wasm32"))]
            if let [a, b] = batch
                && a.cache.is_some()
                && b.cache.is_some()
            {
                let (first, second) = std::thread::scope(|scope| {
                    let other = std::thread::Builder::new().spawn_scoped(scope, || load(b));
                    let first = load(a);
                    let second = match other {
                        Ok(worker) => worker
                            .join()
                            .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
                        Err(_) => load(b),
                    };
                    (first, second)
                });
                archives.push(first?);
                archives.push(second?);
                continue;
            }
            for pack in batch {
                archives.push(load(pack)?);
            }
        }
        let mut receiver = Self { archives, next: 0 };
        receiver.skip_complete()?;
        Ok(receiver)
    }

    /// Admits web archives only with a digest and without native filesystem references.
    pub fn web(handoff: &SessionHandoff) -> Result<Self, BridgeError> {
        if handoff
            .packs
            .iter()
            .any(|pack| pack.sha256.is_none() || pack.cache.is_some())
        {
            return Err(invalid("web archive requires a streamed digest"));
        }
        Self::new(handoff, None)
    }

    /// Whether every declared archive has passed its length and digest checks.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.next == self.archives.len()
    }

    /// Appends a nonempty chunk to the first incomplete archive and checks its final digest.
    pub fn accept(&mut self, index: u32, data: &[u8]) -> Result<(), BridgeError> {
        if self.is_complete() || self.next as u64 != u64::from(index) {
            return Err(invalid("pack data out of order"));
        }
        let archive = &mut self.archives[self.next];
        if data.is_empty() || data.len() as u64 > archive.size - archive.bytes.len() as u64 {
            return Err(invalid("pack data exceeds the archive size"));
        }
        if let Some((hash, _)) = &mut archive.digest {
            hash.update(data);
        }
        archive.bytes.extend_from_slice(data);
        self.skip_complete()
    }

    /// Reads one join's independent stream through FIN. Extra, truncated or misassociated data
    /// fails the join. Dropping this future and its stream resets browser receive ownership.
    pub async fn receive_stream(
        &mut self,
        join: u64,
        mut stream: impl AsyncRead + Unpin,
    ) -> Result<(), BridgeError> {
        if join == 0 || stream.read_u64().await? != join {
            return Err(invalid("pack stream join mismatch"));
        }
        loop {
            let mut header = [0; 4];
            if stream.read(&mut header[..1]).await? == 0 {
                return if self.is_complete() {
                    Ok(())
                } else {
                    Err(invalid("pack stream incomplete"))
                };
            }
            stream.read_exact(&mut header[1..]).await?;
            let length = u32::from_be_bytes(header) as usize;
            if !(6..=PACK_CHUNK_BYTES + 5).contains(&length) {
                return Err(invalid("pack stream frame limit"));
            }
            // Grow only as bytes arrive; a declared chunk never reserves its entire size.
            let mut frame = Vec::new();
            let mut limited = (&mut stream).take(length as u64);
            limited.read_to_end(&mut frame).await?;
            if frame.len() != length {
                return Err(invalid("truncated pack stream frame"));
            }
            if frame.first() != Some(&KIND_PACK_DATA) {
                return Err(invalid("non-pack frame on pack stream"));
            }
            match decode_core_message(frame.into())? {
                CoreMessage::PackData { index, data } => self.accept(index, &data)?,
                _ => return Err(invalid("non-pack frame on pack stream")),
            }
        }
    }

    /// Returns verified archives in handoff order; partial or corrupt archives cannot escape.
    pub fn into_archives(self) -> Result<Vec<HandoffArchive>, BridgeError> {
        if !self.is_complete() {
            return Err(invalid("pack data incomplete"));
        }
        Ok(self
            .archives
            .into_iter()
            .map(|archive| HandoffArchive {
                bytes: archive.bytes,
                verified_sha256: archive.verified_sha256,
            })
            .collect())
    }

    /// Verifies finished archives, including empty and cached ones, before advancing.
    fn skip_complete(&mut self) -> Result<(), BridgeError> {
        while let Some(archive) = self.archives.get_mut(self.next) {
            if archive.bytes.len() as u64 != archive.size {
                break;
            }
            // Chunks grew the buffer as they arrived; the session keeps only the archive.
            archive.bytes.shrink_to_fit();
            if let Some((hash, expected)) = &mut archive.digest {
                let actual = archive
                    .verified_sha256
                    .unwrap_or_else(|| std::mem::take(hash).finalize().into());
                if actual != *expected {
                    return Err(invalid("streamed archive hash mismatch"));
                }
                archive.verified_sha256 = Some(actual);
            }
            self.next += 1;
        }
        Ok(())
    }
}
