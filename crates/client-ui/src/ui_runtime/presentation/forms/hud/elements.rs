//! Where vanilla lays out the HUD elements mods may read and hide, from the painted HUD.

use json_ui::{Draw, DrawNode};
use std::sync::{Arc, Weak};
use ui::mod_hud::{ElementState, ElementStates, VanillaElement};
use ui_screens::hud_renderers::{CURSOR_RENDERER, HUNGER_RENDERER};

/// The vanilla control holding the scoreboard sidebar.
const SIDEBAR_CONTROL: &str = json_ui::vanilla::Control::ScoreboardSidebar.as_str();
/// The vanilla control holding the position line.
const POSITION_CONTROL: &str = json_ui::vanilla::Control::PlayerPosition.as_str();

/// Element states of the last painted HUD and crosshair screens.
#[derive(Default)]
pub(in crate::ui_runtime::presentation) struct HudElements {
    pub states: ElementStates,
    layout: Option<Weak<[DrawNode]>>,
    hunger_origin: Option<[f32; 2]>,
    sidebar: Option<[f32; 4]>,
    position: Option<[f32; 4]>,
}

/// What vanilla draws for the HUD screen's elements this frame, before any mod hides them.
pub(in crate::ui_runtime::presentation) struct Drawn {
    /// Whether status effect icons draw.
    pub effects: bool,
    /// Whether the scoreboard sidebar draws.
    pub sidebar: bool,
    /// Whether the position line draws.
    pub position: bool,
    /// The hunger row's cells as `[left, top, right, bottom]` from its renderer's top left,
    /// or none while vanilla draws no hunger row.
    pub hunger: Option<[f32; 4]>,
}

impl Drawn {
    /// Captures the drawn rows of `paint`; call before hiding anything.
    pub fn of(paint: &ui_screens::hud_renderers::HudPaint, sidebar: bool, position: bool) -> Self {
        Self {
            effects: !paint.effects.icons.is_empty() || !paint.java_effects.is_empty(),
            sidebar,
            position,
            hunger: cells(paint.hunger.cells(0)),
        }
    }
}

/// The `[left, top, right, bottom]` extent of `cells` from their renderer's origin.
fn cells(cells: impl Iterator<Item = ui_screens::hud_renderers::Cell>) -> Option<[f32; 4]> {
    cells.fold(None, |extent, cell| {
        let rect = [
            cell.at[0],
            cell.at[1],
            cell.at[0] + cell.size[0],
            cell.at[1] + cell.size[1],
        ];
        Some(extent.map_or(rect, |extent: [f32; 4]| {
            [
                extent[0].min(rect[0]),
                extent[1].min(rect[1]),
                extent[2].max(rect[2]),
                extent[3].max(rect[3]),
            ]
        }))
    })
}

impl HudElements {
    /// Records the HUD screen's elements: whether vanilla draws each this frame, ignoring
    /// hiding, and where in GUI units. Hunger covers the drawn row of shanks, effects the
    /// painted artwork `effects` as `[left, top, right, bottom]`, and the sidebar and position
    /// line their laid-out draws; hidden effects, sidebars and position lines have none.
    pub fn observe_hud(
        &mut self,
        layout: Option<&Arc<[DrawNode]>>,
        drawn: &Drawn,
        effects: Option<[f32; 4]>,
    ) {
        // Only layout changes move the controls. Native effects and hunger extents stay live.
        let nodes = layout.map_or(&[][..], Arc::as_ref);
        if !self
            .layout
            .as_ref()
            .zip(layout)
            .is_some_and(|(old, nodes)| std::ptr::eq(old.as_ptr(), Arc::as_ptr(nodes)))
        {
            self.hunger_origin = nodes.iter().find(
                |node| matches!(&node.draw, Draw::Custom { renderer, .. } if renderer == HUNGER_RENDERER),
            ).map(|node| [node.dest.x as f32, node.dest.y as f32]);
            self.sidebar = None;
            self.position = None;
            self.layout = layout.map(Arc::downgrade);
        }
        if drawn.sidebar && self.sidebar.is_none() {
            self.sidebar = union(nodes, |node| under(node, SIDEBAR_CONTROL));
        }
        if drawn.position && self.position.is_none() {
            self.position = union(nodes, |node| under(node, POSITION_CONTROL));
        }
        self.states[VanillaElement::StatusEffects.index()] = ElementState {
            visible: drawn.effects,
            bounds: effects.map(|extent| offset(extent, [0.; 2])),
            ..ElementState::default()
        };
        self.states[VanillaElement::Hunger.index()] = ElementState {
            visible: drawn.hunger.is_some(),
            bounds: self
                .hunger_origin
                .zip(drawn.hunger)
                .map(|(origin, extent)| offset(extent, origin)),
            ..ElementState::default()
        };
        self.states[VanillaElement::Sidebar.index()] = ElementState {
            visible: drawn.sidebar,
            bounds: self.sidebar.filter(|_| drawn.sidebar),
            ..ElementState::default()
        };
        self.states[VanillaElement::Position.index()] = ElementState {
            visible: drawn.position,
            bounds: self.position.filter(|_| drawn.position),
            ..ElementState::default()
        };
    }

    /// Records the crosshair overlay with the HUD root's GUI-unit origin removed. `artwork` is
    /// everything the overlay painted, which a pack may draw without the native cursor.
    pub fn observe_crosshair(
        &mut self,
        nodes: &[DrawNode],
        artwork: Option<[f32; 4]>,
        visible: bool,
        hud_origin: [f32; 2],
    ) {
        let from_hud = |mut bounds: [f32; 4]| {
            bounds[0] -= hud_origin[0];
            bounds[1] -= hud_origin[1];
            bounds
        };
        self.states[VanillaElement::Crosshair.index()] = ElementState {
            visible,
            bounds: union(
                nodes,
                |node| matches!(&node.draw, Draw::Custom { renderer, .. } if renderer == CURSOR_RENDERER),
            )
            .map(from_hud),
            artwork: artwork.map(from_hud),
        };
    }

    /// Records that a pack's own cursor leaves no crosshair on screen.
    pub fn cancel_crosshair(&mut self) {
        self.states[VanillaElement::Crosshair.index()].visible = false;
    }

    /// Clears what container screens and touch controls reported, which nothing else paints over
    /// once they close.
    pub fn begin_frame(&mut self) {
        self.states[VanillaElement::ItemTooltips.index()] = ElementState::default();
        self.states[VanillaElement::TouchControls.index()] = ElementState::default();
    }

    /// Clears what a hidden HUD can no longer report.
    pub fn hide_all(&mut self) {
        // The enum interface retains its last measured bounds across skipped scenes.
        let (legacy, named) = self.states.split_at_mut(VanillaElement::Health.index());
        for state in legacy {
            state.visible = false;
        }
        named.fill(ElementState::default());
    }
}

/// `extent` moved to `origin`, as `[x, y, width, height]`.
fn offset(extent: [f32; 4], origin: [f32; 2]) -> [f32; 4] {
    [
        origin[0] + extent[0],
        origin[1] + extent[1],
        extent[2] - extent[0],
        extent[3] - extent[1],
    ]
}

/// Whether `node` lies under a control named `control`.
fn under(node: &DrawNode, control: &str) -> bool {
    node.key.match_indices(control).any(|(start, _)| {
        (start == 0 || node.key.as_bytes()[start - 1] == b'/')
            && matches!(
                node.key.as_bytes().get(start + control.len()),
                None | Some(b'/' | b'[' | b'~')
            )
    })
}

/// The union `[x, y, width, height]` of matching nodes' destinations.
fn union(nodes: &[DrawNode], matches: impl Fn(&DrawNode) -> bool) -> Option<[f32; 4]> {
    let mut edges: Option<[f64; 4]> = None;
    for node in nodes.iter().filter(|node| matches(node)) {
        let rect = [
            node.dest.x,
            node.dest.y,
            node.dest.x + node.dest.w,
            node.dest.y + node.dest.h,
        ];
        edges = Some(edges.map_or(rect, |edges| {
            [
                edges[0].min(rect[0]),
                edges[1].min(rect[1]),
                edges[2].max(rect[2]),
                edges[3].max(rect[3]),
            ]
        }));
    }
    edges.map(|[left, top, right, bottom]| {
        [left, top, right - left, bottom - top].map(|value| value as f32)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A custom node drawn by `renderer` at `dest`, under the layout path `key`.
    fn node(key: &str, renderer: &str, dest: [f64; 4]) -> DrawNode {
        serde_json::from_value(serde_json::json!({
            "name":"node","key":key,
            "dest":{"x":dest[0],"y":dest[1],"w":dest[2],"h":dest[3]},
            "clip":{"x":0,"y":0,"w":1000,"h":1000},"layer":0,"alpha":1,
            "draw":{"Custom":{"renderer":renderer,"data":{}}}
        }))
        .unwrap()
    }

    #[test]
    fn elements_report_vanilla_visibility_and_the_union_of_their_draws() {
        let nodes: Arc<[DrawNode]> = Arc::from([
            node("root/hud/hunger", HUNGER_RENDERER, [100., 200., 81., 9.]),
            node("root/scoreboard_sidebar/row[1]", "x", [500., 100., 60., 9.]),
            node("root/scoreboard_sidebar/title", "x", [490., 90., 80., 10.]),
            node("root/player_position", "x", [2., 2., 100., 12.]),
            node(
                "root/player_position/player_position_text",
                "x",
                [3., 3., 90., 9.],
            ),
            node("root/number_of_days_played", "x", [2., 14., 90., 12.]),
        ]);
        let mut elements = HudElements::default();
        let drawn = Drawn {
            effects: true,
            sidebar: true,
            position: true,
            hunger: Some([-80., 0., 1., 9.]),
        };
        elements.observe_hud(Some(&nodes), &drawn, Some([300., 10., 324., 34.]));
        let state =
            |elements: &HudElements, element: VanillaElement| elements.states[element.index()];
        assert_eq!(
            state(&elements, VanillaElement::StatusEffects).bounds,
            Some([300., 10., 24., 24.])
        );
        assert!(state(&elements, VanillaElement::StatusEffects).visible);
        assert_eq!(
            state(&elements, VanillaElement::Hunger),
            ElementState {
                visible: true,
                bounds: Some([20., 200., 81., 9.]),
                ..ElementState::default()
            },
            "the drawn row of shanks extends left of the renderer's origin"
        );
        elements.observe_hud(
            Some(&nodes),
            &Drawn {
                hunger: None,
                ..drawn
            },
            None,
        );
        assert_eq!(
            state(&elements, VanillaElement::Hunger),
            ElementState::default()
        );
        assert_eq!(state(&elements, VanillaElement::StatusEffects).bounds, None);
        assert_eq!(
            state(&elements, VanillaElement::Sidebar).bounds,
            Some([490., 90., 80., 19.])
        );
        assert_eq!(
            state(&elements, VanillaElement::Position),
            ElementState {
                visible: true,
                bounds: Some([2., 2., 100., 12.]),
                ..ElementState::default()
            },
            "the line and its background, without the days-played line"
        );
        elements.observe_hud(
            Some(&Arc::from(&nodes[..3])),
            &Drawn {
                position: true,
                ..drawn
            },
            None,
        );
        assert_eq!(
            state(&elements, VanillaElement::Position),
            ElementState {
                visible: true,
                ..ElementState::default()
            },
            "a hidden line still shows natively but is laid out nowhere"
        );
        elements.observe_crosshair(
            &[node("cross", CURSOR_RENDERER, [312., 172., 16., 16.])],
            None,
            true,
            [0., 0.],
        );
        assert_eq!(
            state(&elements, VanillaElement::Crosshair).bounds,
            Some([312., 172., 16., 16.])
        );
        elements.hide_all();
        assert!(elements.states.iter().all(|state| !state.visible));
    }
}
