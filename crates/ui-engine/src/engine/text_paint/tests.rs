use super::*;

mod glyph_overflow;

use assets::{
    FontPixels, FontRendering, FontTexturePage, GlyphMetrics, RuntimeUiAssets, encode_font_catalog,
    encode_ui_catalog,
};
use json_ui::{Catalog, Context, DataSource, bind_screen, render_bound, resolve};
use sha2::{Digest, Sha256};
use ui::{DpiScale, SafeArea, UiTree};

use crate::{
    caret::{TextSpot, nearest_boundary},
    engine::{
        FormEngine, ScreenArt,
        screen::{CustomDraw, CustomRenderer, PaintFrame, ScreenRegistry},
    },
    frame::EngineFrame,
    sources::{ImageWork, RemoteImage, RemoteSource},
    test_support::fixture_font,
};

/// An em-tall rectangle isolates native face sizing from differences in glyph artwork.
fn native_font(em: u16) -> RuntimeFontCatalog {
    let pixels: Arc<[u8]> = vec![255; usize::from(em) * usize::from(em)].into();
    let page = FontTexturePage {
        source_path: "font/native-label-fixture.png".into(),
        source_bytes: pixels.len() as u32,
        source_sha256: [1; 32],
        pixels_sha256: Sha256::digest(&pixels).into(),
        width: u32::from(em),
        height: u32::from(em),
        pixels: FontPixels::Coverage(pixels),
    };
    let face = assets::carriers::FONT_TEN.font_face.unwrap();
    let source = face.line_metrics_at(u32::from(em));
    let glyphs = ['0', '\u{fffd}'].map(|codepoint| GlyphMetrics {
        codepoint,
        page: 0,
        uv: [0, 0, em, em],
        bearing: [0, -(source.ascent_64 as i16 / 64)],
        advance_64: em as i16 * 64,
    });
    let manifest = [2; 32];
    let bytes = encode_font_catalog(manifest, &glyphs, &[page]).unwrap();
    RuntimeFontCatalog::decode(&bytes, manifest)
        .unwrap()
        .with_rendering(FontRendering::NativeSdf)
        .with_line_metrics(source)
        .unwrap()
}

/// Measures the actual glyph height and distance between the two painted lines.
fn line_geometry(layout: &ui::TextLayout) -> [i32; 2] {
    assert_eq!(layout.line_count(), 2);
    assert!(!layout.ellipsized());
    let [first, second] = layout.glyphs() else {
        panic!("the label must draw one glyph on each line");
    };
    assert_eq!([first.line, second.line], [0, 1]);
    assert!(first.bounds_64[3] <= second.bounds_64[1], "lines overlap");
    [
        first.bounds_64[3] - first.bounds_64[1],
        second.bounds_64[1] - first.bounds_64[1],
    ]
}

#[test]
fn native_face_normalizes_outline_line_height_across_rasters() {
    let face = assets::carriers::FONT_TEN.font_face.unwrap();
    // The substitute's own name: the JSON-UI alias moves two-line labels to the backup.
    let alias = face.name;
    let default = fixture_font();
    // Different raster sizes ensure sizing follows the catalog rather than a face-name table.
    for em in [26, 52] {
        let font = default
            .with_named_font(face.name, &native_font(em))
            .unwrap();
        assert_eq!(font.font_named(alias).rendering(), FontRendering::NativeSdf);
        for dpi in [1.0, 1.5] {
            for factor in [0.5, 1.0, 2.0, 13.0] {
                let metrics =
                    TextMetrics::for_viewport([1280, 720], DpiScale::new(dpi).unwrap(), Some(2));
                let px = metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
                let options = TextOptions {
                    font_type: Some(alias.into()),
                    ..Default::default()
                };
                let dest = [0.0, 0.0, 800.0, 800.0];
                let mut layouts = TextLayoutCache::new(4, 1 << 20);
                let native = layouts
                    .layout(painted_label_request(
                        metrics,
                        "0\n0",
                        dest,
                        &font,
                        factor,
                        &options,
                        TextAlign::Left,
                        px,
                    ))
                    .unwrap();
                let native_geometry = line_geometry(&native);
                let source = font.font_named(alias).line_metrics().unwrap();
                let height = (source.ascent_64 + source.descent_64) as f32;
                let expected = [
                    source.em_64 as f32 / height * OUTLINE_LABEL_HEIGHT_GUI,
                    OUTLINE_LABEL_HEIGHT_GUI,
                ]
                .map(|value| (value * factor * px * 64.0).round() as i32);
                for (expected, actual) in expected.into_iter().zip(native_geometry) {
                    // Scale and glyph edges have fixed-point rounding at each raster size.
                    assert!(
                        (expected - actual).abs() <= 5,
                        "em {em}, DPI {dpi}, factor {factor}: {expected} != {actual}"
                    );
                }
                let shape = LabelShape {
                    scale: f64::from(factor),
                    line_padding: 0.0,
                    hide_hyphen: false,
                };
                let measured = Measure {
                    layouts: &RefCell::new(&mut layouts),
                    font: &font,
                    metrics,
                    px,
                    translate: &|_| None,
                }
                .named_label("0\n0", alias, None, None, shape);
                assert_eq!(
                    measured,
                    native
                        .size_64()
                        .map(|size| f64::from(size) / 64.0 / f64::from(px))
                );
            }
        }
    }
}

#[test]
fn absent_alias_keeps_default_bitmap_label_metrics() {
    let font = fixture_font();
    let metrics = TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), Some(2));
    let options = TextOptions {
        font_type: assets::carriers::FONT_TEN
            .font_face
            .unwrap()
            .json_ui_alias
            .map(str::to_owned),
        ..Default::default()
    };
    let request = |options| {
        painted_label_request(
            metrics,
            "0\n0",
            [0.0, 0.0, 400.0, 400.0],
            &font,
            1.0,
            options,
            TextAlign::Left,
            metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32,
        )
    };
    let mut layouts = TextLayoutCache::new(4, 1 << 20);
    let default_options = TextOptions::default();
    let bitmap = layouts.layout(request(&default_options)).unwrap();
    let fallback = layouts.layout(request(&options)).unwrap();
    assert_eq!(bitmap.key(), fallback.key());
    assert_eq!(bitmap.glyphs(), fallback.glyphs());
    assert_eq!(
        bitmap.key().line_height_64,
        TEXT_PITCH * FONT_DESIGN_PIXEL_TEXELS * 64
    );
    assert_eq!(bitmap.key().baseline_64, metrics.baseline_64);
}

#[test]
fn named_labels_paint_all_lines_at_their_measured_height() {
    let face = assets::carriers::FONT_TEN.font_face.unwrap();
    let alias = face.json_ui_alias.unwrap();
    let text = ["0"; 13].join("\n");
    for em in [26, 52] {
        let font = fixture_font()
            .with_named_font(face.name, &native_font(em))
            .unwrap();
        for dpi in [1.0, 1.5] {
            for factor in [0.5, 1.0, 2.0] {
                for padding in [0.0, 1.5] {
                    let metrics = TextMetrics::for_viewport(
                        [1280, 720],
                        DpiScale::new(dpi).unwrap(),
                        Some(2),
                    );
                    let px = metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
                    let mut layouts = TextLayoutCache::new(4, 1 << 20);
                    let measured = Measure {
                        layouts: &RefCell::new(&mut layouts),
                        font: &font,
                        metrics,
                        px,
                        translate: &|_| None,
                    }
                    .named_label(
                        &text,
                        alias,
                        None,
                        None,
                        LabelShape {
                            scale: f64::from(factor),
                            line_padding: f64::from(padding),
                            hide_hyphen: false,
                        },
                    );
                    let options = TextOptions {
                        font_type: Some(alias.into()),
                        line_padding: padding,
                        ..Default::default()
                    };
                    let height = (measured[1] * f64::from(px)) as f32;
                    let request = painted_label_request(
                        metrics,
                        &text,
                        [0.0, 0.0, 800.0, height],
                        &font,
                        factor,
                        &options,
                        TextAlign::Left,
                        px,
                    );
                    let painted = layouts.layout(request).unwrap();
                    assert_eq!(
                        painted.line_count(),
                        13,
                        "em {em}, DPI {dpi}, factor {factor}, padding {padding}"
                    );
                    assert!(!painted.ellipsized());
                    assert_eq!(painted.size_64()[1] as f32 / 64.0, height);
                    let shortened = layouts
                        .layout(painted_label_request(
                            metrics,
                            &text,
                            [0.0, 0.0, 800.0, height - 1.0],
                            &font,
                            factor,
                            &options,
                            TextAlign::Left,
                            px,
                        ))
                        .unwrap();
                    assert_eq!(shortened.line_count(), 12);
                    assert!(shortened.ellipsized());
                }
            }
        }
    }
}

/// Text-only fixtures must never request downloaded artwork.
struct NoImages;

impl RemoteSource for NoImages {
    /// Rejects any unexpected image request from a text-only screen.
    fn state(&self, _url: &str) -> RemoteImage {
        panic!("the text fixture must not request images")
    }
}

/// Paints an editable, shadowed label through the same engine path that exports caret data.
fn paint_edit_label(
    font: &RuntimeFontCatalog,
    metrics: TextMetrics,
    factor: f32,
    name: &str,
    text: &str,
) -> (EngineFrame, Vec<UiNode>) {
    let json = serde_json::json!({
        "namespace": "fixture",
        "screen": {
            "type": "edit_box", "size": [300, 100], "text_control": "value", "max_length": 64,
            "anchor_from": "top_left", "anchor_to": "top_left",
            "controls": [{"value": {
                "type": "label", "text": text, "localize": false,
                "size": [300, 100], "anchor_from": "top_left", "anchor_to": "top_left",
                "offset": [8.25, 8.25], "font_scale_factor": factor, "font_type": name, "shadow": true
            }}]
        }
    })
    .to_string();
    paint_fixture(font, metrics, &json)
}

/// Resolves, lays out and paints an original text-only screen through the owning engine.
fn paint_fixture(
    font: &RuntimeFontCatalog,
    metrics: TextMetrics,
    json: &str,
) -> (EngineFrame, Vec<UiNode>) {
    paint_fixture_selection(font, metrics, json, None, None, None)
}

#[test]
fn long_form_label_paints_a_visible_prefix() {
    let text = "0".repeat(ui::UiLimits::MAX_TEXT_BYTES + 4_096);
    let json = serde_json::json!({"namespace":"fixture", "screen":{
        "type":"screen", "controls":[{"form_label":{
            "type":"label", "text":text, "localize":false, "size":[300,100],
            "anchor_from":"top_left", "anchor_to":"top_left"
        }}]
    }})
    .to_string();
    let metrics = TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), Some(2));
    let (_, nodes) = paint_fixture(&fixture_font(), metrics, &json);
    assert!(nodes.iter().any(|node| matches!(node.visual(),
        UiVisual::Text { layout, .. } if layout.glyphs().iter().any(|glyph| glyph.codepoint == '0')
    )), "the form label must paint part of its text");
    let mut tree = UiTree::new(nodes).unwrap();
    tree.layout(
        rect(0.0, 0.0, 1280.0, 720.0).unwrap(),
        UiScale::default(),
        SafeArea::ZERO,
    )
    .unwrap();
    assert!(!tree.build_draw_list().unwrap().vertices.is_empty());
}

struct InvertedArtwork;

impl CustomRenderer for InvertedArtwork {
    fn paint(
        &mut self,
        draw: &CustomDraw<'_>,
        canvas: &mut Canvas<'_>,
    ) -> Result<bool, PaintError> {
        if draw.renderer != "fixture_invert" {
            return Ok(false);
        }
        canvas.push(
            UiVisual::InvertedSprite {
                texture_page: 0,
                uv: [0, 0, 1, 1],
            },
            draw.dest,
        )?;
        Ok(true)
    }
}

/// Paints a focused root edit box with the host's actual selection feedback.
fn paint_fixture_selection(
    font: &RuntimeFontCatalog,
    metrics: TextMetrics,
    json: &str,
    selection: Option<[usize; 2]>,
    opacity_scale: Option<f32>,
    text_format: Option<crate::engine::TextFormat<'_>>,
) -> (EngineFrame, Vec<UiNode>) {
    static REGISTRY: std::sync::OnceLock<ScreenRegistry> = std::sync::OnceLock::new();
    let registry = REGISTRY.get_or_init(|| ScreenRegistry::new(Context::desktop()));
    let bytes = encode_ui_catalog([1; 32], &[], &[], &[], &[]).unwrap();
    let assets = Arc::new(RuntimeUiAssets::decode(&bytes).unwrap());
    let engine = FormEngine::new(
        assets,
        Catalog::default(),
        0,
        registry,
        Arc::new(NoImages),
        ImageWork::inline(),
    );
    let catalog = Catalog::from_files([
        ("ui/_global_variables.json", b"{}".as_slice()),
        (
            "ui/_ui_defs.json",
            br#"{"ui_defs":["ui/fixture.json"]}"#.as_slice(),
        ),
        ("ui/fixture.json", json.as_bytes()),
    ])
    .unwrap();
    let context = Context::desktop();
    let resolved = resolve(&catalog, "fixture.screen", &context)
        .control
        .expect("editable fixture resolves");
    let view = json_ui::ViewState {
        focused: selection.map(|_| format!("/{}", resolved.name)),
        ..Default::default()
    };
    let bound = bind_screen(
        &resolved,
        &catalog,
        &context,
        &DataSource::new(),
        &mut Default::default(),
    );
    let mut nodes = Vec::new();
    let mut next = 1;
    let frame = engine
        .draw(
            ScreenArt {
                opacity_scale,
                text_format,
                view: selection.map(|_| &view),
                edit: selection.map(|range| super::super::host_edit::Feedback::new(Some(range))),
                ..Default::default()
            },
            &mut PaintFrame {
                layouts: &mut TextLayoutCache::new(4, 1 << 20),
                font,
                metrics,
                solid_page: 0,
                safe_area: SafeArea::ZERO,
                content: [1280.0, 720.0].map(|edge| edge / metrics.dpi_scale.get()),
                translate: &|key| (key == "000").then(|| "0\n0".into()),
                language: [0; 3],
                now: 0.0,
                nodes: &mut nodes,
                next: &mut next,
                renderers: &mut [&mut InvertedArtwork],
            },
            |env, root| {
                let render = render_bound(bound, root, env, &view);
                if let Some(key) = view.focused.as_deref() {
                    let edit = render
                        .hits
                        .iter()
                        .find(|hit| hit.key == key)
                        .and_then(|hit| hit.widget.edit.as_ref())
                        .expect("focus resolves to the laid-out edit box");
                    assert!(edit.text_target.is_some(), "the focused edit owns a label");
                }
                Some(render)
            },
        )
        .unwrap()
        .expect("editable label draws");
    (frame, nodes)
}

#[test]
fn named_edit_metadata_places_caret_at_the_painted_character_boundary() {
    let face = assets::carriers::FONT_TEN.font_face.unwrap();
    let alias = face.json_ui_alias.unwrap();
    let default = fixture_font();
    for em in [26, 52] {
        let font = default
            .with_named_font(face.name, &native_font(em))
            .unwrap();
        for name in [alias, "default", "unavailable"] {
            for dpi in [1.0, 1.5] {
                for factor in [0.5, 1.0, 2.0] {
                    let metrics = TextMetrics::for_viewport(
                        [1280, 720],
                        DpiScale::new(dpi).unwrap(),
                        Some(2),
                    );
                    let (frame, nodes) = paint_edit_label(&font, metrics, factor, name, "0000");
                    let [edit] = frame.edit_texts.as_slice() else {
                        panic!("one edit box");
                    };
                    let (node, layout) = nodes
                        .iter()
                        .find_map(|node| match node.visual() {
                            UiVisual::Text { layout, .. } => Some((node, layout)),
                            _ => None,
                        })
                        .expect("painted label");
                    assert_eq!(
                        edit.left,
                        node.bounds().min().x(),
                        "caret and painted text use the same fractional origin"
                    );
                    let spot = TextSpot {
                        layout: None,
                        field: (),
                        bounds: node.bounds(),
                        left: edit.left,
                        factor: edit.scale,
                        effect_scale_1024: edit.effect_scale_1024,
                        font: edit.font.clone(),
                        letter_spacing_64: 0,
                        metrics,
                    };
                    let mut layouts = TextLayoutCache::new(4, 1 << 20);
                    let width = spot.width(&mut layouts, &font, "0000");
                    assert_eq!(width, layout.size_64()[0] as f32 / 64.0);
                    let x = layout.glyphs()[2].bounds_64[0] as f32 / 64.0;
                    let caret = nearest_boundary("0000", x, |prefix| {
                        spot.width(&mut layouts, &font, prefix)
                    });
                    assert_eq!(caret, 2, "em {em}, DPI {dpi}, factor {factor}, face {name}");
                }
            }
        }
    }
}

#[test]
fn named_label_shadow_keeps_its_display_offset_across_raster_sizes() {
    let face = assets::carriers::FONT_TEN.font_face.unwrap();
    let alias = face.json_ui_alias.unwrap();
    for em in [26, 52] {
        let default = fixture_font();
        let font = default
            .with_named_font(face.name, &native_font(em))
            .unwrap();
        for name in [alias, "default", "unavailable"] {
            for dpi in [1.0, 1.5] {
                for factor in [0.5, 1.0, 2.0] {
                    let metrics = TextMetrics::for_viewport(
                        [1280, 720],
                        DpiScale::new(dpi).unwrap(),
                        Some(2),
                    );
                    let (_, nodes) = paint_edit_label(&font, metrics, factor, name, "0000");
                    let viewport = rect(0.0, 0.0, 1280.0, 720.0).unwrap();
                    let mut tree = UiTree::new(nodes).unwrap();
                    tree.layout(viewport, UiScale::default(), SafeArea::ZERO)
                        .unwrap();
                    let draw = tree.build_draw_list().unwrap();
                    assert_eq!(draw.vertices.len(), 32, "four shadowed glyphs");
                    let (shadow, ink) = draw.vertices.split_at(16);
                    let expected =
                        ui::TEXT_SHADOW_OFFSET_64 as f32 / 64.0 * metrics.scale.get() * factor;
                    for (shadow, ink) in shadow.iter().zip(ink) {
                        for axis in 0..2 {
                            let offset = shadow.position[axis] - ink.position[axis];
                            assert!(
                                (offset - expected).abs() <= 1.0 / 32.0,
                                "em {em}, DPI {dpi}, factor {factor}, face {name}: {offset} != {expected}"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn named_styled_font_effects_use_display_units_at_every_raster_resolution() {
    let face = assets::carriers::FONT_TEN.font_face.unwrap();
    let alias = face.json_ui_alias.unwrap();
    for em in [26, 52] {
        let font = fixture_font()
            .with_named_font(face.name, &native_font(em))
            .unwrap();
        for dpi in [1.0, 1.5] {
            for factor in [1.0, 1.3] {
                let metrics =
                    TextMetrics::for_viewport([1280, 720], DpiScale::new(dpi).unwrap(), Some(2));
                let text = "§l§o0000";
                let (frame, nodes) = paint_edit_label(&font, metrics, factor, alias, text);
                let [edit] = frame.edit_texts.as_slice() else {
                    panic!("one edit field")
                };
                let (node, layout) = nodes
                    .iter()
                    .find_map(|node| match node.visual() {
                        UiVisual::Text { layout, .. } => Some((node, Arc::clone(layout))),
                        _ => None,
                    })
                    .unwrap();
                let spot = TextSpot {
                    layout: None,
                    field: (),
                    bounds: node.bounds(),
                    left: edit.left,
                    factor: edit.scale,
                    effect_scale_1024: edit.effect_scale_1024,
                    font: edit.font.clone(),
                    letter_spacing_64: 0,
                    metrics,
                };
                assert_eq!(
                    spot.width(&mut TextLayoutCache::new(4, 1 << 20), &font, text),
                    layout.size_64()[0] as f32 / 64.0
                );
                let mut tree = UiTree::new(nodes).unwrap();
                tree.layout(
                    rect(0.0, 0.0, 1280.0, 720.0).unwrap(),
                    UiScale::default(),
                    SafeArea::ZERO,
                )
                .unwrap();
                let draw = tree.build_draw_list().unwrap();
                assert_eq!(draw.vertices.len(), 64, "four bold glyphs with shadow");
                let ink = &draw.vertices[32..];
                let (_, reference_nodes) =
                    paint_edit_label(&fixture_font(), metrics, factor, "default", text);
                let mut reference = UiTree::new(reference_nodes).unwrap();
                reference
                    .layout(
                        rect(0.0, 0.0, 1280.0, 720.0).unwrap(),
                        UiScale::default(),
                        SafeArea::ZERO,
                    )
                    .unwrap();
                let reference = reference.build_draw_list().unwrap();
                let reference = &reference.vertices[32..];
                let expected_bold = reference[4].position[0] - reference[0].position[0];
                let expected_italic = reference[0].position[0] - reference[3].position[0];
                for glyph in ink.as_chunks::<8>().0 {
                    let bold = glyph[4].position[0] - glyph[0].position[0];
                    let italic = glyph[0].position[0] - glyph[3].position[0];
                    assert!(
                        (bold - expected_bold).abs() < 0.02,
                        "em {em}, DPI {dpi}, factor {factor}: bold {bold}"
                    );
                    assert!(
                        (italic - expected_italic).abs() < 0.02,
                        "em {em}, DPI {dpi}, factor {factor}: italic {italic}"
                    );
                    let pen = (layout.glyphs()[1].bounds_64[0] - layout.glyphs()[0].bounds_64[0])
                        as f32
                        / 64.0;
                    let width = (layout.glyphs()[0].bounds_64[2] - layout.glyphs()[0].bounds_64[0])
                        as f32
                        / 64.0;
                    assert!(
                        (pen - width - bold).abs() < 0.02,
                        "bold paint and pen advance must agree"
                    );
                }
            }
        }
    }
}

/// Original cap rectangles expose label sizing and baseline placement without external art.
fn cap_font(em: u16) -> RuntimeFontCatalog {
    let cap = (u32::from(em) * 7 / 10) as u16;
    let pixels: Arc<[u8]> = vec![255; usize::from(em) * usize::from(cap)].into();
    let page = FontTexturePage {
        source_path: "font/original-cap.png".into(),
        source_bytes: pixels.len() as u32,
        source_sha256: [3; 32],
        pixels_sha256: Sha256::digest(&pixels).into(),
        width: u32::from(em),
        height: u32::from(cap),
        pixels: FontPixels::Coverage(pixels),
    };
    let source = assets::carriers::FONT_TEN
        .font_face
        .unwrap()
        .line_metrics_at(u32::from(em));
    let glyphs = ['0', '\u{fffd}'].map(|codepoint| GlyphMetrics {
        codepoint,
        page: 0,
        uv: [0, 0, em, cap],
        bearing: [0, -(cap as i16)],
        advance_64: em as i16 * 64,
    });
    let bytes = encode_font_catalog([3; 32], &glyphs, &[page]).unwrap();
    RuntimeFontCatalog::decode(&bytes, [3; 32])
        .unwrap()
        .with_rendering(FontRendering::NativeSdf)
        .with_line_metrics(source)
        .unwrap()
}

#[test]
fn centered_outline_title_retains_cap_size_and_gui_pixel_inset() {
    let face = assets::carriers::FONT_TEN.font_face.unwrap();
    for em in [40, 80] {
        let font = fixture_font()
            .with_named_font(face.name, &cap_font(em))
            .unwrap();
        for gui in [2, 3] {
            for dpi in [1.0, 1.5] {
                let metrics =
                    TextMetrics::for_viewport([1920, 1080], DpiScale::new(dpi).unwrap(), Some(gui));
                assert_eq!(
                    metrics.gui_scale, gui as f32,
                    "exercise the requested GUI scale"
                );
                let px = metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
                let json = serde_json::json!({
                    "namespace": "fixture",
                    "screen": { "type": "panel", "size": [200, 26],
                        "anchor_from": "top_left", "anchor_to": "top_left",
                        "controls": [{ "title": { "type": "label", "text": "0",
                            "localize": false, "font_type": face.json_ui_alias.unwrap(),
                            "anchor_from": "left_middle", "anchor_to": "left_middle",
                            "max_size": ["100%", 20], "font_scale_factor": 1.3,
                            "offset": [0, -2.5], "shadow": false } }]
                    }
                })
                .to_string();
                let (_, nodes) = paint_fixture(&font, metrics, &json);
                let mut tree = UiTree::new(nodes).unwrap();
                tree.layout(
                    rect(0.0, 0.0, 1280.0 / dpi, 720.0 / dpi).unwrap(),
                    UiScale::default(),
                    SafeArea::ZERO,
                )
                .unwrap();
                let draw = tree.build_draw_list().unwrap();
                assert_eq!(draw.vertices.len(), 4, "one original cap quad");
                let top = draw
                    .vertices
                    .iter()
                    .map(|vertex| vertex.position[1])
                    .fold(f32::INFINITY, f32::min);
                let bottom = draw
                    .vertices
                    .iter()
                    .map(|vertex| vertex.position[1])
                    .fold(f32::NEG_INFINITY, f32::max);
                let ink_height = (bottom - top) / px;
                let center = (top + bottom) * 0.5 / px;
                assert!(
                    (ink_height - 8.8).abs() < 0.15,
                    "em {em}, GUI {gui}, DPI {dpi}: cap height {ink_height}"
                );
                assert!(
                    (center - 11.75).abs() < 0.15,
                    "em {em}, GUI {gui}, DPI {dpi}: title center {center}"
                );
            }
        }
    }
}

/// A full line-box rectangle includes a named font's descender region.
fn descender_font(em: u16) -> RuntimeFontCatalog {
    let face = assets::carriers::FONT_SEVEN.font_face.unwrap();
    let source = face.line_metrics_at(u32::from(em));
    let height = ((source.ascent_64 + source.descent_64) / 64) as u16;
    let pixels: Arc<[u8]> = vec![255; usize::from(em) * usize::from(height)].into();
    let page = FontTexturePage {
        source_path: "font/original-descender.png".into(),
        source_bytes: pixels.len() as u32,
        source_sha256: [4; 32],
        pixels_sha256: Sha256::digest(&pixels).into(),
        width: u32::from(em),
        height: u32::from(height),
        pixels: FontPixels::Coverage(pixels),
    };
    let glyphs = ['0', '\u{fffd}'].map(|codepoint| GlyphMetrics {
        codepoint,
        page: 0,
        uv: [0, 0, em, height],
        bearing: [0, -(source.ascent_64 as i16 / 64)],
        advance_64: em as i16 * 64,
    });
    let bytes = encode_font_catalog([4; 32], &glyphs, &[page]).unwrap();
    RuntimeFontCatalog::decode(&bytes, [4; 32])
        .unwrap()
        .with_rendering(FontRendering::NativeSdf)
        .with_line_metrics(source)
        .unwrap()
}

#[test]
fn named_descender_selection_covers_the_painted_glyph() {
    let face = assets::carriers::FONT_SEVEN.font_face.unwrap();
    let font = fixture_font()
        .with_named_font(face.name, &descender_font(40))
        .unwrap();
    let json = serde_json::json!({ "namespace": "fixture", "screen": {
        "type": "edit_box", "size": [200, 100], "text_control": "value", "max_length": 64,
        "anchor_from": "top_left", "anchor_to": "top_left", "controls": [{ "value": {
            "type": "label", "text": "0", "localize": false, "size": [200, 100],
            "anchor_from": "top_left", "anchor_to": "top_left", "font_type": face.name,
            "offset": [8, 8], "shadow": false } }] } })
    .to_string();
    for dpi in [1.0, 1.5] {
        let metrics = TextMetrics::for_viewport([1280, 720], DpiScale::new(dpi).unwrap(), Some(2));
        let (_, unfocused) = paint_fixture(&font, metrics, &json);
        assert!(
            unfocused
                .iter()
                .all(|node| !matches!(node.visual(), UiVisual::InvertedSprite { .. }))
        );
        let (_, nodes) = paint_fixture_selection(&font, metrics, &json, Some([0, 1]), None, None);
        let (bounds, layout) = nodes
            .iter()
            .find_map(|node| match node.visual() {
                UiVisual::Text { layout, .. } => Some((node.bounds(), layout)),
                _ => None,
            })
            .unwrap();
        let selection = nodes
            .iter()
            .find_map(|node| {
                matches!(node.visual(), UiVisual::InvertedSprite { .. }).then_some(node.bounds())
            })
            .expect("focused edit feedback paints a selection");
        let glyph = &layout.glyphs()[0];
        let top = bounds.min().y() + glyph.bounds_64[1] as f32 / 64.0;
        let bottom = bounds.min().y() + glyph.bounds_64[3] as f32 / 64.0;
        assert!(
            selection.min().y() <= top + 1.0 / 64.0,
            "selected glyph top remains covered"
        );
        assert!(
            selection.max().y() + 1.0 / 64.0 >= bottom,
            "DPI {dpi}: descender bottom {bottom} exceeds selection {}",
            selection.max().y()
        );
    }
}

#[test]
fn multi_line_selection_skips_formatting_codes_and_highlights_each_line_box() {
    let json = serde_json::json!({ "namespace": "fixture", "screen": {
        "type": "edit_box", "size": [200, 100], "text_control": "value", "max_length": 64,
        "anchor_from": "top_left", "anchor_to": "top_left", "controls": [{ "value": {
            "type": "label", "text": "§a0\n00", "localize": false, "size": [200, 100],
            "anchor_from": "top_left", "anchor_to": "top_left", "shadow": false } }] } })
    .to_string();
    let metrics = TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), Some(2));
    let highlights = |selection| {
        let (_, nodes) =
            paint_fixture_selection(&fixture_font(), metrics, &json, Some(selection), None, None);
        let text = nodes
            .iter()
            .find_map(|node| match node.visual() {
                UiVisual::Text { layout, .. } => Some((node.bounds(), Arc::clone(layout))),
                _ => None,
            })
            .unwrap();
        let boxes = nodes
            .iter()
            .filter(|node| matches!(node.visual(), UiVisual::InvertedSprite { .. }))
            .map(|node| node.bounds())
            .collect::<Vec<_>>();
        (text, boxes)
    };
    let (_, lines) = highlights([0, "§a0\n00".len()]);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].max().y() <= lines[1].min().y());
    assert!(lines[1].max().x() > lines[0].max().x());
    // "§a" draws nothing, so selecting through the first line's "0" covers that glyph alone.
    let ((bounds, layout), boxes) = highlights(["§a".len(), "§a0".len()]);
    assert_eq!(layout.line_count(), 2);
    assert_eq!(boxes, [lines[0]]);
    let glyph = &layout.glyphs()[0];
    assert_eq!(glyph.line, 0);
    assert_eq!(
        boxes[0].min().x(),
        bounds.min().x() + glyph.bounds_64[0] as f32 / 64.0
    );
    assert_eq!(
        boxes[0].max().x(),
        bounds.min().x() + glyph.bounds_64[2] as f32 / 64.0
    );
}

#[test]
fn centered_single_line_selection_covers_the_selected_glyphs_where_they_are_painted() {
    let json = serde_json::json!({ "namespace": "fixture", "screen": {
        "type": "edit_box", "size": [200, 20], "text_control": "value", "max_length": 16,
        "anchor_from": "top_left", "anchor_to": "top_left", "controls": [{ "value": {
            "type": "label", "text": "000", "localize": false, "size": [200, 20],
            "text_alignment": "center", "anchor_from": "top_left", "anchor_to": "top_left",
            "shadow": false } }] } })
    .to_string();
    let metrics = TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), Some(2));
    for (selection, glyphs) in [([1, 2], 1..2), ([0, 3], 0..3)] {
        let (_, nodes) =
            paint_fixture_selection(&fixture_font(), metrics, &json, Some(selection), None, None);
        let (bounds, layout) = nodes
            .iter()
            .find_map(|node| match node.visual() {
                UiVisual::Text { layout, .. } => Some((node.bounds(), Arc::clone(layout))),
                _ => None,
            })
            .unwrap();
        let first = layout.glyphs()[glyphs.start].pen_64[0];
        assert!(
            first > 0,
            "the centered line starts right of the label edge"
        );
        let last = layout.glyphs()[glyphs.end - 1].pen_64[1];
        let boxes = nodes
            .iter()
            .filter(|node| matches!(node.visual(), UiVisual::InvertedSprite { .. }))
            .map(|node| node.bounds())
            .collect::<Vec<_>>();
        assert_eq!(boxes.len(), 1, "{boxes:?}");
        assert_eq!(boxes[0].min().x(), bounds.min().x() + first as f32 / 64.0);
        assert_eq!(boxes[0].max().x(), bounds.min().x() + last as f32 / 64.0);
        assert_eq!(boxes[0].min().y(), bounds.min().y());
        assert_eq!(boxes[0].max().y(), bounds.max().y());

        let (_, faded) = paint_fixture_selection(
            &fixture_font(),
            metrics,
            &json,
            Some(selection),
            Some(0.4),
            None,
        );
        let mut tree = UiTree::new(faded).unwrap();
        tree.layout(
            rect(0.0, 0.0, 1280.0, 720.0).unwrap(),
            UiScale::default(),
            SafeArea::ZERO,
        )
        .unwrap();
        let draw = tree.build_draw_list().unwrap();
        let highlight = draw
            .batches
            .iter()
            .find(|batch| batch.blend == ui::UiBlendMode::Invert)
            .expect("the faded selection still inverts the selected glyphs");
        assert!(!highlight.index_range.is_empty());
        for index in highlight.index_range.clone() {
            let vertex = draw.vertices[draw.indices[index as usize] as usize];
            assert_eq!(vertex.color[3], 102);
        }
    }
}

#[test]
fn screen_opacity_does_not_change_custom_invert_artwork() {
    let json = serde_json::json!({ "namespace": "fixture", "screen": {
        "type": "screen", "controls": [{ "artwork": {
            "type": "custom", "renderer": "fixture_invert", "size": [16, 16]
        }}]
    }})
    .to_string();
    let metrics = TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), Some(2));
    let (_, nodes) =
        paint_fixture_selection(&fixture_font(), metrics, &json, None, Some(0.4), None);
    assert!(
        nodes
            .iter()
            .any(|node| matches!(node.visual(), UiVisual::InvertedSprite { .. }))
    );
}

/// Smooth outline faces retain fractional placement; pixel faces keep their physical grid.
#[test]
fn filtered_outline_labels_preserve_fractional_positions() {
    for (rendering, smooth) in [
        (FontRendering::NativeCoverage, false),
        (FontRendering::OutlineCoverage, true),
        (FontRendering::NativeSdf, true),
    ] {
        let face = native_font(26)
            .with_rendering(rendering)
            .with_linear_sampling();
        let font = fixture_font()
            .with_named_font("fixture_outline", &face)
            .unwrap();
        for dpi in [1., 1.5] {
            let metrics =
                TextMetrics::for_viewport([1280, 720], DpiScale::new(dpi).unwrap(), Some(2));
            let px = metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
            let options = TextOptions {
                font_type: Some("fixture_outline".into()),
                ..Default::default()
            };
            let first = label_positioned(
                [8.125, 8.125, 100., 20.],
                label_font(&font, "0", &options),
                metrics.gui_scale,
                px,
            );
            let next = label_positioned(
                [8.375, 8.375, 100., 20.],
                label_font(&font, "0", &options),
                metrics.gui_scale,
                px,
            );
            let delta = next[0] - first[0];
            if smooth {
                assert!(
                    (delta - 0.25 * px).abs() < 0.0001,
                    "{rendering:?}, DPI {dpi}: {delta}"
                );
            } else {
                assert_eq!(delta, 0.);
            }
        }
    }
}

#[test]
fn unavailable_primary_uses_backup_for_label_measurement_and_paint() {
    let face = assets::carriers::FONT_TEN.font_face.unwrap();
    // The substitute's own name: the JSON-UI alias moves two-line labels to the backup.
    let alias = face.name;
    let font = fixture_font()
        .with_named_font(face.name, &native_font(26))
        .unwrap();
    let metrics = TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), Some(2));
    let screen = |primary: &str, backup: &str| {
        serde_json::json!({
            "namespace": "fixture",
            "screen": {"type":"button", "size":["100%c","100%c"], "controls":[
                {"caption":{"type":"label", "text":"00\n00", "localize":false,
                    "font_type":primary, "backup_font_type":backup}}
            ]}
        })
        .to_string()
    };
    let (expected, expected_nodes) = paint_fixture(&font, metrics, &screen(alias, "unavailable"));
    let expected_size = expected.hits[0].rect;
    let expected_layout = expected_nodes
        .iter()
        .find_map(|node| match node.visual() {
            UiVisual::Text { layout, .. } => Some(layout),
            _ => None,
        })
        .unwrap();
    let (fallback, fallback_nodes) = paint_fixture(&font, metrics, &screen("unavailable", alias));
    assert_eq!(
        fallback.hits[0].rect, expected_size,
        "backup must determine content size"
    );
    let fallback_layout = fallback_nodes
        .iter()
        .find_map(|node| match node.visual() {
            UiVisual::Text { layout, .. } => Some(layout),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        fallback_layout.glyphs(),
        expected_layout.glyphs(),
        "backup must supply painted glyphs"
    );
    assert_eq!(fallback_layout.size_64(), expected_layout.size_64());
    let px = metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
    let options = TextOptions {
        font_type: Some("unavailable".into()),
        backup_font_type: Some(alias.into()),
        ..Default::default()
    };
    let request = painted_label_request(
        metrics,
        "00\n00",
        [0.0, 0.0, 800.0, 800.0],
        &font,
        1.0,
        &options,
        TextAlign::Left,
        px,
    );
    assert_eq!(request.font.identity(), font.font_named(alias).identity());
}

/// A `smooth` label measures with the installed smooth face, so a list sorted by that
/// face's widths stays sorted on screen.
#[test]
fn smooth_labels_measure_with_the_smooth_face_advances() {
    // Noto Sans advances in thousandths of an em for the measured glyphs.
    let advances = [
        ('A', 639),
        ('J', 273),
        ('P', 605),
        ('R', 622),
        ('a', 561),
        ('c', 480),
        ('e', 564),
        ('h', 618),
        ('i', 258),
        ('j', 258),
        ('l', 258),
        ('n', 618),
        ('o', 605),
        ('r', 413),
        ('t', 361),
        ('u', 618),
        ('v', 508),
        ('\u{fffd}', 600),
    ];
    let em: u32 = 26;
    let pixels: Arc<[u8]> = vec![255; (em * em) as usize].into();
    let page = FontTexturePage {
        source_path: "font/smooth-label-fixture.png".into(),
        source_bytes: pixels.len() as u32,
        source_sha256: [3; 32],
        pixels_sha256: Sha256::digest(&pixels).into(),
        width: em,
        height: em,
        pixels: FontPixels::Coverage(pixels),
    };
    let profile = assets::carriers::FONT_SMOOTH.font_face.unwrap();
    let alias = profile.json_ui_alias.unwrap();
    let pec = |units: u32| (units * em * 64 / profile.units_per_em) as i16;
    let glyphs = advances
        .iter()
        .map(|&(codepoint, advance)| GlyphMetrics {
            codepoint,
            page: 0,
            uv: [0, 0, em as u16, em as u16],
            bearing: [0, -pec(profile.ascent)],
            advance_64: pec(advance as u32),
        })
        .collect::<Vec<_>>();
    let manifest = [4; 32];
    let bytes = encode_font_catalog(manifest, &glyphs, &[page]).unwrap();
    let face = RuntimeFontCatalog::decode(&bytes, manifest)
        .unwrap()
        .with_rendering(FontRendering::NativeSdf)
        .with_line_metrics(assets::FontLineMetrics {
            em_64: em * 64,
            ascent_64: pec(profile.ascent) as u32,
            descent_64: pec(profile.descent) as u32,
        })
        .unwrap();
    let font = fixture_font().with_named_font(profile.name, &face).unwrap();
    let metrics = TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), Some(2));
    let px = metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
    let options = TextOptions {
        font_type: Some(alias.into()),
        ..Default::default()
    };
    let mut layouts = TextLayoutCache::new(8, 1 << 20);
    let mut width = |text: &str| {
        let request = painted_label_request(
            metrics,
            text,
            [0.0, 0.0, 8000.0, 40.0],
            &font,
            1.0,
            &options,
            TextAlign::Left,
            px,
        );
        assert_eq!(
            request.font.identity(),
            font.font_named(alias).identity(),
            "{text} must lay out in the smooth face"
        );
        layouts.layout(request).unwrap().size_64()[0]
    };
    // By character count ProjectilePath is longer; by Noto Sans advances it is narrower.
    assert!(width("AutoReconnect") > width("ProjectilePath"));
    assert!(width("Java") < width("ProjectilePath"));
}

#[test]
fn backup_selection_preserves_available_primary_and_open_default() {
    let face = assets::carriers::FONT_TEN.font_face.unwrap();
    let alias = face.json_ui_alias.unwrap();
    let font = fixture_font()
        .with_named_font(face.name, &native_font(26))
        .unwrap();
    for (primary, backup, expected) in [
        (alias, Some("default"), alias),
        (face.name, Some("default"), face.name),
        ("default", Some(alias), "default"),
        ("unavailable", Some("also-unavailable"), "default"),
        ("unavailable", None, "default"),
        ("unavailable", Some(face.name), face.name),
    ] {
        assert_eq!(font.resolve_font_name(primary, backup), expected);
    }
}

/// Draws `characters` with the metrics of `face`'s `0`.
fn drawing(face: &RuntimeFontCatalog, characters: &str) -> RuntimeFontCatalog {
    let glyphs: Vec<_> = characters
        .chars()
        .map(|codepoint| assets::SheetGlyph {
            metrics: GlyphMetrics {
                codepoint,
                ..*face.glyph('0').unwrap()
            },
            draw_size_64: [12 * 64, 16 * 64],
        })
        .collect();
    face.with_glyphs(&glyphs, |_| true)
}

/// Matched retail labels: a pixel face has no line feed and no named face has sheet glyphs, so
/// the whole label moves to its backup, or stays when the backup cannot draw it either.
#[test]
fn a_label_its_face_cannot_draw_uses_the_backup_face() {
    let ten = assets::carriers::FONT_TEN.font_face.unwrap();
    let smooth = assets::carriers::FONT_SMOOTH.font_face.unwrap();
    let font = drawing(&fixture_font(), "§☺\u{e100}")
        .with_named_font(ten.name, &native_font(26))
        .unwrap()
        .with_named_font(smooth.name, &native_font(26))
        .unwrap()
        .with_named_font("pack", &native_font(26))
        .unwrap()
        .with_named_font("heart", &drawing(&native_font(26), "♥"))
        .unwrap()
        .with_named_font(ui::mod_panel::FONT_NAME, &native_font(26))
        .unwrap()
        .with_named_font(ui::mod_panel::SANS_FONT_NAME, &native_font(26))
        .unwrap();
    let ten = ten.json_ui_alias.unwrap();
    let smooth = smooth.json_ui_alias.unwrap();
    for (text, primary, backup, expected) in [
        ("0", ten, None, ten),
        ("§l§c0§r", ten, None, ten),
        ("0§", ten, None, "default"),
        ("0\n0", ten, None, "default"),
        ("0\r\n0", ten, None, "default"),
        ("0\n", ten, None, "default"),
        ("0\n0", ten, Some("default"), "default"),
        ("0\n0", ten, Some("unavailable"), "default"),
        ("0\n0", ten, Some(smooth), smooth),
        ("0\n0", smooth, None, smooth),
        ("0☺", ten, None, "default"),
        ("0☺", ten, Some(smooth), ten),
        ("0☺", smooth, None, "default"),
        ("0☺", smooth, Some(ten), smooth),
        ("0♥", ten, None, ten),
        ("0♥", ten, Some("unavailable"), ten),
        ("0♥", smooth, None, smooth),
        ("0♥", ten, Some("heart"), "heart"),
        ("0♥", "default", Some("heart"), "heart"),
        ("\u{e100} 0", ten, None, "default"),
        ("\u{e100} 0", ten, Some(smooth), ten),
        ("\u{e100} 0", smooth, None, "default"),
        ("0 0\n0", "pack", None, "pack"),
        ("0☺", "pack", None, "default"),
        ("0♥", "pack", Some("heart"), "heart"),
        ("0♥", "pack", None, "pack"),
        ("\u{e100} 0", "pack", None, "default"),
        (
            "0\n☺",
            ui::mod_panel::FONT_NAME,
            None,
            ui::mod_panel::FONT_NAME,
        ),
        (
            "0\n☺",
            ui::mod_panel::SANS_FONT_NAME,
            None,
            ui::mod_panel::SANS_FONT_NAME,
        ),
    ] {
        assert_eq!(
            face_for_text(&font, text, primary, backup),
            expected,
            "{text:?} in {primary} with {backup:?}"
        );
    }
    let metrics = TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), Some(2));
    let screen = |face: &str| {
        serde_json::json!({
            "namespace": "fixture",
            "screen": {"type":"button", "size":["100%c","100%c"], "controls":[
                {"caption":{"type":"label", "text":"00\n§l00", "localize":false, "font_type":face}}
            ]}
        })
        .to_string()
    };
    let painted = |face: &str| {
        let (frame, nodes) = paint_fixture(&font, metrics, &screen(face));
        let glyphs = nodes
            .iter()
            .find_map(|node| match node.visual() {
                UiVisual::Text { layout, .. } => Some(layout.glyphs().to_vec()),
                _ => None,
            })
            .unwrap();
        (frame.hits[0].rect, glyphs)
    };
    assert_eq!(painted(ten), painted("default"));
}

/// An edit box reports the face its translated text is painted in.
#[test]
fn a_localized_edit_label_reports_the_painted_face() {
    let ten = assets::carriers::FONT_TEN.font_face.unwrap();
    let font = fixture_font()
        .with_named_font(ten.name, &native_font(26))
        .unwrap();
    let alias = ten.json_ui_alias.unwrap();
    let metrics = TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), Some(2));
    let edit_font = |localize: bool| {
        let json = serde_json::json!({
            "namespace": "fixture",
            "screen": {
                "type": "edit_box", "size": [300, 100], "text_control": "value",
                "controls": [{"value": {
                    "type": "label", "text": "000", "localize": localize,
                    "size": [300, 100], "font_type": alias
                }}]
            }
        })
        .to_string();
        let (frame, _) = paint_fixture(&font, metrics, &json);
        let [edit] = frame.edit_texts.as_slice() else {
            panic!("one edit box");
        };
        edit.font.clone()
    };
    assert_eq!(edit_font(false).as_deref(), Some(alias));
    assert_eq!(edit_font(true), None);
}

/// Only the shipped substitute stands for a native face without a line feed.
#[test]
fn a_pack_face_named_like_the_substitute_keeps_its_lines() {
    let ten = assets::carriers::FONT_TEN.font_face.unwrap();
    let alias = ten.json_ui_alias.unwrap();
    let font = fixture_font()
        .with_named_font(ten.name, &native_font(26))
        .unwrap()
        .with_named_font(alias, &native_font(52))
        .unwrap();
    assert_eq!(face_for_text(&font, "0\n0", alias, None), alias);
    assert_eq!(face_for_text(&font, "0/", alias, None), "default");
}

/// A formatter that adds a line cannot move the painted text away from the face that sized the
/// label, placed it and described its edit box.
#[test]
fn a_formatted_label_paints_in_the_face_that_measured_it() {
    let ten = assets::carriers::FONT_TEN.font_face.unwrap();
    let font = fixture_font()
        .with_named_font(ten.name, &native_font(26))
        .unwrap();
    let alias = ten.json_ui_alias.unwrap();
    let metrics = TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), Some(2));
    let json = serde_json::json!({
        "namespace": "fixture",
        "screen": {
            "type": "edit_box", "size": [300, 100], "text_control": "value",
            "controls": [{"value": {
                "type": "label", "text": "0", "localize": false,
                "size": [300, 100], "font_type": alias
            }}]
        }
    })
    .to_string();
    let format = |_: &json_ui::DrawNode, text: &str| Some(format!("{text}\n{text}"));
    let (frame, nodes) = paint_fixture_selection(&font, metrics, &json, None, None, Some(&format));
    let layout = nodes
        .iter()
        .find_map(|node| match node.visual() {
            UiVisual::Text { layout, .. } => Some(layout),
            _ => None,
        })
        .unwrap();
    assert_eq!(layout.line_count(), 2);
    assert_eq!(frame.edit_texts[0].font.as_deref(), Some(alias));
    assert_eq!(layout.rendering(), font.font_named(alias).rendering());
}

/// The blinking caret sizes nothing, so it cannot move an edit box away from the face that
/// measured its text, translated or not.
#[test]
fn a_blinking_caret_keeps_the_edit_label_face() {
    let font = drawing(&fixture_font(), "_")
        .with_named_font("pack", &native_font(26))
        .unwrap();
    let metrics = TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), Some(2));
    let blink = |text: &str, localize: bool, caret: bool| {
        let json = serde_json::json!({
            "namespace": "fixture",
            "screen": {
                "type": "edit_box", "size": [300, 100], "text_control": "value",
                "controls": [{"value": {
                    "type": "label", "text": text, "localize": localize,
                    "size": [300, 100], "font_type": "pack", "#text_edit_caret": caret
                }}]
            }
        })
        .to_string();
        let (frame, nodes) = paint_fixture(&font, metrics, &json);
        let (glyphs, rendering) = nodes
            .iter()
            .find_map(|node| match node.visual() {
                UiVisual::Text { layout, .. } => Some((layout.glyphs().len(), layout.rendering())),
                _ => None,
            })
            .unwrap();
        (glyphs, rendering, frame.edit_texts[0].font.clone())
    };
    let pack = font.font_named("pack").rendering();
    for (text, localize) in [("00", false), ("000", true)] {
        let hidden = blink(text, localize, false);
        let shown = blink(text, localize, true);
        assert_eq!((hidden.1, hidden.2.as_deref()), (pack, Some("pack")));
        assert_eq!((shown.1, shown.2.as_deref()), (pack, Some("pack")));
    }
    assert_eq!(blink("00", false, true).0, 3);
    // A typed underscore is text, and a caret alone draws in a face that has it.
    assert_eq!(blink("0_", false, true).2, None);
    assert_eq!(blink("", false, true).2, None);
}

/// An edit box that falls back to an installed `default` face hit-tests with that face.
#[test]
fn an_edit_label_reports_an_installed_default_face() {
    let font = fixture_font()
        .with_named_font("pack", &native_font(26))
        .unwrap()
        .with_named_font("default", &drawing(&native_font(52), "/"))
        .unwrap();
    let metrics = TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), Some(2));
    let (frame, nodes) = paint_edit_label(&font, metrics, 1.0, "pack", "0/");
    let edit = &frame.edit_texts[0];
    let layout = nodes
        .iter()
        .find_map(|node| match node.visual() {
            UiVisual::Text { layout, .. } => Some(layout),
            _ => None,
        })
        .unwrap();
    let spot = TextSpot {
        layout: None,
        field: (),
        bounds: rect(0.0, 0.0, 1.0, 1.0).unwrap(),
        left: edit.left,
        factor: edit.scale,
        effect_scale_1024: edit.effect_scale_1024,
        font: edit.font.clone(),
        letter_spacing_64: 0,
        metrics,
    };
    let width = spot.width(&mut TextLayoutCache::new(4, 1 << 20), &font, "0");
    assert_eq!(width, layout.first_line_caret_x_64(1) as f32 / 64.0);
}

/// Keep-out bounds of an aligned label cover its glyphs, not the alignment space before them.
#[test]
fn right_aligned_label_ink_excludes_leading_alignment_space() {
    let json = serde_json::json!({"namespace":"fixture", "screen":{
        "type":"screen", "controls":[{"aligned":{
            "type":"label", "text":"ab", "localize":false, "size":[300,20],
            "text_alignment":"right", "anchor_from":"top_left", "anchor_to":"top_left"
        }}]
    }})
    .to_string();
    let metrics = TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), Some(2));
    let (_, nodes) = paint_fixture(&fixture_font(), metrics, &json);
    let layout = nodes
        .iter()
        .find_map(|node| match node.visual() {
            UiVisual::Text { layout, .. } => Some(layout),
            _ => None,
        })
        .expect("the label paints");
    let full = layout.size_64()[0] as f32 / 64.0;
    let ink = glyph_ink(layout.glyphs()).expect("two glyphs paint");
    assert!(ink[0] > full / 2.0, "ink starts at {} of {full}", ink[0]);
    assert!(ink[2] <= full + 1.0 / 64.0);
}
