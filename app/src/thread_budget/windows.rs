//! Keep frame work responsive without changing process priority, affinity or background pools.
use super::ThreadBudget;
use windows_sys::Win32::System::Threading::{
    GetCurrentThread, GetThreadPriority, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
    THREAD_PRIORITY_NORMAL,
};

/// Leave room for all actor helpers alongside the main, render and compute threads.
fn has_headroom(cores: usize) -> bool {
    let budget = ThreadBudget::for_cores(cores);
    cores >= 2 + budget.compute + budget.rayon
}

/// Raise only a default-priority frame thread, respecting any explicit host policy.
pub(super) fn prepare_frame_thread() {
    apply_priority(chunk_pipeline::logical_cores());
}

/// Apply the frame policy using the same processor count as the task pools.
fn apply_priority(cores: usize) {
    if !has_headroom(cores) {
        return;
    }
    // SAFETY: the calling thread's pseudo-handle stays valid through both calls.
    unsafe {
        let thread = GetCurrentThread();
        if GetThreadPriority(thread) == THREAD_PRIORITY_NORMAL
            && SetThreadPriority(thread, THREAD_PRIORITY_ABOVE_NORMAL) == 0
        {
            bevy::log::warn!(error = %std::io::Error::last_os_error(), "could not raise frame thread priority");
        }
    }
}

/// Exclusive execution applies the request to the schedule thread itself.
pub(super) fn prepare_schedule_thread(_world: &mut bevy::prelude::World) {
    prepare_frame_thread();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_pools_leave_actor_helpers_at_equal_priority() {
        assert!(!has_headroom(4));
        assert!(has_headroom(8));
        assert!(has_headroom(16));
    }

    #[test]
    fn frame_policy_respects_the_core_budget_and_explicit_priority() {
        use windows_sys::Win32::System::Threading::THREAD_PRIORITY_BELOW_NORMAL;
        std::thread::spawn(|| {
            // SAFETY: all priority changes are confined to this disposable thread.
            let thread = unsafe { GetCurrentThread() };
            let priority = || unsafe { GetThreadPriority(thread) };
            let set = |value| assert_ne!(unsafe { SetThreadPriority(thread, value) }, 0);
            set(THREAD_PRIORITY_NORMAL);
            apply_priority(4);
            assert_eq!(priority(), THREAD_PRIORITY_NORMAL);
            apply_priority(16);
            assert_eq!(priority(), THREAD_PRIORITY_ABOVE_NORMAL);
            set(THREAD_PRIORITY_BELOW_NORMAL);
            apply_priority(16);
            assert_eq!(priority(), THREAD_PRIORITY_BELOW_NORMAL);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn only_frame_workers_request_a_priority_change() {
        let policies = ThreadBudget::task_pool_plugin().task_pool_options;
        assert!(policies.io.on_thread_spawn.is_none());
        assert!(policies.async_compute.on_thread_spawn.is_none());
        let prepare = policies.compute.on_thread_spawn.unwrap();
        std::thread::spawn(move || {
            // SAFETY: only this isolated test thread is queried.
            let priority = || unsafe { GetThreadPriority(GetCurrentThread()) };
            let initial = priority();
            prepare();
            let expected = if initial == THREAD_PRIORITY_NORMAL
                && has_headroom(chunk_pipeline::logical_cores())
            {
                THREAD_PRIORITY_ABOVE_NORMAL
            } else {
                initial
            };
            assert_eq!(priority(), expected);
        })
        .join()
        .unwrap();
    }
}
