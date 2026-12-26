//! Transactional copies preserve independent values while reusing sparse storage.

use super::*;

#[test]
fn sparse_inheritance_and_isolation_preserve_live_slots() {
    let layout = VariableLayout {
        variable_count: 100_000,
        temp_count: 40_000,
        ..Default::default()
    };
    let mut variables = layout.fresh(7);
    variables.set_string(Some(99_999), "last");
    variables.set(Some(0), -0.0);
    variables.set(Some(64), 1.0);
    variables.clear(Some(64));
    variables
        .store(Place::Temporary(39_999), MolangValue::ActorReference(42))
        .unwrap();
    {
        let mut layer = variables.isolate();
        layer.clear_temporaries();
        layer
            .store(Place::Temporary(0), MolangValue::Number(3.0))
            .unwrap();
    }
    assert_eq!(variables.buffers.live_temps, [39_999]);
    assert_eq!(
        variables.read(Place::Temporary(39_999)),
        Some(MolangValue::ActorReference(42))
    );
    assert_eq!(variables.read(Place::Temporary(0)), None);
    super::super::selection_work::take();
    let values = variables.assigned_variables().collect::<Vec<_>>();
    assert_eq!(super::super::selection_work::take().inherited, 3);
    assert_eq!(values[0].1.number().to_bits(), (-0.0f32).to_bits());
    assert_eq!(
        values,
        [
            (0, MolangValue::Number(-0.0)),
            (99_999, MolangValue::String(Arc::from("last")))
        ]
    );
}

#[test]
fn copying_warm_sparse_variables_visits_only_assigned_slots() {
    let layout = VariableLayout {
        variable_count: 100_000,
        temp_count: 40_000,
        ..Default::default()
    };
    let mut variables = layout.fresh(7);
    variables.set(Some(3), 5.0);
    variables
        .store(Place::Temporary(4), MolangValue::ActorReference(42))
        .unwrap();
    for _ in 0..3 {
        drop(variables.clone());
    }
    super::super::selection_work::take();
    let copy = variables.clone();
    let work = super::super::selection_work::take();
    assert!(work.copied <= 4, "copied unused authored slots: {work:?}");
    assert_eq!(copy.get(Some(3)), Some(5.0));
    assert_eq!(copy.get(Some(99_999)), None);
    assert_eq!(
        copy.read(Place::Temporary(4)),
        Some(MolangValue::ActorReference(42))
    );
    assert_eq!(copy.read(Place::Temporary(39_999)), None);
}

#[test]
fn warm_transactional_copies_allocate_nothing_and_remain_independent() {
    let layout = VariableLayout {
        variable_count: 8_192,
        temp_count: 4_096,
        ..Default::default()
    };
    let mut variables = layout.fresh(7);
    variables.set_string(Some(23), "owner");
    variables.set_string(Some(4_097), "released");
    variables.clear(Some(4_097));
    variables
        .store(
            Place::Temporary(6),
            MolangValue::String(Arc::from("temporary")),
        )
        .unwrap();
    variables.capture_writes();
    variables
        .store(Place::Variable(1), MolangValue::Number(12.0))
        .unwrap();
    variables.next_random();
    let retained = variables.clone();
    for _ in 0..3 {
        drop(variables.clone());
    }
    let (mut copy, allocated) = test_alloc::measure(|| variables.clone());
    assert_eq!(allocated, test_alloc::Allocations::default());
    assert_eq!(copy.variable(23), variables.variable(23));
    assert_eq!(
        copy.read(Place::Temporary(6)),
        variables.read(Place::Temporary(6))
    );
    assert_eq!(copy.random_state(), variables.random_state());
    assert_eq!(copy.random_draws, variables.random_draws);
    let mut published = layout.fresh(11);
    copy.publish_writes(&mut published);
    assert_eq!(published.get(Some(1)), Some(12.0));
    assert_eq!(published.variable(23), None);
    copy.set(Some(23), 9.0);
    copy.clear_temporaries();
    copy.next_random();
    assert_eq!(
        retained.variable(23),
        Some(MolangValue::String(Arc::from("owner")))
    );
    assert_eq!(variables.variable(23), retained.variable(23));
    assert_eq!(
        variables.read(Place::Temporary(6)),
        retained.read(Place::Temporary(6))
    );
    assert_eq!(variables.random_state(), retained.random_state());
}

#[test]
fn copying_a_changed_layout_clears_old_slots_and_preserves_string_ownership() {
    let small = VariableLayout {
        variable_count: 2,
        temp_count: 2,
        ..Default::default()
    };
    let large = VariableLayout {
        variable_count: 5,
        temp_count: 8,
        ..Default::default()
    };
    let mut source = small.fresh(3);
    source.set_string(Some(1), "source");
    source
        .store(Place::Temporary(1), MolangValue::Number(2.0))
        .unwrap();
    let mut copy = large.fresh(5);
    copy.store(Place::Temporary(7), MolangValue::String(Arc::from("old")))
        .unwrap();
    copy.set(Some(4), 8.0);
    copy.clone_from(&source);
    assert_eq!(copy.variable(1), source.variable(1));
    assert_eq!(
        copy.read(Place::Temporary(1)),
        Some(MolangValue::Number(2.0))
    );
    assert_eq!(copy.variable(4), None);
    assert_eq!(copy.read(Place::Temporary(7)), None);
    let mut next = large.fresh(9);
    next.store(Place::Temporary(7), MolangValue::ActorReference(42))
        .unwrap();
    copy.clone_from(&next);
    assert_eq!(copy.variable(1), None);
    assert_eq!(copy.read(Place::Temporary(1)), None);
    assert_eq!(
        copy.read(Place::Temporary(7)),
        Some(MolangValue::ActorReference(42))
    );
}

#[test]
fn completed_batches_return_storage_to_their_source_across_threads() {
    const OWNERS: usize = 8;
    let layout = VariableLayout {
        variable_count: 1_024,
        temp_count: 512,
        ..Default::default()
    };
    let sources: Vec<_> = (0..OWNERS)
        .map(|owner| {
            let mut values = layout.fresh(7);
            values.set(Some(0), owner as f32);
            values.set_string(Some(1), "retained");
            values
        })
        .collect();
    std::thread::scope(|scope| {
        let (request, requests) = std::sync::mpsc::sync_channel::<Vec<MolangVariables>>(0);
        let (result, results) = std::sync::mpsc::sync_channel(0);
        let sources = &sources;
        scope.spawn(move || {
            for _ in 0..3 {
                let mut copies = requests.recv().unwrap();
                let (_, allocated) = test_alloc::measure(|| {
                    for source in sources {
                        copies.push(source.clone());
                    }
                });
                result.send((copies, allocated)).unwrap();
            }
        });
        let mut spare = Vec::with_capacity(OWNERS);
        for round in 0..3 {
            request.send(spare).unwrap();
            let (mut copies, allocated) = results.recv().unwrap();
            if round > 0 {
                assert_eq!(allocated, test_alloc::Allocations::default());
            }
            for (owner, copy) in copies.iter_mut().enumerate() {
                assert_eq!(copy.get(Some(0)), Some(owner as f32));
                assert_eq!(copy.variable(1), sources[owner].variable(1));
                copy.set(Some(0), -1.0);
                assert_eq!(sources[owner].get(Some(0)), Some(owner as f32));
            }
            copies.clear();
            spare = copies;
        }
    });
}

#[test]
fn ui_import_keeps_local_values_and_the_random_stream() {
    let layout = VariableLayout {
        variable_count: 100,
        temp_count: 1,
        ..Default::default()
    };
    let mut world = layout.fresh(7);
    world.set(Some(1), 1.0);
    let mut ui = world.clone();
    ui.set(Some(1), 8.0);
    ui.set(Some(3), 4.0);
    let seed = ui.random_state();
    world.capture_writes();
    world.next_random();
    world.set(Some(2), 9.0);
    for (place, value) in [
        (Place::Variable(1), MolangValue::Number(1.0)),
        (Place::Variable(65), MolangValue::String(Arc::from("map"))),
        (Place::Variable(99), MolangValue::ActorReference(42)),
        (Place::Temporary(0), MolangValue::Number(5.0)),
    ] {
        world.store(place, value).unwrap();
    }
    ui.import_script_writes(&world);
    assert_eq!(
        ui.get(Some(1)),
        Some(1.0),
        "an unchanged world write still replaces the UI's value"
    );
    assert_eq!(ui.variable(2), None, "engine inputs stay local");
    assert_eq!(ui.get(Some(3)), Some(4.0));
    assert_eq!(ui.variable(65), world.variable(65));
    assert_eq!(ui.variable(99), world.variable(99));
    assert_eq!(ui.read(Place::Temporary(0)), None);
    assert_eq!(ui.random_state(), seed);
}

#[test]
fn frame_leases_journal_each_persistent_slot_once_and_preserve_nested_temps() {
    let layout = VariableLayout {
        variable_count: 130,
        temp_count: 2,
        ..Default::default()
    };
    let mut source = layout.fresh(7);
    source.set_string(Some(0), "baseline");
    source.set_actor_reference(Some(129), 42);
    let mut pool = frame::FrameVariables::default();
    for _ in 0..3 {
        let mut lease = pool.lease(&source);
        assert_eq!(lease.variable(0), source.variable(0));
        assert_eq!(lease.variable(129), source.variable(129));
        assert_eq!(lease.variable(64), None);
        assert_eq!(lease.read(Place::Temporary(0)), None);
        for value in 0..128 {
            lease.set(Some(0), value as f32);
            lease.clear(Some(129));
            lease.set_string(Some(64), "scratch");
            lease.clear_temporaries();
            lease
                .store(Place::Temporary(0), MolangValue::Number(value as f32))
                .unwrap();
        }
        {
            let mut nested = lease.isolate();
            nested.clear_temporaries();
            nested
                .store(Place::Temporary(1), MolangValue::ActorReference(3))
                .unwrap();
            nested.set_string(Some(0), "nested");
            nested.set(Some(0), 8.0);
            assert_eq!(nested.frame.as_ref().unwrap().undo.len(), 1);
        }
        assert_eq!(lease.get(Some(0)), Some(127.0));
        assert_eq!(
            lease.read(Place::Temporary(0)),
            Some(MolangValue::Number(127.0))
        );
        assert_eq!(lease.read(Place::Temporary(1)), None);
        assert_eq!(lease.frame.as_ref().unwrap().undo.len(), 3);
    }
}

#[test]
fn unsampled_baselines_copy_nothing_and_only_the_newest_one_is_leased() {
    let mut pool = frame::FrameVariables::default();
    let mut source = MolangVariables::slots(1);
    source.set(Some(0), 1.0);
    drop(pool.lease(&source));
    super::super::selection_work::take();
    for value in 2..=10 {
        source = MolangVariables::slots(1);
        source.set(Some(0), value as f32);
        pool.rebase();
    }
    assert_eq!(super::super::selection_work::take().copied, 0);
    for _ in 0..3 {
        assert_eq!(pool.lease(&source).get(Some(0)), Some(10.0));
    }
    assert_eq!(super::super::selection_work::take().copied, 1);
    source.set(Some(0), 11.0);
    assert_eq!(pool.lease(&source).get(Some(0)), Some(11.0));
}

#[test]
fn nested_effects_recycle_both_buffers_and_keep_outer_writes() {
    let mut variables = MolangVariables::slots(130);
    let mut effects = MolangEffects::default();
    let mut spare = Vec::new();
    let outer = variables.begin_effects();
    variables
        .store(Place::Variable(0), MolangValue::Number(-0.0))
        .unwrap();
    for (round, slot) in [129, 64, 129, 64].into_iter().enumerate() {
        let (bitmap, allocations) = test_alloc::measure(|| {
            let capture = variables.begin_effects_in(spare);
            variables
                .store(Place::Variable(slot), MolangValue::Number(slot as f32))
                .unwrap();
            variables.finish_effects_in(capture, &mut effects)
        });
        if round > 0 {
            assert_eq!(allocations, test_alloc::Allocations::default());
        }
        spare = bitmap;
        assert!(
            matches!(&effects.writes[..], [(Place::Variable(index), Some(MolangValue::Number(value)))] if *index == slot && *value == slot as f32)
        );
    }
    assert_eq!(variables.finish_effects(outer).writes.len(), 3);
}
