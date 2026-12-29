//! The structured snapshot `state` returns, named as the graphical client names its fields.

use crate::{session::Session, terrain::Terrain};
use gameplay::movement::PhysicsCollisionRegistries;
use protocol::ActorKind;
use serde_json::{Value, json};

/// Actors listed nearest first; `actor_count` still counts the rest.
const MAX_LISTED_ACTORS: usize = 32;

/// Nearby actors with their distance from the player's eye, nearest first.
pub fn actors(t: &Terrain) -> Vec<(f32, Value)> {
    let eye = t.motion.physics.render_eye_position().unwrap_or_default();
    let world = &t.authority;
    let mut actors: Vec<_> = world
        .remote_actors()
        .map(|actor| {
            let distance = gameplay::melee::pick_distance(eye, actor.position);
            let (kind, name) = match &actor.kind {
                ActorKind::Player { username, .. } => (
                    assets::facts::entity::NativeEntityClass::Player.identifier(),
                    Some(username.to_string()),
                ),
                ActorKind::Entity { identifier } => (
                    Some(identifier.as_ref()),
                    world
                        .actor_name_tag(actor.unique_id)
                        .map(|name| name.to_string()),
                ),
            };
            let report = json!({
                "unique_id": actor.unique_id,
                "runtime_id": actor.runtime_id,
                "type": kind,
                "name": name,
                "position": actor.position,
                "distance": distance,
                "health": world.actor_health_by_unique(actor.unique_id),
            });
            (distance, report)
        })
        .collect();
    actors.sort_by(|a, b| a.0.total_cmp(&b.0));
    actors
}

fn player_motion(t: &Terrain) -> Value {
    let physics = &t.motion.physics;
    let state = physics.state();
    let flying = t
        .items
        .player
        .facts
        .game_mode_capabilities()
        .map(|caps| caps.flight.is_flying());
    let stance = physics.latest_sneak_sprint();
    json!({
        "mode": format!("{:?}", physics.mode()),
        "tick": state.map(|state| state.tick),
        "velocity": state.map(|state| [state.velocity.x, state.velocity.y, state.velocity.z]),
        "on_ground": state.map(|state| state.on_ground),
        "in_water": physics.in_water(),
        "fall_distance": state.map(|state| state.fall_distance()),
        "sneaking": stance.map(|(sneaking, _)| sneaking),
        "sprinting": stance.map(|(_, sprinting)| sprinting),
        "flying": flying,
        "item_use": {
            "active": t.interactions.item_use.is_using(),
            "movement_modifier": t.interactions.item_use.movement_modifier(),
        },
        "mining": t.interactions.mining_target(),
        "selected_item": t.items.selected(),
        "dimension_transfer": t.lifecycle.transferring(),
        "respawn_input_held": t.lifecycle.input_held(),
    })
}

/// The whole snapshot of a session in its world.
fn world(t: &Terrain, physics: &PhysicsCollisionRegistries) -> Value {
    let facts = &t.items.player.facts;
    let ticker = &t.motion.ticker;
    let grounded = t.motion.physics.state().is_some_and(|s| s.on_ground);
    let stat = |[current, maximum]: [f32; 2]| json!({"current": current, "maximum": maximum});
    let hunger = facts.hunger().map(|hunger| {
        let scale = f32::from(hunger.scale());
        stat([
            f32::from(hunger.current()) / scale,
            f32::from(hunger.maximum()) / scale,
        ])
    });
    let mut actors = actors(t);
    let actor_count = actors.len();
    actors.truncate(MAX_LISTED_ACTORS);
    let view = t.view(physics);
    json!({
        "session_active": true,
        "in_world": true,
        "screens": [t.screen()],
        "driven": t.motion.controls.driven(),
        "feet": t.motion.physics.render_feet_position(),
        "eye": t.motion.physics.render_eye_position(),
        "rotation": {"yaw": t.motion.rotation[1], "pitch": t.motion.rotation[0]},
        "server_position": t.authority.resolved_server_position().position,
        "tick": ticker.sent_physics_packet_count(),
        "grounded": grounded,
        "player_motion": player_motion(t),
        "health": t.items.health.map(stat),
        "hunger": hunger,
        "game_mode": facts.player_game_mode().map(|mode| format!("{mode:?}")),
        "immobile": facts.is_immobile(),
        "dimension": t.authority.current_dimension(),
        "chunks": {"loaded_columns": t.loaded_columns()},
        "actor_count": actor_count,
        "actors": actors.into_iter().map(|(_, actor)| actor).collect::<Vec<_>>(),
        "target": t.interactions.target(&view).report(&view),
        "held_item": t.items.held(),
        "inventory": t.items.snapshot(),
        "packs": t.packs,
        "protocol": {
            "inputs_sent": ticker.sent_physics_packet_count(),
            "inputs_pending": ticker.pending_count(),
            "ticks_dropped": ticker.dropped_tick_count(),
        },
        "ignored_events": t.ignored,
    })
}

impl Session {
    /// The world once its first input was sent; a caller can act on it from then on.
    pub fn playing(&self) -> Option<&Terrain> {
        self.terrain
            .as_ref()
            .filter(|t| t.motion.ticker.sent_physics_packet_count() > 0)
    }

    /// The session's snapshot; `physics` is present once its world has arrived.
    pub fn state(&self, physics: Option<&PhysicsCollisionRegistries>) -> Value {
        let mut state = match self.playing().zip(physics) {
            Some((t, physics)) => world(t, physics),
            None => json!({
                "session_active": true,
                "in_world": false,
                "screens": ["Loading"],
                "ignored_events": self.terrain.as_ref().map(|t| &t.ignored),
            }),
        };
        state["primitive_shapes"] = json!({
            "shapes": self.terrain.as_ref().map_or(0, |t| t.shapes.len()),
            "skipped_entries": self.terrain.as_ref().map_or(0, |t| t.skipped_shapes),
        });
        self.messages.report(&mut state);
        state["form"] = json!(self.terrain.as_ref().map(|t| t.forms.report()));
        state
    }
}
