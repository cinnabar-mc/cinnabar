use super::mod_sprint_controls::Player;
use super::*;
use semantic_input::{
    Action, DeviceFrame, SemanticInputRouter, TouchBounds, TouchControlRegion, TouchControlState,
    touch,
};

const VIEWPORT: [f32; 2] = [1024.0, 512.0];
/// The packet's left-positive main vector, limited to unit length, then the raw and analogue one,
/// for a stick finger 60 degrees off forward. Walking stays below the sprint threshold.
const WALKING: [[f32; 2]; 2] = [[-0.840_997_04, 0.541_039_7], [-0.880_638, 0.566_541_97]];
const STEERED: [[f32; 2]; 2] = [[-0.656_344_95, 0.754_461], [-0.869_952_14, 1.0]];

/// A phone player whose fingers pass through capture, shaping, routing and movement each frame.
struct TouchPlayer {
    player: Player,
    fingers: TouchControlState,
    router: SemanticInputRouter,
    frames: u64,
    /// Both buttons toggle.
    toggles: bool,
}

impl TouchPlayer {
    /// Holds the stick 108 pixels right and 63 up of its centre.
    fn new() -> Self {
        let mut fingers = TouchControlState::default();
        let stick = TouchControlRegion {
            hit_id: touch::JOYSTICK,
            bounds: TouchBounds {
                min: [0.125, 0.25],
                max: [0.375, 0.75],
            },
            can_look: true,
        };
        assert!(fingers.begin(1, [0.25, 0.5], 1, Some(stick)));
        assert!(fingers.move_to(1, [0.25 + 108.0 / VIEWPORT[0], 0.5 - 63.0 / VIEWPORT[1]], 1));
        Self {
            player: Player::new(),
            fingers,
            router: SemanticInputRouter::default(),
            frames: 0,
            toggles: false,
        }
    }

    fn press_sprint(&mut self) {
        self.press(touch::SPRINT);
    }

    /// Presses a button with finger 2.
    fn press(&mut self, hit_id: u16) {
        let button = TouchControlRegion {
            hit_id,
            bounds: TouchBounds {
                min: [0.75, 0.25],
                max: [1.0, 0.75],
            },
            can_look: true,
        };
        assert!(self.fingers.begin(2, [0.8, 0.5], 1, Some(button)));
    }

    /// Runs one frame of one tick and returns its packet vectors, sprint-down flag and sprint.
    fn step(&mut self, always_sprint: bool) -> ([[f32; 2]; 2], bool, bool) {
        self.frames += 1;
        let sprint_steering = self.player.locals.touch_sprint_steering();
        let mut touches = self.fingers.sample();
        for contact in &mut touches {
            contact.activity_sequence = self.frames;
        }
        let touches = touches
            .into_iter()
            .map(|contact| self.fingers.shape_stick(contact, VIEWPORT, sprint_steering))
            .collect();
        self.router
            .route(DeviceFrame {
                touches,
                ..Default::default()
            })
            .unwrap();
        let snapshot = self.router.finalize().unwrap();
        let sprinting = self.player.step(super::super::PhysicsFrameInput {
            movement: snapshot.movement,
            raw_movement: snapshot.raw_movement,
            analogue_movement: snapshot.analogue_movement,
            movement_buttons: snapshot.movement_buttons,
            touch_steering: snapshot.touch_steering,
            input_authority_released: snapshot.authority_released,
            input_mode: PlayerInputMode::Touch,
            sneak: snapshot.phases[Action::Sneak as usize],
            toggle_sprint: self.toggles,
            toggle_sneak: self.toggles,
            always_sprint,
            ..super::speed_frame(snapshot.phases[Action::Sprint as usize])
        });
        let packet = &self
            .player
            .ticker
            .queues
            .outbox
            .back()
            .expect("the tick queued its input")
            .snapshot;
        assert_eq!(packet.raw_move_vector, packet.analogue_move_vector);
        (
            [packet.move_vector, packet.raw_move_vector],
            packet.flags.bits() & PlayerInputFlags::SPRINT_DOWN.bits() != 0,
            sprinting,
        )
    }
}

/// The sprint button turns a sideways drag into a sprint. The stick reads the button as the last
/// tick left it, so its steering starts and ends one tick after the sprint-down flag.
#[test]
fn the_sprint_button_steers_the_stick_one_tick_after_it_changes() {
    let mut phone = TouchPlayer::new();
    assert_eq!(phone.step(false), (WALKING, false, false));
    phone.press_sprint();
    assert_eq!(phone.step(false), (WALKING, true, false));
    for _ in 0..3 {
        assert_eq!(phone.step(false), (STEERED, true, true));
    }
    phone.fingers.release(2);
    assert_eq!(phone.step(false), (STEERED, false, false));
    assert_eq!(phone.step(false), (WALKING, false, false));
}

/// Always Sprint steers on the same tick as the sprint button, even when both are on.
#[test]
fn always_sprint_steers_the_stick_with_or_without_the_button() {
    for hold_button in [false, true] {
        let mut phone = TouchPlayer::new();
        if hold_button {
            phone.press_sprint();
        }
        assert_eq!(phone.step(true), (WALKING, true, false));
        for _ in 0..3 {
            assert_eq!(phone.step(true), (STEERED, true, true));
        }
        if hold_button {
            phone.fingers.release(2);
        }
        assert_eq!(phone.step(false), (STEERED, false, false));
        assert_eq!(phone.step(false), (WALKING, false, false));
    }
}

#[test]
fn always_sprint_leaves_a_purely_sideways_drag_sideways() {
    let mut phone = TouchPlayer::new();
    phone.step(true);
    assert!(phone.fingers.move_to(1, [0.375, 0.5], 2));
    assert_eq!(phone.step(true), ([[-1.0, 0.0]; 2], true, false));
}

#[test]
fn always_sprint_keeps_the_analogue_response_of_a_light_backward_drag() {
    const BACKWARD: [[f32; 2]; 2] = [[0.0, -0.306_796_13]; 2];

    let mut phone = TouchPlayer::new();
    assert!(
        phone
            .fingers
            .move_to(1, [0.25, 0.5 + 26.0 / VIEWPORT[1]], 2)
    );
    assert_eq!(phone.step(false), (BACKWARD, false, false));
    assert_eq!(phone.step(true), (BACKWARD, true, false));
    assert_eq!(phone.step(true), (BACKWARD, true, false));
    assert_eq!(phone.step(false), (BACKWARD, false, false));

    phone.press_sprint();
    assert_eq!(phone.step(false), (BACKWARD, true, false));
    assert_eq!(phone.step(false), ([[0.0, -1.0]; 2], true, false));
}

/// A phone player who toggled sprint and crouch while dragging the stick.
fn toggled() -> TouchPlayer {
    let mut phone = TouchPlayer::new();
    phone.toggles = true;
    for button in [touch::SPRINT, touch::SNEAK] {
        phone.press(button);
        phone.step(false);
        phone.fingers.release(2);
        phone.step(false);
    }
    assert_eq!(phone.player.locals.latched_buttons(), (true, true));
    phone
}

/// Crossing the stick's dead zone keeps the sprint toggle; lifting the finger ends it. Crouch
/// keeps its toggle.
#[test]
fn lifting_the_stick_finger_ends_only_the_sprint_toggle() {
    let mut phone = toggled();
    assert!(phone.fingers.move_to(1, [0.25, 0.5], 2));
    let (vectors, sprint_down, _) = phone.step(false);
    assert_eq!(vectors, [[0.0; 2]; 2]);
    assert!(sprint_down, "the finger still rests on the stick");
    phone.fingers.release(1);
    assert!(!phone.step(false).1);
    assert_eq!(phone.player.locals.latched_buttons(), (false, true));
}

/// A screen that takes the input ends the sprint toggle and keeps the crouch one.
#[test]
fn opening_a_screen_ends_only_the_sprint_toggle() {
    let mut phone = toggled();
    phone
        .router
        .set_context(semantic_input::InputContext::UiFocused);
    phone.fingers.clear();
    assert!(!phone.step(false).1);
    assert_eq!(phone.player.locals.latched_buttons(), (false, true));
}
