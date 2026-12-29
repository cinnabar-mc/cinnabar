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
fn an_open_panel_repeats_between_pointer_changes() {
    let mut harness = settled();
    let panel = mod_ui::test_support::sample_panel();
    harness.present(|presentation| {
        let ui = presentation.mod_ui_mut();
        ui.set_mod_panel(PanelUiOwner::Environment(0), Some(&panel))
            .unwrap();
        ui.set_mod_panel_open(true)
    });
    harness.assert_builds("opening the panel");
    harness.assert_idles("the open panel");
    for (what, pressed, held) in [
        ("hover", false, false),
        ("press", true, true),
        ("release", false, false),
    ] {
        let sample = |presentation: &mut UiPresentationRuntime, pressed| {
            presentation
                .mod_ui_mut()
                .update_mod_panel_pointer([40.0, 40.0], pressed, held)
                .is_some()
        };
        harness.present(|presentation| sample(presentation, pressed));
        harness.assert_builds(what);
        harness.present(|presentation| sample(presentation, false));
        harness.assert_repeats("unchanged panel pointer");
    }
    let cancel = |presentation: &mut UiPresentationRuntime| {
        presentation.mod_ui_mut().cancel_mod_panel_pointer_input()
    };
    harness.present(cancel);
    harness.assert_builds("leaving the window");
    harness.present(cancel);
    harness.assert_repeats("the pointer remains outside");
}

/// A worker finishing a head changes no input, so the held list must notice it by itself.
#[test]
fn a_held_player_list_builds_once_for_a_finished_head() {
    use render_model::actor::skin_portrait::PendingPortrait;
    let skin = render_api::StandardSkin {
        width: 64,
        height: 64,
        rgba8: [40, 100, 200, 255].repeat(64 * 64).into(),
        cape: None,
        geometry: None,
    };
    let list = |harness: &mut Harness, portrait: &PendingPortrait| {
        harness
            .change(|_, runtime| (runtime.session.player_roster).set_portraits(|_| Some(portrait)));
    };
    let mut harness = settled();
    let head = PendingPortrait::default();
    harness.change(|_, runtime| {
        let entry = ("Alex".into(), "11".into(), [1; 16]);
        runtime.session.player_roster.set_entries(vec![entry]);
        runtime.set_player_list_held(true);
        true
    });
    list(&mut harness, &head);
    harness.assert_changes("the held list", true);
    harness.assert_idles("a list waiting for its head");
    head.finish(&skin);
    harness.assert_changes("the finished head", true);
    harness.assert_idles("the drawn head");

    let hidden = PendingPortrait::default();
    list(&mut harness, &hidden);
    harness.assert_builds("a changed skin");
    harness.change(|_, runtime| {
        runtime.set_player_list_held(false);
        true
    });
    harness.assert_builds("the released list");
    hidden.finish(&skin);
    harness.assert_idles("a head finished for a hidden list");
}

#[test]
fn chat_repeats_between_blinks_and_rebuilds_at_the_edge() {
    use launcher::menu::settings_options::{CHAT_INPUT_OPTION, SettingsOptions};

    let mut harness = settled();
    // The minimal carrier only supplies the base screen for the Java editor.
    let mut settings = SettingsOptions::default();
    settings.set(CHAT_INPUT_OPTION.id.index(), CHAT_INPUT_OPTION.min);
    let settings = Arc::new(settings);
    harness.present(|presentation| {
        presentation.set_chat_settings_snapshot((Arc::clone(&settings), None))
    });
    harness.change(|player, runtime| {
        runtime.open_chat(player);
        true
    });
    harness.assert_builds("opening chat");
    harness.run(1_000, 16);
    assert!(
        harness
            .repeating
            .chat_hits()
            .iter()
            .any(|(hit, _)| *hit == ui_screens::chat_screen::ChatHit::TextInput),
        "the built-in chat editor must be present"
    );
    let period = ui_screens::chat_screen::CARET_BLINK_MILLIS;
    let edge = (harness.now / period + 2) * period;
    harness.now = edge - 100;
    harness.frame();
    harness.now = edge - 1;
    harness.assert_repeats("settled chat");
    let before = harness.revision();
    harness.now = edge;
    assert!(harness.frame());
    assert_ne!(harness.revision(), before, "the caret must blink");
    harness.now += 1;
    harness.assert_repeats("after the blink");
}
