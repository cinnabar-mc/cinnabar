//! Caller-owned samples with helpers that may arrive after the frame has finished.
use super::*;
use std::marker::PhantomData;
use std::sync::{
    Condvar, Mutex, MutexGuard, PoisonError,
    atomic::{AtomicUsize, Ordering},
};

/// Each lane starts with a pair, then takes single actors to balance the tail.
pub(super) const CHUNK_SAMPLES: usize = 2;

/// Includes queued callbacks, so a busy pool cannot accumulate helpers across frames.
static HELPERS: AtomicUsize = AtomicUsize::new(0);

struct Permit;

impl Permit {
    /// Reserves one helper within the current pool's quota, without waiting for capacity.
    fn take(limit: usize) -> Option<Self> {
        HELPERS
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                (count < limit).then_some(count + 1)
            })
            .ok()
            .map(|_| Self)
    }
}

impl Drop for Permit {
    /// Returns capacity when a helper finishes or its queued closure is dropped.
    fn drop(&mut self) {
        HELPERS.fetch_sub(1, Ordering::Relaxed);
    }
}

struct Claims {
    open: bool,
    /// Admitted lanes retain their borrow while claiming more work.
    busy: usize,
    panic: Option<Box<dyn std::any::Any + Send>>,
}

struct Inputs {
    samples: *mut Sample<'static, 'static>,
    frame: *const ActorRenderFrame<'static>,
}

// SAFETY: constructors check the worker trait bounds. Only uniquely claimed chunks access these
// pointers, and Borrow closes claims and waits for active chunks before either borrow can end.
unsafe impl Send for Inputs {}
// SAFETY: chunks never overlap; frame inputs are shared and immutable until Borrow closes.
unsafe impl Sync for Inputs {}

struct Board {
    next: AtomicUsize,
    claims: Mutex<Claims>,
    settled: Condvar,
    inputs: Inputs,
    len: usize,
}

/// Keeps borrowed inputs alive through normal completion and caller-side unwinding.
struct Borrow<'s, 'a, 'body> {
    board: Arc<Board>,
    inputs: PhantomData<(&'s mut [Sample<'a, 'body>], &'s ActorRenderFrame<'a>)>,
}

impl Drop for Borrow<'_, '_, '_> {
    /// Seals queued callbacks and waits only for chunks that were already claimed.
    fn drop(&mut self) {
        self.board.close();
    }
}

impl<'s, 'a, 'body> Borrow<'s, 'a, 'body> {
    /// Borrows the inputs until every active chunk settles, even if the caller unwinds.
    fn new(samples: &'s mut [Sample<'a, 'body>], frame: &'s ActorRenderFrame<'a>) -> Self {
        // Keep the ordinary worker trait requirements despite the erased pointers.
        let _: &dyn Send = &samples;
        let _: &dyn Sync = frame;
        Self {
            board: Arc::new(Board {
                next: AtomicUsize::new(0),
                claims: Mutex::new(Claims {
                    open: true,
                    busy: 0,
                    panic: None,
                }),
                settled: Condvar::new(),
                inputs: Inputs {
                    samples: samples.as_mut_ptr().cast(),
                    frame: std::ptr::from_ref(frame).cast(),
                },
                len: samples.len(),
            }),
            inputs: PhantomData,
        }
    }
}

impl Board {
    /// Recovers bookkeeping after a panic so outstanding borrows can still settle.
    fn lock(&self) -> MutexGuard<'_, Claims> {
        self.claims.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Claims disjoint chunks until the run is exhausted or closed.
    fn help(&self) {
        self.help_with(sample_one);
    }

    /// The mutex admits and retires lanes. Inside a lane the cursor only assigns unique
    /// indices, so relaxed ordering suffices. The final unlock publishes all sample writes.
    fn help_with(
        &self,
        evaluate: impl Fn(&mut Sample<'static, 'static>, &ActorRenderFrame<'static>),
    ) {
        if self.next.load(Ordering::Relaxed) >= self.len {
            return;
        }
        let start = {
            let mut claims = self.lock();
            if !claims.open {
                return;
            }
            let start = self.next.fetch_add(CHUNK_SAMPLES, Ordering::Relaxed);
            if start >= self.len {
                return;
            }
            claims.busy += 1;
            start
        };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: admission pins the shared frame until this lane retires.
            let frame = unsafe { &*self.inputs.frame };
            let extra = std::iter::from_fn(|| {
                let index = self.next.fetch_add(1, Ordering::Relaxed);
                (index < self.len).then_some(index)
            });
            for index in (start..self.len.min(start + CHUNK_SAMPLES)).chain(extra) {
                // SAFETY: the cursor assigns each index once. Borrow keeps the sample and
                // its optional mutable body alive until this lane retires.
                let sample = unsafe { &mut *self.inputs.samples.add(index) };
                evaluate(sample, frame);
            }
        }));
        let mut claims = self.lock();
        claims.busy -= 1;
        if let Err(panic) = result {
            self.seal(&mut claims);
            claims.panic.get_or_insert(panic);
        }
        if !claims.open && claims.busy == 0 {
            self.settled.notify_one();
        }
    }

    /// Rejects late callbacks and stops admitted lanes after their current claim.
    fn seal(&self, claims: &mut Claims) {
        claims.open = false;
        self.next.store(self.len, Ordering::Relaxed);
    }

    /// Prevents late helpers from touching inputs and joins only chunks already in progress.
    fn close(&self) {
        let mut claims = self.lock();
        self.seal(&mut claims);
        while claims.busy != 0 {
            claims = self
                .settled
                .wait(claims)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// Runs a sample with its reserved allowance, leaving budget publication to the ordered caller.
fn sample_one<'a>(sample: &mut Sample<'a, '_>, frame: &ActorRenderFrame<'a>) {
    let allowance = sample.allowance;
    let mut left = allowance;
    sample.layers = frame.store.render_layers_reusing(
        sample.actor,
        frame.alpha,
        frame.camera_rotation,
        frame.camera_position,
        &mut left,
        true,
        sample.request,
        &mut Vec::new(),
    );
    sample.used = allowance - left;
    if let (Some(body), Some(layers)) = (&mut sample.body, &sample.layers) {
        body.apply_layers(layers);
    }
}

/// Lets the caller finish all unclaimed work even when every shared worker is occupied.
pub(super) fn sample<'a>(
    samples: &mut [Sample<'a, '_>],
    frame: &ActorRenderFrame<'a>,
    helpers: usize,
) {
    let Some(first) = Permit::take(helpers) else {
        for sample in samples {
            sample_one(sample, frame);
        }
        return;
    };
    let borrow = Borrow::new(samples, frame);
    let board = Arc::clone(&borrow.board);
    let additional = (1..helpers).map_while(|_| Permit::take(helpers));
    for permit in std::iter::once(first).chain(additional) {
        let board = Arc::clone(&board);
        rayon::spawn(move || {
            let _permit = permit;
            board.help();
        });
    }
    board.help();
    drop(borrow);
    let panic = board.lock().panic.take();
    if let Some(panic) = panic {
        std::panic::resume_unwind(panic);
    }
}

#[cfg(test)]
mod tests;
