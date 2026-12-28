use assets::facts::entity::{EntityFact, EntityFacts, NativeEntityClass};
use hashbrown::{HashMap, HashSet};
use protocol_ids::{ActorDataKey, ActorFlag, PlayerFlag};
use std::num::NonZeroU64;

#[cfg(test)]
use protocol::ITEM_ACTOR_NETWORK_OFFSET;

mod aim_assist;
mod animated;
mod appearance_preparation;
mod colliders;
mod construction;
mod effect_members;
pub use colliders::{ActorCollider, ActorCollisionBounds};
pub use local_vehicle::{LocalVehicleFeed, VehicleRevision};
pub use rider_ticks::RiderSeats;
mod death_visibility;
mod local_presentation;
mod local_vehicle;
mod native_facts;
mod rider_ticks;
#[cfg(test)]
pub(crate) use appearance_preparation::MAX_APPEARANCES_PUBLISHED_PER_FRAME;

use protocol::{
    ActorAttribute, ActorEvent, ActorKind, ActorLinkEvent, ActorMetadataValue, ActorMoveEvent,
    ActorPositionOrigin, ActorProperty, ActorSpawnEvent, EquipmentEvent, ItemActorEvent,
    MAX_ACTOR_ATTRIBUTES, MAX_ACTOR_METADATA_ENTRIES, MAX_PLAYER_LIST_SKIN_BYTES, MovePlayerEvent,
    MovePlayerMode, PLAYER_NETWORK_OFFSET, PlayerListEntry, PlayerSkin, PlayerSkinUnavailable,
};

use crate::item::ItemStateStore;
use actor_animation::{ActorAnimationStore, ActorLifetimeId, MAX_ANIMATED_ACTORS};

/// Every tracked actor keeps an animation rig.
pub(crate) const MAX_TRACKED_ACTORS: usize = MAX_ANIMATED_ACTORS;
pub(crate) const MAX_TRACKED_PLAYERS: usize = 4_096;
pub(crate) const MAX_TRACKED_ACTOR_LINKS: usize = MAX_TRACKED_ACTORS;
pub(crate) const MAX_TRACKED_PLAYER_SKIN_BYTES: usize = MAX_PLAYER_LIST_SKIN_BYTES;

/// Remote swings and server animations admitted between completed ticks.
pub(crate) const MAX_ACTION_EVENTS_PER_TICK: usize = 4_096;

const DEFAULT_ACTOR_COLLISION_WIDTH: f32 = 0.6;
const DEFAULT_ACTOR_COLLISION_HEIGHT: f32 = 1.8;

/// A sleeping player's offset from its feet to its native actor-state position (its eye).
pub const SLEEPING_PLAYER_NETWORK_OFFSET: f32 = 0.2;
/// A vanilla falling block's network offset, for its vanilla box height.
const FALLING_BLOCK_HEIGHT: f32 = 0.98;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActorApplyResult {
    Inserted,
    Replaced,
    Updated,
    Removed,
    Reset,
    MissingActor,
    CapacityRejected,
    StaleSession,
    StaleSequence,
    StaleDimension,
}

/// Interpolation steps to each remote-actor absolute target and local Normal `MovePlayer`.
pub const ACTOR_INTERPOLATION_TICKS: u32 = 3;

/// Vertical origin contributions; default values describe collision-feet coordinates.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PoseYOrigin {
    spawn: f32,
    network: f32,
    /// Exact network height before the conversion to collision feet.
    native_y: Option<f32>,
}
impl PoseYOrigin {
    const SPAWN: Self = Self {
        spawn: 1.0,
        network: 0.0,
        native_y: None,
    };
    const NETWORK: Self = Self {
        spawn: 0.0,
        network: 1.0,
        native_y: None,
    };

    /// Blends origin contributions with the same fraction as the vertical position.
    fn interpolate(self, target: Self, fraction: f32) -> Self {
        Self {
            spawn: self.spawn + (target.spawn - self.spawn) * fraction,
            network: self.network + (target.network - self.network) * fraction,
            native_y: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ActorPose {
    /// Retains which vertical offsets contributed to this pose.
    pub y_origin: PoseYOrigin,
    pub position: [f32; 3],
    pub pitch: f32,
    pub yaw: f32,
    pub head_yaw: f32,
}

impl ActorPose {
    /// Applies only the offset deltas that contributed to this pose's vertical coordinate.
    fn shift_y(&mut self, network_delta: f32, spawn_delta: f32, network_offset: f32) {
        let delta = self.y_origin.network * network_delta + self.y_origin.spawn * spawn_delta;
        if let Some(native_y) = self.y_origin.native_y {
            let native_y = native_y + (delta - network_delta);
            self.y_origin.native_y = Some(native_y);
            self.position[1] = native_y - network_offset;
        } else if delta != 0.0 {
            self.position[1] += delta;
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ActorSnapshot {
    /// Dedicated hanging-picture state; ordinary AddActor spawns do not supply it.
    pub painting: Option<protocol::PaintingData>,
    pub unique_id: i64,
    pub runtime_id: u64,
    /// Spawn arrival, or the boundary that started a synthetic local actor's lifetime.
    /// Zero identifies the initial local lifetime created by session setup.
    pub spawn_revision: u64,
    /// Independently allocated render lifetime, including before a local spawn arrives.
    pub render_spawn_revision: NonZeroU64,
    pub movement_revision: u64,
    /// Arrival of the latest applied actor-data update, whatever it contained; zero before any.
    pub metadata_revision: u64,
    pub kind: ActorKind,
    /// Native facts copied at actor admission from its declared constructor.
    pub entity_fact: EntityFact,
    /// Resolved at packet admission; frame and ray paths read these numeric dispositions.
    pub interaction_traits: assets::interactions::EntityInteractionTraits,
    pub position: [f32; 3],
    pub velocity: [f32; 3],
    pub pitch: f32,
    pub yaw: f32,
    pub head_yaw: f32,
    pub previous_pose: ActorPose,
    pub received_pose: ActorPose,
    pub interpolation_ticks_remaining: u32,
    pub body_yaw: f32,
    pub on_ground: Option<bool>,
    pub teleported: bool,
    pub player_mode: Option<MovePlayerMode>,
    pub player_game_mode: Option<protocol::GameModeUpdate>,
    pub source_tick: Option<u64>,
    /// Accepted actor metadata, independent of local animation flags.
    pub metadata: HashMap<u32, ActorMetadataValue>,
    /// Supplied finite dimensions, with a separate arrival for each component.
    pub explicit_dimensions: ExplicitDimensions,
    /// Client-derived rendering flags, retired by the next received primary word.
    local_presentation_flags: Option<u64>,
    pub attributes: HashMap<std::sync::Arc<str>, ActorAttribute>,
    pub int_properties: HashMap<u32, i32>,
    pub float_properties: HashMap<u32, f32>,
    pub status: ActorStatus,
    pub(crate) dragon_animation: Option<Box<dragon_animation::State>>,
    /// Accumulated [`ActorDataKey::HitBox`] boxes; empty geometry uses the collision box.
    pub(crate) hitboxes: Option<std::sync::Arc<hitbox::State>>,
}

impl ActorSnapshot {
    /// The synced name tag, `InteractText` and `Actions` a scene-less NPC
    /// dialogue shows; a missing or non-string entry reads as `None`.
    #[must_use]
    pub fn npc_dialogue(&self) -> protocol::NpcActorDialogue<'_> {
        let text = |key: ActorDataKey| match self.metadata.get(&key.wire_value()) {
            Some(ActorMetadataValue::String(text)) => Some(text.as_ref()),
            _ => None,
        };
        protocol::NpcActorDialogue {
            name: text(ActorDataKey::Name),
            interact_text: text(ActorDataKey::InteractText),
            actions_json: text(ActorDataKey::Actions),
        }
    }

    /// Reads the server's packed spell RGB color as an opaque particle tint.
    #[must_use]
    pub fn spell_color(&self) -> [f32; 4] {
        let rgb = match self
            .metadata
            .get(&ActorDataKey::DataSpellCastingColor.wire_value())
        {
            Some(ActorMetadataValue::Int(value)) => *value as u32,
            _ => 0,
        };
        [
            ((rgb >> 16) & 0xff) as f32 / 255.0,
            ((rgb >> 8) & 0xff) as f32 / 255.0,
            (rgb & 0xff) as f32 / 255.0,
            1.0,
        ]
    }

    /// Whether damage or ordinary mob death applies the red actor overlay.
    #[must_use]
    pub fn hurt_overlay_active(&self) -> bool {
        if self.is_dying_dragon() {
            self.status.hurt_time > 0 && !self.status.skip_red_flash
        } else {
            self.status.overlay_active()
        }
    }

    /// Dragons retain their authored death pose while ordinary mobs tip onto their side.
    #[must_use]
    pub fn death_rotation_progress(&self, partial_tick: f32) -> Option<f32> {
        if self.is_dying_dragon() {
            None
        } else {
            self.status.death_progress(partial_tick)
        }
    }

    pub(crate) fn is_dying_dragon(&self) -> bool {
        self.status.dead && self.entity_fact.native_class == NativeEntityClass::EnderDragon
    }

    /// Vanilla velocity units (blocks/tick) for tick-driven engine animation.
    #[must_use]
    pub fn native_velocity(&self) -> [f32; 3] {
        self.status.native_velocity
    }

    fn current_pose(&self) -> ActorPose {
        ActorPose {
            y_origin: self.status.movement_interpolation.current_y_origin,
            position: self.position,
            pitch: self.pitch,
            yaw: self.yaw,
            head_yaw: self.head_yaw,
        }
    }

    /// The pose a rider getting off is placed from: the target the mount still moves toward,
    /// or where it stands.
    fn exit_pose(&self) -> ActorPose {
        if self.interpolation_ticks_remaining > 0 {
            self.received_pose
        } else {
            self.current_pose()
        }
    }

    /// The native origin a rider getting off is placed from.
    #[must_use]
    pub fn exit_origin(&self) -> [f32; 3] {
        self.exit_pose()
            .native_position(self.network_position_offset())
    }

    /// The way from where the mount last stood to [`Self::exit_origin`], whose heading orders
    /// the sides a rider gets off on.
    #[must_use]
    pub fn exit_motion(&self) -> [f32; 3] {
        let to = self.exit_pose().position;
        std::array::from_fn(|axis| to[axis] - self.previous_pose.position[axis])
    }

    fn set_current_pose(&mut self, pose: ActorPose) {
        self.status.movement_interpolation.current_y_origin = pose.y_origin;
        self.position = pose.position;
        self.pitch = pose.pitch;
        self.yaw = pose.yaw;
        self.head_yaw = pose.head_yaw;
    }

    /// The server-set render scale (metadata `Scale`), multiplying the model's own scale; an
    /// absent, non-finite or negative value reads 1. Zero hides the body while retaining its actor.
    #[must_use]
    pub fn render_scale(&self) -> f32 {
        match self.metadata.get(&ActorDataKey::Scale.wire_value()) {
            Some(ActorMetadataValue::Float(scale)) if scale.is_finite() && *scale >= 0.0 => *scale,
            _ => 1.0,
        }
    }

    /// Whether invisibility hides this actor's body after applying its rendering override.
    #[must_use]
    pub fn is_invisible(&self) -> bool {
        self.flag(ActorFlag::Invisible.wire_value())
            && !self.flag(ActorFlag::RenderWhenInvisible.wire_value())
    }

    #[must_use]
    pub fn is_sneaking(&self) -> bool {
        self.flag(ActorFlag::Sneaking.wire_value())
    }

    #[must_use]
    pub fn is_gliding(&self) -> bool {
        self.flag(ActorFlag::Gliding.wire_value())
    }

    /// Whether this actor is in its Riptide spin pose.
    pub fn is_spinning(&self) -> bool {
        self.flag(ActorFlag::DamageNearbyMobs.wire_value())
    }

    #[must_use]
    pub fn is_sleeping(&self) -> bool {
        self.player_is_sleeping()
    }

    pub(crate) fn player_is_sleeping(&self) -> bool {
        let player_flags = self.metadata.get(&ActorDataKey::PlayerFlags.wire_value()).is_some_and(
            |value| matches!(value, ActorMetadataValue::Byte(flags) if (*flags as u8) & PlayerFlag::Sleeping.wire_value() != 0),
        );
        player_flags || self.flag(ActorFlag::Sleeping.wire_value())
    }

    /// Whether the rendered actor uses its held item, including a local visual pose.
    #[must_use]
    pub fn is_using_item(&self) -> bool {
        self.flag(ActorFlag::UsingItem.wire_value())
    }

    /// Whether the server marks this actor enchanted, as it does for a thrown enchanted trident.
    #[must_use]
    pub fn is_enchanted(&self) -> bool {
        self.flag(ActorFlag::Enchanted.wire_value())
    }

    /// Whether the actor's sheared flag is set, as shearing a snow golem does.
    #[must_use]
    pub fn is_sheared(&self) -> bool {
        self.flag(ActorFlag::Sheared.wire_value())
    }

    /// Whether passengers and fellow riders can pick the actor despite the ride between them.
    #[must_use]
    pub fn is_pickable_by_passengers(&self) -> bool {
        self.flag(ActorFlag::PassengerCanPick.wire_value())
    }

    /// Whether rays starting inside the actor's box pass through it.
    #[must_use]
    pub fn is_unpickable_from_inside(&self) -> bool {
        self.flag(ActorFlag::NotPickableFromInside.wire_value())
    }

    /// Reads a rendering flag, including the local rig's visual primary word.
    pub(crate) fn flag(&self, bit: u32) -> bool {
        if bit < u64::BITS
            && let Some(flags) = self.local_presentation_flags
        {
            return flags & (1_u64 << bit) != 0;
        }
        let (key, bit) = if bit < 64 {
            (ActorDataKey::Flags.wire_value(), bit)
        } else if bit < 128 {
            (ActorDataKey::FlagsTwo.wire_value(), bit - 64)
        } else if bit < 192 {
            (ActorDataKey::FlagsThird.wire_value(), bit - 128)
        } else {
            return false;
        };
        match self.metadata.get(&key) {
            Some(ActorMetadataValue::Flags(flags) | ActorMetadataValue::FlagsExtended(flags)) => {
                flags & (1_u64 << bit) != 0
            }
            _ => false,
        }
    }

    /// A falling block's network offset follows its box as the Scale metadata sizes it: half a
    /// block for the vanilla box, none for an empty box or a near-zero scale, so a text host
    /// built on a falling block stays at the position its server sends.
    fn falling_block_network_offset(&self) -> f32 {
        let height = match self.metadata.get(&ActorDataKey::Height.wire_value()) {
            Some(ActorMetadataValue::Float(height)) if height.is_finite() && *height >= 0.0 => {
                *height
            }
            _ => FALLING_BLOCK_HEIGHT,
        };
        let offset =
            self.entity_fact.network_y_offset * height * self.render_scale() / FALLING_BLOCK_HEIGHT;
        if offset.is_finite() {
            offset
        } else {
            self.entity_fact.network_y_offset
        }
    }

    fn primed_tnt_network_offset(&self) -> f32 {
        self.metadata
            .get(&ActorDataKey::Height.wire_value())
            .and_then(|value| match value {
                ActorMetadataValue::Float(height) if height.is_finite() && *height > 0.0 => {
                    Some(*height * 0.5)
                }
                _ => None,
            })
            .unwrap_or(self.entity_fact.network_y_offset)
    }

    fn is_falling_block(&self) -> bool {
        self.entity_fact.native_class == NativeEntityClass::FallingBlock
    }

    /// Constructors whose spawn positions carry the same vertical offset as their movement.
    fn spawn_network_offset(&self) -> f32 {
        if matches!(
            self.entity_fact.native_class,
            NativeEntityClass::FallingBlock | NativeEntityClass::Boat | NativeEntityClass::Minecart
        ) {
            self.network_position_offset()
        } else {
            0.0
        }
    }

    /// Applies metadata and records the arrival revision of explicit dimensions.
    fn apply_metadata(
        &mut self,
        metadata: &[protocol::ActorMetadata],
        sequence: u64,
        hitbox_budget: &mut hitbox::Budget,
    ) -> bool {
        let previous_offset = self.network_position_offset();
        let mut rejected = false;
        for metadata in metadata {
            // The sentinel preserves the last effective always-show value.
            if metadata.key == ActorDataKey::AlwaysShowNameTag.wire_value()
                && matches!(metadata.value, ActorMetadataValue::Byte(-1))
            {
                continue;
            }
            if self.metadata.len() >= MAX_ACTOR_METADATA_ENTRIES
                && !self.metadata.contains_key(&metadata.key)
            {
                rejected = true;
                continue;
            }
            if metadata.key == ActorDataKey::FuseTime.wire_value() {
                self.status.fuse_age_ticks = self.status.age_ticks;
            }
            if metadata.key == ActorDataKey::HitBox.wire_value() {
                rejected |= hitbox_budget.apply(&mut self.hitboxes, &metadata.value);
            }
            if metadata.key == ActorDataKey::Flags.wire_value() {
                self.local_presentation_flags = None;
            }
            self.explicit_dimensions.record(metadata, sequence);
            self.metadata.insert(metadata.key, metadata.value.clone());
        }
        // Falling-block size changes keep the network origin fixed. Other actors retain
        // their existing feet anchors.
        let offset = self.network_position_offset();
        if offset != previous_offset {
            if self.is_falling_block() {
                self.shift_poses_y(previous_offset - offset, previous_offset - offset);
            } else {
                self.clear_native_heights();
            }
        }
        let burning = self.is_on_fire();
        self.status.fire.observe(burning, self.status.age_ticks);
        rejected
    }

    fn apply_attributes(&mut self, attributes: &[ActorAttribute]) -> bool {
        let mut rejected = false;
        for attribute in attributes {
            if self.attributes.len() >= MAX_ACTOR_ATTRIBUTES
                && !self.attributes.contains_key(&attribute.name)
            {
                rejected = true;
                continue;
            }
            if &*attribute.name == protocol_ids::Attribute::Movement.wire_name() {
                self.status.movement_speed =
                    crate::MovementSpeedAttribute::from_attribute(attribute);
            }
            self.attributes
                .insert(attribute.name.clone(), attribute.clone());
        }
        rejected
    }

    /// Merge valid updates by shared index, preserving untouched and rejected slots.
    fn apply_properties(
        &mut self,
        registry: &properties::PropertyRegistry,
        values: &[ActorProperty],
    ) -> bool {
        if values.is_empty() {
            return false;
        }
        let (limit, accepted) = registry.normalized(&self.kind, values);
        let mut rejected = false;
        for property in accepted {
            let index = properties::index(&property);
            if self.int_properties.len() + self.float_properties.len() >= limit
                && !self.int_properties.contains_key(&index)
                && !self.float_properties.contains_key(&index)
            {
                rejected = true;
                continue;
            }
            match property {
                ActorProperty::Int { index, value } => {
                    self.float_properties.remove(&index);
                    self.int_properties.insert(index, value);
                }
                ActorProperty::Float { index, value } => {
                    self.int_properties.remove(&index);
                    self.float_properties.insert(index, value);
                }
            }
        }
        rejected
    }

    /// Keep compatible values when a schema changes and discard stale wire slots.
    fn reconcile_properties(
        &mut self,
        old: Option<&properties::Schema>,
        schema: &properties::Schema,
    ) {
        use ActorProperty::{Float, Int};
        self.int_properties.retain(|&index, slot| {
            let value = *slot;
            let Some(Int { value, .. }) = schema.revalidate(old, Int { index, value }) else {
                return false;
            };
            *slot = value;
            true
        });
        self.float_properties.retain(|&index, slot| {
            let value = *slot;
            let Some(Float { value, .. }) = schema.revalidate(old, Float { index, value }) else {
                return false;
            };
            *slot = value;
            true
        });
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerProfile {
    /// The spawned entity ID when the player's actor is known, otherwise the listed one.
    pub unique_id: i64,
    /// The entity ID the player list sent, which player locations are cleared by.
    pub listed_unique_id: i64,
    pub username: std::sync::Arc<str>,
    pub verified: bool,
    /// Decimal Xbox user ID, empty when the server sent none.
    pub xuid: std::sync::Arc<str>,
    pub skin: PlayerSkin,
}

/// Numerical registry identities of the local player's own slots; zero means empty.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LocalSlotIds {
    /// Helmet, chestplate, leggings, boots, body.
    pub armor: [i32; protocol::ARMOR_SLOTS as usize],
    pub hotbar: [i32; 9],
    pub inventory: [i32; 27],
}

/// Client-authored identity and pose for the local rig. The skin backs a synthetic profile;
/// a server appearance takes priority unless `prefer_client_skin` explicitly overrides it.
#[derive(Debug, Clone, PartialEq)]
pub struct LocalPlayerFeed {
    /// Committed local mode used by authored player render controllers.
    pub game_mode: Option<protocol::PlayerGameMode>,
    pub uuid: [u8; 16],
    pub username: std::sync::Arc<str>,
    /// The client's own skin, uploaded at login and shown on the local body and HUD paperdoll.
    pub skin: PlayerSkin,
    /// Uses the client appearance locally while retaining any server profile for restoration.
    pub prefer_client_skin: bool,
    pub position: [f32; 3],
    /// Native simulation displacement per tick, passed through from `sim::PlayerState`.
    pub velocity: [f32; 3],
    pub on_ground: bool,
    /// Active flight from the client's completed movement mode, rather than server abilities.
    pub flying: bool,
    /// Predicted elytra glide; overrides the streamed gliding flag on the local rig.
    pub gliding: bool,
    /// Predicted swimming pose; overrides the streamed swimming flag on the local rig.
    pub swimming: bool,
    /// Predicted Riptide spin pose, independent of swimming and gliding.
    pub spinning: bool,
    /// Consecutive completed gliding ticks, which ease the body into its glide tilt.
    pub fall_fly_ticks: u32,
    /// Look-input yaw driving the body target, not the camera boom.
    pub yaw: f32,
    pub head_yaw: f32,
    pub pitch: f32,
    /// Identifiers of the client-owned main-hand and off-hand items.
    pub main_hand: Option<std::sync::Arc<str>>,
    pub off_hand: Option<std::sync::Arc<str>>,
    /// Occupied local armor-container slots, independent of item admission and hands.
    pub equipment_count: u8,
    /// What the armor and inventory slots hold, for the queries that name a slot.
    pub slot_network_ids: LocalSlotIds,
    /// Numerical registry identities for the main hand and off hand; zero means empty.
    pub held_network_ids: [i32; 2],
    /// The main-hand stack's data value.
    pub main_hand_metadata: u32,
    /// Main-hand and off-hand stack facts whose change re-equips the item.
    pub held_variants: [actor_animation::StackVariant; 2],
    /// Positive server identity for the selected stack, if one is available.
    pub main_hand_stack_id: Option<i32>,
    /// Selected hotbar slot; equal stacks in different slots still re-equip.
    pub main_hand_slot: u8,
    /// Current Bedrock swing duration, recalculated from the active effects each tick.
    pub bedrock_swing_ticks: i32,
    /// Current Java swing duration, which excludes Conduit Power.
    pub java_swing_ticks: i32,
    /// Snaps the pose and resets the rig instead of interpolating.
    pub teleported: bool,
    /// The camera renders from the player's eyes; selects the first-person render controller.
    pub first_person: bool,
    /// View-bobbing preference driving the local player's authored hand animations.
    pub view_bobbing: bool,
    /// Predicted movement state; overrides the streamed sneak and sprint flags on the local rig.
    pub sneaking: bool,
    pub sprinting: bool,
    pub item_use: LocalItemUse,
}

/// Predicted use of the held item; only items the client can animate without the server.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LocalItemUse {
    /// The held item is not predicted; the streamed flags stand.
    #[default]
    Unpredicted,
    /// A predicted item is held but not in use.
    Idle,
    /// A predicted item is in use.
    Using,
    /// Gameplay's selected-stack clock, including charge-duration modifiers and loaded state.
    Predicted {
        elapsed_ticks: Option<u32>,
        max_ticks: u32,
        charged: bool,
    },
}

/// Identifies one state of an actor's snapshot and its rig, including whether its appearance is
/// ready to draw the rig. Any change those can observe gives a different value, except the rig's
/// local frame fractions (see [`actor_animation::PresentationRevision`]); a value may also change
/// when nothing observable did. Frame samples also read the camera, which
/// [`ActorStore::view_revision`] identifies.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct ActorPresentationRevision {
    /// The actor's runtime id with its process-wide stamp, so revisions of different actors or
    /// stores never compare equal.
    runtime_id: u64,
    actor: u64,
    rig: Option<actor_animation::PresentationRevision>,
    /// Whether the appearance admits the rig: a preparing first appearance withdraws it without
    /// touching the rig or snapshot.
    appearance_ready: bool,
}

/// Shows the owning actor and rig; the process-wide stamps identify moments, not state, so equal
/// states print alike.
impl std::fmt::Debug for ActorPresentationRevision {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ActorPresentationRevision")
            .field("runtime_id", &self.runtime_id)
            .field("rig", &self.rig)
            .field("appearance_ready", &self.appearance_ready)
            .finish_non_exhaustive()
    }
}

/// Held items and swing state of the client-fed local player.
#[derive(Debug)]
struct LocalHands {
    /// Held items of the client-fed local player, which the item store never tracks.
    local_hands: [Option<std::sync::Arc<str>>; 2],
    local_equipment_count: u8,
    local_slot_ids: LocalSlotIds,
    local_slot_items: Option<(
        std::sync::Arc<()>,
        std::sync::Arc<actor_animation::SlotItems>,
    )>,
    local_held_network_ids: [i32; 2],
    local_main_metadata: u32,
    local_held_variants: [actor_animation::StackVariant; 2],
    local_main_stack_id: Option<i32>,
    local_main_slot: u8,
    local_item_use: LocalItemUse,
    local_bedrock_swing_ticks: i32,
    local_java_swing_ticks: i32,
}

/// Client-fed profile standing in while the player list has no self entry.
#[derive(Debug)]
struct SyntheticLocalProfile {
    /// Key of the synthetic local-player profile, present only while the player list carries no
    /// self entry; cleared when a real echo takes over or the actor set is reset.
    synthetic_local_uuid: Option<[u8; 16]>,
    /// Last client-fed appearance, separate from server replacements of its profile.
    synthetic_local_skin: Option<[u8; 32]>,
    /// Avoids rehashing an unchanged client-fed skin on every pose feed.
    local_skin_fingerprints: profiles::SkinFingerprintMemo,
    /// A client skin that could not fit the profile budget is retried on later feeds.
    synthetic_local_skin_pending: bool,
    /// Monotonic spawn/movement revision for the client-fed local player actor.
    synthetic_local_revision: u64,
}

/// Local health, damage and death facts, partly carried across dimension changes.
#[derive(Debug)]
struct LocalVitals {
    /// Health admitted before the client-fed local actor is created.
    pending_local_health: Option<ActorAttribute>,
    pending_local_damage: Option<local_health::PendingLocalDamage>,
    local_health_skips: u64,
    /// The local player's last-death data held while its actor is absent (a dimension change),
    /// since servers need not resend it.
    pending_local_death: Vec<protocol::ActorMetadata>,
    /// Server PlayerSpawn has enabled local health-drop animations in this session.
    local_player_spawned: bool,
    /// Latest local-player knockback `(sequence, [x, z])`, for hurt direction inference.
    local_knockback: Option<(u64, [f32; 2])>,
}

/// Latest client-fed local actor state and what waits for that actor.
#[derive(Debug)]
struct LocalActorFeed {
    pending_local_actor: Option<ActorSnapshot>,
    local_actor_revision: u64,
    /// Arm swings the server sent for the local player, waiting for its swing tracker.
    local_server_swings: Vec<Option<std::sync::Arc<str>>>,
    /// Whether the local player's own rig should render first-person; set by each pose feed.
    local_first_person: bool,
    local_view_dirty: bool,
    local_view_bobbing: bool,
    local_flying: bool,
}

/// Camera and presentation facts frame samples read.
#[derive(Debug)]
struct ActorView {
    /// Advances whenever the camera rotation or position frame samples read changes.
    view_revision: tracked_actors::ViewStamp,
    /// View `[pitch, yaw]` in degrees, sampled into each animation tick.
    camera_rotation: [f32; 2],
    /// View world position, sampled into each animation tick.
    camera_position: [f32; 3],
    /// The level's day time in ticks, sampled into each animation tick.
    world_time: Option<i64>,
    /// Rigs outside this view hold their pose instead of animating.
    animation_view: Option<actor_animation::ActorAnimationView>,
    combat_visuals: render_api::CombatVisuals, // The player's selected attack rules.
}

/// Ride links, seats and the locally steered vehicle.
#[derive(Debug)]
struct Riding {
    rider_to_ridden: HashMap<i64, i64>,
    max_actor_links: usize,
    /// The vehicle the local player steers, whose pose the client predicts.
    local_vehicle: local_vehicle::LocalVehicle,
    drawn_mount: rider_ticks::DrawnMount,
    /// Each vehicle's passenger list in vanilla's order, including linked riders whose actors
    /// do not exist yet; the inverse of `rider_to_ridden`.
    vehicle_riders: HashMap<i64, Vec<i64>>,
    /// Riders linked since the last actor tick, which board in link order when they spawn
    /// before it.
    tick_links: mount::TickLinks,
    /// Seat descriptor per mount, for riders that stream no seat offset.
    seat_bindings: HashMap<u64, Option<u32>>,
    seat_bases: HashMap<std::sync::Arc<str>, Option<u32>>,
    scratch: RidingScratch,
}

/// Riding facts of one tick, by unique id, refilled in place so steady ticks do not allocate.
#[derive(Debug, Default)]
struct RidingScratch {
    /// Whether each ridden actor carries a rider, and a player rider.
    riders: HashMap<i64, (bool, bool)>,
    /// The seat facing of each rider in a locked seat.
    facings: HashMap<i64, f32>,
}

/// Listed and retained player profiles with their limits.
#[derive(Debug)]
struct PlayerRoster {
    max_players: usize,
    max_player_skin_bytes: usize,
    retained_player_skin_bytes: usize,
    players: HashMap<[u8; 16], PlayerProfile>,
    /// Appearances of spawned players removed from the roster, retained until despawn.
    unlisted_players: HashMap<[u8; 16], PlayerProfile>,
    ready_appearances: appearance_preparation::ReadyAppearances,
}

/// Events awaiting a presentation consumer.
#[derive(Debug)]
struct ActorNotices {
    /// Status events awaiting a particle or sound consumer.
    status_notices: Vec<ActorStatusNotice>,
    pickup_visuals: Vec<dropped::PickupVisual>,
    particle_effects: crate::ParticleQueue,
    synchronized_audio: synchronized_audio::SynchronizedAudio,
}

/// Counts of odd server data skipped or substituted.
#[derive(Debug)]
struct IngestSkips {
    ignored_movement_components: u64,
    actor_identifier_skips: u64,
    painting_motive_fallbacks: u64,
    player_game_mode_skips: u64,
}

/// Session and pack facts actors resolve against.
#[derive(Debug)]
struct ActorFacts {
    world_default_game_mode: Option<protocol::PlayerGameMode>,
    entity_assets: Option<std::sync::Arc<assets::RuntimeEntityAssets>>,
    custom_actor_facts: HashMap<std::sync::Arc<str>, EntityFact>,
    /// The session's wire runtime id for air, as synced block metadata encodes it.
    air_block_network_id: Option<u32>,
    property_registry: properties::PropertyRegistry,
}

/// Sparse session state, including immutable prepared appearances; GPU resources stay in presentation.
#[derive(Debug)]
pub(crate) struct ActorStore {
    session_id: u64,
    dimension: i32,
    latest_sequence: u64,
    max_actors: usize,
    roster: PlayerRoster,
    skips: IngestSkips,
    facts: ActorFacts,
    actors: tracked_actors::TrackedActors,
    hitbox_budget: hitbox::Budget,
    effect_members: effect_members::EffectMembers,
    unique_to_runtime: HashMap<i64, u64>,
    riding: Riding,
    animation: ActorAnimationStore,
    items: ItemStateStore,
    actions_this_tick: usize, // at most MAX_ACTION_EVENTS_PER_TICK
    remote_state_excluded_runtime_id: Option<u64>,
    /// The local player's persistent id, known from the session start before its actor exists.
    local_unique_id: Option<i64>,
    /// The login UUID the server lists the local player under; `None` when it is unknown.
    local_uuid: Option<[u8; 16]>,
    vitals: LocalVitals,
    local_feed: LocalActorFeed,
    /// Last allocated render lifetime; authority arrivals use a separate sequence.
    render_spawn_revision: u64,
    synthetic: SyntheticLocalProfile,
    /// Staged vehicle and collision motion, sorted by runtime id and reused across frames.
    pick_states: Vec<movement_interpolation::PickState>,
    picks_ahead: bool,
    hands: LocalHands,
    view: ActorView,
    notices: ActorNotices,
}

pub use synchronized_audio::ROCKET_LAUNCH_EVENT;

mod cloud_particles;
pub(crate) mod creeper;
mod crystal_beam;
pub use crystal_beam::CrystalBeamView;
pub(crate) mod dragon_animation;
mod dragon_beam;
mod dragon_death;
mod loyalty_rope;
pub use dragon_death::DragonDeathView;
pub use loyalty_rope::LoyaltyRopeView;
mod dragon_fireball_particles;
mod dragon_particles;
mod dropped;
mod entities;
mod fire;
mod hitbox;
mod hurt;
mod last_death;
mod local_health;
mod wither_particles;
pub use local_health::DEFAULT_PLAYER_HEALTH;
mod dimensions;
mod lifecycle;
pub use dimensions::{DimensionWrite, ExplicitDimensions};
mod movement_flags;
mod unspawned_local;
pub use movement_flags::MovementFlagUpdate;
mod lightning;
mod mob_effect_particles;
mod mount;
mod movement_interpolation;
#[cfg(test)]
mod painting_tests;
mod paintings;
mod placement;
mod projectile;
pub(crate) mod properties;
mod query;
mod shadow;
mod shulker;
mod spatial;
pub use spatial::MIN_COLLISION_DIMENSION;
mod synchronized_audio;
mod terrain_interlock;
mod tracked_actors;

pub use dropped::{DroppedItemView, MAX_DROPPED_ITEM_COPIES, dropped_item_copy_count};
pub use entities::{
    BlockEntityCandidate, BlockEntityKind, BlockEntityView, RopeKind, RopeView, tnt_presentation,
};
pub use hitbox::ActorHitBoxes;
pub use hurt::{
    ActorDamageState, ActorMovementEffects, ActorPickup, ActorStatus, ActorStatusNotice,
    DEATH_DURATION_TICKS, FishingHookPose, HURT_DURATION_TICKS, HURT_OVERLAY_ALPHA,
    MAX_STATUS_NOTICES, PICKUP_DURATION_TICKS,
};
pub use lightning::LightningBoltView;
pub use placement::{ActorFluidProbe, RideSeat, SeatViewLock, seat_world_offset};
pub use properties::PropertyDefault;
pub use shadow::ActorShadowCaster;

fn retained_skin_bytes(skin: &PlayerSkin) -> usize {
    match skin {
        PlayerSkin::Standard(skin) => {
            skin.rgba8.len()
                + skin.cape.as_ref().map_or(0, |cape| cape.rgba8.len())
                + skin
                    .geometry
                    .as_ref()
                    .map_or(0, |geometry| geometry.byte_len())
        }
        PlayerSkin::Unavailable(_) => 0,
    }
}

fn event_dimension(event: &ActorEvent) -> Option<i32> {
    match event {
        ActorEvent::Spawn(event)
        | ActorEvent::PlayerSpawn { spawn: event, .. }
        | ActorEvent::PaintingSpawn { spawn: event, .. } => Some(event.dimension),
        ActorEvent::Remove(event) => Some(event.dimension),
        ActorEvent::Move(event) => Some(event.dimension),
        ActorEvent::Metadata(event) => Some(event.dimension),
        ActorEvent::Attributes(event) => Some(event.dimension),
        ActorEvent::PlayerList(_)
        | ActorEvent::Skin { .. }
        | ActorEvent::Status(_)
        | ActorEvent::TakeItem(_)
        | ActorEvent::Identifiers(_) => None,
    }
}

#[cfg(test)]
mod animation_tests;
#[cfg(test)]
mod local_presentation_tests;
#[cfg(test)]
mod local_tests;
mod player_appearance;
mod profiles;
#[cfg(test)]
mod riding_tests;
#[cfg(test)]
mod roster_identity_tests;
mod skin_update;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod vehicle_control_tests;

#[cfg(test)]
mod projectile_tests;

#[cfg(test)]
mod review_tests;

#[cfg(test)]
mod terrain_interlock_tests;

#[cfg(test)]
mod velocity_tests;

#[cfg(test)]
mod movement_duration_tests;

#[cfg(test)]
mod scale_tests;

#[cfg(test)]
mod sleep_tests;

#[cfg(test)]
mod bounds_tests;

#[cfg(test)]
mod hitbox_tests;

#[cfg(test)]
mod dimensions_tests;
#[cfg(test)]
mod movement_flags_tests;

#[cfg(test)]
mod visibility_tests;

mod display;
pub use display::{DisplayActorStore, MAX_DISPLAY_ACTORS};
