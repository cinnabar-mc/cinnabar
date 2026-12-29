//! Owner-scoped, transactional union selections. No entity-ID texture crosses the sandbox.

use mod_api::drawing::{
    DrawingHandle, DrawingSession, MAX_MASK_ENTITIES, MAX_MASK_VERTICES, MAX_MASKS, MaskDepth,
    MaskEntity,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

/// A typed admission failure, preserved across the component boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaskError {
    Denied,
    StaleHandle,
    BudgetExceeded,
    Invalid,
}

/// Camera-local draws retained independently of actor incarnations.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct Subjects {
    pub hand: bool,
    pub item: bool,
}

/// One admitted union of actors and named subjects.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Mask {
    pub position: Option<[f32; 3]>,
    pub handle: DrawingHandle,
    pub session: DrawingSession,
    pub depth: MaskDepth,
    pub entities: Vec<MaskEntity>,
    #[serde(default)]
    pub subjects: Subjects,
    pub style: Option<mod_api::drawing::MaskStyle>,
}

impl Mask {
    /// Rechecks immutable authority before extracting or drawing any actor coverage.
    pub fn authorized(&self) -> bool {
        self.session.connection != 0
            && self.session.permissions.entity_highlight
            && (self.depth == MaskDepth::Test || self.session.permissions.render_through_walls)
    }
}

/// The owner incarnation is process-unique. Slots are never reused, even after rollback.
pub struct MaskStore {
    owner: u64,
    next_slot: Arc<AtomicU64>,
    session: DrawingSession,
    targets: Arc<BTreeMap<DrawingHandle, (MaskEntity, u64)>>,
    candidates: BTreeMap<MaskEntity, u64>,
    /// The bounded set `entity_observe` discloses, which limits lookup without through-wall
    /// authority; rendered candidates can reach further.
    observed: BTreeSet<MaskEntity>,
    committed: Arc<[Mask]>,
    staged: Option<Vec<Mask>>,
    pending_targets: BTreeMap<DrawingHandle, (MaskEntity, u64)>,
}

impl Default for MaskStore {
    /// Every mask producer shares the same namespace as retained resources.
    fn default() -> Self {
        Self::new(crate::identity::next_owner())
    }
}

impl MaskStore {
    /// Borrows immutable read views and shares token allocation, staging only new handles.
    pub fn transaction(&self) -> Self {
        Self {
            owner: self.owner,
            next_slot: Arc::clone(&self.next_slot),
            session: self.session,
            targets: Arc::clone(&self.targets),
            candidates: self.candidates.clone(),
            observed: self.observed.clone(),
            committed: Arc::clone(&self.committed),
            staged: None,
            pending_targets: BTreeMap::new(),
        }
    }

    /// Applies guest writes and removes only actor incarnations confirmed dead by the host.
    pub fn accept(&mut self, transaction: Self, despawned: &[MaskEntity]) {
        assert!(Arc::ptr_eq(&self.next_slot, &transaction.next_slot));
        for (handle, (key, vertices)) in transaction.pending_targets {
            let vertices = self.candidates.get(&key).copied().unwrap_or(vertices);
            Arc::make_mut(&mut self.targets).insert(handle, (key, vertices));
        }
        if let Some(masks) = transaction.staged {
            self.staged = Some(masks);
        }
        self.remove_entities(despawned);
    }

    /// Starts with no session authority and no allocated attachments.
    fn new(owner: u64) -> Self {
        Self {
            owner,
            next_slot: Arc::new(AtomicU64::new(0)),
            session: DrawingSession::default(),
            targets: Arc::default(),
            candidates: BTreeMap::new(),
            observed: BTreeSet::new(),
            committed: Arc::from([]),
            staged: None,
            pending_targets: BTreeMap::new(),
        }
    }

    /// Clears all resources before installing a changed session or effective consent.
    pub fn bind(&mut self, session: DrawingSession) {
        self.revoke();
        self.session = session;
    }

    /// Replaces trusted candidates. Membership retains incarnation keys across temporary culling.
    pub fn publish_targets(&mut self, targets: &[(MaskEntity, u64)]) {
        self.candidates.clear();
        for &(key, vertices) in targets {
            if key.connection != self.session.connection || key.dimension != self.session.dimension
            {
                continue;
            }
            self.candidates.insert(key, vertices);
            if let Some((_, count)) = Arc::make_mut(&mut self.targets)
                .values_mut()
                .find(|(target, _)| *target == key)
            {
                *count = vertices;
            }
        }
        for (key, vertices) in self.pending_targets.values_mut() {
            if let Some(current) = self.candidates.get(key) {
                *vertices = *current;
            }
        }
    }

    /// Replaces the actors `entity_observe` currently discloses to this owner.
    pub fn publish_observed(&mut self, observed: impl IntoIterator<Item = MaskEntity>) {
        self.observed.clear();
        self.observed.extend(observed);
    }

    /// Includes retained memberships and frozen candidates in native lifetime checks.
    pub fn entity_keys(&self) -> impl Iterator<Item = MaskEntity> + '_ {
        self.targets
            .values()
            .chain(self.pending_targets.values())
            .map(|(key, _)| *key)
            .chain(
                self.current()
                    .iter()
                    .flat_map(|mask| mask.entities.iter().copied()),
            )
            .chain(self.candidates.keys().copied())
    }

    /// Removes exact confirmed despawns without treating render availability as existence.
    pub fn remove_entities(&mut self, despawned: &[MaskEntity]) {
        if despawned.is_empty() {
            return;
        }
        Arc::make_mut(&mut self.targets).retain(|_, (key, _)| !despawned.contains(key));
        self.pending_targets
            .retain(|_, (key, _)| !despawned.contains(key));
        self.candidates.retain(|key, _| !despawned.contains(key));
        self.observed.retain(|key| !despawned.contains(key));
        // Committed and staged masks are pruned separately, so this never publishes staging.
        let prune = |mask: &mut Mask| mask.entities.retain(|key| !despawned.contains(key));
        if self
            .committed
            .iter()
            .any(|mask| mask.entities.iter().any(|key| despawned.contains(key)))
        {
            let mut committed = self.committed.to_vec();
            committed.iter_mut().for_each(prune);
            self.committed = committed.into();
        }
        if let Some(staged) = &mut self.staged {
            staged.iter_mut().for_each(prune);
        }
    }

    /// Resolves a rendered actor. Without through-wall authority only the set `entity_observe`
    /// already discloses resolves, and any other actor reads as unknown; a frustum is not
    /// occlusion. Through-wall coverage stays gated on `always` masks.
    pub fn entity(&mut self, runtime_id: u64) -> Result<DrawingHandle, MaskError> {
        let permissions = self.session.permissions;
        if !permissions.entity_highlight || !permissions.entity_observe {
            return Err(MaskError::Denied);
        }
        let (&key, &vertices) = self
            .candidates
            .iter()
            .find(|(key, _)| key.runtime_id == runtime_id)
            .ok_or(MaskError::StaleHandle)?;
        if !permissions.render_through_walls && !self.observed.contains(&key) {
            return Err(MaskError::StaleHandle);
        }
        if let Some(handle) = self
            .targets
            .iter()
            .chain(self.pending_targets.iter())
            .find_map(|(token, (known, _))| (*known == key).then_some(*token))
        {
            return Ok(handle);
        }
        let handle = self.allocate();
        self.pending_targets.insert(handle, (key, vertices));
        Ok(handle)
    }

    /// Creates an empty selection with immutable depth authority within the owner's quota.
    pub fn create(&mut self, depth: MaskDepth) -> Result<DrawingHandle, MaskError> {
        self.admit(depth)?;
        if self.current().len() >= MAX_MASKS {
            return Err(MaskError::BudgetExceeded);
        }
        let handle = self.allocate();
        let session = self.session;
        self.staged().push(Mask {
            position: None,
            handle,
            session,
            depth,
            entities: Vec::new(),
            subjects: Subjects::default(),
            style: None,
        });
        Ok(handle)
    }

    /// Validates every token and the complete vertex charge before replacing any membership.
    pub fn select(
        &mut self,
        handle: DrawingHandle,
        entities: &[DrawingHandle],
    ) -> Result<(), MaskError> {
        let index = self.index(handle)?;
        self.admit(self.current()[index].depth)?;
        if entities.len() > MAX_MASK_ENTITIES {
            return Err(MaskError::BudgetExceeded);
        }
        let mut selected = BTreeMap::new();
        for token in entities {
            let &(key, vertices) = self
                .pending_targets
                .get(token)
                .or_else(|| self.targets.get(token))
                .ok_or(MaskError::StaleHandle)?;
            selected.insert(key, vertices);
        }
        if selected
            .values()
            .try_fold(0u64, |sum, value| sum.checked_add(*value))
            .is_none_or(|vertices| vertices > MAX_MASK_VERTICES)
        {
            return Err(MaskError::BudgetExceeded);
        }
        let entities: Vec<_> = selected.into_keys().collect();
        if self.current()[index].entities != entities {
            self.staged()[index].entities = entities;
        }
        Ok(())
    }

    /// Stages a complete named selection only after validating every name.
    pub fn set_subjects(
        &mut self,
        handle: DrawingHandle,
        names: &[String],
    ) -> Result<(), MaskError> {
        use mod_api::drawing::{MAX_MASK_SUBJECT_BYTES, MAX_MASK_SUBJECTS};
        self.admit(MaskDepth::Test)?;
        let index = self.index(handle)?;
        self.admit(self.current()[index].depth)?;
        if names.len() > MAX_MASK_SUBJECTS {
            return Err(MaskError::BudgetExceeded);
        }
        let mut subjects = Subjects::default();
        for name in names {
            if name.len() > MAX_MASK_SUBJECT_BYTES {
                return Err(MaskError::BudgetExceeded);
            }
            match name.as_str() {
                "first-person-hand" => subjects.hand = true,
                "first-person-item" => subjects.item = true,
                _ => return Err(MaskError::Invalid),
            }
        }
        if self.current()[index].subjects != subjects {
            self.staged()[index].subjects = subjects;
        }
        Ok(())
    }

    /// Repositions a single admitted actor without changing membership or lifecycle fences.
    pub fn set_position(
        &mut self,
        handle: DrawingHandle,
        position: Option<[f32; 3]>,
    ) -> Result<(), MaskError> {
        let index = self.index(handle)?;
        self.admit(self.current()[index].depth)?;
        if position.is_some_and(|p| {
            self.current()[index].entities.len() > 1
                || p.iter()
                    .any(|v| !v.is_finite() || v.abs() > mod_api::MAX_PRIMITIVE_COORDINATE)
        }) {
            return Err(MaskError::Invalid);
        }
        if self.current()[index].position != position {
            self.staged()[index].position = position;
        }
        Ok(())
    }

    /// Releases only this owner's mask; entity tokens and foreign masks cannot alias it.
    pub fn remove(&mut self, handle: DrawingHandle) -> Result<(), MaskError> {
        let index = self.index(handle)?;
        self.staged().remove(index);
        Ok(())
    }

    /// Updates only bounded host appearance; it grants no arbitrary shader sampling.
    pub fn set_style(
        &mut self,
        handle: DrawingHandle,
        style: Option<mod_api::drawing::MaskStyle>,
    ) -> Result<(), MaskError> {
        let index = self.index(handle)?;
        self.admit(self.current()[index].depth)?;
        if style.is_some_and(|style| !style.valid()) {
            return Err(MaskError::Invalid);
        }
        if self.current()[index].style != style {
            self.staged()[index].style = style;
        }
        Ok(())
    }

    /// Validates the complete declared binding list against this owner's live masks.
    pub fn bindings(&self, handles: &[DrawingHandle]) -> Result<(), MaskError> {
        if handles.len() > MAX_MASKS {
            return Err(MaskError::BudgetExceeded);
        }
        for &handle in handles {
            self.admit(self.current()[self.index(handle)?].depth)?;
        }
        Ok(())
    }

    /// Begins a fresh callback transaction without recycling issued tokens.
    pub fn begin(&mut self) {
        self.staged = None;
        self.pending_targets.clear();
    }

    /// Returns published masks without committing any guest staging.
    pub fn committed(&self) -> Arc<[Mask]> {
        Arc::clone(&self.committed)
    }

    /// Publishes a successful transaction, preserving identity for unchanged selections.
    pub fn commit(&mut self) -> Arc<[Mask]> {
        Arc::make_mut(&mut self.targets).append(&mut self.pending_targets);
        if let Some(staged) = self.staged.take() {
            self.committed = staged.into();
        }
        Arc::clone(&self.committed)
    }

    /// Immediately invalidates handles and all pending output on trap, reload or revocation.
    pub fn revoke(&mut self) {
        Arc::make_mut(&mut self.targets).clear();
        self.pending_targets.clear();
        self.candidates.clear();
        self.observed.clear();
        self.staged = None;
        self.committed = Arc::from([]);
        self.session = DrawingSession::default();
    }

    /// Drops guest selections and handles while retaining trusted candidates and authority.
    pub fn restart_guest(&mut self) {
        let Self {
            owner: _,
            next_slot: _,
            session: _,
            targets,
            candidates: _,
            observed: _,
            committed,
            staged,
            pending_targets,
        } = self;
        Arc::make_mut(targets).clear();
        pending_targets.clear();
        *staged = None;
        *committed = Arc::from([]);
    }

    /// Allocates a token in a namespace shared by masks and target references.
    fn allocate(&mut self) -> DrawingHandle {
        let slot = self
            .next_slot
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |slot| {
                slot.checked_add(1)
            })
            .expect("drawing handle space exhausted")
            + 1;
        DrawingHandle {
            owner: self.owner,
            generation: self.owner,
            slot,
        }
    }

    /// Checks effective session policy independently of any caller-provided token.
    fn admit(&self, depth: MaskDepth) -> Result<(), MaskError> {
        if self.session.connection == 0
            || !self.session.permissions.entity_highlight
            || (depth == MaskDepth::Always && !self.session.permissions.render_through_walls)
        {
            return Err(MaskError::Denied);
        }
        Ok(())
    }

    /// Locates a current mask by its full owner-incarnation token.
    fn index(&self, handle: DrawingHandle) -> Result<usize, MaskError> {
        self.current()
            .iter()
            .position(|mask| mask.handle == handle)
            .ok_or(MaskError::StaleHandle)
    }

    /// Reads staged state when a callback has already changed it.
    fn current(&self) -> &[Mask] {
        self.staged.as_deref().unwrap_or(&self.committed)
    }

    /// Copies retained state at most once in a mutating callback.
    fn staged(&mut self) -> &mut Vec<Mask> {
        self.staged.get_or_insert_with(|| self.committed.to_vec())
    }
}

/// Accounts for coverage, its resolve target, and private multisampled companion depth.
pub fn attachment_bytes(width: u32, height: u32, samples: u32) -> Option<u64> {
    u64::from(width)
        .checked_mul(u64::from(height))?
        .checked_mul(4)?
        .checked_mul(u64::from(samples).checked_mul(2)? + u64::from(samples > 1))
}

/// Lists the physical dimensions of every downsampled halo attachment, including pixel tails.
pub fn halo_sizes(
    mut width: u32,
    mut height: u32,
) -> [[u32; 2]; mod_api::drawing::MASK_BLUR_LEVELS] {
    std::array::from_fn(|_| {
        width = width.div_ceil(2).max(1);
        height = height.div_ceil(2).max(1);
        [width, height]
    })
}

/// Charges the exact shared halo pyramid using the same dimensions as its allocator.
pub fn halo_bytes(width: u32, height: u32) -> Option<u64> {
    halo_sizes(width, height)
        .into_iter()
        .try_fold(0u64, |sum, [width, height]| {
            sum.checked_add(
                u64::from(width)
                    .checked_mul(u64::from(height))?
                    .checked_mul(4)?,
            )
        })
}

#[cfg(test)]
mod tests;
