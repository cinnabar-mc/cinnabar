//! Current-frame interaction output from the explicitly selected personal component.

use bevy::prelude::Resource;

/// The host validates outputs before publishing them; absence keeps vanilla reach.
#[derive(Resource, Debug, Default)]
pub struct ModInteraction {
    /// Committed explicit requests waiting for a movement carrier in this world.
    pub block_breaks: Vec<[i32; 3]>,
    pub block_break_scope: Option<(u64, i32)>,
    pub attack_reach: Option<f32>,
    pub attack_pulse: bool,
    /// Ordinary crosshair mining hold, renewed by a successful mod frame.
    pub block_mining: bool,
    /// Destination for physically held mining; does not change the view or attack input.
    pub block_mining_target: Option<[f32; 3]>,
}

/// Applies a bounded personal actor reach without enabling attacks forbidden by the mode.
pub fn effective_reach(default: f64, interaction: Option<&ModInteraction>) -> f64 {
    if default <= 0.0 {
        return default;
    }
    interaction
        .and_then(|interaction| interaction.attack_reach)
        .filter(|reach| (0.0..=mod_api::MAX_ENTITY_REACH_BLOCKS).contains(reach))
        .map_or(default, f64::from)
}

/// Checks obstructions along the actor ray while retaining ordinary block-pick distance.
pub fn block_pick_reach(default: f64, actor_reach: f64) -> f64 {
    default.max(actor_reach)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use client_world::{
        ActorSnapshot, WorldAuthority, game_mode_capabilities::SURVIVAL_ATTACK_REACH,
    };
    use gameplay::melee::{Crosshair, TargetRange, classify, pick_actor};

    use super::*;

    /// Admits a remote player at a fixed distance along the test ray.
    fn player(distance: f32) -> ActorSnapshot {
        let position = [0.0, 0.0, -distance];
        let mut authority = WorldAuthority::new(
            protocol::WorldBootstrap {
                dimension: 0,
                local_player_runtime_id: 0,
                local_player_unique_id: 0,
                player_position: position,
                world_spawn_position: [0; 3],
                air_network_id: protocol::air_network_id(false),
                block_network_ids_are_hashes: false,
            },
            Arc::new(assets::RuntimeAssets::diagnostic()),
            None,
            position,
            None,
        );
        let spawn = protocol::ActorSpawnEvent {
            dimension: 0,
            unique_id: 9,
            runtime_id: 9,
            kind: protocol::ActorKind::Player {
                uuid: [0; 16],
                username: "remote".into(),
            },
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
        };
        authority
            .apply_ordered_event(
                protocol::WorldEvent::Actor(protocol::ActorEvent::Spawn(spawn)),
                Some(1),
            )
            .unwrap();
        authority.actor(9).expect("remote player admitted").clone()
    }

    /// Applies the production pick and attack limits to one remote player.
    fn crosshair(
        actor: &ActorSnapshot,
        interaction: Option<&ModInteraction>,
        block_distance: Option<f64>,
    ) -> Crosshair {
        let pick = effective_reach(
            gameplay::mining::survival_reach(protocol::PlayerInputMode::Mouse),
            interaction,
        );
        let attack = effective_reach(SURVIVAL_ATTACK_REACH, interaction);
        let actor = pick_actor(
            std::iter::once(actor),
            None,
            [0.0, 1.62, 0.0],
            [0.0, 0.0, -1.0],
            pick,
        );
        classify(actor, block_distance, TargetRange::new(pick, attack, false))
    }

    #[test]
    fn absent_or_disabled_override_keeps_vanilla_attack_admission() {
        let player = player(4.0);
        assert_eq!(crosshair(&player, None, None), Crosshair::Miss);
        assert_eq!(
            crosshair(&player, Some(&ModInteraction::default()), None),
            Crosshair::Miss
        );
    }

    #[test]
    fn personal_reach_admits_an_actor_within_the_requested_range() {
        let interaction = ModInteraction {
            attack_reach: Some(5.0),
            ..Default::default()
        };
        let target = player(4.0);
        assert!(matches!(
            crosshair(&target, Some(&interaction), None),
            Crosshair::Actor(_)
        ));
        assert_eq!(
            crosshair(&target, Some(&interaction), Some(2.0)),
            Crosshair::Block
        );
        assert_eq!(
            crosshair(&player(5.8), Some(&interaction), None),
            Crosshair::Miss
        );
    }

    #[test]
    fn personal_reach_extends_the_actor_pick_ray_within_the_local_bound() {
        let interaction = ModInteraction {
            attack_reach: Some(mod_api::MAX_ENTITY_REACH_BLOCKS),
            ..Default::default()
        };
        let target = player(mod_api::MAX_ENTITY_REACH_BLOCKS + 0.25);
        assert_eq!(crosshair(&target, None, None), Crosshair::Miss);
        assert!(matches!(
            crosshair(&target, Some(&interaction), None),
            Crosshair::Actor(_)
        ));
        assert_eq!(
            crosshair(
                &player(mod_api::MAX_ENTITY_REACH_BLOCKS + 1.0),
                Some(&interaction),
                None
            ),
            Crosshair::Miss
        );
        assert_eq!(
            crosshair(&target, Some(&interaction), Some(4.0)),
            Crosshair::Block
        );
    }

    #[test]
    fn personal_override_preserves_attack_eligibility_and_unmodified_defaults() {
        for mode in [
            protocol::PlayerGameMode::Survival,
            protocol::PlayerGameMode::Adventure,
            protocol::PlayerGameMode::Creative,
            protocol::PlayerGameMode::Spectator,
        ] {
            let caps = client_world::game_mode_capabilities::GameModeCapabilities::for_mode(mode);
            for input in [
                protocol::PlayerInputMode::Mouse,
                protocol::PlayerInputMode::GamePad,
                protocol::PlayerInputMode::Touch,
            ] {
                let pick = if caps.creative_reach {
                    gameplay::mining::creative_reach(input)
                } else {
                    gameplay::mining::survival_reach(input)
                };
                assert_eq!(effective_reach(pick, None), pick);
                assert_eq!(effective_reach(caps.attack_reach, None), caps.attack_reach);
                for reach in [0.0, 1.0, mod_api::MAX_ENTITY_REACH_BLOCKS] {
                    let interaction = ModInteraction {
                        attack_reach: Some(reach),
                        ..Default::default()
                    };
                    assert_eq!(
                        effective_reach(caps.attack_reach, Some(&interaction)),
                        if caps.can_attack {
                            f64::from(reach)
                        } else {
                            0.0
                        }
                    );
                    assert_eq!(effective_reach(pick, Some(&interaction)), f64::from(reach));
                }
            }
        }
    }

    #[test]
    fn shorter_actor_reach_keeps_distant_blocks_available_for_mining() {
        let interaction = ModInteraction {
            attack_reach: Some(SURVIVAL_ATTACK_REACH as f32),
            ..Default::default()
        };
        let vanilla_pick = gameplay::mining::survival_reach(protocol::PlayerInputMode::Mouse);
        let actor_pick = effective_reach(vanilla_pick, Some(&interaction));
        let block_distance = 4.0;
        let observed = (block_distance <= block_pick_reach(vanilla_pick, actor_pick))
            .then_some(block_distance);
        let crosshair = classify(
            None,
            observed,
            TargetRange::new(actor_pick, SURVIVAL_ATTACK_REACH, false),
        );
        assert_eq!(crosshair, Crosshair::Block);
        let mut runtime = gameplay::melee::MeleeRuntime::default();
        runtime.observe_crosshair(crosshair);
        assert!(
            !runtime.actor_in_front(),
            "no actor may veto mining this block"
        );
    }

    #[test]
    fn invalid_adapter_value_cannot_widen_reach() {
        for reach in [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            -1.0,
            mod_api::MAX_ENTITY_REACH_BLOCKS + 1.0,
        ] {
            let interaction = ModInteraction {
                attack_reach: Some(reach),
                ..Default::default()
            };
            assert_eq!(
                effective_reach(SURVIVAL_ATTACK_REACH, Some(&interaction)),
                SURVIVAL_ATTACK_REACH
            );
        }
    }

    #[test]
    fn zero_reach_remains_an_explicit_override() {
        let interaction = ModInteraction {
            attack_reach: Some(0.0),
            ..Default::default()
        };
        assert_eq!(
            effective_reach(SURVIVAL_ATTACK_REACH, Some(&interaction)),
            0.0
        );
        assert_eq!(
            crosshair(&player(2.0), Some(&interaction), None),
            Crosshair::Miss
        );
    }
}
