//! Engine policy and the wall-clock backstop shared by local and server components.

use anyhow::{Context, Result};
use std::{
    io,
    panic::{self, AssertUnwindSafe},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use wasmtime::{Config, Engine, Store, Trap, UpdateDeadline};

const EPOCH_PERIOD: Duration = Duration::from_millis(10);
const CALLBACK_DEADLINE: Duration = Duration::from_millis(250);
const LOAD_DEADLINE: Duration = Duration::from_secs(2);
/// Bytes one canonical guest-to-host call may copy, before host import validation.
pub(crate) const HOSTCALL_BYTES: usize = 1024 * 1024;

/// Stops and joins only the ticker owned by this engine.
pub(crate) struct EpochTicker {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

/// Runtime-varying configuration of the personal-mod engine. Fixed options are owned below.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EnginePolicy {
    pub backtrace: bool,
}

impl EnginePolicy {
    /// Captures configuration once so a cached component cannot outlive its engine policy.
    pub fn current() -> Self {
        Self {
            backtrace: std::env::var_os("CINNABAR_MOD_BACKTRACE").is_some(),
        }
    }
}

/// Threads that compile one mod, so that Wasmtime never hands its functions to the global rayon
/// pool, whose few threads frame work waits on. Dropping them stops and joins them.
pub(crate) struct CompileWorkers {
    pool: Option<rayon::ThreadPool>,
    threads: Vec<JoinHandle<()>>,
}

impl CompileWorkers {
    /// Starts `count` threads with `spawn`. The caller compiles alone when one is enough or when
    /// they cannot all start.
    fn start(
        count: usize,
        mut spawn: impl FnMut(rayon::ThreadBuilder) -> io::Result<JoinHandle<()>>,
    ) -> Self {
        let mut threads = Vec::new();
        let pool = (count > 1)
            .then(|| {
                rayon::ThreadPoolBuilder::new()
                    .num_threads(count)
                    .spawn_handler(|worker| {
                        threads.push(spawn(worker)?);
                        Ok(())
                    })
                    .build()
                    .ok()
            })
            .flatten();
        Self { pool, threads }
    }

    /// Runs one compile of `binary`. The workers have ended when this returns. The caller blocks,
    /// where `install` would make a rayon worker run its own pool's queued jobs meanwhile: one
    /// could need a lock that the caller holds.
    pub(crate) fn compile<T: Send + 'static>(
        self,
        engine: &Engine,
        binary: &[u8],
        program: impl FnOnce(&Engine, &[u8]) -> T + Send + 'static,
    ) -> T {
        let Some(pool) = &self.pool else {
            return program(engine, binary);
        };
        let (engine, binary) = (engine.clone(), binary.to_vec());
        let (done, compiled) = mpsc::channel();
        pool.spawn(move || {
            let compile = AssertUnwindSafe(move || program(&engine, &binary));
            let _ = done.send(panic::catch_unwind(compile));
        });
        compiled
            .recv()
            .expect("a compile worker reports its result")
            .unwrap_or_else(|panic| panic::resume_unwind(panic))
    }
}

impl Drop for CompileWorkers {
    fn drop(&mut self) {
        drop(self.pool.take());
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

fn spawn_compile_worker(worker: rayon::ThreadBuilder) -> io::Result<JoinHandle<()>> {
    thread::Builder::new()
        .name(format!("mod-compile-{}", worker.index()))
        .spawn(|| worker.run())
}

/// Threads that compile one mod on this machine, or on the smaller one a diagnostic run asks for.
fn available_compile_threads() -> usize {
    compile_threads(cpu_cores::available())
}

/// A quarter of the logical processors, leaving the rest to the running game.
const fn compile_threads(cores: usize) -> usize {
    if cores < 8 { 1 } else { cores / 4 }
}

/// Builds the personal-mod engine for tests, compiling on the calling thread.
#[cfg(test)]
pub(crate) fn engine() -> Result<(Engine, EpochTicker)> {
    let (engine, ticker, _) = metered_engine(EnginePolicy::current(), true, 1)?;
    Ok((engine, ticker))
}

/// Builds a fuel-metered asynchronous personal-mod engine with epoch checks and a bounded guest
/// stack, in exactly the configuration captured in a personal component cache key. Its one
/// compile runs on the returned workers.
pub(crate) fn engine_with_policy(
    policy: EnginePolicy,
) -> Result<(Engine, EpochTicker, CompileWorkers)> {
    metered_engine(policy, true, available_compile_threads())
}

/// Keeps server bundles on their synchronous callback contract. They compile inside the
/// contained helper, which has one core and few threads, so they compile serially.
pub(crate) fn synchronous_engine() -> Result<(Engine, EpochTicker)> {
    let (engine, ticker, _) = metered_engine(EnginePolicy::current(), false, 1)?;
    Ok((engine, ticker))
}

/// Shares fixed sandbox limits while selecting the execution interface.
fn metered_engine(
    policy: EnginePolicy,
    asynchronous: bool,
    compile_threads: usize,
) -> Result<(Engine, EpochTicker, CompileWorkers)> {
    let mut config = Config::new();
    config
        .wasm_component_model(true)
        .async_support(asynchronous)
        .consume_fuel(true)
        .epoch_interruption(true)
        .wasm_backtrace(policy.backtrace)
        .wasm_memory64(false)
        .wasm_multi_memory(false)
        .wasm_relaxed_simd(false)
        .max_wasm_stack(256 * 1024);
    ticking_engine(config, compile_threads)
}

/// Builds the trusted packet-mod engine: wall-clock deadlines instead of fuel, and the deeper
/// stack a language runtime's guest needs. Its one compile runs on the returned workers.
pub(crate) fn trusted_engine() -> Result<(Engine, EpochTicker, CompileWorkers)> {
    let mut config = Config::new();
    config
        .wasm_component_model(true)
        .consume_fuel(false)
        .async_support(true)
        .epoch_interruption(true)
        .wasm_memory64(false)
        .wasm_relaxed_simd(false)
        .max_wasm_stack(1024 * 1024);
    ticking_engine(config, available_compile_threads())
}

/// Creates an engine, the ticker thread that advances its epoch for deadline checks, and the
/// workers for its compile. The ticker starts first, so the optional workers never take its
/// place at a thread limit.
fn ticking_engine(
    mut config: Config,
    compile_threads: usize,
) -> Result<(Engine, EpochTicker, CompileWorkers)> {
    let (built, engine) = mpsc::channel::<Engine>();
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = Arc::clone(&stop);
    let worker = thread::Builder::new()
        .name("mod-epoch-ticker".into())
        .spawn(move || {
            let Ok(ticking) = engine.recv() else {
                return;
            };
            let start = Instant::now();
            let mut ticks = 0;
            while !stopped.load(Ordering::Acquire) {
                thread::park_timeout(EPOCH_PERIOD);
                let due = start.elapsed().as_nanos() / EPOCH_PERIOD.as_nanos();
                for _ in ticks..due {
                    ticking.increment_epoch();
                }
                ticks = due;
            }
        })
        .context("start mod epoch ticker")?;
    let workers = CompileWorkers::start(compile_threads, spawn_compile_worker);
    config.parallel_compilation(workers.pool.is_some());
    let engine = Engine::new(&config)?;
    built
        .send(engine.clone())
        .context("start mod epoch ticker")?;
    Ok((
        engine,
        EpochTicker {
            stop,
            worker: Some(worker),
        },
        workers,
    ))
}

/// Restores fuel and a fresh epoch deadline before guest execution, including post-return.
pub(crate) fn arm<T>(store: &mut Store<T>, fuel: u64, loading: bool) -> Result<()> {
    let start = Instant::now();
    arm_with_elapsed(store, fuel, loading, move || start.elapsed())
}

/// Arms a store using elapsed callback time, so delayed idle ticks cannot expire fresh work.
fn arm_with_elapsed<T>(
    store: &mut Store<T>,
    fuel: u64,
    loading: bool,
    elapsed: impl FnMut() -> Duration + Send + Sync + 'static,
) -> Result<()> {
    store.set_hostcall_fuel(HOSTCALL_BYTES);
    store.set_fuel(fuel)?;
    if store.engine().is_async() {
        store.fuel_async_yield_interval(None)?;
    }
    let deadline = if loading {
        LOAD_DEADLINE
    } else {
        CALLBACK_DEADLINE
    };
    arm_deadline_with_elapsed(store, deadline, elapsed);
    Ok(())
}

/// Gives the next guest call `deadline` of wall-clock time, without touching fuel.
pub(crate) fn arm_deadline<T>(store: &mut Store<T>, deadline: Duration) {
    let start = Instant::now();
    arm_deadline_with_elapsed(store, deadline, move || start.elapsed());
}

/// Interrupts guest code once `elapsed` reaches `deadline`, checked at each epoch tick.
fn arm_deadline_with_elapsed<T>(
    store: &mut Store<T>,
    deadline: Duration,
    mut elapsed: impl FnMut() -> Duration + Send + Sync + 'static,
) {
    store.epoch_deadline_callback(move |_| {
        let remaining = deadline.saturating_sub(elapsed());
        if remaining.is_zero() {
            return Err(Trap::Interrupt.into());
        }
        Ok(UpdateDeadline::Continue(epoch_ticks(remaining)))
    });
    store.set_epoch_deadline(epoch_ticks(deadline));
}

/// Runs import-synchronous async work to completion without creating an executor or worker.
/// These futures can only suspend for Wasmtime's cooperative fuel or epoch yields.
pub(crate) fn complete<T>(future: impl std::future::Future<Output = T>) -> T {
    use std::task::{Context, Poll, Waker};
    let mut future = std::pin::pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
    }
}

/// Arms one cumulative invocation limit; resumes never replenish either fuel allowance.
/// Calls yield every fuel interval and, when `epoch_yields` is set, on each wall-clock epoch
/// tick. Without it, ticks extend the deadline in place so only fuel decides yield points.
pub(crate) fn arm_resumable<T>(store: &mut Store<T>, fuel: u64, epoch_yields: bool) -> Result<()> {
    store.set_hostcall_fuel(HOSTCALL_BYTES);
    store.set_fuel(fuel)?;
    store.fuel_async_yield_interval(Some(25_000))?;
    if epoch_yields {
        store.epoch_deadline_async_yield_and_update(1);
    } else {
        store.epoch_deadline_callback(|_| Ok(UpdateDeadline::Continue(1)));
    }
    store.set_epoch_deadline(1);
    Ok(())
}

/// Rounds a positive remaining duration up to whole ticker periods.
fn epoch_ticks(duration: Duration) -> u64 {
    duration.as_nanos().div_ceil(EPOCH_PERIOD.as_nanos()) as u64
}

impl Drop for EpochTicker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;
    use wasmtime::{Instance, Module, Trap};

    /// Simulates a delayed ticker catching up past either deadline without advancing time.
    fn catch_up(engine: &Engine) {
        let ticks = epoch_ticks(LOAD_DEADLINE);
        for _ in 0..=ticks {
            engine.increment_epoch();
        }
    }

    /// Holds every thread of the global rayon pool until dropped.
    pub(crate) struct BusyGlobalPool(Arc<std::sync::Barrier>);

    impl BusyGlobalPool {
        pub(crate) fn new() -> Self {
            let barrier = Arc::new(std::sync::Barrier::new(rayon::current_num_threads() + 1));
            let held = Arc::clone(&barrier);
            rayon::spawn_broadcast(move |_| {
                held.wait();
                held.wait();
            });
            barrier.wait();
            Self(barrier)
        }
    }

    impl Drop for BusyGlobalPool {
        fn drop(&mut self) {
            self.0.wait();
        }
    }

    /// Frame work waits on the global pool, so no compile may queue there.
    #[test]
    fn compiles_finish_while_the_global_pool_is_busy() {
        const COMPONENT: &[u8] = b"(component (core module (func) (func)))";
        const MODULE: &str = "(module (func) (func))";
        type Compile = fn() -> Result<()>;
        let compiles: [(&str, Compile); 2] = [
            ("personal", || {
                let source = crate::Source::Component("busy-global-pool.wat".into());
                crate::compiled::CompiledComponent::get(&source, COMPONENT, COMPONENT).map(drop)
            }),
            ("server", || {
                let (engine, _ticker) = synchronous_engine()?;
                Module::new(&engine, MODULE).map(drop)
            }),
        ];
        let _busy = BusyGlobalPool::new();
        for (name, run) in compiles {
            let compiled = thread::spawn(run);
            test_time::eventually(&format!("the {name} compile to finish"), || {
                compiled.is_finished()
            });
            compiled.join().unwrap().unwrap();
        }
    }

    /// The next compile must find the threads of the previous one gone.
    #[test]
    fn workers_have_ended_when_a_compile_returns() {
        thread_local! {
            static HELD: std::cell::RefCell<Option<Arc<()>>> = const { std::cell::RefCell::new(None) };
        }
        let engine = Engine::default();
        for _ in 0..100 {
            let live = Arc::new(());
            let held = Arc::downgrade(&live);
            let workers = CompileWorkers::start(4, spawn_compile_worker);
            workers.compile(&engine, &[], move |_, _| {
                rayon::broadcast(|_| HELD.set(held.upgrade()));
                assert_eq!(held.strong_count(), 5);
            });
            assert_eq!(Arc::strong_count(&live), 1);
        }
    }

    /// At a thread limit a mod compiles on its caller, as it does on a small machine.
    #[test]
    fn a_compile_survives_workers_that_cannot_start() {
        let engine = Engine::default();
        for allowed in 0..4 {
            let mut started = 0;
            let workers = CompileWorkers::start(4, |worker| {
                if started == allowed {
                    return Err(io::ErrorKind::WouldBlock.into());
                }
                started += 1;
                spawn_compile_worker(worker)
            });
            assert!(workers.pool.is_none());
            let compiled_on = workers.compile(&engine, &[], |_, _| thread::current().id());
            assert_eq!(compiled_on, thread::current().id());
        }
    }

    /// A rayon worker that compiles a mod may hold a lock that its pool's next job takes.
    #[test]
    fn a_compile_never_runs_its_callers_queued_jobs() {
        let engine = Engine::default();
        let callers = rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap();
        for _ in 0..100 {
            let workers = CompileWorkers::start(2, spawn_compile_worker);
            let ran = Arc::new(AtomicBool::new(false));
            let queued = Arc::clone(&ran);
            let ran_during_compile = callers.install(|| {
                rayon::spawn(move || queued.store(true, Ordering::Release));
                workers.compile(&engine, &[], |_, _| ());
                ran.load(Ordering::Acquire)
            });
            assert!(!ran_during_compile);
        }
    }

    /// A panic in a compile reaches the caller instead of ending the process.
    #[test]
    fn a_compile_panic_reaches_its_caller() {
        let workers = CompileWorkers::start(2, spawn_compile_worker);
        let panicked = panic::catch_unwind(AssertUnwindSafe(|| {
            workers.compile(&Engine::default(), &[], |_, _| panic!("compile"));
        }));
        assert_eq!(panicked.unwrap_err().downcast_ref(), Some(&"compile"));
    }

    /// A run capped to four cores compiles as a machine with four cores does.
    #[test]
    fn a_core_cap_makes_mods_compile_serially() {
        const CAP: &str = "4";
        if std::env::var(cpu_cores::CORES_ENV).as_deref() == Ok(CAP) {
            let (_, _ticker, personal) = engine_with_policy(EnginePolicy::current()).unwrap();
            let (_, _ticker, packet) = trusted_engine().unwrap();
            assert!(personal.pool.is_none() && packet.pool.is_none());
            return;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "execution::tests::a_core_cap_makes_mods_compile_serially",
            ])
            .env(cpu_cores::CORES_ENV, CAP)
            .output()
            .unwrap();
        let report = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{report}");
        assert!(report.contains("1 passed"), "{report}");
    }

    /// A compile never takes more than a quarter of the machine.
    #[test]
    fn compile_threads_leave_most_cores_to_the_game() {
        for (cores, threads) in [(1, 1), (4, 1), (8, 2), (16, 4), (32, 8)] {
            assert_eq!(compile_threads(cores), threads, "{cores}");
        }
    }

    #[test]
    fn epochs_interrupt_bulk_memory_work_and_deadlines_can_be_rearmed() {
        let (engine, _ticker) = synchronous_engine().unwrap();
        let module = Module::new(
            &engine,
            r#"(module
            (memory 1)
            (func (export "work") (loop $work
                i32.const 0 i32.const 0 i32.const 65536 memory.fill br $work))
            (func (export "idle")))"#,
        )
        .unwrap();
        let mut store = Store::new(&engine, ());
        arm(&mut store, u64::MAX, true).unwrap();
        let instance = Instance::new(&mut store, &module, &[]).unwrap();
        let work = instance
            .get_typed_func::<(), ()>(&mut store, "work")
            .unwrap();
        let idle = instance
            .get_typed_func::<(), ()>(&mut store, "idle")
            .unwrap();
        for loading in [true, false] {
            arm_with_elapsed(&mut store, u64::MAX, loading, || LOAD_DEADLINE).unwrap();
            catch_up(&engine);
            let error = work.call(&mut store, ()).unwrap_err();
            assert_eq!(error.downcast_ref::<Trap>(), Some(&Trap::Interrupt));
            arm_with_elapsed(&mut store, u64::MAX, loading, || Duration::ZERO).unwrap();
            idle.call(&mut store, ()).unwrap();
        }
    }

    #[test]
    fn idle_catch_up_preserves_work_until_its_elapsed_deadline() {
        let (engine, _ticker) = synchronous_engine().unwrap();
        let module = Module::new(&engine, "(module (func (export \"idle\")))").unwrap();
        let mut store = Store::new(&engine, ());
        arm_with_elapsed(&mut store, u64::MAX, true, || Duration::ZERO).unwrap();
        let instance = Instance::new(&mut store, &module, &[]).unwrap();
        let idle = instance
            .get_typed_func::<(), ()>(&mut store, "idle")
            .unwrap();
        for loading in [true, false] {
            let elapsed = Arc::new(AtomicU64::new(0));
            let clock = Arc::clone(&elapsed);
            arm_with_elapsed(&mut store, u64::MAX, loading, move || {
                Duration::from_nanos(clock.load(Ordering::Acquire))
            })
            .unwrap();
            catch_up(&engine);
            idle.call(&mut store, ()).unwrap();

            let deadline = if loading {
                LOAD_DEADLINE
            } else {
                CALLBACK_DEADLINE
            };
            elapsed.store(deadline.as_nanos() as u64 - 1, Ordering::Release);
            catch_up(&engine);
            idle.call(&mut store, ()).unwrap();

            elapsed.store(deadline.as_nanos() as u64, Ordering::Release);
            catch_up(&engine);
            let error = idle.call(&mut store, ()).unwrap_err();
            assert_eq!(error.downcast_ref::<Trap>(), Some(&Trap::Interrupt));
        }
    }

    #[test]
    fn unneeded_memory_proposals_are_refused() {
        let (engine, _ticker) = synchronous_engine().unwrap();
        for source in [
            "(module (memory i64 1))",
            "(module (memory 1) (memory 1))",
            "(module (memory 1 1 shared))",
        ] {
            assert!(Module::new(&engine, source).is_err());
        }
    }

    #[test]
    fn epoch_deadline_covers_core_start_functions() {
        let (engine, _ticker) = synchronous_engine().unwrap();
        let module = Module::new(
            &engine,
            "(module (func $start (loop $work br $work)) (start $start))",
        )
        .unwrap();
        let mut store = Store::new(&engine, ());
        arm_with_elapsed(&mut store, u64::MAX, true, || LOAD_DEADLINE).unwrap();
        catch_up(&engine);
        let error = Instance::new(&mut store, &module, &[]).err().unwrap();
        assert_eq!(error.downcast_ref::<Trap>(), Some(&Trap::Interrupt));
    }
}
