//! Survival rows end a repeated frame only on the game ticks they move or recolor on.

use super::*;
use crate::ui_runtime::{
    gameplay_authority::MILLIS_PER_SERVER_TICK as TICK, gameplay_hud::EFFECT_BLINK_TICKS,
};

/// A settled HUD in `mode` with `health` half hearts, on a game tick's first millisecond.
fn settled(mode: PlayerGameMode, health: u16) -> Harness {
    let mut harness = Harness::new(fixture_presentation, FrameReuse::Skip).unwrap();
    let at = harness.now;
    harness.change(|player, runtime| {
        player.facts.publish_player_game_mode(mode);
        runtime.observe_presentation_tick(100, at);
        true
    });
    set_health(&mut harness, health);
    // The fixture's entrance animation ends within this second.
    harness.run(20 * TICK, TICK);
    harness
}

/// Publishes full food and air beside `health` half hearts, and the frame drawing them.
fn set_health(harness: &mut Harness, health: u16) {
    harness.change(|_, runtime| {
        runtime
            .session
            .hud
            .set_stats(stat(health, 20), stat(20, 20), stat(4, 20), stat(300, 300));
        true
    });
    assert!(harness.frame());
}

/// Whether each of the next `ticks` game ticks builds; frames within a tick must repeat.
fn built(harness: &mut Harness, ticks: u64) -> Vec<bool> {
    (0..ticks)
        .map(|_| {
            harness.now += TICK - 1;
            assert!(!harness.frame(), "within a tick at {} ms", harness.now);
            harness.now += 1;
            harness.frame()
        })
        .collect()
}

#[test]
fn a_steady_survival_or_adventure_hud_builds_nothing_across_game_ticks() {
    for mode in [PlayerGameMode::Survival, PlayerGameMode::Adventure] {
        let mut harness = settled(mode, 20);
        let frames = harness.repeating.frames_built();
        assert_eq!(built(&mut harness, 100), [false; 100], "{mode:?}");
        assert_eq!(harness.repeating.frames_built(), frames);
    }
}

#[test]
fn low_hearts_build_every_tick_until_healed() {
    let mut harness = settled(PlayerGameMode::Survival, 3);
    assert_eq!(built(&mut harness, 20), [true; 20]);
    set_health(&mut harness, 20);
    assert_eq!(built(&mut harness, 20), [false; 20]);
}

#[test]
fn a_timed_effect_builds_through_its_blink_then_repeats() {
    let mut harness = settled(PlayerGameMode::Survival, 20);
    let at = harness.now;
    let expires = EFFECT_BLINK_TICKS + 5;
    harness.change(|_, runtime| {
        runtime
            .apply_local_effect(1, 1, effect(1, expires as i32), at)
            .unwrap();
        true
    });
    assert!(harness.frame());
    let expected: Vec<bool> = (1..=expires + 10)
        .map(|tick| (6..=expires).contains(&tick))
        .collect();
    assert_eq!(built(&mut harness, expires + 10), expected);
}

/// Hunger shakes on renderer updates rather than game ticks, so every frame builds.
#[test]
fn an_empty_saturation_builds_every_frame_until_restored() {
    let mut harness = settled(PlayerGameMode::Survival, 20);
    let saturate = |harness: &mut Harness, saturation: f32| {
        harness.change(|_, runtime| {
            runtime.session.gameplay_hud.set_saturation(saturation);
            true
        });
        assert!(harness.frame());
    };
    saturate(&mut harness, 0.0);
    for _ in 0..20 {
        harness.now += 5;
        assert!(harness.frame(), "at {} ms", harness.now);
    }
    saturate(&mut harness, 5.0);
    assert_eq!(built(&mut harness, 20), [false; 20]);
}
