//! Background preparation that leaves the frame thread.

#[cfg(target_arch = "wasm32")]
thread_local! {
    /// Preparation waiting for the browser's idle job driver.
    static JOBS: std::cell::RefCell<JobQueue> = const { std::cell::RefCell::new(JobQueue::new()) };
}

/// Jobs a browser may leave waiting.
#[cfg(any(target_arch = "wasm32", test))]
const MAX_WAITING_JOBS: usize = 256;

/// Work for a thread with no pool, run oldest first.
#[cfg(any(target_arch = "wasm32", test))]
struct JobQueue(std::collections::VecDeque<Box<dyn FnOnce()>>);

#[cfg(any(target_arch = "wasm32", test))]
impl JobQueue {
    const fn new() -> Self {
        Self(std::collections::VecDeque::new())
    }

    /// Adds `work`, handing back the oldest job to run now when the queue was already full, so
    /// waiting work stays bounded and none is lost.
    #[must_use]
    fn push(&mut self, work: Box<dyn FnOnce()>) -> Option<Box<dyn FnOnce()>> {
        let overflow = (self.0.len() >= MAX_WAITING_JOBS)
            .then(|| self.0.pop_front())
            .flatten();
        self.0.push_back(work);
        overflow
    }
}

/// Runs `work` on Rayon's pool. Single-threaded browsers queue it for [`run_browser_job`]
/// instead: their global pool has no worker thread, so a spawned job would never run and its
/// result (a remote player's skin, for example) would never arrive.
pub fn spawn(work: impl FnOnce() + Send + 'static) {
    #[cfg(target_arch = "wasm32")]
    if let Some(overflow) = JOBS.with_borrow_mut(|jobs| jobs.push(Box::new(work))) {
        overflow();
    }
    #[cfg(not(target_arch = "wasm32"))]
    rayon::spawn(work);
}

/// Runs one queued skin or cape preparation after the browser's event loop yields; returns
/// whether one ran. Native builds have no queue.
pub fn run_browser_job() -> bool {
    #[cfg(target_arch = "wasm32")]
    if let Some(work) = JOBS.with_borrow_mut(|jobs| jobs.0.pop_front()) {
        work();
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, rc::Rc};

    /// A full browser queue makes room by running its oldest job, never by growing or dropping one.
    #[test]
    fn a_full_queue_hands_back_its_oldest_job() {
        let ran = Rc::new(RefCell::new(Vec::new()));
        let mut queue = JobQueue::new();
        let job = |id: usize| -> Box<dyn FnOnce()> {
            let ran = Rc::clone(&ran);
            Box::new(move || ran.borrow_mut().push(id))
        };
        for id in 0..MAX_WAITING_JOBS {
            assert!(queue.push(job(id)).is_none());
        }
        for id in MAX_WAITING_JOBS..MAX_WAITING_JOBS + 3 {
            queue.push(job(id)).expect("the queue was full")();
            assert_eq!(queue.0.len(), MAX_WAITING_JOBS);
        }
        assert_eq!(*ran.borrow(), [0, 1, 2]);
        queue.0.into_iter().for_each(|job| job());
        assert_eq!(*ran.borrow(), Vec::from_iter(0..MAX_WAITING_JOBS + 3));
    }
}
