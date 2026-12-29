use super::*;

impl ItemUseRuntime {
    /// Keeps a press for an owed server release to go first, with the item it was made with.
    fn defer_press(&mut self, frame: &UseFrame) {
        if !self.pending.latched_press {
            return;
        }
        let current = frame.selection.as_ref();
        let reselected = self
            .pending
            .deferred_selection
            .as_ref()
            .zip(current)
            .is_some_and(|((hand, made_with, main), current)| {
                *hand != frame.hand || made_with != current || *main != frame.main_miss
            });
        if frame.press_consumed || reselected {
            self.cancel_pending_input();
        } else if self.pending.deferred_selection.is_none() {
            self.pending.deferred_selection = current
                .cloned()
                .map(|selection| (frame.hand, selection, frame.main_miss.clone()));
            if current.is_none() {
                // As in `step`, an unverified item spends the press but arms the held button.
                self.pending.latched_press = false;
                self.repeat_armed = true;
            }
        }
    }

    /// Keeps an ordered attempt's press that waits for an owed server release, for held-use
    /// maintenance to retry.
    pub fn keep_deferred_press(&mut self, attempt: PendingUseInput) {
        if self.owes_server_release()
            && attempt.latched_press
            && attempt.deferred_selection.is_some()
        {
            self.pending = attempt;
        }
    }
}

/// Queues an item's swing and transactions together before committing local prediction.
/// Returns whether this tick started an admitted held use.
pub fn step_and_send(
    runtime: &mut ItemUseRuntime,
    swings: &mut SwingTracker,
    frame: &UseFrame,
    local_runtime_id: u64,
    swing_duration: i32,
    send: impl FnOnce(Vec<protocol::Packet>) -> Result<(), BatchSendError>,
) -> bool {
    if runtime.owes_server_release() {
        // Sent now, a new use would reach the server ahead of the release and be ended by it.
        runtime.defer_press(frame);
        return false;
    }
    runtime.observe_riptide_release(
        frame.hand,
        frame.tick,
        frame.held,
        frame.riptide,
        frame.selection.as_ref(),
        frame.riptide_facing,
    );
    if let Some((hand, expected, main)) = &runtime.pending.deferred_selection {
        match &frame.selection {
            Some(current)
                if *hand != frame.hand || current != expected || *main != frame.main_miss =>
            {
                runtime.cancel_pending_input()
            }
            None if !runtime.release.is_captured() => return false,
            _ => {}
        }
    }
    let mut candidate = runtime.clone();
    let mut candidate_swings = swings.clone();
    let defer_click_until_verified = runtime.pending.deferred_selection.is_some()
        && frame.selection.is_none()
        && runtime.release.is_captured();
    candidate.pending.deferred_selection = None;
    if defer_click_until_verified {
        candidate.pending.latched_press = false;
    }
    let outcome = candidate.step(frame);
    if defer_click_until_verified {
        candidate.pending.latched_press = true;
        candidate.pending.deferred_selection = runtime.pending.deferred_selection.clone();
    }
    if outcome.swung.is_some()
        && swings.tick_is_published(frame.tick)
        && runtime.pending.rejected_swing_tick != Some((frame.tick, swings.authority_identity()))
    {
        return false;
    }
    candidate.pending.rejected_swing_tick = None;
    let mut packets = outcome.packets;
    if let Some(source) = outcome.swung
        && candidate_swings.try_swing(frame.tick, swing_duration)
    {
        packets.insert(0, protocol::swing_arm_packet(local_runtime_id, source));
    }
    let admission = if packets.is_empty() {
        Ok(())
    } else {
        send(packets)
    };
    match admission {
        Ok(()) => {
            *runtime = candidate;
            *swings = candidate_swings;
            outcome.started
        }
        Err(BatchSendError::Full) => {
            swings.defer_unadmitted_attempt(&candidate_swings);
            if outcome.swung.is_some() {
                runtime.pending.rejected_swing_tick =
                    Some((frame.tick, swings.authority_identity()));
            }
            // A refused press retries as that press. A refused held repeat stays uncommitted and
            // retries from the hold, still behind the repeat's own gates, such as yielding to an
            // interactive block.
            if outcome.used && runtime.pending.latched_press {
                runtime.pending.deferred_selection = frame
                    .selection
                    .clone()
                    .map(|selection| (frame.hand, selection, frame.main_miss.clone()));
            }
            if outcome.released {
                runtime.release = ReleaseState::Captured(runtime.release.tick(frame.tick));
            }
            false
        }
        Err(BatchSendError::Closed) => {
            runtime.cancel();
            false
        }
    }
}

/// Commits accepted item use and its exact unsent movement tick in one gameplay phase.
/// Packet admission precedes the tick flag; rejected admission preserves the existing retry rules.
pub fn admit_on_tick(
    runtime: &mut ItemUseRuntime,
    swings: &mut SwingTracker,
    movement: &mut crate::movement::MovementTicker,
    frame: &UseFrame,
    local_runtime_id: u64,
    swing_duration: i32,
    send: impl FnOnce(Vec<protocol::Packet>) -> Result<(), BatchSendError>,
) {
    if step_and_send(
        runtime,
        swings,
        frame,
        local_runtime_id,
        swing_duration,
        send,
    ) {
        movement.mark_started_using_item(frame.tick);
    }
}
