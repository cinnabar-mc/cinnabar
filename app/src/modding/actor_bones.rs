//! Captures only bodies in the main pass, after the final actor publication.
use super::ModRuntime;
use bevy::prelude::{DetectChanges, Res, ResMut, Resource};
use client_world::WorldAuthority;
use mod_host::module_observations::{BodyPose, BonePose};
use render_model::{ActorGpuInstance, EntityRigId};
use render_scene::{ActorDrawOutcome, ActorRenderFrame, ActorRenderScene};
use std::{
    collections::HashMap,
    sync::{Arc, Weak},
};

type Matrix = [[f32; 4]; 3];
pub(super) type Poses = HashMap<u64, BodyPose>;

#[derive(Default, Resource)]
pub(super) struct Publication {
    session: u64,
    dimension: i32,
    models: HashMap<EntityRigId, Model>,
    bodies: Vec<Body>,
    draws: ActorDrawOutcome,
}

/// A submitted body, with the actor life and artwork page it was submitted with.
struct Body {
    runtime_id: u64,
    life: client_world::ActorLife,
    page: render_model::ActorArtworkPageId,
    pose: BodyPose,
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
    draws: Option<Res<ActorDrawOutcome>>,
    mut publication: ResMut<Publication>,
) {
    match (
        runtime.as_deref(),
        world.as_ref().and_then(|world| world.stream()),
        frame.as_ref(),
        scene.as_deref(),
        draws.as_deref(),
    ) {
        (Some(runtime), Some(stream), Some(frame), Some(scene), Some(draws))
            if !runtime.suspended && frame.is_changed() =>
        {
            publication.draws = draws.clone();
            let hosts = &runtime.hosts;
            let reads =
                |player| (0..hosts.host_count()).any(|i| hosts.host(i).reads_actor_bones(player));
            publication.capture(stream.authority(), frame, scene, reads(true), reads(false))
        }
        _ => *publication = Publication::default(),
    };
}

/// A single shared snapshot is consumed at the start of the next mod frame.
impl Publication {
    /// Fence the previous draw against removals, deaths, ID reuse and the renderer's reported
    /// upload failures before guest dispatch. Rendering overlaps this frame, so a new failure can
    /// be reported one callback late. Waiting for it would serialize the two threads.
    pub(super) fn take(&mut self, authority: Option<&WorldAuthority>) -> Option<Arc<Poses>> {
        let bodies = std::mem::take(&mut self.bodies);
        let authority = authority?;
        if bodies.is_empty()
            || self.session != authority.actor_session_id()
            || self.dimension != authority.current_dimension()
        {
            return None;
        }
        Some(Arc::new(
            bodies
                .into_iter()
                .filter_map(|body| {
                    let current = authority.actor(body.runtime_id)?.life() == body.life;
                    (current && self.draws.draws(body.page)).then_some((body.runtime_id, body.pose))
                })
                .collect(),
        ))
    }

    /// No rig lookup or matrix work without an active reader of `players` or `entities`.
    fn capture(
        &mut self,
        authority: &WorldAuthority,
        frame: &ActorRenderFrame,
        scene: &ActorRenderScene,
        players: bool,
        entities: bool,
    ) {
        self.capture_frame(
            authority,
            frame,
            scene,
            players,
            entities,
            |runtime_id, id, bones| Source::for_rig(authority.actor_rig(runtime_id)?, id, bones),
        );
    }

    /// Move only successfully resolved, visible meshes into the next frame's cache.
    fn capture_frame<'a>(
        &mut self,
        authority: &WorldAuthority,
        frame: &ActorRenderFrame,
        scene: &ActorRenderScene,
        players: bool,
        entities: bool,
        source: impl Fn(u64, EntityRigId, usize) -> Option<Source<'a>>,
    ) {
        if !players && !entities {
            *self = Self::default();
            return;
        }
        let mut previous = std::mem::replace(
            self,
            Self {
                session: authority.actor_session_id(),
                dimension: authority.current_dimension(),
                draws: self.draws.clone(),
                ..Self::default()
            },
        );
        if previous.session != self.session || previous.dimension != self.dimension {
            previous.models.clear();
        }
        let rig = &frame.rig;
        let count = frame
            .main_pass_instance_count
            .map_or(rig.instances.len(), |n| n as usize);
        for (index, (entry, instance)) in rig
            .manifest
            .iter()
            .zip(rig.instances.iter())
            .enumerate()
            .take(count.min(render_model::MAX_ACTOR_RENDER_INSTANCES))
        {
            let id = entry.identity;
            if id.layer != render_model::ACTOR_LAYER_BODY
                || id.session_id != self.session
                || id.dimension != self.dimension
            {
                continue;
            }
            let Some(actor) = authority.actor(id.runtime_id) else {
                continue;
            };
            let player = matches!(actor.kind, protocol::ActorKind::Player { .. });
            let granted = if player { players } else { entities };
            let life = actor.life();
            if actor.render_spawn_revision != id.spawn_revision || life.dead || !granted {
                continue;
            }
            let model = match self.models.entry(entry.rig) {
                std::collections::hash_map::Entry::Occupied(slot) => slot.into_mut(),
                std::collections::hash_map::Entry::Vacant(slot) => {
                    let Some(mesh) = scene.geometry(entry.rig) else {
                        continue;
                    };
                    let Some(source) = source(id.runtime_id, entry.rig, mesh.bone_pivots.len())
                    else {
                        continue;
                    };
                    let Some(model) =
                        source.resolve(&mesh.bone_pivots, previous.models.remove(&entry.rig))
                    else {
                        continue;
                    };
                    slot.insert(model)
                }
            };
            let model = &model.joints;
            if model.len() != entry.bone_count as usize {
                continue;
            }
            let Some(bones) = pose(instance, model, &rig.previous_bones, &rig.current_bones) else {
                continue;
            };
            self.bodies.push(Body {
                runtime_id: id.runtime_id,
                life,
                page: frame.instance_pages.get(index).copied().unwrap_or(0),
                pose: BodyPose { player, bones },
            });
        }
    }
}

struct Joint {
    name: Arc<str>,
    parent: Option<Arc<str>>,
    pivot: [f32; 3],
}

/// The GPU catalog revision tracks vertex uploads. Equal vertices may carry different names.
struct Model {
    identity: Identity,
    pivots: Arc<[[f32; 3]]>,
    joints: Arc<[Joint]>,
}

enum Identity {
    Skin([u8; 32]),
    Catalog(Weak<[assets::EntityGeometry]>, usize),
}

enum Source<'a> {
    Skin(Arc<assets::SkinGeometry>),
    Catalog(&'a assets::RuntimeEntityAssets, usize),
}

impl<'a> Source<'a> {
    /// Select the model whose palette the renderer submitted, including controller layers.
    /// An emote draws a player's skin through a derived model with more than its own `bones`.
    fn for_rig(
        rig: actor_animation::ActorRigSnapshot<'a>,
        id: EntityRigId,
        bones: usize,
    ) -> Option<Self> {
        if render_model::is_skin_rig_id(id) {
            let skin = rig.skin_geometry?;
            return if skin.bones.len() == bones {
                Some(Self::Skin(Arc::clone(skin)))
            } else {
                actor_animation::custom_emote_skin(skin).map(Self::Skin)
            };
        }
        let (assets, base) = rig.geometry_source()?;
        let body = EntityRigId(rig.rig.0);
        let index = if id == body {
            base
        } else {
            if !render_model::is_layer_geometry_rig_id(id) {
                return None;
            }
            id.0.checked_sub(render_model::layer_geometry_rig_id(body, 0).0)? as usize
        };
        Some(Self::Catalog(assets, index))
    }

    /// Skin slots follow the renderer's input digest. Catalog IDs also need the table and index.
    /// Holding the pivot allocation prevents its address being recycled while it is cached.
    fn resolve(self, pivots: &Arc<[[f32; 3]]>, previous: Option<Model>) -> Option<Model> {
        if let Some(model) = previous
            && Arc::ptr_eq(pivots, &model.pivots)
            && match (&self, &model.identity) {
                (Self::Skin(skin), Identity::Skin(digest)) => skin.digest == *digest,
                (Self::Catalog(assets, index), Identity::Catalog(table, old)) => {
                    index == old && std::ptr::eq(table.as_ptr(), assets.geometries())
                }
                _ => false,
            }
        {
            return Some(model);
        }
        let resolved;
        let (identity, bones) = match &self {
            Self::Skin(skin) => (Identity::Skin(skin.digest), skin.bones.as_ref()),
            &Self::Catalog(assets, index) => {
                resolved = render_model::resolve_geometry_bones(assets, index).ok()?;
                (
                    Identity::Catalog(assets.geometry_identity(), index),
                    resolved.as_slice(),
                )
            }
        };
        if bones.len() != pivots.len() {
            return None;
        }
        let names: Vec<Arc<str>> = bones.iter().map(|b| Arc::from(b.name.as_ref())).collect();
        let by_name: HashMap<_, _> = names
            .iter()
            .map(|name| (name.to_ascii_lowercase(), name))
            .collect();
        let joints = bones
            .iter()
            .zip(pivots.iter())
            .zip(&names)
            .map(|((bone, &pivot), name)| Joint {
                name: Arc::clone(name),
                parent: bone
                    .parent
                    .as_ref()
                    .and_then(|p| by_name.get(&p.to_ascii_lowercase()).map(|n| Arc::clone(n))),
                pivot,
            })
            .collect();
        Some(Model {
            identity,
            pivots: Arc::clone(pivots),
            joints,
        })
    }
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

/// Names a mod with the players grant reads for one body of the published frame, once drawn.
#[cfg(test)]
pub(crate) fn drawn_player_bones(world: &bevy::prelude::World, id: u64) -> Option<Vec<Arc<str>>> {
    let authority = world
        .resource::<session_world::ClientWorld>()
        .stream()?
        .authority();
    let mut publication = Publication::default();
    publication.draws.publish(true, []);
    publication.capture(authority, world.resource(), world.resource(), true, false);
    let bodies = publication.take(Some(authority))?;
    let bones = bodies.get(&id)?.bones.iter();
    Some(bones.map(|bone| Arc::clone(&bone.name)).collect())
}

#[cfg(test)]
impl Publication {
    /// A single player body accepted by the renderer.
    pub(super) fn drawn_body(authority: &WorldAuthority, runtime_id: u64) -> Self {
        let frame = Self {
            session: authority.actor_session_id(),
            dimension: authority.current_dimension(),
            bodies: vec![Body {
                runtime_id,
                life: authority.actor(runtime_id).unwrap().life(),
                page: 0,
                pose: BodyPose {
                    player: true,
                    bones: Vec::new(),
                },
            }],
            ..Self::default()
        };
        frame.draws.publish(true, []);
        frame
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A publication whose renderer drew every page.
    fn drawn() -> Publication {
        let publication = Publication::default();
        publication.draws.publish(true, []);
        publication
    }

    const IDENTITY: Matrix = [[1., 0., 0., 0.], [0., 1., 0., 0.], [0., 0., 1., 0.]];

    /// The same runtime ID can change lives before the next callback.
    #[test]
    fn actor_bones_expire_on_death_and_world_changes() {
        let (mut authority, _) = super::super::module_observations::local_actor_fixture();
        let frame = || Publication::drawn_body(&authority, 1);
        let mut pending = frame();
        assert!(pending.take(Some(&authority)).unwrap().contains_key(&1));
        assert!(pending.take(Some(&authority)).is_none());
        let mut other = frame();
        other.dimension += 1;
        assert!(other.take(Some(&authority)).is_none());
        let mut other = frame();
        other.session += 1;
        assert!(other.take(Some(&authority)).is_none());
        let mut before_death = frame();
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
        assert!(before_death.take(Some(&authority)).unwrap().is_empty());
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

    /// A published frame with distinct skin slots and palette offsets.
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
                rig: render_model::skin_rig_id(i),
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

    /// Parse a distinct skin model with 32 joints and one cube using the production loader.
    fn skin(slot: u32, height: u32) -> assets::SkinGeometry {
        use serde_json::json;
        let root = format!("Root{slot}");
        let mut bones = vec![json!({"name":root, "pivot":[0,height,0],
            "cubes":[{"origin":[0,0,0],"size":[1,1,1],"uv":[0,0]}]})];
        bones.extend((1..32).map(|i| {
            json!({
                "name":format!("Joint{slot}_{i}"),"parent":root,"pivot":[0,i,0]
            })
        }));
        let data = json!({"format_version":"1.12.0","minecraft:geometry":[{
            "description":{"identifier":"geometry.fixture","texture_width":64,"texture_height":64},
            "bones":bones
        }]});
        assets::parse_skin_geometry(
            r#"{"geometry":{"default":"geometry.fixture"}}"#,
            &data.to_string(),
        )
        .unwrap()
        .unwrap()
    }

    /// Build resident meshes before measuring the consumer of the published frame.
    fn skins(count: u32) -> (ActorRenderScene, Vec<Arc<assets::SkinGeometry>>) {
        let mut scene = ActorRenderScene::default();
        let skins: Vec<_> = (0..count).map(|i| Arc::new(skin(i, i % 16))).collect();
        scene
            .insert_geometries(
                skins
                    .iter()
                    .enumerate()
                    .map(|(i, skin)| {
                        render_model::skin_geometry(skin, render_model::skin_rig_id(i as u32))
                            .unwrap()
                    })
                    .collect(),
            )
            .unwrap();
        (scene, skins)
    }

    #[test]
    fn actor_bones_skip_ungranted_and_mask_only_bodies() {
        let (authority, mut frame) = crowd();
        let (scene, skins) = skins(2);
        let mut visible = drawn();
        frame.main_pass_instance_count = Some(2);
        visible.capture_frame(
            &authority,
            &frame,
            &scene,
            false,
            true,
            |_, _, _| unreachable!(),
        );
        assert!(visible.bodies.is_empty());
        let source = |id: u64, _, _| Some(Source::Skin(Arc::clone(&skins[id as usize - 2])));
        visible.capture_frame(&authority, &frame, &scene, true, false, source);
        assert_eq!(visible.models.len(), 2);
        frame.main_pass_instance_count = Some(1);
        visible.capture_frame(&authority, &frame, &scene, true, false, source);
        assert_eq!(visible.models.len(), 1);
        let rows = visible.take(Some(&authority)).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[&2].bones.len(), 32);
        visible.capture_frame(
            &authority,
            &frame,
            &scene,
            false,
            false,
            |_, _, _| unreachable!(),
        );
        assert!(visible.models.is_empty());
    }

    /// A corpse keeps drawing through its death animation, but its poses end with its life.
    #[test]
    fn actor_bones_exclude_bodies_already_dead_when_drawn() {
        let (mut authority, mut frame) = crowd();
        frame.main_pass_instance_count = Some(2);
        let (scene, skins) = skins(2);
        authority
            .apply_ordered_event(
                protocol::WorldEvent::Actor(protocol::ActorEvent::Status(
                    protocol::ActorStatusEvent {
                        runtime_id: 2,
                        kind: protocol::ActorStatusKind::Death,
                        data: 0,
                    },
                )),
                Some(1000),
            )
            .unwrap();
        assert!(authority.actor(2).unwrap().life().dead);
        let mut publication = drawn();
        publication.capture_frame(&authority, &frame, &scene, true, false, |id, _, _| {
            Some(Source::Skin(Arc::clone(&skins[id as usize - 2])))
        });
        let rows = publication.take(Some(&authority)).unwrap();
        assert_eq!(rows.keys().copied().collect::<Vec<_>>(), [3]);
    }

    /// A body whose upload or artwork page failed was skipped, whatever the CPU frame holds.
    #[test]
    fn actor_bones_follow_the_renderers_draw_outcome() {
        let (authority, mut frame) = crowd();
        frame.main_pass_instance_count = Some(2);
        frame.instance_pages = [0, 4].into();
        let (scene, skins) = skins(2);
        let mut publication = Publication::default();
        let outcome = publication.draws.clone();
        let mut read = || {
            publication.capture_frame(&authority, &frame, &scene, true, false, |id, _, _| {
                Some(Source::Skin(Arc::clone(&skins[id as usize - 2])))
            });
            let mut ids: Vec<_> = publication
                .take(Some(&authority))
                .unwrap()
                .keys()
                .copied()
                .collect();
            ids.sort_unstable();
            ids
        };
        assert!(
            read().is_empty(),
            "nothing is drawn before the first report"
        );
        outcome.publish(true, []);
        assert_eq!(read(), [2, 3]);
        outcome.publish(true, [4]);
        assert_eq!(read(), [2]);
        outcome.publish(false, []);
        assert!(read().is_empty());
        outcome.publish(true, []);
        assert_eq!(read(), [2, 3]);
    }

    /// Reuse the same slot and frame revision for different source data and mesh pivots.
    #[test]
    fn actor_bones_reused_slot_refreshes_names_parents_and_pivots() {
        let (authority, mut frame) = crowd();
        frame.main_pass_instance_count = Some(1);
        let (mut scene, skins) = skins(1);
        let mut publication = Publication::default();
        let id = render_model::skin_rig_id(0);
        publication.capture_frame(&authority, &frame, &scene, true, false, |_, _, _| None);
        assert!(publication.models.is_empty());
        publication.capture_frame(&authority, &frame, &scene, true, false, |_, _, _| {
            Some(Source::Skin(Arc::clone(&skins[0])))
        });
        assert_eq!(&*publication.models[&id].joints[0].name, "Root0");
        let renamed = Arc::new(skin(100, 0));
        publication.capture_frame(&authority, &frame, &scene, true, false, |_, _, _| {
            Some(Source::Skin(Arc::clone(&renamed)))
        });
        let joints = &publication.models[&id].joints;
        assert_eq!(&*joints[0].name, "Root100");
        assert_eq!(joints[1].parent.as_deref(), Some("Root100"));
        assert_eq!(joints[0].pivot, [0.; 3]);
        let moved = Arc::new(skin(101, 12));
        scene
            .insert_geometry(render_model::skin_geometry(&moved, id).unwrap())
            .unwrap();
        publication.capture_frame(&authority, &frame, &scene, true, false, |_, _, _| {
            Some(Source::Skin(Arc::clone(&moved)))
        });
        let joints = &publication.models[&id].joints;
        assert_eq!(&*joints[0].name, "Root101");
        assert_eq!(joints[0].pivot, [0., 0.75, 0.]);
    }

    /// A new GPU upload revision alone does not invalidate any unchanged skeleton.
    #[test]
    fn actor_bones_unchanged_models_reuse_every_joint_allocation() {
        let (authority, mut frame) = crowd();
        let (scene, skins) = skins(100);
        let mut publication = drawn();
        let source = |id: u64, _, _| Some(Source::Skin(Arc::clone(&skins[id as usize - 2])));
        publication.capture_frame(&authority, &frame, &scene, true, false, source);
        let first: Vec<_> = publication
            .models
            .iter()
            .map(|(&id, model)| (id, model.joints.clone()))
            .collect();
        assert_eq!(first.len(), 100);
        publication.take(Some(&authority)).unwrap();
        frame.rig.geometry_revision += 1;
        publication.capture_frame(&authority, &frame, &scene, true, false, source);
        for (id, joints) in first {
            assert!(Arc::ptr_eq(&joints, &publication.models[&id].joints));
        }
    }

    /// Measures first and steady captures including resolution of a different skin per player.
    #[test]
    #[ignore = "benchmark: measure 100 players in release mode without timing debug builds"]
    fn actor_bones_100_players() {
        use std::{hint::black_box, time::Instant};
        let (authority, frame) = crowd();
        let (scene, skins) = skins(100);
        let mut publication = drawn();
        let mut capture = || {
            publication.capture_frame(&authority, &frame, &scene, true, false, |id, _, _| {
                Some(Source::Skin(Arc::clone(&skins[id as usize - 2])))
            });
            publication.take(Some(&authority)).unwrap()
        };
        let start = Instant::now();
        let first = black_box(capture());
        let cold = start.elapsed();
        assert_eq!(first.len(), 100);
        for (&id, body) in first.iter() {
            assert_eq!(body.bones.len(), 32);
            assert_eq!(&*body.bones[0].name, format!("Root{}", id - 2));
        }
        drop(first);
        let start = Instant::now();
        for _ in 0..1000 {
            black_box(capture());
        }
        println!(
            "100 players, 100 distinct rigs, 3200 bones: first {cold:?}, steady {:?} per frame",
            start.elapsed() / 1000
        );
    }
}
