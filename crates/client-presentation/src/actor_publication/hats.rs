//! Catalog attachments follow admitted actors and their current bone poses.
use super::{GroundEffectWearer, RemoteHat};
use crate::presentation::actors::ActorPresentationBatch;
use bevy::prelude::Resource;
use cosmetics::Item;
use render_model::{
    ACTOR_LAYER_BODY, ActorEmitterTransform, ActorMaterial, ActorRigRoute,
    hats::{self, HatPoseCache},
};
use std::{collections::HashMap, sync::Arc};

/// Immutable selections in API order, indexed by actor lifetime for repeated frame reads.
#[derive(Clone, Default)]
pub struct RemoteHats(Option<Arc<Selections>>);

#[derive(Default)]
struct Selections {
    ground: Vec<GroundEffectWearer>,
    by_actor: HashMap<(u64, u64), Vec<Item>>,
}

impl FromIterator<RemoteHat> for RemoteHats {
    fn from_iter<T: IntoIterator<Item = RemoteHat>>(items: T) -> Self {
        let mut selections = Selections::default();
        let mut seen = std::collections::HashSet::new();
        for item in items {
            selections
                .by_actor
                .entry((item.runtime_id, item.spawn_revision))
                .or_default()
                .push(item.hat);
            if hats::rig(item.hat).is_ground_effect() {
                let wearer = GroundEffectWearer {
                    runtime_id: item.runtime_id,
                    spawn_revision: item.spawn_revision,
                    item: item.hat,
                };
                if seen.insert(wearer) {
                    selections.ground.push(wearer);
                }
            }
        }
        Self((!selections.by_actor.is_empty()).then(|| Arc::new(selections)))
    }
}

impl RemoteHats {
    /// Whether attachment playback has no remote wearers.
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_none()
    }

    /// Ground effects retain the API's order across wearers.
    pub(super) fn ground(&self) -> &[GroundEffectWearer] {
        self.0.as_ref().map_or(&[], |items| &items.ground)
    }

    /// Never carries an attachment across runtime ID reuse.
    pub(super) fn for_actor(&self, id: u64, revision: u64) -> &[Item] {
        self.0
            .as_ref()
            .and_then(|items| items.by_actor.get(&(id, revision)))
            .map_or(&[], Vec::as_slice)
    }
}

/// Identifies one authored emitter of one equipped item on one actor lifetime.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CosmeticEmitterKey {
    pub runtime_id: u64,
    pub spawn_revision: u64,
    pub item: Item,
    pub emitter: u8,
}

/// A world-visible cosmetic emitter placed on this frame's posed attachment.
#[derive(Clone, Debug)]
pub struct CosmeticEmitterPlacement {
    pub key: CosmeticEmitterKey,
    /// Client-owned effect identifier; register `effect` under it before spawning.
    pub identifier: Arc<str>,
    pub effect: Arc<[u8]>,
    /// Particle-atlas tile key and `COSMETIC_SPRITE_SIDE`² RGBA8 texels for `atlas.cosmetic`
    /// effects; `None` when the effect samples a runtime atlas path.
    pub sprite: Option<hats::CosmeticSprite>,
    pub transform: ActorEmitterTransform,
    /// What 32-bit rounding took from `transform.position`, for drawing only.
    pub position_remainder: [f32; 3],
}

/// Emitters of every cosmetic the latest actor frame draws; absent items have no emitters.
#[derive(Resource, Default)]
pub struct CosmeticEmitterPlacements(pub Vec<CosmeticEmitterPlacement>);

/// Geometry and render-only skeletons sampled for the current attachment frame.
#[derive(Default)]
pub(super) struct AttachmentFrame<'a> {
    pub collisions: Option<&'a dyn crate::observations::CollisionLookup>,
    pub hidden_local: Option<&'a render_model::ActorRigSubmission>,
    /// The batch's local body is drawn only into shader-pack shadows, so it keeps just the
    /// companions a hidden local body keeps.
    pub shadow_only_local: bool,
    pub geometries: &'a [render_model::ActorRigGeometry],
    pub equipment: Option<&'a crate::presentation::equipment::EquipmentRuntime>,
    pub local_emote: Option<&'a actor_animation::CustomEmotePose>,
    pub remote_emotes:
        Option<&'a bevy::platform::collections::HashMap<u64, actor_animation::CustomEmotePose>>,
}

impl<'a> AttachmentFrame<'a> {
    /// Uses the same articulated skeleton as the submitted body during custom playback.
    pub(super) fn rig(
        &'a self,
        rig: actor_animation::ActorRigSnapshot<'a>,
        local: bool,
    ) -> actor_animation::ActorRigSnapshot<'a> {
        let emote = if local {
            self.local_emote
        } else {
            self.remote_emotes
                .and_then(|poses| poses.get(&rig.actor.runtime_id))
        };
        emote.map_or(rig, |pose| pose.snapshot(rig))
    }
}

/// Bedrock's emissive-alpha state for fullbright catalog items: opaque and depth-writing, with
/// the body's culling and overlay suppression, so player cosmetics stay two-sided as before.
fn emissive_material(body: ActorMaterial) -> ActorMaterial {
    ActorMaterial {
        state: Some(assets::EntityRenderMaterialState {
            alpha_test: true,
            emissive: true,
            disable_overlay: body.state.is_some_and(|state| state.disable_overlay),
            ..Default::default()
        }),
        render_state: Some(render_api::render_state::RenderState {
            cull: body.raster().cull,
            ..assets::entity::material::UNAUTHORED_RENDER_STATE
        }),
        ..body
    }
}

#[derive(Default)]
struct Attachment {
    companion: super::companions::State,
    cloth: hats::cloth::ClothState,
    wind: hats::EarWind,
    motion: hats::Motion,
    poses: [HatPoseCache; 2],
    seen: u64,
    pose_reset: Option<u64>,
    sampled: f64,
}

impl Attachment {
    /// Samples elapsed playback only when a world attachment or a visible HUD needs it.
    fn sample_motion(&mut self, item: Item, speed: f32, now: f64) {
        let elapsed = (now - self.sampled).max(0.0) as f32;
        self.motion.bend = self.wind.advance(item, speed, elapsed);
        self.motion.advance(item, elapsed);
        self.sampled = now;
    }

    /// Samples attachment bones and advances fabric against the owning avatar's body proxies.
    fn pose(
        &mut self,
        (item, model): (Item, &hats::HatRig),
        body: &render_model::ActorRigSubmission,
        (names, bindings): (
            &[Box<str>],
            Option<&Arc<render_model::ActorAttachmentBindings>>,
        ),
        timing: (f32, f32),
        colliders: &[hats::cloth::Collider],
    ) -> Option<hats::cloth::ClothPose> {
        let bone = self.poses[1].anchor(item, bindings, names)?;
        let previous = *body.input.previous_bones.get(bone)?;
        let current = *body.input.current_bones.get(bone)?;
        let current_pose = self.poses[1].pose(item, current, self.motion);
        let previous_pose = if previous == current {
            Arc::clone(&current_pose)
        } else {
            self.poses[0].pose(item, previous, self.motion)
        };
        if !model.has_cloth() {
            return Some((previous_pose, current_pose));
        }
        if self
            .pose_reset
            .replace(body.input.reset_generation)
            .is_some_and(|old| old != body.input.reset_generation)
        {
            // The authority's first-person context can arrive after the visibility change.
            self.cloth.reanchor();
        }
        let bases = [previous_pose, current_pose];
        Some(
            self.cloth
                .pose(
                    item,
                    bases.clone(),
                    body.world_from_actor,
                    timing,
                    colliders,
                )
                .unwrap_or_else(|| {
                    let [previous, current] = bases;
                    (previous, current)
                }),
        )
    }
}
#[derive(Default)]
pub(super) struct HatState {
    attachments: HashMap<(u64, u64, Item), Attachment>,
    contact_index: super::cloth_contacts::ContactIndex,
    contacts: Vec<hats::cloth::Collider>,
    local: Vec<Item>,
    local_companions: bool,
    local_attachments: HashMap<Item, Attachment>,
    /// Submission indices of this frame's attachments, for emitter placement.
    drawn: Vec<(usize, Item, &'static hats::HatRig)>,
    seconds: f32,
    elapsed: f64,
    speed: f32,
    motion: Vec<(Item, hats::Motion)>,
    textures: HashMap<Item, (&'static hats::HatRig, u32)>,
    frame: u64,
}
impl HatState {
    /// Captures selections and a clock without evaluating hidden attachments.
    pub(super) fn advance(&mut self, items: &[Item], speed: f32, seconds: f32) {
        self.seconds = if seconds.is_finite() {
            seconds.max(0.0)
        } else {
            0.0
        };
        self.elapsed += f64::from(self.seconds);
        self.speed = speed;
        self.frame = self.frame.wrapping_add(1);
        if self.local != items {
            self.local_companions = items
                .iter()
                .any(|item| hats::rig(*item).companion().is_some());
            self.local.clear();
            self.local.extend_from_slice(items);
            self.local_attachments
                .retain(|item, _| items.contains(item));
            for &item in items {
                self.local_attachments
                    .entry(item)
                    .or_insert_with(|| Attachment {
                        sampled: self.elapsed - f64::from(self.seconds),
                        ..Default::default()
                    });
            }
        }
    }

    /// Samples equipped motion on demand, retaining the shared HUD publication's storage.
    pub(super) fn local_motion(&mut self) -> &[(Item, hats::Motion)] {
        self.motion.clear();
        for &item in &self.local {
            let attachment = self
                .local_attachments
                .get_mut(&item)
                .expect("equipped attachment");
            attachment.sample_motion(item, self.speed, self.elapsed);
            self.motion.push((item, attachment.motion));
        }
        &self.motion
    }

    /// Submits each slot at its catalog bone, sharing immutable geometry and one texture per item.
    pub(super) fn attach(
        &mut self,
        batch: &mut ActorPresentationBatch,
        stream: Option<&chunk_pipeline::WorldStream>,
        items: &RemoteHats,
        scene: &mut render_scene::ActorRenderScene,
        partial_tick: f32,
        frame: AttachmentFrame<'_>,
    ) {
        self.drawn.clear();
        let Some(stream) = stream else {
            self.attachments.clear();
            return;
        };
        // Built for the first companion and shared by the rest.
        let mut terrain = None;
        self.textures.clear();
        if self.local.is_empty() && items.0.is_none() {
            self.attachments.clear();
            return;
        }
        let hidden_local = frame.hidden_local.filter(|_| self.local_companions);
        let body_count = batch.submissions.len();
        let mut indexed = false;
        for index in 0..body_count + usize::from(hidden_local.is_some()) {
            let hidden = index == body_count;
            let body = if hidden {
                hidden_local.expect("hidden body counted")
            } else {
                &batch.submissions[index]
            };
            let id = body.input.identity.runtime_id;
            if body.input.identity.layer != ACTOR_LAYER_BODY || body.route == ActorRigRoute::NoDraw
            {
                continue;
            }
            let local = id == stream.local_player_runtime_id();
            if (local && self.local.is_empty()) || (!local && items.0.is_none()) {
                continue;
            }
            let Some(actor) = stream.authority().actor(id) else {
                continue;
            };
            if actor.is_invisible() {
                continue;
            }
            let selected = if local {
                self.local.as_slice()
            } else {
                items.for_actor(id, actor.spawn_revision)
            };
            if selected.is_empty() {
                continue;
            }
            let hidden = hidden || (local && frame.shadow_only_local);
            let mut sampled = false;
            let mut wearer = None;
            let mut speed = None;
            for &item in selected {
                let cached = self.textures.get(&item).copied();
                let model = cached.map_or_else(|| hats::rig(item), |(model, _)| model);
                if model.is_ground_effect() || (hidden && model.companion().is_none()) {
                    continue;
                }
                let Some(rig) = *wearer.get_or_insert_with(|| {
                    stream
                        .authority()
                        .actor_rig(id)
                        .map(|rig| frame.rig(rig, local))
                }) else {
                    break;
                };
                let body = if let Some(local) = hidden_local.filter(|_| index == body_count) {
                    local
                } else {
                    &batch.submissions[index]
                };
                let attachment = if local {
                    let attachment = self.local_attachments.entry(item).or_default();
                    if attachment.seen.wrapping_add(1) != self.frame {
                        attachment.cloth = Default::default();
                    }
                    attachment.seen = self.frame;
                    attachment.sample_motion(item, self.speed, self.elapsed);
                    attachment
                } else {
                    let attachment = self
                        .attachments
                        .entry((id, actor.spawn_revision, item))
                        .or_default();
                    let speed = *speed.get_or_insert_with(|| {
                        if actor.interpolation_ticks_remaining > 0 {
                            hats::forward_speed(actor.velocity, actor.head_yaw)
                                / simulation_clock::TICKS_PER_SECOND as f32
                        } else {
                            0.0
                        }
                    });
                    attachment.motion.bend = attachment.wind.advance(item, speed, self.seconds);
                    attachment.motion.advance(item, self.seconds);
                    attachment.seen = self.frame;
                    attachment
                };
                if model.has_cloth() && !sampled {
                    if !indexed {
                        self.contact_index
                            .rebuild(&batch.submissions[..body_count], frame.geometries);
                        indexed = true;
                    }
                    self.contact_index.sample(
                        &mut self.contacts,
                        body,
                        &rig,
                        &batch.submissions,
                        scene,
                        (partial_tick, frame.geometries, frame.equipment),
                    );
                    sampled = true;
                }
                let companion = if model.companion().is_some() {
                    let Some(collisions) = frame.collisions else {
                        continue;
                    };
                    let world = terrain.get_or_insert_with(|| {
                        sim::PaletteWorld::new(
                            stream.collision_store(),
                            collisions.registry(stream.network_id_mode()),
                            stream.current_dimension(),
                            Default::default(),
                        )
                    });
                    let Some(frame) = attachment.companion.advance(
                        item,
                        body,
                        actor.head_yaw,
                        self.seconds,
                        world,
                    ) else {
                        continue;
                    };
                    Some(frame)
                } else {
                    None
                };
                let poses = if let Some(frame) = &companion {
                    Some((Arc::clone(&frame.1), Arc::clone(&frame.1)))
                } else {
                    attachment.pose(
                        (item, model),
                        body,
                        (rig.bone_names, rig.attachments),
                        (self.seconds, partial_tick),
                        &self.contacts,
                    )
                };
                let Some((previous, current)) = poses else {
                    continue;
                };
                let mut submission = render_model::ActorRigSubmission {
                    input: render_model::ActorRigRenderInput {
                        rig: model.geometry.id,
                        previous_bones: previous,
                        current_bones: current,
                        ..body.input
                    },
                    ..*body
                };
                let texture_layer = if let Some((_, layer)) = cached {
                    layer
                } else {
                    let Some(layer) = batch.admit_skin(model.world_pixels().clone()) else {
                        continue;
                    };
                    if !scene.contains_geometry(model.geometry.id) {
                        let _ = scene.insert_geometry(model.geometry.clone());
                    }
                    self.textures.insert(item, (model, layer));
                    layer
                };
                if let Some((placement, _)) = &companion {
                    submission.world_from_actor = *placement;
                    submission.position_remainder = [0.0; 3];
                    submission.light = super::companions::lighting(*placement, |position| {
                        stream.solved_light_at(position)
                    });
                } else if model.has_cloth() {
                    submission.world_from_actor = attachment
                        .cloth
                        .fitted_placement()
                        .unwrap_or(submission.world_from_actor);
                }
                submission.input.identity.layer = model.slot_layer;
                submission.texture_layer = texture_layer;
                submission.tint = 0;
                if model.is_pet {
                    submission.material.suppress_overlay = true;
                    submission.overlay_rgba8 = 0;
                }
                if model.emissive() {
                    submission.material = emissive_material(submission.material);
                }
                self.drawn.push((batch.submissions.len(), item, model));
                batch.artwork.push(submission.input.identity, None);
                batch.submissions.push(submission);
            }
        }
        self.attachments
            .retain(|_, attachment| attachment.seen == self.frame);
    }

    /// Identifies independently placed companions that remain visible beside a coverage-only owner.
    pub(super) fn independent_layers(&self, batch: &ActorPresentationBatch) -> Vec<(u64, u8)> {
        self.drawn
            .iter()
            .filter_map(|&(index, _, model)| {
                model.companion()?;
                let identity = batch.submissions.get(index)?.input.identity;
                Some((identity.runtime_id, identity.layer))
            })
            .collect()
    }

    /// Replaces `placements` with the emitters of this frame's attachments that still draw after
    /// visibility styling, sampled at the frame's actor interpolation like their vertices.
    pub(super) fn place_emitters(
        &self,
        batch: &ActorPresentationBatch,
        partial_tick: f32,
        placements: &mut Vec<CosmeticEmitterPlacement>,
    ) {
        placements.clear();
        for &(index, item, model) in &self.drawn {
            let Some(submission) = batch.submissions.get(index) else {
                continue;
            };
            if submission.route == ActorRigRoute::NoDraw {
                continue;
            }
            let around_model = submission
                .world_from_actor
                .map(|[x, y, z, _]| [x, y, z, 0.0]);
            for (emitter, definition) in model.emitters().iter().enumerate() {
                let Some((transform, position_remainder)) = model
                    .emitter_transform(
                        emitter,
                        &submission.input.previous_bones,
                        &submission.input.current_bones,
                        around_model,
                        partial_tick,
                    )
                    .and_then(|transform| {
                        let origin = submission.world_from_actor.map(|row| row[3]);
                        transform.placed_at(origin, submission.position_remainder)
                    })
                else {
                    continue;
                };
                placements.push(CosmeticEmitterPlacement {
                    key: CosmeticEmitterKey {
                        runtime_id: submission.input.identity.runtime_id,
                        spawn_revision: submission.input.identity.spawn_revision.get(),
                        item,
                        emitter: emitter as u8,
                    },
                    identifier: Arc::clone(&definition.identifier),
                    effect: Arc::clone(&definition.effect),
                    sprite: definition.sprite.clone(),
                    transform,
                    position_remainder,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_groups_keep_slot_order_and_isolate_reused_runtime_ids() {
        let rigid = hats::fixture::rigid();
        let ground = hats::fixture::ground_effect();
        let item = |runtime_id, spawn_revision, hat| RemoteHat {
            runtime_id,
            spawn_revision,
            hat,
        };
        let hats: RemoteHats = [
            item(2, 1, rigid),
            item(3, 2, ground),
            item(2, 3, ground),
            item(2, 1, ground),
            item(3, 2, ground),
        ]
        .into_iter()
        .collect();
        let next = hats.clone();
        assert!(std::ptr::eq(next.for_actor(2, 1), hats.for_actor(2, 1)));
        assert_eq!(next.for_actor(2, 1), &[rigid, ground]);
        assert_eq!(next.for_actor(2, 3), &[ground]);
        assert!(next.for_actor(2, 2).is_empty());
        assert_eq!(
            next.ground()
                .iter()
                .map(|wearer| (wearer.runtime_id, wearer.spawn_revision))
                .collect::<Vec<_>>(),
            [(3, 2), (2, 3), (2, 1)]
        );
    }

    #[test]
    fn local_motion_advances_without_a_visible_body_and_unequip_retires_it() {
        let item = render_model::hats::fixture::bunny();
        let rigid = render_model::hats::fixture::rigid();
        let wings = render_model::hats::fixture::dragon_wings();
        let mut state = HatState::default();
        state.advance(&[item, rigid, wings], 6.0, 1.0);
        let bends = state.local_motion();
        assert!(
            bends
                .iter()
                .any(|(key, bend)| *key == item && bend.bend > 0.5)
        );
        assert!(bends.contains(&(rigid, hats::Motion::default())));
        assert!(
            bends
                .iter()
                .any(|(key, motion)| *key == wings && motion.seconds == 1.0)
        );
        state.advance(&[], 0.0, 1.0);
        assert!(state.local_motion().is_empty());
    }
    #[test]
    fn pet_arrival_restarts_only_after_unequipping() {
        let pet = render_model::hats::fixture::shoulder_parrot();
        let hat = render_model::hats::fixture::bunny();
        let mut state = HatState::default();
        state.advance(&[pet], 0.0, 0.5);
        state.advance(&[pet, hat], 0.0, 0.5);
        assert_eq!(
            state
                .local_motion()
                .iter()
                .find(|(item, _)| *item == pet)
                .unwrap()
                .1
                .seconds,
            1.0
        );
        state.advance(&[hat], 0.0, 0.5);
        state.advance(&[pet, hat], 0.0, 0.1);
        assert_eq!(
            state
                .local_motion()
                .iter()
                .find(|(item, _)| *item == pet)
                .unwrap()
                .1
                .seconds,
            0.1
        );
    }

    /// 32-bit positions this far out are 1/128 block apart, but an emitter keeps its exact place on
    /// a wearer who walks by less than that, or its effect would shake against the wearer.
    #[test]
    fn emitters_keep_their_place_on_a_wearer_far_from_the_origin() {
        use bevy::math::DVec3;
        let mut wearer = crate::presentation::actors::local_diagnostic_presentation(
            1,
            0,
            1,
            render_api::PoseGeneration::new(1),
            [0.0; 3],
            35.0,
            0.0,
        )
        .unwrap()
        .submission;
        let crown = render_model::hats::fixture::glowing_crown();
        let state = HatState {
            drawn: vec![(0, crown, hats::rig(crown))],
            ..Default::default()
        };
        let mut place_from = |origin: DVec3| {
            let rounded = origin.as_vec3();
            for axis in 0..3 {
                wearer.world_from_actor[axis][3] = rounded[axis];
            }
            wearer.position_remainder = (origin - rounded.as_dvec3()).as_vec3().to_array();
            let batch = ActorPresentationBatch {
                submissions: vec![wearer.clone()],
                skin_layers: Vec::new(),
                artwork: Default::default(),
            };
            let mut placements = Vec::new();
            state.place_emitters(&batch, 1.0, &mut placements);
            let [placement] = &placements[..] else {
                panic!("the crown has one emitter");
            };
            DVec3::from_array(placement.transform.position.map(f64::from))
                + DVec3::from_array(placement.position_remainder.map(f64::from))
                - origin
        };
        let near = place_from(DVec3::ZERO);
        assert!(near.length() > 1.0, "the emitter sits on the head: {near}");
        for step in 0..8 {
            let walked = DVec3::new(0.0031, 0.0, -0.0023) * f64::from(step);
            let far = place_from(DVec3::new(100_000.0, 64.0, -100_000.0) + walked);
            assert!(far.distance(near) < 1.0e-5, "step {step}: {far} {near}");
        }
    }

    /// Only the sampled attachment bone changes a rigid pose, and a replacement uses its own rig.
    #[test]
    fn rigid_attachments_follow_new_endpoints_and_cosmetics() {
        let mut body = crate::presentation::actors::local_diagnostic_presentation(
            1,
            0,
            1,
            render_api::PoseGeneration::new(1),
            [0.0; 3],
            0.0,
            0.0,
        )
        .unwrap()
        .submission;
        let root = render_model::RenderBoneTransform {
            rotation: bevy::math::Quat::IDENTITY.to_array(),
            translation_scale: [0.0, 1.5, 0.0, 1.0],
            axis_scale: render_model::UNIT_AXIS_SCALE,
        };
        body.input.previous_bones = Arc::from([root]);
        body.input.current_bones = Arc::clone(&body.input.previous_bones);
        let names = [Box::<str>::from("head")];
        let mut attachment = Attachment::default();
        let mut sample = |item, body: &render_model::ActorRigSubmission| {
            attachment
                .pose(
                    (item, hats::rig(item)),
                    body,
                    (&names, None),
                    (0.01, 0.5),
                    &[],
                )
                .unwrap()
        };
        let rigid = hats::fixture::rigid();
        let first = sample(rigid, &body);
        let (same, allocations) = test_alloc::count(|| sample(rigid, &body));
        assert_eq!(allocations, 0);
        assert!(Arc::ptr_eq(&same.1, &first.1));
        body.input.completed_tick += 1;
        Arc::make_mut(&mut body.input.current_bones)[0].translation_scale[1] += 0.2;
        let moved = sample(rigid, &body);
        assert_eq!(moved.0, first.0);
        assert_ne!(moved.1, first.1);
        let crown = hats::fixture::crown();
        let replaced = sample(crown, &body);
        assert_eq!(
            replaced.1,
            hats::rig(crown).pose(body.input.current_bones[0], Default::default())
        );
        assert!(!Arc::ptr_eq(&replaced.1, &moved.1));
    }

    #[test]
    fn hidden_local_cosmetics_do_no_animation_or_cloth_work() {
        let items = [
            render_model::hats::fixture::cloth(),
            render_model::hats::fixture::dragon_wings(),
        ];
        let mut state = HatState::default();
        state.advance(&items, 6.0, 0.05);
        let (_, allocations) = test_alloc::count(|| {
            for _ in 0..240 {
                state.advance(&items, 6.0, 1.0 / 120.0);
            }
        });
        assert_eq!(allocations, 0);
        for attachment in state.local_attachments.values() {
            assert_eq!(attachment.motion, hats::Motion::default());
            assert!(attachment.cloth.fitted_placement().is_none());
            assert_eq!(attachment.seen, 0);
        }
        assert!(state.drawn.is_empty());
        let elapsed = state.elapsed as f32;
        let motion = state.local_motion().to_vec();
        let mut expected = hats::Motion::default();
        expected.advance(items[1], elapsed);
        assert_eq!(
            motion[1].1, expected,
            "reveal samples the current playback phase"
        );
        let (_, allocations) = test_alloc::count(|| {
            state.local_motion();
        });
        assert_eq!(allocations, 0, "a visible HUD reuses its motion storage");
    }

    #[test]
    fn perspective_changes_rebase_between_distinct_body_postures() {
        use bevy::math::{Mat4, Quat, Vec3};
        let item = render_model::hats::fixture::cloth();
        let root = render_model::RenderBoneTransform {
            rotation: Quat::IDENTITY.to_array(),
            translation_scale: [0.0, 1.5, 0.0, 1.0],
            axis_scale: render_model::UNIT_AXIS_SCALE,
        };
        let mut body = crate::presentation::actors::local_diagnostic_presentation(
            1,
            0,
            1,
            render_api::PoseGeneration::new(1),
            [0.0; 3],
            0.0,
            0.0,
        )
        .unwrap()
        .submission;
        body.input.previous_bones = vec![root].into();
        body.input.current_bones = vec![root].into();
        let names = vec![Box::<str>::from("body")];
        let contacts = |body: &render_model::ActorRigSubmission| {
            [hats::cloth::Collider::biped(
                "body",
                body.input.current_bones[0],
                hats::cloth::placement(body.world_from_actor),
            )
            .unwrap()]
        };
        let mut attachment = Attachment::default();
        let mut before = None;
        for _ in 0..120 {
            before = Some(
                attachment
                    .pose(
                        (item, hats::rig(item)),
                        &body,
                        (&names, None),
                        (1.0 / 120.0, 1.0),
                        &contacts(&body),
                    )
                    .unwrap()
                    .1,
            );
        }
        let first = hats::rig(item)
            .geometry
            .vertices
            .iter()
            .map(|v| v.bone_index)
            .min()
            .unwrap() as usize;
        let source = Mat4::from_translation(Vec3::new(0.0, 1.5, 0.0));
        let local: Vec<_> = before.unwrap()[first..]
            .iter()
            .map(|bone| {
                source
                    .inverse()
                    .transform_point3(Vec3::from_slice(&bone.translation_scale[..3]))
            })
            .collect();
        for (visible, delayed_context) in [(true, false), (false, true), (true, true)] {
            attachment.cloth.reanchor();
            if delayed_context {
                let _ = attachment
                    .pose(
                        (item, hats::rig(item)),
                        &body,
                        (&names, None),
                        (0.0, 1.0),
                        &contacts(&body),
                    )
                    .unwrap();
            }
            let rotation = if visible {
                Quat::from_rotation_y(0.8) * Quat::from_rotation_x(0.45)
            } else {
                Quat::IDENTITY
            };
            let position = if visible {
                Vec3::new(0.0, 1.38, -0.06)
            } else {
                Vec3::new(0.0, 1.5, 0.0)
            };
            let target = render_model::RenderBoneTransform {
                rotation: rotation.to_array(),
                translation_scale: [position.x, position.y, position.z, 1.0],
                ..root
            };
            body.input.previous_bones = vec![target].into();
            body.input.current_bones = vec![target].into();
            body.input.reset_generation += 1;
            let pose = attachment
                .pose(
                    (item, hats::rig(item)),
                    &body,
                    (&names, None),
                    (0.0, 1.0),
                    &contacts(&body),
                )
                .unwrap()
                .1;
            let inverse = Mat4::from_rotation_translation(rotation, position).inverse();
            for (bone, expected) in pose[first..].iter().zip(&local) {
                let point =
                    inverse.transform_point3(Vec3::from_slice(&bone.translation_scale[..3]));
                assert!(
                    point.abs_diff_eq(*expected, 1e-5),
                    "perspective switch left cloth on the old posture: {point} vs {expected}"
                );
            }
        }
    }
}
