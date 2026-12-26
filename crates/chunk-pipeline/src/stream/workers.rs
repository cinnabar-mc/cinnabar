mod mailbox;
#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(not(target_arch = "wasm32"))]
mod priority;
mod scratch;
pub(crate) use scratch::WorkerScratch;
#[cfg(feature = "tracy")]
mod queue_lock;
#[cfg(not(target_arch = "wasm32"))]
use native::{now, restore_lowered_job};
#[cfg(feature = "tracy")]
use queue_lock::QueueGuard;
use simulation_clock::Moment;

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard};
use std::time::Duration;

use crossbeam_channel::Sender;
pub(in crate::stream) use mailbox::{Mailbox, MailboxSender, result_mailbox};

#[cfg(not(feature = "tracy"))]
type QueueGuard<'a> = MutexGuard<'a, Queues>;

/// Decode, mesh and light each need a thread to progress, even where that leaves no headroom.
const MIN_WORLD_THREADS: usize = 3;

/// Logical processors left to the main and render threads, then to frame workers, the network
/// core, audio and the OS where the machine has room. Efficiency cores count like any other.
const fn reserved_cores(cores: usize) -> usize {
    match cores {
        0..=4 => 2,
        5..=8 => 4,
        _ => 5,
    }
}

/// A lower lane's oldest job jumps the priority order after waiting this long, so
/// sustained mesh load cannot starve the decode and light work that mesh depends on.
const DECODE_MAX_WAIT: Duration = Duration::from_millis(4);
const LIGHT_MAX_WAIT: Duration = Duration::from_millis(16);

/// One native background worker starts queued light without waiting for it to age.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Worker {
    Foreground,
    Background,
    LightFirst,
}

/// Urgent work precedes all lanes on every worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Lane {
    Mesh,
    Decode,
    Light,
    Summary,
}

impl Lane {
    /// Whether the lane's work may run below frame priority. Light and summaries trail the
    /// frame; mesh and decode gate chunks appearing, so they keep normal priority on any worker.
    const fn below_frame(self) -> bool {
        matches!(self, Self::Light | Self::Summary)
    }
}

/// Thread split for one machine; only background threads take light, so they cap its width.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PoolSize {
    pub(super) foreground: usize,
    pub(super) background: usize,
}

impl PoolSize {
    /// Splits the native pool while keeping the reserved cores free and the minimum light width.
    pub(super) fn for_cores(cores: usize) -> Self {
        let threads = cores
            .saturating_sub(reserved_cores(cores))
            .max(MIN_WORLD_THREADS);
        // Rounded up: initial light gates meshes, and background threads mesh and decode too.
        let background = (threads * 2)
            .div_ceil(3)
            .max(super::MIN_EFFECTIVE_LIGHT_JOB_CAP);
        Self {
            foreground: threads - background,
            background,
        }
    }

    pub(super) const fn threads(self) -> usize {
        self.foreground + self.background
    }
}

type Job = Box<dyn FnOnce(&mut WorkerScratch) + Send + 'static>;
type Queue = VecDeque<(Moment, Job)>;

/// A job a worker took, with whether its lane may run it below frame priority.
struct Taken {
    job: Job,
    #[cfg_attr(
        all(target_arch = "wasm32", not(test)),
        allow(dead_code, reason = "the browser driver has no thread priorities")
    )]
    below_frame: bool,
}

#[derive(Default)]
struct Queues {
    /// Work for a block the local player just changed, with its lane. Every worker takes it
    /// before any lane's backlog, so the change shows at once.
    urgent: VecDeque<(Lane, Job)>,
    mesh: Queue,
    decode: Queue,
    light: Queue,
    summary: Queue,
    shutdown: bool,
    #[cfg(target_arch = "wasm32")]
    observed_at: Moment,
    #[cfg(any(test, target_arch = "wasm32"))]
    foreground_turn: bool,
}

impl Queues {
    /// Adds one lane job with its monotonic submission observation.
    fn push(&mut self, lane: Lane, queued_at: Moment, job: Job) {
        self.queue(lane).push_back((queued_at, job));
    }

    /// The backlog that holds `lane`'s jobs.
    fn queue(&mut self, lane: Lane) -> &mut Queue {
        match lane {
            Lane::Mesh => &mut self.mesh,
            Lane::Decode => &mut self.decode,
            Lane::Light => &mut self.light,
            Lane::Summary => &mut self.summary,
        }
    }

    /// Alternates worker eligibility so overdue light cannot occupy every browser turn.
    #[cfg(any(test, target_arch = "wasm32"))]
    fn take_cooperative(&mut self, now: Moment) -> Option<Job> {
        let job = self
            .foreground_turn
            .then(|| self.take(Worker::Foreground, now))
            .flatten()
            .or_else(|| self.take(Worker::Background, now))
            .map(|taken| taken.job);
        if job.is_some() {
            self.foreground_turn = !self.foreground_turn;
        }
        job
    }

    /// Next job for a worker at time `now`; the clock is a parameter so ageing is testable.
    /// Urgent work comes first on any thread and never runs below frame priority.
    fn take(&mut self, worker: Worker, now: Moment) -> Option<Taken> {
        if let Some((_, job)) = self.urgent.pop_front() {
            return Some(Taken {
                job,
                below_frame: false,
            });
        }
        let overdue = |queue: &Queue, limit| {
            queue
                .front()
                .is_some_and(|(queued, _)| now.saturating_duration_since(*queued) >= limit)
        };
        let background = worker != Worker::Foreground;
        let lane = if (worker == Worker::LightFirst && !self.light.is_empty())
            || (background && overdue(&self.light, LIGHT_MAX_WAIT))
        {
            Lane::Light
        } else if overdue(&self.decode, DECODE_MAX_WAIT) || self.mesh.is_empty() {
            if self.decode.is_empty() && background {
                Lane::Light
            } else {
                Lane::Decode
            }
        } else {
            Lane::Mesh
        };
        let lane = if self.queue(lane).is_empty() && background {
            Lane::Summary
        } else {
            lane
        };
        self.queue(lane).pop_front().map(|(_, job)| Taken {
            job,
            below_frame: lane.below_frame(),
        })
    }
}

#[derive(Default)]
struct Shared {
    queues: Mutex<Queues>,
    ready: Condvar,
    #[cfg(all(test, windows))]
    lowered_locks: std::sync::atomic::AtomicUsize,
}

impl Shared {
    /// Recovers the job queue after poison without discarding accepted work.
    fn lock(&self) -> QueueGuard<'_> {
        #[cfg(feature = "tracy")]
        let owned = tracing::info_span!("stream.queue_owned");
        #[cfg(all(feature = "tracy", not(target_arch = "wasm32")))]
        let wait = tracing::info_span!("stream.worker_wait");
        #[cfg(all(test, windows))]
        if priority::is_lowered() {
            self.lowered_locks
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        let guard = {
            #[cfg(feature = "tracy")]
            let _zone = tracing::info_span!("stream.queue_lock").entered();
            self.queues
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        };
        #[cfg(all(feature = "tracy", not(target_arch = "wasm32")))]
        let guard = QueueGuard::new(guard, owned, wait);
        #[cfg(all(feature = "tracy", target_arch = "wasm32"))]
        let guard = QueueGuard::new(guard, owned);
        guard
    }

    /// Sleeps atomically with queue release, excluding the sleep from lock ownership.
    #[cfg(not(target_arch = "wasm32"))]
    fn wait<'a>(&'a self, guard: QueueGuard<'a>, timeout: Option<Duration>) -> QueueGuard<'a> {
        #[cfg(feature = "tracy")]
        {
            let (guard, owned, wait) = guard.end_ownership();
            let waiting = wait.entered();
            let guard = self.wait_guard(guard, timeout);
            QueueGuard::new(guard, owned, waiting.exit())
        }
        #[cfg(not(feature = "tracy"))]
        self.wait_guard(guard, timeout)
    }

    /// Releases the queue atomically, waking for work or an outstanding scratch deadline.
    #[cfg(not(target_arch = "wasm32"))]
    fn wait_guard<'a>(
        &self,
        guard: MutexGuard<'a, Queues>,
        timeout: Option<Duration>,
    ) -> MutexGuard<'a, Queues> {
        match timeout {
            Some(timeout) => {
                self.ready
                    .wait_timeout(guard, timeout)
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .0
            }
            None => self
                .ready
                .wait(guard)
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        }
    }
}

/// World queues; native light jobs share background workers with streaming.
pub(super) struct WorldPool {
    shared: Arc<Shared>,
    size: PoolSize,
}

/// Threads the world pool runs on a machine with `cores` logical processors.
pub fn world_worker_threads(cores: usize) -> usize {
    PoolSize::for_cores(cores).threads()
}

/// Logical processors the client's pools are sized for: the machine's count, or fewer when
/// [`cpu_cores::CORES_ENV`] asks for a smaller machine.
#[cfg(not(target_arch = "wasm32"))]
pub fn logical_cores() -> usize {
    let available = std::thread::available_parallelism().map_or(1, usize::from);
    worker_core_budget(
        available,
        std::env::var(cpu_cores::CORES_ENV).ok().as_deref(),
        cfg!(target_os = "android"),
    )
}

/// Sizes Android pools for at most four cores, while respecting a smaller available count or override.
#[cfg(any(test, not(target_arch = "wasm32")))]
fn worker_core_budget(available: usize, requested: Option<&str>, android: bool) -> usize {
    let available = if android { available.min(4) } else { available };
    cpu_cores::capped_cores(available, requested)
}

/// Runs pre-stream work on a temporary normal-priority pool sized like the world pool.
/// Falls back to the caller pool if worker threads cannot start.
#[cfg(not(target_arch = "wasm32"))]
pub fn on_idle_world_cores<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    let cores = logical_cores();
    match rayon::ThreadPoolBuilder::new()
        .num_threads(world_worker_threads(cores))
        .thread_name(|index| format!("world-borrowed-{index}"))
        .build()
    {
        Ok(pool) => pool.install(work),
        Err(_) => work(),
    }
}

pub(super) static WORKERS: LazyLock<WorldPool> = LazyLock::new(|| WorldPool::new(pool_size()));

/// The size [`WORKERS`] has on this machine, without starting it.
pub(super) fn pool_size() -> PoolSize {
    #[cfg(not(target_arch = "wasm32"))]
    let cores = logical_cores();
    #[cfg(target_arch = "wasm32")]
    let cores = 1;
    PoolSize::for_cores(cores)
}

impl WorldPool {
    /// Submits detached work to the executor driven by the browser host.
    #[cfg(any(test, target_arch = "wasm32"))]
    fn retire(&self, job: impl FnOnce() + Send + 'static) {
        // Decode ageing also prevents a mesh backlog from retaining evicted allocations.
        self.spawn(Lane::Decode, job);
    }

    /// Creates the queues and starts native threads; the browser driver retains the same jobs.
    fn new(size: PoolSize) -> Self {
        let shared = Arc::new(Shared::default());
        #[cfg(not(target_arch = "wasm32"))]
        native::start(&shared, size);
        Self { shared, size }
    }

    /// Samples native time, or uses the browser driver's latest frame observation.
    fn observed_at(&self) -> Moment {
        #[cfg(not(target_arch = "wasm32"))]
        {
            now()
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.shared.lock().observed_at
        }
    }

    pub(super) const fn size(&self) -> PoolSize {
        self.size
    }

    /// Queued urgent, mesh, decode and light jobs limit new far-tile builds.
    pub(super) fn near_work_pending(&self) -> bool {
        let queues = self.shared.lock();
        !queues.urgent.is_empty()
            || !queues.mesh.is_empty()
            || !queues.decode.is_empty()
            || !queues.light.is_empty()
    }

    /// Accepts a finite job without running it on the submitting thread.
    pub(super) fn spawn(&self, lane: Lane, job: impl FnOnce() + Send + 'static) {
        #[cfg(feature = "tracy")]
        let _zone = tracing::info_span!("stream.queue_submit", ?lane, jobs = 1).entered();
        let queued_at = self.observed_at();
        self.shared
            .lock()
            .push(lane, queued_at, Box::new(move |_| job()));
        // Background-only lanes must wake an eligible worker even if a foreground one waits.
        if matches!(lane, Lane::Light | Lane::Summary) {
            self.shared.ready.notify_all();
        } else {
            self.shared.ready.notify_one();
        }
    }
    /// Publishes a bounded dispatch cohort with one queue lock and one wakeup.
    pub(super) fn batch(&self, lane: Lane) -> DispatchBatch<'_> {
        DispatchBatch {
            pool: self,
            lane,
            jobs: Vec::new(),
        }
    }
}

/// Runs detached work, such as releasing world allocations or building a shared table, on the
/// host's background executor, never on the submitting thread.
pub(super) fn detach(job: impl FnOnce() + Send + 'static) {
    #[cfg(not(target_arch = "wasm32"))]
    rayon::spawn(job);
    #[cfg(target_arch = "wasm32")]
    WORKERS.retire(job);
}

/// Prepared jobs retain independent priority after their shared publication.
pub(super) struct DispatchBatch<'a> {
    pool: &'a WorldPool,
    lane: Lane,
    jobs: Vec<(Moment, bool, Job)>,
}

impl DispatchBatch<'_> {
    /// Adds an independent task without waking or locking the pool yet; an `urgent` one, for a
    /// block the local player just changed, runs ahead of every lane's backlog.
    pub(super) fn spawn(&mut self, urgent: bool, job: impl FnOnce() + Send + 'static) {
        self.spawn_with_scratch(urgent, move |_| job());
    }

    /// Gives a job exclusive access to this worker's retained light and mesh buffers.
    pub(super) fn spawn_with_scratch(
        &mut self,
        urgent: bool,
        job: impl FnOnce(&mut WorkerScratch) + Send + 'static,
    ) {
        self.jobs
            .push((self.pool.observed_at(), urgent, Box::new(job)));
    }
}

impl Drop for DispatchBatch<'_> {
    fn drop(&mut self) {
        if self.jobs.is_empty() {
            return;
        }
        #[cfg(feature = "tracy")]
        let _zone =
            tracing::info_span!("stream.queue_submit", lane = ?self.lane, jobs = self.jobs.len())
                .entered();
        let mut queues = self.pool.shared.lock();
        for (at, urgent, job) in self.jobs.drain(..) {
            if urgent {
                queues.urgent.push_back((self.lane, job));
            } else {
                queues.push(self.lane, at, job);
            }
        }
        drop(queues);
        self.pool.shared.ready.notify_all();
    }
}

impl Drop for WorldPool {
    fn drop(&mut self) {
        self.shared.lock().shutdown = true;
        self.shared.ready.notify_all();
    }
}

/// Where a worker publishes a result; a receiver that has gone away discards it.
pub(super) trait ResultSink<T> {
    /// Publishes a result or drops it if its receiver has gone away.
    fn publish(&self, result: T);
}

impl<T> ResultSink<T> for Sender<T> {
    fn publish(&self, result: T) {
        let _ = self.send(result);
    }
}

impl<T> ResultSink<T> for MailboxSender<T> {
    fn publish(&self, result: T) {
        let _ = self.send(result);
    }
}

impl<T> ResultSink<Vec<T>> for MailboxSender<T> {
    fn publish(&self, results: Vec<T>) {
        self.send_batch(results);
    }
}

/// Restores normal job priority before publishing, so a lowered sender is not left preempted
/// while it holds the queue that other producers and receivers use.
pub(super) fn send_result<T>(tx: &impl ResultSink<T>, result: T) {
    #[cfg(not(target_arch = "wasm32"))]
    restore_lowered_job();
    tx.publish(result);
}

/// Updates the browser observation before a frame submits jobs.
#[cfg(target_arch = "wasm32")]
pub(crate) fn observe(now: Moment) {
    let mut queues = WORKERS.shared.lock();
    queues.observed_at = queues.observed_at.max(now);
}

/// Runs one cooperative turn using native foreground and background eligibility.
#[cfg(any(test, target_arch = "wasm32"))]
fn run_one(shared: &Shared, now: Moment, scratch: &mut WorkerScratch) -> bool {
    let job = shared.lock().take_cooperative(now);
    let Some(job) = job else {
        scratch.release_if_idle(now);
        return false;
    };
    // Matches native workers: a panic cannot silently lose job permits.
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(scratch))).is_err() {
        std::process::abort();
    }
    scratch.finished(now);
    true
}

/// Runs at most one browser world job; the host yields between calls.
#[cfg(target_arch = "wasm32")]
pub(crate) fn run_browser_job(now: Moment, scratch: &mut WorkerScratch) -> bool {
    observe(now);
    let now = WORKERS.shared.lock().observed_at;
    run_one(&WORKERS.shared, now, scratch)
}

#[cfg(test)]
mod tests;
