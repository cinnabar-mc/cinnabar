//! Local observations from the live world's actor source and player simulation.
use client_world::{
    LocalPlayerFacts, WorldAuthority,
    game_mode_capabilities::{ability_bit as bit, resolved_layer},
};
use mod_host::{
    Abilities, Attribute, Attributes, MovementStates, WorldObservation,
    module_observations::ModuleObservations,
};
use protocol::PlayerGameMode;
use sim::MovementMode;
use std::sync::Arc;

const _: () = assert!(
    mod_api::MAX_PLAYER_ATTRIBUTES == protocol::MAX_ACTOR_ATTRIBUTES
        && mod_api::MAX_PLAYER_ATTRIBUTE_NAME_BYTES == protocol::MAX_ACTOR_NAME_BYTES
);

/// Projects only the current world's local actor, independently of input capture.
pub(super) fn capture(
    modules: &mut ModuleObservations,
    world: &WorldObservation,
    authority: &WorldAuthority,
    facts: &LocalPlayerFacts,
    physics: Option<&client_interaction::movement::LocalPhysicsController>,
) {
    let (session, dimension) = (world.session, world.dimension);
    let mut rows: Vec<_> = authority
        .local_replicated_attributes()
        .filter(|a| {
            !a.name.is_empty()
                && a.name.len() <= mod_api::MAX_PLAYER_ATTRIBUTE_NAME_BYTES
                && a.min.is_finite()
                && a.max.is_finite()
                && a.min <= a.max
                && a.current.is_finite()
        })
        .map(|a| Attribute {
            name: a.name.to_string(),
            current: a.current,
            minimum: a.min,
            maximum: a.max,
            default_value: a.default.filter(|n| n.is_finite()),
        })
        .collect();
    rows.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    modules.attributes = Some(Arc::new(Attributes {
        session,
        dimension,
        rows,
    }));
    let (game_mode, names) = abilities(facts);
    modules.abilities = Some(Arc::new(Abilities {
        session,
        dimension,
        game_mode,
        names,
    }));
    let physics = physics.filter(|p| p.is_active());
    let names = movement_states(
        physics.map(|p| p.mode()),
        physics.is_some_and(|p| p.in_water()),
        authority
            .local_actor_source()
            .is_some_and(|actor| actor.is_on_fire()),
    );
    modules.movement_states = Some(Arc::new(MovementStates {
        session,
        dimension,
        names,
    }));
}

/// Use effective mode permissions where defined and accepted layers for independent bits.
fn abilities(facts: &LocalPlayerFacts) -> (Option<String>, Vec<String>) {
    let mode = match facts.player_game_mode() {
        Some(PlayerGameMode::Creative) => Some("creative"),
        Some(PlayerGameMode::Survival) => Some("survival"),
        Some(PlayerGameMode::Adventure) => Some("adventure"),
        Some(PlayerGameMode::Spectator) => Some("spectator"),
        Some(PlayerGameMode::Unknown) | None => None,
    };
    let caps = mode.and_then(|_| facts.game_mode_capabilities());
    let entries = [
        ("build", bit::BUILD, caps.map(|c| c.can_build)),
        ("mine", bit::MINE, caps.map(|c| c.can_mine)),
        (
            "doors-and-switches",
            bit::DOORS_AND_SWITCHES,
            caps.map(|c| c.can_use_switches),
        ),
        (
            "open-containers",
            bit::OPEN_CONTAINERS,
            caps.map(|c| c.can_open_containers),
        ),
        ("attack-players", bit::ATTACK_PLAYERS, None),
        ("attack-mobs", bit::ATTACK_MOBS, None),
        (
            "operator-commands",
            bit::OPERATOR_COMMANDS,
            caps.map(|c| c.operator_commands),
        ),
        (
            "invulnerable",
            bit::INVULNERABLE,
            caps.map(|c| c.invulnerable),
        ),
        ("flying", bit::FLYING, caps.map(|c| c.flight.is_flying())),
        ("may-fly", bit::MAY_FLY, caps.map(|c| c.can_fly)),
        ("instant-build", bit::INSTANT_BUILD, facts.instabuild()),
        (
            "world-builder",
            bit::WORLD_BUILDER,
            caps.map(|c| c.world_builder),
        ),
        ("no-clip", bit::NO_CLIP, caps.map(|c| !c.has_collision)),
        ("privileged-builder", bit::PRIVILEGED_BUILDER, None),
    ];
    let names = entries
        .into_iter()
        .filter(|&(_, bit, effective)| {
            effective.unwrap_or_else(|| {
                facts
                    .local_abilities()
                    .and_then(|a| resolved_layer(a, bit))
                    .is_some_and(|layer| layer.values & bit != 0)
            })
        })
        .map(|(name, _, _)| name.to_owned())
        .collect();
    (mode.map(str::to_owned), names)
}

/// Independent water and fire flags may accompany any simulated mode.
fn movement_states(mode: Option<MovementMode>, water: bool, fire: bool) -> Vec<String> {
    use MovementMode::*;
    [
        ("walking", mode == Some(Walking)),
        ("swimming", mode == Some(Swimming)),
        ("crawling", mode == Some(Crawling)),
        ("gliding", mode == Some(Gliding)),
        ("flying", mode == Some(Flying)),
        ("riding", mode == Some(Riding)),
        ("in-water", water),
        ("on-fire", fire),
    ]
    .into_iter()
    .filter(|(_, active)| *active)
    .map(|(name, _)| name.to_owned())
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_attributes_keep_raw_values_before_the_first_pose() {
        let mut stream = chunk_pipeline::WorldStream::new(protocol::WorldBootstrap {
            dimension: 0,
            local_player_runtime_id: 1,
            local_player_unique_id: 1,
            player_position: [0.; 3],
            world_spawn_position: [0; 3],
            air_network_id: 0,
            block_network_ids_are_hashes: false,
        });
        for (sequence, name) in [
            "minecraft:health",
            "minecraft:movement",
            "minecraft:player.level",
            "minecraft:player.experience",
            "minecraft:absorption",
            "custom:stat",
        ]
        .into_iter()
        .enumerate()
        {
            stream
                .submit(
                    sequence as u64 + 1,
                    protocol::WorldEvent::Actor(protocol::ActorEvent::Attributes(
                        protocol::ActorAttributesUpdateEvent {
                            dimension: 0,
                            runtime_id: 1,
                            tick: 0,
                            attributes: Arc::from([protocol::ActorAttribute {
                                name: name.into(),
                                min: -1.,
                                max: 30.,
                                current: 0.125,
                                default: Some(0.5),
                                modifiers: Arc::from([]),
                            }]),
                        },
                    )),
                )
                .unwrap();
        }
        let mut modules = ModuleObservations::default();
        let world = WorldObservation {
            session: 7,
            dimension: 0,
            runtime_id: 1,
            world: "fixture".into(),
            alive: true,
            position: (0., 0., 0.),
        };
        capture(
            &mut modules,
            &world,
            stream.authority(),
            &LocalPlayerFacts::new(7),
            None,
        );
        let attributes = modules.attributes.unwrap();
        assert_eq!((attributes.session, attributes.dimension), (7, 0));
        assert_eq!(attributes.rows.len(), 6);
        assert_eq!(attributes.rows[0].name, "custom:stat");
        assert!(
            attributes
                .rows
                .iter()
                .all(|a| (a.current, a.minimum, a.maximum, a.default_value)
                    == (0.125, -1., 30., Some(0.5)))
        );
    }

    #[test]
    fn unknown_mode_has_no_defaults_and_effective_flight_is_independent_of_motion() {
        let mut facts = LocalPlayerFacts::new(1);
        facts.publish_player_game_mode(PlayerGameMode::Unknown);
        assert_eq!(abilities(&facts), (None, vec![]));
        facts.publish_player_game_mode(PlayerGameMode::Creative);
        let (mode, names) = abilities(&facts);
        assert_eq!(mode.as_deref(), Some("creative"));
        assert!(names.iter().any(|n| n == "may-fly"));
        facts.bind_local_abilities(1, 2, 3, true);
        facts.apply_local_abilities(
            1,
            2,
            1,
            protocol::AbilitiesUpdate {
                actor_unique_id: 3,
                player_permission: 0,
                command_permission: 0,
                layers: protocol::AbilityLayersEvidence::Received(Arc::from([
                    protocol::AbilityLayerEvidence {
                        layer_type: 1,
                        abilities: bit::MAY_FLY | bit::ATTACK_MOBS,
                        values: bit::ATTACK_MOBS,
                        fly_speed_bits: 0,
                        vertical_fly_speed_bits: 0,
                        walk_speed_bits: 0,
                    },
                ])),
            },
        );
        let (_, names) = abilities(&facts);
        assert!(!names.iter().any(|n| n == "may-fly"));
        assert!(names.iter().any(|n| n == "attack-mobs"));
        assert_eq!(
            movement_states(Some(MovementMode::Swimming), true, true),
            ["swimming", "in-water", "on-fire"]
        );
        assert!(movement_states(None, false, false).is_empty());
    }
}
