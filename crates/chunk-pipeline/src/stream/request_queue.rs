use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct RequestIdentity {
    chunk: ChunkKey,
    base_sub_chunk_y: i32,
    heights: u128,
    demand: u64,
}

impl ColumnOwned for RequestIdentity {
    /// Dispatched identities retain their request column.
    fn column(&self) -> Option<ChunkKey> {
        Some(self.chunk)
    }
}

impl From<&PendingSubChunkRequest> for RequestIdentity {
    fn from(request: &PendingSubChunkRequest) -> Self {
        Self {
            chunk: request.chunk,
            base_sub_chunk_y: request.base_sub_chunk_y,
            heights: request.heights,
            demand: request.demand,
        }
    }
}

/// Admission age survives transport rollback and breaks distance ties.
#[derive(Debug, Clone, Copy)]
struct RequestPriority {
    sequence: u64,
    retry: bool,
}

enum Slot {
    /// Holds a world sequence's place; ready work behind it waits.
    Reserved {
        world_sequence: u64,
        queue_sequence: u64,
    },
    Ready {
        request: PendingSubChunkRequest,
        priority: RequestPriority,
    },
}

impl ColumnOwned for Slot {
    /// Unfilled reservations have no column and survive column eviction.
    fn column(&self) -> Option<ChunkKey> {
        match self {
            Self::Ready { request, .. } => Some(request.chunk),
            Self::Reserved { .. } => None,
        }
    }
}

#[derive(Default)]
pub(super) struct RequestQueue {
    slots: ColumnQueue<Slot>,
    /// Dispatched priorities kept until transport confirms, so a transport retry keeps its age.
    popped: ColumnRecords<RequestIdentity, RequestPriority>,
    next_sequence: u64,
}

impl RequestQueue {
    pub(super) fn len(&self) -> usize {
        self.slots.len()
    }

    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    pub(super) fn ready_requests(&self) -> impl Iterator<Item = &PendingSubChunkRequest> {
        self.slots.iter().filter_map(|slot| match slot {
            Slot::Ready { request, .. } => Some(request),
            Slot::Reserved { .. } => None,
        })
    }

    pub(super) fn reserve(&mut self, world_sequence: u64) {
        let queue_sequence = self.allocate_sequence();
        self.slots.push_back(Slot::Reserved {
            world_sequence,
            queue_sequence,
        });
    }

    /// Fills a reservation in place; the request keeps the reservation's age.
    pub(super) fn replace_reservation(
        &mut self,
        world_sequence: u64,
        request: PendingSubChunkRequest,
    ) -> bool {
        let Some(index) = self.reservation_index(world_sequence) else {
            return false;
        };
        let Slot::Reserved { queue_sequence, .. } = self.slots.get(index).expect("a reserved slot")
        else {
            unreachable!("reservation index names a reservation");
        };
        self.slots.replace(
            index,
            Slot::Ready {
                request,
                priority: RequestPriority {
                    sequence: *queue_sequence,
                    retry: false,
                },
            },
        );
        true
    }

    pub(super) fn push_ready(&mut self, request: PendingSubChunkRequest, retry: bool) {
        let priority = RequestPriority {
            sequence: self.allocate_sequence(),
            retry,
        };
        self.slots.push_back(Slot::Ready { request, priority });
    }

    /// Whether an unsent intent of this demand already asks for the height.
    pub(super) fn is_queued(&self, key: SubChunkKey, demand: u64) -> bool {
        self.slots.column(key.chunk()).any(|slot| {
            matches!(slot, Slot::Ready { request, .. }
                if request.demand == demand && request.contains(key.y))
        })
    }

    /// Adds a height to this demand's unsent retry, which keeps its place in the queue.
    pub(super) fn merge_retry(&mut self, key: SubChunkKey, demand: u64) -> bool {
        self.slots.update_column(key.chunk(), |slot| match slot {
            Slot::Ready { request, priority } if priority.retry && request.demand == demand => {
                request.insert(key.y)
            }
            _ => false,
        })
    }

    /// Counts unsent retry intents.
    pub(super) fn retry_count(&self) -> usize {
        self.slots
            .iter()
            .filter(|slot| matches!(slot, Slot::Ready { priority, .. } if priority.retry))
            .count()
    }

    /// Requeues work transport failed to send ahead of everything else.
    pub(super) fn retry_front(&mut self, request: PendingSubChunkRequest) {
        let priority = self
            .popped
            .remove(&RequestIdentity::from(&request))
            .unwrap_or_else(|| RequestPriority {
                sequence: self.allocate_sequence(),
                retry: false,
            });
        self.slots.push_front(Slot::Ready { request, priority });
    }

    /// Orders only the ready prefix and keeps the age of unsent work across camera changes.
    pub(super) fn prioritize(&mut self, [x, _, z]: [i32; 3]) {
        let mut ready: Vec<_> = self
            .slots
            .entries()
            .map_while(|(index, slot)| {
                let Slot::Ready { request, priority } = slot else {
                    return None;
                };
                let dx = u128::from(request.chunk.x.abs_diff(x));
                let dz = u128::from(request.chunk.z.abs_diff(z));
                Some((dx * dx + dz * dz, priority.sequence, index))
            })
            .collect();
        if ready.is_sorted() {
            return;
        }
        ready.sort_unstable();
        for (_, _, index) in ready.into_iter().rev() {
            let slot = self
                .slots
                .remove(index)
                .expect("ready prefix is still queued");
            self.slots.push_front(slot);
        }
    }

    /// Counts the positions of the intent `pop_next` would return.
    pub(super) fn next_position_count(&self) -> Option<usize> {
        self.next_ready()
            .map(|(_, request)| request.position_count())
    }

    pub(super) fn pop_next(&mut self) -> Option<PendingSubChunkRequest> {
        let (index, _) = self.next_ready()?;
        let Some(Slot::Ready { request, priority }) = self.slots.remove(index) else {
            unreachable!("selection names ready work");
        };
        let identity = RequestIdentity::from(&request);
        if self.popped.len() >= OUTBOUND_REQUEST_CAPACITY
            && !self.popped.contains_key(&identity)
            && let Some(oldest) = self
                .popped
                .iter()
                .min_by_key(|(_, priority)| priority.sequence)
                .map(|(identity, _)| *identity)
        {
            self.popped.remove(&oldest);
        }
        self.popped.insert(identity, priority);
        Some(request)
    }

    /// Releases the popped intent once it no longer needs its age for a retry.
    pub(super) fn confirm_popped(&mut self, request: &PendingSubChunkRequest) {
        self.popped.remove(&RequestIdentity::from(request));
    }

    pub(super) fn cancel_reservation(&mut self, world_sequence: u64) {
        self.slots.retain(|slot| {
            !matches!(slot, Slot::Reserved { world_sequence: reserved, .. } if *reserved == world_sequence)
        });
    }

    /// Drops one height from every unsent intent, and any intent left empty.
    pub(super) fn cancel_height(&mut self, key: SubChunkKey) {
        self.slots.retain_column(key.chunk(), |slot| match slot {
            Slot::Ready { request, .. } => request.remove(key.y),
            Slot::Reserved { .. } => true,
        });
    }

    /// Retires indexed ready work and dispatched identities without visiting other columns.
    pub(super) fn cancel_columns(&mut self, chunks: &BTreeSet<ChunkKey>) {
        for &chunk in chunks {
            self.slots.remove_column(chunk);
            self.popped.remove_column(chunk);
        }
    }

    /// Reads and resets visits made by column retirement of ready and popped requests.
    #[cfg(test)]
    pub(super) fn take_cleanup_visits(&mut self) -> usize {
        self.slots.take_cleanup_visits() + self.popped.take_cleanup_visits()
    }

    fn reservation_index(&self, world_sequence: u64) -> Option<i128> {
        self.slots.entries().find_map(|(position, slot)| {
            matches!(slot, Slot::Reserved { world_sequence: reserved, .. } if *reserved == world_sequence).then_some(position)
        })
    }

    /// Returns only the oldest ready intent; an unfilled reservation is a barrier.
    fn next_ready(&self) -> Option<(i128, &PendingSubChunkRequest)> {
        match self.slots.entries().next()? {
            (index, Slot::Ready { request, .. }) => Some((index, request)),
            (_, Slot::Reserved { .. }) => None,
        }
    }

    fn allocate_sequence(&mut self) -> u64 {
        let sequence = self.next_sequence;
        self.next_sequence = self
            .next_sequence
            .checked_add(1)
            .expect("outbound request sequence space exhausted");
        sequence
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds one bounded intent for queue ordering checks.
    fn request(chunk: ChunkKey, y: i32) -> PendingSubChunkRequest {
        PendingSubChunkRequest::new(chunk, y, 1, 0).unwrap()
    }

    /// Reservation replacement and transport retries preserve the derived column index.
    #[test]
    fn column_index_tracks_request_queue_mutations_and_order() {
        let a = ChunkKey::new(0, 0, 0);
        let b = ChunkKey::new(0, 4, 0);
        let mut queue = RequestQueue::default();
        queue.reserve(7);
        queue.push_ready(request(b, 0), false);
        queue.slots.assert_consistent();
        assert!(queue.replace_reservation(7, request(a, 0)));
        queue.slots.assert_consistent();
        let popped = queue.pop_next().unwrap();
        queue.slots.assert_consistent();
        queue.retry_front(popped);
        queue.slots.assert_consistent();
        queue.reserve(8);
        queue.cancel_reservation(8);
        queue.slots.assert_consistent();
        queue.cancel_height(SubChunkKey::from_chunk(b, 1));
        assert_eq!(queue.len(), 2, "other heights stay queued");
        queue.cancel_height(SubChunkKey::from_chunk(b, 0));
        assert_eq!(queue.len(), 1);
        queue.slots.assert_consistent();
        queue.push_ready(request(b, 1), false);
        queue.cancel_columns(&BTreeSet::from([a]));
        queue.slots.assert_consistent();
        assert_eq!(queue.pop_next().unwrap().chunk, b);
        queue.slots.assert_consistent();
        assert!(queue.is_empty());
    }

    #[test]
    fn admitted_requests_keep_order_before_player_and_mesh_work() {
        let player = ChunkKey::new(0, 0, 0);
        let first = ChunkKey::new(0, 8, 0);
        let mut queue = RequestQueue::default();
        queue.push_ready(request(first, -4), false);
        queue.push_ready(request(player, -4), true);

        assert_eq!(
            queue.pop_next().unwrap().chunk,
            first,
            "admitted work keeps its order across request classes"
        );
    }

    #[test]
    fn retry_waits_for_the_previously_admitted_prefix() {
        let player = ChunkKey::new(0, 0, 0);
        let mut queue = RequestQueue::default();
        for x in 1..=32 {
            queue.push_ready(request(ChunkKey::new(0, x, 0), -4), false);
        }
        queue.push_ready(request(player, -4), true);
        for x in 1..=32 {
            assert_eq!(queue.pop_next().unwrap().chunk.x, x);
        }
        assert_eq!(queue.pop_next().unwrap().chunk, player);
    }

    #[test]
    fn unresolved_reservation_blocks_later_ready_work_without_losing_identity() {
        let player = ChunkKey::new(0, 0, 0);
        let prefetch = ChunkKey::new(0, 8, 0);
        let mut queue = RequestQueue::default();
        queue.reserve(7);
        queue.push_ready(request(player, -4), true);

        assert!(queue.pop_next().is_none());
        assert!(queue.replace_reservation(7, request(prefetch, -4)));
        assert_eq!(queue.pop_next().unwrap().chunk, prefetch);
        assert_eq!(queue.pop_next().unwrap().chunk, player);
    }

    #[test]
    fn unsent_transport_retry_precedes_new_higher_class_work() {
        let player = ChunkKey::new(0, 0, 0);
        let unsent = ChunkKey::new(0, 8, 0);
        let mut queue = RequestQueue::default();
        queue.retry_front(request(unsent, -4));
        queue.push_ready(request(player, -4), true);

        assert_eq!(queue.pop_next().unwrap().chunk, unsent);
    }

    #[test]
    fn unconfirmed_popped_identity_retention_is_hard_bounded() {
        let mut queue = RequestQueue::default();
        for x in 0..i32::try_from(OUTBOUND_REQUEST_CAPACITY + 8).unwrap() {
            queue.push_ready(request(ChunkKey::new(0, x, 0), -4), false);
            queue.pop_next().unwrap();
        }

        assert_eq!(queue.popped.len(), OUTBOUND_REQUEST_CAPACITY);
    }
}
