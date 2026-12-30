//! Applies size and offset animations to layout wherever ordinary placement owns that length.
//! The rest stay with paint, on the same component and clock.

use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use super::runtime::{LayoutSample, LayoutSamples};
use super::{AnimNode, Animator, ControlAnims, GRAPH_KEY, Motion};
use crate::expr::{Length, length_from_value};
use crate::layout::Lengths;
use crate::{
    FormRender, LaidOut, LayoutEnv, MeasureCache, ResolvedControl, TextureSource, ViewState,
};

#[cfg(test)]
mod tests;

struct Program {
    path: Vec<usize>,
    gates: Vec<crate::emit::StateGate>,
    track: Track,
}

/// One control's animated lengths, between the endpoints the layout it was captured from froze.
/// That layout must read the control's authored lengths, or the animation feeds on itself.
pub(crate) struct Track {
    animation: Arc<ControlAnims>,
    /// Each graph node's ends per axis, parsed once.
    ends: Vec<[(Length, Length); 2]>,
    /// What `lengths` came from; none while the authored rules hold.
    samples: LayoutSamples,
    lengths: Lengths,
}

/// A bound screen's geometry animation programs and its latest measured frame.
/// Recreate it when the bound screen, viewport or measurement environment changes.
pub struct GeometryLayout {
    programs: Vec<Program>,
    owned_controls: Vec<String>,
    root: [f64; 2],
    view: ViewState,
    measures: MeasureCache,
    rendered: Option<Arc<FormRender>>,
    non_finite: u64,
}

impl GeometryLayout {
    /// Borrows the last published frame for diagnostics without advancing its animations.
    pub fn current(&self) -> &FormRender {
        self.rendered.as_deref().expect("geometry frame retained")
    }

    /// Captures the animations layout applies before culling can omit an entering control.
    /// Returns none when paint applies every one.
    pub fn new(
        bound: &ResolvedControl,
        root: [f64; 2],
        env: &LayoutEnv,
        view: &ViewState,
    ) -> Option<Self> {
        if !subtree_moves(bound) {
            return None;
        }
        let mut paths = HashMap::new();
        control_paths(bound, &mut Vec::new(), &mut paths);
        let (laid, _) = crate::layout_with(bound, root, env, &view.layout_part());
        let mut programs = Vec::new();
        let mut owned_controls = Vec::new();
        collect(&laid, &paths, &mut programs, &mut owned_controls);
        if programs.is_empty() {
            return None;
        }
        let bound = bound.clone();
        let mut measures = MeasureCache::default();
        measures.drive(
            &bound,
            programs.iter().map(|program| program.path.as_slice()),
        );
        let rendered = crate::render_bound_cached(bound, root, env, view, &mut measures);
        Some(Self {
            programs,
            owned_controls,
            root,
            view: view.clone(),
            measures,
            rendered: Some(Arc::new(rendered)),
            non_finite: 0,
        })
    }

    /// Controls the last layout placed rather than reused; see [`MeasureCache::placed`].
    pub fn placed(&self) -> usize {
        self.measures.placed()
    }

    /// Samples ignored so far because a length was not a finite number.
    pub fn non_finite_samples(&self) -> u64 {
        self.non_finite
    }

    /// Samples caller-supplied time before measuring changed geometry. Unchanged lengths
    /// reuse the complete frame, including its clips, scroll extents and hit regions, and
    /// changed ones place only what they resize or move.
    /// Interaction-hidden programs stop; clipped controls still advance, and destroyed ones
    /// keep their last lengths, even in a layout created after they were removed.
    pub fn sample(
        &mut self,
        animator: &mut Animator,
        now: f64,
        clocks: Option<&BTreeMap<String, f64>>,
        env: &LayoutEnv,
        view: &ViewState,
    ) -> Arc<FormRender> {
        let mut changed = Vec::new();
        animator.record_layout(|animator| {
            // Form ownership keeps removals alive independently of sampling or emitted primitives.
            animator.keep_removed(&self.owned_controls, clocks);
            let events = animator.pending_events();
            for (index, program) in self.programs.iter_mut().enumerate() {
                let shown = program.gates.iter().all(|gate| gate.shown(view));
                let skipped = &mut self.non_finite;
                if program
                    .track
                    .sample(animator, now, clocks, env.textures, shown, skipped)
                {
                    changed.push(index);
                }
            }
            // The paint may draw nothing under a control just removed, but repeating it must
            // keep the control removed.
            if animator.pending_events() != events {
                animator.keep_removed(&self.owned_controls, clocks);
            }
        });
        let saved = self.rendered.take().expect("geometry frame retained");
        let rendered = if changed.is_empty() && self.view == *view {
            saved
        } else {
            self.view.clone_from(view);
            let bound = self.take_tree(saved, &changed);
            Arc::new(crate::render_bound_cached(
                bound,
                self.root,
                env,
                view,
                &mut self.measures,
            ))
        };
        self.rendered = Some(Arc::clone(&rendered));
        rendered
    }

    /// Takes the frame's tree back for a layout with the `changed` programs' lengths. While a
    /// caller still holds the frame the tree is copied to new addresses, so it measures again.
    fn take_tree(&mut self, frame: Arc<FormRender>, changed: &[usize]) -> ResolvedControl {
        match Arc::try_unwrap(frame) {
            Ok(frame) if changed.is_empty() => {
                self.measures.show_scroll_bars();
                frame.bound
            }
            Ok(frame) => {
                let changed = changed.iter().map(|&index| &self.programs[index]);
                self.measures
                    .animate(&frame.bound, changed.map(Program::write));
                frame.bound
            }
            Err(shared) => {
                let bound = shared.bound.clone();
                self.measures = MeasureCache::default();
                let paths = self.programs.iter().map(|program| program.path.as_slice());
                self.measures.drive(&bound, paths);
                self.measures
                    .animate(&bound, self.programs.iter().map(Program::write));
                bound
            }
        }
    }
}

impl Program {
    /// The control's path and what layout must read for it.
    fn write(&self) -> (&[usize], Lengths) {
        (&self.path, self.track.lengths.clone())
    }
}

impl Track {
    pub(crate) fn new(animation: &Arc<ControlAnims>) -> Self {
        Self {
            animation: Arc::clone(animation),
            ends: animation.graph.nodes.iter().map(ends).collect(),
            samples: LayoutSamples::default(),
            lengths: Lengths::default(),
        }
    }

    pub(crate) fn key(&self) -> &str {
        &self.animation.key
    }

    /// What layout must read for the control.
    pub(crate) fn lengths(&self) -> &Lengths {
        &self.lengths
    }

    /// Whether the animation has written a length, so the authored ones no longer hold.
    pub(crate) fn written(&self) -> bool {
        self.samples != LayoutSamples::default()
    }

    /// Takes the lengths at `now`: the authored ones while not `shown`, the last ones once
    /// removed. Returns whether they changed. A length that is not finite keeps the last and
    /// adds to `skipped`.
    pub(crate) fn sample(
        &mut self,
        animator: &mut Animator,
        now: f64,
        clocks: Option<&BTreeMap<String, f64>>,
        textures: &dyn TextureSource,
        shown: bool,
        skipped: &mut u64,
    ) -> bool {
        let samples = if animator.is_destroyed(&self.animation.key) {
            animator
                .hold_layout(&self.animation)
                .unwrap_or(self.samples)
        } else if shown {
            animator.sample_layout(&self.animation, now, clocks, textures)
        } else {
            LayoutSamples::default()
        };
        if samples == self.samples {
            return false;
        }
        self.samples = samples;
        let mut lengths = self.at(samples);
        for (length, last) in [
            (&mut lengths.size, &self.lengths.size),
            (&mut lengths.offset, &self.lengths.offset),
        ] {
            if !length.iter().flatten().all(Length::is_finite) {
                length.clone_from(last);
                *skipped += 1;
            }
        }
        let changed = lengths != self.lengths;
        self.lengths = lengths;
        changed
    }

    /// The lengths `samples` write, on the channels layout may apply.
    fn at(&self, samples: LayoutSamples) -> Lengths {
        let written = |motion: Motion, sample: Option<LayoutSample>| {
            let sample = sample.filter(|_| motion == Motion::Placeable)?;
            Some(self.pair(sample))
        };
        Lengths {
            size: written(self.animation.size_motion, samples.size),
            offset: written(self.animation.offset_motion, samples.offset),
        }
    }

    /// One write's length per axis. Coefficients interpolate, so percentages keep following
    /// current layout dimensions.
    fn pair(&self, sample: LayoutSample) -> [Length; 2] {
        match sample {
            LayoutSample::From(node) => self.ends[node].each_ref().map(|(from, _)| from.clone()),
            LayoutSample::At { node, progress } => {
                let easing = self.animation.graph.nodes[node].easing;
                let ease =
                    |from: f64, to: f64| f64::from(easing.apply(from as f32, to as f32, progress));
                self.ends[node]
                    .each_ref()
                    .map(|(from, to)| from.blend(to, ease).expect("both ends are sums of terms"))
            }
        }
    }
}

/// A node's ends on each axis; one that is not a pair of expressions takes its solved pixels.
fn ends(node: &AnimNode) -> [(Length, Length); 2] {
    std::array::from_fn(|axis| {
        let expression = |pair: &serde_json::Value| pair.get(axis).map(length_from_value);
        match (expression(&node.from_expr), expression(&node.to_expr)) {
            (Some(from @ Length::Terms(_)), Some(to @ Length::Terms(_))) => (from, to),
            _ => (
                Length::pixels(node.from[axis].into()),
                Length::pixels(node.to[axis].into()),
            ),
        }
    })
}

/// Whether any control in this subtree animates its size or offset, wherever that applies.
fn subtree_moves(control: &ResolvedControl) -> bool {
    moves(control) || control.children.iter().any(subtree_moves)
}

/// Whether the control itself animates its size or offset, wherever that applies.
pub(crate) fn moves(control: &ResolvedControl) -> bool {
    control
        .properties
        .get(GRAPH_KEY)
        .and_then(|value| serde_json::from_value::<super::AnimGraph>(value.clone()).ok())
        .is_some_and(|graph| graph.moves())
}

/// Associates immutable control addresses with paths in the owned bound tree.
fn control_paths(
    control: &ResolvedControl,
    path: &mut Vec<usize>,
    out: &mut HashMap<usize, Vec<usize>>,
) {
    out.insert(std::ptr::from_ref(control).addr(), path.clone());
    for (index, child) in control.children.iter().enumerate() {
        path.push(index);
        control_paths(child, path, out);
        path.pop();
    }
}

/// Captures all interaction states before clipping, including controls without primitives.
fn collect(
    laid: &LaidOut,
    paths: &HashMap<usize, Vec<usize>>,
    out: &mut Vec<Program>,
    owned: &mut Vec<String>,
) {
    crate::emit::visit_gated(laid, |laid, gates| {
        owned.push(laid.key.clone());
        if let Some(own) = laid.anim.as_ref().and_then(|anim| anim.placeable()) {
            out.push(Program {
                path: paths[&std::ptr::from_ref(laid.control).addr()].clone(),
                gates: gates.to_vec(),
                track: Track::new(own),
            });
        }
    });
}
