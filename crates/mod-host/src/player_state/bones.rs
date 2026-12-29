//! Bounded lowering of the immutable body publication.
use super::{State, cinnabar::extension::player_state::ActorBone};
use mod_api::{
    MAX_ACTOR_BONE_BYTES, MAX_ACTOR_BONE_IDS, MAX_ACTOR_BONE_NAMES, MAX_ACTOR_BONE_ROWS,
};

use wasmtime::component::ComponentType;

const BOUNDS: &str = "actor bone read exceeds bounds";

/// Selects before copying strings. A partial body would be indistinguishable from a smaller rig.
pub(super) fn read(
    state: &State,
    ids: Vec<u64>,
    names: Vec<String>,
) -> Result<Vec<Option<Vec<ActorBone>>>, String> {
    if !state.grants.players && !state.grants.entities {
        return Err("actor observation capability denied".into());
    }
    if ids.len() > MAX_ACTOR_BONE_IDS || names.len() > MAX_ACTOR_BONE_NAMES {
        return Err(BOUNDS.into());
    }
    let mut bytes =
        ids.len() * (u64::SIZE32 + Option::<Vec<ActorBone>>::SIZE32) + names.len() * String::SIZE32;
    for name in &names {
        bytes = bytes.saturating_add(name.len());
        if bytes > MAX_ACTOR_BONE_BYTES {
            return Err(BOUNDS.into());
        }
    }
    let names: std::collections::HashSet<_> = names.iter().map(String::as_str).collect();
    let mut rows = 0;
    let poses = state.player_state.observations.actor_bones.as_deref();
    ids.into_iter()
        .map(|id| {
            let Some(body) = poses.and_then(|poses| poses.get(&id)).filter(|body| {
                if body.player {
                    state.grants.players
                } else {
                    state.grants.entities
                }
            }) else {
                return Ok(None);
            };
            let mut selected = Vec::new();
            for bone in &body.bones {
                if !names.is_empty() && !names.contains(bone.name.as_ref()) {
                    continue;
                }
                rows += 1;
                bytes = bytes
                    .saturating_add(ActorBone::SIZE32)
                    .saturating_add(bone.name.len())
                    .saturating_add(bone.parent.as_ref().map_or(0, |name| name.len()));
                if rows > MAX_ACTOR_BONE_ROWS || bytes > MAX_ACTOR_BONE_BYTES {
                    return Err(BOUNDS.into());
                }
                selected.push(ActorBone {
                    name: bone.name.to_string(),
                    parent: bone.parent.as_deref().map(str::to_owned),
                    pivot: bone.pivot.into(),
                    axis_x: bone.axes[0].into(),
                    axis_y: bone.axes[1].into(),
                    axis_z: bone.axes[2].into(),
                });
            }
            Ok(Some(selected))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::cinnabar::extension::player_state::Host as _;
    use super::*;
    use crate::{
        ModGrants,
        module_observations::{BodyPose, BonePose},
    };

    /// A player and another actor whose model uses case-sensitive names.
    fn state(count: usize) -> State {
        let mut state = State::new(ModGrants::default(), String::new(), Default::default());
        let body = |player| BodyPose {
            player,
            bones: vec![
                BonePose {
                    name: "Fin.L".into(),
                    parent: Some("Core".into()),
                    pivot: [1., 2., 3.],
                    axes: [[0.; 3]; 3]
                };
                count
            ],
        };
        state.player_state.observations.actor_bones =
            Some(std::collections::HashMap::from([(1, body(true)), (2, body(false))]).into());
        state
    }

    #[test]
    fn actor_bones_freeze_kind_and_life_and_never_commit_old_facts() {
        let mut native = state(1);
        assert!(native.read_actor_bones(vec![1], vec![]).unwrap().is_err());
        native.grants.players = true;
        let mut frozen = native.frame_transaction();
        native.player_state.revoke();
        let rows = frozen
            .read_actor_bones(vec![2, 1, 3, 1], vec!["Fin.L".into()])
            .unwrap()
            .unwrap();
        assert!(rows[0].is_none() && rows[2].is_none());
        for i in [1, 3] {
            let bone = &rows[i].as_ref().unwrap()[0];
            assert_eq!(bone.parent.as_deref(), Some("Core"));
            assert_eq!(bone.pivot, (1., 2., 3.));
        }
        assert!(
            frozen
                .read_actor_bones(vec![1], vec!["fin.l".into()])
                .unwrap()
                .unwrap()[0]
                .as_ref()
                .unwrap()
                .is_empty()
        );
        native.accept_frame(frozen, false, false, 0);
        assert!(native.read_actor_bones(vec![1], vec![]).unwrap().unwrap()[0].is_none());
    }

    #[test]
    fn actor_bones_enforce_input_output_and_shared_read_limits() {
        let mut s = state(MAX_ACTOR_BONE_ROWS);
        s.grants.entities = true;
        for (ids, names) in [
            (vec![2; MAX_ACTOR_BONE_IDS + 1], vec![]),
            (vec![2], vec![String::new(); MAX_ACTOR_BONE_NAMES + 1]),
            (vec![2], vec!["a".repeat(MAX_ACTOR_BONE_BYTES)]),
            (vec![2, 2], vec![]),
            (
                vec![2],
                vec!["Fin.L".into(), "a".repeat(MAX_ACTOR_BONE_BYTES / 2)],
            ),
        ] {
            assert!(s.read_actor_bones(ids, names).unwrap().is_err());
        }
        let rows = s.read_actor_bones(vec![1, 2], vec![]).unwrap().unwrap();
        assert!(rows[0].is_none());
        assert_eq!(rows[1].as_ref().unwrap().len(), MAX_ACTOR_BONE_ROWS);
        for _ in 6..mod_api::MAX_PLAYER_STATE_READS {
            assert!(s.read_actor_lives(vec![]).unwrap().is_ok());
        }
        assert!(s.read_actor_bones(vec![], vec![]).is_err());
    }
}
