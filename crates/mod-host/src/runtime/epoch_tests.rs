use super::*;

#[test]
fn epoch_traps_quarantine_callbacks_before_output_is_committed() {
    let (engine, _ticker) = crate::execution::engine().unwrap();
    let mut instance = Instance::new(
        &engine,
        br#"(component
            (core module $code
                (memory 1)
                (func (export "init"))
                (func (export "frame") (loop $work
                    i32.const 0 i32.const 0 i32.const 65536 memory.fill br $work)))
            (core instance $run (instantiate $code))
            (func (export "init") (canon lift (core func $run "init")))
            (func (export "frame") (canon lift (core func $run "frame"))))"#,
        ModGrants::default(),
        String::new(),
        Declared::default(),
        None,
    )
    .unwrap();
    let result = instance.run(u64::MAX, commit, |exports, store| {
        // Explicitly expire this newly armed callback without waiting on wall time.
        store.epoch_deadline_callback(|_| Err(wasmtime::Trap::Interrupt.into()));
        store.set_epoch_deadline(0);
        exports.frame(store)
    });
    assert!(result.is_err());
    assert!(!instance.is_active());
    assert!(instance.label().is_none());
}

/// Unscheduled resumable frames run synchronously to completion in `Instance::run`, so neither
/// wall-clock epoch ticks nor fuel yield intervals may trigger async yield allocations.
#[test]
fn unscheduled_frames_do_not_yield_or_allocate_on_epoch_ticks_or_fuel_slices() {
    let (engine, _ticker) = crate::execution::engine().unwrap();
    let loop_component = |iterations: u32| {
        format!(
            r#"(component
                (core module $code
                    (func (export "init"))
                    (func (export "frame")
                        (local $left i32)
                        i32.const {iterations} local.set $left
                        (loop $work
                            local.get $left i32.const 1 i32.sub local.tee $left br_if $work)))
                (core instance $run (instantiate $code))
                (func (export "init") (canon lift (core func $run "init")))
                (func (export "frame") (canon lift (core func $run "frame"))))"#
        )
    };
    let mut short = Instance::new(
        &engine,
        loop_component(2).as_bytes(),
        ModGrants::default(),
        String::new(),
        Declared::default(),
        None,
    )
    .unwrap();
    let mut long = Instance::new(
        &engine,
        loop_component(12_000).as_bytes(),
        ModGrants::default(),
        String::new(),
        Declared::default(),
        None,
    )
    .unwrap();

    let run_once = |instance: &mut Instance, tick_epoch: bool| {
        let mut allocations = 0;
        for _ in 0..3 {
            allocations = test_alloc::count(|| {
                instance
                    .run(FRAME_FUEL, commit, |exports, store| {
                        if tick_epoch {
                            store.engine().increment_epoch();
                        }
                        exports.frame(store)
                    })
                    .unwrap()
            })
            .1;
            assert!(instance.is_active());
        }
        allocations
    };

    let baseline = run_once(&mut short, false);
    assert_eq!(
        run_once(&mut short, true),
        baseline,
        "an epoch tick during an unscheduled frame must not allocate a yield future"
    );
    assert_eq!(
        run_once(&mut long, false),
        baseline,
        "crossing a fuel yield interval during an unscheduled frame must not allocate a yield future"
    );
    assert_eq!(
        run_once(&mut long, true),
        baseline,
        "epoch ticks and fuel slices together must not allocate yield futures"
    );
}
