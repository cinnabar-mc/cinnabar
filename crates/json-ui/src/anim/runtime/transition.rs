//! What starts a control's animations, button events and screen transition clocks, and the hit
//! regions they carry along.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::{
    AnimEvent, AnimNode, Animator, Component, ControlAnims, DestroyedRoot, MIN_DURATION, State,
    Written,
};
use crate::anim::AnimGraph;
use crate::anim::paint::moved;
use crate::emit::RectOut;
use crate::input::HitRegion;
use crate::sidecar::TextureSource;

/// The event a screen sends its controls before a transition plays.
const RESET: &str = "screen_animation_reset";

/// One head's run through its `next` links.
#[derive(Clone, Copy)]
pub(super) struct Chain {
    pub(super) node: usize, // The one it has reached.
    cued: bool,             // A transition plays it.
}

impl Chain {
    pub(super) fn new(node: usize) -> Self {
        Self { node, cued: false }
    }

    /// The end event `node` reports when it ends this chain. Only forms read these and no form has
    /// transition clocks, so a transition's end is dropped rather than left for the next form.
    pub(super) fn reported_end(self, node: &AnimNode) -> Option<String> {
        node.end_event.clone().filter(|_| !self.cued)
    }
}

impl Component {
    /// Delivers event `id`, returning the nodes it set playing or put back to their start.
    pub(super) fn fire(&mut self, id: &str) -> Vec<usize> {
        let mut started = Vec::new();
        if self.destroyed {
            return started;
        }
        let anims = Arc::clone(&self.anims);
        let graph = &anims.graph;
        if anims.reset_name.as_deref() == Some(id) {
            let heads = graph.heads.iter().copied();
            started.extend(heads.filter(|&head| graph.nodes[head].resettable));
            self.active = started.iter().copied().map(Chain::new).collect();
            for &index in &started {
                self.reset(index);
            }
            return started;
        }
        for slot in 0..self.active.len() {
            let index = self.active[slot].node;
            let node = &graph.nodes[index];
            if node.play_event.as_deref() == Some(id) {
                let state = &mut self.instances[index].state;
                if *state != State::Playing {
                    started.push(index);
                }
                *state = if node.wait_until_rendered && !self.rendered {
                    State::WaitRender
                } else {
                    State::Playing
                };
            } else if node.reset_event.as_deref() == Some(id) {
                self.reset(index);
                started.push(index);
            }
        }
        started
    }

    /// Plays the animations whose `play_event` names a clock in `clocks`, as of that clock's time.
    /// Of several, only the latest plays, and only once. With no such clock left, a transition
    /// still playing settles.
    pub(super) fn cue(
        &mut self,
        clocks: Option<&BTreeMap<String, f64>>,
        events: &mut Vec<AnimEvent>,
        destroyed: &mut BTreeMap<String, DestroyedRoot>,
    ) {
        let clocks = clocks.filter(|clocks| !clocks.is_empty());
        let latest = clocks.and_then(|clocks| {
            let nodes = self.anims.graph.nodes.iter();
            nodes
                .filter_map(|node| clocks.get_key_value(node.play_event.as_deref()?))
                .max_by(|a, b| a.1.total_cmp(b.1))
        });
        let Some((event, &at)) = latest else {
            self.settle(events, destroyed);
            return;
        };
        if self.cued.is_some_and(|cued| cued >= at) {
            return;
        }
        self.cued = Some(at);
        let mut started = self.fire(RESET);
        started.extend(self.fire(event));
        for chain in &mut self.active {
            let play_event = self.anims.graph.nodes[chain.node].play_event.as_deref();
            chain.cued |= [RESET, event.as_str()].map(Some).contains(&play_event);
        }
        let late = (self.last - at).max(0.0);
        // The others already reached `last`; a zero step repeats their writes, so the last head to
        // write a property still wins it.
        let dt = |chain: Chain| {
            if started.contains(&chain.node) {
                late
            } else {
                0.0
            }
        };
        self.tick_each(dt, events, destroyed);
    }

    /// Finishes what a transition still plays, leaving other animations at their own time.
    fn settle(
        &mut self,
        events: &mut Vec<AnimEvent>,
        destroyed: &mut BTreeMap<String, DestroyedRoot>,
    ) {
        if !self.active.iter().any(|chain| chain.cued) {
            return;
        }
        let anims = Arc::clone(&self.anims);
        let dt = |chain: Chain| {
            if chain.cued {
                run_time(&anims.graph, chain.node)
            } else {
                0.0
            }
        };
        self.tick_each(dt, events, destroyed);
        // An endless chain plays on; one waiting for its texture settles once that loads.
        for chain in &mut self.active {
            chain.cued &= self.instances[chain.node].state == State::WaitRender;
        }
    }
}

/// Seconds enough to end the chain from `node`; finite for an endless one.
fn run_time(graph: &AnimGraph, node: usize) -> f64 {
    std::iter::successors(Some(node), |&node| graph.nodes[node].next)
        .take(graph.nodes.len())
        .map(|node| f64::from(graph.nodes[node].duration.max(MIN_DURATION)))
        .sum()
}

impl Animator {
    /// `hits` where the last paint drew them, without the controls `destroy_at_end` removed: the
    /// same regions unless one is gone or an animation applied at paint holds one away from where
    /// layout placed it.
    pub fn drawn_hits(&self, hits: &Arc<[HitRegion]>) -> Arc<[HitRegion]> {
        let drawn = place_hits(hits, |mover| {
            self.components
                .get(&mover.key)
                .map_or_else(Written::default, |component| component.written)
        });
        self.without_destroyed_hits(drawn)
    }

    /// Samples motion for initial hit-testing with the same clocks as paint. Paint uses the same
    /// readiness for these movers until `finish_hit_sample`, even if later texture requests complete.
    pub fn sample_hits(
        &mut self,
        hits: &Arc<[HitRegion]>,
        now: f64,
        clocks: Option<&BTreeMap<String, f64>>,
        textures: &dyn TextureSource,
    ) -> Arc<[HitRegion]> {
        let drawn = place_hits(hits, |mover| {
            if !mover.moves_at_paint() {
                return Written::default();
            }
            let mut waiting = self.hit_render_waits.contains(&mover.key);
            let written = self.sample_when(mover, now, clocks, || {
                waiting |= !artwork_loaded(mover, Some(textures));
                !waiting
            });
            if waiting {
                self.hit_render_waits.insert(mover.key.clone());
            }
            written
        });
        self.without_destroyed_hits(drawn)
    }

    /// Releases artwork waits preserved through the paint following `sample_hits`.
    pub fn finish_hit_sample(&mut self) {
        self.hit_render_waits.clear();
    }

    /// Drops controls removed by an animation, keeping the original allocation when possible.
    fn without_destroyed_hits(&self, drawn: Arc<[HitRegion]>) -> Arc<[HitRegion]> {
        let removed = |hit: &HitRegion| self.is_destroyed(&hit.key);
        if !drawn.iter().any(removed) {
            return drawn;
        }
        drawn.iter().filter(|hit| !removed(hit)).cloned().collect()
    }
}

/// Whether an animation can start without waiting for its artwork.
pub(super) fn artwork_loaded(anims: &ControlAnims, textures: Option<&dyn TextureSource>) -> bool {
    anims
        .render_texture
        .as_deref()
        .zip(textures)
        .is_none_or(|(path, source)| !source.loading(path))
}

/// Applies paint motion to both the hit rectangles and their clips.
fn place_hits(
    hits: &Arc<[HitRegion]>,
    mut sample: impl FnMut(&Arc<ControlAnims>) -> Written,
) -> Arc<[HitRegion]> {
    let mut sampled: Vec<(*const ControlAnims, Written)> = Vec::new();
    let mut place = |movers: &[Arc<ControlAnims>], rect: RectOut| {
        movers.iter().rev().fold(rect, |rect, mover| {
            let id = Arc::as_ptr(mover);
            let known = sampled.iter().find(|(known, _)| *known == id);
            let written = known.map(|(_, written)| *written).unwrap_or_else(|| {
                let written = sample(mover);
                sampled.push((id, written));
                written
            });
            moved(mover, &written, rect)
        })
    };
    let mut drawn = None;
    for (index, hit) in hits.iter().enumerate() {
        let Some(anim) = &hit.anim else {
            continue;
        };
        let rect = place(&anim.movers, hit.rect);
        let clip = place(&anim.clip_movers, hit.clip);
        if rect != hit.rect || clip != hit.clip {
            let drawn = drawn.get_or_insert_with(|| hits.to_vec());
            drawn[index].rect = rect;
            drawn[index].clip = clip;
        }
    }
    drawn.map_or_else(|| Arc::clone(hits), Arc::<[_]>::from)
}
