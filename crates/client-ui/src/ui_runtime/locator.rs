//! Locator state comes only from server updates, including explicit hiding.

use std::collections::BTreeMap;

use protocol::{LocatorEvent, LocatorWaypointUpdate};
use ui_screens::hud_renderers::{LocatorMarker, LocatorPaint, LocatorView};

/// Experience changes temporarily take the locator's place.
pub(super) const EXPERIENCE_HOLD_MILLIS: u64 = 5_000;

/// Locations are retired together with the owning UI session.
#[derive(Clone, Debug, Default)]
pub(super) struct LocatorState {
    players: BTreeMap<i64, ([f32; 3], i32)>,
    waypoints: BTreeMap<uuid::Uuid, LocatorWaypointUpdate>,
    /// World sequence of the last dimension change.
    dimension_epoch: u64,
    experience_until: u64,
    pub skipped: u64,
}

impl LocatorState {
    /// Applies one packet's events, dropping player locations sent before the last dimension
    /// change.
    pub fn apply_packet(&mut self, sequence: u64, events: Vec<LocatorEvent>) {
        let left_dimension = sequence < self.dimension_epoch;
        for event in events {
            if !(left_dimension && matches!(event, LocatorEvent::Player { .. })) {
                self.apply(event);
            }
        }
    }

    /// Hides every player location at a new dimension change. Vanilla leaves waypoints to the
    /// server, which hides them itself.
    fn synchronize_epoch(&mut self, dimension_epoch: u64) {
        if self.dimension_epoch != dimension_epoch {
            self.dimension_epoch = dimension_epoch;
            self.players.clear();
        }
    }

    /// Applies partial waypoint updates and removals without synthesizing hidden players.
    pub fn apply(&mut self, event: LocatorEvent) {
        match event {
            LocatorEvent::Player {
                actor_unique_id,
                position: None,
                ..
            } => {
                self.players.remove(&actor_unique_id);
            }
            LocatorEvent::Player {
                actor_unique_id,
                position: Some(position),
                dimension,
            } => {
                let has_waypoint = self
                    .waypoints
                    .values()
                    .any(|point| point.actor_unique_id == Some(actor_unique_id));
                if !position.iter().all(|value| value.is_finite()) {
                    self.skipped = self.skipped.saturating_add(1);
                } else if !has_waypoint {
                    self.players.insert(actor_unique_id, (position, dimension));
                }
            }
            LocatorEvent::Waypoint {
                id, update: None, ..
            } => {
                self.waypoints.remove(&id);
            }
            LocatorEvent::Waypoint {
                id,
                replace,
                update: Some(update),
            } => {
                self.skipped = self
                    .skipped
                    .saturating_add(u64::from(update.skipped_fields));
                if replace {
                    self.waypoints.insert(id, LocatorWaypointUpdate::default());
                }
                // Vanilla ignores updates to a waypoint that was never added or is already removed.
                let Some(target) = self.waypoints.get_mut(&id) else {
                    return;
                };
                macro_rules! merge { ($($field:ident),+) => {$(
                    if update.$field.is_some() { target.$field = update.$field; }
                )+}; }
                merge!(
                    visible,
                    texture,
                    color,
                    actor_unique_id,
                    client_position_authority
                );
                if let Some((position, dimension)) = update.position {
                    if position.iter().all(|value| value.is_finite()) {
                        target.position = Some((position, dimension));
                    } else {
                        self.skipped = self.skipped.saturating_add(1);
                    }
                }
                if let Some(size) = update.size {
                    if size.iter().all(|value| value.is_finite() && *value > 0.0) {
                        target.size = Some(size);
                    } else {
                        self.skipped = self.skipped.saturating_add(1);
                    }
                }
                // Official servers also send this player's location, updated less often.
                if let Some(actor_unique_id) = target.actor_unique_id {
                    self.players.remove(&actor_unique_id);
                }
            }
        }
    }

    /// Starts the temporary experience display on a changed authoritative XP value.
    pub fn experience_changed(&mut self, now: u64) {
        self.experience_until = now.saturating_add(EXPERIENCE_HOLD_MILLIS);
    }

    /// Moves waypoints to the live actors the server lets the client track. One whose actor does
    /// not resolve keeps its last position. Whether any position changed.
    pub fn observe_actors(
        &mut self,
        dimension: i32,
        mut resolve: impl FnMut(i64) -> Option<[f32; 3]>,
    ) -> bool {
        let mut changed = false;
        for point in self.waypoints.values_mut().filter(|point| {
            point.visible != Some(false) && point.client_position_authority == Some(true)
        }) {
            if let Some(position) = point.actor_unique_id.and_then(&mut resolve)
                && position.iter().all(|value| value.is_finite())
            {
                let live = Some((position, dimension));
                changed |= point.position != live;
                point.position = live;
            }
        }
        changed
    }

    /// Whether the locator bar shows in `dimension` at `now`.
    #[cfg(test)]
    pub fn visible(&self, dimension: i32, now: u64) -> bool {
        self.visible_at(
            dimension,
            &super::presentation::frame_clock::FrameClock::new(now),
        )
    }

    /// Whether any received location belongs on the current dimension's locator, at a frame
    /// build's clock, which records when the answer changes.
    pub fn visible_at(
        &self,
        dimension: i32,
        clock: &super::presentation::frame_clock::FrameClock,
    ) -> bool {
        self.has_markers(dimension) && !clock.before(self.experience_until)
    }

    /// Whether `dimension` has markers, including ones an experience change covers for now.
    fn has_markers(&self, dimension: i32) -> bool {
        self.players.values().any(|(_, dim)| *dim == dimension)
            || self.waypoints.values().any(|point| {
                point.visible != Some(false)
                    && point.position.is_some_and(|(_, dim)| dim == dimension)
            })
    }

    /// Captures only explicitly supplied locations; ordinary actor observations do not reveal players.
    pub fn paint(&self, view: LocatorView, dimension: i32) -> LocatorPaint {
        let mut markers: Vec<_> = self
            .players
            .iter()
            .filter(|(_, (_, dim))| *dim == dimension)
            .map(|(id, (position, _))| LocatorMarker {
                position: *position,
                // Stable presentation color while legacy location packets carry no color.
                color: legacy_color(*id),
                texture: None,
                size: None,
            })
            .collect();
        markers.extend(self.waypoints.values().filter_map(|point| {
            let (position, dim) = point.position?;
            (point.visible != Some(false) && dim == dimension).then(|| LocatorMarker {
                position,
                color: point.color.unwrap_or([255; 4]),
                texture: point.texture.clone(),
                size: point.size,
            })
        }));
        LocatorPaint { view, markers }
    }
}

impl super::UiRuntime {
    /// The view from `camera`, sampled only while `dimension` has markers to project, so other
    /// camera motion changes no HUD input. Call after [`Self::observe_locator_actors`].
    pub fn locator_view(
        &self,
        dimension: i32,
        camera: impl FnOnce() -> Option<LocatorView>,
    ) -> Option<LocatorView> {
        self.session
            .locator
            .has_markers(dimension)
            .then(camera)
            .flatten()
    }

    /// Whether [`Self::synchronize_locator_epoch`] with `dimension_epoch` would change nothing.
    pub fn locator_epoch_synchronized(&self, dimension_epoch: u64) -> bool {
        self.session.locator.dimension_epoch == dimension_epoch
    }

    /// Hides player locations from before the dimension change at `dimension_epoch`. Call before
    /// applying the UI events drained with it.
    pub fn synchronize_locator_epoch(&mut self, dimension_epoch: u64) {
        self.session.locator.synchronize_epoch(dimension_epoch);
    }

    /// Updates explicitly tracked waypoint actors from the current presentation sample.
    pub fn observe_locator_actors(
        &mut self,
        dimension: i32,
        resolve: impl FnMut(i64) -> Option<[f32; 3]>,
    ) -> bool {
        self.session.locator.observe_actors(dimension, resolve)
    }
}

/// Produces a bright stable color from the legacy actor identity.
fn legacy_color(id: i64) -> [u8; 4] {
    let hash = (id as u64).wrapping_mul(0x9e3779b97f4a7c15);
    [
        96 + ((hash >> 16) as u8 >> 1),
        96 + ((hash >> 32) as u8 >> 1),
        96 + ((hash >> 48) as u8 >> 1),
        255,
    ]
}

#[cfg(test)]
mod tests;
