use assets::{
    EntityClipEvent, EntityClipSchedule, EntityGeometryScalar, entity::timeline_key_time,
};
use serde_json::{Map, Value};

use super::super::molang::MolangCompiler;

/// Fields naming effects by alias, resolved against the playing entity by the session.
const EFFECT_FIELDS: [&str; 2] = ["particle_effects", "sound_effects"];

/// Compiles what an animation schedules along its time; returns the schedule, if it authored
/// one, and how many fragments were dropped.
pub(super) fn compile(
    animation: u32,
    definition: &Map<String, Value>,
    molang: &mut MolangCompiler,
) -> (Option<EntityClipSchedule>, usize) {
    let mut dropped = 0;
    let start_delay = match definition.get("start_delay") {
        Some(Value::Null) | None => None,
        Some(value) => {
            let compiled = match value {
                Value::String(text) => molang.compile(text).ok(),
                Value::Number(number) => molang.compile(&number.to_string()).ok(),
                _ => None,
            };
            dropped += usize::from(compiled.is_none());
            compiled
        }
    };
    let mut events = Vec::new();
    for (time, value) in timeline(definition, "timeline") {
        let Some(statements) = client_statements(value) else {
            dropped += 1;
            continue;
        };
        match molang.compile_script(&statements) {
            Ok((script, skipped)) => {
                dropped += skipped;
                events.extend(script.map(|script| event(time, Some(script))));
            }
            Err(_) => dropped += 1,
        }
    }
    let mut effect_times = EFFECT_FIELDS
        .iter()
        .flat_map(|field| timeline(definition, field))
        .map(|(time, _)| time)
        .collect::<Vec<_>>();
    effect_times.sort_by_key(|time| time.get().to_bits());
    effect_times.dedup();
    events.extend(effect_times.into_iter().map(|time| event(time, None)));
    // Stable, so each time keeps its script ahead of its effects.
    events.sort_by(|left, right| left.time_seconds.get().total_cmp(&right.time_seconds.get()));
    let schedule = (start_delay.is_some() || !events.is_empty()).then(|| EntityClipSchedule {
        animation,
        start_delay,
        events: events.into(),
    });
    (schedule, dropped)
}

/// The entries of one time-keyed field, skipping keys that are not plain decimal times.
fn timeline<'a>(
    definition: &'a Map<String, Value>,
    field: &str,
) -> impl Iterator<Item = (EntityGeometryScalar, &'a Value)> {
    definition
        .get(field)
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| {
            let time = timeline_key_time(key).and_then(EntityGeometryScalar::new)?;
            Some((time, value))
        })
}

/// The Molang statements of a timeline entry; commands and entity events run on the server.
fn client_statements(value: &Value) -> Option<Vec<&str>> {
    let statements = match value {
        Value::String(statement) => vec![statement.as_str()],
        Value::Array(entries) => entries.iter().map(Value::as_str).collect::<Option<_>>()?,
        _ => return None,
    };
    Some(
        statements
            .into_iter()
            .filter(|statement| !statement.trim_start().starts_with(['/', '@']))
            .collect(),
    )
}

fn event(time_seconds: EntityGeometryScalar, script: Option<u32>) -> EntityClipEvent {
    EntityClipEvent {
        time_seconds,
        script,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compile_json(value: Value) -> (Option<EntityClipSchedule>, usize) {
        super::compile(
            4,
            value.as_object().unwrap(),
            &mut MolangCompiler::default(),
        )
    }

    #[test]
    fn scripts_and_effects_share_one_time_ordered_schedule() {
        let (schedule, dropped) = compile_json(serde_json::json!({
            "start_delay": 0.0425,
            "timeline": {"0.5": "v.blink = 0;", "0.0": ["v.blink = 1;", "/say hi"]},
            "sound_effects": {"0.5": {"effect": "click"}, "10.0": {"effect": "clack"}},
            "particle_effects": {"0.5": [{"effect": "flash"}], "2.0": {"effect": "smoke"}},
        }));
        let schedule = schedule.unwrap();
        assert_eq!(dropped, 0);
        assert_eq!(schedule.animation, 4);
        assert!(schedule.start_delay.is_some());
        let events = schedule
            .events
            .iter()
            .map(|event| (event.time_seconds.get(), event.script.is_some()))
            .collect::<Vec<_>>();
        assert_eq!(
            events,
            [
                (0.0, true),
                (0.5, true),
                (0.5, false),
                (2.0, false),
                (10.0, false)
            ]
        );
    }

    #[test]
    fn a_random_start_delay_stays_an_expression() {
        let (schedule, dropped) =
            compile_json(serde_json::json!({"start_delay": "math.random(10, 20)"}));
        assert_eq!(dropped, 0);
        assert!(schedule.unwrap().start_delay.is_some());
        let (schedule, dropped) = compile_json(serde_json::json!({"start_delay": [1.0]}));
        assert_eq!((schedule, dropped), (None, 1));
    }

    #[test]
    fn plain_animations_have_no_schedule_and_bad_fragments_are_counted() {
        assert_eq!(
            compile_json(serde_json::json!({"bones": {}, "start_delay": null})),
            (None, 0)
        );
        let (schedule, dropped) = compile_json(serde_json::json!({
            "timeline": {"0.0": 3, "1.0": "v.a = query.not_a_query;", "x": "v.a = 1;"},
        }));
        assert_eq!((schedule, dropped), (None, 2));
    }
}
