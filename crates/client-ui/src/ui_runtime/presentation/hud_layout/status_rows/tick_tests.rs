//! A capture holds exactly until the next game tick its hearts or effects draw differently on.

use super::*;
use crate::ui_runtime::gameplay_hud::EFFECT_BLINK_TICKS;
use protocol::{ActorEffectAction, ActorEffectEvent, PlayerGameMode};

/// A session at tick 0 with `health` half hearts, worn armor, and full food and air.
fn session(mode: PlayerGameMode, health: u16) -> (player_state::PlayerState, UiRuntime) {
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = UiRuntime::new(1);
    player.facts.publish_player_game_mode(mode);
    runtime.observe_presentation_tick(0, 0);
    runtime.session.hud.set_stats(
        ui::BoundedStat::new(health, 20),
        ui::BoundedStat::new(20, 20),
        ui::BoundedStat::new(4, 20),
        ui::BoundedStat::new(300, 300),
    );
    (player, runtime)
}

/// Starts an effect at tick 0; a negative duration never expires.
fn start_effect(runtime: &mut UiRuntime, effect_id: i32, ambient: bool, duration_ticks: i32) {
    let event = ActorEffectEvent {
        dimension: 0,
        actor_runtime_id: 1,
        action: ActorEffectAction::Add,
        effect_id,
        amplifier: 0,
        particles: true,
        ambient,
        duration_ticks,
        tick: 0,
    };
    runtime.apply_local_effect(1, 1, event, 0).unwrap();
    assert_eq!(runtime.gameplay_hud().effects().len(), 1, "{effect_id}");
}

fn capture_at(
    player: &player_state::PlayerState,
    runtime: &UiRuntime,
    tick: u64,
) -> (HudPaint, FrameClock) {
    let clock = FrameClock::new(tick * MILLIS_PER_SERVER_TICK);
    let frame = HudFrame::default();
    let paint = capture(player, runtime, &frame, &clock, None, &Default::default());
    (paint, clock)
}

/// The ticks in `1..=ticks` a capture repeated while it holds is taken again on, checking that
/// every tick it repeats over would have painted the same.
fn recaptured(player: &player_state::PlayerState, runtime: &UiRuntime, ticks: u64) -> Vec<u64> {
    let (mut held, mut clock) = capture_at(player, runtime, 0);
    let mut recaptured = Vec::new();
    for tick in 1..=ticks {
        let now = tick * MILLIS_PER_SERVER_TICK;
        assert!(clock.holds_at(now - 1), "changes before tick {tick}");
        let (fresh, fresh_clock) = capture_at(player, runtime, tick);
        if clock.holds_at(now) {
            assert!(held.paints_as(&fresh), "tick {tick} was missed");
        } else {
            recaptured.push(tick);
            (held, clock) = (fresh, fresh_clock);
        }
    }
    recaptured
}

#[test]
fn steady_rows_never_read_the_tick() {
    for mode in [PlayerGameMode::Survival, PlayerGameMode::Adventure] {
        let (player, mut runtime) = session(mode, 20);
        assert!(recaptured(&player, &runtime, 200).is_empty(), "{mode:?}");
        start_effect(&mut runtime, 1, false, -1);
        assert!(
            recaptured(&player, &runtime, 200).is_empty(),
            "an endless effect in {mode:?}"
        );
    }
}

#[test]
fn hearts_shake_every_tick_only_at_low_health_in_modes_that_show_them() {
    let every_tick: Vec<u64> = (1..=40).collect();
    for (mode, health, expected) in [
        (PlayerGameMode::Survival, 4, &every_tick[..]),
        (PlayerGameMode::Adventure, 1, &every_tick[..]),
        (PlayerGameMode::Survival, 5, &every_tick[..0]),
        (PlayerGameMode::Creative, 4, &every_tick[..0]),
    ] {
        let (player, runtime) = session(mode, health);
        assert_eq!(
            recaptured(&player, &runtime, 40),
            expected,
            "{mode:?} at {health}"
        );
    }
    let (player, mut runtime) = session(PlayerGameMode::Survival, 4);
    runtime
        .session
        .hud
        .set_absorption(ui::BoundedStat::new(1, 20));
    assert!(
        recaptured(&player, &runtime, 40).is_empty(),
        "absorption steadies low hearts"
    );
}

#[test]
fn the_regeneration_wave_raises_its_heart_on_the_exact_tick() {
    let (player, mut runtime) = session(PlayerGameMode::Survival, 20);
    start_effect(&mut runtime, 10, false, -1);
    for tick in 0..30 {
        let raised: Vec<f32> = capture_at(&player, &runtime, tick)
            .0
            .hearts
            .iter()
            .filter(|cell| cell.texture == path(HudTextureRole::HeartBackground))
            .filter(|cell| cell.at[1] < 0.0)
            .map(|cell| cell.at[0])
            .collect();
        // The wave crosses ten hearts, then rests for five ticks.
        let heart = tick % 15;
        let expected = (heart < 10).then_some(heart as f32 * 8.0);
        assert_eq!(raised, Vec::from_iter(expected), "tick {tick}");
    }
    assert_eq!(
        recaptured(&player, &runtime, 40),
        (1..=40).collect::<Vec<_>>()
    );
}

/// Speed, hunger, poison and wither change nothing until they blink; regeneration bobs throughout.
#[test]
fn timed_effects_change_each_tick_of_their_blink_and_settle_once_expired() {
    let expires = EFFECT_BLINK_TICKS + 20;
    for (effect_id, first) in [(1, 21), (17, 21), (19, 21), (20, 21), (10, 1)] {
        for ambient in [false, true] {
            let (player, mut runtime) = session(PlayerGameMode::Survival, 20);
            start_effect(&mut runtime, effect_id, ambient, expires as i32);
            assert_eq!(
                recaptured(&player, &runtime, expires + 20),
                (first..=expires).collect::<Vec<_>>(),
                "effect {effect_id}, ambient {ambient}"
            );
        }
    }
}

/// The actor's own countdown and the server's air publish these, so no tick is read for them.
#[test]
fn damage_flashes_and_popping_bubbles_follow_their_published_state() {
    let (player, mut runtime) = session(PlayerGameMode::Survival, 7);
    let flashes = |runtime: &UiRuntime| {
        let (paint, _) = capture_at(&player, runtime, 0);
        paint
            .hearts
            .iter()
            .any(|cell| cell.texture == "textures/ui/heart_blink")
    };
    for (remaining_ticks, flashing) in [
        (client_world::HURT_DURATION_TICKS, true),
        (client_world::HURT_DURATION_TICKS - 1, false),
    ] {
        runtime.publish_local_actor_damage(Some(client_world::ActorDamageState {
            previous_health: 20.0,
            remaining_ticks,
        }));
        assert_eq!(flashes(&runtime), flashing, "{remaining_ticks} ticks left");
        assert!(recaptured(&player, &runtime, 40).is_empty());
    }
    for (air, popping) in [(121, true), (120, false)] {
        runtime.session.hud.set_air(ui::BoundedStat::new(air, 300));
        let (paint, _) = capture_at(&player, &runtime, 0);
        assert_eq!(
            paint
                .bubbles
                .iter()
                .any(|cell| cell.texture == path(HudTextureRole::BubblePop)),
            popping,
            "air {air}"
        );
        assert!(recaptured(&player, &runtime, 40).is_empty());
    }
}

#[test]
fn status_overrides_follow_poison_and_hunger_flash_state() {
    let (player, mut runtime) = session(PlayerGameMode::Survival, 18);
    start_effect(&mut runtime, 19, false, -1);
    let paint = capture_at(&player, &runtime, 0).0;
    assert_eq!(
        paint.hearts.sprites[0].as_ref().unwrap().preferred,
        Some("textures/ui/poison_heart_background")
    );
    assert!(
        !paint
            .textures()
            .any(|name| name == "textures/ui/hunger_blink")
    );

    let (player, mut runtime) = session(PlayerGameMode::Survival, 18);
    start_effect(&mut runtime, 17, false, -1);
    runtime.publish_local_actor_damage(Some(client_world::ActorDamageState {
        previous_health: 20.0,
        remaining_ticks: client_world::HURT_DURATION_TICKS,
    }));
    let paint = capture_at(&player, &runtime, 0).0;
    for path in [
        "textures/ui/hunger_blink",
        "textures/ui/hunger_effect_flash_full",
        "textures/ui/hunger_effect_flash_half",
    ] {
        assert!(paint.textures().any(|name| name == path), "{path}");
    }
}

#[test]
fn mounted_hearts_flash_the_mounts_previous_health_independently_of_the_rider() {
    let (player, mut runtime) = session(PlayerGameMode::Survival, 18);
    let mut frame = HudFrame {
        mount_health: Some((2.0, 8.0)),
        mount_flash: Some(5.0),
        ..Default::default()
    };
    let draw = |runtime: &UiRuntime, frame: &HudFrame| {
        capture(
            &player,
            runtime,
            frame,
            &FrameClock::default(),
            None,
            &Default::default(),
        )
        .mount_hearts
    };
    let cells = draw(&runtime, &frame);
    let flashes: Vec<_> = cells
        .iter()
        .filter_map(|cell| cell.preferred)
        .filter(|name| name.contains("flash"))
        .collect();
    assert_eq!(
        flashes,
        [
            "textures/ui/horse_heart_flash",
            "textures/ui/horse_heart_flash",
            "textures/ui/horse_heart_flash_half"
        ]
    );
    assert_eq!(cells[2].texture, path(HudTextureRole::MountHeartFull));
    frame.mount_flash = None;
    runtime.publish_local_actor_damage(Some(client_world::ActorDamageState {
        previous_health: 20.0,
        remaining_ticks: client_world::HURT_DURATION_TICKS,
    }));
    assert!(
        draw(&runtime, &frame)
            .iter()
            .all(|cell| cell.preferred.is_none())
    );
}
