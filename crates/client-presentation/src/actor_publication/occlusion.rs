//! Bounds and preparation counters for terrain-culled actor bodies.

use super::ActorFrameInput;
use crate::presentation::{
    actors::ActorPresentationBatch,
    equipment::{ActorEquipmentInput, EquipmentRuntime},
};
use bevy::math::Vec3;
use chunk_pipeline::WorldStream;

/// Model-space units a skeleton counts per block.
const MODEL_UNITS_PER_BLOCK: f32 = 16.0;

/// Work counts produced while admitting remote actor bodies.
#[derive(Default)]
pub(super) struct PreparationWork {
    pub(super) candidates: u32,
    pub(super) hidden_by_occlusion: u32,
}

impl PreparationWork {
    /// Records the admitted bodies before extra layers are attached.
    pub(super) fn record_selection(&self, batch: &ActorPresentationBatch, local_runtime_id: u64) {
        record_work(
            self.candidates,
            self.hidden_by_occlusion,
            batch,
            local_runtime_id,
        );
    }
}

/// Attachments of one remote actor that its authored box does not hold.
pub(super) struct Attachments<'a> {
    pub input: &'a ActorFrameInput,
    pub equipment: Option<&'a mut EquipmentRuntime>,
    /// The actor's resolved equipment, measured in this mode's grip.
    pub worn: &'a mut ActorEquipmentInput,
    pub cape_reach: f32,
    pub java_mode: bool,
}

impl Attachments<'_> {
    /// How far anything the actor wears or holds can draw from the bone carrying it, in unscaled
    /// blocks. Infinite when that is unknown or something leaves the actor, such as a cast line.
    pub(super) fn reach(
        self,
        stream: &WorldStream,
        rig: &actor_animation::ActorRigSnapshot<'_>,
        actor: &client_world::ActorSnapshot,
    ) -> f32 {
        let runtime_id = actor.runtime_id;
        let worn = self.worn;
        let equipped = [&worn.main, &worn.off, &worn.body]
            .into_iter()
            .chain(&worn.armor)
            .any(Option::is_some);
        let emoting = self.input.remote_emotes.iter().any(|emote| {
            emote.runtime_id == runtime_id && emote.spawn_revision == actor.spawn_revision
        });
        if emoting || actor.is_on_fire() || stream.authority().has_fishing_hook(actor.unique_id) {
            return f32::INFINITY;
        }
        let hats = self
            .input
            .remote_hats
            .iter()
            .filter(|hat| {
                hat.runtime_id == runtime_id && hat.spawn_revision == actor.spawn_revision
            })
            .map(|hat| render_model::hats::rig(hat.hat).reach())
            .fold(0.0, f32::max);
        let has_cape = stream
            .authority()
            .actor_player_profile(runtime_id)
            .is_some_and(
                |p| matches!(&p.skin, protocol::PlayerSkin::Standard(skin) if skin.cape.is_some()),
            );
        let cape = if has_cape { self.cape_reach } else { 0.0 };
        worn.java = (self.java_mode && matches!(actor.kind, protocol::ActorKind::Player { .. }))
            .then(Default::default);
        let equipment = self
            .equipment
            .filter(|_| equipped)
            .map_or(0.0, |equipment| equipment.reach(worn, rig));
        hats.max(cape).max(equipment)
    }
}

/// Avoids resolving bare mobs' equipment outside the frustum.
pub(super) fn mob_has_equipment(stream: &WorldStream, runtime_id: u64) -> bool {
    use protocol::ActorHandedness::{Left, Right};
    let world = stream.authority();
    world.actor_armor(runtime_id).is_some()
        || [Right, Left]
            .into_iter()
            .any(|hand| world.actor_equipment_in_hand(runtime_id, hand).is_some())
}

/// A held or worn model may reach the frustum even when its mob's body misses it.
pub(super) fn mob_equipment_in_view(
    rig: &actor_animation::ActorRigSnapshot<'_>,
    actor: &client_world::ActorSnapshot,
    partial_tick: f32,
    view: render_model::ActorCullView,
    reach: f32,
    envelopes: &mut BoneEnvelopes,
) -> bool {
    if !reach.is_finite() {
        return true;
    }
    let Some(feet) = actor.interpolated_position(partial_tick.clamp(0.0, 1.0)) else {
        return true;
    };
    let (farthest, bone_scale) = envelopes.of(rig);
    let radius = farthest + reach * bone_scale;
    let bounds = assets::SkinGeometryBounds {
        center: [0.0; 3],
        half_extents: [radius; 3],
    };
    let axis = rig.axis_scale.iter().fold(1.0_f32, |a, s| a.max(s.abs()));
    render_model::actor_bounds_are_visible(
        feet.into_inner(),
        rig.scale * actor.render_scale() * axis,
        bounds,
        Some(view),
    )
}

/// Encloses the rotated body, everything within `reach` of its bones, and its shadow. Unknown
/// extents fail open through non-finite bounds; name tags keep their independent publication path.
pub(super) fn body_and_shadow_bounds(
    stream: &WorldStream,
    rig: &actor_animation::ActorRigSnapshot<'_>,
    partial_tick: f32,
    low: [f32; 3],
    high: [f32; 3],
    reach: f32,
    envelopes: &mut BoneEnvelopes,
) -> ([f32; 3], [f32; 3]) {
    let runtime_id = rig.actor.runtime_id;
    let authored = match rig.skin_geometry {
        Some(geometry) => geometry.visible_bounds,
        None => rig
            .geometry_source()
            .and_then(|(assets, geometry)| assets.geometry_visible_bounds(geometry)),
    };
    if authored.is_none()
        || !reach.is_finite()
        || !rig.scale.is_finite()
        || rig.scale <= 0.0
        || low.iter().chain(&high).any(|v| !v.is_finite())
        || rig.axis_scale.iter().any(|s| !s.is_finite())
    {
        return ([f32::NAN; 3], [f32::NAN; 3]);
    }
    let Some((actor, feet)) = stream.authority().actor(runtime_id).and_then(|actor| {
        let feet = actor
            .interpolated_position(partial_tick.clamp(0.0, 1.0))?
            .into_inner();
        Some((actor, feet))
    }) else {
        return ([f32::NAN; 3], [f32::NAN; 3]);
    };
    if rig.render.len() > 1 && matches!(actor.kind, protocol::ActorKind::Player { .. }) {
        return ([f32::NAN; 3], [f32::NAN; 3]);
    }
    // A sphere about the feet contains the authored box under yaw and death tilt.
    let extent: [f32; 3] =
        std::array::from_fn(|a| (low[a] - feet[a]).abs().max((high[a] - feet[a]).abs()));
    let mut radius = extent.iter().map(|v| v * v).sum::<f32>().sqrt();
    if reach > 0.0 {
        let (farthest_bone, bone_scale) = envelopes.of(rig);
        let largest_axis = rig.axis_scale.iter().fold(1.0_f32, |a, s| a.max(s.abs()));
        let scale = assets::SkinGeometryBounds::culling_scale(
            rig.scale * actor.render_scale() * largest_axis,
        );
        // Every attachment starts at a bone, so this holds however the actor is posed.
        radius = radius.max(farthest_bone * scale) + reach * bone_scale * scale;
    }
    let low = feet.map(|v| v - radius);
    let high = feet.map(|v| v + radius);
    stream
        .authority()
        .actor_shadow_caster(runtime_id, partial_tick)
        .map_or((low, high), |caster| {
            let shadow = render_model::EntityShadow {
                feet: caster.feet,
                radius: caster.radius,
            };
            let (shadow_low, shadow_high) = shadow.bounds();
            (
                std::array::from_fn(|a| low[a].min(shadow_low[a])),
                std::array::from_fn(|a| high[a].max(shadow_high[a])),
            )
        })
}

/// Frames a rig's envelope outlives its last use, so departed actors release theirs.
const ENVELOPE_RETENTION_FRAMES: u64 = 4;

/// Each measured rig's [`bone_envelope`] by runtime id, kept while its tick poses are unchanged.
/// It holds only the pose's own extent; whether terrain hides the body is still proven per frame.
#[derive(Default)]
pub(super) struct BoneEnvelopes {
    entries: bevy::platform::collections::HashMap<u64, Envelope>,
    frame: u64,
    /// Envelopes reused since the cache was created.
    #[cfg(test)]
    pub(super) hits: u64,
}

struct Envelope {
    /// The rig state whose previous and current poses were measured.
    poses: actor_animation::PresentationRevision,
    extent: (f32, f32),
    frame: u64,
}

impl BoneEnvelopes {
    /// Starts a frame, releasing rigs no recent frame measured.
    pub(super) fn begin_frame(&mut self) {
        self.frame += 1;
        let oldest = self.frame.saturating_sub(ENVELOPE_RETENTION_FRAMES);
        self.entries.retain(|_, entry| entry.frame >= oldest);
    }

    /// `rig`'s [`bone_envelope`]. `rig` must carry its stored tick poses, not a sampled overlay.
    pub(super) fn of(&mut self, rig: &actor_animation::ActorRigSnapshot<'_>) -> (f32, f32) {
        let poses = rig.presentation_revision;
        // The default revision names no stored rig, so nothing says when its poses change.
        if poses == actor_animation::PresentationRevision::default() {
            return bone_envelope(rig);
        }
        let known = self
            .entries
            .get_mut(&rig.actor.runtime_id)
            .filter(|entry| entry.poses == poses);
        if let Some(entry) = known {
            entry.frame = self.frame;
            #[cfg(test)]
            {
                self.hits += 1;
            }
            debug_assert_eq!(
                entry.extent,
                bone_envelope(rig),
                "a reused envelope went stale"
            );
            return entry.extent;
        }
        let extent = bone_envelope(rig);
        self.entries.insert(
            rig.actor.runtime_id,
            Envelope {
                poses,
                extent,
                frame: self.frame,
            },
        );
        extent
    }
}

/// The farthest bone from the feet, in unscaled blocks, and the largest bone scale of either tick.
fn bone_envelope(rig: &actor_animation::ActorRigSnapshot<'_>) -> (f32, f32) {
    rig.previous
        .iter()
        .chain(rig.current)
        .chain(
            rig.render
                .iter()
                .filter(|layer| layer.geometry.is_some())
                .flat_map(|layer| layer.previous_pose.iter().chain(layer.pose.iter())),
        )
        .fold((0.0, 1.0), |(farthest, largest), bone| {
            let [x, y, z, uniform] = bone.translation_scale;
            let axis = bone.axis_scale.iter().fold(0.0_f32, |a, s| a.max(s.abs()));
            (
                f32::max(
                    farthest,
                    Vec3::new(x, y, z).length() / MODEL_UNITS_PER_BLOCK,
                ),
                f32::max(largest, axis * uniform.abs()),
            )
        })
}

/// Reports remote candidates, rejected occlusion proofs and submitted bodies after selection.
pub(super) fn record_work(
    candidates: u32,
    hidden_by_occlusion: u32,
    batch: &ActorPresentationBatch,
    local_runtime_id: u64,
) {
    bevy::log::trace!(
        candidates,
        hidden_by_occlusion,
        submitted = batch
            .submissions
            .iter()
            .filter(|s| s.input.identity.runtime_id != local_runtime_id)
            .count(),
        "actor preparation work"
    );
}
