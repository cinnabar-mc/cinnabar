//! Local ability, hunger and equipment facts that gate movement modes.

use client_world::game_mode_capabilities::{FlightAuthority, ability_bit, resolved_layer};
use inventory::inventory_ledger::InventoryTarget;
use protocol::AbilitiesUpdate;
use protocol_ids::Enchantment;

use super::control_modes::SPRINT_HUNGER_FLOOR;
use player_state::PlayerState;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LocalMovementFacts {
    /// The committed mode forces flight and skips terrain contact.
    pub spectator: bool,
    /// Collision bypass does not select a travel mode or grant other permissions.
    pub no_clip: bool,
    pub immobile: bool,
    pub input_locks: protocol::ClientInputLocks,
    pub vertical_physics: sim::VerticalPhysics,
    pub push_towards_closest_space: bool,
    pub ride: Option<super::RideKind>,
    /// The mount's identity, known even before its actor is; set exactly when `ride` is.
    pub mount_unique_id: Option<i64>,
    /// Runtime identity of the retained mount, when its actor is available.
    pub mount_runtime_id: Option<u64>,
    pub ride_seat: Option<[f32; 3]>,
    /// The seat for each tick a frame can run, as the mount moves between them.
    pub ride_seats: Option<client_world::RiderSeats>,
    /// The retained mount's placement, which places the player when it gets off.
    pub mount: Option<MountFacts>,
    /// The vehicle the player steers from its controlling seat.
    pub vehicle: Option<super::vehicle::SteeredVehicle>,
    /// The current vehicle selects the local player as its controller.
    pub vehicle_controlled_locally: bool,
    /// A tick the player jumps in ends its ride.
    pub jump_leaves_mount: bool,
    /// Abilities permit flight.
    pub can_fly: bool,
    pub flight: FlightAuthority,
    pub ability_sequence: Option<u64>,
    pub fly_speed: Option<f64>,
    pub vertical_fly_speed: Option<f64>,
    pub creative_flight: bool,
    pub elytra_ready: bool,
    /// Effective Instabuild ability after mode defaults and ability layers.
    pub instabuild: bool,
    pub can_stand_on_snow: bool,
    pub depth_strider: u8,
    pub soul_speed: u8,
    pub swift_sneak: u8,
    /// Hunger bars sprinting on foot, and all but a camel's driver while riding.
    pub sprint_blocked: bool,
    pub sprint_start_blocked: bool,
    /// Native swim continuation stops without usable food above the sprint floor,
    /// unless the movement abilities permit flight.
    pub swim_hunger_blocked: bool,
}

impl LocalMovementFacts {
    /// Whether the client places the player when it gets off its mount, rather than leaving
    /// that to the server.
    #[must_use]
    pub fn client_places_dismount(&self) -> bool {
        self.mount.is_some_and(|mount| !mount.server_owns_dismount)
    }

    /// These facts with the player riding nothing, as [`read`] gives them once the player got
    /// off on the client.
    #[must_use]
    pub fn off_mount(self) -> Self {
        Self {
            ride: None,
            mount_unique_id: None,
            mount_runtime_id: None,
            ride_seat: None,
            ride_seats: None,
            mount: None,
            vehicle: None,
            vehicle_controlled_locally: false,
            sprint_blocked: self.swim_hunger_blocked,
            jump_leaves_mount: false,
            ..self
        }
    }
}

/// Where the player's mount is and how it moves, as getting off it reads them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MountFacts {
    /// The mount's native origin where its interpolation ends, which a boat or minecart keeps
    /// above its feet.
    pub position: [f32; 3],
    /// The way to `position` from where the mount last stood.
    pub motion: [f32; 3],
    /// The rider's seat feet with the mount at `position`.
    pub seat: Option<[f32; 3]>,
    /// The server's scale of the player's own box.
    pub rider_scale: f32,
    /// Only the server moves riders off this mount.
    pub server_owns_dismount: bool,
}

/// Retaining the decoder's input prevents address reuse and forces edits to copy the bytes.
#[derive(Default)]
pub struct EquipmentEnchantments {
    boots: CachedLevels<2>,
    leggings: CachedLevels<1>,
}

type CachedLevels<const N: usize> = Option<(std::sync::Arc<[u8]>, [u8; N])>;

/// Uses the protocol decoder's first-match and malformed-data rules on a cache miss.
fn levels<const N: usize>(
    cached: &mut CachedLevels<N>,
    stack: Option<&protocol::NetworkItemStack>,
    enchantments: [Enchantment; N],
) -> [u8; N] {
    let Some(stack) = stack else {
        *cached = None;
        return [0; N];
    };
    if let Some((bytes, values)) = cached
        && std::sync::Arc::ptr_eq(bytes, &stack.extra_data)
    {
        return *values;
    }
    let values = enchantments.map(|enchantment| {
        protocol::item_enchantment_level(&stack.extra_data, i16::from(enchantment.wire_value()))
            .unwrap_or(0)
    });
    *cached = Some((stack.extra_data.clone(), values));
    values
}

/// Reads movement facts without retaining equipment between calls.
pub fn read(
    player: Option<&PlayerState>,
    stream: &impl crate::GameplayWorld,
    item_in_use: bool,
) -> LocalMovementFacts {
    read_cached(
        player,
        stream,
        item_in_use,
        &mut EquipmentEnchantments::default(),
    )
}

/// Reads current movement state, reusing decoded levels for unchanged armor bytes.
pub fn read_cached(
    player: Option<&PlayerState>,
    stream: &impl crate::GameplayWorld,
    item_in_use: bool,
    equipment: &mut EquipmentEnchantments,
) -> LocalMovementFacts {
    let Some(player) = player else {
        return LocalMovementFacts::default();
    };
    let armor = |slot| {
        player
            .inventory
            .ledger()
            .target_stack(InventoryTarget::Armor(slot))
    };
    let boots = armor(3);
    let elytra_ready = armor(1)
        .filter(|item| !item.is_empty())
        .is_some_and(|chestplate| {
            let traits = player
                .inventory
                .item_facts()
                .get(chestplate.network_id)
                .traits;
            traits.contains(assets::facts::ItemTraits::GLIDER)
                && stream
                    .canonical_item_stack(chestplate)
                    .is_some_and(|stack| {
                        elytra_flies(
                            &stack,
                            traits,
                            player.inventory.local_armor_damage_corrections()[1],
                        )
                    })
        });
    let can_stand_on_snow = boots.is_some_and(|boots| {
        !boots.is_empty()
            && player
                .inventory
                .item_facts()
                .get(boots.network_id)
                .traits
                .contains(assets::facts::ItemTraits::POWDER_SNOW_WALKER)
    });
    let capabilities = player.facts.game_mode_capabilities();
    let can_fly = capabilities.is_some_and(|capabilities| capabilities.can_fly);
    let spectator = player.facts.player_game_mode() == Some(protocol::PlayerGameMode::Spectator);
    let no_clip = capabilities.is_some_and(|caps| !caps.has_collision);
    let hunger_below_floor = player.facts.hunger().map(|hunger| {
        u32::from(hunger.current()) <= u32::from(SPRINT_HUNGER_FLOOR) * u32::from(hunger.scale())
    });
    let [depth_strider, soul_speed] = levels(
        &mut equipment.boots,
        boots,
        [Enchantment::DepthStrider, Enchantment::SoulSpeed],
    );
    let [swift_sneak] = levels(&mut equipment.leggings, armor(2), [Enchantment::SwiftSneak]);
    // A mount the player got off on the client is left until the server's links change.
    let mount_unique_id = player
        .facts
        .mount_unique_id()
        .filter(|_| !stream.local_player_left_mount());
    let mount = mount_unique_id.and_then(|unique| stream.actor_by_unique_id(unique));
    let ride = mount_unique_id.map(|_| {
        mount
            .map(|actor| super::RideKind::from_native_class(actor.entity_fact.native_class))
            .unwrap_or(super::RideKind::Other)
    });
    let modifiers = player.facts.movement_modifiers();
    LocalMovementFacts {
        spectator,
        no_clip,
        immobile: player.facts.is_immobile(),
        input_locks: player.facts.input_locks(),
        vertical_physics: sim::VerticalPhysics {
            has_gravity: player.facts.has_gravity(),
            uniform_air_drag: player.facts.uses_uniform_air_drag(),
            legacy_friction: player.facts.uses_legacy_friction(),
            air_drag_modifier: modifiers.air_drag.map(f64::from),
            friction_modifier: modifiers.friction.map(f64::from),
            bounciness: modifiers.bounciness.map(f64::from),
        },
        push_towards_closest_space: player.facts.pushes_towards_closest_space(),
        ride,
        mount_unique_id,
        mount_runtime_id: mount.map(|actor| actor.runtime_id),
        ride_seat: ride
            .and_then(|_| stream.local_rider_seat_pose())
            .map(|(position, _)| position),
        ride_seats: ride.and_then(|_| stream.local_rider_seats()),
        mount: mount.map(|mount| MountFacts {
            position: mount.exit_origin(),
            motion: mount.exit_motion(),
            seat: stream.local_rider_exit_seat(),
            rider_scale: stream
                .actor(stream.local_player_runtime_id())
                .map_or(1.0, |rider| {
                    super::prediction_sync::box_scale(&rider.metadata)
                }),
            server_owns_dismount: mount.server_owns_dismount(),
        }),
        vehicle: ride.and_then(|_| steered_vehicle(stream)),
        vehicle_controlled_locally: stream.local_vehicle_controlled(),
        jump_leaves_mount: ride.is_some() && stream.local_jump_leaves_mount(),
        can_fly,
        flight: capabilities.map(|caps| caps.flight).unwrap_or_default(),
        ability_sequence: player.facts.local_abilities_sequence(),
        fly_speed: player.facts.local_abilities().and_then(|update| {
            flight_speed(update, ability_bit::FLY_SPEED, |layer| layer.fly_speed_bits)
        }),
        vertical_fly_speed: player.facts.local_abilities().and_then(|update| {
            flight_speed(update, ability_bit::VERTICAL_FLY_SPEED, |layer| {
                layer.vertical_fly_speed_bits
            })
        }),
        creative_flight: capabilities.is_some_and(|capabilities| capabilities.creative_inventory),
        elytra_ready,
        instabuild: player.facts.instabuild().unwrap_or(false),
        can_stand_on_snow,
        depth_strider,
        soul_speed,
        swift_sneak,
        swim_hunger_blocked: !can_fly && hunger_below_floor.unwrap_or(true),
        sprint_blocked: if ride.is_some() {
            !stream.local_rider_can_sprint()
        } else {
            !can_fly && hunger_below_floor.unwrap_or(true)
        },
        sprint_start_blocked: item_in_use,
    }
}

/// The vehicle the local player steers, with its seat in the vehicle's frame.
fn steered_vehicle(stream: &impl crate::GameplayWorld) -> Option<super::vehicle::SteeredVehicle> {
    use super::vehicle::SteeredBody;
    use assets::facts::entity::NativeEntityClass;
    let vehicle = stream.local_controlled_vehicle()?;
    let (seat, _) = stream.local_rider_seat_on([0.0; 3], 0.0)?;
    let [width, height] = body_size(vehicle)?;
    let boat = vehicle.entity_fact.native_class == NativeEntityClass::Boat;
    // A boat starts from where the server put it, a horse from where its motion has it.
    let (body, position, yaw) = if boat {
        let body = sim::BoatBody {
            width,
            height,
            height_offset: vehicle.network_position_offset(),
        };
        (
            SteeredBody::Boat(body),
            vehicle.last_received_native_position(),
            vehicle.last_received_pose().yaw,
        )
    } else {
        let body = sim::MountBody { width, height };
        (
            SteeredBody::Horse {
                body,
                attributes: horse_attributes(vehicle),
                floats: vehicle.is_buoyant(),
                placed: super::vehicle::Placement {
                    position: vehicle.last_received_native_position(),
                    yaw: vehicle.last_received_pose().yaw,
                },
            },
            vehicle.native_position(),
            vehicle.yaw,
        )
    };
    Some(super::vehicle::SteeredVehicle {
        runtime_id: vehicle.runtime_id,
        unique_id: vehicle.unique_id,
        body,
        position,
        yaw,
        velocity: vehicle.native_velocity(),
        seat,
        revision: stream.local_vehicle_revision(),
        placed_at: vehicle.movement_revision.max(vehicle.spawn_revision),
    })
}

/// Width and height of the vehicle's collision box, measured at the origin so its size never
/// depends on how precisely its world position is held.
fn body_size(vehicle: &client_world::ActorSnapshot) -> Option<[f32; 2]> {
    let (min, max) = vehicle.bounding_box_at([0.0; 3])?;
    Some([max[0] - min[0], max[1] - min[1]])
}

/// The attributes and effects the server gave a horse.
fn horse_attributes(horse: &client_world::ActorSnapshot) -> sim::HorseAttributes {
    use protocol_ids::Attribute;
    let current = |attribute: Attribute, default: f32| {
        horse
            .attributes
            .get(attribute.wire_name())
            .map_or(default, |attribute| attribute.current)
    };
    // The simulation rejects speeds outside this range, which would stop the rider's movement.
    let speed = |value: f32| {
        value.clamp(
            0.0,
            super::speed_authority::MAX_SIMULABLE_MOVEMENT_SPEED as f32,
        )
    };
    let liquid = sim::DEFAULT_LIQUID_MOVEMENT_SPEED as f32;
    let effects = horse.status.movement_effects;
    sim::HorseAttributes {
        speed: horse.status.movement_speed.map_or_else(
            // A spawn packet names the speed without the default that modifiers need.
            || speed(current(Attribute::Movement, 0.0)),
            |movement| speed(movement.current as f32),
        ),
        jump_strength: current(Attribute::HorseJumpStrength, 0.0),
        underwater_speed: speed(current(Attribute::UnderwaterMovement, liquid)),
        lava_speed: speed(current(Attribute::LavaMovement, liquid)),
        effects: sim::MovementEffects {
            jump_boost: effects.jump_boost,
            levitation: effects.levitation,
            slow_falling: effects.slow_falling,
            ..Default::default()
        },
    }
}

/// An elytra flies until its damage reaches one below its maximum. An accepted
/// inventory response's damage overrides the stack's stale Damage tag.
fn elytra_flies(
    stack: &client_world::CanonicalItemStack,
    traits: assets::facts::ItemTraits,
    corrected_damage: Option<u32>,
) -> bool {
    let damage = corrected_damage.or(stack.damage).unwrap_or(0);
    traits.contains(assets::facts::ItemTraits::GLIDER)
        && stack
            .durability
            .maximum()
            .is_some_and(|maximum| damage < maximum.saturating_sub(1))
}

/// Reads a defined finite flight speed, including an authoritative zero.
fn flight_speed(
    update: &AbilitiesUpdate,
    bit: u32,
    bits: impl Fn(&protocol::AbilityLayerEvidence) -> u32,
) -> Option<f64> {
    let speed = f32::from_bits(bits(resolved_layer(update, bit)?));
    (speed.is_finite() && (bit != ability_bit::FLY_SPEED || speed >= 0.0))
        .then_some(f64::from(speed))
}

#[cfg(test)]
mod tests {
    const ELYTRA_IDENTIFIER: &str = "minecraft:elytra";
    const LEATHER_BOOTS_IDENTIFIER: &str = "minecraft:leather_boots";
    use protocol::{AbilityLayerEvidence, AbilityLayersEvidence};

    use super::*;

    mod reboarding;

    #[test]
    fn equipment_levels_follow_replaced_bytes_and_malformed_tags() {
        let mut cache = None;
        let boots = protocol::NetworkItemStack {
            extra_data: protocol::edit_item_extra(
                &[0; 10],
                &protocol::ItemNbtEdit {
                    enchantments: Some(vec![(i16::from(Enchantment::SoulSpeed.wire_value()), 3)]),
                    ..Default::default()
                },
            )
            .unwrap(),
            ..Default::default()
        };
        let malformed = protocol::NetworkItemStack {
            extra_data: [255, 255, 1].into(),
            ..Default::default()
        };
        let mut read = |stack| {
            levels(
                &mut cache,
                stack,
                [Enchantment::DepthStrider, Enchantment::SoulSpeed],
            )
        };
        assert_eq!(read(Some(&boots)), [0, 3]);
        assert_eq!(read(Some(&boots)), [0, 3]);
        assert_eq!(read(Some(&malformed)), [0, 0]);
        assert_eq!(read(None), [0, 0]);
    }

    /// Resolves the fixture's movement traits from the pinned carrier.
    fn flies(stack: &client_world::CanonicalItemStack, corrected_damage: Option<u32>) -> bool {
        let traits = assets::facts::ItemFacts::builtin()
            .unwrap()
            .by_identifier(stack.identifier.as_deref().unwrap())
            .unwrap()
            .traits;
        elytra_flies(stack, traits, corrected_damage)
    }

    fn update(speeds: &[f32]) -> AbilitiesUpdate {
        let layers: Vec<AbilityLayerEvidence> = speeds
            .iter()
            .map(|speed| AbilityLayerEvidence {
                layer_type: 1,
                abilities: ability_bit::FLY_SPEED,
                values: 0,
                fly_speed_bits: speed.to_bits(),
                vertical_fly_speed_bits: 0,
                walk_speed_bits: 0,
            })
            .collect();
        AbilitiesUpdate {
            actor_unique_id: 1,
            player_permission: 0,
            command_permission: 0,
            layers: AbilityLayersEvidence::Received(layers.into()),
        }
    }

    /// An authority holding a boat, unique id 70 and runtime id 7, spawned at `x`.
    fn authority_with_boat_at(x: f32) -> client_world::WorldAuthority {
        let boat = protocol::ActorKind::Entity {
            identifier: "minecraft:boat".into(),
        };
        authority_with(spawn_event(70, 7, boat, [x, 64.0, 0.0]))
    }

    /// An authority holding the spawned actor.
    fn authority_with(spawn: protocol::ActorSpawnEvent) -> client_world::WorldAuthority {
        use std::sync::Arc;
        let mut authority = client_world::WorldAuthority::new(
            protocol::WorldBootstrap {
                dimension: 0,
                local_player_runtime_id: 1,
                local_player_unique_id: 1,
                player_position: [0.0; 3],
                world_spawn_position: [0; 3],
                air_network_id: protocol::air_network_id(false),
                block_network_ids_are_hashes: false,
            },
            Arc::new(assets::RuntimeAssets::diagnostic()),
            None,
            [0.0; 3],
            None,
        );
        authority
            .apply_ordered_event(
                protocol::WorldEvent::Actor(protocol::ActorEvent::Spawn(spawn)),
                Some(1),
            )
            .unwrap();
        authority
    }

    /// A resting actor's spawn at `position`, without metadata.
    fn spawn_event(
        unique_id: i64,
        runtime_id: u64,
        kind: protocol::ActorKind,
        position: [f32; 3],
    ) -> protocol::ActorSpawnEvent {
        use std::sync::Arc;
        protocol::ActorSpawnEvent {
            dimension: 0,
            unique_id,
            runtime_id,
            kind,
            position,
            velocity: [0.0; 3],
            pitch: 0.0,
            yaw: 0.0,
            head_yaw: 0.0,
            body_yaw: 0.0,
            held_item: Default::default(),
            metadata: Arc::from([]),
            attributes: Arc::from([]),
            properties: Arc::from([]),
            links: Arc::from([]),
        }
    }

    /// A boat spawned at `x`, through the authority that admits it.
    fn boat_at(x: f32) -> client_world::ActorSnapshot {
        authority_with_boat_at(x)
            .actor(7)
            .expect("spawn committed")
            .clone()
    }

    /// The server linking the local player to its boat at `sequence`.
    fn ride_boat(authority: &mut client_world::WorldAuthority, sequence: u64) {
        authority
            .apply_ordered_event(
                protocol::WorldEvent::ActorLink(protocol::ActorLinkEvent {
                    dimension: 0,
                    ridden_unique_id: 70,
                    rider_unique_id: 1,
                    link_type: protocol::ActorLinkType::Rider,
                    immediate: false,
                    rider_initiated: false,
                }),
                Some(sequence),
            )
            .unwrap();
    }

    /// A teleport takes the player off its mount before the server's unlink, unless it names a
    /// vehicle that exists. Other moves leave it seated.
    #[test]
    fn a_teleport_takes_the_player_off_its_mount() {
        use protocol::MovePlayerMode::{Normal, Reset, Teleport};
        for (mode, riding_runtime_id, rides) in [
            (Teleport, 0, false),
            (Teleport, 99, false),
            (Teleport, 7, true),
            (Normal, 0, true),
            (Reset, 0, true),
        ] {
            let mut authority = authority_with_boat_at(0.0);
            ride_boat(&mut authority, 2);
            let mut player = PlayerState::new(1);
            player.facts.set_mount(Some(70));
            let movement = protocol::MovePlayerEvent {
                runtime_id: 1,
                position: [8.0; 3],
                pitch: 0.0,
                yaw: 0.0,
                head_yaw: 0.0,
                mode,
                on_ground: true,
                teleported: mode.is_teleport(),
                riding_runtime_id,
                source_tick: 0,
                teleport_cause: None,
            };
            authority.commit_local_player_move(3, movement, None);
            let ride = read(Some(&player), &authority, false).ride;
            assert_eq!(ride.is_some(), rides, "{mode:?} naming {riding_runtime_id}");
        }
    }

    /// Movement rides nothing once the player got off on the client, and rides its boat again
    /// when the server sends the same link again.
    #[test]
    fn movement_follows_the_client_mount_through_a_resent_link() {
        let mut authority = authority_with_boat_at(0.0);
        ride_boat(&mut authority, 2);
        let mut player = PlayerState::new(1);
        player.facts.set_mount(Some(70));
        let seated = read(Some(&player), &authority, false);
        assert_eq!(seated.ride, Some(super::super::RideKind::Boat));
        assert_eq!(seated.mount_unique_id, Some(70));
        assert_eq!(seated.mount_runtime_id, Some(7));
        authority.leave_local_mount();
        let left = read(Some(&player), &authority, false);
        assert_eq!(left, seated.off_mount());
        ride_boat(&mut authority, 3);
        assert_eq!(read(Some(&player), &authority, false), seated);
    }

    /// Getting off reads a boat's native origin, which its feet sit below.
    #[test]
    fn a_ridden_boat_is_placed_by_its_native_origin() {
        let mut authority = authority_with_boat_at(0.0);
        ride_boat(&mut authority, 2);
        let mut player = PlayerState::new(1);
        player.facts.set_mount(Some(70));
        let mount = read(Some(&player), &authority, false)
            .mount
            .expect("a ridden boat");
        assert_eq!(mount.position, [0.0, 64.0, 0.0]);
        let feet = authority.actor(7).expect("spawn committed").position;
        assert!(feet[1] < mount.position[1], "{feet:?}");
    }

    /// Getting off reads the scale the server gave the player's own box, one until it does.
    #[test]
    fn a_ridden_mount_carries_the_rider_s_scale() {
        let mut authority = authority_with_boat_at(0.0);
        ride_boat(&mut authority, 2);
        let mut player = PlayerState::new(1);
        player.facts.set_mount(Some(70));
        let scale = |authority: &client_world::WorldAuthority| {
            read(Some(&player), authority, false)
                .mount
                .expect("a ridden boat")
                .rider_scale
        };
        assert_eq!(scale(&authority), 1.0);
        let rider = protocol::ActorKind::Player {
            uuid: [0; 16],
            username: "Rider".into(),
        };
        let spawn = protocol::ActorSpawnEvent {
            metadata: std::sync::Arc::from([protocol::ActorMetadata {
                key: protocol_ids::ActorDataKey::Scale.wire_value(),
                value: protocol::ActorMetadataValue::Float(2.0),
            }]),
            ..spawn_event(1, 1, rider, [0.0; 3])
        };
        authority
            .apply_ordered_event(
                protocol::WorldEvent::Actor(protocol::ActorEvent::Spawn(spawn)),
                Some(3),
            )
            .unwrap();
        assert_eq!(scale(&authority), 2.0);
    }

    #[test]
    fn a_boat_far_from_the_origin_keeps_its_collision_size() {
        let near = body_size(&boat_at(0.0)).expect("near boat body");
        let far = body_size(&boat_at(16_777_216.0)).expect("far boat body");
        assert!(near[0] > 0.0);
        assert_eq!(far, near);
    }

    /// A tamed, saddled horse is steered with the speed, leap and effects the server gave it.
    #[test]
    fn a_steered_horse_carries_its_attributes_and_effects() {
        use protocol_ids::{ActorDataKey, ActorFlag, Attribute};
        let attribute = |attribute: Attribute, current| protocol::ActorAttribute {
            name: attribute.wire_name().into(),
            min: 0.0,
            max: f32::MAX,
            current,
            default: Some(current),
            modifiers: [].into(),
        };
        let horse = protocol::ActorKind::Entity {
            identifier: "minecraft:horse".into(),
        };
        let flags = 1 << ActorFlag::Saddled.wire_value() | 1 << ActorFlag::Tamed.wire_value();
        let spawn = protocol::ActorSpawnEvent {
            metadata: [
                protocol::ActorMetadata {
                    key: ActorDataKey::Flags.wire_value(),
                    value: protocol::ActorMetadataValue::Flags(flags),
                },
                protocol::ActorMetadata {
                    key: ActorDataKey::IsBuoyant.wire_value(),
                    value: protocol::ActorMetadataValue::Byte(1),
                },
            ]
            .into(),
            attributes: [
                attribute(Attribute::Movement, 0.25),
                attribute(Attribute::HorseJumpStrength, 0.9),
            ]
            .into(),
            ..spawn_event(70, 7, horse, [0.5, 64.0, 0.5])
        };
        let mut authority = authority_with(spawn);
        let rider = protocol::ActorKind::Player {
            uuid: [0; 16],
            username: "Rider".into(),
        };
        authority
            .apply_ordered_event(
                protocol::WorldEvent::Actor(protocol::ActorEvent::Spawn(spawn_event(
                    1, 1, rider, [0.0; 3],
                ))),
                Some(2),
            )
            .unwrap();
        ride_boat(&mut authority, 3);
        let mut player = PlayerState::new(1);
        player.facts.set_mount(Some(70));
        let mut speed = |id: i32, action, sequence| {
            if let Some(action) = action {
                authority
                    .apply_ordered_event(
                        protocol::WorldEvent::ActorEffect(protocol::ActorEffectEvent {
                            dimension: 0,
                            actor_runtime_id: 7,
                            action,
                            effect_id: id,
                            amplifier: 1,
                            particles: false,
                            ambient: false,
                            duration_ticks: 100,
                            tick: 0,
                        }),
                        Some(sequence),
                    )
                    .unwrap();
            }
            let steered = read(Some(&player), &authority, false).vehicle.unwrap();
            let super::super::vehicle::SteeredBody::Horse {
                attributes, floats, ..
            } = steered.body
            else {
                panic!("steers {steered:?}");
            };
            assert!(floats);
            assert_eq!(attributes.jump_strength, 0.9);
            attributes
        };
        use protocol::ActorEffectAction::{Add, Remove};
        assert_eq!(speed(1, None, 0).speed, 0.25);
        assert_eq!(speed(1, Some(Add), 4).speed, 0.25 * 1.4);
        assert_eq!(speed(1, Some(Remove), 5).speed, 0.25);
        assert_eq!(speed(8, Some(Add), 6).effects.jump_boost, Some(1));

        authority
            .apply_ordered_event(
                protocol::WorldEvent::ActorMotion(protocol::ActorMotionEvent {
                    actor_runtime_id: 7,
                    motion: [0.3, 0.4, -0.2],
                    tick: 0,
                }),
                Some(7),
            )
            .unwrap();
        let pushed = read(Some(&player), &authority, false).vehicle.unwrap();
        assert_eq!(pushed.velocity, [0.3, 0.4, -0.2]);
        assert_eq!(pushed.revision.motion, 1);
    }

    /// The simulation refuses speeds below zero or without bound, which would stop the rider.
    #[test]
    fn a_horse_s_odd_speeds_stay_simulable() {
        use protocol_ids::Attribute;
        for (sent, usable) in [(-0.5, 0.0), (1.0e30, 32.0), (0.3, 0.3)] {
            let attribute = |attribute: Attribute| protocol::ActorAttribute {
                name: attribute.wire_name().into(),
                min: -f32::MAX,
                max: f32::MAX,
                current: sent,
                default: Some(sent),
                modifiers: [].into(),
            };
            let horse = protocol::ActorKind::Entity {
                identifier: "minecraft:horse".into(),
            };
            let authority = authority_with(protocol::ActorSpawnEvent {
                attributes: [
                    protocol::ActorAttribute {
                        default: None,
                        ..attribute(Attribute::Movement)
                    },
                    attribute(Attribute::UnderwaterMovement),
                    attribute(Attribute::LavaMovement),
                ]
                .into(),
                ..spawn_event(70, 7, horse, [0.5, 64.0, 0.5])
            });
            let horse = authority.actor_by_unique_id(70).unwrap();
            let attributes = super::horse_attributes(horse);
            assert_eq!(attributes.speed, usable, "the speed a spawn packet names");
            assert_eq!(
                [attributes.underwater_speed, attributes.lava_speed],
                [usable; 2]
            );
        }
    }

    #[test]
    fn flight_speed_takes_the_last_usable_layer() {
        assert_eq!(
            flight_speed(&update(&[0.05, 0.1]), ability_bit::FLY_SPEED, |layer| layer
                .fly_speed_bits),
            Some(f64::from(0.1_f32))
        );
        assert_eq!(
            flight_speed(&update(&[0.05, 0.0]), ability_bit::FLY_SPEED, |layer| layer
                .fly_speed_bits),
            Some(0.0)
        );
        assert_eq!(
            flight_speed(
                &update(&[f32::NAN, -1.0]),
                ability_bit::FLY_SPEED,
                |layer| layer.fly_speed_bits
            ),
            None
        );
        assert_eq!(
            flight_speed(&update(&[]), ability_bit::FLY_SPEED, |layer| layer
                .fly_speed_bits),
            None
        );
    }

    /// A damaged elytra stops flying one point of damage before it breaks.
    #[test]
    fn elytra_flies_until_one_damage_below_its_maximum() {
        let elytra = |identifier: &str, damage| client_world::CanonicalItemStack {
            trim: None,
            use_animation: assets::item_use::ItemUseAnimation::None,
            charged_projectile_role: assets::item_use::ItemProjectileRole::None,
            grip: assets::item::grip::ItemGrip::Unresolved,
            glint: assets::item::glint::ItemGlint::Unresolved,
            durability: assets::item::durability::builtin_item_durability(ELYTRA_IDENTIFIER),
            identity: assets::ItemStackIdentity {
                network_id: 1,
                metadata: 0,
                stack_network_id: 0,
                count: 1,
                nbt_digest: [0; 32],
                block_runtime_id: 0,
            },
            identifier: Some(identifier.into()),
            visual: assets::ItemVisualRoute::Missing,
            map_id: None,
            shield_pattern: None,
            charged_projectile: None,
            damage,
            enchanted: false,
        };
        let maximum = assets::item::durability::builtin_item_durability(ELYTRA_IDENTIFIER)
            .maximum()
            .unwrap();
        assert!(flies(&elytra(ELYTRA_IDENTIFIER, None), None));
        assert!(flies(&elytra(ELYTRA_IDENTIFIER, Some(maximum - 2)), None));
        assert!(!flies(&elytra(ELYTRA_IDENTIFIER, Some(maximum - 1)), None));
        assert!(!flies(&elytra(LEATHER_BOOTS_IDENTIFIER, None), None));
    }

    /// A response-corrected repair or break wins over the stack's unchanged Damage tag.
    #[test]
    fn corrected_elytra_damage_overrides_the_stale_tag() {
        let maximum = assets::item::durability::builtin_item_durability(ELYTRA_IDENTIFIER)
            .maximum()
            .unwrap();
        let elytra = |damage| client_world::CanonicalItemStack {
            trim: None,
            use_animation: assets::item_use::ItemUseAnimation::None,
            charged_projectile_role: assets::item_use::ItemProjectileRole::None,
            grip: assets::item::grip::ItemGrip::Unresolved,
            glint: assets::item::glint::ItemGlint::Unresolved,
            durability: assets::item::durability::builtin_item_durability(ELYTRA_IDENTIFIER),
            identity: assets::ItemStackIdentity {
                network_id: 1,
                metadata: 0,
                stack_network_id: 0,
                count: 1,
                nbt_digest: [0; 32],
                block_runtime_id: 0,
            },
            identifier: Some(ELYTRA_IDENTIFIER.into()),
            visual: assets::ItemVisualRoute::Missing,
            map_id: None,
            shield_pattern: None,
            charged_projectile: None,
            damage,
            enchanted: false,
        };
        assert!(flies(&elytra(Some(maximum - 1)), Some(0)));
        assert!(!flies(&elytra(Some(0)), Some(maximum - 1)));
    }

    #[test]
    fn admitted_session_durability_controls_the_elytra_break_boundary() {
        let mut authority = client_world::WorldAuthority::new(
            protocol::WorldBootstrap {
                dimension: 0,
                local_player_runtime_id: 1,
                local_player_unique_id: 1,
                player_position: [0.; 3],
                world_spawn_position: [0; 3],
                air_network_id: 0,
                block_network_ids_are_hashes: false,
            },
            std::sync::Arc::new(assets::RuntimeAssets::diagnostic()),
            None,
            [0.; 3],
            None,
        );
        let mut entry = protocol::vanilla_item_registry()
            .iter()
            .find(|entry| entry.identifier.as_ref() == ELYTRA_IDENTIFIER)
            .unwrap()
            .clone();
        entry.components = Some(std::sync::Arc::new(protocol::ItemComponents {
            durability_declared: true,
            max_durability: Some(50),
            ..Default::default()
        }));
        assert!(authority.seed_item_registry(protocol::ItemRegistryEvent {
            entries: vec![entry.clone()].into()
        }));
        let stack = protocol::NetworkItemStack {
            network_id: entry.network_id,
            count: 1,
            ..protocol::NetworkItemStack::empty()
        };
        let canonical = authority.canonical_item_stack(&stack).unwrap();
        assert!(flies(&canonical, Some(48)));
        assert!(!flies(&canonical, Some(49)));
        std::sync::Arc::make_mut(entry.components.as_mut().unwrap()).max_durability = None;
        assert!(authority.seed_item_registry(protocol::ItemRegistryEvent {
            entries: vec![entry].into()
        }));
        assert!(!flies(
            &authority.canonical_item_stack(&stack).unwrap(),
            Some(0)
        ));
    }

    /// Placeholder floats in layers without FlySpeed must not override it.
    #[test]
    fn flight_speed_ignores_undefined_layer_float() {
        let mut update = update(&[0.1, 0.05]);
        let AbilityLayersEvidence::Received(layers) = &mut update.layers else {
            unreachable!()
        };
        let layers = std::sync::Arc::make_mut(layers);
        layers[0].layer_type = 1;
        layers[1].layer_type = 2;
        layers[1].abilities = 0;
        assert_eq!(
            flight_speed(&update, ability_bit::FLY_SPEED, |layer| layer
                .fly_speed_bits),
            Some(f64::from(0.1_f32))
        );
    }

    /// Layer type, not serialization order, sets ability precedence.
    #[test]
    fn flight_speed_respects_typed_layer_priority() {
        let mut update = update(&[0.1, 0.05]);
        let AbilityLayersEvidence::Received(layers) = &mut update.layers else {
            unreachable!()
        };
        let layers = std::sync::Arc::make_mut(layers);
        layers[0].layer_type = 2;
        layers[1].layer_type = 1;
        assert_eq!(
            flight_speed(&update, ability_bit::FLY_SPEED, |layer| layer
                .fly_speed_bits),
            Some(f64::from(0.1_f32))
        );
    }
}
