//! Where a rig's model sits relative to its actor. Each actor class has one model frame and
//! sampled placements carry it, so early admission, culling, effect locators and light all
//! read the same model-to-world transform and actor position.

use assets::SkinGeometryBounds;
use client_world::ActorSnapshot;
use glam::Vec3;

use super::{
    ActorRigSnapshot, TickPresentation, boat_hurt_tilted, death_tilted, glide_rotation,
    glide_tilted, interpolated_position, lerp_degrees, scaled_axes, spin_rotation, thrown_trident,
};

/// How an actor class places its model.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModelFrame {
    /// Stands on the actor's feet turned by body yaw; authored visible bounds stay upright.
    #[default]
    Upright,
    /// Turns freely about the actor's position by its flight rotation, as vanilla's native
    /// thrown-trident renderer places it.
    ThrownTrident,
}

impl ModelFrame {
    /// The frame `actor`'s class places its model in.
    pub fn of(actor: &ActorSnapshot) -> Self {
        if thrown_trident::is_thrown_trident(actor) {
            Self::ThrownTrident
        } else {
            Self::Upright
        }
    }

    /// Upright rigs rotate about the feet except boats, which rock about a raised pivot.
    pub(crate) fn turns_about_feet(self, actor: &ActorSnapshot) -> bool {
        self == Self::Upright
            && actor.entity_fact.native_class != assets::facts::entity::NativeEntityClass::Boat
    }

    /// World-from-model rows at the interpolated `position`, body `yaw` and `scale`, before
    /// authored axis scales and tilts. `axis_scale_y` is the authored Y axis scale those later
    /// apply, which a frame turning about a raised pivot must offset its origin by.
    pub(super) fn world_from_model(
        self,
        actor: &ActorSnapshot,
        alpha: f32,
        position: [f32; 3],
        yaw: f32,
        scale: f32,
        axis_scale_y: f32,
    ) -> [[f32; 4]; 3] {
        match self {
            Self::Upright => super::rig_world_from_actor(position, yaw, scale),
            Self::ThrownTrident => {
                thrown_trident::world_from_actor(actor, alpha, position, scale, axis_scale_y)
            }
        }
    }

    /// The actor's position in model space: the point a placed model maps onto it.
    fn model_anchor(self) -> Vec3 {
        match self {
            Self::Upright => Vec3::ZERO,
            Self::ThrownTrident => thrown_trident::native_pivot(),
        }
    }

    /// The actor position that `world_from_model`, as this frame placed it, maps the model
    /// anchor to.
    pub fn actor_position(self, world_from_model: &[[f32; 4]; 3]) -> [f32; 3] {
        let anchor = self.model_anchor();
        world_from_model
            .map(|row| row[0] * anchor.x + row[1] * anchor.y + row[2] * anchor.z + row[3])
    }

    /// Authored model `bounds` as the upright culling box placed at the model origin and
    /// grown by the model's largest axis scale: unchanged for an upright model, and a cube
    /// holding them in any rotation for a freely turning one.
    pub fn culling_bounds(self, bounds: SkinGeometryBounds) -> SkinGeometryBounds {
        match self {
            Self::Upright => bounds,
            Self::ThrownTrident => thrown_trident::rotation_invariant(bounds),
        }
    }
}

/// A sampled rig placement.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RigPlacement {
    /// The model-to-world rows the renderer draws with.
    pub world_from_model: [[f32; 4]; 3],
    /// The actor's interpolated world position, which anchors unlocated effects and light.
    pub position: [f32; 3],
    /// Body yaw used by the world transform, before axis scaling and tilts.
    pub yaw: f32,
    pub frame: ModelFrame,
}

impl RigPlacement {
    /// The model origin, where culling places the frame's culling bounds.
    pub fn model_origin(&self) -> [f32; 3] {
        self.world_from_model.map(|row| row[3])
    }
}

/// Absolute rigs turn in their bones. Predicted vehicles already have a frame yaw.
fn fixed_yaw(rig: &ActorRigSnapshot<'_>, actor: &ActorSnapshot) -> Option<f32> {
    if rig.placement_frame.placement() == Some(assets::placement::ActorYawFrame::Absolute) {
        Some(0.0)
    } else {
        actor.status.predicted_render_yaw
    }
}

/// The angle used by both an upright basis and a live placement.
pub(crate) fn sampled_yaw(rig: &ActorRigSnapshot<'_>, actor: &ActorSnapshot, alpha: f32) -> f32 {
    fixed_yaw(rig, actor)
        .unwrap_or_else(|| lerp_degrees(rig.previous_body_yaw, rig.body_yaw, alpha))
}

/// Per-fraction translation and signed rotation of an upright rig.
pub(crate) fn placement_rate(
    rig: &ActorRigSnapshot<'_>,
    actor: &ActorSnapshot,
) -> Option<[f32; 4]> {
    let from = actor.interpolated_position(0.0)?.into_inner();
    let to = actor.interpolated_position(1.0)?.into_inner();
    let [x, y, z] = std::array::from_fn(|i| to[i] - from[i]);
    // Use lerp_degrees' signed arc directly. A rounded midpoint can erase a small turn.
    let yaw = match fixed_yaw(rig, actor) {
        Some(angle) if !angle.is_finite() => return None,
        Some(_) => 0.0,
        None => super::wrap_degrees(rig.body_yaw - rig.previous_body_yaw).to_radians(),
    };
    let rate = [x, y, z, yaw];
    if !rate.iter().all(|v| v.is_finite()) {
        return None;
    }

    Some(rate)
}

/// Bit identities preserve signed zero on mirrored axes.
pub(super) fn basis_key(yaw: f32, scale: f32, [x, y, z]: [f32; 3]) -> [u32; 5] {
    [yaw, scale, x, y, z].map(f32::to_bits)
}

/// Reuses only the basis. Feet, movement revisions, and animated tilts remain live.
pub(super) fn place_model(
    rig: &ActorRigSnapshot<'_>,
    actor: &ActorSnapshot,
    alpha: f32,
    authored: [f32; 4],
    tick: Option<&TickPresentation>,
) -> Option<RigPlacement> {
    let alpha = alpha.clamp(0.0, 1.0);
    let position = interpolated_position(actor, alpha)?;
    let yaw = sampled_yaw(rig, actor, alpha);
    let scale = authored[0] * actor.render_scale();
    if !yaw.is_finite()
        || !scale.is_finite()
        || scale <= 0.0
        || authored.iter().any(|x| !x.is_finite())
    {
        return None;
    }
    let frame = ModelFrame::of(actor);
    let axes = [authored[1], authored[2], authored[3]];
    let basis = if let Some(tick) = tick
        && frame.turns_about_feet(actor)
        && tick.basis == Some(basis_key(yaw, scale, axes))
    {
        let mut rows = tick.presentation.submission.world_from_actor;
        for (row, coordinate) in rows.iter_mut().zip(position) {
            row[3] = coordinate;
        }
        rows
    } else {
        scaled_axes(
            boat_hurt_tilted(
                frame.world_from_model(actor, alpha, position, yaw, scale, authored[2]),
                actor,
                alpha,
            ),
            axes,
        )
    };
    let world_from_model = glide_tilted(
        death_tilted(basis, actor.death_rotation_progress(alpha)),
        spin_rotation(actor, alpha).or_else(|| glide_rotation(actor, alpha)),
    );
    Some(RigPlacement {
        world_from_model,
        position,
        yaw,
        frame,
    })
}
