//! Mod surfaces and touch controls over an idle HUD repeat its frame until they change. The
//! harness checks every frame, repeated or built, against one that always builds.

use mod_ui::{ActorAuthority, PanelUiOwner, PublishedHudSurface};
use semantic_input::{TouchContact, touch};
use serde_json::json;
use ui::mod_panel::Surface;

use super::*;

/// The fixture HUD once its entrance animations settled and its frames repeat.
fn settled() -> Harness {
    let mut harness = Harness::new(fixture_presentation, FrameReuse::Skip).unwrap();
    harness.frame();
    harness.run(1_000, 16);
    harness.assert_repeats("the settled HUD");
    harness
}

impl Harness {
    /// Checks the next frame builds.
    fn assert_builds(&mut self, what: &str) {
        self.now += 16;
        assert!(self.frame(), "{what} must build");
    }

    /// Checks frames repeat as time passes, once textures the last build loaded have landed.
    fn assert_idles(&mut self, what: &str) {
        self.run(48, 16);
        let repeats = self.repeats;
        self.run(320, 16);
        assert_eq!(self.repeats, repeats + 20, "{what} must repeat");
    }
}

#[test]
fn an_unchanged_mod_label_repeats() {
    let mut harness = settled();
    for (text, changed) in [("First", true), ("First", false), ("Second", true)] {
        harness.present(|presentation| {
            let mod_ui = presentation.mod_ui_mut();
            assert_eq!(mod_ui.set_mod_label(Some(text)), Ok(changed));
            changed
        });
        if changed {
            harness.assert_changes(text, true);
        }
        harness.assert_idles(text);
    }
}

/// A HUD surface with one box, whose opacity eases to each new `fade` over 0.2 seconds.
fn surface(fade: f64) -> Arc<Surface> {
    let document = json!({"namespace":"layer","root":{"type":"panel","controls":[
        {"box":{"type":"custom","renderer":"cinnabar_rounded_rectangle","size":[40,20],
            "offset":[10,10],"anchor_from":"top_left","anchor_to":"top_left","color":[1,0,0,1],
            "bindings":[{"binding_name":"#fade","binding_name_override":"#alpha"}]}}]}});
    Arc::new(
        serde_json::from_value(
            json!({"screen":"layer.root","document":document.to_string(),
            "bindings":{"#fade":fade},"transitions":{"#fade":{"duration":0.2}}}),
        )
        .unwrap(),
    )
}

/// Publishes `surface` as one mod's layer at `revision`; whether that changed it.
fn publish(
    presentation: &mut UiPresentationRuntime,
    revision: u64,
    surface: &Arc<Surface>,
) -> bool {
    presentation
        .mod_ui_mut()
        .set_hud_surfaces(std::iter::once(PublishedHudSurface {
            owner: PanelUiOwner::Environment(0),
            revision,
            surface,
            authority: ActorAuthority::default(),
        }))
}

#[test]
fn a_hud_surface_builds_only_while_a_transition_moves_it() {
    let mut harness = settled();
    let (shown, faded) = (surface(1.0), surface(0.25));
    harness.present(|presentation| publish(presentation, 1, &shown));
    harness.assert_changes("the surface", true);
    harness.assert_idles("the surface");
    harness.present(|presentation| publish(presentation, 1, &shown));
    harness.assert_repeats("the same revision");
    harness.present(|presentation| publish(presentation, 2, &faded));
    // The frame that receives the value starts the 200 ms transition.
    for _ in 0..12 {
        harness.assert_builds("a moving surface");
    }
    harness.run(64, 16);
    harness.assert_idles("the settled surface");
}

#[test]
fn touch_controls_build_only_when_a_contact_changes() {
    let mut harness = settled();
    harness.present(|presentation| {
        presentation.enable_touch_controls(true);
        true
    });
    harness.assert_builds("the shown controls");
    harness.assert_idles("untouched controls");
    let stick = |x: f32| TouchContact {
        contact_id: 1,
        activity_sequence: 0,
        position: [0.2, 0.8],
        delta: [x, 0.0],
        hit_id: Some(touch::JOYSTICK),
    };
    for (what, contacts) in [
        ("a held stick", vec![stick(0.0)]),
        ("a moved stick", vec![stick(0.5)]),
        ("a lifted finger", Vec::new()),
    ] {
        harness.present(|presentation| presentation.set_touch_contacts(contacts.clone()));
        harness.assert_builds(what);
        harness.present(|presentation| presentation.set_touch_contacts(contacts.clone()));
        harness.assert_idles(what);
    }
}

#[test]
fn chat_repeats_between_blinks_and_rebuilds_at_the_edge() {
    let mut harness = settled();
    harness.change(|player, runtime| {
        runtime.open_chat(player);
        true
    });
    harness.assert_builds("opening chat");
    harness.run(1000, 16);
    let period = ui_screens::chat_screen::CARET_BLINK_MILLIS;
    let edge = (harness.now / period + 2) * period;
    harness.now = edge - 100;
    harness.frame();
    harness.now = edge - 1;
    harness.assert_repeats("settled chat");
    harness.now = edge;
    assert!(harness.frame());
    harness.now += 1;
    harness.assert_repeats("after the blink");
}
