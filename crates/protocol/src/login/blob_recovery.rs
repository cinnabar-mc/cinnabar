use std::collections::VecDeque;
use std::future::{Future, poll_fn};
use std::sync::Mutex;
use std::task::{Context, Poll};
use std::time::Duration;

use futures::FutureExt;

use super::PlaySession;
use crate::{BlobCacheResolver, MAX_CLIENT_BLOB_PENDING_TRANSACTIONS};

/// Cinnabar's recovery interval for unresolved cached SubChunk replies. Expiry retries terrain rather
/// than rejecting late bodies; this is an internal liveness policy.
pub(super) const BLOB_RECOVERY_INTERVAL: Duration = Duration::from_secs(5);

/// Host timers for replayable replies, oldest first. Every reply's interval starts when it
/// arrives, and equal intervals expire in arrival order, so only the oldest timer is polled.
#[derive(Default)]
pub(super) struct BlobRecovery {
    arrivals: VecDeque<ArrivalTimer>,
}

/// Covers the replies admitted after the previous timer's boundary, up to `through`.
struct ArrivalTimer {
    through: u64,
    timer: Mutex<bridge::tasks::Timer>,
    expired: bool,
}

impl ArrivalTimer {
    /// Polls a host deadline once to completion, retaining expiry across cancelled receives.
    fn poll_expired(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        if !self.expired {
            self.expired = self
                .timer
                .get_mut()
                .expect("exclusive recovery timer")
                .as_mut()
                .poll(cx)
                .is_ready();
        }
        if self.expired {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }
}

impl BlobRecovery {
    /// Waits for work without postponing a retained recovery deadline. Expiry leaves work
    /// owned by its caller so normal cancellation-safe intake can resume after recovery.
    pub(super) async fn until<T>(&mut self, work: impl Future<Output = T>) -> Option<T> {
        let Some(oldest) = self.arrivals.front_mut() else {
            return Some(work.await);
        };
        tokio::select! {
            biased;
            () = poll_fn(|cx| oldest.poll_expired(cx)) => None,
            result = work => Some(result),
        }
    }

    /// Drops timers whose replies have all left the resolver. Called only at the transaction
    /// bound, where the replies still waiting keep fewer timers than the bound.
    fn drop_settled(&mut self, resolver: &BlobCacheResolver) {
        let mut previous = None;
        self.arrivals.retain(|arrival| {
            let waiting = resolver.awaits_recovery_between(previous, arrival.through);
            previous = Some(arrival.through);
            waiting
        });
    }
}

impl<R: bridge::FrameRead> PlaySession<R> {
    /// Services replayable cached replies even during continuous input or ready output, starting
    /// a timer for replies admitted since the last call.
    pub(super) fn recover_stalled_blobs(&mut self) -> Result<(), crate::BlobCacheError> {
        let resolver = self.blob_cache.as_mut().expect("enabled cache");
        let recovery = &mut self.blob_recovery;
        if let Some((_, newest)) = resolver.pending_recovery_range()
            && recovery
                .arrivals
                .back()
                .is_none_or(|latest| latest.through < newest)
        {
            if recovery.arrivals.len() >= MAX_CLIENT_BLOB_PENDING_TRANSACTIONS {
                recovery.drop_settled(resolver);
            }
            recovery.arrivals.push_back(ArrivalTimer {
                through: newest,
                timer: Mutex::new(self.transport.sleep(BLOB_RECOVERY_INTERVAL)),
                expired: false,
            });
        }
        while let Some(oldest) = recovery.arrivals.front_mut() {
            let settled = resolver
                .pending_recovery_range()
                .is_none_or(|(first, _)| oldest.through < first);
            if !settled {
                if poll_fn(|cx| oldest.poll_expired(cx))
                    .now_or_never()
                    .is_none()
                {
                    break;
                }
                resolver.recover_pending_through(oldest.through)?;
            }
            recovery.arrivals.pop_front();
        }
        Ok(())
    }
}
