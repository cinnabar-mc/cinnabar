use super::{entity, suite::carrier_v4_fixture};
use assets::{
    EntityAnimationLoop, EntityClipEvent, EntityClipSchedule, EntityGeometryScalar,
    RuntimeEntityAssets, entity::MAX_CLIP_RESTARTS_PER_TICK,
};

#[test]
fn clip_schedules_survive_the_carrier_and_stay_ordered() {
    let mut fixture = carrier_v4_fixture();
    let symbol = fixture.animation_clips[0].symbol;
    let event = |seconds| EntityClipEvent {
        time_seconds: EntityGeometryScalar::new(seconds).unwrap(),
        script: None,
    };
    let schedule = EntityClipSchedule {
        animation: symbol,
        start_delay: Some(0),
        events: Box::new([event(0.0), event(0.5)]),
    };
    fixture.clip_schedules = Box::new([schedule.clone()]);
    let decoded =
        RuntimeEntityAssets::decode(&entity::encode_entity_blob(&fixture).unwrap()).unwrap();
    assert_eq!(decoded.clip_schedule(symbol), Some(&schedule));
    assert_eq!(decoded.clip_schedule(symbol + 1), None);

    for events in [vec![event(0.5), event(0.0)], vec![event(-1.0)]] {
        fixture.clip_schedules[0].events = events.into();
        assert!(entity::encode_entity_blob(&fixture).is_err());
    }
    fixture.clip_schedules[0].events = Box::new([]);
    fixture.clip_schedules[0].start_delay = Some(fixture.molang_expressions.len() as u32);
    assert!(entity::encode_entity_blob(&fixture).is_err());
}

/// A rig reserves its timeline scripts once per pass a looping clip can play in one evaluation.
#[test]
fn timeline_scripts_are_reserved_for_every_loop_pass() {
    let reserved = |loop_mode, start_delay, scripts: usize| {
        let mut fixture = carrier_v4_fixture();
        fixture.animation_clips[0].loop_mode = loop_mode;
        let event = EntityClipEvent {
            time_seconds: EntityGeometryScalar::ZERO,
            script: Some(0),
        };
        fixture.clip_schedules = Box::new([EntityClipSchedule {
            animation: fixture.animation_clips[0].symbol,
            start_delay,
            events: vec![event; scripts].into(),
        }]);
        let decoded =
            RuntimeEntityAssets::decode(&entity::encode_entity_blob(&fixture).unwrap()).unwrap();
        (decoded.rig_script_ops(0), decoded.rig_pose_work(0))
    };
    let (once, idle_work) = reserved(EntityAnimationLoop::Once, None, 0);
    let scripts = reserved(EntityAnimationLoop::Once, None, 3).0 - once;
    assert!(scripts >= 3);
    let (looping, work) = reserved(EntityAnimationLoop::Loop, None, 3);
    assert_eq!(looping - once, scripts * (1 + MAX_CLIP_RESTARTS_PER_TICK));
    assert!(work > idle_work, "each scheduled clip is visited");
    assert!(reserved(EntityAnimationLoop::Loop, Some(0), 3).0 > looping);
}
