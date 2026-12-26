use super::*;
use crate::TerrainColumnParts;

fn area(min: i32, max: i32) -> ColumnRequest {
    ColumnRequest::List(TerrainColumnArea {
        min_x: min,
        min_z: 0,
        max_x: max,
        max_z: 1,
    })
}

fn read(x: i32) -> ColumnRequest {
    ColumnRequest::Read(TerrainColumnQuery {
        x,
        z: 0,
        parts: TerrainColumnParts::BLOCK_ENTITIES,
        min_section: i32::MIN,
        max_section: i32::MAX,
        first_state: 0,
        first_block_entity: 0,
    })
}

/// A column holding `bytes` of block-entity NBT.
fn column(revision: u64, bytes: usize) -> TerrainColumn {
    TerrainColumn {
        stamp: TerrainStamp {
            session: 1,
            dimension: 0,
            registry: 0,
            revision,
        },
        x: 0,
        z: 0,
        complete: true,
        sections: vec![],
        state_count: 0,
        states: vec![],
        biomes: vec![],
        block_entity_count: 0,
        block_entities: vec![],
        block_entity_nbt: vec![0; bytes],
    }
}

/// The most NBT a column fits beside its own record.
const LARGEST: usize = mod_api::MAX_TERRAIN_COLUMN_BYTES - TerrainColumn::SIZE32;

/// Columns of one size that all change together.
struct World {
    revision: u64,
    bytes: usize,
    sampled: usize,
}

impl World {
    fn new(bytes: usize) -> Self {
        Self {
            revision: 1,
            bytes,
            sampled: 0,
        }
    }
}

impl ColumnSource for World {
    fn check(&mut self, _: &ColumnRequest, retained: Option<&ColumnAnswer>) -> ColumnCheck {
        match retained {
            Some(
                ColumnAnswer::Column(TerrainColumn { stamp, .. }) | ColumnAnswer::TooLarge(stamp),
            ) if stamp.revision == self.revision => ColumnCheck::Current,
            _ => ColumnCheck::Stale,
        }
    }

    fn sample(&mut self, _: &ColumnRequest) -> Result<ColumnAnswer, TerrainReadError> {
        self.sampled += 1;
        Ok(ColumnAnswer::Column(column(self.revision, self.bytes)))
    }
}

fn subscriptions(requests: impl IntoIterator<Item = ColumnRequest>) -> Vec<Subscription> {
    requests
        .into_iter()
        .map(|request| (request, ColumnSample::Pending))
        .collect()
}

/// Runs one frame of the client's sampling.
fn frame(scheduler: &mut ColumnScheduler, subscriptions: &mut [Subscription], world: &mut World) {
    let mut subscriptions: Vec<_> = subscriptions.iter_mut().collect();
    scheduler.refresh_all(&mut subscriptions, ColumnBudget::FRAME, world);
}

fn answered(subscription: &Subscription) -> Option<&Arc<SharedAnswer>> {
    match &subscription.1 {
        ColumnSample::Answered(shared) => Some(shared),
        _ => None,
    }
}

#[test]
fn listed_areas_are_bounded_rectangles_without_overflow() {
    let extent = i32::from(mod_api::MAX_TERRAIN_COLUMN_EXTENT);
    assert!(area(-1, 1).is_valid());
    assert!(area(-extent, 0).is_valid());
    assert!(!area(-extent, 1).is_valid());
    assert!(!area(1, 1).is_valid());
    assert!(!area(2, 1).is_valid());
    assert!(!area(i32::MIN, i32::MAX).is_valid());
}

#[test]
fn commits_replace_subscriptions_and_keep_their_samples() {
    let requests = [area(0, 1), area(1, 2)];
    let mut columns = ColumnSubscriptions {
        pending: requests.to_vec(),
        ..Default::default()
    };
    columns.commit();
    columns.committed[0].1 = ColumnSample::Failed(TerrainReadError::Unavailable);
    assert_eq!(columns.answer(&requests[1], (1, 0)), Ok(None));
    assert_eq!(
        columns.answer(&requests[0], (1, 0)),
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

/// Every reader is served, though all of them together want far more than may be retained.
#[test]
fn all_mods_together_retain_bounded_bytes_and_every_read_gets_its_turn() {
    let mut scheduler = ColumnScheduler::default();
    let mut world = World::new(LARGEST);
    let mut held = subscriptions((0..32).map(read));
    let mut served = std::collections::BTreeSet::new();
    for _ in 0..held.len() {
        let before = world.sampled;
        frame(&mut scheduler, &mut held, &mut world);
        assert!(world.sampled - before <= mod_api::MAX_TERRAIN_FRAME_COLUMNS);
        let retained: usize = held.iter().filter_map(answered).map(|a| a.bytes).sum();
        assert_eq!(scheduler.retained_bytes(), retained);
        assert!(retained <= mod_api::MAX_TERRAIN_RETAINED_COLUMN_BYTES);
        served.extend((0..held.len()).filter(|index| answered(&held[*index]).is_some()));
    }
    assert_eq!(served.len(), held.len());
}

/// Equal requests of any number of mods cost one sample and one copy, also after a change.
#[test]
fn equal_requests_share_one_answer() {
    let mut scheduler = ColumnScheduler::default();
    let mut world = World::new(LARGEST);
    let mut held = subscriptions([read(0); 8]);
    for sampled in 1..=3 {
        frame(&mut scheduler, &mut held, &mut world);
        assert_eq!(world.sampled, sampled);
        let first = answered(&held[0]).expect("the column was sampled");
        assert!(
            held.iter()
                .all(|other| answered(other).is_some_and(|other| Arc::ptr_eq(first, other)))
        );
        assert_eq!(first.bytes, mod_api::MAX_TERRAIN_COLUMN_BYTES);
        assert_eq!(scheduler.retained_bytes(), first.bytes);
        world.revision += 1;
    }
}

/// Answers a suspended callback froze keep counting after their subscriptions are gone.
#[test]
fn answers_frozen_by_suspended_callbacks_count_until_released() {
    let mut scheduler = ColumnScheduler::default();
    let mut world = World::new(LARGEST);
    let largest = mod_api::MAX_TERRAIN_RETAINED_COLUMN_BYTES / mod_api::MAX_TERRAIN_COLUMN_BYTES;
    let mut columns = ColumnSubscriptions {
        committed: subscriptions((0..largest as i32).map(read)),
        ..Default::default()
    };
    for _ in 0..largest {
        frame(&mut scheduler, &mut columns.committed, &mut world);
    }
    let frozen = columns.transaction();
    assert!(frozen.committed.iter().all(|held| answered(held).is_some()));

    world.revision += 1;
    frame(&mut scheduler, &mut columns.committed, &mut world);
    assert!(
        columns
            .committed
            .iter()
            .all(|held| answered(held).is_none())
    );
    assert_eq!(
        scheduler.retained_bytes(),
        mod_api::MAX_TERRAIN_RETAINED_COLUMN_BYTES
    );
    drop(frozen);
    frame(&mut scheduler, &mut columns.committed, &mut world);
    assert!(
        columns
            .committed
            .iter()
            .any(|held| answered(held).is_some())
    );
}

/// An oversized column keeps only its stamp, and is not sampled again until it changes.
#[test]
fn a_column_above_the_limit_retains_nothing() {
    let mut scheduler = ColumnScheduler::default();
    let mut world = World::new(LARGEST + 1);
    let mut held = subscriptions([read(0)]);
    for _ in 0..2 {
        frame(&mut scheduler, &mut held, &mut world);
        let answer = answered(&held[0]).expect("the column was sampled");
        assert_eq!(
            answer.answer,
            ColumnAnswer::TooLarge(column(world.revision, 0).stamp)
        );
        assert_eq!((answer.bytes, world.sampled), (0, 1));
    }
}

/// No component string encoding lowers a name to more bytes than are counted for it.
#[test]
fn state_names_count_at_their_widest_encoding() {
    for name in ["minecraft:stone", "é", "鉱石", "😀", ""] {
        let state = |identifier: Option<String>, canonical_state: Option<String>| {
            terrain_state_bytes(&TerrainColumnState {
                runtime_id: 0,
                identifier,
                canonical_state,
            })
        };
        let widest = name.len().max(2 * name.encode_utf16().count());
        let record = state(None, None);
        assert_eq!(record, TerrainColumnState::SIZE32);
        assert!(state(Some(name.into()), None) >= record + widest);
        assert!(state(None, Some(name.into())) >= record + widest);
    }
    let names = TerrainColumnState {
        runtime_id: 0,
        identifier: None,
        canonical_state: Some("x".repeat(mod_api::MAX_TERRAIN_COLUMN_BYTES / 2)),
    };
    let named = TerrainColumn {
        states: vec![names],
        ..column(1, 0)
    };
    let shared = SharedAnswer::new(read(0), ColumnAnswer::Column(named));
    assert_eq!(shared.answer, ColumnAnswer::TooLarge(column(1, 0).stamp));
}
