use super::*;

/// A three-section column with independently budgeted physical publications.
struct Column {
    target: TerrainTarget,
    state: TerrainPublication,
    live: HashMap<SubChunkKey, u64>,
    keys: [SubChunkKey; 3],
    far_ready: bool,
}

impl Column {
    /// Starts with a complete near drawer and a resident far replacement underneath it.
    fn new() -> Self {
        let column = ChunkKey::new(0, 5, 0);
        let keys = std::array::from_fn(|y| SubChunkKey::from_chunk(column, y as i32));
        let live: HashMap<_, _> = keys.iter().map(|&key| (key, 1)).collect();
        let target = TerrainTarget {
            centre: ChunkKey::new(0, 0, 0),
            horizon: 32,
            near: std::sync::Arc::new(HashMap::from([(column, live.clone())])),
            retained: std::sync::Arc::new(keys.into_iter().collect()),
            empty_far: std::sync::Arc::new(HashSet::new()),
        };
        let mut value = Self {
            target,
            state: Default::default(),
            live,
            keys,
            far_ready: true,
        };
        value.frame();
        value
    }

    /// Publishes the frame and checks a real near allocation or the far drawer at every height.
    fn frame(&mut self) {
        let far_ready = self.far_ready;
        self.state.publish(&self.target, &self.live, |_| far_ready);
        let column = self.keys[0].chunk();
        let masked = self.state.near_columns().any(|key| key == column);
        for key in self.keys {
            let near_draw = self.state.draws_near(column) && self.live.contains_key(&key);
            let far_draw = self.far_ready && !masked;
            assert_eq!(
                usize::from(near_draw) + usize::from(far_draw),
                1,
                "one drawer for {key:?}; main acknowledgements do not participate"
            );
        }
    }

    /// Models a bounded actual render removal only after the preceding draw publication.
    fn remove_one(&mut self, key: SubChunkKey, retirement_room: bool) -> bool {
        if !retirement_room
            || self
                .state
                .near_columns()
                .any(|column| column == key.chunk())
        {
            return false;
        }
        self.live.remove(&key);
        self.state.withdraw(key, 2);
        true
    }

    /// Publishes a new main-world target independently of physical work or acknowledgement.
    fn request_near(&mut self, generation: u64) {
        Arc::make_mut(&mut self.target.near).insert(
            self.keys[0].chunk(),
            self.keys.iter().map(|&key| (key, generation)).collect(),
        );
    }
}

#[test]
fn outgoing_draw_switch_precedes_budget_split_removals_and_late_main_acknowledgements() {
    let mut column = Column::new();
    Arc::make_mut(&mut column.target.near).clear();
    // Main has requested withdrawal but render publication has not switched drawers yet.
    assert!(!column.remove_one(column.keys[0], true));
    column.frame();
    for key in column.keys {
        assert!(column.remove_one(key, true));
        column.frame();
        column.frame(); // Main has neither acknowledged nor extracted a new mask.
    }
    assert!(column.live.is_empty());
    column.frame();
}

#[test]
fn missing_far_replacement_and_retirement_backpressure_preserve_complete_draws() {
    let mut column = Column::new();
    column.far_ready = false;
    Arc::make_mut(&mut column.target.near).clear();
    for _ in 0..3 {
        column.frame();
        assert!(!column.remove_one(column.keys[0], true));
    }
    column.far_ready = true;
    column.frame();
    for key in column.keys {
        assert!(!column.remove_one(key, false));
        column.frame();
        assert!(column.remove_one(key, true));
        column.frame();
    }
}

#[test]
fn incoming_sections_wait_for_one_complete_render_publication_without_main_acknowledgements() {
    let mut column = Column::new();
    Arc::make_mut(&mut column.target.near).clear();
    column.frame();
    for key in column.keys {
        assert!(column.remove_one(key, true));
    }
    column.request_near(3);
    column.frame();
    for (index, key) in column.keys.into_iter().enumerate() {
        column.live.insert(key, 3);
        column.frame();
        assert_eq!(column.state.draws_near(key.chunk()), index == 2);
    }
}

#[test]
fn cancellation_before_or_after_draw_switch_keeps_a_drawer_during_replacement() {
    for switched in [false, true] {
        let mut column = Column::new();
        Arc::make_mut(&mut column.target.near).clear();
        if switched {
            column.frame();
            assert!(column.remove_one(column.keys[0], true));
        }
        column.request_near(3);
        column.frame();
        for key in column.keys {
            column.live.insert(key, 3);
            column.frame();
        }
        assert!(column.state.draws_near(column.keys[0].chunk()));
    }
}

#[test]
fn centre_and_radius_changes_keep_coverage_while_a_new_near_target_is_incomplete() {
    let mut column = Column::new();
    column.target.centre = column.keys[0].chunk();
    column.target.horizon = 2;
    Arc::make_mut(&mut column.target.near).clear();
    column.frame();
    column.target.centre = ChunkKey::new(0, 0, 0);
    column.target.horizon = 8;
    column.request_near(3);
    column.frame();
    for key in column.keys {
        column.live.insert(key, 3);
        column.frame();
    }
}

#[test]
fn stale_extracted_generations_cannot_re_admit_a_partly_removed_column() {
    let mut column = Column::new();
    Arc::make_mut(&mut column.target.near).clear();
    column.frame();
    assert!(column.remove_one(column.keys[0], true));
    column.request_near(1); // An older extraction must not resurrect the old drawer.
    column.frame();
    assert!(!column.state.draws_near(column.keys[0].chunk()));
    column.request_near(3);
    for key in column.keys {
        column.live.insert(key, 3);
    }
    column.frame();
}

#[test]
fn restoring_detail_before_maintenance_cannot_treat_withdrawals_as_empty_near_sections() {
    let mut column = Column::new();
    Arc::make_mut(&mut column.target.near).clear();
    column.frame();
    for key in column.keys {
        assert!(column.remove_one(key, true));
    }
    // The latest radius may request near detail before maintenance replaces old removal jobs.
    column.request_near(2);
    column.frame();
    assert!(!column.state.draws_near(column.keys[0].chunk()));
    column.request_near(3);
    for key in column.keys {
        column.live.insert(key, 3);
        column.frame();
    }
}

#[test]
fn newer_empty_receipts_wait_behind_old_live_geometry_without_being_discarded() {
    let mut column = Column::new();
    column.request_near(2);
    column.state.reset_draws();
    for key in column.keys {
        column.state.publish_empty(key, 2);
    }
    column.frame();
    assert!(!column.state.draws_near(column.keys[0].chunk()));
    column.live.clear();
    column.state.publish(&column.target, &column.live, |_| true);
    assert!(
        column
            .state
            .near_columns()
            .any(|key| key == column.keys[0].chunk())
    );
}

#[test]
fn empty_sections_and_session_replacement_use_current_publications_only() {
    let mut column = Column::new();
    Arc::make_mut(&mut column.target.near).clear();
    column.frame();
    for key in column.keys {
        assert!(column.remove_one(key, true));
    }
    column.request_near(3);
    for key in column.keys {
        column.state.publish_empty(key, 3);
        column.state.withdraw(key, 2);
    }
    column.state.publish(&column.target, &column.live, |_| true);
    assert!(
        column
            .state
            .near_columns()
            .any(|key| key == column.keys[0].chunk())
    );
    // Empty near sections are valid absence, so no visible section should be asserted here.
    column.state = TerrainPublication::default();
    column.state.publish(&column.target, &column.live, |_| true);
    assert!(
        !column
            .state
            .near_columns()
            .any(|key| key == column.keys[0].chunk())
    );
    column
        .live
        .extend(column.keys.into_iter().map(|key| (key, 3)));
    column.frame();
}

/// Decides both drawers from every live, required and empty section, as `[near, suppressed]`.
fn rebuild(
    near: &HashSet<ChunkKey>,
    receipts: &HashMap<SubChunkKey, u64>,
    target: &TerrainTarget,
    live: &HashMap<SubChunkKey, u64>,
    far: impl Fn(ChunkKey) -> bool,
) -> [HashSet<ChunkKey>; 2] {
    let actual = |key: &SubChunkKey| {
        let empty = receipts.get(key).filter(|_| target.retained.contains(key));
        live.get(key).or(empty).copied()
    };
    let columns: HashSet<ChunkKey> = live
        .keys()
        .map(|key| key.chunk())
        .chain(target.near.keys().copied())
        .collect();
    let (drawn, hidden): (HashSet<_>, HashSet<_>) = columns.into_iter().partition(|column| {
        let required = target.near.get(column).filter(|keys| !keys.is_empty());
        let meets = |test: fn(u64, u64) -> bool| {
            required.is_some_and(|keys| {
                keys.iter().all(|(key, generation)| {
                    actual(key).is_some_and(|actual| actual != 0 && test(actual, *generation))
                })
            })
        };
        target.contains(*column)
            && (meets(|actual, required| actual == required)
                || (near.contains(column) && meets(|actual, required| actual <= required))
                || !far(*column))
    });
    [drawn, hidden]
}

/// A publication told only which columns changed, checked against a whole rebuild every frame.
struct Twin {
    target: TerrainTarget,
    live: HashMap<SubChunkKey, u64>,
    receipts: HashMap<SubChunkKey, u64>,
    /// Sections whose receipts the state has not read yet.
    unread: HashSet<SubChunkKey>,
    far: HashSet<ChunkKey>,
    state: TerrainPublication,
    touched: HashSet<ChunkKey>,
    far_changed: bool,
    rebuilt_near: HashSet<ChunkKey>,
}

impl Twin {
    /// Starts with nothing resident around the origin column.
    fn new() -> Self {
        Self {
            target: TerrainTarget {
                centre: ChunkKey::new(0, 0, 0),
                horizon: 2,
                near: Default::default(),
                retained: Default::default(),
                empty_far: Default::default(),
            },
            live: HashMap::new(),
            receipts: HashMap::new(),
            unread: HashSet::new(),
            far: HashSet::new(),
            state: TerrainPublication::default(),
            touched: HashSet::new(),
            far_changed: false,
            rebuilt_near: HashSet::new(),
        }
    }

    /// Publishes a mesh, which supersedes an older empty receipt.
    fn upload(&mut self, key: SubChunkKey, generation: u64) {
        self.live.insert(key, generation);
        if self
            .receipts
            .get(&key)
            .is_some_and(|empty| *empty <= generation)
        {
            self.receipts.remove(&key);
            self.unread.insert(key);
        }
        self.touched.insert(key.chunk());
    }

    /// Stops drawing a mesh, optionally because the section became empty at `generation`.
    fn withdraw(&mut self, key: SubChunkKey, empty: Option<u64>) {
        self.live.remove(&key);
        self.touched.insert(key.chunk());
        if let Some(generation) = empty {
            self.receipts.insert(key, generation);
            self.unread.insert(key);
        }
    }

    /// Changes whether a far tile covers `column`.
    fn cover(&mut self, column: ChunkKey, covered: bool) {
        place(&mut self.far, column, covered);
        self.far_changed = true;
    }

    /// Requires `sections` of `column` at one generation; none hands the column to far terrain.
    fn require(&mut self, column: ChunkKey, sections: std::ops::Range<i32>, generation: u64) {
        let keys: HashMap<_, _> = sections
            .map(|y| (SubChunkKey::from_chunk(column, y), generation))
            .collect();
        let mut target = self.target.clone();
        Arc::make_mut(&mut target.retained).extend(keys.keys().copied());
        let near = Arc::make_mut(&mut target.near);
        if keys.is_empty() {
            near.remove(&column);
        } else {
            near.insert(column, keys);
        }
        self.frame(target);
    }

    /// Publishes a frame without a new target.
    fn settle(&mut self) {
        self.frame(self.target.clone());
    }

    /// Decides only the changed columns and compares both drawers with the whole rebuild.
    fn frame(&mut self, target: TerrainTarget) {
        let far = |column: ChunkKey| self.far.contains(&column);
        let mut columns = std::mem::take(&mut self.touched);
        let unread = std::mem::take(&mut self.unread).into_iter();
        let receipts = unread.map(|key| (key, self.receipts.get(&key).copied()));
        columns.extend(
            self.state
                .apply_empty(EmptyReceipts::Changed(receipts.collect())),
        );
        assert_eq!(self.state.empty, self.receipts);
        columns.extend(self.state.retargeted(&self.target, &target));
        if std::mem::take(&mut self.far_changed) {
            columns.extend(self.state.far_decided());
        }
        let live: HashMap<_, _> = self
            .live
            .iter()
            .filter(|(key, _)| columns.contains(&key.chunk()))
            .map(|(key, generation)| (*key, *generation))
            .collect();
        self.state.publish_columns(&target, &live, columns, far);
        let [near, suppressed] =
            rebuild(&self.rebuilt_near, &self.receipts, &target, &self.live, far);
        assert_eq!(self.state.near, near);
        assert_eq!(self.state.suppressed, suppressed);
        self.rebuilt_near = near;
        self.target = target;
    }
}

/// Edits, removals, height changes, far changes and view moves each reach every column they
/// affect, so no column is left without a drawer or with two.
#[test]
fn changed_columns_decide_like_a_whole_rebuild() {
    let mut twin = Twin::new();
    let columns: Vec<_> = (-2..=2).map(|x| ChunkKey::new(0, x, 0)).collect();
    for &column in &columns {
        twin.cover(column, true);
        twin.require(column, 0..2, 1);
        for y in 0..2 {
            twin.upload(SubChunkKey::from_chunk(column, y), 1);
            twin.settle();
        }
        assert!(twin.state.owns_near(column));
    }
    let edited = columns[1];
    let section = SubChunkKey::from_chunk(edited, 1);

    // A block edit replaces the target and then the mesh, both in one frame or apart.
    twin.require(edited, 0..2, 2);
    assert!(twin.state.owns_near(edited), "the older meshes stay drawn");
    twin.upload(section, 2);
    twin.upload(SubChunkKey::from_chunk(edited, 0), 2);
    twin.require(edited, 0..2, 2);

    // The column grows a section, then loses its top one to air.
    twin.require(edited, 0..3, 3);
    assert!(!twin.state.owns_near(edited), "a new section has no mesh");
    for y in 0..3 {
        twin.upload(SubChunkKey::from_chunk(edited, y), 3);
    }
    twin.settle();
    twin.withdraw(SubChunkKey::from_chunk(edited, 2), Some(4));
    twin.settle();
    twin.require(edited, 0..3, 4);
    twin.upload(SubChunkKey::from_chunk(edited, 0), 4);
    twin.upload(section, 4);
    twin.settle();
    assert!(twin.state.owns_near(edited), "air needs only its receipt");

    // Far terrain takes several columns at once and loses its own tile under one of them.
    for &column in &columns[2..] {
        twin.withdraw(SubChunkKey::from_chunk(column, 0), None);
    }
    twin.settle();
    assert!(!twin.state.draws_near(columns[3]));
    twin.cover(columns[3], false);
    twin.settle();
    assert!(twin.state.owns_near(columns[3]));
    twin.require(columns[4], 0..0, 0);

    // Moving or resizing the view and changing dimension reach every column they gain or lose.
    for (centre, horizon) in [
        (ChunkKey::new(0, 3, 0), 2),
        (ChunkKey::new(0, 3, 0), 1),
        (ChunkKey::new(1, 3, 0), 2),
        (ChunkKey::new(0, 0, 0), 2),
    ] {
        twin.frame(TerrainTarget {
            centre,
            horizon,
            ..twin.target.clone()
        });
    }
}

/// Interleaved changes to every input never leave a stale drawer behind.
#[test]
fn random_changes_decide_like_a_whole_rebuild() {
    let mut twin = Twin::new();
    let mut state = 0x9e37_79b9_u32;
    let mut next = |bound: u32| {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        (state >> 8) % bound
    };
    for step in 1..=6_000_u64 {
        let column = ChunkKey::new(0, next(5) as i32 - 2, next(3) as i32 - 1);
        let key = SubChunkKey::from_chunk(column, next(3) as i32);
        match next(12) {
            0..=3 => twin.upload(key, step - u64::from(next(8)).min(step - 1)),
            4 => twin.withdraw(key, None),
            5 => twin.withdraw(key, Some(step)),
            6 => twin.cover(column, next(3) != 0),
            7 => twin.require(column, 0..next(4) as i32, step),
            8 => {
                // Requires exactly what is drawn now, as a finished remesh does.
                let mut target = twin.target.clone();
                let drawn: HashMap<_, _> = twin
                    .live
                    .iter()
                    .chain(&twin.receipts)
                    .filter(|(key, _)| key.chunk() == column)
                    .map(|(key, generation)| (*key, *generation))
                    .collect();
                Arc::make_mut(&mut target.retained).extend(drawn.keys().copied());
                Arc::make_mut(&mut target.near).insert(column, drawn);
                twin.frame(target);
            }
            9 => {
                // A section leaves residency, and its column's requirements with it.
                let mut target = twin.target.clone();
                Arc::make_mut(&mut target.retained).remove(&key);
                if let Some(keys) = Arc::make_mut(&mut target.near).get_mut(&column) {
                    keys.remove(&key);
                }
                twin.frame(target);
            }
            10 if next(2) == 0 => twin.frame(TerrainTarget {
                centre: ChunkKey::new(next(2) as i32, next(3) as i32 - 1, 0),
                horizon: 1 + next(2) as i32,
                ..twin.target.clone()
            }),
            _ => twin.settle(),
        }
    }
}

/// One edited column is the only one a replaced target asks to decide again.
#[test]
fn a_replaced_target_reports_only_the_columns_it_changes() {
    let mut twin = Twin::new();
    for x in -2..=2 {
        twin.require(ChunkKey::new(0, x, 0), 0..3, 1);
    }
    let old = twin.target.clone();
    assert!(twin.state.retargeted(&old, &old.clone()).is_empty());
    let mut copied = old.clone();
    copied.near = Arc::new((*old.near).clone());
    copied.retained = Arc::new((*old.retained).clone());
    assert!(twin.state.retargeted(&old, &copied).is_empty());
    let edited = ChunkKey::new(0, 1, 0);
    let removed = ChunkKey::new(0, -1, 0);
    let near = Arc::make_mut(&mut copied.near);
    near.get_mut(&edited)
        .unwrap()
        .insert(SubChunkKey::from_chunk(edited, 2), 2);
    near.remove(&removed);
    assert_eq!(
        twin.state.retargeted(&old, &copied),
        HashSet::from([edited, removed])
    );
}

/// Chunk crossings, a teleport and a resized horizon decide exactly the columns the view gains or
/// loses, and every drawer still matches a whole rebuild.
#[test]
fn a_moved_view_decides_only_the_columns_it_crosses() {
    let side = -24..=24;
    let columns: Vec<_> = side
        .clone()
        .flat_map(|x| side.clone().map(move |z| ChunkKey::new(0, x, z)))
        .collect();
    let mut twin = Twin::new();
    let mut target = TerrainTarget {
        horizon: 16,
        ..twin.target.clone()
    };
    for (index, &column) in columns.iter().enumerate() {
        twin.cover(column, true);
        // Every third column has no mesh yet, so far terrain draws it inside the view too.
        let key = SubChunkKey::from_chunk(column, 0);
        Arc::make_mut(&mut target.near).insert(column, HashMap::from([(key, 1)]));
        Arc::make_mut(&mut target.retained).insert(key);
        if index % 3 != 0 {
            twin.upload(key, 1);
        }
    }
    twin.frame(target);
    for (x, z, horizon, crossed) in [
        (1, 0, 16, 2 * 33),
        (2, 1, 16, 2 * (33 + 32)),
        (3, 1, 16, 2 * 33),
        // The loaded square ends at 24, so the farther views hold only part of theirs.
        (-20, 0, 16, 33 * 33 + 21 * 33 - 2 * 10 * 32),
        (-20, 0, 12, 21 * 33 - 17 * 25),
        (0, 0, 16, 33 * 33 + 17 * 25 - 2 * 9 * 25),
    ] {
        let target = TerrainTarget {
            centre: ChunkKey::new(0, x, z),
            horizon,
            ..twin.target.clone()
        };
        let expected: HashSet<_> = columns
            .iter()
            .copied()
            .filter(|column| twin.target.contains(*column) != target.contains(*column))
            .collect();
        let decided = twin.state.retargeted(&twin.target, &target);
        assert_eq!(decided, expected, "{x},{z} at {horizon}");
        assert_eq!(decided.len(), crossed, "{x},{z} at {horizon}");
        twin.frame(target);
    }
}

/// Replaying every receipt and applying only the changed ones leave the same receipts and report
/// the same columns.
#[test]
fn changed_receipts_apply_like_a_replay() {
    let keys: Vec<_> = (0..12).map(|y| SubChunkKey::new(0, y % 4, y, 0)).collect();
    let [kept, renewed, withdrawn, added] = [keys[0], keys[1], keys[2], keys[3]];
    let held: HashMap<_, _> = keys[..3].iter().map(|&key| (key, 1)).collect();
    let mut replayed = TerrainPublication::default();
    let columns = replayed.apply_empty(EmptyReceipts::All(held.clone()));
    assert_eq!(columns, keys[..3].iter().map(|key| key.chunk()).collect());
    let mut changed = replayed.clone();

    let mut next = held;
    next.extend([(renewed, 2), (added, 1)]);
    next.remove(&withdrawn);
    let deltas = [kept, renewed, withdrawn, added].map(|key| (key, next.get(&key).copied()));
    let decided = changed.apply_empty(EmptyReceipts::Changed(deltas.to_vec()));
    assert_eq!(
        decided,
        HashSet::from([renewed, withdrawn, added].map(|key| key.chunk()))
    );
    assert_eq!(
        replayed.apply_empty(EmptyReceipts::All(next.clone())),
        decided
    );
    assert_eq!(replayed.empty, next);
    assert_eq!(changed.empty, next);
}
