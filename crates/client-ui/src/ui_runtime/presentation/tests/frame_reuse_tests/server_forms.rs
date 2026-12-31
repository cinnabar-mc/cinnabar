//! A settled server form repeats its frame until input, an image or an animation changes it. The
//! harness checks every frame, repeated or built, against one that always builds.

use json_ui::{ButtonInput, HitKind, HitRegion, InputMode};
use protocol::{
    FormButtonImage, FormKind, FormRequestEvent, FormText, ServerFormModel, TextMenuForm,
};
use serde_json::{Value, json};
use ui_engine::sources::RemoteImage;

use super::*;

/// The fixture whose server restyles its form buttons as `button`, beside `definitions`.
fn restyled(button: &Value, definitions: &Value) -> Option<UiPresentationRuntime> {
    let mut form = json!({"namespace":"server_form","form_button":button});
    form.as_object_mut()
        .unwrap()
        .extend(definitions.as_object().unwrap().clone());
    let mut presentation = fixture_presentation()?;
    presentation.set_server_ui_pack(&ServerUiPack {
        ui_layers: vec![vec![(
            "ui/server_form.json".into(),
            form.to_string().into_bytes(),
        )]],
        ..Default::default()
    });
    Some(presentation)
}

/// A session that settled in the world, then opened a menu of three buttons with `images`.
fn opened(
    presentation: impl Fn() -> Option<UiPresentationRuntime>,
    images: Vec<Option<FormButtonImage>>,
) -> Harness {
    let mut harness = Harness::new(presentation, FrameReuse::Skip).unwrap();
    harness.frame();
    harness.run(1_000, 100);
    admit_menu(&mut harness, images);
    assert!(harness.frame(), "the opened form builds");
    assert_eq!(harness.hits().len(), 3, "the engine draws the form");
    harness
}

/// Admit the menu without publishing it, so tests can observe its first frame.
fn admit_menu(harness: &mut Harness, images: Vec<Option<FormButtonImage>>) {
    admit_buttons(harness, ["A", "B", "C"].map(FormText::from).into(), images);
}

/// Opens an action form with the supplied wire-order labels and images.
fn admit_buttons(
    harness: &mut Harness,
    buttons: Arc<[FormText]>,
    images: Vec<Option<FormButtonImage>>,
) {
    harness.change(|_, runtime| {
        let session = runtime.session_id();
        let model = ServerFormModel::TextMenu(TextMenuForm {
            title: FormText::from("Menu"),
            content: FormText::from(""),
            buttons,
            button_images: images.into(),
            omitted_images: 0,
        });
        let event = FormRequestEvent {
            form_id: 3,
            kind: FormKind::Menu,
            title: None,
            json: "{}".into(),
            model,
        };
        runtime.server_forms_mut().admit(event, 1, session, false);
        true
    });
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_large_stock_icon_menu_prepares_before_exposing_hits() {
    let mut harness = Harness::new(fixture_presentation, FrameReuse::Skip).unwrap();
    harness.frame();
    let image = FormButtonImage::Path("textures/ui/icon_recipe_item".into());
    let rows = 64;
    admit_buttons(
        &mut harness,
        vec![FormText::from("Join game"); rows].into(),
        vec![Some(image); rows],
    );
    let id = harness.runtime.server_forms().active().unwrap().identity;
    assert!(harness.round(true).0.is_some());
    assert!(harness.repeating.projections.form.preparing);
    assert!(!harness.repeating.hud_settled_at(harness.now));
    assert!(harness.repeating.form_engine_frame(id).is_none());
    test_time::eventually("stock menu layout", || {
        let published = harness.round(false).0.is_some();
        published && harness.repeating.form_engine_frame(id).is_some()
    });
    assert_eq!(harness.hits().len(), rows);
    assert!(!harness.repeating.hud_settled_at(harness.now));
}

/// A live pack may finish between publications. Input sees neither old nor partial
/// geometry, and the completed layout wakes publication even with a stationary clock.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_live_action_menu_wakes_a_repeating_frame_with_current_hits() {
    let mut harness = Harness::new(fixture_presentation, FrameReuse::Skip).unwrap();
    let catalog = Arc::clone(harness.repeating.engine.as_ref().unwrap().catalog());
    harness.runtime.set_server_ui(Some(Arc::new(ServerUiPack {
        catalog: Some(catalog),
        ..Default::default()
    })));
    harness.frame();
    harness.run(1000, 100);
    admit_menu(&mut harness, Vec::new());
    let id = harness.runtime.server_forms().active().unwrap().identity;
    assert!(harness.round(true).0.is_some());
    assert!(harness.repeating.projections.form.preparing);
    assert!(harness.repeating.form_engine_frame(id).is_none());
    assert!(harness.repeating.form_button_count(id).is_none());
    test_time::eventually("live menu hit regions", || {
        let published = harness.round(false).0.is_some();
        if harness.repeating.form_engine_frame(id).is_none() {
            return false;
        }
        assert!(published);
        true
    });
    assert!(!harness.repeating.projections.form.preparing);
    assert_eq!(harness.hits().len(), 3);
}

impl Harness {
    /// The open form's hit regions.
    fn hits(&self) -> std::sync::Arc<[HitRegion]> {
        let identity = self.runtime.server_forms().active().unwrap().identity;
        let frame = self.repeating.form_engine_frame(identity).unwrap();
        frame.hits.clone()
    }

    /// Form paints the repeating presentation ran.
    fn form_paints(&self) -> usize {
        self.repeating.engine.as_ref().unwrap().form_paints()
    }

    /// Checks frames repeat as time passes, once textures the last build loaded have landed.
    fn assert_form_repeats(&mut self, what: &str) {
        self.run(48, 16);
        let (repeats, paints) = (self.repeats, self.form_paints());
        self.run(320, 16);
        assert_eq!(self.repeats, repeats + 20, "{what} must repeat");
        assert_eq!(self.form_paints(), paints, "{what} must not paint");
    }

    /// Checks frames keep building with nothing changed, reusing the form's paint.
    fn assert_form_stays_live(&mut self, what: &str) {
        self.run(48, 16);
        let paints = self.form_paints();
        for _ in 0..5 {
            self.now += 16;
            assert!(self.frame(), "{what} must keep building");
        }
        assert_eq!(self.form_paints(), paints, "{what} must reuse its paint");
    }
}

#[test]
fn an_idle_form_repeats_and_hover_and_focus_build_it_again() {
    let button = json!({"default_control":"rest","hover_control":"lit","controls":[
        {"rest":{"type":"image","color":[1,0,0]}},{"lit":{"type":"image","color":[0,1,0]}}]});
    let mut harness = opened(|| restyled(&button, &json!({})), Vec::new());
    harness.assert_form_repeats("the idle form");
    let hits = harness.hits();
    for region in &hits[..2] {
        harness.change(|_, runtime| {
            let view = &mut runtime.server_forms_mut().engine_mut().view;
            view.hovered = Some(region.key.clone());
            true
        });
        harness.assert_changes("hover", true);
        harness.assert_form_repeats("the hovered form");
    }
    let paints = harness.form_paints();
    harness.change(|_, runtime| {
        let view = &mut runtime.server_forms_mut().engine_mut().view;
        view.focused = Some(hits[2].key.clone());
        true
    });
    harness.assert_changes("focus", false);
    assert_eq!(harness.form_paints(), paints + 1, "focus paints");
    harness.assert_form_repeats("the focused form");
}

#[test]
fn an_animated_form_builds_every_frame_until_it_settles() {
    let button = json!({"propagate_alpha":true,"anims":["@server_form.entrance"]});
    let entrance = json!({"entrance":{"anim_type":"alpha","from":0,"to":1,"duration":1}});
    let mut harness = opened(|| restyled(&button, &entrance), Vec::new());
    for _ in 0..9 {
        let paints = harness.form_paints();
        harness.now += 100;
        assert!(harness.frame(), "a fading form builds at {}", harness.now);
        assert_eq!(harness.form_paints(), paints + 1);
    }
    harness.run(300, 100);
    harness.assert_form_repeats("the settled form");
}

#[test]
fn a_combat_overlay_fade_does_not_wake_between_display_samples() {
    let button = json!({"propagate_alpha":true,"anims":["@server_form.entrance"]});
    let entrance = json!({"entrance":{"anim_type":"alpha","from":0,"to":1,"duration":1}});
    let mut harness = opened(|| restyled(&button, &entrance), Vec::new());
    harness.present(|p| p.set_hud_refresh(render_model::FrameRate::from_hz(75)));
    harness.run(100, 10);
    let mut wakes = 0;
    for _ in 0..400 {
        harness.now += 1;
        if harness.frame() {
            assert_eq!(
                harness.now,
                harness.repeating.time.clock.hud_sample(harness.now)
            );
            wakes += 1;
        }
        assert!(!harness.frame(), "duplicate millisecond");
    }
    assert_eq!(wakes, 30);
}

#[test]
fn a_selected_edit_box_keeps_building_and_paints_only_its_blinks() {
    let edit_box = json!({"type":"edit_box","size":[200,30],"text_control":"display",
        "max_length":50,
        "button_mappings":[{"from_button_id":"button.menu_select",
            "to_button_id":"button.text_edit_box_selected","mapping_type":"pressed",
            "handle_select":true,"handle_deselect":false}],
        "controls":[{"display":{"type":"label","text":"A","size":[200,30]}}]});
    let mut harness = opened(|| restyled(&edit_box, &json!({})), Vec::new());
    harness.assert_form_repeats("the unselected box");
    let hits = harness.hits();
    let edit = hits
        .iter()
        .find(|hit| hit.kind == HitKind::EditBox)
        .unwrap();
    harness.change(|_, runtime| {
        let engine = runtime.server_forms_mut().engine_mut();
        engine.view.focused = Some(edit.key.clone());
        engine.dispatcher.button(
            &hits,
            &mut engine.view,
            ButtonInput {
                id: "button.menu_select",
                down: true,
                point: None,
                mode: InputMode::Gamepad,
                now: 0.0,
            },
        );
        true
    });
    harness.assert_changes("selection", false);
    harness.assert_form_stays_live("the selected box");
    for _ in 0..2 {
        let paints = harness.form_paints();
        harness.change(|_, runtime| {
            let engine = runtime.server_forms_mut().engine_mut();
            engine.dispatcher.tick(&hits, &mut engine.view, 0.31)
        });
        assert!(harness.changed, "the caret flips");
        harness.assert_changes("a blink", false);
        assert_eq!(harness.form_paints(), paints + 1, "a blink paints");
        harness.assert_form_stays_live("the resting caret");
    }
}

#[test]
fn a_form_image_finishing_its_download_reaches_the_frame() {
    let download = Arc::new(Download(std::sync::Mutex::new(RemoteImage::Loading)));
    let shared = Arc::clone(&download);
    let button_image = FormButtonImage::Url("https://example.invalid/form.png".into());
    let mut harness = opened(
        move || fixture_presentation_with(shared.clone()),
        vec![Some(button_image)],
    );
    harness.assert_form_stays_live("the loading image");
    let loading = harness.revision();
    let mut bytes = Vec::new();
    image::RgbaImage::from_pixel(16, 16, image::Rgba([200, 30, 30, 255]))
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
    download.set(RemoteImage::Ready(bytes.into()));
    harness.run(64, 16);
    assert_ne!(harness.revision(), loading, "the image draws");
    harness.assert_form_repeats("the loaded form");
}
