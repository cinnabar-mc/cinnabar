//! Java 1.7 player animation at publication: Java's pose, body yaw and first-person hand
//! replace vanilla's wherever Java has the posture.

use std::sync::Arc;

use actor_animation::{ActorRigSnapshot, BoneTransform, JavaHeldItem, SkinRenderLayer};
use bevy::math::Vec3;
use chunk_pipeline::WorldStream;
use client_world::ActorSnapshot;
use render_model::{
    BipedBones, RenderBoneTransform,
    java_animation::{
        self as java, JavaBiped, JavaBipedInput, JavaCapeInput, JavaHand, JavaUse, is_java_sword,
    },
};

use super::hand::{
    HandInputs, HandSource, decorated_item_atlas, hand_progress, vanilla_hand_source,
};
use crate::presentation::{
    actors::{ActorRigPresentation, convert_bones, convert_bones_with, lerp_degrees, wrap_degrees},
    equipment::{
        ActorEquipmentInput, EquipmentRuntime, FirstPersonArms, FirstPersonHand, WornItem,
        java_draws_attachable,
    },
};

const BOW: &str = assets::facts::VanillaItem::Bow.identifier();
const BOW_USE_DURATION: u32 = assets::item_use::LONG_WEAPON_USE_TICKS;
const FILLED_MAP: &str = assets::facts::FILLED_MAP_IDENTIFIER;
const RIGHT_ARM: usize = 2;
/// Every standard part, in [`BipedBones`] order.
const ALL_PARTS: [usize; 6] = [0, 1, 2, 3, 4, 5];
/// Pixels a model's joint may lie from the standard one it follows; slim arms sit half a pixel
/// lower.
const JOINT_TOLERANCE: f32 = 1.0;
/// Java's `heldItemRight` value for a sword block.
const JAVA_BLOCKING: u8 = 3;
const REMOTE_SNEAK_DROP: f32 = 0.125;
const LOCAL_SNEAK_DROP: f32 = 0.2 * 0.4;
/// Java lifts the model this many pixels above the feet.
const MODEL_LIFT_PIXELS: f32 = 0.125;

mod mounted;

#[cfg(test)]
#[path = "java/mounted_tests.rs"]
mod mounted_tests;

#[cfg(test)]
#[path = "java/clock_tests.rs"]
mod clock_tests;

#[cfg(test)]
#[path = "java/pack_tests.rs"]
mod pack_tests;

/// Java's use of the main-hand `item` at the frame, from the use flag's tick count.
pub(super) fn java_use(
    item: &str,
    selected: Option<&str>,
    use_ticks: u32,
    consume_ticks: Option<u32>,
    alpha: f32,
) -> Option<JavaUse> {
    if selected != Some(item) || use_ticks == 0 {
        return None;
    }
    if is_java_sword(item) {
        Some(JavaUse::Block)
    } else if item == BOW {
        Some(JavaUse::Bow {
            pull: BOW_USE_DURATION as f32 - use_remaining(BOW_USE_DURATION, use_ticks, alpha),
        })
    } else {
        consume_ticks.map(|duration| JavaUse::Consume {
            remaining: use_remaining(duration, use_ticks, alpha),
            duration: duration as f32,
        })
    }
}

fn use_remaining(duration: u32, use_ticks: u32, alpha: f32) -> f32 {
    let count = duration.saturating_sub(use_ticks.saturating_sub(1));
    // Keep the integer countdown and float operation order, including bow rounding.
    count as f32 - alpha + 1.0
}

/// Java's bow frame by whole draw ticks: standby, then its three pull frames.
pub(super) fn java_bow_frame(use_ticks: u32) -> u32 {
    match use_ticks.saturating_sub(1) {
        0 => 0,
        1..=13 => 1,
        14..=17 => 2,
        _ => 3,
    }
}

/// Java's first-person hand, using the physics clock for local item use and the actor clock
/// for equip progress. Sword blocking samples the actor's current use flag, and a use in the
/// off hand leaves the main item idle.
pub(super) fn first_person_hand(
    rig: &ActorRigSnapshot<'_>,
    main: Option<&str>,
    selected: Option<&str>,
    consume_ticks: Option<u32>,
    alpha: f32,
    item_animation: Option<&actor_animation::AttachableAnimationInput<'_>>,
    using_item: bool,
) -> JavaHand {
    let main = main.filter(|_| !uses_offhand(item_animation));
    let [previous, current] = rig.java.equip;
    let (use_ticks, use_alpha) = use_clock(rig.hand[1].use_ticks, alpha, item_animation);
    JavaHand {
        swing: rig.java.swing_progress(alpha),
        equip: previous + (current - previous) * alpha,
        using: main.and_then(|item| {
            let ticks = if is_java_sword(item) {
                u32::from(using_item)
            } else {
                use_ticks
            };
            java_use(item, selected, ticks, consume_ticks, use_alpha)
        }),
    }
}

/// The actor flag and use clock do not name the hand; only the local input does.
fn uses_offhand(input: Option<&actor_animation::AttachableAnimationInput<'_>>) -> bool {
    input.is_some_and(|input| input.off_hand)
}

/// Pairs a local use's elapsed ticks with its physics fraction; other uses keep the actor clock.
fn use_clock(
    ticks: u32,
    alpha: f32,
    input: Option<&actor_animation::AttachableAnimationInput<'_>>,
) -> (u32, f32) {
    match input.filter(|input| input.is_local_player) {
        Some(input) => (
            input
                .use_elapsed_ticks
                .map_or(0, |elapsed| elapsed.saturating_add(1)),
            render_model::legacy_combat::partial_tick(input.frame_alpha),
        ),
        None => (ticks, alpha),
    }
}

/// Model-space targets for `parts` of `pose` on a skeleton, by pose index. A `partial`
/// skeleton (a skin layer) skips parts it lacks; otherwise a missing part yields `None`.
fn targets(
    indices: &BipedBones,
    rest: &[BoneTransform],
    pose: &JavaBiped,
    parts: &[usize],
    partial: bool,
) -> Option<Vec<Option<BoneTransform>>> {
    let mut targets = Vec::new();
    targets_into(indices, rest, pose, parts, partial, &mut targets)?;
    Some(targets)
}

/// [`targets`] written into `targets`, which is cleared first.
fn targets_into(
    indices: &BipedBones,
    rest: &[BoneTransform],
    pose: &JavaBiped,
    parts: &[usize],
    partial: bool,
    targets: &mut Vec<Option<BoneTransform>>,
) -> Option<()> {
    targets.clear();
    targets.resize(rest.len(), None);
    let all = pose.parts();
    for &part in parts {
        let index = match indices.0[part] {
            Some(index) => index,
            None if partial => continue,
            None => return None,
        };
        let (posed, rest_part) = all[part];
        let pivot = Vec3::from_slice(&rest.get(index)?.translation_scale[..3]);
        let (rotation, translation) = posed.rig_bone(rest_part, pivot);
        *targets.get_mut(index)? = Some(BoneTransform {
            rotation: rotation.to_array(),
            translation_scale: [translation.x, translation.y, translation.z, 1.0],
            axis_scale: [1.0; 3],
        });
    }
    Some(())
}

/// [`targets_into`] for a model the player's controllers draw beside its body, such as a hat or
/// a replaced body. Parts turning about the standard joints follow Java; a model without any,
/// such as an animal, yields `None`.
fn model_targets_into(
    indices: &BipedBones,
    rest: &[BoneTransform],
    pose: &JavaBiped,
    targets: &mut Vec<Option<BoneTransform>>,
) -> Option<()> {
    let standard = JavaBiped::REST.parts();
    let shared = BipedBones(std::array::from_fn(|part| {
        indices.0[part].filter(|&index| {
            rest.get(index).is_some_and(|bone| {
                let joint = Vec3::from_slice(&bone.translation_scale[..3]);
                let offset = (joint - standard[part].0.rig_joint()).abs();
                offset.max_element() <= JOINT_TOLERANCE
                    && bone.rotation[..3].iter().all(|turn| turn.abs() < 1e-3)
            })
        })
    }));
    if shared.0.iter().all(Option::is_none) {
        return None;
    }
    targets_into(&shared, rest, pose, &ALL_PARTS, true, targets)
}

/// Diagnostic rigs may lack the bindings prepared with ordinary geometry.
fn biped_bones(rig: &ActorRigSnapshot<'_>) -> BipedBones {
    rig.attachments.map_or_else(
        || BipedBones::new(rig.bone_names),
        |bindings| bindings.biped,
    )
}

fn retargeted(
    stream: &WorldStream,
    rig: &ActorRigSnapshot<'_>,
    pose: &JavaBiped,
    parts: &[usize],
    alpha: f32,
) -> Option<Arc<[RenderBoneTransform]>> {
    let targets = targets(&biped_bones(rig), rig.rest, pose, parts, false)?;
    convert_bones(&stream.authority().actor_retargeted_pose(
        rig.actor.runtime_id,
        alpha,
        &targets,
    )?)
}

/// Reusable buffers and retained tick transforms for posing Java players each frame.
#[derive(Default)]
pub(super) struct PoseScratch {
    retarget: actor_animation::JavaRetargetCache,
    targets: Vec<Option<BoneTransform>>,
    render: Vec<RenderBoneTransform>,
    pub(super) previous: PosedPlayers,
}

impl PoseScratch {
    /// Starts a frame, releasing transforms of players no longer posed.
    pub(super) fn begin_frame(&mut self) {
        self.retarget.begin_frame();
    }

    /// [`retargeted`] through the retained tick transforms, allocating only the pose.
    fn retargeted(
        &mut self,
        stream: &WorldStream,
        rig: &ActorRigSnapshot<'_>,
        pose: &JavaBiped,
        parts: &[usize],
        alpha: f32,
    ) -> Option<Arc<[RenderBoneTransform]>> {
        targets_into(
            &biped_bones(rig),
            rig.rest,
            pose,
            parts,
            false,
            &mut self.targets,
        )?;
        let bones = stream.authority().actor_retargeted_pose_cached(
            rig.actor.runtime_id,
            alpha,
            &self.targets,
            &mut self.retarget,
        )?;
        convert_bones_with(bones, &mut self.render)
    }

    /// Gives the models a posed player's controllers draw beside its body the body's Java pose.
    pub(super) fn pose_models(
        &mut self,
        frame: &mut actor_animation::ActorRenderFrame<'_>,
        runtime_id: u64,
        posed: &Posed,
    ) {
        frame.retarget_java_models(
            runtime_id,
            |indices, rest, targets| model_targets_into(indices, rest, &posed.pose, targets),
            &mut self.retarget,
        );
    }
}

/// Java's body-yaw rig, pose and animated skin layers for a player at the frame, unless
/// vanilla keeps its posture.
pub(super) struct ThirdPerson<'a> {
    pub(super) rig: ActorRigSnapshot<'a>,
    pub(super) bones: Arc<[RenderBoneTransform]>,
    pub(super) posed: Posed,
}

/// Only players whose Java body was published have an entry this frame.
pub(super) type PosedPlayers = bevy::platform::collections::HashMap<u64, Posed>;

pub(super) struct Posed {
    /// The pose of the published bones, which a held frame keeps from an earlier one.
    pose: JavaBiped,
    pub(super) skin_layers: Vec<SkinRenderLayer>,
    pub(super) cape: JavaCapeInput,
    /// Whether the main hand's sword took the blocking grip.
    pub(super) blocking: bool,
    retained: Option<Retained>,
}

struct Retained {
    frame: u64,
    revision: actor_animation::PresentationRevision,
    bones: Arc<[RenderBoneTransform]>,
    input: JavaBipedInput,
    pending: bool,
}

/// Only one controller request runs between these snapshots. High stays at render rate.
pub(super) fn hold_biped(
    before: actor_animation::AnimationWork,
    after: actor_animation::AnimationWork,
) -> bool {
    after.held > before.held && after.high == before.high
}

impl Posed {
    /// Only a completed, paced remote can supply the following frame.
    pub(super) fn reusable(&self) -> bool {
        self.retained.as_ref().is_some_and(|pose| !pose.pending)
    }

    /// Finishes a deferred pose at its controller's normal place in the sampling order.
    pub(super) fn finish(
        &mut self,
        held: bool,
        body: &mut render_model::ActorRigRenderInput,
        stream: &WorldStream,
        alpha: f32,
        scratch: &mut PoseScratch,
    ) {
        let Some(retained) = &mut self.retained else {
            return;
        };
        if !std::mem::take(&mut retained.pending) || held {
            return;
        }
        let pose = java::java_biped(&retained.input);
        let Some((bones, layers)) = stream
            .authority()
            .actor_rig(body.identity.runtime_id)
            .and_then(|rig| scratch.biped(stream, &rig, &pose, alpha))
        else {
            self.retained = None;
            return;
        };
        body.previous_bones = Arc::clone(&bones);
        body.current_bones = Arc::clone(&bones);
        retained.bones = bones;
        self.skin_layers = layers;
        self.pose = pose;
    }
}

/// Whether the skeleton has every part Java poses. A pack may replace the player's own.
fn has_biped(rig: &ActorRigSnapshot<'_>) -> bool {
    biped_bones(rig)
        .0
        .iter()
        .all(|index| index.is_some_and(|i| i < rig.rest.len()))
}

/// Whether this player uses the Java body instead of a native posture, a server's animation or
/// a skeleton Java cannot pose.
pub(super) fn eligible(rig: &ActorRigSnapshot<'_>) -> bool {
    !rig.java.vanilla_posture && has_biped(rig)
}

#[cfg(test)]
pub(super) fn third_person<'a>(
    stream: &WorldStream,
    rig: &ActorRigSnapshot<'a>,
    actor: &ActorSnapshot,
    main: Option<&str>,
    local: bool,
    alpha: f32,
    scratch: &mut PoseScratch,
) -> Option<ThirdPerson<'a>> {
    third_person_at(
        stream,
        rig,
        actor,
        (main, false),
        local,
        alpha,
        scratch,
        None,
    )
}

/// Keeps placement and cape motion at frame rate even when the controller holds the biped.
#[allow(clippy::too_many_arguments)]
pub(super) fn third_person_at<'a>(
    stream: &WorldStream,
    rig: &ActorRigSnapshot<'a>,
    actor: &ActorSnapshot,
    (main, uses_offhand): (Option<&str>, bool),
    local: bool,
    alpha: f32,
    scratch: &mut PoseScratch,
    frame: Option<u64>,
) -> Option<ThirdPerson<'a>> {
    if !eligible(rig) {
        return None;
    }
    let mut java_rig = ActorRigSnapshot {
        previous_body_yaw: rig.java.body_yaw[0],
        body_yaw: rig.java.body_yaw[1],
        ..*rig
    };
    if rig.java.body_frame_alpha.is_some() {
        let body_yaw = rig.java.body_yaw_at(alpha);
        java_rig.previous_body_yaw = body_yaw;
        java_rig.body_yaw = body_yaw;
    }
    let head_yaw = head_look(actor, alpha, local).0;
    if let Some(body_yaw) = mounted::body_yaw(stream, actor, head_yaw, alpha) {
        java_rig.previous_body_yaw = body_yaw;
        java_rig.body_yaw = body_yaw;
    }
    let input = third_person_input(&java_rig, actor, main, uses_offhand, alpha, local);
    let frame = frame.filter(|_| !local);
    let prior = frame.and_then(|frame| {
        let posed = scratch.previous.remove(&actor.runtime_id)?;
        let retained = posed.retained?;
        (retained.revision == rig.presentation_revision
            && retained.frame.wrapping_add(1) == frame
            && !retained.pending
            && retained.input.held_right == input.held_right
            && retained.input.aimed_bow == input.aimed_bow)
            .then_some((retained.bones, posed.skin_layers, posed.pose))
    });
    let pending = prior.is_some();
    let (bones, skin_layers, pose) = match prior {
        Some(prior) => prior,
        None => {
            let pose = java::java_biped(&input);
            let (bones, skin_layers) = scratch.biped(stream, &java_rig, &pose, alpha)?;
            (bones, skin_layers, pose)
        }
    };
    let retained = frame.map(|frame| Retained {
        frame,
        revision: rig.presentation_revision,
        bones: Arc::clone(&bones),
        input,
        pending,
    });
    let motion = rig.java;
    let lerp = |[from, to]: [f32; 2]| from + (to - from) * alpha;
    let [chase_from, chase_to] = motion.cape.map(Vec3::from_array);
    let cape = JavaCapeInput {
        chase: chase_from.lerp(chase_to, alpha),
        body_yaw: motion.body_yaw_at(alpha),
        bob: lerp(motion.bob),
        walked: lerp(motion.walked),
        sneaking: actor.is_sneaking(),
    };
    Some(ThirdPerson {
        rig: java_rig,
        bones,
        posed: Posed {
            pose,
            skin_layers,
            cape,
            blocking: input.held_right == JAVA_BLOCKING,
            retained,
        },
    })
}

impl PoseScratch {
    /// Samples the body and every persona layer from one biped pose.
    fn biped(
        &mut self,
        stream: &WorldStream,
        rig: &ActorRigSnapshot<'_>,
        pose: &JavaBiped,
        alpha: f32,
    ) -> Option<(Arc<[RenderBoneTransform]>, Vec<SkinRenderLayer>)> {
        let bones = self.retargeted(stream, rig, pose, &ALL_PARTS, alpha)?;
        let skin_layers = if rig.skin_layers.is_empty() {
            Vec::new()
        } else {
            stream.authority().actor_retargeted_layers(
                rig.actor.runtime_id,
                alpha,
                |indices, rest, targets| {
                    targets_into(indices, rest, pose, &ALL_PARTS, true, targets)
                },
                &mut self.retarget,
            )?
        };
        Some((bones, skin_layers))
    }
}

/// Replaces the presentation's pose with Java's and lifts it as Java draws players.
pub(super) fn apply_pose(
    presentation: &mut ActorRigPresentation,
    bones: &Arc<[RenderBoneTransform]>,
    local: bool,
    actor: &ActorSnapshot,
    alpha: f32,
) {
    let submission = &mut presentation.submission;
    if let Some(progress) = actor.death_rotation_progress(alpha) {
        submission.world_from_actor = death_tilt(
            submission.world_from_actor,
            progress,
            f32::from(actor.status.death_time) + alpha,
        );
    }
    submission.input.previous_bones = Arc::clone(bones);
    submission.input.current_bones = Arc::clone(bones);
    // The local body is placed at its render feet afterwards, which then lifts it.
    if !local {
        lift(&mut submission.world_from_actor, actor.is_sneaking(), false);
    }
}

/// Replaces the native body's death angle with Java's faster sideways fall.
fn death_tilt(mut rows: [[f32; 4]; 3], native_progress: f32, death_ticks: f32) -> [[f32; 4]; 3] {
    let java_progress =
        ((death_ticks - 1.0) / f32::from(client_world::DEATH_DURATION_TICKS) * 1.6).clamp(0.0, 1.0);
    let angle =
        (java_progress.sqrt() - native_progress.clamp(0.0, 1.0)) * std::f32::consts::FRAC_PI_2;
    let (sine, cosine) = angle.sin_cos();
    for row in &mut rows {
        let (x, y) = (row[0], row[1]);
        row[0] = x * cosine + y * sine;
        row[1] = -x * sine + y * cosine;
    }
    rows
}

/// Reapplies death rotation after local visibility rebuilds the world transform.
pub(super) fn local_death_tilt(
    rows: [[f32; 4]; 3],
    native_progress: Option<f32>,
    java_ticks: Option<f32>,
) -> [[f32; 4]; 3] {
    let tilted = crate::presentation::actors::death_tilted(rows, native_progress);
    match (native_progress, java_ticks) {
        (Some(progress), Some(ticks)) => death_tilt(tilted, progress, ticks),
        _ => tilted,
    }
}

/// Java's pose inputs at the frame for a player holding `main_hand`.
fn third_person_input(
    rig: &ActorRigSnapshot<'_>,
    actor: &ActorSnapshot,
    main_hand: Option<&str>,
    uses_offhand: bool,
    alpha: f32,
    local: bool,
) -> JavaBipedInput {
    let motion = rig.java;
    let (limb_swing, limb_amount) = motion.limb_motion(alpha);
    let body_yaw = lerp_degrees(rig.previous_body_yaw, rig.body_yaw, alpha);
    let (head_yaw, head_pitch) = head_look(actor, alpha, local);
    let using = actor.is_using_item() && !uses_offhand;
    JavaBipedInput {
        limb_swing,
        limb_amount,
        age: actor.status.age_ticks as f32 + alpha,
        head_yaw: wrap_degrees(head_yaw - body_yaw),
        head_pitch,
        swing: rig.java.swing_progress(alpha),
        sneaking: actor.is_sneaking(),
        riding: motion.riding,
        held_right: match main_hand {
            None => 0,
            Some(item) if using && is_java_sword(item) => JAVA_BLOCKING,
            Some(_) => 1,
        },
        aimed_bow: using && main_hand == Some(BOW),
    }
}

/// Samples remote look over the shortest arc and uses live look for the local player.
fn head_look(actor: &ActorSnapshot, alpha: f32, local: bool) -> (f32, f32) {
    // Local look arrives every frame; current actor angles advance only at fixed ticks.
    if local {
        (actor.received_pose.head_yaw, actor.received_pose.pitch)
    } else {
        (
            lerp_degrees(actor.previous_pose.head_yaw, actor.head_yaw, alpha),
            actor.previous_pose.pitch
                + wrap_degrees(actor.pitch - actor.previous_pose.pitch) * alpha,
        )
    }
}

/// Java's lift above the feet, less its sneaking drop: other players draw 0.125 lower, the
/// local player by its eased 0.2 · 0.4 step offset.
pub(super) fn lift(world_from_actor: &mut [[f32; 4]; 3], sneaking: bool, local: bool) {
    for row in world_from_actor.iter_mut() {
        row[3] += row[1] * MODEL_LIFT_PIXELS / 16.0;
    }
    if sneaking {
        world_from_actor[1][3] -= if local {
            LOCAL_SNEAK_DROP
        } else {
            REMOTE_SNEAK_DROP
        };
    }
}

type ArmKey = (actor_animation::ActorLifetimeId, u32, u64);

/// Retained artwork and poses for both first-person animation modes.
#[derive(Default)]
pub(super) struct HandCache {
    lifetime: Option<actor_animation::ActorLifetimeId>,
    /// The main-hand item still drawn through an equip dip.
    shown: Option<WornItem>,
    /// Native and Java equip clocks can adopt the selected item on different ticks.
    native_shown: Option<WornItem>,
    pub(super) native_pose: super::hand::NativePoseCache,
    /// The empty hand's rest pose, by actor lifetime, rig and rest generation.
    arm: Option<(ArmKey, Arc<[RenderBoneTransform]>)>,
}

/// Matches the item and data value retained by the equip animation.
fn is_held(item: &WornItem, held: &JavaHeldItem) -> bool {
    item.identifier == held.identifier && item.damage.unwrap_or(item.metadata) == held.metadata
}

impl HandCache {
    /// Remembers each mode's adopted stack, including while the player is in third person.
    pub(super) fn remember(&mut self, rig: &ActorRigSnapshot<'_>, main: Option<&WornItem>) {
        if self.lifetime != Some(rig.actor) {
            self.lifetime = Some(rig.actor);
            self.shown = None;
            self.native_shown = None;
        }
        if rig.main_hand_equipped.is_none() {
            self.native_shown = None;
        } else if let Some(item) = main
            && Some(item.identifier.as_ref()) == rig.main_hand_equipped
        {
            self.native_shown = Some(item.clone());
        }
        if rig.java_equipped.is_none() {
            self.shown = None;
        }
        if let (Some(item), Some(equipped)) = (main, rig.java_equipped)
            && is_held(item, equipped)
        {
            self.shown = Some(item.clone());
        }
    }

    /// The main-hand stack the first-person hand shows: the one Java's equip still holds
    /// through a dip, which becomes `selected` at its bottom.
    pub(super) fn displayed_main(
        &self,
        equipped: Option<&JavaHeldItem>,
        selected: Option<&WornItem>,
    ) -> Option<WornItem> {
        let equipped = equipped?;
        match selected {
            Some(item) if is_held(item, equipped) => Some(item.clone()),
            _ => self.shown.clone().filter(|old| is_held(old, equipped)),
        }
    }

    /// Keeps native artwork on the retained item while selection has already changed.
    pub(super) fn native_displayed_main(
        &self,
        equipped: Option<&str>,
        selected: Option<&WornItem>,
    ) -> Option<WornItem> {
        let equipped = equipped?;
        selected
            .filter(|item| item.identifier.as_ref() == equipped)
            .or_else(|| {
                self.native_shown
                    .as_ref()
                    .filter(|item| item.identifier.as_ref() == equipped)
            })
            .cloned()
    }
}

/// Vanilla's own hand draws a shown item Java never had (crossbows, shields, maps in either
/// hand); deciding on the shown item swaps hands at the bottom of the dip, where both are lowest.
fn vanilla_draws(
    main: Option<&WornItem>,
    off: Option<&WornItem>,
    mut vanilla_attachable: impl FnMut(&WornItem) -> bool,
) -> bool {
    let map = |item: &WornItem| &*item.identifier == FILLED_MAP;
    main.is_some_and(|item| map(item) || vanilla_attachable(item)) || off.is_some_and(map)
}

/// Retains the drawn stack through Java's dip; `None` keeps the whole native hand of a pack's
/// player without Java's parts.
/// Attachables read the selected owner's use timing only after their retained stack is adopted.
pub(super) fn hand_source(
    mut inputs: HandInputs<'_>,
    equipment: &mut EquipmentRuntime,
    cache: &mut HandCache,
) -> Option<HandSource> {
    let stream = inputs.stream;
    let equipment_input = inputs.equipment_input;
    let owner_equipment = inputs.owner_equipment;
    let consume_ticks = inputs.consumption_for(false);
    let item_animation = inputs.item_animation;
    let alpha = inputs.alpha;
    let artwork = inputs.artwork;
    let motion = inputs.motion;
    let runtime_id = inputs.presentation.submission.input.identity.runtime_id;
    let authority = stream.authority();
    let mut rig = authority.actor_rig(runtime_id)?;
    if rig.held_item_scale.is_some() {
        cache.native_pose.apply(&mut inputs);
        rig.held_item_scale = cache.native_pose.held_item_scale;
    }
    let pack = render_model::is_pack_rig_id(render_model::EntityRigId(rig.rig.0));
    if pack && !has_biped(&rig) {
        return None;
    }
    let actor = authority.actor(runtime_id)?;
    let main = cache.displayed_main(rig.java_equipped, equipment_input.main.as_ref());
    let selected = owner_equipment
        .main
        .as_ref()
        .filter(|item| rig.java_equipped.is_some_and(|held| is_held(item, held)))
        .map(|item| item.identifier.as_ref());
    let retained = main.as_ref().map(|item| item.identifier.as_ref());
    let hand = first_person_hand(
        &rig,
        retained,
        selected,
        consume_ticks,
        alpha,
        item_animation.as_ref(),
        actor.is_using_item(),
    );
    let retained_equipment = ActorEquipmentInput {
        main: main.clone(),
        ..equipment_input.clone()
    };
    let main_attachable_input = super::hand::attachable_hand_input(
        &retained_equipment,
        owner_equipment,
        actor_animation::AttachableAnimationInput {
            first_person: true,
            frame_alpha: alpha,
            ..item_animation.unwrap_or_default()
        },
        false,
    );
    let main_selection = main
        .as_ref()
        .map(|item| equipment.select_held_item(item, actor, &rig, main_attachable_input, true));
    if vanilla_draws(main.as_ref(), equipment_input.off.as_ref(), |item| {
        main_selection
            .as_ref()
            .is_some_and(|selected| selected.uses_authored_hand(item))
    }) {
        let progress = FirstPersonHand {
            swing: hand.swing,
            equip: hand.equip,
            consume: {
                let consume_ticks = consume_ticks.filter(|_| retained == selected);
                super::hand::local_consume(item_animation.as_ref(), consume_ticks)
                    .or(hand_progress(rig.hand, consume_ticks, alpha).consume)
            },
            aspect: inputs.aspect,
        };
        let mut source = vanilla_hand_source(
            HandInputs {
                equipment_input: &retained_equipment,
                ..inputs
            },
            equipment,
            progress,
            &mut cache.native_pose,
            true,
            main_selection
                .as_ref()
                .map(|selection| (selection, main_attachable_input)),
        )?;
        let map = |item: &WornItem| &*item.identifier == FILLED_MAP;
        if main.as_ref().is_some_and(|item| !map(item))
            && !equipment_input.off.as_ref().is_some_and(map)
        {
            source.body = None;
        }
        return Some(source);
    }
    let main_layer = main.as_ref().and_then(|item| {
        let icon_fallback = main_selection
            .as_ref()
            .is_some_and(|selected| selected.uses_icon_fallback());
        let attachable =
            (!icon_fallback && retained == selected && java_draws_attachable(&item.identifier))
                .then(|| {
                    item_animation?;
                    let use_ticks = if uses_offhand(item_animation.as_ref()) {
                        0
                    } else {
                        use_clock(rig.hand[1].use_ticks, alpha, item_animation.as_ref()).0
                    };
                    let main_attachable_input = actor_animation::AttachableAnimationInput {
                        animation_frame: java_bow_frame(use_ticks),
                        ..main_attachable_input
                    };
                    cache.native_pose.apply(&mut inputs);
                    let layer = equipment.first_person_selected_attachable(
                        &inputs.presentation.submission,
                        item,
                        main_selection.as_ref()?,
                        actor,
                        &rig,
                        main_attachable_input,
                        Some(hand),
                    );
                    layer.ok()
                });
        let mut layer = attachable.flatten().or_else(|| {
            let input = item_animation
                .map(|input| {
                    super::hand::attachable_hand_input(
                        &retained_equipment,
                        owner_equipment,
                        input,
                        false,
                    )
                })
                .map(|input| actor_animation::AttachableAnimationInput {
                    held_item_scale: rig.held_item_scale,
                    ..input
                })
                .unwrap_or(actor_animation::AttachableAnimationInput {
                    held_item_scale: rig.held_item_scale,
                    ..Default::default()
                });
            if icon_fallback {
                equipment.first_person_java_icon_with_use(
                    &inputs.presentation.submission,
                    item,
                    hand,
                    input,
                )
            } else {
                equipment.first_person_java_item_with_use(
                    &inputs.presentation.submission,
                    item,
                    hand,
                    input,
                )
            }
        })?;
        let atlas = decorated_item_atlas(equipment, item, &mut layer, artwork)?;
        Some((layer, atlas))
    });
    let mut hidden_offhand = false;
    let off_layer = equipment_input.off.as_ref().and_then(|item| {
        let mut icon_fallback = false;
        let attachable = item_animation.and_then(|mut input| {
            input.frame_alpha = alpha;
            let input =
                super::hand::attachable_hand_input(equipment_input, owner_equipment, input, true);
            let selected = equipment.select_held_item(item, actor, &rig, input, true);
            icon_fallback = selected.uses_icon_fallback();
            if icon_fallback {
                return None;
            }
            cache.native_pose.apply(&mut inputs);
            let layer = equipment.first_person_selected_attachable(
                &inputs.presentation.submission,
                item,
                &selected,
                actor,
                &rig,
                input,
                None,
            );
            hidden_offhand = matches!(layer, Err(crate::presentation::equipment::Undrawn::Hidden));
            layer.ok()
        });
        if hidden_offhand {
            return None;
        }
        let mut layer = attachable.or_else(|| {
            equipment.first_person_offhand_with_use(
                &inputs.presentation.submission,
                item,
                icon_fallback,
                item_animation.unwrap_or_default().for_hand(true),
                inputs.offhand_consume(),
            )
        })?;
        let atlas = decorated_item_atlas(equipment, item, &mut layer, artwork)?;
        Some((layer, atlas))
    });
    // A missing held-item image does not make the hand empty. The empty arm's fixed pose is
    // retargeted once per rig, but a pack may animate the arm's scale.
    let key = (rig.actor, rig.rig.0, rig.rest_reset_generation);
    let arm = main.is_none().then(|| {
        let bones = match &cache.arm {
            Some((cached, bones)) if !pack && *cached == key => Arc::clone(bones),
            _ => {
                let pose = java::java_biped(&JavaBipedInput::default());
                let bones = retargeted(stream, &rig, &pose, &[RIGHT_ARM], alpha)?;
                cache.arm = Some((key, Arc::clone(&bones)));
                bones
            }
        };
        Some((bones, java::first_person_arm(hand.swing, hand.equip)))
    });
    let (body, body_camera) = match arm.flatten() {
        Some((bones, camera)) => {
            let mut posed = inputs.presentation.submission.clone();
            posed.input.previous_bones = Arc::clone(&bones);
            posed.input.current_bones = bones;
            let arms = FirstPersonArms {
                right: true,
                left: false,
            };
            (equipment.mask_first_person(&posed, arms), Some(camera))
        }
        None => (None, None),
    };
    let mut items = [main_layer, off_layer];
    let held_models = super::hand::take_held(&mut items);
    Some(HandSource {
        models: Vec::new(),
        held_models,
        visibility: Default::default(),
        presentation: inputs.presentation,
        body,
        skins: Vec::new(),
        hides_empty_hand: false,
        hidden_items: [false, hidden_offhand],
        items,
        maps: Default::default(),
        item_glint: inputs.artwork.item_glint.clone(),
        motion,
        body_camera,
    })
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "java/hand_tests.rs"]
mod hand_tests;
