//! `§k` text and toasts end a repeated frame only when their own timing moves them.

use render_model::FrameRate;
use serde_json::{Value, json};

use super::layout_animation::showing;
use super::*;
use crate::ui_runtime::presentation::frame::OBFUSCATION_STEP_MILLIS;

/// Runs `frames` of `step` milliseconds and returns how many built.
fn builds(harness: &mut Harness, frames: usize, step: u64) -> usize {
    (0..frames)
        .filter(|_| {
            harness.now += step;
            harness.frame()
        })
        .count()
}

/// The capture may request a paper doll that the pack does not paint.
#[test]
fn an_omitted_raster_preview_does_not_wake_the_idle_hud() {
    let mut harness = Harness::new(fixture_presentation, FrameReuse::Skip).unwrap();
    harness.preview.ready = true;
    harness.preview.shown = true;
    harness.present(|p| {
        p.gui_models.enabled = false;
        p.set_hud_refresh(FrameRate::from_hz(144))
    });
    assert!(!harness.repeating.hud_settled_at(harness.now));
    harness.frame();
    harness.run(1000, 20);
    let builds_before = harness.repeating.frames_built();
    for _ in 0..12 {
        harness.now += 8;
        assert!(harness.repeating.hud_settled_at(harness.now));
        assert!(!harness.frame());
    }
    assert_eq!(harness.repeating.frames_built(), builds_before);
    harness.repeating.forget_built_frame();
    assert!(!harness.repeating.hud_settled_at(harness.now));
}

#[test]
fn replay_probes_do_not_consume_motion_fades_or_toast_edges() {
    let motion = on_display(
        75,
        &json!({"anim_type":"offset","from":[0,0],"to":[100,0],"duration":10}),
    );
    let fade = on_display(
        75,
        &json!({"anim_type":"alpha","from":1,"to":0,"duration":0.971}),
    );
    for mut harness in [motion, fade, toasted(&json!([]))] {
        let edge = harness.repeating.time.clock.cadence().next(harness.now);
        assert!(harness.repeating.hud_settled_at(edge - 1));
        assert!(!harness.repeating.hud_settled_at(edge));
        assert!(harness.repeating.hud_settled_at(edge - 1));
        harness.now = edge;
        assert!(harness.frame());
    }
}

/// Compare every publication with an unconditional build, including duplicate milliseconds.
#[test]
fn display_paces_motion_and_glyphs_together_without_delaying_input() {
    let hud = json!({"namespace":"hud",
        "move":{"anim_type":"offset","from":[0,0],"to":[100,0],"duration":10},
        "fade":{"anim_type":"alpha","from":1,"to":0.25,"duration":10},
        "late":{"anim_type":"wait","duration":0.003,"next":"@hud.fade"},
        "later":{"anim_type":"wait","duration":0.009,"next":"@hud.move"},
        "hud_screen":{"type":"screen","controls":[
            {"chat":{"type":"label","text":"Chat","anims":["@hud.late"]}},
            {"notice":{"type":"label","text":"Notice","anims":["@hud.later"]}},
            {"secret":{"type":"label","text":"§kSecret","localize":false,
                "anims":["@hud.move","@hud.fade"]}}]}});
    let mut harness = Harness::new(|| showing(&hud), FrameReuse::Skip).unwrap();
    for (hz, step) in [
        (0, 8),
        (30, 33),
        (60, 16),
        (90, 11),
        (120, 8),
        (144, 6),
        (240, 4),
        (2_000, 1),
        (75, 13),
    ] {
        harness.present(|p| p.set_hud_refresh(FrameRate::from_hz(hz)));
        let clock = &harness.repeating.time.clock;
        assert_eq!(clock.cadence().next(0), step);
        assert_eq!(clock.glyph_roll(step.max(OBFUSCATION_STEP_MILLIS) - 1), 0);
    }
    assert!(harness.frame());
    harness.run(200, 10);
    let start = harness.now;
    let mut wakes = 0;
    for frame in 1..=1_500 {
        let previous = harness.now;
        harness.now = start + frame * 1_000 / 1_500;
        let due = previous != harness.now && harness.now == start + (wakes as u64 + 1) * 1_000 / 75;
        let published = harness.frame();
        assert_eq!(published, due, "at {} ms", harness.now);
        wakes += usize::from(published);
    }
    assert_eq!(wakes, 75);
    harness.now += 1;
    assert_eq!(
        harness.repeating.time.clock.hud_sample(harness.now),
        start + 1_000
    );
    harness.change(|_, runtime| {
        runtime.session.hud.set_experience(17, 0.25);
        true
    });
    assert!(harness.frame(), "a discrete change between samples");
    assert!(!harness.frame());
    harness.present(|p| p.set_hud_refresh(None));
    assert!(
        harness.frame(),
        "changing displays retires the old deadline"
    );
    assert_eq!(harness.repeating.time.clock.cadence().next(0), 8);
}

/// One-shot chain boundaries keep their own time between display samples.
#[test]
fn a_staggered_hud_fade_starts_and_finishes_between_refreshes() {
    let hud = json!({"namespace":"hud",
        "wait":{"anim_type":"wait","duration":0.207,"next":"@hud.fade"},
        "fade":{"anim_type":"alpha","from":1,"to":0,"duration":0.031},
        "hud_screen":{"type":"screen","controls":[
            {"notice":{"type":"label","text":"Notice","anims":["@hud.wait"]}}]}});
    let mut harness = Harness::new(|| showing(&hud), FrameReuse::Skip).unwrap();
    harness.present(|p| p.set_hud_refresh(FrameRate::from_hz(75)));
    harness.frame();
    harness.run(200, 1);
    assert!(harness.repeating.hud_settled_at(1_206));
    assert!(!harness.repeating.hud_settled_at(1_207));
    let mut wakes = Vec::new();
    for _ in 0..50 {
        harness.now += 1;
        if harness.frame() {
            wakes.push(harness.now);
        }
    }
    assert_eq!(wakes, [1_207, 1_213, 1_226, 1_238]);
}

/// A HUD label playing `animation` from its first frame, on a display refreshing at `hz`.
fn on_display(hz: u32, animation: &Value) -> Harness {
    let hud = json!({"namespace":"hud","play":animation,"hud_screen":{"type":"screen","controls":[
        {"notice":{"type":"label","text":"Notice","localize":false,"anims":["@hud.play"]}}]}});
    let mut harness = Harness::new(|| showing(&hud), FrameReuse::Skip).unwrap();
    harness.present(|p| p.set_hud_refresh(FrameRate::from_hz(hz)));
    assert!(harness.frame());
    harness.run(200, 10);
    harness
}

/// Motion capped below the display's own rate would judder on it.
#[test]
fn fast_displays_move_hud_motion_on_every_refresh() {
    for (hz, step) in [(144, 6), (240, 4)] {
        let mut harness = on_display(
            hz,
            &json!({"anim_type":"offset","from":[0,0],"to":[100,0],"duration":10}),
        );
        harness.now = 2_000;
        harness.frame();
        let start = harness.now;
        for refresh in 1..=u64::from(hz) / 2 {
            harness.now = start + refresh * 1_000 / u64::from(hz);
            assert!(harness.frame(), "{hz} Hz repeated refresh {refresh}");
        }
        // Rendering faster than the display adds no builds between its samples.
        for _ in 0..step * 4 {
            harness.now += 1;
            let due = harness.repeating.time.clock.hud_sample(harness.now) == harness.now;
            assert_eq!(harness.frame(), due, "{hz} Hz at {} ms", harness.now);
        }
    }
}

/// A faster display must never step a fade less often than a slower one.
#[test]
fn held_fades_step_on_every_display_sample() {
    // An odd duration in milliseconds keeps each sampled alpha off a rounding boundary.
    let fade = json!({"anim_type":"alpha","from":1,"to":0,"duration":0.971});
    let mut slower = 0;
    for hz in [30, 60, 75, 90, 120, 144, 240] {
        let mut harness = on_display(hz, &fade);
        let mut steps = 0;
        for _ in 0..240 {
            harness.now += 1;
            let moved = harness.frame();
            let due = harness.repeating.time.clock.hud_sample(harness.now) == harness.now;
            assert_eq!(moved, due, "{hz} Hz at {} ms", harness.now);
            steps += usize::from(moved);
        }
        assert!(
            steps > slower,
            "{hz} Hz stepped {steps} times, not {slower}"
        );
        slower = steps;
    }
}

/// Glyphs that re-rolled with the raw clock would build every frame the text shows.
#[test]
fn obfuscated_text_builds_only_when_it_re_rolls() {
    let hud = json!({"namespace":"hud","hud_screen":{"type":"screen","controls":[
        {"secret":{"type":"label","text":"§kSecret","localize":false}}]}});
    let mut harness = Harness::new(|| showing(&hud), FrameReuse::Skip).unwrap();
    assert!(harness.frame());
    harness.run(200, 10);
    let builds = harness.repeating.frames_built();
    let emitted = harness.repeating.publication.redrawn_nodes;
    for _ in 0..100 {
        harness.now += 1;
        let rolls = harness.now.is_multiple_of(OBFUSCATION_STEP_MILLIS);
        assert_eq!(harness.repeating.hud_settled_at(harness.now), !rolls);
        assert_eq!(harness.frame(), rolls, "at {} ms", harness.now);
    }
    assert_eq!(
        harness.repeating.frames_built(),
        builds,
        "glyphs skip assembly"
    );
    assert!(harness.repeating.publication.redrawn_nodes > emitted);
}

/// A still HUD under a toast screen whose popup runs `animations`.
fn toasting(animations: &Value) -> Option<UiPresentationRuntime> {
    let hud = json!({"namespace":"hud","hud_screen":{"type":"screen","controls":[
        {"still":{"type":"label","text":"Still","localize":false}}]}});
    let toast = json!({"namespace":"toast_screen",
        "glow":{"anim_type":"alpha","from":1,"to":0.5,"duration":60},
        "popup":{"type":"panel","size":[120,32],"offset":"$toast_offset",
            "anchor_from":"top_middle","anchor_to":"bottom_middle","controls":[
            {"title":{"type":"label","text":"#toast_title","localize":false,"anims":animations,
                "bindings":[{"binding_name":"#toast_title"}]}}]},
        "toast_screen":{"type":"screen","controls":[
            {"toasts":{"type":"panel","size":["100%","100%"],
                "factory":{"name":"toast_factory","control_ids":{"popup":"@toast_screen.popup"}}}}]}});
    let mut presentation = fixture_presentation()?;
    presentation.set_server_ui_pack(&ServerUiPack {
        ui_layers: vec![vec![
            (
                "ui/_ui_defs.json".into(),
                br#"{"ui_defs":["ui/hud_screen.json","ui/toast_screen.json"]}"#.to_vec(),
            ),
            ("ui/hud_screen.json".into(), hud.to_string().into_bytes()),
            (
                "ui/toast_screen.json".into(),
                toast.to_string().into_bytes(),
            ),
        ]],
        ..Default::default()
    });
    Some(presentation)
}

/// A HUD at rest whose popup runs `animations`, on the frame a toast starts sliding in.
fn toasted(animations: &Value) -> Harness {
    let mut harness = Harness::new(|| toasting(animations), FrameReuse::Skip).unwrap();
    assert!(harness.frame());
    harness.run(200, 10);
    let at = harness.now;
    harness.change(|_, runtime| {
        runtime.push_client_toast(
            std::sync::Arc::from("Toast"),
            std::sync::Arc::from("Body"),
            at,
        );
        true
    });
    assert!(harness.frame());
    harness
}

#[test]
fn a_toast_builds_while_it_slides_and_repeats_while_it_rests() {
    let mut harness = toasted(&json!([]));
    let frames = |millis: u64| (millis / 10) as usize;
    let slide_in = frames(ui::TOAST_SLIDE_IN_MILLIS);
    assert_eq!(builds(&mut harness, slide_in, 10), slide_in);
    let rest = frames(ui::TOAST_DISPLAY_MILLIS) - slide_in;
    let built = builds(&mut harness, rest, 10);
    assert!(built <= 2, "{built} of {rest} resting frames built");
    assert!(!harness.repeating.toast_draw_nodes().is_empty());
    let slide_out = frames(ui::TOAST_SLIDE_OUT_MILLIS);
    assert_eq!(builds(&mut harness, slide_out, 10), slide_out);
    assert_eq!(builds(&mut harness, 100, 10), 0, "a gone toast");
}

/// A toast can be the only source of obfuscated glyphs when the gameplay HUD is hidden.
#[test]
fn obfuscated_toast_patches_without_a_painted_hud() {
    use launcher::menu::settings_options::{SettingId, SettingsOptions};

    let mut harness = Harness::new(|| toasting(&json!([])), FrameReuse::Skip).unwrap();
    let mut settings = SettingsOptions::default();
    settings.set(SettingId::HideHud.index(), 1);
    let settings = Arc::new(settings);
    harness.present(|p| p.set_chat_settings_snapshot((Arc::clone(&settings), None)));
    let at = harness.now;
    harness.change(|_, runtime| {
        runtime.push_client_toast(Arc::from("§kSecret"), Arc::from("Body"), at);
        true
    });
    assert!(harness.frame());
    harness.run(ui::TOAST_SLIDE_IN_MILLIS + 100, 10);
    let before = harness.repeating.frames_built();
    let emitted = harness.repeating.publication.redrawn_nodes;
    assert_eq!(
        builds(&mut harness, 100, 1),
        (100 / OBFUSCATION_STEP_MILLIS) as usize
    );
    assert_eq!(harness.repeating.frames_built(), before);
    assert!(harness.repeating.publication.redrawn_nodes > emitted);
}

/// A pack's fade advances during repeated frames, including while the toast stands still.
#[test]
fn a_toast_replays_a_pack_fade_between_slide_samples() {
    let mut harness = toasted(&json!(["@toast_screen.glow"]));
    let sliding = builds(&mut harness, 500, 1);
    assert!((60..=65).contains(&sliding), "{sliding}");
    let resting = builds(&mut harness, 1000, 1);
    assert!((1..=5).contains(&resting), "{resting}");
}

/// Alpha-only ticks keep geometry topology through both replay and periodic audit builds.
#[cfg(debug_assertions)]
#[test]
fn audited_display_fades_patch_vertices_without_rebinding() {
    let fade = json!({"anim_type":"alpha","from":1,"to":0,"duration":0.971});
    let mut harness = on_display(75, &fade);
    harness.repeating.set_frame_reuse(FrameReuse::Audit);
    let passes = harness.repeating.hud_passes();
    let trees = harness.repeating.publication.tree_builds;
    let components = harness.repeating.hud_component_constructions();
    let first = harness.published.clone().unwrap();
    let mut changed = 0;
    for _ in 0..12 {
        let old = harness.revision();
        harness.now = harness.repeating.time.clock.cadence().next(harness.now);
        assert!(harness.frame());
        changed += usize::from(harness.revision() != old);
        let period = crate::ui_runtime::presentation::publish::reuse::AUDIT_PERIOD;
        for repeat in 1..=period {
            assert_eq!(harness.frame(), repeat == period);
        }
        let current = harness.published.as_ref().unwrap();
        assert!(Arc::ptr_eq(&first.indices, &current.indices));
        assert!(Arc::ptr_eq(&first.batches, &current.batches));
    }
    assert!(changed > 0);
    assert_eq!(harness.repeating.hud_passes(), passes);
    assert_eq!(harness.repeating.hud_component_constructions(), components);
    assert_eq!(harness.repeating.publication.tree_builds, trees);
    assert_eq!(harness.repeating.frame_reuse_mismatches(), 0);
}

/// A fast server-pack strip advances internally between display samples. Compare each
/// publication with an unconditional paint, including the periodic repeat audit.
#[cfg(debug_assertions)]
#[test]
fn audited_combat_strip_only_changes_on_display_samples() {
    let hud = json!({"namespace":"hud",
    "pulse":{"anim_type":"flip_book","fps":500,"frame_count":16,"looping":true},
    "hud_screen":{"type":"screen","controls":[
        {"heart":{"type":"image","texture":"textures/ui/pulse","size":[9,9],
            "uv":[0,0],"uv_size":[4,4],"anims":["@hud.pulse"]}}
    ]}});
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(64, 4, image::Rgba([255, 20, 20, 255]))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let mut harness = Harness::new(
        || {
            let mut p = fixture_presentation()?;
            p.set_server_ui_pack(&ServerUiPack {
                ui_layers: vec![vec![
                    (
                        "ui/_ui_defs.json".into(),
                        br#"{"ui_defs":["ui/hud_screen.json"]}"#.to_vec(),
                    ),
                    ("ui/hud_screen.json".into(), hud.to_string().into_bytes()),
                ]],
                textures: vec![("textures/ui/pulse.png".into(), png.clone())],
                ..Default::default()
            });
            Some(p)
        },
        FrameReuse::Audit,
    )
    .unwrap();
    harness.present(|p| p.set_hud_refresh(FrameRate::from_hz(75)));
    harness.frame();
    harness.run(200, 1);
    let trees = harness.repeating.publication.tree_builds;
    let mut changes = 0;
    for _ in 0..400 {
        let before = harness.revision();
        harness.now += 1;
        harness.frame();
        if before != harness.revision() {
            assert_eq!(
                harness.now,
                harness.repeating.time.clock.hud_sample(harness.now)
            );
            changes += 1;
        }
    }
    assert_eq!(changes, 30);
    assert_eq!(harness.repeating.publication.tree_builds, trees);
    assert_eq!(harness.repeating.frame_reuse_mismatches(), 0);
}

#[test]
fn visible_label_fades_patch_the_published_draw_without_assembly() {
    let mut harness = on_display(
        75,
        &json!({"anim_type":"alpha","from":1,"to":0,"duration":0.971}),
    );
    let built = harness.repeating.frames_built();
    let paints = harness.repeating.hud_paints();
    let first = harness.published.clone().unwrap();
    for _ in 0..6 {
        harness.now = harness.repeating.time.clock.cadence().next(harness.now);
        assert!(harness.frame());
        let current = harness.published.as_ref().unwrap();
        assert_ne!(current.vertices, first.vertices);
        assert!(Arc::ptr_eq(&current.indices, &first.indices));
        assert!(Arc::ptr_eq(&current.batches, &first.batches));
    }
    assert_eq!(harness.repeating.frames_built(), built);
    assert_eq!(harness.repeating.hud_paints(), paints);
}
