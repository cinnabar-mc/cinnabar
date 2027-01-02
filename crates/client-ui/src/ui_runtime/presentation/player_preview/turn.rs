//! Dolls that turn by themselves, as `rotation: auto` asks.

use std::collections::BTreeMap;

use serde_json::Value;

use super::{PreviewView, controller};
use crate::ui_runtime::presentation::frame_clock::FrameClock;

/// Our own rate: no reference states the native one.
const AUTO_DEGREES_PER_SECOND: f64 = 36.0;

/// How a painted player renderer asked to show the model.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PreviewRequest {
    pub(crate) view: PreviewView,
    /// Whether the doll keeps turning from `view`'s yaw.
    pub(crate) turns: bool,
}

impl PreviewRequest {
    /// `view` as `renderer` with `data` turns it. A pack holds an `auto` doll still through its
    /// `#skin_rotation`.
    pub(crate) fn new(view: PreviewView, renderer: &str, data: &BTreeMap<String, Value>) -> Self {
        let turns = renderer == "paper_doll_renderer"
            && controller::rotation(data) == Some("auto")
            && data.get("#skin_rotation").and_then(Value::as_bool) != Some(false);
        Self { view, turns }
    }
}

/// When the turning doll of one surface started, while it shows.
#[derive(Default)]
pub(crate) struct AutoTurn(Option<f64>);

impl AutoTurn {
    /// The view `request` shows now. A doll starts from its authored yaw when it appears.
    pub(crate) fn view(&mut self, request: PreviewRequest, clock: &FrameClock) -> PreviewView {
        if !request.turns {
            self.stop();
            return request.view;
        }
        let now = clock.seconds();
        let started = *self.0.get_or_insert(now);
        let turned = (now - started) * AUTO_DEGREES_PER_SECOND;
        request.view.turned(turned.rem_euclid(360.0) as f32)
    }

    /// Forgets the turn once no doll shows it.
    pub(crate) fn stop(&mut self) {
        self.0 = None;
    }

    /// Whether the surface's doll is turning, so its pose changes with every frame.
    pub(crate) fn turning(&self) -> bool {
        self.0.is_some()
    }
}
