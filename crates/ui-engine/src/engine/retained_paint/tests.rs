//! A retained paint is reused only while everything it read is unchanged and settled or waiting.

use std::{
    collections::HashMap,
    sync::{Arc, LazyLock},
};

use json_ui::{Catalog, Context, DataSource, ViewState};
use serde_json::json;
use ui::{DpiScale, FONT_DESIGN_PIXEL_TEXELS, SafeArea, TextLayoutCache, UiNode};

use super::RetainedPaint;
use crate::{
    atlas::ServerAtlas,
    cached_screen::CachedScreen,
    engine::{
        Canvas, FormEngine, ScreenArt,
        screen::{CustomDraw, CustomRenderer, PaintError, PaintFrame, ScreenRegistry},
    },
    sources::{ImageWork, LocalPack, RemoteImage, RemoteSource},
    test_support::fixture_font,
    text_metrics::TextMetrics,
};

static REGISTRY: LazyLock<ScreenRegistry> = LazyLock::new(|| {
    let mut registry = ScreenRegistry::new(Context::desktop());
    registry.screen("fixture.root");
    registry
});

struct NoImages;
impl RemoteSource for NoImages {
    /// This fixture never requests network artwork.
    fn state(&self, _: &str) -> RemoteImage {
        RemoteImage::Failed
    }
}

/// A caller renderer that draws nothing but reports the textures it may draw.
#[derive(Default)]
struct Reporter {
    textures: Vec<&'static str>,
    /// Holds each paint until the images it requested finish loading.
    awaits_images: bool,
    /// Whether a busy worker refused a request of the last paint, which waited for nothing.
    refused: bool,
}

impl CustomRenderer for Reporter {
    /// Leaves every node to the engine's own renderers.
    fn paint(&mut self, _: &CustomDraw<'_>, canvas: &mut Canvas<'_>) -> Result<bool, PaintError> {
        self.refused = canvas.textures.atlas.image_work_refused();
        if self.awaits_images {
            test_time::eventually("requested images", || {
                !canvas.textures.atlas.image_work_in_flight()
            });
        }
        Ok(false)
    }

    fn textures<'s>(&'s self, _: &dyn Fn(&str) -> bool, texture: &mut dyn FnMut(&'s str)) {
        for path in &self.textures {
            texture(path);
        }
    }
}

/// One screen whose rounded rectangle fades in over its first second.
struct Fixture {
    reporter: Reporter,
    engine: FormEngine,
    catalog: Arc<Catalog>,
    data: Arc<DataSource>,
    screen: CachedScreen,
    retained: RetainedPaint,
    font: Arc<assets::RuntimeFontCatalog>,
    layouts: TextLayoutCache,
    solid_page: u16,
    opacity_scale: Option<f32>,
    observed: Option<[f32; 4]>,
}

impl Fixture {
    fn new() -> Self {
        Self::with_work(ImageWork::inline())
    }

    /// The fixture with its engine's image reads and decodes scheduled by `work`.
    fn with_work(work: ImageWork) -> Self {
        Self::showing(
            work,
            json!({"namespace":"fixture",
            "fade":{"anim_type":"alpha","from":0,"to":1,"duration":1},
            "root":{"type":"panel","size":[100,80],"clips_children":true,"controls":[{"fader":{
                "type":"panel","size":[100,80],"propagate_alpha":true,"anims":["@fixture.fade"],
                "controls":[{"rect":{
                    "type":"custom","renderer":json_ui::rounded::RENDERER,"size":[40,20],
                    "offset":[20,20],"anchor_from":"top_left","anchor_to":"top_left",
                    "color":[0.8,0.6,0.4,1],"radius":6}}]}}]}}),
        )
    }

    /// The fixture showing `document`'s `fixture.root` instead.
    fn showing(work: ImageWork, document: serde_json::Value) -> Self {
        let bytes = assets::encode_ui_catalog([1; 32], &[], &[], &[], &[]).unwrap();
        let engine = FormEngine::new(
            Arc::new(assets::RuntimeUiAssets::decode(&bytes).unwrap()),
            Catalog::default(),
            0,
            &REGISTRY,
            Arc::new(NoImages),
            work,
        );
        let doc = document.to_string();
        let catalog = Catalog::from_files([
            ("ui/_global_variables.json", b"{}".as_slice()),
            (
                "ui/_ui_defs.json",
                br#"{"ui_defs":["ui/fixture.json"]}"#.as_slice(),
            ),
            ("ui/fixture.json", doc.as_bytes()),
        ])
        .unwrap();
        Self {
            reporter: Reporter::default(),
            engine,
            catalog: Arc::new(catalog),
            data: Arc::new(DataSource::new()),
            screen: CachedScreen::default(),
            retained: RetainedPaint::default(),
            font: fixture_font(),
            layouts: TextLayoutCache::new(4, 1 << 20),
            solid_page: 0,
            opacity_scale: None,
            observed: None,
        }
    }

    /// Until when the last paint would be reused.
    fn held(&self) -> Option<f64> {
        self.engine.retained_holds_until(&self.retained)
    }

    /// Whether the last paint holds until `end`, give or take the end's rounding slack.
    fn holds_until(&self, end: f64) -> bool {
        self.held()
            .is_some_and(|until| until <= end && end - until < 1e-4)
    }

    /// Repeats the last paint for a frame at `now` that is not built.
    fn repeat(&mut self, now: f64) -> bool {
        let repeats = self.engine.repeat_retained(&self.retained, now);
        if repeats {
            self.engine.animator().end_frame();
        }
        repeats
    }

    /// Draws and ends one frame at `now`, through the retained paint when `retained`.
    fn frame(&mut self, now: f64, reuse: bool, retained: bool) -> (Vec<UiNode>, u32) {
        self.formatted_frame(now, reuse, retained, None)
    }

    /// Draw with the HUD's post-localization formatting hook, which can change without layout.
    fn formatted_frame(
        &mut self,
        now: f64,
        reuse: bool,
        retained: bool,
        text_format: Option<crate::engine::TextFormat<'_>>,
    ) -> (Vec<UiNode>, u32) {
        let metrics = TextMetrics::for_viewport([400, 320], DpiScale::new(1.0).unwrap(), Some(1));
        let px = metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
        let mut nodes = Vec::new();
        let mut next = 1;
        let Self {
            reporter,
            engine,
            catalog,
            data,
            screen,
            retained: paint,
            font,
            layouts,
            solid_page,
            opacity_scale,
            observed,
        } = self;
        let mut frame = PaintFrame {
            layouts,
            font,
            metrics,
            solid_page: *solid_page,
            safe_area: SafeArea::ZERO,
            content: [400.0, 320.0],
            translate: &|_| None,
            language: [0; 3],
            now,
            nodes: &mut nodes,
            next: &mut next,
            renderers: &mut [reporter],
        };
        let context = Context::desktop();
        let at = |root| (root, px, [0; 3]);
        let bounds = [crate::engine::PaintBounds::default()];
        let art = ScreenArt {
            select_paint: Some(crate::engine::PaintSelection {
                bounds: &bounds,
                select: &|_, _| Some((0, false)),
            }),
            text_format,
            opacity_scale: *opacity_scale,
            ..ScreenArt::default()
        };
        if retained {
            engine
                .draw_retained(paint, reuse, art, &mut frame, |env, root| {
                    screen.render(
                        "fixture.root",
                        catalog,
                        &context,
                        Arc::clone(data),
                        at(root),
                        env,
                    )?;
                    screen.animate(env, &mut engine.animator(), now, None)
                })
                .unwrap();
        } else {
            engine
                .draw(art, &mut frame, |env, root| {
                    screen.render(
                        "fixture.root",
                        catalog,
                        &context,
                        Arc::clone(data),
                        at(root),
                        env,
                    )?;
                    screen.animate(env, &mut engine.animator(), now, None)
                })
                .unwrap();
        }
        engine.animator().end_frame();
        *observed = bounds[0].get();
        (nodes, next)
    }
}

/// A HUD binding change moves the unchanged draw out of the previous layout without cloning it.
#[test]
fn retained_relayout_moves_the_unchanged_draw() {
    let mut fixture = Fixture::showing(
        ImageWork::inline(),
        json!({
            "namespace":"fixture",
            "root":{"type":"panel","size":[100,80],"controls":[
                {"fixed":{"type":"custom","renderer":json_ui::rounded::RENDERER,"size":[40,20],
                    "color":[0.8,0.6,0.4,1],"radius":6}},
                {"status":{"type":"label","size":[40,20],"text":"#text",
                    "bindings":[{"binding_name":"#status","binding_name_override":"#text"}]}}
            ]}
        }),
    );
    let key = |fixture: &Fixture| {
        fixture
            .screen
            .nodes()
            .iter()
            .find(|node| node.name == "fixed")
            .unwrap()
            .key
            .as_ptr()
    };
    let mut previous = None;
    for (index, text) in ["one", "two", "three"].into_iter().enumerate() {
        Arc::make_mut(&mut fixture.data).set_global("#status", json_ui::Scalar::Text(text.into()));
        let output = fixture.frame(index as f64, true, true);
        assert!(fixture.screen.nodes().iter().any(|node| matches!(
            &node.draw, json_ui::Draw::Text { text: value, .. } if value == text
        )));
        assert_eq!(fixture.screen.passes, index + 1);
        assert_eq!(fixture.retained.paints, index + 1);
        // Only the current layout and its splice records own the draws.
        assert_eq!(
            fixture
                .retained
                .last
                .as_ref()
                .unwrap()
                .layout
                .strong_count(),
            2
        );
        if let Some(old) = previous.replace(key(&fixture)) {
            assert_eq!(key(&fixture), old);
        }
        assert_eq!(fixture.frame(index as f64, false, false), output);
    }
}

/// Settled, unchanged frames reuse the paint and match a full one; each kind of change paints
/// exactly once before reuse resumes.
#[test]
fn unchanged_settled_frames_reuse_the_paint_and_each_change_paints_once() {
    let mut fixture = Fixture::new();
    for now in [0.0, 0.5] {
        fixture.frame(now, true, true);
    }
    assert_eq!(
        fixture.retained.paints, 2,
        "a running fade paints every frame"
    );
    let settled = fixture.frame(1.5, true, true);
    assert!(!settled.0.is_empty());
    assert_eq!(fixture.retained.paints, 3);
    for now in [2.0, 30.0] {
        assert_eq!(fixture.frame(now, true, true), settled);
    }
    assert_eq!(fixture.retained.paints, 3, "settled frames reuse the paint");
    assert_eq!(
        fixture.frame(31.0, true, false),
        settled,
        "a full paint after many reused frames draws the same nodes"
    );
    fixture.frame(32.0, false, true);
    assert_eq!(fixture.retained.paints, 4, "a caller change paints");

    let mut now = 33.0;
    let mut changed = |fixture: &mut Fixture, change: &str| {
        let paints = fixture.retained.paints;
        fixture.frame(now, true, true);
        assert_eq!(fixture.retained.paints, paints + 1, "{change} paints once");
        fixture.frame(now + 1.0, true, true);
        assert_eq!(
            fixture.retained.paints,
            paints + 1,
            "{change} is then reused"
        );
        now += 2.0;
    };
    fixture.solid_page = 1;
    changed(&mut fixture, "a frame input");
    fixture.engine.textures.set_custom_pack_hotbar(false);
    changed(&mut fixture, "a texture source");
    fixture.engine.animator().fire("button.fixture");
    changed(&mut fixture, "a fired event");
    fixture.screen.invalidate_textures();
    changed(&mut fixture, "a new layout");
}

/// No paint samples a panel that draws nothing, so only its layout says the screen still moves.
#[test]
fn a_growing_panel_without_draws_keeps_the_paint_unsettled_until_it_ends() {
    let mut fixture = Fixture::showing(
        ImageWork::inline(),
        json!({"namespace":"fixture",
            "grow":{"anim_type":"size","from":[10,10],"to":[10,40],"duration":1},
            "root":{"type":"stack_panel","size":[100,80],"controls":[
                {"spacer":{"type":"panel","size":[10,10],"anims":["@fixture.grow"]}},
                {"rect":{"type":"custom","renderer":json_ui::rounded::RENDERER,"size":[40,20],
                    "color":[0.8,0.6,0.4,1],"radius":6}}]}}),
    );
    let mut last = Vec::new();
    for (paints, now) in (1..).zip([0.0, 0.25, 0.5, 0.75]) {
        let (nodes, _) = fixture.frame(now, true, true);
        assert_ne!(nodes, last, "the rectangle froze at {now}");
        assert_eq!(fixture.retained.paints, paints);
        assert_eq!(fixture.held(), None, "{now}");
        last = nodes;
    }
    let settled = fixture.frame(1.0, true, true);
    assert_eq!(fixture.held(), Some(f64::INFINITY));
    // A frame that is not built keeps the finished animation from starting over.
    assert!(fixture.engine.repeat_retained(&fixture.retained, 2.0));
    fixture.engine.animator().end_frame();
    assert_eq!(fixture.frame(3.0, true, true), settled);
    assert_eq!(fixture.retained.paints, 5);
    assert_eq!(fixture.frame(4.0, true, false), settled);
}

/// A rounded rectangle that waits two seconds, then fades out over one.
fn waiting_to_fade() -> Fixture {
    Fixture::showing(
        ImageWork::inline(),
        json!({"namespace":"fixture",
            "stay":{"anim_type":"wait","duration":2,"next":"@fixture.fade"},
            "fade":{"anim_type":"alpha","from":1,"to":0,"duration":1},
            "root":{"type":"panel","size":[100,80],"propagate_alpha":true,
                "anims":["@fixture.stay"],"controls":[{"rect":{
                    "type":"custom","renderer":json_ui::rounded::RENDERER,"size":[40,20],
                    "color":[0.8,0.6,0.4,1],"radius":6}}]}}),
    )
}

/// Reused and unbuilt frames both keep a wait's clock, and its fade starts on time.
#[test]
fn a_paint_is_reused_until_its_wait_ends_then_fades_every_frame() {
    let mut fixture = waiting_to_fade();
    let shown = fixture.frame(0.0, true, true);
    assert!(!shown.0.is_empty());
    for now in [0.25, 0.75, 1.25] {
        assert!(fixture.holds_until(2.0), "before {now}");
        assert_eq!(fixture.frame(now, true, true), shown);
        assert_eq!(fixture.frame(now, true, false), shown);
        assert!(fixture.repeat(now + 0.25));
    }
    assert!(fixture.repeat(1.999));
    assert_eq!(fixture.retained.paints, 1);
    assert!(!fixture.repeat(2.0), "the wait's end must build");
    assert_eq!(fixture.frame(2.0, true, true), shown, "the fade's start");
    let mut last = shown;
    for (paints, now) in (3..).zip([2.25, 2.5, 2.75, 3.0]) {
        assert_eq!(fixture.held(), None, "before {now}");
        let faded = fixture.frame(now, true, true);
        assert_ne!(faded, last, "the fade froze at {now}");
        assert_eq!(fixture.retained.paints, paints);
        last = faded;
    }
    assert_eq!(fixture.held(), Some(f64::INFINITY));
    assert_eq!(fixture.frame(9.0, true, true), last);
    assert_eq!(fixture.retained.paints, 6);
}

#[test]
fn a_button_event_during_a_wait_paints_once_without_moving_its_end() {
    let mut fixture = waiting_to_fade();
    fixture.frame(0.0, true, true);
    fixture.engine.animator().fire("button.fixture");
    assert!(!fixture.repeat(0.5));
    for now in [0.5, 1.0, 1.5] {
        fixture.frame(now, true, true);
        assert_eq!(fixture.retained.paints, 2, "at {now}");
        assert!(fixture.holds_until(2.0), "at {now}");
    }
    fixture.frame(2.0, true, true);
    assert_eq!(fixture.retained.paints, 3);
}

/// Layout samples a size animation before the paint is compared, so the wait before it may
/// already have ended by then.
#[test]
fn a_wait_before_a_size_animation_holds_until_the_layout_moves() {
    let mut fixture = Fixture::showing(
        ImageWork::inline(),
        json!({"namespace":"fixture",
            "stay":{"anim_type":"wait","duration":1,"next":"@fixture.grow"},
            "grow":{"anim_type":"size","from":[10,10],"to":[10,40],"duration":1},
            "root":{"type":"stack_panel","size":[100,80],"controls":[
                {"spacer":{"type":"panel","size":[10,10],"anims":["@fixture.stay"]}},
                {"rect":{"type":"custom","renderer":json_ui::rounded::RENDERER,"size":[40,20],
                    "color":[0.8,0.6,0.4,1],"radius":6}}]}}),
    );
    let still = fixture.frame(0.0, true, true);
    for now in [0.25, 0.5, 0.75] {
        assert!(fixture.holds_until(1.0), "before {now}");
        assert_eq!(fixture.frame(now, true, true), still);
    }
    assert_eq!(fixture.retained.paints, 1);
    fixture.frame(1.0, true, true);
    let mut last = still;
    for (paints, now) in (3..).zip([1.25, 1.5, 1.75, 2.0]) {
        assert_eq!(fixture.held(), None, "before {now}");
        let moved = fixture.frame(now, true, true);
        assert_ne!(moved, last, "the rectangle froze at {now}");
        assert_eq!(fixture.retained.paints, paints);
        last = moved;
    }
    assert_eq!(fixture.held(), Some(f64::INFINITY));
}

/// The layout's sample destroys the control and leaves nothing running, which must still paint.
#[test]
fn a_control_the_layout_destroys_as_its_wait_ends_is_not_drawn_again() {
    let mut fixture = Fixture::showing(
        ImageWork::inline(),
        json!({"namespace":"fixture",
            "stay":{"anim_type":"wait","duration":1,"destroy_at_end":"gone"},
            "grow":{"anim_type":"size","from":[40,20],"to":[40,40],"duration":1,
                "play_event":"fixture.play"},
            "root":{"type":"panel","size":[100,80],"controls":[{"gone":{
                "type":"panel","size":[40,20],"anims":["@fixture.stay","@fixture.grow"],
                "controls":[{"rect":{"type":"custom","renderer":json_ui::rounded::RENDERER,
                    "size":[40,20],"color":[0.8,0.6,0.4,1],"radius":6}}]}}]}}),
    );
    for now in [0.0, 0.5, 1.0, 1.5] {
        let (nodes, _) = fixture.frame(now, true, true);
        assert_eq!(nodes.is_empty(), now >= 1.0, "at {now}");
        assert_eq!(fixture.retained.paints, 1 + usize::from(now >= 1.0));
    }
}

/// A paint forced on the frame a wait ends destroys the control after drawing it, so keeping that
/// paint would leave the control on screen.
#[test]
fn a_control_destroyed_during_a_forced_paint_is_hidden_from_the_next_frame() {
    let mut fixture = Fixture::showing(
        ImageWork::inline(),
        json!({"namespace":"fixture",
            "stay":{"anim_type":"wait","duration":1,"destroy_at_end":"gone"},
            "root":{"type":"panel","size":[100,80],"controls":[{"gone":{
                "type":"custom","renderer":json_ui::rounded::RENDERER,"size":[40,20],
                "color":[0.8,0.6,0.4,1],"radius":6,"anims":["@fixture.stay"]}}]}}),
    );
    for now in [0.0, 0.5] {
        assert!(!fixture.frame(now, true, true).0.is_empty(), "at {now}");
    }
    assert_eq!(fixture.retained.paints, 1);
    fixture.solid_page = 1;
    fixture.frame(1.0, true, true);
    assert_eq!(fixture.retained.paints, 2);
    assert!(!fixture.repeat(1.25), "the destroyed control must go");
    for now in [1.25, 1.5] {
        assert!(fixture.frame(now, true, true).0.is_empty(), "at {now}");
        assert_eq!(fixture.retained.paints, 3, "at {now}");
    }
    assert!(fixture.repeat(1.75), "a screen without it settles");
    fixture.solid_page = 2;
    assert!(fixture.frame(2.0, true, true).0.is_empty());
    assert_eq!(fixture.retained.paints, 4);
}

/// A replayed screen reuses the atlas keys it resolved and still requires them each frame;
/// changed renderer paths, texture sources or layout resolve them again.
#[test]
fn replayed_frames_require_resolved_keys_and_resolve_again_after_changes() {
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(16, 16, image::Rgba([255; 4]))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let atlas = || {
        ServerAtlas::new(
            &[
                ("textures/ui/a.png".into(), png.clone()),
                ("textures/ui/b.png".into(), png.clone()),
            ],
            None,
            2,
        )
    };
    let resident =
        |fixture: &Fixture, key: &str| fixture.engine.textures.lock().placement(key).is_some();
    let mut fixture = Fixture::new();
    fixture.engine.textures.set_atlas(atlas(), 8);
    fixture.reporter.textures = vec!["textures/ui/a"];
    // Placing the requested image changes the atlas once before the keys settle.
    for now in [0.0, 0.5, 1.5, 1.75] {
        fixture.frame(now, true, true);
    }
    assert!(resident(&fixture, "textures/ui/a"));
    let resolutions = fixture.retained.required.resolutions;
    let painted = fixture.frame(1.8, false, true);
    assert_eq!(fixture.frame(1.9, false, true), painted);
    assert_eq!(
        fixture.retained.required.resolutions, resolutions,
        "forced paints of the same layout retain their atlas keys"
    );
    let (paints, resolutions) = (
        fixture.retained.paints,
        fixture.retained.required.resolutions,
    );
    for now in [2.0, 3.0, 4.0] {
        fixture.frame(now, true, true);
    }
    assert_eq!(fixture.retained.paints, paints, "settled frames replay");
    assert_eq!(
        fixture.retained.required.resolutions, resolutions,
        "replayed frames reuse their resolved keys"
    );
    assert!(resident(&fixture, "textures/ui/a"));

    let mut now = 5.0;
    let mut changed = |fixture: &mut Fixture, change: &str, key: &str| {
        let resolutions = fixture.retained.required.resolutions;
        fixture.frame(now, true, true);
        assert!(
            fixture.retained.required.resolutions > resolutions,
            "{change} resolves its keys"
        );
        assert!(resident(fixture, key), "{change} requires {key}");
        // Placing a newly required key changes the atlas once more.
        fixture.frame(now + 1.0, true, true);
        let resolutions = fixture.retained.required.resolutions;
        for later in [2.0, 3.0] {
            fixture.frame(now + later, true, true);
        }
        assert_eq!(
            fixture.retained.required.resolutions, resolutions,
            "{change} then reuses its keys"
        );
        assert!(resident(fixture, key));
        now += 4.0;
    };
    fixture.reporter.textures = vec!["textures/ui/b"];
    changed(&mut fixture, "a renderer path", "textures/ui/b");
    fixture.engine.textures.set_atlas(atlas(), 8);
    changed(&mut fixture, "a new atlas", "textures/ui/b");
    fixture.screen.invalidate_textures();
    changed(&mut fixture, "a new layout", "textures/ui/b");
}

/// A texture still decoding when the screen settles finishes through the keys a replayed frame
/// requires, so reused keys are still required every frame.
#[test]
fn replayed_frames_finish_loading_a_texture_through_reused_keys() {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    let stalled = Arc::new(AtomicBool::new(true));
    let ticks = Arc::new(AtomicU64::new(0));
    // While stalled every reading jumps an hour, so each inline decode misses its budget and
    // waits for a later frame.
    let clock = {
        let (stalled, ticks) = (Arc::clone(&stalled), Arc::clone(&ticks));
        move || {
            let step = u64::from(stalled.load(Ordering::Relaxed)) * 3_600;
            std::time::Duration::from_secs(ticks.fetch_add(step, Ordering::Relaxed) + step)
        }
    };
    let mut fixture = Fixture::with_work(ImageWork {
        clock: Some(Arc::new(clock)),
        workers: false,
    });
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(16, 16, image::Rgba([255; 4]))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    fixture.engine.textures.set_atlas(
        ServerAtlas::new(&[("textures/ui/a.png".into(), png)], None, 2),
        8,
    );
    fixture.reporter.textures = vec!["textures/ui/a"];
    let resident = |fixture: &Fixture| {
        fixture
            .engine
            .textures
            .lock()
            .placement("textures/ui/a")
            .is_some()
    };
    for now in [0.0, 0.5, 1.5, 2.0] {
        fixture.frame(now, true, true);
    }
    let (paints, resolutions) = (
        fixture.retained.paints,
        fixture.retained.required.resolutions,
    );
    fixture.frame(3.0, true, true);
    assert_eq!(
        fixture.retained.paints, paints,
        "the settled screen replays"
    );
    assert_eq!(
        fixture.retained.required.resolutions, resolutions,
        "the replay reuses its keys"
    );
    assert!(!resident(&fixture), "the stalled decode is still pending");
    stalled.store(false, Ordering::Relaxed);
    fixture.frame(4.0, true, true);
    assert!(
        resident(&fixture),
        "a replayed frame requires its reused keys"
    );
}

#[test]
fn settled_retained_paint_tracks_opacity_changes() {
    let mut fixture = Fixture::new();
    fixture.frame(0.0, true, true);
    let opaque = fixture.frame(2.0, true, true);
    let storage = &mut fixture.retained.last.as_mut().unwrap().nodes;
    storage.reserve(32);
    let capacity = storage.capacity();
    fixture.opacity_scale = Some(0.4);
    let faded = fixture.frame(2.0, true, true);
    assert_eq!(
        fixture.retained.last.as_ref().unwrap().nodes.capacity(),
        capacity
    );
    assert_ne!(faded, opaque);
    assert_eq!(faded, fixture.frame(2.0, true, false));
    fixture.opacity_scale = None;
    assert_eq!(opaque, fixture.frame(2.0, true, true));
}

/// An image that finishes loading during a paint is not in that paint, so the next frame paints
/// again rather than reusing it.
#[test]
fn an_image_that_loads_during_a_paint_is_painted_by_the_next_frame() {
    let mut fixture = Fixture::with_work(ImageWork {
        clock: None,
        workers: true,
    });
    let mut png = Vec::new();
    let wide = render_model::UI_SERVER_IMAGE_SIDE + 1;
    image::RgbaImage::from_pixel(wide, 1, image::Rgba([255; 4]))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    for now in [0.0, 1.5, 2.0] {
        fixture.frame(now, true, true);
    }
    let files = [("textures/ui/a.png".into(), png)];
    fixture.reporter.textures = vec!["textures/ui/a"];
    fixture.reporter.awaits_images = true;
    test_time::eventually("a paint during which the image loads", || {
        let atlas = ServerAtlas::new(&files, None, 2).with_native_sheets(true);
        fixture.engine.textures.set_atlas(atlas, 8);
        fixture.frame(3.0, false, true);
        !fixture.reporter.refused
    });
    let paints = fixture.retained.paints;
    fixture.frame(4.0, true, true);
    let atlas = fixture.engine.textures.lock();
    assert!(atlas.native_sheet_ready("textures/ui/a"));
    drop(atlas);
    assert_eq!(
        fixture.retained.paints,
        paints + 1,
        "the loaded image is painted"
    );
    fixture.frame(5.0, true, true);
    fixture.frame(6.0, true, true);
    let settled = fixture.retained.paints;
    fixture.frame(7.0, true, true);
    assert_eq!(fixture.retained.paints, settled, "then the paint is reused");
}

/// An installed pack whose only file is too large to read outside a worker.
struct LargeImage(Vec<u8>);

impl LargeImage {
    const TEXTURE: &'static str = "textures/ui/large";

    fn new() -> Self {
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(16, 16, image::Rgba([255; 4]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        png.resize(resource_pack::MAX_INLINE_TEXTURE_BYTES as usize + 1, 0);
        Self(png)
    }
}

impl LocalPack for LargeImage {
    fn file_size(&self, path: &str) -> Option<u64> {
        (path == format!("{}.png", Self::TEXTURE)).then_some(self.0.len() as u64)
    }

    fn read(&self, path: &str, limit: u64) -> Option<Vec<u8>> {
        (self.file_size(path)? <= limit).then(|| self.0.clone())
    }
}

/// A layout omits an image whose size is still being read. When the read finishes during the
/// paint, the next frame lays the image out, whether the host polls the atlas or not.
#[test]
fn an_image_read_during_a_paint_is_laid_out_by_the_next_frame() {
    let mut fixture = Fixture::with_work(ImageWork {
        clock: None,
        workers: true,
    });
    let doc = json!({"namespace":"fixture",
        "root":{"type":"panel","size":[100,80],"controls":[
            {"rect":{"type":"custom","renderer":json_ui::rounded::RENDERER,"size":[40,20],
                "color":[0.8,0.6,0.4,1],"radius":6}},
            {"large":{"type":"image","size":[16,16],"texture":LargeImage::TEXTURE,
                "allow_debug_missing_texture":false}}]}})
    .to_string();
    let catalog = Catalog::from_files([
        ("ui/_global_variables.json", b"{}".as_slice()),
        (
            "ui/_ui_defs.json",
            br#"{"ui_defs":["ui/fixture.json"]}"#.as_slice(),
        ),
        ("ui/fixture.json", doc.as_bytes()),
    ])
    .unwrap();
    fixture.engine.install_pack_catalog(Arc::new(catalog), None);
    fixture
        .engine
        .textures
        .set_fallbacks(HashMap::new(), Arc::new(LargeImage::new()));
    fixture.reporter.awaits_images = true;
    let confined = fixture.engine.textures.confined(&[], 8, 2);
    let metrics = TextMetrics::for_viewport([400, 320], DpiScale::new(1.0).unwrap(), Some(1));
    let px = metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
    let context = Context::desktop();
    let data = Arc::new(DataSource::new());
    let view = ViewState::default();
    for package in [true, false] {
        let mut draw = |now| {
            let Fixture {
                reporter,
                engine,
                screen,
                font,
                layouts,
                ..
            } = &mut fixture;
            let (mut nodes, mut next) = (Vec::new(), 1);
            let mut frame = PaintFrame {
                layouts,
                font,
                metrics,
                solid_page: 0,
                safe_area: SafeArea::ZERO,
                content: [400.0, 320.0],
                translate: &|_| None,
                language: [0; 3],
                now,
                nodes: &mut nodes,
                next: &mut next,
                renderers: &mut [reporter],
            };
            let art = ScreenArt::default();
            if package {
                let catalog = Arc::clone(engine.catalog());
                engine.draw_with(&confined, art, &mut frame, |env, root| {
                    screen.render(
                        "fixture.root",
                        &catalog,
                        &context,
                        Arc::clone(&data),
                        (root, px, [0; 3]),
                        env,
                    )
                })
            } else {
                engine.render_screen("fixture.root", &data, &context, &view, art, &mut frame)
            }
            .unwrap()
            .unwrap();
            (nodes.len(), fixture.reporter.refused)
        };
        let mut laid_out = |now| {
            let mut count = 0;
            test_time::eventually("the workers take the frame's requests", || {
                let (nodes, refused) = draw(now);
                count = nodes;
                !refused
            });
            count
        };
        let without = laid_out(0.0);
        // The next frame's layout requests the decode its own paint then waits for.
        laid_out(1.0);
        assert!(
            laid_out(2.0) > without,
            "the image is missing, package screen: {package}"
        );
    }
}

#[test]
fn changing_a_hud_timer_only_rebuilds_its_own_leaf() {
    let mut fixture = Fixture::showing(
        ImageWork::inline(),
        json!({
            "namespace":"fixture",
            "root":{"type":"panel","size":[100,80],"controls":[
                {"title":{"type":"label","size":[50,20],"text":"heading"}},
                {"timer":{"type":"label","size":[50,20],"text":"#text",
                    "bindings":[{"binding_name":"#timer","binding_name_override":"#text"}]}},
                {"score":{"type":"label","size":[50,20],"text":"score"}}
            ]}
        }),
    );
    fixture.layouts = TextLayoutCache::new(32, 1 << 20);
    for (step, timer) in ["10", "09", "08"].into_iter().enumerate() {
        Arc::make_mut(&mut fixture.data).set_global("#timer", json_ui::Scalar::Text(timer.into()));
        let actual = fixture.frame(0.0, false, true);
        assert_eq!(
            fixture.retained.rebuilt_controls(),
            if step == 0 { 3 } else { 1 }
        );
        let bounds = fixture.observed.expect("scoreboard ink");
        assert_eq!(actual, fixture.frame(0.0, false, false));
        assert_eq!(Some(bounds), fixture.observed);
    }
}

#[test]
fn hiding_a_sibling_keeps_following_labels_cached() {
    let mut fixture = Fixture::showing(
        ImageWork::inline(),
        json!({
            "namespace":"fixture",
            "root":{"type":"panel","size":[100,80],"controls":[
                {"optional":{"type":"label","size":[50,20],"text":"extra",
                  "bindings":[{"binding_name":"#show","binding_name_override":"#visible"}]}},
                {"score":{"type":"label","size":[50,20],"text":"score"}},
                {"time":{"type":"label","size":[50,20],"text":"time"}}
            ]}
        }),
    );
    for show in [true, false] {
        Arc::make_mut(&mut fixture.data).set_global("#show", json_ui::Scalar::Bool(show));
        let retained = fixture.frame(0.0, false, true);
        assert_eq!(
            fixture.retained.rebuilt_controls(),
            if show { 3 } else { 0 }
        );
        assert_eq!(retained, fixture.frame(0.0, false, false));
    }
}

/// A title fade reuses the shaped label, but a text change invalidates it immediately.
#[test]
fn fading_labels_reuse_layout_and_keep_current_text_and_color() {
    let mut fixture = Fixture::showing(
        ImageWork::inline(),
        json!({
            "namespace":"fixture",
            "fade":{"anim_type":"alpha","from":1,"to":0,"duration":1},
            "root":{"type":"panel","size":[100,80],"controls":[
                {"title":{"type":"label","size":[50,20],"text":"#text","anims":["@fixture.fade"],
                    "bindings":[{"binding_name":"#title","binding_name_override":"#text"}]}}
            ]}
        }),
    );
    for (now, title, rebuilt) in [
        (0.0, "02", 1),
        (0.25, "02", 0),
        (0.5, "20", 1),
        (0.75, "20", 0),
    ] {
        Arc::make_mut(&mut fixture.data).set_global("#title", json_ui::Scalar::Text(title.into()));
        let actual = fixture.frame(now, false, true);
        assert!(!actual.0.is_empty());
        assert_eq!(fixture.retained.rebuilt_controls(), rebuilt);
        assert_eq!(actual, fixture.frame(now, false, false));
    }
}

/// A scoreboard update beside a fading pack image keeps the image's atlas region and
/// the unchanged label's layout, while the fade still reaches the emitted color.
#[test]
fn a_pack_fade_and_score_change_rebuild_only_the_changed_label() {
    let mut fixture = Fixture::showing(
        ImageWork::inline(),
        json!({"namespace":"fixture",
        "fade":{"anim_type":"alpha","from":1,"to":0,"duration":1},
        "root":{"type":"panel","size":[100,80],"controls":[
            {"panel":{"type":"panel","propagate_alpha":true,"anims":["@fixture.fade"],
                "controls":[
                    {"icon":{"type":"image","texture":"textures/fixture","size":[16,16]}},
                    {"title":{"type":"label","text":"Score","size":[50,20]}}
                ]}},
            {"score":{"type":"label","size":[50,20],"text":"#text",
                "bindings":[{"binding_name":"#score","binding_name_override":"#text"}]}}
        ]}}),
    );
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(16, 16, image::Rgba([255; 4]))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    fixture.engine.set_server_atlas(
        ServerAtlas::new(&[("textures/fixture.png".into(), png)], None, 1)
            .with_image_work(ImageWork::inline()),
        1,
    );
    for (now, score, heading, rebuilt, alpha) in [
        (0.0, "10", "Score", 3, 255),
        (0.25, "10", "Score", 0, 191),
        (0.5, "11", "Score", 1, 128),
        (0.75, "11", "Points", 1, 64),
    ] {
        Arc::make_mut(&mut fixture.data).set_global("#score", json_ui::Scalar::Text(score.into()));
        let format =
            |node: &json_ui::DrawNode, _: &str| (node.name == "title").then(|| heading.to_owned());
        let actual = fixture.formatted_frame(now, false, true, Some(&format));
        assert_eq!(fixture.retained.rebuilt_controls(), rebuilt);
        assert!(actual.0.iter().any(|node| matches!(
            node.visual(),
            ui::UiVisual::Sprite { color, .. } | ui::UiVisual::StyledSprite { color, .. }
                if color[3] == alpha
        )));
        assert_eq!(
            actual,
            fixture.formatted_frame(now, false, false, Some(&format))
        );
    }
}

/// One image produces nine draws with the same control key. A repaint must keep
/// each piece's own UVs and bounds without re-resolving them in turn.
#[test]
fn a_repaint_reuses_each_slice_of_a_pack_panel() {
    let mut fixture = Fixture::showing(
        ImageWork::inline(),
        json!({"namespace":"fixture","root":{"type":"panel","size":[100,80],"controls":[
            {"background":{"type":"image","texture":"textures/fixture","size":[40,24]}}
        ]}}),
    );
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(16, 16, image::Rgba([255; 4]))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    fixture.engine.set_server_atlas(
        ServerAtlas::new(
            &[
                ("textures/fixture.png".into(), png),
                (
                    "textures/fixture.json".into(),
                    br#"{"nineslice_size":4,"base_size":[16,16]}"#.to_vec(),
                ),
            ],
            None,
            1,
        )
        .with_image_work(ImageWork::inline()),
        1,
    );
    let first = fixture.frame(0., false, true);
    assert_eq!(fixture.screen.nodes().len(), 9);
    assert_eq!(fixture.retained.rebuilt_controls(), 9);
    assert_eq!(fixture.frame(0.1, false, true), first);
    assert_eq!(fixture.retained.rebuilt_controls(), 0);
    assert_eq!(fixture.frame(0.1, false, false), first);
}

#[test]
fn held_label_fade_targets_the_emitted_leaf_and_replays_the_new_alpha() {
    let mut fixture = Fixture::showing(
        ImageWork::inline(),
        json!({
            "namespace":"fixture","fade":{"anim_type":"alpha","from":1,"to":0,"duration":1},
            "root":{"type":"panel","size":[100,80],"controls":[
                {"title":{"type":"label","size":[50,20],"text":"20","anims":["@fixture.fade"]}}
            ]}
        }),
    );
    fixture.engine.animator().hold_fades();
    let (mut nodes, _) = fixture.frame(0., false, true);
    let mut changes = 0;
    assert!(
        fixture
            .retained
            .patch_fades(&fixture.engine, 0.25, |index, node, before, after| {
                assert_eq!(&nodes[index], node);
                let mut visual = node.visual().clone();
                let ui::UiVisual::Text { color, .. } = &mut visual else {
                    return false;
                };
                assert_eq!(color[3], before);
                assert!(after < before);
                color[3] = after;
                *node = node.clone().with_visual(visual);
                nodes[index] = node.clone();
                changes += 1;
                true
            })
    );
    assert_eq!(changes, 1);
    assert!(fixture.repeat(0.25));
    assert_eq!(nodes, fixture.frame(0.25, false, false).0);
}
