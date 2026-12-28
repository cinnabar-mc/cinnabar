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

/// Cleared by the observer when its session or dimension changes.
#[derive(Default)]
pub(super) struct Cache {
    attributes: Option<Arc<Attributes>>,
    abilities: Option<Arc<Abilities>>,
    movement: Option<Arc<MovementStates>>,
}

impl Cache {
    /// Share unchanged records with callbacks, comparing borrowed values before allocating.
    pub(super) fn capture(
        &mut self,
        modules: &mut ModuleObservations,
        world: &WorldObservation,
        authority: &WorldAuthority,
        facts: &LocalPlayerFacts,
        physics: Option<&client_interaction::movement::LocalPhysicsController>,
    ) {
        let (session, dimension) = (world.session, world.dimension);
        let actor = authority.local_actor_source();
        let source = actor
            .into_iter()
            .flat_map(|a| a.attributes.values())
            .filter(|a| {
                !a.name.is_empty()
                    && a.name.len() <= mod_api::MAX_PLAYER_ATTRIBUTE_NAME_BYTES
                    && a.min.is_finite()
                    && a.max.is_finite()
                    && a.min <= a.max
                    && a.current.is_finite()
            });
        if !self.attributes.as_ref().is_some_and(|old| {
            old.rows.len() == source.clone().count()
                && old.rows.iter().all(|r| {
                    actor
                        .and_then(|a| a.attributes.get(r.name.as_str()))
                        .is_some_and(|a| {
                            (a.current, a.min, a.max, a.default.filter(|v| v.is_finite()))
                                == (r.current, r.minimum, r.maximum, r.default_value)
                        })
                })
        }) {
            let mut rows: Vec<_> = source
                .map(|a| Attribute {
                    name: a.name.to_string(),
                    current: a.current,
                    minimum: a.min,
                    maximum: a.max,
                    default_value: a.default.filter(|n| n.is_finite()),
                })
                .collect();
            rows.sort_unstable_by(|a, b| a.name.cmp(&b.name));
            self.attributes = Some(Arc::new(Attributes {
                session,
                dimension,
                rows,
            }));
        }
        let (mode, names) = abilities(facts);
        if self
            .abilities
            .as_ref()
            .is_none_or(|old| old.game_mode.as_deref() != mode || names.clone().ne(&old.names))
        {
            self.abilities = Some(Arc::new(Abilities {
                session,
                dimension,
                game_mode: mode.map(str::to_owned),
                names: names.map(str::to_owned).collect(),
            }));
        }
        let physics = physics.filter(|p| p.is_active());
        let states = movement_states(
            physics.map(|p| p.mode()),
            physics.is_some_and(|p| p.in_water()),
            actor.is_some_and(|a| a.is_on_fire()),
        );
        if self
            .movement
            .as_ref()
            .is_none_or(|old| states.clone().ne(&old.names))
        {
            self.movement = Some(Arc::new(MovementStates {
                session,
                dimension,
                names: states.map(str::to_owned).collect(),
            }));
        }
        modules.attributes.clone_from(&self.attributes);
        modules.abilities.clone_from(&self.abilities);
        modules.movement_states.clone_from(&self.movement);
    }
}

/// Use effective mode permissions where defined and accepted layers for independent bits.
fn abilities(
    facts: &LocalPlayerFacts,
) -> (
    Option<&'static str>,
    impl Iterator<Item = &'static str> + Clone + '_,
) {
    let mode = match facts.player_game_mode() {
        Some(PlayerGameMode::Creative) => Some("creative"),
        Some(PlayerGameMode::Survival) => Some("survival"),
        Some(PlayerGameMode::Adventure) => Some("adventure"),
        Some(PlayerGameMode::Spectator) => Some("spectator"),
        Some(PlayerGameMode::Unknown) | None => None,
    };
    let caps = mode.and_then(|_| facts.game_mode_capabilities());
    use bit::*;
    let switches = caps.map(|c| c.can_use_switches);
    let containers = caps.map(|c| c.can_open_containers);
    let commands = caps.map(|c| c.operator_commands);
    let builder = caps.map(|c| c.world_builder);
    let entries = [
        ("build", BUILD, caps.map(|c| c.can_build)),
        ("mine", MINE, caps.map(|c| c.can_mine)),
        ("doors-and-switches", DOORS_AND_SWITCHES, switches),
        ("open-containers", OPEN_CONTAINERS, containers),
        ("attack-players", ATTACK_PLAYERS, None),
        ("attack-mobs", ATTACK_MOBS, None),
        ("operator-commands", OPERATOR_COMMANDS, commands),
        ("invulnerable", INVULNERABLE, caps.map(|c| c.invulnerable)),
        ("flying", FLYING, caps.map(|c| c.flight.is_flying())),
        ("may-fly", MAY_FLY, caps.map(|c| c.can_fly)),
        ("instant-build", INSTANT_BUILD, facts.instabuild()),
        ("world-builder", WORLD_BUILDER, builder),
        ("no-clip", NO_CLIP, caps.map(|c| !c.has_collision)),
        ("privileged-builder", PRIVILEGED_BUILDER, None),
    ];
    let names = entries
        .into_iter()
        .filter(move |&(_, bit, effective)| {
            effective.unwrap_or_else(|| {
                facts
                    .local_abilities()
                    .and_then(|a| resolved_layer(a, bit))
                    .is_some_and(|layer| layer.values & bit != 0)
            })
        })
        .map(|(name, _, _)| name);
    (mode, names)
}

/// Independent water and fire flags may accompany any simulated mode.
fn movement_states(
    mode: Option<MovementMode>,
    water: bool,
    fire: bool,
) -> impl Iterator<Item = &'static str> + Clone {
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
    .map(|(name, _)| name)
}

#[cfg(test)]
mod tests {
    use super::super::{ModuleObserver, combat_tests::fixture};
    use super::*;

    #[test]
    fn current_health_replaces_only_changed_rows_and_transfer_clears_them() {
        use protocol::{ActorEvent, HudEvent, UiEvent, WorldEvent};
        let (mut authority, mut world) = fixture();
        let mut observer = ModuleObserver::default();
        let facts = LocalPlayerFacts::new(world.session);
        let read = |observer: &mut ModuleObserver,
                    world: &WorldObservation,
                    authority: &WorldAuthority| {
            observer.bind_scope((world.session, world.dimension), 0, 0);
            let mut result = ModuleObservations::default();
            observer
                .local
                .capture(&mut result, world, authority, &facts, None);
            (
                result.attributes.unwrap(),
                result.abilities.unwrap(),
                result.movement_states.unwrap(),
            )
        };
        let health = |health| WorldEvent::Ui(UiEvent::Hud(HudEvent::Health { health }));
        authority.apply_ordered_event(health(12), Some(1)).unwrap();
        let initial = read(&mut observer, &world, &authority).0;
        let row = &initial.rows[0];
        assert_eq!(
            (row.minimum, row.maximum, row.default_value),
            (0., 20., None)
        );
        let mut health_row =
            authority.local_actor_source().unwrap().attributes["minecraft:health"].clone();
        health_row.max = 30.;
        health_row.current = 7.25;
        health_row.default = Some(25.);
        let update = protocol::ActorAttributesUpdateEvent {
            dimension: 0,
            runtime_id: 1,
            tick: 0,
            attributes: Arc::from([health_row]),
        };
        authority
            .apply_ordered_event(WorldEvent::Actor(ActorEvent::Attributes(update)), Some(2))
            .unwrap();
        let (a, b, m) = read(&mut observer, &world, &authority);
        assert_eq!(a.rows[0].current, 7.25);
        let mut same = ModuleObservations::default();
        let (_, allocations) = test_alloc::count(|| {
            observer
                .local
                .capture(&mut same, &world, &authority, &facts, None)
        });
        assert_eq!(allocations, 0);
        assert!(Arc::ptr_eq(&a, &same.attributes.unwrap()));
        authority.apply_ordered_event(health(22), Some(3)).unwrap();
        let (next, abilities, movement) = read(&mut observer, &world, &authority);
        assert!(!Arc::ptr_eq(&a, &next));
        assert!(Arc::ptr_eq(&b, &abilities) && Arc::ptr_eq(&m, &movement));
        let row = &next.rows[0];
        assert_eq!(
            (row.current, row.maximum, row.default_value),
            (22., 30., Some(25.))
        );
        authority.reset_dimension(4, 1);
        world.dimension = 1;
        let (empty, new_b, new_m) = read(&mut observer, &world, &authority);
        assert!(empty.rows.is_empty());
        assert!(!Arc::ptr_eq(&b, &new_b) && !Arc::ptr_eq(&m, &new_m));
    }

    #[test]
    fn unknown_mode_has_no_defaults_and_effective_flight_is_independent_of_motion() {
        let mut facts = LocalPlayerFacts::new(1);
        facts.publish_player_game_mode(PlayerGameMode::Unknown);
        assert!(abilities(&facts).0.is_none() && abilities(&facts).1.next().is_none());
        facts.publish_player_game_mode(PlayerGameMode::Creative);
        assert_eq!(abilities(&facts).0, Some("creative"));
        assert!(abilities(&facts).1.any(|n| n == "may-fly"));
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
        let names: Vec<_> = abilities(&facts).1.collect();
        assert!(!names.contains(&"may-fly"));
        assert!(names.contains(&"attack-mobs"));
        assert_eq!(
            movement_states(Some(MovementMode::Swimming), true, true).collect::<Vec<_>>(),
            ["swimming", "in-water", "on-fire"]
        );
        assert!(movement_states(None, false, false).next().is_none());
    }
}
