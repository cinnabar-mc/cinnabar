//! Complete styled labels from one atlas publication. Movement only changes placement and order.

use super::*;
use render_model::NametagLabel;
use std::ops::Range;
use ui::mod_presentation::NametagStyle;

#[derive(PartialEq)]
pub(in crate::ui_runtime::presentation) struct Appearance {
    pub(in crate::ui_runtime::presentation) style: Option<NametagStyle>,
    pub(in crate::ui_runtime::presentation) opacity: f32,
    pub(in crate::ui_runtime::presentation) local: Option<u64>,
}

#[derive(Default)]
pub(in crate::ui_runtime::presentation) struct Quads {
    appearance: Option<Appearance>,
    revision: u64,
    records: Vec<NametagRecord>,
    labels: HashMap<u64, (NametagAnchor, Range<usize>)>,
    order: Vec<(f32, usize, Range<usize>)>,
}

impl Quads {
    /// A truncated scene must readmit in distance order even when only the camera moved.
    pub(in crate::ui_runtime::presentation) fn remember(
        &mut self,
        anchors: &[NametagAnchor],
        appearance: Appearance,
        scene: &NametagScene,
    ) {
        self.appearance = None;
        self.labels.clear();
        self.records.clear();
        if anchors.len() != scene.labels.len() || anchors.is_empty() {
            return;
        }
        for anchor in anchors {
            self.labels
                .insert(anchor.runtime_id, (anchor.clone(), 0..0));
        }
        if self.labels.len() != anchors.len() {
            return;
        }
        let style = appearance.style.as_ref();
        let text = style::record_cost(style, false);
        let plate = style::record_cost(style, true);
        for label in &scene.labels {
            let id = scene.records[label.records.start].runtime_id;
            let (tag, range) = self.labels.get_mut(&id).expect("label from this frame");
            let runs = tag.lines.len()
                + usize::from(tag.cinnabar_badge.is_some())
                + tag.annotation.as_ref().map_or(0, |spans| spans.spans.len());
            let expected = plate + runs * text;
            if label.records.len() != expected {
                return;
            }
            *range = label.records.clone();
        }
        self.records.extend_from_slice(&scene.records);
        self.revision = scene.atlas_revision;
        self.appearance = Some(appearance);
    }

    /// Checks the entire visible set before allocating either of the returned scene buffers.
    pub(in crate::ui_runtime::presentation) fn place(
        &mut self,
        anchors: &[NametagAnchor],
        appearance: &Appearance,
        atlas: &mut NametagAtlas,
    ) -> Option<NametagScene> {
        if self.appearance.as_ref() != Some(appearance)
            || self.revision != atlas.revision()
            || anchors.len() != self.labels.len()
        {
            return None;
        }
        if self.arrange(anchors, appearance).is_none() {
            // A label that no longer matches leaves every other one as it was.
            for (_, index, range) in self.order.drain(..) {
                self.labels
                    .get_mut(&anchors[index].runtime_id)
                    .expect("arranged label")
                    .1 = range;
            }
            return None;
        }
        self.order.sort_unstable_by(|a, b| {
            b.0.total_cmp(&a.0)
                .then(anchors[a.1].runtime_id.cmp(&anchors[b.1].runtime_id))
        });
        let (atlas, atlas_revision) = atlas.publish();
        let mut scene = NametagScene {
            records: Vec::with_capacity(self.records.len()),
            labels: Vec::with_capacity(self.order.len()),
            atlas,
            atlas_revision,
        };
        self.write(anchors, &mut scene);
        Some(scene)
    }

    /// Moves every label's range into `order` with its depth, or stops at the first changed one.
    fn arrange(&mut self, anchors: &[NametagAnchor], appearance: &Appearance) -> Option<()> {
        self.order.clear();
        for (index, tag) in anchors.iter().enumerate() {
            let (old, range) = self.labels.get_mut(&tag.runtime_id)?;
            if range.start == range.end
                || (!Arc::ptr_eq(&old.lines, &tag.lines) && old.lines != tag.lines)
                || old.annotation != tag.annotation
                || old.cinnabar_badge != tag.cinnabar_badge
                || old.sparkle != tag.sparkle
                // Tilted depth-tested shadows have a different draw order and depth mask.
                || (appearance.style.as_ref().is_some_and(|style| style.shadow)
                    && self.records[range.start].tilted_depth() != (tag.depth_tested && tag.facing != 0))
                || old.sneaking != tag.sneaking
                || old.text_alpha != tag.text_alpha
            {
                return None;
            }
            let depth = tag.view_depth + tag.camera_forward_y * self.records[range.start].line_lift;
            // Taking the range rejects duplicate identities.
            self.order.push((depth, index, std::mem::take(range)));
        }
        Some(())
    }

    /// Copies local quads in current painter order, retaining the exact high and low anchor parts.
    fn write(&mut self, anchors: &[NametagAnchor], scene: &mut NametagScene) {
        for (_, index, range) in self.order.drain(..) {
            let tag = &anchors[index];
            let first = scene.records.len();
            scene.records.extend(
                self.records[range.clone()]
                    .iter()
                    .map(|record| NametagRecord {
                        anchor: tag.position.to_array(),
                        anchor_remainder: tag.position_remainder.to_array(),
                        anchor_motion: tag.anchor_motion,
                        depth_tested: u32::from(tag.depth_tested),
                        facing: tag.facing,
                        ..*record
                    }),
            );
            scene.labels.push(NametagLabel {
                records: first..scene.records.len(),
                view_depth: tag.view_depth,
            });
            self.labels
                .get_mut(&tag.runtime_id)
                .expect("placed label")
                .1 = range;
        }
    }
}

#[cfg(test)]
mod tests;
