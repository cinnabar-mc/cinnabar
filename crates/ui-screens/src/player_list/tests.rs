use super::*;
use json_ui::{Draw, LayoutEnv, TextMeasure, TextureMeta, TextureSource};

struct Measure;
impl TextMeasure for Measure {
    fn extent(&self, text: &str) -> [f64; 2] {
        [text.chars().count() as f64 * 6.0, 9.0]
    }
}
impl TextureSource for Measure {
    fn texture(&self, _: &str) -> Option<TextureMeta> {
        None
    }
}

fn row(name: &str, badged: bool) -> RosterRow {
    RosterRow {
        name: Arc::from(name),
        badge: badged.then_some(Badge::Gem),
        annotation: None,
        portrait: None,
    }
}

fn names(count: usize) -> Vec<RosterRow> {
    (0..count)
        .map(|index| row(&format!("Player{index:02}"), false))
        .collect()
}

/// Renders the list's current data at a fixed test geometry.
fn render(list: &mut PlayerList) -> Vec<json_ui::DrawNode> {
    list.bind_rows(80., &Measure);
    let context = Context::default()
        .with_var("row_height", serde_json::json!(ROW_HEIGHT))
        .with_var("row_background_height", serde_json::json!(ROW_HEIGHT - 1.0))
        .with_var("title_top", serde_json::json!(4.0 + list.header_height()))
        .with_var(
            "grid_top",
            serde_json::json!(ROW_HEIGHT + 8.0 + list.header_height()),
        )
        .with_var("cell_width", serde_json::json!(80))
        .with_var("head_size", serde_json::json!(HEAD_WIDTH - 1.0))
        .with_var("name_offset", serde_json::json!(2.0 + HEAD_WIDTH))
        .with_var("name_width", serde_json::json!("100% - 26px"))
        .with_var("panel_width", serde_json::json!(164))
        .with_var("panel_height", serde_json::json!(122));
    let env = LayoutEnv {
        text: &Measure,
        textures: &Measure,
    };
    let rendered = list
        .screen
        .render_shared_with(
            SCREEN,
            &list.catalog,
            &context,
            Arc::clone(&list.data),
            ([320.0, 240.0], 1.0, [0; 3]),
            &env,
            &ViewState::default(),
        )
        .unwrap();
    rendered.nodes.to_vec()
}

#[test]
fn list_fills_down_columns_and_never_shows_padding_as_a_player() {
    let mut list = PlayerList::new();
    assert_eq!(list.refresh(&names(23), MAX_ROWS), [2, 12]);
    let nodes = render(&mut list);
    let labels: Vec<_> = nodes
        .iter()
        .filter_map(|node| match &node.draw {
            Draw::Text { text, .. } if text.starts_with("Player") => {
                Some((text.as_str(), node.dest))
            }
            _ => None,
        })
        .collect();
    assert_eq!(labels.len(), 23);
    let find = |name: &str| labels.iter().find(|(text, _)| *text == name).unwrap().1;
    assert_eq!(find("Player00").x, find("Player01").x);
    assert!(find("Player01").y > find("Player00").y);
    assert!(find("Player12").x > find("Player00").x);
    assert_eq!(find("Player12").y, find("Player00").y);
}

#[test]
fn bounded_roster_and_unchanged_controller_share_the_same_data() {
    let mut list = PlayerList::new();
    assert_eq!(list.refresh(&names(100), MAX_ROWS), [4, 20]);
    assert_eq!(list.rows.len(), MAX_PLAYERS);
    assert_eq!(list.total, 100);
    let before = Arc::clone(&list.data);
    list.refresh(&names(100), MAX_ROWS);
    assert!(Arc::ptr_eq(&before, &list.data));
    list.refresh(&names(1), MAX_ROWS);
    assert_eq!(list.dimensions, [1, 1]);
    list.refresh(&[], MAX_ROWS);
    assert_eq!(list.dimensions, [1, 1]);
    assert!(list.rows.is_empty());
}

/// Only rows of reported Cinnabar players draw the badge, and a new badge set rebinds the rows.
#[test]
fn cinnabar_players_alone_carry_the_badge() {
    let mut list = PlayerList::new();
    let mut roster = names(3);
    list.refresh(&roster, MAX_ROWS);
    let before = Arc::clone(&list.data);
    assert_eq!(badges(&render(&mut list)), 0);
    roster[1].badge = Some(Badge::Gem);
    list.refresh(&roster, MAX_ROWS);
    assert!(!Arc::ptr_eq(&before, &list.data));
    assert_eq!(badges(&render(&mut list)), 1);
}

/// A contributor's badge replaces the plain gem in the same place.
#[test]
fn contributor_badges_take_the_gems_place() {
    let mut list = PlayerList::new();
    let mut roster = names(2);
    roster[1].badge = Some(Badge::Gem);
    list.refresh(&roster, MAX_ROWS);
    let plain: Vec<_> = render(&mut list)
        .iter()
        .filter(
            |node| matches!(&node.draw, Draw::Sprite { texture, .. } if texture == CINNABAR_BADGE),
        )
        .map(|node| node.dest)
        .collect();
    roster[1].badge = Some(Badge::Contributor);
    list.refresh(&roster, MAX_ROWS);
    let nodes = render(&mut list);
    let own: Vec<_> = nodes
        .iter()
        .filter(|node| {
            matches!(&node.draw, Draw::Custom { renderer, .. } if renderer == CONTRIBUTOR_RENDERER)
        })
        .map(|node| node.dest)
        .collect();
    assert_eq!(badges(&nodes), 0);
    assert_eq!(own, plain);
    assert_eq!(own.len(), 1);
}

/// An unverified build's grey gem has the plain gem's place and outline.
#[test]
fn unverified_badges_take_the_gems_place() {
    let mut list = PlayerList::new();
    let [gem, grey] = [
        (Badge::Gem, CINNABAR_BADGE),
        (Badge::Unverified, UNVERIFIED_BADGE),
    ]
    .map(|(badge, path)| {
        let mut roster = names(2);
        roster[1].badge = Some(badge);
        list.refresh(&roster, MAX_ROWS);
        render(&mut list)
            .iter()
            .filter(|node| matches!(&node.draw, Draw::Sprite { texture, .. } if texture == path))
            .map(|node| node.dest)
            .collect::<Vec<_>>()
    });
    assert_eq!(gem.len(), 1);
    assert_eq!(gem, grey);
    let [gem, grey] = [CINNABAR_BADGE_PNG, UNVERIFIED_BADGE_PNG]
        .map(|png| image::load_from_memory(png).unwrap().into_rgba8());
    assert_eq!(gem.dimensions(), grey.dimensions());
    for (gem, grey) in gem.pixels().zip(grey.pixels()) {
        assert_eq!(gem[3], grey[3]);
        assert!(
            grey[0] == grey[1] && grey[1] == grey[2],
            "a colour in the grey gem"
        );
    }
}

/// Two players sharing a display name draw only the badge their own row carries.
#[test]
fn same_name_rows_keep_their_own_badge() {
    let mut list = PlayerList::new();
    list.refresh(&[row("Alex", true), row("Alex", false)], MAX_ROWS);
    assert_eq!(badges(&render(&mut list)), 1);
}

/// Builds roster spans with distinct texts and colours at one position.
fn spans(
    texts: &[&str],
    position: ui::mod_presentation::SpanPosition,
) -> Arc<ui::mod_presentation::Spans> {
    Arc::new(ui::mod_presentation::Spans {
        spans: texts
            .iter()
            .enumerate()
            .map(|(index, text)| ui::mod_presentation::Span {
                text: (*text).into(),
                color: [0.2, 0.4, 0.6, 1. - index as f32 * 0.25],
            })
            .collect(),
        position,
    })
}

/// Annotation spans keep their RGBA colours and order, reserve space in narrow columns, and
/// sit before the name or after it, including spans a mod placed above or below.
#[test]
fn annotation_spans_render_separate_tints_before_or_after_a_clipped_name() {
    use ui::mod_presentation::SpanPosition;
    for position in [
        SpanPosition::Before,
        SpanPosition::After,
        SpanPosition::Above,
        SpanPosition::Below,
    ] {
        let mut list = PlayerList::new();
        let mut player = row("VeryLongPlayerName", true);
        player.annotation = Some(spans(&["| ", "-2"], position));
        list.refresh(&[player], MAX_ROWS);
        let nodes = render(&mut list);
        let find = |wanted: &str| {
            nodes
                .iter()
                .find_map(|node| match &node.draw {
                    Draw::Text { text, color, .. } if text == wanted => {
                        Some((node.dest, *color, node.alpha))
                    }
                    _ => None,
                })
                .unwrap()
        };
        let (prefix, color, alpha) = find("| ");
        assert_eq!((color, alpha), ([51, 102, 153, 255], 1.0));
        let (value, color, alpha) = find("-2");
        assert_eq!((color, alpha), ([51, 102, 153, 255], 0.75));
        let (name, _, _) = find("VeryLongPlayerName");
        let head = nodes
            .iter()
            .find(|node| {
                matches!(&node.draw, Draw::Sprite { texture, .. }
            if texture.starts_with(super::PORTRAIT_RASTER_NAMESPACE))
            })
            .unwrap();
        assert!(
            head.dest.x + head.dest.w <= name.x.min(prefix.x),
            "skin head remains before both the player name and its spans"
        );
        assert!(prefix.x + prefix.w <= value.x + 0.001);
        let badge = nodes
            .iter()
            .find(|node| matches!(&node.draw, Draw::Sprite { texture, .. } if texture == CINNABAR_BADGE))
            .unwrap();
        assert!(
            value.x + value.w <= badge.dest.x,
            "spans remain before their column's badge"
        );
        assert!(if position == SpanPosition::Before {
            value.x + value.w <= name.x
        } else {
            name.x + name.w <= prefix.x
        });
    }
}

/// One space separates the name from spans before or after it, and spans meet each other with
/// none; a row has no other line, so spans placed above or below lay out as after the name.
#[test]
fn annotation_spans_keep_one_space_and_follow_the_name_from_other_lines() {
    use ui::mod_presentation::SpanPosition;
    let layout = |position| {
        let mut list = PlayerList::new();
        let mut player = row("Alex", false);
        player.annotation = Some(spans(&["| ", "-2"], position));
        list.refresh(&[player], MAX_ROWS);
        let nodes = render(&mut list);
        ["Alex", "| ", "-2"].map(|wanted| {
            nodes
                .iter()
                .find_map(|node| {
                    matches!(&node.draw, Draw::Text { text, .. } if text == wanted)
                        .then_some(node.dest)
                })
                .unwrap()
        })
    };
    let space = Measure.extent(" ")[0];
    let close = |a: f64, b: f64| (a - b).abs() < 1e-6;
    let [name, prefix, value] = layout(SpanPosition::After);
    assert!(close(prefix.x, name.x + name.w + space));
    assert!(close(value.x, prefix.x + prefix.w));
    let [name, prefix, value] = layout(SpanPosition::Before);
    assert!(close(name.x, value.x + value.w + space));
    assert!(close(value.x, prefix.x + prefix.w));
    for position in [SpanPosition::Above, SpanPosition::Below] {
        assert_eq!(
            layout(position),
            layout(SpanPosition::After),
            "{position:?}"
        );
    }
}

/// The roster template has a label for every span an annotation may carry.
#[test]
fn every_annotation_span_slot_is_drawn() {
    let texts: Vec<String> = (0..ui::mod_presentation::MAX_ANNOTATION_SPANS)
        .map(|index| format!("s{index}"))
        .collect();
    let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
    let mut list = PlayerList::new();
    let mut player = row("A", false);
    player.annotation = Some(spans(&texts, ui::mod_presentation::SpanPosition::After));
    list.refresh(&[player], MAX_ROWS);
    let nodes = render(&mut list);
    for text in texts {
        assert!(
            nodes
                .iter()
                .any(|node| matches!(&node.draw, Draw::Text { text: drawn, .. } if drawn == text)),
            "{text} is drawn"
        );
    }
}

/// Counts rendered badge sprites.
fn badges(nodes: &[json_ui::DrawNode]) -> usize {
    nodes
        .iter()
        .filter(
            |node| matches!(&node.draw, Draw::Sprite { texture, .. } if texture == CINNABAR_BADGE),
        )
        .count()
}

#[test]
fn heads_precede_names_and_padding_has_no_head() {
    let mut list = PlayerList::new();
    list.refresh(&names(23), MAX_ROWS);
    let nodes = render(&mut list);
    let heads: Vec<_> = nodes
        .iter()
        .filter_map(|node| match &node.draw {
            Draw::Sprite { texture, .. }
                if texture.starts_with(super::PORTRAIT_RASTER_NAMESPACE) =>
            {
                Some(node.dest)
            }
            _ => None,
        })
        .collect();
    assert_eq!(heads.len(), 23);
    for node in &nodes {
        if let Draw::Text { text, .. } = &node.draw
            && text.starts_with("Player")
        {
            assert!(
                heads
                    .iter()
                    .any(|head| head.y == node.dest.y && head.x + head.w <= node.dest.x)
            );
        }
    }
}

/// A plain skin of one colour, `width` texels wide.
fn plain_skin(width: u32, shade: u8) -> render_api::StandardSkin {
    render_api::StandardSkin {
        width,
        height: 64,
        rgba8: [shade, 100, 200, 255].repeat(64 * 64).into(),
        cape: None,
        geometry: None,
    }
}

#[test]
fn heads_appear_once_drawn_and_unusable_skins_keep_the_default() {
    let mut list = PlayerList::new();
    let mut rows = vec![row("Alex", false), row("Alex", true)];
    list.refresh(&rows, MAX_ROWS);
    let fallback = list.portraits[&list.heads[0]].identity();
    assert_eq!(list.portraits.len(), 1);
    let portrait = PendingPortrait::default();
    rows[0].portrait = Some(portrait.clone());
    list.refresh(&rows, MAX_ROWS);
    assert_eq!(list.portraits[&list.heads[0]].identity(), fallback);
    portrait.finish(&plain_skin(64, 40));
    list.refresh(&rows, MAX_ROWS);
    assert_ne!(list.portraits[&list.heads[0]].identity(), fallback);
    assert_eq!(list.portraits[&list.heads[1]].identity(), fallback);
    let before = Arc::clone(&list.data);
    list.refresh(&rows, MAX_ROWS);
    assert!(Arc::ptr_eq(&before, &list.data));
    let unusable = PendingPortrait::default();
    unusable.finish(&plain_skin(1, 40));
    rows[0].portrait = Some(unusable);
    list.refresh(&rows, MAX_ROWS);
    assert_eq!(list.portraits[&list.heads[0]].identity(), fallback);
}

/// A heading-only change updates the visible label and leaves the row portraits intact.
#[test]
fn header_updates_without_a_roster_change_and_blank_headers_disappear() {
    let mut list = PlayerList::default();
    let roster = names(3);
    list.refresh(&roster, MAX_ROWS);
    let portraits = list.heads.clone();
    let labels = |list: &mut PlayerList| -> Vec<String> {
        render(list)
            .into_iter()
            .filter_map(|node| match node.draw {
                Draw::Text { text, .. } => Some(text),
                _ => None,
            })
            .collect()
    };
    list.set_header("  First\nWorld  ");
    list.refresh(&roster, MAX_ROWS);
    assert!(labels(&mut list).iter().any(|text| text == "First World"));
    list.set_header("Second World");
    list.refresh(&roster, MAX_ROWS);
    let shown = labels(&mut list);
    assert!(shown.iter().any(|text| text == "Second World"));
    assert!(!shown.iter().any(|text| text == "First World"));
    let stable = Arc::clone(&list.data);
    list.set_header("Second World");
    list.refresh(&roster, MAX_ROWS);
    assert!(Arc::ptr_eq(&stable, &list.data));
    list.set_header(" \n\t ");
    assert!(!labels(&mut list).iter().any(|text| text == "Second World"));
    assert_eq!(list.header_height(), 0.0);
    assert_eq!(list.heads, portraits);
}

/// Heading, count and first row occupy separate lines with or without a level name.
#[test]
fn header_count_and_rows_have_separate_readable_lines() {
    for header in ["", "Example World"] {
        let mut list = PlayerList::default();
        list.set_header(header);
        list.refresh(&names(100), MAX_ROWS);
        let nodes = render(&mut list);
        let bounds = |wanted: &str| {
            nodes
                .iter()
                .find_map(|node| match &node.draw {
                    Draw::Text { text, .. } if text == wanted => Some(node.dest),
                    _ => None,
                })
                .unwrap()
        };
        let count = bounds(&list.title());
        assert!(list.title().contains(&format!("(first {MAX_PLAYERS})")));
        let first = bounds("Player00");
        assert!(count.y + count.h <= first.y);
        if !header.is_empty() {
            let heading = bounds(header);
            assert!(heading.y + heading.h <= count.y);
        }
    }
}

/// One join shifts every later row, and each keeps its own head.
#[test]
fn moved_rows_keep_their_portraits() {
    let mut list = PlayerList::new();
    let skinned = |name: &str, shade: u8| {
        let portrait = PendingPortrait::default();
        portrait.finish(&plain_skin(64, shade));
        RosterRow {
            portrait: Some(portrait),
            ..row(name, false)
        }
    };
    let mut rows = vec![skinned("Beth", 10), skinned("Carl", 20)];
    list.refresh(&rows, MAX_ROWS);
    let portrait = |list: &PlayerList, index: usize| list.portraits[&list.heads[index]].clone();
    let before = [portrait(&list, 0), portrait(&list, 1)];
    rows.insert(0, skinned("Alex", 30));
    list.refresh(&rows, MAX_ROWS);
    for (index, kept) in before.iter().enumerate() {
        let moved = portrait(&list, index + 1);
        assert!(std::ptr::eq(moved.pixels(), kept.pixels()));
    }
    assert_ne!(portrait(&list, 0).identity(), before[0].identity());
}
