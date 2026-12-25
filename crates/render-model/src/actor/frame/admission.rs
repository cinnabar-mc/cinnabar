//! Whole-actor admission to the bounded instance and pose arenas.
use super::{
    ActorCullView, ActorRigRejects, ActorRigSubmission, MAX_ACTOR_POSE_BONES,
    MAX_ACTOR_RENDER_INSTANCES, actor_rig_submission_is_visible, eligibility,
};

/// Drops the last-submitted actors, with every layer they wear, until the rest fit both arenas.
/// `order` holds deduplicated submission indices with each actor's layers adjacent.
pub(super) fn admit_whole_actors(
    order: &mut Vec<u32>,
    submissions: &[ActorRigSubmission],
    view: Option<ActorCullView>,
    rejects: &mut ActorRigRejects,
) {
    let bones = |index: &u32| submissions[*index as usize].input.previous_bones.len();
    if order.len() <= MAX_ACTOR_RENDER_INSTANCES
        && order.iter().map(bones).sum::<usize>() <= MAX_ACTOR_POSE_BONES
    {
        return;
    }
    let same_actor = |left: &u32, right: &u32| {
        let actor = |index: &u32| {
            let identity = submissions[*index as usize].input.identity;
            (identity.session_id, identity.dimension, identity.runtime_id)
        };
        actor(left) == actor(right)
    };
    let first_submitted = |layers: &[u32]| layers.iter().copied().min().unwrap_or(u32::MAX);
    let mut actors: Vec<_> = order
        .chunk_by(same_actor)
        .map(|layers| {
            let (mut instances, mut pose_bones) = (0, 0);
            for index in layers {
                let submission = &submissions[*index as usize];
                if eligibility::validate_input(submission).is_ok()
                    && actor_rig_submission_is_visible(submission, view)
                {
                    instances += 1;
                    pose_bones += bones(index);
                }
            }
            (first_submitted(layers), instances, pose_bones)
        })
        .collect();
    actors.sort_unstable();
    let (mut instances, mut pose_bones) = (0, 0);
    let Some(overflow) = actors
        .iter()
        .position(|&(_, actor_instances, actor_bones)| {
            instances += actor_instances;
            pose_bones += actor_bones;
            instances > MAX_ACTOR_RENDER_INSTANCES || pose_bones > MAX_ACTOR_POSE_BONES
        })
    else {
        return;
    };
    let rejected = if instances > MAX_ACTOR_RENDER_INSTANCES {
        &mut rejects.actor_capacity
    } else {
        &mut rejects.bone_capacity
    };
    *rejected += actors[overflow..]
        .iter()
        .map(|&(_, instances, _)| instances as u64)
        .sum::<u64>();
    let first_dropped = actors[overflow].0;
    *order = order
        .chunk_by(same_actor)
        .filter(|layers| first_submitted(layers) < first_dropped)
        .flatten()
        .copied()
        .collect();
}
