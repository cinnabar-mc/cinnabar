//! The gameplay HUD against the real vanilla templates. The `.local` pack is
//! gitignored, so reference tests explain missing fixtures and skip until the pack is fetched.

use crate::support;
use crate::support::java_pack;
use json_ui::vanilla::Reference;

use std::path::{Path, PathBuf};

use json_ui::{
    BossBar, Catalog, Context, Draw, DrawNode, HudModel, HudSlot, HudTitle, LayoutEnv, Sidebar,
    TextMeasure, TextureMeta, TextureSource, Timed, ViewState, hud_context, hud_data_source,
    parse_texture_meta, render_screen,
};

mod offhand;
mod titles;
mod world_text;

fn pack() -> Option<PathBuf> {
    let dir = support::vanilla_pack();
    dir.join("ui").is_dir().then_some(dir)
}

/// Six virtual px per character, nine per line.
struct FixedText;
impl TextMeasure for FixedText {
    fn extent(&self, text: &str) -> [f64; 2] {
        if text.is_empty() {
            return [0.0, 0.0];
        }
        let lines = text.split('\n');
        let width = lines
            .clone()
            .map(|line| line.chars().count())
            .max()
            .unwrap_or(0);
        [width as f64 * 6.0, lines.count() as f64 * 9.0]
    }
}

/// Texture sizes read from the pack's png headers and json sidecars, cached.
struct PackTextures(
    PathBuf,
    std::cell::RefCell<std::collections::HashMap<String, Option<TextureMeta>>>,
);
impl TextureSource for PackTextures {
    fn texture(&self, path: &str) -> Option<TextureMeta> {
        if let Some(meta) = self.1.borrow().get(path) {
            return *meta;
        }
        let meta = self.read(path);
        self.1.borrow_mut().insert(path.to_owned(), meta);
        meta
    }
}

impl PackTextures {
    fn new(dir: PathBuf) -> Self {
        Self(dir, Default::default())
    }

    fn read(&self, path: &str) -> Option<TextureMeta> {
        let stem = path.trim_end_matches(".png");
        if let Ok(text) = std::fs::read_to_string(self.0.join(format!("{stem}.json")))
            && let Ok(value) = serde_json::from_str::<serde_json::Value>(&text)
            && let Some(meta) = parse_texture_meta(&value)
        {
            return Some(meta);
        }
        let bytes = std::fs::read(self.0.join(format!("{stem}.png"))).ok()?;
        let dimension = |at: usize| -> Option<f64> {
            Some(f64::from(u32::from_be_bytes(
                bytes.get(at..at + 4)?.try_into().ok()?,
            )))
        };
        Some(TextureMeta {
            base_size: [dimension(16)?, dimension(20)?],
            pixels: [dimension(16)?, dimension(20)?],
            nineslice: None,
        })
    }
}

fn model() -> HudModel {
    HudModel {
        survival_ui: true,
        armor_visible: true,
        hotbar_visible: true,
        xp_bar: true,
        exp_progress: 0.5,
        level: 7,
        hotbar: (0..9)
            .map(|index| HudSlot {
                icon: (index == 0).then_some(0),
                count: if index == 0 { 12 } else { 0 },
                selected: index == 2,
                durability: None,
                ..Default::default()
            })
            .collect(),
        chat_visible: true,
        chat_lifetime: 10.0,
        chat_background_opacity: 0.5,
        chat: vec![Timed {
            text: "hello".into(),
            born: 0.0,
        }],
        title: Some(HudTitle {
            creation_id: 1,
            title: "Title".into(),
            subtitle: "Sub".into(),
            fade_in: 0.5,
            stay: 3.5,
            fade_out: 1.0,
            born: 0.0,
        }),
        actionbar: Some(Timed {
            text: "bar".into(),
            born: 0.0,
        }),
        tip: Some(Timed {
            text: "tip".into(),
            born: 0.0,
        }),
        sidebar: Some(Sidebar {
            title: "Kills".into(),
            rows: vec![("Steve".into(), "3".into()), ("Alex".into(), "1".into())],
        }),
        text_background_alpha: 0.5,
        boss_bars: vec![BossBar {
            name: "Wither".into(),
            progress: 0.75,
            color: "#aa00aa".into(),
            notches: 0,
        }],
        ..HudModel::default()
    }
}

fn render(model: &HudModel) -> Option<Vec<DrawNode>> {
    render_with(model, false)
}

fn render_with(model: &HudModel, java: bool) -> Option<Vec<DrawNode>> {
    render_full(model, java).map(|render| render.nodes.to_vec())
}

#[test]
fn actionbar_keeps_its_authored_fade_and_reappears_for_a_new_request() {
    let mut model = HudModel {
        actionbar: Some(Timed {
            text: "Action".into(),
            born: 0.0,
        }),
        ..Default::default()
    };
    let Some(nodes) = render_with(&model, true) else {
        return;
    };
    let label = nodes
        .iter()
        .find(|node| matches!(&node.draw, Draw::Text { text, .. } if text == "Action"))
        .expect("action bar label");
    let mut animator = json_ui::Animator::new();
    let clocks = json_ui::hud_clocks(&model);
    let drawn = label.animate(&mut animator, 0.1, Some(&clocks), None);
    assert!(!drawn.hidden && drawn.opacity > 0.9);
    let drawn = label.animate(&mut animator, 2.5, Some(&clocks), None);
    // Vanilla's three-second `in_expo` fade.
    assert!(!drawn.hidden && (drawn.opacity - 0.685).abs() < 0.01);
    let drawn = label.animate(&mut animator, 3.1, Some(&clocks), None);
    assert!(drawn.hidden || drawn.opacity == 0.0);
    animator.end_frame();

    model.actionbar.as_mut().unwrap().born = 4.0;
    let nodes = render_with(&model, true).expect("same installed HUD fixture");
    let label = nodes
        .iter()
        .find(|node| matches!(&node.draw, Draw::Text { text, .. } if text == "Action"))
        .expect("new action bar label");
    let clocks = json_ui::hud_clocks(&model);
    let drawn = label.animate(&mut animator, 4.1, Some(&clocks), None);
    assert!(
        !drawn.hidden && drawn.opacity > 0.9,
        "a later action-bar request must appear after the first has faded"
    );
}

/// The vanilla UI catalog for the pack's directory, before any overlay.
fn catalog_for(dir: &Path) -> Catalog {
    Catalog::load_dir(&dir.join("ui")).expect("vanilla ui loads")
}

fn render_full(model: &HudModel, java: bool) -> Option<json_ui::ScreenRender> {
    render_in(model, java, &hud_context(&Context::desktop()))
}

/// The HUD screen under `context`, over the built-in pack when `java` is set.
fn render_in(model: &HudModel, java: bool, context: &Context) -> Option<json_ui::ScreenRender> {
    let dir = pack()?;
    let mut catalog = catalog_for(&dir);
    if java {
        let files = java_pack::files();
        let before = catalog.diagnostics().len();
        catalog.apply_pack(
            files
                .iter()
                .map(|(path, bytes)| (path.as_str(), bytes.as_slice())),
        );
        let notes = &catalog.diagnostics()[before..];
        assert!(notes.is_empty(), "java pack diagnostics: {notes:?}");
    }
    let textures = PackTextures::new(dir);
    let env = LayoutEnv {
        text: &FixedText,
        textures: &textures,
    };
    let render = render_screen(
        Reference::HudHudScreen.as_str(),
        &catalog,
        context,
        &hud_data_source(model),
        [480.0, 270.0],
        &env,
        &ViewState::default(),
    )
    .expect("hud renders");
    Some(render)
}

// The HUD never takes a gameplay click: a press at the crosshair reaches no control.
#[test]
fn hud_leaves_gameplay_clicks_alone() {
    for java in [false, true] {
        let Some(render) = render_full(&model(), java) else {
            return;
        };
        let mut view = ViewState::default();
        let mut dispatcher = json_ui::Dispatcher::default();
        let center = [240.0, 135.0];
        let hover = dispatcher.pointer(
            &render.hits,
            &mut view,
            json_ui::PointerInput {
                point: Some(center),
                held: false,
                mode: json_ui::InputMode::Mouse,
                now: 0.0,
            },
        );
        assert!(
            !hover.consumed,
            "java {java}: hover taken by {:?}",
            view.hovered
        );
        for down in [true, false] {
            let press = dispatcher.button(
                &render.hits,
                &mut view,
                json_ui::ButtonInput {
                    id: "button.menu_select",
                    down,
                    point: Some(center),
                    mode: json_ui::InputMode::Mouse,
                    now: 0.0,
                },
            );
            assert!(
                !press.consumed,
                "java {java}: press consumed: {:?}",
                press.events
            );
        }
    }
}

fn named<'a>(nodes: &'a [DrawNode], name: &str) -> Vec<&'a DrawNode> {
    nodes.iter().filter(|node| node.name == name).collect()
}

fn dump(nodes: &[DrawNode]) {
    if std::env::var_os("HUD_DUMP").is_some() {
        for node in nodes {
            eprintln!(
                "{:40} {:7.1} {:7.1} {:6.1} {:6.1} a={:.2} f={} {:?}",
                node.name,
                node.dest.x,
                node.dest.y,
                node.dest.w,
                node.dest.h,
                node.alpha,
                node.anim.is_some(),
                match &node.draw {
                    Draw::Text { text, .. } => format!("text {text:?}"),
                    Draw::Sprite { texture, .. } => texture.clone(),
                    Draw::Custom { renderer, .. } => format!("custom {renderer}"),
                    Draw::Solid { .. } => "solid".into(),
                }
            );
        }
    }
}

#[test]
fn vanilla_hud_draws_its_bound_surfaces() {
    let Some(nodes) = render(&model()) else {
        return;
    };
    dump(&nodes);
    // Item-lock overlays bind flags the controller never raises for the hotbar.
    assert!(named(&nodes, "container_item_lock_yellow").is_empty());
    assert!(named(&nodes, "container_item_lock_red").is_empty());
    let customs: Vec<&str> = nodes
        .iter()
        .filter_map(|node| match &node.draw {
            Draw::Custom { renderer, .. } => Some(renderer.as_str()),
            _ => None,
        })
        .collect();
    for renderer in [
        "heart_renderer",
        "hunger_renderer",
        "armor_renderer",
        "hotbar_slots_renderer",
    ] {
        assert!(
            customs.contains(&renderer),
            "{renderer} missing: {customs:?}"
        );
    }
    assert_eq!(
        customs
            .iter()
            .filter(|name| **name == "hotbar_slots_renderer")
            .count(),
        1
    );
    let texts: Vec<&str> = nodes
        .iter()
        .filter_map(|node| match &node.draw {
            Draw::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    for text in [
        "Title", "Sub", "bar", "hello", "Kills", "Steve", "3", "Wither", "7", "12",
    ] {
        assert!(texts.contains(&text), "{text} missing: {texts:?}");
    }
    // The selected slot frame sits over the third cell.
    let selected = named(&nodes, "hotbar_slot_selected_image");
    assert_eq!(selected.len(), 1);
    // Title and chat carry their fades.
    assert!(named(&nodes, "title").iter().all(|node| {
        node.anim
            .as_ref()
            .is_some_and(|anim| !anim.alpha.is_empty())
    }));
}

fn text_node<'a>(nodes: &'a [DrawNode], text: &str) -> &'a DrawNode {
    nodes
        .iter()
        .find(|node| matches!(&node.draw, Draw::Text { text: drawn, .. } if drawn == text))
        .unwrap_or_else(|| panic!("no text {text:?}"))
}

fn custom<'a>(nodes: &'a [DrawNode], renderer: &str) -> Vec<&'a DrawNode> {
    nodes
        .iter()
        .filter(
            |node| matches!(&node.draw, Draw::Custom { renderer: drawn, .. } if drawn == renderer),
        )
        .collect()
}

fn at(node: &DrawNode) -> [f64; 2] {
    [node.dest.x, node.dest.y]
}

fn descendant<'a>(
    control: &'a json_ui::ResolvedControl,
    name: &str,
) -> Option<&'a json_ui::ResolvedControl> {
    if control.name == name {
        return Some(control);
    }
    control
        .children
        .iter()
        .find_map(|child| descendant(child, name))
}

#[test]
fn popups_create_their_own_named_item_text_controls() {
    let mut popups = model();
    popups.item_name = Some(Timed {
        text: "Dirt".into(),
        born: 0.0,
    });
    popups.popup = Some(Timed {
        text: "\nPopup".into(),
        born: 0.0,
    });
    popups.jukebox_popup = Some(Timed {
        text: "Jukebox\n".into(),
        born: 0.0,
    });
    let Some(render) = render_full(&popups, true) else {
        return;
    };
    assert!(
        descendant(&render.bound, "item_name_text").is_none(),
        "the popup takes the item-text field"
    );
    for name in ["popup_item_text", "popup_jukebox_text"] {
        assert!(descendant(&render.bound, name).is_some(), "missing {name}");
    }
    let popup = text_node(&render.nodes, "\nPopup");
    let jukebox = text_node(&render.nodes, "Jukebox\n");
    assert!(popup.dest.h > 0.0 && popup.dest.h == jukebox.dest.h);
}

#[test]
fn java_selected_item_name_keeps_its_centred_place_above_the_screen_bottom() {
    let mut item = model();
    // The title and action bar draw the background the item name must not have.
    item.title = None;
    item.actionbar = None;
    item.item_name = Some(Timed {
        text: "Dirt".into(),
        born: 0.0,
    });
    let mut bottoms = Vec::new();
    for survival in [false, true] {
        item.survival_ui = survival;
        let Some(render) = render_full(&item, true) else {
            return;
        };
        let name = text_node(&render.nodes, "Dirt");
        // The built-in pack draws no hotbar; the name keeps its place from the screen bottom.
        assert!(custom(&render.nodes, "hotbar_slots_renderer").is_empty());
        let screen_bottom = 270.0;
        let root = descendant(&render.bound, "item_name_text").expect("spawned item-name root");
        let label = descendant(root, "item_text_label").expect("native item-name label");
        assert_eq!(label.properties["localize"], serde_json::Value::Bool(false));
        let dy = root.properties["offset"][1]
            .as_f64()
            .expect("authored root offset");
        assert!(dy < 0.0, "a zero-height factory cannot carry this offset");
        let buffer = descendant(root, "survival_buffer").expect("native survival spacer");
        let padding = if survival {
            buffer.properties["size"][1].as_f64().unwrap()
        } else {
            0.0
        };
        let bottom = name.dest.y + name.dest.h;
        // Read the authored offset and padding; do not duplicate HUD constants.
        assert_eq!(bottom, screen_bottom + dy - padding);
        assert_eq!(
            name.dest.x + name.dest.w / 2.0,
            240.0,
            "the name stays centred"
        );
        assert!(
            bottom < screen_bottom,
            "item name overlaps the screen bottom: {:?}",
            name.dest
        );
        assert!(
            name.anim
                .as_ref()
                .is_some_and(|anim| !anim.alpha.is_empty())
        );
        assert!(!render.nodes.iter().any(|node| matches!(
            &node.draw,
            Draw::Sprite { texture, .. } if texture == "textures/ui/hud_tip_text_background"
        )));
        bottoms.push(bottom);
    }
    assert!(
        bottoms[1] < bottoms[0],
        "survival padding must raise the item name"
    );
}

/// The built-in level label sits left of the vertical XP bar, bottom-aligned with it.
#[test]
fn built_in_level_sits_beside_the_vertical_xp_bar() {
    for level in [2, 27, 123] {
        let mut hud = model();
        hud.level = level;
        let Some(nodes) = render_with(&hud, true) else {
            return;
        };
        let text = level.to_string();
        let label = nodes
            .iter()
            .find(|node| {
                matches!(&node.draw, Draw::Text { text: value, color, .. }
                if value == &text && color[..3] != [0, 0, 0])
            })
            .expect("visible level label");
        let bar_left = named(&nodes, "empty_progress_bar")
            .into_iter()
            .filter(|node| node.dest.x > 400.0)
            .map(|node| node.dest.x)
            .fold(f64::INFINITY, f64::min);
        assert!(bar_left.is_finite(), "vertical xp bar");
        // The label's right edge stops 2 GUI px short of the bar, at any digit count.
        assert_eq!(label.dest.x + label.dest.w, bar_left - 2.0, "level {level}");
        assert_eq!(label.dest.y + label.dest.h, 269.0, "level {level} bottom");
    }
}

// Built-in HUD geometry on a 480x270 GUI-px screen (centre 240, bottom 270).
#[test]
fn java_pack_places_the_hud() {
    let Some(nodes) = render_with(&model(), true) else {
        return;
    };
    dump(&nodes);
    // Vertical status columns in the bottom-right corner, left to right: armor,
    // health, hunger, bubbles, every origin 1 px above the screen bottom.
    assert_eq!(at(custom(&nodes, "armor_renderer")[0]), [436.0, 269.0]);
    assert_eq!(at(custom(&nodes, "heart_renderer")[0]), [446.0, 269.0]);
    assert_eq!(at(custom(&nodes, "hunger_renderer")[0]), [456.0, 269.0]);
    assert_eq!(at(custom(&nodes, "bubbles_renderer")[0]), [466.0, 269.0]);
    // The built-in pack never renders the hotbar, its selection frame, its items
    // or the offhand slot.
    assert!(custom(&nodes, "hotbar_slots_renderer").is_empty());
    assert!(named(&nodes, "hotbar_slot_selected_image").is_empty());
    assert!(custom(&nodes, "inventory_item_renderer").is_empty());
    assert!(!nodes.iter().any(|node| matches!(
        &node.draw,
        Draw::Sprite { texture, .. } if texture.starts_with("textures/ui/hotbar_offhand")
    )));
    // The vertical XP bar is 5x182 at the corner's left; its slices union to it.
    let bar_slices: Vec<_> = named(&nodes, "empty_progress_bar")
        .into_iter()
        .filter(|node| node.dest.x > 400.0)
        .collect();
    assert!(!bar_slices.is_empty(), "vertical xp bar");
    let bar_left = bar_slices
        .iter()
        .map(|node| node.dest.x)
        .fold(f64::INFINITY, f64::min);
    let bar_right = bar_slices
        .iter()
        .map(|node| node.dest.x + node.dest.w)
        .fold(f64::NEG_INFINITY, f64::max);
    let bar_top = bar_slices
        .iter()
        .map(|node| node.dest.y)
        .fold(f64::INFINITY, f64::min);
    let bar_bottom = bar_slices
        .iter()
        .map(|node| node.dest.y + node.dest.h)
        .fold(f64::NEG_INFINITY, f64::max);
    assert_eq!(
        [
            bar_left,
            bar_top,
            bar_right - bar_left,
            bar_bottom - bar_top
        ],
        [424.0, 88.0, 5.0, 182.0]
    );
    // Half progress fills the bar's bottom half.
    let full_slices: Vec<_> = named(&nodes, "full_progress_bar")
        .into_iter()
        .filter(|node| node.dest.x > 400.0)
        .collect();
    let full_top = full_slices
        .iter()
        .map(|node| node.dest.y)
        .fold(f64::INFINITY, f64::min);
    assert_eq!(full_top, bar_top + 91.0);
    // Level text left of the bar, outlined four ways, bottom at H-1.
    let level: Vec<_> = nodes
        .iter()
        .filter(|node| matches!(&node.draw, Draw::Text { text, .. } if text == "7"))
        .collect();
    assert_eq!(level.len(), 5);
    assert_eq!(level[4].dest.x + level[4].dest.w, bar_left - 2.0);
    assert_eq!(level[4].dest.y + level[4].dest.h, 269.0);
    // Titles: 4x from H/2-40, subtitle 2x from H/2+10; the action bar where vanilla has it.
    let title = text_node(&nodes, "Title");
    assert_eq!([title.dest.y, title.dest.h], [95.0, 36.0]);
    assert_eq!(title.dest.x + title.dest.w / 2.0, 240.0);
    assert_eq!(text_node(&nodes, "Sub").dest.y, 145.0);
    assert_eq!(text_node(&nodes, "bar").dest.y, 197.5);
    // Chat: one row, 1 px shorter than its label, ending 40 px above the screen bottom. The label
    // starts at the row's top, text x 4.
    let chat = text_node(&nodes, "hello");
    assert_eq!([chat.dest.x, chat.dest.y], [4.0, 230.0 - 8.0]);
    // The row background paints in nine-slice slices; their union is the row.
    let row_slices = named(&nodes, "chat_background");
    let row_top = row_slices
        .iter()
        .map(|node| node.dest.y)
        .fold(f64::INFINITY, f64::min);
    let row_bottom = row_slices
        .iter()
        .map(|node| node.dest.y + node.dest.h)
        .fold(f64::NEG_INFINITY, f64::max);
    assert_eq!([row_top, row_bottom - row_top], [230.0 - 8.0, 8.0]);
    // Boss bar: name from y 3, bar at y 12, both centred.
    assert_eq!(text_node(&nodes, "Wither").dest.y, 3.0);
    let boss = named(&nodes, "empty_progress_bar")
        .into_iter()
        .find(|node| node.dest.y < 50.0)
        .expect("boss bar");
    assert_eq!(boss.dest.y, 12.0);
    // Sidebar: two rows, box bottom at H/2 + 18/3, right edge at W-1.
    let kills = text_node(&nodes, "Kills");
    let steve = text_node(&nodes, "Steve");
    let score = text_node(&nodes, "3");
    assert!(
        (steve.dest.y + 18.0 - 141.0).abs() < 1e-3,
        "{}",
        steve.dest.y
    );
    assert!((kills.dest.y - (steve.dest.y - 9.0)).abs() < 1e-6);
    assert_eq!(score.dest.x + score.dest.w, 477.0);
    // Titles and the action bar draw over Bedrock's text background.
    for (background, message) in [
        ("title_background", "Title"),
        ("subtitle_background", "Sub"),
        ("hud_actionbar_text", "bar"),
    ] {
        let label = text_node(&nodes, message).dest;
        let covers = |x: f64, y: f64| {
            named(&nodes, background).iter().any(|node| {
                matches!(
                    &node.draw,
                    Draw::Sprite { texture, .. } if texture == "textures/ui/hud_tip_text_background"
                ) && (node.dest.x..=node.dest.x + node.dest.w).contains(&x)
                    && (node.dest.y..=node.dest.y + node.dest.h).contains(&y)
            })
        };
        assert!(
            covers(label.x, label.y) && covers(label.x + label.w, label.y + label.h),
            "no box around {message}"
        );
    }
    assert_eq!(
        text_node(&nodes, "Alex").dest.x,
        text_node(&nodes, "Steve").dest.x
    );
}

// The built-in pack shows the armor column even with no armor worn; vanilla hides it.
#[test]
fn java_pack_shows_the_armor_column_without_armor() {
    let mut bare = model();
    bare.armor_visible = false;
    let (Some(java), Some(vanilla)) = (render_with(&bare, true), render_with(&bare, false)) else {
        return;
    };
    assert_eq!(at(custom(&java, "armor_renderer")[0]), [436.0, 269.0]);
    assert!(custom(&vanilla, "armor_renderer").is_empty());
}

// The stamina bar fills from the bottom in ender purple, capped at the hunger ceiling.
#[test]
fn java_pack_stamina_bar_fills_to_stamina_under_the_hunger_cap() {
    let mut hud = model();
    hud.stamina_visible = true;
    hud.stamina_progress = 0.3;
    hud.stamina_cap = 0.6;
    let Some(nodes) = render_with(&hud, true) else {
        return;
    };
    let full = named(&nodes, "stamina_full_bar");
    assert_eq!(full.len(), 1);
    let Draw::Sprite { texture, .. } = &full[0].draw else {
        panic!("stamina fill is a sprite");
    };
    assert_eq!(texture, "textures/ui/stamina_bar_full");
    // The 182-tall bar stands at x=430. Its clipping is asserted through the
    // engine, whose catalog registers the built-in stamina texture.
    let empty = named(&nodes, "empty_stamina_bar");
    assert!(!empty.is_empty(), "empty stamina bar");
    let union = |slices: &[&DrawNode]| {
        let left = slices
            .iter()
            .map(|node| node.dest.x)
            .fold(f64::INFINITY, f64::min);
        let right = slices
            .iter()
            .map(|node| node.dest.x + node.dest.w)
            .fold(f64::NEG_INFINITY, f64::max);
        let top = slices
            .iter()
            .map(|node| node.dest.y)
            .fold(f64::INFINITY, f64::min);
        let bottom = slices
            .iter()
            .map(|node| node.dest.y + node.dest.h)
            .fold(f64::NEG_INFINITY, f64::max);
        [left, top, right - left, bottom - top]
    };
    assert_eq!(union(&empty), [430.0, 88.0, 5.0, 182.0]);
    let cap = named(&nodes, "stamina_cap_bar");
    assert!(!cap.is_empty(), "stamina cap bar");
    // Hidden again without published stamina.
    let hidden = render_with(&model(), true).expect("installed HUD fixture");
    assert!(named(&hidden, "stamina_full_bar").is_empty());
}

// The Bedrock hotbar setting lifts the vertical columns, the XP bar and the chat by the
// same distance, even though the built-in pack draws no hotbar.
#[test]
fn bedrock_hotbar_flag_raises_the_vertical_java_hud() {
    let raised_context =
        hud_context(&Context::desktop()).with_flag("cinnabar_bedrock_hotbar", true);
    let (Some(flush), Some(raised)) = (
        render_with(&model(), true),
        render_in(&model(), true, &raised_context),
    ) else {
        return;
    };
    let raised = raised.nodes.to_vec();
    let column_y = |nodes: &[DrawNode]| custom(nodes, "heart_renderer")[0].dest.y;
    assert_eq!(
        column_y(&flush),
        269.0,
        "the columns sit 1 px above the bottom"
    );
    let lift = column_y(&flush) - column_y(&raised);
    assert!(lift > 0.0);
    let lifted = |flush: &DrawNode, raised: &DrawNode| {
        assert_eq!(
            [raised.dest.x, raised.dest.y],
            [flush.dest.x, flush.dest.y - lift],
            "{}",
            flush.key
        );
    };
    for renderer in [
        "heart_renderer",
        "armor_renderer",
        "hunger_renderer",
        "bubbles_renderer",
    ] {
        let (flush, raised) = (custom(&flush, renderer), custom(&raised, renderer));
        assert_eq!(flush.len(), raised.len(), "{renderer}");
        assert!(!flush.is_empty(), "{renderer}");
        for (flush, raised) in flush.into_iter().zip(raised) {
            lifted(flush, raised);
        }
    }
    for name in ["empty_progress_bar", "full_progress_bar"] {
        let (flush, raised) = (named(&flush, name), named(&raised, name));
        assert_eq!(flush.len(), raised.len(), "{name}");
        for (flush, raised) in flush.into_iter().zip(raised) {
            // The boss bar shares the progress bar template from the top of the screen.
            if flush.dest.x > 400.0 {
                lifted(flush, raised);
            } else {
                assert_eq!(flush.dest, raised.dest, "{}", flush.key);
            }
        }
    }
    for text in ["7", "hello"] {
        lifted(text_node(&flush, text), text_node(&raised, text));
    }
    for text in ["Title", "Sub", "bar", "Wither", "Kills"] {
        assert_eq!(
            text_node(&flush, text).dest,
            text_node(&raised, text).dest,
            "{text} keeps its place"
        );
    }
}

// The touch inventory button widens vanilla's hotbar stack, but the built-in pack draws
// no hotbar and anchors its columns to the corner, so the touch placement moves nothing.
#[test]
fn touch_inventory_button_does_not_move_the_vertical_java_status_columns() {
    let mut touch_model = model();
    touch_model.touch_inventory = true;
    let context = hud_context(&Context::desktop()).with_flag("cinnabar_touch_hotbar", true);
    let (Some(plain), Some(touch)) = (
        render_with(&model(), true),
        render_in(&touch_model, true, &context),
    ) else {
        return;
    };
    let touch = touch.nodes.to_vec();
    for renderer in [
        "heart_renderer",
        "armor_renderer",
        "hunger_renderer",
        "bubbles_renderer",
    ] {
        assert_eq!(
            at(custom(&touch, renderer)[0]),
            at(custom(&plain, renderer)[0]),
            "{renderer}"
        );
    }
    // The bar paints in slices; its extent is their union, corner-anchored either way.
    let bar = |nodes: &[DrawNode]| {
        let slices = || {
            named(nodes, "empty_progress_bar")
                .into_iter()
                .filter(|node| node.dest.x > 400.0)
        };
        let left = slices().map(|node| node.dest.x).fold(f64::MAX, f64::min);
        let right = slices()
            .map(|node| node.dest.x + node.dest.w)
            .fold(f64::MIN, f64::max);
        [left, right - left]
    };
    assert_eq!(bar(&plain), [424.0, 5.0]);
    assert_eq!(bar(&touch), bar(&plain));
}

// The tip text rides its own `hud_tip_text` slot: it draws beside, not over, the
// action bar's text, above the hotbar and inside its own factory instance.
#[test]
fn vanilla_hud_draws_the_tip_text_in_its_own_slot() {
    let Some(render) = render_full(&model(), false) else {
        return;
    };
    let nodes = &render.nodes;
    dump(nodes);
    let tip = text_node(nodes, "tip");
    let bar = text_node(nodes, "bar");
    assert_ne!(
        (tip.dest.x, tip.dest.y),
        (bar.dest.x, bar.dest.y),
        "the tip text must not take the action bar's position"
    );
    // The action bar's label sits above the hotbar's top edge, from its own slot.
    assert!(bar.dest.y < 248.0, "{:?}", bar.dest);
    // The tip text draws in the same region, from `hud_tip_text`'s own template.
    assert!(
        named(nodes, "hud_tip_text").len() + named(nodes, "popup_tip_text").len() > 0,
        "the tip text drew outside hud_tip_text: {:?}",
        named(nodes, "hud_tip_text")
    );
    // Its label keeps the tip text, and its fade is animated as one instance.
    assert!(
        tip.anim.as_ref().is_some_and(|anim| !anim.alpha.is_empty()),
        "the tip text has no fade: {:?}",
        tip.anim
    );
}

/// A vanilla tip text of several lines keeps its last line on the tip position,
/// with the earlier lines stacked above it.
#[test]
fn a_multiline_tip_text_keeps_its_last_line_on_the_tip_position() {
    for java in [false, true] {
        let mut multiline = model();
        multiline.tip = Some(Timed {
            text: "LUMINE PROXY\nJava".into(),
            born: 0.0,
        });
        let Some(render) = render_full(&multiline, java) else {
            return;
        };
        let nodes = &render.nodes;
        dump(nodes);
        let expected = "LUMINE PROXY\nJava".to_owned();
        let block = nodes
            .iter()
            .find(|node| matches!(&node.draw, Draw::Text { text, .. } if *text == expected))
            .expect("the tip text drew both lines");
        // Two lines of nine GUI px, laid out one above the other.
        assert_eq!((block.dest.w, block.dest.h), (72.0, 18.0));
        let one = model();
        let Some(single) = render_full(&one, java) else {
            return;
        };
        let bare = text_node(&single.nodes, "tip");
        // The block's bottom is what the anchoring holds, so the earlier line
        // is pushed up and the last line stays on the tip position.
        let block_bottom = block.dest.y + block.dest.h;
        let bare_bottom = bare.dest.y + bare.dest.h;
        assert!(
            (block_bottom - bare_bottom).abs() < 1e-6,
            "the last tip line moved off the tip position: {block:?} vs {bare:?}"
        );
        // The two-line block is one line taller, anchored on the same bottom
        // edge: its extra height grows upward, above the tip position.
        assert!(
            (block.dest.h - bare.dest.h - 9.0).abs() < 1e-6,
            "the extra tip line did not grow the block: {block:?} vs {bare:?}"
        );
        // Both stay centred on the tip text's column.
        let center = |node: &DrawNode| node.dest.x + node.dest.w / 2.0;
        assert!(
            (center(block) - center(bare)).abs() < 1e-6,
            "tip lines are not centred alike: {block:?} vs {bare:?}"
        );
        // It stays clear of the hotbar row below it.
        let hotbar = nodes
            .iter()
            .filter(|node| node.dest.y > 240.0 && node.dest.y < 250.0)
            .map(at)
            .min_by(|[_, a], [_, b]| a.total_cmp(b))
            .expect("a hotbar element");
        assert!(
            block.dest.y + block.dest.h <= hotbar[1],
            "the tip text overlaps the hotbar: {block:?} vs {hotbar:?}"
        );
    }
}

// A resource pack that retargets `hud_tip_text` moves the tip text with it; the
// Lumine UI pack anchors it to the top right, so it must leave the hotbar area.
#[test]
fn a_pack_retargeting_hud_tip_text_moves_the_tip_text() {
    let Some(dir) = pack() else {
        return;
    };
    // The Lumine UI pack's `hud_tip_text`, with its template flattened onto the
    // vanilla one by whole-property selection.
    let pack = r##"{
        "namespace": "hud",
        "hud_tip_text": {
            "type": "image",
            "texture": "",
            "alpha": 0,
            "size": [ "100%c + 12", "100%c + 4px" ],
            "offset": [ "0px", "24px" ],
            "anchor_from": "top_right",
            "anchor_to": "top_right",
            "$wait_duration|default": 1,
            "$destroy_id|default": "popup_tip_text",
            "controls": [
              {
                "item_text_label": {
                  "type": "label",
                  "layer": 1,
                  "color": "$tool_tip_text",
                  "text": "#text",
                  "shadow": true,
                  "alpha": "@hud.hud_tip_text_alpha_out",
                  "text_alignment": "right",
                  "bindings": [
                    { "binding_name": "#tip_text", "binding_name_override": "#text" }
                  ]
                }
              }
            ]
        }
    }"##;
    let mut catalog = catalog_for(&dir);
    catalog.apply_pack([("ui/hud_screen.json", pack.as_bytes())]);
    let model = self::model();
    let textures = PackTextures::new(dir);
    let env = LayoutEnv {
        text: &FixedText,
        textures: &textures,
    };
    let render = render_screen(
        Reference::HudHudScreen.as_str(),
        &catalog,
        &hud_context(&Context::desktop()),
        &hud_data_source(&model),
        [480.0, 270.0],
        &env,
        &ViewState::default(),
    )
    .expect("hud renders with the pack overlay");
    let nodes = &render.nodes;
    dump(nodes);
    let tip = text_node(nodes, "tip");
    let bar = text_node(nodes, "bar");
    // The pack anchors it to the top right: the text sits in that corner and
    // nowhere near the action bar's row above the hotbar.
    assert!(
        tip.dest.y < 60.0,
        "tip text left the top-right anchor: {:?}",
        tip.dest
    );
    assert!(
        tip.dest.x + tip.dest.w > 480.0 * 0.6,
        "tip text is not right-aligned: {:?}",
        tip.dest
    );
    assert!(
        (tip.dest.y - bar.dest.y).abs() > 20.0,
        "tip text ignored the pack: {:?} vs {:?}",
        tip.dest,
        bar.dest
    );
}

#[test]
fn ignored_instances_and_unanswered_collection_flags_draw_nothing() {
    let globals = br#"{}"#;
    let defs = br#"{ "ui_defs": ["ui/s.json"] }"#;
    let screen = br##"{
        "namespace": "s",
        "overlay": { "type": "image", "texture": "textures/ui/Black", "ignored": true },
        "kept": { "type": "image", "texture": "textures/ui/White", "size": [4, 4] },
        "root": {
            "type": "panel",
            "controls": [
                { "titles": { "type": "panel", "factory": { "name": "title_factory",
                    "control_ids": { "overlay": "overlay@s.overlay", "kept": "kept@s.kept" } } } },
                { "cells": { "type": "stack_panel", "collection_name": "slots",
                    "factory": { "name": "cells", "control_name": "s.cell" } } }
            ]
        },
        "cell": { "type": "image", "texture": "textures/ui/lock", "size": [4, 4],
            "bindings": [ { "binding_name": "#locked", "binding_name_override": "#visible",
                "binding_type": "collection", "binding_collection_name": "slots" } ] }
    }"##;
    let catalog = Catalog::from_files([
        ("ui/_global_variables.json", globals.as_slice()),
        ("ui/_ui_defs.json", defs.as_slice()),
        ("ui/s.json", screen.as_slice()),
    ])
    .unwrap();
    let mut data = json_ui::DataSource::new();
    data.set_strict(true);
    data.set_factory(
        "title_factory",
        vec![
            json_ui::FactoryItem::new("overlay", 0.0),
            json_ui::FactoryItem::new("kept", 0.0),
        ],
    );
    data.set_collection("slots", vec![json_ui::CollectionItem::default(); 3]);
    let context = Context::desktop();
    let root = json_ui::resolve(&catalog, "s.root", &context)
        .control
        .unwrap();
    let library = json_ui::CatalogLibrary {
        catalog: &catalog,
        context: &context,
    };
    let bound = json_ui::bind(&root, &data, &library);
    let textures = PackTextures::new(PathBuf::new());
    let env = LayoutEnv {
        text: &FixedText,
        textures: &textures,
    };
    let render = json_ui::render_bound(bound, [100.0, 100.0], &env, &ViewState::default());
    let drawn: Vec<&str> = render
        .nodes
        .iter()
        .filter_map(|node| match &node.draw {
            Draw::Sprite { texture, .. } => Some(texture.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(drawn, ["textures/ui/White"]);
}

#[test]
fn java_pack_keeps_the_position_and_days_lines_top_left() {
    let mut model = model();
    model.player_position = Some("Position: 1, 64, -3".into());
    model.days_played = Some("Days played: 2".into());
    model.text_background_alpha = 0.5;
    let Some(nodes) = render_with(&model, true) else {
        return;
    };
    dump(&nodes);
    let position = named(&nodes, "player_position_text");
    let days = named(&nodes, "number_of_days_played_text");
    assert_eq!(position.len(), 1);
    assert_eq!(days.len(), 1);
    assert!(matches!(&position[0].draw, Draw::Text { text, .. } if text == "Position: 1, 64, -3"));
    // Centred in vanilla's 40%-wide top-left column.
    assert!(position[0].dest.x < 480.0 * 0.4 && position[0].dest.y < 12.0);
    assert!(days[0].dest.y > position[0].dest.y);
    let backing = named(&nodes, "player_position");
    assert!(backing.iter().all(|node| (node.alpha - 0.5).abs() < 1e-6));
    // Off by default: neither line draws.
    let Some(nodes) = render_with(&self::model(), true) else {
        return;
    };
    assert!(named(&nodes, "player_position_text").is_empty());
    assert!(named(&nodes, "number_of_days_played_text").is_empty());
}
