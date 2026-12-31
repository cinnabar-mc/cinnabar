use super::super::*;
use super::{Lighting, waiters::SourceWaiters};

/// Leave most of the scan window for new work even when old columns stay blocked.
const LIGHT_RETRIES_PER_DISPATCH: usize = 4;

impl Lighting {
    /// A higher batch can stop short of the section whose priority it borrowed.
    fn defer_lower_section(&mut self, candidate: PendingSchedulerCandidate) {
        self.jobs.lanes[0].deferred.push(candidate);
        self.jobs.retries.enqueue(candidate.key, candidate.revision);
    }

    /// FIFO prevents the same blocked columns from consuming every retry.
    fn promote_deferred_light(&mut self, view: SchedulerView) {
        for _ in 0..LIGHT_RETRIES_PER_DISPATCH {
            let Some(retry) = self.jobs.retries.pop() else {
                break;
            };
            if self.revisions.is_current(retry.key, retry.revision) {
                self.jobs.wake_deferred(0, retry.key, view);
            }
        }
    }
}

impl WorldStream {
    /// Keeps nearby pending work's priority while executing its highest light dependency.
    pub(in crate::stream) fn near_light_column_candidate(
        &self,
        key: SubChunkKey,
        view: SchedulerView,
    ) -> Option<PendingSchedulerCandidate> {
        let (highest, pending) = self.highest_pending_light_in_column(key)?;
        if !self.residency.resident.contains(&highest)
            || !self
                .lighting
                .revisions
                .is_current(highest, pending.revision)
            || self.lighting.jobs.in_flight.contains_key(&highest)
            || !self.original_light_column_context_ready(highest)
            || !self.light_dispatch_ready(highest)
        {
            return None;
        }
        let mut candidate =
            PendingSchedulerCandidate::new(highest, pending.revision, view, pending.urgent);
        let mut priority = candidate;
        for member in self.light_column_sources(key) {
            if let Some(pending) = self.lighting.jobs.pending.get(&member) {
                priority = priority.max(PendingSchedulerCandidate::new(
                    member,
                    pending.revision,
                    view,
                    pending.urgent,
                ));
            }
        }
        candidate.distance_squared = priority.distance_squared;
        candidate.startup_class = priority.startup_class;
        candidate.urgent = priority.urgent;
        Some(candidate)
    }

    pub(in crate::stream) fn dispatch_light_jobs(
        &mut self,
        camera_position: [f32; 3],
        budget: usize,
    ) -> usize {
        self.dispatch_light_jobs_reserving(camera_position, budget, 0)
    }

    /// [`Self::dispatch_light_jobs`], letting urgent batches take up to `urgent_reserve` jobs
    /// beyond the worker cap, so a block the local player changed relights while streaming
    /// work fills every worker.
    pub(in crate::stream) fn dispatch_light_jobs_reserving(
        &mut self,
        camera_position: [f32; 3],
        budget: usize,
        urgent_reserve: usize,
    ) -> usize {
        #[cfg(feature = "tracy")]
        let _zone = tracing::info_span!(
            "light.dispatch",
            budget,
            pending = self.lighting.jobs.pending.len()
        )
        .entered();
        let light_job_cap = if self.lighting.jobs.pending.len() > INITIAL_LIGHT_BACKLOG_THRESHOLD
            || self.mesh.mesh_jobs.pending.len() > INITIAL_LIGHT_BACKLOG_THRESHOLD
        {
            initial_light_job_cap()
        } else {
            effective_light_job_cap()
        };
        let occupied = self
            .lighting
            .in_flight_batches
            .len()
            .max(self.lighting.running_jobs.load(Ordering::Acquire));
        let worker_budget = light_job_cap.saturating_sub(occupied);
        let regular_budget = budget.min(worker_budget);
        let solve_budget = budget.min((light_job_cap + urgent_reserve).saturating_sub(occupied));
        if self.lighting.fatal_failure || solve_budget == 0 || self.lighting.jobs.pending.is_empty()
        {
            return 0;
        }

        let view = self.scheduler_view(camera_position);
        let mut local_ingress = false;
        let probe_near =
            self.lighting
                .jobs
                .ingress(view, self.budget.poll_deadline, |key, _, _| {
                    local_ingress |= scheduler::light_column_is_near(view, key);
                    (0, true)
                });
        self.lighting.promote_deferred_light(view);

        let mut near = self.transfer_light_candidates();
        if probe_near || local_ingress {
            near.extend(
                scheduler::near_light_columns(view, self.authority.current_dimension())
                    .filter_map(|key| self.near_light_column_candidate(key, view)),
            );
        }
        let mut prepared_batches = Vec::with_capacity(solve_budget);
        let mut selected = HashSet::new();
        // Queued candidates passed over once only urgent batches may dispatch.
        let mut over_cap = Vec::new();
        let mut scanned = 0;
        while prepared_batches.len() < solve_budget
            && scanned < MAX_PENDING_SCHEDULER_SCANS_PER_POLL
            && (prepared_batches.is_empty() || !self.poll_budget_exhausted())
        {
            let queued = self.lighting.jobs.lanes[0]
                .ready
                .peek()
                .is_some_and(|candidate| near.peek().is_none_or(|local| candidate >= local));
            let Some(mut candidate) = (if queued {
                self.lighting.jobs.lanes[0].ready.pop()
            } else {
                near.pop()
            }) else {
                break;
            };
            let mut queued = queued;
            if queued {
                candidate.refresh_rank(view);
            }
            if queued && near.peek().is_some_and(|local| *local > candidate) {
                self.lighting.jobs.lanes[0].ready.push(candidate);
                candidate = near.pop().expect("near candidate was inspected");
                queued = false;
            }
            scanned += 1;
            if let Some((highest_key, highest_pending)) =
                self.highest_pending_light_in_column(candidate.key)
                && highest_key != candidate.key
            {
                if queued {
                    self.lighting.defer_lower_section(candidate);
                }
                queued = false;
                let priority = candidate;
                candidate = PendingSchedulerCandidate::new(
                    highest_key,
                    highest_pending.revision,
                    view,
                    highest_pending.urgent || priority.urgent,
                );
                candidate.distance_squared = priority.distance_squared;
                candidate.startup_class = priority.startup_class;
                candidate.transfer = priority.transfer;
            }
            // Beyond the worker cap only urgent batches dispatch. Transfer work outranks urgent
            // work, so keep scanning past what cannot use the reserve.
            if prepared_batches.len() >= regular_budget && !candidate.urgent {
                if queued {
                    over_cap.push(candidate);
                }
                continue;
            }
            let key = candidate.key;
            let revision = candidate.revision;
            let Some(pending) = self.lighting.jobs.pending.get(&key).copied() else {
                continue;
            };
            if pending.revision != revision {
                continue;
            }
            if !self.lighting.revisions.is_current(key, revision) {
                if queued {
                    self.lighting.jobs.lanes[0].deferred.push(candidate);
                }
                continue;
            }
            if self.lighting.jobs.in_flight.contains_key(&key) {
                if queued {
                    self.lighting.jobs.lanes[0].deferred.push(candidate);
                }
                continue;
            }
            if !self.residency.resident.contains(&key) {
                if queued {
                    self.lighting.jobs.lanes[0].deferred.push(candidate);
                }
                continue;
            }
            if self.wait_for_light_columns(key.chunk()) {
                if queued {
                    self.lighting.jobs.lanes[0].deferred.push(candidate);
                }
                continue;
            }
            if !self.light_dispatch_ready(key) {
                if let Some(above) = offset_sub_chunk_key(key, [0, 1, 0]) {
                    self.lighting.waiters.await_input(above, key);
                }
                continue;
            }
            if let Some(neighbour) = key
                .mesh_dependents()
                .filter(|candidate| *candidate != key)
                .find(|neighbour| {
                    selected.contains(neighbour)
                        || self.lighting.jobs.in_flight.contains_key(neighbour)
                })
            {
                // Completion releases this exclusion even when the shared face is unchanged.
                self.lighting.waiters.await_exclusion(neighbour, key);
                if queued {
                    self.lighting.jobs.lanes[0].deferred.push(candidate);
                }
                continue;
            }
            let Some(block_generation) = self.lighting.sections.block_generation(key) else {
                if queued {
                    self.lighting.jobs.lanes[0].deferred.push(candidate);
                }
                continue;
            };
            let Some(bounds) = light_bounds(key) else {
                self.lighting.jobs.remove_pending(&key);
                continue;
            };

            self.lighting.next_batch_id = self.lighting.next_batch_id.wrapping_add(1).max(1);
            let batch_id = self.lighting.next_batch_id;
            let mut batch_keys = HashSet::from([key]);
            let mut batch_inputs = vec![(key, pending, block_generation, bounds)];
            let mut lower = key;
            // A lower section is still pending until preparation takes it. Stop extending
            // the column at the deadline, leaving the top job to make progress.
            while batch_inputs.len() < MAX_LIGHT_COLUMN_BATCH_SUB_CHUNKS
                && !self.poll_budget_exhausted()
            {
                let Some(next) = offset_sub_chunk_key(lower, [0, -1, 0]) else {
                    break;
                };
                let Some(next_pending) = self.lighting.jobs.pending.get(&next).copied() else {
                    break;
                };
                if !self
                    .lighting
                    .revisions
                    .is_current(next, next_pending.revision)
                    || self.lighting.jobs.in_flight.contains_key(&next)
                    || !self.residency.resident.contains(&next)
                {
                    break;
                }
                if next
                    .mesh_dependents()
                    .filter(|candidate| *candidate != next)
                    .any(|neighbour| {
                        !batch_keys.contains(&neighbour)
                            && (selected.contains(&neighbour)
                                || self.lighting.jobs.in_flight.contains_key(&neighbour))
                    })
                {
                    break;
                }
                let Some(next_block_generation) = self.lighting.sections.block_generation(next)
                else {
                    break;
                };
                let Some(next_bounds) = light_bounds(next) else {
                    self.lighting.jobs.remove_pending(&next);
                    break;
                };
                batch_keys.insert(next);
                batch_inputs.push((next, next_pending, next_block_generation, next_bounds));
                lower = next;
            }
            let batch_urgent = batch_inputs.iter().any(|(_, pending, _, _)| pending.urgent);
            let context = LightBatchContext {
                retained: &batch_keys,
                top_sub_chunk_y: (key.dimension == 0)
                    .then(|| self.light_column_top_sub_chunk_y(key))
                    .flatten(),
            };
            let batch = batch_inputs
                .into_iter()
                .map(|(key, mut pending, block_generation, bounds)| {
                    pending.urgent = batch_urgent;
                    self.take_prepared_light_job(
                        key,
                        pending,
                        block_generation,
                        bounds,
                        &context,
                        batch_id,
                    )
                })
                .collect::<Vec<_>>();
            for member in &batch_keys {
                self.lighting.sections.note_dispatched(*member, batch_id);
            }
            selected.extend(batch_keys);
            self.lighting
                .in_flight_batches
                .insert(batch_id, batch.len());
            prepared_batches.push(batch);
        }
        self.lighting.jobs.lanes[0].ready.extend(over_cap);

        let dispatched = prepared_batches.iter().map(Vec::len).sum::<usize>();
        self.stats.publication_stages.light_jobs_dispatched = self
            .stats
            .publication_stages
            .light_jobs_dispatched
            .saturating_add(dispatched as u64);
        let mut dispatch = workers::WORKERS.batch(workers::Lane::Light);
        for batch in prepared_batches {
            let tx = self.lighting.tx.clone();
            let running = RunningLightJob::start(&self.lighting.running_jobs);
            let urgent = batch.iter().any(|job| job.identity.urgent);
            dispatch.spawn_with_scratch(urgent, move |scratch| {
                #[cfg(feature = "tracy")]
                let _zone = tracing::info_span!("light.solve", sections = batch.len()).entered();
                let started = Instant::now();
                let solved = solve_prepared_light_batch_with_scratch(batch, &mut scratch.light);
                let duration = started.elapsed();
                #[cfg(feature = "tracy")]
                drop(_zone);
                // Release the worker slot before publishing: a drained completion means a free slot.
                drop(running);
                let completions = solved
                    .into_iter()
                    .map(|entry| LightCompletion {
                        key: entry.key,
                        identity: entry.identity,
                        result: entry.result,
                        queue_wait: queue_wait(entry.queued_at, started),
                        duration,
                    })
                    .collect::<Vec<_>>();
                #[cfg(feature = "tracy")]
                let _zone =
                    tracing::info_span!("light.completion_send", sections = completions.len())
                        .entered();
                workers::send_result(&tx, completions);
            });
        }
        drop(dispatch);
        dispatched
    }
    /// Takes one member's exact identity and snapshots while reusing immutable batch inputs.
    fn take_prepared_light_job(
        &mut self,
        key: SubChunkKey,
        pending: PendingLight,
        block_generation: u64,
        bounds: LightBounds,
        context: &LightBatchContext<'_>,
        batch_id: u64,
    ) -> PreparedLightJob {
        if self.lighting.sections.ownership(key).is_none() {
            debug_assert!(self.lighting.store.light(key).is_some());
        }
        self.lighting.waiters.remove_target(key);
        let blocks = self.light_block_snapshot_with_top(key, context.top_sub_chunk_y);
        self.register_untrusted_light_waiters(key, context.retained, context.top_sub_chunk_y);
        let prior = self.light_prior_snapshot(key);
        // Changed cells stand for the whole key only while the light around it is settled: each
        // neighbour outside the batch has current light or none yet, whose first solve relights
        // this key whole.
        let changed = self
            .lighting
            .sections
            .take_changed_cells(key)
            .filter(|_| {
                key.mesh_dependents()
                    .filter(|neighbour| *neighbour != key)
                    .all(|neighbour| {
                        !context.retained.contains(&neighbour)
                            && !matches!(
                                self.light_source_state(neighbour),
                                LightSourceState::Stale
                            )
                    })
            })
            .map(Arc::from);
        let identity = LightJobIdentity {
            revision: pending.revision,
            block_generation,
            previous_light_generation: self
                .lighting
                .store
                .light(key)
                .map(|light| light.generation()),
            batch_id,
            urgent: pending.urgent,
        };
        self.lighting.jobs.remove_pending(&key);
        self.lighting.jobs.in_flight.insert(key, identity);
        PreparedLightJob {
            key,
            identity,
            blocks,
            prior,
            bounds,
            queued_at: pending.queued_at,
            changed,
        }
    }
    /// Captures one pending member through the normal input validation for isolated solver tests.
    #[cfg(any(test, feature = "benchmark-support"))]
    pub(in crate::stream) fn take_pending_light_job(
        &mut self,
        key: SubChunkKey,
    ) -> PreparedLightJob {
        let retained = HashSet::from([key]);
        let context = LightBatchContext {
            retained: &retained,
            top_sub_chunk_y: (key.dimension == 0)
                .then(|| self.light_column_top_sub_chunk_y(key))
                .flatten(),
        };
        self.lighting.next_batch_id += 1;
        self.take_prepared_light_job(
            key,
            self.lighting.jobs.pending[&key],
            self.lighting.sections.block_generation(key).unwrap(),
            light_bounds(key).unwrap(),
            &context,
            self.lighting.next_batch_id,
        )
    }
    pub(in crate::stream) fn accept_light_completion(&mut self, completion: LightCompletion) {
        self.accept_light_batch([completion]);
    }

    /// Settles solver dependencies in order and publishes mesh invalidations once per column.
    pub(in crate::stream) fn accept_light_batch(
        &mut self,
        completions: impl IntoIterator<Item = LightCompletion>,
    ) {
        let mut fanout = dirty::LightFanout::default();
        for completion in completions {
            self.land_light_completion(completion, &mut fanout);
        }
        fanout.flush(self, Instant::now(), true);
    }

    /// Commits a current solve before offering any neighbouring mesh.
    fn land_light_completion(
        &mut self,
        completion: LightCompletion,
        fanout: &mut dirty::LightFanout,
    ) {
        #[cfg(feature = "tracy")]
        let _zone = tracing::info_span!("light.completion", key = ?completion.key).entered();
        self.stats.publication_stages.light_jobs_completed = self
            .stats
            .publication_stages
            .light_jobs_completed
            .saturating_add(1);
        self.stats.observe_light_queue_wait(completion.queue_wait);
        let released = self
            .lighting
            .remove_in_flight(completion.key, Some(completion.identity));
        if self.lighting.fatal_failure {
            self.lighting.remove_waiters_for(completion.key);
            self.record_stale_light();
            return;
        }
        let current = self
            .lighting
            .revisions
            .is_current(completion.key, completion.identity.revision)
            && self.lighting.sections.block_generation(completion.key)
                == Some(completion.identity.block_generation)
            && self.residency.resident.contains(&completion.key)
            && self
                .lighting
                .store
                .light(completion.key)
                .map(|light| light.generation())
                == completion.identity.previous_light_generation;
        if !current {
            if released {
                let view = self.scheduler_view(self.priority.last_camera_position);
                self.lighting.jobs.wake_deferred(0, completion.key, view);
            }
            self.record_stale_light();
            return;
        }
        let solved = match completion.result {
            Ok(solved) => solved,
            Err(error) => {
                let fatal = match error {
                    LightJobError::Solve(error) => WorldStreamFatalError::LightSolve {
                        key: completion.key,
                        error,
                    },
                    LightJobError::MissingTargetOutput => {
                        WorldStreamFatalError::MissingLightTarget {
                            key: completion.key,
                        }
                    }
                };
                self.lighting.failed_section = Some(completion.key);
                self.lighting.fatal_failure = true;
                self.fatal_error = Some(fatal);
                self.lighting.clear_after_fatal();
                self.stats.light_solve_failures = self.stats.light_solve_failures.saturating_add(1);
                return;
            }
        };
        let SolvedLightJob {
            replacement,
            direct_sky,
            used_uniform_fast_path,
            light_levels_changed,
            direct_sky_changed,
            boundary,
            boundary_prior,
        } = solved;
        let changed_faces = boundary.changed;
        let monotonic_faces = if boundary_prior.as_ref().is_some_and(|prior| {
            prior.matches(
                self.lighting.store.light(completion.key),
                self.lighting.sections.direct_sky(completion.key),
            )
        }) {
            boundary.monotonic
        } else {
            self.monotonic_light_faces(completion.key, &replacement, direct_sky.as_ref())
        };
        if used_uniform_fast_path {
            self.stats.light_uniform_fast_path_jobs =
                self.stats.light_uniform_fast_path_jobs.saturating_add(1);
        }
        if !light_levels_changed && !direct_sky_changed {
            let Some(light_revision) = completion.identity.previous_light_generation else {
                self.record_stale_light();
                return;
            };
            let Some(current_direct) = self
                .lighting
                .sections
                .direct_sky(completion.key)
                .filter(|direct| direct.light_revision == light_revision)
                .cloned()
            else {
                self.record_stale_light();
                return;
            };
            self.lighting.sections.renew_ownership(
                completion.key,
                LightOwnership {
                    block_generation: completion.identity.block_generation,
                    light_revision,
                },
            );
            self.lighting
                .revisions
                .clear_if_current(completion.key, completion.identity.revision);
            self.stats.max_light_duration = self.stats.max_light_duration.max(completion.duration);
            self.stats.accepted_light_jobs = self.stats.accepted_light_jobs.saturating_add(1);
            self.stats.noop_light_jobs = self.stats.noop_light_jobs.saturating_add(1);
            fanout.add(self, completion.key, 0, false);
            self.finish_accepted_light_completion_with_dominance(
                completion.key,
                completion.identity.batch_id,
                &current_direct,
                changed_faces,
                completion.identity.urgent,
                monotonic_faces,
            );
            return;
        }
        if !light_levels_changed && direct_sky_changed {
            let Some(light_revision) = completion.identity.previous_light_generation else {
                self.record_stale_light();
                return;
            };
            let new_direct = StoredDirectSky {
                light_revision,
                mask: direct_sky,
            };
            if !self.lighting.sections.has_solve(completion.key) {
                self.lighting.store.confirm_light(completion.key);
            }
            self.lighting.sections.record_solve(
                completion.key,
                completion.identity.block_generation,
                new_direct.clone(),
            );
            self.lighting
                .revisions
                .clear_if_current(completion.key, completion.identity.revision);
            self.stats.max_light_duration = self.stats.max_light_duration.max(completion.duration);
            self.stats.accepted_light_jobs = self.stats.accepted_light_jobs.saturating_add(1);
            self.stats.provenance_only_light_jobs =
                self.stats.provenance_only_light_jobs.saturating_add(1);
            fanout.add(self, completion.key, 0, false);
            self.finish_accepted_light_completion_with_dominance(
                completion.key,
                completion.identity.batch_id,
                &new_direct,
                changed_faces,
                completion.identity.urgent,
                monotonic_faces,
            );
            return;
        }
        let new_direct = StoredDirectSky {
            light_revision: completion.identity.revision,
            mask: direct_sky,
        };
        if !self.lighting.store.commit_if_generation(
            completion.key,
            completion.identity.previous_light_generation,
            replacement,
        ) {
            self.record_stale_light();
            return;
        }
        self.lighting.sections.record_solve(
            completion.key,
            completion.identity.block_generation,
            new_direct.clone(),
        );
        self.lighting
            .revisions
            .clear_if_current(completion.key, completion.identity.revision);
        self.stats.max_light_duration = self.stats.max_light_duration.max(completion.duration);
        self.stats.accepted_light_jobs = self.stats.accepted_light_jobs.saturating_add(1);
        self.stats.value_changed_light_jobs = self.stats.value_changed_light_jobs.saturating_add(1);
        self.stats.light_mesh_invalidations = self.stats.light_mesh_invalidations.saturating_add(1);
        fanout.add(
            self,
            completion.key,
            boundary.meshes,
            completion.identity.urgent,
        );
        self.finish_accepted_light_completion_with_dominance(
            completion.key,
            completion.identity.batch_id,
            &new_direct,
            changed_faces,
            completion.identity.urgent,
            monotonic_faces,
        );
    }

    /// Counts a completion discarded because its inputs changed while it was solving.
    fn record_stale_light(&mut self) {
        self.stats.stale_light_jobs = self.stats.stale_light_jobs.saturating_add(1);
    }

    #[cfg(test)]
    pub(in crate::stream) fn finish_accepted_light_completion(
        &mut self,
        key: SubChunkKey,
        batch_id: u64,
        direct_sky: &StoredDirectSky,
        changed_faces: [bool; 6],
        urgent: bool,
    ) {
        self.finish_accepted_light_completion_with_dominance(
            key,
            batch_id,
            direct_sky,
            changed_faces,
            urgent,
            [false; 6],
        );
        let mut fanout = dirty::LightFanout::default();
        fanout.add(self, key, 0, false);
        fanout.flush(self, Instant::now(), true);
    }
    fn finish_accepted_light_completion_with_dominance(
        &mut self,
        key: SubChunkKey,
        batch_id: u64,
        direct_sky: &StoredDirectSky,
        changed_faces: [bool; 6],
        urgent: bool,
        monotonic_faces: [bool; 6],
    ) {
        let SourceWaiters {
            inputs: mut invalidated,
            exclusions: mut requeue,
        } = self.lighting.waiters.take(key);
        let completed_uniform_direct_sky = self
            .lighting
            .store
            .light(key)
            .is_some_and(|light| is_uniform_direct_sky(light, direct_sky.mask.as_ref()));
        for (offset, changed) in LIGHT_NEIGHBOUR_OFFSETS.into_iter().zip(changed_faces) {
            if !changed {
                continue;
            }
            if let Some(neighbour) = offset_sub_chunk_key(key, offset) {
                let neighbour_in_flight = self.lighting.jobs.in_flight.contains_key(&neighbour);
                let neighbour_in_same_batch =
                    self.lighting.sections.last_batch(neighbour) == Some(batch_id);
                if !neighbour_in_flight && self.lighting.jobs.pending.contains_key(&neighbour) {
                    // A deferred neighbour needs the same readiness wake as an explicit waiter.
                    invalidated.insert(neighbour);
                    continue;
                }
                if neighbour_in_same_batch {
                    continue;
                }
                if completed_uniform_direct_sky
                    && self.residency.known_air.contains(&neighbour)
                    && self.light_is_current(neighbour)
                    && self.lighting.store.light(neighbour).is_some_and(|light| {
                        self.lighting
                            .sections
                            .direct_sky(neighbour)
                            .is_some_and(|direct| {
                                is_uniform_direct_sky(light, direct.mask.as_ref())
                            })
                    })
                {
                    continue;
                }
                invalidated.insert(neighbour);
            }
        }
        requeue.extend(invalidated.iter().copied());
        for neighbour in requeue {
            if self.current_known_target_dominates_source_face(key, neighbour, monotonic_faces) {
                continue;
            }
            if let Some(pending) = self.lighting.jobs.pending.get_mut(&neighbour) {
                let revision = pending.revision;
                let effective_urgent = urgent || pending.urgent;
                if effective_urgent {
                    pending.urgent = true;
                }
                if invalidated.contains(&neighbour) {
                    self.lighting.sections.take_changed_cells(neighbour);
                }
                self.lighting
                    .jobs
                    .rescan(neighbour, revision, effective_urgent);
                continue;
            }
            if invalidated.contains(&neighbour) {
                self.mark_light_dirty_exact_with_priority(neighbour, urgent);
            }
        }
    }
    /// Checks direct sky at this member using its batch's already captured ceiling.
    pub(in crate::stream) fn known_air_has_vertical_direct_sky(
        &self,
        key: SubChunkKey,
        top_sub_chunk_y: Option<i32>,
    ) -> bool {
        if key.dimension != 0 || !self.residency.known_air.contains(&key) {
            return false;
        }
        if Some(key.y) == top_sub_chunk_y {
            return true;
        }
        let Some(above) = offset_sub_chunk_key(key, [0, 1, 0]) else {
            return false;
        };
        self.light_is_current(above)
            && self.lighting.store.light(above).is_some_and(|light| {
                self.lighting
                    .sections
                    .direct_sky(above)
                    .is_some_and(|direct| is_uniform_direct_sky(light, direct.mask.as_ref()))
            })
    }
}

/// Immutable column-wide inputs shared while each selected member becomes an in-flight job.
struct LightBatchContext<'a> {
    retained: &'a HashSet<SubChunkKey>,
    top_sub_chunk_y: Option<i32>,
}

/// Occupies one light worker slot until the solve itself finishes.
struct RunningLightJob(Arc<AtomicUsize>);

impl RunningLightJob {
    fn start(running: &Arc<AtomicUsize>) -> Self {
        running.fetch_add(1, Ordering::AcqRel);
        Self(Arc::clone(running))
    }
}

impl Drop for RunningLightJob {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}
