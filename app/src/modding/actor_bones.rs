//! Captures only bodies in the main pass, after the final actor publication.
use super::{ModHosts, ModRuntime};
use bevy::prelude::{DetectChanges, Res, ResMut, Resource};
use client_world::WorldAuthority;
use mod_host::module_observations::{BodyPose, BonePose};
use render_model::{ActorGpuInstance, EntityRigId};
use render_scene::{ActorRenderFrame, ActorRenderScene};
use std::{collections::HashMap, sync::Arc};

type Matrix = [[f32; 4]; 3];
type Poses = HashMap<u64, BodyPose>;

#[derive(Default, Resource)]
pub(super) struct Publication {
    session: u64,
    dimension: i32,
    bodies: Vec<(u64, client_world::ActorLife, BodyPose)>,
}

impl session_scope::SessionScoped for Publication {
    fn next_session(&mut self) -> Self {
        Self::default()
    }
}

/// Replace even a missing frame so a skipped draw cannot leave old poses behind.
pub(super) fn publish(
    runtime: Option<Res<ModRuntime>>,
    world: Option<Res<session_world::ClientWorld>>,
    frame: Option<Res<ActorRenderFrame>>,
    scene: Option<Res<ActorRenderScene>>,
    mut publication: ResMut<Publication>,
) {
    *publication = match (
        runtime.as_deref(),
        world.as_ref().and_then(|world| world.stream()),
        frame.as_ref(),
        scene.as_deref(),
    ) {
        (Some(runtime), Some(stream), Some(frame), Some(scene))
            if !runtime.suspended && frame.is_changed() =>
        {
            Publication::capture(&runtime.hosts, stream.authority(), frame, scene)
        }
        _ => Publication::default(),
    };
}

/// A single shared snapshot is consumed at the start of the next mod frame.
impl Publication {
    /// Fence the previous draw against removals, deaths and ID reuse before guest dispatch.
    pub(super) fn take(&mut self, authority: Option<&WorldAuthority>) -> Option<Arc<Poses>> {
        let frame = std::mem::take(self);
        let authority = authority?;
        if frame.bodies.is_empty()
            || frame.session != authority.actor_session_id()
            || frame.dimension != authority.current_dimension()
        {
            return None;
        }
        Some(Arc::new(
            frame
                .bodies
                .into_iter()
                .filter_map(|(id, life, pose)| {
                    (authority.actor(id)?.life() == life).then_some((id, pose))
                })
                .collect(),
        ))
    }

    /// No rig lookup or matrix work without a matching active reader.
    fn capture(
        hosts: &ModHosts,
        authority: &WorldAuthority,
        frame: &ActorRenderFrame,
        scene: &ActorRenderScene,
    ) -> Self {
        let reads =
            |player| (0..hosts.host_count()).any(|i| hosts.host(i).reads_actor_bones(player));
        let players = reads(true);
        let entities = reads(false);
        if !players && !entities {
            return Self::default();
        }
        Self::from_frame(authority, frame, players, entities, |runtime_id, id| {
            model(authority.actor_rig(runtime_id)?, id, scene)
        })
    }

    /// Resolve names and bind pivots once per submitted mesh, independent of actor count.
    fn from_frame(
        authority: &WorldAuthority,
        frame: &ActorRenderFrame,
        players: bool,
        entities: bool,
        resolve: impl Fn(u64, EntityRigId) -> Option<Vec<Joint>>,
    ) -> Self {
        let mut result = Self {
            session: authority.actor_session_id(),
            dimension: authority.current_dimension(),
            bodies: Vec::new(),
        };
        let mut models = HashMap::new();
        let rig = &frame.rig;
        let count = frame
            .main_pass_instance_count
            .map_or(rig.instances.len(), |n| n as usize);
        for (entry, instance) in rig.manifest.iter().zip(rig.instances.iter()).take(count) {
            let id = entry.identity;
            if id.layer != render_model::ACTOR_LAYER_BODY
                || id.session_id != result.session
                || id.dimension != result.dimension
            {
                continue;
            }
            let Some(actor) = authority.actor(id.runtime_id) else {
                continue;
            };
            let player = matches!(actor.kind, protocol::ActorKind::Player { .. });
            let granted = if player { players } else { entities };
            if actor.render_spawn_revision != id.spawn_revision || !granted {
                continue;
            }
            let Some(model) = models
                .entry(entry.rig)
                .or_insert_with(|| resolve(id.runtime_id, entry.rig))
            else {
                continue;
            };
            if model.len() != entry.bone_count as usize {
                continue;
            }
            let Some(bones) = pose(instance, model, &rig.previous_bones, &rig.current_bones) else {
                continue;
            };
            result
                .bodies
                .push((id.runtime_id, actor.life(), BodyPose { player, bones }));
        }
        result
    }
}

struct Joint {
    name: Arc<str>,
    parent: Option<Arc<str>>,
    pivot: [f32; 3],
}

/// Resolve the actual mesh's inherited names, retaining case and the renderer's bind pivots.
fn model(
    rig: actor_animation::ActorRigSnapshot<'_>,
    id: EntityRigId,
    scene: &ActorRenderScene,
) -> Option<Vec<Joint>> {
    let mesh = scene.geometry(id)?;
    let resolved;
    let bones: &[assets::EntityGeometryBone] = if render_model::is_skin_rig_id(id) {
        &rig.skin_geometry?.bones
    } else {
        let (assets, base) = rig.geometry_source()?;
        let body = EntityRigId(rig.rig.0);
        let index = if id == body {
            base
        } else {
            let index =
                id.0.checked_sub(render_model::layer_geometry_rig_id(body, 0).0)?;
            if !render_model::is_layer_geometry_rig_id(id) {
                return None;
            }
            index as usize
        };
        resolved = render_model::resolve_geometry_bones(assets, index).ok()?;
        &resolved
    };
    if bones.len() != mesh.bone_pivots.len() {
        return None;
    }
    let names: HashMap<_, Arc<str>> = bones
        .iter()
        .map(|b| (b.name.to_ascii_lowercase(), Arc::from(b.name.as_ref())))
        .collect();
    Some(
        bones
            .iter()
            .zip(mesh.bone_pivots.iter())
            .map(|(bone, &pivot)| Joint {
                name: names[&bone.name.to_ascii_lowercase()].clone(),
                parent: bone
                    .parent
                    .as_ref()
                    .and_then(|p| names.get(&p.to_ascii_lowercase()).cloned()),
                pivot,
            })
            .collect(),
    )
}

/// Match the vertex shader's point interpolation and preserve the full scaled linear basis.
fn pose(
    instance: &ActorGpuInstance,
    model: &[Joint],
    previous: &[Matrix],
    current: &[Matrix],
) -> Option<Vec<BonePose>> {
    let previous = previous
        .get(instance.previous_bone_base as usize..)?
        .get(..model.len())?;
    let current = current
        .get(instance.current_bone_base as usize..)?
        .get(..model.len())?;
    let t = instance.partial_tick.clamp(0., 1.);
    let root = instance.world_from_actor;
    let mix = |a: f32, b: f32| a * (1. - t) + b * t;
    let dot = |r: [f32; 4], v: [f32; 3]| r[0] * v[0] + r[1] * v[1] + r[2] * v[2];
    model
        .iter()
        .zip(previous)
        .zip(current)
        .map(|((joint, a), b)| {
            let point = |r: [f32; 4]| dot(r, joint.pivot) + r[3];
            let local = std::array::from_fn(|i| mix(point(a[i]), point(b[i])));
            let pivot = std::array::from_fn(|i| {
                f64::from(root[i][3])
                    + f64::from(instance.position_remainder[i])
                    + f64::from(dot(root[i], local))
            });
            let axes: [[f32; 3]; 3] = std::array::from_fn(|axis| {
                let column = std::array::from_fn(|i| mix(a[i][axis], b[i][axis]));
                root.map(|row| dot(row, column))
            });
            if !pivot.iter().all(|x| x.is_finite()) || !axes.iter().flatten().all(|x| x.is_finite())
            {
                return None;
            }
            Some(BonePose {
                name: joint.name.clone(),
                parent: joint.parent.clone(),
                pivot,
                axes,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDENTITY: Matrix = [[1., 0., 0., 0.], [0., 1., 0., 0.], [0., 0., 1., 0.]];

    /// The same runtime ID can change lives before the next callback.
    #[test]
    fn actor_bones_expire_on_death_and_world_changes() {
        let (mut authority, _) = super::super::module_observations::local_actor_fixture();
        let session = authority.actor_session_id();
        let dimension = authority.current_dimension();
        let life = authority.actor(1).unwrap().life();
        let frame = || Publication {
            session,
            dimension,
            bodies: vec![(
                1,
                life,
                BodyPose {
                    player: true,
                    bones: Vec::new(),
                },
            )],
        };
        let mut pending = frame();
        assert!(pending.take(Some(&authority)).unwrap().contains_key(&1));
        assert!(pending.take(Some(&authority)).is_none());
        let mut other = frame();
        other.dimension += 1;
        assert!(other.take(Some(&authority)).is_none());
        let mut other = frame();
        other.session += 1;
        assert!(other.take(Some(&authority)).is_none());
        authority
            .apply_ordered_event(
                protocol::WorldEvent::Actor(protocol::ActorEvent::Status(
                    protocol::ActorStatusEvent {
                        runtime_id: 1,
                        kind: protocol::ActorStatusKind::Death,
                        data: 0,
                    },
                )),
                Some(2),
            )
            .unwrap();
        assert!(frame().take(Some(&authority)).unwrap().is_empty());
    }

    /// A pivot displaced by animation rotates with the body, even below one world-space ULP.
    #[test]
    fn actor_bones_keep_interpolation_scale_and_sub_block_precision() {
        let instance = ActorGpuInstance {
            world_from_actor: [
                [0., 0., -2., 30_000_000.],
                [0., 0.5, 0., 10.],
                [2., 0., 0., -30_000_000.],
            ],
            position_remainder: [0.125, 0., -0.25],
            partial_tick: 0.25,
            current_bone_base: 1,
            ..Default::default()
        };
        let model = [Joint {
            name: "Fin.L".into(),
            parent: Some("Body".into()),
            pivot: [0.5, 1., 0.],
        }];
        let current = [[0., -1., 0., 1.], [1., 0., 0., 0.], [0., 0., 1., 1.]];
        let bones = pose(&instance, &model, &[IDENTITY], &[IDENTITY, current]).unwrap();
        assert_eq!(bones[0].pivot, [29_999_999.625, 10.4375, -29_999_999.5]);
        assert_eq!(
            bones[0].axes,
            [[0., 0.125, 1.5], [0., 0.375, -0.5], [-2., 0., 0.]]
        );
        assert!(pose(&instance, &model, &[IDENTITY], &[current]).is_none());
    }

    /// A synthetic published frame with one shared model and distinct palette offsets.
    fn crowd() -> (WorldAuthority, ActorRenderFrame) {
        use super::super::module_observations::spawn_player_fixture;
        let (mut authority, _) = super::super::module_observations::local_actor_fixture();
        let mut frame = ActorRenderFrame::default();
        let mut manifest = Vec::new();
        let mut instances = Vec::new();
        for i in 0..100u32 {
            let runtime_id = u64::from(i) + 2;
            spawn_player_fixture(&mut authority, runtime_id);
            let actor = authority.actor(runtime_id).unwrap();
            let identity = render_model::ActorRenderIdentity {
                session_id: authority.actor_session_id(),
                dimension: authority.current_dimension(),
                runtime_id,
                spawn_revision: actor.render_spawn_revision,
                ingress_sequence: runtime_id,
                source_tick: None,
                movement_revision: 1,
                pose_generation: render_api::PoseGeneration::new(1),
                layer: render_model::ACTOR_LAYER_BODY,
            };
            manifest.push(render_model::ActorDrawManifestEntry {
                identity,
                rig: EntityRigId(0),
                completed_tick: 1,
                reset_generation: 1,
                route: render_model::ActorRigRoute::Compiled,
                instance_index: i,
                previous_bone_base: i * 32,
                current_bone_base: i * 32,
                bone_count: 32,
            });
            instances.push(ActorGpuInstance {
                world_from_actor: IDENTITY,
                partial_tick: 0.35,
                previous_bone_base: i * 32,
                current_bone_base: i * 32,
                ..Default::default()
            });
        }
        frame.rig.manifest = manifest.into();
        frame.rig.instances = instances.into();
        frame.rig.previous_bones = vec![IDENTITY; 3200].into();
        frame.rig.current_bones =
            vec![[[0., -1., 0., 1.], [1., 0., 0., 0.], [0., 0., 1., 1.]]; 3200].into();
        (authority, frame)
    }

    /// Supplies model metadata without requiring a game installation.
    fn joints() -> Vec<Joint> {
        (0..32)
            .map(|i| Joint {
                name: format!("joint{i}").into(),
                parent: Some("root".into()),
                pivot: [0., i as f32 / 16., 0.],
            })
            .collect()
    }

    #[test]
    fn actor_bones_skip_ungranted_and_mask_only_bodies() {
        let (authority, mut frame) = crowd();
        frame.main_pass_instance_count = Some(1);
        assert!(
            Publication::from_frame(&authority, &frame, false, true, |_, _| unreachable!())
                .bodies
                .is_empty()
        );
        let mut visible =
            Publication::from_frame(&authority, &frame, true, false, |_, _| Some(joints()));
        let rows = visible.take(Some(&authority)).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[&2].bones.len(), 32);
    }

    /// Measures admission, transforms, allocation, life checks and publication for 100 players.
    #[test]
    #[ignore = "benchmark: measure 100 players in release mode without timing debug builds"]
    fn actor_bones_100_players() {
        use std::hint::black_box;
        let (authority, frame) = crowd();
        let capture = || {
            Publication::from_frame(&authority, &frame, true, false, |_, _| Some(joints()))
                .take(Some(&authority))
                .unwrap()
        };
        assert_eq!(capture().len(), 100);
        let start = std::time::Instant::now();
        for _ in 0..1000 {
            black_box(capture());
        }
        println!(
            "100 players, 3200 bone transforms and publication per frame: {:?}",
            start.elapsed() / 1000
        );
    }
}
