//! Callback-scoped native motion, food, actor and combat evidence, and its validation.
use crate::{
    ActorLife, CombatObservation, DroppedItemObservation, MotionObservation, ObservedActor,
    VitalsObservation, WorldTimeObservation,
};
use anyhow::{Result, ensure};
use std::sync::Arc;

/// Most published actor lives; the app checks it covers every actor its world admits.
pub const MAX_ACTOR_LIVES: usize = 8_193;

/// One admitted actor's current life, published for `read-actor-lives`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActorLifeObservation {
    pub runtime_id: u64,
    /// Player rows require the players grant; other actors require entities.
    pub player: bool,
    pub head_available: bool,
    pub life: ActorLife,
}

/// One posed model point and the columns of its linear transform.
#[derive(Clone, Debug)]
pub struct BonePose {
    pub name: Arc<str>,
    pub parent: Option<Arc<str>>,
    pub pivot: [f64; 3],
    pub axes: [[f32; 3]; 3],
}

/// One visible body in the renderer publication, indexed by runtime ID.
#[derive(Clone, Debug)]
pub struct BodyPose {
    pub player: bool,
    pub bones: Vec<BonePose>,
}

/// A retained combat event and its actor life captured by the owning authority.
#[derive(Clone, Copy, Debug)]
pub struct RecordedCombatObservation {
    pub event: CombatObservation,
    pub life: Option<u64>,
}

/// Actor reads a component imports, independent of its current grants.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct ActorImports {
    pub equipment: bool,
    pub effects: bool,
}

/// One remote actor's immutable observations at callback entry.
pub struct ActorDetails {
    pub equipment: Option<crate::ActorEquipment>,
    pub effects: Option<Vec<crate::ActorEffect>>,
}

/// A frame shares one table, including unchanged rows from previous frames.
pub type ActorRows = std::collections::HashMap<u64, Arc<ActorDetails>>;

/// Callback-scoped read-only facts captured by native owning adapters.
#[derive(Clone, Default)]
pub struct ModuleObservations {
    pub display: Option<Arc<crate::display::Display>>,
    /// The server world clock, fenced to the session that set it.
    pub world_time: Option<WorldTimeObservation>,
    pub motion: Option<MotionObservation>,
    pub vitals: Option<VitalsObservation>,
    pub attributes: Option<Arc<crate::Attributes>>,
    pub abilities: Option<Arc<crate::Abilities>>,
    pub movement_states: Option<Arc<crate::MovementStates>>,
    pub ping_ms: Option<u32>,
    /// Nearest first: the nearest `MAX_OBSERVED_ACTORS` players and the nearest
    /// `MAX_OBSERVED_ACTORS` other actors, so a grant's prefix is its kinds' nearest actors.
    pub actors: Arc<[ObservedActor]>,
    pub combat: Arc<[RecordedCombatObservation]>,
    /// Main-pass bodies still in the same life at callback dispatch.
    pub actor_bones: Option<Arc<std::collections::HashMap<u64, BodyPose>>>,
    /// Every admitted actor in the current dimension, sorted by runtime ID; shared by every mod
    /// in one frame.
    pub actor_lives: Arc<Vec<ActorLifeObservation>>,
    /// The nearest dropped item stacks, nearest first; shared by every mod in one frame.
    pub dropped_items: Arc<[DroppedItemObservation]>,
    /// Absent when no active component imports either read with a matching grant.
    pub actor_details: Option<Arc<ActorRows>>,
}

/// Checks one finite world vector without inventing missing native evidence.
fn finite(point: (f32, f32, f32)) -> bool {
    [point.0, point.1, point.2].into_iter().all(f32::is_finite)
}

/// Rejects malformed or oversized native facts before any sandbox import can read them.
pub(super) fn validate(facts: &ModuleObservations) -> Result<()> {
    let valid_name =
        |name: &str| !name.is_empty() && name.len() <= mod_api::MAX_PLAYER_STATE_NAME_BYTES;
    let valid_names = |names: &[String]| {
        names.len() <= mod_api::MAX_PLAYER_STATE_NAMES && names.iter().all(|name| valid_name(name))
    };
    ensure!(
        facts.attributes.as_deref().is_none_or(|a| a.session != 0
            && a.rows.len() <= mod_api::MAX_PLAYER_ATTRIBUTES
            && a.rows.iter().all(|r| !r.name.is_empty()
                && r.name.len() <= mod_api::MAX_PLAYER_ATTRIBUTE_NAME_BYTES
                && r.current.is_finite()
                && r.minimum.is_finite()
                && r.maximum.is_finite()
                && r.minimum <= r.maximum
                && r.default_value.is_none_or(f32::is_finite))),
        "invalid local attributes"
    );
    ensure!(
        facts.abilities.as_deref().is_none_or(|a| a.session != 0
            && a.game_mode.as_deref().is_none_or(valid_name)
            && valid_names(&a.names)),
        "invalid local abilities"
    );
    ensure!(
        facts
            .movement_states
            .as_deref()
            .is_none_or(|s| s.session != 0 && valid_names(&s.names)),
        "invalid movement states"
    );
    ensure!(
        facts.world_time.is_none_or(|time| time.session != 0),
        "invalid world time observation"
    );
    ensure!(
        facts.motion.as_ref().is_none_or(|m| m.session != 0
            && m.yaw.is_finite()
            && m.pitch.is_finite()
            && finite(m.velocity)),
        "invalid motion observation"
    );
    ensure!(
        facts.vitals.as_ref().is_none_or(|v| v.session != 0
            && [v.hunger, v.max_hunger, v.saturation]
                .into_iter()
                .flatten()
                .all(|n| n.is_finite() && n >= 0.0)),
        "invalid vitals observation"
    );
    ensure!(
        facts
            .vitals
            .as_ref()
            .and_then(|v| v.held_food.as_ref())
            .is_none_or(
                |food| food.saturation_modifier.is_finite() && food.saturation_modifier >= 0.0
            ),
        "invalid held food observation"
    );
    ensure!(
        [true, false].into_iter().all(|player| {
            facts
                .actors
                .iter()
                .filter(|observed| observed.actor.player == player)
                .count()
                <= mod_api::MAX_OBSERVED_ACTORS
        }) && facts.actors.iter().all(|observed| {
            let a = &observed.actor;
            a.session != 0
                && a.runtime_id != 0
                && finite(a.position)
                && a.look_origin.is_none_or(finite)
                && a.look_direction.is_none_or(finite)
                && a.yaw.is_finite()
                && a.pitch.is_finite()
                && a.identifier.len() <= 128
                && !a.identifier.chars().any(char::is_control)
                && a.name.len() <= mod_api::MAX_OBSERVED_ACTOR_NAME_BYTES
                && !a.name.chars().any(char::is_control)
                && a.health.is_none_or(|n| n.is_finite() && n >= 0.)
                && observed.max_health.is_none_or(|n| n.is_finite() && n > 0.)
                && a.boxes.len() <= mod_api::MAX_OBSERVED_ACTOR_BOXES
                && a.boxes.iter().all(|b| {
                    finite(b.min)
                        && finite(b.max)
                        && b.min.0 <= b.max.0
                        && b.min.1 <= b.max.1
                        && b.min.2 <= b.max.2
                })
        }),
        "invalid actor observation"
    );
    ensure!(
        facts.combat.len() <= mod_api::MAX_OBSERVED_COMBAT_EVENTS
            && facts
                .combat
                .windows(2)
                .all(|events| events[0].event.sequence < events[1].event.sequence)
            && facts
                .combat
                .iter()
                .map(|recorded| &recorded.event)
                .all(|e| e.sequence != 0
                    && e.session != 0
                    && e.runtime_id != 0
                    && finite(e.position)
                    && e.distance
                        .is_none_or(|n| n.is_finite() && (0.0..=128.0).contains(&n))),
        "invalid combat observation"
    );
    ensure!(
        facts.actor_lives.len() <= MAX_ACTOR_LIVES
            && facts
                .actor_lives
                .windows(2)
                .all(|lives| lives[0].runtime_id < lives[1].runtime_id),
        "invalid actor life observation"
    );
    ensure!(
        facts.dropped_items.len() <= mod_api::MAX_OBSERVED_ACTORS
            && facts.dropped_items.iter().all(|item| {
                item.session != 0
                    && item.runtime_id != 0
                    && finite(item.position)
                    && finite(item.velocity)
                    && item.count > 0
                    && item.identifier.as_ref().is_none_or(|identifier| {
                        identifier.len() <= mod_api::MAX_ITEM_IDENTIFIER_BYTES
                            && !identifier.chars().any(char::is_control)
                    })
            }),
        "invalid dropped item observation"
    );
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{ActorObservation, ActorObservationBounds, CombatKind};
    /// Creates native facts whose actor and event share an explicit session fence.
    pub(crate) fn facts() -> ModuleObservations {
        ModuleObservations {
            actors: Arc::from([ObservedActor {
                actor: ActorObservation {
                    session: 1,
                    dimension: 0,
                    runtime_id: 5,
                    identifier: "minecraft:player".into(),
                    yaw: 0.,
                    pitch: 0.,
                    pickable: true,
                    hittable: None,
                    look_origin: None,
                    look_direction: None,
                    player: true,
                    position: (0., 0., 0.),
                    boxes: vec![ActorObservationBounds {
                        min: (-0.3, 0., -0.3),
                        max: (0.3, 1.8, 0.3),
                    }],
                    name: "Player".into(),
                    invisible: false,
                    sneaking: false,
                    hurt: false,
                    health: Some(20.),
                },
                max_health: Some(20.),
                unique_id: -5,
            }]),
            combat: Arc::from([RecordedCombatObservation {
                life: Some(1),
                event: CombatObservation {
                    sequence: 1,
                    session: 1,
                    dimension: 0,
                    kind: CombatKind::Hurt,
                    local: false,
                    player: true,
                    runtime_id: 5,
                    distance: None,
                    position: (0., 0., 0.),
                },
            }]),
            ..Default::default()
        }
    }
    #[test]
    fn malformed_boxes_and_repeated_evidence_are_rejected() {
        let mut facts = facts();
        assert!(validate(&facts).is_ok());
        Arc::make_mut(&mut facts.actors)[0].max_health = Some(f32::NAN);
        assert!(validate(&facts).is_err());
        Arc::make_mut(&mut facts.actors)[0].max_health = Some(0.);
        assert!(validate(&facts).is_err());
        Arc::make_mut(&mut facts.actors)[0].max_health = None;
        assert!(validate(&facts).is_ok());
        Arc::make_mut(&mut facts.actors)[0].actor.boxes[0].min.0 = f32::NAN;
        assert!(validate(&facts).is_err());
        facts.actors = Arc::default();
        facts.combat = Arc::from([facts.combat[0]; 2]);
        assert!(validate(&facts).is_err());
    }

    /// Each kind may fill its own observation limit, so one kind never displaces the other.
    #[test]
    fn actor_rows_are_bounded_per_kind() {
        let mut facts = facts();
        let player = facts.actors[0].clone();
        let mut other = player.clone();
        other.actor.player = false;
        facts.actors = [player, other]
            .into_iter()
            .flat_map(|row| std::iter::repeat_n(row, mod_api::MAX_OBSERVED_ACTORS))
            .collect();
        assert!(validate(&facts).is_ok());
        facts.actors = facts
            .actors
            .iter()
            .chain(&facts.actors[..1])
            .cloned()
            .collect();
        assert!(validate(&facts).is_err());
    }

    /// Lives must stay sorted by unique runtime ID, within the published bound.
    #[test]
    fn unsorted_repeated_or_oversized_lives_are_rejected() {
        let life = |runtime_id| ActorLifeObservation {
            head_available: false,
            runtime_id,
            player: false,
            life: ActorLife {
                life: 1,
                dead: false,
            },
        };
        let mut facts = ModuleObservations {
            actor_lives: Arc::new(vec![life(1), life(5)]),
            ..Default::default()
        };
        assert!(validate(&facts).is_ok());
        facts.actor_lives = Arc::new(vec![life(5), life(1)]);
        assert!(validate(&facts).is_err());
        facts.actor_lives = Arc::new(vec![life(5), life(5)]);
        assert!(validate(&facts).is_err());
        facts.actor_lives = Arc::new((0..=MAX_ACTOR_LIVES as u64).map(life).collect());
        assert!(validate(&facts).is_err());
        Arc::make_mut(&mut facts.actor_lives).pop();
        assert!(validate(&facts).is_ok());
    }

    /// Dropped-item rows bound their count and values like actor rows.
    #[test]
    fn malformed_dropped_items_are_rejected() {
        let item = |runtime_id| DroppedItemObservation {
            session: 1,
            dimension: 0,
            runtime_id,
            identifier: Some("minecraft:apple".into()),
            metadata: 0,
            count: 1,
            position: (0., 0., 0.),
            velocity: (0., 0., 0.),
            on_ground: Some(true),
        };
        let mut facts = ModuleObservations {
            dropped_items: Arc::from([item(1)]),
            ..Default::default()
        };
        assert!(validate(&facts).is_ok());
        let mut zero_session = item(1);
        zero_session.session = 0;
        facts.dropped_items = Arc::from([zero_session]);
        assert!(validate(&facts).is_err());
        let mut zero_id = item(0);
        zero_id.runtime_id = 0;
        facts.dropped_items = Arc::from([zero_id]);
        assert!(validate(&facts).is_err());
        let mut empty = item(1);
        empty.count = 0;
        facts.dropped_items = Arc::from([empty]);
        assert!(validate(&facts).is_err());
        let mut nan = item(1);
        nan.position.1 = f32::NAN;
        facts.dropped_items = Arc::from([nan]);
        assert!(validate(&facts).is_err());
        let mut nan = item(1);
        nan.velocity.0 = f32::INFINITY;
        facts.dropped_items = Arc::from([nan]);
        assert!(validate(&facts).is_err());
        let mut long = item(1);
        long.identifier = Some("x".repeat(mod_api::MAX_ITEM_IDENTIFIER_BYTES + 1));
        facts.dropped_items = Arc::from([long]);
        assert!(validate(&facts).is_err());
        facts.dropped_items = (1..=mod_api::MAX_OBSERVED_ACTORS as u64 + 1)
            .map(item)
            .collect();
        assert!(validate(&facts).is_err());
        facts.dropped_items = Arc::from([item(1), item(2)]);
        assert!(validate(&facts).is_ok());
    }

    #[test]
    fn local_player_facts_bound_names_and_rows() {
        let mut facts = ModuleObservations::default();
        let row = crate::Attribute {
            name: "a".repeat(mod_api::MAX_PLAYER_ATTRIBUTE_NAME_BYTES),
            current: 0.,
            minimum: -1.,
            maximum: 1.,
            default_value: Some(0.),
        };
        facts.attributes = Some(Arc::new(crate::Attributes {
            session: 1,
            dimension: 0,
            rows: vec![row.clone(); mod_api::MAX_PLAYER_ATTRIBUTES],
        }));
        validate(&facts).unwrap();
        Arc::make_mut(facts.attributes.as_mut().unwrap())
            .rows
            .push(row);
        assert!(validate(&facts).is_err());
        facts.attributes = None;
        facts.movement_states = Some(Arc::new(crate::MovementStates {
            session: 1,
            dimension: 0,
            names: vec!["x".into(); mod_api::MAX_PLAYER_STATE_NAMES + 1],
        }));
        assert!(validate(&facts).is_err());
    }
}
