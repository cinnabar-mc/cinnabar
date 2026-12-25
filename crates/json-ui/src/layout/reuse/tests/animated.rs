//! Layouts over animated lengths must match a fresh layout with those lengths authored.

use super::*;
use crate::expr::parse_length;
use crate::layout::Lengths;

/// The authored text of a control's animated size and offset.
#[derive(Clone, Copy, Debug, Default)]
struct Rules {
    size: Option<[&'static str; 2]>,
    offset: Option<[&'static str; 2]>,
}

impl Rules {
    fn lengths(self) -> Lengths {
        Lengths {
            size: self.size.map(|pair| pair.map(parse_length)),
            offset: self.offset.map(|pair| pair.map(parse_length)),
        }
    }

    fn author(self, control: &mut ResolvedControl) {
        for (key, pair) in [("size", self.size), ("offset", self.offset)] {
            if let Some(pair) = pair {
                control.properties.insert(key.into(), json!(pair));
            }
        }
    }
}

const LENGTHS: [&str; 9] = [
    "0px",
    "12.5px",
    "33.3px",
    "150px",
    "40%",
    "50% + 7.25px",
    "100%c",
    "100%cm",
    "100%sm",
];
const OFFSETS: [&str; 5] = ["0px", "-7.5px", "25%", "50%x", "100%c - 3px"];

fn path_of(root: &ResolvedControl, name: &str) -> Option<Vec<usize>> {
    if root.name == name {
        return Some(Vec::new());
    }
    root.children.iter().enumerate().find_map(|(index, child)| {
        let mut path = path_of(child, name)?;
        path.insert(0, index);
        Some(path)
    })
}

fn at<'a>(root: &'a mut ResolvedControl, path: &[usize]) -> &'a mut ResolvedControl {
    path.iter()
        .fold(root, |control, &index| &mut control.children[index])
}

/// Children whose sizes depend on each other: packed, shared, summed, inherited and gridded.
fn dependent() -> ResolvedControl {
    let panel = |name: &str, properties: Value| {
        let text = node("text", "label", json!({"text": name}), vec![]);
        node(name, "panel", properties, vec![text])
    };
    let stack = node(
        "stack",
        "stack_panel",
        anchored(json!({"size": ["50%", "100%c"]})),
        vec![
            panel("first", json!({"size": [20, 10]})),
            panel("second", json!({"size": ["100%", 12], "min_size": [10, 5]})),
            button("third", "press"),
        ],
    );
    let sums = node(
        "sums",
        "panel",
        json!({"size": ["100%c", "100%cm + 4px"], "clips_children": true, "clip_offset": [2, 1]}),
        vec![
            panel("wide", json!({"size": [30, 20]})),
            panel("match", json!({"size": ["100%sm", "100%sm"]})),
        ],
    );
    let shares = node(
        "shares",
        "stack_panel",
        json!({"size": [150, 20], "orientation": "horizontal", "anchor_from": "bottom_right",
            "anchor_to": "bottom_right"}),
        vec![
            panel("left", json!({"size": [30, "100%"]})),
            panel("rest", json!({"size": ["fill", "100%"]})),
            panel("right", json!({"size": ["10%", 8], "max_size": [40, 40]})),
        ],
    );
    let inherits = node(
        "inherits",
        "panel",
        anchored(json!({"size": [90, 60], "offset": [5, "60%"]})),
        vec![
            panel("leads", json!({"size": [25, 15]})),
            panel(
                "follows",
                json!({"size": [10, 10], "inherit_max_sibling_width": true}),
            ),
        ],
    );
    let cells = (0..4)
        .map(|index| {
            panel(
                &format!("cell{index}"),
                json!({"grid_position": [index % 2, index / 2]}),
            )
        })
        .collect();
    let grid = node(
        "grid",
        "grid",
        json!({"size": [80, 40], "grid_dimensions": [2, 2], "anchor_from": "top_right",
            "anchor_to": "top_right"}),
        cells,
    );
    node(
        "root",
        "panel",
        json!({"size": [200, 200]}),
        vec![stack, sums, shares, inherits, grid],
    )
}

/// Animates `names` in `tree` at random, scrolling as it goes and moving the root between two
/// addresses, and compares every layout with a fresh one of the authored equivalent.
fn animate_at_random(tree: &ResolvedControl, names: &[&str], seed: u64, gated: bool) {
    let env = LayoutEnv {
        text: &Fixed,
        textures: &Fixed,
    };
    let paths: Vec<_> = names
        .iter()
        .map(|name| path_of(tree, name).unwrap())
        .collect();
    let mut stream = Stream(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let mut slots = [Some(tree.clone()), None];
    let mut held = 0;
    let mut cache = MeasureCache::default();
    cache.drive(
        slots[held].as_ref().unwrap(),
        paths.iter().map(Vec::as_slice),
    );
    let mut rules = vec![Rules::default(); names.len()];
    let mut scroll = Scroll::default();
    for step in 0..40 {
        let mut changed = Vec::new();
        for _ in 0..stream.below(3) {
            let index = stream.below(names.len());
            let mut pair = |options: &[&'static str]| {
                (stream.below(4) != 0).then(|| [stream.pick(options), stream.pick(options)])
            };
            rules[index] = Rules {
                size: pair(&LENGTHS),
                offset: pair(&OFFSETS),
            };
            changed.push(index);
        }
        if stream.below(3) == 0 {
            scroll.offset = stream.pick(&[0.0, 17.5, 45.0, 300.0]);
        }
        let current = slots[held].as_ref().unwrap();
        if changed.is_empty() {
            cache.show_scroll_bars();
        } else {
            let changed = changed
                .iter()
                .map(|&index| (paths[index].as_slice(), rules[index].lengths()));
            cache.animate(current, changed);
        }
        if stream.below(2) == 0 {
            let moved = slots[held].take();
            held = 1 - held;
            slots[held] = moved;
        }
        let state = scroll.state();
        let (output, report) = super::super::super::layout_reusing(
            slots[held].as_ref().unwrap(),
            [200.0, 200.0],
            &env,
            &state,
            &mut cache,
            gated,
        );
        let mut authored = tree.clone();
        for (path, rules) in paths.iter().zip(&rules) {
            rules.author(at(&mut authored, path));
        }
        let (nodes, hits, fresh) = placed_everywhere(&authored, &state, gated);
        let context = format!("seed {seed}, step {step}, gated {gated}: {rules:?} {scroll:?}");
        assert_eq!(*output.nodes, *nodes, "{context}: draws");
        assert_eq!(*output.hits, *hits, "{context}: hit regions");
        assert_eq!(report, fresh, "{context}: report");
    }
}

#[test]
fn animated_lengths_match_authored_ones_across_dependent_sizes() {
    let names = [
        "root", "stack", "first", "second", "sums", "wide", "match", "shares", "left", "rest",
        "inherits", "leads", "grid", "cell0", "cell3",
    ];
    for seed in 1..=24 {
        for gated in [false, true] {
            animate_at_random(&dependent(), &names, seed, gated);
        }
    }
}

// Content that shrinks to fit hides its bar panel, which takes no space until it grows again.
#[test]
fn animated_lengths_match_authored_ones_inside_a_scroll_view() {
    let names = [
        "root", "title", "menu", "view", "viewport", "content", "row0", "row2", "bars", "track",
    ];
    for (rows, rail) in [(3, true), (12, false)] {
        let tree = screen(&Shape {
            rows,
            rail,
            ..Shape::default()
        });
        for seed in 1..=8 {
            for gated in [false, true] {
                animate_at_random(&tree, &names, seed, gated);
            }
        }
    }
}

#[test]
fn a_tree_without_animation_keeps_no_animation_bookkeeping() {
    let env = LayoutEnv {
        text: &Fixed,
        textures: &Fixed,
    };
    let mut cache = MeasureCache::default();
    let mut tree = screen(&Shape::default());
    for changed in [None, Some(1), Some(2)] {
        let next = screen(&Shape {
            changed,
            ..Shape::default()
        });
        cache.update_tree(&mut tree, next);
        let state = ViewState::default();
        super::super::super::layout_reusing(&tree, [200.0, 200.0], &env, &state, &mut cache, true);
        assert_eq!(cache.animated_entries(), 0);
    }
}
