//! Ordered admission of presses, their mining starts and their movement carriers.

use super::{Crosshair, MeleeRuntime, PressContext, SwingTracker, queue::Work, resolve_and_send};
use crate::{
    movement::MovementTicker,
    survival_mining::{BlockBreakingAuthority, DestroyInput, DestroyTarget, SurvivalMiningRuntime},
};
use protocol::BatchSendError;

/// Current facts used when the next queued press can enter the outbound FIFO.
pub struct AttackFrame<'a> {
    pub attack: Option<(Crosshair, PressContext)>,
    /// A queued press may retain a target even after the button is released.
    pub mining_target: Option<&'a crate::survival_mining::DestroyTarget>,
    /// Current button state, independent of queued presses and target eligibility.
    pub attack_held: bool,
    /// Existing progress and cleanup continue while fresh held mining is fenced.
    pub allow_mining_start: bool,
    pub authority: BlockBreakingAuthority,
    pub now_millis: u64,
    pub local_runtime_id: u64,
}

/// Edge effects used by both pressed and held mining at the same admission boundary.
pub struct AttackEffects<Send, Duration, Request, Predict> {
    pub send: Send,
    pub swing_duration: Duration,
    pub request_id: Request,
    pub predict_break: Predict,
}

/// Keep the normal frame order. Only a full queue leaves a swing for the mining input.
fn send_mining_swing(
    send: &mut impl FnMut(Vec<protocol::Packet>) -> Result<(), BatchSendError>,
    actor: u64,
) -> Option<u64> {
    let packet = protocol::swing_arm_packet(actor, protocol::SwingSource::Mine);
    (send(vec![packet]) == Err(BatchSendError::Full)).then_some(actor)
}

/// Accepted press identity, action-facing tick and inventory requests no carrier accepted.
#[derive(Debug, Default)]
pub struct AttackAdmission {
    pub admitted: Option<u64>,
    /// The actor whose attack entered the outbound FIFO now; vanilla voices its attack sound
    /// on this frame. Item-directed attacks resolve on the server and are not reported.
    pub actor_attack: Option<super::ActorHit>,
    pub rotation_tick: Option<u64>,
    pub mining: crate::survival_mining::MiningAdmission,
}

/// Advances the queue in order before movement drains. A later pending press never blocks
/// delivery of an earlier admitted break, and expiry only removes unadmitted entries.
/// Admits a press and advances held mining exactly once for the frame.
pub fn admit_attack_frame(
    runtime: &mut MeleeRuntime,
    mining: &mut SurvivalMiningRuntime,
    swings: &mut SwingTracker,
    movement: &mut MovementTicker,
    frame: AttackFrame<'_>,
    effects: AttackEffects<
        impl FnMut(Vec<protocol::Packet>) -> Result<(), BatchSendError>,
        impl Fn(u64) -> i32,
        impl FnMut(u8, i32) -> Option<i32>,
        impl FnMut([i32; 3]),
    >,
) -> AttackAdmission {
    admit(runtime, mining, swings, movement, frame, effects, true)
}

/// Only a fresh mining start waits; existing progress and held delay still advance.
fn held_input<'a>(
    runtime: &MeleeRuntime,
    target: Option<&'a crate::survival_mining::DestroyTarget>,
    allow_mining_start: bool,
    now_millis: u64,
) -> DestroyInput<'a> {
    if allow_mining_start && !runtime.queue.pending() && !runtime.delays_attack_at(now_millis) {
        DestroyInput::Held(target)
    } else {
        DestroyInput::Continue(target)
    }
}

/// Held mining observed just before the frame's first movement tick.
pub struct HeldBreakFrame<'a> {
    pub mining_target: &'a crate::survival_mining::DestroyTarget,
    pub allow_mining_start: bool,
    pub authority: BlockBreakingAuthority,
    pub now_millis: u64,
    pub on_ground: bool,
}

/// The block held mining finishes before the coming movement tick, which the caller removes
/// at once. Its actions join that tick through [`admit_attack_frame`]. A press waiting for that
/// tick may finish its block there too.
pub fn predict_held_break(
    runtime: &mut MeleeRuntime,
    mining: &mut SurvivalMiningRuntime,
    movement: &MovementTicker,
    frame: HeldBreakFrame<'_>,
) -> Option<[i32; 3]> {
    if runtime.has_queued_work(movement) {
        return predict_waiting_start(runtime, mining, movement, &frame);
    }
    let input = held_input(
        runtime,
        Some(frame.mining_target),
        frame.allow_mining_start,
        frame.now_millis,
    );
    mining.predict_held(movement, input, frame.on_ground, frame.authority)
}

/// The pressed block as its first tick mines it: from the pressed side, with the tool and effects
/// of now. `None` once the player aims elsewhere or another block has replaced it.
fn still_mined(pressed: &DestroyTarget, aimed: &DestroyTarget) -> Option<DestroyTarget> {
    let same = pressed.position == aimed.position && pressed.runtime_id == aimed.runtime_id;
    same.then(|| DestroyTarget {
        face: pressed.face,
        relative_hit: pressed.relative_hit,
        ..aimed.clone()
    })
}

/// The block a press starts and finishes on the coming tick, while the button still holds it.
fn predict_waiting_start(
    runtime: &mut MeleeRuntime,
    mining: &mut SurvivalMiningRuntime,
    movement: &MovementTicker,
    frame: &HeldBreakFrame<'_>,
) -> Option<[i32; 3]> {
    let identity = movement.interaction_authority_identity();
    runtime.synchronize(identity);
    mining.synchronize(identity);
    let entry = runtime.queue.entries.front_mut()?;
    let Work::Start {
        tick,
        target,
        authority,
    } = &entry.work
    else {
        return None;
    };
    let target = still_mined(target, frame.mining_target)?;
    let payload = mining.predict_start(movement, *tick, &target, frame.on_ground, *authority)?;
    let broken = payload.broken;
    entry.work = Work::Predicted {
        tick: *tick,
        payload: Box::new(payload),
        deferred_swing: None,
    };
    broken
}

/// Retry a latched press after movement drains. Held mining already advanced this frame,
/// and a full outbound queue must leave the press available for a later attempt.
pub fn resume_attack_press(
    runtime: &mut MeleeRuntime,
    mining: &mut SurvivalMiningRuntime,
    swings: &mut SwingTracker,
    movement: &mut MovementTicker,
    frame: AttackFrame<'_>,
    effects: AttackEffects<
        impl FnMut(Vec<protocol::Packet>) -> Result<(), BatchSendError>,
        impl Fn(u64) -> i32,
        impl FnMut(u8, i32) -> Option<i32>,
        impl FnMut([i32; 3]),
    >,
) -> AttackAdmission {
    admit(runtime, mining, swings, movement, frame, effects, false)
}

/// Attempts one ordered press once, preserving only accepted mining work.
pub fn admit_attack_press(
    runtime: &mut MeleeRuntime,
    mining: &mut SurvivalMiningRuntime,
    swings: &mut SwingTracker,
    movement: &mut MovementTicker,
    frame: AttackFrame<'_>,
    effects: AttackEffects<
        impl FnMut(Vec<protocol::Packet>) -> Result<(), BatchSendError>,
        impl Fn(u64) -> i32,
        impl FnMut(u8, i32) -> Option<i32>,
        impl FnMut([i32; 3]),
    >,
) -> AttackAdmission {
    let result = resume_attack_press(runtime, mining, swings, movement, frame, effects);
    if runtime.press_pending() {
        runtime.cancel_press();
    }
    result
}

/// Shares carrier admission between per-event work and frame maintenance.
fn admit(
    runtime: &mut MeleeRuntime,
    mining: &mut SurvivalMiningRuntime,
    swings: &mut SwingTracker,
    movement: &mut MovementTicker,
    frame: AttackFrame<'_>,
    mut effects: AttackEffects<
        impl FnMut(Vec<protocol::Packet>) -> Result<(), BatchSendError>,
        impl Fn(u64) -> i32,
        impl FnMut(u8, i32) -> Option<i32>,
        impl FnMut([i32; 3]),
    >,
    maintain: bool,
) -> AttackAdmission {
    runtime.synchronize(movement.interaction_authority_identity());
    mining.synchronize(movement.interaction_authority_identity());
    runtime.defer(frame.now_millis);
    let mut result = AttackAdmission::default();
    let mut attempted = false;
    while let Some(entry) = runtime.queue.entries.front().cloned() {
        match entry.work {
            Work::Carrying { tick } => {
                if movement.unsent_sample_at(tick).is_some() {
                    break;
                }
                runtime.queue.entries.pop_front();
            }
            Work::Predicted {
                tick,
                mut payload,
                deferred_swing,
            } => {
                if movement.unsent_sample_at(tick).is_none() {
                    break;
                }
                payload.assign_request(&mut effects.request_id);
                let swing = payload.swing;
                if !payload.attach(movement, tick, &mut result.mining) {
                    break;
                }
                // A press swung when it was predicted; a waiting start swings with its carrier.
                let deferred_swing =
                    if swing && swings.try_swing(tick, (effects.swing_duration)(tick)) {
                        send_mining_swing(&mut effects.send, frame.local_runtime_id)
                    } else {
                        deferred_swing
                    };
                if let Some(actor) = deferred_swing {
                    movement.defer_mining_swing(tick, actor);
                }
                mining.carried_prediction(movement.completed_tick());
                runtime.queue.entries.front_mut().unwrap().work = Work::Carrying { tick };
            }
            Work::Refused { tick, payload } => {
                if movement.unsent_sample_at(tick).is_some() {
                    if !mining.attach_refused_press(movement, tick, *payload, frame.authority) {
                        break;
                    }
                } else if tick > movement.completed_tick() {
                    // A press between ticks rides the next tick once it completes.
                    break;
                }
                runtime.queue.entries.front_mut().unwrap().work = Work::Carrying { tick };
            }
            Work::Start {
                tick,
                target,
                authority,
            } => {
                let Some((_, motion)) = movement
                    .unstepped_interaction_ticks(None)
                    .into_iter()
                    .find(|(candidate, _)| *candidate == tick)
                else {
                    break;
                };
                let mined = frame
                    .mining_target
                    .filter(|_| frame.attack_held)
                    .and_then(|aimed| still_mined(&target, aimed));
                let input = match &mined {
                    Some(mined) => DestroyInput::Held(Some(mined)),
                    None => DestroyInput::Pressed(&target),
                };
                let (machine, mut payload) = mining.preview_press(input, motion, authority);
                payload.assign_request(&mut effects.request_id);
                let broken = payload.broken;
                let swing = payload.swing;
                if !payload.attach(movement, tick, &mut result.mining) {
                    break;
                }
                mining.commit_press(machine, tick, movement.completed_tick(), &target, broken);
                if swing
                    && swings.try_swing(tick, (effects.swing_duration)(tick))
                    && let Some(actor) =
                        send_mining_swing(&mut effects.send, frame.local_runtime_id)
                {
                    movement.defer_mining_swing(tick, actor);
                }
                broken.into_iter().for_each(&mut effects.predict_break);
                runtime.queue.entries.front_mut().unwrap().work = Work::Carrying { tick };
            }
            Work::Block { tick } => {
                let Some(target) = frame.mining_target else {
                    runtime.queue.entries.pop_front();
                    continue;
                };
                if let Some((carrier, mut payload)) =
                    mining.predict_press(movement, target, frame.authority)
                {
                    // The press itself swings, so its carrier does not.
                    let deferred_swing = if std::mem::take(&mut payload.swing)
                        && swings.try_attack_swing(tick, (effects.swing_duration)(tick))
                    {
                        send_mining_swing(&mut effects.send, frame.local_runtime_id)
                    } else {
                        None
                    };
                    payload
                        .broken
                        .into_iter()
                        .for_each(&mut effects.predict_break);
                    runtime.queue.entries.front_mut().unwrap().work = Work::Predicted {
                        tick: carrier,
                        payload: Box::new(payload),
                        deferred_swing,
                    };
                } else {
                    runtime.queue.entries.front_mut().unwrap().work = Work::Start {
                        tick,
                        target: Box::new(target.clone()),
                        authority: frame.authority,
                    };
                }
            }
            Work::Pending(_) => {
                if attempted
                    || movement.has_held_release()
                    || !movement.accepts_block_interactions()
                {
                    break;
                }
                let Some((crosshair, press)) = frame.attack.as_ref() else {
                    break;
                };
                if !movement.interaction_tick_available(press.tick)
                    || movement.carries_survival_mining(press.tick)
                {
                    break;
                }
                attempted = true;
                let mut accepted = false;
                let mut rotates = false;
                let missed = resolve_and_send(
                    runtime,
                    swings,
                    *crosshair,
                    press,
                    frame.now_millis,
                    |packets| {
                        rotates = packets.iter().any(protocol::is_aim_assist_rotation_action);
                        let sent = (effects.send)(packets);
                        accepted = sent.is_ok();
                        sent
                    },
                );
                if !accepted {
                    break;
                }
                result.admitted = Some(entry.id);
                if let Crosshair::Actor(hit) = crosshair
                    && press.item_attack.is_none()
                    && press.selection.is_some()
                {
                    result.actor_attack = Some(*hit);
                }
                if rotates {
                    result.rotation_tick = Some(press.tick);
                }
                if missed {
                    movement.mark_missed_swing(press.tick);
                }
            }
        }
    }
    if !maintain {
        return result;
    }
    let input = if frame.attack_held {
        held_input(
            runtime,
            frame.mining_target,
            frame.allow_mining_start,
            frame.now_millis,
        )
    } else {
        DestroyInput::Released
    };
    let mut deferred_swings = Vec::new();
    let admitted = mining.step_ticks(
        movement,
        input,
        frame.authority,
        |tick| {
            if swings.try_swing(tick, (effects.swing_duration)(tick))
                && let Some(actor) = send_mining_swing(&mut effects.send, frame.local_runtime_id)
            {
                deferred_swings.push((tick, actor));
            }
        },
        &mut effects.request_id,
        &mut effects.predict_break,
    );
    for (tick, actor) in deferred_swings {
        movement.defer_mining_swing(tick, actor);
    }
    result.mining.extend(admitted);
    result
}
