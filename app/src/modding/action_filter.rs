//! Converts the component contract to the semantic router's generic verdict applier.

use super::ModHosts;
use client_state::SemanticInputSnapshot;
use semantic_input::action_filter as input;

/// Completes owned releases on native-only and suspended paths without inventing presses.
pub(super) fn inactive(
    state: &mut input::ActionFilterState,
    input: Option<&mut SemanticInputSnapshot>,
    time_us: u128,
) {
    state.reset();
    if let Some(input) = input {
        input.filter_actions(state, None, clock(time_us), [false; 2], false, |_| None);
    }
}

/// Resolves one owner and applies its return value before gameplay consumes the input.
/// `repeat` holds the attack and item-use pulses mods requested; returns those admitted.
/// The caller admits a tap against live gameplay, independently of world-observation authority.
pub(super) fn apply(
    state: &mut input::ActionFilterState,
    input: Option<&mut SemanticInputSnapshot>,
    hosts: &mut ModHosts,
    enabled: bool,
    time_us: u128,
    repeat: [bool; 2],
    use_tap: bool,
) -> ([bool; 2], Option<(usize, String)>) {
    let Some(input) = input else {
        state.reset();
        return ([false; 2], None);
    };
    // Ownership follows the active instance across idle frames. The drive resets continuity
    // on scope or input changes, and the current sample decides which edges the guest may veto.
    let owner = hosts.action_filter_owner();
    let identity = owner.and_then(|i| hosts.host(i).action_filter_identity());
    let mut error = None;
    let pulse = input.filter_actions(
        state,
        identity,
        clock(time_us),
        repeat.map(|repeat| enabled && repeat),
        use_tap,
        |frame| {
            let index = owner?;
            if !enabled && !frame.transitions.iter().any(is_use_tap) {
                return Some(input::ActionVerdict::passthrough(frame));
            }
            match hosts.host_mut(index).filter_actions(to_guest(frame)) {
                Ok(verdict) => {
                    let mut accepted = verdict.accepted;
                    let release = if enabled {
                        [verdict.release.attack, verdict.release.item_use]
                    } else {
                        // This owner may veto the admitted tap. Other edges pass through.
                        for (keep, transition) in accepted.iter_mut().zip(&frame.transitions) {
                            *keep |= !is_use_tap(transition);
                        }
                        [true; 2]
                    };
                    Some(input::ActionVerdict { accepted, release })
                }
                Err(failure) => {
                    error = Some((index, format!("{failure:#}")));
                    None
                }
            }
        },
    );
    (pulse, error)
}

/// Only a tap repeats use without a held source.
fn is_use_tap(transition: &input::ActionTransition) -> bool {
    transition.action == input::FilterAction::ItemUse
        && transition.kind == input::TransitionKind::Repeat
        && !transition.held_after
}

/// Keeps the contract clock monotonic even beyond the u64 microsecond range.
fn clock(time_us: u128) -> u64 {
    u64::try_from(time_us).unwrap_or(u64::MAX)
}

/// Maps only the versioned actions and source kinds admitted by the component contract.
fn to_guest(frame: &input::ActionFilterFrame) -> mod_host::ActionFrame {
    let held = |value: [bool; 2]| mod_host::ActionHeld {
        attack: value[0],
        item_use: value[1],
    };
    mod_host::ActionFrame {
        epoch: frame.epoch,
        time_us: frame.time_us,
        physical: held(frame.physical),
        logical: held(frame.logical),
        transitions: frame
            .transitions
            .iter()
            .map(|t| mod_host::ActionTransition {
                held_after: t.held_after,
                action: match t.action {
                    input::FilterAction::Attack => mod_host::FilteredAction::Attack,
                    input::FilterAction::ItemUse => mod_host::FilteredAction::ItemUse,
                },
                kind: match t.kind {
                    input::TransitionKind::Press => mod_host::TransitionKind::Press,
                    input::TransitionKind::Release => mod_host::TransitionKind::Release,
                    input::TransitionKind::Repeat => mod_host::TransitionKind::Repeat,
                },
            })
            .collect(),
    }
}
