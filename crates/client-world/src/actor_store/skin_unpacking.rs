//! Unpacking of listed skins, within the memory spawned players may hold.
use super::{PlayerSkin, portraits::Spawn, retained_skin_bytes};
use hashbrown::HashMap;
use protocol::PackedSkin;
use std::sync::{Arc, OnceLock, Weak};

/// Unpacked skin bytes spawned players hold: twice what one frame can draw. Players past it wear
/// the default skin until others leave.
const MAX_RESIDENT_SKIN_BYTES: usize = render_model::PLAYER_SKIN_BUDGET_BYTES * 2;
/// Share of the budget only changed skins may use, so a full crowd can still replace theirs.
const REPLACEMENT_SHARE: usize = 16;
/// Skins unpacked per pass and unpacking at once, matching what one frame can publish.
const MAX_RUNNING: usize = super::appearance_preparation::MAX_APPEARANCES_PUBLISHED_PER_FRAME;
/// Skins this small, such as every classic one, unpack in under a tenth of a millisecond, so they
/// skip the worker and appear in the frame their player does.
const MAX_IMMEDIATE_BYTES: usize = 96 * 1024;

/// One skin's unpacking. The unpacker owns it and its worker upgrades a weak handle to start, so
/// dropping it cancels work that has not begun and work that has keeps it alive.
#[derive(Debug)]
struct Job {
    source: PackedSkin,
    skin: OnceLock<PlayerSkin>,
}

impl Job {
    /// Bytes it holds, counting what the worker is still to write.
    fn bytes(&self) -> usize {
        self.source.packed_bytes() + self.source.unpacked_bytes()
    }
}

/// How a request may use the budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Claim {
    First,
    /// The player's old skin stays held until this one is published.
    Replacement,
    /// The local player always wears their own skin; its bytes count but are never refused.
    Local,
}

/// What became of a request for one player's skin.
pub(super) enum Unpacked {
    Ready(PlayerSkin),
    Running,
    /// Other skins hold the memory this one needs.
    NoRoom,
}

/// Skins on their way to publication, with the bytes they and published ones hold.
#[derive(Debug)]
pub(super) struct SkinUnpacker {
    jobs: HashMap<[u8; 16], Arc<Job>>,
    /// Dropped jobs a worker had already begun, with the bytes it holds until it ends.
    ending: Vec<(Weak<Job>, usize)>,
    /// Shared by every queued closure, cancelled or not, so its count is the work outstanding.
    slots: Arc<()>,
    resident_bytes: usize,
    pub(super) max_resident_bytes: usize,
    immediate_left: usize, // skins this pass may still unpack on the caller's thread
    pub(super) spawn: Spawn,
}

impl Default for SkinUnpacker {
    fn default() -> Self {
        Self {
            jobs: HashMap::new(),
            ending: Vec::new(),
            slots: Arc::default(),
            resident_bytes: 0,
            max_resident_bytes: MAX_RESIDENT_SKIN_BYTES,
            immediate_left: 0,
            spawn: super::portraits::spawn,
        }
    }
}

impl SkinUnpacker {
    /// Recounts held bytes from the published skins before a pass spends what is left.
    pub(super) fn begin_pass<'a>(&mut self, published: impl Iterator<Item = &'a PlayerSkin>) {
        self.ending.retain(|(job, _)| job.strong_count() > 0);
        let jobs = self.jobs.values().map(|job| job.bytes());
        let ending = self.ending.iter().map(|(_, bytes)| *bytes);
        self.resident_bytes = (published.map(retained_skin_bytes))
            .chain(jobs)
            .chain(ending)
            .sum();
        self.immediate_left = MAX_RUNNING;
    }

    /// Returns the unpacked skin, or starts unpacking it when it fits beside everything held.
    pub(super) fn poll(&mut self, uuid: [u8; 16], source: &PackedSkin, claim: Claim) -> Unpacked {
        match self.jobs.get(&uuid) {
            Some(job) if job.source.ptr_eq(source) => {
                return (job.skin.get())
                    .map_or(Unpacked::Running, |skin| Unpacked::Ready(skin.clone()));
            }
            Some(_) => self.cancel(&uuid),
            None => {}
        }
        let job = Arc::new(Job {
            source: source.clone(),
            skin: OnceLock::new(),
        });
        let resident_bytes = self.resident_bytes.saturating_add(job.bytes());
        let limit = match claim {
            Claim::First => self.max_resident_bytes - self.max_resident_bytes / REPLACEMENT_SHARE,
            Claim::Replacement => self.max_resident_bytes,
            Claim::Local => usize::MAX,
        };
        if resident_bytes > limit {
            return Unpacked::NoRoom;
        }
        let immediate = source.unpacked_bytes() <= MAX_IMMEDIATE_BYTES;
        if immediate && self.immediate_left == 0 || !immediate && self.outstanding() >= MAX_RUNNING
        {
            return Unpacked::Running;
        }
        self.resident_bytes = resident_bytes;
        let result = if immediate {
            self.immediate_left -= 1;
            // The job keeps this allocation, which model preparation knows the skin by.
            let skin = (job.skin).get_or_init(|| PlayerSkin::Standard(source.unpack()));
            Unpacked::Ready(skin.clone())
        } else {
            let (queued, slot) = (Arc::downgrade(&job), Arc::clone(&self.slots));
            (self.spawn)(Box::new(move || {
                let _slot = slot;
                let Some(job) = queued.upgrade() else {
                    return;
                };
                let _span = tracing::info_span!("actor.skin_unpack").entered();
                let _ = job.skin.set(PlayerSkin::Standard(job.source.unpack()));
            }));
            Unpacked::Running
        };
        self.jobs.insert(uuid, job);
        result
    }

    /// Drops one job, keeping its charge only while a worker still holds it.
    fn cancel(&mut self, uuid: &[u8; 16]) {
        let Some(job) = self.jobs.remove(uuid) else {
            return;
        };
        let (held, bytes) = (Arc::downgrade(&job), job.bytes());
        drop(job);
        if held.strong_count() > 0 {
            self.ending.push((held, bytes));
        } else {
            self.resident_bytes = self.resident_bytes.saturating_sub(bytes);
        }
    }

    /// Cancels every job except those `wanted` still names.
    pub(super) fn retain(&mut self, wanted: impl Fn(&[u8; 16]) -> bool) {
        let unwanted: Vec<_> = (self.jobs.keys())
            .filter(|uuid| !wanted(uuid))
            .copied()
            .collect();
        for uuid in &unwanted {
            self.cancel(uuid);
        }
    }

    /// Closures handed to a worker that have not ended, including cancelled ones.
    fn outstanding(&self) -> usize {
        Arc::strong_count(&self.slots) - 1
    }

    /// Whether a wanted skin is still unpacking.
    pub(super) fn is_pending(&self) -> bool {
        (self.jobs.values()).any(|job| job.skin.get().is_none())
    }

    /// Blocks until every wanted skin is unpacked.
    #[cfg(test)]
    pub(super) fn finish_fixture_jobs(&self) {
        for job in self.jobs.values() {
            job.skin.wait();
        }
    }
}

#[cfg(test)]
mod tests;
