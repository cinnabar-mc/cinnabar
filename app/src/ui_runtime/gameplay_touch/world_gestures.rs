//! Touch and classic modes: a finger on the world taps, holds or turns the camera.

use std::{collections::VecDeque, time::Duration};

use super::{TouchInput, TouchPhase};
use crate::semantic_controls::TouchFood;
use semantic_input::{TouchContact, TouchControlMode, TouchGesture, TouchGestures, touch};

/// What a finger on the world points at, which selects the action it performs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum WorldTarget {
    Actor,
    Block,
    Nothing,
}

impl WorldTarget {
    /// A tap attacks an actor and otherwise uses the held item on what it points at.
    const fn tap_action(self) -> u16 {
        match self {
            Self::Actor => touch::ATTACK,
            Self::Block | Self::Nothing => touch::USE,
        }
    }

    /// Give the targeted actor the first chance to interact, even with edible food.
    const fn hold_action(self, food: Option<TouchFood>) -> HoldAction {
        match (self, food) {
            (Self::Actor, _) => HoldAction::Interact,
            (_, Some(food)) => HoldAction::Eat(food),
            (Self::Block, None) => HoldAction::Mine,
            (Self::Nothing, None) => HoldAction::Interact,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HoldAction {
    Mine,
    Interact,
    Eat(TouchFood),
}

impl HoldAction {
    const fn control(self) -> u16 {
        match self {
            Self::Mine => touch::ATTACK,
            Self::Interact | Self::Eat(_) => touch::USE,
        }
    }
}

/// Frames a finger's ray must be published before the pick reflects it. Touch input runs ahead of
/// the frame's pick, and interactions read the previous frame's published ray.
pub(crate) const RAY_SETTLE_FRAMES: u8 = 2;

/// Marks a tap's routed contact, whose finger's id may already belong to a new press.
const TAP_CONTACT_BIT: u64 = 1 << 63;

/// A completed tap waiting for its ray to reach the pick.
#[derive(Debug)]
struct PendingTap {
    sample: TouchContact,
    ray_frames: u8,
}

/// A holding finger. Its action is chosen once the pick has reached the ray it started on.
#[derive(Debug)]
struct Hold {
    contact_id: u64,
    action: Option<HoldAction>,
    aim: [f32; 2],
    ray_frames: u8,
}

/// The ray a held finger last published and how many frames it has stayed there.
#[derive(Debug)]
struct FingerRay {
    contact_id: u64,
    position: [f32; 2],
    frames: u8,
}

/// World gestures use the ordered events for this frame, including the lift position.
#[derive(Clone, Copy)]
pub(super) struct TouchViewport<'a> {
    pub(super) mode: TouchControlMode,
    pub(super) size: [f32; 2],
    pub(super) scale: f32,
    pub(super) events: &'a [TouchInput],
    pub(super) world_lifts: &'a [usize],
}

impl TouchViewport<'_> {
    /// Restrict motion to the captured press, even if another control reuses its id.
    fn positions(&self, id: u64, end: Option<usize>) -> impl Iterator<Item = [f32; 2]> {
        let events = end.map_or(self.events, |end| &self.events[..=end]);
        let start = events
            .iter()
            .rposition(|e| e.id == id && e.phase == TouchPhase::Started)
            .unwrap_or(0);
        events[start..]
            .iter()
            .filter(move |e| e.id == id)
            .map(|event| {
                // Recover whole physical coordinates before subtracting. Keep subpixel
                // positions when the nearest pixel doesn't round-trip to the same input.
                event.position.to_array().map(|logical| {
                    let physical = logical * self.scale;
                    let pixel = physical.round();
                    if pixel / self.scale == logical {
                        pixel
                    } else {
                        physical
                    }
                })
            })
    }
}

/// The router accepts one sample per id. Combine the motion of separately classified
/// world swipes and keep the last sample for controls that share an id.
pub(super) fn coalesce_lifts(lifted: &mut Vec<TouchContact>, mode: TouchControlMode) {
    lifted.sort_by_key(|sample| sample.contact_id);
    lifted.dedup_by(|later, earlier| {
        if earlier.contact_id != later.contact_id {
            return false;
        }
        if mode.interacts_by_touch()
            && earlier.hit_id == Some(touch::LOOK_SURFACE)
            && later.hit_id == earlier.hit_id
        {
            later.delta[0] += earlier.delta[0];
            later.delta[1] += earlier.delta[1];
        }
        std::mem::swap(earlier, later);
        true
    });
}

/// Gesture state of the fingers on the world, kept between frames.
#[derive(Debug, Default)]
pub(crate) struct WorldTouches {
    gestures: TouchGestures,
    holds: Vec<Hold>,
    rays: Vec<FingerRay>,
    /// Completed taps in order; only the first aims the ray, so each settles in turn.
    pending: VecDeque<PendingTap>,
}

/// The interactions one frame of world touches produced.
#[derive(Debug, Default, PartialEq)]
pub(super) struct WorldFrame {
    /// The held Use is for eating, even when the finger points at a usable block.
    pub(super) food_hold: Option<TouchFood>,
    /// Actions a finger newly pressed.
    pub(super) pressed: Vec<u16>,
    /// Tap actions to route once.
    pub(super) pulses: Vec<TouchContact>,
    /// Where a finger points at the world this frame, in window fractions.
    pub(super) point: Option<[f32; 2]>,
}

impl WorldTouches {
    /// Routes a holding finger's action alongside its look motion. A tap acts once the pick
    /// has caught up with its ray, keeping that ray aimed until then.
    pub(super) fn apply(
        &mut self,
        held: &mut [TouchContact],
        lifted: &mut Vec<TouchContact>,
        now: Duration,
        view: TouchViewport<'_>,
        target: WorldTarget,
        food: Option<TouchFood>,
    ) -> WorldFrame {
        let mut frame = WorldFrame::default();
        let mut ends = view.world_lifts.iter().copied();
        lifted.retain_mut(|sample| {
            if sample.hit_id != Some(touch::LOOK_SURFACE) {
                return true;
            }
            self.gestures.advance(
                sample,
                view.mode,
                view.size,
                view.positions(sample.contact_id, ends.next()),
                now,
            );
            let gesture = self.gestures.end(sample.contact_id, now);
            if gesture == Some(TouchGesture::Tap) {
                self.pending.push_back(PendingTap {
                    sample: sample.clone(),
                    ray_frames: self.ray_frames(sample.contact_id, sample.position),
                });
            }
            self.forget_finger(sample.contact_id);
            sample.delta != [0.0; 2]
        });
        if let Some(tap) = self.pending.front_mut() {
            frame.point = Some(tap.sample.position);
            if tap.ray_frames < RAY_SETTLE_FRAMES {
                tap.ray_frames += 1;
            } else if let Some(tap) = self.pending.pop_front() {
                let action = target.tap_action();
                frame.pressed.push(action);
                frame.pulses.push(TouchContact {
                    contact_id: tap.sample.contact_id | TAP_CONTACT_BIT,
                    hit_id: Some(action),
                    delta: [0.0; 2],
                    ..tap.sample
                });
            }
        }
        // A hold starts only once per finger. Ending an interrupted meal here
        // prevents that same finger from starting to mine when the player fills up.
        self.holds.retain(
            |hold| !matches!(hold.action, Some(HoldAction::Eat(start)) if food != Some(start)),
        );
        for sample in held
            .iter_mut()
            .filter(|sample| sample.hit_id == Some(touch::LOOK_SURFACE))
        {
            if self.gestures.advance(
                sample,
                view.mode,
                view.size,
                view.positions(sample.contact_id, None),
                now,
            ) == Some(TouchGesture::HoldStarted)
            {
                self.holds.push(Hold {
                    contact_id: sample.contact_id,
                    action: None,
                    aim: sample.position,
                    ray_frames: self.ray_frames(sample.contact_id, sample.position),
                });
            }
            let hold = self
                .holds
                .iter_mut()
                .find(|hold| hold.contact_id == sample.contact_id);
            if let Some(hold) = hold {
                if hold.action.is_none() && frame.point.is_none() {
                    frame.point = Some(hold.aim);
                    if hold.ray_frames < RAY_SETTLE_FRAMES {
                        hold.ray_frames += 1;
                    } else {
                        let action = target.hold_action(food);
                        hold.action = Some(action);
                        frame.pressed.push(action.control());
                    }
                }
                if let Some(action) = hold.action {
                    if let HoldAction::Eat(food) = action {
                        frame.food_hold = Some(food);
                    }
                    sample.hit_id = Some(action.control());
                }
            }
            if frame.point.is_none() {
                frame.point = Some(sample.position);
                self.note_ray(sample.contact_id, sample.position);
            }
        }
        let is_held = |id: u64| held.iter().any(|sample| sample.contact_id == id);
        self.gestures.retain(is_held);
        self.holds.retain(|hold| is_held(hold.contact_id));
        self.rays.retain(|ray| is_held(ray.contact_id));
        frame
    }

    /// Forgets a cancelled finger before its id can start a new press in the same frame.
    pub(super) fn cancel(&mut self, contact_id: u64) {
        self.forget_finger(contact_id);
    }

    /// Forgets every finger and waiting tap without completing a gesture, as when gameplay loses
    /// input.
    pub(super) fn clear(&mut self) {
        self.gestures.clear();
        self.holds.clear();
        self.rays.clear();
        self.pending.clear();
    }

    /// Frames this finger's ray has been published at `position`; moving starts over.
    fn ray_frames(&self, contact_id: u64, position: [f32; 2]) -> u8 {
        self.rays
            .iter()
            .find(|ray| ray.contact_id == contact_id && ray.position == position)
            .map_or(0, |ray| ray.frames)
    }

    /// Counts a frame that published this finger's ray at `position`.
    fn note_ray(&mut self, contact_id: u64, position: [f32; 2]) {
        match self
            .rays
            .iter_mut()
            .find(|ray| ray.contact_id == contact_id)
        {
            Some(ray) if ray.position == position => {
                ray.frames = ray.frames.saturating_add(1).min(RAY_SETTLE_FRAMES);
            }
            Some(ray) => {
                ray.position = position;
                ray.frames = 1;
            }
            None => self.rays.push(FingerRay {
                contact_id,
                position,
                frames: 1,
            }),
        }
    }

    fn forget_finger(&mut self, contact_id: u64) {
        self.gestures.retain(|id| id != contact_id);
        self.holds.retain(|hold| hold.contact_id != contact_id);
        self.rays.retain(|ray| ray.contact_id != contact_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOUCH: TouchViewport = TouchViewport {
        mode: TouchControlMode::Touch,
        size: [1000.0, 500.0],
        scale: 1.,
        events: &[],
        world_lifts: &[],
    };
    const CLASSIC: TouchViewport = TouchViewport {
        mode: TouchControlMode::Classic,
        ..TOUCH
    };

    /// One position of the world finger, relative to a touchdown at the origin.
    const fn position(at: [f32; 2]) -> TouchInput {
        TouchInput {
            id: 4,
            phase: TouchPhase::Moved,
            position: bevy::prelude::Vec2::from_array(at),
            window: bevy::prelude::Entity::PLACEHOLDER,
            force: None,
        }
    }

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    fn finger(delta: [f32; 2]) -> TouchContact {
        TouchContact {
            contact_id: 4,
            activity_sequence: 0,
            position: [0.6, 0.4],
            delta,
            hit_id: Some(touch::LOOK_SURFACE),
        }
    }

    /// Runs one frame with the finger still down.
    fn down(
        world: &mut WorldTouches,
        delta: [f32; 2],
        at: u64,
        target: WorldTarget,
    ) -> (WorldFrame, TouchContact) {
        let mut held = [finger(delta)];
        let view = TouchViewport {
            events: &[
                position([0.; 2]),
                position(std::array::from_fn(|i| delta[i] * TOUCH.size[i])),
            ],
            ..TOUCH
        };
        let frame = world.apply(&mut held, &mut Vec::new(), ms(at), view, target, None);
        let [sample] = held;
        (frame, sample)
    }

    /// Runs one frame in which the finger lifts, returning the samples still routed.
    fn up(
        world: &mut WorldTouches,
        at: u64,
        target: WorldTarget,
    ) -> (WorldFrame, Vec<TouchContact>) {
        let mut lifted = vec![finger([0.0; 2])];
        let frame = world.apply(&mut [], &mut lifted, ms(at), TOUCH, target, None);
        (frame, lifted)
    }

    /// Publishes the finger's ray for long enough that the pick reflects it.
    fn settle(world: &mut WorldTouches, target: WorldTarget) {
        for frame in 0..u64::from(RAY_SETTLE_FRAMES) {
            down(world, [0.0; 2], frame, target);
        }
    }

    #[test]
    fn a_tap_attacks_an_actor_and_uses_anything_else() {
        for (target, action) in [
            (WorldTarget::Actor, touch::ATTACK),
            (WorldTarget::Block, touch::USE),
            (WorldTarget::Nothing, touch::USE),
        ] {
            let mut world = WorldTouches::default();
            settle(&mut world, target);
            let mut routed = vec![finger([0.0; 2])];
            let frame = world.apply(&mut [], &mut routed, ms(100), TOUCH, target, Some(FOOD));
            assert!(frame.food_hold.is_none());
            assert_eq!(frame.pressed, [action]);
            assert_eq!(frame.pulses[0].hit_id, Some(action));
            assert_eq!(frame.point, Some([0.6, 0.4]));
            assert!(routed.is_empty(), "the look sample never routes");
        }
    }

    /// Runs one frame with no finger on the world.
    fn idle(world: &mut WorldTouches, at: u64, target: WorldTarget) -> WorldFrame {
        world.apply(&mut [], &mut Vec::new(), ms(at), TOUCH, target, None)
    }

    /// A tap too short for the pick to see its ray keeps that ray aimed and acts on what the pick
    /// finds there, not on what the previous ray found.
    #[test]
    fn a_short_tap_waits_for_the_pick_to_reach_its_ray() {
        // Lifted in the frame it pressed.
        let mut world = WorldTouches::default();
        let (frame, _) = up(&mut world, 0, WorldTarget::Block);
        assert!(frame.pulses.is_empty());
        assert_eq!(frame.point, Some([0.6, 0.4]));
        let frame = idle(&mut world, 16, WorldTarget::Block);
        assert!(frame.pulses.is_empty());
        assert_eq!(frame.point, Some([0.6, 0.4]));
        let frame = idle(&mut world, 33, WorldTarget::Actor);
        assert_eq!(frame.pressed, [touch::ATTACK]);
        assert_eq!(frame.point, Some([0.6, 0.4]));
        assert_eq!(
            idle(&mut world, 50, WorldTarget::Actor),
            WorldFrame::default()
        );

        // Lifted one frame after it pressed.
        let mut world = WorldTouches::default();
        down(&mut world, [0.0; 2], 0, WorldTarget::Block);
        let (frame, _) = up(&mut world, 16, WorldTarget::Block);
        assert!(frame.pulses.is_empty());
        let frame = idle(&mut world, 33, WorldTarget::Actor);
        assert_eq!(frame.pressed, [touch::ATTACK]);
    }

    /// A waiting tap keeps the ray until it acts, so a new finger neither redirects it nor counts
    /// frames its own ray was not published.
    #[test]
    fn a_new_finger_does_not_redirect_a_waiting_tap() {
        let mut world = WorldTouches::default();
        up(&mut world, 0, WorldTarget::Block);
        let mut next = TouchContact {
            position: [0.1, 0.1],
            ..finger([0.0; 2])
        };
        for at in [16, 33] {
            let frame = world.apply(
                std::slice::from_mut(&mut next),
                &mut Vec::new(),
                ms(at),
                TOUCH,
                WorldTarget::Actor,
                None,
            );
            assert_eq!(frame.point, Some([0.6, 0.4]));
        }
        assert_eq!(world.ray_frames(4, [0.1, 0.1]), 0);
    }

    /// A tap's routed contact cannot collide with a new finger reusing its id, which would reject
    /// the whole device frame.
    #[test]
    fn a_tap_keeps_a_separate_contact_from_a_reused_id() {
        let mut world = WorldTouches::default();
        settle(&mut world, WorldTarget::Block);
        let mut held = [finger([0.0; 2])];
        let mut lifted = vec![finger([0.0; 2])];
        let frame = world.apply(
            &mut held,
            &mut lifted,
            ms(100),
            TOUCH,
            WorldTarget::Block,
            None,
        );
        assert_eq!(frame.pulses.len(), 1);
        assert_ne!(frame.pulses[0].contact_id, held[0].contact_id);
    }

    /// Cancellation ends a gesture even when its id presses again in the same frame.
    #[test]
    fn a_cancelled_finger_passes_nothing_to_its_reused_id() {
        // A hold's action does not carry over.
        let mut world = WorldTouches::default();
        settle(&mut world, WorldTarget::Block);
        down(&mut world, [0.0; 2], 400, WorldTarget::Block);
        world.cancel(4);
        let (frame, sample) = down(&mut world, [0.0; 2], 416, WorldTarget::Block);
        assert!(frame.pressed.is_empty());
        assert_eq!(sample.hit_id, Some(touch::LOOK_SURFACE));
        // Nor does a drag: the new touch can still tap.
        let mut world = WorldTouches::default();
        down(&mut world, [0.06, 0.0], 0, WorldTarget::Block);
        world.cancel(4);
        let (_, sample) = down(&mut world, [0.01, 0.0], 16, WorldTarget::Block);
        assert_eq!(sample.delta, [0.0; 2], "the new touch is not turning");
        down(&mut world, [0.0; 2], 33, WorldTarget::Block);
        let (frame, _) = up(&mut world, 50, WorldTarget::Block);
        assert_eq!(frame.pressed, [touch::USE]);
    }

    const FOOD: TouchFood = TouchFood { slot: 2, item: 47 };

    #[test]
    fn eating_stops_without_mining_until_a_fresh_hold_at_full_hunger() {
        for target in [WorldTarget::Block, WorldTarget::Nothing] {
            let mut world = WorldTouches::default();
            settle(&mut world, target);
            for at in [400, 450] {
                let mut held = [finger([0.0; 2])];
                let frame = world.apply(
                    &mut held,
                    &mut Vec::new(),
                    ms(at),
                    TOUCH,
                    target,
                    Some(FOOD),
                );
                assert_eq!(frame.food_hold, Some(FOOD));
                assert_eq!(
                    frame.pressed,
                    if at == 400 { vec![touch::USE] } else { vec![] }
                );
                assert_eq!(held[0].hit_id, Some(touch::USE));
            }

            // Once full, this finger cannot start a second action.
            let (frame, held) = down(&mut world, [0.0; 2], 500, target);
            assert!(frame.food_hold.is_none() && frame.pressed.is_empty());
            assert_eq!(held.hit_id, Some(touch::LOOK_SURFACE));
            let (released, _) = up(&mut world, 550, target);
            assert_eq!(released, WorldFrame::default());

            // A new hold with no eligible food uses the ordinary block or air action.
            down(&mut world, [0.0; 2], 600, target);
            down(&mut world, [0.0; 2], 616, target);
            let (frame, held) = down(&mut world, [0.0; 2], 1000, target);
            let action = if target == WorldTarget::Block {
                touch::ATTACK
            } else {
                touch::USE
            };
            assert!(frame.food_hold.is_none());
            assert_eq!(frame.pressed, [action]);
            assert_eq!(held.hit_id, Some(action));
        }
    }

    #[test]
    fn becoming_hungry_does_not_interrupt_mining_with_food() {
        let mut world = WorldTouches::default();
        settle(&mut world, WorldTarget::Block);
        let (start, _) = down(&mut world, [0.0; 2], 400, WorldTarget::Block);
        assert_eq!(start.pressed, [touch::ATTACK]);
        let mut held = [TouchContact {
            position: [0.62, 0.4],
            ..finger([0.02, 0.0])
        }];
        let frame = world.apply(
            &mut held,
            &mut Vec::new(),
            ms(416),
            TouchViewport {
                events: &[position([20., 0.])],
                ..TOUCH
            },
            WorldTarget::Block,
            Some(FOOD),
        );
        assert!(frame.food_hold.is_none() && frame.pressed.is_empty());
        assert_eq!(held[0].hit_id, Some(touch::ATTACK));
        assert_eq!(held[0].delta, [0.02, 0.0]);
    }

    #[test]
    fn changing_food_ends_eating_until_release() {
        for changed in [
            TouchFood { slot: 3, ..FOOD },
            TouchFood { item: 48, ..FOOD },
        ] {
            let mut world = WorldTouches::default();
            settle(&mut world, WorldTarget::Block);
            for (at, food) in [(400, FOOD), (416, changed), (432, FOOD)] {
                let mut held = [finger([0.0; 2])];
                let frame = world.apply(
                    &mut held,
                    &mut Vec::new(),
                    ms(at),
                    TOUCH,
                    WorldTarget::Block,
                    Some(food),
                );
                assert_eq!(frame.food_hold, (at == 400).then_some(FOOD));
                if at > 400 {
                    assert!(frame.pressed.is_empty());
                    assert_eq!(held[0].hit_id, Some(touch::LOOK_SURFACE));
                }
            }
        }
    }

    #[test]
    fn food_waits_for_the_finger_pick_and_interacts_with_an_animal_even_when_full() {
        for (initial, settled) in [(true, true), (false, false), (true, false), (false, true)] {
            let mut world = WorldTouches::default();
            down(&mut world, [0.0; 2], 0, WorldTarget::Block);
            let mut sample = finger([0.0; 2]);
            sample.position = [0.61, 0.4];
            for at in [400, 416, 432, 448] {
                let mut held = [sample.clone()];
                let food = (if at < 432 { initial } else { settled }).then_some(FOOD);
                let target = if at < 432 {
                    WorldTarget::Block
                } else {
                    WorldTarget::Actor
                };
                let frame = world.apply(&mut held, &mut Vec::new(), ms(at), TOUCH, target, food);
                assert_eq!(frame.point, Some(sample.position));
                assert!(frame.food_hold.is_none());
                assert_eq!(
                    frame.pressed,
                    if at == 432 { vec![touch::USE] } else { vec![] }
                );
                assert_eq!(
                    held[0].hit_id,
                    Some(if at < 432 {
                        touch::LOOK_SURFACE
                    } else {
                        touch::USE
                    })
                );
            }
        }
    }

    #[test]
    fn a_hold_breaks_a_block_and_interacts_with_anything_else() {
        for (target, action) in [
            (WorldTarget::Block, touch::ATTACK),
            (WorldTarget::Actor, touch::USE),
            (WorldTarget::Nothing, touch::USE),
        ] {
            let mut world = WorldTouches::default();
            settle(&mut world, target);
            let (frame, sample) = down(&mut world, [0.0; 2], 400, target);
            assert_eq!(frame.pressed, [action]);
            assert_eq!(sample.hit_id, Some(action));
            let (frame, sample) = down(&mut world, [0.0; 2], 500, target);
            assert!(frame.pressed.is_empty(), "a hold presses once");
            assert_eq!(sample.hit_id, Some(action));
            let (frame, routed) = up(&mut world, 900, target);
            assert_eq!(frame, WorldFrame::default());
            assert!(routed.is_empty());
        }
    }

    #[test]
    fn a_hold_keeps_its_action_when_the_target_changes() {
        let mut world = WorldTouches::default();
        settle(&mut world, WorldTarget::Block);
        down(&mut world, [0.0; 2], 400, WorldTarget::Block);
        let (_, sample) = down(&mut world, [0.0; 2], 500, WorldTarget::Nothing);
        assert_eq!(sample.hit_id, Some(touch::ATTACK));
    }

    /// `finger` at another position, as when it drifts without reaching the turn threshold.
    fn moved(position: [f32; 2]) -> TouchContact {
        TouchContact {
            position,
            ..finger([0.0; 2])
        }
    }

    /// A finger that drifts onto another target and lifts acts on where it ended, not on what the
    /// pick found where it had been resting.
    #[test]
    fn a_drifting_tap_settles_on_its_final_ray() {
        let mut world = WorldTouches::default();
        settle(&mut world, WorldTarget::Block);
        let end = [0.608, 0.4];
        let mut lifted = vec![moved(end)];
        let frame = world.apply(
            &mut [],
            &mut lifted,
            ms(100),
            TOUCH,
            WorldTarget::Block,
            None,
        );
        assert!(frame.pulses.is_empty(), "the old ray's target must not act");
        assert_eq!(frame.point, Some(end));
        idle(&mut world, 116, WorldTarget::Block);
        let frame = idle(&mut world, 133, WorldTarget::Actor);
        assert_eq!(frame.pressed, [touch::ATTACK]);
        assert_eq!(frame.point, Some(end));
    }

    /// A hold that starts while the finger drifts freezes its aim until the pick reaches that
    /// ray, then follows the finger again.
    #[test]
    fn a_drifting_hold_chooses_its_action_on_the_ray_it_started_on() {
        let mut world = WorldTouches::default();
        settle(&mut world, WorldTarget::Block);
        let start = [0.608, 0.4];
        let mut held = [moved(start)];
        let frame = world.apply(
            &mut held,
            &mut Vec::new(),
            ms(400),
            TOUCH,
            WorldTarget::Block,
            None,
        );
        assert!(
            frame.pressed.is_empty(),
            "the old ray's target must not act"
        );
        assert_eq!(frame.point, Some(start));
        let mut held = [moved([0.63, 0.4])];
        let frame = world.apply(
            &mut held,
            &mut Vec::new(),
            ms(416),
            TouchViewport {
                events: &[position([20., 0.])],
                ..TOUCH
            },
            WorldTarget::Block,
            None,
        );
        assert!(frame.pressed.is_empty());
        assert_eq!(
            frame.point,
            Some(start),
            "the aim stays on the starting ray"
        );
        let mut held = [moved([0.64, 0.4])];
        let frame = world.apply(
            &mut held,
            &mut Vec::new(),
            ms(433),
            TOUCH,
            WorldTarget::Actor,
            None,
        );
        assert_eq!(frame.pressed, [touch::USE]);
        assert_eq!(held[0].hit_id, Some(touch::USE));
        let mut held = [moved([0.645, 0.4])];
        let frame = world.apply(
            &mut held,
            &mut Vec::new(),
            ms(450),
            TOUCH,
            WorldTarget::Actor,
            None,
        );
        assert_eq!(
            frame.point,
            Some([0.645, 0.4]),
            "then it follows the finger"
        );
    }

    #[test]
    fn a_joystick_drag_crossing_ten_pixels_on_lift_routes_the_full_offset_without_tapping() {
        let mut world = WorldTouches::default();
        let (_, sample) = down(&mut world, [0.008, 0.0], 0, WorldTarget::Block);
        assert_eq!(sample.delta, [0.0; 2]);
        let mut lifted = vec![TouchContact {
            position: [0.604, 0.4],
            ..finger([0.004, 0.0])
        }];
        let frame = world.apply(
            &mut [],
            &mut lifted,
            ms(16),
            TouchViewport {
                events: &[position([12., 0.])],
                ..TOUCH
            },
            WorldTarget::Block,
            None,
        );
        assert_eq!(frame, WorldFrame::default());
        assert_eq!(lifted.len(), 1);
        assert_eq!(lifted[0].delta, [0.012, 0.0]);
    }

    #[test]
    fn classic_turns_while_holding_use_even_past_the_drag_threshold() {
        let mut world = WorldTouches::default();
        let mut sample = |at, delta| {
            let mut held = [finger(delta)];
            world.apply(
                &mut held,
                &mut Vec::new(),
                ms(at),
                CLASSIC,
                WorldTarget::Actor,
                None,
            );
            let [contact] = held;
            contact
        };
        assert_eq!(sample(0, [0.001, 0.]).delta, [0.001, 0.]);
        sample(16, [0.; 2]);
        for (at, delta) in [(400, [0., 0.002]), (416, [0.06, 0.]), (432, [0.001, 0.])] {
            let held = sample(at, delta);
            assert_eq!((held.hit_id, held.delta), (Some(touch::USE), delta));
        }
        let (frame, routed) = up(&mut world, 500, WorldTarget::Actor);
        assert_eq!(frame, WorldFrame::default());
        assert!(routed.is_empty());
    }

    #[test]
    fn a_joystick_mining_drag_keeps_attack_and_turns_with_the_full_displacement() {
        let mut world = WorldTouches::default();
        settle(&mut world, WorldTarget::Block);
        let (frame, sample) = down(&mut world, [0.; 2], 400, WorldTarget::Block);
        assert_eq!(frame.pressed, [touch::ATTACK]);
        assert_eq!(frame.point, Some([0.6, 0.4]));
        assert_eq!(sample.delta, [0.0; 2]);
        for (x, dx, look) in [(10., 0.01, 0.), (20., 0.01, 0.02), (19., -0.001, -0.001)] {
            let mut held = [TouchContact {
                position: [0.6 + x / TOUCH.size[0], 0.4],
                ..finger([dx, 0.])
            }];
            world.apply(
                &mut held,
                &mut Vec::new(),
                ms(416),
                TouchViewport {
                    events: &[position([x, 0.])],
                    ..TOUCH
                },
                WorldTarget::Nothing,
                None,
            );
            assert_eq!(held[0].hit_id, Some(touch::ATTACK));
            assert_eq!(held[0].delta, [look, 0.]);
        }
    }

    #[test]
    fn lifting_a_classic_mining_finger_routes_its_final_motion_as_look() {
        let mut world = WorldTouches::default();
        for at in [0, 16, 400] {
            world.apply(
                &mut [finger([0.; 2])],
                &mut Vec::new(),
                ms(at),
                CLASSIC,
                WorldTarget::Block,
                None,
            );
        }
        let mut lifted = vec![TouchContact {
            delta: [0.01, 0.0],
            ..moved([0.61, 0.4])
        }];
        let end = world.apply(
            &mut [],
            &mut lifted,
            ms(450),
            CLASSIC,
            WorldTarget::Block,
            None,
        );
        assert_eq!(end, WorldFrame::default());
        assert_eq!(lifted.len(), 1);
        assert_eq!(lifted[0].hit_id, Some(touch::LOOK_SURFACE));
        assert_eq!(lifted[0].delta, [0.01, 0.0]);
    }

    /// Classic measures vertical travel against screen width even though it turns immediately.
    #[test]
    fn vertical_travel_is_measured_in_screen_widths() {
        let mut world = WorldTouches::default();
        let mut lifted = vec![finger([0.0, 0.08])];
        let frame = world.apply(
            &mut [],
            &mut lifted,
            ms(0),
            CLASSIC,
            WorldTarget::Block,
            None,
        );
        assert_eq!(lifted[0].delta, [0.0, 0.08]);
        assert_eq!(frame.point, Some([0.6, 0.4]), "a tap still aims its ray");
    }

    #[test]
    fn a_cancelled_finger_is_forgotten() {
        let mut world = WorldTouches::default();
        down(&mut world, [0.0; 2], 0, WorldTarget::Block);
        idle(&mut world, 16, WorldTarget::Block);
        let (frame, _) = down(&mut world, [0.0; 2], 500, WorldTarget::Block);
        assert!(
            frame.pressed.is_empty(),
            "the reused id starts a new gesture"
        );
    }
}
