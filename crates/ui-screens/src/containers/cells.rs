//! The cells a drawn container screen lets a pointer press, found by inverting
//! [`ScreenLayout::hit`] over the frame's regions.

use json_ui::{HitKind, HitRegion, hit_test};
use ui_engine::frame::EngineFrame;

use super::ScreenLayout;
use crate::container_actions::{InventoryCellHit, Widget};
use crate::container_kinds::Cell;

impl ScreenLayout {
    /// Every inventory cell this layout drew in `frame`, once each, with a point where a
    /// pointer press reaches it (virtual px equal GUI px). It inverts [`Self::hit`] over the
    /// item-cell regions, so a caller that names a cell takes the same path as a pointer press.
    ///
    /// For each cell region, only the controls drawn above it can take a press away from it.
    /// A sweep over their boxes finds the exposed point nearest the region's centre, so a cell
    /// shown through even a thin strip is found, in time bounded by the controls that overlap
    /// it rather than by the whole screen.
    pub fn cells(self, frame: &EngineFrame) -> Vec<(InventoryCellHit, [f32; 2])> {
        let mut cells = Vec::new();
        let regions = &frame.hits;
        let boxes: Vec<_> = regions.iter().map(drawn_box).collect();
        for (index, region) in regions.iter().enumerate() {
            if !region.enabled || region.collection.is_none() || region.collection_index.is_none() {
                continue;
            }
            let Some(hit) = self.region_hit(region) else {
                continue;
            };
            if !cells.iter().any(|(known, _)| *known == hit)
                && let Some(bounds) = boxes[index]
                && let Some(point) = press_point(regions, &boxes, index, bounds)
            {
                cells.push((hit, point));
            }
        }
        cells
    }

    /// Reachable item slots in draw order, once each, with their collection row, clipped GUI
    /// edges and a point a press reaches them at. A slot with controls inside it has its outer
    /// box. A disabled crafter slot is the button drawn in its place, not the edge of the cell
    /// that shows from under it.
    pub fn cell_boxes(
        self,
        frame: &EngineFrame,
    ) -> impl Iterator<Item = (&str, usize, [f64; 4], [f64; 2])> {
        let disabled: Vec<_> = frame
            .hits
            .iter()
            .filter_map(|region| self.disabled_slot(region))
            .collect();
        let regions = &frame.hits;
        let boxes: Vec<_> = regions.iter().map(drawn_box).collect();
        let slots: Vec<_> = regions
            .iter()
            .enumerate()
            .filter_map(|(index, region)| {
                let bounds = boxes[index].filter(|_| region.enabled)?;
                let hit = self.region_hit(region)?;
                let row = self.disabled_slot(region).or_else(|| {
                    let row = (region.collection.as_deref()?, region.collection_index?);
                    (hit.is_item_cell() && !disabled.contains(&row)).then_some(row)
                })?;
                // Every trade offer has the same collection rows, so the hit tells its slots apart.
                Some((index, (hit, row), bounds))
            })
            .collect();
        let mut listed = Vec::new();
        (0..slots.len()).filter_map(move |position| {
            let (index, slot, bounds) = slots[position];
            if listed.contains(&slot) {
                return None;
            }
            let press = press_point(regions, &boxes, index, bounds)
                .or_else(|| {
                    // A later region for this slot can take the press inside the outer box.
                    slots[position + 1..]
                        .iter()
                        .find_map(|&(other, key, child)| {
                            if key != slot || !overlaps(child, bounds) {
                                return None;
                            }
                            let shared = [
                                child[0].max(bounds[0]),
                                child[1].max(bounds[1]),
                                child[2].min(bounds[2]),
                                child[3].min(bounds[3]),
                            ];
                            press_point(regions, &boxes, other, shared)
                        })
                })?
                .map(f64::from);
            // Paint order decides the press target. Document order visits the slot before
            // its children, even when a pack puts the icon on a lower layer than the button.
            let (_, _, outer) = slots
                .iter()
                .filter(|&&(_, key, [left, top, right, bottom])| {
                    key == slot
                        && (left..right).contains(&press[0])
                        && (top..bottom).contains(&press[1])
                })
                .min_by_key(|&&(other, _, _)| regions[other].order)?;
            listed.push(slot);
            let (_, (collection, row)) = slot;
            Some((collection, row, *outer, press))
        })
    }

    /// The collection row of the crafter slot that `region`, its disabled button, stands in for.
    fn disabled_slot(self, region: &HitRegion) -> Option<(&'static str, usize)> {
        let Self::Station(kind) = self else {
            return None;
        };
        let InventoryCellHit::Widget(Widget::CrafterSlot(slot)) = self.region_hit(region)? else {
            return None;
        };
        let slot = Cell::Storage(slot.into());
        kind.collections.iter().find_map(|(collection, cells)| {
            Some((*collection, cells.iter().position(|cell| *cell == slot)?))
        })
    }
}

/// An exposed point in `bounds` where the frame routes a press to `regions[index]`.
fn press_point(
    regions: &[HitRegion],
    boxes: &[Option<[f64; 4]>],
    index: usize,
    bounds: [f64; 4],
) -> Option<[f32; 2]> {
    // `press_region` takes the last region in draw order that is not a bare panel.
    let covers: Vec<_> = regions
        .iter()
        .zip(boxes)
        .skip(index + 1)
        .filter(|(other, _)| other.kind != HitKind::Panel || other.pressed.is_some())
        .filter_map(|(_, other)| *other)
        .filter(|other| overlaps(*other, bounds))
        .collect();
    exposed_points(bounds, &covers)
        .into_iter()
        .find_map(|point| {
            #[allow(clippy::cast_possible_truncation, reason = "GUI coordinates are small")]
            let gui = [point[0] as f32, point[1] as f32];
            let [x, y] = gui.map(f64::from);
            if !(bounds[0]..bounds[2]).contains(&x) || !(bounds[1]..bounds[3]).contains(&y) {
                return None;
            }
            let top = hit_test(regions, [x, y])?;
            std::ptr::eq(top, &regions[index]).then_some(gui)
        })
}

/// Points of `bounds` that none of `covers` contains, nearest the centre first: for each
/// vertical strip between cover edges, the free point of each vertical gap nearest the centre.
/// Every exposed part of `bounds` contains one of them.
fn exposed_points(bounds: [f64; 4], covers: &[[f64; 4]]) -> Vec<[f64; 2]> {
    let [left, top, right, bottom] = bounds;
    let centre = [(left + right) / 2.0, (top + bottom) / 2.0];
    let mut edges = vec![left, right];
    edges.extend(
        covers
            .iter()
            .flat_map(|cover| [cover[0], cover[2]])
            .filter(|edge| *edge > left && *edge < right),
    );
    edges.sort_by(f64::total_cmp);
    edges.dedup();
    let mut points = Vec::new();
    for strip in edges.windows(2) {
        let x = if (strip[0]..strip[1]).contains(&centre[0]) {
            centre[0]
        } else {
            (strip[0] + strip[1]) / 2.0
        };
        let mut spans: Vec<[f64; 2]> = covers
            .iter()
            .filter(|cover| cover[0] <= x && x < cover[2])
            .map(|cover| [cover[1].max(top), cover[3].min(bottom)])
            .filter(|span| span[1] > span[0])
            .collect();
        spans.sort_by(|a, b| a[0].total_cmp(&b[0]));
        let mut free = top;
        let mut gaps = Vec::new();
        for span in spans {
            if span[0] > free {
                gaps.push([free, span[0]]);
            }
            free = free.max(span[1]);
        }
        if bottom > free {
            gaps.push([free, bottom]);
        }
        points.extend(gaps.into_iter().map(|[low, high]| {
            let y = if (low..high).contains(&centre[1]) {
                centre[1]
            } else {
                (low + high) / 2.0
            };
            [x, y]
        }));
    }
    let distance =
        |point: &[f64; 2]| (point[0] - centre[0]).powi(2) + (point[1] - centre[1]).powi(2);
    points.sort_by(|a, b| distance(a).total_cmp(&distance(b)));
    points
}

/// Whether two `[left, top, right, bottom]` boxes share any area.
fn overlaps(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

/// Where a region is drawn and can be pressed, as `[left, top, right, bottom]`: its rect
/// (through its paint transform's bounding box) within its clip; `None` when empty.
fn drawn_box(region: &HitRegion) -> Option<[f64; 4]> {
    let rect = &region.rect;
    let corners = [
        [rect.x, rect.y],
        [rect.x + rect.w, rect.y],
        [rect.x, rect.y + rect.h],
        [rect.x + rect.w, rect.y + rect.h],
    ]
    .map(|corner| {
        region
            .transform
            .map_or(corner, |transform| transform.apply(corner))
    });
    let fold = |pick: fn(f64, f64) -> f64, axis: usize| {
        corners
            .iter()
            .map(|corner| corner[axis])
            .reduce(pick)
            .unwrap_or_default()
    };
    let clip = &region.clip;
    let left = fold(f64::min, 0).max(clip.x);
    let top = fold(f64::min, 1).max(clip.y);
    let right = fold(f64::max, 0).min(clip.x + clip.w);
    let bottom = fold(f64::max, 1).min(clip.y + clip.h);
    (right > left && bottom > top).then_some([left, top, right, bottom])
}
