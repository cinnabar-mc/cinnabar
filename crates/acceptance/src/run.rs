use {super::*, diagnostics::metrics::TransparentSortMetricsSnapshot};
impl AcceptanceRun {
    pub fn new(
        seconds: Option<u64>,
        metrics_out: Option<PathBuf>,
        require_transparent_presentation: bool,
    ) -> Self {
        Self {
            duration: seconds.map(Duration::from_secs),
            deadline: None,
            metrics_out,
            mutation_surface_anchor: None,
            mutation: None,
            mutation_cohort: None,
            world_ready_settler: WorldReadySettler::default(),
            world_ready: false,
            require_transparent_presentation,
            shutdown_requested: false,
            finished: false,
        }
    }
    pub fn request_shutdown(&mut self) {
        self.shutdown_requested = true;
    }

    pub fn exit_decision(
        &self,
        now: Instant,
        fatal: bool,
        transparent: TransparentSortMetricsSnapshot,
    ) -> AcceptanceExitDecision {
        if fatal {
            return AcceptanceExitDecision::Fatal;
        }
        if self.shutdown_requested {
            return AcceptanceExitDecision::Complete;
        }
        let Some(deadline) = self.deadline else {
            return AcceptanceExitDecision::Continue;
        };
        if now < deadline {
            return AcceptanceExitDecision::Continue;
        }
        if !self.require_transparent_presentation {
            return AcceptanceExitDecision::Complete;
        }
        if transparent.ref_count > 0
            && transparent.committed_generation != 0
            && transparent.committed_generation == transparent.encoded_generation
            && transparent.committed_generation == transparent.presented_generation
        {
            return AcceptanceExitDecision::Complete;
        }
        let grace_deadline = deadline
            .checked_add(TRANSPARENT_PRESENTATION_EXIT_GRACE)
            .expect("transparent presentation grace deadline overflowed");
        if now < grace_deadline {
            AcceptanceExitDecision::WaitForTransparentPresentation
        } else {
            AcceptanceExitDecision::TransparentPresentationTimedOut
        }
    }

    pub fn enabled(&self) -> bool {
        self.duration.is_some()
    }

    pub fn deadline_reached(&self, now: Instant) -> bool {
        self.deadline.is_some_and(|deadline| now >= deadline)
    }

    pub fn begin_world_ready(&mut self, ready_at: Instant) {
        self.deadline = self.duration.map(|duration| ready_at + duration);
        self.world_ready = true;
    }

    pub fn set_mutation_surface_anchor(&mut self, anchor: [i32; 2]) {
        self.mutation_surface_anchor = Some(anchor);
    }

    pub fn mutation_surface_anchor(&self) -> Option<[i32; 2]> {
        self.mutation_surface_anchor
    }

    pub fn refresh_mutation_surface_anchor(&mut self, anchor: [i32; 2]) -> bool {
        if self.mutation_surface_anchor.is_none() || self.mutation.is_some() {
            return false;
        }
        self.mutation_surface_anchor = Some(anchor);
        true
    }

    pub fn set_mutation_coordinate(&mut self, coordinate: [i32; 3]) {
        self.mutation_surface_anchor = None;
        self.mutation = Some(MutationTracker::new(coordinate));
    }

    pub fn bind_mutation_cohort(&mut self, status: ViewCohortStatus) -> bool {
        if !status.is_exact() {
            return false;
        }
        self.mutation_cohort = Some(status);
        true
    }

    fn mutation_cohort_matches(&self, status: ViewCohortStatus) -> bool {
        status.is_exact()
            && self.mutation_cohort.is_some_and(|frozen| {
                frozen.target == status.target
                    && frozen.publisher_epoch == status.publisher_epoch
                    && frozen.expected == status.expected
                    && frozen.required_hash == status.required_hash
            })
    }

    pub fn observe_mutation(&mut self, event: &protocol::WorldEvent, observed_at: Instant) {
        if let Some(mutation) = &mut self.mutation {
            mutation.observe(event, observed_at);
        }
    }

    pub fn acknowledge_mutation(
        &mut self,
        key: SubChunkKey,
        dirty_since: Instant,
        applied_at: Instant,
        cohort: Option<ViewCohortStatus>,
    ) -> Option<Duration> {
        if !cohort.is_some_and(|status| self.mutation_cohort_matches(status)) {
            return None;
        }
        self.mutation
            .as_mut()
            .and_then(|mutation| mutation.acknowledge(key, dirty_since, applied_at))
    }

    pub fn mutation_coordinate(&self) -> Option<[i32; 3]> {
        self.mutation.as_ref().map(MutationTracker::coordinate)
    }

    pub fn visible_mutation_count(&self) -> u64 {
        self.mutation
            .as_ref()
            .map_or(0, MutationTracker::visible_count)
    }
}
