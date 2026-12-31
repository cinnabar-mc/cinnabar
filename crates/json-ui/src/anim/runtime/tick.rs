//! Chain advancement and property writes shared by layout, paint and replay.

use super::*;

impl Animator {
    /// Spacing of continuous HUD motion samples while the display's refresh is unknown. Discrete
    /// changes have their own deadlines.
    pub const HUD_STEP_MILLIS: u64 = 8;

    /// Uses a fixed sample interval for callers without a measured refresh rate.
    pub fn set_hud_step_millis(&mut self, millis: u64) {
        self.set_hud_cadence(HudCadence::fixed(millis));
    }

    /// Updates retained HUD paints as well as future recordings when the display changes.
    pub fn set_hud_cadence(&mut self, cadence: HudCadence) {
        if self.hud_cadence != Some(cadence) {
            self.hud_cadence = Some(cadence);
            for component in self.components.values_mut() {
                if component.hud_cadence.is_some() {
                    component.hud_cadence = Some(cadence);
                    component.pace_cells = true;
                }
            }
        }
    }
}

impl Component {
    /// A flipbook accumulates per tick, so wake before consuming a cell even if the
    /// display grid would delay its write. Shared instances require ordered stepping.
    pub(super) fn flip_holds(&self, index: usize, dt: f64) -> bool {
        let instance = &self.instances[index];
        let node = &self.anims.graph.nodes[index];
        self.active
            .iter()
            .filter(|chain| chain.node == index)
            .count()
            == 1
            && (node.looping || node.frame_count as f32 > instance.frame + 1.0)
            && instance.accum + (dt as f32) < flip_period(node)
    }

    /// Advances every chain, retaining only continuous visual writes between motion samples.
    /// A chain turn always publishes its exact endpoint and the next node's first write.
    pub(super) fn advance(
        &mut self,
        previous: f64,
        dt: f64,
        events: &mut Vec<AnimEvent>,
        destroyed: &mut BTreeMap<String, DestroyedRoot>,
    ) {
        if self.active.is_empty() {
            return;
        }
        let Some(cadence) = self.hud_cadence else {
            self.tick(dt, events, destroyed);
            return;
        };
        let same_sample =
            cadence.index(clock_millis(previous)) == cadence.index(clock_millis(self.last));
        let hold_cells = same_sample && self.pace_cells;
        if !self.active.iter().any(|chain| {
            matches!(
                self.anims.graph.nodes[chain.node].kind,
                AnimKind::Size | AnimKind::Offset | AnimKind::Clip | AnimKind::Color | AnimKind::Uv
            )
        }) {
            self.tick_sample(|_| dt, hold_cells, events, destroyed);
            return;
        }
        let (mut written, layout, turns) = (self.written, self.layout, self.turns);
        self.tick_sample(|_| dt, hold_cells, events, destroyed);
        if turns != self.turns {
            return;
        }
        written.alpha = self.written.alpha;
        written.flip = self.written.flip;
        written.aseprite_ms = self.written.aseprite_ms;
        if same_sample {
            self.written = written;
            self.layout = layout;
            return;
        }
        // Compare packed sprite channels without quantizing the live animation state.
        if written.color != self.written.color
            && written.sprite_color() == self.written.sprite_color()
        {
            written.color = self.written.color;
        }
        if written != self.written
            || self.layout_progress_changed(layout.size, self.layout.size, self.anims.size_motion)
            || self.layout_progress_changed(
                layout.offset,
                self.layout.offset,
                self.anims.offset_motion,
            )
        {
            self.turns = self.turns.wrapping_add(1);
        }
    }

    /// Equal pixel writes can hide a change in percentage terms. Only a layout
    /// channel interpolating different expressions needs to wake for progress alone.
    fn layout_progress_changed(
        &self,
        before: Option<LayoutSample>,
        after: Option<LayoutSample>,
        motion: Motion,
    ) -> bool {
        if before == after || matches!(motion, Motion::Still | Motion::Paint) {
            return false;
        }
        match (before, after) {
            (Some(LayoutSample::At { node: a, .. }), Some(LayoutSample::At { node: b, .. }))
                if a == b =>
            {
                let node = &self.anims.graph.nodes[a];
                node.from_expr != node.to_expr || node.from != node.to
            }
            _ => true,
        }
    }

    /// Advances all active heads by the same caller-supplied delta.
    pub(super) fn tick(
        &mut self,
        dt: f64,
        events: &mut Vec<AnimEvent>,
        destroyed: &mut BTreeMap<String, DestroyedRoot>,
    ) {
        self.tick_each(|_| dt, events, destroyed);
    }

    /// Advances each active chain by the seconds `dt` gives it.
    pub(super) fn tick_each(
        &mut self,
        dt: impl Fn(Chain) -> f64,
        events: &mut Vec<AnimEvent>,
        destroyed: &mut BTreeMap<String, DestroyedRoot>,
    ) {
        self.tick_sample(dt, false, events, destroyed);
    }

    /// Keep the per-tick accumulators exact, including catch-up, while holding only the
    /// displayed cell. Chain transitions and event-driven samples publish immediately.
    fn tick_sample(
        &mut self,
        dt: impl Fn(Chain) -> f64,
        hold_cells: bool,
        events: &mut Vec<AnimEvent>,
        destroyed: &mut BTreeMap<String, DestroyedRoot>,
    ) {
        if self.destroyed {
            return;
        }
        let mut slot = 0;
        while slot < self.active.len() {
            let chain = self.active[slot];
            let mut index = chain.node;
            let mut step = dt(chain);
            let mut links = 0;
            loop {
                if self.instances[index].state != State::Playing {
                    slot += 1;
                    break;
                }
                let Some(leftover) = self.step(index, step, hold_cells && links == 0) else {
                    slot += 1;
                    break;
                };
                self.turns = self.turns.wrapping_add(1);
                let node = &self.anims.graph.nodes[index];
                if let Some(name) = node.destroy_at_end.clone()
                    && let Some(key) = self.anims.ancestor_key(&name)
                {
                    if let Some(end) = chain.reported_end(node) {
                        events.push(AnimEvent::End(end));
                    }
                    events.push(AnimEvent::Destroy(key.to_owned()));
                    destroyed.insert(
                        key.to_owned(),
                        DestroyedRoot {
                            met: true,
                            first_replay: 0,
                            clock: self.anims.clock.clone(),
                            fallback_born: self.anims.born,
                            born: self.born,
                        },
                    );
                    self.destroyed = true;
                    return;
                }
                match node.next {
                    Some(next) => {
                        self.instances[next].elapsed = 0.0;
                        self.active[slot].node = next;
                        links += 1;
                        if links >= MAX_LINKS_PER_TICK {
                            slot += 1;
                            break;
                        }
                        index = next;
                        step = leftover;
                    }
                    None => {
                        if let Some(end) = chain.reported_end(node) {
                            events.push(AnimEvent::End(end));
                        }
                        self.active.remove(slot);
                        break;
                    }
                }
            }
        }
    }

    /// Advance one instance by `dt`; `Some(leftover)` once it has finished.
    fn step(&mut self, index: usize, dt: f64, hold_cells: bool) -> Option<f64> {
        let node = &self.anims.graph.nodes[index];
        let has_sprite = self.anims.has_sprite;
        let rest_alpha = self.anims.rest_alpha;
        let instance = &mut self.instances[index];
        let written = &mut self.written;
        match node.kind {
            AnimKind::FlipBook => {
                // Accumulation rounds each delta to f32 and catch-up is one frame per tick.
                // Compare the actual write so replay observes exactly the same boundaries.
                let before = written.flip;
                let next = flip_step(node, instance, written, dt);
                if hold_cells && node.looping && before.is_some() {
                    written.flip = before;
                } else if written.flip != before {
                    self.turns = self.turns.wrapping_add(1);
                }
                return next;
            }
            AnimKind::Aseprite => {
                instance.accum += dt as f32;
                if !hold_cells || written.aseprite_ms.is_none() {
                    written.aseprite_ms = Some((instance.accum * 1000.0) as i32 as i64);
                }
                return None;
            }
            // Sprite animations on a control without a sprite end at once.
            AnimKind::Clip | AnimKind::Color | AnimKind::Uv if !has_sprite => return Some(dt),
            _ => {}
        }
        instance.elapsed += dt;
        let finished = remaining(node, instance.elapsed) <= 0.0;
        let elapsed = if let Some(cadence) = self.hud_cadence
            && node.kind == AnimKind::Alpha
        {
            fade::stepped(
                instance.elapsed,
                self.last,
                cadence.sample(clock_millis(self.last)),
            )
        } else {
            instance.elapsed
        };
        let t = if finished {
            1.0
        } else {
            (elapsed / f64::from(node.duration.max(MIN_DURATION))) as f32
        };
        let ease = |channel: usize| node.easing.apply(node.from[channel], node.to[channel], t);
        match node.kind {
            AnimKind::Alpha => {
                let start = if node.scale_from_starting_alpha {
                    rest_alpha
                } else {
                    1.0
                };
                written.alpha = Some(ease(0) * start);
            }
            AnimKind::Clip => written.clip = Some(ease(0)),
            AnimKind::Color => written.color = Some([ease(0), ease(1), ease(2), ease(3)]),
            AnimKind::Uv => written.uv = Some([ease(0), ease(1)]),
            AnimKind::Offset => written.offset = Some([ease(0), ease(1)]),
            AnimKind::Size => written.size = Some([ease(0), ease(1)]),
            _ => {}
        }
        self.layout.write(
            node.kind,
            LayoutSample::At {
                node: index,
                progress: t,
            },
        );
        finished.then(|| (instance.elapsed - f64::from(node.duration.max(0.0))).max(0.0))
    }
}

/// Time needed to consume the next cell.
fn flip_period(node: &AnimNode) -> f32 {
    1.0 / node.fps.max(MIN_FPS)
}

/// Flipbook stepping: at most one frame per tick, the remainder kept.
fn flip_step(
    node: &AnimNode,
    instance: &mut Instance,
    written: &mut Written,
    dt: f64,
) -> Option<f64> {
    let count = node.frame_count as f32;
    let next = instance.frame + 1.0;
    if count <= next && !node.looping {
        if !node.resettable {
            return Some(0.0);
        }
        instance.state = State::Waiting;
        return None;
    }
    let spf = flip_period(node);
    instance.accum += dt as f32;
    if spf <= instance.accum {
        instance.accum -= spf;
        instance.frame = next;
        if count <= next {
            instance.frame = 0.0;
            if node.reversible {
                instance.reversed = !instance.reversed;
            }
        }
    }
    let frame = if instance.reversed {
        (count - instance.frame) + -1.0
    } else {
        instance.frame
    };
    written.flip = Some(FlipWrite {
        frame,
        count: node.frame_count,
        vertical: node.vertical,
    });
    None
}
