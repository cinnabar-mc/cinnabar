use std::sync::Arc;

use assets::{RuntimeUiAssets, UiAtlasPage, UiFile, encode_ui_catalog};
use json_ui::{Catalog, Context, DataSource};
use ui::{DpiScale, SafeArea, TextLayoutCache, UiBlendMode, UiNode, UiVisual};
use ui_engine::{
    atlas::ServerAtlas,
    engine::{FormEngine, ScreenArt, screen::PaintFrame},
    sources::{ImageWork, RemoteImage, RemoteSource},
    test_support::fixture_font,
    text_metrics::TextMetrics,
};

use super::{HudInput, HudPaint, HudScreens, ScreenRegistry};
use crate::hud_renderers::{CROSSHAIR_SIDE, CROSSHAIR_TEXTURE, SheetSprite};

struct NoDownloads;

impl RemoteSource for NoDownloads {
    /// Keeps the fixture independent of downloads.
    fn state(&self, _: &str) -> RemoteImage {
        RemoteImage::Failed
    }
}

/// Builds synthetic HUD screens and an empty carrier without installed game assets.
fn engine() -> FormEngine {
    engine_with_hud(
        r#"{"namespace":"hud","hud_screen":{"type":"screen","controls":[
        {"image":{"type":"image","texture":"textures/ui/cross_hair",
            "bilinear":true,"grayscale":true,"size":[16,16],
            "anchor_from":"center","anchor_to":"center"}}
    ]}}"#,
    )
}

/// Builds an asset-independent HUD around the supplied original control definitions.
fn engine_with_hud(hud: &str) -> FormEngine {
    engine_with_screens(
        hud,
        r#"{"namespace":"hud_crosshair","hud_crosshair_screen":{"type":"screen","controls":[
            {"cursor":{"type":"custom","renderer":"cursor_renderer","size":[16,16],
                "anchor_from":"center","anchor_to":"center"}}
        ]}}"#,
    )
}

/// [`engine_with_hud`] with the crosshair overlay's definitions too.
pub(super) fn engine_with_screens(hud: &str, cursor: &str) -> FormEngine {
    let mut files = [
        ("ui/_global_variables.json", "{}"),
        (
            "ui/_ui_defs.json",
            r#"{"ui_defs":["ui/hud.json","ui/cursor.json"]}"#,
        ),
        ("ui/hud.json", hud),
        ("ui/cursor.json", cursor),
    ]
    .map(|(path, text)| UiFile {
        path: path.into(),
        bytes: text.as_bytes().into(),
    });
    files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    let page = UiAtlasPage {
        width: 4,
        height: 4,
        rgba8: vec![255; 64].into(),
    };
    let bytes = encode_ui_catalog([1; 32], &[page], &[], &[], &files).unwrap();
    let carrier = Arc::new(RuntimeUiAssets::decode(&bytes).unwrap());
    let catalog = Catalog::from_files(
        files
            .iter()
            .map(|file| (file.path.as_ref(), file.bytes.as_ref())),
    )
    .unwrap();
    let registry = Box::leak(Box::new(ScreenRegistry::new(Context::desktop())));
    registry.screen(json_ui::vanilla::Reference::HudHudScreen.as_str());
    FormEngine::new(
        carrier,
        catalog,
        1,
        registry,
        Arc::new(NoDownloads),
        ImageWork::inline(),
    )
}

/// Alternates opaque and transparent texels so any resampling changes the fixture.
fn texture(side: u32) -> (Vec<u8>, Vec<u8>) {
    let image = image::RgbaImage::from_fn(side, side, |x, y| {
        image::Rgba(if (x + y) % 2 == 0 { [255; 4] } else { [0; 4] })
    });
    let mut png = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    (png, image.into_raw())
}

/// Replaces the whole atlas, as a transfer or texture-only pack reload does.
fn replace_texture(engine: &mut FormEngine, side: u32) -> Vec<u8> {
    let (png, pixels) = texture(side);
    engine.set_server_atlas(
        ServerAtlas::new(&[(format!("{CROSSHAIR_TEXTURE}.png"), png)], None, 1),
        server_page(),
    );
    engine.textures.atlas_mut().require([CROSSHAIR_TEXTURE]);
    pixels
}

/// The texels behind texture `page`: a slot's, or a shared page's.
fn server_image(engine: &FormEngine, page: u16) -> render_model::UiTexturePage {
    let atlas = engine.textures.lock();
    let page = usize::from(page - engine.textures.server_page);
    let first_slot = render_model::UI_SERVER_IMAGE_PAGE_OFFSET - ui_engine::pages::SERVER_UI_PAGE;
    match page.checked_sub(first_slot) {
        Some(slot) => atlas.slot_pages()[slot].clone(),
        None => atlas.images()[page].clone(),
    }
}

/// Leaves room before the server atlas for all of the presentation's reserved pages.
fn server_page() -> u16 {
    u16::try_from(ui_engine::pages::SERVER_UI_PAGE + 1).unwrap()
}

/// Paints through the production HUD entry point or the same image screen as a menu.
fn paint(
    engine: &FormEngine,
    screens: Option<&mut HudScreens>,
    crosshair: bool,
    blend: UiBlendMode,
    physical: [u32; 2],
    dpi: f32,
    scale: u8,
) -> Vec<UiNode> {
    let role = assets::HudTextureRole::Crosshair;
    let [width, height] = role.expected_size();
    let hud = HudPaint {
        crosshair: Some(SheetSprite {
            page: 0,
            uv: [0, 0, width as u16, height as u16],
        }),
        crosshair_blend: blend,
        ..Default::default()
    };
    paint_hud(engine, screens, crosshair, &hud, physical, dpi, scale)
}

/// Paints `hud` through the production HUD entry point or the same image screen as a menu.
fn paint_hud(
    engine: &FormEngine,
    screens: Option<&mut HudScreens>,
    crosshair: bool,
    hud: &HudPaint,
    physical: [u32; 2],
    dpi: f32,
    scale: u8,
) -> Vec<UiNode> {
    let font = fixture_font();
    let mut layouts = TextLayoutCache::new(32, 1024 * 1024);
    let metrics = TextMetrics::for_viewport(physical, DpiScale::new(dpi).unwrap(), Some(scale));
    let context = Context::desktop();
    let mut nodes = Vec::new();
    let mut next = 1;
    let mut frame = PaintFrame {
        layouts: &mut layouts,
        font: &font,
        metrics,
        solid_page: 0,
        safe_area: SafeArea::ZERO,
        content: physical.map(|side| side as f32 / dpi),
        translate: &|_| None,
        language: [0; 3],
        now: 0.0,
        nodes: &mut nodes,
        next: &mut next,
        renderers: &mut [],
    };
    match screens {
        Some(screens) => {
            screens
                .paint(
                    engine,
                    HudInput {
                        renderers_unchanged: false,
                        crosshair,
                        catalog: engine.catalog(),
                        context: &context,
                        data: Arc::new(DataSource::default()),
                        paint: hud,
                        icons: &[],
                    },
                    &mut frame,
                )
                .unwrap();
        }
        None => {
            engine
                .render_screen(
                    json_ui::vanilla::Reference::HudHudScreen.as_str(),
                    &DataSource::default(),
                    &context,
                    &json_ui::ViewState::default(),
                    ScreenArt::default(),
                    &mut frame,
                )
                .unwrap()
                .unwrap();
        }
    }
    nodes
}

#[test]
fn hud_pack_swaps_keep_nearest_sampling_and_source_texels() {
    let mut engine = engine();
    let mut screens = HudScreens::default();
    for side in [16, 128, 512, render_model::UI_SERVER_IMAGE_SIDE + 1, 16] {
        let pixels = replace_texture(&mut engine, side);
        for crosshair in [false, true] {
            let nodes = paint(
                &engine,
                Some(&mut screens),
                crosshair,
                UiBlendMode::Invert,
                [1367, 769],
                1.5,
                3,
            );
            let node = nodes
                .iter()
                .find(|node| !matches!(node.visual(), UiVisual::None))
                .unwrap();
            let (page, uv) = match node.visual() {
                UiVisual::StyledSprite {
                    texture_page,
                    uv,
                    style,
                    ..
                } => {
                    assert_eq!(*style & ui::UI_STYLE_BILINEAR, 0);
                    assert_ne!(*style & ui::UI_STYLE_GRAYSCALE, 0);
                    (*texture_page, *uv)
                }
                UiVisual::InvertedSprite { texture_page, uv } => (*texture_page, uv.map(f32::from)),
                other => panic!("expected a textured HUD sprite, got {other:?}"),
            };
            assert_eq!([uv[2] - uv[0], uv[3] - uv[1]], [side as f32; 2]);
            let image = if side > render_model::UI_SERVER_IMAGE_SIDE {
                engine.textures.lock().native_pages()[0].clone()
            } else {
                server_image(&engine, page)
            };
            let stride = image.dimensions()[0] as usize * 4;
            for row in 0..side as usize {
                let offset = (uv[1] as usize + row) * stride + uv[0] as usize * 4;
                let source = row * side as usize * 4;
                assert_eq!(
                    &image.pixels()[offset..offset + side as usize * 4],
                    &pixels[source..source + side as usize * 4]
                );
            }
        }
    }
    let menu = paint(
        &engine,
        None,
        false,
        UiBlendMode::Alpha,
        [1367, 769],
        1.5,
        3,
    );
    assert!(menu.iter().any(|node| matches!(node.visual(), UiVisual::StyledSprite { style, .. } if *style & ui::UI_STYLE_BILINEAR != 0)));
}

#[test]
fn native_crosshair_stays_on_physical_pixels_after_pack_swaps() {
    let mut engine = engine();
    let mut screens = HudScreens::default();
    for side in [None, Some(128), Some(16), None] {
        if let Some(side) = side {
            replace_texture(&mut engine, side);
        } else {
            engine.set_server_atlas(ServerAtlas::new(&[], None, 1), server_page());
        }
        for blend in [UiBlendMode::Invert, UiBlendMode::Alpha] {
            for (dpi, scale) in [(1.0, 1), (1.0, 3), (1.5, 3), (2.0, 3)] {
                let physical = [1367, 769];
                let nodes = paint(
                    &engine,
                    Some(&mut screens),
                    true,
                    blend,
                    physical,
                    dpi,
                    scale,
                );
                let node = nodes
                    .iter()
                    .find(|node| {
                        matches!(
                            node.visual(),
                            UiVisual::Sprite { .. }
                                | UiVisual::RgbCoverageSprite { .. }
                                | UiVisual::InvertedSprite { .. }
                        )
                    })
                    .unwrap();
                assert_eq!(
                    matches!(node.visual(), UiVisual::RgbCoverageSprite { .. }),
                    side.is_none() && blend == UiBlendMode::Alpha
                );
                let bounds = node.bounds();
                assert!(matches!(
                    (blend, node.visual()),
                    (UiBlendMode::Invert, UiVisual::InvertedSprite { .. })
                        | (
                            UiBlendMode::Alpha,
                            UiVisual::Sprite { .. } | UiVisual::RgbCoverageSprite { .. }
                        )
                ));
                let edges = [
                    bounds.min().x(),
                    bounds.min().y(),
                    bounds.max().x(),
                    bounds.max().y(),
                ]
                .map(|edge| edge * dpi);
                for edge in edges {
                    assert!((edge - edge.round()).abs() < 1e-3, "{edges:?}");
                }
                let gui_side = side.map_or(
                    assets::HudTextureRole::Crosshair.expected_size()[0] as f32,
                    |_| CROSSHAIR_SIDE,
                );
                assert!((edges[2] - edges[0] - gui_side * f32::from(scale)).abs() < 1e-3);
                for axis in 0..2 {
                    let center = (edges[axis] + edges[axis + 2]) * 0.5;
                    assert!((center - physical[axis] as f32 * 0.5).abs() <= 1.0 + 1e-3);
                }
            }
        }
    }
}

/// The current pack anchors the entire slot row with a zero-width custom control.
#[test]
fn combined_hotbar_renderer_paints_every_slot_from_its_anchor() {
    let mut engine = engine_with_hud(
        r#"{"namespace":"hud","hud_screen":{"type":"screen","controls":[
        {"slots":{"type":"custom","renderer":"hotbar_slots_renderer","size":[0,22],
            "anchor_from":"top_left","anchor_to":"top_left","offset":[30,10]}}
    ]}}"#,
    );
    let (png, _) = texture(20);
    let images = (0..9)
        .map(|index| (format!("textures/ui/hotbar_{index}.png"), png.clone()))
        .collect::<Vec<_>>();
    engine.set_server_atlas(ServerAtlas::new(&images, None, 1), server_page());
    let mut screens = HudScreens::default();
    let nodes = paint(
        &engine,
        Some(&mut screens),
        false,
        UiBlendMode::Alpha,
        [320, 200],
        1.0,
        1,
    );
    assert_eq!(
        screens.elements[ui::mod_hud::VanillaElement::Hotbar.index()].bounds,
        Some([30., 10., 180., 22.])
    );
    let sprites = nodes
        .iter()
        .filter(|node| matches!(node.visual(), UiVisual::Sprite { .. }))
        .collect::<Vec<_>>();
    assert_eq!(
        sprites.len(),
        9,
        "all slot backgrounds paint even though the anchor has no width"
    );
    for (index, node) in sprites.iter().enumerate() {
        let left = 30.0 + index as f32 * 20.0;
        let bounds = node.bounds();
        assert_eq!(
            [
                bounds.min().x(),
                bounds.min().y(),
                bounds.max().x(),
                bounds.max().y()
            ],
            [left, 10.0, left + 20.0, 32.0]
        );
    }
}

/// The jump fill spans the bar's own width, so a bar widened for the touch hotbar's inventory
/// button still fills completely at full charge.
#[test]
fn mount_jump_fill_spans_a_widened_bar() {
    let engine = engine_with_hud(
        r#"{"namespace":"hud","hud_screen":{"type":"screen","controls":[
        {"jump":{"type":"custom","renderer":"horse_jump_renderer","size":[202,5],
            "anchor_from":"top_left","anchor_to":"top_left","offset":[10,20]}}
    ]}}"#,
    );
    let sprite = SheetSprite {
        page: 0,
        uv: [0, 0, 182, 5],
    };
    for (filled, right) in [(1.0, 212.0), (0.5, 111.0)] {
        let hud = HudPaint {
            mount_jump: Some((sprite, sprite, filled)),
            ..Default::default()
        };
        let mut screens = HudScreens::default();
        let nodes = paint_hud(&engine, Some(&mut screens), false, &hud, [320, 200], 1.0, 1);
        let spans = nodes
            .iter()
            .filter(|node| !matches!(node.visual(), UiVisual::None))
            .map(|node| [node.bounds().min().x(), node.bounds().max().x()])
            .collect::<Vec<_>>();
        assert_eq!(spans, [[10.0, 212.0], [10.0, right]], "fill {filled}");
    }
}

#[test]
fn mount_jump_pack_art_clips_the_fill_in_pack_texels() {
    let mut engine = engine_with_hud(
        r#"{"namespace":"hud","hud_screen":{"type":"screen","controls":[
        {"jump":{"type":"custom","renderer":"horse_jump_renderer","size":[182,5]}}
    ]}}"#,
    );
    let fallback = SheetSprite {
        page: 0,
        uv: [0, 0, 182, 5],
    };
    let hud = HudPaint {
        mount_jump: Some((fallback, fallback, 0.5)),
        ..Default::default()
    };
    let mut files = vec![("textures/ui/horse_jump_full.png".to_owned(), texture(32).0)];
    for background in [false, true] {
        if background {
            files.push(("textures/ui/horse_jump_empty.png".to_owned(), texture(16).0));
        }
        engine.set_server_atlas(ServerAtlas::new(&files, None, 1), server_page());
        let nodes = paint_hud(
            &engine,
            Some(&mut HudScreens::default()),
            false,
            &hud,
            [320, 200],
            1.0,
            1,
        );
        let sprites: Vec<_> = nodes
            .iter()
            .filter_map(|node| match node.visual() {
                UiVisual::Sprite {
                    texture_page, uv, ..
                } => Some((*texture_page, uv[2] - uv[0], uv[3] - uv[1])),
                _ => None,
            })
            .collect();
        let empty = if background {
            (server_page(), 16, 16)
        } else {
            (0, 182, 5)
        };
        assert_eq!(sprites, [empty, (server_page(), 16, 32)]);
    }
}

#[test]
fn status_overrides_fall_back_to_the_regular_sprite_when_absent() {
    use crate::hud_renderers::Cell;
    let mut engine = engine_with_hud(
        r#"{"namespace":"hud","hud_screen":{"type":"screen","controls":[
        {"hearts":{"type":"custom","renderer":"horse_heart_renderer","size":[90,9]}}
    ]}}"#,
    );
    let mut cell = Cell::icon([0.0; 2], "textures/ui/heart_background");
    cell.preferred = Some("textures/ui/heart_blink");
    let hud = HudPaint {
        mount_hearts: vec![cell],
        ..Default::default()
    };
    let mut files = vec![("textures/ui/heart_background.png".to_owned(), texture(9).0)];
    for side in [9, 18] {
        if side == 18 {
            files.push(("textures/ui/heart_blink.png".to_owned(), texture(side).0));
        }
        engine.set_server_atlas(ServerAtlas::new(&files, None, 1), server_page());
        let nodes = paint_hud(
            &engine,
            Some(&mut HudScreens::default()),
            false,
            &hud,
            [320, 200],
            1.0,
            1,
        );
        assert!(nodes.iter().any(|node| matches!(node.visual(), UiVisual::Sprite { uv, .. } if u32::from(uv[2] - uv[0]) == side)));
    }
}

/// Hiding a group preserves its paint bounds and the neighbour's position across replays.
#[test]
fn named_elements_retain_clipped_art_and_reuse_hidden_paint() {
    use ui::mod_hud::VanillaElement::Hotbar;
    check_hidden_group(
        r#"{"namespace":"hud","hud_screen":{"type":"screen","controls":[
        {"hud_title_text":{"type":"label","size":[150,20],"text":"A","shadow":true,"text_alignment":"right"}},
        {"hotbar_panel":{"type":"image","texture":"textures/ui/cross_hair","size":[20,10],
            "anchor_from":"top_left","anchor_to":"top_left","offset":[30,40]}},
        {"java_exp_bar":{"type":"image","texture":"textures/ui/cross_hair","size":[16,4],
            "anchor_from":"top_left","anchor_to":"top_left","offset":[32,34]}}
    ]}}"#,
        Hotbar,
    );
}

#[test]
fn named_elements_hide_experience_and_boss_bars_independently() {
    use ui::mod_hud::VanillaElement::{BossBars, Experience};
    let layout = r#"{"namespace":"hud","hud_screen":{"type":"screen","controls":[
        {"hotbar_panel":{"type":"image","texture":"textures/ui/cross_hair","size":[20,10],
            "anchor_from":"top_left","anchor_to":"top_left","offset":[30,40]}},
        {"boss_health_panel":{"type":"panel","size":["100%","100%"],"controls":[
            {"progress_bar_for_collections":{"type":"panel","size":["100%","100%"],"controls":[
                {"empty_progress_bar":{"type":"image","texture":"textures/ui/cross_hair","size":[16,4],
                    "anchor_from":"top_left","anchor_to":"top_left","offset":[32,8]}}
            ]}}
        ]}},
        {"exp_rend":{"type":"panel","size":["100%","100%"],"controls":[
            {"resizing_xp_bar_with_hotbar":{"type":"panel","size":["100%","100%"],"controls":[
                {"empty_progress_bar":{"type":"image","texture":"textures/ui/cross_hair","size":[16,4],
                    "anchor_from":"top_left","anchor_to":"top_left","offset":[32,34]}}
            ]}}
        ]}}
    ]}}"#;
    for group in [Experience, BossBars] {
        check_hidden_group(layout, group);
    }
}

fn check_hidden_group(layout: &str, group: ui::mod_hud::VanillaElement) {
    use ui::mod_hud::{
        HiddenElements,
        VanillaElement::{Experience, Hotbar},
    };
    let mut engine = engine_with_hud(layout);
    replace_texture(&mut engine, 16);
    let mut screens = HudScreens::default();
    let font = fixture_font();
    let mut layouts = TextLayoutCache::new(32, 1024 * 1024);
    let metrics = TextMetrics::for_viewport([640, 400], DpiScale::new(1.).unwrap(), Some(2));
    let data = Arc::new(DataSource::default());
    let context = Context::desktop();
    let mut first_ink = None;
    for (hidden, replay) in [(false, false), (true, false), (true, true), (false, false)] {
        screens.hidden = HiddenElements::from_elements(hidden.then_some(group));
        let mut nodes = Vec::new();
        screens
            .paint(
                &engine,
                HudInput {
                    renderers_unchanged: true,
                    crosshair: false,
                    catalog: engine.catalog(),
                    context: &context,
                    data: Arc::clone(&data),
                    paint: &HudPaint::default(),
                    icons: &[],
                },
                &mut PaintFrame {
                    layouts: &mut layouts,
                    font: &font,
                    metrics,
                    solid_page: 0,
                    safe_area: SafeArea::ZERO,
                    content: [640., 400.],
                    translate: &|_| None,
                    language: [0; 3],
                    now: 0.,
                    nodes: &mut nodes,
                    next: &mut 1,
                    renderers: &mut [],
                },
            )
            .unwrap();
        assert_eq!(screens.reused(false), replay);
        // The square texture keeps its aspect ratio inside each wider control.
        assert_eq!(
            screens.elements[Hotbar.index()].bounds,
            Some([35., 40., 10., 10.])
        );
        assert_eq!(
            screens.elements[Experience.index()].bounds,
            Some([38., 34., 4., 4.])
        );
        assert_eq!(
            nodes.iter().filter(|node| node.parent().is_some()).count(),
            if hidden { 2 } else { 3 }
        );
        if group == Hotbar {
            let ink = screens.elements[ui::mod_hud::VanillaElement::Title.index()]
                .bounds
                .unwrap();
            assert!(ink[2] < 150.);
            assert_eq!(ink, *first_ink.get_or_insert(ink));
        } else {
            assert_eq!(
                screens.elements[ui::mod_hud::VanillaElement::BossBars.index()].bounds,
                Some([38., 8., 4., 4.])
            );
        }
    }
}
