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
    /// Records the admitted bodies and returns their count before extra layers are attached.
    pub(super) fn record_selection(
        &self,
        batch: &ActorPresentationBatch,
        local_runtime_id: u64,
    ) -> usize {
        record_work(
            self.candidates,
            self.hidden_by_occlusion,
            batch,
            local_runtime_id,
        );
        batch.submissions.len()
    }
}

/// Attachments of one remote player that its authored box does not hold.
pub(super) struct Attachments<'a> {
    pub input: &'a ActorFrameInput,
    pub equipment: Option<&'a mut EquipmentRuntime>,
    /// The player's resolved equipment, measured in this mode's grip.
    pub worn: &'a mut ActorEquipmentInput,
    pub cape_reach: f32,
    pub java_mode: bool,
}

impl Attachments<'_> {
    /// How far anything the player wears or holds can draw from the bone carrying it, in unscaled
    /// blocks. Infinite when that is unknown or something leaves the player, such as a cast line.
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
        let is_player = matches!(actor.kind, protocol::ActorKind::Player { .. });
        let emoting = self.input.remote_emotes.iter().any(|emote| {
            emote.runtime_id == runtime_id && emote.spawn_revision == actor.spawn_revision
        });
        if (equipped && !is_player)
            || emoting
            || actor.is_on_fire()
            || stream.authority().has_fishing_hook(actor.unique_id)
        {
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
        worn.java = self.java_mode.then(Default::default);
        let equipment = self
            .equipment
            .filter(|_| equipped)
            .map_or(0.0, |equipment| equipment.reach(worn, rig));
        hats.max(cape).max(equipment)
    }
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
) -> ([f32; 3], [f32; 3]) {
    let runtime_id = rig.actor.runtime_id;
    let authored = match rig.skin_geometry {
        Some(geometry) => geometry.visible_bounds,
        None => rig
            .geometry_source()
            .and_then(|(assets, geometry)| assets.geometry_visible_bounds(geometry)),
    };
    // Extra controller geometry has no combined bound here.
    if authored.is_none()
        || !reach.is_finite()
        || !rig.scale.is_finite()
        || rig.scale <= 0.0
        || low.iter().chain(&high).any(|v| !v.is_finite())
        || rig.axis_scale.iter().any(|s| !s.is_finite())
        || rig.render.len() > 1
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
    // A sphere about the feet contains the authored box under yaw and death tilt.
    let extent: [f32; 3] =
        std::array::from_fn(|a| (low[a] - feet[a]).abs().max((high[a] - feet[a]).abs()));
    let mut radius = extent.iter().map(|v| v * v).sum::<f32>().sqrt();
    if reach > 0.0 {
        let (farthest_bone, bone_scale) = bone_envelope(rig);
        let largest_axis = rig.axis_scale.iter().fold(1.0_f32, |a, s| a.max(s.abs()));
        let scale = assets::SkinGeometryBounds::culling_scale(
            rig.scale * actor.render_scale() * largest_axis,
        );
        // Every attachment starts at a bone, so this holds however the player is posed.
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

/// The farthest bone from the feet, in unscaled blocks, and the largest bone scale of either tick.
fn bone_envelope(rig: &actor_animation::ActorRigSnapshot<'_>) -> (f32, f32) {
    rig.previous
        .iter()
        .chain(rig.current)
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
