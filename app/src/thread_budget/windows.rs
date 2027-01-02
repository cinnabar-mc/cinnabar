//! Windows frame-thread scheduling. Priorities are strict here, so a frame thread at normal
//! priority waits its turn behind decode and mesh workers whenever the machine is full.

use std::mem::size_of_val;

use bevy::{
    prelude::{Query, ResMut, Resource, With},
    window::{PrimaryWindow, Window},
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
    ProcessPowerThrottling, SetProcessInformation, SetThreadInformation, SetThreadPriority,
    THREAD_POWER_THROTTLING_CURRENT_VERSION, THREAD_POWER_THROTTLING_EXECUTION_SPEED,
    THREAD_POWER_THROTTLING_STATE, THREAD_PRIORITY_ABOVE_NORMAL, ThreadPowerThrottling,
};

/// Raises the calling thread one step above normal, below the audio callback. Threads it spawns
/// still start at normal priority.
pub(super) fn prepare_frame_thread() {
    // SAFETY: The pseudo-handle names the calling thread and must not be closed.
    if unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) } == 0 {
        bevy::log::warn!(
            error = %std::io::Error::last_os_error(),
            "could not raise a frame thread's scheduling priority"
        );
    }
    let state = THREAD_POWER_THROTTLING_STATE {
        Version: THREAD_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: THREAD_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: 0,
    };
    // SAFETY: The calling thread's pseudo-handle and typed input live through the call.
    let result = unsafe {
        SetThreadInformation(
            GetCurrentThread(),
            ThreadPowerThrottling,
            std::ptr::from_ref(&state).cast(),
            size_of_val(&state) as u32,
        )
    };
    succeeded(result, "SetThreadInformation");
}

/// Reports a failed scheduling hint without interrupting startup or teardown.
fn succeeded(result: i32, operation: &str) -> bool {
    if result == 0 {
        bevy::log::debug!(operation, error = %std::io::Error::last_os_error(), "scheduling hint failed");
    }
    result != 0
}

/// Process-wide operations are replaceable so tests leave their runner untouched.
pub(super) trait Scheduling {
    fn high_qos(&mut self, enabled: bool);
}

#[derive(Default)]
pub(super) struct CurrentProcess;

impl Scheduling for CurrentProcess {
    fn high_qos(&mut self, enabled: bool) {
        let state = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: if enabled {
                PROCESS_POWER_THROTTLING_EXECUTION_SPEED
            } else {
                0
            },
            StateMask: 0,
        };
        // SAFETY: The process pseudo-handle and typed input live through the call.
        let result = unsafe {
            SetProcessInformation(
                GetCurrentProcess(),
                ProcessPowerThrottling,
                std::ptr::from_ref(&state).cast(),
                size_of_val(&state) as u32,
            )
        };
        succeeded(result, "SetProcessInformation");
    }
}

/// Owns process HighQoS for one visible, focused window interval without raising the process
/// priority class above OS presentation and compositor workers.
#[derive(Default, Resource)]
pub(super) struct ProcessPerformanceBoost<S: Scheduling = CurrentProcess> {
    process: S,
    active: bool,
}

impl<S: Scheduling> session_scope::ProcessScoped for ProcessPerformanceBoost<S> {}

impl<S: Scheduling> ProcessPerformanceBoost<S> {
    fn apply(&mut self, focused: bool) {
        if self.active == focused {
            return;
        }
        self.process.high_qos(focused);
        self.active = focused;
    }
}

impl<S: Scheduling> Drop for ProcessPerformanceBoost<S> {
    fn drop(&mut self) {
        self.apply(false);
    }
}

/// A hidden or missing primary window releases the process boost.
pub(super) fn sync_process_performance_boost(
    windows: Query<&Window, With<PrimaryWindow>>,
    mut boost: ResMut<ProcessPerformanceBoost>,
) {
    let focused = windows
        .single()
        .is_ok_and(|window| window.visible && window.focused);
    boost.apply(focused);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::thread_budget::ThreadBudget;
    use bevy::{
        app::{Startup, SubApp},
        prelude::App,
        render::{Render, RenderApp},
    };
    use windows_sys::Win32::System::Threading::{GetThreadPriority, THREAD_PRIORITY_NORMAL};

    #[derive(Default)]
    struct FakeProcess {
        qos: Vec<bool>,
    }

    impl Scheduling for &mut FakeProcess {
        fn high_qos(&mut self, enabled: bool) {
            self.qos.push(enabled);
        }
    }

    #[test]
    fn process_boost_restores_once_on_blur_and_again_on_focused_drop() {
        let mut process = FakeProcess::default();
        {
            let mut boost = ProcessPerformanceBoost {
                process: &mut process,
                active: false,
            };
            for focused in [false, true, true, false, false, true] {
                boost.apply(focused);
            }
        }
        assert_eq!(process.qos, [true, false, true, false]);
    }

    /// The calling thread's priority relative to its process class.
    fn priority() -> i32 {
        // SAFETY: The pseudo-handle names the calling thread and must not be closed.
        unsafe { GetThreadPriority(GetCurrentThread()) }
    }

    /// Runs `check` on its own thread, so the test runner's priority stays unchanged.
    fn isolated(check: impl FnOnce() + Send + 'static) {
        std::thread::spawn(check).join().unwrap();
    }

    /// Only frame workers rise; a raised pipeline compile or file read could preempt the frame.
    #[test]
    fn compute_workers_rise_and_background_workers_stay_normal() {
        let pools = ThreadBudget::task_pool_plugin().task_pool_options;
        for (policy, expected) in [
            (pools.compute, THREAD_PRIORITY_ABOVE_NORMAL),
            (pools.async_compute, THREAD_PRIORITY_NORMAL),
            (pools.io, THREAD_PRIORITY_NORMAL),
        ] {
            isolated(move || {
                if let Some(started) = policy.on_thread_spawn {
                    started();
                }
                assert_eq!(priority(), expected);
            });
        }
    }

    /// Workers a frame thread starts later must not compete with it.
    #[test]
    fn frame_thread_children_start_at_normal_priority() {
        isolated(|| {
            prepare_frame_thread();
            assert_eq!(priority(), THREAD_PRIORITY_ABOVE_NORMAL);
            isolated(|| assert_eq!(priority(), THREAD_PRIORITY_NORMAL));
        });
    }

    #[test]
    fn main_schedule_raises_its_own_thread() {
        isolated(|| {
            let mut app = App::new();
            ThreadBudget::configure_frame_threads(&mut app);
            assert_eq!(priority(), THREAD_PRIORITY_NORMAL);
            app.world_mut().run_schedule(Startup);
            assert_eq!(priority(), THREAD_PRIORITY_ABOVE_NORMAL);
        });
    }

    #[test]
    fn render_schedule_raises_its_own_thread() {
        isolated(|| {
            let mut app = App::new();
            let mut render = SubApp::new();
            render.init_schedule(Render);
            app.insert_sub_app(RenderApp, render);
            ThreadBudget::configure_frame_threads(&mut app);
            assert_eq!(priority(), THREAD_PRIORITY_NORMAL);
            app.sub_app_mut(RenderApp).world_mut().run_schedule(Render);
            assert_eq!(priority(), THREAD_PRIORITY_ABOVE_NORMAL);
        });
    }
}
