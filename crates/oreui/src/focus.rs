//! Focus regions retain the native landmark hierarchy independently of pointer clipping.

use super::paint::{Bounds, Canvas};
use launcher::menu::{
    MenuAction,
    view::{SettingsFocusAxis, SettingsFocusLandmark},
};
use ui_engine::engine::{rect, screen::PaintError};

pub(super) const SCREEN: u16 = 0;
pub(super) const HEADER: u16 = 1;
pub(super) const CONTENT: u16 = 2;
pub(super) const SIDEBAR: u16 = 3;
pub(super) const DETAIL: u16 = 4;
pub(super) const PICKER: u16 = 5;
pub(super) const PICKER_HEADER: u16 = 6;
pub(super) const PICKER_BODY: u16 = 7;
pub(super) const SIDEBAR_SCROLL: u16 = 8;
pub(super) const PICKER_SCROLL: u16 = 9;
pub(super) const SEARCH: u16 = 10;
pub(super) const RESTART_BAR: u16 = 11;
pub(super) const SEARCH_RESULTS: u16 = 12;
pub(super) const UNDO_BAR: u16 = 13;
pub(super) const PLAY_TABS: u16 = 14;
pub(super) const WORLD_ACTIONS: u16 = 15;
const TAB_BASE: u16 = 16;

pub(super) fn tab(section: u8) -> u16 {
    TAB_BASE + u16::from(section) * 2
}

/// The focus regions drawn so far, and the one that new regions and targets nest in.
#[derive(Default)]
pub(super) struct Landmarks {
    pub(super) regions: Vec<SettingsFocusLandmark>,
    pub(super) parent: Option<u16>,
    /// Controls outside the scroll view whose columns they share.
    pinned: Vec<MenuAction>,
}

impl Landmarks {
    /// Keeps focus on `controls` from scrolling the view beside them.
    pub(super) fn pin(&mut self, controls: impl IntoIterator<Item = MenuAction>) {
        self.pinned.extend(controls);
    }

    pub(super) fn is_pinned(&self, control: MenuAction) -> bool {
        self.pinned.contains(&control)
    }

    /// The region being drawn.
    fn current(&mut self) -> Option<&mut SettingsFocusLandmark> {
        let parent = self.parent;
        self.regions
            .iter_mut()
            .find(|region| Some(region.id) == parent)
    }
}

impl Canvas<'_> {
    pub(super) fn begin_focus_region(
        &mut self,
        id: u16,
        bounds: Bounds,
        scroll_axis: Option<SettingsFocusAxis>,
        remember: bool,
    ) -> Result<Option<u16>, PaintError> {
        let parent = self.landmarks.parent;
        self.landmarks.regions.push(SettingsFocusLandmark {
            id,
            parent,
            bounds: rect(bounds[0], bounds[1], bounds[2], bounds[3])?,
            scroll_axis,
            delegate: None,
            delegate_landmark: None,
            remember,
            trap: false,
            focus_control_disabled: false,
        });
        self.landmarks.parent = Some(id);
        Ok(parent)
    }

    pub(super) fn focus_delegate(&mut self, action: Option<MenuAction>, landmark: Option<u16>) {
        if let Some(region) = self.landmarks.current() {
            region.delegate = action;
            region.delegate_landmark = landmark;
        }
    }

    pub(super) fn focus_trap(&mut self) {
        if let Some(region) = self.landmarks.current() {
            region.trap = true;
        }
    }

    pub(super) fn disable_focus_delegation(&mut self) {
        if let Some(region) = self.landmarks.current() {
            region.focus_control_disabled = true;
        }
    }

    pub(super) fn end_focus_region(&mut self, parent: Option<u16>) {
        self.landmarks.parent = parent;
    }

    pub(super) fn clear_focus_geometry(&mut self) {
        self.focus_hits.clear();
        self.focus_targets.clear();
        self.landmarks.regions.clear();
        self.landmarks.parent = None;
        self.landmarks.pinned.clear();
    }
}
