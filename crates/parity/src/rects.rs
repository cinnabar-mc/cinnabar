//! Compare opaque, per-control overlays with exported JSON-UI draws in pixel coordinates.

use std::collections::BTreeMap;

use anyhow::{Result, ensure};
use json_ui::{DrawNode, RectOut};

use crate::{
    probes::Frame,
    scenario::{RectRule, validate_images},
};

impl Frame<'_> {
    /// Returns visible [x, y, width, height] bounds keyed by the control's layout key.
    pub fn decode_rects(&self, rules: &[RectRule]) -> Result<BTreeMap<String, [u32; 4]>> {
        ensure!(!rules.is_empty(), "no rectangle probes");
        validate_images(rules, &[], self.size)?;
        let [width, height] = self.size;
        let mut bounds = rules
            .iter()
            .map(|rule| (rule.color, [width, height, 0, 0]))
            .collect::<BTreeMap<_, _>>();
        for (index, pixel) in self.pixels.iter().enumerate() {
            if let Some(edges) = bounds.get_mut(pixel) {
                let x = (index % width as usize) as u32;
                let y = (index / width as usize) as u32;
                edges[0] = edges[0].min(x);
                edges[1] = edges[1].min(y);
                edges[2] = edges[2].max(x + 1);
                edges[3] = y + 1;
            }
        }
        let mut result = BTreeMap::new();
        for rule in rules {
            let [x, y, right, bottom] = bounds[&rule.color];
            ensure!(
                right > 0,
                "missing overlay {} color {:?}",
                rule.key,
                rule.color
            );
            result.insert(rule.key.clone(), [x, y, right - x, bottom - y]);
        }
        Ok(result)
    }

    /// Checks one draw per probe, including metadata the visible overlay cannot encode.
    pub fn compare_rects(
        &self,
        rules: &[RectRule],
        nodes: &[DrawNode],
    ) -> Result<BTreeMap<String, [u32; 4]>> {
        let bounds = self.decode_rects(rules)?;
        let [width, height] = self.size.map(f64::from);
        let viewport = [0.0, 0.0, width, height];
        for rule in rules {
            let key = &rule.key;
            let mut matches = nodes.iter().filter(|node| node.key == *key);
            let node = matches
                .next()
                .ok_or_else(|| anyhow::anyhow!("missing control {key}"))?;
            ensure!(matches.next().is_none(), "ambiguous control {key}");
            let dest = xywh(node.dest);
            let clip = xywh(node.clip);
            let observed = bounds[key].map(f64::from);
            rule.compare("dest", rule.dest.unwrap_or(observed), dest)?;
            rule.compare("clip", rule.clip.unwrap_or(viewport), clip)?;
            ensure!(
                node.layer == rule.layer,
                "{key} layer: expected {}, observed {}",
                rule.layer,
                node.layer
            );
            ensure!(
                node.alpha == rule.alpha,
                "{key} alpha: expected {}, observed {}",
                rule.alpha,
                node.alpha
            );
            let visible = intersection(intersection(dest, clip), viewport);
            ensure!(visible[2] > 0.0 && visible[3] > 0.0, "empty control {key}");
            rule.compare("visible", observed, visible)?;
        }
        Ok(bounds)
    }
}

impl RectRule {
    /// Tolerance applies to each spatial component only.
    fn compare(&self, field: &str, expected: [f64; 4], actual: [f64; 4]) -> Result<()> {
        ensure!(
            expected
                .iter()
                .zip(actual)
                .all(|(a, b)| (a - b).abs() <= f64::from(self.tolerance_px)),
            "{} {field}: expected {expected:?}, observed {actual:?}, tolerance {}px",
            self.key,
            self.tolerance_px
        );
        Ok(())
    }
}

/// Keeps fractional layout coordinates intact.
fn xywh(rect: RectOut) -> [f64; 4] {
    [rect.x, rect.y, rect.w, rect.h]
}

/// A nonpositive extent denotes an empty intersection.
fn intersection([x, y, w, h]: [f64; 4], [cx, cy, cw, ch]: [f64; 4]) -> [f64; 4] {
    let left = x.max(cx);
    let top = y.max(cy);
    [
        left,
        top,
        (x + w).min(cx + cw) - left,
        (y + h).min(cy + ch) - top,
    ]
}
