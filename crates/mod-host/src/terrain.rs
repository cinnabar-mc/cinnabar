//! Transactional, bounded terrain requests and their retained samples.
use std::{collections::HashMap, sync::Arc};

use wasmtime::component::ComponentType;

use crate::{
    TerrainBlockState, TerrainLightChannels, TerrainLightQuery, TerrainLightRegion, TerrainQuery,
    TerrainReadError, TerrainRegion, TerrainShapeBinding, TerrainStamp,
    terrain_columns::ColumnSubscriptions,
};

/// Independently renewed requests sharing one cell and subscription budget.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TerrainRequest {
    Blocks(TerrainQuery),
    Light(TerrainLightQuery),
}

/// The data retained for a single request across callbacks.
#[derive(Debug, Clone, PartialEq)]
pub enum TerrainSample {
    Blocks(TerrainRegion),
    Light(TerrainLightRegion),
}

impl TerrainSample {
    /// Identifies the sample independently of which channels it carries.
    pub fn stamp(&self) -> TerrainStamp {
        match self {
            Self::Blocks(region) => region.stamp,
            Self::Light(region) => region.stamp,
        }
    }

    /// Counts only the lists and record delivered by this import.
    fn bytes(&self) -> usize {
        match self {
            Self::Blocks(region) => terrain_region_bytes(region),
            Self::Light(region) => {
                TerrainLightRegion::SIZE32
                    + list_bytes(&region.chunks)
                    + list_bytes(&region.sky_light)
                    + list_bytes(&region.block_light)
            }
        }
    }
}

/// How the client refreshes one subscription this frame.
#[derive(Debug, Clone, PartialEq)]
pub enum TerrainRefresh {
    /// The retained region is still current.
    Keep,
    /// A new sample; the host assigns its stamp revision.
    Replace(Arc<TerrainSample>),
    /// No current sample this frame, because the frame's sampling budget is spent.
    Pending,
    Failed(TerrainReadError),
}

/// Whether a subscription's retained region still matches the client's world.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerrainCheck {
    Current,
    /// Needs a new sample covering `cells` blocks.
    Stale {
        cells: usize,
    },
    Failed(TerrainReadError),
}

/// The client's world, as terrain subscriptions see it.
pub trait TerrainSource {
    /// Compares a retained region with the world without sampling.
    fn check(&mut self, query: &TerrainRequest, retained: Option<&TerrainSample>) -> TerrainCheck;
    /// Samples a stale subscription; returns `Replace` or `Failed`.
    fn sample(&mut self, query: &TerrainRequest) -> TerrainRefresh;
}

/// Round-robin sampling of every mod's subscriptions under one per-frame cell budget.
/// The cursor persists across frames, so the first subscription the budget turned away
/// is sampled first next frame.
#[derive(Default)]
pub struct TerrainScheduler {
    cursor: usize,
}

impl TerrainScheduler {
    /// Refreshes each terrain-authorized host's subscriptions before this frame's callbacks.
    pub fn refresh(
        &mut self,
        hosts: &mut [&mut crate::ModHost],
        budget: usize,
        source: &mut impl TerrainSource,
    ) {
        let entries: Vec<(usize, usize)> = hosts
            .iter()
            .enumerate()
            .filter(|(_, host)| host.is_active() && host.grants().terrain)
            .flat_map(|(host, value)| {
                (0..value.instance.terrain_subscriptions()).map(move |index| (host, index))
            })
            .collect();
        if entries.is_empty() {
            return;
        }
        let start = self.cursor % entries.len();
        let (mut remaining, mut turned_away) = (budget, None);
        for offset in 0..entries.len() {
            let entry = (start + offset) % entries.len();
            let (host, index) = entries[entry];
            hosts[host]
                .instance
                .refresh_terrain(index, |query, retained| {
                    match source.check(query, retained) {
                        TerrainCheck::Current => TerrainRefresh::Keep,
                        TerrainCheck::Failed(error) => TerrainRefresh::Failed(error),
                        TerrainCheck::Stale { cells }
                            if turned_away.is_none() && cells <= remaining =>
                        {
                            remaining -= cells;
                            source.sample(query)
                        }
                        TerrainCheck::Stale { .. } => {
                            turned_away.get_or_insert(entry);
                            TerrainRefresh::Pending
                        }
                    }
                });
        }
        self.cursor = turned_away.unwrap_or(start);
    }
}

/// The latest outcome for one subscription.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum SubscriptionState {
    Pending,
    Ready(Arc<TerrainSample>),
    Failed(TerrainReadError),
}

#[derive(Default)]
pub(crate) struct TerrainState {
    /// Queries the last executed callback read, with their latest samples. Deferred or skipped
    /// callbacks leave them untouched.
    pub subscriptions: Vec<(TerrainRequest, SubscriptionState)>,
    pub pending_queries: Vec<TerrainRequest>,
    /// Block searches the last executed callback made, with their latest answers.
    pub searches: Vec<(crate::BlockSearch, crate::block_search::SearchSample)>,
    pub pending_searches: Vec<crate::BlockSearch>,
    pub columns: ColumnSubscriptions,
    pub changes: crate::terrain_changes::Changes,
    pub calls: usize,
    /// The open local world's blocks, held only while a running guest is granted them.
    pub local: Option<Arc<dyn mod_api::local_terrain::Source>>,
    revision: u64,
}
impl TerrainState {
    /// Freezes import reads and starts empty writes without copying committed output ownership.
    pub(super) fn transaction(&self) -> Self {
        Self {
            subscriptions: self.subscriptions.clone(),
            pending_queries: Vec::new(),
            searches: self.searches.clone(),
            pending_searches: Vec::new(),
            changes: self.changes.transaction(),
            columns: self.columns.transaction(),
            calls: 0,
            local: self.local.clone(),
            revision: 0,
        }
    }

    /// Reconciles callback subscriptions with the latest host samples at publication.
    pub(crate) fn accept(&mut self, transaction: Self) {
        self.pending_queries = transaction.pending_queries;
        self.pending_searches = transaction.pending_searches;
        self.changes.pending = transaction.changes.pending;
        self.columns.pending = transaction.columns.pending;
    }

    /// Discards world samples while keeping stamps unique for the surviving guest.
    pub fn clear_world(&mut self) {
        *self = Self {
            revision: self.revision,
            ..Default::default()
        };
    }

    pub fn begin_frame(&mut self) {
        self.pending_queries.clear();
        self.pending_searches.clear();
        self.changes.pending.clear();
        self.columns.begin_frame();
        self.calls = 0;
    }
    /// Whether this callback already makes the most subscriptions of every kind together.
    pub fn subscriptions_full(&self) -> bool {
        self.pending_queries.len()
            + self.pending_searches.len()
            + self.columns.pending.len()
            + self.changes.pending.len()
            >= mod_api::MAX_TERRAIN_QUERIES
    }
    /// Replaces the subscriptions with this callback's reads, keeping their samples.
    pub fn commit(&mut self) {
        let mut previous = std::mem::take(&mut self.subscriptions);
        for query in self.pending_queries.drain(..) {
            let sample = previous
                .iter()
                .position(|(candidate, _)| *candidate == query)
                .map_or(SubscriptionState::Pending, |index| {
                    previous.swap_remove(index).1
                });
            self.subscriptions.push((query, sample));
        }
        let mut previous = std::mem::take(&mut self.searches);
        for search in self.pending_searches.drain(..) {
            let sample = previous
                .iter()
                .position(|(candidate, _)| *candidate == search)
                .and_then(|index| previous.swap_remove(index).1);
            self.searches.push((search, sample));
        }
        self.changes.commit();
        self.columns.commit();
    }
    /// Refreshes subscription `index` through `refresh`.
    pub fn refresh(
        &mut self,
        index: usize,
        refresh: impl FnOnce(&TerrainRequest, Option<&TerrainSample>) -> TerrainRefresh,
    ) {
        let (query, sample) = &mut self.subscriptions[index];
        let region = match sample {
            SubscriptionState::Ready(region) => Some(&**region),
            _ => None,
        };
        *sample = match refresh(query, region) {
            TerrainRefresh::Keep => return,
            TerrainRefresh::Replace(region)
                if region.bytes() > mod_api::MAX_TERRAIN_RESPONSE_BYTES =>
            {
                SubscriptionState::Failed(TerrainReadError::LimitExceeded)
            }
            TerrainRefresh::Replace(mut region) => {
                self.revision += 1;
                let stamp = match Arc::make_mut(&mut region) {
                    TerrainSample::Blocks(blocks) => &mut blocks.stamp,
                    TerrainSample::Light(light) => &mut light.stamp,
                };
                stamp.revision = self.revision;
                SubscriptionState::Ready(region)
            }
            TerrainRefresh::Pending => SubscriptionState::Pending,
            TerrainRefresh::Failed(error) => SubscriptionState::Failed(error),
        };
    }
}

/// Bytes the elements of `items` occupy in a guest list, without what they point to.
pub(crate) fn list_bytes<T: ComponentType>(items: &[T]) -> usize {
    items.len() * T::SIZE32
}

/// Bytes `region` occupies in guest memory once lowered, excluding alignment padding.
pub fn terrain_region_bytes(region: &TerrainRegion) -> usize {
    let strings = region
        .palette
        .iter()
        .map(|state| {
            state.identifier.as_ref().map_or(0, String::len)
                + state.canonical_state.as_ref().map_or(0, String::len)
                + list_bytes(&state.tags)
                + state.tags.iter().map(String::len).sum::<usize>()
        })
        .sum::<usize>();
    TerrainRegion::SIZE32
        + list_bytes(&region.chunks)
        + list_bytes(&region.loaded)
        + list_bytes(&region.states)
        + list_bytes(&region.palette)
        + list_bytes(&region.shape_offsets)
        + list_bytes(&region.shape_boxes)
        + list_bytes(&region.overrides)
        + strings
}

/// Returns the query's extent per axis when it is well formed and near `position`.
pub fn terrain_query_size(
    query: &TerrainRequest,
    position: [f32; 3],
) -> Result<[u8; 3], TerrainReadError> {
    let (min, max) = match query {
        TerrainRequest::Blocks(query) => (query.min, query.max),
        TerrainRequest::Light(query) => {
            if query.channels == TerrainLightChannels::empty() {
                return Err(TerrainReadError::InvalidQuery);
            }
            (query.min, query.max)
        }
    };
    box_size(min, max, position, mod_api::MAX_TERRAIN_EXTENT)
}

/// Check both included corners against the player's feet and the read's own extent.
pub(crate) fn box_size(
    min: crate::TerrainPosition,
    max: crate::TerrainPosition,
    position: [f32; 3],
    max_extent: u8,
) -> Result<[u8; 3], TerrainReadError> {
    let min = [min.x, min.y, min.z];
    let max = [max.x, max.y, max.z];
    let mut size = [0; 3];
    for axis in 0..3 {
        let extent = i64::from(max[axis]) - i64::from(min[axis]);
        if !(1..=i64::from(max_extent)).contains(&extent) {
            return Err(TerrainReadError::InvalidQuery);
        }
        size[axis] = extent as u8;
    }
    for axis in 0..3 {
        if !position[axis].is_finite() {
            return Err(TerrainReadError::OutOfRange);
        }
        let center = position[axis].floor() as i64;
        if (i64::from(min[axis]) - center).abs() > mod_api::MAX_TERRAIN_DISTANCE
            || (i64::from(max[axis]) - 1 - center).abs() > mod_api::MAX_TERRAIN_DISTANCE
        {
            return Err(TerrainReadError::OutOfRange);
        }
    }
    Ok(size)
}

/// Registry metadata of one runtime ID, as the client's block registry reports it.
pub trait TerrainMetadata {
    fn identifier(&self, runtime_id: u32) -> Option<&str>;
    fn canonical_state(&self, runtime_id: u32) -> Option<&str>;
    fn tags(&self, runtime_id: u32) -> &[Arc<str>];
}

/// Block metadata copied once per registry generation and runtime ID; bounded in size.
#[derive(Default)]
pub struct TerrainDescriptors {
    generation: u64,
    entries: HashMap<u32, (TerrainBlockState, usize)>,
}

impl TerrainDescriptors {
    /// Entries retained before the cache starts over.
    const CAPACITY: usize = 8192;

    /// Returns `runtime_id`'s metadata without physics or geometry, and its string bytes.
    pub fn describe(
        &mut self,
        generation: u64,
        runtime_id: u32,
        metadata: &impl TerrainMetadata,
    ) -> (&TerrainBlockState, usize) {
        if generation != self.generation || self.entries.len() == Self::CAPACITY {
            self.generation = generation;
            self.entries.clear();
        }
        let entry = self.entries.entry(runtime_id).or_insert_with(|| {
            let identifier = metadata.identifier(runtime_id).map(str::to_owned);
            let canonical_state = metadata.canonical_state(runtime_id).map(str::to_owned);
            let tags: Vec<String> = metadata
                .tags(runtime_id)
                .iter()
                .map(|tag| tag.to_string())
                .collect();
            let bytes = identifier.as_ref().map_or(0, String::len)
                + canonical_state.as_ref().map_or(0, String::len)
                + tags.iter().map(String::len).sum::<usize>();
            let state = TerrainBlockState {
                runtime_id,
                identifier,
                canonical_state,
                tags,
                physics: None,
                collision: TerrainShapeBinding::NotRequested,
                selection: TerrainShapeBinding::NotRequested,
            };
            (state, bytes)
        });
        (&entry.0, entry.1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{TerrainGeometry, TerrainPosition};
    fn query(min: i32, max: i32) -> TerrainRequest {
        TerrainRequest::Blocks(TerrainQuery {
            min: TerrainPosition { x: min, y: 0, z: 0 },
            max: TerrainPosition { x: max, y: 1, z: 1 },
            geometry: TerrainGeometry::empty(),
        })
    }
    fn region() -> TerrainRegion {
        TerrainRegion {
            stamp: TerrainStamp {
                session: 1,
                dimension: 0,
                registry: 0,
                revision: 0,
            },
            chunks: vec![],
            layer_count: 1,
            loaded: vec![],
            states: vec![],
            palette: vec![],
            shape_offsets: vec![],
            shape_boxes: vec![],
            overrides: vec![],
        }
    }

    /// Light reads charge both channels and all column dependencies to the response limit.
    #[test]
    fn light_sample_bytes_include_every_list() {
        let sample = TerrainSample::Light(TerrainLightRegion {
            stamp: region().stamp,
            chunks: vec![crate::TerrainLightColumn {
                terrain: crate::TerrainChunkRevision {
                    x: 0,
                    z: 0,
                    revision: None,
                },
                light: None,
            }],
            sky_light: vec![15; 8],
            block_light: vec![0; 8],
        });
        assert_eq!(
            sample.bytes(),
            TerrainLightRegion::SIZE32 + crate::TerrainLightColumn::SIZE32 + 16
        );
    }

    #[test]
    fn returning_to_a_dimension_cannot_reuse_an_old_terrain_stamp() {
        let mut terrain = TerrainState::default();
        terrain.pending_queries.push(query(0, 1));
        terrain.commit();
        terrain.refresh(0, |_, _| {
            TerrainRefresh::Replace(Arc::new(TerrainSample::Blocks(region())))
        });
        let SubscriptionState::Ready(previous) = &terrain.subscriptions[0].1 else {
            panic!("missing sample")
        };
        let previous = previous.stamp();
        terrain.clear_world();
        assert!(terrain.subscriptions.is_empty());
        terrain.pending_queries.push(query(0, 1));
        terrain.commit();
        terrain.refresh(0, |_, old| {
            assert!(old.is_none());
            TerrainRefresh::Replace(Arc::new(TerrainSample::Blocks(region())))
        });
        let SubscriptionState::Ready(next) = &terrain.subscriptions[0].1 else {
            panic!("missing sample")
        };
        assert_eq!(previous.session, next.stamp().session);
        assert_eq!(previous.dimension, next.stamp().dimension);
        assert_ne!(previous.revision, next.stamp().revision);
    }

    #[test]
    fn bounds_reject_overflow_empty_volume_distance_and_oversized_regions() {
        assert_eq!(terrain_query_size(&query(-1, 1), [0.; 3]), Ok([2, 1, 1]));
        assert_eq!(
            terrain_query_size(&query(1, 1), [0.; 3]),
            Err(TerrainReadError::InvalidQuery)
        );
        assert_eq!(
            terrain_query_size(&query(i32::MIN, i32::MAX), [0.; 3]),
            Err(TerrainReadError::InvalidQuery)
        );
        assert_eq!(
            terrain_query_size(&query(0, 17), [0.; 3]),
            Err(TerrainReadError::InvalidQuery)
        );
        assert_eq!(
            terrain_query_size(&query(129, 130), [0.; 3]),
            Err(TerrainReadError::OutOfRange)
        );
        assert_eq!(
            terrain_query_size(&query(0, 1), [f32::NAN; 3]),
            Err(TerrainReadError::OutOfRange)
        );
    }
    #[test]
    fn commits_replace_subscriptions_and_keep_their_samples() {
        let mut state = TerrainState {
            pending_queries: vec![query(0, 1), query(1, 2)],
            ..Default::default()
        };
        state.commit();
        state.refresh(0, |_, retained| {
            assert!(retained.is_none());
            TerrainRefresh::Replace(Arc::new(TerrainSample::Blocks(region())))
        });
        state.refresh(1, |_, _| TerrainRefresh::Pending);
        assert!(
            matches!(&state.subscriptions[0].1, SubscriptionState::Ready(region) if region.stamp().revision == 1)
        );
        state.refresh(0, |_, retained| {
            assert_eq!(retained.map(|region| region.stamp().revision), Some(1));
            TerrainRefresh::Keep
        });
        // A deferred callback commits nothing, so subscriptions and samples survive.
        state.begin_frame();
        assert_eq!(state.subscriptions.len(), 2);
        state.pending_queries = vec![query(0, 1)];
        state.commit();
        assert_eq!(state.subscriptions.len(), 1);
        assert!(matches!(
            &state.subscriptions[0].1,
            SubscriptionState::Ready(_)
        ));
        state.begin_frame();
        state.commit();
        assert!(state.subscriptions.is_empty());
    }
}
