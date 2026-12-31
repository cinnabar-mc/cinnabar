//! The tooltip of a hovered bundle: the pack's own `gameplay.bundle_tooltip`, laid out apart from
//! the screen under it so that hovering relays out neither. See
//! docs/reference/inventory-hover-tooltip.md for the vanilla rules.

use std::collections::BTreeMap;

use inventory::inventory_ledger::BundleGrid;
use json_ui::{
    AnimationRecord, DataSource, DrawNode, RectOut, Scalar, ViewState, vanilla::Reference,
};
use protocol::NetworkItemStack;
use ui::IconRef;
use ui_engine::engine::{FormEngine, screen::PaintFrame};

use super::{Cells, ContainerFrame, ScreenCache, pack_fallback::FailedScreens};

/// The screen definition the tooltip draws.
pub const TOOLTIP: &str = Reference::GameplayBundleTooltip.as_str();
/// Prefixes the layout keys of the tooltip's nodes, which the screen under it may share.
const ROOT: &str = "bundle_tooltip:";

/// One filled cell of the tooltip's grid.
#[derive(Clone, Debug, PartialEq)]
pub struct BundleCell {
    pub index: usize,
    pub stack: NetworkItemStack,
    pub icon: Option<IconRef>,
    pub durability: Option<f32>,
}

/// What the tooltip of the hovered bundle shows.
#[derive(Clone, Debug, PartialEq)]
pub struct BundleTooltip {
    pub name: String,
    pub grid: BundleGrid,
    pub cells: Vec<BundleCell>,
    /// The cell the wheel selected.
    pub selected: Option<usize>,
    /// Text in the box above the tooltip, such as the selected stack's name; none when empty.
    pub caption: String,
    /// The weight the bundle holds and the most it can hold.
    pub fill: (u32, u32),
    pub empty_description: String,
}

impl BundleTooltip {
    /// The bindings vanilla's container controller answers for the tooltip.
    fn data(&self, cells: &mut Cells<'_>) -> DataSource {
        let BundleGrid {
            columns,
            rows,
            hidden,
        } = self.grid;
        let (held, limit) = self.fill;
        let mut data = DataSource::new();
        data.set_strict(true);
        for (name, value) in [
            ("#show_bundle_tooltip_hover", true),
            ("#bundle_has_selected_item", !self.caption.is_empty()),
            ("#is_selected_bundle_empty", held == 0),
            ("#is_selected_bundle_full", held > 0 && held >= limit),
        ] {
            data.set_global(name, Scalar::Bool(value));
        }
        // Names arrive localized; looking them up again would break their formatting.
        for (name, text) in [
            ("#bundle_name", &self.name),
            ("#selected_bundle_item_text", &self.caption),
            ("#bundle_empty_description", &self.empty_description),
        ] {
            data.set_global(name, Scalar::LiteralText(text.clone()));
        }
        let more = if hidden > 0 {
            format!("+{hidden}")
        } else {
            String::new()
        };
        data.set_global("#more_hidden_items_text", Scalar::Text(more));
        // The bar clips away the share of the bundle that is still free.
        let free = 1.0 - f64::from(held.min(limit)) / f64::from(limit.max(1));
        data.set_global("#bundle_weight_bar_ratio", Scalar::Num(free));
        data.set_grid_dimensions(
            "#bundle_tooltip_grid_dimensions",
            [columns as u32, rows as u32],
        );
        let count = columns * rows;
        let mut filled = self.cells.iter().peekable();
        let items = (0..count)
            .map(|index| {
                let cell = filled.next_if(|cell| cell.index == index);
                cells
                    .cell(
                        cell.map(|cell| &cell.stack),
                        cell.and_then(|cell| cell.icon),
                        cell.and_then(|cell| cell.durability),
                    )
                    .with("#show_bundle_item_slot", Scalar::Bool(cell.is_some()))
                    .with(
                        "#is_selected_bundle_item_slot",
                        Scalar::Bool(self.selected == Some(index)),
                    )
                    .with(
                        "#is_hidden_items_label",
                        Scalar::Bool(hidden > 0 && index + 1 == count),
                    )
            })
            .collect();
        data.set_collection("bundle_items", items);
        data
    }

    /// The tooltip's nodes with its corner at `pointer`, above the screen, its size and offset
    /// animations sampled on `clocks`, and what that sampled. Icons they name append to `icons`.
    pub(super) fn nodes(
        &self,
        (cache, failed): (&mut Option<ScreenCache>, &mut FailedScreens),
        engine: &FormEngine,
        (items, facts): (&ContainerFrame<'_>, &inventory::SessionItemFacts),
        icons: &mut Vec<IconRef>,
        pointer: [f32; 2],
        (frame, clocks): (&mut PaintFrame<'_>, &BTreeMap<String, f64>),
    ) -> (Vec<DrawNode>, AnimationRecord) {
        let data = self.data(&mut Cells {
            names: items.item_names,
            facts,
            icons,
        });
        let view = ViewState::default();
        let (text, now) = ((frame.metrics.scale.get(), frame.language), frame.now);
        while !failed.exhausted(engine, TOOLTIP) {
            let catalog = failed.catalog(engine, TOOLTIP);
            let render = engine.layout_only(frame, |env, root| {
                ScreenCache::render(
                    cache,
                    catalog,
                    engine.base_catalog(),
                    TOOLTIP,
                    engine.context(),
                    &data,
                    &view,
                    root,
                    env,
                    text,
                )?;
                let animator = &mut engine.animator();
                cache.as_mut()?.animate(env, animator, now, Some(clocks))
            });
            match render {
                Some(render) => {
                    // The screen's own layout starts another recording.
                    let mut animator = engine.animator();
                    animator.record();
                    let animation = animator.finish_record();
                    return (at_pointer(&render, &view, pointer), animation);
                }
                None => failed.record(engine, TOOLTIP, None),
            }
        }
        Default::default()
    }
}

/// Whether `node` belongs to the tooltip.
pub(super) fn owns(node: &DrawNode) -> bool {
    node.key.starts_with(ROOT)
}

/// `render`'s nodes moved so the root's corner meets `pointer`, then back inside the screen where
/// they would leave it.
fn at_pointer(render: &json_ui::FormRender, view: &ViewState, pointer: [f32; 2]) -> Vec<DrawNode> {
    let [x, y, width, height] = render.report.root_rect;
    let viewport = render.report.viewport;
    let mut nodes: Vec<_> = render
        .nodes
        .iter()
        .filter(|node| node.shown(view))
        .cloned()
        .collect();
    let shift =
        |[origin, extent]: [f64; 2], pointer: f32, size: f64, span: fn(&RectOut) -> (f64, f64)| {
            let ends = nodes.iter().map(|node| span(&node.dest));
            let (low, high) = ends
                .fold((origin, origin + extent), |(low, high), (start, length)| {
                    (low.min(start), high.max(start + length))
                });
            // Whole pixels keep the pieces of the box together while the pointer moves.
            let moved = f64::from(pointer).floor() - origin.floor();
            moved.min(size - high).max(-low)
        };
    let dx = shift([x, width], pointer[0], viewport[0], |rect| (rect.x, rect.w));
    let dy = shift([y, height], pointer[1], viewport[1], |rect| {
        (rect.y, rect.h)
    });
    for node in &mut nodes {
        node.key.insert_str(0, ROOT);
        // Filtered above; the screen's own interaction state must not judge them again.
        node.gates.clear();
        // A clip as large as the screen is the screen's own and stays put.
        let screen = node.clip.w >= viewport[0] && node.clip.h >= viewport[1];
        let clip = (!screen).then_some(&mut node.clip);
        for rect in [Some(&mut node.dest), clip].into_iter().flatten() {
            rect.x += dx;
            rect.y += dy;
        }
    }
    nodes
}
