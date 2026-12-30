//! Precedence-ordered reads over an admitted stack.
//!
//! Layers are stored lowest priority first. Winning reads visit them backward;
//! merge consumers visit them forward so higher-priority definitions apply last.
//! Server handoff admission converts the wire order into this representation.

use std::{collections::BTreeSet, sync::Arc};

use crate::{
    AdmissionError, PackDependencies, ValidatedPack, ValidatedPackStack, parser::MANIFEST_NAMES,
};

/// A read-only merged namespace over one session's admitted packs.
#[derive(Clone, Debug)]
pub struct LayeredPackView {
    stack: Arc<ValidatedPackStack>,
    dependencies: Option<PackDependencies>,
}

impl LayeredPackView {
    #[must_use]
    pub const fn new(stack: Arc<ValidatedPackStack>) -> Self {
        Self {
            stack,
            dependencies: None,
        }
    }

    /// Records only the inputs consumed by this subscriber's compilation.
    pub fn tracked(stack: Arc<ValidatedPackStack>) -> Self {
        Self {
            stack,
            dependencies: Some(PackDependencies::default()),
        }
    }

    /// Returns this compilation's dependency recorder, if tracking was requested.
    pub fn dependencies(&self) -> Option<&PackDependencies> {
        self.dependencies.as_ref()
    }

    #[must_use]
    pub fn stack(&self) -> &ValidatedPackStack {
        &self.stack
    }

    /// Shares admitted archives with a separate subscriber's worker view.
    pub fn shared_stack(&self) -> Arc<ValidatedPackStack> {
        self.stack.clone()
    }

    /// Returns the winning copy of `path`. A pack whose copy cannot be read is
    /// skipped so the next layer down can still supply it.
    #[must_use]
    pub fn read(&self, path: &str) -> Option<Box<[u8]>> {
        self.read_capped(path, u64::MAX)
    }

    /// Like [`read`](Self::read) but reads at most `limit` uncompressed bytes; a
    /// copy over the limit is skipped, so a lower layer's copy can still win.
    #[must_use]
    pub fn read_capped(&self, path: &str, limit: u64) -> Option<Box<[u8]>> {
        self.read_capped_with_layer(path, limit)
            .map(|(_, bytes)| bytes)
    }

    /// Returns a bounded read and its layer index, counting from the highest priority pack.
    #[must_use]
    pub fn read_capped_with_layer(&self, path: &str, limit: u64) -> Option<(usize, Box<[u8]>)> {
        self.read_shared_with_layer(path, limit)
            .map(|(index, bytes)| (index, Box::from(bytes.as_ref())))
    }

    /// Shares the winning plaintext without allocating another copy for a decoder.
    pub fn read_shared_with_layer(&self, path: &str, limit: u64) -> Option<(usize, Arc<[u8]>)> {
        self.track_file(path, limit);
        self.stack
            .packs()
            .iter()
            .rev()
            .enumerate()
            .find_map(|(index, pack)| {
                let bytes = pack.read_shared(path, limit).ok()??;
                Some((index, bytes))
            })
    }

    /// Every readable copy of `path`, lowest precedence first.
    #[must_use]
    pub fn read_layers(&self, path: &str) -> Vec<Box<[u8]>> {
        self.read_layers_capped(path, u64::MAX).collect()
    }

    /// Records even empty-stack lookups while streaming bounded layer candidates.
    pub fn read_layers_capped<'a>(
        &'a self,
        path: &'a str,
        limit: u64,
    ) -> impl DoubleEndedIterator<Item = Box<[u8]>> + 'a {
        self.track_file(path, limit);
        self.stack
            .packs()
            .iter()
            .filter_map(move |pack| pack.read_file_with_limit(path, limit).ok().flatten())
    }

    /// Admitted packs, lowest precedence first.
    pub fn layers(&self) -> impl DoubleEndedIterator<Item = PackLayer<'_>> {
        self.stack.packs().iter().map(|pack| PackLayer {
            pack,
            dependencies: self.dependencies.as_ref(),
        })
    }

    /// Records an exact deferred read, including a missing file or a rejected override.
    pub fn track_file(&self, path: &str, limit: u64) {
        if let Some(dependencies) = &self.dependencies {
            dependencies.file(path, limit);
        }
    }

    /// Records that a later consumer may read any file under `prefix` after compilation ends.
    pub fn track_contents(&self, prefix: &str) {
        if let Some(dependencies) = &self.dependencies {
            dependencies.contents(prefix);
        }
    }

    /// Records the names under `prefix`, even when no layer is admitted yet.
    pub fn track_directory(&self, prefix: &str) {
        if let Some(dependencies) = &self.dependencies {
            dependencies.directory(prefix);
        }
    }

    /// Streams matching files from low to high priority, preserving archive order per layer.
    /// The listing itself is a dependency even if the stack is empty or only the order changes.
    pub fn read_archive_files<'a>(
        &'a self,
        prefix: &'a str,
        suffix: &'a str,
        limit: u64,
    ) -> impl Iterator<Item = (&'a str, Arc<[u8]>)> {
        if let Some(dependencies) = &self.dependencies {
            dependencies.extend([crate::PackDependency::ArchiveDirectory {
                prefix: prefix.into(),
                suffix: suffix.into(),
            }]);
        }
        self.stack.packs().iter().flat_map(move |pack| {
            pack.archive_files(prefix, suffix)
                .into_iter()
                .filter_map(move |path| {
                    self.track_file(path, limit);
                    Some((path, pack.read_shared(path, limit).ok()??))
                })
        })
    }

    /// Lists the union of logical files under `prefix` in lexical order.
    #[must_use]
    pub fn list(&self, prefix: &str) -> Vec<&str> {
        if let Some(dependencies) = &self.dependencies {
            dependencies.directory(prefix);
        }
        let mut paths = BTreeSet::new();
        for pack in self.stack.packs() {
            paths.extend(pack.files_under(prefix).iter().copied());
        }
        paths.into_iter().collect()
    }

    /// Records a filtered name set independently of the layer that supplies each file.
    pub fn track_directory_with_suffixes(&self, prefix: &str, suffixes: &[&str]) {
        if let Some(dependencies) = &self.dependencies {
            dependencies.directory_with_suffixes(prefix, suffixes);
        }
    }

    /// Lists only matching suffixes, recording that filtered namespace as the dependency.
    #[must_use]
    pub fn list_with_suffixes(&self, prefix: &str, suffixes: &[&str]) -> Vec<&str> {
        self.track_directory_with_suffixes(prefix, suffixes);
        let mut paths = BTreeSet::new();
        for pack in self.stack.packs() {
            paths.extend(
                pack.files_under(prefix)
                    .iter()
                    .copied()
                    .filter(|path| suffixes.iter().any(|suffix| path.ends_with(suffix))),
            );
        }
        paths.into_iter().collect()
    }
}

/// A layer read shares the parent view's dependency recorder.
pub struct PackLayer<'a> {
    pack: &'a ValidatedPack,
    dependencies: Option<&'a PackDependencies>,
}

impl<'a> PackLayer<'a> {
    /// Lists names in the layer while retaining the pack's original precedence.
    pub fn files_under(&self, prefix: &str) -> Box<[&'a str]> {
        if let Some(dependencies) = self.dependencies {
            dependencies.directory(prefix);
        }
        self.pack.files_under(prefix)
    }

    /// The engine version this pack's manifest has definitions load for, or `None` when it
    /// states none the client reads.
    pub fn engine_version(&self) -> Option<[u16; 3]> {
        let manifest = MANIFEST_NAMES
            .into_iter()
            .find_map(|name| self.read_file(name).ok().flatten())?;
        crate::manifest::engine_version(&manifest)
    }

    /// Records successful and missing layer reads so a newly added override invalidates them.
    pub fn read_file(&self, path: &str) -> Result<Option<Box<[u8]>>, AdmissionError> {
        if let Some(dependencies) = self.dependencies {
            dependencies.file(path, u64::MAX);
        }
        self.pack.read_file(path)
    }

    /// Shares a layer's bytes and records the same dependency as an owned read.
    pub fn read_shared(&self, path: &str) -> Result<Option<Arc<[u8]>>, AdmissionError> {
        if let Some(dependencies) = self.dependencies {
            dependencies.file(path, u64::MAX);
        }
        self.pack.read_shared(path, u64::MAX)
    }

    /// The indexed entry size without a read; changes still invalidate the subscriber.
    #[must_use]
    pub fn file_size(&self, path: &str) -> Option<u64> {
        if let Some(dependencies) = self.dependencies {
            dependencies.file(path, u64::MAX);
        }
        self.pack.file_size(path)
    }

    /// Records a bounded layer read, including missing or oversized overrides.
    pub fn read_file_with_limit(
        &self,
        path: &str,
        limit: u64,
    ) -> Result<Option<Box<[u8]>>, AdmissionError> {
        if let Some(dependencies) = self.dependencies {
            dependencies.file(path, limit);
        }
        self.pack.read_file_with_limit(path, limit)
    }
}
