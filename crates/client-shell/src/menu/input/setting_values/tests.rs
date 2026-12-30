use super::*;
use launcher::menu::settings_options::layout::VideoTab;

const FRAME_RATE: SettingId = SettingId::MaxFramerate;
const READOUT: MenuAction = MenuAction::SettingsValue(FRAME_RATE);

fn slider(value: i32) -> MenuAction {
    MenuAction::SettingsOption(FRAME_RATE.index() as u16, value)
}

/// Settings showing the frame-rate slider at 144, with nothing left to save.
fn menu() -> MenuRuntime {
    let mut menu = MenuRuntime::new(true, 2, "Steve".into());
    menu.activate(MenuAction::Navigate(MenuScreen::Settings));
    menu.set_named_option(FRAME_RATE, 144);
    menu.preferences.settings_dirty = false;
    menu.refresh_settings_focus([READOUT, slider(144)]);
    menu
}

fn frame_rate(menu: &MenuRuntime) -> i32 {
    menu.preferences.settings_options.value(FRAME_RATE)
}

#[test]
fn a_typed_number_replaces_the_old_one_and_applies_on_enter() {
    let mut menu = menu();
    menu.activate(READOUT);
    let field = MenuField::SettingValue(FRAME_RATE);
    assert_eq!(menu.view().field, Some(field));
    assert_eq!(menu.view().setting_value, "144");
    menu.edit_text("1a0 0");
    assert_eq!(menu.view().setting_value, "100", "digits only");
    assert_eq!(frame_rate(&menu), 144, "nothing applies while typing");
    menu.activate_focused();
    assert_eq!(menu.view().field, None);
    assert_eq!(frame_rate(&menu), 100);
    assert!(menu.preferences.settings_dirty && menu.preferences.settings_apply);
}

#[test]
fn escape_keeps_the_old_value_and_stays_in_settings() {
    let mut menu = menu();
    menu.activate(READOUT);
    menu.edit_text("60");
    menu.go_back_from_input();
    assert_eq!(menu.view().field, None);
    assert_eq!(menu.screen(), MenuScreen::Settings);
    assert_eq!(frame_rate(&menu), 144);
    assert!(!menu.preferences.settings_dirty);
}

#[test]
fn pressing_elsewhere_applies_the_number_within_the_range() {
    let mut menu = menu();
    menu.activate(READOUT);
    menu.edit_text("9999");
    menu.activate(MenuAction::SettingsTab(VideoTab::Display));
    assert_eq!(menu.view().field, None);
    assert_eq!(
        frame_rate(&menu),
        launcher::menu::settings_options::MAX_FIXED_FRAME_RATE
    );
}

#[test]
fn an_empty_or_unchanged_number_changes_nothing() {
    let mut menu = menu();
    menu.activate(READOUT);
    menu.activate_focused();
    menu.activate(READOUT);
    menu.text.setting_value.clear();
    menu.activate_focused();
    assert_eq!(menu.view().field, None);
    assert_eq!(frame_rate(&menu), 144);
    assert!(!menu.preferences.settings_dirty);
}

/// Moving through a page of sliders must not open, or change, each one it passes.
#[test]
fn focus_alone_does_not_open_a_readout() {
    let mut menu = menu();
    menu.focus_pointer(slider(144));
    menu.move_focus(-1);
    assert_eq!(menu.view().focused_action, Some(READOUT));
    assert_eq!(menu.view().field, None);
    menu.activate_focused();
    assert!(menu.view().field.is_some());
    menu.edit_text("75");
    menu.move_focus(1);
    assert_eq!(menu.view().field, None);
    assert_eq!(frame_rate(&menu), 75, "moving on applies the number");
}

#[test]
fn a_digit_typed_over_a_focused_slider_opens_its_readout() {
    let mut menu = menu();
    menu.focus_pointer(slider(144));
    assert!(!menu.type_slider_value("w"));
    assert_eq!(menu.view().field, None);
    assert!(menu.type_slider_value("9"));
    menu.edit_text("9");
    menu.edit_text("0");
    assert_eq!(menu.view().setting_value, "90");
    menu.activate_focused();
    assert_eq!(frame_rate(&menu), 90);
}

/// The readout keeps focus after Enter or Tab, where typing again once did nothing.
#[test]
fn a_digit_typed_over_a_focused_readout_opens_it_again() {
    let mut menu = menu();
    menu.activate(READOUT);
    menu.edit_text("60");
    menu.activate_focused();
    assert_eq!(menu.view().focused_action, Some(READOUT));
    assert!(menu.type_slider_value("9"));
    menu.edit_text("9");
    menu.edit_text("5");
    menu.activate_focused();
    assert_eq!(frame_rate(&menu), 95);
}

#[test]
fn the_gui_scale_can_be_typed() {
    let mut menu = menu();
    menu.activate(MenuAction::SettingsValue(SettingId::GuiScale));
    menu.edit_text("135");
    menu.activate_focused();
    assert_eq!(
        menu.gui_scale_modifier(),
        ui::GuiScaleModifier::Percent(ui::GuiScalePercent::new(135).unwrap())
    );
}
