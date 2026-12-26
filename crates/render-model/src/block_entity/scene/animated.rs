//! Re-emits only the clock-driven models of a scene whose settled geometry has not changed.

use std::{ops::Range, sync::Arc};

use super::{
    BlockEntityFrame, BlockEntitySubmission, BlockEntityVertex, CrackInstance, LayerBuffers,
    MeshBuilder,
    cache::{CachedSubmission, LAYER_COUNT, vertex_counts},
};

/// Where one clock-driven submission's vertices sit in every draw layer.
#[derive(Debug)]
struct AnimatedSpan {
    submission: usize,
    layers: [Range<usize>; LAYER_COUNT],
}

/// The same allocation identifies all frames with identical settled vertices and span offsets.
#[derive(Debug)]
pub struct AnimatedRanges {
    pub solid: Vec<Range<usize>>,
    pub decal: Vec<Range<usize>>,
    pub overlay: Vec<Range<usize>>,
    pub portal: Vec<Range<usize>>,
    pub additive: Vec<Range<usize>>,
}

/// What the last full rebuild laid out besides its static submissions, whose fragments keep
/// their own inputs.
#[derive(Debug, Default)]
pub(super) struct RebuiltLayout {
    cracks: Vec<CrackInstance>,
    animated: Vec<AnimatedSpan>,
}

impl RebuiltLayout {
    /// Forgets the previous rebuild's spans and starts recording one that draws `cracks`.
    pub(super) fn restart(&mut self, cracks: &[CrackInstance]) {
        self.cracks.clear();
        self.cracks.extend_from_slice(cracks);
        self.animated.clear();
    }

    /// Records that the submission at index `submission` drew everything past `start`.
    pub(super) fn record_animated(
        &mut self,
        submission: usize,
        start: [usize; LAYER_COUNT],
        builder: &MeshBuilder,
    ) {
        let end = vertex_counts(builder);
        self.animated.push(AnimatedSpan {
            submission,
            layers: std::array::from_fn(|layer| start[layer]..end[layer]),
        });
    }

    /// Whether nothing in the layout follows the scene clock.
    pub(super) fn is_static(&self) -> bool {
        self.animated.is_empty()
    }

    /// One shared version per rebuild. Selection still owns the tail of the crack buffer.
    pub(super) fn ranges(&self) -> Option<Arc<AnimatedRanges>> {
        if self.is_static() {
            return None;
        }
        let ranges = |layer: usize| {
            self.animated
                .iter()
                .map(|span| span.layers[layer].clone())
                .filter(|range| !range.is_empty())
                .collect()
        };
        Some(Arc::new(AnimatedRanges {
            solid: ranges(0),
            overlay: ranges(1),
            portal: ranges(3),
            additive: ranges(4),
            decal: ranges(5),
        }))
    }

    /// Whether these inputs repeat the rebuild's cracks and `fragments` in order, with
    /// clock-driven submissions, whatever they now show, at the same indices.
    pub(super) fn matches(
        &self,
        cracks: &[CrackInstance],
        submissions: &[BlockEntitySubmission],
        fragments: &[Option<Box<CachedSubmission>>],
    ) -> bool {
        if self.cracks != cracks || submissions.len() != fragments.len() + self.animated.len() {
            return false;
        }
        let settled = |range: Range<usize>, animated_before: usize| {
            submissions[range.clone()]
                .iter()
                .zip(&fragments[range.start - animated_before..])
                .all(|(submission, fragment)| {
                    fragment
                        .as_ref()
                        .is_some_and(|fragment| fragment.submission == *submission)
                })
        };
        let mut start = 0;
        self.animated
            .iter()
            .enumerate()
            .all(|(animated_before, span)| {
                let range = start..span.submission;
                start = span.submission + 1;
                submissions[span.submission].kind.is_clock_driven()
                    && settled(range, animated_before)
            })
            && settled(start..submissions.len(), self.animated.len())
    }

    /// Emits the clock-driven submissions back to back into the emptied `builder`. False when
    /// one no longer fills exactly its span, so everything after it would move.
    pub(super) fn emit_animated(
        &self,
        builder: &mut MeshBuilder,
        submissions: &[BlockEntitySubmission],
        mut emit: impl FnMut(&mut MeshBuilder, &BlockEntitySubmission),
    ) -> bool {
        self.animated.iter().all(|span| {
            let submission = &submissions[span.submission];
            let start = vertex_counts(builder);
            submission
                .light
                .apply(builder, submission.kind.culls_back_faces());
            emit(builder, submission);
            let end = vertex_counts(builder);
            (0..end.len()).all(|layer| end[layer] - start[layer] == span.layers[layer].len())
        }) && builder.rejected_quads == 0
    }

    /// Writes the vertices of [`Self::emit_animated`] over their spans in `frame`. A layer whose
    /// bytes stay the same keeps its allocation.
    pub(super) fn publish(
        &self,
        frame: &mut BlockEntityFrame,
        builder: &MeshBuilder,
        buffers: &mut LayerBuffers,
    ) {
        for (layer, (published, emitted)) in [
            (&mut frame.solid, &builder.solid),
            (&mut frame.overlay, &builder.overlay),
            (&mut frame.crack, &builder.crack),
            (&mut frame.portal, &builder.portal),
            (&mut frame.additive, &builder.additive),
            (&mut frame.decal, &builder.decal),
        ]
        .into_iter()
        .enumerate()
        {
            let unchanged = self
                .spans(layer, emitted)
                .all(|(span, vertices)| bytes(&published[span]) == bytes(vertices));
            if !unchanged {
                *published = buffers.publish_with(published, |array| {
                    for (span, vertices) in self.spans(layer, emitted) {
                        array[span].copy_from_slice(vertices);
                    }
                });
            }
        }
    }

    /// Pairs each clock-driven span of `layer` with its share of the `emitted` vertices.
    fn spans<'a>(
        &'a self,
        layer: usize,
        mut emitted: &'a [BlockEntityVertex],
    ) -> impl Iterator<Item = (Range<usize>, &'a [BlockEntityVertex])> {
        self.animated.iter().map(move |animated| {
            let span = animated.layers[layer].clone();
            let (vertices, rest) = emitted.split_at(span.len());
            emitted = rest;
            (span, vertices)
        })
    }
}

/// The exact bits of `vertices`, so signed zeros and NaN payloads count as changes.
fn bytes(vertices: &[BlockEntityVertex]) -> &[u8] {
    bytemuck::cast_slice(vertices)
}
