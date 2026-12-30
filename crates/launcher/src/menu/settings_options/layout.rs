//! Typed sections and row membership for the shared settings registry.

use super::{
    SettingId,
    definitions::{SETTINGS_OPTIONS, SettingDefinition},
};

macro_rules! panels {
    ($($panel:ident),+ $(,)?) => {
        /// A group of ordered rows within a settings section.
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum SettingPanel { $($panel,)+ }

        impl SettingPanel {
            pub const ALL: &[Self] = &[$(Self::$panel,)+];
        }
    }
}

panels! {
AccessibilityGameplay,AccessibilityUi,VideoDisplay,VideoPerformance,VideoGraphics,VideoClouds,VideoCamera,VideoAccessibility,VideoHud,VideoCrosshair,Appearance,VideoRenderer,VideoOverview,Audio,Keyboard,Controller,Touch,Gyro,General,GeneralPause,GeneralNetwork,Replays,GlobalResources,Updates,ModUpdates,GeneralAdvanced,CreatorCoordinates,Chat,Discord,DiscordDetails,Privacy
}

/// Derives ordered rows once and rejects duplicate or missing row positions.
const fn panel_rows() -> [[Option<SettingId>; SETTINGS_OPTIONS.len()]; SettingPanel::ALL.len()] {
    let mut rows = [[None; SETTINGS_OPTIONS.len()]; SettingPanel::ALL.len()];
    let mut index = 0;
    while index < SETTINGS_OPTIONS.len() {
        let definition = SETTINGS_OPTIONS[index];
        let mut placement = 0;
        while placement < definition.section.len() {
            let (panel, order) = definition.section[placement];
            let cell = &mut rows[panel as usize][order as usize];
            assert!(cell.is_none(), "duplicate settings panel row");
            *cell = Some(definition.id);
            placement += 1;
        }
        index += 1;
    }
    let mut panel = 0;
    while panel < rows.len() {
        let mut gap = false;
        let mut row = 0;
        while row < rows[panel].len() {
            if rows[panel][row].is_none() {
                gap = true;
            } else {
                assert!(!gap, "missing settings panel row");
            }
            row += 1;
        }
        panel += 1;
    }
    rows
}

static PANEL_ROWS: [[Option<SettingId>; SETTINGS_OPTIONS.len()]; SettingPanel::ALL.len()] =
    panel_rows();

impl SettingPanel {
    /// Returns the settings category that owns this panel, including custom client tabs.
    pub const fn section(self) -> super::super::settings_sections::SettingSection {
        use super::super::settings_sections::SettingSection;
        match self {
            Self::AccessibilityGameplay | Self::AccessibilityUi => SettingSection::Accessibility,
            Self::Appearance => SettingSection::Appearance,
            Self::VideoDisplay
            | Self::VideoPerformance
            | Self::VideoGraphics
            | Self::VideoClouds
            | Self::VideoCamera
            | Self::VideoAccessibility
            | Self::VideoHud
            | Self::VideoCrosshair
            | Self::VideoRenderer
            | Self::VideoOverview => SettingSection::Video,
            Self::Audio => SettingSection::Sound,
            Self::Keyboard => SettingSection::KeyboardAndMouse,
            Self::Controller => SettingSection::ControllerAndSwitch,
            Self::Touch => SettingSection::Touch,
            Self::Gyro => SettingSection::Gyro,
            Self::General
            | Self::GeneralPause
            | Self::GeneralNetwork
            | Self::Replays
            | Self::GeneralAdvanced => SettingSection::General,
            Self::GlobalResources => SettingSection::GlobalTexturePack,
            Self::Updates | Self::ModUpdates => SettingSection::Updates,
            Self::CreatorCoordinates => SettingSection::Creator,
            Self::Chat => SettingSection::Chat,
            Self::Discord | Self::DiscordDetails => SettingSection::Discord,
            Self::Privacy => SettingSection::Privacy,
        }
    }

    /// Returns registered rows in display order without allocating during painting.
    pub fn options(self) -> impl Iterator<Item = &'static SettingDefinition> {
        PANEL_ROWS[self as usize]
            .iter()
            .take_while(|id| id.is_some())
            .flatten()
            .map(|id| &SETTINGS_OPTIONS[id.index()])
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum VideoTab {
    #[default]
    Overview,
    Display,
    Performance,
    Graphics,
    Camera,
    Hud,
}

impl VideoTab {
    pub const ALL: [Self; 6] = [
        Self::Overview,
        Self::Display,
        Self::Performance,
        Self::Graphics,
        Self::Camera,
        Self::Hud,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Display => "Display",
            Self::Performance => "Performance",
            Self::Graphics => "Graphics",
            Self::Camera => "Camera",
            Self::Hud => "HUD",
        }
    }
}

impl SettingPanel {
    pub fn video_tab(self) -> Option<VideoTab> {
        Some(match self {
            Self::VideoOverview => VideoTab::Overview,
            Self::VideoDisplay | Self::VideoRenderer => VideoTab::Display,
            Self::VideoPerformance => VideoTab::Performance,
            Self::VideoGraphics | Self::VideoClouds => VideoTab::Graphics,
            Self::VideoCamera | Self::VideoAccessibility => VideoTab::Camera,
            Self::VideoHud | Self::VideoCrosshair => VideoTab::Hud,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SettingsFilter {
    #[default]
    All,
    Favorites,
    Modified,
}

impl SettingsFilter {
    /// Whether a query or filter replaces the selected settings category with results.
    pub fn search_active(self, query: &str) -> bool {
        self != Self::All || !query.trim().is_empty()
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "Search results",
            Self::Favorites => "Favorites",
            Self::Modified => "Modified only",
        }
    }
}
