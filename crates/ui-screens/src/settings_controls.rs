//! Bind the chat settings popup's option controls to the persisted settings snapshot.

use json_ui::{DataSource, HitKind, HitRegion, Scalar};
use launcher::menu::settings_options::SettingId;

use launcher::menu::MenuAction;
use launcher::menu::settings_options::{
    SETTINGS_OPTIONS, SettingDefinition, SettingKind, SettingsOptions,
};

/// Supplies control values, labels and enabled states under the pack's binding names.
pub(super) fn bind_values(
    options: &SettingsOptions,
    dropdown: Option<u16>,
    data: &mut DataSource,
    translate: &dyn Fn(&str) -> String,
) {
    for (index, option) in SETTINGS_OPTIONS.iter().enumerate() {
        if matches!(option.kind, SettingKind::Host) {
            continue;
        }
        let value = options.get(index);
        data.set_global(format!("#{}_enabled", option.name), Scalar::Bool(true));
        match option.kind {
            SettingKind::Host => continue,
            SettingKind::Toggle => {
                data.set_global(format!("#{}", option.name), Scalar::Bool(value != 0));
            }
            SettingKind::Slider => {
                let (position, steps) = if option.id == SettingId::Msaa {
                    let counts: Vec<_> = options.anti_aliasing_support().counts().collect();
                    let selected = counts
                        .iter()
                        .position(|count| *count == value as u32)
                        .unwrap_or(0);
                    (selected as f64, counts.len() as f64)
                } else {
                    (
                        f64::from(value - option.min) / f64::from(option.max - option.min),
                        1.0,
                    )
                };
                data.set_global(format!("#{}", option.name), Scalar::Num(position));
                data.set_global(format!("#{}_steps", option.name), Scalar::Num(steps));
                if option.id == SettingId::Msaa {
                    data.set_global("#msaa_enabled", Scalar::Bool(steps > 1.0));
                }
                let shown = display_value(options, option, value, translate);
                data.set_global(
                    format!("#{}_text_value", option.name),
                    Scalar::Text(shown.clone()),
                );
                data.set_global(
                    format!("#{}_slider_label", option.name),
                    Scalar::Text(format!("{}: {shown}", translate(option.label))),
                );
            }
            SettingKind::Dropdown(choices) => {
                let choice = &choices[value as usize];
                data.set_global(
                    format!("#{}_dropdown_enabled", option.name),
                    Scalar::Bool(true),
                );
                data.set_global(
                    format!("#{}_dropdown", option.name),
                    Scalar::Bool(dropdown == Some(index as u16)),
                );
                data.set_global(
                    format!("#{}_dropdown_toggle_label", option.name),
                    Scalar::Text(translate(choice.label)),
                );
                for (choice_index, choice) in choices.iter().enumerate() {
                    data.set_global(
                        format!("#{}", choice.name),
                        Scalar::Bool(choice_index == value as usize),
                    );
                }
            }
        }
    }
}

/// Format controller units; volume labels contain only the percentage in vanilla.
fn display_value(
    options: &SettingsOptions,
    option: &SettingDefinition,
    value: i32,
    translate: &dyn Fn(&str) -> String,
) -> String {
    match option.id {
        SettingId::FieldOfView | SettingId::GuiScale | SettingId::Msaa => value.to_string(),
        SettingId::MaxFramerate => launcher::menu::settings_options::frame_rate_label(
            value,
            options.vsync().enabled(),
            translate,
        ),
        SettingId::RenderDistance => {
            translate("options.renderDistanceFormat").replace("%s", &value.to_string())
        }
        SettingId::FullDetailDistance => {
            launcher::menu::settings_options::full_detail_label(value, &|chunks| {
                translate("options.renderDistanceFormat").replace("%s", &chunks.to_string())
            })
        }
        _ => format!("{value}%"),
    }
}

/// Translates a toggle or dropdown identity into a persisted option edit.
pub(super) fn action_values(options: &SettingsOptions, region: &HitRegion) -> Option<MenuAction> {
    let name = region.control_name.as_deref()?.trim_start_matches('#');
    for (index, option) in SETTINGS_OPTIONS.iter().enumerate() {
        let index = index as u16;
        match option.kind {
            SettingKind::Toggle if region.kind == HitKind::Toggle && name == option.name => {
                return Some(MenuAction::SettingsOption(
                    index,
                    1 - options.get(usize::from(index)),
                ));
            }
            SettingKind::Dropdown(choices) => {
                if name.strip_suffix("_dropdown") == Some(option.name) {
                    return Some(MenuAction::SettingsDropdown(index));
                }
                if let Some(choice) = choices.iter().position(|choice| choice.name == name) {
                    return Some(MenuAction::SettingsOption(index, choice as i32));
                }
            }
            _ => {}
        }
    }
    None
}

/// Enumerate slider stops from the same range used for validation and persistence.
pub(super) fn slider_actions(
    options: &SettingsOptions,
    region: &HitRegion,
) -> Option<Vec<MenuAction>> {
    if region.kind != HitKind::Slider {
        return None;
    }
    let name = region.control_name.as_deref()?;
    let (index, option) = SETTINGS_OPTIONS
        .iter()
        .enumerate()
        .find(|(_, option)| option.name == name && matches!(option.kind, SettingKind::Slider))?;
    if option.id == SettingId::Msaa {
        return Some(
            options
                .anti_aliasing_support()
                .counts()
                .map(|samples| MenuAction::SettingsOption(index as u16, samples as i32))
                .collect(),
        );
    }
    Some(
        (option.min..=option.max)
            .step_by(option.step as usize)
            .map(|value| MenuAction::SettingsOption(index as u16, value))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use json_ui::RectOut;

    use super::*;

    #[test]
    fn reflex_dropdown_binds_the_saved_label_and_one_selected_choice() {
        use launcher::menu::settings_options::REFLEX_CHOICES;
        let mut options = SettingsOptions::default();
        for mode in render_api::ReflexPreference::ALL {
            options.set(SettingId::Reflex.index(), mode as i32);
            let mut actual = DataSource::default();
            bind_values(&options, None, &mut actual, &str::to_owned);
            let mut expected = actual.clone();
            expected.set_global(
                "#reflex_dropdown_toggle_label",
                Scalar::Text(mode.label().to_owned()),
            );
            for (index, choice) in REFLEX_CHOICES.iter().enumerate() {
                expected.set_global(
                    format!("#{}", choice.name),
                    Scalar::Bool(index == mode as usize),
                );
            }
            assert_eq!(actual, expected);
        }
    }

    /// Unlimited sits at the end of the slider, one step past the highest cap.
    #[test]
    fn max_framerate_slider_binds_the_top_cap_and_unlimited() {
        use launcher::menu::settings_options::{FRAME_RATE_UNLIMITED, MAX_FIXED_FRAME_RATE};
        let option = SettingId::MaxFramerate.definition();
        let position =
            |value: i32| f64::from(value - option.min) / f64::from(option.max - option.min);
        let mut options = SettingsOptions::default();
        use render_api::VsyncMode::{Off, On};
        for (value, mode, shown) in [
            (MAX_FIXED_FRAME_RATE, On, MAX_FIXED_FRAME_RATE.to_string()),
            (
                FRAME_RATE_UNLIMITED,
                Off,
                "options.framerateLimit.max".into(),
            ),
            (
                FRAME_RATE_UNLIMITED,
                On,
                "options.framerateLimit.max (VSync)".into(),
            ),
        ] {
            options.set(SettingId::Vsync.index(), mode as i32);
            options.set(option.id.index(), value);
            let mut actual = DataSource::default();
            bind_values(&options, None, &mut actual, &str::to_owned);
            let mut expected = actual.clone();
            expected.set_global("#max_framerate", Scalar::Num(position(value)));
            expected.set_global("#max_framerate_text_value", Scalar::Text(shown));
            assert_eq!(actual, expected);
        }
        assert_eq!(position(FRAME_RATE_UNLIMITED), 1.0);
    }

    // The chat popup's sliders split into one hit per value from the option's lowest to highest.
    #[test]
    fn sliders_split_into_their_settings_values() {
        let options = SettingsOptions::default();
        let rect = RectOut {
            x: 0.0,
            y: 0.0,
            w: 10.0,
            h: 10.0,
        };
        for (index, option) in SETTINGS_OPTIONS.iter().enumerate() {
            if !matches!(option.kind, SettingKind::Slider) {
                continue;
            }
            let region = HitRegion {
                key: "/screen/slider".to_owned(),
                name: "slider".to_owned(),
                kind: HitKind::Slider,
                rect,
                clip: rect,
                layer: 0,
                order: 0,
                follows_cursor: false,
                pressed: None,
                control_name: Some(option.name.to_owned()),
                collection_index: None,
                collection: None,
                enabled: true,
                checked: None,
                max_length: None,
                group_index: None,
                radio_index: None,
                renderer: None,
                drag_axes: [false; 2],
                sound: None,
                input: Default::default(),
                focus: None,
                widget: Default::default(),
                collections: Vec::new(),
                modal_root: None,
                transform: None,
                anim: None,
            };
            let actions = slider_actions(&options, &region).unwrap();
            let edit = |value| MenuAction::SettingsOption(index as u16, value);
            assert_eq!(actions.first(), Some(&edit(option.min)), "{}", option.name);
            assert_eq!(actions.last(), Some(&edit(option.max)), "{}", option.name);
        }
    }
}
