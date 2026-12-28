//! Records the files a compiler actually consumes, including missing fallback candidates.

use std::{
    collections::{BTreeSet, HashMap, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    sync::{Arc, Mutex, RwLock},
};

/// A content read or directory listing that can affect a compiled subscriber.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PackDependency {
    File {
        path: String,
        limit: u64,
    },
    Directory(String),
    /// Matching names in the order in which a layer supplies its archive entries.
    ArchiveDirectory {
        prefix: String,
        suffix: String,
    },
    /// Names matching the suffixes under the prefix; unrelated files do not invalidate it.
    DirectoryWithSuffixes {
        prefix: String,
        suffixes: Vec<String>,
    },
    /// Names and bytes of every file under the prefix in any case, for a subscriber that reads
    /// lazily.
    Contents(String),
}

/// Shared only within one compilation; clones record into the same dependency set.
#[derive(Clone, Debug, Default)]
pub struct PackDependencies(Arc<Recorded>);

#[derive(Debug, Default)]
struct Recorded {
    files: [RwLock<HashMap<String, BTreeSet<u64>>>; 16],
    other: Mutex<BTreeSet<PackDependency>>,
}

impl PackDependencies {
    /// Returns an immutable copy without retaining the compilation's lock.
    pub fn snapshot(&self) -> BTreeSet<PackDependency> {
        let mut inputs = self
            .0
            .other
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        for shard in &self.0.files {
            for (path, limits) in shard.read().unwrap_or_else(|e| e.into_inner()).iter() {
                inputs.extend(limits.iter().map(|limit| PackDependency::File {
                    path: path.clone(),
                    limit: *limit,
                }));
            }
        }
        inputs
    }

    /// Restores the inputs retained alongside a reused compilation result.
    pub fn extend(&self, inputs: impl IntoIterator<Item = PackDependency>) {
        for input in inputs {
            match input {
                PackDependency::File { path, limit } => self.file(&path, limit),
                other => {
                    self.0
                        .other
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(other);
                }
            }
        }
    }

    /// Records an attempted read without allocating for an already recorded path and limit.
    pub(crate) fn file(&self, path: &str, limit: u64) {
        let mut hash = DefaultHasher::new();
        path.hash(&mut hash);
        let shard = &self.0.files[hash.finish() as usize % self.0.files.len()];
        if shard
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(path)
            .is_some_and(|limits| limits.contains(&limit))
        {
            return;
        }
        let mut files = shard.write().unwrap_or_else(|e| e.into_inner());
        if let Some(limits) = files.get_mut(path) {
            limits.insert(limit);
        } else {
            files.insert(path.to_owned(), BTreeSet::from([limit]));
        }
    }

    /// Directory dependencies track names and order separately from file contents.
    pub(crate) fn directory(&self, prefix: &str) {
        self.0
            .other
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(PackDependency::Directory(prefix.to_owned()));
    }

    /// Records all names and bytes that may be consumed after compilation.
    pub(crate) fn contents(&self, prefix: &str) {
        self.0
            .other
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(PackDependency::Contents(prefix.to_owned()));
    }

    /// Records a directory filter with sorted, unique suffixes for stable reload checks.
    pub(crate) fn directory_with_suffixes(&self, prefix: &str, suffixes: &[&str]) {
        let mut suffixes: Vec<String> =
            suffixes.iter().map(|suffix| (*suffix).to_owned()).collect();
        suffixes.sort();
        suffixes.dedup();
        self.0
            .other
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(PackDependency::DirectoryWithSuffixes {
                prefix: prefix.to_owned(),
                suffixes,
            });
    }
}

impl PackDependency {
    /// Appends `inputs` in a self-delimiting form that [`Self::decode_set`] reads back.
    pub fn encode_set(inputs: &BTreeSet<Self>, out: &mut Vec<u8>) {
        fn text(out: &mut Vec<u8>, value: &str) {
            out.extend_from_slice(&(value.len() as u32).to_le_bytes());
            out.extend_from_slice(value.as_bytes());
        }
        out.extend_from_slice(&(inputs.len() as u32).to_le_bytes());
        for input in inputs {
            match input {
                Self::File { path, limit } => {
                    out.push(0);
                    text(out, path);
                    out.extend_from_slice(&limit.to_le_bytes());
                }
                Self::Directory(prefix) => {
                    out.push(1);
                    text(out, prefix);
                }
                Self::DirectoryWithSuffixes { prefix, suffixes } => {
                    out.push(2);
                    text(out, prefix);
                    out.extend_from_slice(&(suffixes.len() as u32).to_le_bytes());
                    for suffix in suffixes {
                        text(out, suffix);
                    }
                }
                Self::Contents(prefix) => {
                    out.push(3);
                    text(out, prefix);
                }
                Self::ArchiveDirectory { prefix, suffix } => {
                    out.push(4);
                    text(out, prefix);
                    text(out, suffix);
                }
            }
        }
    }

    /// Reads a set written by [`Self::encode_set`] and returns the bytes after it.
    pub fn decode_set(bytes: &[u8]) -> Option<(BTreeSet<Self>, &[u8])> {
        let mut reader = Reader(bytes);
        let mut inputs = BTreeSet::new();
        for _ in 0..reader.u32()? {
            let input = match reader.take(1)?[0] {
                0 => Self::File {
                    path: reader.text()?,
                    limit: u64::from_le_bytes(reader.take(8)?.try_into().ok()?),
                },
                1 => Self::Directory(reader.text()?),
                2 => Self::DirectoryWithSuffixes {
                    prefix: reader.text()?,
                    suffixes: (0..reader.u32()?)
                        .map(|_| reader.text())
                        .collect::<Option<_>>()?,
                },
                3 => Self::Contents(reader.text()?),
                4 => Self::ArchiveDirectory {
                    prefix: reader.text()?,
                    suffix: reader.text()?,
                },
                _ => return None,
            };
            inputs.insert(input);
        }
        Some((inputs, reader.0))
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, length: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(length)?;
        self.0 = rest;
        Some(head)
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn text(&mut self) -> Option<String> {
        let length = self.u32()? as usize;
        String::from_utf8(self.take(length)?.to_vec()).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloned_recorders_preserve_every_path_limit_and_missing_read() {
        let recorded = PackDependencies::default();
        std::thread::scope(|scope| {
            for _ in 0..8 {
                let recorded = recorded.clone();
                scope.spawn(move || {
                    for _ in 0..32 {
                        recorded.file("missing.json", 7);
                        recorded.file("missing.json", 9);
                        recorded.file("Missing.json", 7);
                    }
                });
            }
        });
        recorded.directory("ui/");
        recorded.contents("sounds/");
        recorded.directory_with_suffixes("textures/", &[".png", ".jpg", ".png"]);
        let expected = BTreeSet::from([
            PackDependency::File {
                path: "missing.json".into(),
                limit: 7,
            },
            PackDependency::File {
                path: "missing.json".into(),
                limit: 9,
            },
            PackDependency::File {
                path: "Missing.json".into(),
                limit: 7,
            },
            PackDependency::Directory("ui/".into()),
            PackDependency::Contents("sounds/".into()),
            PackDependency::DirectoryWithSuffixes {
                prefix: "textures/".into(),
                suffixes: vec![".jpg".into(), ".png".into()],
            },
        ]);
        assert_eq!(recorded.snapshot(), expected);
        let restored = PackDependencies::default();
        restored.extend(expected.clone());
        assert_eq!(restored.snapshot(), expected);
    }

    #[test]
    fn an_encoded_set_round_trips_and_truncation_is_rejected() {
        let inputs = BTreeSet::from([
            PackDependency::File {
                path: "entity/a.json".into(),
                limit: 7,
            },
            PackDependency::Directory("textures/".into()),
            PackDependency::ArchiveDirectory {
                prefix: "particles/".into(),
                suffix: ".json".into(),
            },
            PackDependency::DirectoryWithSuffixes {
                prefix: "models/".into(),
                suffixes: vec![".json".into(), ".geo.json".into()],
            },
            PackDependency::Contents("sounds/".into()),
        ]);
        let mut bytes = Vec::new();
        PackDependency::encode_set(&inputs, &mut bytes);
        bytes.extend_from_slice(b"tail");
        let (decoded, rest) = PackDependency::decode_set(&bytes).unwrap();
        assert_eq!((decoded, rest), (inputs, &b"tail"[..]));
        assert!(PackDependency::decode_set(&bytes[..bytes.len() - 9]).is_none());
    }
}
