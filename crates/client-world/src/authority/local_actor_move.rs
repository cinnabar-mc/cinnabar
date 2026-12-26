//! Server actor positions retained independently of the client-fed local rig.

use super::*;
use protocol::{ActorMoveEvent, ActorPositionOrigin, PLAYER_NETWORK_OFFSET};

/// The newest decoded server target, independent of cross-lane commit order.
#[derive(Debug, Clone, Copy)]
pub(super) struct LocalActorPosition {
    sequences: [u64; 3],
    position: [f32; 3],
    /// Sequence of the move that created this target.
    first: u64,
}

impl WorldAuthority {
    /// Completes a partial move from the server's earlier ones.
    ///
    /// The server leaves out the axes that equal its previous actor move, whatever teleports or
    /// corrections came between, so those never change what a missing axis stands for. The
    /// first partial move of a dimension starts from the last position the server set.
    pub(super) fn retain_local_actor_position(
        &mut self,
        sequence: u64,
        position: [Option<f32>; 3],
    ) -> [f32; 3] {
        let target = self
            .local
            .local_actor_position
            .get_or_insert(LocalActorPosition {
                sequences: [0; 3],
                position: self.resolved_server_position.position,
                first: sequence,
            });
        for (axis, value) in position.into_iter().enumerate() {
            if let Some(value) = value
                && sequence >= target.sequences[axis]
            {
                target.position[axis] = value;
                target.sequences[axis] = sequence;
            }
        }
        target.position
    }

    /// Starts the axes no move has set from a server position that preceded the first move in
    /// wire order but was applied after it.
    pub(super) fn rebase_local_actor_position(&mut self, sequence: u64, position: [f32; 3]) {
        let Some(target) = &mut self.local.local_actor_position else {
            return;
        };
        if sequence < target.first {
            for (axis, value) in position.into_iter().enumerate() {
                if target.sequences[axis] == 0 {
                    target.position[axis] = value;
                }
            }
        }
    }

    /// Retains every decoded target, but publishes only moves allowed to control this client.
    pub(super) fn commit_local_actor_move(&mut self, sequence: u64, movement: ActorMoveEvent) {
        if movement.runtime_id != self.local.local_player_runtime_id
            || movement.dimension != self.current_dimension
            || movement.player_mode.is_some()
        {
            return;
        }
        let offset = self
            .actors
            .get(self.local.local_player_runtime_id)
            .map_or(PLAYER_NETWORK_OFFSET, |actor| {
                actor.network_position_offset()
            });
        let mut updates = movement.position;
        for (axis, update) in updates.iter_mut().enumerate() {
            *update = update.filter(|value| value.is_finite());
            if let Some(value) = update
                && axis == 1
                && movement.position_origin == ActorPositionOrigin::Feet
            {
                *value += offset;
            }
        }
        let position = self.retain_local_actor_position(sequence, updates);
        for (aim, update) in self
            .local
            .local_actor_aim
            .iter_mut()
            .zip([movement.yaw, movement.pitch])
        {
            if let Some(value) = update.filter(|value| value.is_finite()) {
                *aim = value;
            }
        }
        if movement.controls_local_actor() {
            let resolved = self.resolve_position(sequence, position);
            self.push_committed_control(CommittedControlEvent::LocalActorMove {
                sequence,
                movement,
                aim: self.local.local_actor_aim,
                resolved,
            });
        }
    }
}

#[cfg(test)]
mod tests;
