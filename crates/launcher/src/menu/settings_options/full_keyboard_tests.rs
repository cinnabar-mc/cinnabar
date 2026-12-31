//! Keyboard layouts through the persisted settings, controls grid and gameplay input router.
use super::{BindingId, SettingId, SettingsGroup, SettingsOptions, reset::Reset};
use semantic_input::{
    Action, ActionSnapshot, DeviceFrame, InputContext, KeyboardLook, KeyboardMouseFrame,
    PhysicalControl::KeyboardUsage as Key, SemanticInputRouter,
};

/// Enables the full layout as the toggle does.
fn full() -> SettingsOptions {
    let mut settings = SettingsOptions::default();
    settings.set(SettingId::FullKeyboardGameplay.index(), 1);
    settings
}

/// Presses physical keys in the selected layout and input context.
fn press(options: &SettingsOptions, keys: &[u16], context: InputContext) -> ActionSnapshot {
    let mut router = SemanticInputRouter::with_settings_and_touch_layout(
        options.controls().unwrap(),
        Default::default(),
    )
    .unwrap();
    router.set_context(context);
    let mut keyboard = KeyboardMouseFrame {
        activity_sequence: 1,
        keys: keys.to_vec(),
        ..Default::default()
    };
    keyboard.key_edges.pressed.extend_from_slice(keys);
    router
        .route(DeviceFrame {
            keyboard_mouse: Some(keyboard),
            ..Default::default()
        })
        .unwrap();
    router.finalize().unwrap()
}

#[test]
fn full_keyboard_defaults_and_grid_switch_together() {
    use BindingId::*;
    let standard = SettingsOptions::default();
    assert!(!standard.full_keyboard());
    assert_eq!(
        standard.controls().unwrap(),
        semantic_input::ControlSettings::default()
    );
    assert_eq!(standard.named_key_control(LookUp), None);
    let settings = full();
    assert_eq!(settings.value(SettingId::SmoothRotationSpeed), 10);
    assert_eq!(
        settings.binding_labels(false).next().unwrap().1,
        LookUpSlight.name()
    );
    assert_eq!(
        settings.binding_labels(true).collect::<Vec<_>>(),
        standard.binding_labels(true).collect::<Vec<_>>()
    );
    for (row, name) in settings.binding_labels(false) {
        assert!(!settings.key_modified(row), "{name}");
    }
    for (id, code) in [
        (Attack, 0x14),
        (Use, 0x08),
        (PickItem, 0x1b),
        (Drop, 0x1d),
        (Inventory, 0x06),
        (MobEffects, 0x2b),
        (MenuCancel, 0x13),
        (CycleItemLeft, 0x4b),
        (CycleItemRight, 0x4e),
    ] {
        assert_eq!(settings.named_key_control(id), Some(Key(code)), "{id:?}");
        if let Some(action) = id.definition().action {
            let input = press(&settings, &[code], InputContext::Gameplay);
            assert!(input.phases[action as usize].pressed, "{id:?}");
        }
    }
    assert_eq!(settings.named_key_control(PlayerList), None);
    assert!(
        !press(&settings, &[0x2b], InputContext::Gameplay).phases[Action::PlayerList as usize].held
    );
}

#[test]
fn full_keyboard_camera_priorities_and_sensitivity_follow_the_active_context() {
    use KeyboardLook::*;
    let mut settings = full();
    let look = |options: &SettingsOptions, keys: &[u16]| {
        let speed = options.user_settings().controls.keyboard_look_sensitivity;
        press(options, keys, InputContext::Gameplay).keyboard_look(speed)
    };
    assert_eq!(look(&SettingsOptions::default(), &[0x52]), Idle);
    assert_eq!(
        look(&settings, &[0x52, 0x4f]),
        Turn {
            yaw: 4.5,
            pitch: -4.5
        }
    );
    assert_eq!(
        look(&settings, &[0x52, 0x59]),
        Turn {
            yaw: -45.0,
            pitch: 45.0
        }
    );
    assert_eq!(
        look(&settings, &[0x61, 0x56]),
        Turn {
            yaw: 0.0,
            pitch: -15.0
        }
    );
    assert_eq!(
        look(&settings, &[0x57]),
        Turn {
            yaw: 0.0,
            pitch: 15.0
        }
    );
    for key in [0x5d, 0x4d, 0x31] {
        assert_eq!(look(&settings, &[0x56, key]), Center);
    }
    assert_eq!(look(&settings, &[0x50, 0x4f]), Idle);
    settings.set(SettingId::SmoothRotationSpeed.index(), 0);
    assert_eq!(look(&settings, &[0x52]), Idle);
    settings.set(SettingId::SmoothRotationSpeed.index(), 100);
    assert_eq!(
        look(&settings, &[0x50, 0x4f, 0x51]),
        Turn {
            yaw: 0.0,
            pitch: 45.0
        }
    );
    let menu = press(&settings, &[0x52], InputContext::UiFocused);
    assert_eq!(menu.keyboard_look(1.0), Idle);
    assert!(menu.phases[Action::UiUp as usize].pressed);
}

#[test]
fn full_keyboard_remaps_survive_switch_reload_reset_and_undo() {
    let attack = BindingId::Attack.row(false).unwrap();
    let center = BindingId::LookCenter.row(false).unwrap();
    let mut settings = SettingsOptions::default();
    assert!(settings.remap(attack, Key(0x0a)));
    assert!(settings.remap_macro(0, Key(0x0b)));
    settings.set(SettingId::FullKeyboardGameplay.index(), 1);
    assert!(settings.remap(attack, Key(0x0d)));
    assert!(settings.remap_macro(0, Key(0x0e)));
    assert!(settings.unbind_key(center));
    assert_eq!(
        press(&settings, &[0x4d], InputContext::Gameplay).keyboard_look(1.0),
        KeyboardLook::Idle
    );
    let mut settings = SettingsOptions::decode(&serde_json::to_vec(&settings).unwrap()).unwrap();
    assert_eq!(settings.key_control(attack), Some(Key(0x0d)));
    assert_eq!(settings.macro_control(0), Some(Key(0x0e)));
    assert!(settings.stored_bindings_valid());
    assert!(
        settings.encode_transfer().unwrap()["keys"]
            .as_object()
            .unwrap()
            .keys()
            .all(|key| !key.contains("macro"))
    );
    let removed = settings.reset(Reset::Mappings { gamepad: false });
    assert_eq!(settings.key_control(attack), Some(Key(0x14)));
    assert_eq!(settings.macro_control(0), None);
    assert_eq!(
        press(&settings, &[0x31], InputContext::Gameplay).keyboard_look(1.0),
        KeyboardLook::Center
    );
    settings.set(SettingId::FullKeyboardGameplay.index(), 0);
    assert_eq!(settings.key_control(attack), Some(Key(0x0a)));
    assert_eq!(settings.macro_control(0), Some(Key(0x0b)));
    settings.undo_reset(&removed);
    assert_eq!(settings.key_control(attack), Some(Key(0x0a)));
    settings.set(SettingId::FullKeyboardGameplay.index(), 1);
    assert_eq!(settings.key_control(attack), Some(Key(0x0d)));
    assert_eq!(settings.key_control(center), None);
    settings.reset(Reset::Settings(SettingsGroup::All));
    assert_eq!(settings.controls(), SettingsOptions::default().controls());
    settings.set(SettingId::FullKeyboardGameplay.index(), 1);
    assert_eq!(settings.controls(), full().controls());
}

/// Full-only keys share the ordinary binding editor and persist independent overrides.
#[test]
fn full_keyboard_camera_and_cycle_rows_survive_individual_reset() {
    let defaults = full();
    for (row, name) in defaults
        .binding_labels(false)
        .take_while(|(row, _)| *row >= super::full_keyboard::FIRST)
    {
        let mut edited = defaults.clone();
        assert!(edited.remap(row, Key(0x45)), "{name}");
        let mut restored = SettingsOptions::decode(&serde_json::to_vec(&edited).unwrap()).unwrap();
        assert_eq!(restored.key_control(row), Some(Key(0x45)), "{name}");
        assert!(restored.reset_key(row));
        assert_eq!(restored.key_control(row), defaults.key_control(row));
    }
}

#[test]
fn full_keyboard_sensitivity_is_conditional_and_mouse_motion_stays_independent() {
    use crate::menu::MenuView;
    use std::sync::Arc;
    let mut view = MenuView::new(true, "Player".into());
    assert!(!view.setting_available(SettingId::SmoothRotationSpeed));
    Arc::make_mut(&mut view.settings_options).set(SettingId::FullKeyboardGameplay.index(), 1);
    assert!(view.setting_available(SettingId::SmoothRotationSpeed));
    let mut router = SemanticInputRouter::with_settings_and_touch_layout(
        view.settings_options.user_settings().controls,
        Default::default(),
    )
    .unwrap();
    for (i, keys) in [vec![0x4f], vec![0x4f], vec![]].into_iter().enumerate() {
        router
            .route(DeviceFrame {
                keyboard_mouse: Some(KeyboardMouseFrame {
                    activity_sequence: i as u64 + 1,
                    keys,
                    mouse_motion: [4.0, -3.0],
                    ..Default::default()
                }),
                ..Default::default()
            })
            .unwrap();
        let input = router.finalize().unwrap();
        assert!(input.look_delta[0] > 0.0 && input.look_delta[1] < 0.0);
        assert_eq!(input.keyboard_look(0.1) == KeyboardLook::Idle, i == 2);
    }
}
