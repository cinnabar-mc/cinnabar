//! Retains camera-space artwork while sampling the hand's own movement clocks.
use super::{
    EquipmentRuntime,
    hand::{self, HandInputs, HandSource},
    java,
};
use crate::presentation::{actors::ActorRigPresentation, equipment::ActorEquipmentInput};
use chunk_pipeline::WorldStream;
use std::sync::Arc;

type AnimationKey = (
    u32,
    Option<u32>,
    u32,
    bool,
    bool,
    Option<(u32, bool)>,
    bool,
    bool,
);

/// The inventory already owns an immutable snapshot. Armor changes alone leave the
/// two displayed stacks equivalent, even if they arrived in a new snapshot.
#[derive(Debug)]
struct HandStacks {
    input: Arc<ActorEquipmentInput>,
}

impl PartialEq for HandStacks {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.input, &other.input)
            || (self.input.main == other.input.main
                && self.input.off == other.input.off
                && self.input.is_local_player == other.input.is_local_player)
    }
}

/// Every input of a reusable source besides the frame fraction and the camera-space hand motion.
#[derive(Debug, PartialEq)]
pub(super) struct ReuseKey {
    revision: client_world::ActorPresentationRevision,
    lifetime: actor_animation::ActorLifetimeId,
    profile: render_api::CombatVisuals,
    native_frames: [Option<u32>; 2],
    stacks: HandStacks,
    dial_frames: [Option<u32>; 2],
    pub(super) dynamic: bool,
    hand_use: (Option<u32>, Option<AnimationKey>),
    aspect: u32,
    java_mode: bool,
    java_stack: bool,
    pack: bool,
    scaled: bool,
    /// Only a sampled owner needs the raw view and physics clocks at final publication.
    sample: (u64, Option<u32>, Option<u32>),
    artwork: Artwork,
    /// A zero frame fraction may draw the completed tick's visibility instead of a sample.
    positive_fraction: bool,
    /// Advances whenever the session's artwork or equipment runtime may have changed.
    session: u64,
}

#[derive(Debug)]
struct Artwork(Arc<()>);

impl PartialEq for Artwork {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Field-for-field presentation equality that skips comparing bone poses held by the same
/// allocation, which the tick conversion cache shares between frames.
fn same_presentation(left: &ActorRigPresentation, right: &ActorRigPresentation) -> bool {
    let ActorRigPresentation {
        submission,
        skin_rgba8,
        artwork,
        authored_scale,
        world_yaw_degrees,
        head_over_body,
        model_frame,
    } = left;
    let render_model::ActorRigSubmission {
        material,
        culling_bounds,
        input,
        world_from_actor,
        position_remainder,
        texture_layer,
        route,
        tint,
        overlay_rgba8,
        uv_anim,
        light,
    } = submission;
    let render_model::ActorRigRenderInput {
        identity,
        rig,
        previous_bones,
        current_bones,
        completed_tick,
        reset_generation,
    } = input;
    let other = &right.submission;
    let bones = |left: &std::sync::Arc<[render_model::RenderBoneTransform]>,
                 right: &std::sync::Arc<[render_model::RenderBoneTransform]>| {
        std::sync::Arc::ptr_eq(left, right) || left == right
    };
    *identity == other.input.identity
        && *rig == other.input.rig
        && *completed_tick == other.input.completed_tick
        && *reset_generation == other.input.reset_generation
        && bones(previous_bones, &other.input.previous_bones)
        && bones(current_bones, &other.input.current_bones)
        && *material == other.material
        && *culling_bounds == other.culling_bounds
        && *world_from_actor == other.world_from_actor
        && *position_remainder == other.position_remainder
        && *texture_layer == other.texture_layer
        && *route == other.route
        && *tint == other.tint
        && *overlay_rgba8 == other.overlay_rgba8
        && *uv_anim == other.uv_anim
        && *light == other.light
        && *skin_rgba8 == right.skin_rgba8
        && *artwork == right.artwork
        && *authored_scale == right.authored_scale
        && *world_yaw_degrees == right.world_yaw_degrees
        && *head_over_body == right.head_over_body
        && *model_frame == right.model_frame
}

impl ReuseKey {
    /// Captures the inputs the source was or would be built from, or `None` when no source built
    /// from them could be reused.
    pub(super) fn new(
        stream: &WorldStream,
        presentation: &ActorRigPresentation,
        equipment: &Arc<ActorEquipmentInput>,
        runtime: &EquipmentRuntime,
        (consume_ticks, item_animation): (
            Option<u32>,
            Option<actor_animation::AttachableAnimationInput<'_>>,
        ),
        (alpha, aspect, java_mode, session): (f32, f32, bool, u64),
    ) -> Option<Self> {
        let runtime_id = presentation.submission.input.identity.runtime_id;
        let rig = stream.authority().actor_rig(runtime_id)?;
        let main = equipment.main.as_ref();
        let pack = rig.render.iter().any(|layer| layer.pack);
        let java_stack =
            java_mode && !render_model::is_pack_rig_id(render_model::EntityRigId(rig.rig.0));
        // Pack masks and sampled scale can affect the bare arm itself.
        if main.is_none() && (pack || rig.held_item_scale.is_some() || java_mode != java_stack)
            || item_animation.is_some_and(|input| {
                // Without an attachable binding the camera sprite has no owner script.
                (!input.owner_variables.is_empty()
                    && (main.is_none()
                        || [main, equipment.off.as_ref()]
                            .into_iter()
                            .flatten()
                            .any(|item| !runtime.draws_in_camera_space(item))))
                    || input.worn
                    || input.is_paperdoll
                    || input.is_in_ui
            })
            || [main, equipment.off.as_ref()]
                .into_iter()
                .flatten()
                .any(|item| item.identifier.as_ref() == assets::facts::FILLED_MAP_IDENTIFIER)
        {
            return None;
        }
        let adopted = if java_stack {
            match (main, rig.java_equipped) {
                (Some(item), Some(held)) => java::is_held(item, held),
                (None, None) => true,
                _ => false,
            }
        } else {
            rig.main_hand_equipped == main.map(|item| item.identifier.as_ref())
        };
        if !adopted {
            return None;
        }
        let dynamic =
            main.is_some() || equipment.off.is_some() || java_mode || rig.hand[0] != rig.hand[1];
        Some(Self {
            revision: stream.authority().actor_presentation_revision(runtime_id)?,
            lifetime: rig.actor,
            profile: rig.animation_variables.combat_visuals(),
            native_frames: std::array::from_fn(|slot| {
                let item = [main, equipment.off.as_ref()][slot]?;
                runtime
                    .native_hand_frame(item, item_animation.unwrap_or_default().for_hand(slot == 1))
            }),
            stacks: HandStacks {
                input: Arc::clone(equipment),
            },
            dial_frames: [main, equipment.off.as_ref()]
                .map(|item| item.and_then(|item| runtime.dial_frame(item))),
            dynamic,
            hand_use: (
                consume_ticks,
                item_animation.map(|input| {
                    (
                        input.animation_frame,
                        input.use_elapsed_ticks,
                        input.max_use_ticks,
                        input.hand_charged,
                        input.off_hand,
                        input.offhand_frame,
                        input.first_person,
                        input.is_local_player,
                    )
                }),
            ),
            aspect: aspect.to_bits(),
            java_mode,
            java_stack,
            pack,
            scaled: rig.held_item_scale.is_some(),
            sample: if main.is_some() || equipment.off.is_some() {
                (
                    stream.authority().actor_view_revision(),
                    rig.java.local_swing_alpha.map(f32::to_bits),
                    rig.java.body_frame_alpha.map(f32::to_bits),
                )
            } else {
                Default::default()
            },
            artwork: Artwork(Arc::clone(runtime.hand_artwork())),
            positive_fraction: alpha > 0.0,
            session,
        })
    }

    /// Compare against the source itself, without retaining a second copy of its bone arrays.
    pub(super) fn matches_presentation(
        &self,
        source: &HandSource,
        presentation: &ActorRigPresentation,
    ) -> bool {
        let old = &source.presentation;
        if self.stacks.input.main.is_none() {
            return same_presentation(old, presentation);
        }
        old.submission.input.rig == presentation.submission.input.rig
            && old.submission.route == presentation.submission.route
            // A lightmap-free body and an independently unlit attachment use the same marker.
            && (old.submission.light == render_model::pack_actor_light_without_lightmap())
                == (presentation.submission.light == render_model::pack_actor_light_without_lightmap())
            && old.skin_rgba8 == presentation.skin_rgba8
    }

    /// Keep ordinary meshes and stateless held models. Player controllers are resampled
    /// independently, including controllers that also draw a skin over an equipped hand.
    pub(super) fn reusable(
        &self,
        stream: &WorldStream,
        source: &HandSource,
        equipment: &mut EquipmentRuntime,
    ) -> bool {
        (self.pack || (source.models.is_empty() && source.skins.is_empty()))
            && (self.stacks.input.main.is_some() && (self.pack || source.body.is_none())
                || self.stacks.input.main.is_none()
                    && source.body_camera.is_some()
                    && !source.draws_models())
            && [
                self.stacks.input.main.as_ref(),
                self.stacks.input.off.as_ref(),
            ]
            .into_iter()
            .zip(&source.items)
            .enumerate()
            .all(|(slot, (item, layer))| match (item, layer) {
                (None, None) => true,
                (Some(item), layer) => {
                    if let Some((layer, _)) = layer
                        && layer.ordinary_block.is_some()
                    {
                        return layer.camera_space
                            && (equipment.draws_in_camera_space(item)
                                || equipment
                                    .uses_native_item_mesh(&item.identifier, self.java_mode)
                                || (self.hand_use.1.is_some()
                                    && self.native_frames[slot].is_none()
                                    && equipment.stable_player_icon(item)));
                    }
                    let id = if slot == 0 {
                        crate::presentation::equipment::LAYER_MAIN_HAND
                    } else {
                        crate::presentation::equipment::LAYER_OFF_HAND
                    };
                    self.stacks.input.main.is_some()
                        && !self.scaled
                        && self.hand_use.1.is_some()
                        && (layer.as_ref().is_some_and(|(layer, _)| !layer.camera_space)
                            || source
                                .held_models
                                .iter()
                                .any(|(draw, _)| draw.input.identity.layer == id))
                        && equipment.stable_model(item, false, true)
                }
                _ => false,
            })
            && (self.stacks.input.main.is_some() || !self.needs_visibility(stream))
    }

    /// Frame samples must agree at final publication, even when the hand clocks did not move.
    pub(super) fn samples_owner(&self, source: &HandSource) -> bool {
        self.pack || self.scaled || (self.java_mode && !self.java_stack) || follows_parent(source)
    }

    /// Frame-dependent gates are sampled again even when the item artwork can be retained.
    pub(super) fn needs_visibility(&self, stream: &WorldStream) -> bool {
        stream
            .authority()
            .actor_visibility_reads_frame(self.lifetime.runtime_id)
    }

    /// Resamples the camera stack and reports whether the resulting draws stayed unchanged.
    fn refresh(
        &self,
        source: &mut HandSource,
        inputs: &HandInputs<'_>,
        equipment: &mut EquipmentRuntime,
        update_offhand: bool,
        scale: Option<f32>,
    ) -> Option<bool> {
        let old_camera = source.body_camera;
        let mut unchanged = true;
        let runtime_id = self.lifetime.runtime_id;
        let authority = inputs.stream.authority();
        let rig = authority.actor_rig(runtime_id)?;
        let actor = authority.actor(runtime_id)?;
        if self.stacks.input.main.is_some() {
            let body = &inputs.presentation.submission;
            for draw in source
                .items
                .iter_mut()
                .flatten()
                .map(|(layer, _)| &mut layer.presentation.submission)
                .chain(source.held_models.iter_mut().map(|(draw, _)| draw))
            {
                // Publication overwrites world placement and remainder with camera placement.
                let identity = render_model::ActorRenderIdentity {
                    layer: draw.input.identity.layer,
                    ..body.input.identity
                };
                unchanged &= draw.input.identity == identity
                    && draw.input.completed_tick == body.input.completed_tick
                    && draw.input.reset_generation == body.input.reset_generation
                    && draw.culling_bounds == body.culling_bounds
                    && draw.light == body.light;
                draw.input.identity = identity;
                draw.input.completed_tick = body.input.completed_tick;
                draw.input.reset_generation = body.input.reset_generation;
                draw.world_from_actor = body.world_from_actor;
                draw.position_remainder = body.position_remainder;
                draw.culling_bounds = body.culling_bounds;
                if draw.light != render_model::pack_actor_light_without_lightmap() {
                    draw.light = body.light;
                }
            }
        }
        let timing = actor_animation::AttachableAnimationInput {
            held_item_scale: scale,
            ..inputs.item_animation.unwrap_or_default().for_hand(false)
        };
        let ordinary = |slot: usize| {
            source.items[slot]
                .as_ref()
                .is_some_and(|(layer, _)| layer.ordinary_block.is_some())
        };
        let [main, off] = [0, 1].map(ordinary);
        if self.java_stack {
            let name = self
                .stacks
                .input
                .main
                .as_ref()
                .map(|item| item.identifier.as_ref());
            let hand = java::first_person_hand(
                &rig,
                name,
                name,
                inputs.consumption_for(false),
                inputs.alpha,
                inputs.item_animation.as_ref(),
                actor.is_using_item(),
            );
            if let Some(item) = &self.stacks.input.main
                && main
            {
                let (layer, _) = source.items[0].as_mut()?;
                let camera = EquipmentRuntime::java_item_camera(
                    hand,
                    layer.ordinary_block?,
                    item,
                    timing.main_hand_scale(),
                );
                let camera = camera.is_finite().then_some(camera);
                unchanged &= layer.java_camera == camera;
                layer.java_camera = camera;
            } else if self.stacks.input.main.is_none() {
                source.body_camera = Some(render_model::java_animation::first_person_arm(
                    hand.swing, hand.equip,
                ));
            }
        } else {
            let hand = hand::native_progress(inputs, &rig);
            if let Some(item) = &self.stacks.input.main
                && main
            {
                let (layer, _) = source.items[0].as_mut()?;
                let profile = if !self.java_mode && rig.animation_variables.uses_legacy_hand(actor)
                {
                    render_api::CombatVisuals::Legacy112
                } else {
                    render_api::CombatVisuals::Modern
                };
                let sprite = (hand, profile, timing.main_hand_scale().to_bits());
                if source.native_sprite != Some(sprite) {
                    unchanged &= equipment.update_main_pose(
                        &inputs.presentation.submission,
                        item,
                        hand,
                        profile,
                        timing,
                        layer,
                    )?;
                    source.native_sprite = Some(sprite);
                }
            } else if self.stacks.input.main.is_none() {
                source.body_camera = Some(render_model::legacy_combat::legacy_first_person_arm(
                    hand.swing, hand.equip,
                ));
            }
        }
        if update_offhand
            && off
            && let Some(item) = &self.stacks.input.off
        {
            let (layer, _) = source.items[1].as_mut()?;
            unchanged &= equipment.update_offhand_pose(
                &inputs.presentation.submission,
                item,
                inputs.item_animation.unwrap_or_default().for_hand(true),
                inputs.offhand_consume(),
                layer,
            )?;
        }
        Some(unchanged && old_camera == source.body_camera)
    }
}

/// Authored hand meshes follow the sampled owner instead of the camera stack.
fn follows_parent(source: &HandSource) -> bool {
    !source.held_models.is_empty()
        || source
            .items
            .iter()
            .flatten()
            .any(|(layer, _)| !layer.camera_space)
}

/// A first-person source with the key it was built from and whether it may outlive its frame.
pub(super) struct KeyedSource {
    pub(super) key: ReuseKey,
    pub(super) reusable: bool,
    /// Only unchanged draws may skip publication. A refreshed placement still needs publishing.
    pub(super) retained: bool,
    /// Whether this frame's readiness check ran on this source, so its cached result applies.
    pub(super) readiness_checked: bool,
}

impl KeyedSource {
    /// A late swing changes a single camera sprite's transform without changing its mesh.
    /// Recheck the live owner gates before adopting the provisional draw.
    pub(super) fn refresh_swing(
        &mut self,
        next: &ReuseKey,
        source: &mut HandSource,
        inputs: &HandInputs<'_>,
        equipment: &mut EquipmentRuntime,
        pose: &mut hand::NativePoseCache,
    ) -> bool {
        if !self.reusable
            || self.key.samples_owner(source)
            || self.key.stacks.input.off.is_some()
            || source.body.is_some()
            || source.native_sprite.is_none()
            || !next.matches_presentation(source, &inputs.presentation)
        {
            return false;
        }
        self.key.revision = next.revision;
        self.key.sample = next.sample;
        if self.key != *next
            || pose.visibility(inputs, true) != Some(source.visibility)
            || next
                .refresh(source, inputs, equipment, false, None)
                .is_none()
        {
            return false;
        }
        source.presentation = inputs.presentation.clone();
        source.motion = inputs.motion;
        self.retained = false;
        true
    }

    /// Camera-space items compare their actual swing, equip, use and visibility separately.
    /// A late camera turn or physics fraction need not evict their checked artwork.
    pub(super) fn matches_ready(
        &mut self,
        next: &ReuseKey,
        source: &HandSource,
        presentation: &ActorRigPresentation,
    ) -> bool {
        if self.reusable && !self.key.samples_owner(source) {
            self.key.sample = next.sample;
        }
        self.key == *next && self.key.matches_presentation(source, presentation)
    }
}

/// One draw admitted by the builder suffices even if the other hand or arm is animated.
/// Its placement and poses are checked afresh before relying on the geometry admission.
#[derive(Clone, Copy, PartialEq)]
struct DrawAdmission {
    rig: render_model::EntityRigId,
    bones: usize,
    layer: u8,
}

/// Strong references keep the validated endpoints immutable and their addresses unique.
struct CheckedPose {
    revision: u64,
    rig: render_model::EntityRigId,
    bones: [Arc<[render_model::RenderBoneTransform]>; 2],
}

/// Checks the inputs that can change while the mesh stays resident. Extreme scales
/// or pivots take the builder's full affine check. The bounds here only select the shortcut.
fn draw_admission(
    builder: &super::ActorRigFrameBuilder,
    source: &HandSource,
    fov: f32,
    checked: &mut Option<CheckedPose>,
) -> Option<(usize, DrawAdmission)> {
    // Prefer a cheap item bone. A controller-owned arm can also keep geometry
    // admission while its masks and poses continue to be rebuilt every frame.
    let (slot, draw, camera, camera_space) = source
        .items
        .iter()
        .enumerate()
        .find_map(|(slot, item)| {
            let (layer, _) = item.as_ref()?;
            Some((
                slot + 1,
                &layer.presentation.submission,
                layer.java_camera,
                layer.camera_space,
            ))
        })
        .or_else(|| Some((0, source.body.as_ref()?, source.body_camera, false)))?;
    let input = &draw.input;
    if draw.route != render_model::ActorRigRoute::Compiled
        || !input.identity.is_exact()
        || input.reset_generation == 0
        || u32::try_from(input.reset_generation).is_err()
        || input.previous_bones.len() != input.current_bones.len()
        || !super::HandRigScene::accepts_skin_and_fov(source.presentation.skin_rgba8.as_ref()?, fov)
    {
        return None;
    }
    let finite = match camera {
        Some(camera) => (source.motion * camera).is_finite(),
        None if camera_space => source.motion.is_finite(),
        None => hand::hand_camera_from_rig(source.presentation.authored_scale, source.motion)
            .iter()
            .flatten()
            .all(|value| value.is_finite()),
    };
    if !finite {
        return None;
    }
    let item = (
        slot,
        DrawAdmission {
            rig: input.rig,
            bones: input.previous_bones.len(),
            layer: input.identity.layer,
        },
    );
    if checked.as_ref().is_some_and(|old| {
        old.revision == builder.geometry_revision()
            && old.rig == input.rig
            && Arc::ptr_eq(&old.bones[0], &input.previous_bones)
            && Arc::ptr_eq(&old.bones[1], &input.current_bones)
    }) {
        return Some(item);
    }
    let pivots = &builder.geometry(input.rig)?.bone_pivots;
    // Leave exponent headroom for normalization, the three products in each pivot
    // dot product, and subtraction of the result from the bone translation.
    let valid = |pose: &[render_model::RenderBoneTransform]| {
        pose.iter().enumerate().all(|(i, bone)| {
            let norm = bevy::math::Quat::from_array(bone.rotation).length_squared();
            bone.is_finite()
                && (0.5..=2.0).contains(&norm)
                && bone.translation_scale.iter().all(|v| v.abs() < 1e10)
                && bone.axis_scale[..3].iter().all(|v| v.abs() < 1e10)
                && pivots
                    .get(i)
                    .is_none_or(|pivot| pivot.iter().all(|v| v.abs() < 1e10))
        })
    };
    if !valid(&input.previous_bones)
        || (!Arc::ptr_eq(&input.previous_bones, &input.current_bones)
            && !valid(&input.current_bones))
    {
        return None;
    }
    // A single camera bone is cheaper to check than to retain on a moving swing.
    if input.previous_bones.len() > 1 {
        *checked = Some(CheckedPose {
            revision: builder.geometry_revision(),
            rig: input.rig,
            bones: [
                Arc::clone(&input.previous_bones),
                Arc::clone(&input.current_bones),
            ],
        });
    }
    Some(item)
}

#[derive(Clone, Copy, PartialEq)]
enum Admission {
    Draw(DrawAdmission),
    /// The actor pass owns model geometry. Only raster dimensions and projection matter.
    Model(usize),
}

type ReadyKey = (u64, Option<u32>, Option<Admission>);

/// The published source retained for the next frame's readiness.
#[derive(Default)]
pub(super) struct HandReuse {
    retained: Option<(ReuseKey, HandSource)>,
    /// Advances whenever the session's artwork or equipment runtime may have changed.
    pub(super) session: u64,
    /// Admission under the checked geometry revision and projection.
    ready: Option<(ReadyKey, bool)>,
    checked_pose: Option<CheckedPose>,
    #[cfg(test)]
    pub(super) readiness_hits: u64,
    /// Sources taken across frames since the state was created.
    #[cfg(test)]
    pub(super) reuses: u64,
}

impl HandReuse {
    /// Reuse admission independently of publication. Only the latter needs identical draws.
    pub(super) fn check(
        &mut self,
        builder: &super::ActorRigFrameBuilder,
        source: Option<&HandSource>,
        keyed: Option<&KeyedSource>,
        reused: bool,
        fov: Option<f32>,
    ) -> bool {
        let model = source
            .filter(|source| source.ready_without_builder())
            .and_then(|source| source.presentation.skin_rgba8.as_ref())
            .map(|skin| Admission::Model(skin.len()));
        let bare = keyed.zip(source).is_some_and(|(keyed, source)| {
            keyed.reusable
                && keyed.key.stacks.input.main.is_none()
                && keyed.key.stacks.input.off.is_none()
                && source.motion.is_finite()
                && source
                    .body_camera
                    .is_some_and(|camera| (source.motion * camera).is_finite())
        });
        let draw = source
            .filter(|_| model.is_none() && !bare)
            .zip(fov)
            .and_then(|(source, fov)| draw_admission(builder, source, fov, &mut self.checked_pose));
        let key = (
            builder.geometry_revision(),
            fov.map(f32::to_bits),
            model.or_else(|| draw.map(|(_, admitted)| Admission::Draw(admitted))),
        );
        if (key.2.is_some() || (bare && reused))
            && let Some((old, ready)) = self.ready
            && old == key
        {
            #[cfg(test)]
            {
                self.readiness_hits += 1;
            }
            #[cfg(any(test, debug_assertions))]
            assert_eq!(ready, hand::is_ready(builder, source, fov));
            return ready;
        }
        // Only the draw the builder actually accepted can vouch for the next frame.
        if let Some((slot, _)) = draw
            && let Some(source) = source
            && source.submissions()[slot]
                .as_ref()
                .is_some_and(|draw| builder.can_draw_submission(draw))
        {
            self.ready = Some((key, true));
            return true;
        }
        let ready = hand::is_ready(builder, source, fov);
        self.ready = (bare || model.is_some()).then_some((key, ready));
        ready
    }

    /// The last registered skin is a hint. The slot owner verifies its current digest.
    pub(super) fn skin_rig(&self) -> Option<render_model::EntityRigId> {
        Some(self.retained.as_ref()?.1.presentation.submission.input.rig)
    }

    /// Takes the source with this frame's motion and reports whether publication can be kept.
    pub(super) fn take(
        &mut self,
        key: &ReuseKey,
        inputs: &mut HandInputs<'_>,
        equipment: &mut EquipmentRuntime,
        pose: &mut hand::NativePoseCache,
    ) -> Option<(HandSource, bool)> {
        let (mut recipe, mut source) = self.retained.take()?;
        // A camera-space draw reads the live hand clocks and owner gates, not the
        // actor's sampled bones. Compare stack, stage and dial independently of that motion.
        let changed =
            recipe.revision != key.revision || recipe.positive_fraction != key.positive_fraction;
        let update_offhand = recipe.hand_use.0.is_some() || key.hand_use.0.is_some();
        let authored = follows_parent(&source);
        if key.stacks.input.main.is_some() && !authored {
            recipe.revision = key.revision;
            recipe.positive_fraction = key.positive_fraction;
            // Losing the timing input bypasses a disabled model's explicit icon fallback.
            // Ordinary items can start and stop using either clock without changing artwork.
            if recipe.hand_use.1.is_some()
                && key.hand_use.1.is_none()
                && [&key.stacks.input.main, &key.stacks.input.off]
                    .into_iter()
                    .flatten()
                    .any(|item| {
                        !equipment.draws_in_camera_space(item)
                            && !equipment.uses_native_item_mesh(&item.identifier, key.java_mode)
                    })
            {
                return None;
            }
            recipe.hand_use = key.hand_use;
            recipe.aspect = key.aspect;
        }
        recipe.sample = key.sample;
        if recipe != *key || !key.matches_presentation(&source, &inputs.presentation) {
            return None;
        }
        let mut posed;
        let mut scale = None;
        let mut pack = None;
        let samples_owner = key.samples_owner(&source);
        // A hidden pack body contributes neither its masks nor its controller models.
        // Authored item parents and scale still require the full owner sample.
        let hidden_sprite = key.pack
            && source.visibility.hides_body()
            && !authored
            && !key.scaled
            && !key.java_mode;
        if key.stacks.input.main.is_some()
            && ((samples_owner && !hidden_sprite) || changed || key.needs_visibility(inputs.stream))
        {
            let unposed = key.java_mode || (!authored && !key.scaled);
            if pose.visibility_for_reuse(inputs, unposed, hidden_sprite) != Some(source.visibility)
            {
                return None;
            }
            if key.pack && !source.visibility.hides_body() {
                pack = pose.pack_layers(inputs);
            }
        }
        let native_off_only =
            !key.java_stack && key.stacks.input.main.is_none() && key.stacks.input.off.is_some();
        let inputs =
            if authored || key.scaled || (key.java_mode && !key.java_stack) || native_off_only {
                posed = inputs.clone();
                pose.apply(&mut posed);
                if native_off_only && !key.matches_presentation(&source, &posed.presentation) {
                    return None;
                }
                if authored
                    && !EquipmentRuntime::same_hand_parent(
                        &source.presentation.submission,
                        &posed.presentation.submission,
                        // First-person roots bind to the body alone, unlike remote equipment.
                        &[],
                    )
                {
                    return None;
                }
                scale = pose.held_item_scale;
                &mut posed
            } else {
                inputs
            };
        if key.pack {
            source.body = None;
            source.skins.clear();
            source.models.clear();
            source.body_camera = None;
            source.hides_empty_hand = false;
            if let Some(pack) = pack {
                // This branch requires an adopted, drawable main stack.
                source.apply_pack(pack, false);
            }
            source.apply_visibility(source.visibility);
        }
        let mut source = HandSource {
            motion: inputs.motion,
            ..source
        };
        let mut unchanged = true;
        if key.dynamic {
            unchanged = key.refresh(&mut source, inputs, equipment, update_offhand, scale)?
                && !samples_owner;
            if key.stacks.input.main.is_some() {
                #[cfg(any(test, debug_assertions))]
                {
                    source.presentation = inputs.presentation.clone();
                }
                #[cfg(not(any(test, debug_assertions)))]
                std::mem::swap(&mut source.presentation, &mut inputs.presentation);
            }
        }
        #[cfg(test)]
        {
            self.reuses += 1;
        }
        Some((source, unchanged))
    }

    /// Retains a published source for the next frame when it may outlive this one. A source
    /// that readiness did not check also forgets the cached readiness, which belongs to the
    /// source it checked.
    pub(super) fn retain(&mut self, keyed: Option<KeyedSource>, source: Option<HandSource>) {
        self.keep_readiness_for(keyed.as_ref().map(|keyed| keyed.readiness_checked));
        self.retained = keyed
            .filter(|keyed| keyed.reusable)
            .zip(source)
            .map(|(keyed, source)| (keyed.key, source));
    }

    /// Forgets the cached readiness unless the published source, keyed when `checked` is
    /// `Some`, is the one readiness checked.
    fn keep_readiness_for(&mut self, checked: Option<bool>) {
        if checked == Some(false) {
            self.ready = None;
        }
    }

    /// Forgets the retained source and any reuse in progress.
    pub(super) fn invalidate(&mut self) {
        self.retained = None;
        self.ready = None;
        self.checked_pose = None;
        self.session = self.session.wrapping_add(1);
    }
}

/// Whether a reused source draws exactly what a fresh build of the same inputs draws.
#[cfg(any(test, debug_assertions))]
pub(super) fn same_output(reused: &HandSource, fresh: &HandSource) -> bool {
    reused.presentation == fresh.presentation
        && reused.visibility == fresh.visibility
        && reused.body == fresh.body
        && reused.skins == fresh.skins
        && reused.hides_empty_hand == fresh.hides_empty_hand
        && reused.hidden_items == fresh.hidden_items
        && reused
            .items
            .iter()
            .zip(&fresh.items)
            .all(|(left, right)| match (left, right) {
                (None, None) => true,
                (Some((a, x)), Some((b, y))) => {
                    a == b
                        && (x.width, x.height, x.layers) == (y.width, y.height, y.layers)
                        && x.rgba8 == y.rgba8
                        && x.animation == y.animation
                }
                _ => false,
            })
        && reused.maps.paper == fresh.maps.paper
        && reused.models == fresh.models
        && reused.held_models == fresh.held_models
        && reused.motion == fresh.motion
        && reused.body_camera == fresh.body_camera
        && reused.item_glint.as_ref().map(|glint| &glint.rgba8)
            == fresh.item_glint.as_ref().map(|glint| &glint.rgba8)
        && reused.maps.background.as_ref().map(|atlas| &atlas.rgba8)
            == fresh.maps.background.as_ref().map(|atlas| &atlas.rgba8)
}

#[cfg(test)]
mod readiness_tests {
    use super::HandReuse;

    /// Readiness cached for one source never vouches for a source rebuilt after the check.
    #[test]
    fn a_source_rebuilt_after_readiness_forgets_the_cached_result() {
        let mut reuse = HandReuse {
            ready: Some(((1, None, None), true)),
            ..HandReuse::default()
        };
        reuse.keep_readiness_for(Some(true));
        assert!(reuse.ready.is_some(), "the checked source keeps it");
        reuse.keep_readiness_for(None);
        assert!(
            reuse.ready.is_some(),
            "an unkeyed frame is checked again anyway"
        );
        reuse.keep_readiness_for(Some(false));
        assert!(reuse.ready.is_none(), "a rebuilt source forgets it");
    }
}
