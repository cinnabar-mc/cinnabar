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

/// Logical processors from which the rayon pool fits every actor animation helper.
const ALL_HELPERS_CORES: usize = 16;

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
        Self {
            // Actor animation leaves one pool thread to sorts and drops.
            rayon: if cores >= ALL_HELPERS_CORES {
                actor_animation::MAX_HELPERS + 1
            } else {
                (cores / 4).clamp(1, 2)
            },
            compute: (cores / 2).clamp(2, 4),
            async_compute: if cores > 4 { 2 } else { 1 },
            io: 1,
        }
    }

    fn current() -> Self {
        Self::for_cores(chunk_pipeline::logical_cores())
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
    fn shared_pools_stop_growing_at_sixteen_cores() {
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
        for cores in [8, 12, 15] {
            assert_eq!(ThreadBudget::for_cores(cores), budget(2, 4, 2), "{cores}");
        }
        for cores in [16, 24, 32] {
            assert_eq!(ThreadBudget::for_cores(cores), budget(4, 4, 2), "{cores}");
        }
    }

    /// A crowded tick's helpers fit beside the main and render threads and a full world pool.
    #[test]
    fn actor_helpers_fit_beside_the_frame_threads_and_world_pool() {
        const MAIN_AND_RENDER: usize = 2;
        for cores in [8, 12, 16, 24, 32, 64] {
            let helpers = ThreadBudget::for_cores(cores).rayon - 1;
            let world = chunk_pipeline::world_worker_threads(cores);
            assert!(helpers <= actor_animation::MAX_HELPERS, "{cores}");
            assert!(MAIN_AND_RENDER + world + helpers <= cores, "{cores}");
        }
    }
}
