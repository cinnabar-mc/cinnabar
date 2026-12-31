//! Process thread budget. World streaming sizes its own pool in chunk-pipeline; these
//! pools stay small so the frame and world workers are not oversubscribed.

use bevy::app::{TaskPoolOptions, TaskPoolPlugin, TaskPoolThreadAssignmentPolicy};

#[cfg(any(target_os = "android", test))]
mod android;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "android")]
use android as frame_priority;
#[cfg(target_os = "macos")]
use macos as frame_priority;
#[cfg(windows)]
use windows as frame_priority;

/// Pipeline compile workers for a software-rendered client, whose shaders compile on the CPU at every
/// launch.
const COMPILE_WORKERS_ENV: &str = "CINNABAR_COMPILE_WORKERS";

/// Thread counts for each shared pool on a machine with `cores` logical processors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ThreadBudget {
    /// Actor animation helpers, transparent sorts and off-thread drops.
    pub(crate) rayon: usize,
    /// Frame systems; the main thread also runs them.
    pub(crate) compute: usize,
    /// Pipeline compilation.
    pub(crate) async_compute: usize,
    pub(crate) io: usize,
}

impl ThreadBudget {
    pub(crate) fn for_cores(cores: usize) -> Self {
        // Add one helper per pair of cores above six. Keep one worker for sorts and drops.
        let helpers = (cores.saturating_sub(6) / 2).min(actor_animation::MAX_HELPERS);
        Self {
            rayon: helpers + 1,
            compute: (cores / 2).clamp(2, 4),
            async_compute: if cores > 4 { 2 } else { 1 },
            io: 1,
        }
    }

    fn current() -> Self {
        let cores = chunk_pipeline::logical_cores();
        let workers = std::env::var(COMPILE_WORKERS_ENV).ok();
        Self::for_cores(cores).with_compile_workers(workers.as_deref(), cores)
    }

    /// Takes a positive compile worker count, at most `cores`; anything else keeps the budget's.
    fn with_compile_workers(mut self, requested: Option<&str>, cores: usize) -> Self {
        let requested = requested.and_then(|value| value.trim().parse::<usize>().ok());
        if let Some(workers) = requested.filter(|&workers| workers > 0) {
            self.async_compute = workers.min(cores);
        }
        self
    }

    pub(crate) fn task_pool_plugin() -> TaskPoolPlugin {
        let budget = Self::current();
        let fixed = |threads| TaskPoolThreadAssignmentPolicy {
            min_threads: threads,
            max_threads: threads,
            percent: 1.0,
            on_thread_spawn: None,
            on_thread_destroy: None,
        };
        TaskPoolPlugin {
            task_pool_options: TaskPoolOptions {
                io: fixed(budget.io),
                async_compute: fixed(budget.async_compute),
                compute: TaskPoolThreadAssignmentPolicy {
                    #[cfg(any(target_os = "macos", target_os = "android", windows))]
                    on_thread_spawn: Some(std::sync::Arc::new(
                        frame_priority::prepare_frame_thread,
                    )),
                    ..fixed(budget.compute)
                },
                ..TaskPoolOptions::default()
            },
        }
    }

    /// Raises frame submission on the render executor's own thread. Android and Windows also raise
    /// the main schedule's thread, which they start at normal priority; threads either one spawns
    /// later start at normal priority.
    #[cfg(any(target_os = "macos", target_os = "android", windows))]
    pub(crate) fn configure_frame_threads(app: &mut bevy::prelude::App) {
        use bevy::{
            ecs::schedule::common_conditions::run_once,
            prelude::IntoScheduleConfigs,
            render::{Render, RenderApp, RenderSystems},
        };
        #[cfg(any(target_os = "android", windows))]
        app.add_systems(bevy::app::Startup, prepare_schedule_thread);
        #[cfg(windows)]
        app.init_resource::<windows::ProcessPerformanceBoost>()
            .add_systems(bevy::app::Update, windows::sync_process_performance_boost);
        if let Some(render) = app.get_sub_app_mut(RenderApp) {
            render.add_systems(
                Render,
                prepare_schedule_thread
                    .run_if(run_once)
                    .before(RenderSystems::ExtractCommands),
            );
        }
    }

    /// Must run before anything touches the global rayon pool.
    /// Later calls, such as `run` after a setup-activity preload, do nothing.
    pub(crate) fn configure_global_rayon() {
        static CONFIGURED: std::sync::Once = std::sync::Once::new();
        CONFIGURED.call_once(|| {
            let threads = Self::current().rayon;
            if let Err(error) = rayon::ThreadPoolBuilder::new()
                .num_threads(threads)
                .thread_name(|index| format!("rayon-{index}"))
                .build_global()
            {
                bevy::log::warn!("global rayon pool was already configured: {error}");
            }
        });
    }
}

/// Exclusive execution keeps this one-time policy on the schedule's own thread.
#[cfg(any(target_os = "macos", target_os = "android", windows))]
fn prepare_schedule_thread(_world: &mut bevy::prelude::World) {
    frame_priority::prepare_frame_thread();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shared pools stay small at every size instead of scaling with the core count.
    #[test]
    fn shared_pools_stop_growing_at_twelve_cores() {
        let budget = |rayon, compute, async_compute| ThreadBudget {
            rayon,
            compute,
            async_compute,
            io: 1,
        };
        for cores in [1, 2, 4] {
            assert_eq!(ThreadBudget::for_cores(cores), budget(1, 2, 1), "{cores}");
        }
        assert_eq!(ThreadBudget::for_cores(6), budget(1, 3, 2));
        for cores in [8, 9] {
            assert_eq!(ThreadBudget::for_cores(cores), budget(2, 4, 2), "{cores}");
        }
        for cores in [10, 11] {
            assert_eq!(ThreadBudget::for_cores(cores), budget(3, 4, 2), "{cores}");
        }
        for cores in [12, 15, 16, 24, 32] {
            assert_eq!(ThreadBudget::for_cores(cores), budget(4, 4, 2), "{cores}");
        }
    }

    /// A requested count changes only the compile workers; malformed or zero ones change nothing.
    #[test]
    fn compile_workers_follow_a_valid_request_up_to_the_core_count() {
        let budget = ThreadBudget::for_cores(12);
        for (requested, async_compute) in [
            (None, 2),
            (Some("6"), 6),
            (Some("1"), 1),
            (Some("64"), 12),
            (Some("0"), 2),
            (Some("six"), 2),
        ] {
            let expected = ThreadBudget {
                async_compute,
                ..budget
            };
            assert_eq!(
                budget.with_compile_workers(requested, 12),
                expected,
                "{requested:?}"
            );
        }
    }

    /// A crowded tick's helpers fit beside the main and render threads and a full world pool.
    #[test]
    fn actor_helpers_fit_beside_the_frame_threads_and_world_pool() {
        const MAIN_AND_RENDER: usize = 2;
        for cores in 8..=64 {
            let helpers = ThreadBudget::for_cores(cores).rayon - 1;
            let world = chunk_pipeline::world_worker_threads(cores);
            assert!(helpers <= actor_animation::MAX_HELPERS, "{cores}");
            assert!(MAIN_AND_RENDER + world + helpers <= cores, "{cores}");
        }
    }
}
