//! Subscriber fingerprints preserve unchanged compiled resources across stack edits.

use crate::PackInputs;
use rayon::prelude::*;
use resource_pack::{PackAdmission, PackDependency, ValidatedPack, ValidatedPackStack};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Subscriber {
    Blocks,
    BlockEntityArt,
    Atmosphere,
    Particles,
    Icons,
    Glyphs,
    Entities,
    Ui,
    Sounds,
    Language,
    AimAssist,
}

impl Subscriber {
    /// A profiler zone named for this subscriber, since zone names must be static.
    fn zone(self) -> tracing::Span {
        match self {
            Self::Blocks => tracing::info_span!("pack.compile.blocks"),
            Self::BlockEntityArt => tracing::info_span!("pack.compile.block_entity_art"),
            Self::Atmosphere => tracing::info_span!("pack.compile.atmosphere"),
            Self::Particles => tracing::info_span!("pack.compile.particles"),
            Self::Icons => tracing::info_span!("pack.compile.icons"),
            Self::Glyphs => tracing::info_span!("pack.compile.glyphs"),
            Self::Entities => tracing::info_span!("pack.compile.entities"),
            Self::Ui => tracing::info_span!("pack.compile.ui"),
            Self::Sounds => tracing::info_span!("pack.compile.sounds"),
            Self::Language => tracing::info_span!("pack.compile.language"),
            Self::AimAssist => tracing::info_span!("pack.compile.aim_assist"),
        }
    }
}

pub type Dependencies = BTreeMap<Subscriber, BTreeSet<PackDependency>>;

/// Runs one compiler with an independent record of its successful and missing reads.
pub fn compile<T>(
    subscriber: Subscriber,
    stack: &std::sync::Arc<ValidatedPackStack>,
    dependencies: &mut Dependencies,
    build: impl FnOnce(&resource_pack::LayeredPackView) -> T,
) -> T {
    let zone = subscriber.zone();
    let _timing = bridge::join_profile::JoinProfile::current().stage(
        zone.metadata()
            .map_or("pack.compile", |metadata| metadata.name()),
    );
    let _zone = zone.entered();
    let view = resource_pack::LayeredPackView::tracked(stack.clone());
    let output = build(&view);
    let inputs = view.dependencies().expect("tracked view").snapshot();
    dependencies.insert(subscriber, inputs);
    output
}

/// One subscriber's output and, when compiled rather than reused, its reads; `None` once
/// cancelled before it started.
pub fn compile_part<T>(
    stack: &std::sync::Arc<ValidatedPackStack>,
    cancelled: &(dyn Fn() -> bool + Sync),
    changed: bool,
    subscriber: Subscriber,
    reuse: T,
    build: impl FnOnce(&resource_pack::LayeredPackView) -> T,
) -> Option<(T, Option<BTreeSet<PackDependency>>)> {
    if !changed {
        return Some((reuse, None));
    }
    if cancelled() {
        return None;
    }
    let mut inputs = Dependencies::new();
    let output = compile(subscriber, stack, &mut inputs, build);
    Some((output, inputs.remove(&subscriber)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Changes {
    pub blocks: bool,
    pub block_entity_art: bool,
    pub atmosphere: bool,
    pub particles: bool,
    pub icons: bool,
    pub glyphs: bool,
    pub entities: bool,
    pub ui: bool,
    pub sounds: bool,
    pub language: bool,
    pub aim_assist: bool,
}

impl Changes {
    /// Every subscriber compiles from scratch.
    pub const fn all() -> Self {
        Self {
            blocks: true,
            block_entity_art: true,
            atmosphere: true,
            particles: true,
            icons: true,
            glyphs: true,
            entities: true,
            ui: true,
            sounds: true,
            language: true,
            aim_assist: true,
        }
    }

    /// For a stack whose every read matches the one `previous` compiled: only the subscribers
    /// that also read StartGame facts compile again, and only when those facts differ.
    pub fn for_inputs(previous: &PackInputs, next: &PackInputs) -> Self {
        Self {
            blocks: !next.same_blocks(previous),
            block_entity_art: false,
            atmosphere: false,
            particles: false,
            icons: !next.same_icons(previous),
            glyphs: false,
            entities: false,
            ui: false,
            sounds: false,
            language: false,
            aim_assist: false,
        }
    }

    /// Compares recorded layer reads; a subscriber without a prior compile must compile.
    pub fn between(
        stack: &ValidatedPackStack,
        previous: Option<(&PackAdmission, &Dependencies)>,
    ) -> Self {
        let Some((admission, dependencies)) = previous else {
            return Self::all();
        };
        let Some(old) = admission.stack() else {
            return Self::all();
        };
        // Equal leading and trailing layer digests cancel even when empty layers are omitted.
        let (old, new) = changed_layers(old.packs(), stack.packs());
        let trie = (!old.is_empty() || !new.is_empty())
            .then(|| PrefixTrie::new(dependencies.values().flatten()));
        let layers = trie
            .as_ref()
            .map(|trie| rayon::join(|| trie.index(old), || trie.index(new)));
        let changed = |subscriber| {
            let Some(inputs) = dependencies.get(&subscriber) else {
                return true;
            };
            let Some((old, new)) = &layers else {
                return false;
            };
            // UI definitions and animation sidecars also resolve mixed-case JSON names.
            let fold = subscriber == Subscriber::Ui;
            let (before, after) = rayon::join(
                || fingerprint(old, inputs, fold),
                || fingerprint(new, inputs, fold),
            );
            before != after
        };
        // Changed blocks already require icon compilation; the other comparisons stay parallel.
        let ((blocks, icons), compared) = rayon::join(
            || {
                let blocks = changed(Subscriber::Blocks);
                (blocks, blocks || changed(Subscriber::Icons))
            },
            || {
                [
                    Subscriber::BlockEntityArt,
                    Subscriber::Atmosphere,
                    Subscriber::Particles,
                    Subscriber::Glyphs,
                    Subscriber::Entities,
                    Subscriber::Ui,
                    Subscriber::Sounds,
                    Subscriber::Language,
                    Subscriber::AimAssist,
                ]
                .into_par_iter()
                .map(|subscriber| (subscriber, changed(subscriber)))
                .collect::<BTreeMap<_, _>>()
            },
        );
        let changed = |subscriber: Subscriber| compared[&subscriber];
        Self {
            blocks,
            block_entity_art: changed(Subscriber::BlockEntityArt),
            atmosphere: changed(Subscriber::Atmosphere),
            particles: changed(Subscriber::Particles),
            icons,
            glyphs: changed(Subscriber::Glyphs),
            entities: changed(Subscriber::Entities),
            ui: changed(Subscriber::Ui),
            sounds: changed(Subscriber::Sounds),
            language: changed(Subscriber::Language),
            aim_assist: changed(Subscriber::AimAssist),
        }
    }
}

/// Keeps layer order intact while skipping common archives on either side of an edit.
fn changed_layers<'a>(
    old: &'a [ValidatedPack],
    new: &'a [ValidatedPack],
) -> (&'a [ValidatedPack], &'a [ValidatedPack]) {
    let start = old
        .iter()
        .zip(new)
        .take_while(|(a, b)| a.known_same_reads(b))
        .count();
    let (old, new) = (&old[start..], &new[start..]);
    let end = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take_while(|(a, b)| a.known_same_reads(b))
        .count();
    (&old[..old.len() - end], &new[..new.len() - end])
}

/// Replays readable and rejected file dependencies without consuming unrelated textures.
pub fn dependency_fingerprint(
    stack: &ValidatedPackStack,
    inputs: &BTreeSet<PackDependency>,
) -> [u8; 32] {
    fingerprint(&PrefixTrie::new(inputs).index(stack.packs()), inputs, false)
}

#[derive(Default)]
struct Node {
    edges: BTreeMap<u8, usize>,
    bucket: Option<usize>,
}

/// One bucket per folded prefix, shared across subscribers and case variants.
struct PrefixTrie {
    nodes: Vec<Node>,
    buckets: usize,
}

impl PrefixTrie {
    /// File reads already have a direct index. Listings and deferred reads share this walk.
    fn new<'a>(inputs: impl IntoIterator<Item = &'a PackDependency>) -> Self {
        let mut nodes = vec![Node::default()];
        let mut buckets = 0;
        for input in inputs {
            let prefix = match input {
                PackDependency::File { .. } | PackDependency::ArchiveDirectory { .. } => continue,
                PackDependency::Directory(prefix)
                | PackDependency::Contents(prefix)
                | PackDependency::DirectoryWithSuffixes { prefix, .. } => prefix,
            };
            let mut node = 0;
            for byte in prefix.bytes() {
                let byte = byte.to_ascii_lowercase();
                let next = nodes.len();
                node = *nodes[node].edges.entry(byte).or_insert(next);
                if node == next {
                    nodes.push(Node::default());
                }
            }
            if nodes[node].bucket.is_none() {
                nodes[node].bucket = Some(buckets);
                buckets += 1;
            }
        }
        Self { nodes, buckets }
    }

    /// Visits every matching ancestor, including the empty and full-path prefixes.
    fn matches<'a>(&self, paths: impl Iterator<Item = &'a str>) -> Vec<Vec<&'a str>> {
        let mut matches = vec![Vec::new(); self.buckets];
        if self.buckets == 0 {
            return matches;
        }
        for path in paths {
            let mut node = &self.nodes[0];
            let mut bytes = path.bytes();
            loop {
                if let Some(bucket) = node.bucket {
                    matches[bucket].push(path);
                }
                let Some(next) = bytes
                    .next()
                    .and_then(|byte| node.edges.get(&byte.to_ascii_lowercase()))
                else {
                    break;
                };
                node = &self.nodes[*next];
            }
        }
        matches
    }

    /// Each layer is indexed once, before the subscribers compare their own reads.
    fn index<'a>(&'a self, packs: &'a [ValidatedPack]) -> Vec<Layer<'a>> {
        packs
            .par_iter()
            .map(|pack| Layer {
                pack,
                trie: self,
                matches: self.matches(pack.file_paths()),
            })
            .collect()
    }
}

struct Layer<'a> {
    pack: &'a ValidatedPack,
    trie: &'a PrefixTrie,
    matches: Vec<Vec<&'a str>>,
}

impl<'a> Layer<'a> {
    /// Replays one recorded prefix in original lexical order.
    fn paths(&self, prefix: &str) -> impl Iterator<Item = &'a str> {
        let mut node = &self.trie.nodes[0];
        for byte in prefix.bytes() {
            node = &self.trie.nodes[node.edges[&byte.to_ascii_lowercase()]];
        }
        self.matches[node.bucket.expect("recorded prefix")]
            .iter()
            .copied()
    }
}

/// Preserves layer boundaries and dependency order independently of parallel reads.
fn fingerprint(
    layers: &[Layer<'_>],
    inputs: &BTreeSet<PackDependency>,
    fold_listings: bool,
) -> [u8; 32] {
    let _zone = tracing::info_span!("pack.diff.fingerprint", inputs = inputs.len()).entered();
    let layers: Vec<_> = layers
        .par_iter()
        .map(|layer| layer_fingerprint(layer, inputs, fold_listings))
        .collect();
    let mut hash = Sha256::new();
    for layer in layers.into_iter().flatten() {
        hash.update(layer);
    }
    hash.finalize().into()
}

/// One input as a layer replays it; uncached reads inflate in parallel.
enum Part<'a> {
    File {
        path: &'a str,
        limit: u64,
    },
    Listed {
        tag: u8,
        prefix: &'a str,
        path: &'a str,
    },
    Contents(&'a str),
}

/// A read's outcome, with the bytes reduced to their digest.
enum Read {
    Bytes([u8; 32]),
    Missing,
    Rejected,
}

/// The layer's digest over `inputs`, or `None` when none of them is present in `pack`.
fn layer_fingerprint(
    layer: &Layer<'_>,
    inputs: &BTreeSet<PackDependency>,
    fold_listings: bool,
) -> Option<[u8; 32]> {
    let pack = layer.pack;
    let mut parts = Vec::new();
    for input in inputs {
        match input {
            PackDependency::File { path, limit } => parts.push(Part::File {
                path,
                limit: *limit,
            }),
            PackDependency::ArchiveDirectory { prefix, suffix } => {
                parts.extend(pack.archive_files(prefix, suffix).into_iter().map(|path| {
                    Part::Listed {
                        tag: 5,
                        prefix,
                        path,
                    }
                }));
            }
            PackDependency::Directory(prefix) => {
                parts.extend(
                    layer
                        .paths(prefix)
                        .filter(|path| path.starts_with(prefix))
                        .map(|path| Part::Listed {
                            tag: 1,
                            prefix,
                            path,
                        }),
                );
            }
            PackDependency::DirectoryWithSuffixes { prefix, suffixes } => {
                // The atlas discovers image extensions across the whole archive by exact spelling.
                let fold_listings = fold_listings && !prefix.is_empty();
                parts.extend(
                    layer
                        .paths(prefix)
                        .filter(|path| fold_listings || path.starts_with(prefix))
                        .filter(|path| {
                            suffixes.iter().any(|suffix| {
                                if fold_listings {
                                    path.len() >= suffix.len()
                                        && path.as_bytes()[path.len() - suffix.len()..]
                                            .eq_ignore_ascii_case(suffix.as_bytes())
                                } else {
                                    path.ends_with(suffix)
                                }
                            })
                        })
                        .map(|path| Part::Listed {
                            tag: 3,
                            prefix,
                            path,
                        }),
                );
            }
            // Later reads ignore case, so other spellings of the prefix count too.
            PackDependency::Contents(prefix) => {
                parts.extend(layer.paths(prefix).map(Part::Contents));
            }
        }
    }
    let reads: Vec<_> = parts
        .par_iter()
        .map(|part| match part {
            Part::File { path, limit } => {
                Some(match pack.file_fingerprint_with_limit(path, *limit) {
                    Ok(Some(hash)) => Read::Bytes(hash),
                    Ok(None) => Read::Missing,
                    Err(_) => Read::Rejected,
                })
            }
            Part::Contents(path) => Some(match pack.file_fingerprint_with_limit(path, u64::MAX) {
                Ok(Some(hash)) => Read::Bytes(hash),
                _ => Read::Missing,
            }),
            Part::Listed { .. } => None,
        })
        .collect();
    let mut layer = Sha256::new();
    let mut populated = false;
    for (part, read) in parts.iter().zip(reads) {
        match (part, read) {
            (Part::File { path, .. }, Some(Read::Bytes(bytes))) => {
                layer.update([0]);
                hash_part(&mut layer, path.as_bytes());
                hash_part(&mut layer, &bytes);
                populated = true;
            }
            (Part::File { path, .. }, Some(Read::Rejected)) => {
                layer.update([4]);
                hash_part(&mut layer, path.as_bytes());
                populated = true;
            }
            (Part::Listed { tag, prefix, path }, _) => {
                layer.update([*tag]);
                hash_part(&mut layer, prefix.as_bytes());
                hash_part(&mut layer, path.as_bytes());
                populated = true;
            }
            (Part::Contents(path), read) => {
                layer.update([2]);
                hash_part(&mut layer, path.as_bytes());
                if let Some(Read::Bytes(bytes)) = read {
                    hash_part(&mut layer, &bytes);
                }
                populated = true;
            }
            (Part::File { .. }, _) => {}
        }
    }
    populated.then(|| layer.finalize().into())
}

/// Length framing prevents two adjacent names or payloads from aliasing one input.
fn hash_part(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

#[cfg(test)]
#[path = "reload_diff/tests.rs"]
mod tests;
