//! The caller-held animation state of a screen: one component per animated
//! control (keyed by its layout key), ticking its active instances as
//! vanilla does and keeping the values they write.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use super::HudCadence;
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
    /// Chain completions and changes to held motion or flip-book frames, wrapping.
    turns: u32,
    /// Clock value the component was created at, when set by the caller.
    born: Option<f64>,
    last: f64,
    /// Motion cadence for a component held by its last paint, including replay.
    hud_cadence: Option<HudCadence>,
    /// A live display samples looping sprite cells together with other HUD motion.
    pace_cells: bool,
    touched: bool,
    first_replay: usize,
    destroyed: bool,
    cued: Option<f64>, // The latest transition clock it played.
}

/// A removed root belongs to one creation clock; a replacement using that root is live again.
#[derive(Clone)]
struct DestroyedRoot {
    met: bool,
    first_replay: usize,
    clock: Option<String>,
    /// Control creation time used when its named clock is absent.
    fallback_born: Option<f64>,
    born: Option<f64>,
}

/// Retained animation state for the controls a caller paints.
#[derive(Default)]
pub struct Animator {
    /// Absent for standalone paints without a display clock.
    hud_cadence: Option<HudCadence>,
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
    settled: settled::Settled,
}

/// What one paint did to an [`Animator`]: the components it sampled, the destroyed roots it
/// kept removed, and whether a sampled animation was still changing afterwards.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AnimationRecord {
    /// Clones share identity. Structural equality still compares the recorded samples.
    identity: Option<Arc<()>>,
    /// Components whose values the paint drew, and their turns when it did.
    sampled: Vec<(Arc<ControlAnims>, u32)>,
    /// Components the paint only ticked, for draws their settled alphas hid.
    ticked: Vec<String>,
    met: Vec<String>,
    playing: bool,
    /// Whether running fades are kept in `fades` instead of making the paint `playing`.
    holds_fades: bool,
    /// Next HUD sample at which a paint must check pending texture loads again.
    render_retry: Option<f64>,
    /// Draws whose running fades the paint drew at the alpha each names.
    fades: Vec<Fade>,
    /// The sheet position actually painted for each time-based sprite.
    sheets: Vec<SheetSample>,
}

#[derive(Clone, Debug, PartialEq)]
struct SheetSample {
    control: Arc<ControlAnims>,
    sheet: Arc<crate::sidecar::AsepriteSheet>,
    origin: [f32; 2],
    elapsed_ms: Option<i64>,
}

impl AnimationRecord {
    /// Resolve the same sample order for a full scan and a validated active subset.
    fn control(&self, index: usize) -> (&str, Option<u32>) {
        if let Some((anims, turns)) = self.sampled.get(index) {
            (&anims.key, Some(*turns))
        } else {
            (&self.ticked[index - self.sampled.len()], None)
        }
    }

    /// A fresh paint can observe a texture becoming ready before its scheduled retry.
    pub fn waits_for_render(&self) -> bool {
        self.render_retry.is_some()
    }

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
    pub(super) fn hold_layout(&mut self, anims: &ControlAnims, now: f64) -> Option<LayoutSamples> {
        self.invalidate_settled();
        let component = self.components.get_mut(&anims.key)?;
        if !component.anims.same_program(anims) {
            return None;
        }
        component.touched = true;
        self.uses = self.uses.wrapping_add(1);
        note_sample(&mut self.recording, component, false, now);
        Some(component.placed)
    }

    /// Runs `sample` for one screen's layout and keeps what it touches for the paint that
    /// follows: no paint samples a control that draws nothing, yet the screen moves with it.
    pub(crate) fn record_layout(&mut self, sample: impl FnOnce(&mut Self)) {
        if self
            .recording
            .as_ref()
            .is_some_and(|record| record.holds_fades)
        {
            // A caller recording the whole screen already owns both phases.
            sample(self);
            return;
        }
        let mut record = std::mem::take(&mut self.laid_out);
        record.clear();
        record.holds_fades = std::mem::take(&mut self.holds_next);
        let paint = self.recording.replace(record);
        sample(self);
        self.laid_out = std::mem::replace(&mut self.recording, paint).unwrap_or_default();
    }

    /// Adds `other`, taken from a layout painted over this screen, to what this screen's layout
    /// sampled, so that the paint that follows holds only while both do.
    pub fn join_layout(&mut self, other: &AnimationRecord) {
        let laid_out = &mut self.laid_out;
        if laid_out.playing || other.playing {
            laid_out.stop();
            return;
        }
        laid_out.sampled.extend_from_slice(&other.sampled);
        laid_out.ticked.extend_from_slice(&other.ticked);
        laid_out.met.extend_from_slice(&other.met);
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
        self.invalidate_settled();
        let born = anims
            .clock
            .as_ref()
            .and_then(|clock| clocks?.get(clock).copied())
            .or(anims.born)
            .or(self.origin);
        self.uses = self.uses.wrapping_add(1);
        let hud_cadence = self
            .recording
            .as_ref()
            .is_some_and(|record| record.holds_fades)
            .then(|| self.hud_cadence.unwrap_or_default());
        // A re-laid control keeps its instances while its program is the same.
        if let Some(component) = self.components.get_mut(anims.key.as_str())
            && component.born == born
            && (Arc::ptr_eq(&component.anims, anims) || component.anims.same_program(anims))
        {
            if !Arc::ptr_eq(&component.anims, anims) {
                component.anims = Arc::clone(anims);
            }
            component.hud_cadence = hud_cadence;
            component.pace_cells = self.hud_cadence.is_some() && hud_cadence.is_some();
            component.sample(
                now,
                !self.fired.is_empty(),
                &mut self.events,
                &mut self.destroyed,
            );
            component.cue(clocks, &mut self.events, &mut self.destroyed);
            if !component.rendered && loaded() {
                component.render();
                component.tick(0.0, &mut self.events, &mut self.destroyed);
            }
            note_sample(&mut self.recording, component, self.quiet, now);
            return component.written;
        }
        let mut component = Component::new(Arc::clone(anims), born, now);
        component.hud_cadence = hud_cadence;
        component.pace_cells = self.hud_cadence.is_some() && hud_cadence.is_some();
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
        let written = component.sample(now, false, &mut self.events, &mut self.destroyed);
        note_sample(&mut self.recording, &component, self.quiet, now);
        self.components.insert(anims.key.clone(), component);
        written
    }

    /// Deliver button event `id`: plays or resets matching animations and
    /// resets components whose `animation_reset_name` it is.
    pub fn fire(&mut self, id: &str) {
        self.invalidate_settled();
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
        if self.destroyed.is_empty() {
            return false;
        }
        self.invalidate_settled();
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
        self.retire_untouched();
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

    /// Enables held HUD paints before layout. Fades compare painted alpha (raw opacity for
    /// custom renderers), motion shares a presentation cadence and chains still tick every frame.
    pub fn hold_fades(&mut self) {
        self.holds_next = true;
    }

    /// Applies HUD pacing to a paint-only overlay when its host supplies a display clock.
    /// Standalone renders continue to use the exact requested time.
    pub fn hold_display_fades(&mut self) {
        if self.hud_cadence.is_some() {
            self.hold_fades();
        }
    }

    /// Starts one recording around a non-retained HUD screen's layout and paint.
    pub fn record_hud_screen(&mut self) {
        self.laid_out.clear();
        self.hold_fades();
        self.record();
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
        record.fades.push(Fade::new(anim, alpha, opacity));
    }

    /// Records the UV a replay must still select after accumulating each individual time delta.
    pub(super) fn note_sheet(
        &mut self,
        control: &Arc<ControlAnims>,
        sheet: &Arc<crate::sidecar::AsepriteSheet>,
        origin: [f32; 2],
    ) {
        if !self.quiet
            && let Some(record) = self
                .recording
                .as_mut()
                .filter(|r| r.holds_fades && !r.playing)
        {
            record.sheets.push(SheetSample {
                control: Arc::clone(control),
                sheet: Arc::clone(sheet),
                elapsed_ms: self
                    .components
                    .get(&control.key)
                    .and_then(|component| component.written.aseprite_ms),
                origin,
            });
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
        if !record.playing
            && (!record.sampled.is_empty() || !record.ticked.is_empty() || !record.met.is_empty())
        {
            record.identity = Some(Arc::new(()));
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
    /// or waits for its texture outside the HUD, or a root it found destroyed is back. HUD
    /// texture waits retry on the motion grid. Held fades and flip-books
    /// rely on [`Self::replay`] to catch the exact tick their painted alpha or frame changes.
    pub fn holds_until(&self, record: &AnimationRecord) -> Option<f64> {
        let active = self.settled.active(record);
        if record.playing
            || (active.is_none()
                && !record
                    .met
                    .iter()
                    .all(|root| self.destroyed.contains_key(root)))
        {
            return None;
        }
        let mut until = record.render_retry.unwrap_or(f64::INFINITY);
        let len = active.map_or(record.sampled.len() + record.ticked.len(), <[usize]>::len);
        for slot in 0..len {
            let (key, turns) = record.control(active.map_or(slot, |indices| indices[slot]));
            let component = self.components.get(key)?;
            if let Some(turns) = turns {
                let end = component.holds_until(record.holds_fades);
                if component.turns != turns || end <= component.last {
                    return None;
                }
                until = until.min(end);
            } else if !record.waits_for_render() && component.held() {
                return None;
            }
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
        if record.render_retry.is_some_and(|at| now >= at) {
            self.fade_moved = false;
            return false;
        }
        let repeat = self.settled.take_repeat(record, now);
        if repeat.as_ref().is_some_and(std::ops::Range::is_empty) {
            self.fade_moved = false;
            self.laid_out.clear();
            self.holds_next = false;
            return true;
        }
        let visit = if repeat.is_some() {
            0
        } else {
            self.begin_replay(record, now)
        };
        let destroyed = self.destroyed.len();
        let mut holds = true;
        let slots = repeat
            .clone()
            .unwrap_or(0..record.sampled.len() + record.ticked.len());
        for slot in slots {
            let index = if repeat.is_some() {
                self.settled.index(slot)
            } else {
                slot
            };
            let (key, turns) = record.control(index);
            if let Some(component) = self.components.get_mut(key) {
                if repeat.is_none() {
                    if !component.touched {
                        component.first_replay = visit;
                    }
                    if visit != 0 && component.playing() {
                        self.settled.track(index);
                    }
                }
                component.sample(now, false, &mut self.events, &mut self.destroyed);
                holds &= turns.is_none_or(|turns| component.turns == turns);
            } else {
                self.settled.dirty = true;
            }
        }
        if repeat.is_none() {
            for root in &record.met {
                if let Some(removed) = self.destroyed.get_mut(root) {
                    if !removed.met {
                        removed.first_replay = visit;
                    }
                    removed.met = true;
                } else {
                    self.settled.dirty = true;
                }
            }
        }
        holds &= self.destroyed.len() == destroyed;
        holds &= record.sheets.iter().all(|sample| {
            self.components
                .get(&sample.control.key)
                .and_then(|component| component.written.aseprite_ms)
                .is_some_and(|ms| {
                    sample.elapsed_ms == Some(ms)
                        || super::paint::aseprite_origin(&sample.sheet.frames, ms) == sample.origin
                })
        });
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
        } else {
            self.invalidate_settled();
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

    /// Whether the component at `key` is still running.
    pub(crate) fn playing(&self, key: &str) -> bool {
        self.components.get(key).is_some_and(Component::playing)
    }
}

/// Adds `component`'s sample to the running recording, if any: a `quiet` one only keeps it
/// ticking, and a changing one makes the paint unreplayable, so collection stops.
fn note_sample(
    recording: &mut Option<AnimationRecord>,
    component: &Component,
    quiet: bool,
    now: f64,
) {
    let Some(record) = recording.as_mut().filter(|record| !record.playing) else {
        return;
    };
    if record.holds_fades && !component.rendered && component.held() {
        let cadence = component.hud_cadence.unwrap_or_default();
        // Removed controls keep their last layout without ticking. Its timestamp may be stale.
        let retry = cadence.next(clock_millis(now)) as f64 / 1_000.0;
        record.render_retry = Some(record.render_retry.map_or(retry, |old| old.min(retry)));
    }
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
            hud_cadence: None,
            pace_cells: false,
            touched: true,
            first_replay: 0,
            destroyed: false,
            cued: None,
        }
    }

    /// Tick once per clock value, even when several draw nodes share this component.
    fn sample(
        &mut self,
        now: f64,
        event_fired: bool,
        events: &mut Vec<AnimEvent>,
        destroyed: &mut BTreeMap<String, DestroyedRoot>,
    ) -> Written {
        self.touched = true;
        let dt = now - self.last;
        if dt > 0.0 {
            let previous = std::mem::replace(&mut self.last, now);
            if event_fired {
                // A new play or reset can change the first write inside a motion sample.
                self.tick(dt, events, destroyed);
            } else {
                self.advance(previous, dt, events, destroyed);
            }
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
    /// With `fades_hold`, replay checks the actual writes after ticking.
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
                State::Playing if node.kind == AnimKind::Wait => {
                    // Each head that reached a shared wait advances it.
                    let heads = self.active.iter().filter(|head| head.node == index).count();
                    self.last + remaining(node, instance.elapsed) / heads as f64
                }
                State::Playing | State::WaitRender if fades_hold => f64::INFINITY,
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
}

/// Recover the caller's millisecond clock at floating-point grid edges.
fn clock_millis(seconds: f64) -> u64 {
    ((seconds + END_SLACK) * 1_000.0) as u64
}

mod patches;
mod preview;
mod settled;
#[cfg(test)]
mod tests;
mod tick;
mod transition;
