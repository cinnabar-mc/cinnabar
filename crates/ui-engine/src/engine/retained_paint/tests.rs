//! A retained paint is reused only while everything it read is unchanged and settled.

use std::sync::{Arc, LazyLock};

use json_ui::{Catalog, Context, DataSource};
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
    sources::{ImageWork, RemoteImage, RemoteSource},
    test_support::fixture_font,
    text_metrics::TextMetrics,
};

static REGISTRY: LazyLock<ScreenRegistry> =
    LazyLock::new(|| ScreenRegistry::new(Context::desktop()));

struct NoImages;
impl RemoteSource for NoImages {
    /// This fixture never requests network artwork.
    fn state(&self, _: &str) -> RemoteImage {
        RemoteImage::Failed
    }
}

/// A caller renderer that draws nothing but reports the textures it may draw.
#[derive(Default)]
struct Reporter(Vec<&'static str>);

impl CustomRenderer for Reporter {
    /// Leaves every node to the engine's own renderers.
    fn paint(&mut self, _: &CustomDraw<'_>, _: &mut Canvas<'_>) -> Result<bool, PaintError> {
        Ok(false)
    }

    fn textures<'s>(&'s self, _: &dyn Fn(&str) -> bool, texture: &mut dyn FnMut(&'s str)) {
        for path in &self.0 {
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
        }
    }

    /// Draws and ends one frame at `now`, through the retained paint when `retained`.
    fn frame(&mut self, now: f64, reuse: bool, retained: bool) -> (Vec<UiNode>, u32) {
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
        let art = ScreenArt {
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
        (nodes, next)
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
        assert!(!fixture.engine.retained_settled(&fixture.retained), "{now}");
        last = nodes;
    }
    let settled = fixture.frame(1.0, true, true);
    assert!(fixture.engine.retained_settled(&fixture.retained));
    // A frame that is not built keeps the finished animation from starting over.
    assert!(fixture.engine.repeat_retained(&fixture.retained, 2.0));
    fixture.engine.animator().end_frame();
    assert_eq!(fixture.frame(3.0, true, true), settled);
    assert_eq!(fixture.retained.paints, 5);
    assert_eq!(fixture.frame(4.0, true, false), settled);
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
    fixture.reporter.0 = vec!["textures/ui/a"];
    // A paint forgets the previous keys, so the first replay resolves them again.
    for now in [0.0, 0.5, 1.5, 1.75] {
        fixture.frame(now, true, true);
    }
    assert!(resident(&fixture, "textures/ui/a"));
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
    fixture.reporter.0 = vec!["textures/ui/b"];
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
    fixture.reporter.0 = vec!["textures/ui/a"];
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
    fixture.opacity_scale = Some(0.4);
    let faded = fixture.frame(2.0, true, true);
    assert_ne!(faded, opaque);
    assert_eq!(faded, fixture.frame(2.0, true, false));
    fixture.opacity_scale = None;
    assert_eq!(opaque, fixture.frame(2.0, true, true));
}
