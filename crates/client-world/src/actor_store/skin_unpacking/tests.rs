use super::super::{
    ActorStore,
    portraits::{held, packed_skin},
};
use super::*;

/// Large enough for the worker.
const SIDE: u32 = 256;

fn unpacker(max_resident_bytes: usize) -> SkinUnpacker {
    SkinUnpacker {
        max_resident_bytes,
        spawn: held::spawn,
        ..Default::default()
    }
}

fn packed(shade: u8) -> PackedSkin {
    let PlayerSkin::Packed(skin) = packed_skin(SIDE, shade) else {
        panic!("a packed skin")
    };
    skin
}

/// Bytes `skin` is charged while it unpacks.
fn charge(skin: &PackedSkin) -> usize {
    skin.packed_bytes() + skin.unpacked_bytes()
}

fn starts(outcome: Unpacked) -> bool {
    matches!(outcome, Unpacked::Running)
}

/// Players coming and going cannot queue more work than the worker limit, and cancelled work
/// frees its skin at once and is never unpacked.
#[test]
fn churn_never_exceeds_the_worker_limit() {
    let mut unpacker = unpacker(usize::MAX / 2);
    let mut cancelled = Vec::new();
    for round in 0..4 {
        unpacker.begin_pass(std::iter::empty());
        for player in 0..MAX_RUNNING as u8 {
            let skin = packed(round * 16 + player);
            let _ = unpacker.poll([player; 16], &skin, Claim::First);
            cancelled.push(skin.id());
        }
        assert_eq!(held::len(), MAX_RUNNING, "round {round}");
        unpacker.retain(|_| false);
        assert!(cancelled.iter().all(|skin| !skin.is_held()));
        unpacker.begin_pass(std::iter::empty());
        assert_eq!(unpacker.resident_bytes, 0);
    }
    held::run_all();
    let skin = packed(1);
    assert!(starts(unpacker.poll([9; 16], &skin, Claim::First)));
    held::run_all();
    assert!(matches!(
        unpacker.poll([9; 16], &skin, Claim::First),
        Unpacked::Ready(_)
    ));
}

/// Work a worker has begun stays charged after its player leaves or the dimension changes.
#[test]
fn begun_work_stays_charged_until_the_worker_ends() {
    let mut store = ActorStore::new(1, 0);
    store.roster.ready_appearances.unpacker.spawn = held::spawn;
    let skin = packed(1);
    let unpacker = &mut store.roster.ready_appearances.unpacker;
    unpacker.begin_pass(std::iter::empty());
    assert!(starts(unpacker.poll([1; 16], &skin, Claim::First)));
    let worker = Arc::clone(&unpacker.jobs[&[1; 16]]);
    store.reset_dimension(1, 1, 2);
    let unpacker = &mut store.roster.ready_appearances.unpacker;
    unpacker.begin_pass(std::iter::empty());
    assert_eq!(unpacker.resident_bytes, charge(&skin));
    drop(worker);
    unpacker.begin_pass(std::iter::empty());
    assert_eq!(unpacker.resident_bytes, 0);
}

/// A player's own outdated skin never keeps their new one out, queued or finished.
#[test]
fn an_outdated_skin_makes_room_for_its_replacement() {
    for finished in [false, true] {
        let (old, new) = (packed(1), packed(2));
        let mut unpacker = unpacker(charge(&new) * 5 / 4);
        unpacker.begin_pass(std::iter::empty());
        assert!(starts(unpacker.poll([1; 16], &old, Claim::First)));
        if finished {
            held::run_all();
        }
        unpacker.begin_pass(std::iter::empty());
        assert!(
            starts(unpacker.poll([1; 16], &new, Claim::First)),
            "finished: {finished}"
        );
        assert_eq!(unpacker.resident_bytes, charge(&new));
        held::run_all();
    }
}

/// The skin being replaced counts until publication drops it, and only replacements may use the
/// reserve kept for them.
#[test]
fn replacements_count_beside_the_skin_they_replace() {
    let (old, new) = (packed(1), packed(2));
    let shown = PlayerSkin::Standard(old.unpack());
    let both = old.unpacked_bytes() + charge(&new);
    for (max, claim, admitted) in [
        (both - 1, Claim::Replacement, false),
        (both, Claim::Replacement, true),
        (both, Claim::First, false),
        (both * 2, Claim::First, true),
        (both - 1, Claim::Local, true),
    ] {
        let mut unpacker = unpacker(max);
        unpacker.begin_pass(std::iter::once(&shown));
        let outcome = unpacker.poll([1; 16], &new, claim);
        assert_eq!(starts(outcome), admitted, "{claim:?} within {max}");
        let held = if admitted { both } else { old.unpacked_bytes() };
        assert_eq!(unpacker.resident_bytes, held);
        held::run_all();
    }
}
