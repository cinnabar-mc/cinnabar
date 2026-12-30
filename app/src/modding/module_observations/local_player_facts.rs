//! Local observations from the live world's actor source and player simulation.
use client_world::{
    LocalPlayerFacts, WorldAuthority,
    game_mode_capabilities::{BASE_MODE_ABILITIES, ability_bit as bit, resolved_layer},
};
use mod_host::{
    Abilities, Attribute, Attributes, MovementStates, module_observations::ModuleObservations,
};
use protocol::PlayerGameMode;
use sim::MovementMode;
use std::sync::Arc;

const _: () = assert!(
    mod_api::MAX_PLAYER_ATTRIBUTES == protocol::MAX_ACTOR_ATTRIBUTES
        && mod_api::MAX_PLAYER_ATTRIBUTE_NAME_BYTES == protocol::MAX_ACTOR_NAME_BYTES
);

/// Records of one session and dimension.
#[derive(Default)]
pub(super) struct Cache {
    scope: Option<(u64, i32)>,
    attributes: Option<Arc<Attributes>>,
    abilities: Option<Arc<Abilities>>,
    movement: Option<Arc<MovementStates>>,
}

impl Cache {
    /// Share unchanged records with callbacks, comparing borrowed values before allocating.
    pub(super) fn capture(
        &mut self,
        modules: &mut ModuleObservations,
        scope: (u64, i32),
        authority: &WorldAuthority,
        facts: &LocalPlayerFacts,
        physics: Option<&client_interaction::movement::LocalPhysicsController>,
    ) {
        if self.scope != Some(scope) {
            *self = Self {
                scope: Some(scope),
                ..Default::default()
            };
        }
        let (session, dimension) = scope;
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
            physics
                .and_then(|p| p.latest_sneak_sprint())
                .unwrap_or_default(),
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

/// Names abilities a layer or the game mode's own assignment defines as active. Mode fallbacks
/// for undefined abilities let the client act before the server answers, but they are guesses.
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
    let defined = move |bit| match facts.local_abilities() {
        _ if mode == Some("spectator") => true,
        Some(update) => resolved_layer(update, bit).is_some(),
        None => BASE_MODE_ABILITIES & bit != 0,
    };
    use bit::*;
    let switches = caps.map(|c| c.can_use_switches);
    let containers = caps.map(|c| c.can_open_containers);
    let commands = caps.map(|c| c.operator_commands);
    let builder = caps.map(|c| c.world_builder);
    // A mode veto wins over a later base-layer update. Otherwise each target has its own bit.
    let attack_veto = caps.filter(|c| !c.can_attack).map(|_| false);
    let entries = [
        ("build", BUILD, caps.map(|c| c.can_build)),
        ("mine", MINE, caps.map(|c| c.can_mine)),
        ("doors-and-switches", DOORS_AND_SWITCHES, switches),
        ("open-containers", OPEN_CONTAINERS, containers),
        ("attack-players", ATTACK_PLAYERS, attack_veto),
        ("attack-mobs", ATTACK_MOBS, attack_veto),
        ("operator-commands", OPERATOR_COMMANDS, commands),
        ("teleport", TELEPORT, None),
        ("invulnerable", INVULNERABLE, caps.map(|c| c.invulnerable)),
        ("flying", FLYING, caps.map(|c| c.flight.is_flying())),
        ("may-fly", MAY_FLY, caps.map(|c| c.can_fly)),
        ("instant-build", INSTANT_BUILD, facts.instabuild()),
        ("lightning", LIGHTNING, None),
        ("muted", MUTED, None),
        ("world-builder", WORLD_BUILDER, builder),
        ("no-clip", NO_CLIP, caps.map(|c| !c.has_collision)),
        ("privileged-builder", PRIVILEGED_BUILDER, None),
    ];
    let names = entries
        .into_iter()
        .filter(move |&(_, bit, effective)| {
            defined(bit)
                && effective.unwrap_or_else(|| {
                    facts
                        .local_abilities()
                        .and_then(|a| resolved_layer(a, bit))
                        .is_some_and(|layer| layer.values & bit != 0)
                })
        })
        .map(|(name, _, _)| name);
    (mode, names)
}

/// The stance of the last completed tick and the water and fire flags are independent of the
/// simulated mode.
fn movement_states(
    mode: Option<MovementMode>,
    (sneaking, sprinting): (bool, bool),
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
        ("sneaking", sneaking),
        ("sprinting", sprinting),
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
    use mod_host::WorldObservation;

    #[test]
    fn current_health_replaces_only_changed_rows_and_transfer_clears_them() {
        use protocol::{ActorEvent, HudEvent, UiEvent, WorldEvent};
        let (mut authority, mut world) = fixture();
        let mut observer = ModuleObserver::default();
        let facts = LocalPlayerFacts::new(world.session);
        let read = |observer: &mut ModuleObserver,
                    world: &WorldObservation,
                    authority: &WorldAuthority| {
            let scope = (world.session, world.dimension);
            let mut result = ModuleObservations::default();
            observer
                .local
                .capture(&mut result, scope, authority, &facts, None);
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
        let scope = (world.session, world.dimension);
        let (_, allocations) = test_alloc::count(|| {
            observer
                .local
                .capture(&mut same, scope, &authority, &facts, None)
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
            movement_states(Some(MovementMode::Swimming), (false, false), true, true)
                .collect::<Vec<_>>(),
            ["swimming", "in-water", "on-fire"]
        );
        assert!(
            movement_states(None, (false, false), false, false)
                .next()
                .is_none()
        );
    }

    /// Applies one base ability layer as the session's accepted update.
    fn layer(facts: &mut LocalPlayerFacts, sequence: u64, abilities: u32, values: u32) {
        facts.apply_local_abilities(
            1,
            2,
            sequence,
            protocol::AbilitiesUpdate {
                actor_unique_id: 3,
                player_permission: 0,
                command_permission: 0,
                layers: protocol::AbilityLayersEvidence::Received(Arc::from([
                    protocol::AbilityLayerEvidence {
                        layer_type: 1,
                        abilities,
                        values,
                        fly_speed_bits: 0,
                        vertical_fly_speed_bits: 0,
                        walk_speed_bits: 0,
                    },
                ])),
            },
        );
    }

    #[test]
    fn grants_are_absent_until_a_layer_defines_them() {
        let grants = bit::BUILD | bit::MINE | bit::DOORS_AND_SWITCHES | bit::OPEN_CONTAINERS;
        let mut facts = LocalPlayerFacts::new(1);
        facts.publish_player_game_mode(PlayerGameMode::Survival);
        facts.bind_local_abilities(1, 2, 3, true);
        assert_eq!(abilities(&facts).0, Some("survival"));
        assert_eq!(abilities(&facts).1.next(), None);
        layer(&mut facts, 1, bit::BUILD | bit::MINE, bit::MINE);
        assert_eq!(abilities(&facts).1.collect::<Vec<_>>(), ["mine"]);
        layer(&mut facts, 2, grants, grants);
        assert_eq!(
            abilities(&facts).1.collect::<Vec<_>>(),
            ["build", "mine", "doors-and-switches", "open-containers"]
        );
        facts.publish_player_game_mode(PlayerGameMode::Spectator);
        assert_eq!(
            abilities(&facts).1.collect::<Vec<_>>(),
            ["invulnerable", "flying", "no-clip"]
        );
    }

    #[test]
    fn spectator_override_survives_a_base_layer_attack_refresh() {
        let attacks = bit::ATTACK_PLAYERS | bit::ATTACK_MOBS;
        let mut facts = LocalPlayerFacts::new(1);
        facts.publish_player_game_mode(PlayerGameMode::Survival);
        facts.bind_local_abilities(1, 2, 3, true);
        layer(&mut facts, 1, attacks, bit::ATTACK_PLAYERS);
        assert_eq!(abilities(&facts).1.collect::<Vec<_>>(), ["attack-players"]);
        facts.publish_player_game_mode(PlayerGameMode::Spectator);
        layer(&mut facts, 2, attacks, attacks);
        assert_eq!(
            abilities(&facts).1.collect::<Vec<_>>(),
            ["invulnerable", "flying", "no-clip"]
        );
    }

    #[test]
    fn every_boolean_ability_in_an_accepted_layer_has_a_name() {
        let speeds = bit::FLY_SPEED | (1 << 14) | bit::VERTICAL_FLY_SPEED;
        let mut facts = LocalPlayerFacts::new(1);
        facts.publish_player_game_mode(PlayerGameMode::Survival);
        facts.bind_local_abilities(1, 2, 3, true);
        let mut seen = std::collections::BTreeSet::new();
        for (sequence, bit) in (0..20).map(|shift| 1 << shift).enumerate() {
            layer(&mut facts, sequence as u64 + 1, bit, bit);
            let names: Vec<_> = abilities(&facts).1.collect();
            assert_eq!(names.len(), usize::from(bit & speeds == 0), "{bit:#x}");
            seen.extend(names);
        }
        assert_eq!(seen.len(), 17);
        for name in ["teleport", "lightning", "muted"] {
            assert!(seen.contains(name));
        }
    }

    /// Loaded ground under the player.
    struct Floor;
    impl sim::CollisionWorld for Floor {
        fn collision_boxes(
            &self,
            query: sim::Aabb,
        ) -> Result<sim::CollisionQuery<Vec<sim::Aabb>>, sim::WorldQueryError> {
            let floor = sim::Aabb::new(
                sim::Vec3::new(-16.0, 0.0, -16.0),
                sim::Vec3::new(16.0, 1.0, 16.0),
            );
            let hit = floor.intersects(query).then_some(floor);
            Ok(sim::CollisionQuery::synthetic(hit.into_iter().collect()))
        }
    }

    #[test]
    fn completed_sneak_and_sprint_ticks_are_active_states() {
        let (authority, world) = fixture();
        let facts = LocalPlayerFacts::new(world.session);
        let mut physics = client_interaction::movement::LocalPhysicsController::default();
        let feet = [0.0, 1.0 + protocol::PLAYER_NETWORK_OFFSET, 0.0];
        physics.reanchor_network_position(feet, 0, true);
        let mut cache = Cache::default();
        let mut states = |input| {
            physics.advance(simulation_clock::TICK_DURATION * 2, input, &Floor);
            let mut modules = ModuleObservations::default();
            let scope = (world.session, world.dimension);
            cache.capture(&mut modules, scope, &authority, &facts, Some(&physics));
            modules.movement_states.unwrap().names.clone()
        };
        let input = sim::MovementInput {
            forward: 1.0,
            ..Default::default()
        };
        assert_eq!(states(input), ["walking"]);
        let sneaking = sim::MovementInput {
            sneaking: true,
            ..input
        };
        assert_eq!(states(sneaking), ["walking", "sneaking"]);
        assert_eq!(states(sim::MovementInput::default()), ["walking"]);
        let sprinting = sim::MovementInput {
            sprinting: true,
            ..input
        };
        assert_eq!(states(sprinting), ["walking", "sprinting"]);
    }
}
