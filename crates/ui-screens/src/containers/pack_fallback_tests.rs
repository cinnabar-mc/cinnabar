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
    frame::EngineFrame,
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
/// A pack definition that does not resolve.
const UNRESOLVED: &str = r#"{"ignored":true}"#;
/// A pack definition that resolves and fails to paint.
const UNPAINTABLE: &str =
    r#"{"controls":[{"broken":{"type":"custom","renderer":"broken_renderer","size":[20,20]}}]}"#;
/// A carrier definition that resolves and fails to paint.
const UNPAINTABLE_VANILLA: &str = r#"{"type":"screen","controls":[
    {"broken":{"type":"custom","renderer":"broken_renderer","size":[20,20]}}]}"#;
const WORKING: &str = r#"{"controls":[{"server":{"type":"button","size":[30,30]}}]}"#;

fn loom(definition: &str) -> String {
    format!(r#"{{"namespace":"loom","loom_screen":{definition}}}"#)
}

/// An engine over a carrier holding only the loom screen, defined as `vanilla`.
fn engine(vanilla: &str) -> FormEngine {
    let loom = loom(vanilla);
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
    let drawn = paint_at(screen, engine, renderer, 0.0)?;
    Some(drawn.hits.iter().map(|hit| hit.name.clone()).collect())
}

/// Paints the open loom at `now`.
fn paint_at(
    screen: &mut ContainerScreen,
    engine: &FormEngine,
    renderer: &mut BrokenRenderer,
    now: f64,
) -> Option<EngineFrame> {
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
        controller: false,
        tooltip: None,
        bundle: None,
        clocks: &clocks,
        dynamic_renderer: |name| name == "broken_renderer",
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
        now,
        nodes: &mut nodes,
        next: &mut next,
        renderers: &mut renderers,
    };
    screen.paint(engine, &source, &items, input, &mut frame)
}

#[test]
fn a_broken_pack_screen_draws_vanilla_until_the_pack_changes() {
    for (definition, paints) in [(UNRESOLVED, 0), (UNPAINTABLE, 1)] {
        let mut engine = engine(VANILLA);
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
        assert_eq!(renderer.0, paints, "paints of {definition}");

        install(&mut engine, WORKING);
        screen.pack_changed();
        let shown = paint(&mut screen, &engine, &mut renderer).expect("the next pack draws");
        assert!(
            shown.iter().any(|name| name == "server"),
            "the next pack's own screen must draw after {definition}: {shown:?}"
        );
    }
}

/// A prepared pack keeps its catalog, so only the pack change tells a reinstall from a repeat.
#[test]
fn reinstalling_the_same_pack_tries_its_screen_again() {
    let (mut engine, mut screen) = (engine(VANILLA), ContainerScreen::default());
    let mut renderer = BrokenRenderer::default();
    install(&mut engine, UNPAINTABLE);
    let (pack, base) = (engine.catalog().clone(), engine.base_catalog().clone());
    for (catalog, paints) in [(pack.clone(), 1), (base, 1), (pack, 2)] {
        engine.install_pack_catalog(catalog, None);
        screen.pack_changed();
        for _ in 0..2 {
            assert_eq!(
                paint(&mut screen, &engine, &mut renderer),
                Some(vec!["vanilla".to_owned()])
            );
            assert_eq!(renderer.0, paints);
        }
    }
}

#[test]
fn a_screen_neither_catalog_draws_is_not_painted_every_frame() {
    let (mut engine, mut screen) = (engine(UNPAINTABLE_VANILLA), ContainerScreen::default());
    let mut renderer = BrokenRenderer::default();
    install(&mut engine, UNPAINTABLE);
    // One paint from the pack and one from the base catalog, again after each pack change.
    for paints in [2, 4] {
        for _ in 0..3 {
            assert_eq!(paint(&mut screen, &engine, &mut renderer), None);
            assert_eq!(renderer.0, paints);
        }
        screen.pack_changed();
    }
}

/// Server packs open a menu by growing its panels from nothing. What a panel holds is sized from
/// it, so it must be laid out again as the panel grows, not stay as empty as it was authored.
#[test]
fn a_panel_a_pack_grows_from_nothing_shows_the_button_inside_it() {
    let mut engine = engine(VANILLA);
    install(
        &mut engine,
        r#"{"controls":[{"grown":{"type":"panel",
            "size":{"anim_type":"size","from":["0%","0%"],"to":["50%","50%"],"duration":1},
            "controls":[{"server":{"type":"button","size":["100%","100%"]}}]}}]}"#,
    );
    let (mut screen, mut renderer) = (ContainerScreen::default(), BrokenRenderer::default());
    let mut button = |now| {
        let drawn = paint_at(&mut screen, &engine, &mut renderer, now).expect("the pack draws");
        let hit = drawn.hits.iter().find(|hit| hit.name == "server");
        hit.map_or([0.0; 2], |hit| [hit.rect.w, hit.rect.h])
    };
    assert_eq!(button(0.0), [0.0, 0.0]);
    let [width, height] = button(0.5);
    assert!(width > 0.0 && height > 0.0, "{width}x{height}");
    let grown = [width * 2.0, height * 2.0];
    assert_eq!(button(1.0), grown);
    assert_eq!(button(2.0), grown, "it stays grown");
}
