//! Named touch layout slots and one-step restore.

use super::{SettingsOptions, TouchLayout};
use crate::menu::settings_options::{SettingId, touch_control_mode::TOUCH_CONTROL_MODES};
use semantic_input::TouchControlMode;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TouchProfile {
    #[default]
    Survival,
    Pvp,
    Bridging,
}

impl TouchProfile {
    pub const ALL: [Self; 3] = [Self::Survival, Self::Pvp, Self::Bridging];

    pub fn label(self) -> &'static str {
        match self {
            Self::Survival => "Survival",
            Self::Pvp => "PvP",
            Self::Bridging => "Bridging",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Survival => "Two fingers · move and look with your thumbs.",
            Self::Pvp => "Three fingers · attack with your left index finger.",
            Self::Bridging => "Four fingers · sneak and place with your index fingers.",
        }
    }

    /// The starting layout for a slot that has never been selected.
    fn starter(self) -> TouchSetup {
        let mut setup = TouchSetup::default();
        let placements: &[(&str, [f32; 2])] = match self {
            Self::Survival => return setup,
            Self::Pvp => &[("attack", [0.07, 0.13])],
            Self::Bridging => &[("sneak", [0.07, 0.13]), ("use", [0.93, 0.13])],
        };
        setup.mode = mode_index(TouchControlMode::Crosshair);
        for (name, position) in placements {
            setup.layout.set_scaled(name, *position, 1.35);
        }
        setup
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct TouchSetup {
    pub layout: TouchLayout,
    pub(super) mode: u8,
}

impl TouchSetup {
    pub fn control_mode(&self) -> TouchControlMode {
        TOUCH_CONTROL_MODES
            .get(usize::from(self.mode))
            .copied()
            .unwrap_or_default()
    }

    fn validate(&mut self) {
        self.layout.validate();
        self.mode = mode_index(self.control_mode());
    }
}

fn mode_index(mode: TouchControlMode) -> u8 {
    TOUCH_CONTROL_MODES
        .iter()
        .position(|&value| value == mode)
        .expect("registered control mode") as u8
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(in super::super) struct TouchProfiles {
    active: TouchProfile,
    inactive: BTreeMap<TouchProfile, TouchSetup>,
    previous: Option<(TouchProfile, TouchSetup)>,
}

impl TouchProfiles {
    pub(in super::super) fn validate(&mut self) {
        self.inactive.remove(&self.active);
        for setup in self.inactive.values_mut() {
            setup.validate();
        }
        if let Some((_, setup)) = &mut self.previous {
            setup.validate();
        }
    }
}

impl SettingsOptions {
    pub fn touch_profile(&self) -> TouchProfile {
        self.touch_profiles.active
    }

    pub fn touch_setup(&self) -> TouchSetup {
        TouchSetup {
            layout: self.touch_layout.clone(),
            mode: mode_index(self.touch_control_mode()),
        }
    }

    pub fn can_restore_touch_setup(&self) -> bool {
        self.touch_profiles.previous.is_some()
    }

    /// Stores the outgoing setup in its slot and activates the selected slot.
    pub fn switch_touch_profile(&mut self, profile: TouchProfile) -> bool {
        let active = self.touch_profile();
        if profile == active {
            return false;
        }
        let outgoing = self.touch_setup();
        let incoming = self
            .touch_profiles
            .inactive
            .remove(&profile)
            .unwrap_or_else(|| profile.starter());
        self.touch_profiles
            .inactive
            .insert(active, outgoing.clone());
        self.touch_profiles.previous = Some((active, outgoing));
        self.touch_profiles.active = profile;
        self.install_touch_setup(incoming);
        true
    }

    /// Applies portable data while retaining the active slot's local mod buttons.
    pub fn apply_shared_touch_setup(&mut self, mut setup: TouchSetup) -> bool {
        setup
            .layout
            .0
            .retain(|name, _| !ui::mod_touch::is_placement_name(name));
        setup.layout.0.extend(
            self.touch_layout
                .0
                .iter()
                .filter(|(name, _)| ui::mod_touch::is_placement_name(name))
                .map(|(name, &placement)| (name.clone(), placement)),
        );
        self.replace_touch_setup(setup)
    }

    /// Saves edited placements and retains the prior setup for one-step restore.
    pub fn save_touch_layout(&mut self, layout: TouchLayout) -> bool {
        let mut setup = self.touch_setup();
        setup.layout = layout;
        self.replace_touch_setup(setup)
    }

    /// Restores the preceding slot and setup, and makes the current setup restorable in turn.
    pub fn restore_touch_setup(&mut self) -> bool {
        let Some((profile, setup)) = self.touch_profiles.previous.take() else {
            return false;
        };
        let active = self.touch_profile();
        let outgoing = self.touch_setup();
        if profile != active {
            self.touch_profiles.inactive.remove(&profile);
            self.touch_profiles
                .inactive
                .insert(active, outgoing.clone());
        }
        self.touch_profiles.active = profile;
        self.touch_profiles.previous = Some((active, outgoing));
        self.install_touch_setup(setup);
        true
    }

    fn replace_touch_setup(&mut self, mut setup: TouchSetup) -> bool {
        setup.validate();
        let outgoing = self.touch_setup();
        if setup == outgoing {
            return false;
        }
        self.touch_profiles.previous = Some((self.touch_profile(), outgoing));
        self.install_touch_setup(setup);
        true
    }

    fn install_touch_setup(&mut self, setup: TouchSetup) {
        self.set(SettingId::TouchControlMode.index(), i32::from(setup.mode));
        self.touch_layout = setup.layout;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_layout_becomes_survival_and_slots_save_independently() {
        let mut settings =
            SettingsOptions::decode(br#"{"touch_layout":{"jump":[1234,7500]}}"#).unwrap();
        assert_eq!(settings.touch_profile(), TouchProfile::Survival);
        assert_eq!(
            settings.touch_layout().position("jump"),
            Some([0.1234, 0.75])
        );
        assert!(settings.switch_touch_profile(TouchProfile::Pvp));
        assert_eq!(settings.touch_control_mode(), TouchControlMode::Crosshair);
        let mut edited = settings.touch_layout().clone();
        edited.set("attack", [0.1, 0.2]);
        assert!(settings.save_touch_layout(edited));
        assert!(settings.switch_touch_profile(TouchProfile::Bridging));
        assert_eq!(settings.touch_layout().position("use"), Some([0.93, 0.13]));
        assert!(settings.restore_touch_setup());
        assert_eq!(settings.touch_profile(), TouchProfile::Pvp);
        assert_eq!(settings.touch_layout().position("attack"), Some([0.1, 0.2]));
        settings.switch_touch_profile(TouchProfile::Survival);
        assert_eq!(
            settings.touch_layout().position("jump"),
            Some([0.1234, 0.75])
        );
        assert_eq!(settings.touch_control_mode(), TouchControlMode::Touch);
    }

    #[test]
    fn import_and_restore_survive_reopening_and_keep_local_mod_placements() {
        let mut settings = SettingsOptions::decode(
            br#"{"values":{"touch_control_mode":1,"gamma":65},"touch_layout":{"jump":[1234,7500],"mod-local":[2500,5000]}}"#,
        ).unwrap();
        let previous = settings.touch_setup();
        let mut source = TouchProfile::Bridging.starter();
        source.layout.set("mod-foreign", [0., 0.]);
        let shared = TouchSetup::from_share_code(&source.share_code()).unwrap();
        assert!(settings.apply_shared_touch_setup(shared));
        let mut settings =
            SettingsOptions::decode(&serde_json::to_vec(&settings).unwrap()).unwrap();
        assert_eq!(settings.touch_control_mode(), TouchControlMode::Crosshair);
        assert_eq!(
            settings.touch_layout().position("mod-local"),
            Some([0.25, 0.5])
        );
        assert_eq!(settings.touch_layout().position("mod-foreign"), None);
        assert_eq!(settings.value(SettingId::Gamma), 65);
        assert!(settings.restore_touch_setup());
        assert_eq!(settings.touch_setup(), previous);
    }

    /// A Control mode edit is not a Restore step, so it returns with the setup Restore replaced.
    #[test]
    fn restore_skips_control_mode_edits_without_losing_them() {
        let mut settings = SettingsOptions::default();
        assert!(settings.switch_touch_profile(TouchProfile::Pvp));
        let classic = mode_index(TouchControlMode::Classic);
        settings.set(SettingId::TouchControlMode.index(), i32::from(classic));
        let edited = settings.touch_setup();
        assert!(settings.restore_touch_setup());
        assert_eq!(settings.touch_profile(), TouchProfile::Survival);
        assert!(settings.restore_touch_setup());
        assert_eq!(settings.touch_profile(), TouchProfile::Pvp);
        assert_eq!(settings.touch_setup(), edited);
    }

    /// Slots and codes carry no tap-to-toggle choice, so the player's own stays put.
    #[test]
    fn switching_and_importing_keep_the_tap_to_toggle_choices() {
        let mut settings = SettingsOptions::default();
        for id in [SettingId::TouchToggleSprint, SettingId::TouchToggleSneak] {
            settings.set(id.index(), 1);
        }
        assert!(settings.switch_touch_profile(TouchProfile::Bridging));
        let code = TouchProfile::Pvp.starter().share_code();
        let shared = TouchSetup::from_share_code(&code).unwrap();
        assert!(settings.apply_shared_touch_setup(shared));
        assert!(settings.restore_touch_setup());
        let gameplay = settings.user_settings().gameplay;
        assert!(gameplay.touch_toggle_sprint && gameplay.touch_toggle_sneak);
    }
}
