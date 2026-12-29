//! Finished work and main-thread tasks end a real wait, which otherwise never asks again.

use super::*;
use bevy::tasks::ThreadExecutor;
use std::sync::{atomic::AtomicBool, mpsc};

/// Far enough away that only a wake can end a wait on it before the test would look hung.
fn distant() -> Instant {
    Instant::now() + Duration::from_secs(60)
}

#[test]
fn a_raise_is_taken_once_and_never_lost() {
    let signal = WakeSignal::default();
    assert!(!signal.take());
    signal.raise();
    signal.raise();
    assert!(signal.wait_until(distant()), "raised before the wait");
    assert!(!signal.take());
}

/// Work that finishes after the first look is seen only if its raise ends the wait.
#[test]
fn finished_work_ends_a_system_wait() {
    for precise in [false, true] {
        let signal = Arc::new(WakeSignal::default());
        let finished = Arc::new(AtomicBool::new(false));
        let (looked, first_look) = mpsc::channel();
        let (raise, work) = (signal.clone(), finished.clone());
        let worker = std::thread::spawn(move || {
            first_look.recv().unwrap();
            work.store(true, Ordering::Release);
            raise.raise();
        });
        let mut seen = false;
        SystemClock::new().wait_until(distant(), precise, &signal, &mut || {
            seen = finished.load(Ordering::Acquire);
            let _ = looked.send(());
            seen
        });
        worker.join().unwrap();
        assert!(seen, "precise {precise}: the wait ran to its deadline");
    }
}

/// The render thread blocks on main-thread tasks, so one that arrives mid-wait must run at once.
#[test]
fn a_main_thread_task_runs_during_the_wait() {
    let pacer = InputPacer::new(Arc::new(SystemClock::new()), true);
    let executor = Arc::new(ThreadExecutor::new());
    let ran = Arc::new(AtomicBool::new(false));
    let (looked, first_look) = mpsc::channel();
    let (spawner, task) = (executor.clone(), ran.clone());
    let render_thread = std::thread::spawn(move || {
        first_look.recv().unwrap();
        spawner
            .spawn(async move { task.store(true, Ordering::Release) })
            .detach();
    });
    let mut seen = false;
    pacer.wait(
        distant(),
        true,
        None,
        || {
            seen = ran.load(Ordering::Acquire);
            let _ = looked.send(());
            seen
        },
        Some(&*executor),
    );
    render_thread.join().unwrap();
    assert!(seen, "the wait ran to its deadline");
}
