//! Native layout editing of the touch controls' bounded previews.

mod actions;
mod data;
mod feedback;
mod history;
mod host;
mod host_geometry;
mod input;
mod paint;
mod snapping;
mod style;
use style::EditorStyle;
mod template;

#[cfg(test)]
mod amendment_render_tests;

use crate::mod_widgets::template as cards;
use json_ui::{Catalog, Context, DataSource, Scalar, ViewState};
use std::sync::Arc;
use ui::{
    FONT_DESIGN_PIXEL_TEXELS,
    mod_hud::{EditorResult, Hud},
};
use ui_engine::frame::EngineFrame;
use ui_engine::{
    cached_screen::CachedScreen,
    engine::{FormEngine, ScreenArt, screen::PaintFrame},
};

const SCREEN: &str = "cinnabar_hud_editor.layout";
const GUIDE_WIDTH: f64 = 0.75;
/// Distance pill height and horizontal text padding, in GUI pixels.
const MEASUREMENT_PILL_HEIGHT: f64 = 9.;
const MEASUREMENT_PILL_PADDING: f64 = 4.;
/// Distance label font scale (about 3.5 px glyphs) and a digit advance that covers it.
const MEASUREMENT_FONT_SCALE: f64 = 0.45;
const MEASUREMENT_DIGIT_ADVANCE: f64 = 3.;
const AXIS_SNAP_DISTANCE: f64 = 6.;
const GEOMETRY_EPSILON: f64 = 0.001;

/// A host-owned layout transaction sharing preview geometry, snapping, history and editor chrome.
pub struct HudEditor {
    draft: Hud,
    history: history::History,
    /// Whether the draft still includes a reset, for its saved result.
    reset: bool,
    grid: bool,
    snap: bool,
    bypass_snap: bool,
    data_dirty: bool,
    snap_dirty: bool,
    selected: Option<usize>,
    /// Card whose bounds or resize handle was under the pointer at its last event.
    hovered: Option<usize>,
    drag: Option<input::Drag>,
    open: bool,
    result: Option<EditorResult>,
    viewport: [f64; 2],
    toolbar_scale: f64,
    catalog: Option<Arc<Catalog>>,
    screen: CachedScreen,
    data: Arc<DataSource>,
    frame: Option<EngineFrame>,
    view: ViewState,
}
