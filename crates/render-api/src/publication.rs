/// Whether a zero-byte terrain publication proves empty geometry or withdraws its drawer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerrainRemovalKind {
    Empty,
    Withdrawn,
}

use std::{
    collections::BTreeMap,
    fmt,
    sync::{Arc, Mutex},
    time::Duration,
};

/// Elapsed-time geometry service and per-frame publication work limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublicationServiceConfig {
    pub minimum_items_per_second: u32,
    pub minimum_bytes_per_second: u64,
    /// Geometry payload credits; zero-byte work uses its separate frame allowance.
    pub target_items_per_second: u32,
    pub target_bytes_per_second: u64,
    pub maximum_frame_items: usize,
    pub maximum_frame_bytes: u64,
    pub maximum_burst_items: usize,
    pub maximum_burst_bytes: u64,
    pub maximum_zero_byte_operations_per_frame: usize,
    pub urgent_zero_byte_reserve: usize,
    /// Render-thread time one frame may spend preparing uploads; the first upload always runs.
    pub maximum_frame_preparation_time: Duration,
    /// The same limit while a loading screen hides the world and no gameplay frame needs pacing.
    pub covered_frame_preparation_time: Duration,
}

impl PublicationServiceConfig {
    pub const DEFAULT: Self = Self {
        minimum_items_per_second: 4_096,
        minimum_bytes_per_second: 64 * 1024 * 1024,
        target_items_per_second: 8_192,
        target_bytes_per_second: 128 * 1024 * 1024,
        maximum_frame_items: 512,
        maximum_frame_bytes: 64 * 1024 * 1024,
        maximum_burst_items: 8_192,
        maximum_burst_bytes: 128 * 1024 * 1024,
        maximum_zero_byte_operations_per_frame: 256,
        urgent_zero_byte_reserve: 16,
        // Half the 240 Hz render-CPU p99 budget, leaving the rest of the frame to cull and draw.
        maximum_frame_preparation_time: Duration::from_millis(1),
        // About half a 60 Hz frame, so the loading screen keeps animating and the window responds.
        covered_frame_preparation_time: Duration::from_millis(8),
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublicationPermitStage {
    MeshReady,
    Handoff,
    RenderEntity,
    GpuPrepared,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PublicationPermitClass {
    Payload { bytes: u64 },
    ZeroByte,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LivePermit {
    stage: PublicationPermitStage,
    class: PublicationPermitClass,
    counted: bool, // whether its payload still counts towards the live limits
}

#[derive(Debug)]
struct PublicationAllowanceState {
    config: PublicationServiceConfig,
    frame_sequence: u64,
    next_permit_id: u64,
    remaining_items: usize,
    remaining_bytes: u64,
    frame_remaining_operations: usize,
    frame_remaining_bytes: u64,
    remaining_zero_byte_operations: usize,
    live_payload_items: usize,
    live_payload_bytes: u64,
    live_zero_byte_operations: usize,
    live: BTreeMap<u64, LivePermit>,
}

impl PublicationAllowanceState {
    /// The part of one frame's bytes a payload takes, or none while it must wait. A payload larger
    /// than the frame takes all of it; comparing its real size would refuse it forever.
    fn payload_charge(&self, bytes: u64) -> Option<u64> {
        let charge = bytes.min(self.config.maximum_frame_bytes);
        (charge != 0
            && self.remaining_items != 0
            && self.frame_remaining_operations != 0
            && charge <= self.remaining_bytes
            && charge <= self.frame_remaining_bytes
            && self.live_payload_items < self.config.maximum_frame_items
            && self
                .live_payload_bytes
                .checked_add(charge)
                .is_some_and(|total| total <= self.config.maximum_frame_bytes))
        .then_some(charge)
    }
}

#[derive(Clone, Debug)]
pub struct PublicationAllowance {
    inner: Arc<Mutex<PublicationAllowanceState>>,
}

pub struct PublicationPermit {
    id: u64,
    inner: Arc<Mutex<PublicationAllowanceState>>,
    active: bool,
}

impl fmt::Debug for PublicationPermit {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PublicationPermit")
            .field("id", &self.id)
            .field("stage", &self.stage())
            .finish()
    }
}

impl PublicationAllowance {
    #[must_use]
    pub fn new(config: PublicationServiceConfig) -> Self {
        Self {
            inner: Arc::new(Mutex::new(PublicationAllowanceState {
                config,
                frame_sequence: 0,
                next_permit_id: 0,
                remaining_items: 0,
                remaining_bytes: 0,
                frame_remaining_operations: 0,
                frame_remaining_bytes: 0,
                remaining_zero_byte_operations: 0,
                live_payload_items: 0,
                live_payload_bytes: 0,
                live_zero_byte_operations: 0,
                live: BTreeMap::new(),
            })),
        }
    }

    pub fn begin_frame(
        &self,
        frame_sequence: u64,
        issued_items: usize,
        issued_bytes: u64,
        issued_zero_byte_operations: usize,
        frame_item_limit: usize,
    ) {
        let mut state = self.lock();
        if frame_sequence <= state.frame_sequence {
            return;
        }
        state.frame_sequence = frame_sequence;
        state.remaining_items = state
            .remaining_items
            .checked_add(issued_items)
            .unwrap_or(state.config.maximum_burst_items)
            .min(state.config.maximum_burst_items);
        state.remaining_bytes = state
            .remaining_bytes
            .checked_add(issued_bytes)
            .unwrap_or(state.config.maximum_burst_bytes)
            .min(state.config.maximum_burst_bytes);
        state.frame_remaining_operations = state.config.maximum_frame_items.min(frame_item_limit);
        state.frame_remaining_bytes = state.remaining_bytes.min(state.config.maximum_frame_bytes);
        state.remaining_zero_byte_operations =
            issued_zero_byte_operations.min(state.config.maximum_zero_byte_operations_per_frame);
    }

    /// Whether a payload of `bytes` still lacks byte credit, which elapsed time alone brings.
    #[must_use]
    pub fn awaits_byte_credit(&self, bytes: u64) -> bool {
        let state = self.lock();
        let charge = bytes.min(state.config.maximum_frame_bytes);
        charge > state.remaining_bytes.min(state.frame_remaining_bytes)
    }

    /// Admits a payload within the remaining credit. One larger than a whole frame needs a full
    /// frame of credit and nothing else live, so it runs alone.
    #[must_use]
    pub fn try_admit_payload(&self, bytes: u64) -> Option<PublicationPermit> {
        let mut state = self.lock();
        let charge = state.payload_charge(bytes)?;
        state.remaining_items = state.remaining_items.checked_sub(1)?;
        state.remaining_bytes = state.remaining_bytes.saturating_sub(bytes);
        state.frame_remaining_operations = state.frame_remaining_operations.checked_sub(1)?;
        state.frame_remaining_bytes = state.frame_remaining_bytes.checked_sub(charge)?;
        Some(insert_permit(
            &mut state,
            &self.inner,
            PublicationPermitClass::Payload { bytes },
        ))
    }

    #[must_use]
    pub fn try_admit_zero_byte(&self) -> Option<PublicationPermit> {
        self.try_admit_zero_byte_with_priority(false)
    }

    #[must_use]
    pub fn try_admit_zero_byte_with_priority(&self, urgent: bool) -> Option<PublicationPermit> {
        let mut state = self.lock();
        let live_limit = state
            .config
            .maximum_zero_byte_operations_per_frame
            .saturating_add(usize::from(urgent) * state.config.urgent_zero_byte_reserve);
        if state.remaining_zero_byte_operations == 0
            || state.frame_remaining_operations == 0
            || state.live_zero_byte_operations >= live_limit
        {
            return None;
        }
        state.frame_remaining_operations = state.frame_remaining_operations.checked_sub(1)?;
        state.remaining_zero_byte_operations =
            state.remaining_zero_byte_operations.checked_sub(1)?;
        Some(insert_permit(
            &mut state,
            &self.inner,
            PublicationPermitClass::ZeroByte,
        ))
    }

    #[must_use]
    /// Returns unused elapsed-time geometry credits, independent of zero-byte work.
    pub fn remaining_items(&self) -> usize {
        self.lock().remaining_items
    }

    #[must_use]
    pub fn remaining_bytes(&self) -> u64 {
        self.lock().remaining_bytes
    }

    #[must_use]
    pub fn remaining_zero_byte_operations(&self) -> usize {
        self.lock().remaining_zero_byte_operations
    }

    #[must_use]
    pub fn zero_byte_admission_capacity(&self) -> usize {
        self.zero_byte_admission_capacity_with_priority(false)
    }

    #[must_use]
    pub fn zero_byte_admission_capacity_with_priority(&self, urgent: bool) -> usize {
        let state = self.lock();
        let live_limit = state
            .config
            .maximum_zero_byte_operations_per_frame
            .saturating_add(usize::from(urgent) * state.config.urgent_zero_byte_reserve);
        state
            .remaining_zero_byte_operations
            .min(state.frame_remaining_operations)
            .min(live_limit.saturating_sub(state.live_zero_byte_operations))
    }

    #[must_use]
    /// Returns geometry admission capacity within both elapsed and shared frame limits.
    pub fn frame_remaining_items(&self) -> usize {
        let state = self.lock();
        state.remaining_items.min(state.frame_remaining_operations)
    }

    /// Returns shared frame operations available to either publication class.
    #[must_use]
    pub fn frame_remaining_operations(&self) -> usize {
        self.lock().frame_remaining_operations
    }

    #[must_use]
    pub fn frame_remaining_bytes(&self) -> u64 {
        self.lock().frame_remaining_bytes
    }

    #[must_use]
    pub fn live_permits(&self) -> usize {
        self.lock().live.len()
    }

    /// Total bytes counted by live payload permits; a value pinned near the
    /// frame maximum while the render queue is empty means permits are
    /// stranded downstream of admission.
    #[must_use]
    pub fn live_payload_bytes(&self) -> u64 {
        self.lock().live_payload_bytes
    }

    /// Recovers the shared allowance state even if an earlier holder panicked.
    fn lock(&self) -> std::sync::MutexGuard<'_, PublicationAllowanceState> {
        self.inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

impl PublicationPermit {
    #[must_use]
    pub fn stage(&self) -> Option<PublicationPermitStage> {
        self.lock().live.get(&self.id).map(|permit| permit.stage)
    }

    #[must_use]
    pub fn bytes(&self) -> Option<u64> {
        self.lock()
            .live
            .get(&self.id)
            .map(|permit| match permit.class {
                PublicationPermitClass::Payload { bytes } => bytes,
                PublicationPermitClass::ZeroByte => 0,
            })
    }

    #[must_use]
    pub fn is_zero_byte(&self) -> bool {
        self.lock()
            .live
            .get(&self.id)
            .is_some_and(|permit| matches!(permit.class, PublicationPermitClass::ZeroByte))
    }

    /// Stops counting a waiting payload as live, so that it no longer holds back others. It may
    /// still upload: admission already spent its credit.
    pub fn release_live_payload(&self) {
        let mut state = self.lock();
        let Some(permit) = state.live.get_mut(&self.id) else {
            return;
        };
        let released = *permit;
        permit.counted = false;
        uncount_payload(&mut state, released);
    }

    /// Moves the same permit to its next stage only when its current stage matches.
    fn transfer(
        mut self,
        expected: PublicationPermitStage,
        next: PublicationPermitStage,
    ) -> Result<Self, Self> {
        let inner = Arc::clone(&self.inner);
        let mut state = inner.lock().unwrap_or_else(|poison| poison.into_inner());
        let Some(permit) = state.live.get_mut(&self.id) else {
            drop(state);
            self.active = false;
            return Err(self);
        };
        if permit.stage != expected {
            drop(state);
            return Err(self);
        }
        permit.stage = next;
        drop(state);
        Ok(self)
    }

    pub fn into_handoff(self) -> Result<Self, Self> {
        self.transfer(
            PublicationPermitStage::MeshReady,
            PublicationPermitStage::Handoff,
        )
    }

    pub fn into_render_entity(self) -> Result<Self, Self> {
        self.transfer(
            PublicationPermitStage::Handoff,
            PublicationPermitStage::RenderEntity,
        )
    }

    pub fn into_gpu_prepared(self) -> Result<Self, Self> {
        self.into_gpu_prepared_with_additional_bytes(0)
    }

    /// Atomically charges whole-arena growth to the admitted item and moves
    /// its one linear capability into the terminal GPU-prepared stage.
    pub fn into_gpu_prepared_with_additional_bytes(
        mut self,
        additional_bytes: u64,
    ) -> Result<Self, Self> {
        let inner = Arc::clone(&self.inner);
        let mut state = inner.lock().unwrap_or_else(|poison| poison.into_inner());
        let Some(permit) = state.live.get(&self.id).copied() else {
            drop(state);
            self.active = false;
            return Err(self);
        };
        if permit.stage != PublicationPermitStage::RenderEntity {
            drop(state);
            return Err(self);
        }
        if additional_bytes == 0 {
            state
                .live
                .get_mut(&self.id)
                .expect("live permit was checked")
                .stage = PublicationPermitStage::GpuPrepared;
            drop(state);
            return Ok(self);
        }
        let PublicationPermitClass::Payload { bytes } = permit.class else {
            drop(state);
            return Err(self);
        };
        if additional_bytes > state.remaining_bytes
            || additional_bytes > state.frame_remaining_bytes
            || state
                .live_payload_bytes
                .checked_add(additional_bytes)
                .is_none_or(|total| total > state.config.maximum_frame_bytes)
        {
            drop(state);
            return Err(self);
        }
        let Some(next_bytes) = bytes.checked_add(additional_bytes) else {
            drop(state);
            return Err(self);
        };
        state.remaining_bytes -= additional_bytes;
        state.frame_remaining_bytes -= additional_bytes;
        if permit.counted {
            state.live_payload_bytes += additional_bytes;
        }
        let live = state
            .live
            .get_mut(&self.id)
            .expect("live permit was checked");
        live.class = PublicationPermitClass::Payload { bytes: next_bytes };
        live.stage = PublicationPermitStage::GpuPrepared;
        drop(state);
        Ok(self)
    }

    pub fn retire(mut self) -> bool {
        let inner = Arc::clone(&self.inner);
        let mut state = inner.lock().unwrap_or_else(|poison| poison.into_inner());
        let retired = remove_live_permit(&mut state, self.id);
        drop(state);
        self.active = false;
        retired
    }

    /// Recovers the shared allowance state even if an earlier holder panicked.
    fn lock(&self) -> std::sync::MutexGuard<'_, PublicationAllowanceState> {
        self.inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

impl Drop for PublicationPermit {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let inner = Arc::clone(&self.inner);
        let mut state = inner.lock().unwrap_or_else(|poison| poison.into_inner());
        remove_live_permit(&mut state, self.id);
        self.active = false;
    }
}

/// Records a newly admitted permit and charges its live resource counts.
fn insert_permit(
    state: &mut PublicationAllowanceState,
    inner: &Arc<Mutex<PublicationAllowanceState>>,
    class: PublicationPermitClass,
) -> PublicationPermit {
    state.next_permit_id = state.next_permit_id.checked_add(1).unwrap_or(1).max(1);
    let id = state.next_permit_id;
    let replaced = state.live.insert(
        id,
        LivePermit {
            stage: PublicationPermitStage::MeshReady,
            class,
            counted: true,
        },
    );
    assert!(replaced.is_none(), "live publication permit id collided");
    match class {
        PublicationPermitClass::Payload { bytes } => {
            state.live_payload_items += 1;
            state.live_payload_bytes += bytes;
        }
        PublicationPermitClass::ZeroByte => state.live_zero_byte_operations += 1,
    }
    PublicationPermit {
        id,
        inner: Arc::clone(inner),
        active: true,
    }
}

/// Retires a permit and releases live capacity without refunding spent authority.
fn remove_live_permit(state: &mut PublicationAllowanceState, id: u64) -> bool {
    let Some(permit) = state.live.remove(&id) else {
        return false;
    };
    if permit.class == PublicationPermitClass::ZeroByte {
        state.live_zero_byte_operations = state.live_zero_byte_operations.saturating_sub(1);
    }
    uncount_payload(state, permit);
    true
}

/// Returns the live capacity a payload permit counted for, if it still did.
fn uncount_payload(state: &mut PublicationAllowanceState, permit: LivePermit) {
    if let PublicationPermitClass::Payload { bytes } = permit.class
        && permit.counted
    {
        state.live_payload_items = state.live_payload_items.saturating_sub(1);
        state.live_payload_bytes = state.live_payload_bytes.saturating_sub(bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Air evidence and withdrawals use their own authority without consuming upload credits.
    #[test]
    fn zero_byte_work_preserves_payload_credits() {
        let config = PublicationServiceConfig::DEFAULT;
        let allowance = PublicationAllowance::new(config);
        allowance.begin_frame(1, 1, 64, 2, 3);
        assert!(allowance.try_admit_zero_byte().unwrap().retire());
        assert!(allowance.try_admit_zero_byte().unwrap().retire());
        assert_eq!(allowance.remaining_items(), 1);
        assert!(allowance.try_admit_payload(64).unwrap().retire());
        assert_eq!(allowance.frame_remaining_items(), 0);
        assert!(allowance.try_admit_payload(1).is_none());
        assert!(allowance.try_admit_zero_byte().is_none());
    }

    /// Exhausted upload credits cannot stop a separately authorized removal.
    #[test]
    fn zero_byte_work_progresses_without_payload_credits() {
        let allowance = PublicationAllowance::new(PublicationServiceConfig::DEFAULT);
        allowance.begin_frame(1, 0, 0, 1, 1);
        assert_eq!(allowance.zero_byte_admission_capacity(), 1);
        assert!(allowance.try_admit_payload(1).is_none());
        assert!(allowance.try_admit_zero_byte().unwrap().retire());
        assert_eq!(allowance.zero_byte_admission_capacity(), 0);
        assert!(allowance.try_admit_zero_byte().is_none());
    }

    #[test]
    fn one_linear_permit_transfers_across_every_stage() {
        let allowance = PublicationAllowance::new(PublicationServiceConfig::DEFAULT);
        allowance.begin_frame(
            1,
            1,
            1,
            1,
            PublicationServiceConfig::DEFAULT.maximum_frame_items,
        );
        let permit = allowance
            .try_admit_payload(1)
            .expect("one payload token is available");
        assert!(allowance.try_admit_payload(1).is_none());
        let permit = permit.into_handoff().unwrap();
        let permit = permit.into_render_entity().unwrap();
        let permit = permit.into_gpu_prepared().unwrap();
        assert!(permit.retire());
        assert_eq!(allowance.live_permits(), 0);
        assert_eq!(allowance.remaining_items(), 0);
        assert_eq!(allowance.remaining_bytes(), 0);
    }

    #[test]
    fn stale_or_dropped_permit_is_retired_without_refunding_spent_authority() {
        let allowance = PublicationAllowance::new(PublicationServiceConfig::DEFAULT);
        allowance.begin_frame(
            1,
            1,
            64,
            1,
            PublicationServiceConfig::DEFAULT.maximum_frame_items,
        );
        let permit = allowance.try_admit_payload(64).unwrap();

        let permit = permit.into_render_entity().unwrap_err();
        assert!(permit.retire());
        assert!(allowance.try_admit_payload(1).is_none());
        assert_eq!(allowance.live_permits(), 0);
        assert_eq!(allowance.remaining_items(), 0);
        assert_eq!(allowance.remaining_bytes(), 0);
    }

    #[test]
    fn dropping_the_linear_carrier_retires_the_live_permit_without_refund() {
        let allowance = PublicationAllowance::new(PublicationServiceConfig::DEFAULT);
        allowance.begin_frame(
            1,
            1,
            64,
            0,
            PublicationServiceConfig::DEFAULT.maximum_frame_items,
        );
        let permit = allowance.try_admit_payload(64).unwrap();
        drop(permit);
        assert_eq!(allowance.live_permits(), 0);
        assert_eq!(allowance.remaining_items(), 0);
        assert_eq!(allowance.remaining_bytes(), 0);
    }

    #[test]
    fn mixed_payload_and_zero_byte_work_share_the_frame_operation_cap() {
        let config = PublicationServiceConfig::DEFAULT;
        let allowance = PublicationAllowance::new(config);
        allowance.begin_frame(
            1,
            512,
            512,
            config.maximum_zero_byte_operations_per_frame,
            config.maximum_frame_items,
        );
        assert_eq!(allowance.zero_byte_admission_capacity(), 256);
        let payload = (0..256)
            .map(|_| allowance.try_admit_payload(1))
            .collect::<Vec<_>>();
        let zero_byte = (0..512)
            .map(|_| allowance.try_admit_zero_byte())
            .collect::<Vec<_>>();

        assert_eq!(payload.iter().flatten().count(), 256);
        assert_eq!(zero_byte.iter().flatten().count(), 256);
        assert_eq!(allowance.remaining_items(), 256);
        assert_eq!(allowance.frame_remaining_items(), 0);
        assert_eq!(allowance.remaining_bytes(), 256);
        assert_eq!(allowance.remaining_zero_byte_operations(), 0);
        assert_eq!(allowance.zero_byte_admission_capacity(), 0);
        assert!(allowance.try_admit_payload(1).is_none());
        assert!(allowance.try_admit_zero_byte().is_none());
        for permit in payload
            .into_iter()
            .flatten()
            .chain(zero_byte.into_iter().flatten())
        {
            assert!(permit.retire());
        }
        assert_eq!(allowance.live_permits(), 0);
    }
    #[test]
    fn carried_item_authority_respects_dynamic_frame_item_limit() {
        let config = PublicationServiceConfig::DEFAULT;
        let allowance = PublicationAllowance::new(config);
        allowance.begin_frame(1, 512, 4, 4, config.maximum_frame_items);
        allowance.begin_frame(2, 512, 4, 4, 4);

        assert_eq!(allowance.remaining_items(), 1_024);
        assert_eq!(allowance.frame_remaining_items(), 4);
        let payload = allowance.try_admit_payload(1).unwrap();
        let zero_byte = (0..4)
            .map(|_| allowance.try_admit_zero_byte())
            .collect::<Vec<_>>();
        assert_eq!(zero_byte.iter().flatten().count(), 3);
        assert!(allowance.try_admit_zero_byte().is_none());
        assert_eq!(allowance.frame_remaining_items(), 0);
        assert!(payload.retire());
        for permit in zero_byte.into_iter().flatten() {
            assert!(permit.retire());
        }
    }

    #[test]
    fn rejected_zero_byte_attempts_preserve_payload_authority_with_zero_cap() {
        let allowance = PublicationAllowance::new(PublicationServiceConfig::DEFAULT);
        allowance.begin_frame(
            1,
            1,
            1,
            0,
            PublicationServiceConfig::DEFAULT.maximum_frame_items,
        );

        for _ in 0..8 {
            assert!(allowance.try_admit_zero_byte().is_none());
        }
        assert_eq!(allowance.remaining_items(), 1);
        assert_eq!(allowance.frame_remaining_items(), 1);

        let payload = allowance
            .try_admit_payload(1)
            .expect("zero-byte rejection must not burn the payload credit");
        assert_eq!(allowance.remaining_items(), 0);
        assert_eq!(allowance.frame_remaining_items(), 0);
        assert!(payload.retire());
    }

    #[test]
    fn urgent_zero_byte_permits_use_a_reserved_live_window() {
        let config = PublicationServiceConfig::DEFAULT;
        let allowance = PublicationAllowance::new(config);
        allowance.begin_frame(
            1,
            config.maximum_zero_byte_operations_per_frame,
            0,
            config.maximum_zero_byte_operations_per_frame,
            config.maximum_frame_items,
        );
        let ordinary = (0..config.maximum_zero_byte_operations_per_frame)
            .map(|_| allowance.try_admit_zero_byte().unwrap())
            .collect::<Vec<_>>();

        allowance.begin_frame(
            2,
            config.urgent_zero_byte_reserve + 1,
            0,
            config.urgent_zero_byte_reserve + 1,
            config.maximum_frame_items,
        );
        assert_eq!(allowance.zero_byte_admission_capacity(), 0);
        assert_eq!(
            allowance.zero_byte_admission_capacity_with_priority(true),
            config.urgent_zero_byte_reserve
        );
        assert!(allowance.try_admit_zero_byte().is_none());
        let urgent = (0..config.urgent_zero_byte_reserve)
            .map(|_| allowance.try_admit_zero_byte_with_priority(true).unwrap())
            .collect::<Vec<_>>();
        assert!(allowance.try_admit_zero_byte_with_priority(true).is_none());
        assert_eq!(
            allowance.live_permits(),
            config.maximum_zero_byte_operations_per_frame + config.urgent_zero_byte_reserve
        );

        drop(ordinary);
        drop(urgent);
        assert_eq!(allowance.live_permits(), 0);
    }

    #[test]
    fn live_payload_bytes_never_cross_the_literal_64_mib_boundary_across_frames() {
        let config = PublicationServiceConfig::DEFAULT;
        let allowance = PublicationAllowance::new(config);
        allowance.begin_frame(
            1,
            1,
            config.maximum_frame_bytes,
            0,
            config.maximum_frame_items,
        );
        let permit = allowance
            .try_admit_payload(config.maximum_frame_bytes)
            .expect("the literal boundary itself is permitted");

        allowance.begin_frame(
            2,
            512,
            config.maximum_frame_bytes,
            0,
            config.maximum_frame_items,
        );
        assert!(allowance.try_admit_payload(1).is_none());
        let permit = permit.into_handoff().unwrap().into_render_entity().unwrap();
        let permit = permit
            .into_gpu_prepared_with_additional_bytes(1)
            .unwrap_err();
        assert!(permit.retire());
    }

    /// A payload no frame can hold waits for a full frame of credit and an empty pipeline, then
    /// spends what it really uploads.
    #[test]
    fn a_payload_larger_than_a_frame_is_admitted_alone() {
        let config = PublicationServiceConfig::DEFAULT;
        let frame = config.maximum_frame_bytes;
        for bytes in [frame + 1, config.maximum_burst_bytes + 1] {
            let allowance = PublicationAllowance::new(config);
            allowance.begin_frame(1, 8, frame - 1, 0, config.maximum_frame_items);
            assert!(
                allowance.try_admit_payload(bytes).is_none(),
                "partial credit"
            );
            assert!(allowance.awaits_byte_credit(bytes));
            let small = allowance.try_admit_payload(1).unwrap();
            allowance.begin_frame(2, 8, frame, 0, config.maximum_frame_items);
            assert!(!allowance.awaits_byte_credit(bytes));
            assert!(
                allowance.try_admit_payload(bytes).is_none(),
                "another payload is live"
            );
            assert!(small.retire());
            let credit = allowance.remaining_bytes();
            let large = allowance.try_admit_payload(bytes).unwrap();
            assert_eq!(large.bytes(), Some(bytes));
            assert_eq!(allowance.remaining_bytes(), credit.saturating_sub(bytes));
            assert_eq!(allowance.frame_remaining_bytes(), 0);
            allowance.begin_frame(3, 8, frame, 0, config.maximum_frame_items);
            assert!(
                allowance.try_admit_payload(1).is_none(),
                "it runs alone until retired"
            );
            assert!(large.retire());
            assert!(allowance.try_admit_payload(1).is_some());
            assert_eq!(allowance.live_payload_bytes(), 0);
        }
    }

    /// A waiting payload that stops counting keeps its own stages and gives its share back once.
    #[test]
    fn a_released_payload_frees_the_live_window_and_still_completes() {
        let config = PublicationServiceConfig::DEFAULT;
        let frame = config.maximum_frame_bytes;
        let allowance = PublicationAllowance::new(config);
        allowance.begin_frame(1, 8, frame, 0, config.maximum_frame_items);
        let waiting = allowance.try_admit_payload(frame + 1).unwrap();
        allowance.begin_frame(2, 8, frame, 0, config.maximum_frame_items);
        waiting.release_live_payload();
        waiting.release_live_payload();
        assert_eq!(allowance.live_payload_bytes(), 0);
        assert_eq!(waiting.bytes(), Some(frame + 1));

        let other = allowance.try_admit_payload(64).unwrap();
        let waiting = waiting
            .into_handoff()
            .unwrap()
            .into_render_entity()
            .unwrap();
        assert!(waiting.into_gpu_prepared().unwrap().retire());
        assert_eq!(allowance.live_payload_bytes(), 64);
        assert!(other.retire());
        assert_eq!(allowance.live_payload_bytes(), 0);
        assert_eq!(allowance.live_permits(), 0);
    }

    /// A frame without room for any byte admits nothing, rather than charging everything as free.
    #[test]
    fn a_zero_byte_frame_admits_no_payload() {
        let config = PublicationServiceConfig {
            maximum_frame_bytes: 0,
            ..PublicationServiceConfig::DEFAULT
        };
        let allowance = PublicationAllowance::new(config);
        allowance.begin_frame(1, 8, 1024, 0, config.maximum_frame_items);
        assert!(allowance.try_admit_payload(1).is_none());
        assert_eq!(allowance.live_permits(), 0);
    }

    #[test]
    fn unused_payload_authority_accumulates_without_crossing_the_burst_ceiling() {
        let config = PublicationServiceConfig::DEFAULT;
        let allowance = PublicationAllowance::new(config);

        allowance.begin_frame(
            1,
            512,
            1024,
            config.maximum_zero_byte_operations_per_frame,
            config.maximum_frame_items,
        );
        allowance.begin_frame(
            2,
            512,
            1024,
            config.maximum_zero_byte_operations_per_frame,
            config.maximum_frame_items,
        );
        assert_eq!(allowance.remaining_items(), 1_024);
        assert_eq!(allowance.remaining_bytes(), 2_048);

        for frame in 3..=18 {
            allowance.begin_frame(
                frame,
                config.maximum_frame_items,
                config.maximum_frame_bytes,
                config.maximum_zero_byte_operations_per_frame,
                config.maximum_frame_items,
            );
        }
        assert_eq!(allowance.remaining_items(), config.maximum_burst_items);
        assert_eq!(allowance.remaining_bytes(), config.maximum_burst_bytes);
    }

    #[test]
    fn arena_growth_charges_bytes_to_the_existing_item_without_an_item_redebit() {
        let allowance = PublicationAllowance::new(PublicationServiceConfig::DEFAULT);
        allowance.begin_frame(
            1,
            1,
            96,
            0,
            PublicationServiceConfig::DEFAULT.maximum_frame_items,
        );
        let permit = allowance.try_admit_payload(64).unwrap();

        let permit = permit.into_handoff().unwrap().into_render_entity().unwrap();
        let permit = permit.into_gpu_prepared_with_additional_bytes(32).unwrap();
        assert_eq!(permit.bytes(), Some(96));
        assert_eq!(allowance.remaining_items(), 0);
        assert_eq!(allowance.remaining_bytes(), 0);
        assert!(permit.retire());
    }
}
