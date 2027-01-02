use crate::test_support::mini_carrier;
use crate::ui_runtime::presentation::forms::screen_registry::registry;
use json_ui::{Catalog, Context, DataSource, ViewState};
use ui::FONT_DESIGN_PIXEL_TEXELS;
use ui::{DpiScale, SafeArea, TextLayoutCache, UiNode, UiVisual};
use ui_engine::test_support::fixture_font;
use ui_engine::text_metrics::TextMetrics;
use ui_engine::{
    atlas::ServerAtlas,
    engine::{FormEngine, ScreenArt, screen::PaintFrame},
};
use ui_screens::hud_renderers::{
    CROSSHAIR_SIDE, CROSSHAIR_TEXTURE, HudPaint, HudRenderer, SheetSprite,
};

const FALLBACK: SheetSprite = SheetSprite {
    page: 1,
    uv: {
        let [width, height] = assets::HudTextureRole::Crosshair.expected_size();
        [0, 0, width as u16, height as u16]
    },
};

/// Builds a cursor screen with optional server texture overrides.
fn engine(files: &[(String, Vec<u8>)]) -> FormEngine {
    let mut catalog = Catalog::default();
    let (namespace, name) = json_ui::vanilla::Reference::HudCrosshairHudCrosshairScreen
        .as_str()
        .split_once('.')
        .unwrap();
    let definition = serde_json::json!({
        "namespace": namespace,
        (name): {"type": "screen", "controls": [{
            "cursor": {"type": "custom", "renderer": "cursor_renderer",
                "size": [CROSSHAIR_SIDE, CROSSHAIR_SIDE]}
        }]}
    });
    catalog.overlay_text("ui/crosshair_test.json", &definition.to_string());
    let mut engine = FormEngine::new(
        mini_carrier(),
        catalog,
        2,
        registry(),
        crate::ui_runtime::presentation::forms::texture_sources::downloads(),
        ui_engine::sources::ImageWork::inline(),
    );
    engine.set_server_atlas(ServerAtlas::new(files, None, 1), 3);
    engine
}

/// Emits cursor geometry for one visibility and blending combination.
fn draw(engine: &FormEngine, visible: bool, blend: ui::UiBlendMode) -> (Vec<UiNode>, f32) {
    let font = fixture_font();
    let metrics = TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), None);
    let px = metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
    let hud = HudPaint {
        crosshair: visible.then_some(FALLBACK),
        crosshair_blend: blend,
        ..Default::default()
    };
    let mut layouts = TextLayoutCache::new(32, 1024 * 1024);
    let mut nodes = Vec::new();
    let mut next = 1;
    engine
        .render_screen(
            json_ui::vanilla::Reference::HudCrosshairHudCrosshairScreen.as_str(),
            &DataSource::default(),
            &Context::default(),
            &ViewState::default(),
            ScreenArt::default(),
            &mut PaintFrame {
                layouts: &mut layouts,
                font: &font,
                metrics,
                solid_page: 0,
                safe_area: SafeArea::ZERO,
                content: [1280.0, 720.0],
                translate: &|_| None,
                language: [0; 3],
                now: 0.0,
                nodes: &mut nodes,
                next: &mut next,
                renderers: &mut [&mut HudRenderer {
                    hud: &hud,
                    hunger_update: None,
                    bounds: None,
                    effect_bounds: None,
                    cursors: None,
                }],
            },
        )
        .unwrap()
        .expect("resolved cursor screen");
    (nodes, px)
}

/// Encodes a solid pack texture to check atlas selection.
fn texture(color: [u8; 4]) -> Vec<u8> {
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(32, 32, image::Rgba(color))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    png
}

#[test]
fn crosshair_uses_the_pack_texture_without_a_ui_override() {
    let color = [22, 33, 44, 255];
    let mut engine = engine(&[(format!("{CROSSHAIR_TEXTURE}.png"), texture(color))]);
    let (nodes, px) = draw(&engine, true, ui::UiBlendMode::Invert);
    let node = nodes
        .iter()
        .find(|node| matches!(node.visual(), UiVisual::InvertedSprite { .. }))
        .expect("inverting crosshair");
    let UiVisual::InvertedSprite { texture_page, uv } = node.visual() else {
        unreachable!()
    };
    assert_eq!(
        *texture_page, 3,
        "pack texture replaces the pinned HUD sprite"
    );
    assert_eq!(
        [uv[2] - uv[0], uv[3] - uv[1]],
        [32, 32],
        "full texture, not an icons-sheet crop"
    );
    assert_eq!(node.bounds().width(), CROSSHAIR_SIDE * px);
    assert_eq!(node.bounds().height(), CROSSHAIR_SIDE * px);
    let pages = engine
        .take_server_pages()
        .expect("crosshair atlas uploaded");
    let width = pages[0].dimensions()[0] as usize;
    let offset = (usize::from(uv[1]) * width + usize::from(uv[0])) * 4;
    assert_eq!(&pages[0].pixels()[offset..offset + 4], &color);
}

#[test]
fn resource_pack_icons_sheet_replaces_the_crosshair() {
    let role = assets::HudTextureRole::Crosshair;
    for scale in [1, 2] {
        let [native_width, native_height] = assets::HUD_ICONS_SHEET_SIZE;
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(
            native_width * scale,
            native_height * scale,
            image::Rgba([22, 33, 44, 255]),
        )
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
        let engine = engine(&[(role.source_path().into(), png)]);
        let (nodes, px) = draw(&engine, true, ui::UiBlendMode::Invert);
        let node = nodes
            .iter()
            .find(|node| matches!(node.visual(), UiVisual::InvertedSprite { .. }))
            .expect("crosshair");
        let UiVisual::InvertedSprite { texture_page, uv } = node.visual() else {
            unreachable!()
        };
        let placed = engine.textures.lock().placement("textures/gui/icons");
        assert_eq!(
            *texture_page,
            3 + placed.expect("the sheet is resident").page,
            "pack icons sheet replaces the carrier crop"
        );
        let [_, _, width, height] = role.source_crop().unwrap();
        assert_eq!(
            [uv[2] - uv[0], uv[3] - uv[1]],
            [(width * scale) as u16, (height * scale) as u16]
        );
        assert_eq!(node.bounds().width(), width as f32 * px);
        let (normal, _) = draw(&engine, true, ui::UiBlendMode::Alpha);
        assert!(normal.iter().any(|node| matches!(node.visual(),
            UiVisual::RgbCoverageSprite { texture_page: page, uv: region, .. }
                if page == texture_page && region == uv)));
    }
}

#[test]
fn crosshair_missing_or_invalid_texture_keeps_the_builtin_hud_sprite() {
    for files in [
        Vec::new(),
        vec![(format!("{CROSSHAIR_TEXTURE}.png"), vec![0])],
        vec![(
            assets::HudTextureRole::Crosshair.source_path().into(),
            vec![0],
        )],
    ] {
        let engine = engine(&files);
        let (nodes, _) = draw(&engine, true, ui::UiBlendMode::Invert);
        assert!(nodes.iter().any(|node| matches!(node.visual(),
            UiVisual::InvertedSprite { texture_page, uv } if *texture_page == FALLBACK.page && *uv == FALLBACK.uv
        )));
    }
}

#[test]
fn crosshair_pack_texture_does_not_bypass_visibility() {
    let engine = engine(&[(format!("{CROSSHAIR_TEXTURE}.png"), texture([255; 4]))]);
    let (nodes, _) = draw(&engine, false, ui::UiBlendMode::Invert);
    assert!(
        !nodes
            .iter()
            .any(|node| matches!(node.visual(), UiVisual::InvertedSprite { .. }))
    );
}

#[test]
fn crosshair_color_toggle_preserves_pack_art_and_geometry() {
    for files in [
        Vec::new(),
        vec![(
            format!("{CROSSHAIR_TEXTURE}.png"),
            texture([22, 33, 44, 255]),
        )],
    ] {
        let engine = engine(&files);
        let (inverted, _) = draw(&engine, true, ui::UiBlendMode::Invert);
        let (normal, _) = draw(&engine, true, ui::UiBlendMode::Alpha);
        let inverted = inverted
            .iter()
            .find(|node| matches!(node.visual(), UiVisual::InvertedSprite { .. }))
            .unwrap();
        // Icons-sheet art keys out its background; standalone pack art keeps its own alpha.
        let normal = normal
            .iter()
            .find(|node| {
                matches!(
                    node.visual(),
                    UiVisual::Sprite { .. } | UiVisual::RgbCoverageSprite { .. }
                )
            })
            .unwrap();
        assert_eq!(inverted.bounds(), normal.bounds());
        let UiVisual::InvertedSprite { texture_page, uv } = inverted.visual() else {
            unreachable!()
        };
        let expected = if files.is_empty() {
            UiVisual::RgbCoverageSprite {
                texture_page: *texture_page,
                uv: *uv,
                color: [255; 4],
            }
        } else {
            UiVisual::Sprite {
                texture_page: *texture_page,
                uv: *uv,
                color: [255; 4],
            }
        };
        assert_eq!(normal.visual(), &expected);
        let (hidden, _) = draw(&engine, false, ui::UiBlendMode::Alpha);
        assert!(!hidden.iter().any(|node| matches!(
            node.visual(),
            UiVisual::Sprite { .. }
                | UiVisual::RgbCoverageSprite { .. }
                | UiVisual::InvertedSprite { .. }
        )));
    }
}

/// How standalone pack art draws with Invert Crosshair off and on, `pixel` giving each texel.
fn standalone_visuals(side: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> [UiVisual; 2] {
    let mut png = Vec::new();
    image::RgbaImage::from_fn(side, side, |x, y| image::Rgba(pixel(x, y)))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let engine = engine(&[(format!("{CROSSHAIR_TEXTURE}.png"), png)]);
    [ui::UiBlendMode::Alpha, ui::UiBlendMode::Invert].map(|blend| {
        draw(&engine, true, blend)
            .0
            .iter()
            .map(UiNode::visual)
            .find(|visual| !matches!(visual, UiVisual::None))
            .expect("crosshair")
            .clone()
    })
}

/// A cross through the middle of a `side` square, reaching its edges when `full`.
fn on_cross([x, y]: [u32; 2], side: u32, full: bool) -> bool {
    let margin = if full { 0 } else { side / 4 };
    let arm = |along: u32, across: u32| {
        across.abs_diff(side / 2) < side / 16 && (margin..side - margin).contains(&along)
    };
    arm(x, y) || arm(y, x)
}

/// Ported packs ship invert-blend art, whose black background must not show as a box.
#[test]
fn standalone_art_on_opaque_black_draws_only_its_cross_when_not_inverted() {
    // The atlas packs small art on a shared page, and bigger art on its own.
    for side in [32, 128, 400, 600] {
        for full in [false, true] {
            let [normal, inverted] = standalone_visuals(side, |x, y| {
                if on_cross([x, y], side, full) {
                    [200, 200, 200, 255]
                } else {
                    [0, 0, 0, 255]
                }
            });
            let UiVisual::RgbCoverageSprite {
                texture_page,
                uv,
                color,
            } = normal
            else {
                panic!("side {side}: the black background shows: {normal:?}");
            };
            assert_eq!(color, [255; 4]);
            assert_eq!(inverted, UiVisual::InvertedSprite { texture_page, uv });
        }
    }
}

/// Art with its own transparency, or no black background, keeps every authored colour.
#[test]
fn standalone_art_with_its_own_shape_keeps_dark_outlines_when_not_inverted() {
    let side = 32;
    let outlined = |x: u32, y: u32| {
        if on_cross([x, y], side, false) {
            [255; 4]
        } else if (8..24).contains(&x) && (8..24).contains(&y) {
            [0, 0, 0, 255]
        } else {
            [0; 4]
        }
    };
    // A black frame around a transparent middle.
    let framed = |x: u32, y: u32| {
        let edge = |at: u32| at < 4 || at >= side - 4;
        [0, 0, 0, if edge(x) || edge(y) { 255 } else { 0 }]
    };
    let see_through = |_: u32, _: u32| [0, 0, 0, 128];
    let colored = |x: u32, y: u32| {
        if on_cross([x, y], side, false) {
            [0, 0, 0, 255]
        } else {
            [40, 90, 200, 255]
        }
    };
    let arts: [&dyn Fn(u32, u32) -> [u8; 4]; 4] = [&outlined, &framed, &see_through, &colored];
    for (index, art) in arts.into_iter().enumerate() {
        let [normal, inverted] = standalone_visuals(side, art);
        let UiVisual::Sprite {
            texture_page,
            uv,
            color,
        } = normal
        else {
            panic!("art {index} lost its authored colours: {normal:?}");
        };
        assert_eq!(color, [255; 4]);
        assert_eq!(inverted, UiVisual::InvertedSprite { texture_page, uv });
    }
}
