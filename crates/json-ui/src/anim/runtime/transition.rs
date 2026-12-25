//! Screen transitions: the clocks that start them, and the hit regions they carry along.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::{AnimEvent, AnimNode, Animator, Component, ControlAnims, DestroyedRoot, Written};
use crate::anim::paint::moved;
use crate::emit::RectOut;
use crate::input::HitRegion;

/// The event a screen sends its controls before a transition plays.
const RESET: &str = "screen_animation_reset";

impl Component {
    /// Plays the animations whose `play_event` names a clock in `clocks`, as of that clock's time.
    /// Of several, only the latest plays, and only once.
    pub(super) fn cue(
        &mut self,
        clocks: Option<&BTreeMap<String, f64>>,
        events: &mut Vec<AnimEvent>,
        destroyed: &mut BTreeMap<String, DestroyedRoot>,
    ) {
        let Some(clocks) = clocks.filter(|clocks| !clocks.is_empty()) else {
            return;
        };
        let nodes = self.anims.graph.nodes.iter();
        let latest = nodes
            .filter_map(|node| clocks.get_key_value(node.play_event.as_deref()?))
            .max_by(|a, b| a.1.total_cmp(b.1));
        let Some((event, &at)) = latest else {
            return;
        };
        if self.cued.is_some_and(|cued| cued >= at) {
            return;
        }
        self.cued = Some(at);
        self.fire(RESET);
        self.fire(event);
        self.tick((self.last - at).max(0.0), events, destroyed);
    }

    /// The end event `node` reports. Only forms read these and no form has transition clocks, so
    /// a transition's end is dropped rather than left for the next form to hear.
    pub(super) fn reported_end(&self, node: &AnimNode) -> Option<String> {
        node.end_event.clone().filter(|_| self.cued.is_none())
    }
}

impl Animator {
    /// `hits` where the last paint drew them: the same regions unless an animation applied at
    /// paint holds one away from where layout placed it.
    pub fn drawn_hits(&self, hits: &Arc<[HitRegion]>) -> Arc<[HitRegion]> {
        let mut sampled: Vec<(*const ControlAnims, Written)> = Vec::new();
        let mut place = |movers: &[Arc<ControlAnims>], rect: RectOut| {
            movers.iter().rev().fold(rect, |rect, mover| {
                let id = Arc::as_ptr(mover);
                let known = sampled.iter().find(|(known, _)| *known == id);
                let written = known.map(|(_, written)| *written).unwrap_or_else(|| {
                    let component = self.components.get(&mover.key);
                    let written = component.map_or_else(Written::default, |found| found.written);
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
}
