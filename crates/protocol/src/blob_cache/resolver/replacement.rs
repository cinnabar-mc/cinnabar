use super::*;

/// Splits a SubChunk reply into one part per column so a missing body holds only its own column.
/// Moved inline tails are copied, because one part must not keep the whole packet buffer alive.
fn split_by_column(
    packet: PendingPacket,
    columns: Vec<ColumnKey>,
) -> Vec<(PendingPacket, Vec<ColumnKey>)> {
    let mut packet = match packet {
        PendingPacket::SubChunk(packet) if columns.len() > 1 => *packet,
        packet => return vec![(packet, columns)],
    };
    let entries = std::mem::take(&mut packet.sub_chunk_data);
    let mut parts = columns
        .iter()
        .map(|_| Box::new(packet.clone()))
        .collect::<Vec<_>>();
    let indices = columns
        .iter()
        .enumerate()
        .map(|(index, column)| (*column, index))
        .collect::<HashMap<_, _>>();
    for mut entry in entries {
        entry.serialized_sub_chunk = entry
            .serialized_sub_chunk
            .map(|tail| Bytes::copy_from_slice(&tail));
        let column = sub_chunk_column(&packet, &entry);
        parts[indices[&column]].sub_chunk_data.push(entry);
    }
    parts
        .into_iter()
        .zip(columns)
        .map(|(part, column)| (PendingPacket::SubChunk(part), vec![column]))
        .collect()
}

fn inline_payload_bytes(entry: &SubChunkEntryEvent) -> usize {
    match &entry.result {
        SubChunkResult::Success { payload } => payload.len(),
        _ => 0,
    }
}

/// Each slot a SubChunk packet names and whether it answers that slot with terrain.
fn packet_slots(packet: &SubChunk) -> impl Iterator<Item = ([i32; 3], bool)> {
    packet.sub_chunk_data.iter().map(|entry| {
        (
            sub_chunk_position(packet, entry),
            matches!(
                entry.sub_chunk_request_result,
                SubChunkRequestResult::Success | SubChunkRequestResult::SuccessAllAir
            ),
        )
    })
}

/// Each slot a ready SubChunk reply names and whether the reply carries terrain for it.
fn answered_slots(value: &ResolverReady) -> Vec<([i32; 3], bool)> {
    match value {
        ResolverReady::Packet(packet) => match &*packet.data {
            packets::Packet::SubChunk(packet) => packet_slots(packet).collect(),
            _ => Vec::new(),
        },
        ResolverReady::WorldEvent(WorldEvent::SubChunks(batch)) => batch
            .entries
            .iter()
            .map(|entry| {
                (
                    entry.position,
                    !matches!(entry.result, SubChunkResult::Unavailable(_)),
                )
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Slots answered with terrain, grouped by column.
type AnsweredTerrain = HashMap<ColumnKey, HashSet<[i32; 3]>>;

/// The slots an ordinary item carries terrain for.
pub(super) fn answered_terrain(value: &ResolverReady) -> AnsweredTerrain {
    let ResolverReady::WorldEvent(WorldEvent::SubChunks(batch)) = value else {
        return HashMap::new();
    };
    let mut answered = AnsweredTerrain::new();
    for (position, terrain) in answered_slots(value) {
        if terrain {
            let column = ColumnKey {
                dimension: batch.dimension,
                x: position[0],
                z: position[2],
            };
            answered.entry(column).or_default().insert(position);
        }
    }
    answered
}

/// Whether unresolved `pending` must be emitted before the later `value`. Ready terrain has
/// already replaced its own slots in earlier replies, so it shares none with what still waits.
pub(super) fn pending_blocks(
    pending: &PendingTransaction,
    value: &ResolverReady,
    columns: &[ColumnKey],
) -> bool {
    if !pending
        .columns
        .iter()
        .any(|column| columns.contains(column))
    {
        return false;
    }
    if !matches!(pending.packet, PendingPacket::SubChunk(_)) {
        return true;
    }
    let slots = answered_slots(value);
    slots.is_empty() || slots.iter().any(|(_, terrain)| !terrain)
}

impl BlobCacheResolver {
    /// Splits an inline SubChunk reply the same way, charging each part for its own terrain. The
    /// reply stays whole when it names one column or the ordinary lane lacks room for every part.
    pub(super) fn split_inline_reply(
        &self,
        batch: SubChunkBatchEvent,
        accounted_bytes: usize,
    ) -> Result<Vec<(ResolverReady, usize)>, BlobCacheError> {
        let entry_count = batch.entries.len();
        let payload_bytes = batch
            .entries
            .iter()
            .map(inline_payload_bytes)
            .sum::<usize>();
        let entry_overhead = accounted_bytes
            .saturating_sub(payload_bytes)
            .div_ceil(entry_count.max(1));
        let split_bytes = entry_overhead
            .checked_mul(entry_count)
            .and_then(|bytes| bytes.checked_add(payload_bytes))
            .ok_or(BlobCacheError::ByteCountOverflow)?;
        let dimension = batch.dimension;
        let whole = ResolverReady::WorldEvent(WorldEvent::SubChunks(batch));
        let columns = ready_value_columns(&whole).len();
        let splits = columns > 1 && self.can_accept_ordinary_parts(columns, split_bytes)?;
        let batch = match whole {
            ResolverReady::WorldEvent(WorldEvent::SubChunks(batch)) if splits => batch,
            whole => return Ok(vec![(whole, accounted_bytes)]),
        };
        let mut parts = Vec::<(SubChunkBatchEvent, usize)>::with_capacity(columns);
        let mut indices = HashMap::new();
        for entry in batch.entries {
            let column = (entry.position[0], entry.position[2]);
            let index = *indices.entry(column).or_insert_with(|| {
                parts.push((
                    SubChunkBatchEvent {
                        dimension,
                        entries: Vec::new(),
                    },
                    0,
                ));
                parts.len() - 1
            });
            let (part, part_bytes) = &mut parts[index];
            *part_bytes += entry_overhead + inline_payload_bytes(&entry);
            part.entries.push(entry);
        }
        Ok(parts
            .into_iter()
            .map(|(part, bytes)| {
                (
                    ResolverReady::WorldEvent(WorldEvent::SubChunks(part)),
                    bytes,
                )
            })
            .collect())
    }

    /// Retains an admitted packet as one transaction per column. `hashes` are the packet's
    /// references in order, then without repeats. `status` already pinned each hash once; parts
    /// sharing a hash add their own pins. Returns each part's sequence and scheduler admission.
    pub(super) fn retain_by_column(
        &mut self,
        packet: PendingPacket,
        columns: Vec<ColumnKey>,
        hashes: (Vec<u64>, Vec<u64>),
        status: &BlobCacheStatus,
        raw_packet_bytes: Option<usize>,
    ) -> Result<Vec<(u64, Option<SubChunkReplyAdmissionEvent>)>, BlobCacheError> {
        let mut whole_hashes = (columns.len() <= 1).then_some(hashes);
        let raw_packet_bytes = raw_packet_bytes.filter(|_| whole_hashes.is_some());
        let mut unowned = status.missing().iter().copied().collect::<HashSet<_>>();
        let unresolved = unowned
            .iter()
            .chain(status.outstanding())
            .copied()
            .collect::<HashSet<_>>();
        let mut pinned = HashSet::new();
        let mut retained = Vec::new();
        // All parts of one reply share its first sequence, encoded above the zero sentinel.
        let cache_reply_id = self.next_ready_sequence.saturating_add(1);
        for (packet, columns) in split_by_column(packet, columns) {
            let (hashes, unique_hashes) = whole_hashes.take().unwrap_or_else(|| {
                let hashes = packet.referenced_blob_hashes();
                let unique_hashes = stable_unique(&hashes);
                let repeated = unique_hashes
                    .iter()
                    .copied()
                    .filter(|hash| !pinned.insert(*hash))
                    .collect::<Vec<_>>();
                self.cache.pin_again(&repeated);
                (hashes, unique_hashes)
            });
            let owned_hashes = unique_hashes
                .iter()
                .copied()
                .filter(|hash| unowned.remove(hash))
                .collect::<Vec<_>>();
            let hash_bytes = [&hashes, &unique_hashes, &owned_hashes]
                .iter()
                .try_fold(0_usize, |bytes, hashes| {
                    hashes
                        .capacity()
                        .checked_mul(size_of::<u64>())
                        .and_then(|added| bytes.checked_add(added))
                })
                .ok_or(BlobCacheError::ByteCountOverflow)?;
            let accounted_bytes = packet
                .retained_bytes()?
                .max(raw_packet_bytes.unwrap_or(0))
                .checked_add(hash_bytes)
                .ok_or(BlobCacheError::ByteCountOverflow)?;
            let admission = cached_sub_chunk_admission(&packet, cache_reply_id);
            let sequence = self.take_ready_sequence()?;
            if matches!(packet, PendingPacket::SubChunk(_)) {
                self.retryable_pending.insert(sequence);
            }
            let mut unresolved_hashes = 0;
            for hash in unique_hashes
                .iter()
                .filter(|hash| unresolved.contains(*hash))
            {
                unresolved_hashes += 1;
                let pending = self.pending_by_hash.entry(*hash).or_default();
                pending.status_outstanding = true;
                let previous_capacity = pending.transactions.capacity();
                pending.transactions.insert(sequence);
                self.pending_hash_set_capacity +=
                    pending.transactions.capacity() - previous_capacity;
            }
            if unresolved_hashes == 0 {
                self.resolved_pending.insert(sequence);
            }
            self.pending_accounted_bytes += accounted_bytes;
            self.retained_column_slots += columns.len();
            self.pending_order.insert(sequence);
            self.index_columns(sequence, &columns);
            self.pending.insert(
                sequence,
                PendingTransaction {
                    packet,
                    cache_reply_id: admission.as_ref().map_or(0, |part| part.cache_reply_id),
                    hashes,
                    unique_hashes,
                    owned_hashes,
                    unresolved_hashes,
                    staged_bytes: status.staged_bytes(),
                    columns,
                    accounted_bytes,
                },
            );
            retained.push((sequence, admission));
        }
        Ok(retained)
    }

    /// Marks the packet accepted while any part is retained, admitting only retained parts.
    pub(super) fn admit_retained(
        &self,
        status: &mut BlobCacheStatus,
        retained: Vec<(u64, Option<SubChunkReplyAdmissionEvent>)>,
    ) {
        let mut admission: Option<SubChunkReplyAdmissionEvent> = None;
        for (sequence, part) in retained {
            if !self.pending.contains_key(&sequence) && !self.ready.contains_key(&sequence) {
                continue;
            }
            status.accepted = true;
            match (&mut admission, part) {
                (Some(admission), Some(part)) => admission.positions.extend(part.positions),
                (admission @ None, part) => *admission = part,
                (Some(_), None) => {}
            }
        }
        status.set_admission(admission);
    }

    /// Drops waiting slots that newer terrain answers, so that terrain neither waits for them
    /// nor is overwritten by a late body. Newer terrain is `newer`, plus every reply before
    /// `before` whose bodies have all arrived. Full columns keep their biomes and stay. The caller
    /// drains the replies this completes.
    pub(super) fn replace_waiting_slots(
        &mut self,
        before: u64,
        mut newer: AnsweredTerrain,
    ) -> Result<(), BlobCacheError> {
        if newer.is_empty() && self.resolved_pending.is_empty() {
            return Ok(());
        }
        let newest_first = self
            .retryable_pending
            .range(..before)
            .rev()
            .copied()
            .collect::<Vec<_>>();
        let oldest = newest_first.last().copied();
        for sequence in newest_first {
            let Some(column) = self.pending[&sequence].columns.first().copied() else {
                continue;
            };
            if let Some(terrain) = newer.get(&column) {
                self.drop_slots(sequence, terrain)?;
            }
            if Some(sequence) != oldest
                && self.resolved_pending.contains(&sequence)
                && let PendingPacket::SubChunk(packet) = &self.pending[&sequence].packet
            {
                newer.entry(column).or_default().extend(
                    packet_slots(packet).filter_map(|(slot, terrain)| terrain.then_some(slot)),
                );
            }
        }
        Ok(())
    }

    /// Removes the slots in `terrain` from one waiting SubChunk reply, releasing an emptied one.
    fn drop_slots(
        &mut self,
        sequence: u64,
        terrain: &HashSet<[i32; 3]>,
    ) -> Result<(), BlobCacheError> {
        let transaction = self
            .pending
            .get_mut(&sequence)
            .expect("retryable index references a pending transaction");
        let PendingPacket::SubChunk(packet) = &mut transaction.packet else {
            return Ok(());
        };
        let mut entries = std::mem::take(&mut packet.sub_chunk_data);
        let before = entries.len();
        entries.retain(|entry| !terrain.contains(&sub_chunk_position(packet, entry)));
        packet.sub_chunk_data = entries;
        if packet.sub_chunk_data.len() == before {
            return Ok(());
        }
        if packet.sub_chunk_data.is_empty() {
            self.release_pending_transaction(sequence)?;
            return Ok(());
        }
        transaction.hashes = subchunk_referenced_blob_hashes(packet);
        let kept = transaction.hashes.iter().copied().collect::<HashSet<_>>();
        let (kept, dropped): (Vec<_>, Vec<_>) = std::mem::take(&mut transaction.unique_hashes)
            .into_iter()
            .partition(|hash| kept.contains(hash));
        transaction.unique_hashes = kept;
        let resolved = dropped
            .iter()
            .filter(|hash| self.forget_waiter(**hash, sequence))
            .count();
        self.cache.unpin_all(&dropped);
        let transaction = self
            .pending
            .get_mut(&sequence)
            .expect("the shortened transaction remains pending");
        transaction.unresolved_hashes -= resolved;
        if transaction.unresolved_hashes == 0 {
            self.resolved_pending.insert(sequence);
        }
        Ok(())
    }

    /// Stops `sequence` waiting for `hash`, returning whether it was still unresolved.
    pub(super) fn forget_waiter(&mut self, hash: u64, sequence: u64) -> bool {
        let Some(pending) = self.pending_by_hash.get_mut(&hash) else {
            return false;
        };
        let transactions = &mut pending.transactions;
        // A removal that leaves a tombstone reduces the set's reported capacity.
        let previous_capacity = transactions.capacity();
        let waited = transactions.remove(&sequence);
        self.pending_hash_set_capacity -= previous_capacity - transactions.capacity();
        if transactions.is_empty()
            && let Some(removed) = self.pending_by_hash.remove(&hash)
        {
            self.pending_hash_set_capacity -= removed.transactions.capacity();
        }
        waited
    }
}
