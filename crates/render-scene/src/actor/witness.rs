use std::sync::{Arc, Mutex};

use bevy::prelude::Resource;

use render_model::{ActorRigRejects, ActorRigRoute};

const MAX_ACTOR_WITNESS_EMISSIONS_PER_STAGE: usize = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ActorMainWitness {
    pub local_snapshot: bool,
    pub local_visible: bool,
    pub expected_runtime_id: u64,
    pub visibility_runtime_id: u64,
    pub selected_count: usize,
    pub local_route: Option<ActorRigRoute>,
    pub frame_instances: usize,
    pub frame_manifest: usize,
    pub skin_bytes: usize,
    pub rejects: ActorRigRejects,
    pub unrigged_actors: usize, // tracked actors with no compiled rig, never drawn
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ActorPrepareWitness {
    pub input_instances: usize,
    pub input_manifest: usize,
    pub skin_bytes: usize,
    pub skin_plan: bool,
    pub valid: bool,
    pub prepared_instances: u32,
    pub maximum_vertices: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ActorQueueWitness {
    pub prepared_instances: u32,
    pub bind_group: bool,
    pub view_count: usize,
    pub queued: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ActorDrawWitness {
    pub executed: bool,
    pub instances: u32,
    pub maximum_vertices: u32,
}

#[derive(Default)]
struct ActorRuntimeWitnessState {
    emissions: [usize; 4],
    main: Option<ActorMainWitness>,
    prepare: Option<ActorPrepareWitness>,
    queue: Option<ActorQueueWitness>,
    draw: Option<ActorDrawWitness>,
}

#[derive(Clone, Default, Resource)]
pub struct ActorRuntimeWitness {
    state: Arc<Mutex<ActorRuntimeWitnessState>>,
}

#[expect(
    clippy::print_stderr,
    reason = "actor witness lines are marker output on raw stderr, read during live render investigations"
)]
impl ActorRuntimeWitness {
    fn changed<T: Copy + Eq>(
        &self,
        select: impl FnOnce(&mut ActorRuntimeWitnessState) -> &mut Option<T>,
        stage: usize,
        observation: T,
    ) -> bool {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let slot = select(&mut state);
        if *slot == Some(observation) {
            return false;
        }
        *slot = Some(observation);
        if state.emissions[stage] == MAX_ACTOR_WITNESS_EMISSIONS_PER_STAGE {
            return false;
        }
        state.emissions[stage] += 1;
        true
    }

    pub fn observe_main(&self, observation: ActorMainWitness) {
        if self.changed(|state| &mut state.main, 0, observation) && !cfg!(test) {
            eprintln!(
                "CINNABAR_ACTOR_WITNESS stage=main local_snapshot={} local_visible={} expected_runtime_id={} visibility_runtime_id={} selected_count={} local_route={:?} frame_instances={} frame_manifest={} skin_bytes={} rejects={:?} unrigged_actors={}",
                observation.local_snapshot,
                observation.local_visible,
                observation.expected_runtime_id,
                observation.visibility_runtime_id,
                observation.selected_count,
                observation.local_route,
                observation.frame_instances,
                observation.frame_manifest,
                observation.skin_bytes,
                observation.rejects,
                observation.unrigged_actors,
            );
        }
    }

    pub fn observe_prepare(&self, observation: ActorPrepareWitness) {
        if self.changed(|state| &mut state.prepare, 1, observation) && !cfg!(test) {
            eprintln!(
                "CINNABAR_ACTOR_WITNESS stage=prepare input_instances={} input_manifest={} skin_bytes={} skin_plan={} valid={} prepared_instances={} maximum_vertices={}",
                observation.input_instances,
                observation.input_manifest,
                observation.skin_bytes,
                observation.skin_plan,
                observation.valid,
                observation.prepared_instances,
                observation.maximum_vertices,
            );
        }
    }

    pub fn observe_queue(&self, observation: ActorQueueWitness) {
        if self.changed(|state| &mut state.queue, 2, observation) && !cfg!(test) {
            eprintln!(
                "CINNABAR_ACTOR_WITNESS stage=queue prepared_instances={} bind_group={} view_count={} queued={}",
                observation.prepared_instances,
                observation.bind_group,
                observation.view_count,
                observation.queued,
            );
        }
    }

    pub fn observe_draw(&self, observation: ActorDrawWitness) {
        if self.changed(|state| &mut state.draw, 3, observation) && !cfg!(test) {
            eprintln!(
                "CINNABAR_ACTOR_WITNESS stage=draw executed={} instances={} maximum_vertices={}",
                observation.executed, observation.instances, observation.maximum_vertices,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn witness_is_change_driven_and_globally_bounded() {
        let witness = ActorRuntimeWitness::default();
        let observation = ActorQueueWitness {
            prepared_instances: 1,
            bind_group: true,
            view_count: 1,
            queued: true,
        };
        witness.observe_queue(observation);
        witness.observe_queue(observation);
        assert_eq!(witness.state.lock().unwrap().emissions[2], 1);

        for index in 0..MAX_ACTOR_WITNESS_EMISSIONS_PER_STAGE * 2 {
            witness.observe_draw(ActorDrawWitness {
                executed: index % 2 == 0,
                instances: index as u32,
                maximum_vertices: 216,
            });
        }
        assert_eq!(
            witness.state.lock().unwrap().emissions[3],
            MAX_ACTOR_WITNESS_EMISSIONS_PER_STAGE
        );
    }
}
