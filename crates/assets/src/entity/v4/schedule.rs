use serde::{Deserialize, Serialize};

use super::{
    CompiledEntityAssets, EntityAssetKind, EntityGeometryScalar, MAX_ENTITY_ANIMATION_ENTRIES,
    index_has_kind, invalid, validate_geometry_scalar,
};
use crate::{AssetError, RuntimeEntityAssets};

/// What one animation schedules along its own time, shared by the clips of every geometry.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EntityClipSchedule {
    /// Animation symbol; schedules are strictly ordered by it.
    pub animation: u32,
    /// Seconds the animation waits after it starts, evaluated anew each time it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_delay: Option<u32>,
    /// Events in time order.
    #[serde(default, skip_serializing_if = "<[EntityClipEvent]>::is_empty")]
    pub events: Box<[EntityClipEvent]>,
}

/// One scheduled time of an animation.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EntityClipEvent {
    pub time_seconds: EntityGeometryScalar,
    /// The script to run; `None` marks sounds or particles the session's effect bindings resolve.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<u32>,
}

/// What a rig outside the view keeps updating.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub enum EntityOffscreenUpdate {
    #[default]
    Hold,
    /// Scripts, controllers, clocks and scheduled effects; its bones hold.
    Effects,
    BonesAndEffects,
}

impl EntityOffscreenUpdate {
    pub(super) fn holds(&self) -> bool {
        *self == Self::Hold
    }
}

impl RuntimeEntityAssets {
    /// The schedule of animation `symbol`, when it authored one.
    #[must_use]
    pub fn clip_schedule(&self, symbol: u32) -> Option<&EntityClipSchedule> {
        let index = self
            .clip_schedules
            .binary_search_by_key(&symbol, |schedule| schedule.animation)
            .ok()?;
        self.clip_schedules.get(index)
    }
}

/// The time of a timeline key native accepts: one or more ASCII digits, optionally followed by
/// `.` and one or more digits. `None` for any other key, which native ignores.
#[must_use]
pub fn timeline_key_time(key: &str) -> Option<f32> {
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let plain = match key.split_once('.') {
        Some((whole, fraction)) => digits(whole) && digits(fraction),
        None => digits(key),
    };
    plain.then(|| key.parse().ok()).flatten()
}

/// Requires ordered animations, ordered nonnegative event times and existing expressions.
pub(super) fn validate(compiled: &CompiledEntityAssets) -> Result<(), AssetError> {
    let expression = |index: u32| (index as usize) < compiled.molang_expressions.len();
    let mut events = 0_usize;
    let mut previous = None;
    for schedule in &compiled.clip_schedules {
        if previous.is_some_and(|previous| previous >= schedule.animation)
            || !index_has_kind(
                &compiled.symbols,
                schedule.animation,
                EntityAssetKind::Animation,
            )
            || !schedule.start_delay.is_none_or(expression)
        {
            return Err(invalid("invalid entity animation schedule"));
        }
        previous = Some(schedule.animation);
        let mut time = 0.0;
        for event in &schedule.events {
            validate_geometry_scalar(event.time_seconds)?;
            if event.time_seconds.get() < time || !event.script.is_none_or(expression) {
                return Err(invalid("invalid entity animation event"));
            }
            time = event.time_seconds.get();
        }
        events = events.saturating_add(schedule.events.len());
    }
    if events > MAX_ENTITY_ANIMATION_ENTRIES {
        return Err(invalid("entity animation event count exceeds bound"));
    }
    Ok(())
}
