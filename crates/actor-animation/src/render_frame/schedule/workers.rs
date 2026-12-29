//! Caller-owned samples with helpers that may arrive after the frame has finished.
use super::*;
use std::marker::PhantomData;
use std::sync::{
    Condvar, Mutex, MutexGuard, PoisonError,
    atomic::{AtomicUsize, Ordering},
};

/// Samples one claim takes, so a crowd costs a few locks rather than two per actor.
const CHUNK: usize = 4;
/// Helpers one batch may wake. A paced crowd has a few chunks due, which more do not finish sooner.
const MAX_HELPERS: usize = 3;
// A fresh frame's budget reserves a full chunk of ordinary rigs for every participant.
const _: () = assert!(
    (MAX_HELPERS + 1) * CHUNK * MAX_MOLANG_OPS_PER_ACTOR_FRAME <= MAX_MOLANG_OPS_PER_RENDER_FRAME
);

/// Includes queued callbacks, so a busy pool cannot accumulate helpers across frames.
static HELPERS: AtomicUsize = AtomicUsize::new(0);

/// Helpers worth waking beside the caller: one per further chunk, up to the pool and the cap.
fn helpers(samples: usize, threads: usize) -> usize {
    samples
        .div_ceil(CHUNK)
        .min(threads)
        .saturating_sub(1)
        .min(MAX_HELPERS)
}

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
    next: usize,
    open: bool,
    /// Chunks claimed and not yet settled.
    busy: usize,
    /// Whether the caller sleeps until `busy` reaches zero.
    waiting: bool,
    available: usize,
    panic: Option<Box<dyn std::any::Any + Send>>,
}

impl Claims {
    /// Reserves the next samples in order, up to a chunk, while the budget covers them in full.
    fn take(&mut self, allowances: &[usize]) -> Option<std::ops::Range<usize>> {
        if !self.open {
            return None;
        }
        let first = self.next;
        for &allowance in allowances[first..].iter().take(CHUNK) {
            let Some(available) = self.available.checked_sub(allowance) else {
                break;
            };
            self.available = available;
            self.next += 1;
        }
        (self.next > first).then(|| {
            self.busy += 1;
            first..self.next
        })
    }
}

struct Inputs {
    samples: *mut Sample<'static>,
    frame: *const ActorRenderFrame<'static>,
}

// SAFETY: constructors check the worker trait bounds. Only uniquely claimed chunks access these
// pointers, and Borrow closes claims and waits for active chunks before either borrow can end.
unsafe impl Send for Inputs {}
// SAFETY: chunks never overlap; frame inputs are shared and immutable until Borrow closes.
unsafe impl Sync for Inputs {}

struct Board {
    claims: Mutex<Claims>,
    settled: Condvar,
    inputs: Inputs,
    allowances: Box<[usize]>,
}

/// Keeps borrowed inputs alive through normal completion and caller-side unwinding.
struct Borrow<'s, 'a> {
    board: Arc<Board>,
    inputs: PhantomData<(&'s mut [Sample<'a>], &'s ActorRenderFrame<'a>)>,
}

impl Drop for Borrow<'_, '_> {
    /// Seals queued callbacks and waits only for chunks that were already claimed.
    fn drop(&mut self) {
        self.board.close();
    }
}

impl<'s, 'a> Borrow<'s, 'a> {
    /// Borrows the inputs until every active chunk settles, even if the caller unwinds.
    fn new(samples: &'s mut [Sample<'a>], frame: &'s ActorRenderFrame<'a>) -> Self {
        // Keep the ordinary worker trait requirements despite the erased pointers.
        let _: &dyn Send = &samples;
        let _: &dyn Sync = frame;
        let allowances = samples
            .iter()
            .map(|sample| frame.sample_budget(sample.id))
            .collect();
        Self {
            board: Arc::new(Board {
                claims: Mutex::new(Claims {
                    next: 0,
                    open: true,
                    busy: 0,
                    waiting: false,
                    available: frame.remaining_ops,
                    panic: None,
                }),
                settled: Condvar::new(),
                inputs: Inputs {
                    samples: samples.as_mut_ptr().cast(),
                    frame: std::ptr::from_ref(frame).cast(),
                },
                allowances,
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

    /// Settles each chunk after evaluation and panic cleanup, before releasing its borrow.
    fn help_with(
        &self,
        evaluate: impl Fn(&mut Sample<'static>, &ActorRenderFrame<'static>, usize),
    ) {
        let mut claims = self.lock();
        while let Some(chunk) = claims.take(&self.allowances) {
            drop(claims);
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                // SAFETY: the claim was acquired while open. Borrow keeps the frame and every
                // sample alive until this chunk finishes, and no other chunk aliases its samples.
                let frame = unsafe { &*self.inputs.frame };
                let mut unspent = 0;
                for index in chunk {
                    // SAFETY: this sample belongs exclusively to the current claim.
                    let sample = unsafe { &mut *self.inputs.samples.add(index) };
                    evaluate(sample, frame, self.allowances[index]);
                    unspent += self.allowances[index] - sample.used;
                }
                unspent
            }));
            claims = self.lock();
            claims.busy -= 1;
            match result {
                Ok(unspent) => claims.available += unspent,
                Err(panic) => {
                    claims.panic.get_or_insert(panic);
                    claims.open = false;
                }
            }
        }
        // Whoever settles the last chunk finds nothing left to claim and ends the batch.
        if claims.busy == 0 && claims.waiting {
            self.settled.notify_one();
        }
    }

    /// Sleeps until no chunk is in progress. Only the caller waits, so one wake is enough.
    fn wait<'c>(&'c self, mut claims: MutexGuard<'c, Claims>) -> MutexGuard<'c, Claims> {
        while claims.busy != 0 {
            claims.waiting = true;
            claims = self
                .settled
                .wait(claims)
                .unwrap_or_else(PoisonError::into_inner);
        }
        claims.waiting = false;
        claims
    }

    /// Prevents late helpers from touching inputs and joins only chunks already in progress.
    fn close(&self) {
        let mut claims = self.lock();
        claims.open = false;
        drop(self.wait(claims));
    }
}

/// Runs a sample with its reserved allowance, leaving budget publication to the ordered caller.
fn sample_one<'a>(sample: &mut Sample<'a>, frame: &ActorRenderFrame<'a>, allowance: usize) {
    let mut left = allowance;
    sample.layers = ActorRenderFrame::sample(
        frame.store,
        frame.actors,
        (frame.camera_rotation, frame.camera_position, frame.alpha),
        sample.id,
        &mut left,
        sample.request,
        frame.fast_math,
    );
    sample.used = allowance - left;
}

/// Returns the prefix sampled with full allowances. The caller spends the exact serial tail.
pub(super) fn sample<'a>(samples: &mut [Sample<'a>], frame: &ActorRenderFrame<'a>) -> usize {
    let helpers = helpers(samples.len(), rayon::current_num_threads());
    let permits: Vec<_> = (0..helpers).map_while(|_| Permit::take(helpers)).collect();
    if permits.is_empty() {
        return 0;
    }
    let borrow = Borrow::new(samples, frame);
    let board = Arc::clone(&borrow.board);
    for permit in permits {
        let board = Arc::clone(&board);
        rayon::spawn(move || {
            let _permit = permit;
            board.help();
        });
    }
    board.help();
    // Active helpers may still claim with the budget they return. A queued one never delays the
    // frame: once nothing is in progress, nothing more can be claimed.
    drop(board.wait(board.lock()));
    drop(borrow);
    let mut claims = board.lock();
    if let Some(panic) = claims.panic.take() {
        drop(claims);
        std::panic::resume_unwind(panic);
    }
    claims.next
}

#[cfg(test)]
mod tests;
