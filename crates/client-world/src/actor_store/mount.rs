use protocol::{ActorLinkEvent, ActorLinkType, ActorMetadataValue};
use protocol_ids::{ActorDataKey, ActorFlag};

use super::{ActorApplyResult, ActorKind, ActorSnapshot, HashMap, entities::metadata_i64};

/// Riders linked since the last actor tick, in arrival order. Vanilla queues each link and
/// applies the queue at its next tick, so a rider that spawns before then still boards in
/// its link's place.
#[derive(Debug, Default)]
pub(super) struct TickLinks {
    order: HashMap<i64, u64>,
    next: u64,
}

impl TickLinks {
    fn note(&mut self, rider: i64) {
        self.order.insert(rider, self.next);
        self.next += 1;
    }

    /// Ends the tick: later spawns join behind the riders already aboard.
    pub(super) fn clear(&mut self) {
        self.order.clear();
        self.next = 0;
    }
}

impl ActorSnapshot {
    /// Returns the horse-family behavior cached at admission.
    pub(crate) fn is_horse(&self) -> bool {
        self.entity_fact.horse
    }

    /// Returns the living-mount disposition cached at admission.
    pub fn is_known_living_mount(&self) -> bool {
        matches!(self.kind, ActorKind::Player { .. }) || self.entity_fact.living_mount
    }

    /// The chest cells this mount shows after `equipment_slots` leading cells. A tamed donkey
    /// holds its cells before it wears a chest, so only the chested flag shows them; a
    /// llama's strength replaces its size.
    pub fn mount_chest_slots(&self, equipment_slots: u8) -> u16 {
        if !self.flag(ActorFlag::Chested.wire_value()) {
            return 0;
        }
        let number = |key: ActorDataKey| metadata_i64(self, key.wire_value()).unwrap_or(0);
        let strength = number(ActorDataKey::Strength);
        let cells = if strength > 0 {
            strength.saturating_mul(number(ActorDataKey::ContainerStrengthModifier))
        } else {
            number(ActorDataKey::ContainerSize).saturating_sub(i64::from(equipment_slots))
        };
        u16::try_from(cells.max(0)).unwrap_or(u16::MAX)
    }

    /// Whether the server lets this actor float on liquid.
    pub fn is_buoyant(&self) -> bool {
        matches!(
            self.metadata.get(&ActorDataKey::IsBuoyant.wire_value()),
            Some(ActorMetadataValue::Byte(1))
        )
    }

    /// The passenger index whose input steers this vehicle; 0 unless the server sets one.
    fn controlling_seat_index(&self) -> usize {
        let index = match self
            .metadata
            .get(&ActorDataKey::ControllingSeatIndex.wire_value())
        {
            Some(ActorMetadataValue::Byte(value)) => i64::from(*value),
            Some(ActorMetadataValue::Short(value)) => i64::from(*value),
            Some(ActorMetadataValue::Int(value)) => i64::from(*value),
            Some(ActorMetadataValue::Long(value)) => *value,
            _ => 0,
        };
        usize::try_from(index).unwrap_or(usize::MAX)
    }
}

impl super::ActorStore {
    /// Reads equipment capabilities cached when the actor and catalog were admitted.
    pub(crate) fn mount_equipment(&self, runtime_id: u64) -> assets::entity::mount::MountEquipment {
        self.animation.mount_equipment(runtime_id)
    }

    /// The passenger in the vehicle's controlling seat, whose input steers it.
    pub(crate) fn controlling_passenger(&self, vehicle_unique_id: i64) -> Option<i64> {
        let vehicle = self.snapshot_by_unique(vehicle_unique_id)?;
        self.seated_passengers(vehicle_unique_id)
            .get(vehicle.controlling_seat_index())
            .copied()
    }

    /// Whether the player `rider` controls its vehicle: a boat, or a saddled and tamed horse,
    /// whose controlling seat it holds.
    pub(crate) fn rider_controls_vehicle(&self, rider: i64) -> bool {
        use assets::facts::entity::NativeEntityClass;
        use protocol_ids::ActorFlag;
        let Some(vehicle) = self.ridden_unique_id(rider) else {
            return false;
        };
        let (Some(rider_actor), Some(mount)) = (
            self.snapshot_by_unique(rider),
            self.snapshot_by_unique(vehicle),
        ) else {
            return false;
        };
        let controllable = match mount.entity_fact.native_class {
            NativeEntityClass::Boat => true,
            NativeEntityClass::Horse => [ActorFlag::Saddled, ActorFlag::Tamed]
                .into_iter()
                .all(|flag| mount.flag(flag.wire_value())),
            _ => false,
        };
        matches!(rider_actor.kind, ActorKind::Player { .. })
            && controllable
            && self.controlling_passenger(vehicle) == Some(rider)
    }

    /// Whether `rider` may sprint on its vehicle: it steers a camel.
    pub(crate) fn rider_can_sprint(&self, rider: i64) -> bool {
        self.ridden_unique_id(rider)
            .and_then(|vehicle| self.snapshot_by_unique(vehicle))
            .is_some_and(|mount| {
                mount.entity_fact.native_class == assets::facts::entity::NativeEntityClass::Camel
                    && self.controlling_passenger(mount.unique_id) == Some(rider)
            })
    }

    /// Whether `rider` gets off its vehicle by jumping. A boat keeps jumping riders, and so
    /// does a mount that spends the jump itself on the rider in its controlling seat: one that
    /// leaps with a jump strength, dashes or moves vertically.
    pub(crate) fn jump_leaves_vehicle(&self, rider: i64) -> bool {
        use assets::facts::entity::NativeEntityClass;
        use protocol_ids::{ActorFlag, Attribute};
        let Some(mount) = self
            .ridden_unique_id(rider)
            .and_then(|vehicle| self.snapshot_by_unique(vehicle))
        else {
            return false;
        };
        let has = |flag: ActorFlag| mount.flag(flag.wire_value());
        let leaps = has(ActorFlag::PowerJump)
            && mount
                .attributes
                .contains_key(Attribute::HorseJumpStrength.wire_name());
        let spends_jump =
            leaps || has(ActorFlag::Dash) || has(ActorFlag::CanUseVerticalMovementAction);
        mount.entity_fact.native_class != NativeEntityClass::Boat
            && !(spends_jump && self.controlling_passenger(mount.unique_id) == Some(rider))
    }

    /// The vehicle's passengers in seat order, the one ordering that seats, driver selection
    /// and fallback seats all read: its passenger list, filtered to riders whose actors exist.
    /// No passengers without the vehicle.
    pub(super) fn seated_passengers(&self, vehicle_unique_id: i64) -> Vec<i64> {
        if self.snapshot_by_unique(vehicle_unique_id).is_none() {
            return Vec::new();
        }
        self.riding
            .vehicle_riders
            .get(&vehicle_unique_id)
            .into_iter()
            .flatten()
            .copied()
            .filter(|rider| self.snapshot_by_unique(*rider).is_some())
            .collect()
    }

    /// Whether the actor is a player: `None` while it is unknown, before its actor exists.
    /// The local player is known from the session start, as vanilla's always exists.
    fn known_player(&self, unique_id: i64) -> Option<bool> {
        if self.local_unique_id == Some(unique_id) {
            return Some(true);
        }
        self.snapshot_by_unique(unique_id)
            .map(|actor| matches!(actor.kind, ActorKind::Player { .. }))
    }

    /// A known player takes the front seat unless another known player holds it.
    /// All other riders, including those awaiting spawn, join at the back.
    fn add_passenger(&mut self, rider: i64, vehicle: i64) {
        let front = self
            .riding
            .vehicle_riders
            .get(&vehicle)
            .and_then(|riders| riders.first())
            .map(|front| self.known_player(*front));
        let to_front = self.known_player(rider) == Some(true)
            && front.is_some_and(|front| front != Some(true));
        let riders = self.riding.vehicle_riders.entry(vehicle).or_default();
        if to_front {
            riders.insert(0, rider);
        } else {
            riders.push(rider);
        }
    }

    /// Boards a rider whose actor just appeared. Vanilla applies a queued link once both
    /// actors exist at its next tick and drops it otherwise, after which the rider's own spawn
    /// links it again. So a rider linked this tick boards in its link's place, with the riders
    /// linked after it in the same tick boarding again behind it; one linked in an earlier
    /// tick joins as a new passenger. The local player was placed when linked.
    pub(super) fn add_appeared_passenger(&mut self, unique_id: i64) {
        let Some(&vehicle) = self.riding.rider_to_ridden.get(&unique_id) else {
            return;
        };
        if self.local_unique_id == Some(unique_id) {
            return;
        }
        let Some(riders) = self.riding.vehicle_riders.get_mut(&vehicle) else {
            return;
        };
        let replay = match self.riding.tick_links.order.get(&unique_id) {
            Some(&arrival) => {
                // This rider and every rider linked after it this tick, in arrival order.
                let mut later: Vec<(u64, i64)> = riders
                    .iter()
                    .filter_map(|rider| {
                        let order = *self.riding.tick_links.order.get(rider)?;
                        (order >= arrival).then_some((order, *rider))
                    })
                    .collect();
                later.sort_unstable();
                later.into_iter().map(|(_, rider)| rider).collect()
            }
            None => vec![unique_id],
        };
        riders.retain(|linked| !replay.contains(linked));
        for rider in replay {
            self.add_passenger(rider, vehicle);
        }
    }

    /// Unlinks a rider from its vehicle, keeping both indexes in step.
    pub(super) fn unlink(&mut self, rider: i64) {
        self.forget_left_rider(rider);
        let Some(vehicle) = self.riding.rider_to_ridden.remove(&rider) else {
            return;
        };
        self.riding.tick_links.order.remove(&rider);
        if let Some(riders) = self.riding.vehicle_riders.get_mut(&vehicle) {
            riders.retain(|&linked| linked != rider);
            if riders.is_empty() {
                self.riding.vehicle_riders.remove(&vehicle);
            }
        }
    }

    /// Applies one riding link. Link types only add or remove; a rider's seat follows from
    /// its place in the vehicle's link order once its actor exists.
    pub(super) fn apply_link_inner(&mut self, event: ActorLinkEvent) -> ActorApplyResult {
        let rider = event.rider_unique_id;
        let vehicle = event.ridden_unique_id;
        // A client-side leave ends only with the server's unlink from that vehicle, which
        // `unlink` handles, or an accepted boarding link; other pairs' cleanup leaves it.
        match event.link_type {
            ActorLinkType::Unknown(_) => ActorApplyResult::Updated,
            ActorLinkType::Remove => {
                if self.riding.rider_to_ridden.get(&rider) == Some(&vehicle) {
                    self.unlink(rider);
                }
                ActorApplyResult::Updated
            }
            ActorLinkType::Rider | ActorLinkType::Passenger => {
                let previous = self.riding.rider_to_ridden.get(&rider).copied();
                if previous.is_none()
                    && self.riding.rider_to_ridden.len() >= self.riding.max_actor_links
                {
                    return ActorApplyResult::CapacityRejected;
                }
                self.forget_left_rider(rider);
                self.forget_passed_through(Some(rider), None);
                if previous != Some(vehicle) {
                    self.unlink(rider);
                    self.riding.rider_to_ridden.insert(rider, vehicle);
                    self.riding.tick_links.note(rider);
                    self.add_passenger(rider, vehicle);
                }
                ActorApplyResult::Updated
            }
        }
    }

    /// Drops every link that names this actor as rider or vehicle.
    pub(super) fn remove_links_for(&mut self, unique_id: i64) {
        self.forget_passed_through(Some(unique_id), Some(unique_id));
        self.unlink(unique_id);
        for rider in self
            .riding
            .vehicle_riders
            .remove(&unique_id)
            .unwrap_or_default()
        {
            self.forget_left_rider(rider);
            self.riding.rider_to_ridden.remove(&rider);
            self.riding.tick_links.order.remove(&rider);
        }
    }

    pub(super) fn clear_links(&mut self) {
        self.riding.local_vehicle.left_rider = None;
        self.riding.local_vehicle.passed_through = None;
        self.riding.rider_to_ridden.clear();
        self.riding.vehicle_riders.clear();
        self.riding.tick_links.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_riders_follow_relinks_and_local_dismounts() {
        let mut store = super::super::ActorStore::new(1, 0);
        let link = |rider_unique_id, ridden_unique_id| ActorLinkEvent {
            rider_unique_id,
            ridden_unique_id,
            dimension: 0,
            link_type: ActorLinkType::Passenger,
            immediate: false,
            rider_initiated: false,
        };
        store.apply_link_inner(link(1, 4));
        store.apply_link_inner(link(2, 4));
        store.apply_link_inner(link(3, 2));
        assert_eq!(store.riders_of(4).collect::<Vec<_>>(), [1, 2]);
        store.riding.local_vehicle.left_rider = Some(2);
        assert_eq!(store.riders_of(4).collect::<Vec<_>>(), [1]);
        store.apply_link_inner(link(1, 5));
        assert_eq!(store.riders_of(4).count(), 0);
        assert_eq!(store.riders_of(5).next(), Some(1));
    }

    /// The chest cells an actor shows after one equipment rule.
    fn chest(chested: bool, values: &[(ActorDataKey, i32)]) -> u16 {
        use protocol::{ActorEvent, ActorMetadata};
        let ActorEvent::Spawn(mut spawn) = super::super::tests::spawn(2, 2) else {
            unreachable!()
        };
        spawn.metadata = std::iter::once(ActorMetadata {
            key: ActorDataKey::Flags.wire_value(),
            value: ActorMetadataValue::Flags(u64::from(chested) << ActorFlag::Chested.wire_value()),
        })
        .chain(values.iter().map(|&(key, value)| ActorMetadata {
            key: key.wire_value(),
            value: ActorMetadataValue::Int(value),
        }))
        .collect();
        let mut store = super::super::ActorStore::new(1, 0);
        store.apply(1, 1, ActorEvent::Spawn(spawn));
        store.snapshot_by_unique(2).unwrap().mount_chest_slots(1)
    }

    #[test]
    fn mount_chest_needs_the_chested_flag_and_prefers_strength() {
        let donkey = [(ActorDataKey::ContainerSize, 16)];
        assert_eq!(chest(true, &donkey), 15);
        assert_eq!(chest(false, &donkey), 0);
        let llama = [
            (ActorDataKey::ContainerSize, 16),
            (ActorDataKey::Strength, 2),
            (ActorDataKey::ContainerStrengthModifier, 3),
        ];
        assert_eq!(chest(true, &llama), 6);
        assert_eq!(chest(true, &[]), 0);
    }
}
