//! `terrain.list-columns` and `terrain.read-column` subscriptions, answered by the client from
//! the columns it holds.
use std::sync::Arc;

use wasmtime::component::ComponentType;

use crate::{
    TerrainColumn, TerrainColumnArea, TerrainColumnList, TerrainColumnQuery, TerrainPackedStorage,
    TerrainReadError, TerrainStamp,
};

/// One column subscription.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ColumnRequest {
    List(TerrainColumnArea),
    Read(TerrainColumnQuery),
}

/// One answered subscription, shared with suspended callbacks instead of copied.
#[derive(Debug, Clone, PartialEq)]
pub enum ColumnAnswer {
    List(Arc<ListedColumns>),
    Column(Arc<TerrainColumn>),
    /// The column at this stamp exceeds `MAX_TERRAIN_COLUMN_BYTES`. Remembering the stamp keeps
    /// the client from copying the same contents again.
    TooLarge(TerrainStamp),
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
}

/// Round-robin sampling of every mod's column subscriptions. The cursor persists across
/// frames, so the first subscription the budget turned away is sampled first next frame.
#[derive(Default)]
pub struct ColumnScheduler {
    cursor: usize,
}

impl ColumnScheduler {
    /// Refreshes each terrain-authorized host's subscriptions before this frame's callbacks,
    /// sampling stale ones within `budget`.
    pub fn refresh(
        &mut self,
        hosts: &mut [&mut crate::ModHost],
        mut budget: ColumnBudget,
        source: &mut impl ColumnSource,
    ) {
        let mut entries: Vec<&mut (ColumnRequest, ColumnSample)> = hosts
            .iter_mut()
            .filter(|host| host.is_active() && host.grants().terrain)
            .flat_map(|host| host.instance.column_subscriptions())
            .collect();
        if entries.is_empty() {
            return;
        }
        let count = entries.len();
        let start = self.cursor % count;
        let mut turned_away = None;
        for entry in (0..count).map(|offset| (start + offset) % count) {
            let (request, sample) = &mut *entries[entry];
            let remaining = match request {
                ColumnRequest::List(_) => &mut budget.lists,
                ColumnRequest::Read(_) => &mut budget.reads,
            };
            let retained = match sample {
                ColumnSample::Answered(answer) => Some(&*answer),
                _ => None,
            };
            match source.check(request, retained) {
                ColumnCheck::Current => {}
                ColumnCheck::Failed(error) => *sample = ColumnSample::Failed(error),
                ColumnCheck::Stale if *remaining > 0 => {
                    *remaining -= 1;
                    *sample = match source.sample(request) {
                        Ok(ColumnAnswer::Column(column))
                            if terrain_column_bytes(&column)
                                > mod_api::MAX_TERRAIN_COLUMN_BYTES =>
                        {
                            ColumnSample::Answered(ColumnAnswer::TooLarge(column.stamp))
                        }
                        Ok(answer) => ColumnSample::Answered(answer),
                        Err(error) => ColumnSample::Failed(error),
                    };
                }
                ColumnCheck::Stale => {
                    turned_away.get_or_insert(entry);
                    *sample = ColumnSample::Pending;
                }
            }
        }
        self.cursor = turned_away.unwrap_or(start);
    }
}

/// The latest outcome for one subscription.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ColumnSample {
    Pending,
    Answered(ColumnAnswer),
    Failed(TerrainReadError),
}

/// The column subscriptions of one mod.
#[derive(Debug, Clone, Default)]
pub(crate) struct ColumnSubscriptions {
    /// Requests the last executed callback made, with their latest samples.
    pub committed: Vec<(ColumnRequest, ColumnSample)>,
    /// Requests this callback has made so far.
    pub pending: Vec<ColumnRequest>,
}

impl ColumnSubscriptions {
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

    /// The latest sample of `request`; pending until the client first samples it.
    pub fn sample(&self, request: &ColumnRequest) -> Result<&ColumnSample, TerrainReadError> {
        let sample = self
            .committed
            .iter()
            .find(|(candidate, _)| candidate == request)
            .map_or(&ColumnSample::Pending, |(_, sample)| sample);
        match sample {
            ColumnSample::Failed(error) => Err(*error),
            ColumnSample::Answered(ColumnAnswer::TooLarge(_)) => {
                Err(TerrainReadError::LimitExceeded)
            }
            sample => Ok(sample),
        }
    }
}

/// Whether `area` is a non-empty rectangle within `MAX_TERRAIN_COLUMN_EXTENT` on each axis.
pub(crate) fn column_area_valid(area: &TerrainColumnArea) -> bool {
    [(area.min_x, area.max_x), (area.min_z, area.max_z)]
        .into_iter()
        .all(|(min, max)| {
            (1..=i64::from(mod_api::MAX_TERRAIN_COLUMN_EXTENT))
                .contains(&(i64::from(max) - i64::from(min)))
        })
}

/// Bytes `column` occupies in guest memory once lowered, excluding alignment padding.
pub fn terrain_column_bytes(column: &TerrainColumn) -> usize {
    fn list<T: ComponentType>(items: &[T]) -> usize {
        items.len() * T::SIZE32
    }
    fn storage(storage: &TerrainPackedStorage) -> usize {
        list(&storage.words) + list(&storage.palette)
    }
    let sections = column
        .sections
        .iter()
        .map(|section| list(&section.layers) + section.layers.iter().map(storage).sum::<usize>())
        .sum::<usize>();
    let biomes = column
        .biomes
        .iter()
        .map(|biomes| storage(&biomes.storage))
        .sum::<usize>();
    let strings = column
        .states
        .iter()
        .flat_map(|state| [&state.identifier, &state.canonical_state])
        .map(|value| value.as_ref().map_or(0, String::len))
        .sum::<usize>();
    TerrainColumn::SIZE32
        + list(&column.sections)
        + list(&column.states)
        + list(&column.biomes)
        + list(&column.block_entities)
        + list(&column.block_entity_nbt)
        + sections
        + biomes
        + strings
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(min: i32, max: i32) -> TerrainColumnArea {
        TerrainColumnArea {
            min_x: min,
            min_z: 0,
            max_x: max,
            max_z: 1,
        }
    }

    #[test]
    fn areas_are_bounded_rectangles_without_overflow() {
        let extent = i32::from(mod_api::MAX_TERRAIN_COLUMN_EXTENT);
        assert!(column_area_valid(&area(-1, 1)));
        assert!(column_area_valid(&area(-extent, 0)));
        assert!(!column_area_valid(&area(-extent, 1)));
        assert!(!column_area_valid(&area(1, 1)));
        assert!(!column_area_valid(&area(2, 1)));
        assert!(!column_area_valid(&area(i32::MIN, i32::MAX)));
    }

    #[test]
    fn commits_replace_subscriptions_and_keep_their_samples() {
        let requests = [
            ColumnRequest::List(area(0, 1)),
            ColumnRequest::List(area(1, 2)),
        ];
        let mut columns = ColumnSubscriptions {
            pending: requests.to_vec(),
            ..Default::default()
        };
        columns.commit();
        columns.committed[0].1 = ColumnSample::Failed(TerrainReadError::Unavailable);
        assert_eq!(columns.sample(&requests[1]), Ok(&ColumnSample::Pending));
        assert_eq!(
            columns.sample(&requests[0]),
            Err(TerrainReadError::Unavailable)
        );

        columns.pending = vec![requests[0]];
        columns.commit();
        assert_eq!(
            columns.committed,
            [(
                requests[0],
                ColumnSample::Failed(TerrainReadError::Unavailable)
            )]
        );
        columns.commit();
        assert!(columns.committed.is_empty());
    }
}
