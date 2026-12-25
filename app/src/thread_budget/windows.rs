//! Windows frame-thread scheduling. Priorities are strict here, so a frame thread at normal
//! priority waits its turn behind decode and mesh workers whenever the machine is full.

use windows_sys::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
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
