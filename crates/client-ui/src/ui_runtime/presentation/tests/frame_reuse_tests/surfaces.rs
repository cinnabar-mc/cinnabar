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

    /// The opacity the repeating presentation's mod surface last gave its box.
    fn surface_opacity(&self) -> f64 {
        let bindings = self
            .repeating
            .mod_ui()
            .hud_surface_bindings(PanelUiOwner::Environment(0))
            .unwrap();
        let json_ui::Scalar::Num(alpha) = bindings["#fade"] else {
            panic!("expected a numeric opacity");
        };
        alpha
    }

    /// Starts a 200 ms transition through `change` one millisecond after a HUD sample, then
    /// checks frames build only on samples and on the millisecond it ends. `settled` reads
    /// whether the transition is over.
    fn assert_ends_between_samples(
        &mut self,
        change: impl Fn(&mut UiPresentationRuntime) -> bool,
        settled: impl Fn(&Self) -> bool,
    ) {
        let step = json_ui::Animator::HUD_STEP_MILLIS;
        self.now += step - self.now % step + 1;
        self.present(change);
        assert!(self.frame());
        let end = self.now + 200;
        assert!(!end.is_multiple_of(step));
        while self.now < end {
            self.now += 1;
            let due = self.now == end || self.now.is_multiple_of(step);
            assert_eq!(self.frame(), due, "at {} of {end} ms", self.now);
            assert_eq!(settled(self), self.now == end, "at {} ms", self.now);
        }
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

#[test]
fn the_static_experience_indicator_waits_for_its_next_text_change() {
    let mut harness = settled();
    for label in ["First", "Second"] {
        harness.present(|presentation| {
            presentation
                .mod_ui_mut()
                .set_experience_chrome(Some(label), false)
                .unwrap();
            true
        });
        harness.assert_builds("indicator text");
        harness.assert_idles("unchanged indicator");
    }
}

#[test]
fn experience_prompt_repaints_the_review_result_then_repeats() {
    let mut harness = settled();
    harness.present(|presentation| {
        presentation
            .mod_ui_mut()
            .set_experience_chrome(Some("Example"), true)
            .unwrap();
        true
    });
    assert!(harness.frame());
    assert!(harness.repeating.mod_ui().experience_approval_ready());
    assert!(harness.frame(), "show the newly enabled button");
    harness.assert_idles("reviewed disclosure");
}

/// A client part keeps its last closed template installed so it can reopen without reloading.
#[test]
fn a_cached_modal_only_ticks_while_open_over_gameplay() {
    use mod_ui::experience_modal::ExperienceModal;
    use server_experience::screen;

    let mut harness = settled();
    let files = Arc::new(screen::Files {
        namespace: "demo".into(),
        templates: std::collections::BTreeMap::from([(
            "ui/terminal.json".into(),
            br#"{"namespace":"demo","terminal":{"type":"panel","controls":[
                {"title":{"type":"label","text":"Terminal","localize":false}}]}}"#
                .to_vec(),
        )]),
        textures: Vec::new(),
    });
    let mut modal = screen::Modal::default();
    for open in [true, false, true] {
        modal.open(open.then(|| "ui/terminal.json".into()));
        harness.present(|presentation| {
            presentation.set_experience_modal(Some(ExperienceModal {
                bundle: "demo",
                files: &files,
                modal: &modal,
            }));
            true
        });
        harness.now += 1;
        assert!(harness.frame());
        assert_eq!(harness.repeating.mod_ui().experience_modal_shown(), open);
        assert!(!harness.frame(), "same millisecond, open={open}");
        for _ in 0..=json_ui::Animator::HUD_STEP_MILLIS {
            harness.now += 1;
            let due = open
                && harness
                    .now
                    .is_multiple_of(json_ui::Animator::HUD_STEP_MILLIS);
            assert_eq!(harness.frame(), due, "at {}, open={open}", harness.now);
        }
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

/// The new target arrives between samples. Its easing must not start on the preceding grid line.
#[test]
fn hud_surface_retargets_at_input_time_and_holds_between_samples() {
    let mut harness = settled();
    let shown = surface(1.0);
    harness.present(|p| publish(p, 1, &shown));
    harness.assert_builds("first surface");
    let step = json_ui::Animator::HUD_STEP_MILLIS;
    harness.now += step - harness.now % step;
    let start = harness.now + step - 1;
    harness.now = start;
    let faded = surface(0.0);
    harness.present(|p| publish(p, 2, &faded));
    assert!(harness.frame());
    for ms in 1..=step * 2 {
        harness.now = start + ms;
        assert_eq!(harness.frame(), harness.now.is_multiple_of(step));
        assert!(!harness.frame());
        if ms == 1 {
            let alpha = harness.surface_opacity();
            assert!(
                (alpha - 0.995).abs() < 1e-6,
                "one millisecond into the fade: {alpha}"
            );
        }
    }
}

/// A tween that ends between samples settles on that millisecond, not on the next sample.
#[test]
fn a_hud_surface_transition_settles_on_its_own_millisecond() {
    let mut harness = settled();
    let (shown, hidden) = (surface(1.0), surface(0.0));
    harness.present(|p| publish(p, 1, &shown));
    harness.assert_builds("the surface");
    harness.assert_idles("the surface");
    harness.assert_ends_between_samples(
        |p| publish(p, 2, &hidden),
        |harness| harness.surface_opacity() == 0.0,
    );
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

/// Opens a panel over the gameplay HUD whose one surface fades out over 0.2 seconds on closing.
fn open_fading_panel(harness: &mut Harness) {
    let mut panel = mod_ui::test_support::sample_panel();
    panel.motion = true;
    panel.show_gameplay_hud = true;
    panel.controls.clear();
    panel.surface = Arc::unwrap_or_clone(surface(1.0));
    panel.surface.transitions.get_mut("#fade").unwrap().exit =
        Some(ui::mod_panel::SurfaceValue::Number(0.0));
    harness.present(|presentation| {
        let ui = presentation.mod_ui_mut();
        ui.set_mod_panel(PanelUiOwner::Environment(0), Some(&panel))
            .unwrap();
        ui.set_mod_panel_open(true)
    });
    harness.assert_builds("opening the panel");
    harness.run(320, 16);
}

/// A closing panel leaves when its exit ends, even between samples.
#[test]
fn a_closing_panel_leaves_on_the_millisecond_its_exit_ends() {
    let mut harness = settled();
    open_fading_panel(&mut harness);
    harness.assert_ends_between_samples(
        |p| p.mod_ui_mut().set_mod_panel_open(false),
        |harness| !harness.repeating.mod_ui().mod_panel_painting(),
    );
    harness.run(64, 16);
    harness.assert_repeats("finished panel exit");
}

#[test]
fn closing_panel_eases_over_gameplay_only_on_hud_samples() {
    let mut harness = settled();
    open_fading_panel(&mut harness);
    harness.present(|p| p.mod_ui_mut().set_mod_panel_open(false));
    harness.now += 1;
    assert!(harness.frame());
    assert!(harness.repeating.mod_ui().mod_panel_painting());
    let step = json_ui::Animator::HUD_STEP_MILLIS;
    for _ in 0..step * 2 {
        harness.now += 1;
        assert_eq!(harness.frame(), harness.now.is_multiple_of(step));
    }
    harness.run(320, 16);
    assert!(!harness.repeating.mod_ui().mod_panel_painting());
    harness.assert_repeats("finished panel exit");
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
