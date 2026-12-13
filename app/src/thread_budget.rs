//! Process thread budget. World streaming sizes its own pool in chunk-pipeline; these
//! pools stay small so the frame and world workers are not oversubscribed.

use bevy::app::{TaskPoolOptions, TaskPoolPlugin, TaskPoolThreadAssignmentPolicy};

#[cfg(any(target_os = "android", test))]
mod android;
#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "android")]
use android as frame_priority;
#[cfg(target_os = "macos")]
use macos as frame_priority;

/// Thread counts for each shared pool on a machine with `cores` logical processors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ThreadBudget {
    /// Transparent sorts and off-thread drops.
    pub(crate) rayon: usize,
    /// Frame systems; the main thread also runs them.
    pub(crate) compute: usize,
    /// Pipeline compilation.
    pub(crate) async_compute: usize,
    pub(crate) io: usize,
}

impl ThreadBudget {
    pub(crate) fn for_cores(cores: usize) -> Self {
        #[cfg(target_os = "android")]
        let cores = chunk_pipeline::android_capped_cores(cores);
        Self {
            rayon: (cores / 4).clamp(1, 2),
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
                    #[cfg(any(target_os = "macos", target_os = "android"))]
                    on_thread_spawn: Some(std::sync::Arc::new(
                        frame_priority::prepare_frame_thread,
                    )),
                    ..fixed(budget.compute)
                },
                ..TaskPoolOptions::default()
            },
        }
    }

    /// Raises frame submission on the render executor's own thread. Android also raises the main
    /// schedule's thread, which the platform starts at normal priority; threads either one spawns
    /// later start at normal priority.
    #[cfg(any(target_os = "macos", target_os = "android"))]
    pub(crate) fn configure_frame_threads(app: &mut bevy::prelude::App) {
        use bevy::{
            ecs::schedule::common_conditions::run_once,
            prelude::IntoScheduleConfigs,
            render::{Render, RenderApp, RenderSystems},
        };
        #[cfg(target_os = "android")]
        app.add_systems(bevy::app::Startup, android::prepare_schedule_thread);
        #[cfg(target_os = "macos")]
        let prepare_render = macos::prepare_render_thread;
        #[cfg(target_os = "android")]
        let prepare_render = android::prepare_schedule_thread;
        if let Some(render) = app.get_sub_app_mut(RenderApp) {
            render.add_systems(
                Render,
                prepare_render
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Shared pools stay small at every gate tier instead of scaling with the core count.
    #[test]
    fn shared_pools_are_sized_for_4_8_and_12_cores() {
        let budget = |rayon, compute, async_compute| ThreadBudget {
            rayon,
            compute,
            async_compute,
            io: 1,
        };
        assert_eq!(ThreadBudget::for_cores(4), budget(1, 2, 1));
        assert_eq!(ThreadBudget::for_cores(8), budget(2, 4, 2));
        assert_eq!(ThreadBudget::for_cores(12), budget(2, 4, 2));
        assert_eq!(ThreadBudget::for_cores(1), budget(1, 2, 1));
    }

    /// Android's capped core budget keeps Bevy compute workers <= 4 and shrinks shared pools.
    #[test]
    fn android_capped_budget_stays_within_performance_cores() {
        let budget = ThreadBudget::for_cores(chunk_pipeline::android_capped_cores(8));
        assert!(budget.compute <= 4);
        assert_eq!(
            budget,
            ThreadBudget {
                rayon: 1,
                compute: 2,
                async_compute: 1,
                io: 1,
            }
        );
    }
}
