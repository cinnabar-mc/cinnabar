//! `terrain.list-columns` and `terrain.read-column` subscriptions, answered by the client from
//! the columns it holds.
use std::sync::{Arc, Weak};

use wasmtime::component::ComponentType;

use crate::{
    TerrainColumn, TerrainColumnArea, TerrainColumnList, TerrainColumnQuery, TerrainColumnState,
    TerrainPackedStorage, TerrainReadError, TerrainStamp, terrain::list_bytes,
};

/// One column subscription.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ColumnRequest {
    List(TerrainColumnArea),
    Read(TerrainColumnQuery),
}

impl ColumnRequest {
    /// Whether the client can answer the request; a list needs a non-empty area within
    /// `MAX_TERRAIN_COLUMN_EXTENT` on each axis.
    pub(crate) fn is_valid(&self) -> bool {
        match self {
            Self::List(area) => [(area.min_x, area.max_x), (area.min_z, area.max_z)]
                .into_iter()
                .all(|(min, max)| {
                    (1..=i64::from(mod_api::MAX_TERRAIN_COLUMN_EXTENT))
                        .contains(&(i64::from(max) - i64::from(min)))
                }),
            Self::Read(_) => true,
        }
    }
}

/// What the client sampled for one request.
#[derive(Debug, Clone, PartialEq)]
pub enum ColumnAnswer {
    List(ListedColumns),
    Column(TerrainColumn),
    /// The column at this stamp exceeds `MAX_TERRAIN_COLUMN_BYTES`. Remembering the stamp keeps
    /// the client from sampling the same contents again.
    TooLarge(TerrainStamp),
}

impl ColumnAnswer {
    /// The session and dimension the answer describes.
    fn scope(&self) -> (u64, i32) {
        match self {
            Self::List(listed) => (listed.list.session, listed.list.dimension),
            Self::Column(TerrainColumn { stamp, .. }) | Self::TooLarge(stamp) => {
                (stamp.session, stamp.dimension)
            }
        }
    }
}

/// A column list and the store contents it was sampled from.
#[derive(Debug, Clone, PartialEq)]
pub struct ListedColumns {
    pub content: u64,
    pub list: TerrainColumnList,
}

/// Whether a subscription's retained answer still matches the client's world.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnCheck {
    Current,
    Stale,
    Failed(TerrainReadError),
}

/// The client's held columns, as column subscriptions see them.
pub trait ColumnSource {
    /// Compares a retained answer with the world without sampling.
    fn check(&mut self, request: &ColumnRequest, retained: Option<&ColumnAnswer>) -> ColumnCheck;
    /// Answers a stale subscription, with `TooLarge` as soon as a column is known to be.
    fn sample(&mut self, request: &ColumnRequest) -> Result<ColumnAnswer, TerrainReadError>;
}

/// How many stale subscriptions of each kind one frame may sample. Lists go stale with any
/// change to the world, so they never spend the reads' share.
#[derive(Debug, Clone, Copy)]
pub struct ColumnBudget {
    pub lists: usize,
    pub reads: usize,
}

impl ColumnBudget {
    /// The client's budget for one frame.
    pub const FRAME: Self = Self {
        lists: mod_api::MAX_TERRAIN_FRAME_COLUMN_LISTS,
        reads: mod_api::MAX_TERRAIN_FRAME_COLUMNS,
    };

    fn remaining(&mut self, request: &ColumnRequest) -> &mut usize {
        match request {
            ColumnRequest::List(_) => &mut self.lists,
            ColumnRequest::Read(_) => &mut self.reads,
        }
    }
}

/// One immutable answer, shared by every equal subscription and by suspended callbacks.
#[derive(Debug, PartialEq)]
pub(crate) struct SharedAnswer {
    request: ColumnRequest,
    pub answer: ColumnAnswer,
    /// Lowered bytes, which count towards `MAX_TERRAIN_RETAINED_COLUMN_BYTES`.
    pub bytes: usize,
}

impl SharedAnswer {
    /// Measures an answer, keeping only the stamp of a column above `MAX_TERRAIN_COLUMN_BYTES`.
    pub fn new(request: ColumnRequest, answer: ColumnAnswer) -> Self {
        let bytes = match &answer {
            ColumnAnswer::List(listed) => {
                TerrainColumnList::SIZE32 + list_bytes(&listed.list.columns)
            }
            ColumnAnswer::Column(column) => column_bytes(column),
            ColumnAnswer::TooLarge(_) => 0,
        };
        match answer {
            ColumnAnswer::Column(column) if bytes > mod_api::MAX_TERRAIN_COLUMN_BYTES => Self {
                request,
                answer: ColumnAnswer::TooLarge(column.stamp),
                bytes: 0,
            },
            answer => Self {
                request,
                answer,
                bytes,
            },
        }
    }
}

/// One request with its latest sample.
type Subscription = (ColumnRequest, ColumnSample);

/// Round-robin sampling of every mod's column subscriptions. The cursor persists across
/// frames, so the first subscription turned away is sampled first next frame.
#[derive(Default)]
pub struct ColumnScheduler {
    cursor: usize,
    /// Every answer that a subscription or a suspended callback still holds.
    answers: Vec<Weak<SharedAnswer>>,
}

impl ColumnScheduler {
    /// Refreshes each terrain-authorized host's subscriptions before this frame's callbacks,
    /// sampling stale ones within `budget` and `MAX_TERRAIN_RETAINED_COLUMN_BYTES`.
    pub fn refresh(
        &mut self,
        hosts: &mut [&mut crate::ModHost],
        budget: ColumnBudget,
        source: &mut impl ColumnSource,
    ) {
        let mut subscriptions: Vec<_> = hosts
            .iter_mut()
            .filter(|host| host.is_active() && host.grants().terrain)
            .flat_map(|host| host.instance.column_subscriptions())
            .collect();
        self.refresh_all(&mut subscriptions, budget, source);
    }

    fn refresh_all(
        &mut self,
        subscriptions: &mut [&mut Subscription],
        mut budget: ColumnBudget,
        source: &mut impl ColumnSource,
    ) {
        if subscriptions.is_empty() {
            return;
        }
        let start = self.cursor % subscriptions.len();
        subscriptions.rotate_left(start);
        let mut turned_away = None;
        for index in 0..subscriptions.len() {
            let (request, sample) = &mut *subscriptions[index];
            let request = *request;
            match source.check(&request, sample.answer()) {
                ColumnCheck::Current => continue,
                ColumnCheck::Failed(error) => {
                    *sample = ColumnSample::Failed(error);
                    continue;
                }
                // Dropping the stale answer first returns its share of the retained bytes.
                ColumnCheck::Stale => *sample = ColumnSample::Pending,
            }
            if let Some(shared) = self.current_answer(&request, source) {
                *sample = ColumnSample::Answered(shared);
                continue;
            }
            let remaining = budget.remaining(&request);
            if *remaining == 0 || !self.make_room(&mut subscriptions[index + 1..]) {
                turned_away.get_or_insert(index);
                continue;
            }
            *remaining -= 1;
            subscriptions[index].1 = match source.sample(&request) {
                Ok(answer) => ColumnSample::Answered(self.share(request, answer)),
                Err(error) => ColumnSample::Failed(error),
            };
        }
        self.cursor = (start + turned_away.unwrap_or(0)) % subscriptions.len();
    }

    /// The answer some holder of an equal request already has, when it is still current.
    fn current_answer(
        &self,
        request: &ColumnRequest,
        source: &mut impl ColumnSource,
    ) -> Option<Arc<SharedAnswer>> {
        self.answers
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|shared| shared.request == *request)
            .find(|shared| source.check(request, Some(&shared.answer)) == ColumnCheck::Current)
    }

    fn share(&mut self, request: ColumnRequest, answer: ColumnAnswer) -> Arc<SharedAnswer> {
        let shared = Arc::new(SharedAnswer::new(request, answer));
        self.answers.push(Arc::downgrade(&shared));
        shared
    }

    /// Lowered bytes of every answer still held.
    fn retained_bytes(&mut self) -> usize {
        self.answers.retain(|answer| answer.strong_count() > 0);
        self.answers
            .iter()
            .filter_map(Weak::upgrade)
            .map(|shared| shared.bytes)
            .sum()
    }

    /// Whether one more answer of any size fits the retained bytes, after evicting as many
    /// samples of `later` subscriptions as that takes, last in turn first. An evicted one
    /// reads as pending until its next turn.
    fn make_room(&mut self, later: &mut [&mut Subscription]) -> bool {
        let mut evictable = later
            .iter_mut()
            .rev()
            .map(|subscription| &mut subscription.1)
            .filter(|sample| matches!(sample, ColumnSample::Answered(shared) if shared.bytes > 0));
        while self.retained_bytes() + mod_api::MAX_TERRAIN_COLUMN_BYTES
            > mod_api::MAX_TERRAIN_RETAINED_COLUMN_BYTES
        {
            match evictable.next() {
                Some(sample) => *sample = ColumnSample::Pending,
                None => return false,
            }
        }
        true
    }
}

/// The latest outcome for one subscription.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ColumnSample {
    Pending,
    Answered(Arc<SharedAnswer>),
    Failed(TerrainReadError),
}

impl ColumnSample {
    fn answer(&self) -> Option<&ColumnAnswer> {
        match self {
            Self::Answered(shared) => Some(&shared.answer),
            Self::Pending | Self::Failed(_) => None,
        }
    }
}

/// The column subscriptions of one mod.
#[derive(Debug, Default)]
pub(crate) struct ColumnSubscriptions {
    /// Requests the last executed callback made, with their latest samples.
    pub committed: Vec<Subscription>,
    /// Requests this callback has made so far.
    pub pending: Vec<ColumnRequest>,
    /// Lowered bytes of the columns this callback has received.
    delivered: usize,
}

impl ColumnSubscriptions {
    /// Freezes the samples for a callback that has not requested anything yet.
    pub fn transaction(&self) -> Self {
        Self {
            committed: self.committed.clone(),
            ..Default::default()
        }
    }

    /// Drops an unpublished callback's requests and restores its delivery budget.
    pub fn begin_frame(&mut self) {
        self.pending.clear();
        self.delivered = 0;
    }

    /// Replaces the subscriptions with this callback's requests, keeping their samples.
    pub fn commit(&mut self) {
        let mut previous = std::mem::take(&mut self.committed);
        for request in self.pending.drain(..) {
            let sample = previous
                .iter()
                .position(|(candidate, _)| *candidate == request)
                .map_or(ColumnSample::Pending, |index| previous.swap_remove(index).1);
            self.committed.push((request, sample));
        }
    }

    /// The latest answer to `request` in the session and dimension `scope`; none while it is
    /// pending.
    pub fn answer(
        &self,
        request: &ColumnRequest,
        scope: (u64, i32),
    ) -> Result<Option<Arc<SharedAnswer>>, TerrainReadError> {
        let sample = self
            .committed
            .iter()
            .find(|(candidate, _)| candidate == request)
            .map(|(_, sample)| sample);
        match sample {
            Some(ColumnSample::Failed(error)) => Err(*error),
            Some(ColumnSample::Answered(shared)) if shared.answer.scope() == scope => {
                Ok(Some(Arc::clone(shared)))
            }
            _ => Ok(None),
        }
    }

    /// Spends `bytes` of the `MAX_TERRAIN_COLUMN_BYTES` of columns one callback may receive, so
    /// repeated reads cannot copy a large column over and over.
    pub fn deliver(&mut self, bytes: usize) -> Result<(), TerrainReadError> {
        let delivered = self.delivered + bytes;
        if delivered > mod_api::MAX_TERRAIN_COLUMN_BYTES {
            return Err(TerrainReadError::BudgetExhausted);
        }
        self.delivered = delivered;
        Ok(())
    }
}

/// The most bytes `state` occupies in guest memory once lowered. UTF-16 takes two bytes for
/// each UTF-8 byte of an ASCII name, and no string encoding takes more.
pub fn terrain_state_bytes(state: &TerrainColumnState) -> usize {
    let names = [&state.identifier, &state.canonical_state]
        .into_iter()
        .flatten()
        .map(|name| 2 * name.len())
        .sum::<usize>();
    TerrainColumnState::SIZE32 + names
}

/// The most bytes `column` occupies in guest memory once lowered, excluding alignment padding.
fn column_bytes(column: &TerrainColumn) -> usize {
    fn storage(storage: &TerrainPackedStorage) -> usize {
        list_bytes(&storage.words) + list_bytes(&storage.palette)
    }
    let layers = column
        .sections
        .iter()
        .map(|section| {
            list_bytes(&section.layers) + section.layers.iter().map(storage).sum::<usize>()
        })
        .sum::<usize>();
    let biomes = column
        .biomes
        .iter()
        .map(|biomes| storage(&biomes.storage))
        .sum::<usize>();
    TerrainColumn::SIZE32
        + list_bytes(&column.sections)
        + layers
        + column.states.iter().map(terrain_state_bytes).sum::<usize>()
        + list_bytes(&column.biomes)
        + biomes
        + list_bytes(&column.block_entities)
        + list_bytes(&column.block_entity_nbt)
}

#[cfg(test)]
mod tests;
