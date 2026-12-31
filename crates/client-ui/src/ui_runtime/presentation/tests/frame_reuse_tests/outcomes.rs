//! Publication reports how each frame was published and why it built.

use render_model::{UiPublication, UiRebuildCause};

use serde_json::json;

use super::layout_animation::showing;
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

/// An open workbench cannot advance the personal inventory's pending layout.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn idle_workbench_repeats_and_inventory_preparation_resumes_on_close() {
    let mut harness = Harness::new(
        || Some(crate::test_support::undrawn_container()),
        FrameReuse::Skip,
    )
    .unwrap();
    assert!(harness.round(true).0.is_some());
    assert!(harness.repeating.engine_inventory_preparation_pending());
    assert!(!harness.repeating.hud_settled_at(harness.now));

    let open = InventoryEvent::Open(protocol::ContainerOpenEvent {
        container: ContainerIdentity::window(7),
        window_type: protocol::WINDOW_TYPE_WORKBENCH,
        position: [0, 64, 0],
        runtime_entity_id: -1,
    });
    harness
        .runtime
        .enqueue_inventory_event(&mut harness.player, 1, 1, open)
        .unwrap();
    harness.runtime.drain_pending_inventory(&mut harness.player);
    assert!(harness.round(true).0.is_some());
    assert!(harness.repeating.engine_container_frame().is_some());
    assert!(!harness.repeating.hud_settled_at(harness.now));
    test_time::eventually("the idle workbench repeats", || {
        harness.round(false).0.is_none()
    });
    assert_eq!(
        harness.repeating.last_publication(),
        Some(UiPublication::Repeated)
    );

    let resolved = harness.repeating.engine_container_resolves();
    harness.change(|player, runtime| {
        runtime.close_inventory(player);
        true
    });
    assert!(harness.frame());
    assert!(harness.repeating.engine_container_resolves() > resolved);
}

/// Each animation cause points at other code, so a report must tell them apart.
#[test]
fn animation_rebuilds_name_what_moved() {
    let playing = |animation: serde_json::Value| {
        let hud = json!({"namespace":"hud","play":animation,"hud_screen":{"type":"screen",
            "controls":[{"stack":{"type":"stack_panel","size":[100,"100%c"],"controls":[
                {"notice":{"type":"label","text":"Notice","localize":false,
                    "anims":["@hud.play"]}}]}}]}});
        let mut harness = Harness::new(|| showing(&hud), FrameReuse::Skip).unwrap();
        assert!(harness.frame());
        harness.run(200, 20);
        harness.now += 20;
        harness
    };
    let fade = json!({"anim_type":"alpha","from":1,"to":0,"duration":2});
    playing(fade).assert_built_for(UiRebuildCause::AnimFade);
    let grow = json!({"anim_type":"size","from":[10,10],"to":[10,60],"duration":2});
    playing(grow).assert_built_for(UiRebuildCause::AnimReplay);
    let wait = json!({"anim_type":"wait","duration":0.22});
    playing(wait).assert_built_for(UiRebuildCause::AnimClock);

    let mut harness = Harness::new(fixture_presentation, FrameReuse::Skip).unwrap();
    let light = |harness: &mut Harness, brightness| {
        for presentation in [&mut harness.repeating, &mut harness.building] {
            presentation.hud_frame_mut().ambient_brightness = Some(brightness);
        }
    };
    light(&mut harness, 1.0);
    harness.run(1_000, 16);
    harness.assert_repeats("the lit HUD");
    light(&mut harness, 0.35);
    harness.assert_built_for(UiRebuildCause::AnimNative);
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
