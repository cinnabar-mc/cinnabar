//! The signal a pacing wait blocks on, with timeouts as close to a deadline as each OS allows.
//!
//! Windows condition variables time out in whole milliseconds, so it waits on an event and a
//! high-resolution timer together; other systems use a condition variable. The caller spins the
//! last stretch, so a late timeout costs latency only, never correctness.

use std::{
    sync::Arc,
    task::Wake,
    time::{Duration, Instant},
};

/// Raised when something a pacing wait depends on changed. A raise that comes before the wait
/// ends that wait at once.
#[derive(Default)]
pub(crate) struct WakeSignal(os::Event);

impl WakeSignal {
    pub(super) fn raise(&self) {
        self.0.set();
    }

    /// Takes a pending raise without blocking.
    pub(super) fn take(&self) -> bool {
        self.0.wait(Duration::ZERO)
    }

    /// Blocks until raised or until about `deadline`, and returns whether it was raised.
    pub(super) fn wait_until(&self, deadline: Instant) -> bool {
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if self.0.wait(step(remaining)) {
                return true;
            }
            if remaining.is_zero() {
                return false;
            }
        }
    }
}

/// Lets the main thread's task executor end a wait when a task arrives.
impl Wake for WakeSignal {
    fn wake(self: Arc<Self>) {
        self.raise();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.raise();
    }
}

/// How long to block before measuring `remaining` again. Apple systems fire timers late by up to
/// a quarter of their length, so longer waits close in on the deadline in steps.
fn step(remaining: Duration) -> Duration {
    const SHORT: Duration = Duration::from_millis(1);
    if cfg!(target_vendor = "apple") && remaining > SHORT {
        remaining * 2 / 3
    } else {
        remaining
    }
}

#[cfg(not(windows))]
mod os {
    use std::{
        sync::{Condvar, Mutex, PoisonError},
        time::Duration,
    };

    #[derive(Default)]
    pub(super) struct Event {
        raised: Mutex<bool>,
        changed: Condvar,
    }

    impl Event {
        pub(super) fn set(&self) {
            *self.raised.lock().unwrap_or_else(PoisonError::into_inner) = true;
            self.changed.notify_one();
        }

        /// Clears and returns the raise, waiting up to `timeout` for one; may return early.
        pub(super) fn wait(&self, timeout: Duration) -> bool {
            let mut raised = self.raised.lock().unwrap_or_else(PoisonError::into_inner);
            if !*raised && !timeout.is_zero() {
                raised = self
                    .changed
                    .wait_timeout(raised, timeout)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
            std::mem::take(&mut *raised)
        }
    }
}

#[cfg(windows)]
mod os {
    use std::{
        io,
        os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
        ptr,
        time::Duration,
    };

    use windows_sys::Win32::{
        Foundation::WAIT_OBJECT_0,
        System::Threading::{
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateEventW, CreateWaitableTimerExW, INFINITE,
            SetEvent, SetWaitableTimer, TIMER_ALL_ACCESS, WaitForMultipleObjects,
            WaitForSingleObject,
        },
    };

    thread_local! {
        /// One high-resolution timer per waiting thread; `None` before Windows 10 1803.
        static TIMER: Option<OwnedHandle> = {
            // SAFETY: no name or security attributes, and an unsupported flag returns null.
            let handle = unsafe {
                CreateWaitableTimerExW(
                    ptr::null(),
                    ptr::null(),
                    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                    TIMER_ALL_ACCESS,
                )
            };
            // SAFETY: a non-null handle is a new timer this thread owns.
            (!handle.is_null()).then(|| unsafe { OwnedHandle::from_raw_handle(handle) })
        };
    }

    /// An auto-reset event.
    pub(super) struct Event(OwnedHandle);

    impl Default for Event {
        fn default() -> Self {
            // SAFETY: an unnamed event with default security that starts unset.
            let handle = unsafe { CreateEventW(ptr::null(), 0, 0, ptr::null()) };
            assert!(
                !handle.is_null(),
                "could not create the pacing event: {}",
                io::Error::last_os_error()
            );
            // SAFETY: the handle is a new event this value owns.
            Self(unsafe { OwnedHandle::from_raw_handle(handle) })
        }
    }

    impl Event {
        pub(super) fn set(&self) {
            // SAFETY: the event is open while `self` lives.
            unsafe { SetEvent(self.0.as_raw_handle()) };
        }

        /// Clears and returns the raise, waiting up to `timeout` for one; may return early.
        pub(super) fn wait(&self, timeout: Duration) -> bool {
            let event = self.0.as_raw_handle();
            if timeout.is_zero() {
                // SAFETY: the event is open while `self` lives.
                return unsafe { WaitForSingleObject(event, 0) } == WAIT_OBJECT_0;
            }
            TIMER.with(|timer| {
                // Negative due times are relative, in 100 ns units.
                let due = -i64::try_from(timeout.as_nanos().div_ceil(100)).unwrap_or(i64::MAX);
                let timer = timer
                    .as_ref()
                    .map(AsRawHandle::as_raw_handle)
                    .filter(|timer| {
                        // SAFETY: this thread's timer is open, and no completion routine runs.
                        unsafe {
                            SetWaitableTimer(*timer, &raw const due, 0, None, ptr::null(), 0) != 0
                        }
                    });
                let Some(timer) = timer else {
                    let millis = u32::try_from(timeout.as_micros().div_ceil(1_000));
                    // SAFETY: the event is open while `self` lives.
                    return unsafe { WaitForSingleObject(event, millis.unwrap_or(INFINITE - 1)) }
                        == WAIT_OBJECT_0;
                };
                // The event is first, so a raise wins over a timer that fired with it.
                let handles = [event, timer];
                // SAFETY: both handles stay open for the call, and the count matches the array.
                let woke = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
                woke == WAIT_OBJECT_0
            })
        }
    }
}
