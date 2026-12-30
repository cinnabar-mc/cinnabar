use client_world::{MovementSpeedAttribute, SpeedEffect};

/// Largest effective speed that stays inside the collision query extent.
pub(super) const MAX_SIMULABLE_MOVEMENT_SPEED: f64 = sim::MAX_COLLISION_QUERY_EXTENT / 4.0;

/// Attribute current and the native sprint modifier currently installed on it.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub(crate) struct EffectiveMovementSpeed {
    attribute: Option<MovementSpeedAttribute>,
    sprinting: bool,
}

/// Accepted edits retain their operation so replay preserves unrelated modifiers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum MovementSpeedUpdate {
    /// Ends the preceding actor's attribute and sprint state.
    Reset,
    Attribute(MovementSpeedAttribute),
    /// An attribute whose stamp names no retained tick. No tick keeps it, so a rewind from
    /// before it arrived loses it.
    UnstampedAttribute(MovementSpeedAttribute),
    /// An attribute that a rewind replaced before the tick after its stamp ran. That tick keeps
    /// it for later rewinds but first runs without it.
    OvertakenAttribute(MovementSpeedAttribute),
    Sprinting(bool),
    Effect {
        effect: SpeedEffect,
        action: protocol::ActorEffectAction,
        amplifier: i32,
    },
}

impl MovementSpeedUpdate {
    /// Applies the edit where a rewind passes it.
    pub(crate) fn replay(self, speed: &mut EffectiveMovementSpeed) {
        match self {
            Self::UnstampedAttribute(_) => {}
            Self::OvertakenAttribute(attribute) => Self::Attribute(attribute).apply(speed),
            update => update.apply(speed),
        }
    }

    /// Applies the edit to the speed the tick after it first runs with.
    pub(crate) fn apply(self, speed: &mut EffectiveMovementSpeed) {
        match self {
            Self::Reset => *speed = EffectiveMovementSpeed::default(),
            Self::Attribute(attribute) | Self::UnstampedAttribute(attribute) => {
                *speed = EffectiveMovementSpeed::authoritative(attribute, speed.sprinting());
            }
            Self::OvertakenAttribute(_) => {}
            Self::Sprinting(sprinting) => speed.adopt_server_sprinting(Some(sprinting)),
            Self::Effect {
                effect,
                action,
                amplifier,
            } => {
                let sprinting = speed.sprinting();
                let attribute = speed.attribute.get_or_insert_with(|| {
                    let mut attribute =
                        MovementSpeedAttribute::unmodified(sim::DEFAULT_MOVEMENT_SPEED as f32);
                    if sprinting {
                        attribute.set_sprint_modifier(Some(sim::SPRINT_SPEED_MULTIPLIER as f32));
                    }
                    attribute
                });
                attribute.apply_speed_effect(effect, action, amplifier);
            }
        }
    }
}

impl EffectiveMovementSpeed {
    /// Restores the server current, its sprint modifier, and the matching actor flag.
    pub(crate) fn authoritative(attribute: MovementSpeedAttribute, sprinting: bool) -> Self {
        Self {
            attribute: Some(attribute),
            sprinting,
        }
    }

    /// Metadata changes the actor flag without installing an attribute modifier.
    pub(crate) fn adopt_server_sprinting(&mut self, sprinting: Option<bool>) {
        if let Some(sprinting) = sprinting {
            self.sprinting = sprinting;
        }
    }

    /// Vanilla sprint toggling is edge-triggered and adds/removes only the
    /// sprint speed modifier. An attribute packet replaces that modifier set.
    pub(crate) fn set_sprinting(&mut self, sprinting: bool) {
        if self.sprinting == sprinting {
            return;
        }
        self.sprinting = sprinting;
        let Some(attribute) = self.attribute.as_mut() else {
            return;
        };
        if sprinting {
            if attribute.sprint_modifier().is_none() {
                attribute.set_sprint_modifier(Some(sim::SPRINT_SPEED_MULTIPLIER as f32));
            }
        } else {
            attribute.set_sprint_modifier(None);
        }
    }

    /// Returns the actor flag used to decide whether the next sprint write is an edge.
    pub(crate) fn sprinting(self) -> bool {
        self.sprinting
    }

    /// Returns the attribute including the currently installed modifiers.
    pub(crate) fn attribute(self) -> Option<MovementSpeedAttribute> {
        self.attribute
    }

    /// Supplies the default attribute with the currently installed local sprint modifier.
    fn attribute_or_default(self) -> MovementSpeedAttribute {
        self.attribute.unwrap_or_else(|| {
            let mut attribute =
                MovementSpeedAttribute::unmodified(sim::DEFAULT_MOVEMENT_SPEED as f32);
            if self.sprinting {
                attribute.set_sprint_modifier(Some(sim::SPRINT_SPEED_MULTIPLIER as f32));
            }
            attribute
        })
    }

    /// The simulator's public input uses pre-sprint speed. Cancel its one fixed
    /// multiplier so its result reads our effective attribute current exactly once.
    pub(crate) fn prediction_speed(self) -> Option<f64> {
        self.attribute
            .map(|attribute| prediction_speed(attribute.current, self.sprinting))
    }
}

/// Removes the simulator sprint factor from an already effective attribute value.
/// The quotient stays in f64 so the simulator's product rounds back to the same f32.
fn prediction_speed(current: f64, sprinting: bool) -> f64 {
    if sprinting {
        current / f64::from(sim::SPRINT_SPEED_MULTIPLIER as f32)
    } else {
        current
    }
}

/// An authoritative flag or mode rewrite preserves effective current; it does
/// not create a local sprint modifier edge.
pub(crate) fn preserve_effective_speed(input: &mut sim::MovementInput, previous_sprinting: bool) {
    if previous_sprinting == input.sprinting {
        return;
    }
    if let Some(speed) = input.movement_speed {
        let current = if previous_sprinting {
            f64::from((speed * f64::from(sim::SPRINT_SPEED_MULTIPLIER as f32)) as f32)
        } else {
            speed
        };
        input.movement_speed = Some(prediction_speed(current, input.sprinting));
    }
}

#[derive(Debug, Default)]
pub struct LocalMovementSpeedAuthority {
    session_id: u64,
    dimension: i32,
    last_sequence: Option<u64>,
    speed: EffectiveMovementSpeed,
    /// Accepted edits after the latest completed tick, in arrival order.
    pending_updates: Vec<MovementSpeedUpdate>,
    /// How many of the oldest pending updates retained ticks already hold too.
    recorded_updates: usize,
    /// Accepted attribute state retained independently of collision-query admission.
    reported_speed: EffectiveMovementSpeed,
    /// Unsupported attribute models leave reporting with the current actor attribute.
    report_from_actor: bool,
    /// Active amplifier of each [`SpeedEffect`].
    active_effects: [Option<i32>; SpeedEffect::ALL.len()],
    reported_active_effects: [Option<i32>; SpeedEffect::ALL.len()],
    /// Liquid speed attributes share the movement attribute's packet, so they order separately.
    last_liquid_sequence: Option<u64>,
    liquid: LiquidMovementSpeeds,
}

/// Effective underwater and lava movement attribute currents; `None` keeps the vanilla default.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub(crate) struct LiquidMovementSpeeds {
    pub underwater: Option<f64>,
    pub lava: Option<f64>,
}

impl LocalMovementSpeedAuthority {
    /// Starts speed authority for a new session and dimension.
    pub fn begin_session(&mut self, session_id: u64, dimension: i32) {
        *self = Self {
            session_id,
            dimension,
            ..Self::default()
        };
    }

    /// Records an actor lifetime reset before its next attribute or successful tick.
    pub(crate) fn replace_actor(&mut self, session_id: u64, dimension: i32) {
        self.begin_session(session_id, dimension);
        self.pending_updates.push(MovementSpeedUpdate::Reset);
    }

    /// Keeps the speed and its modifiers for the next dimension. Bedrock's player is the same
    /// actor there, and the server need not send them again.
    pub fn replace_dimension(&mut self, session_id: u64, dimension: i32) {
        if session_id == self.session_id {
            self.dimension = dimension;
            self.last_sequence = None;
            self.last_liquid_sequence = None;
        }
    }

    /// Accepts the next valid liquid attribute update; returns the values it adopted.
    pub(crate) fn apply_liquid(
        &mut self,
        session_id: u64,
        sequence: u64,
        dimension: i32,
        underwater: Option<f64>,
        lava: Option<f64>,
    ) -> Option<LiquidMovementSpeeds> {
        if session_id != self.session_id
            || dimension != self.dimension
            || self
                .last_liquid_sequence
                .is_some_and(|last| sequence <= last)
        {
            return None;
        }
        self.last_liquid_sequence = Some(sequence);
        let admitted = |name, value: Option<f64>, previous: Option<f64>| {
            let previous = previous.unwrap_or(sim::DEFAULT_LIQUID_MOVEMENT_SPEED);
            value
                .filter(|current| {
                    let valid = (0.0..=MAX_SIMULABLE_MOVEMENT_SPEED).contains(current);
                    if !valid {
                        super::diagnostics::note_skipped_authority(name, *current);
                    }
                    valid
                })
                .map(|current| f64::from(client_world::approach(previous as f32, current as f32)))
        };
        let update = LiquidMovementSpeeds {
            underwater: admitted("underwater_movement", underwater, self.liquid.underwater),
            lava: admitted("lava_movement", lava, self.liquid.lava),
        };
        self.liquid.underwater = update.underwater.or(self.liquid.underwater);
        self.liquid.lava = update.lava.or(self.liquid.lava);
        Some(update)
    }

    /// Liquid speed attributes for the simulator input.
    pub(crate) const fn liquid(&self) -> LiquidMovementSpeeds {
        self.liquid
    }

    /// Accepts the next valid attribute update for the active session and dimension.
    pub fn apply(
        &mut self,
        session_id: u64,
        sequence: u64,
        dimension: i32,
        attribute: MovementSpeedAttribute,
    ) -> bool {
        if session_id != self.session_id
            || dimension != self.dimension
            || self.last_sequence.is_some_and(|last| sequence <= last)
        {
            return false;
        }
        self.last_sequence = Some(sequence);
        self.report_from_actor = true;
        let current = attribute.current;
        if current.is_finite()
            && current >= 0.0
            && attribute
                .sprint_modifier()
                .is_none_or(|factor| factor.is_finite() && factor > 0.0)
        {
            let attribute = attribute.succeeding(self.reported_speed.attribute);
            self.reported_speed =
                EffectiveMovementSpeed::authoritative(attribute, self.reported_speed.sprinting);
            self.report_from_actor = false;
        }
        if !(0.0..=MAX_SIMULABLE_MOVEMENT_SPEED).contains(&current)
            || attribute.sprint_modifier().is_some_and(|factor| {
                !factor.is_finite()
                    || factor <= 0.0
                    || !(0.0..=MAX_SIMULABLE_MOVEMENT_SPEED)
                        .contains(&f64::from(current as f32 / factor))
            })
        {
            super::diagnostics::note_skipped_authority("movement_speed", current);
            return false;
        }
        let attribute = attribute.succeeding(self.speed.attribute);
        for factor in [None, Some(sim::SPRINT_SPEED_MULTIPLIER as f32)] {
            let mut recalculated = attribute;
            recalculated.set_sprint_modifier(factor);
            if !(0.0..=MAX_SIMULABLE_MOVEMENT_SPEED).contains(&recalculated.current) {
                super::diagnostics::note_skipped_authority("movement_speed", recalculated.current);
                return false;
            }
        }
        self.speed = EffectiveMovementSpeed::authoritative(attribute, self.speed.sprinting);
        self.clear_pending();
        self.pending_updates
            .push(MovementSpeedUpdate::Attribute(attribute));
        true
    }

    /// Orders an attribute that repeats what its stamped tick already had, which vanilla ignores
    /// even after the local sprint has changed the speed since.
    pub(crate) fn note_repeated(&mut self, session_id: u64, sequence: u64, dimension: i32) {
        if session_id == self.session_id
            && dimension == self.dimension
            && self.last_sequence.is_none_or(|last| sequence > last)
        {
            self.last_sequence = Some(sequence);
        }
    }

    /// Returns the effective attribute current after completed local sprint transitions.
    pub fn current(&self) -> Option<f64> {
        self.speed.attribute.map(|attribute| attribute.current)
    }

    /// Returns predicted current, or leaves reporting with the actor for unsupported models.
    pub fn reported_current(&self) -> Option<f64> {
        if self.report_from_actor {
            return None;
        }
        self.reported_speed
            .attribute
            .map(|attribute| attribute.current)
    }

    /// Drops a stale reporting override when the received attribute cannot be predicted.
    pub(crate) fn invalidate_reported(&mut self, session_id: u64, sequence: u64, dimension: i32) {
        if session_id == self.session_id
            && dimension == self.dimension
            && self.last_sequence.is_none_or(|last| sequence > last)
        {
            self.last_sequence = Some(sequence);
            self.report_from_actor = true;
        }
    }

    /// Applies arrival-ordered Speed and Slowness packets to effective movement current.
    /// Returns the edit made, for the retained ticks after its stamp.
    pub(crate) fn apply_effect(
        &mut self,
        session_id: u64,
        sequence: u64,
        event: protocol::ActorEffectEvent,
    ) -> Option<MovementSpeedUpdate> {
        if session_id != self.session_id
            || event.dimension != self.dimension
            || self.last_sequence.is_some_and(|last| sequence <= last)
        {
            return None;
        }
        let effect = SpeedEffect::from_effect_id(event.effect_id)?;
        self.last_sequence = Some(sequence);
        if let Some((action, active)) =
            speed_effect_update(self.reported_active_effects[effect as usize], event)
        {
            let mut attribute = self.reported_speed.attribute_or_default();
            attribute.apply_speed_effect(effect, action, active.unwrap_or_default());
            if attribute.current.is_finite() {
                self.reported_speed.attribute = Some(attribute);
                self.reported_active_effects[effect as usize] = active;
            }
        }
        let (action, active) = speed_effect_update(self.active_effects[effect as usize], event)?;
        let mut attribute = self.speed.attribute_or_default();
        attribute.apply_speed_effect(effect, action, active.unwrap_or_default());
        if !(0.0..=MAX_SIMULABLE_MOVEMENT_SPEED).contains(&attribute.current) {
            super::diagnostics::note_skipped_authority("movement_speed", attribute.current);
            return None;
        }
        for factor in [None, Some(sim::SPRINT_SPEED_MULTIPLIER as f32)] {
            let mut recalculated = attribute;
            recalculated.set_sprint_modifier(factor);
            if !(0.0..=MAX_SIMULABLE_MOVEMENT_SPEED).contains(&recalculated.current) {
                super::diagnostics::note_skipped_authority("movement_speed", recalculated.current);
                return None;
            }
        }
        self.speed.attribute = Some(attribute);
        let update = MovementSpeedUpdate::Effect {
            effect,
            action,
            amplifier: active.unwrap_or_default(),
        };
        self.pending_updates.push(update);
        self.active_effects[effect as usize] = active;
        Some(update)
    }

    /// Returns the attribute fixed-tick prediction must update with sprint edges.
    pub(crate) fn attribute(&self) -> Option<MovementSpeedAttribute> {
        self.speed.attribute()
    }

    /// Edits remain pending until a successful tick or retained rewrite records them.
    pub(crate) fn pending_updates(&self) -> &[MovementSpeedUpdate] {
        &self.pending_updates
    }

    /// Returns the pre-sprint value expected by the simulator.
    pub(crate) fn prediction_speed(&self) -> Option<f64> {
        self.speed.prediction_speed()
    }

    /// Simulator speed for a frame that requests `sprinting`, leaving the effective attribute
    /// unchanged. The sprint modifier changes only once a tick has selected the sprint, so
    /// frames between ticks keep the current the field of view reads.
    pub(crate) fn requested_prediction_speed(&self, sprinting: bool) -> Option<f64> {
        let mut speed = self.speed;
        speed.set_sprinting(sprinting);
        speed.prediction_speed()
    }

    /// Applies one local sprint transition to the effective attribute.
    pub(crate) fn set_sprinting(&mut self, sprinting: bool) {
        self.speed.set_sprinting(sprinting);
        self.reported_speed.set_sprinting(sprinting);
    }

    /// Adopts an authoritative flag without adding a local modifier.
    pub(crate) fn adopt_server_sprinting(&mut self, sprinting: Option<bool>) {
        self.speed.adopt_server_sprinting(sprinting);
        self.reported_speed.adopt_server_sprinting(sprinting);
    }

    /// Retains an adopted live flag among pending attribute and effect edits.
    pub(crate) fn record_live_sprinting(&mut self, sprinting: bool) {
        self.pending_updates
            .push(MovementSpeedUpdate::Sprinting(sprinting));
    }

    /// Takes the speed a rewind reached. Attributes that arrived since the last tick lose to it,
    /// while effects and flags still follow.
    pub(crate) fn adopt_replayed_speed(&mut self, mut speed: EffectiveMovementSpeed) {
        // Updates the replayed ticks already read end with them.
        self.pending_updates.drain(..self.recorded_updates);
        self.recorded_updates = 0;
        self.pending_updates
            .retain(|update| !matches!(update, MovementSpeedUpdate::UnstampedAttribute(_)));
        for update in &mut self.pending_updates {
            if let MovementSpeedUpdate::Attribute(attribute) = *update {
                *update = MovementSpeedUpdate::OvertakenAttribute(attribute);
            }
            update.apply(&mut speed);
        }
        self.adopt_physics_speed(speed);
    }

    /// Marks every pending update as held by the retained ticks after its stamp.
    pub(crate) fn note_recorded(&mut self) {
        self.recorded_updates = self.pending_updates.len();
    }

    /// Marks the attribute just accepted as one that no tick keeps.
    pub(crate) fn note_unstamped(&mut self) {
        if let Some(update) = self.pending_updates.last_mut()
            && let MovementSpeedUpdate::Attribute(attribute) = *update
        {
            *update = MovementSpeedUpdate::UnstampedAttribute(attribute);
        }
    }

    fn clear_pending(&mut self) {
        self.pending_updates.clear();
        self.recorded_updates = 0;
    }

    /// Adopts speed after a completed live tick or a retained attribute rewrite.
    pub(crate) fn adopt_recorded_speed(&mut self, speed: EffectiveMovementSpeed) {
        self.adopt_physics_speed(speed);
        self.clear_pending();
    }

    /// Advances supported reporting with physics while preserving attributes outside its budget.
    fn adopt_physics_speed(&mut self, speed: EffectiveMovementSpeed) {
        if self.reported_speed == self.speed {
            self.reported_speed = speed;
        } else {
            self.reported_speed.set_sprinting(speed.sprinting());
        }
        self.speed = speed;
    }

    /// Folds accepted edits into loading's new prediction baseline. A sprint lasts until the
    /// first tick that reads controls again.
    pub(crate) fn rebase_for_loading(&mut self) {
        self.clear_pending();
    }
}

/// Resolves effect replacement and amplifier precedence independently of simulation admission.
fn speed_effect_update(
    active: Option<i32>,
    event: protocol::ActorEffectEvent,
) -> Option<(protocol::ActorEffectAction, Option<i32>)> {
    use protocol::ActorEffectAction;
    match event.action {
        ActorEffectAction::Add | ActorEffectAction::Update => Some((
            if active.is_some() {
                ActorEffectAction::Update
            } else {
                ActorEffectAction::Add
            },
            Some(active.map_or(event.amplifier, |current| current.max(event.amplifier))),
        )),
        ActorEffectAction::Remove => Some((event.action, None)),
        ActorEffectAction::Unknown(_) => None,
    }
}

#[cfg(test)]
#[path = "speed_authority_tests.rs"]
mod tests;
