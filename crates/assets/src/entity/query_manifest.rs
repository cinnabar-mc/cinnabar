//! Versioned contracts for the queries admitted by the entity compiler.

use protocol_ids::{ActorDataKey, ActorFlag};

use super::{MAX_MOLANG_QUERY_ARGUMENTS, MolangSymbol, MolangSymbolKind};

/// Version of the query contract inventory and runtime bindings.
pub const MOLANG_QUERY_MANIFEST_VERSION: u32 = 1;

/// Retained source a query reads; unimplemented entries deliberately use their idle value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MolangQueryHandler {
    Flag(u32),
    IntegerMetadata(u32),
    FloatMetadata { key: u32, idle: f32 },
    Evaluator,
    Unimplemented,
}

/// Value category the evaluator produces.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MolangQueryOutput {
    Number,
    String,
    Property,
}

/// Implementation coverage, independent of whether a query name can be admitted.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MolangQuerySupport {
    Implemented,
    Provisional,
    Unimplemented,
}

/// Argument counts consumed by handlers; evaluation keeps its existing permissive behavior.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MolangQueryArguments {
    pub minimum: u8,
    pub maximum: u8,
}

/// Actor inputs that can change while a completed tick is being drawn.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MolangQuerySampling {
    Tick,
    Frame,
    Camera,
    Rotation,
    Walk,
    Swell,
}

/// One query's binding and explicit coverage disposition.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MolangQueryDescriptor {
    pub name: &'static str,
    pub handler: MolangQueryHandler,
    pub arguments: MolangQueryArguments,
    pub output: MolangQueryOutput,
    pub support: MolangQuerySupport,
    pub sampling: MolangQuerySampling,
}

macro_rules! query_manifest {
    ($($variant:ident => ($name:literal, $handler:expr, $min:literal, $max:expr, $output:ident, $support:ident, $sampling:ident)),* $(,)?) => {
        /// Typed query identity, bound once when a program or carrier is admitted.
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum MolangQuery { $($variant),* }
        /// Accepted query inventory, sorted for compiler admission.
        pub const MOLANG_QUERIES: &[&str] = &[$($name),*];
        /// Contracts in the same order as the accepted inventory.
        pub const MOLANG_QUERY_DESCRIPTORS: &[MolangQueryDescriptor] = &[$(MolangQueryDescriptor {
            name: $name, handler: $handler,
            arguments: MolangQueryArguments { minimum: $min, maximum: $max },
            output: MolangQueryOutput::$output, support: MolangQuerySupport::$support,
            sampling: MolangQuerySampling::$sampling,
        }),*];
        impl MolangQuery {
            /// Resolves an admitted name during compilation or asset admission.
            pub fn from_name(name: &str) -> Option<Self> {
                match name { $($name => Some(Self::$variant),)* _ => None }
            }
            /// Returns an integer metadata source when this contract declares one.
            pub const fn integer_metadata_key(self) -> Option<u32> {
                match self.descriptor().handler {
                    MolangQueryHandler::IntegerMetadata(key) => Some(key),
                    _ => None,
                }
            }
            /// Returns the manifest contract without a name lookup.
            pub const fn descriptor(self) -> MolangQueryDescriptor {
                match self { $(Self::$variant => MolangQueryDescriptor {
                    name: $name, handler: $handler,
                    arguments: MolangQueryArguments { minimum: $min, maximum: $max },
                    output: MolangQueryOutput::$output, support: MolangQuerySupport::$support,
                    sampling: MolangQuerySampling::$sampling,
                },)* }
            }
        }
    };
}

query_manifest! {
    AboveTopSolid => ("query.above_top_solid", MolangQueryHandler::Unimplemented, 2, 2, Number, Unimplemented, Tick),
    ActorCount => ("query.actor_count", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    All => ("query.all", MolangQueryHandler::Evaluator, 3, MAX_MOLANG_QUERY_ARGUMENTS, Number, Implemented, Tick),
    AllAnimationsFinished => ("query.all_animations_finished", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    AllTags => ("query.all_tags", MolangQueryHandler::Unimplemented, 1, MAX_MOLANG_QUERY_ARGUMENTS, Number, Unimplemented, Tick),
    AngerLevel => ("query.anger_level", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    AnimTime => ("query.anim_time", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    Any => ("query.any", MolangQueryHandler::Evaluator, 3, MAX_MOLANG_QUERY_ARGUMENTS, Number, Implemented, Tick),
    AnyAnimationFinished => ("query.any_animation_finished", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    AnyTag => ("query.any_tag", MolangQueryHandler::Unimplemented, 1, MAX_MOLANG_QUERY_ARGUMENTS, Number, Unimplemented, Tick),
    ApproxEq => ("query.approx_eq", MolangQueryHandler::Evaluator, 2, MAX_MOLANG_QUERY_ARGUMENTS, Number, Implemented, Tick),
    ArmorColorSlot => ("query.armor_color_slot", MolangQueryHandler::Evaluator, 0, 2, Number, Implemented, Tick),
    ArmorDamageSlot => ("query.armor_damage_slot", MolangQueryHandler::Unimplemented, 1, 1, Number, Unimplemented, Tick),
    ArmorMaterialSlot => ("query.armor_material_slot", MolangQueryHandler::Unimplemented, 1, 1, Number, Unimplemented, Tick),
    ArmorTextureSlot => ("query.armor_texture_slot", MolangQueryHandler::Evaluator, 0, 1, Number, Provisional, Tick),
    AverageFrameTime => ("query.average_frame_time", MolangQueryHandler::Unimplemented, 0, 1, Number, Unimplemented, Tick),
    BaseSwingDuration => ("query.base_swing_duration", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    BlockFace => ("query.block_face", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    BlockHasAllTags => ("query.block_has_all_tags", MolangQueryHandler::Unimplemented, 4, MAX_MOLANG_QUERY_ARGUMENTS, Number, Unimplemented, Tick),
    BlockHasAnyTag => ("query.block_has_any_tag", MolangQueryHandler::Unimplemented, 4, MAX_MOLANG_QUERY_ARGUMENTS, Number, Unimplemented, Tick),
    BlockNeighborHasAllTags => ("query.block_neighbor_has_all_tags", MolangQueryHandler::Unimplemented, 4, MAX_MOLANG_QUERY_ARGUMENTS, Number, Unimplemented, Tick),
    BlockNeighborHasAnyTag => ("query.block_neighbor_has_any_tag", MolangQueryHandler::Unimplemented, 4, MAX_MOLANG_QUERY_ARGUMENTS, Number, Unimplemented, Tick),
    BlockProperty => ("query.block_property", MolangQueryHandler::Unimplemented, 1, 1, Number, Unimplemented, Tick),
    BlockState => ("query.block_state", MolangQueryHandler::Unimplemented, 1, 1, Number, Unimplemented, Tick),
    Blocking => ("query.blocking", MolangQueryHandler::Flag(ActorFlag::Blocking.wire_value()), 0, 0, Number, Implemented, Tick),
    BodyXRotation => ("query.body_x_rotation", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Rotation),
    BodyYRotation => ("query.body_y_rotation", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Rotation),
    BoneAabb => ("query.bone_aabb", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    BoneOrientationMatrix => ("query.bone_orientation_matrix", MolangQueryHandler::Unimplemented, 1, 1, Number, Unimplemented, Tick),
    BoneOrientationTrs => ("query.bone_orientation_trs", MolangQueryHandler::Unimplemented, 1, 1, Number, Unimplemented, Tick),
    BoneOrigin => ("query.bone_origin", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    BoneRotation => ("query.bone_rotation", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    CameraDistanceRangeLerp => ("query.camera_distance_range_lerp", MolangQueryHandler::Evaluator, 2, 2, Number, Implemented, Camera),
    CameraRotation => ("query.camera_rotation", MolangQueryHandler::Evaluator, 1, 1, Number, Implemented, Camera),
    CanClimb => ("query.can_climb", MolangQueryHandler::Flag(ActorFlag::Climb.wire_value()), 0, 0, Number, Implemented, Tick),
    CanDamageNearbyMobs => ("query.can_damage_nearby_mobs", MolangQueryHandler::Flag(ActorFlag::DamageNearbyMobs.wire_value()), 0, 0, Number, Implemented, Tick),
    CanDash => ("query.can_dash", MolangQueryHandler::Flag(ActorFlag::Dash.wire_value()), 0, 0, Number, Implemented, Tick),
    CanFly => ("query.can_fly", MolangQueryHandler::Flag(ActorFlag::Fly.wire_value()), 0, 0, Number, Implemented, Tick),
    CanPowerJump => ("query.can_power_jump", MolangQueryHandler::Flag(ActorFlag::PowerJump.wire_value()), 0, 0, Number, Implemented, Tick),
    CanSwim => ("query.can_swim", MolangQueryHandler::Flag(ActorFlag::Swim.wire_value()), 0, 0, Number, Implemented, Tick),
    CanWalk => ("query.can_walk", MolangQueryHandler::Flag(ActorFlag::Walk.wire_value()), 0, 0, Number, Implemented, Tick),
    CapeFlapAmount => ("query.cape_flap_amount", MolangQueryHandler::Evaluator, 0, 0, Number, Provisional, Tick),
    CardinalBlockFacePlacedOn => ("query.cardinal_block_face_placed_on", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    CardinalFacing => ("query.cardinal_facing", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    CardinalFacing2d => ("query.cardinal_facing_2d", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    CardinalPlayerFacing => ("query.cardinal_player_facing", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    ClientMaxRenderDistance => ("query.client_max_render_distance", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    ClientMemoryTier => ("query.client_memory_tier", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    CombineEntities => ("query.combine_entities", MolangQueryHandler::Unimplemented, 1, MAX_MOLANG_QUERY_ARGUMENTS, Number, Unimplemented, Tick),
    CooldownTime => ("query.cooldown_time", MolangQueryHandler::Unimplemented, 1, 2, Number, Unimplemented, Tick),
    CooldownTimeRemaining => ("query.cooldown_time_remaining", MolangQueryHandler::Unimplemented, 1, 2, Number, Unimplemented, Tick),
    Count => ("query.count", MolangQueryHandler::Unimplemented, 1, MAX_MOLANG_QUERY_ARGUMENTS, Number, Unimplemented, Tick),
    CurrentSquishValue => ("query.current_squish_value", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    DashCooldownProgress => ("query.dash_cooldown_progress", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    Day => ("query.day", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    DeathTicks => ("query.death_ticks", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    DebugOutput => ("query.debug_output", MolangQueryHandler::Unimplemented, 0, MAX_MOLANG_QUERY_ARGUMENTS, Number, Unimplemented, Tick),
    DeltaTime => ("query.delta_time", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    DistanceFromCamera => ("query.distance_from_camera", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Camera),
    EffectEmitterCount => ("query.effect_emitter_count", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    EffectParticleCount => ("query.effect_particle_count", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    EntityBiomeHasAllTags => ("query.entity_biome_has_all_tags", MolangQueryHandler::Unimplemented, 1, MAX_MOLANG_QUERY_ARGUMENTS, Number, Unimplemented, Tick),
    EntityBiomeHasAnyIdentifier => ("query.entity_biome_has_any_identifier", MolangQueryHandler::Unimplemented, 1, MAX_MOLANG_QUERY_ARGUMENTS, Number, Unimplemented, Tick),
    EntityBiomeHasAnyTags => ("query.entity_biome_has_any_tags", MolangQueryHandler::Unimplemented, 1, MAX_MOLANG_QUERY_ARGUMENTS, Number, Unimplemented, Tick),
    EquipmentCount => ("query.equipment_count", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    EquippedItemAllTags => ("query.equipped_item_all_tags", MolangQueryHandler::Unimplemented, 2, MAX_MOLANG_QUERY_ARGUMENTS, Number, Unimplemented, Tick),
    EquippedItemAnyTag => ("query.equipped_item_any_tag", MolangQueryHandler::Evaluator, 2, MAX_MOLANG_QUERY_ARGUMENTS, Number, Provisional, Tick),
    EquippedItemIsAttachable => ("query.equipped_item_is_attachable", MolangQueryHandler::Unimplemented, 1, 1, Number, Unimplemented, Tick),
    EyeTargetXRotation => ("query.eye_target_x_rotation", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    EyeTargetYRotation => ("query.eye_target_y_rotation", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    FacingTargetToRangeAttack => ("query.facing_target_to_range_attack", MolangQueryHandler::Flag(ActorFlag::FacingTargetToRangeAttack.wire_value()), 0, 0, Number, Implemented, Tick),
    FrameAlpha => ("query.frame_alpha", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Frame),
    FuseTime => ("query.fuse_time", MolangQueryHandler::IntegerMetadata(ActorDataKey::FuseTime.wire_value()), 0, 0, Number, Implemented, Tick),
    GetActorInfoId => ("query.get_actor_info_id", MolangQueryHandler::Unimplemented, 1, 1, Number, Unimplemented, Tick),
    GetAnimationFrame => ("query.get_animation_frame", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    GetDefaultBonePivot => ("query.get_default_bone_pivot", MolangQueryHandler::Evaluator, 2, 2, Number, Implemented, Tick),
    GetEquippedItemName => ("query.get_equipped_item_name", MolangQueryHandler::Evaluator, 0, 1, String, Implemented, Tick),
    GetLevelSeedBasedFraction => ("query.get_level_seed_based_fraction", MolangQueryHandler::Unimplemented, 0, MAX_MOLANG_QUERY_ARGUMENTS, Number, Unimplemented, Tick),
    GetLocatorOffset => ("query.get_locator_offset", MolangQueryHandler::Unimplemented, 2, 2, Number, Unimplemented, Tick),
    GetName => ("query.get_name", MolangQueryHandler::Evaluator, 0, 0, String, Implemented, Tick),
    GetPackSetting => ("query.get_pack_setting", MolangQueryHandler::Unimplemented, 1, 1, Number, Unimplemented, Tick),
    GetRootLocatorOffset => ("query.get_root_locator_offset", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    GraphicsModeIsAny => ("query.graphics_mode_is_any", MolangQueryHandler::Unimplemented, 1, MAX_MOLANG_QUERY_ARGUMENTS, Number, Unimplemented, Tick),
    GroundSpeed => ("query.ground_speed", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    HadComponentGroup => ("query.had_component_group", MolangQueryHandler::Unimplemented, 1, 1, Number, Unimplemented, Tick),
    HasAnyFamily => ("query.has_any_family", MolangQueryHandler::Unimplemented, 1, MAX_MOLANG_QUERY_ARGUMENTS, Number, Unimplemented, Tick),
    HasAnyLeashedEntityOfType => ("query.has_any_leashed_entity_of_type", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    HasArmorSlot => ("query.has_armor_slot", MolangQueryHandler::Evaluator, 1, 1, Number, Implemented, Tick),
    HasBiomeTag => ("query.has_biome_tag", MolangQueryHandler::Unimplemented, 1, 1, Number, Unimplemented, Tick),
    HasBlockProperty => ("query.has_block_property", MolangQueryHandler::Unimplemented, 1, 1, Number, Unimplemented, Tick),
    HasBlockState => ("query.has_block_state", MolangQueryHandler::Unimplemented, 1, 1, Number, Unimplemented, Tick),
    HasCape => ("query.has_cape", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    HasCollision => ("query.has_collision", MolangQueryHandler::Flag(ActorFlag::HasCollision.wire_value()), 0, 0, Number, Implemented, Tick),
    HasDashCooldown => ("query.has_dash_cooldown", MolangQueryHandler::Flag(ActorFlag::HasDashTimeout.wire_value()), 0, 0, Number, Implemented, Tick),
    HasGravity => ("query.has_gravity", MolangQueryHandler::Flag(ActorFlag::HasGravity.wire_value()), 0, 0, Number, Implemented, Tick),
    HasHeadGear => ("query.has_head_gear", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    HasOwner => ("query.has_owner", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    HasPlayerRider => ("query.has_player_rider", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    HasProperty => ("query.has_property", MolangQueryHandler::Evaluator, 1, 1, Number, Implemented, Tick),
    HasRider => ("query.has_rider", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    HasTarget => ("query.has_target", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    HeadRollAngle => ("query.head_roll_angle", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    HeadXRotation => ("query.head_x_rotation", MolangQueryHandler::Evaluator, 0, 1, Number, Implemented, Rotation),
    HeadYRotation => ("query.head_y_rotation", MolangQueryHandler::Evaluator, 0, 1, Number, Implemented, Rotation),
    Health => ("query.health", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    HeartbeatInterval => ("query.heartbeat_interval", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    HeartbeatPhase => ("query.heartbeat_phase", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    Heightmap => ("query.heightmap", MolangQueryHandler::Unimplemented, 2, 2, Number, Unimplemented, Tick),
    HurtDirection => ("query.hurt_direction", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    HurtTime => ("query.hurt_time", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    InRange => ("query.in_range", MolangQueryHandler::Evaluator, 3, 3, Number, Implemented, Tick),
    InvulnerableTicks => ("query.invulnerable_ticks", MolangQueryHandler::IntegerMetadata(ActorDataKey::InvulnerableTicks.wire_value()), 0, 0, Number, Implemented, Tick),
    IsAdmiring => ("query.is_admiring", MolangQueryHandler::Flag(ActorFlag::Admiring.wire_value()), 0, 0, Number, Implemented, Tick),
    IsAlive => ("query.is_alive", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    IsAngry => ("query.is_angry", MolangQueryHandler::Flag(ActorFlag::Angry.wire_value()), 0, 0, Number, Implemented, Tick),
    IsAttached => ("query.is_attached", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    IsAttachedToEntity => ("query.is_attached_to_entity", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    IsAvoidingBlock => ("query.is_avoiding_block", MolangQueryHandler::Flag(ActorFlag::AvoidingBlock.wire_value()), 0, 0, Number, Implemented, Tick),
    IsAvoidingMobs => ("query.is_avoiding_mobs", MolangQueryHandler::Flag(ActorFlag::AvoidingMobs.wire_value()), 0, 0, Number, Implemented, Tick),
    IsBaby => ("query.is_baby", MolangQueryHandler::Flag(ActorFlag::Baby.wire_value()), 0, 0, Number, Implemented, Tick),
    IsBreathing => ("query.is_breathing", MolangQueryHandler::Flag(ActorFlag::Breathing.wire_value()), 0, 0, Number, Implemented, Tick),
    IsBribed => ("query.is_bribed", MolangQueryHandler::Flag(ActorFlag::Bribed.wire_value()), 0, 0, Number, Implemented, Tick),
    IsCarryingBlock => ("query.is_carrying_block", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    IsCasting => ("query.is_casting", MolangQueryHandler::Flag(ActorFlag::Casting.wire_value()), 0, 0, Number, Implemented, Tick),
    IsCelebrating => ("query.is_celebrating", MolangQueryHandler::Flag(ActorFlag::Celebrating.wire_value()), 0, 0, Number, Implemented, Tick),
    IsCelebratingSpecial => ("query.is_celebrating_special", MolangQueryHandler::Flag(ActorFlag::CelebratingSpecial.wire_value()), 0, 0, Number, Implemented, Tick),
    IsCharged => ("query.is_charged", MolangQueryHandler::Flag(ActorFlag::Charged.wire_value()), 0, 0, Number, Implemented, Tick),
    IsCharging => ("query.is_charging", MolangQueryHandler::Flag(ActorFlag::Charging.wire_value()), 0, 0, Number, Implemented, Tick),
    IsChested => ("query.is_chested", MolangQueryHandler::Flag(ActorFlag::Chested.wire_value()), 0, 0, Number, Implemented, Tick),
    IsCooldownCategory => ("query.is_cooldown_category", MolangQueryHandler::Unimplemented, 2, 2, Number, Unimplemented, Tick),
    IsCrawling => ("query.is_crawling", MolangQueryHandler::Flag(ActorFlag::Crawling.wire_value()), 0, 0, Number, Implemented, Tick),
    IsCritical => ("query.is_critical", MolangQueryHandler::Flag(ActorFlag::Critical.wire_value()), 0, 0, Number, Implemented, Tick),
    IsCroaking => ("query.is_croaking", MolangQueryHandler::Flag(ActorFlag::Croaking.wire_value()), 0, 0, Number, Implemented, Tick),
    IsDancing => ("query.is_dancing", MolangQueryHandler::Flag(ActorFlag::Dancing.wire_value()), 0, 0, Number, Implemented, Tick),
    IsDelayedAttacking => ("query.is_delayed_attacking", MolangQueryHandler::Flag(ActorFlag::DelayedAttack.wire_value()), 0, 0, Number, Implemented, Tick),
    IsDigging => ("query.is_digging", MolangQueryHandler::Flag(ActorFlag::Digging.wire_value()), 0, 0, Number, Implemented, Tick),
    IsEating => ("query.is_eating", MolangQueryHandler::Flag(ActorFlag::Eating.wire_value()), 0, 0, Number, Implemented, Tick),
    IsEatingMob => ("query.is_eating_mob", MolangQueryHandler::Flag(ActorFlag::DigestMob.wire_value()), 0, 0, Number, Implemented, Tick),
    IsElder => ("query.is_elder", MolangQueryHandler::Flag(ActorFlag::Elder.wire_value()), 0, 0, Number, Implemented, Tick),
    IsEmerging => ("query.is_emerging", MolangQueryHandler::Flag(ActorFlag::Emerging.wire_value()), 0, 0, Number, Implemented, Tick),
    IsEmoting => ("query.is_emoting", MolangQueryHandler::Flag(ActorFlag::Emoting.wire_value()), 0, 0, Number, Implemented, Tick),
    IsEnchanted => ("query.is_enchanted", MolangQueryHandler::Flag(ActorFlag::Enchanted.wire_value()), 0, 0, Number, Implemented, Tick),
    // Bedrock tests flag 116 here, the same flag as `is_rising`.
    IsFeelingHappy => ("query.is_feeling_happy", MolangQueryHandler::Flag(ActorFlag::TimerFlag2.wire_value()), 0, 0, Number, Implemented, Tick),
    IsFireImmune => ("query.is_fire_immune", MolangQueryHandler::Flag(ActorFlag::FireImmune.wire_value()), 0, 0, Number, Implemented, Tick),
    IsFirstPerson => ("query.is_first_person", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    IsGhost => ("query.is_ghost", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    IsGliding => ("query.is_gliding", MolangQueryHandler::Flag(ActorFlag::Gliding.wire_value()), 0, 0, Number, Implemented, Tick),
    IsGrazing => ("query.is_grazing", MolangQueryHandler::Flag(ActorFlag::Eating.wire_value()), 0, 0, Number, Provisional, Tick),
    IsIdling => ("query.is_idling", MolangQueryHandler::Flag(ActorFlag::Idling.wire_value()), 0, 0, Number, Implemented, Tick),
    IsIgnited => ("query.is_ignited", MolangQueryHandler::Flag(ActorFlag::Ignited.wire_value()), 0, 0, Number, Implemented, Tick),
    IsIllagerCaptain => ("query.is_illager_captain", MolangQueryHandler::Flag(ActorFlag::Captain.wire_value()), 0, 0, Number, Implemented, Tick),
    IsInContactWithWater => ("query.is_in_contact_with_water", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    IsInLava => ("query.is_in_lava", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    IsInLove => ("query.is_in_love", MolangQueryHandler::Flag(ActorFlag::InLove.wire_value()), 0, 0, Number, Implemented, Tick),
    IsInUi => ("query.is_in_ui", MolangQueryHandler::Flag(ActorFlag::InUI.wire_value()), 0, 0, Number, Implemented, Tick),
    IsInWater => ("query.is_in_water", MolangQueryHandler::Evaluator, 0, 0, Number, Provisional, Tick),
    IsInWaterOrRain => ("query.is_in_water_or_rain", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    IsInterested => ("query.is_interested", MolangQueryHandler::Flag(ActorFlag::Interested.wire_value()), 0, 0, Number, Implemented, Tick),
    IsInvisible => ("query.is_invisible", MolangQueryHandler::Flag(ActorFlag::Invisible.wire_value()), 0, 0, Number, Implemented, Tick),
    IsItemEquipped => ("query.is_item_equipped", MolangQueryHandler::Evaluator, 0, 1, Number, Implemented, Tick),
    IsItemNameAny => ("query.is_item_name_any", MolangQueryHandler::Evaluator, 2, MAX_MOLANG_QUERY_ARGUMENTS, Number, Implemented, Tick),
    IsJumpGoalJumping => ("query.is_jump_goal_jumping", MolangQueryHandler::Flag(ActorFlag::JumpGoal.wire_value()), 0, 0, Number, Implemented, Tick),
    IsJumping => ("query.is_jumping", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    IsLayingDown => ("query.is_laying_down", MolangQueryHandler::Flag(ActorFlag::LayingDown.wire_value()), 0, 0, Number, Implemented, Tick),
    IsLayingEgg => ("query.is_laying_egg", MolangQueryHandler::Flag(ActorFlag::LayingEgg.wire_value()), 0, 0, Number, Implemented, Tick),
    IsLeashed => ("query.is_leashed", MolangQueryHandler::Flag(ActorFlag::Leashed.wire_value()), 0, 0, Number, Implemented, Tick),
    IsLevitating => ("query.is_levitating", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    IsLingering => ("query.is_lingering", MolangQueryHandler::Flag(ActorFlag::Lingering.wire_value()), 0, 0, Number, Implemented, Tick),
    IsLocalPlayer => ("query.is_local_player", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    IsMoving => ("query.is_moving", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    IsNameAny => ("query.is_name_any", MolangQueryHandler::Evaluator, 1, MAX_MOLANG_QUERY_ARGUMENTS, Number, Implemented, Tick),
    IsOnFire => ("query.is_on_fire", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    IsOnGround => ("query.is_on_ground", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    IsOnScreen => ("query.is_on_screen", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    IsOnfire => ("query.is_onfire", MolangQueryHandler::Flag(ActorFlag::OnFire.wire_value()), 0, 0, Number, Implemented, Tick),
    IsOrphaned => ("query.is_orphaned", MolangQueryHandler::Flag(ActorFlag::Orphaned.wire_value()), 0, 0, Number, Implemented, Tick),
    IsOwnerIdentifierAny => ("query.is_owner_identifier_any", MolangQueryHandler::Evaluator, 1, MAX_MOLANG_QUERY_ARGUMENTS, Number, Implemented, Tick),
    IsPackSettingEnabled => ("query.is_pack_setting_enabled", MolangQueryHandler::Unimplemented, 1, 1, Number, Unimplemented, Tick),
    IsPackSettingSelected => ("query.is_pack_setting_selected", MolangQueryHandler::Unimplemented, 2, 2, Number, Unimplemented, Tick),
    IsPersonaOrPremiumSkin => ("query.is_persona_or_premium_skin", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    IsPlayingDead => ("query.is_playing_dead", MolangQueryHandler::Flag(ActorFlag::PlayingDead.wire_value()), 0, 0, Number, Implemented, Tick),
    IsPowered => ("query.is_powered", MolangQueryHandler::Flag(ActorFlag::Powered.wire_value()), 0, 0, Number, Implemented, Tick),
    IsPregnant => ("query.is_pregnant", MolangQueryHandler::Flag(ActorFlag::Pregnant.wire_value()), 0, 0, Number, Implemented, Tick),
    IsRamAttacking => ("query.is_ram_attacking", MolangQueryHandler::Flag(ActorFlag::RamAttack.wire_value()), 0, 0, Number, Implemented, Tick),
    IsResting => ("query.is_resting", MolangQueryHandler::Flag(ActorFlag::Resting.wire_value()), 0, 0, Number, Implemented, Tick),
    IsRiding => ("query.is_riding", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    IsRidingAnyEntityOfType => ("query.is_riding_any_entity_of_type", MolangQueryHandler::Evaluator, 1, MAX_MOLANG_QUERY_ARGUMENTS, Number, Implemented, Tick),
    IsRising => ("query.is_rising", MolangQueryHandler::Flag(ActorFlag::TimerFlag2.wire_value()), 0, 0, Number, Implemented, Tick),
    IsRoaring => ("query.is_roaring", MolangQueryHandler::Flag(ActorFlag::Roaring.wire_value()), 0, 0, Number, Implemented, Tick),
    IsRolling => ("query.is_rolling", MolangQueryHandler::Flag(ActorFlag::Rolling.wire_value()), 0, 0, Number, Implemented, Tick),
    IsSaddled => ("query.is_saddled", MolangQueryHandler::Flag(ActorFlag::Saddled.wire_value()), 0, 0, Number, Implemented, Tick),
    IsScared => ("query.is_scared", MolangQueryHandler::Flag(ActorFlag::Scared.wire_value()), 0, 0, Number, Implemented, Tick),
    IsScenting => ("query.is_scenting", MolangQueryHandler::Flag(ActorFlag::TimerFlag1.wire_value()), 0, 0, Number, Implemented, Tick),
    IsSearching => ("query.is_searching", MolangQueryHandler::Flag(ActorFlag::Searching.wire_value()), 0, 0, Number, Implemented, Tick),
    IsSelectedItem => ("query.is_selected_item", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    IsShaking => ("query.is_shaking", MolangQueryHandler::Flag(ActorFlag::Shaking.wire_value()), 0, 0, Number, Implemented, Tick),
    IsShakingWetness => ("query.is_shaking_wetness", MolangQueryHandler::Flag(ActorFlag::Shaking.wire_value()), 0, 0, Number, Implemented, Tick),
    IsSheared => ("query.is_sheared", MolangQueryHandler::Flag(ActorFlag::Sheared.wire_value()), 0, 0, Number, Implemented, Tick),
    IsShieldPowered => ("query.is_shield_powered", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    IsSilent => ("query.is_silent", MolangQueryHandler::Flag(ActorFlag::Silent.wire_value()), 0, 0, Number, Implemented, Tick),
    IsSitting => ("query.is_sitting", MolangQueryHandler::Flag(ActorFlag::Sitting.wire_value()), 0, 0, Number, Implemented, Tick),
    IsSleeping => ("query.is_sleeping", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    IsSneaking => ("query.is_sneaking", MolangQueryHandler::Flag(ActorFlag::Sneaking.wire_value()), 0, 0, Number, Implemented, Tick),
    IsSneezing => ("query.is_sneezing", MolangQueryHandler::Flag(ActorFlag::Sneezing.wire_value()), 0, 0, Number, Implemented, Tick),
    IsSniffing => ("query.is_sniffing", MolangQueryHandler::Flag(ActorFlag::Sniffing.wire_value()), 0, 0, Number, Implemented, Tick),
    IsSonicBoom => ("query.is_sonic_boom", MolangQueryHandler::Flag(ActorFlag::SonicBoom.wire_value()), 0, 0, Number, Implemented, Tick),
    IsSpectator => ("query.is_spectator", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    IsSprinting => ("query.is_sprinting", MolangQueryHandler::Flag(ActorFlag::Sprinting.wire_value()), 0, 0, Number, Implemented, Tick),
    IsStackable => ("query.is_stackable", MolangQueryHandler::Flag(ActorFlag::Stackable.wire_value()), 0, 0, Number, Implemented, Tick),
    IsStalking => ("query.is_stalking", MolangQueryHandler::Flag(ActorFlag::Stalking.wire_value()), 0, 0, Number, Implemented, Tick),
    IsStanding => ("query.is_standing", MolangQueryHandler::Flag(ActorFlag::Standing.wire_value()), 0, 0, Number, Implemented, Tick),
    IsStunned => ("query.is_stunned", MolangQueryHandler::Flag(ActorFlag::Stunned.wire_value()), 0, 0, Number, Implemented, Tick),
    IsSwimming => ("query.is_swimming", MolangQueryHandler::Flag(ActorFlag::Swimming.wire_value()), 0, 0, Number, Implemented, Tick),
    IsTamed => ("query.is_tamed", MolangQueryHandler::Flag(ActorFlag::Tamed.wire_value()), 0, 0, Number, Implemented, Tick),
    IsTransforming => ("query.is_transforming", MolangQueryHandler::Flag(ActorFlag::Transforming.wire_value()), 0, 0, Number, Implemented, Tick),
    IsUsingItem => ("query.is_using_item", MolangQueryHandler::Flag(ActorFlag::UsingItem.wire_value()), 0, 0, Number, Implemented, Tick),
    IsWallClimbing => ("query.is_wall_climbing", MolangQueryHandler::Flag(ActorFlag::WallClimbing.wire_value()), 0, 0, Number, Implemented, Tick),
    ItemInUseDuration => ("query.item_in_use_duration", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    ItemIsCharged => ("query.item_is_charged", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    ItemMaxUseDuration => ("query.item_max_use_duration", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    ItemRemainingUseDuration => ("query.item_remaining_use_duration", MolangQueryHandler::Evaluator, 0, 2, Number, Implemented, Tick),
    ItemSlotToBoneName => ("query.item_slot_to_bone_name", MolangQueryHandler::Evaluator, 1, 1, String, Implemented, Tick),
    KeyFrameLerpTime => ("query.key_frame_lerp_time", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    KineticWeaponDamageDuration => ("query.kinetic_weapon_damage_duration", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    KineticWeaponDelay => ("query.kinetic_weapon_delay", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    KineticWeaponDismountDuration => ("query.kinetic_weapon_dismount_duration", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    KineticWeaponKnockbackDuration => ("query.kinetic_weapon_knockback_duration", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    LastFrameTime => ("query.last_frame_time", MolangQueryHandler::Unimplemented, 0, 1, Number, Unimplemented, Tick),
    LastHitByPlayer => ("query.last_hit_by_player", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    LastInputModeIsAny => ("query.last_input_mode_is_any", MolangQueryHandler::Unimplemented, 1, MAX_MOLANG_QUERY_ARGUMENTS, Number, Unimplemented, Tick),
    LeashedEntityCount => ("query.leashed_entity_count", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    LieAmount => ("query.lie_amount", MolangQueryHandler::FloatMetadata { key: ActorDataKey::LayingAmount.wire_value(), idle: 0.0 }, 0, 0, Number, Implemented, Tick),
    LifeSpan => ("query.life_span", MolangQueryHandler::IntegerMetadata(ActorDataKey::DataLifetimeTicks.wire_value()), 0, 0, Number, Implemented, Tick),
    LifeTime => ("query.life_time", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Frame),
    LodIndex => ("query.lod_index", MolangQueryHandler::Unimplemented, 1, MAX_MOLANG_QUERY_ARGUMENTS, Number, Unimplemented, Tick),
    Log => ("query.log", MolangQueryHandler::Unimplemented, 0, MAX_MOLANG_QUERY_ARGUMENTS, Number, Unimplemented, Tick),
    MainHandItemMaxDuration => ("query.main_hand_item_max_duration", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    MainHandItemUseDuration => ("query.main_hand_item_use_duration", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    MarkVariant => ("query.mark_variant", MolangQueryHandler::IntegerMetadata(ActorDataKey::MarkVariant.wire_value()), 0, 0, Number, Implemented, Tick),
    MaxDurability => ("query.max_durability", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    MaxHealth => ("query.max_health", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    MaxTradeTier => ("query.max_trade_tier", MolangQueryHandler::IntegerMetadata(ActorDataKey::MaxTradeTier.wire_value()), 0, 0, Number, Implemented, Tick),
    MaximumFrameTime => ("query.maximum_frame_time", MolangQueryHandler::Unimplemented, 0, 1, Number, Unimplemented, Tick),
    MinimumFrameTime => ("query.minimum_frame_time", MolangQueryHandler::Unimplemented, 0, 1, Number, Unimplemented, Tick),
    ModelScale => ("query.model_scale", MolangQueryHandler::FloatMetadata { key: ActorDataKey::Scale.wire_value(), idle: 1.0 }, 0, 0, Number, Implemented, Tick),
    ModifiedDistanceMoved => ("query.modified_distance_moved", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Walk),
    ModifiedMoveSpeed => ("query.modified_move_speed", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Walk),
    ModifiedSwingDuration => ("query.modified_swing_duration", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    MoonBrightness => ("query.moon_brightness", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    MoonPhase => ("query.moon_phase", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    MovementDirection => ("query.movement_direction", MolangQueryHandler::Evaluator, 1, 1, Number, Implemented, Tick),
    Noise => ("query.noise", MolangQueryHandler::Unimplemented, 2, 2, Number, Unimplemented, Tick),
    OnFireTime => ("query.on_fire_time", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    OutOfControl => ("query.out_of_control", MolangQueryHandler::Flag(ActorFlag::OutOfControl.wire_value()), 0, 0, Number, Implemented, Tick),
    OverlayAlpha => ("query.overlay_alpha", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    OwnerIdentifier => ("query.owner_identifier", MolangQueryHandler::Evaluator, 0, 0, String, Implemented, Tick),
    PlayerLevel => ("query.player_level", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    Position => ("query.position", MolangQueryHandler::Evaluator, 1, 1, Number, Implemented, Tick),
    PositionDelta => ("query.position_delta", MolangQueryHandler::Evaluator, 1, 1, Number, Implemented, Tick),
    PreviousSquishValue => ("query.previous_squish_value", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    Property => ("query.property", MolangQueryHandler::Evaluator, 1, 1, Property, Implemented, Tick),
    RelativeBlockHasAllTags => ("query.relative_block_has_all_tags", MolangQueryHandler::Unimplemented, 4, MAX_MOLANG_QUERY_ARGUMENTS, Number, Unimplemented, Tick),
    RelativeBlockHasAnyTag => ("query.relative_block_has_any_tag", MolangQueryHandler::Unimplemented, 4, MAX_MOLANG_QUERY_ARGUMENTS, Number, Unimplemented, Tick),
    RemainingDurability => ("query.remaining_durability", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    RideBodyXRotation => ("query.ride_body_x_rotation", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    RideBodyYRotation => ("query.ride_body_y_rotation", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    RideHeadXRotation => ("query.ride_head_x_rotation", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    RideHeadYRotation => ("query.ride_head_y_rotation", MolangQueryHandler::Unimplemented, 0, 1, Number, Unimplemented, Tick),
    RiderBodyXRotation => ("query.rider_body_x_rotation", MolangQueryHandler::Unimplemented, 1, 1, Number, Unimplemented, Tick),
    RiderBodyYRotation => ("query.rider_body_y_rotation", MolangQueryHandler::Unimplemented, 1, 1, Number, Unimplemented, Tick),
    RiderHeadXRotation => ("query.rider_head_x_rotation", MolangQueryHandler::Unimplemented, 1, 1, Number, Unimplemented, Tick),
    RiderHeadYRotation => ("query.rider_head_y_rotation", MolangQueryHandler::Unimplemented, 1, 2, Number, Unimplemented, Tick),
    RollCounter => ("query.roll_counter", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    RotationToCamera => ("query.rotation_to_camera", MolangQueryHandler::Evaluator, 1, 1, Number, Implemented, Camera),
    Scoreboard => ("query.scoreboard", MolangQueryHandler::Unimplemented, 1, 1, Number, Unimplemented, Tick),
    ServerMemoryTier => ("query.server_memory_tier", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    ShakeAngle => ("query.shake_angle", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    ShakeTime => ("query.shake_time", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    ShieldBlockingBob => ("query.shield_blocking_bob", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    ShowBottom => ("query.show_bottom", MolangQueryHandler::Flag(ActorFlag::ShowBottom.wire_value()), 0, 0, Number, Implemented, Tick),
    SitAmount => ("query.sit_amount", MolangQueryHandler::FloatMetadata { key: ActorDataKey::SittingAmount.wire_value(), idle: 0.0 }, 0, 0, Number, Implemented, Tick),
    SkinId => ("query.skin_id", MolangQueryHandler::IntegerMetadata(ActorDataKey::SkinID.wire_value()), 0, 0, Number, Implemented, Tick),
    SleepRotation => ("query.sleep_rotation", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    SneezeCounter => ("query.sneeze_counter", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    Spellcolor => ("query.spellcolor", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    StandingScale => ("query.standing_scale", MolangQueryHandler::Evaluator, 0, 0, Number, Provisional, Tick),
    StateTime => ("query.state_time", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    StructuralIntegrity => ("query.structural_integrity", MolangQueryHandler::IntegerMetadata(ActorDataKey::StructuralIntegrity.wire_value()), 0, 0, Number, Implemented, Tick),
    SurfaceParticleColor => ("query.surface_particle_color", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    SurfaceParticleTextureCoordinate => ("query.surface_particle_texture_coordinate", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    SurfaceParticleTextureSize => ("query.surface_particle_texture_size", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    SwellAmount => ("query.swell_amount", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Swell),
    SwellingDir => ("query.swelling_dir", MolangQueryHandler::IntegerMetadata(ActorDataKey::SwellDirection.wire_value()), 0, 0, Number, Implemented, Tick),
    SwimAmount => ("query.swim_amount", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    TailAngle => ("query.tail_angle", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    TargetXRotation => ("query.target_x_rotation", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Rotation),
    TargetYRotation => ("query.target_y_rotation", MolangQueryHandler::Evaluator, 0, 0, Number, Provisional, Rotation),
    TextureFrameIndex => ("query.texture_frame_index", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    TicksSinceLastKineticWeaponHit => ("query.ticks_since_last_kinetic_weapon_hit", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    TimeOfDay => ("query.time_of_day", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    TimeSinceLastVibrationDetection => ("query.time_since_last_vibration_detection", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    TimeStamp => ("query.time_stamp", MolangQueryHandler::Evaluator, 0, 0, Number, Provisional, Tick),
    TimerFlag1 => ("query.timer_flag_1", MolangQueryHandler::Flag(ActorFlag::TimerFlag1.wire_value()), 0, 0, Number, Implemented, Tick),
    TimerFlag2 => ("query.timer_flag_2", MolangQueryHandler::Flag(ActorFlag::TimerFlag2.wire_value()), 0, 0, Number, Implemented, Tick),
    TimerFlag3 => ("query.timer_flag_3", MolangQueryHandler::Flag(ActorFlag::TimerFlag3.wire_value()), 0, 0, Number, Implemented, Tick),
    TotalEmitterCount => ("query.total_emitter_count", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    TotalParticleCount => ("query.total_particle_count", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    TouchOnlyAffectsHotbar => ("query.touch_only_affects_hotbar", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    TradeTier => ("query.trade_tier", MolangQueryHandler::IntegerMetadata(ActorDataKey::TradeTier.wire_value()), 0, 0, Number, Implemented, Tick),
    UnhappyCounter => ("query.unhappy_counter", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    Variant => ("query.variant", MolangQueryHandler::IntegerMetadata(ActorDataKey::Variant.wire_value()), 0, 0, Number, Implemented, Tick),
    VerticalSpeed => ("query.vertical_speed", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    WalkDistance => ("query.walk_distance", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    WingFlapPosition => ("query.wing_flap_position", MolangQueryHandler::Evaluator, 0, 0, Number, Implemented, Tick),
    WingFlapSpeed => ("query.wing_flap_speed", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
    YawSpeed => ("query.yaw_speed", MolangQueryHandler::Unimplemented, 0, 0, Number, Unimplemented, Tick),
}

/// Resolves each query symbol once; non-query slots retain no handler.
pub fn bind_molang_queries(symbols: &[MolangSymbol]) -> Box<[Option<MolangQuery>]> {
    symbols
        .iter()
        .map(|symbol| {
            (symbol.kind == MolangSymbolKind::Query)
                .then(|| MolangQuery::from_name(&symbol.identifier))
                .flatten()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retained_query_sources_are_named_protocol_ids() {
        for descriptor in MOLANG_QUERY_DESCRIPTORS {
            match descriptor.handler {
                MolangQueryHandler::Flag(bit) => {
                    assert!(ActorFlag::from_wire(bit).is_some(), "{}", descriptor.name)
                }
                MolangQueryHandler::IntegerMetadata(key)
                | MolangQueryHandler::FloatMetadata { key, .. } => assert!(
                    ActorDataKey::from_wire(key).is_some(),
                    "{}",
                    descriptor.name
                ),
                _ => {}
            }
        }
        assert_eq!(
            MolangQuery::IsEating.descriptor().handler,
            MolangQuery::IsGrazing.descriptor().handler
        );
    }

    /// These queries read the timer flags, not the actor flags that share their names.
    #[test]
    fn scenting_rising_and_feeling_happy_read_the_timer_flags() {
        for (query, flag) in [
            (MolangQuery::IsScenting, 115),
            (MolangQuery::IsRising, 116),
            (MolangQuery::IsFeelingHappy, 116),
        ] {
            let descriptor = query.descriptor();
            assert_eq!(
                descriptor.handler,
                MolangQueryHandler::Flag(flag),
                "{}",
                descriptor.name
            );
        }
    }

    #[test]
    fn item_remaining_use_duration_contract_accepts_optional_slot_and_range() {
        let descriptor = MolangQuery::ItemRemainingUseDuration.descriptor();
        assert_eq!(
            descriptor.arguments,
            MolangQueryArguments {
                minimum: 0,
                maximum: 2,
            }
        );
        assert_eq!(descriptor.handler, MolangQueryHandler::Evaluator);
        assert_eq!(descriptor.output, MolangQueryOutput::Number);
        assert_eq!(descriptor.support, MolangQuerySupport::Implemented);
    }

    #[test]
    fn query_bindings_keep_nonquery_slots_and_unimplemented_queries_distinct() {
        let symbols = [
            MolangSymbol {
                kind: MolangSymbolKind::Variable,
                identifier: "variable.phase".into(),
            },
            MolangSymbol {
                kind: MolangSymbolKind::Query,
                identifier: "query.is_levitating".into(),
            },
            MolangSymbol {
                kind: MolangSymbolKind::Query,
                identifier: "query.life_time".into(),
            },
        ];
        let bindings = bind_molang_queries(&symbols);
        assert_eq!(bindings[0], None);
        assert_eq!(bindings[1], Some(MolangQuery::IsLevitating));
        assert_eq!(
            bindings[1].unwrap().descriptor().support,
            MolangQuerySupport::Unimplemented
        );
        assert_eq!(bindings[2], Some(MolangQuery::LifeTime));
        assert_eq!(MolangQuery::from_name("query.not_admitted"), None);
    }

    #[test]
    fn query_contracts_have_ordered_unique_names_and_valid_argument_ranges() {
        assert!(MOLANG_QUERIES.windows(2).all(|pair| pair[0] < pair[1]));
        for descriptor in MOLANG_QUERY_DESCRIPTORS {
            assert!(descriptor.arguments.minimum <= descriptor.arguments.maximum);
            assert!(descriptor.arguments.maximum <= super::super::MAX_MOLANG_QUERY_ARGUMENTS);
            assert_eq!(
                MolangQuery::from_name(descriptor.name)
                    .unwrap()
                    .descriptor(),
                *descriptor
            );
            assert_eq!(
                descriptor.handler == MolangQueryHandler::Unimplemented,
                descriptor.support == MolangQuerySupport::Unimplemented
            );
        }
    }
}
