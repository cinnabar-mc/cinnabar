use super::{entity, suite::carrier_v4_fixture};
use assets::{EntityClipEvent, EntityClipSchedule, EntityGeometryScalar, RuntimeEntityAssets};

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
        start_delay: EntityGeometryScalar::new(0.25).unwrap(),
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
}
