use super::*;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc,
};

/// Creates independent slots for each uniquely claimed actor.
fn samples<'a>(count: usize) -> Vec<Sample<'a>> {
    (1..=count)
        .map(|id| Sample {
            id: id as u64,
            request: layers::Request::Layers,
            layers: None,
            used: 0,
        })
        .collect()
}

#[test]
fn worker_samples_reuse_named_channel_bindings_and_clip_masks() {
    use super::super::tests::{crowd_with_channel_name, output};

    let count = MIN_PARALLEL_SAMPLES;
    let ids: Vec<_> = (1..=count as u64).collect();
    for unbind_channels in [false, true] {
        let (bound, actors) = crowd_with_channel_name(count as u64, 0, Some("rightitem"));
        let (mut reference, _) = crowd_with_channel_name(count as u64, 0, Some("rightitem"));
        for state in reference.rigs.values_mut() {
            if unbind_channels {
                state.channel_bindings = Arc::new(pose::ChannelBindings::reference());
            } else {
                state.motion_sampling = state
                    .motion_sampling
                    .as_ref()
                    .map(|sampling| sampling.reference_masks());
            }
        }
        let mut reference_scans = 0;
        for alpha in [0.0, 0.25, 0.5, 0.75, 1.0, 0.25] {
            let mut expected =
                ActorRenderFrame::new(&reference, &actors, [0.0; 2], [0.0; 3], alpha);
            let before = pose::name_lookups();
            let expected_bytes = output(&mut expected, &ids);
            reference_scans += pose::name_lookups() - before;
            let mut actual = ActorRenderFrame::new(&bound, &actors, [0.0; 2], [0.0; 3], alpha);
            let slots = std::thread::scope(|scope| {
                scope
                    .spawn(|| {
                        let mut slots = samples(count);
                        let before = pose::name_lookups();
                        for sample in &mut slots {
                            let budget = actual.sample_budget(sample.id);
                            sample_one(sample, &actual, budget);
                        }
                        // The counter belongs to the sampling thread, not its caller.
                        assert_eq!(pose::name_lookups(), before);
                        slots
                    })
                    .join()
                    .unwrap()
            });
            for sample in slots {
                actual.remaining_ops -= sample.used;
                actual.sampled_layers.insert(sample.id, sample.layers);
            }
            assert_eq!(output(&mut actual, &ids), expected_bytes);
            assert_eq!(actual.remaining_ops(), expected.remaining_ops());
        }
        assert!(reference_scans > 0, "unbind_channels={unbind_channels}");
        assert_eq!(bound.frame_fallbacks(), 0);
        assert_eq!(reference.frame_fallbacks(), 0);
    }
}

#[test]
fn closed_callbacks_cannot_access_expired_frame_inputs() {
    for panic in [false, true] {
        let board = {
            let (store, actors) = super::super::tests::crowd(8, 0);
            let frame = ActorRenderFrame::new(&store, &actors, [0.0; 2], [0.0; 3], 0.37);
            let mut slots = samples(8);
            let mut retained = None;
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let borrow = Borrow::new(&mut slots, &frame);
                retained = Some(Arc::clone(&borrow.board));
                borrow.board.help();
                assert!(!panic, "controlled caller panic");
            }));
            assert_eq!(result.is_err(), panic);
            assert!(
                slots
                    .iter()
                    .all(|sample| sample.layers.is_some() && sample.used > 0)
            );
            retained.unwrap()
        };
        // All input storage has gone. A late callback must inspect only owned bookkeeping.
        board.help_with(|_, _, _| panic!("accessed an expired sample"));
        assert!(!board.lock().open);
        assert_eq!(board.lock().busy, 0);
    }
}

#[test]
fn a_panicked_chunk_settles_other_active_borrows_before_returning() {
    let count = 2 * CHUNK;
    let (store, actors) = super::super::tests::crowd(count as u64, 0);
    let frame = ActorRenderFrame::new(&store, &actors, [0.0; 2], [0.0; 3], 0.37);
    let mut slots = samples(count);
    let borrow = Borrow::new(&mut slots, &frame);
    let board = Arc::clone(&borrow.board);
    let (entered, arrival) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let (closing, close_started) = mpsc::channel();
    let completed = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let active = Arc::clone(&board);
        let completed = &completed;
        scope.spawn(move || {
            active.help_with(|sample, frame, allowance| {
                if sample.id == 1 {
                    entered.send(()).unwrap();
                    released.recv().unwrap();
                }
                sample_one(sample, frame, allowance);
                if sample.id == CHUNK as u64 {
                    completed.store(true, Ordering::Release);
                }
            });
        });
        arrival.recv().unwrap();
        board.help_with(|_, _, _| panic!("controlled claimed panic"));
        assert_eq!(board.lock().busy, 1);
        assert!(board.lock().panic.is_some());
        let closer = scope.spawn(move || {
            closing.send(()).unwrap();
            drop(borrow);
            assert!(completed.load(Ordering::Acquire));
        });
        close_started.recv().unwrap();
        release.send(()).unwrap();
        closer.join().unwrap();
    });
    assert_eq!(board.lock().busy, 0);
    assert!(!board.lock().open);
    assert!(slots[..CHUNK].iter().all(|sample| sample.layers.is_some()));
    assert!(slots[CHUNK..].iter().all(|sample| sample.layers.is_none()));
    let panic = board.lock().panic.take().unwrap();
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            std::panic::resume_unwind(panic);
        }))
        .is_err()
    );
}

#[test]
fn returned_allowances_keep_one_run_open_across_a_crowd() {
    let (store, actors) = super::super::tests::crowd(64, 0);
    let mut frame = ActorRenderFrame::new(&store, &actors, [0.0; 2], [0.0; 3], 0.37);
    let allowance = frame.sample_budget(1);
    frame.set_remaining_ops(2 * allowance);
    let mut slots = samples(64);
    let borrow = Borrow::new(&mut slots, &frame);
    borrow.board.help_with(|sample, _, reserved| {
        assert_eq!(reserved, allowance);
        sample.used = 1;
    });
    let claims = borrow.board.lock();
    assert_eq!(claims.next, 64);
    assert_eq!(claims.available, 2 * allowance - 64);
}

/// Claiming one actor at a time took the lock twice, and woke every waiter, per actor.
#[test]
fn a_lobby_is_claimed_in_whole_chunks_by_a_few_helpers() {
    const LOBBY: usize = 86;
    let claims = |budget| Claims {
        next: 0,
        open: true,
        busy: 0,
        waiting: false,
        available: budget,
        panic: None,
    };
    let allowances = [10; LOBBY];
    let mut ample = claims(10 * LOBBY);
    let chunks: Vec<_> = std::iter::from_fn(|| ample.take(&allowances)).collect();
    assert_eq!(chunks.len(), LOBBY.div_ceil(CHUNK));
    assert_eq!(chunks.last(), Some(&(84..LOBBY)));
    assert_eq!((ample.busy, ample.available), (chunks.len(), 0));

    // A short budget still reserves in full, and never skips ahead to a cheaper actor.
    let mut short = claims(25);
    assert_eq!(short.take(&[10, 10, 10, 1]), Some(0..2));
    assert_eq!(short.take(&[10, 10, 10, 1]), None);
    assert_eq!((short.busy, short.available), (1, 5));

    assert_eq!(helpers(LOBBY, 16), MAX_HELPERS);
    assert_eq!(helpers(LOBBY, 2), 1);
    assert_eq!(helpers(MIN_PARALLEL_SAMPLES, 16), 1);
    assert_eq!(helpers(CHUNK, 16), 0);
}
