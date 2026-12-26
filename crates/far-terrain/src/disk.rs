//! The disk cache: one IO thread owns every file, enforces the caps and evicts by recency.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, PoisonError, RwLock,
        atomic::{AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::SystemTime,
};

use crossbeam_channel::{Receiver, Sender, bounded};

mod admission;
pub(crate) use admission::MAX_PENDING_OPERATIONS;
use admission::{Admission, Envelope};

#[cfg(test)]
mod tests;

use crate::{
    ColumnPos, ColumnSummary, NamespaceKey, ServerKey, SurfacePalette, Versioned, WorldKey,
    config::{WORLD_PROBE_EPOCHS, WORLD_PROBE_SIMILARITY},
    region::{RegionPos, decode_region, encode_region, is_stale_header, region_index},
    surface_similarity,
};

/// Per-server and global byte caps for the files under one root.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskBounds {
    pub server_cap_bytes: u64,
    pub global_cap_bytes: u64,
}

/// The identity decision retained while a visit waits for disk admission.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ResolutionIntent {
    /// Reuse a namespace only when its columns match the visit's probes.
    #[default]
    Probed,
    /// Reserve a new epoch even when later terrain probes match an earlier map.
    Fresh,
    /// Move the diverged visit's published columns into its new epoch.
    Migrate { from: NamespaceKey, since: u64 },
}

/// Results the IO thread sends back.
#[derive(Debug)]
pub enum DiskEvent {
    /// A region's stored columns; empty when nothing is cached there.
    Loaded {
        namespace: NamespaceKey,
        region: RegionPos,
        columns: Vec<(ColumnPos, Versioned)>,
    },
    /// These column versions reached the region file, where a read asked for afterwards sees
    /// them, or were dropped if it could not be `saved`.
    Written {
        namespace: NamespaceKey,
        region: RegionPos,
        columns: Vec<(ColumnPos, u64)>,
        saved: bool,
    },
    /// The epoch whose cached terrain matches the probes, or a new one, for the caller's
    /// world-entry token.
    Resolved {
        world: WorldKey,
        entry: u64,
        epoch: u32,
    },
}

enum Command {
    Write {
        namespace: NamespaceKey,
        region: RegionPos,
        columns: Vec<(u16, Versioned)>,
    },
    Load {
        namespace: NamespaceKey,
        region: RegionPos,
    },
    Resolve {
        world: WorldKey,
        entry: u64,
        intent: ResolutionIntent,
        probes: Vec<(ColumnPos, ColumnSummary)>,
    },
    ResolveWrite {
        world: WorldKey,
        entry: u64,
        intent: ResolutionIntent,
        probes: Vec<(ColumnPos, ColumnSummary)>,
        columns: Vec<(ColumnPos, Versioned)>,
    },
    Sync(Sender<()>),
}

/// Handle to the IO thread; dropping it finishes admitted writes first.
/// Work submission returns `false` when retained commands or results fill admission;
/// the caller may retry without waiting on the frame thread.
pub struct DiskCache {
    tx: Option<Sender<Envelope<Command>>>,
    admission: Arc<Admission>,
    rx: Receiver<Envelope<DiskEvent>>,
    thread: Option<JoinHandle<()>>,
    observed_version: Arc<AtomicU64>,
    palette: Arc<RwLock<SurfacePalette>>,
}

impl DiskCache {
    /// Starts the IO thread for files under `root`, or returns `None` if it cannot start.
    #[must_use]
    pub fn spawn(root: PathBuf, bounds: DiskBounds) -> Option<Self> {
        fs::create_dir_all(&root).ok()?;
        let lease = fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join(".writer.lock"))
            .ok()?;
        lease.try_lock().ok()?;
        let (tx, commands) = bounded::<Envelope<Command>>(MAX_PENDING_OPERATIONS);
        let (events, rx) = bounded(MAX_PENDING_OPERATIONS);
        let observed_version = Arc::new(AtomicU64::new(0));
        let worker_version = Arc::clone(&observed_version);
        let palette = Arc::<RwLock<SurfacePalette>>::default();
        let worker_palette = Arc::clone(&palette);
        let thread = std::thread::Builder::new()
            .name("far-terrain-io".into())
            .spawn(move || {
                // The descriptor owns the lease until all queued work has finished.
                let _lease = lease;
                let mut worker = Worker {
                    root,
                    bounds,
                    index: None,
                    early_reads: Default::default(),
                    claimed: HashSet::new(),
                    visits: HashMap::new(),
                    observed_version: worker_version,
                    palette: worker_palette,
                };
                for Envelope { value, mut permit } in commands {
                    if let Some(event) = worker.run(value) {
                        if let Some(permit) = &mut permit {
                            permit.shrink_to(event.retained_bytes());
                        }
                        let _ = events.send(Envelope {
                            value: event,
                            permit,
                        });
                    }
                }
            })
            .ok()?;
        Some(Self {
            tx: Some(tx),
            admission: Arc::new(Admission::default()),
            rx,
            thread: Some(thread),
            observed_version,
            palette,
        })
    }

    /// Compares later probes by how they look in `palette`, not only by their blocks.
    pub fn set_palette(&self, palette: &SurfacePalette) {
        *self.palette.write().unwrap_or_else(PoisonError::into_inner) = palette.clone();
    }

    /// Stores the given slots in one region, keeping whichever version of each is higher.
    pub fn write(
        &self,
        namespace: NamespaceKey,
        region: RegionPos,
        columns: Vec<(u16, Versioned)>,
    ) -> bool {
        self.send(Command::Write {
            namespace,
            region,
            columns,
        })
    }

    /// Attempts a read without retaining more than the pending-work budget.
    pub fn load(&self, namespace: NamespaceKey, region: RegionPos) -> bool {
        self.send(Command::Load { namespace, region })
    }

    /// Resolves a visit once, preserving its identity decision across retries and batches.
    pub fn resolve(
        &self,
        world: WorldKey,
        entry: u64,
        intent: ResolutionIntent,
        probes: Vec<(ColumnPos, ColumnSummary)>,
    ) -> bool {
        self.send(Command::Resolve {
            world,
            entry,
            intent,
            probes,
        })
    }

    /// Writes columns after resolving the visit's identity intent once. Empty batches can
    /// finish a deferred migration without waiting for more terrain.
    pub fn resolve_and_write(
        &self,
        world: WorldKey,
        entry: u64,
        intent: ResolutionIntent,
        probes: Vec<(ColumnPos, ColumnSummary)>,
        columns: Vec<(ColumnPos, Versioned)>,
    ) -> bool {
        self.send(Command::ResolveWrite {
            world,
            entry,
            intent,
            probes,
            columns,
        })
    }

    /// Events finished so far.
    pub fn events(&self) -> impl Iterator<Item = DiskEvent> + '_ {
        self.rx.try_iter().map(|envelope| envelope.value)
    }

    /// Highest version read by the worker, including events the owner has not consumed yet.
    pub(crate) fn observed_version(&self) -> u64 {
        self.observed_version.load(Ordering::Relaxed)
    }

    /// Blocks until every earlier command has finished; returns false if the worker stopped.
    pub fn sync(&self) -> bool {
        let (done, wait) = crossbeam_channel::bounded(1);
        self.tx.as_ref().is_some_and(|tx| {
            tx.send(Envelope {
                value: Command::Sync(done),
                permit: None,
            })
            .is_ok()
                && wait.recv().is_ok()
        })
    }

    /// Optional cache work is refused immediately when commands or results fill admission.
    fn send(&self, command: Command) -> bool {
        let Some(permit) = self.admission.acquire(command.retained_bytes()) else {
            return false;
        };
        self.tx.as_ref().is_some_and(|tx| {
            tx.try_send(Envelope {
                value: command,
                permit: Some(permit),
            })
            .is_ok()
        })
    }
}

impl Drop for DiskCache {
    fn drop(&mut self) {
        self.tx = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct FileEntry {
    server: ServerKey,
    bytes: u64,
    stamp: u64,
}

/// Every region file under the root with its size and recency order.
#[derive(Default)]
struct FileIndex {
    files: HashMap<PathBuf, FileEntry>,
    next_stamp: u64,
    total: u64,
    by_age: BTreeMap<u64, PathBuf>,
    servers: HashMap<ServerKey, ServerUsage>,
    by_size: BTreeSet<(u64, ServerKey)>,
}

#[derive(Default)]
struct ServerUsage {
    bytes: u64,
    stamps: BTreeSet<u64>,
}

struct Worker {
    root: PathBuf,
    bounds: DiskBounds,
    /// Built on first use, so a session that only reads never walks the whole cache.
    index: Option<FileIndex>,
    /// Read-only visits need no directory scan. Replay their latest touches on first write.
    early_reads: (u64, HashMap<PathBuf, u64>),
    /// Namespaces handed out by this run, so two worlds resolved before either writes
    /// never share one.
    claimed: HashSet<NamespaceKey>,
    /// The epoch each world visit resolved to, so every later write of that visit lands in it.
    visits: HashMap<(WorldKey, u64), u32>,
    observed_version: Arc<AtomicU64>,
    palette: Arc<RwLock<SurfacePalette>>,
}

impl Worker {
    fn run(&mut self, command: Command) -> Option<DiskEvent> {
        match command {
            Command::Write {
                namespace,
                region,
                columns,
            } => {
                let written = columns
                    .iter()
                    .map(|(slot, column)| (region.column(*slot), column.version))
                    .collect();
                let saved = self.write(namespace, region, columns);
                Some(DiskEvent::Written {
                    namespace,
                    region,
                    columns: written,
                    saved,
                })
            }
            Command::Load { namespace, region } => {
                let columns = self.load(namespace, region);
                let highest = columns
                    .iter()
                    .map(|(_, column)| column.version)
                    .max()
                    .unwrap_or(0);
                self.observed_version.fetch_max(highest, Ordering::Relaxed);
                Some(DiskEvent::Loaded {
                    namespace,
                    region,
                    columns,
                })
            }
            Command::Resolve {
                world,
                entry,
                intent,
                probes,
            } => {
                let epoch = self.resolve_entry(world, entry, intent, &probes);
                Some(DiskEvent::Resolved {
                    world,
                    entry,
                    epoch,
                })
            }
            Command::ResolveWrite {
                world,
                entry,
                intent,
                probes,
                columns,
            } => {
                let namespace = world.namespace(self.resolve_entry(world, entry, intent, &probes));
                let mut regions = BTreeMap::<RegionPos, Vec<(u16, Versioned)>>::new();
                for (pos, column) in columns {
                    regions
                        .entry(RegionPos::of(pos))
                        .or_default()
                        .push((region_index(pos), column));
                }
                for (region, columns) in regions {
                    self.write(namespace, region, columns);
                }
                None
            }
            Command::Sync(done) => {
                let _ = done.send(());
                None
            }
        }
    }

    fn region_path(&self, namespace: NamespaceKey, region: RegionPos) -> PathBuf {
        self.root
            .join(namespace.server.to_string())
            .join(namespace.directory())
            .join(region.file_name())
    }

    /// Merges `columns` into their region file; false leaves the file as it was.
    fn write(
        &mut self,
        namespace: NamespaceKey,
        region: RegionPos,
        columns: Vec<(u16, Versioned)>,
    ) -> bool {
        let path = self.region_path(namespace, region);
        let mut merged = read_region(&path).unwrap_or_default();
        merged.extend(columns);
        let bytes = encode_region(&merged);
        if let Err(error) = write_atomic(&path, &bytes) {
            tracing::warn!(server = %namespace.server, %error, "far-terrain region write failed");
            return false;
        }
        self.index()
            .record(path, namespace.server, bytes.len() as u64);
        self.enforce_caps();
        true
    }

    fn load(&mut self, namespace: NamespaceKey, region: RegionPos) -> Vec<(ColumnPos, Versioned)> {
        let path = self.region_path(namespace, region);
        if !path.exists() {
            return Vec::new();
        }
        match read_region(&path) {
            Some(columns) => {
                if let Some(index) = &mut self.index {
                    index.touch(&path);
                } else {
                    self.early_reads.0 += 1;
                    self.early_reads.1.insert(path, self.early_reads.0);
                }
                columns
                    .into_iter()
                    .map(|(slot, summary)| (region.column(slot), summary))
                    .collect()
            }
            None => {
                if remove_cached_file(&path)
                    && let Some(index) = &mut self.index
                {
                    index.remove(&path);
                }
                Vec::new()
            }
        }
    }

    /// The epoch of visit `entry` to `world`, resolved by its first request and reused after.
    fn resolve_entry(
        &mut self,
        world: WorldKey,
        entry: u64,
        intent: ResolutionIntent,
        probes: &[(ColumnPos, ColumnSummary)],
    ) -> u32 {
        if let Some(&epoch) = self.visits.get(&(world, entry)) {
            return epoch;
        }
        let epoch = match intent {
            ResolutionIntent::Probed => self.pick_epoch(world, probes),
            ResolutionIntent::Fresh | ResolutionIntent::Migrate { .. } => self.fresh_epoch(world),
        };
        self.claim(world.namespace(epoch));
        self.visits.insert((world, entry), epoch);
        if let ResolutionIntent::Migrate { from, since } = intent {
            self.move_newer(from, world.namespace(epoch), since);
        }
        epoch
    }

    /// Reuses an epoch only when every live probe has a matching cached column.
    /// Missing evidence starts a fresh epoch rather than showing another map's terrain.
    fn pick_epoch(&self, world: WorldKey, probes: &[(ColumnPos, ColumnSummary)]) -> u32 {
        let mut epochs: Vec<u32> = fs::read_dir(self.root.join(world.server.to_string()))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| NamespaceKey::parse(world.server, entry.file_name().to_str()?))
            .chain(self.claimed.iter().copied())
            .filter(|namespace| namespace.world() == world)
            .map(|namespace| namespace.epoch)
            .collect();
        epochs.sort_unstable_by(|a, b| b.cmp(a));
        epochs.dedup();
        let Some(&newest) = epochs.first() else {
            return 0;
        };
        for &epoch in epochs.iter().take(WORLD_PROBE_EPOCHS) {
            let (present, similar) = self.compare(world.namespace(epoch), probes);
            if !probes.is_empty() && present == probes.len() && similar == present {
                return epoch;
            }
        }
        newest + 1
    }

    /// Moves every column of `from` at version `since` or newer into `to`, so a visit that
    /// turned out to be another map keeps what it wrote and leaves `from` as it was.
    fn move_newer(&mut self, from: NamespaceKey, to: NamespaceKey, since: u64) {
        let directory = self
            .root
            .join(from.server.to_string())
            .join(from.directory());
        for entry in fs::read_dir(directory).into_iter().flatten().flatten() {
            let Some(region) = entry.file_name().to_str().and_then(RegionPos::parse) else {
                continue;
            };
            let path = entry.path();
            let Some(columns) = read_region(&path) else {
                continue;
            };
            let (moved, kept): (Vec<_>, Vec<_>) = columns
                .into_iter()
                .partition(|(_, column)| column.version >= since);
            if moved.is_empty() {
                continue;
            }
            if kept.is_empty() {
                if remove_cached_file(&path)
                    && let Some(index) = &mut self.index
                {
                    index.remove(&path);
                }
            } else {
                let bytes = encode_region(&kept);
                if write_atomic(&path, &bytes).is_ok() {
                    self.index().record(path, from.server, bytes.len() as u64);
                }
            }
            self.write(to, region, moved);
        }
    }

    /// An epoch past every one of `world` on disk or handed out this run.
    fn fresh_epoch(&self, world: WorldKey) -> u32 {
        fs::read_dir(self.root.join(world.server.to_string()))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| NamespaceKey::parse(world.server, entry.file_name().to_str()?))
            .chain(self.claimed.iter().copied())
            .filter(|namespace| namespace.world() == world)
            .map(|namespace| namespace.epoch + 1)
            .max()
            .unwrap_or(0)
    }

    /// Reserves `namespace` before it is acknowledged, on disk as well as for this run.
    fn claim(&mut self, namespace: NamespaceKey) {
        let directory = self
            .root
            .join(namespace.server.to_string())
            .join(namespace.directory());
        if let Err(error) = fs::create_dir_all(&directory) {
            tracing::warn!(server = %namespace.server, %error, "far-terrain epoch reservation failed");
        }
        self.claimed.insert(namespace);
    }

    /// Counts probes the namespace holds, and how many of those match closely.
    fn compare(
        &self,
        namespace: NamespaceKey,
        probes: &[(ColumnPos, ColumnSummary)],
    ) -> (usize, usize) {
        let palette = self
            .palette
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let mut regions = BTreeMap::<RegionPos, Vec<(u16, Versioned)>>::new();
        let (mut present, mut similar) = (0, 0);
        for (pos, probe) in probes {
            let region = RegionPos::of(*pos);
            let columns = regions.entry(region).or_insert_with(|| {
                read_region(&self.region_path(namespace, region)).unwrap_or_default()
            });
            let slot = region_index(*pos);
            let Some(cached) = columns
                .iter()
                .rev()
                .find(|(index, _)| *index == slot)
                .and_then(|(_, column)| ColumnSummary::decode(&column.summary.bytes).ok())
            else {
                continue;
            };
            present += 1;
            if surface_similarity(&cached, probe, &palette) >= WORLD_PROBE_SIMILARITY {
                similar += 1;
            }
        }
        (present, similar)
    }

    fn index(&mut self) -> &mut FileIndex {
        self.index.get_or_insert_with(|| {
            let mut index = FileIndex::scan(&self.root);
            let mut reads: Vec<_> = std::mem::take(&mut self.early_reads.1)
                .into_iter()
                .collect();
            reads.sort_unstable_by_key(|(_, stamp)| *stamp);
            for (path, _) in reads {
                index.touch(&path);
            }
            index
        })
    }

    /// Removes the least recently used regions until every server and the total fit.
    fn enforce_caps(&mut self) {
        self.enforce_caps_with(remove_cached_file);
    }

    /// Keeps failed deletions in the index so later passes can retry their real bytes.
    fn enforce_caps_with(&mut self, mut remove: impl FnMut(&Path) -> bool) {
        let bounds = self.bounds;
        let index = self.index();
        let mut next = 0;
        while index.total > bounds.global_cap_bytes {
            let Some((&stamp, _)) = index.by_age.range(next..).next() else {
                break;
            };
            next = stamp + 1;
            index.evict(stamp, &mut remove);
        }
        // Global eviction has already tried every older file, including failed unlinks.
        let over: Vec<_> = index
            .by_size
            .iter()
            .rev()
            .take_while(|(bytes, _)| *bytes > bounds.server_cap_bytes)
            .map(|(_, server)| *server)
            .collect();
        for server in over {
            let mut cursor = next;
            while let Some(usage) = index.servers.get(&server)
                && usage.bytes > bounds.server_cap_bytes
                && let Some(&stamp) = usage.stamps.range(cursor..).next()
            {
                cursor = stamp + 1;
                index.evict(stamp, &mut remove);
            }
        }
        if index.total > bounds.global_cap_bytes
            || index
                .by_size
                .last()
                .is_some_and(|&(size, _)| size > bounds.server_cap_bytes)
        {
            tracing::warn!(
                total = index.total,
                "far-terrain cache could not meet its disk quota"
            );
        }
    }
}

impl FileIndex {
    /// Only successful unlinks release capacity. A failed file remains oldest for the next pass.
    fn evict(&mut self, stamp: u64, remove: &mut impl FnMut(&Path) -> bool) {
        let path = &self.by_age[&stamp];
        if !remove(path) {
            return;
        }
        if let Some(namespace) = path.parent() {
            let _ = fs::remove_dir(namespace);
            if let Some(server) = namespace.parent() {
                let _ = fs::remove_dir(server);
            }
        }
        let entry = self.files.remove(path).expect("indexed region");
        self.uncharge(entry);
    }

    /// Lists `root/<server>/<namespace>/<region>` files, oldest modification first, deleting
    /// those of an older format, which nothing reads or replaces any more.
    fn scan(root: &Path) -> Self {
        let mut found = Vec::new();
        for server_dir in fs::read_dir(root).into_iter().flatten().flatten() {
            let Some(server) = server_dir
                .file_name()
                .to_str()
                .and_then(ServerKey::from_hex)
            else {
                continue;
            };
            for namespace in fs::read_dir(server_dir.path())
                .into_iter()
                .flatten()
                .flatten()
            {
                let mut deleted = false;
                for region in fs::read_dir(namespace.path())
                    .into_iter()
                    .flatten()
                    .flatten()
                {
                    let path = region.path();
                    let is_region = region
                        .file_name()
                        .to_str()
                        .is_some_and(|name| RegionPos::parse(name).is_some());
                    let Ok(metadata) = region.metadata() else {
                        continue;
                    };
                    if !is_region || !metadata.is_file() {
                        continue;
                    }
                    if has_stale_header(&path) && remove_cached_file(&path) {
                        deleted = true;
                        continue;
                    }
                    let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                    found.push((modified, path, server, metadata.len()));
                }
                if deleted {
                    let _ = fs::remove_dir(namespace.path());
                }
            }
        }
        found.sort_by_key(|(modified, ..)| *modified);
        let mut index = Self::default();
        for (_, path, server, bytes) in found {
            index.record(path, server, bytes);
        }
        index
    }

    /// Replaces a region's previous charge and makes it newest in both orders.
    fn record(&mut self, path: PathBuf, server: ServerKey, bytes: u64) {
        self.remove(&path);
        self.next_stamp += 1;
        let stamp = self.next_stamp;
        self.total += bytes;
        let usage = self.servers.entry(server).or_default();
        self.by_size.remove(&(usage.bytes, server));
        usage.bytes += bytes;
        usage.stamps.insert(stamp);
        self.by_size.insert((usage.bytes, server));
        self.by_age.insert(stamp, path.clone());
        self.files.insert(
            path,
            FileEntry {
                server,
                bytes,
                stamp,
            },
        );
    }

    /// Releases a region's global and server charges together.
    fn remove(&mut self, path: &Path) {
        if let Some(entry) = self.files.remove(path) {
            self.uncharge(entry);
        }
    }

    /// Both eviction orders must agree with the remaining file charges.
    fn uncharge(
        &mut self,
        FileEntry {
            server,
            bytes,
            stamp,
        }: FileEntry,
    ) {
        self.by_age.remove(&stamp);
        self.total -= bytes;
        let usage = self.servers.get_mut(&server).expect("indexed server");
        self.by_size.remove(&(usage.bytes, server));
        usage.bytes -= bytes;
        usage.stamps.remove(&stamp);
        if usage.stamps.is_empty() {
            self.servers.remove(&server);
        } else {
            self.by_size.insert((usage.bytes, server));
        }
    }

    /// Reads change only the in-memory recency order.
    fn touch(&mut self, path: &Path) {
        let Some(entry) = self.files.get_mut(path) else {
            return;
        };
        self.next_stamp += 1;
        let old = std::mem::replace(&mut entry.stamp, self.next_stamp);
        let path = self.by_age.remove(&old).expect("indexed region");
        self.by_age.insert(entry.stamp, path);
        let usage = self.servers.get_mut(&entry.server).expect("indexed server");
        usage.stamps.remove(&old);
        usage.stamps.insert(entry.stamp);
    }
}

fn read_region(path: &Path) -> Option<Vec<(u16, Versioned)>> {
    use std::io::Read;
    let file = fs::File::open(path).ok()?;
    if file.metadata().ok()?.len() > crate::region::MAX_REGION_BYTES as u64 {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(crate::region::MAX_REGION_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    decode_region(&bytes).ok()
}

/// True when the file can be read and does not start as a current region does.
fn has_stale_header(path: &Path) -> bool {
    use std::io::Read;
    let mut header = [0; 8];
    fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut header))
        .is_ok()
        && is_stale_header(header)
}

/// Treats an already absent file as removed, retaining every other failure for retry.
fn remove_cached_file(path: &Path) -> bool {
    match fs::remove_file(path) {
        Ok(()) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "far-terrain cache eviction failed");
            false
        }
    }
}

/// Writes through a sibling temporary file so readers never see a partial region.
fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("lod.tmp");
    let result = fs::write(&temporary, bytes).and_then(|()| fs::rename(&temporary, path));
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}
