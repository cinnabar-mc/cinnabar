//! Item use reads numerical admissions; identifiers are resolved by the world owner.

use assets::item_use::ItemUseKind;
use assets::item_use::ItemUseRequirement as Needs;
use client_world::ResolvedUseCooldown as Cooldown;
use client_world::{EffectiveItemUse, ShooterUse};

/// The unloaded use retained even while a crossbow's current action is instant.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CrossbowUse {
    pub shooter: Option<ShooterUse>,
    pub max_ticks: u32,
    pub slowdown: f64,
    pub cooldown: Option<Cooldown>,
}

/// Action facts copied from the admitted item definition into one gameplay frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AirUse {
    Hold {
        shooter: Option<ShooterUse>,
        max_ticks: u32,
        needs: Needs,
        slowdown: f64,
        cooldown: Option<Cooldown>,
    },
    Throw {
        cooldown: Option<Cooldown>,
    },
    /// A use transaction that only starts the local arm swing.
    Swing,
    /// A gliding rocket swings without starting a held use or consuming a stack locally.
    GlideRocket,
    /// A use left to the server, with nothing predicted beyond its held repeat.
    ServerRepeat {
        shooter: Option<ShooterUse>,
        cooldown: Option<Cooldown>,
    },
    Instant {
        unloaded: CrossbowUse,
    },
}

/// A held draw either loads the stack for later or fires on release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Draw {
    Load(u32),
    Fire(u32),
    FireWithoutAmmo(u32),
}

impl Draw {
    /// Loading requires a full draw. Direct shots require at least one tenth power.
    pub(super) fn ready(self, elapsed: u64, has_projectile: bool) -> bool {
        match self {
            Self::Load(ticks) => has_projectile && elapsed >= u64::from(ticks),
            Self::Fire(_) if !has_projectile => false,
            Self::Fire(ticks) | Self::FireWithoutAmmo(ticks) => {
                let fraction = elapsed as f32 / ticks as f32;
                fraction * (2.0 + fraction) / 3.0 >= 0.1
            }
        }
    }
}

impl AirUse {
    /// Returns the component rules on both sides of a charge prediction.
    pub(super) const fn shooter(self) -> Option<ShooterUse> {
        match self {
            Self::Hold { shooter, .. } | Self::ServerRepeat { shooter, .. } => shooter,
            Self::Instant { unloaded } => unloaded.shooter,
            _ => None,
        }
    }

    /// Component draws have their own threshold. Native crossbows load at depletion.
    pub(super) fn draw(self) -> Option<Draw> {
        match self {
            Self::Hold {
                max_ticks,
                needs: Needs::ArrowOrOffhandRocket,
                shooter,
                ..
            } => Some(Draw::Load(shooter.map_or(max_ticks, |s| s.draw_ticks))),
            Self::Hold {
                needs: Needs::Arrow,
                shooter: Some(shooter),
                ..
            } if shooter.draw_ticks > 0 => Some(Draw::Fire(shooter.draw_ticks)),
            Self::Hold {
                needs: Needs::Nothing,
                shooter: Some(shooter),
                ..
            } if shooter.draw_ticks > 0 => Some(Draw::FireWithoutAmmo(shooter.draw_ticks)),
            _ => None,
        }
    }

    /// Attack clocks start only when the component accepts a release.
    pub(super) fn release_cooldown(self) -> Option<Cooldown> {
        self.shooter()?
            .cooldown_on_release
            .then(|| self.cooldown())
            .flatten()
    }

    /// Returns the admitted category timer independently from charge state.
    pub const fn cooldown(self) -> Option<Cooldown> {
        match self {
            Self::Swing | Self::GlideRocket => None,
            Self::Throw { cooldown }
            | Self::ServerRepeat { cooldown, .. }
            | Self::Hold { cooldown, .. } => cooldown,
            Self::Instant { unloaded } => unloaded.cooldown,
        }
    }
    /// Crossbow and swing-only actions consume fresh presses; other admitted actions may repeat.
    pub const fn repeats_while_held(self) -> bool {
        !matches!(
            self,
            Self::Instant { .. }
                | Self::Swing
                | Self::Hold {
                    needs: Needs::ArrowOrOffhandRocket,
                    ..
                }
        )
    }
    /// Selects the predicted crossbow charge state while preserving all definition facts.
    pub const fn with_crossbow_charge(self, charged: bool) -> Self {
        let unloaded = match self {
            Self::Instant { unloaded } => unloaded,
            Self::Hold {
                shooter,
                max_ticks,
                needs: Needs::ArrowOrOffhandRocket,
                slowdown,
                cooldown,
            } => CrossbowUse {
                shooter,
                max_ticks,
                slowdown,
                cooldown,
            },
            _ => return self,
        };
        if charged {
            Self::Instant { unloaded }
        } else {
            Self::Hold {
                shooter: unloaded.shooter,
                max_ticks: unloaded.max_ticks,
                needs: Needs::ArrowOrOffhandRocket,
                slowdown: unloaded.slowdown,
                cooldown: unloaded.cooldown,
            }
        }
    }
}

/// Applies only stack-sensitive charge facts to an already resolved item definition.
pub fn classify(profile: EffectiveItemUse, charged: bool, quick_charge: u8) -> Option<AirUse> {
    match profile.kind.unwrap_or(ItemUseKind::None) {
        ItemUseKind::None => profile.server_repeat.then_some(AirUse::ServerRepeat {
            shooter: profile.shooter,
            cooldown: profile.cooldown,
        }),
        ItemUseKind::Swing => Some(AirUse::Swing),
        ItemUseKind::Throw => Some(AirUse::Throw {
            cooldown: profile.cooldown,
        }),
        ItemUseKind::GlideRocket => Some(AirUse::GlideRocket),
        ItemUseKind::Hold | ItemUseKind::Crossbow => {
            let mut max_ticks = profile.ticks?;
            let mut shooter = profile.shooter;
            if profile.kind == Some(ItemUseKind::Crossbow) {
                max_ticks = max_ticks
                    .saturating_sub(
                        u32::from(quick_charge) * assets::item_use::QUICK_CHARGE_TICKS_PER_LEVEL,
                    )
                    .max(1);
                if quick_charge > 0
                    && let Some(shooter) = &mut shooter
                {
                    shooter.draw_ticks = shooter.draw_ticks.min(max_ticks);
                }
            }
            let action = AirUse::Hold {
                shooter,
                max_ticks,
                needs: profile.requirement,
                slowdown: profile.movement,
                cooldown: profile.cooldown,
            };
            Some(if profile.kind == Some(ItemUseKind::Crossbow) {
                action.with_crossbow_charge(charged)
            } else {
                action
            })
        }
    }
}
