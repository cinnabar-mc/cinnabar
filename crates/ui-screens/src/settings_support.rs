//! The Help Center prompt uses the pinned pack's authored rating prompt.

use json_ui::{DataSource, Scalar};
use ui_engine::engine::screen::{Translate, translated};

/// Populates vanilla's three feedback prompt bindings on the actual rating prompt.
pub fn help_data(data: &mut DataSource, translate: Translate<'_>) {
    data.set_strict(true);
    data.set_global(
        "#title",
        Scalar::Text(translated(
            translate,
            "feedbackPopup.title",
            "feedbackPopup.title",
        )),
    );
    data.set_global(
        "#ButtonName",
        Scalar::Text(translated(translate, "gui.feedbackYes", "gui.feedbackYes")),
    );
    data.set_global("#texture", Scalar::Text("textures/ui/rating_screen".into()));
}
