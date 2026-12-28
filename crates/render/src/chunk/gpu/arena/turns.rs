//! Turns at the front of a frame for starved uploads that others keep out.

use super::*;

/// Starved uploads that a frame had no bytes or time left for. Each goes first in a later frame, in
/// the order they joined.
#[derive(Default)]
pub(in crate::chunk) struct UploadTurns {
    places: HashMap<Entity, u64>, // lowest first
    next_place: u64,
    front: Option<Entity>, // who goes first; between frames, only one that uploaded there
}

impl UploadTurns {
    /// Picks who goes first this frame. An upload there may use the frame up, so nobody does in the
    /// frame after one, and urgent uploads wait no longer than that.
    pub(super) fn next(&mut self, selected: &[Entity], reserved: Option<Entity>) -> Option<Entity> {
        if self.front.take().is_none() {
            self.front = self
                .places
                .iter()
                .filter(|(entity, _)| reserved != Some(**entity))
                .min_by_key(|&(_, place)| place)
                .map(|(&entity, _)| entity)
                .filter(|entity| selected.contains(entity));
        }
        self.front
    }

    /// Takes `entity` out of the queue as it is examined and returns the place it had. Whatever
    /// stops it, its turn is over unless it waits again.
    pub(in crate::chunk) fn leave(&mut self, entity: Entity) -> Option<u64> {
        self.places.remove(&entity)
    }

    /// Queues `entity`, in the `place` it just left if any. One still queued keeps its own.
    pub(in crate::chunk) fn wait(&mut self, entity: Entity, place: Option<u64>) {
        let place = place.unwrap_or(self.next_place);
        self.next_place += 1;
        self.places.entry(entity).or_insert(place);
    }

    /// Drops everyone no longer among the frame's `waiting` uploads.
    pub(super) fn finish_frame(
        &mut self,
        uploaded: &HashSet<Entity>,
        waiting: &HashMap<Entity, u32>,
    ) {
        self.front = self.front.filter(|entity| uploaded.contains(entity));
        self.places.retain(|entity, _| waiting.contains_key(entity));
    }
}
