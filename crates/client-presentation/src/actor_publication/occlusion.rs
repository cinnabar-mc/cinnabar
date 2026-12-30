//! Bounds and preparation counters for terrain-culled actor bodies.

use crate::presentation::{
    actors::{ActorPresentationBatch, PlacedBounds},
    equipment::{EquipmentRuntime, RemoteEquipment},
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
    pub equipment: Option<&'a mut EquipmentRuntime>,
    pub remote: &'a mut RemoteEquipment,
    pub accessories: f32,
    pub java_mode: bool,
}

impl Attachments<'_> {
    /// Returns the dense dressing slot and maximum reach from the carrying bone. The stack
    /// owner already checked live hook membership while validating this frame's equipment.
    pub(super) fn reach(
        self,
        stream: &WorldStream,
        rig: &actor_animation::ActorRigSnapshot<'_>,
        actor: &client_world::ActorSnapshot,
    ) -> (usize, f32) {
        let (slot, worn, layers, cast) = self.remote.resolve_actor(stream, actor);
        if cast {
            return (slot, f32::INFINITY);
        }
        worn.java = (self.java_mode && matches!(actor.kind, protocol::ActorKind::Player { .. }))
            .then(Default::default);
        let reach = match self.equipment {
            Some(runtime) if !worn.is_empty() => layers.reach(runtime, worn, rig, self.accessories),
            _ => self.accessories,
        };
        (slot, reach)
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

/// Only measured equipment can extend a mob's frustum bounds beyond its body.
pub(super) fn mob_equipment_in_view(
    rig: &actor_animation::ActorRigSnapshot<'_>,
    actor: &client_world::ActorSnapshot,
    partial_tick: f32,
    view: render_model::ActorCullView,
    reach: f32,
    envelopes: &mut BoneEnvelopes,
) -> bool {
    if !reach.is_finite() || reach <= 0.0 {
        return false;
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
    (stream, actor): (&WorldStream, &client_world::ActorSnapshot),
    rig: &actor_animation::ActorRigSnapshot<'_>,
    partial_tick: f32,
    bounds: PlacedBounds,
    reach: f32,
    envelopes: &mut BoneEnvelopes,
) -> ([f32; 3], [f32; 3]) {
    let PlacedBounds {
        feet,
        scale,
        low,
        high,
    } = bounds;
    if !rig.scale.is_finite()
        || rig.scale <= 0.0
        || low.iter().chain(&high).any(|v| !v.is_finite())
        || rig.axis_scale.iter().any(|s| !s.is_finite())
    {
        return ([f32::NAN; 3], [f32::NAN; 3]);
    }
    // A sphere about the feet contains the authored box under yaw and death tilt.
    let extent: [f32; 3] =
        std::array::from_fn(|a| (low[a] - feet[a]).abs().max((high[a] - feet[a]).abs()));
    let mut radius = extent.iter().map(|v| v * v).sum::<f32>().sqrt();
    if reach > 0.0 {
        let (farthest_bone, bone_scale) = envelopes.of(rig);
        let scale = assets::SkinGeometryBounds::culling_scale(scale);
        // Every attachment starts at a bone, so this holds however the actor is posed.
        radius = radius.max(farthest_bone * scale) + reach * bone_scale * scale;
    }
    let low = feet.map(|v| v - radius);
    let high = feet.map(|v| v + radius);
    // Riding can only suppress or shrink the caster. If even the full volume fits,
    // mount visibility, health and submersion cannot change the union.
    if actor.entity_fact.shadow_drop == 0.0 {
        let shadow = render_model::EntityShadow {
            feet,
            radius: actor.shadow_radius(false),
        };
        let (min, max) = shadow.bounds();
        if (0..3).all(|a| low[a] <= min[a] && max[a] <= high[a]) {
            return (low, high);
        }
    }
    stream
        .authority()
        .actor_shadow_caster(actor, partial_tick)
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

/// Frames a remembered measurement outlives its last use, so departed actors release theirs.
const RETENTION_FRAMES: u64 = 4;

/// Remote actors that the last terrain proof left visible, so frames between ticks skip it.
///
/// Reuse can only draw an actor that terrain has covered since, never hide one, so an entry needs
/// no terrain revision, and a proof that ran out of probes counts as visible too. Hidden actors
/// are proven again every frame: mining a block or moving within one can uncover them, and
/// neither has to change the chunk connectivity.
#[derive(Default)]
pub(super) struct ClearSights {
    entries: bevy::platform::collections::HashMap<u64, ClearSight>,
    /// The block holding the eye every entry was proven from.
    eye: Option<[i32; 3]>,
    frame: u64,
}

/// The block holding `position`.
fn block(position: [f32; 3]) -> [i32; 3] {
    position.map(|axis| axis.floor() as i32)
}

/// When an actor was proven visible: its rig's tick, and the block holding its feet.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct SightKey {
    poses: actor_animation::PresentationRevision,
    feet: [i32; 3],
}

struct ClearSight {
    key: SightKey,
    frame: u64,
}

impl SightKey {
    /// Only tracked rigs have a revision that distinguishes their ticks.
    pub(super) fn new(rig: &actor_animation::ActorRigSnapshot<'_>, feet: [f32; 3]) -> Option<Self> {
        (rig.presentation_revision != Default::default()).then(|| Self {
            poses: rig.presentation_revision,
            feet: block(feet),
        })
    }
}

impl ClearSights {
    /// Starts a frame, releasing actors no recent frame tested, or all of them once the eye
    /// enters another block, so returning to a block proves each actor again.
    pub(super) fn begin_frame(&mut self, view: Option<render_model::ActorCullView>) {
        self.frame += 1;
        let eye = view.map(|view| block(view.camera_position.to_array()));
        if std::mem::replace(&mut self.eye, eye) != eye {
            self.entries.clear();
        }
        let oldest = self.frame.saturating_sub(RETENTION_FRAMES);
        self.entries.retain(|_, entry| entry.frame >= oldest);
    }

    /// Whether `prove` hides the actor, asked only when `key` has no visible verdict yet.
    pub(super) fn hides(
        &mut self,
        runtime_id: u64,
        key: Option<SightKey>,
        prove: impl FnOnce() -> bool,
    ) -> bool {
        let Some(key) = key else {
            return prove();
        };
        let frame = self.frame;
        if let Some(entry) = self.entries.get_mut(&runtime_id)
            && entry.key == key
        {
            entry.frame = frame;
            return false;
        }
        let hidden = prove();
        if !hidden {
            self.entries.insert(runtime_id, ClearSight { key, frame });
        }
        hidden
    }
}

/// Each measured rig's [`bone_envelope`] by runtime id, kept while its tick poses are unchanged.
/// It holds only the pose's own extent, never whether terrain hides the body.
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
        let oldest = self.frame.saturating_sub(RETENTION_FRAMES);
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
