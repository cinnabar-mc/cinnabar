use far_terrain::{Admission, ColumnPos, SpanLight, SummaryStore};

use crate::summary::{edited, hilly, raised};

#[test]
fn resent_column_replaces_only_when_content_differs() {
    let mut store = SummaryStore::new(usize::MAX);
    let pos = ColumnPos::new(3, -4);
    let summary = hilly();
    assert_eq!(store.admit(pos, &summary), Admission::Inserted);
    assert_eq!(store.admit(pos, &summary), Admission::Unchanged);
    let raised = raised(&summary, 1);
    assert_eq!(store.admit(pos, &raised), Admission::Replaced);
    assert_eq!(store.take_changed(), vec![pos]);
    assert!(store.take_changed().is_empty());
    assert_eq!(store.summary(pos), Some(Ok(raised)));
    assert_eq!(store.len(), 1);
}

/// Light solved after a column was first summarised is kept without rebuilding its tiles.
#[test]
fn relit_columns_are_stored_but_not_reported_as_changed() {
    let mut store = SummaryStore::new(usize::MAX);
    let pos = ColumnPos::new(3, -4);
    store.admit(pos, &hilly());
    store.take_changed();
    let relit = edited(&hilly(), |span| span.light = SpanLight::new(4, 14));
    assert_eq!(store.admit(pos, &relit), Admission::Unchanged);
    assert!(store.take_changed().is_empty());
    assert_eq!(store.summary(pos), Some(Ok(relit)));
}

#[test]
fn byte_budget_evicts_least_recently_used_first() {
    let summary = hilly();
    let mut probe = SummaryStore::new(usize::MAX);
    probe.admit(ColumnPos::new(0, 0), &summary);
    let mut store = SummaryStore::new(probe.bytes() * 2);
    store.admit(ColumnPos::new(0, 0), &summary);
    store.admit(ColumnPos::new(1, 0), &summary);
    assert!(store.summary(ColumnPos::new(0, 0)).is_some());
    store.admit(ColumnPos::new(2, 0), &summary);
    assert!(store.contains(ColumnPos::new(0, 0)));
    assert!(!store.contains(ColumnPos::new(1, 0)));
    assert!(store.contains(ColumnPos::new(2, 0)));
    assert!(store.bytes() <= probe.bytes() * 2);
    assert_eq!(
        store.take_changed(),
        vec![ColumnPos::new(0, 0), ColumnPos::new(2, 0)],
        "evicted positions leave the change queue"
    );
}

/// Pinned summaries never count against the budget nor leave it; unpinned they become the
/// most recently used.
#[test]
fn pinned_summaries_are_never_evicted() {
    let summary = hilly();
    let mut probe = SummaryStore::new(usize::MAX);
    probe.admit(ColumnPos::new(0, 0), &summary);
    let mut store = SummaryStore::new(probe.bytes());
    for x in 0..4 {
        store.set_pinned(ColumnPos::new(x, 0), true);
        store.admit(ColumnPos::new(x, 0), &summary);
    }
    store.admit(ColumnPos::new(9, 0), &summary);
    store.admit(ColumnPos::new(10, 0), &summary);
    for x in 0..4 {
        assert!(
            store.contains(ColumnPos::new(x, 0)),
            "pinned {x} was evicted"
        );
    }
    assert!(!store.contains(ColumnPos::new(9, 0)));
    assert!(store.contains(ColumnPos::new(10, 0)));

    store.set_pinned(ColumnPos::new(0, 0), false);
    assert!(
        store.contains(ColumnPos::new(0, 0)),
        "unpinned it is the newest"
    );
    assert!(!store.contains(ColumnPos::new(10, 0)));
}
