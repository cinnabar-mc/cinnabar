//! Containers enter as their pack asks, unless Screen Animations is off.

use launcher::menu::settings_options::{SettingId, SettingsOptions};
use serde_json::json;

use super::prewarm_tests::{draw_frame, inventory_fixture};
use super::*;

/// An inventory whose close button rides the pack's container entrance.
fn fixture() -> (UiPresentationRuntime, UiRuntime, player_state::PlayerState) {
    inventory_fixture(json!({"namespace":"crafting",
        "rise":{"anim_type":"offset", "easing":"out_cubic", "duration":0.4,
            "from":[0,"50%"], "to":[0,0], "play_event":"screen.entrance_push",
            "end_event":"screen.entrance_end"},
        "inventory_screen":{"type":"screen", "controls":[{"matrix":{
            "type":"panel", "size":["100%","100%"], "anims":["@crafting.rise"],
            "animation_reset_name":"screen_animation_reset",
            "controls":[{"close":{"type":"button", "size":[20,20], "controls":[
                {"caption":{"type":"label", "size":[12,12], "text":"200"}}
            ]}}]
        }}]}
    }))
}

/// Draws a frame at `now` and returns the top of the close button's hit region.
fn close_top(
    presentation: &mut UiPresentationRuntime,
    runtime: &UiRuntime,
    player: &player_state::PlayerState,
    now: u64,
) -> f64 {
    draw_frame(presentation, runtime, player, now);
    let frame = presentation
        .engine_container_frame()
        .expect("the inventory draws");
    let close = frame.hits.iter().find(|hit| hit.name == "close");
    close.expect("the close button takes presses").rect.y
}

fn turn_screen_animations_off(presentation: &mut UiPresentationRuntime) {
    let mut options = SettingsOptions::default();
    options.set(SettingId::ScreenAnimations.index(), 0);
    presentation.set_chat_settings_snapshot((Arc::new(options), None));
}

#[test]
fn an_opened_container_rises_into_place_every_time() {
    let (mut presentation, mut runtime, mut player) = fixture();
    draw_frame(&mut presentation, &runtime, &player, 0);
    runtime.toggle_inventory(&mut player, None);
    let [start, middle, settled] =
        [100, 300, 500].map(|now| close_top(&mut presentation, &runtime, &player, now));
    assert!(start > settled, "opened at {start}, settled at {settled}");
    let left = (middle - settled) / (start - settled);
    assert!((left - 0.125).abs() < 0.001, "{left} left at half time");

    runtime.toggle_inventory(&mut player, None);
    draw_frame(&mut presentation, &runtime, &player, 600);
    runtime.toggle_inventory(&mut player, None);
    let reopened = close_top(&mut presentation, &runtime, &player, 700);
    assert_eq!(reopened, start, "a reopened container enters again");
}

#[test]
fn an_opened_container_is_in_place_with_screen_animations_off() {
    let (mut presentation, mut runtime, mut player) = fixture();
    turn_screen_animations_off(&mut presentation);
    draw_frame(&mut presentation, &runtime, &player, 0);
    runtime.toggle_inventory(&mut player, None);
    let [opened, later] =
        [100, 900].map(|now| close_top(&mut presentation, &runtime, &player, now));
    assert_eq!(opened, later);
}

#[test]
fn turning_screen_animations_off_settles_a_rising_container() {
    let (mut presentation, mut runtime, mut player) = fixture();
    draw_frame(&mut presentation, &runtime, &player, 0);
    runtime.toggle_inventory(&mut player, None);
    let [_, rising] = [100, 300].map(|now| close_top(&mut presentation, &runtime, &player, now));
    turn_screen_animations_off(&mut presentation);
    let [stopped, later] =
        [301, 900].map(|now| close_top(&mut presentation, &runtime, &player, now));
    assert!(rising > later, "caught at {rising}, settled at {later}");
    assert_eq!(stopped, later);
}
