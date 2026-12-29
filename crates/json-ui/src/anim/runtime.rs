//! The caller-held animation state of a screen: one component per animated
//! control (keyed by its layout key), ticking its active instances as
//! vanilla does and keeping the values they write.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use super::def::{AnimKind, AnimNode};
use super::fade::{self, Fade};
use super::paint::{ControlAnims, Motion, NodeAnim};
use crate::sidecar::TextureSource;
use transition::{Chain, artwork_loaded};

/// Floor under a duration when normalizing elapsed time.
const MIN_DURATION: f32 = 0.01;
/// Floor under a flip-book's frames per second.
const MIN_FPS: f32 = 0.1;
/// Seconds before its duration at which an animation counts as finished, so rounding in the clock
/// or an `f32` duration cannot make it miss the frame it ends on.
const END_SLACK: f64 = 1e-5;
/// Most `next` links followed within one tick, against zero-length cycles.
const MAX_LINKS_PER_TICK: usize = 64;

/// What the animations report back to the screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AnimEvent {
    /// A chain ended (or destroyed its control) with this `end_event` button id.
    End(String),
    /// `destroy_at_end` removed the control at this layout key.
    Destroy(String),
}

/// A flip-book's displayed frame, turned into uvs at paint time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlipWrite {
    pub frame: f32,
    pub count: i32,
    pub vertical: bool,
}

/// The property values a control's animations have written; unwritten ones
/// keep the control's static value.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Written {
    pub alpha: Option<f32>,
    pub clip: Option<f32>,
    pub color: Option<[f32; 4]>,
    /// Sprite uv origin in texture pixels.
    pub uv: Option<[f32; 2]>,
    pub flip: Option<FlipWrite>,
    /// An aseprite flip-book's elapsed milliseconds.
    pub aseprite_ms: Option<i64>,
    pub offset: Option<[f32; 2]>,
    pub size: Option<[f32; 2]>,
}

/// The last write to `size` or `offset`, before resolving dimensional terms.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum LayoutSample {
    /// A node at a normalized progress.
    At { node: usize, progress: f32 },
    /// A reset node's exact start, which its easing need not pass through.
    From(usize),
}

/// The last write to each channel layout can apply; an unwritten one keeps its authored rule.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct LayoutSamples {
    pub(super) size: Option<LayoutSample>,
    pub(super) offset: Option<LayoutSample>,
}

impl LayoutSamples {
    fn write(&mut self, kind: AnimKind, sample: LayoutSample) {
        match kind {
            AnimKind::Size => self.size = Some(sample),
            AnimKind::Offset => self.offset = Some(sample),
            _ => {}
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Playing,
    Waiting,
    WaitRender,
}

/// One node's instance state, shared by every head that reaches it.
#[derive(Clone, Copy, Debug)]
struct Instance {
    state: State,
    /// Seconds played; `f64` so many short frames end it when one long frame would.
    elapsed: f64,
    accum: f32,
    frame: f32,
    reversed: bool,
}

#[derive(Clone)]
struct Component {
    anims: Arc<ControlAnims>,
    instances: Vec<Instance>,
    active: Vec<Chain>,
    written: Written,
    layout: LayoutSamples,
    /// What the last layout took from `layout`.
    placed: LayoutSamples,
    rendered: bool,
    /// Animations finished so far, wrapping; a paint recorded before one finished is stale.
    turns: u32,
    /// Clock value the component was created at, when set by the caller.
    born: Option<f64>,
    last: f64,
    /// Whether its fades step as [`fade::stepped`] does: the screen last drawing it holds them.
    steps_fades: bool,
    touched: bool,
    destroyed: bool,
    cued: Option<f64>, // The latest transition clock it played.
}

/// A removed root belongs to one creation clock; a replacement using that root is live again.
#[derive(Clone)]
struct DestroyedRoot {
    met: bool,
    clock: Option<String>,
    /// Control creation time used when its named clock is absent.
    fallback_born: Option<f64>,
    born: Option<f64>,
}

/// Retained animation state for the controls a caller paints.
#[derive(Default)]
pub struct Animator {
    components: HashMap<String, Component>,
    events: Vec<AnimEvent>,
    /// Button events fired this frame, replayed to components created after them.
    fired: Vec<String>,
    /// Roots removed by `destroy_at_end`, and whether a paint met them this frame.
    destroyed: BTreeMap<String, DestroyedRoot>,
    /// Creation time of controls without their own clock, when fixed.
    origin: Option<f64>,
    /// The paint being recorded between [`Animator::record`] and [`Animator::finish_record`].
    recording: Option<AnimationRecord>,
    destroyed_before: usize, // Removed roots when that recording started.
    /// What the last screen's layout sampled, for the paint that follows it.
    laid_out: AnimationRecord,
    /// Artwork waits that the initial hit positions already used.
    hit_render_waits: HashSet<String>,
    /// Button events fired so far; any of them may restart a settled animation.
    events_fired: u64,
    /// Samples for a draw that paints nothing, which may keep running without changing it.
    quiet: bool,
    /// Whether the next screen laid out or painted holds its fades.
    holds_next: bool,
    /// Whether the last [`Self::replay`] failed only because a held fade moved.
    fade_moved: bool,
    /// Samples taken and removed roots met so far.
    uses: u64,
}

/// What one paint did to an [`Animator`]: the components it sampled, the destroyed roots it
/// kept removed, and whether a sampled animation was still changing afterwards.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AnimationRecord {
    /// Components whose values the paint drew, and their finished animations when it did.
    sampled: Vec<(Arc<ControlAnims>, u32)>,
    /// Components the paint only ticked, for draws their settled alphas hid.
    ticked: Vec<String>,
    met: Vec<String>,
    playing: bool,
    /// Whether running fades are kept in `fades` instead of making the paint `playing`.
    holds_fades: bool,
    /// Draws whose running fades the paint drew at the alpha each names.
    fades: Vec<Fade>,
}

impl AnimationRecord {
    /// Whether the next frame may draw differently: a drawn animation changes every frame, which a
    /// `wait` or a fade held by [`Animator::hold_fades`] does not, or its end removed a control the
    /// paint had already drawn.
    pub fn playing(&self) -> bool {
        self.playing
    }

    /// Makes the paint unreplayable, so nothing else it did matters.
    fn stop(&mut self) {
        *self = Self {
            playing: true,
            holds_fades: self.holds_fades,
            ..Self::default()
        };
    }

    /// Empties the record but keeps the buffer a settled layout fills again on every build.
    fn clear(&mut self) {
        let mut sampled = std::mem::take(&mut self.sampled);
        sampled.clear();
        *self = Self {
            sampled,
            ..Self::default()
        };
    }
}

fn under(key: &str, root: &str) -> bool {
    key.strip_prefix(root)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn initial_state(node: &AnimNode, rendered: bool) -> State {
    if node.play_event.is_some() {
        State::Waiting
    } else if node.wait_until_rendered && !rendered {
        State::WaitRender
    } else {
        State::Playing
    }
}

impl Animator {
    /// Samples `anims` for the layout about to place it. A render-waiting node starts once its
    /// image has a size and its pixels, so the layout that first shows it is already animated.
    /// Until its sheet is ready a flip-book holds the whole component, as its paint does.
    pub(super) fn sample_layout(
        &mut self,
        anims: &Arc<ControlAnims>,
        now: f64,
        clocks: Option<&BTreeMap<String, f64>>,
        textures: &dyn TextureSource,
    ) -> LayoutSamples {
        let waiting = self.hit_render_waits.contains(&anims.key);
        let ready = || {
            !waiting
                && anims
                    .render_texture
                    .as_deref()
                    .is_none_or(|path| textures.texture(path).is_some() && !textures.loading(path))
        };
        if anims.graph.flips() && !self.components.contains_key(&anims.key) && !ready() {
            return LayoutSamples::default();
        }
        self.sample_when(anims, now, clocks, ready);
        self.components
            .get_mut(&anims.key)
            .map_or_else(LayoutSamples::default, |component| {
                component.placed = component.layout;
                component.layout
            })
    }

    /// What the last layout took from a removed control's component, kept alive without ticking
    /// so a rebuilt layout can still read it. None once no component runs `anims`' program.
    pub(super) fn hold_layout(&mut self, anims: &ControlAnims) -> Option<LayoutSamples> {
        let component = self.components.get_mut(&anims.key)?;
        if !component.anims.same_program(anims) {
            return None;
        }
        component.touched = true;
        self.uses = self.uses.wrapping_add(1);
        note_sample(&mut self.recording, component, false);
        Some(component.placed)
    }

    /// Runs `sample` for one screen's layout and keeps what it touches for the paint that
    /// follows: no paint samples a control that draws nothing, yet the screen moves with it.
    pub(crate) fn record_layout(&mut self, sample: impl FnOnce(&mut Self)) {
        let mut record = std::mem::take(&mut self.laid_out);
        record.clear();
        record.holds_fades = std::mem::take(&mut self.holds_next);
        let paint = self.recording.replace(record);
        sample(self);
        self.laid_out = std::mem::replace(&mut self.recording, paint).unwrap_or_default();
    }

    /// Whether the control `anims` animates started after its layout sampled it and belongs at
    /// another rect than that layout gave it.
    pub(super) fn outran_layout(&self, anims: &ControlAnims) -> bool {
        self.components.get(&anims.key).is_some_and(|component| {
            let Component {
                layout,
                placed,
                written,
                ..
            } = component;
            let [_, _, w, h] = anims.rect.map(|side| side as f32);
            (anims.size_motion == Motion::Layout
                && layout.size != placed.size
                && written.size != Some([w, h]))
                || (anims.offset_motion == Motion::Layout
                    && layout.offset != placed.offset
                    && written.offset != Some(anims.rest_offset))
        })
    }

    pub fn new() -> Self {
        Self::default()
    }

    /// An animator that treats every control as created at `origin`, for
    /// sampling one moment without prior frames.
    pub fn starting_at(origin: f64) -> Self {
        Self {
            origin: Some(origin),
            ..Self::default()
        }
    }

    /// The values `anims` writes at `now`, ticking its component once per clock value. Its
    /// texture counts as loaded.
    pub fn sample(
        &mut self,
        anims: &Arc<ControlAnims>,
        now: f64,
        clocks: Option<&BTreeMap<String, f64>>,
    ) -> Written {
        self.sample_loaded(anims, now, clocks, None)
    }

    /// [`Self::sample`], holding render-waiting nodes while `textures` still loads their image.
    pub(super) fn sample_loaded(
        &mut self,
        anims: &Arc<ControlAnims>,
        now: f64,
        clocks: Option<&BTreeMap<String, f64>>,
        textures: Option<&dyn TextureSource>,
    ) -> Written {
        let waiting = self.hit_render_waits.contains(&anims.key);
        self.sample_when(anims, now, clocks, || {
            !waiting && artwork_loaded(anims, textures)
        })
    }

    /// [`Self::sample`], holding render-waiting nodes until `loaded`.
    fn sample_when(
        &mut self,
        anims: &Arc<ControlAnims>,
        now: f64,
        clocks: Option<&BTreeMap<String, f64>>,
        loaded: impl FnOnce() -> bool,
    ) -> Written {
        if !anims.graph.valid() {
            return Written::default();
        }
        let born = anims
            .clock
            .as_ref()
            .and_then(|clock| clocks?.get(clock).copied())
            .or(anims.born)
            .or(self.origin);
        self.uses = self.uses.wrapping_add(1);
        let steps_fades = self
            .recording
            .as_ref()
            .is_some_and(|record| record.holds_fades);
        // A re-laid control keeps its instances while its program is the same.
        if let Some(component) = self.components.get_mut(anims.key.as_str())
            && component.born == born
            && (Arc::ptr_eq(&component.anims, anims) || component.anims.same_program(anims))
        {
            if !Arc::ptr_eq(&component.anims, anims) {
                component.anims = Arc::clone(anims);
            }
            component.steps_fades = steps_fades;
            component.sample(now, &mut self.events, &mut self.destroyed);
            component.cue(clocks, &mut self.events, &mut self.destroyed);
            if !component.rendered && loaded() {
                component.render();
                component.tick(0.0, &mut self.events, &mut self.destroyed);
            }
            note_sample(&mut self.recording, component, self.quiet);
            return component.written;
        }
        let mut component = Component::new(Arc::clone(anims), born, now);
        component.steps_fades = steps_fades;
        for event in &self.fired {
            component.fire(event);
        }
        // Waiting nodes start at their first loaded paint; other nodes may fast-forward.
        if !anims.disable_fast_forward
            && let Some(born) = born
            && now > born
        {
            component.tick(now - born, &mut self.events, &mut self.destroyed);
        }
        component.cue(clocks, &mut self.events, &mut self.destroyed);
        if loaded() {
            component.render();
        }
        component.tick(0.0, &mut self.events, &mut self.destroyed);
        let written = component.sample(now, &mut self.events, &mut self.destroyed);
        note_sample(&mut self.recording, &component, self.quiet);
        self.components.insert(anims.key.clone(), component);
        written
    }

    /// Deliver button event `id`: plays or resets matching animations and
    /// resets components whose `animation_reset_name` it is.
    pub fn fire(&mut self, id: &str) {
        for component in self.components.values_mut() {
            component.fire(id);
        }
        self.fired.push(id.to_owned());
        self.events_fired = self.events_fired.wrapping_add(1);
    }

    /// End and destroy events since the last call, in order.
    pub fn take_events(&mut self) -> Vec<AnimEvent> {
        std::mem::take(&mut self.events)
    }

    /// Whether `key` or an ancestor was removed by `destroy_at_end`.
    pub fn is_destroyed(&self, key: &str) -> bool {
        self.destroyed.keys().any(|root| under(key, root))
    }

    /// [`Animator::is_destroyed`] for a paint, which keeps the removal alive.
    pub(crate) fn hides(&mut self, key: &str, clocks: Option<&BTreeMap<String, f64>>) -> bool {
        let mut hidden = false;
        self.destroyed.retain(|root, removed| {
            if under(key, root) {
                if let Some(clock) = &removed.clock
                    && clocks
                        .and_then(|clocks| clocks.get(clock))
                        .copied()
                        .or(removed.fallback_born)
                        .or(self.origin)
                        != removed.born
                {
                    return false;
                }
                removed.met = true;
                hidden = true;
                if let Some(record) = &mut self.recording
                    && !record.playing
                    && record.met.last() != Some(root)
                {
                    record.met.push(root.clone());
                }
            }
            true
        });
        self.uses = self.uses.wrapping_add(u64::from(hidden));
        hidden
    }

    /// Keeps removed roots alive for the owner of `keys`, as painting each control would.
    pub(super) fn keep_removed(&mut self, keys: &[String], clocks: Option<&BTreeMap<String, f64>>) {
        if self.destroyed.is_empty() {
            return;
        }
        for key in keys {
            self.hides(key, clocks);
        }
    }

    /// Drop components no paint touched since the last call, so a control that
    /// comes back is created afresh.
    pub fn end_frame(&mut self) {
        self.components
            .retain(|_, component| std::mem::replace(&mut component.touched, false));
        self.destroyed
            .retain(|_, removed| std::mem::replace(&mut removed.met, false));
        self.fired.clear();
        self.laid_out.clear();
        self.finish_hit_sample();
        self.holds_next = false;
        self.fade_moved = false;
    }

    /// Starts recording what the following samples touch, after what the screen's layout did;
    /// [`Self::finish_record`] returns it.
    pub fn record(&mut self) {
        let mut record = std::mem::take(&mut self.laid_out);
        record.holds_fades |= std::mem::take(&mut self.holds_next);
        self.recording = Some(record);
        self.destroyed_before = self.destroyed.len();
    }

    /// Steps the next screen's fades about 60 times a second and lets its paint repeat while they
    /// paint the same 8-bit alpha; each still starts and ends on time. Call before laying the screen
    /// out. Only for a caller that paints each draw's opacity unscaled; custom renderers read the
    /// opacity itself, so their fades still change every frame.
    pub fn hold_fades(&mut self) {
        self.holds_next = true;
    }

    /// Notes that a draw of `anim` painted its colour's `alpha` at `opacity`, or that it draws
    /// from the opacity itself when `alpha` is none.
    pub(super) fn note_fade(&mut self, anim: &NodeAnim, alpha: Option<u8>, opacity: f32) {
        let Some(record) = self
            .recording
            .as_mut()
            .filter(|record| record.holds_fades && !record.playing)
        else {
            return;
        };
        let fades = anim.alpha.iter().any(|control| {
            self.components
                .get(&control.key)
                .is_some_and(|component| component.changing(false))
        });
        if !fades {
            return;
        }
        match alpha {
            Some(alpha) => record.fades.push(Fade::new(anim, alpha, opacity)),
            None => record.stop(),
        }
    }

    /// Ends the recording [`Self::record`] started.
    pub fn finish_record(&mut self) -> AnimationRecord {
        let mut record = self.recording.take().unwrap_or_default();
        // The sample that removed a control came after its draw was found visible.
        record.playing |= self.destroyed.len() > self.destroyed_before;
        record
            .sampled
            .sort_unstable_by(|a, b| (&a.0.key, a.1).cmp(&(&b.0.key, b.1)));
        record
            .sampled
            .dedup_by(|a, b| a.0.key == b.0.key && a.1 == b.1);
        for keys in [&mut record.ticked, &mut record.met] {
            keys.sort_unstable();
            keys.dedup();
        }
        record
    }

    /// Whether a paint recorded as `record` would draw exactly as it did when last ticked; see
    /// [`Self::holds_until`].
    pub fn can_replay(&self, record: &AnimationRecord) -> bool {
        self.holds_until(record).is_some()
    }

    /// The clock value from which a paint recorded as `record` may draw differently: the end of
    /// the earliest `wait` it drew, infinite once settled. None when it already may: a component
    /// it drew is gone, changing or has finished an animation since, one it only ticked is gone
    /// or waits for its texture, or a root it found destroyed is back. A held fade bounds nothing
    /// here: only [`Self::replay`] finds the frame its painted alpha changes on.
    pub fn holds_until(&self, record: &AnimationRecord) -> Option<f64> {
        let kept = !record.playing
            && record
                .ticked
                .iter()
                .all(|key| self.components.get(key).is_some_and(|c| !c.held()))
            && record
                .met
                .iter()
                .all(|root| self.destroyed.contains_key(root));
        if !kept {
            return None;
        }
        let mut until = f64::INFINITY;
        for (anims, turns) in &record.sampled {
            let component = self.components.get(&anims.key)?;
            if component.turns != *turns || component.changing(record.holds_fades) {
                return None;
            }
            until = until.min(component.holds_until(record.holds_fades));
        }
        Some(until)
    }

    /// Repeats a replayable paint's bookkeeping at `now` without painting: its components tick
    /// and survive [`Self::end_frame`], and its destroyed roots stay removed. Returns `false`
    /// when an animation it drew finished, such as a `wait`, a held fade would now paint another
    /// alpha, or a ticked one destroyed a control,
    /// so the paint must run again; sampling the same components again at the same `now` changes
    /// nothing further.
    pub fn replay(&mut self, record: &AnimationRecord, now: f64) -> bool {
        let destroyed = self.destroyed.len();
        let mut holds = true;
        for (anims, turns) in &record.sampled {
            if let Some(component) = self.components.get_mut(&anims.key) {
                component.sample(now, &mut self.events, &mut self.destroyed);
                holds &= component.turns == *turns;
            }
        }
        for key in &record.ticked {
            if let Some(component) = self.components.get_mut(key) {
                component.sample(now, &mut self.events, &mut self.destroyed);
            }
        }
        for root in &record.met {
            if let Some(removed) = self.destroyed.get_mut(root) {
                removed.met = true;
            }
        }
        holds &= self.destroyed.len() == destroyed;
        self.fade_moved = holds
            && !record
                .fades
                .iter()
                .all(|fade| fade.holds(|key| Some(self.components.get(key)?.written.alpha)));
        let repeats = holds && !self.fade_moved;
        if repeats {
            // No paint takes what this screen's layout recorded, and the next screen's must not.
            self.laid_out.clear();
            self.holds_next = false;
        }
        repeats
    }

    /// Whether this frame's last [`Self::replay`] failed only because a held fade moved.
    pub fn fade_moved(&self) -> bool {
        self.fade_moved
    }

    /// Counts samples taken and removed roots met. A paint that leaves it unchanged draws nothing
    /// animated and needs no replay to repeat.
    pub fn uses(&self) -> u64 {
        self.uses
    }

    /// End and destroy events not yet taken.
    pub fn pending_events(&self) -> usize {
        self.events.len()
    }

    /// Counts fired button events; a change may have restarted a settled animation.
    pub fn events_fired(&self) -> u64 {
        self.events_fired
    }

    /// Marks the following samples as belonging to a draw that paints nothing, returning the
    /// previous marking.
    pub(crate) fn set_quiet(&mut self, quiet: bool) -> bool {
        std::mem::replace(&mut self.quiet, quiet)
    }

    /// A running fade cannot reveal a draw if a different contributor settled at zero.
    pub(super) fn can_fade_in(&self, anim: &NodeAnim) -> bool {
        anim.alpha_static > 0.0
            && anim.alpha.iter().all(|control| {
                let component = self.components.get(&control.key);
                component.is_some_and(Component::playing)
                    || component
                        .and_then(|c| c.written.alpha)
                        .unwrap_or(control.rest_alpha)
                        > 0.0
            })
            && anim.alpha.iter().any(|control| self.playing(&control.key))
    }

    /// Whether the component at `key` is still running.
    pub(crate) fn playing(&self, key: &str) -> bool {
        self.components.get(key).is_some_and(Component::playing)
    }
}

/// Adds `component`'s sample to the running recording, if any: a `quiet` one only keeps it
/// ticking, and a changing one makes the paint unreplayable, so collection stops.
fn note_sample(recording: &mut Option<AnimationRecord>, component: &Component, quiet: bool) {
    let Some(record) = recording.as_mut().filter(|record| !record.playing) else {
        return;
    };
    if quiet {
        record.ticked.push(component.anims.key.clone());
    } else if component.changing(record.holds_fades) {
        record.stop();
    } else {
        let anims = Arc::clone(&component.anims);
        record.sampled.push((anims, component.turns));
    }
}

/// Seconds `node` still runs after `elapsed`; zero or less once it has finished.
fn remaining(node: &AnimNode, elapsed: f64) -> f64 {
    // A zero duration ends on the first frame, whose delta always exceeds the floor.
    if node.duration <= 0.0 {
        return 0.0;
    }
    f64::from(node.duration.max(MIN_DURATION)) - elapsed - END_SLACK
}

impl Component {
    fn new(anims: Arc<ControlAnims>, born: Option<f64>, now: f64) -> Self {
        let instances = anims
            .graph
            .nodes
            .iter()
            .map(|node| Instance {
                state: initial_state(node, false),
                elapsed: 0.0,
                accum: 0.0,
                frame: 0.0,
                reversed: false,
            })
            .collect();
        Self {
            active: anims.graph.heads.iter().copied().map(Chain::new).collect(),
            anims,
            instances,
            written: Written::default(),
            layout: LayoutSamples::default(),
            placed: LayoutSamples::default(),
            rendered: false,
            turns: 0,
            born,
            last: now,
            steps_fades: false,
            touched: true,
            destroyed: false,
            cued: None,
        }
    }

    /// Tick once per clock value, even when several draw nodes share this component.
    fn sample(
        &mut self,
        now: f64,
        events: &mut Vec<AnimEvent>,
        destroyed: &mut BTreeMap<String, DestroyedRoot>,
    ) -> Written {
        self.touched = true;
        let dt = now - self.last;
        if dt > 0.0 {
            self.last = now;
            self.tick(dt, events, destroyed);
        } else if dt < 0.0 {
            self.last = now;
        }
        self.written
    }

    /// Whether an active instance is in `state`.
    fn any_active(&self, state: State) -> bool {
        !self.destroyed
            && self
                .active
                .iter()
                .any(|chain| self.instances[chain.node].state == state)
    }

    /// Whether an active instance waits for its texture, which only a paint can observe.
    fn held(&self) -> bool {
        self.any_active(State::WaitRender)
    }

    /// Whether an active instance advances with time, or will once its texture loads.
    fn playing(&self) -> bool {
        self.any_active(State::Playing) || self.held()
    }

    /// The clock value from which the component may write something else: `last` itself while an
    /// animation plays or awaits its texture, else the end of its earliest `wait`, else never.
    /// With `fades_hold`, a playing alpha animation counts as writing nothing.
    fn holds_until(&self, fades_hold: bool) -> f64 {
        if self.destroyed {
            return f64::INFINITY;
        }
        let end = |chain: &Chain| {
            let index = chain.node;
            let node = &self.anims.graph.nodes[index];
            let instance = &self.instances[index];
            match instance.state {
                State::Waiting => f64::INFINITY,
                State::Playing if fades_hold && node.kind == AnimKind::Alpha => f64::INFINITY,
                State::Playing if node.kind == AnimKind::Wait => {
                    // Each head that reached a shared wait advances it.
                    let heads = self.active.iter().filter(|head| head.node == index).count();
                    self.last + remaining(node, instance.elapsed) / heads as f64
                }
                State::Playing | State::WaitRender => self.last,
            }
        };
        self.active.iter().map(end).fold(f64::INFINITY, f64::min)
    }

    /// Whether the component may write something else on the very next tick; see
    /// [`Self::holds_until`] for `fades_hold`.
    fn changing(&self, fades_hold: bool) -> bool {
        self.holds_until(fades_hold) <= self.last
    }

    /// The control painted with its texture loaded, so waiting instances start.
    fn render(&mut self) {
        self.rendered = true;
        for instance in &mut self.instances {
            if instance.state == State::WaitRender {
                instance.state = State::Playing;
            }
        }
    }

    /// An instance's `_reset`: back to its first moment, writing its start value.
    fn reset(&mut self, index: usize) {
        let node = &self.anims.graph.nodes[index];
        let instance = &mut self.instances[index];
        instance.state = initial_state(node, self.rendered);
        instance.elapsed = 0.0;
        self.layout.write(node.kind, LayoutSample::From(index));
        let written = &mut self.written;
        match node.kind {
            AnimKind::Alpha => written.alpha = Some(node.from[0]),
            AnimKind::Clip if self.anims.has_sprite => written.clip = Some(node.from[0]),
            AnimKind::Color if self.anims.has_sprite => written.color = Some(node.from),
            AnimKind::Uv if self.anims.has_sprite => {
                written.uv = Some([node.from[0], node.from[1]]);
            }
            AnimKind::FlipBook => {
                instance.accum = 0.0;
                instance.frame = 0.0;
                written.flip = None;
                written.uv = Some([0.0, 0.0]);
            }
            AnimKind::Aseprite => {
                written.aseprite_ms = None;
                written.uv = Some([0.0, 0.0]);
            }
            AnimKind::Offset => written.offset = Some([node.from[0], node.from[1]]),
            AnimKind::Size => written.size = Some([node.from[0], node.from[1]]),
            _ => {}
        }
    }

    fn tick(
        &mut self,
        dt: f64,
        events: &mut Vec<AnimEvent>,
        destroyed: &mut BTreeMap<String, DestroyedRoot>,
    ) {
        self.tick_each(|_| dt, events, destroyed);
    }

    /// Advances each active chain by the seconds `dt` gives it.
    fn tick_each(
        &mut self,
        dt: impl Fn(Chain) -> f64,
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
                let Some(leftover) = self.step(index, step) else {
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
    fn step(&mut self, index: usize, dt: f64) -> Option<f64> {
        let node = &self.anims.graph.nodes[index];
        let has_sprite = self.anims.has_sprite;
        let rest_alpha = self.anims.rest_alpha;
        let instance = &mut self.instances[index];
        let written = &mut self.written;
        match node.kind {
            AnimKind::FlipBook => return flip_step(node, instance, written, dt),
            AnimKind::Aseprite => {
                instance.accum += dt as f32;
                written.aseprite_ms = Some((instance.accum * 1000.0) as i32 as i64);
                return None;
            }
            // Sprite animations on a control without a sprite end at once.
            AnimKind::Clip | AnimKind::Color | AnimKind::Uv if !has_sprite => return Some(dt),
            _ => {}
        }
        instance.elapsed += dt;
        let finished = remaining(node, instance.elapsed) <= 0.0;
        let elapsed = if self.steps_fades && node.kind == AnimKind::Alpha {
            fade::stepped(instance.elapsed, self.last)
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
    let spf = 1.0 / node.fps.max(MIN_FPS);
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

mod preview;
#[cfg(test)]
mod tests;
mod transition;
