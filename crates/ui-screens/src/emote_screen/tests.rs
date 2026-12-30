use launcher::menu::settings_options::SettingId;

use super::*;

#[test]
fn instructions_name_the_controls_of_each_device_and_follow_button_swaps() {
    for (swap_ab, swap_xy, accept, change) in [
        (false, false, "A", "Y"),
        (true, false, "B", "Y"),
        (false, true, "A", "X"),
        (true, true, "B", "X"),
    ] {
        let mut settings = SettingsOptions::default();
        settings.set(SettingId::SwapGamepadAbButtons.index(), i32::from(swap_ab));
        settings.set(SettingId::SwapGamepadXyButtons.index(), i32::from(swap_xy));
        for (mode, picking, expected) in [
            (
                InputMode::Gamepad,
                false,
                format!("D-pad/{accept}: play. {change}: change"),
            ),
            (
                InputMode::Gamepad,
                true,
                format!("LB/RB: choose a slot.\n{accept}: set or remove its emote."),
            ),
            (InputMode::Mouse, false, "1–8: play. C: change".to_owned()),
            (
                InputMode::Touch,
                false,
                "Tap an emote or Change Emotes".to_owned(),
            ),
        ] {
            assert_eq!(
                instructions(mode, WheelLayout::Tiles, picking, &settings),
                expected,
                "swap_ab={swap_ab}, swap_xy={swap_xy}"
            );
        }
    }
}

#[test]
fn every_tile_around_the_empty_centre_is_one_slot() {
    let wheel = [100.0, 50.0, 300.0, 300.0];
    let mut hit = Vec::new();
    for row in 0..3 {
        for column in 0..3 {
            // Points near a tile's corners belong to it as much as its middle does.
            let slots = [[1.0, 1.0], [50.0, 50.0], [99.0, 99.0]].map(|[x, y]| {
                let point = [
                    wheel[0] + f64::from(column) * 100.0 + x,
                    wheel[1] + f64::from(row) * 100.0 + y,
                ];
                slot_at(wheel, point)
            });
            assert!(slots.iter().all(|slot| *slot == slots[0]));
            hit.push(slots[0]);
        }
    }
    let slots = [7, 0, 4, 3, 8, 1, 6, 2, 5].map(|slot| (slot < EMOTE_SLOT_COUNT).then_some(slot));
    assert_eq!(hit, slots);
    assert_eq!(slot_at(wheel, [99.0, 200.0]), None);
    assert_eq!(slot_at(wheel, [250.0, 351.0]), None);
}
