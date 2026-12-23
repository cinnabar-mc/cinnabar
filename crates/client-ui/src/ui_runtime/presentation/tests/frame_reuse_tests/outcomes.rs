//! Publication reports how each frame was published and why it built.

use render_model::{UiPublication, UiRebuildCause};

use super::*;

impl Harness {
    /// Publishes a frame at the same time and checks why it built.
    fn assert_built_for(&mut self, cause: UiRebuildCause) {
        // One round only: later ones would service background work under their own causes.
        let changed = std::mem::take(&mut self.changed);
        let (built, _) = self.round(changed);
        assert!(built.is_some(), "{} builds", cause.name());
        assert_eq!(
            self.repeating.last_publication(),
            Some(UiPublication::Built(cause.into()))
        );
    }
}

/// A report naming the wrong cause would send an optimisation to the wrong system.
#[test]
fn publications_name_what_made_them_build() {
    let mut harness = Harness::new(fixture_presentation, FrameReuse::Skip).unwrap();
    harness.preview.ready = true;
    assert_eq!(harness.repeating.last_publication(), None);
    harness.run(1_000, 16);
    harness.assert_repeats("idle");
    assert_eq!(
        harness.repeating.last_publication(),
        Some(UiPublication::Repeated)
    );

    harness.changed = true;
    harness.assert_built_for(UiRebuildCause::UiRuntime);
    harness.size = [1024, 600];
    harness.assert_built_for(UiRebuildCause::Viewport);
    harness.preview.hands = true;
    harness.assert_built_for(UiRebuildCause::PlayerPreview);
    harness.repeating.forget_built_frame();
    harness.assert_built_for(UiRebuildCause::FirstFrame);
    harness.repeating.set_frame_reuse(FrameReuse::Off);
    harness.assert_built_for(UiRebuildCause::ReuseCheck);
}

/// A rejected frame published nothing, so it must not count as the one before it.
#[test]
fn a_rejected_frame_has_no_publication() {
    let mut harness = Harness::new(fixture_presentation, FrameReuse::Skip).unwrap();
    assert!(harness.frame());
    assert!(harness.repeating.last_publication().is_some());
    let prepared = PendingUiPublication {
        inventory: harness
            .runtime
            .capture_presentation_inventory(&harness.player),
        preview: PreviewCapture {
            skin: None,
            ..harness.preview
        },
        item_icons: (None, None),
        now_millis: harness.now,
        physical_size: [0, 0],
        dpi_scale: DpiScale::new(1.0).unwrap(),
    };
    let rejected = crate::ui_runtime::presentation::render_prepared_ui(
        &harness.player,
        &mut harness.runtime,
        &mut harness.repeating,
        prepared,
        Default::default(),
    );
    assert!(rejected.is_err());
    assert_eq!(harness.repeating.last_publication(), None);
}
