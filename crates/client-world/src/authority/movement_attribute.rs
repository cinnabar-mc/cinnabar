use protocol::ActorAttribute;
use protocol_ids::Attribute;

/// Effects that install their own movement modifier when the effect arrives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeedEffect {
    Speed,
    Slowness,
}

impl SpeedEffect {
    pub const ALL: [Self; 2] = [Self::Speed, Self::Slowness];

    pub fn from_effect_id(id: i32) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|effect| effect.effect().wire_value() == id)
    }

    const fn effect(self) -> protocol_ids::Effect {
        match self {
            Self::Speed => protocol_ids::Effect::Speed,
            Self::Slowness => protocol_ids::Effect::Slowness,
        }
    }

    const fn modifier_id(self) -> &'static str {
        match self {
            Self::Speed => protocol_ids::SPEED_EFFECT_MODIFIER_ID,
            Self::Slowness => protocol_ids::SLOWNESS_EFFECT_MODIFIER_ID,
        }
    }

    /// Speed fraction one level adds.
    const fn step(self) -> f32 {
        match self {
            Self::Speed => 0.2,
            Self::Slowness => -0.15,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum FactorOwner {
    Sprint,
    Effect(SpeedEffect),
    Other,
}

/// Multiply-total factors in install order, which fixes the rounding of their product.
#[derive(Debug, Clone, Copy, PartialEq)]
struct TotalFactors {
    entries: [Option<(FactorOwner, f32)>; Self::CAPACITY],
}

impl TotalFactors {
    const CAPACITY: usize = 8;
    /// Entries past the ones kept free for sprint and the effects.
    const OTHER_CAPACITY: usize = Self::CAPACITY - 1 - SpeedEffect::ALL.len();
    const EMPTY: Self = Self {
        entries: [None; Self::CAPACITY],
    };

    fn factor(&self, owner: FactorOwner) -> Option<f32> {
        self.entries
            .iter()
            .flatten()
            .find(|entry| entry.0 == owner)
            .map(|entry| entry.1)
    }

    /// Appends a factor. A local owner's repeated factor and server factors past their capacity
    /// merge into the owner's last entry, which costs only rounding.
    fn push(&mut self, owner: FactorOwner, factor: f32) {
        let capacity = match owner {
            FactorOwner::Other => Self::OTHER_CAPACITY,
            FactorOwner::Sprint | FactorOwner::Effect(_) => 1,
        };
        let owned = |entry: &&mut Option<(FactorOwner, f32)>| {
            entry.is_some_and(|(other, _)| other == owner)
        };
        if self.entries.iter_mut().filter(owned).count() < capacity {
            if let Some(free) = self.entries.iter_mut().find(|entry| entry.is_none()) {
                *free = Some((owner, factor));
            }
        } else if let Some((_, last)) = self
            .entries
            .iter_mut()
            .rfind(owned)
            .and_then(Option::as_mut)
        {
            *last *= factor;
        }
    }

    /// Changes a factor in place and reports whether its owner had one.
    fn replace(&mut self, owner: FactorOwner, factor: f32) -> bool {
        let mut found = false;
        for entry in self.entries.iter_mut().flatten() {
            if entry.0 == owner {
                entry.1 = factor;
                found = true;
            }
        }
        found
    }

    fn remove(&mut self, owner: FactorOwner) {
        let mut kept = Self::EMPTY;
        for (other, factor) in self.entries.into_iter().flatten() {
            if other != owner {
                kept.push(other, factor);
            }
        }
        *self = kept;
    }

    fn apply(&self, base: f32) -> f32 {
        self.entries
            .iter()
            .flatten()
            .fold(base, |value, (_, factor)| value * factor)
    }
}

/// Default a player's movement attribute is registered with before the server sends one.
pub(super) const REGISTERED_MOVEMENT_SPEED: f32 = 0.7;

/// Effective movement current and the defaults needed to recalculate a sprint edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MovementSpeedAttribute {
    /// Server current, including any installed modifiers.
    pub current: f64,
    default: f32,
    /// The default after the received additive modifiers.
    base: f32,
    totals: TotalFactors,
    min: f32,
    max: f32,
    other_modifiers: bool,
    /// Received modifiers evaluated over the default they arrived on, when they change it.
    installed: Option<f32>,
}

impl MovementSpeedAttribute {
    /// Creates the initial unmodified attribute before the server sends its defaults.
    pub fn unmodified(default: f32) -> Self {
        Self {
            current: f64::from(default),
            default,
            base: default,
            totals: TotalFactors::EMPTY,
            min: 0.0,
            max: f32::MAX,
            other_modifiers: false,
            installed: None,
        }
    }

    /// Retains packet current and normalizes its defaults for later modifier edits.
    pub fn from_attribute(attribute: &ActorAttribute) -> Option<Self> {
        let current = effective_speed(attribute)?;
        let default = attribute.default?;
        if !default.is_finite()
            || !attribute.min.is_finite()
            || !attribute.max.is_finite()
            || attribute.min < 0.0
            || attribute.min > attribute.max
        {
            return None;
        }
        modifier_factor(attribute, SpeedEffect::Speed.modifier_id())?;
        let modifiers = || attribute.modifiers.iter();
        let mut base = default;
        for modifier in
            modifiers().filter(|modifier| modifier.operation == 0 && modifier.operand == 2)
        {
            base += modifier.amount;
        }
        let added = base;
        for modifier in
            modifiers().filter(|modifier| modifier.operation == 1 && modifier.operand == 2)
        {
            base += added * modifier.amount;
        }
        let mut totals = TotalFactors::EMPTY;
        for modifier in
            modifiers().filter(|modifier| modifier.operation == 2 && modifier.operand == 2)
        {
            totals.push(factor_owner(modifier), 1.0 + modifier.amount);
        }
        let mut max = attribute.max;
        for modifier in modifiers().filter(|modifier| modifier.operation == 3) {
            max = max.min(modifier.amount);
        }
        if !totals.apply(base).is_finite()
            || max < attribute.min
            || attribute
                .modifiers
                .iter()
                .any(|modifier| !modifier.amount.is_finite())
        {
            return None;
        }
        Some(Self {
            current: f64::from((current as f32).clamp(attribute.min, max)),
            default,
            base,
            totals,
            min: attribute.min,
            max,
            other_modifiers: modifiers()
                .any(|modifier| modifier.operation != 2 || modifier.operand != 2),
            installed: None,
        })
    }

    /// Reads an attribute received while the actor still holds `previous_default`.
    pub(super) fn received(attribute: &ActorAttribute, previous_default: f32) -> Option<Self> {
        let speed = Self::from_attribute(attribute)?;
        let installed = modified(previous_default, attribute);
        if !installed.is_finite() {
            return None;
        }
        Some(Self {
            installed: (installed != previous_default).then_some(installed),
            ..speed
        })
    }

    pub(super) const fn default(&self) -> f32 {
        self.default
    }

    /// Lands on the received current by adding its distance from the value `previous` leaves.
    ///
    /// Vanilla never assigns the received value, so the sum's rounding stays in the speed
    /// until a modifier edit recalculates it.
    pub fn succeeding(self, previous: Option<Self>) -> Self {
        let previous = previous.unwrap_or_else(|| Self::unmodified(REGISTERED_MOVEMENT_SPEED));
        let computed = self.installed.unwrap_or(if previous.has_modifiers() {
            previous.default
        } else {
            previous.current as f32
        });
        let current = approach(computed, self.current as f32);
        Self {
            current: f64::from(current.clamp(self.min, self.max)),
            ..self
        }
    }

    /// Whether `other` gives the same speed through the same modifiers, however either was
    /// installed.
    #[must_use]
    pub fn same_value(&self, other: &Self) -> bool {
        Self {
            installed: None,
            ..*self
        } == Self {
            installed: None,
            ..*other
        }
    }

    fn has_modifiers(&self) -> bool {
        self.other_modifiers || self.totals != TotalFactors::EMPTY
    }

    /// Installed sprint factor; absence means a stop has nothing to remove.
    pub fn sprint_modifier(&self) -> Option<f32> {
        self.totals.factor(FactorOwner::Sprint)
    }

    /// Adds a finite positive sprint factor or removes it, recalculating from defaults on a change.
    pub fn set_sprint_modifier(&mut self, factor: Option<f32>) {
        if self.sprint_modifier() == factor {
            return;
        }
        match factor {
            Some(factor) if self.totals.replace(FactorOwner::Sprint, factor) => {}
            Some(factor) => self.totals.push(FactorOwner::Sprint, factor),
            None => self.totals.remove(FactorOwner::Sprint),
        }
        self.recalculate_current();
    }

    /// Applies a server effect change, preserving sprint and custom modifiers.
    /// Attribute packets remain authoritative and can replace this modifier afterward.
    /// Adding an installed modifier, or updating or removing an absent one, changes nothing.
    pub fn apply_speed_effect(
        &mut self,
        effect: SpeedEffect,
        action: protocol::ActorEffectAction,
        amplifier: i32,
    ) {
        use protocol::ActorEffectAction;
        let owner = FactorOwner::Effect(effect);
        let factor = 1.0 + (amplifier as f32 + 1.0) * effect.step();
        let installed = self.totals.factor(owner).is_some();
        match action {
            ActorEffectAction::Add if !installed => self.totals.push(owner, factor),
            ActorEffectAction::Update if installed => {
                self.totals.replace(owner, factor);
            }
            ActorEffectAction::Remove if installed => self.totals.remove(owner),
            _ => return,
        }
        self.recalculate_current();
    }

    /// Evaluates the current operand after a local modifier edit and applies its bounds.
    fn recalculate_current(&mut self) {
        let computed = self.totals.apply(self.base);
        let current = if computed == self.default && self.has_modifiers() {
            self.current as f32
        } else {
            computed
        };
        self.current = f64::from(current.clamp(self.min, self.max));
    }
}

/// Moves an attribute to `target` by its difference, keeping the rounding of the sum.
pub fn approach(current: f32, target: f32) -> f32 {
    current + (target - current)
}

/// Evaluates an attribute's current-value modifiers over `default` in received order.
fn modified(default: f32, attribute: &ActorAttribute) -> f32 {
    let amounts = |operation| {
        attribute
            .modifiers
            .iter()
            .filter(move |modifier| modifier.operation == operation && modifier.operand == 2)
            .map(|modifier| modifier.amount)
    };
    let added = amounts(0).fold(default, |value, amount| value + amount);
    let scaled = amounts(1).fold(added, |value, amount| value + added * amount);
    amounts(2).fold(scaled, |value, amount| value * (1.0 + amount))
}

/// Identifies a multiply-total modifier the client also edits, independently of its label.
fn factor_owner(modifier: &protocol::ActorAttributeModifier) -> FactorOwner {
    if is_current_modifier(modifier, protocol_ids::SPRINT_SPEED_MODIFIER_ID) {
        return FactorOwner::Sprint;
    }
    SpeedEffect::ALL
        .into_iter()
        .find(|effect| is_current_modifier(modifier, effect.modifier_id()))
        .map_or(FactorOwner::Other, FactorOwner::Effect)
}

/// Matches a known multiply-total modifier on the current operand.
fn is_current_modifier(modifier: &protocol::ActorAttributeModifier, id: &str) -> bool {
    modifier.id.eq_ignore_ascii_case(id) && modifier.operation == 2 && modifier.operand == 2
}

/// Reads one positive factor, rejecting duplicate or malformed known modifiers.
fn modifier_factor(attribute: &ActorAttribute, id: &str) -> Option<Option<f32>> {
    let mut modifiers = attribute
        .modifiers
        .iter()
        .filter(|modifier| is_current_modifier(modifier, id));
    let Some(modifier) = modifiers.next() else {
        return Some(None);
    };
    let factor = 1.0 + modifier.amount;
    (modifiers.next().is_none() && factor.is_finite() && factor > 0.0).then_some(Some(factor))
}

/// Retains effective current. Ambiguous or invalid authority is skipped, never promoted into a
/// session error.
pub(super) fn effective_speed(attribute: &ActorAttribute) -> Option<f64> {
    let speed = attribute.current;
    if !speed.is_finite() || speed < 0.0 {
        return None;
    }
    modifier_factor(attribute, protocol_ids::SPRINT_SPEED_MODIFIER_ID)?;
    Some(f64::from(speed))
}

/// Finite currents of the attributes that scale the local player's drag and rebounds; `None`
/// leaves an attribute as it was.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MovementModifiers {
    pub friction: Option<f32>,
    pub bounciness: Option<f32>,
    pub air_drag: Option<f32>,
}

impl MovementModifiers {
    pub(super) fn received<'a>(attribute: impl Fn(&str) -> Option<&'a ActorAttribute>) -> Self {
        let current = |name: Attribute| {
            attribute(name.wire_name())
                .map(|value| value.current)
                .filter(|value| value.is_finite())
        };
        Self {
            friction: current(Attribute::FrictionModifier),
            bounciness: current(Attribute::Bounciness),
            air_drag: current(Attribute::AirDragModifier),
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Overwrites only the attributes `update` carries.
    pub fn merge(&mut self, update: Self) {
        *self = Self {
            friction: update.friction.or(self.friction),
            bounciness: update.bounciness.or(self.bounciness),
            air_drag: update.air_drag.or(self.air_drag),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::ActorAttributeModifier;
    use protocol_ids::Attribute;
    use std::sync::Arc;

    /// Builds a received movement attribute with a distinct current and default.
    fn packet(current: f32, default: f32, modifiers: &[ActorAttributeModifier]) -> ActorAttribute {
        ActorAttribute {
            name: Arc::from(Attribute::Movement.wire_name()),
            min: 0.0,
            max: f32::MAX,
            current,
            default: Some(default),
            modifiers: Arc::from(modifiers),
        }
    }

    /// Builds a current-value modifier, identifying sprint only when requested.
    fn modifier(amount: f32, operation: i32, sprint: bool) -> ActorAttributeModifier {
        ActorAttributeModifier {
            id: Arc::from(if sprint {
                protocol_ids::SPRINT_SPEED_MODIFIER_ID
            } else {
                "custom"
            }),
            name: Arc::from("speed"),
            amount,
            operation,
            operand: 2,
            serializable: false,
        }
    }

    #[test]
    fn empty_modifier_resend_restarts_from_default_instead_of_effective_current() {
        let mut speed = MovementSpeedAttribute::from_attribute(&packet(0.15, 0.1, &[])).unwrap();
        speed.set_sprint_modifier(None);
        assert_eq!(speed.current, f64::from(0.15_f32));
        for _ in 0..10 {
            speed.set_sprint_modifier(Some(1.5));
            assert!((speed.current - 0.15).abs() < 1e-7);
            speed.set_sprint_modifier(None);
            assert_eq!(speed.current, f64::from(0.1_f32));
        }
    }

    #[test]
    fn the_first_attribute_keeps_the_rounding_of_its_distance_from_the_registered_default() {
        let received = packet(0.1, 0.1, &[]);
        let join = MovementSpeedAttribute::received(&received, REGISTERED_MOVEMENT_SPEED)
            .unwrap()
            .succeeding(None);
        assert_eq!((join.current as f32).to_bits(), 0x3dcc_ccd0);

        let resent = MovementSpeedAttribute::received(&received, join.default())
            .unwrap()
            .succeeding(Some(join));
        assert_eq!(resent.current, f64::from(0.1_f32));

        let mut sprinted = join;
        sprinted.set_sprint_modifier(Some(1.3));
        sprinted.set_sprint_modifier(None);
        assert_eq!(sprinted.current, f64::from(0.1_f32));
    }

    #[test]
    fn received_modifiers_are_evaluated_over_the_default_they_arrive_on() {
        let boosted = 0.1_f32 * 1.4;
        let speed = MovementSpeedAttribute::received(
            &packet(boosted, 0.1, &[modifier(0.4, 2, false)]),
            REGISTERED_MOVEMENT_SPEED,
        )
        .unwrap()
        .succeeding(None);
        let computed = REGISTERED_MOVEMENT_SPEED * 1.4;
        assert_eq!(speed.current, f64::from(computed + (boosted - computed)));
        assert_ne!(speed.current, f64::from(boosted));
    }

    #[test]
    fn removing_packet_sprint_recalculates_even_when_current_disagrees_with_default() {
        let mut speed =
            MovementSpeedAttribute::from_attribute(&packet(0.25, 0.1, &[modifier(0.5, 2, true)]))
                .unwrap();
        speed.set_sprint_modifier(None);
        assert_eq!(speed.current, f64::from(0.1_f32));
    }

    #[test]
    fn sprint_recalculation_preserves_other_speed_operations_and_caps() {
        let mut speed = MovementSpeedAttribute::from_attribute(&packet(
            0.4,
            0.1,
            &[
                modifier(0.02, 0, false),
                modifier(0.5, 1, false),
                modifier(0.5, 2, false),
                modifier(0.4, 3, false),
            ],
        ))
        .unwrap();
        speed.set_sprint_modifier(Some(2.0));
        assert_eq!(speed.current, f64::from(0.4_f32));
        speed.set_sprint_modifier(None);
        assert!((speed.current - 0.27).abs() < 1e-7);

        let mut capped = packet(0.12, 0.1, &[modifier(0.5, 2, true)]);
        capped.max = 0.12;
        let mut speed = MovementSpeedAttribute::from_attribute(&capped).unwrap();
        speed.set_sprint_modifier(None);
        assert_eq!(speed.current, f64::from(0.1_f32));
        speed.set_sprint_modifier(Some(1.5));
        assert_eq!(speed.current, f64::from(0.12_f32));
    }

    #[test]
    fn remaining_modifiers_that_leave_default_unchanged_keep_current() {
        let mut speed = MovementSpeedAttribute::from_attribute(&packet(
            0.25,
            0.1,
            &[modifier(0.0, 0, false), modifier(0.5, 2, true)],
        ))
        .unwrap();
        speed.set_sprint_modifier(None);
        assert_eq!(speed.current, f64::from(0.25_f32));
    }

    /// An absent Speed modifier leaves the server's distinct current untouched.
    #[test]
    fn speed_effect_without_an_installed_modifier_preserves_server_current() {
        use protocol::ActorEffectAction::{Remove, Update};

        let authoritative =
            MovementSpeedAttribute::from_attribute(&packet(0.17, 0.1, &[])).unwrap();
        for action in [Update, Remove] {
            let mut speed = authoritative;
            speed.apply_speed_effect(SpeedEffect::Speed, action, 2);
            assert_eq!(speed, authoritative, "{action:?}");
        }
    }

    /// Speed changes preserve other operations, sprint, and effective bounds.
    #[test]
    fn speed_effect_changes_recalculate_without_compounding_other_modifiers() {
        use protocol::ActorEffectAction::{Add, Remove, Update};

        let mut speed_modifier = modifier(0.6, 2, false);
        speed_modifier.id = Arc::from(protocol_ids::SPEED_EFFECT_MODIFIER_ID.to_uppercase());
        let mut received = packet(
            0.4,
            0.1,
            &[
                modifier(0.02, 0, false),
                modifier(0.5, 1, false),
                speed_modifier,
                modifier(0.3, 2, true),
            ],
        );
        received.max = 0.3;
        let mut speed = MovementSpeedAttribute::from_attribute(&received).unwrap();
        speed.apply_speed_effect(SpeedEffect::Speed, Update, 1);
        assert!((speed.current - 0.3).abs() < 1e-7);
        speed.apply_speed_effect(SpeedEffect::Speed, Remove, 0);
        assert!((speed.current - 0.234).abs() < 1e-7);
        speed.apply_speed_effect(SpeedEffect::Speed, Add, 0);
        assert!((speed.current - 0.2808).abs() < 1e-7);
        speed.set_sprint_modifier(None);
        assert!((speed.current - 0.216).abs() < 1e-7);
        speed.apply_speed_effect(SpeedEffect::Speed, Update, 1);
        assert!((speed.current - 0.252).abs() < 1e-7);
        speed.set_sprint_modifier(Some(1.3));
        assert!((speed.current - 0.3).abs() < 1e-7);
    }

    /// Slowness installs, moves and removes its own modifier, and stops a player outright past
    /// level six.
    #[test]
    fn slowness_scales_the_speed_until_it_ends() {
        use protocol::ActorEffectAction::{Add, Remove, Update};

        let mut speed = MovementSpeedAttribute::unmodified(0.1);
        for (action, amplifier, expected) in [
            (Add, 0, 0.1 * (1.0 - 0.15_f32)),
            (Add, 3, 0.1 * (1.0 - 0.15_f32)),
            (Update, 1, 0.1 * (1.0 - 2.0 * 0.15_f32)),
            (Update, 6, 0.0),
            (Remove, 0, 0.1),
        ] {
            speed.apply_speed_effect(SpeedEffect::Slowness, action, amplifier);
            assert_eq!(speed.current, f64::from(expected), "{action:?} {amplifier}");
        }
    }

    #[test]
    fn total_factors_multiply_in_the_order_they_were_installed() {
        use protocol::ActorEffectAction::Add;

        let sprint = 1.3_f32;
        let default = 0.1_f32;
        let speed_iii = 1.0 + 3.0 * 0.2_f32;
        assert_ne!(default * sprint * speed_iii, default * speed_iii * sprint);

        let mut sprint_first = MovementSpeedAttribute::unmodified(default);
        sprint_first.set_sprint_modifier(Some(sprint));
        sprint_first.apply_speed_effect(SpeedEffect::Speed, Add, 2);
        assert_eq!(
            sprint_first.current,
            f64::from(default * sprint * speed_iii)
        );

        let mut effect_first = MovementSpeedAttribute::unmodified(default);
        effect_first.apply_speed_effect(SpeedEffect::Speed, Add, 2);
        effect_first.set_sprint_modifier(Some(sprint));
        assert_eq!(
            effect_first.current,
            f64::from(default * speed_iii * sprint)
        );
    }

    #[test]
    fn local_factors_stay_editable_beside_any_number_of_server_modifiers() {
        use protocol::ActorEffectAction::{Add, Remove};

        for count in [5, 8, 40] {
            let modifiers = vec![modifier(0.01, 2, false); count];
            let mut speed =
                MovementSpeedAttribute::from_attribute(&packet(0.1, 0.1, &modifiers)).unwrap();
            speed.set_sprint_modifier(None);
            let plain = 0.1 * 1.01_f64.powi(count as i32);
            for _ in 0..3 {
                speed.set_sprint_modifier(Some(1.3));
                speed.apply_speed_effect(SpeedEffect::Speed, Add, 0);
                speed.apply_speed_effect(SpeedEffect::Slowness, Add, 0);
                let expected = plain * 1.3 * 1.2 * 0.85;
                assert!((speed.current - expected).abs() < 1e-6, "{count}");
                speed.set_sprint_modifier(None);
                speed.apply_speed_effect(SpeedEffect::Speed, Remove, 0);
                speed.apply_speed_effect(SpeedEffect::Slowness, Remove, 0);
                assert!((speed.current - plain).abs() < 1e-6, "{count}");
            }
        }
    }

    #[test]
    fn modifiers_that_overflow_the_speed_are_rejected() {
        let overflowing = [modifier(f32::MAX, 2, false), modifier(f32::MAX, 2, false)];
        assert!(
            MovementSpeedAttribute::received(
                &packet(0.1, 0.1, &overflowing),
                REGISTERED_MOVEMENT_SPEED
            )
            .is_none()
        );
    }

    #[test]
    fn speed_effect_packets_reject_duplicate_and_invalid_factors() {
        let mut speed_modifier = modifier(0.6, 2, false);
        speed_modifier.id = Arc::from(protocol_ids::SPEED_EFFECT_MODIFIER_ID);
        assert!(
            MovementSpeedAttribute::from_attribute(&packet(
                0.1,
                0.1,
                &[speed_modifier.clone(), speed_modifier.clone(),]
            ))
            .is_none()
        );
        for amount in [f32::NAN, f32::INFINITY, -1.0] {
            speed_modifier.amount = amount;
            assert!(
                MovementSpeedAttribute::from_attribute(&packet(
                    0.1,
                    0.1,
                    &[speed_modifier.clone()]
                ))
                .is_none()
            );
        }
    }
}
