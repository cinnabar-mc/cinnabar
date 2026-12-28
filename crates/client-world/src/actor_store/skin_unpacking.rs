//! Unpacking of listed skins, within the memory spawned players may hold.
use super::{PlayerSkin, retained_skin_bytes};
use hashbrown::HashMap;
use protocol::PackedSkin;
use std::sync::{Arc, OnceLock};

/// Unpacked skin bytes spawned players hold: twice what one frame can draw. Players past it wear
/// the default skin until others leave.
const MAX_RESIDENT_SKIN_BYTES: usize = render_model::PLAYER_SKIN_BUDGET_BYTES * 2;
/// Skins unpacked per pass and unpacking at once, matching what one frame can publish.
const MAX_RUNNING: usize = super::appearance_preparation::MAX_APPEARANCES_PUBLISHED_PER_FRAME;
/// Skins this small, such as every classic one, unpack in under a tenth of a millisecond, so they
/// skip the worker and appear in the frame their player does.
const MAX_IMMEDIATE_BYTES: usize = 96 * 1024;

#[derive(Debug)]
struct Job {
    source: PackedSkin,
    skin: Arc<OnceLock<PlayerSkin>>,
}

/// What became of a request for one player's skin.
pub(super) enum Unpacked {
    Ready(PlayerSkin),
    Running,
    /// Other spawned players hold the memory this skin needs.
    NoRoom,
}

/// Skins on their way to publication, with the bytes they and published ones hold.
#[derive(Debug)]
pub(super) struct SkinUnpacker {
    jobs: HashMap<[u8; 16], Job>,
    resident_bytes: usize,
    pub(super) max_resident_bytes: usize,
    immediate_left: usize, // skins this pass may still unpack on the caller's thread
}

impl Default for SkinUnpacker {
    fn default() -> Self {
        Self {
            jobs: HashMap::new(),
            resident_bytes: 0,
            max_resident_bytes: MAX_RESIDENT_SKIN_BYTES,
            immediate_left: 0,
        }
    }
}

impl SkinUnpacker {
    /// Recounts held bytes from the published skins before a pass spends what is left.
    pub(super) fn begin_pass<'a>(&mut self, published: impl Iterator<Item = &'a PlayerSkin>) {
        let unpacking = self.jobs.values().map(|job| job.source.unpacked_bytes());
        self.resident_bytes = published.map(retained_skin_bytes).chain(unpacking).sum();
        self.immediate_left = MAX_RUNNING;
    }

    /// Returns the unpacked skin, or starts unpacking it when it fits beside the others once the
    /// caller's `released` bytes are freed by publishing it.
    pub(super) fn poll(
        &mut self,
        uuid: [u8; 16],
        source: &PackedSkin,
        released: usize,
    ) -> Unpacked {
        if let Some(job) = self.jobs.get(&uuid).filter(|job| job.source.ptr_eq(source)) {
            return job
                .skin
                .get()
                .map_or(Unpacked::Running, |skin| Unpacked::Ready(skin.clone()));
        }
        let resident_bytes = self.resident_bytes.saturating_add(source.unpacked_bytes());
        if resident_bytes.saturating_sub(released) > self.max_resident_bytes {
            return Unpacked::NoRoom;
        }
        let immediate = source.unpacked_bytes() <= MAX_IMMEDIATE_BYTES;
        let busy = if immediate {
            self.immediate_left == 0
        } else {
            self.running() >= MAX_RUNNING
        };
        if busy {
            return Unpacked::Running;
        }
        self.resident_bytes = resident_bytes;
        let job = Job {
            source: source.clone(),
            skin: Arc::default(),
        };
        let (source, done) = (source.clone(), Arc::clone(&job.skin));
        self.jobs.insert(uuid, job);
        if immediate {
            self.immediate_left -= 1;
            let skin = PlayerSkin::Standard(source.unpack());
            // The job keeps this allocation, which model preparation knows the skin by.
            return Unpacked::Ready(done.get_or_init(|| skin).clone());
        }
        actor_animation::spawn_background(move || {
            let _span = tracing::info_span!("actor.skin_unpack").entered();
            let _ = done.set(PlayerSkin::Standard(source.unpack()));
        });
        Unpacked::Running
    }

    /// Unfinished jobs.
    pub(super) fn running(&self) -> usize {
        self.jobs
            .values()
            .filter(|job| job.skin.get().is_none())
            .count()
    }

    /// Forgets every job except those `wanted` still names.
    pub(super) fn retain(&mut self, wanted: impl Fn(&[u8; 16]) -> bool) {
        self.jobs.retain(|uuid, _| wanted(uuid));
    }

    /// Blocks until every started job finishes.
    #[cfg(test)]
    pub(super) fn finish_fixture_jobs(&self) {
        for job in self.jobs.values() {
            job.skin.wait();
        }
    }
}
