//! System-level allowances span emitters and are renewed only for the next simulation step.

use serde_json::json;

use super::*;
use crate::event_tests::{document, limits};
use crate::world::EmptyWorld;

#[test]
fn undrained_sounds_keep_the_latest_entries_across_bounded_step_outputs() {
    let count = MAX_QUEUED_SOUNDS * 3 / 4;
    let sequence: Vec<_> = (0..count)
        .map(|index| {
            json!({
                "sound_effect": {"event_name": format!("sound{index}")}
            })
        })
        .collect();
    let mut system = ParticleSystem::default();
    assert!(system.register_effect(&document(
        json!({
            "minecraft:particle_lifetime_events": {"creation_event": "fan"}
        }),
        json!({"fan": {"sequence": sequence}})
    )));
    let parent = SpawnRequest {
        effect: "test:budget".into(),
        ..SpawnRequest::default()
    };
    for _ in 0..2 {
        system.spawn(&parent).unwrap();
        system.step(0.01, &EmptyWorld);
    }
    let skipped = count * 2 - MAX_QUEUED_SOUNDS;
    let expected: Vec<_> = (skipped..count)
        .chain(0..count)
        .map(|index| format!("sound{index}"))
        .collect();
    let actual: Vec<_> = system
        .take_sounds()
        .into_iter()
        .map(|sound| sound.name.into_string())
        .collect();
    assert_eq!(actual, expected);
    assert_eq!(system.event_overflows.sounds, skipped as u64);
    assert!(system.take_sounds().is_empty());
}

#[test]
fn sounds_displaced_by_pushed_ones_are_counted() {
    let mut system = ParticleSystem::default();
    for index in 0..MAX_QUEUED_SOUNDS + 2 {
        system.push_sound(ParticleSound {
            name: format!("sound{index}").into(),
            position: [0.0; 3],
        });
    }
    assert_eq!(system.event_overflows.sounds, 2);
    let sounds = system.take_sounds();
    assert_eq!(sounds.len(), MAX_QUEUED_SOUNDS);
    assert_eq!(&*sounds[0].name, "sound2");
}

#[test]
fn nested_spawn_admission_and_overflow_counts_are_shared_across_emitters() {
    let sequence: Vec<_> = (0..6)
        .map(|_| {
            json!({
                "particle_effect": {"effect": "test:child"}
            })
        })
        .collect();
    let mut system = ParticleSystem::default();
    assert!(system.register_effect(&document(
        json!({
            "minecraft:particle_lifetime_events": {"creation_event": "fan"}
        }),
        json!({"fan": {"sequence": sequence}})
    )));
    let mut child: serde_json::Value =
        serde_json::from_slice(&document(json!({}), json!({}))).unwrap();
    child["particle_effect"]["description"]["identifier"] = json!("test:child");
    assert!(system.register_effect(&serde_json::to_vec(&child).unwrap()));
    let parent = SpawnRequest {
        effect: "test:budget".into(),
        ..SpawnRequest::default()
    };
    system.spawn(&parent).unwrap();
    system.spawn(&parent).unwrap();
    system.step_with_output(
        0.01,
        &EmptyWorld,
        Outputs::with_limits(limits(100, 8, 2, 4)),
    );
    assert_eq!(
        system.emitter_count(),
        4,
        "two admitted children join the two live parents"
    );
    assert_eq!(system.event_overflows.spawns, 10);
    assert_eq!(system.event_overflows.work, 0);
    system.spawn(&parent).unwrap();
    system.step_with_output(
        0.01,
        &EmptyWorld,
        Outputs::with_limits(limits(100, 8, 2, 4)),
    );
    assert_eq!(
        system.emitter_count(),
        7,
        "a new step admits two more children"
    );
    assert_eq!(system.event_overflows.spawns, 14);
}

#[test]
fn exhausted_work_is_shared_with_later_emitters_and_resets_for_the_next_step() {
    let sequence: Vec<_> = (0..100)
        .map(|_| json!({"expression": "v.work = v.work + 1;"}))
        .collect();
    let mut system = ParticleSystem::default();
    assert!(system.register_effect(&document(
        json!({
            "minecraft:particle_lifetime_events": {"creation_event": "fan"}
        }),
        json!({"fan": {"sequence": sequence}})
    )));
    let mut later: serde_json::Value = serde_json::from_slice(&document(
        json!({
            "minecraft:particle_lifetime_events": {"creation_event": "mark"}
        }),
        json!({"mark": {"expression": "v.mark = 1;"}}),
    ))
    .unwrap();
    later["particle_effect"]["description"]["identifier"] = json!("test:later");
    assert!(system.register_effect(&serde_json::to_vec(&later).unwrap()));
    system
        .spawn(&SpawnRequest {
            effect: "test:budget".into(),
            ..SpawnRequest::default()
        })
        .unwrap();
    let request = SpawnRequest {
        effect: "test:later".into(),
        ..SpawnRequest::default()
    };
    let first = system.spawn(&request).unwrap();
    system.step_with_output(0.01, &EmptyWorld, Outputs::with_limits(limits(16, 8, 4, 4)));
    let emitter = system
        .emitters
        .iter()
        .find(|emitter| emitter.id == first)
        .unwrap();
    let slot = emitter.def.interner.get("mark").unwrap() as usize;
    assert!(
        emitter.vars[slot].is_nan(),
        "later emitters cannot renew the step allowance"
    );
    assert!(system.event_overflows.work > 0);
    let next = system.spawn(&request).unwrap();
    system.step_with_output(0.01, &EmptyWorld, Outputs::with_limits(limits(16, 8, 4, 4)));
    let emitter = system
        .emitters
        .iter()
        .find(|emitter| emitter.id == next)
        .unwrap();
    assert_eq!(emitter.vars[slot], 1.0);
}

#[test]
fn particle_events_emit_one_child_and_also_play_the_sound() {
    for (kind, count, speed) in [
        ("particle", 1, 0.0),
        ("particle_with_velocity", 1, 2.0),
        ("emitter", 4, 0.0),
    ] {
        let mut system = ParticleSystem::default();
        assert!(system.register_effect(&document(
            json!({
                "minecraft:particle_initial_speed": 2,
                "minecraft:particle_lifetime_events": {"timeline": {"0.01": "trail"}}
            }),
            json!({"trail": {
                "particle_effect": {"type": kind, "effect": "test:trail"},
                "sound_effect": {"event_name": "test:pop"}
            }})
        )));
        let mut child: serde_json::Value = serde_json::from_slice(&document(
            if kind == "emitter" {
                json!({"minecraft:emitter_rate_instant": {"num_particles": 4}})
            } else {
                json!({"minecraft:emitter_rate_manual": {"max_particles": 4}})
            },
            json!({}),
        ))
        .unwrap();
        child["particle_effect"]["description"]["identifier"] = json!("test:trail");
        assert!(system.register_effect(&serde_json::to_vec(&child).unwrap()));
        system
            .spawn(&SpawnRequest {
                effect: "test:budget".into(),
                ..Default::default()
            })
            .unwrap();
        system.step(0.02, &EmptyWorld);
        system.step(0.02, &EmptyWorld);
        let sounds = system.take_sounds();
        assert_eq!(sounds.len(), 1);
        assert_eq!(&*sounds[0].name, "test:pop");
        let trail = &system.emitters[1].particles;
        assert_eq!(trail.len(), count, "{kind}");
        assert_eq!(trail[0].vel, [speed, 0., 0.]);
    }
}

#[test]
fn rotated_children_inherit_world_motion_once_at_creation_and_on_the_timeline() {
    let mut system = ParticleSystem::default();
    assert!(system.register_effect(&document(
        json!({
            "minecraft:emitter_local_space": {"position": true, "rotation": true},
            "minecraft:particle_initial_speed": 2,
            "minecraft:particle_lifetime_events": {
                "creation_event": "trail", "timeline": {"0.1": "trail"}
            }
        }),
        json!({"trail": {"particle_effect": {
            "type": "particle_with_velocity", "effect": "test:trail"
        }}})
    )));
    let mut child: serde_json::Value = serde_json::from_slice(&document(
        json!({
            "minecraft:emitter_local_space": {"position": true, "rotation": true},
            "minecraft:emitter_shape_point": {"direction": [0, 1, 0]},
            "minecraft:particle_initial_speed": 1,
            "minecraft:particle_motion_dynamic": {}
        }),
        json!({}),
    ))
    .unwrap();
    child["particle_effect"]["description"]["identifier"] = json!("test:trail");
    assert!(system.register_effect(&serde_json::to_vec(&child).unwrap()));
    system
        .spawn(&SpawnRequest {
            effect: "test:budget".into(),
            basis: Some([[0., 2., 0.], [-1., 0., 0.], [0., 0., 1.]]),
            ..Default::default()
        })
        .unwrap();
    system.step(0.25, &EmptyWorld);
    system.step(0.25, &EmptyWorld);
    assert_eq!(system.emitter_count(), 3);
    for child in system.emitters.iter().skip(1) {
        // Local X carries the parent's speed along world Y. The child's own Y points left.
        assert_eq!(child.world_position(0).0, [-0.25, 1., 0.]);
    }
}
