//! Adoption of committed corrections by the outbound movement stream.

use std::collections::VecDeque;

use super::encoding::{self, HeldInput, input_flags};
use super::physics::{PhysicsCorrectionOutcome, PhysicsCorrectionPlan};
use super::{
    MovementTicker, PhysicsAuthorityFault, PhysicsMovementSample, QueuedPhysicsSample,
    UnsentSampleView,
};
use protocol::PlayerInputFlags;

/// What a replay does with completed inputs that have not reached the socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UnsentInputs {
    /// Cancels them and reports the replayed state instead.
    Rewrite,
    /// Sends them as sampled, because vanilla sends every completed tick before this replay.
    Keep,
}

impl MovementTicker {
    /// Adopts a committed correction as the state that later inputs follow.
    pub(super) fn apply_correction_plan(
        &mut self,
        plan: &PhysicsCorrectionPlan,
        inputs: UnsentInputs,
    ) -> Result<(), PhysicsAuthorityFault> {
        if !self.physics_is_authorized() {
            return Err(PhysicsAuthorityFault::Unauthorized);
        }
        match plan.outcome {
            PhysicsCorrectionOutcome::Snapped { .. } => {
                self.correction_authority_changed(true);
                self.next_tick = plan.final_tick.saturating_add(1);
                self.previous_position = plan.final_position;
                self.queues.outbox.clear();
                self.queues.sent_history.clear();
                self.anchor_tick_end(plan.final_position);
                Ok(())
            }
            PhysicsCorrectionOutcome::Replayed { .. } => {
                let expected_next = plan.final_tick.saturating_add(1);
                if self.next_tick != expected_next {
                    return Err(PhysicsAuthorityFault::PendingTickMismatch {
                        expected: expected_next,
                        actual: self.next_tick,
                    });
                }
                for pair in plan.replayed_samples.windows(2) {
                    let expected = pair[0].tick.saturating_add(1);
                    if pair[1].tick != expected {
                        return Err(PhysicsAuthorityFault::PendingTickMismatch {
                            expected,
                            actual: pair[1].tick,
                        });
                    }
                }

                let mut previous_input = plan.anchor_input;
                let rebuilt: Vec<_> = plan
                    .replayed_samples
                    .iter()
                    .map(|sample| {
                        let flags = input_flags(sample, previous_input);
                        previous_input = HeldInput::from(sample);
                        (sample, flags)
                    })
                    .collect();
                if inputs == UnsentInputs::Rewrite {
                    self.rewrite_unsent_inputs(plan, &rebuilt)?;
                }
                self.previous_position = plan.final_position;
                self.previous_input = previous_input;
                // The corrected anchor and every replayed tick, queued or transport-owned.
                let anchor = plan
                    .corrected_sample
                    .as_ref()
                    .map(|sample| (sample, input_flags(sample, plan.anchor_input)));
                for (sample, flags) in anchor
                    .into_iter()
                    .chain(rebuilt.iter().map(|(sample, flags)| (*sample, *flags)))
                {
                    self.tick_ends
                        .record(UnsentSampleView::from_replayed(sample, flags));
                }
                Ok(())
            }
        }
    }

    fn rewrite_unsent_inputs(
        &mut self,
        plan: &PhysicsCorrectionPlan,
        rebuilt: &[(&PhysicsMovementSample, PlayerInputFlags)],
    ) -> Result<(), PhysicsAuthorityFault> {
        let replay_sample = |pending: &mut QueuedPhysicsSample| {
            if pending.session_generation != self.session_generation {
                return Err(PhysicsAuthorityFault::PendingSessionMismatch {
                    expected: self.session_generation,
                    actual: pending.session_generation,
                });
            }
            let tick = pending.snapshot.tick;
            if tick <= plan.corrected_tick {
                return Ok(None);
            }
            // The plan's replayed samples have already passed the consecutive-tick check.
            let Some((replayed, flags)) = rebuilt
                .first()
                .and_then(|(first, _)| tick.checked_sub(first.tick))
                .and_then(|offset| usize::try_from(offset).ok())
                .and_then(|index| rebuilt.get(index))
                .filter(|(sample, _)| sample.tick == tick)
            else {
                return Err(PhysicsAuthorityFault::PendingTickMismatch {
                    expected: tick,
                    actual: plan.final_tick,
                });
            };
            if pending.world_identity.registry != replayed.world_identity.registry {
                return Err(PhysicsAuthorityFault::PendingWorldIdentityMismatch { tick });
            }
            pending.snapshot.position = replayed.position;
            if let Some(mining) = pending.mining.as_mut() {
                mining.replay_at(replayed.position);
            }
            pending.snapshot.delta = replayed.velocity;
            pending.displacement = replayed.movement;
            pending.snapshot.move_vector = encoding::wire_move_vector(replayed.move_vector);
            // Tick-bound actions survive; all movement flags come from replay.
            pending.snapshot.flags = [
                PlayerInputFlags::HANDLED_TELEPORT,
                PlayerInputFlags::MISSED_SWING,
                PlayerInputFlags::START_USING_ITEM,
                PlayerInputFlags::EMOTING,
                PlayerInputFlags::SWAP_OFFHAND,
            ]
            .into_iter()
            .fold(*flags, |flags, bit| {
                flags.with_mask(bit, pending.snapshot.flags.bits() & bit.bits() != 0)
            });
            pending.evidence.network_position = replayed.position;
            Ok(Some(()))
        };

        // Ticks at or before the corrected one leave the outbox and a cancelled send
        // of one is not retried, so their block actions could never reach the server.
        let drops_interactions = self
            .queues
            .outbox
            .iter()
            .any(|pending| pending.snapshot.tick <= plan.corrected_tick)
            || self.queues.pending_sends.iter().any(|pending| {
                pending.sample.snapshot.tick <= plan.corrected_tick
                    && pending.sample.mining.is_some()
            });
        let mut revoked = Vec::new();
        let mut replacement = VecDeque::with_capacity(self.queues.outbox.len());
        for mut pending in self.queues.outbox.drain(..) {
            if replay_sample(&mut pending)?.is_none() {
                revoked.extend(pending.mining.take());
                continue;
            }
            replacement.push_back(pending);
        }
        self.queues.outbox = replacement;
        for pending in &mut self.queues.pending_sends {
            let _ = replay_sample(&mut pending.sample)?;
        }

        for mining in revoked {
            self.revoked_mining.record(mining, true);
        }
        self.correction_authority_changed(drops_interactions);
        for pending in &mut self.queues.pending_sends {
            pending.retry_after_cancellation = pending.sample.snapshot.tick > plan.corrected_tick;
        }
        Ok(())
    }
}
