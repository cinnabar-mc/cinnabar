use assets::facts::entity::NativeEntityClass;
use assets::{MolangQuery as Q, MolangQueryHandler};
use protocol_ids::{ActorDataKey, ActorFlag};
use {
    super::{evaluation::MolangValue, *},
    simulation_clock::TICK_DURATION as ACTOR_TICK_DURATION,
};

mod item_use;
mod level;
pub(super) use item_use::main_hand_elapsed_ticks;
pub(super) mod potion;
pub(super) mod tint;
pub(super) mod wolf;

#[cfg(test)]
mod facts_tests;
#[cfg(test)]
mod item_use_tests;

#[cfg(test)]
mod player_tests;

#[cfg(test)]
mod fish_tests;
#[cfg(test)]
mod level_tests;
#[cfg(test)]
mod manifest_tests;
#[cfg(test)]
mod pack_query_tests;
#[cfg(test)]
mod potion_tests;
#[cfg(test)]
mod tropical_fish_tests;

// Head-over-body yaw bound for look-at queries; needs independent measurement.
const TARGET_YAW_LIMIT: f32 = 85.0;

/// Actor state one query reads.
#[derive(Clone, Copy)]
pub(super) struct QueryInputs<'a> {
    pub(super) actor: &'a dyn AnimatedActor,
    pub(super) input: &'a ActorTickInput,
    pub(super) context: &'a ActorTickContext,
    pub(super) anim_tick: u64,
    pub(super) anim_time: Option<f32>,
    pub(super) swell_amount: Option<f32>,
    pub(super) life_tick: u64,
    /// Whether all and any animations of the controller state being left have finished.
    pub(super) finished: (bool, bool),
    /// Seconds since the controller state being evaluated was entered.
    pub(super) state_time: f32,
    /// Pivots that replace the posed skeleton's.
    pub(super) rest_pivots: Option<&'a super::rest_pivots::RestPivots>,
    pub(super) bones: &'a [RuntimeBone],
    pub(super) bone_names: &'a [Box<str>],
}

/// The part of a tick context replaced by a presentation sample.
#[derive(Clone, Copy)]
pub(super) struct FrameInputs {
    pub(super) alpha: f32,
    pub(super) camera_rotation: [f32; 2],
    pub(super) camera_position: [f32; 3],
}

impl From<&ActorTickContext> for FrameInputs {
    fn from(context: &ActorTickContext) -> Self {
        Self {
            alpha: context.frame_alpha,
            camera_rotation: context.camera_rotation,
            camera_position: context.camera_position,
        }
    }
}

/// Reads one query from retained actor state; a listed query the client has no data for
/// reads its idle value (0.0, or `''` for names).
pub(super) fn query(
    evaluator: &QueryInputs<'_>,
    name: Q,
    arguments: &[MolangValue],
) -> MolangValue {
    query_at(evaluator, name, arguments, evaluator.context.into())
}

/// Evaluates against a borrowed tick and the camera and time of this sample.
pub(super) fn query_at(
    evaluator: &QueryInputs<'_>,
    name: Q,
    arguments: &[MolangValue],
    frame: FrameInputs,
) -> MolangValue {
    let text = |value: Option<&str>| {
        MolangValue::String(match value.filter(|value| !value.is_empty()) {
            Some(value) => Arc::from(value),
            None => empty_text(),
        })
    };
    match name {
        Q::IsSpectator => {
            MolangValue::Number(truth(is_spectator(evaluator.actor, evaluator.context)))
        }
        Q::GetEquippedItemName => {
            text(hand_item(evaluator.context, arguments.first()).map(item_name))
        }
        Q::GetName => text(Some(display_name(evaluator.actor))),
        Q::OwnerIdentifier => MolangValue::String(match evaluator.context.attachable {
            Some(_) => Arc::clone(owner_identifier(evaluator.actor)),
            None => empty_text(),
        }),
        // Native query requires a string argument; unknown names pass through.
        Q::ItemSlotToBoneName => text(evaluator.context.attachable.and_then(|_| {
            let Some(MolangValue::String(slot)) = arguments.first() else {
                return None;
            };
            Some(super::attachable::slot_bone_name(slot))
        })),
        Q::Property => property(evaluator, arguments.first()),
        Q::HasProperty => MolangValue::Number(truth(match arguments {
            [MolangValue::String(name)] => {
                evaluator
                    .context
                    .properties
                    .as_deref()
                    .is_some_and(|definitions| {
                        definitions
                            .iter()
                            .any(|definition| definition.name == *name)
                    })
            }
            _ => false,
        })),
        Q::GetRootLocatorOffset => MolangValue::Number(root_locator_offset(evaluator, arguments)),
        Q::GetDefaultBonePivot => MolangValue::Number(default_bone_pivot(evaluator, arguments)),
        _ => MolangValue::Number(number(evaluator, name, arguments, frame)),
    }
}

/// The actor's synced name tag, empty when it has none.
fn display_name(actor: &dyn AnimatedActor) -> &str {
    match actor.metadata().get(&ActorDataKey::Name.wire_value()) {
        Some(ActorMetadataValue::String(name)) => name.as_ref(),
        _ => "",
    }
}

/// Shares the exact identifier used by attachable conditions and their cache.
pub(super) fn owner_identifier(actor: &dyn AnimatedActor) -> &Arc<str> {
    static PLAYER: std::sync::LazyLock<Arc<str>> =
        std::sync::LazyLock::new(|| Arc::from(assets::facts::VanillaEntity::Player.identifier()));
    match actor.kind() {
        ActorKind::Player { .. } => &PLAYER,
        ActorKind::Entity { identifier } => identifier,
    }
}

/// The invulnerability timer accepted by the Wither's animation queries.
pub fn wither_invulnerable_ticks(actor: &dyn AnimatedActor) -> f32 {
    metadata_number(actor, ActorDataKey::InvulnerableTicks.wire_value()).unwrap_or_default()
}

/// Whether the Wither shows its armor and shield particles.
pub fn wither_shield_powered(actor: &dyn AnimatedActor) -> bool {
    actor.entity_fact().is_wither()
        && !matches!(
            actor.metadata().get(&ActorDataKey::AerialAttack.wire_value()),
            Some(ActorMetadataValue::Short(value)) if *value != 0
        )
}

fn has_owner(actor: &dyn AnimatedActor) -> bool {
    matches!(
        actor.metadata().get(&ActorDataKey::Owner.wire_value()),
        Some(ActorMetadataValue::Long(owner)) if *owner != -1
    )
}

/// The idle `''` every string query without a value shares instead of allocating.
fn empty_text() -> Arc<str> {
    static EMPTY: std::sync::LazyLock<Arc<str>> = std::sync::LazyLock::new(|| Arc::from(""));
    Arc::clone(&EMPTY)
}

/// The actor's synced property by name: enums read as their value name, everything else as its
/// stored number; an unsynced or unknown property reads 0.
fn property(evaluator: &QueryInputs<'_>, name: Option<&MolangValue>) -> MolangValue {
    let (actor, context) = (evaluator.actor, evaluator.context);
    let Some(MolangValue::String(name)) = name else {
        return MolangValue::Number(0.0);
    };
    let found = context.properties.as_deref().and_then(|definitions| {
        definitions
            .iter()
            .position(|definition| definition.name == *name)
            .map(|index| (index as u32, &definitions[index].kind))
    });
    let Some((index, kind)) = found else {
        return MolangValue::Number(0.0);
    };
    if let Some(value) = actor.float_properties().get(&index) {
        return MolangValue::Number(*value);
    }
    // Before the server sets it, an actor reads the pack-declared default (0 without one).
    let default = context
        .properties
        .as_deref()
        .map_or(0.0, |definitions| definitions[index as usize].default);
    let value = actor
        .int_properties()
        .get(&index)
        .copied()
        .unwrap_or(default as i32);
    match kind {
        PropertyKind::Enum(values) => usize::try_from(value)
            .ok()
            .and_then(|index| values.get(index))
            .map_or(MolangValue::Number(0.0), |name| {
                MolangValue::String(Arc::clone(name))
            }),
        PropertyKind::Number if !actor.int_properties().contains_key(&index) => {
            MolangValue::Number(default)
        }
        PropertyKind::Number => MolangValue::Number(value as f32),
    }
}

/// Reads an axis of a named locator relative to its bone on the root animation component.
fn root_locator_offset(inputs: &QueryInputs<'_>, arguments: &[MolangValue]) -> f32 {
    let [MolangValue::String(name), axis] = arguments else {
        return 0.0;
    };
    let axis = match axis {
        MolangValue::Number(value) if (0.0..3.0).contains(&value.trunc()) => *value as usize,
        MolangValue::String(axis) => match axis.as_ref() {
            "x" => 0,
            "y" => 1,
            "z" => 2,
            _ => return 0.0,
        },
        _ => return 0.0,
    };
    let locators = if inputs.context.attachable.is_some() {
        inputs.context.owner_locators.as_deref()
    } else {
        inputs
            .rest_pivots
            .and_then(|pivots| pivots.locators.as_deref())
    };
    locators
        .and_then(|locators| locators.offset(name, axis))
        .unwrap_or_default()
}

/// A bone's rest pivot on one axis in authored pixels; 0 for an unknown bone or axis.
fn default_bone_pivot(evaluator: &QueryInputs<'_>, arguments: &[MolangValue]) -> f32 {
    let (Some(MolangValue::String(name)), Some(axis)) = (arguments.first(), arguments.get(1))
    else {
        return 0.0;
    };
    let posed = || {
        let index = evaluator
            .bone_names
            .iter()
            .position(|candidate| candidate.eq_ignore_ascii_case(name))?;
        evaluator.bones.get(index).map(|bone| bone.pivot)
    };
    let Some(pivot) = evaluator
        .rest_pivots
        .and_then(|rest| rest.pivot(name))
        .or_else(posed)
    else {
        return 0.0;
    };
    // Rig pivots mirror authored X.
    match axis.number() as i32 {
        0 => -pivot[0],
        1 => pivot[1],
        2 => pivot[2],
        _ => 0.0,
    }
}

fn number(
    evaluator: &QueryInputs<'_>,
    name: Q,
    arguments: &[MolangValue],
    frame: FrameInputs,
) -> f32 {
    let (actor, input, context) = (evaluator.actor, evaluator.input, evaluator.context);
    if name == Q::AnimTime
        && let Some(time) = evaluator.anim_time
    {
        return time;
    }
    if let Some(attachable) = context.attachable {
        match name {
            Q::FrameAlpha => return attachable.frame_alpha,
            Q::GetAnimationFrame => return attachable.animation_frame as f32,
            Q::MainHandItemUseDuration => return item_use::remaining_ticks(evaluator),
            Q::ItemRemainingUseDuration => {
                return item_use::remaining(evaluator, arguments);
            }
            Q::MainHandItemMaxDuration => return attachable.max_use_ticks as f32,
            Q::IsUsingItem => return truth(attachable.use_elapsed_ticks.is_some()),
            Q::AnimTime => return (evaluator.anim_tick as f32 + attachable.frame_alpha) * 0.05,
            Q::LifeTime => {
                return (attachable.owner_life_tick as f32 + attachable.frame_alpha) * 0.05;
            }
            _ => {}
        }
    }
    let argument = |index: usize| arguments.get(index).map(MolangValue::number);
    if name == Q::IsInUi && evaluator.context.is_in_ui {
        return 1.0;
    }
    if name == Q::IsGrazing && actor.is_horse() {
        return truth(super::horse::is_grazing(actor));
    }
    if name == Q::SwellingDir && actor.is_creeper() {
        return actor.creeper_swelling_direction();
    }
    if let MolangQueryHandler::Flag(bit) = name.descriptor().handler {
        return truth(actor_flag(actor, bit));
    }
    if name == Q::Variant
        && let Some(variant) = potion::variant(actor)
    {
        return variant;
    }
    match name.descriptor().handler {
        // An actor with no limited life syncs a negative span, which reads as zero.
        MolangQueryHandler::IntegerMetadata(key) if name == Q::LifeSpan => {
            return metadata_number(actor, key).unwrap_or(0.0).max(0.0);
        }
        MolangQueryHandler::IntegerMetadata(key) => {
            return metadata_number(actor, key).unwrap_or(0.0);
        }
        MolangQueryHandler::FloatMetadata { key, idle } => {
            return metadata_number(actor, key).unwrap_or(idle);
        }
        MolangQueryHandler::Unimplemented => return 0.0,
        _ => {}
    }
    match name {
        Q::ApproxEq => {
            let Some((first, rest)) = arguments.split_first().filter(|(_, rest)| !rest.is_empty())
            else {
                return 0.0;
            };
            truth(
                rest.iter()
                    .all(|argument| first.number() == argument.number()),
            )
        }
        Q::IsLocalPlayer => truth(context.is_local_player),
        Q::IsOnFire => truth(actor.is_on_fire()),
        Q::OnFireTime => actor.on_fire_time().unwrap_or(0) as f32,
        Q::FrameAlpha => frame.alpha,
        Q::AnimTime => evaluator.anim_tick as f32 * ACTOR_TICK_DURATION.as_secs_f32(),
        Q::LifeTime => {
            (evaluator.life_tick as f32 + frame.alpha) * ACTOR_TICK_DURATION.as_secs_f32()
        }
        Q::DeltaTime => delta_time(context),
        Q::ModifiedDistanceMoved => input.distance_moved,
        Q::ModifiedMoveSpeed => input.move_speed,
        Q::WalkDistance => input.walk_distance,
        Q::GroundSpeed => input.velocity[0].hypot(input.velocity[2]),
        Q::VerticalSpeed => input.velocity[1],
        Q::WingFlapPosition => actor.dragon_flap_phase().unwrap_or(0.0),
        Q::PositionDelta => argument(0)
            .filter(|axis| (0.0..3.0).contains(axis))
            .map_or(0.0, |axis| input.position_delta[axis as usize]),
        Q::MovementDirection => {
            let length = input
                .position_delta
                .iter()
                .map(|axis| axis * axis)
                .sum::<f32>();
            argument(0)
                .filter(|axis| (0.0..3.0).contains(axis) && length > 0.0)
                .map_or(0.0, |axis| {
                    input.position_delta[axis as usize] / length.sqrt()
                })
        }
        // Degrees; billboards turn to face the view, sampled at the last camera feed.
        Q::CameraRotation => argument(0).map_or(0.0, |axis| match axis as i32 {
            0 => frame.camera_rotation[0],
            1 => frame.camera_rotation[1],
            _ => 0.0,
        }),
        Q::RelativeBlockHasAnyTag => {
            if arguments.len() < 4 {
                return 0.0;
            }
            let Some(blocks) = context
                .block_tags
                .as_ref()
                .and_then(std::sync::Weak::upgrade)
            else {
                return 0.0;
            };
            let position = native_position(actor, input);
            let block = std::array::from_fn(|axis| {
                (position[axis].floor() as i32).wrapping_add(arguments[axis].number() as i32)
            });
            truth(
                arguments[3..]
                    .iter()
                    .map_while(|value| match value {
                        MolangValue::String(tag) => Some(tag.as_ref()),
                        _ => None,
                    })
                    .any(|tag| blocks.has_tag(block, tag)),
            )
        }
        Q::Position if arguments.len() == 1 => {
            let position = native_position(actor, input);
            argument(0)
                .filter(|axis| axis.is_finite())
                .map_or(0.0, |axis| match axis as i32 {
                    0 => position[0],
                    1 => position[1],
                    2 => position[2],
                    _ => 0.0,
                })
        }
        Q::Position => 0.0,
        Q::RotationToCamera => argument(0).map_or(0.0, |axis| {
            rotation_to_camera(native_position(actor, input), frame.camera_position, axis)
        }),
        Q::DistanceFromCamera => {
            distance_from_camera(native_position(actor, input), frame.camera_position)
        }
        Q::CameraDistanceRangeLerp => match arguments {
            [start, end] => camera_distance_range_lerp(
                distance_from_camera(native_position(actor, input), frame.camera_position),
                start.number(),
                end.number(),
            ),
            _ => 0.0,
        },
        Q::TextureFrameIndex => texture_frame_index(actor),
        Q::OverlayAlpha if actor.entity_fact().is_wither() => {
            let death_ticks = actor.death_ticks();
            if death_ticks > 0 || actor.is_dead() {
                wither_death_overlay_alpha(death_ticks)
            } else {
                let age = actor.age_ticks().map_or(evaluator.life_tick, u64::from);
                wither_spawn_overlay_alpha(actor, age)
            }
        }
        Q::OverlayAlpha => actor.overlay_alpha(),
        Q::HurtTime => f32::from(actor.hurt_time()),
        // 26.50 returns the signed actor shake counter as float.
        Q::ShakeTime => actor.shake_time() as f32,
        Q::HurtDirection => actor.hurt_direction().unwrap_or(0.0),
        Q::IsCarryingBlock => truth(carries_block(actor, context)),
        Q::MainHandItemUseDuration => item_use::remaining_ticks(evaluator),
        Q::MainHandItemMaxDuration => context.main_hand_max_use_ticks as f32,
        Q::ItemRemainingUseDuration => item_use::remaining(evaluator, arguments),
        Q::BaseSwingDuration if arguments.is_empty() => context
            .main_hand_swing_seconds
            .unwrap_or(super::motion::ACTOR_SWING_TICKS as f32 * ACTOR_TICK_DURATION.as_secs_f32()),
        Q::EquippedItemAnyTag => truth(equipped_item_any_tag(context, arguments)),
        Q::KineticWeaponDelay => context
            .main_hand_kinetic
            .map_or(0.0, |timing| timing.delay_ticks as f32),
        Q::KineticWeaponDismountDuration => context
            .main_hand_kinetic
            .map_or(0.0, |timing| timing.dismount_ticks as f32),
        Q::KineticWeaponKnockbackDuration => context
            .main_hand_kinetic
            .map_or(0.0, |timing| timing.knockback_ticks as f32),
        Q::KineticWeaponDamageDuration => context
            .main_hand_kinetic
            .map_or(0.0, |timing| timing.damage_ticks as f32),
        Q::TicksSinceLastKineticWeaponHit => {
            if input.item_use_ticks > 0 {
                actor.kinetic_hit_ticks().map_or(-1.0, |ticks| ticks as f32)
            } else {
                -1.0
            }
        }
        Q::DeathTicks => f32::from(actor.death_ticks()),
        // Ticks stand in for the world clock; only the phase between actors differs.
        Q::TimeStamp => evaluator.life_tick as f32,
        Q::HasTarget => truth(has_target(actor)),
        Q::SwellAmount if actor.is_creeper() => evaluator
            .swell_amount
            .unwrap_or_else(|| actor.creeper_swell_amount(frame.alpha)),
        Q::SwellAmount => metadata_number(actor, ActorDataKey::Swell.wire_value())
            .map_or(0.0, |swell| (swell / actor.swell_full_ticks()).max(0.0)),
        Q::IsShieldPowered => truth(wither_shield_powered(actor)),
        Q::SwimAmount => input.swim_amount,
        // Unsmoothed 0/1 stand-in for the pose blend.
        Q::StandingScale => truth(actor_flag(actor, ActorFlag::Standing.wire_value())),
        Q::IsInWater => truth(in_water(actor, input)),
        Q::SleepRotation => actor.sleep_rotation().unwrap_or(0.0),
        // Local velocity stays available across catch-up ticks; remote packet speed is
        // in blocks per second, so remote capes use completed tick displacement instead.
        // The flap scale still needs independent measurement.
        Q::CapeFlapAmount => {
            let movement = if context.is_local {
                input.velocity
            } else {
                input.position_delta
            };
            if super::java::cape_position_discontinuity(movement) {
                0.0
            } else {
                (movement[0].hypot(movement[2]) * 4.0).clamp(0.0, 1.0)
            }
        }
        Q::HasCape => truth(context.has_cape),
        Q::ItemIsCharged => truth(context.hand_charged),
        Q::IsInLava => truth(actor.fluid().is_some_and(|(_, lava)| lava)),
        Q::ArmorTextureSlot => argument(0).map_or(0.0, |slot| armor_texture_slot(context, slot)),
        Q::ArmorColorSlot => armor_color_slot(context, argument(0), argument(1)),
        Q::EquipmentCount => f32::from(context.equipment_count),
        Q::HasHeadGear => truth(context.worn_item(0).is_some()),
        Q::HasArmorSlot => truth(match arguments {
            [slot] => {
                let slot = slot.number().floor();
                (0.0..4.0).contains(&slot) && worn_armor(context, slot).is_some()
            }
            _ => false,
        }),
        Q::IsOnGround => truth(input.on_ground),
        Q::IsRiding => truth(input.is_riding),
        Q::IsAttachedToEntity => truth(attached_to_entity(actor)),
        Q::IsMoving => truth(input.position_delta.iter().any(|axis| *axis != 0.0)),
        Q::IsAlive => truth(!actor.is_dead() && health(actor).is_none_or(|health| health > 0.0)),
        Q::Health => health(actor).unwrap_or(0.0),
        Q::TailAngle => wolf::tail_angle(actor),
        Q::IsSleeping => truth(actor.is_sleeping()),
        Q::BodyYRotation => input.body_yaw,
        Q::BodyXRotation | Q::TargetXRotation => input.pitch,
        Q::TargetYRotation => {
            if input.placement_frame.target_rotation()
                == Some(assets::placement::ActorYawFrame::Absolute)
            {
                input.yaw
            } else {
                head_relative_yaw(input, TARGET_YAW_LIMIT)
            }
        }
        // Only the one-argument forms carry a value; the bare forms read as zero.
        Q::HeadYRotation => argument(0)
            .filter(|limit| !limit.is_nan())
            .map_or(0.0, |limit| head_relative_yaw(input, limit.abs())),
        Q::HeadXRotation => argument(0).map_or(0.0, |_| input.pitch),
        Q::StateTime => evaluator.state_time,
        Q::AllAnimationsFinished => truth(evaluator.finished.0),
        Q::AnyAnimationFinished => truth(evaluator.finished.1),
        Q::IsItemEquipped => truth(hand_item(context, arguments.first()).is_some()),
        Q::IsItemNameAny => truth(item_name_matches(context, arguments)),
        Q::IsRidingAnyEntityOfType => truth(context.ridden.as_deref().is_some_and(|ridden| {
            arguments
                .iter()
                .any(|name| matches!(name, MolangValue::String(name) if name.as_ref() == ridden))
        })),
        Q::All => truth(level::first_equals(arguments, true)),
        Q::Any => truth(level::first_equals(arguments, false)),
        Q::InRange => truth(level::in_range(arguments)),
        Q::GetPackSetting | Q::IsPackSettingEnabled => {
            let [MolangValue::String(key)] = arguments else {
                return 0.0;
            };
            let value = context
                .pack_settings
                .as_ref()
                .and_then(|settings| settings.get(key.as_ref()));
            match (name, value) {
                (Q::GetPackSetting, Some(PackSettingValue::Slider(value))) => *value,
                (Q::IsPackSettingEnabled, Some(PackSettingValue::Toggle(on))) => truth(*on),
                _ => 0.0,
            }
        }
        Q::Day => level::day(context.world_time),
        Q::TimeOfDay => level::time_of_day(context.world_time),
        Q::MoonPhase => level::moon_phase(context.world_time),
        Q::MoonBrightness => level::moon_brightness(context.world_time),
        Q::IsFirstPerson => truth(context.is_local_first_person),
        Q::MaxHealth => actor.health().map_or(0.0, |health| health.max.ceil()),
        Q::HasOwner => truth(has_owner(actor)),
        Q::ItemMaxUseDuration => item_use::max_duration(evaluator),
        Q::ItemInUseDuration => item_use::elapsed_duration(evaluator),
        Q::IsNameAny => truth(level::is_any_name(display_name(actor), arguments)),
        Q::IsOwnerIdentifierAny => truth(level::is_any_name(owner_identifier(actor), arguments)),
        Q::HasRider => truth(context.has_rider),
        Q::HasPlayerRider => truth(context.has_player_rider),
        Q::GetAnimationFrame | Q::BaseSwingDuration => 0.0,
        // Metadata and unresolved handlers have already returned above; string and property
        // handlers are dispatched by `query`. A new evaluator must supply its own arm.
        _ => unreachable!("query manifest evaluator has no dispatch arm"),
    }
}

/// The native actor-state position queries measure from, before the actor store removes
/// collision offsets: a player's sits at eye height, its network offset above the feet.
fn native_position(actor: &dyn AnimatedActor, input: &ActorTickInput) -> [f32; 3] {
    let [x, y, z] = input.position;
    [x, y + actor.network_position_offset(), z]
}

fn distance_from_camera(position: [f32; 3], camera: [f32; 3]) -> f32 {
    (0..3)
        .map(|axis| (camera[axis] - position[axis]).powi(2))
        .sum::<f32>()
        .sqrt()
}

fn camera_distance_range_lerp(distance: f32, start: f32, end: f32) -> f32 {
    let (near, far) = (start.min(end), start.max(end));
    let amount = if distance <= near {
        0.0
    } else if distance >= far {
        1.0
    } else {
        (distance - near) / (far - near)
    };
    if end < start { 1.0 - amount } else { amount }
}

pub(super) fn delta_time(context: &ActorTickContext) -> f32 {
    context
        .attachable
        .and_then(|input| input.delta_seconds)
        .unwrap_or_else(|| {
            context.animation_elapsed_ticks.unwrap_or(1) as f32 * ACTOR_TICK_DURATION.as_secs_f32()
        })
}

pub(super) fn is_arrow(actor: &dyn AnimatedActor) -> bool {
    actor.entity_fact().native_class == NativeEntityClass::Arrow
}

/// Arrows are not mobs, and the shulker post-AI step zeroes body yaw every tick, so neither
/// model turns with its synced yaw.
pub(super) fn has_zero_body_yaw(actor: &dyn AnimatedActor) -> bool {
    is_arrow(actor) || super::shulker::is_shulker(actor)
}

/// Resolves a player's effective game mode, including the level default.
pub(super) fn is_spectator(actor: &dyn AnimatedActor, context: &ActorTickContext) -> bool {
    match actor.player_game_mode() {
        Some(protocol::GameModeUpdate::Explicit(mode)) => {
            mode == protocol::PlayerGameMode::Spectator
        }
        Some(protocol::GameModeUpdate::WorldDefault) => {
            context.world_game_mode == Some(protocol::PlayerGameMode::Spectator)
        }
        _ => false,
    }
}

fn worn_armor(context: &ActorTickContext, slot: f32) -> Option<&super::tick::WornArmor> {
    if !(0.0..5.0).contains(&slot) {
        return None;
    }
    context.armor[slot as usize].as_ref()
}

/// Gliders use a distinct chest texture index.
pub(super) fn wearing_elytra(context: &ActorTickContext) -> bool {
    worn_armor(context, 1.0).is_some_and(|armor| {
        armor
            .fact
            .traits
            .contains(assets::facts::ItemTraits::GLIDER)
    })
}

// Material indices follow the order of the pack's armor texture arrays (none, leather, iron, gold,
// diamond, copper, netherite); chainmail, turtle and elytra need independent measurement.
fn armor_texture_slot(context: &ActorTickContext, slot: f32) -> f32 {
    let Some(armor) = worn_armor(context, slot) else {
        return 0.0;
    };
    if slot == 1.0 && wearing_elytra(context) {
        return 5.0;
    }
    armor.fact.armor_texture_index() as f32
}

// Undyed leather tints with the public default colour; every other stack tints white.
use assets::DEFAULT_LEATHER_RGB;

/// One 0..1 channel (0 red, 1 green, 2 blue, 3 alpha) of the worn stack's tint.
fn armor_color_slot(context: &ActorTickContext, slot: Option<f32>, channel: Option<f32>) -> f32 {
    let (Some(slot), Some(channel)) = (slot, channel) else {
        return 0.0;
    };
    let Some(armor) = worn_armor(context, slot) else {
        return 1.0;
    };
    let rgb = armor
        .dye_rgb
        .or_else(|| armor.fact.is_leather().then_some(DEFAULT_LEATHER_RGB));
    match (channel as i32, rgb) {
        (0..=2, Some(rgb)) => ((rgb >> (16 - 8 * channel as u32)) & 0xff) as f32 / 255.0,
        _ => 1.0,
    }
}

/// Reads the pinned mask and the server-defined tag names of the requested hand.
fn equipped_item_any_tag(context: &ActorTickContext, arguments: &[MolangValue]) -> bool {
    let Some(MolangValue::String(slot)) = arguments.first() else {
        return false;
    };
    let hand = match slot.as_ref() {
        "slot.weapon.mainhand" => 0,
        "slot.weapon.offhand" => 1,
        _ => return false,
    };
    let facts = assets::facts::ItemFacts::builtin().expect("valid pinned item facts");
    arguments.iter().skip(1).any(|argument| match argument {
        MolangValue::String(name) => match facts.tag(name) {
            Some(tag) => context.held_item_facts[hand].tags.contains(tag),
            None => context.held_custom_tags[hand]
                .as_ref()
                .is_some_and(|tags| tags.contains(name)),
        },
        _ => false,
    })
}

/// The equipped item a hand argument names: 0 or `'main_hand'` (the default), 1 or
/// `'off_hand'`.
fn hand_item<'a>(context: &'a ActorTickContext, hand: Option<&MolangValue>) -> Option<&'a str> {
    let off_hand = match hand {
        None => false,
        Some(MolangValue::Number(value)) if value.trunc() == 0.0 => false,
        Some(MolangValue::Number(value)) if value.trunc() == 1.0 => true,
        Some(MolangValue::String(name)) if name.as_ref() == "main_hand" => false,
        Some(MolangValue::String(name)) if name.as_ref() == "off_hand" => true,
        _ => return None,
    };
    if off_hand {
        context.off_hand.as_deref()
    } else {
        context.main_hand.as_deref()
    }
}

/// Legacy item name without its namespace.
fn item_name(identifier: &str) -> &str {
    identifier
        .split_once(':')
        .map_or(identifier, |(_, name)| name)
}

/// The item in a slot, named as the `replaceitem` command names it. Only the hands and armor
/// ignore the index.
fn slot_item<'a>(
    context: &'a ActorTickContext,
    slot: &str,
    index: Option<usize>,
) -> Option<&'a str> {
    let own = |slots: fn(&crate::SlotItems) -> &[Option<Arc<str>>]| {
        slots(context.slot_items.as_deref()?)
            .get(index?)?
            .as_deref()
    };
    match slot {
        "slot.weapon.mainhand" => context.main_hand.as_deref(),
        "slot.weapon.offhand" => context.off_hand.as_deref(),
        "slot.armor.head" => context.worn_item(0),
        "slot.armor.chest" => context.worn_item(1),
        "slot.armor.legs" => context.worn_item(2),
        "slot.armor.feet" => context.worn_item(3),
        "slot.armor.body" => context.worn_item(4),
        "slot.hotbar" => own(|items| &items.hotbar),
        "slot.inventory" => own(|items| &items.inventory),
        _ => None,
    }
}

fn item_name_matches(context: &ActorTickContext, arguments: &[MolangValue]) -> bool {
    let Some(MolangValue::String(slot)) = arguments.first() else {
        return false;
    };
    let (index, names) = match arguments.get(1) {
        Some(MolangValue::Number(index)) => (usize::try_from(*index as i32).ok(), &arguments[2..]),
        _ => (None, &arguments[1..]),
    };
    let item = slot_item(context, slot, index);
    item.is_some_and(|item| {
        names
            .iter()
            .any(|name| matches!(name, MolangValue::String(name) if name.as_ref() == item))
    })
}

/// Sprite frame of an experience orb, chosen by its XP value; other actors use frame 0.
fn texture_frame_index(actor: &dyn AnimatedActor) -> f32 {
    let is_orb = actor.entity_fact().native_class == NativeEntityClass::XpOrb;
    if !is_orb {
        return 0.0;
    }
    let Some(ActorMetadataValue::Int(value)) =
        actor.metadata().get(&ActorDataKey::Value.wire_value())
    else {
        return 0.0;
    };
    const UPPER_BOUNDS: [i32; 10] = [2, 6, 16, 36, 72, 148, 306, 616, 1236, 2476];
    UPPER_BOUNDS
        .iter()
        .position(|bound| value <= bound)
        .unwrap_or(UPPER_BOUNDS.len()) as f32
}

/// A boosting rocket names the glider it follows; an unattached rocket leaves the default of -1.
fn attached_to_entity(actor: &dyn AnimatedActor) -> bool {
    matches!(actor.metadata().get(&ActorDataKey::CustomDisplay.wire_value()), Some(ActorMetadataValue::Long(id)) if *id != 0 && *id != -1)
}

pub(super) fn has_target(actor: &dyn AnimatedActor) -> bool {
    matches!(actor.metadata().get(&ActorDataKey::Target.wire_value()), Some(ActorMetadataValue::Long(id)) if *id != 0 && *id != -1)
}

/// The native updater tests the low byte of the Int variant for the base,
/// and the Int mark variant selects one of six patterns within that base family.
pub(super) fn tropical_fish_variables(actor: &dyn AnimatedActor) -> Option<[f32; 2]> {
    const PATTERNS_PER_FAMILY: i32 = 6;
    if actor.entity_fact().native_class != NativeEntityClass::Tropicalfish {
        return None;
    }
    // Unlike the numeric Molang queries, this native updater requires Int metadata.
    let integer = |query: Q| {
        query
            .integer_metadata_key()
            .and_then(|key| match actor.metadata().get(&key) {
                Some(ActorMetadataValue::Int(value)) => Some(*value),
                _ => None,
            })
            .unwrap_or(0)
    };
    let base = integer(Q::Variant) as u8 != 0;
    let mark = integer(Q::MarkVariant);
    let pattern = if (0..PATTERNS_PER_FAMILY).contains(&mark) {
        mark
    } else {
        0
    };
    Some([
        truth(base),
        (pattern + if base { PATTERNS_PER_FAMILY } else { 0 }) as f32,
    ])
}

/// Sampled fluid at the actor when available; otherwise the swimming flag or airborne fish.
fn in_water(actor: &dyn AnimatedActor, input: &ActorTickInput) -> bool {
    if let Some((water, _)) = actor.fluid() {
        return water;
    }
    let aquatic = actor.entity_fact().aquatic;
    actor_flag(actor, ActorFlag::Swimming.wire_value()) || (aquatic && !input.on_ground)
}

fn health(actor: &dyn AnimatedActor) -> Option<f32> {
    actor.health().map(|health| health.current)
}

/// Reports a carried block other than air. The synced value is a block runtime id, and an
/// empty-handed enderman reports the session's air id rather than zero.
fn carries_block(actor: &dyn AnimatedActor, context: &ActorTickContext) -> bool {
    let key = ActorDataKey::CarryBlockRuntimeID.wire_value();
    let Some(ActorMetadataValue::Int(runtime_id)) = actor.metadata().get(&key) else {
        return false;
    };
    context
        .air_block_network_id
        .is_some_and(|air| *runtime_id as u32 != air)
}

/// Samples the white spawn fade for a living Wither at its completed actor age.
#[must_use]
pub fn wither_spawn_overlay_alpha(actor: &dyn AnimatedActor, age_ticks: u64) -> f32 {
    if wither_invulnerable_ticks(actor) > 0.0 {
        (1.0 - age_ticks as f32 * 0.0075).max(0.0)
    } else {
        0.0
    }
}

fn metadata_number(actor: &dyn AnimatedActor, key: u32) -> Option<f32> {
    match actor.metadata().get(&key)? {
        ActorMetadataValue::Byte(value) => Some(f32::from(*value)),
        ActorMetadataValue::Short(value) => Some(f32::from(*value)),
        ActorMetadataValue::Int(value) => Some(*value as f32),
        ActorMetadataValue::Long(value) => Some(*value as f32),
        ActorMetadataValue::Float(value) => Some(*value),
        _ => None,
    }
}

pub(super) fn actor_flag(actor: &dyn AnimatedActor, bit: u32) -> bool {
    actor.flag(bit)
}

fn head_relative_yaw(input: &ActorTickInput, limit: f32) -> f32 {
    wrap_degrees(input.head_yaw - input.body_yaw).clamp(-limit, limit)
}

pub(super) fn wrap_degrees(degrees: f32) -> f32 {
    (degrees + 180.0).rem_euclid(360.0) - 180.0
}

fn truth(value: bool) -> f32 {
    if value { 1.0 } else { 0.0 }
}

/// Degrees that aim from `actor` at `camera`: axis 0 the pitch, axis 1 the yaw, as the vanilla
/// client computes them from the normalised offset (a zero offset reads 0 and -90).
fn rotation_to_camera(actor: [f32; 3], camera: [f32; 3], axis: f32) -> f32 {
    let offset: [f32; 3] = std::array::from_fn(|index| camera[index] - actor[index]);
    let length = offset.iter().map(|value| value * value).sum::<f32>().sqrt();
    let [x, y, z] = if length < 1.0e-4 {
        [0.0; 3]
    } else {
        offset.map(|value| value / length)
    };
    match axis as i32 {
        0 => -y.atan2(z.hypot(x)).to_degrees(),
        1 => z.atan2(x).to_degrees() - 90.0,
        _ => 0.0,
    }
}

#[cfg(test)]
/// Binds a test's named query through the same admission contract.
pub(super) fn named_query(
    inputs: &QueryInputs<'_>,
    name: &str,
    arguments: &[MolangValue],
) -> MolangValue {
    query(
        inputs,
        Q::from_name(name).expect("test query is admitted"),
        arguments,
    )
}
