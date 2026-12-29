use super::{
    tests::{query, state},
    *,
};
use crate::ModGrants;
use cinnabar::extension::terrain::Host as _;

#[test]
fn block_changes_allow_large_boxes_behind_screens_within_both_corners() {
    let mut value = state(ModGrants {
        terrain: true,
        ..Default::default()
    });
    let corner = |n| TerrainPosition { x: n, y: n, z: n };
    let (min, max) = (corner(-64), corner(64));
    assert!(value.read_block_changes(min, max).unwrap().is_ok());
    value.terrain.commit();
    value.terrain.begin_frame();
    value.snapshot = None;
    assert!(value.read_block_changes(min, max).unwrap().is_ok());
    assert_eq!(
        value.read_region(query(0), None).unwrap(),
        Err(TerrainReadError::Unavailable)
    );
    assert_eq!(
        value.read_block_changes(min, corner(65)).unwrap(),
        Err(TerrainReadError::InvalidQuery)
    );
    assert!(
        value
            .read_block_changes(corner(1), corner(129))
            .unwrap()
            .is_ok()
    );
    for (lo, hi) in [(-129, -1), (2, 130)] {
        assert_eq!(
            value.read_block_changes(corner(lo), corner(hi)).unwrap(),
            Err(TerrainReadError::OutOfRange)
        );
    }
    value.player_state.world = None;
    assert_eq!(
        value.read_block_changes(min, max).unwrap(),
        Err(TerrainReadError::Unavailable)
    );
}

#[test]
fn block_changes_share_terrain_admission_and_clear_with_world() {
    let q = query(0);
    let mut denied = state(Default::default());
    assert_eq!(
        denied.read_block_changes(q.min, q.max).unwrap(),
        Err(TerrainReadError::Denied)
    );
    let mut value = state(ModGrants {
        terrain: true,
        ..Default::default()
    });
    assert_eq!(
        value.read_block_changes(q.min, q.min).unwrap(),
        Err(TerrainReadError::InvalidQuery)
    );
    for x in 0..mod_api::MAX_TERRAIN_QUERIES as i32 {
        let q = query(x);
        let batch = value.read_block_changes(q.min, q.max).unwrap().unwrap();
        assert_eq!((batch.session, batch.dimension, batch.sequence), (1, 0, 0));
    }
    assert!(value.read_block_changes(q.min, q.max).unwrap().is_ok());
    let extra = query(10);
    assert_eq!(
        value.read_block_changes(extra.min, extra.max).unwrap(),
        Err(TerrainReadError::BudgetExhausted)
    );
    value.terrain.commit();
    value.terrain.begin_frame();
    let mut callback = value.frame_transaction();
    callback.read_block_changes(q.min, q.max).unwrap().unwrap();
    value.accept_frame(callback, true, true, 0);
    assert_eq!(value.terrain.changes.pending.len(), 1);
    value.clear_world_output();
    assert!(value.terrain.changes.pending.is_empty());
}
