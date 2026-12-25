use super::{tests::state, *};
use crate::{
    ListedColumns, ModGrants, TerrainColumn, TerrainColumnParts, TerrainColumnSummary,
    terrain_columns::ColumnSample,
};
use cinnabar::extension::terrain::Host as _;

const PARTS: TerrainColumnParts = TerrainColumnParts::BLOCKS;

fn granted() -> State {
    state(ModGrants {
        terrain: true,
        ..Default::default()
    })
}

fn area(min: i32, max: i32) -> TerrainColumnArea {
    TerrainColumnArea {
        min_x: min,
        min_z: min,
        max_x: max,
        max_z: max,
    }
}

fn query(x: i32) -> TerrainColumnQuery {
    TerrainColumnQuery {
        x,
        z: 0,
        parts: PARTS,
        min_section: i32::MIN,
        max_section: i32::MAX,
        first_state: 0,
        first_block_entity: 0,
    }
}

fn column(dimension: i32, revision: u64) -> TerrainColumn {
    TerrainColumn {
        stamp: TerrainStamp {
            session: 1,
            dimension,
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
        block_entity_nbt: vec![],
    }
}

/// Commits the staged requests, then answers the first as the client would next frame.
fn answer(value: &mut State, sample: ColumnSample) {
    value.terrain.commit();
    value.terrain.columns.committed[0].1 = sample;
    value.terrain.begin_frame();
}

fn answered(answer: ColumnAnswer) -> ColumnSample {
    ColumnSample::Answered(Arc::new(SharedAnswer::new(
        ColumnRequest::Read(query(0)),
        answer,
    )))
}

fn read(column: TerrainColumn) -> ColumnSample {
    answered(ColumnAnswer::Column(column))
}

#[test]
fn columns_need_terrain_authority_and_a_world_but_no_gameplay_frame() {
    let mut denied = state(ModGrants::default());
    assert_eq!(
        denied.list_columns(area(0, 1)).unwrap(),
        Err(TerrainReadError::Denied)
    );
    assert_eq!(
        denied.read_column(query(0), None).unwrap(),
        Err(TerrainReadError::Denied)
    );
    let mut value = granted();
    value.snapshot = None;
    assert_eq!(value.list_columns(area(0, 1)).unwrap(), Ok(None));
    value.player_state.world = None;
    assert_eq!(
        value.read_column(query(0), None).unwrap(),
        Err(TerrainReadError::Unavailable)
    );
}

#[test]
fn a_column_is_pending_then_changed_then_unchanged() {
    let mut value = granted();
    assert_eq!(
        value.read_column(query(0), None).unwrap(),
        Ok(TerrainColumnResult::Pending)
    );
    answer(&mut value, read(column(0, 7)));
    let Ok(TerrainColumnResult::Changed(first)) = value.read_column(query(0), None).unwrap() else {
        panic!("a sample was supplied");
    };
    assert_eq!(first, column(0, 7));
    assert_eq!(
        value.read_column(query(0), Some(first.stamp)).unwrap(),
        Ok(TerrainColumnResult::Unchanged(first.stamp))
    );
    answer(&mut value, read(column(0, 8)));
    assert!(matches!(
        value.read_column(query(0), Some(first.stamp)).unwrap(),
        Ok(TerrainColumnResult::Changed(_))
    ));
    let too_large = ColumnAnswer::TooLarge(column(0, 9).stamp);
    for (sample, error) in [
        (answered(too_large), TerrainReadError::LimitExceeded),
        (
            ColumnSample::Failed(TerrainReadError::Unavailable),
            TerrainReadError::Unavailable,
        ),
    ] {
        answer(&mut value, sample);
        assert_eq!(value.read_column(query(0), None).unwrap(), Err(error));
    }
}

/// Repeating a read cannot copy a large column again and again within one callback.
#[test]
fn one_callback_receives_bounded_column_bytes() {
    let mut value = granted();
    value.read_column(query(0), None).unwrap().unwrap();
    let large = TerrainColumn {
        block_entity_nbt: vec![0; mod_api::MAX_TERRAIN_COLUMN_BYTES / 2],
        ..column(0, 7)
    };
    answer(&mut value, read(large.clone()));
    for _ in 0..2 {
        assert_eq!(
            value.read_column(query(0), None).unwrap(),
            Ok(TerrainColumnResult::Changed(large.clone()))
        );
        assert_eq!(
            value.read_column(query(0), None).unwrap(),
            Err(TerrainReadError::BudgetExhausted)
        );
        assert_eq!(
            value.read_column(query(0), Some(large.stamp)).unwrap(),
            Ok(TerrainColumnResult::Unchanged(large.stamp)),
            "an unchanged stamp copies nothing"
        );
        value.terrain.commit();
        value.terrain.begin_frame();
    }
}

#[test]
fn samples_from_another_dimension_are_never_delivered() {
    let mut value = granted();
    value.read_column(query(0), None).unwrap().unwrap();
    for foreign in [
        read(column(1, 7)),
        answered(ColumnAnswer::TooLarge(column(1, 7).stamp)),
    ] {
        answer(&mut value, foreign);
        assert_eq!(
            value.read_column(query(0), None).unwrap(),
            Ok(TerrainColumnResult::Pending)
        );
    }

    let mut value = granted();
    value.list_columns(area(0, 1)).unwrap().unwrap();
    for (dimension, delivered) in [(1, false), (0, true)] {
        let list = TerrainColumnList {
            session: 1,
            dimension,
            columns: vec![TerrainColumnSummary {
                x: 0,
                z: 0,
                revision: 7,
                complete: true,
            }],
        };
        answer(
            &mut value,
            answered(ColumnAnswer::List(ListedColumns {
                content: 1,
                list: list.clone(),
            })),
        );
        assert_eq!(
            value.list_columns(area(0, 1)).unwrap(),
            Ok(delivered.then_some(list))
        );
    }
}

#[test]
fn lists_and_reads_share_the_subscription_and_call_budgets() {
    let mut value = granted();
    assert_eq!(
        value.list_columns(area(0, 0)).unwrap(),
        Err(TerrainReadError::InvalidQuery)
    );
    value.list_columns(area(0, 1)).unwrap().unwrap();
    for x in 1..mod_api::MAX_TERRAIN_QUERIES as i32 {
        value.read_column(query(x), None).unwrap().unwrap();
    }
    assert_eq!(
        value.read_column(query(-1), None).unwrap(),
        Err(TerrainReadError::BudgetExhausted)
    );
    assert_eq!(
        value
            .find_blocks(vec!["minecraft:chest".into()], 8.0, 1)
            .unwrap(),
        Err(TerrainReadError::BudgetExhausted)
    );
    value.list_columns(area(0, 1)).unwrap().unwrap();
    assert!(
        value.list_columns(area(0, 1)).is_err(),
        "eight terrain calls per callback"
    );
}
