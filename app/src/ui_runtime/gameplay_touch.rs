//! Gameplay touch controls: each finger keeps the control it pressed until it lifts.

use std::time::Duration;

use bevy::{
    ecs::{
        message::{MessageCursor, Messages},
        system::SystemParam,
    },
    input::touch::{TouchInput, TouchPhase, Touches},
    prelude::{Local, Query, Real, Res, ResMut, Time, With},
    window::{PrimaryWindow, Window},
};
use semantic_input::{TouchContact, TouchControlRegion, TouchControlState, touch};

use crate::{
    camera::freeform_pick::FreeformPickPoint,
    semantic_controls::{SemanticTouchTargets, TouchFood},
};
use client_shell::{
    menu::MenuRuntime,
    ui_resources::{UiPresentationResource, UiRuntimeResource},
};
use ui_screens::hud::HudTouchPhase;

pub(crate) mod world_gestures;
use world_gestures::{WorldTarget, WorldTouches};

/// Look strength per viewport fraction dragged, wider across for a landscape screen.
/// Provisional until measured against the native touch look curve.
const LOOK_GAIN: [f32; 2] = [4.0, 2.0];

/// One frame of touch events applied to the captured fingers.
#[derive(Debug, Default, PartialEq)]
struct TouchFrame {
    /// Lifted contacts' last samples, one per id.
    lifted: Vec<TouchContact>,
    /// Controls a finger newly pressed, even if it lifted again in the same frame.
    pressed: Vec<u16>,
    /// Mod buttons whose finger lifted inside them, in completion order.
    mod_taps: Vec<u16>,
    /// Fingers cancelled this frame, whose ids may already carry a new press.
    cancelled: Vec<u64>,
}

/// Dropdown choices retain their contact for pressed feedback until a completed tap.
fn utility_choice(hit_id: u16) -> bool {
    matches!(
        hit_id,
        touch::EMOTE | touch::DEBUG_OVERLAY | touch::PLAYER_LIST
    )
}

/// Controls that hold their finger without reaching the gameplay router: dropdown choices and mod
/// buttons, which complete on release, and HUD areas.
fn bypasses_router(hit_id: u16) -> bool {
    utility_choice(hit_id) || touch::mod_button_slot(hit_id).is_some() || hit_id == touch::HUD_AREA
}

/// The HUD's name for a finger's `phase`.
fn hud_phase(phase: TouchPhase) -> HudTouchPhase {
    match phase {
        TouchPhase::Started => HudTouchPhase::Down,
        TouchPhase::Moved => HudTouchPhase::Move,
        TouchPhase::Ended => HudTouchPhase::Up,
        TouchPhase::Canceled => HudTouchPhase::Cancel,
    }
}

/// Cancels fingers held on mod buttons, so a lift after the buttons change cannot complete a
/// tap on a different button.
fn cancel_mod_button_contacts(state: &mut TouchControlState) {
    state.release_controls(|id| touch::mod_button_slot(id).is_some());
}

/// Applies touch events in arrival order, so an id Android reuses after a lift starts a fresh
/// contact. A press on a screen-opening control stops and returns that control.
fn apply_touch_events(
    state: &mut TouchControlState,
    events: impl IntoIterator<Item = (u64, TouchPhase, [f32; 2])>,
    region: impl Fn([f32; 2]) -> Option<TouchControlRegion>,
) -> Result<TouchFrame, u16> {
    let mut frame = TouchFrame::default();
    for (id, phase, position) in events {
        match phase {
            TouchPhase::Started => {
                let region = region(position);
                if let Some(hit_id) = region.map(|region| region.hit_id).filter(|hit_id| {
                    matches!(
                        *hit_id,
                        touch::INVENTORY
                            | touch::MENU
                            | touch::CHAT
                            | touch::UTILITIES
                            | touch::DISMISS_UTILITIES
                    )
                }) {
                    return Err(hit_id);
                }
                if state.begin(id, position, 0, region)
                    && let Some(region) = region
                    && !bypasses_router(region.hit_id)
                    && !TouchControlState::follows_finger(region.hit_id)
                {
                    frame.pressed.push(region.hit_id);
                }
            }
            TouchPhase::Moved => {
                state.move_to(id, position, 0);
            }
            TouchPhase::Ended => {
                state.move_to(id, position, 0);
                if let Some(sample) = state.end(id) {
                    if let Some(hit_id) = sample.hit_id.filter(|id| utility_choice(*id)) {
                        if region(position).map(|hit| hit.hit_id) == Some(hit_id) {
                            return Err(hit_id);
                        }
                        continue;
                    }
                    if let Some(hit_id) = sample
                        .hit_id
                        .filter(|id| touch::mod_button_slot(*id).is_some())
                    {
                        if region(position).map(|hit| hit.hit_id) == Some(hit_id) {
                            frame.mod_taps.push(hit_id);
                        }
                        continue;
                    }
                    if sample.hit_id == Some(touch::HUD_AREA) {
                        continue;
                    }
                    // A reused id may lift twice in one frame; a frame carries each id once.
                    frame
                        .lifted
                        .retain(|earlier: &TouchContact| earlier.contact_id != id);
                    frame.lifted.push(sample);
                }
            }
            TouchPhase::Canceled => {
                state.release(id);
                frame.cancelled.push(id);
            }
        }
    }
    frame.pressed.extend(state.follow_fingers());
    Ok(frame)
}

/// Return the selected food only when a world touch can start eating it.
fn edible_food(
    held: &[TouchContact],
    player: &client_state::PlayerRuntime,
    stream: &chunk_pipeline::WorldStream,
) -> Option<TouchFood> {
    if !held
        .iter()
        .any(|sample| sample.hit_id == Some(touch::LOOK_SURFACE))
    {
        return None;
    }
    let item = player.selected_stack()?.network_id;
    let profile = stream.authority().item_use_profile(item);
    if profile.consumption != assets::item_use::ItemConsumption::Eat {
        return None;
    }
    let creative = player.facts.player_game_mode() == Some(protocol::PlayerGameMode::Creative);
    if !creative
        && !gameplay::item_use::selection::needs_met(
            player,
            stream.authority(),
            profile.requirement,
        )
    {
        return None;
    }
    Some(TouchFood {
        slot: player.selected_hotbar_slot()?,
        item,
    })
}

fn scale_touch_look(sample: TouchContact) -> TouchContact {
    if sample.hit_id.is_some_and(touch::is_look_source) {
        TouchContact {
            delta: [
                sample.delta[0] * LOOK_GAIN[0],
                sample.delta[1] * LOOK_GAIN[1],
            ],
            ..sample
        }
    } else {
        sample
    }
}

/// What world touches read and publish.
#[derive(SystemParam)]
pub(crate) struct WorldTouchContext<'w, 's> {
    touches: Local<'s, WorldTouches>,
    melee: Option<Res<'w, crate::melee::MeleeTarget>>,
    time: Option<Res<'w, Time<Real>>>,
    point: Option<ResMut<'w, FreeformPickPoint>>,
}

impl WorldTouchContext<'_, '_> {
    /// Forgets the world fingers and their pick when gameplay loses input.
    fn forget(&mut self) {
        self.touches.clear();
        self.publish_point(None);
    }

    fn publish_point(&mut self, point: Option<[f32; 2]>) {
        if let Some(published) = self.point.as_mut() {
            published.0 = point;
        }
    }

    /// What the previous frame's ray found, which a finger still on it points at.
    fn target(&self) -> WorldTarget {
        use gameplay::melee::Crosshair;
        match self.melee.as_ref().and_then(|melee| melee.crosshair) {
            Some(Crosshair::Actor(_)) => WorldTarget::Actor,
            Some(Crosshair::Block) => WorldTarget::Block,
            Some(Crosshair::Miss) | None => WorldTarget::Nothing,
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "UI, menu and player authority are borrowed separately."
)]
pub(crate) fn drive_gameplay_touch_targets(
    mut touches: ResMut<Touches>,
    touch_input: Option<Res<Messages<TouchInput>>>,
    claimed: Option<Res<super::touch_pointer::UiTouchStarts>>,
    mut touch_cursor: Local<MessageCursor<TouchInput>>,
    mut ui: ResMut<UiRuntimeResource>,
    mut targets: ResMut<SemanticTouchTargets>,
    player: Option<ResMut<client_state::PlayerRuntime>>,
    mut menu: Option<ResMut<MenuRuntime>>,
    presentation: Option<ResMut<UiPresentationResource>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut state: Local<TouchControlState>,
    mut mod_button_epoch: Local<u64>,
    world: Option<Res<session_world::ClientWorld>>,
    locomotion: Option<Res<client_interaction::movement::LocomotionState>>,
    mut world_touches: WorldTouchContext,
) {
    targets.release_all();
    // Every event is consumed each frame, so none replays once gameplay regains input.
    let events: Vec<_> = touch_input
        .as_deref()
        .map(|messages| touch_cursor.read(messages).cloned().collect())
        .unwrap_or_default();
    let Some(mut presentation) = presentation.filter(|view| view.touch_controls_enabled()) else {
        state.clear();
        world_touches.forget();
        return;
    };
    let gameplay = match (player.as_deref(), windows.single()) {
        (Some(player), Ok(window)) => (window.focused
            && !ui.ui_focused(player)
            && !menu.as_deref().is_some_and(MenuRuntime::is_visible))
        .then_some(window),
        _ => None,
    };
    let (Some(window), Some(mut player)) = (gameplay, player) else {
        state.clear();
        world_touches.forget();
        client_shell::ui_resources::update(&mut presentation, |presentation| {
            presentation.set_touch_contacts(Vec::new())
                | presentation.cancel_hud_touch()
                | presentation.close_touch_utilities()
        });
        return;
    };
    // Panels and modals over the world own touches, so mod buttons beneath them never fire.
    let mod_buttons_covered = client_shell::screen_policy::absorbs_input(
        &player,
        Some(&ui),
        menu.as_deref(),
        Some(&presentation),
    );
    if *mod_button_epoch != presentation.mod_touch_epoch() {
        *mod_button_epoch = presentation.mod_touch_epoch();
        cancel_mod_button_contacts(&mut state);
    }
    if presentation.touch_controls_hidden() {
        state.release_controls(|id| presentation.touch_control_hidden(id));
    }
    let size = [window.width().max(1.0), window.height().max(1.0)];
    let events: Vec<_> = events
        .iter()
        .filter(|event| {
            event.phase != TouchPhase::Started
                || !claimed
                    .as_ref()
                    .is_some_and(|claimed| claimed.0.contains(&event.id))
        })
        .map(|event| {
            let position = [
                (event.position.x / size[0]).clamp(0.0, 1.0),
                (event.position.y / size[1]).clamp(0.0, 1.0),
            ];
            (event.id, event.phase, position)
        })
        .collect();
    let now = world_touches
        .time
        .as_ref()
        .map_or(Duration::ZERO, |time| time.elapsed());
    client_shell::ui_resources::update(&mut presentation, |presentation| {
        if mod_buttons_covered {
            return presentation.cancel_hud_touch();
        }
        events.iter().fold(false, |changed, &(id, phase, at)| {
            presentation.touch_hud(id, hud_phase(phase), at, size, now.as_secs_f64()) | changed
        })
    });
    let TouchFrame {
        mut lifted,
        pressed,
        mod_taps,
        cancelled,
    } = match apply_touch_events(&mut state, events, |position| {
        // Hiding takes effect before the next paint retires the controls' regions.
        presentation
            .gameplay_touch_region(position, size)
            .filter(|region| !presentation.touch_control_hidden(region.hit_id))
    }) {
        Ok(frame) => frame,
        Err(hit_id) => {
            match hit_id {
                touch::INVENTORY => {
                    let authority = world
                        .as_deref()
                        .and_then(|world| world.stream())
                        .map(|stream| stream.authority());
                    let _ = ui
                        .toggle_inventory(&mut player, authority.map(|world| world.inventory_ui()));
                }
                touch::CHAT => {
                    ui.open_chat(&mut player);
                }
                touch::UTILITIES => presentation.toggle_touch_utilities(),
                touch::DEBUG_OVERLAY => {
                    presentation.request_touch_debug_toggle();
                    presentation.close_touch_utilities();
                }
                touch::PLAYER_LIST => {
                    ui.toggle_touch_player_list();
                    presentation.close_touch_utilities();
                }
                touch::DISMISS_UTILITIES => {
                    presentation.close_touch_utilities();
                }
                touch::EMOTE => {
                    ui.emotes_mut().open();
                    presentation.close_touch_utilities();
                }
                _ => {
                    if let Some(menu) = menu.as_mut() {
                        menu.open_pause();
                    }
                }
            }
            // The opened screen must not read this frame's presses as its own taps.
            let started: Vec<_> = touches
                .iter_just_pressed()
                .map(|touch| touch.id())
                .collect();
            for id in started {
                touches.clear_just_pressed(id);
            }
            state.clear();
            world_touches.forget();
            presentation.set_touch_contacts(Vec::new());
            presentation.cancel_hud_touch();
            return;
        }
    };
    for hit_id in pressed {
        targets.press(hit_id);
    }
    if mod_buttons_covered {
        cancel_mod_button_contacts(&mut state);
    } else {
        for hit_id in mod_taps {
            presentation.complete_mod_touch_tap(hit_id);
        }
    }
    let mut held = state.sample();
    if presentation.touch_control_mode().interacts_by_touch() {
        let target = world_touches.target();
        for id in cancelled {
            world_touches.touches.cancel(id);
        }
        let food = world
            .as_deref()
            .and_then(|world| edible_food(&held, &player, world.stream()?));
        let frame = world_touches
            .touches
            .apply(&mut held, &mut lifted, now, size, target, food);
        targets.food_hold = frame.food_hold;
        for hit_id in frame.pressed {
            targets.press(hit_id);
        }
        for pulse in frame.pulses {
            targets.pulse(pulse);
        }
        world_touches.publish_point(frame.point);
    } else {
        world_touches.forget();
    }
    // Fingers that rest keep the presentation unchanged, so publication may repeat the last frame.
    client_shell::ui_resources::update(&mut presentation, |presentation| {
        presentation.set_touch_contacts(held.clone())
    });
    // The knob draws the finger's own offset; only the routed sample carries its movement.
    let viewport = [window.physical_width(), window.physical_height()].map(|side| side as f32);
    let sprint_button = locomotion.is_some_and(|state| state.sprint_button_down());
    let routed = |sample| state.shape_stick(scale_touch_look(sample), viewport, sprint_button);
    for sample in held
        .iter()
        .filter(|sample| !sample.hit_id.is_some_and(bypasses_router))
        .cloned()
        .map(routed)
    {
        targets.set_sample(&sample);
    }
    // A lifted contact whose id already carries a new press routes as that press instead.
    for sample in lifted.into_iter().map(routed) {
        if !held
            .iter()
            .any(|other| other.contact_id == sample.contact_id)
        {
            targets.pulse(sample);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use semantic_input::TouchBounds;

    fn stick(_: [f32; 2]) -> Option<TouchControlRegion> {
        Some(TouchControlRegion {
            hit_id: touch::JOYSTICK,
            bounds: TouchBounds {
                min: [0.0; 2],
                max: [1.0; 2],
            },
            can_look: true,
        })
    }

    #[test]
    fn lifted_idle_look_finger_leaves_the_first_button_drag_delta_intact() {
        use semantic_input::{DeviceFrame, SemanticInputRouter};

        let bounds = TouchBounds {
            min: [0.0; 2],
            max: [1.0; 2],
        };
        let mut state = TouchControlState::default();
        assert!(state.begin(
            1,
            [0.2, 0.8],
            1,
            Some(TouchControlRegion {
                hit_id: touch::ATTACK,
                bounds,
                can_look: true,
            })
        ));
        assert!(state.begin(
            2,
            [0.6, 0.4],
            2,
            Some(TouchControlRegion {
                hit_id: touch::LOOK_SURFACE,
                bounds,
                can_look: true,
            })
        ));
        let lifted = state.end(2).unwrap();
        assert!(state.move_to(1, [0.3, 0.8], 3));
        assert_eq!(state.follow_fingers(), [touch::ATTACK]);

        let mut targets = SemanticTouchTargets::default();
        targets.pulse(scale_touch_look(lifted));
        let mut touches: Vec<_> = state.sample().into_iter().map(scale_touch_look).collect();
        touches.extend(targets.take_pulses());
        let mut router = SemanticInputRouter::default();
        router
            .route(DeviceFrame {
                touches,
                ..Default::default()
            })
            .unwrap();
        assert!(router.finalize().unwrap().look_delta[0] > 0.0);
    }

    /// A cancellation is reported even when the id presses again in the same frame.
    #[test]
    fn a_cancelled_id_that_presses_again_is_reported() {
        let mut state = TouchControlState::default();
        let at = [0.5, 0.5];
        apply_touch_events(&mut state, [(3, TouchPhase::Started, at)], stick).unwrap();
        let frame = apply_touch_events(
            &mut state,
            [(3, TouchPhase::Canceled, at), (3, TouchPhase::Started, at)],
            stick,
        )
        .unwrap();
        assert_eq!(frame.cancelled, [3]);
        assert_eq!(state.sample().len(), 1);
    }

    /// Android may end a finger and reuse its id for a new press before the next update.
    #[test]
    fn a_reused_touch_id_keeps_its_new_contact() {
        let mut state = TouchControlState::default();
        let at = [0.5, 0.5];
        apply_touch_events(&mut state, [(3, TouchPhase::Started, at)], stick).unwrap();
        let lifted = apply_touch_events(
            &mut state,
            [(3, TouchPhase::Ended, at), (3, TouchPhase::Started, at)],
            stick,
        )
        .unwrap()
        .lifted;
        assert_eq!(lifted.len(), 1);
        let held = state.sample();
        assert_eq!(held.len(), 1);
        assert_eq!(
            (held[0].contact_id, held[0].hit_id),
            (3, Some(touch::JOYSTICK))
        );
    }

    /// A reused id that lifts twice in one frame yields one sample, so the routed frame stays
    /// valid and other fingers keep moving the player.
    #[test]
    fn a_reused_id_lifting_twice_still_routes_other_fingers() {
        use semantic_input::{DeviceFrame, SemanticInputRouter};

        let controls = |position: [f32; 2]| {
            let (hit_id, min, max) = if position[0] < 0.5 {
                (touch::JOYSTICK, [0.0, 0.0], [0.5, 1.0])
            } else {
                (touch::JUMP, [0.5, 0.0], [1.0, 1.0])
            };
            Some(TouchControlRegion {
                hit_id,
                bounds: TouchBounds { min, max },
                can_look: true,
            })
        };
        let jump = [0.75, 0.5];
        let mut state = TouchControlState::default();
        apply_touch_events(
            &mut state,
            [
                (9, TouchPhase::Started, [0.25, 0.5]),
                (3, TouchPhase::Started, jump),
            ],
            controls,
        )
        .unwrap();
        let lifted = apply_touch_events(
            &mut state,
            [
                (3, TouchPhase::Ended, jump),
                (3, TouchPhase::Started, jump),
                (3, TouchPhase::Ended, jump),
                (9, TouchPhase::Moved, [0.25, 0.0]),
            ],
            controls,
        )
        .unwrap()
        .lifted;
        assert_eq!(lifted.len(), 1);
        let mut touches = state.sample();
        touches.extend(lifted);
        // Production stamps activity before routing; the router rejects sequence zero.
        for (sequence, touch) in touches.iter_mut().enumerate() {
            touch.activity_sequence = sequence as u64 + 1;
        }
        let mut router = SemanticInputRouter::default();
        router
            .route(DeviceFrame {
                touches,
                ..DeviceFrame::default()
            })
            .unwrap();
        assert!(router.finalize().unwrap().movement[1] > 0.0);
    }

    /// A Use tap that starts and lifts within one frame still reports its press, which opens a
    /// held book.
    #[test]
    fn a_tap_within_one_frame_reports_its_press() {
        let mut state = TouchControlState::default();
        let use_button = |_| {
            Some(TouchControlRegion {
                hit_id: touch::USE,
                bounds: TouchBounds {
                    min: [0.0; 2],
                    max: [1.0; 2],
                },
                can_look: true,
            })
        };
        let frame = apply_touch_events(
            &mut state,
            [
                (4, TouchPhase::Started, [0.5; 2]),
                (4, TouchPhase::Ended, [0.5; 2]),
            ],
            use_button,
        )
        .unwrap();
        assert_eq!(frame.pressed, [touch::USE]);
        assert_eq!(frame.lifted.len(), 1);
        let mut targets = SemanticTouchTargets::default();
        targets.press(touch::USE);
        assert!(targets.pressed(touch::USE) && !targets.pressed(touch::ATTACK));
        targets.release_all();
        assert!(!targets.pressed(touch::USE));
    }

    /// Screen-opening touches stop processing before a later contact can drive gameplay.
    #[test]
    fn screen_controls_open_instead_of_capturing() {
        for hit_id in [
            touch::MENU,
            touch::INVENTORY,
            touch::CHAT,
            touch::UTILITIES,
            touch::DISMISS_UTILITIES,
        ] {
            let mut state = TouchControlState::default();
            let screen = |_| {
                Some(TouchControlRegion {
                    hit_id,
                    bounds: TouchBounds {
                        min: [0.0; 2],
                        max: [1.0; 2],
                    },
                    can_look: true,
                })
            };
            assert_eq!(
                apply_touch_events(
                    &mut state,
                    [
                        (1, TouchPhase::Started, [0.5; 2]),
                        (2, TouchPhase::Started, [0.8; 2]),
                    ],
                    screen
                ),
                Err(hit_id)
            );
            assert!(state.sample().is_empty());
        }
    }

    #[test]
    fn utility_choices_hold_until_release_and_cancel_outside_or_on_focus_loss() {
        for hit_id in [touch::EMOTE, touch::DEBUG_OVERLAY, touch::PLAYER_LIST] {
            let region = |position: [f32; 2]| {
                (position[0] < 0.5).then_some(TouchControlRegion {
                    hit_id,
                    bounds: TouchBounds {
                        min: [0.; 2],
                        max: [0.5, 1.],
                    },
                    can_look: true,
                })
            };
            let mut state = TouchControlState::default();
            let at = [0.25, 0.5];
            let frame =
                apply_touch_events(&mut state, [(1, TouchPhase::Started, at)], region).unwrap();
            assert!(frame.pressed.is_empty());
            assert_eq!(state.sample()[0].hit_id, Some(hit_id));
            assert_eq!(
                apply_touch_events(&mut state, [(1, TouchPhase::Ended, at)], region),
                Err(hit_id)
            );
            assert!(
                apply_touch_events(&mut state, [(1, TouchPhase::Ended, at)], region)
                    .unwrap()
                    .lifted
                    .is_empty()
            );
            for phase in [TouchPhase::Ended, TouchPhase::Canceled] {
                apply_touch_events(&mut state, [(1, TouchPhase::Started, at)], region).unwrap();
                assert!(
                    apply_touch_events(&mut state, [(1, phase, [0.75, 0.5])], region)
                        .unwrap()
                        .lifted
                        .is_empty()
                );
                assert!(state.sample().is_empty());
            }
            apply_touch_events(&mut state, [(1, TouchPhase::Started, at)], region).unwrap();
            state.clear();
            assert!(
                apply_touch_events(&mut state, [(1, TouchPhase::Ended, at)], region)
                    .unwrap()
                    .lifted
                    .is_empty()
            );
        }
    }

    /// A mod button completes on release inside it without interrupting other fingers, and
    /// never becomes a gameplay press.
    #[test]
    fn mod_buttons_tap_on_release_inside_and_keep_other_fingers() {
        let button = touch::mod_button(0).unwrap();
        let controls = |position: [f32; 2]| {
            let (hit_id, min, max) = if position[0] < 0.5 {
                (touch::JOYSTICK, [0.0, 0.0], [0.5, 1.0])
            } else if position[1] < 0.5 {
                (button, [0.5, 0.0], [1.0, 0.5])
            } else {
                return None;
            };
            Some(TouchControlRegion {
                hit_id,
                bounds: TouchBounds { min, max },
                can_look: true,
            })
        };
        let stick = [0.25, 0.5];
        let inside = [0.75, 0.25];
        let mut state = TouchControlState::default();
        let frame = apply_touch_events(
            &mut state,
            [
                (1, TouchPhase::Started, stick),
                (2, TouchPhase::Started, inside),
            ],
            controls,
        )
        .unwrap();
        // The stick is a gameplay press; the mod button is not.
        assert_eq!(frame.pressed, [touch::JOYSTICK]);
        assert!(frame.mod_taps.is_empty());
        assert!(state.sample().iter().any(|c| c.hit_id == Some(button)));
        let frame =
            apply_touch_events(&mut state, [(2, TouchPhase::Ended, inside)], controls).unwrap();
        assert_eq!(frame.mod_taps, [button]);
        assert!(frame.lifted.is_empty());
        assert_eq!(state.sample().len(), 1);
        assert_eq!(state.sample()[0].hit_id, Some(touch::JOYSTICK));

        apply_touch_events(&mut state, [(3, TouchPhase::Started, inside)], controls).unwrap();
        let outside =
            apply_touch_events(&mut state, [(3, TouchPhase::Ended, [0.75, 0.75])], controls)
                .unwrap();
        assert!(outside.mod_taps.is_empty() && outside.lifted.is_empty());
    }

    /// Releasing over a mod button cannot transfer a gesture from its original control.
    #[test]
    fn mod_buttons_do_not_take_touches_started_elsewhere() {
        let button = touch::mod_button(0).unwrap();
        let other = touch::mod_button(1).unwrap();
        let controls = |position: [f32; 2]| {
            let (hit_id, min, max) = if position[0] < 0.25 {
                (touch::JOYSTICK, [0., 0.], [0.25, 1.])
            } else if position[0] < 0.5 {
                (other, [0.25, 0.], [0.5, 1.])
            } else if position[0] < 0.75 {
                return None;
            } else {
                (button, [0.75, 0.], [1., 1.])
            };
            Some(TouchControlRegion {
                hit_id,
                bounds: TouchBounds { min, max },
                can_look: true,
            })
        };
        for start in [[0.125, 0.5], [0.375, 0.5], [0.625, 0.5]] {
            let mut state = TouchControlState::default();
            apply_touch_events(&mut state, [(1, TouchPhase::Started, start)], controls).unwrap();
            let frame = apply_touch_events(
                &mut state,
                [
                    (1, TouchPhase::Moved, [0.875, 0.5]),
                    (1, TouchPhase::Ended, [0.875, 0.5]),
                ],
                controls,
            )
            .unwrap();
            assert!(frame.mod_taps.is_empty());
        }
    }

    /// A finger held on a mod button is cancelled when the buttons change, while other fingers
    /// keep their controls.
    #[test]
    fn changed_mod_buttons_cancel_their_held_fingers() {
        let button = touch::mod_button(0).unwrap();
        let controls = |position: [f32; 2]| {
            let (hit_id, min, max) = if position[0] < 0.5 {
                (touch::JOYSTICK, [0.0, 0.0], [0.5, 1.0])
            } else {
                (button, [0.5, 0.0], [1.0, 1.0])
            };
            Some(TouchControlRegion {
                hit_id,
                bounds: TouchBounds { min, max },
                can_look: true,
            })
        };
        let inside = [0.75, 0.5];
        let mut state = TouchControlState::default();
        apply_touch_events(
            &mut state,
            [
                (1, TouchPhase::Started, [0.25, 0.5]),
                (2, TouchPhase::Started, inside),
            ],
            controls,
        )
        .unwrap();
        cancel_mod_button_contacts(&mut state);
        let held = state.sample();
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].hit_id, Some(touch::JOYSTICK));
        let lifted =
            apply_touch_events(&mut state, [(2, TouchPhase::Ended, inside)], controls).unwrap();
        assert!(lifted.mod_taps.is_empty());
    }

    /// One finger tapping Attack and then Use within a frame clicks both, though the platform
    /// gives both touches the same id.
    #[test]
    fn one_reused_id_taps_attack_and_use_in_a_frame() {
        let controls = |position: [f32; 2]| {
            let hit_id = if position[0] < 0.5 {
                touch::ATTACK
            } else {
                touch::USE
            };
            stick(position).map(|region| TouchControlRegion { hit_id, ..region })
        };
        let mut state = TouchControlState::default();
        let tap = |at| [(3, TouchPhase::Started, at), (3, TouchPhase::Ended, at)];
        let events = tap([0.2, 0.5]).into_iter().chain(tap([0.8, 0.5]));
        let frame = apply_touch_events(&mut state, events, controls).unwrap();
        assert_eq!(frame.pressed, [touch::ATTACK, touch::USE]);
        let hits: Vec<_> = frame.lifted.iter().map(|sample| sample.hit_id).collect();
        assert_eq!(hits, [Some(touch::ATTACK), Some(touch::USE)]);
        assert_ne!(frame.lifted[0].contact_id, frame.lifted[1].contact_id);
    }

    /// A second thumb that lands before the first lifts still clicks once the button has come up.
    #[test]
    fn overlapping_thumbs_each_click_the_attack_button() {
        use semantic_input::{Action, DeviceFrame, SemanticInputRouter};

        let at = [0.5, 0.5];
        let attack = |position| {
            stick(position).map(|region| TouchControlRegion {
                hit_id: touch::ATTACK,
                ..region
            })
        };
        let mut state = TouchControlState::default();
        let mut router = SemanticInputRouter::default();
        let mut clicks = Vec::new();
        let mut sequence = 0;
        for events in [
            vec![(1, TouchPhase::Started, at)],
            vec![(2, TouchPhase::Started, at)],
            vec![(1, TouchPhase::Ended, at)],
            vec![],
            vec![(1, TouchPhase::Started, at)],
            vec![(2, TouchPhase::Ended, at)],
            vec![],
        ] {
            let frame = apply_touch_events(&mut state, events, attack).unwrap();
            let mut touches = state.sample();
            // Production stamps activity before routing; the router rejects sequence zero.
            for touch in &mut touches {
                sequence += 1;
                touch.activity_sequence = sequence;
            }
            router
                .route(DeviceFrame {
                    touches,
                    touch_presses: frame.pressed,
                    ..Default::default()
                })
                .unwrap();
            let phase = router.finalize().unwrap().phases[Action::Attack as usize];
            clicks.push((phase.pressed, phase.held));
        }
        let (press, hold, up) = ((true, true), (false, true), (false, false));
        assert_eq!(clicks, [press, hold, up, press, hold, up, press]);
    }

    #[test]
    fn action_button_drag_look_routes_through_gameplay_touch_with_deadzone_and_release() {
        use semantic_input::{
            ACTION_BUTTON_DRAG_DEADZONE, Action, DeviceFrame, SemanticInputRouter,
        };

        let controls = |position: [f32; 2]| {
            let (hit_id, min, max) = if position[0] < 0.3 {
                (touch::JOYSTICK, [0.0, 0.0], [0.3, 1.0])
            } else if position[0] > 0.7 {
                (touch::ATTACK, [0.7, 0.5], [1.0, 1.0])
            } else {
                (touch::LOOK_SURFACE, [0.0, 0.0], [1.0, 1.0])
            };
            Some(TouchControlRegion {
                hit_id,
                bounds: TouchBounds { min, max },
                can_look: true,
            })
        };

        let mut state = TouchControlState::default();
        let mut router = SemanticInputRouter::default();
        let mut seq = 1_u64;
        let mut route_samples = |samples: Vec<TouchContact>| {
            let touches = samples
                .into_iter()
                .map(scale_touch_look)
                .map(|mut contact| {
                    contact.activity_sequence = seq;
                    seq += 1;
                    contact
                })
                .collect();
            router
                .route(DeviceFrame {
                    touches,
                    ..DeviceFrame::default()
                })
                .unwrap();
            router.finalize().unwrap()
        };

        // 1. Start on ATTACK and jitter inside deadzone -> held, zero look_delta.
        let attack_origin = [0.85, 0.75];
        apply_touch_events(
            &mut state,
            [
                (1, TouchPhase::Started, attack_origin),
                (
                    1,
                    TouchPhase::Moved,
                    [
                        attack_origin[0] + ACTION_BUTTON_DRAG_DEADZONE * 0.5,
                        attack_origin[1],
                    ],
                ),
            ],
            controls,
        )
        .unwrap();
        let within_deadzone = route_samples(state.sample());
        assert!(within_deadzone.phases[Action::Attack as usize].held);
        assert_eq!(within_deadzone.look_delta, [0.0; 2]);

        // 2. Drag past deadzone -> ATTACK stays held AND camera pans.
        apply_touch_events(
            &mut state,
            [(
                1,
                TouchPhase::Moved,
                [attack_origin[0] + 0.06, attack_origin[1] - 0.04],
            )],
            controls,
        )
        .unwrap();
        let past_deadzone = route_samples(state.sample());
        assert!(past_deadzone.phases[Action::Attack as usize].held);
        assert!(past_deadzone.look_delta[0] > 0.0 && past_deadzone.look_delta[1] < 0.0);

        // 3. Cancel contact -> releases both ATTACK and look stream.
        apply_touch_events(
            &mut state,
            [(1, TouchPhase::Canceled, [0.9, 0.7])],
            controls,
        )
        .unwrap();
        let canceled = route_samples(state.sample());
        assert!(!canceled.phases[Action::Attack as usize].held);
        assert_eq!(canceled.look_delta, [0.0; 2]);

        // 4. Dragging JOYSTICK moves player without emitting look_delta.
        apply_touch_events(
            &mut state,
            [
                (2, TouchPhase::Started, [0.15, 0.5]),
                (2, TouchPhase::Moved, [0.25, 0.25]),
            ],
            controls,
        )
        .unwrap();
        let stick = route_samples(state.sample());
        assert!(stick.movement[0] > 0.0 && stick.movement[1] > 0.0);
        assert_eq!(stick.look_delta, [0.0; 2]);
        apply_touch_events(&mut state, [(2, TouchPhase::Ended, [0.25, 0.25])], controls).unwrap();

        // 5. Ending ATTACK releases both ATTACK and look stream cleanly.
        apply_touch_events(
            &mut state,
            [(3, TouchPhase::Started, attack_origin)],
            controls,
        )
        .unwrap();
        apply_touch_events(
            &mut state,
            [(
                3,
                TouchPhase::Moved,
                [attack_origin[0] + 0.05, attack_origin[1]],
            )],
            controls,
        )
        .unwrap();
        let dragged = route_samples(state.sample());
        assert!(dragged.phases[Action::Attack as usize].held);
        assert!(dragged.look_delta[0] > 0.0);
        apply_touch_events(
            &mut state,
            [(
                3,
                TouchPhase::Ended,
                [attack_origin[0] + 0.05, attack_origin[1]],
            )],
            controls,
        )
        .unwrap();
        let ended = route_samples(state.sample());
        assert!(!ended.phases[Action::Attack as usize].held);
        assert_eq!(ended.look_delta, [0.0; 2]);
    }
}
