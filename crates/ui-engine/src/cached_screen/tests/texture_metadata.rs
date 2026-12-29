//! What a cached screen measures again when images or the font change under it.

use super::*;
use std::cell::Cell;

/// Measures text by font and images by an arriving size, counting text reads.
#[derive(Default)]
struct Sources {
    font: Cell<u8>,
    texts: Cell<usize>,
    revision: Cell<u64>,
    width: Cell<f64>,
}

impl TextMeasure for Sources {
    fn extent(&self, _: &str) -> [f64; 2] {
        self.texts.set(self.texts.get() + 1);
        [10.0 + f64::from(self.font.get()), 8.0]
    }

    fn font_identity(&self) -> [u8; 32] {
        [self.font.get(); 32]
    }
}

impl TextureSource for Sources {
    fn texture(&self, _: &str) -> Option<TextureMeta> {
        Some(TextureMeta::plain([self.width.get(), 10.0]))
    }

    fn metadata_revision(&self) -> u64 {
        self.revision.get()
    }
}

/// Image sizes arrive one by one while a pack loads. Each must resize its sprites without
/// measuring the screen's text again, while a font installed later must measure it all.
#[test]
fn arriving_images_keep_text_measurements_and_a_new_font_does_not() {
    let mut catalog = Catalog::default();
    catalog.overlay_text(
        "ui/late.json",
        r##"{"namespace":"late","root":{"type":"panel","size":[100,100],"controls":[
            {"sheet":{"type":"image","texture":"t","size":["default",10],"default_size_scales_to_ratio":true}},
            {"label":{"type":"label","size":["default",8],"text":"#text",
                "bindings":[{"binding_name":"#once","binding_name_override":"#text","binding_condition":"once"}]}}
        ]}}"##,
    );
    let catalog = Arc::new(catalog);
    let (context, view) = (Context::default(), ViewState::default());
    let mut data = DataSource::new();
    data.set_global("#once", Scalar::Text("stable".into()));
    let data = Arc::new(data);
    let sources = Sources::default();
    sources.width.set(20.0);
    let env = LayoutEnv {
        text: &sources,
        textures: &sources,
    };
    let mut screen = CachedScreen::default();
    let widths = |screen: &mut CachedScreen| {
        let render = screen
            .render_shared_with(
                "late.root",
                &catalog,
                &context,
                Arc::clone(&data),
                ([100.0; 2], 2.0, [0; 3]),
                &env,
                &view,
            )
            .unwrap();
        ["sheet", "label"].map(|name| {
            render
                .nodes
                .iter()
                .find(|node| node.name == name)
                .unwrap()
                .dest
                .w
        })
    };
    assert_eq!(widths(&mut screen), [20.0, 10.0]);
    let measured = sources.texts.get();
    assert!(measured > 0);

    // Noticed by its revision, or by an owner that saw the image land.
    for (width, revision, told) in [(60.0, 1, false), (80.0, 1, true)] {
        sources.width.set(width);
        sources.revision.set(revision);
        if told {
            screen.invalidate_textures();
        }
        assert_eq!(widths(&mut screen), [width, 10.0]);
        assert_eq!(
            sources.texts.get(),
            measured,
            "text does not depend on images"
        );
    }
    let passes = screen.passes;
    assert_eq!(widths(&mut screen), [80.0, 10.0]);
    assert_eq!(screen.passes, passes, "settled images keep the layout");

    sources.font.set(5);
    assert_eq!(widths(&mut screen), [80.0, 15.0]);
}
