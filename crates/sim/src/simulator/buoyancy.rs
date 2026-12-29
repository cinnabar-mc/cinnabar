//! How boats and mounts float: a push toward the surface that follows a wave.

use crate::{BlockPhysicsFlags, CollisionQuery, CollisionWorld, WorldQueryError};

/// Float strength of a fully submerged body.
const BASE_BUOYANCY: f32 = 1.0;

/// Whether a body floats on or must resurface through the liquid it sits in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FloatDecision {
    pub can_float: bool,
    pub resurface: bool,
}

/// The shape of the wave a floating body follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Wave {
    /// The low waves boats ride.
    Rolling,
    /// The slow, deep bobbing of a swimming mount.
    Bobbing,
}

impl Wave {
    /// How far the wave pulls the body under at `timer`.
    pub(super) fn height(self, timer: f64) -> f32 {
        let (phase, rise, amplitude) = match self {
            Self::Rolling => (timer, 1.0, 0.035),
            Self::Bobbing => (timer * f64::from(std::f32::consts::PI * 0.1), 1.2, 0.5),
        };
        (phase.sin() as f32 + rise) * amplitude
    }
}

/// Floating needs liquid at the body's position with open air above; resurfacing needs liquid
/// both there and above. Only mounts float on lava.
pub(super) fn float_test(
    world: &impl CollisionWorld,
    position: [f32; 3],
    lava: bool,
) -> Result<CollisionQuery<FloatDecision>, WorldQueryError> {
    let block = position.map(|axis| axis.floor() as i32);
    let here = world.block_physics(block)?;
    let above = world.block_physics([block[0], block[1] + 1, block[2]])?;
    let identity = here.identity.merge(&above.identity)?;
    let liquid = |facts: &crate::BlockPhysicsFacts| {
        facts.flags.contains(BlockPhysicsFlags::WATER)
            || (lava && facts.flags.contains(BlockPhysicsFlags::LAVA))
    };
    let in_liquid = liquid(here.primary());
    let liquid_above = liquid(above.primary());
    let below_surface = position[1] < crate::fluid::liquid_surface_y(*here.primary(), block[1]);
    Ok(CollisionQuery {
        value: FloatDecision {
            can_float: in_liquid && !liquid_above && below_surface,
            resurface: in_liquid && liquid_above,
        },
        identity,
    })
}

/// The vertical velocity left by the push toward the surface, for a body at height `y` whose
/// wave pulls it `wave` under.
pub(super) fn push(velocity: f32, y: f32, float: FloatDecision, wave: f32) -> f32 {
    let (submersion, wave) = if float.can_float {
        let submersion = ((BASE_BUOYANCY - (y - y.floor())) * 0.9 + 0.1).clamp(0.0, 1.0);
        if submersion == 0.0 {
            return velocity;
        }
        (submersion, wave)
    } else if float.resurface {
        (1.0, 0.0)
    } else {
        return velocity;
    };
    let target = (submersion - wave - 0.1) * 0.15;
    target.min(velocity * 0.7 + 0.05)
}
