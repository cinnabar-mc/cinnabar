//! A retained paint is reused only while everything it read is unchanged and settled.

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
}

impl CustomRenderer for Reporter {
    /// Leaves every node to the engine's own renderers.
    fn paint(&mut self, _: &CustomDraw<'_>, canvas: &mut Canvas<'_>) -> Result<bool, PaintError> {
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
}

impl Fixture {
    fn new() -> Self {
        Self::with_work(ImageWork::inline())
    }

    /// The fixture with its engine's image reads and decodes scheduled by `work`.
    fn with_work(work: ImageWork) -> Self {
        let bytes = assets::encode_ui_catalog([1; 32], &[], &[], &[], &[]).unwrap();
        let engine = FormEngine::new(
            Arc::new(assets::RuntimeUiAssets::decode(&bytes).unwrap()),
            Catalog::default(),
            0,
            &REGISTRY,
            Arc::new(NoImages),
            work,
        );
        let doc = json!({"namespace":"fixture",
            "fade":{"anim_type":"alpha","from":0,"to":1,"duration":1},
            "root":{"type":"panel","size":[100,80],"clips_children":true,"controls":[{"fader":{
                "type":"panel","size":[100,80],"propagate_alpha":true,"anims":["@fixture.fade"],
                "controls":[{"rect":{
                    "type":"custom","renderer":json_ui::rounded::RENDERER,"size":[40,20],
                    "offset":[20,20],"anchor_from":"top_left","anchor_to":"top_left",
                    "color":[0.8,0.6,0.4,1],"radius":6}}]}}]}})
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
                    )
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
                    )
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
    fixture.engine.textures.set_full_res(HashMap::new());
    changed(&mut fixture, "a texture source");
    fixture.engine.animator().fire("button.fixture");
    changed(&mut fixture, "a fired event");
    fixture.screen.invalidate_textures();
    changed(&mut fixture, "a new layout");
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
    fixture.opacity_scale = Some(0.4);
    let faded = fixture.frame(2.0, true, true);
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
    image::RgbaImage::from_pixel(crate::pages::WHOLE_ART_PAGE + 1, 1, image::Rgba([255; 4]))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    for now in [0.0, 1.5, 2.0] {
        fixture.frame(now, true, true);
    }
    fixture.engine.textures.set_atlas(
        ServerAtlas::new(&[("textures/ui/a.png".into(), png)], None, 2).with_native_sheets(true),
        8,
    );
    fixture.reporter.textures = vec!["textures/ui/a"];
    fixture.reporter.awaits_images = true;
    let paints = fixture.retained.paints;
    fixture.frame(3.0, true, true);
    assert_eq!(fixture.retained.paints, paints + 1);
    fixture.frame(4.0, true, true);
    let atlas = fixture.engine.textures.lock();
    assert!(atlas.native_sheet_ready("textures/ui/a"));
    drop(atlas);
    assert_eq!(
        fixture.retained.paints,
        paints + 2,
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
        png.resize(resource_pack::MAX_PACK_TEXTURE_BYTES as usize + 1, 0);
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
        let mut laid_out = |now| {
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
            nodes.len()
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
