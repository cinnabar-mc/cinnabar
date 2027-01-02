//! Per-finger capture for on-screen touch controls; the UI layout supplies each control's rectangle.

use crate::{MAX_TOUCH_CONTACTS, TouchContact, touch};

/// Normalized viewport distance an action-button finger must move before drag-to-look engages.
pub const ACTION_BUTTON_DRAG_DEADZONE: f32 = 0.012;

/// Physical pixels from the stick's centre within which a finger does not move the player.
const STICK_DEAD_ZONE: f32 = 25.0;

/// Share of each stick axis that follows the drag's direction instead of its distance.
const STICK_BEND: f32 = 0.3;

/// Which stick directions get full deflection from a sprint request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TouchSprintSteering {
    #[default]
    Off,
    Forward,
    ForwardAndBackward,
}

/// A control's activation rectangle in normalized viewport coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TouchBounds {
    pub min: [f32; 2],
    pub max: [f32; 2],
}

impl TouchBounds {
    fn contains(self, position: [f32; 2]) -> bool {
        (0..2).all(|axis| self.min[axis] <= position[axis] && position[axis] <= self.max[axis])
    }

    fn valid(self) -> bool {
        (0..2).all(|axis| {
            self.min[axis].is_finite()
                && self.max[axis].is_finite()
                && self.min[axis] < self.max[axis]
        })
    }

    /// Offset from the centre in half-extents, positive Y up, clamped to the unit circle.
    fn joystick_deflection(self, position: [f32; 2]) -> [f32; 2] {
        let mut delta = [0.0; 2];
        for (axis, value) in delta.iter_mut().enumerate() {
            let radius = (self.max[axis] - self.min[axis]) * 0.5;
            *value = (position[axis] - (self.min[axis] + radius)) / radius;
        }
        delta[1] = -delta[1];
        let magnitude = delta[0].hypot(delta[1]);
        if magnitude > 1.0 {
            delta = [delta[0] / magnitude, delta[1] / magnitude];
        }
        delta
    }

    /// The movement a stick finger at `position` asks for on a `viewport` of physical pixels,
    /// positive X right and positive Y forward; it can exceed unit length. Sprint steering
    /// fills the affected axis to keep the drag within 45 degrees of straight.
    fn stick_movement(
        self,
        position: [f32; 2],
        viewport: [f32; 2],
        sprint_steering: TouchSprintSteering,
    ) -> [f32; 2] {
        let length = |[x, y]: [f32; 2]| (x * x + y * y).sqrt();
        let [right, down]: [f32; 2] = std::array::from_fn(|axis| {
            (position[axis] - (self.min[axis] + self.max[axis]) * 0.5) * viewport[axis]
        });
        let offset = [right, -down];
        let distance = length(offset);
        if distance <= STICK_DEAD_ZONE {
            return [0.0; 2];
        }
        let radius = (self.max[0] - self.min[0]) * 0.5 * viewport[0];
        let travel = radius - STICK_DEAD_ZONE;
        let mut tilt = offset.map(|axis| axis / distance);
        if travel > 0.0 {
            let past = distance.min(radius) - STICK_DEAD_ZONE;
            tilt = tilt.map(|axis| axis * past / travel);
        }
        let steer = match sprint_steering {
            TouchSprintSteering::Off => false,
            TouchSprintSteering::Forward => tilt[1] > 0.0,
            TouchSprintSteering::ForwardAndBackward => tilt[1] != 0.0,
        };
        if steer {
            tilt[1] = tilt[1].signum();
        }
        let magnitude = length(tilt);
        tilt.map(|axis| {
            let bend = axis / magnitude * STICK_BEND;
            bend + (1.0 - bend.abs()) * axis
        })
    }

    /// The D-pad cell under `position` as (column, row) from the top left, in thirds.
    fn dpad_cell(self, position: [f32; 2]) -> [u8; 2] {
        std::array::from_fn(|axis| {
            let fraction = (position[axis] - self.min[axis]) / (self.max[axis] - self.min[axis]);
            (fraction * 3.0).clamp(0.0, 2.0) as u8
        })
    }

    /// Whether a new finger at `position` lands on a D-pad cell with a direction. `forward` is
    /// whether the pad is already held forward, which adds the diagonals.
    pub fn dpad_steers(self, position: [f32; 2], forward: bool) -> bool {
        dpad_direction(self.dpad_cell(position), forward) != [0.0; 2]
    }
}

/// The digital direction of a D-pad cell, positive Y forward. The forward diagonals in the top
/// corners only steer a finger already moving forward, as they appear only while forward is held.
fn dpad_direction([column, row]: [u8; 2], moving_forward: bool) -> [f32; 2] {
    match (column, row) {
        (1, 0) => [0.0, 1.0],
        (0, 0) | (2, 0) if moving_forward => [f32::from(column) - 1.0, 1.0],
        (0, 1) => [-1.0, 0.0],
        (2, 1) => [1.0, 0.0],
        (1, 2) => [0.0, -1.0],
        _ => [0.0; 2],
    }
}

/// A control hit by a touch in the current layout.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TouchControlRegion {
    pub hit_id: u16,
    pub bounds: TouchBounds,
    /// Whether dragging a finger that starts here may turn the camera.
    pub can_look: bool,
}

#[derive(Clone, Debug)]
struct CapturedContact {
    contact_id: u64,
    activity_sequence: u64,
    position: [f32; 2],
    drag_origin: [f32; 2],
    drag_look_active: bool,
    pulse_on_lift: bool,
    look_delta: [f32; 2],
    region: Option<TouchControlRegion>,
    /// Went down since [`TouchControlState::follow_fingers`] last ran.
    landed: bool,
    /// A D-pad finger's current direction, which latches forward for the diagonals.
    dpad: [f32; 2],
}

/// The Attack finger gets one move before camera capture. A later move or lift in the
/// same batch must not change which button was free under that first sample.
#[derive(Clone, Copy, Debug, Default)]
enum AttackSlide {
    #[default]
    Closed,
    Ready,
    Moved {
        position: [f32; 2],
        jump_free: bool,
    },
}

impl AttackSlide {
    /// Looks up the first move independently of the camera's drag origin.
    fn destination(
        self,
        region: impl FnOnce([f32; 2]) -> Option<TouchControlRegion>,
    ) -> Option<TouchControlRegion> {
        let Self::Moved {
            position,
            jump_free,
        } = self
        else {
            return None;
        };
        region(position).filter(|hit| {
            hit.bounds.contains(position)
                && (hit.hit_id == touch::USE || (hit.hit_id == touch::JUMP && jump_free))
        })
    }
}

/// The buttons that follow one finger at a time.
const FOLLOWING_BUTTONS: [u16; 2] = [touch::ATTACK, touch::USE];

/// Which finger a button in [`FOLLOWING_BUTTONS`] follows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Follow {
    #[default]
    Free,
    Finger(u64),
    /// A finger pressed and lifted since the last frame.
    Tapped,
    /// Its finger is gone, so the button stays up for a frame even under another finger.
    Lifted,
}

/// Marks a routed tap of each button in [`FOLLOWING_BUTTONS`], as its finger's id may already
/// belong to another touch in the same frame.
const TAP_CONTACT_BITS: [u64; FOLLOWING_BUTTONS.len()] = [1 << 62, 1 << 61];

/// A finger retains its original control, even while pressing a second button.
#[derive(Clone, Debug, Default)]
pub struct TouchControlState {
    contacts: Vec<CapturedContact>,
    /// Parallel to [`FOLLOWING_BUTTONS`].
    follows: [Follow; FOLLOWING_BUTTONS.len()],
    slide: AttackSlide,
    /// The stick last pressed, kept for its finger's final sample.
    stick: Option<TouchBounds>,
}

impl TouchControlState {
    /// Captures a new finger; `None` (or a second finger on the stick or look surface) tracks it
    /// without a control for its whole lifetime. Returns whether it captured a control.
    pub fn begin(
        &mut self,
        contact_id: u64,
        position: [f32; 2],
        activity_sequence: u64,
        region: Option<TouchControlRegion>,
    ) -> bool {
        if self.contacts.len() >= MAX_TOUCH_CONTACTS
            || self
                .contacts
                .iter()
                .any(|held| held.contact_id == contact_id)
        {
            return false;
        }
        let region = region.filter(|region| {
            valid_position(position)
                && region.hit_id != 0
                && region.bounds.valid()
                && region.bounds.contains(position)
                && (!matches!(
                    region.hit_id,
                    touch::JOYSTICK | touch::DPAD | touch::LOOK_SURFACE
                ) || !self.contacts.iter().any(|held| {
                    held.region
                        .is_some_and(|other| other.hit_id == region.hit_id)
                }))
        });
        let mut contact = CapturedContact {
            contact_id,
            activity_sequence,
            position,
            drag_origin: position,
            drag_look_active: false,
            pulse_on_lift: true,
            look_delta: [0.0; 2],
            region,
            landed: true,
            dpad: [0.0; 2],
        };
        contact.steer_dpad();
        self.contacts.push(contact);
        if let Some(region) = region.filter(|region| region.hit_id == touch::JOYSTICK) {
            self.stick = Some(region.bounds);
        }
        region.is_some()
    }

    /// Replaces a stick sample's drawn deflection with the movement to route, on a `viewport`
    /// of physical pixels, using sprint steering from the last completed movement tick.
    #[must_use]
    pub fn shape_stick(
        &self,
        sample: TouchContact,
        viewport: [f32; 2],
        sprint_steering: TouchSprintSteering,
    ) -> TouchContact {
        match self.stick {
            Some(stick) if sample.hit_id == Some(touch::JOYSTICK) => TouchContact {
                delta: stick.stick_movement(sample.position, viewport, sprint_steering),
                ..sample
            },
            _ => sample,
        }
    }

    /// Moves a tracked finger, accumulating look motion; an invalid position releases it.
    pub fn move_to(&mut self, contact_id: u64, position: [f32; 2], activity_sequence: u64) -> bool {
        if !valid_position(position) {
            self.release(contact_id);
            return false;
        }
        if self.follows[0] == Follow::Finger(contact_id) && matches!(self.slide, AttackSlide::Ready)
        {
            self.slide = AttackSlide::Moved {
                position,
                jump_free: !self
                    .contacts
                    .iter()
                    .any(|c| c.region.is_some_and(|r| r.hit_id == touch::JUMP)),
            };
        }
        let Some(contact) = self
            .contacts
            .iter_mut()
            .find(|contact| contact.contact_id == contact_id)
        else {
            return false;
        };
        if position != contact.position {
            match contact.region.map(|region| region.hit_id) {
                Some(touch::LOOK_SURFACE) => contact.add_look_motion(position),
                Some(hit_id) if touch::is_drag_look_button(hit_id) => {
                    contact.add_button_look(position);
                }
                _ => {}
            }
            contact.position = position;
            contact.activity_sequence = activity_sequence;
            contact.steer_dpad();
        }
        contact.region.is_some()
    }

    pub fn release(&mut self, contact_id: u64) {
        let _ = self.remove(contact_id);
    }

    /// Cancels every finger on a control that `retired` names.
    pub fn release_controls(&mut self, retired: impl Fn(u16) -> bool) {
        let [attack, place] = self.follows;
        if matches!(attack, Follow::Finger(_)) && place == attack && retired(touch::USE) {
            self.follows[1] = Follow::Lifted;
        }
        let ids: Vec<_> = self
            .contacts
            .iter()
            .filter(|contact| contact.region.is_some_and(|region| retired(region.hit_id)))
            .map(|contact| contact.contact_id)
            .collect();
        for contact_id in ids {
            self.release(contact_id);
        }
    }

    /// Settles button ownership without a layout to slide onto.
    pub fn follow_fingers(&mut self) -> Vec<u16> {
        self.follow_fingers_at(|_| None).0
    }

    /// Settles Attack and Use after this frame's events. Returns new presses and the extra
    /// button held by the Attack finger, if it slid directly onto one.
    pub fn follow_fingers_at(
        &mut self,
        region: impl FnOnce([f32; 2]) -> Option<TouchControlRegion>,
    ) -> (Vec<u16>, Option<TouchContact>) {
        let [_, previous_use] = self.follows;
        let mut pressed = Vec::new();
        for (hit_id, follow) in FOLLOWING_BUTTONS.into_iter().zip(&mut self.follows) {
            // The fingers that may take the button, as whether each is off it, has just landed,
            // and its id. One that landed and slid off still may, after any still on it.
            let candidates = self.contacts.iter().filter_map(|contact| {
                let region = contact.region.filter(|region| region.hit_id == hit_id)?;
                let off = !region.bounds.contains(contact.position);
                (contact.landed || !off).then_some((off, contact.landed, contact.contact_id))
            });
            *follow = match *follow {
                held @ Follow::Finger(_) => held,
                Follow::Lifted => Follow::Free,
                Follow::Tapped if candidates.clone().all(|(_, landed, _)| landed) => {
                    pressed.push(hit_id);
                    Follow::Lifted
                }
                Follow::Tapped | Follow::Free => candidates
                    .map(|(off, _, contact_id)| (off, contact_id))
                    .min()
                    .map_or(Follow::Free, |(_, contact_id)| {
                        pressed.push(hit_id);
                        Follow::Finger(contact_id)
                    }),
            };
        }
        let slide = self.attack_slide(region, previous_use, &mut pressed);
        let [attack, _] = self.follows;
        self.slide = AttackSlide::Closed;
        for contact in &mut self.contacts {
            if contact.landed && attack == Follow::Finger(contact.contact_id) {
                self.slide = AttackSlide::Ready;
            }
            contact.landed = false;
        }
        (pressed, slide)
    }

    /// Reuses Use's finger lock until lift. Jump only takes the first eligible sample.
    fn attack_slide(
        &mut self,
        region: impl FnOnce([f32; 2]) -> Option<TouchControlRegion>,
        previous_use: Follow,
        pressed: &mut Vec<u16>,
    ) -> Option<TouchContact> {
        let [attack, place] = &mut self.follows;
        let Follow::Finger(id) = *attack else {
            return None;
        };
        let index = self.contacts.iter().position(|c| c.contact_id == id)?;
        let hit_id = if *place == *attack {
            touch::USE
        } else {
            let hit = self.slide.destination(region)?;
            if hit.hit_id == touch::USE {
                if previous_use != Follow::Free || *place != Follow::Free {
                    return None;
                }
                *place = *attack;
            }
            pressed.push(hit.hit_id);
            // The slide presses the destination before the camera can consume that motion.
            self.contacts[index].look_delta = [0.; 2];
            hit.hit_id
        };
        let finger = &self.contacts[index];
        Some(TouchContact {
            contact_id: id,
            activity_sequence: finger.activity_sequence,
            position: finger.position,
            hit_id: Some(hit_id),
            delta: [0.; 2],
        })
    }

    /// Whether [`Self::follow_fingers`] decides this control's presses.
    #[must_use]
    pub fn follows_finger(hit_id: u16) -> bool {
        FOLLOWING_BUTTONS.contains(&hit_id)
    }

    /// Forgets a finger, letting go of the button that follows it.
    fn remove(&mut self, contact_id: u64) -> Option<CapturedContact> {
        let index = self
            .contacts
            .iter()
            .position(|contact| contact.contact_id == contact_id)?;
        let contact = self.contacts.remove(index);
        for follow in &mut self.follows {
            if *follow == Follow::Finger(contact_id) {
                *follow = Follow::Lifted;
            }
        }
        if contact
            .region
            .is_some_and(|region| region.hit_id == touch::LOOK_SURFACE)
        {
            self.reset_button_look();
        }
        Some(contact)
    }

    /// Drops every finger and pending look motion, as on focus or input-context loss.
    pub fn clear(&mut self) {
        self.contacts.clear();
        self.follows = Default::default();
        self.slide = AttackSlide::Closed;
    }

    /// Frees a finger's id and returns its final sample. Action buttons only pulse for
    /// taps that ended before the first sample, never for a drag or an already routed hold.
    pub fn end(&mut self, contact_id: u64) -> Option<TouchContact> {
        let contact = self.remove(contact_id)?;
        if !contact.pulse_on_lift {
            return None;
        }
        self.tap(contact)
    }

    /// A move onto free Place followed by a lift in the same batch is a single Use tap.
    /// The lift's own position is a final sample, not another chance to slide.
    pub fn end_at(
        &mut self,
        contact_id: u64,
        position: [f32; 2],
        activity_sequence: u64,
        region: impl FnOnce([f32; 2]) -> Option<TouchControlRegion>,
    ) -> Option<TouchContact> {
        if self.follows == [Follow::Finger(contact_id), Follow::Free]
            && valid_position(position)
            && let Some(hit) = self
                .slide
                .destination(region)
                .filter(|hit| hit.hit_id == touch::USE)
            && !self
                .contacts
                .iter()
                .any(|c| c.region.is_some_and(|r| r.hit_id == touch::USE))
        {
            let mut contact = self.remove(contact_id)?;
            contact.region = Some(hit);
            contact.look_delta = [0.; 2];
            return self.tap(contact);
        }
        self.move_to(contact_id, position, activity_sequence);
        self.end(contact_id)
    }

    /// Routes the last sample under a distinct id for each tapped action button.
    fn tap(&mut self, mut contact: CapturedContact) -> Option<TouchContact> {
        let hit_id = contact.region?.hit_id;
        if let Some(index) = FOLLOWING_BUTTONS.iter().position(|id| *id == hit_id) {
            if self.follows[index] != Follow::Free {
                return None;
            }
            self.follows[index] = Follow::Tapped;
            contact.contact_id |= TAP_CONTACT_BITS[index];
        }
        sample_contact(&mut contact)
    }

    /// Captured fingers as contacts; look motion is consumed once, stick deflection stays held.
    /// A finger on a button that does not follow it only turns the camera.
    pub fn sample(&mut self) -> Vec<TouchContact> {
        if self.contacts.iter().any(|held| {
            held.region
                .is_some_and(|region| region.hit_id == touch::LOOK_SURFACE)
        }) {
            self.reset_button_look();
        }
        let follows = self.follows;
        self.contacts
            .iter_mut()
            .filter_map(|contact| {
                let mut sample = sample_contact(contact)?;
                let ignored = FOLLOWING_BUTTONS
                    .iter()
                    .zip(follows)
                    .any(|(hit_id, follow)| {
                        sample.hit_id == Some(*hit_id)
                            && follow != Follow::Finger(sample.contact_id)
                    });
                if ignored {
                    if sample.delta == [0.0; 2] {
                        return None;
                    }
                    sample.hit_id = Some(touch::BUTTON_LOOK);
                }
                Some(sample)
            })
            .collect()
    }

    /// Discard motion owned by the look surface without turning a button drag back into a tap.
    fn reset_button_look(&mut self) {
        for held in &mut self.contacts {
            if held
                .region
                .is_some_and(|region| touch::is_drag_look_button(region.hit_id))
            {
                held.drag_origin = held.position;
                held.drag_look_active = false;
                held.look_delta = [0.0; 2];
            }
        }
    }
}

impl CapturedContact {
    /// Adds the change since the previous touch sample.
    fn add_look_motion(&mut self, position: [f32; 2]) {
        for (axis, value) in position.into_iter().enumerate() {
            self.look_delta[axis] += value - self.position[axis];
        }
    }

    /// Emits only movement beyond the deadzone until a button first starts looking.
    fn add_button_look(&mut self, position: [f32; 2]) {
        if self.drag_look_active {
            self.add_look_motion(position);
            return;
        }
        let offset = [
            position[0] - self.drag_origin[0],
            position[1] - self.drag_origin[1],
        ];
        let distance = offset[0].hypot(offset[1]);
        if distance > ACTION_BUTTON_DRAG_DEADZONE {
            self.drag_look_active = true;
            self.pulse_on_lift = false;
            let scale = (distance - ACTION_BUTTON_DRAG_DEADZONE) / distance;
            for (axis, delta) in offset.into_iter().enumerate() {
                self.look_delta[axis] += delta * scale;
            }
        }
    }

    /// Follows a D-pad finger to the cell under it.
    fn steer_dpad(&mut self) {
        if let Some(region) = self.region.filter(|region| region.hit_id == touch::DPAD) {
            let cell = region.bounds.dpad_cell(self.position);
            self.dpad = dpad_direction(cell, self.dpad[1] > 0.0);
        }
    }
}

fn sample_contact(contact: &mut CapturedContact) -> Option<TouchContact> {
    let region = contact.region?;
    if touch::is_drag_look_button(region.hit_id) {
        contact.pulse_on_lift = false;
    }
    let delta = match region.hit_id {
        touch::JOYSTICK => region.bounds.joystick_deflection(contact.position),
        touch::DPAD => contact.dpad,
        hit_id if region.can_look && touch::is_look_source(hit_id) => {
            std::mem::take(&mut contact.look_delta)
        }
        _ => [0.0; 2],
    };
    Some(TouchContact {
        contact_id: contact.contact_id,
        activity_sequence: contact.activity_sequence,
        position: contact.position,
        delta,
        hit_id: Some(region.hit_id),
    })
}

fn valid_position(position: [f32; 2]) -> bool {
    position
        .iter()
        .all(|axis| axis.is_finite() && (0.0..=1.0).contains(axis))
}

#[cfg(test)]
mod tests;
