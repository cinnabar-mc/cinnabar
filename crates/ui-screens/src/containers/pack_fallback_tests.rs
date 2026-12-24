//! A resource pack that breaks a container screen costs only its own version of that screen.

use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use ui_engine::{
    engine::{
        Canvas, FormEngine,
        screen::{CustomDraw, CustomRenderer, PaintError, PaintFrame, ScreenRegistry},
    },
    sources::ImageWork,
    text_metrics::TextMetrics,
};

use super::{ContainerInput, ContainerScreen, ScreenLayout, held_stack_tests::Offline};
use crate::container_data::banner_tests::loom_fixture;
use crate::container_kinds::window_kind;
use crate::container_source::ContainerFrame;
use crate::inventory_capture::CraftingFrame;

const INDEX: (&str, &str) = ("ui/_ui_defs.json", r#"{"ui_defs":["ui/loom.json"]}"#);
/// The loom as the carrier defines it, with one button to recognise it by.
const VANILLA: &str =
    r#"{"type":"screen","controls":[{"vanilla":{"type":"button","size":[20,20]}}]}"#;
/// Pack definitions that fail to resolve and fail to paint.
const BROKEN: [&str; 2] = [
    r#"{"ignored":true}"#,
    r#"{"controls":[{"broken":{"type":"custom","renderer":"broken_renderer","size":[20,20]}}]}"#,
];
const WORKING: &str = r#"{"controls":[{"server":{"type":"button","size":[30,30]}}]}"#;

fn loom(definition: &str) -> String {
    format!(r#"{{"namespace":"loom","loom_screen":{definition}}}"#)
}

/// An engine over a carrier holding only the loom screen.
fn engine() -> FormEngine {
    let loom = loom(VANILLA);
    let files = [
        ("ui/_global_variables.json", "{}"),
        INDEX,
        ("ui/loom.json", loom.as_str()),
    ]
    .map(|(path, text)| assets::UiFile {
        path: path.into(),
        bytes: text.as_bytes().into(),
    });
    let page = assets::UiAtlasPage {
        width: 1,
        height: 1,
        rgba8: vec![255; 4].into(),
    };
    let bytes = assets::encode_ui_catalog([1; 32], &[page], &[], &[], &files).unwrap();
    let catalog = json_ui::Catalog::from_files(
        files
            .iter()
            .map(|file| (file.path.as_ref(), file.bytes.as_ref())),
    )
    .unwrap();
    FormEngine::new(
        Arc::new(assets::RuntimeUiAssets::decode(&bytes).unwrap()),
        catalog,
        1,
        Box::leak(Box::new(ScreenRegistry::new(json_ui::Context::desktop()))),
        Arc::new(Offline),
        ImageWork::inline(),
    )
}

fn install(engine: &mut FormEngine, definition: &str) {
    engine.set_server_pack(&[vec![
        (INDEX.0.to_owned(), INDEX.1.as_bytes().to_vec()),
        ("ui/loom.json".to_owned(), loom(definition).into_bytes()),
    ]]);
}

/// Fails on the broken pack's control, counting how often it was painted.
#[derive(Default)]
struct BrokenRenderer(usize);

impl CustomRenderer for BrokenRenderer {
    fn paint(&mut self, node: &CustomDraw<'_>, _: &mut Canvas<'_>) -> Result<bool, PaintError> {
        if node.renderer != "broken_renderer" {
            return Ok(false);
        }
        self.0 += 1;
        Err(PaintError::InvalidFontTexture)
    }
}

/// Paints the open loom and names the buttons it shows; `None` when nothing drew.
fn paint(
    screen: &mut ContainerScreen,
    engine: &FormEngine,
    renderer: &mut BrokenRenderer,
) -> Option<Vec<String>> {
    let source = loom_fixture();
    let (names, crafting, clocks) = (HashMap::new(), CraftingFrame::default(), BTreeMap::new());
    let entries: Arc<[Option<ui::IconRef>]> = Arc::from([]);
    let items = ContainerFrame {
        item_names: &names,
        inventory_icons: &[None; 36],
        player_durability: &[None; 36],
        hotbar_durability: &[None; 9],
        storage_icons: &[],
        storage_durability: &[],
        ui_icons: &[],
        ui_durability: &[],
        crafting: &crafting,
        armor_icons: &[None; 4],
        armor_durability: &[None; 4],
        offhand_icon: None,
        offhand_durability: None,
        cursor_icon: None,
        cursor_durability: None,
        recipe_icons: &[],
        recipe_output: None,
        book_entries: &[],
        furnace_entries: &entries,
    };
    let input = ContainerInput {
        layout: ScreenLayout::Station(window_kind(protocol::WindowKind::Loom).unwrap()),
        title: "",
        previous: None,
        pointer: None,
        tooltip: None,
        clocks: &clocks,
        id_aux: &[],
    };
    let font = ui_engine::test_support::fixture_font();
    let mut layouts = ui::TextLayoutCache::new(128, 1024 * 1024);
    let (mut nodes, mut next) = (Vec::new(), 1);
    let mut renderers: [&mut dyn CustomRenderer; 1] = [renderer];
    let mut frame = PaintFrame {
        layouts: &mut layouts,
        font: &font,
        metrics: TextMetrics::for_viewport([320, 240], ui::DpiScale::new(1.0).unwrap(), Some(1)),
        solid_page: 0,
        safe_area: ui::SafeArea::ZERO,
        content: [320.0, 240.0],
        translate: &|_| None,
        language: [0; 3],
        now: 0.0,
        nodes: &mut nodes,
        next: &mut next,
        renderers: &mut renderers,
    };
    let drawn = screen.paint(engine, &source, &items, input, &mut frame)?;
    Some(drawn.hits.iter().map(|hit| hit.name.clone()).collect())
}

#[test]
fn a_broken_pack_screen_draws_vanilla_until_the_pack_changes() {
    for definition in BROKEN {
        let mut engine = engine();
        let mut screen = ContainerScreen::default();
        let mut renderer = BrokenRenderer::default();
        install(&mut engine, definition);
        for _ in 0..3 {
            assert_eq!(
                paint(&mut screen, &engine, &mut renderer),
                Some(vec!["vanilla".to_owned()]),
                "{definition}"
            );
        }
        assert!(renderer.0 <= 1, "a failed screen was painted again");

        install(&mut engine, WORKING);
        let shown = paint(&mut screen, &engine, &mut renderer).expect("the next pack draws");
        assert!(
            shown.iter().any(|name| name == "server"),
            "the next pack's own screen must draw after {definition}: {shown:?}"
        );
    }
}
