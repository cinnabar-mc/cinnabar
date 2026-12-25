//! Queries over the level clock and over plain arguments.
use super::*;

const DAY_TICKS: i64 = 24_000;
const SUNRISE_OFFSET_TICKS: i64 = 6_000;

/// Days since the level began, counted from midnight, including the elapsed part of the day.
pub(super) fn day(world_time: Option<i64>) -> f32 {
    world_time.map_or(0.0, |time| {
        ((time + SUNRISE_OFFSET_TICKS) as f64 / DAY_TICKS as f64) as f32
    })
}

/// Fraction of the current day, 0 at midnight and 0.5 at noon.
pub(super) fn time_of_day(world_time: Option<i64>) -> f32 {
    world_time.map_or(0.0, |time| {
        ((time + SUNRISE_OFFSET_TICKS) % DAY_TICKS) as f32 / DAY_TICKS as f32
    })
}

/// Moon phase from 0 (full) to 7.
pub(super) fn moon_phase(world_time: Option<i64>) -> f32 {
    world_time.map_or(0, |time| (time / DAY_TICKS).unsigned_abs() & 7) as f32
}

/// Moon brightness for the current phase: full 1, new 0.
pub(super) fn moon_brightness(world_time: Option<i64>) -> f32 {
    world_time.map_or(0.0, |_| (moon_phase(world_time) - 4.0).abs() * 0.25)
}

/// Whether the first argument equals any (or all) of at least two others.
pub(super) fn first_equals(arguments: &[MolangValue], every: bool) -> bool {
    let [first, others @ ..] = arguments else {
        return false;
    };
    if others.len() < 2 {
        return false;
    }
    if every {
        others.iter().all(|other| other == first)
    } else {
        others.iter().any(|other| other == first)
    }
}

/// Whether the first of three numbers lies between the other two, both included.
pub(super) fn in_range(arguments: &[MolangValue]) -> bool {
    matches!(
        arguments,
        [
            MolangValue::Number(value),
            MolangValue::Number(low),
            MolangValue::Number(high),
        ] if low <= value && value <= high
    )
}

/// Whether `text` equals an argument, stopping at the first argument that is no string.
pub(super) fn is_any_name(text: &str, arguments: &[MolangValue]) -> bool {
    arguments
        .iter()
        .map_while(|argument| match argument {
            MolangValue::String(name) => Some(name.as_ref()),
            _ => None,
        })
        .any(|name| name == text)
}
