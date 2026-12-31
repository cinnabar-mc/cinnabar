//! Animated lengths layout reads instead of a control's authored `size` and `offset`,
//! and the measurements the next tick must drop to lay them out incrementally.
//!
//! A control's length only reaches measurements of that control and its ancestors: every
//! other memo is keyed by the extent it was measured under.

use std::{collections::BTreeMap, ops::Bound, sync::Arc};

use super::measure::{self, Addresses, Key, Memo, PlaceKey};
use super::reuse::ROOT;
use super::{Axis, LayoutEnv, ResolvedControl, axis_index};
use crate::anim::{Animator, ControlAnims, Motion, NodeAnim, Track};
use crate::emit::StateGate;
use crate::expr::Length;
use crate::state::ViewState;

/// One control's sampled lengths; an absent one leaves its authored rule in force.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Lengths {
    pub(crate) size: Option<[Length; 2]>,
    pub(crate) offset: Option<[Length; 2]>,
}

/// The animated controls a screen's layouts placed, by the record keys from the root to each.
/// Siblings share one allocation, so key order is document order.
pub(super) type Programs = BTreeMap<Box<[usize]>, Program>;

/// A control whose size or offset animation layout may apply.
pub(super) struct Program {
    track: Track,
    /// Whether the last layout showed it before applying interaction gates.
    shown: bool,
    /// Layout reads its lengths, so `track` keeps the endpoints it has.
    driven: bool,
    /// The next layout must take its lengths.
    pending: bool,
    /// Interaction states that can show this control without a fresh layout.
    gates: Vec<StateGate>,
}

impl Program {
    fn new(own: &Arc<ControlAnims>, gates: &[StateGate]) -> Self {
        Self {
            track: Track::new(own),
            shown: true,
            driven: false,
            pending: false,
            gates: gates.to_vec(),
        }
    }

    /// Samples the animation at `now`. One that has written nothing yet needs no layout.
    pub(super) fn sample(
        &mut self,
        animator: &mut Animator,
        now: f64,
        clocks: Option<&BTreeMap<String, f64>>,
        env: &LayoutEnv,
        view: &ViewState,
        skipped: &mut u64,
    ) {
        let paint = self.return_to_paint();
        let shown = self.shown && !paint && self.gates.iter().all(|gate| gate.shown(view));
        if shown {
            // Paint keeps a removal alive only through what it draws.
            animator.hides(&self.track.authored().key, clocks);
        }
        let changed = self
            .track
            .sample(animator, now, clocks, env.textures, shown, skipped);
        self.pending = changed || paint || (!self.driven && self.track.written());
    }

    pub(super) fn pending(&self) -> bool {
        self.pending
    }

    /// Whether the last layout read its authored lengths.
    pub(super) fn authored(&self) -> bool {
        !self.driven
    }

    /// Whether layout must return the control to its authored lengths and forget the program.
    pub(super) fn return_to_paint(&self) -> bool {
        paint_only(self.track.authored(), &self.gates)
    }

    /// The lengths the next layout must read, once.
    pub(super) fn take(&mut self) -> Option<Lengths> {
        if !std::mem::take(&mut self.pending) {
            return None;
        }
        self.driven = true;
        Some(self.track.lengths().clone())
    }
}

/// Paint can scale a state child from its authored box unless an axis starts collapsed.
/// In that case layout must grow the box, its descendants and their clips together.
fn paint_only(own: &ControlAnims, gates: &[StateGate]) -> bool {
    let collapsed = own.rect[2] <= 0.0 || own.rect[3] <= 0.0;
    !gates.is_empty() && (!collapsed || own.size_motion != Motion::Placeable)
}

/// Notes the control at the end of `trail` and the states that show it. Endpoints come
/// only from a layout that read its authored lengths.
pub(super) fn record(
    programs: &mut Programs,
    trail: &[usize],
    anim: Option<&NodeAnim>,
    shown: bool,
    gates: &[StateGate],
) {
    let Some((anim, own)) = anim.and_then(|anim| Some((anim, anim.own.as_ref()?))) else {
        return;
    };
    let gates = if gates.iter().any(|gate| gate.mask != u8::MAX) {
        gates
    } else {
        &[]
    };
    if own.laid_out() {
        if let Some(program) = programs.get_mut(trail) {
            program.shown = shown;
            gates.clone_into(&mut program.gates);
        }
    } else if let Some(own) = anim
        .placeable()
        .filter(|own| shown && !paint_only(own, gates))
    {
        programs.insert(trail.into(), Program::new(own, gates));
    } else {
        programs.remove(trail);
    }
}

/// Stops the animations below the control at the end of `trail` that a culling layout reached
/// through none of its `placed` children: hidden, or a grid cell far
/// from the view.
pub(super) fn hide_unplaced(
    programs: &mut Programs,
    trail: &[usize],
    placed: impl Iterator<Item = usize>,
) {
    let below = (Bound::Excluded(trail), Bound::Unbounded);
    let mut below = programs
        .range::<[usize], _>(below)
        .take_while(|(key, _)| key.starts_with(trail))
        .peekable();
    if below.peek().is_none() {
        return;
    }
    let placed: Addresses = placed.collect();
    let unplaced: Vec<_> = below
        .filter(|(key, _)| !placed.contains(&key[trail.len()]))
        .map(|(key, _)| key.clone())
        .collect();
    for key in unplaced {
        match programs.get_mut(&key) {
            Some(program) if program.driven => program.shown = false,
            _ => {
                programs.remove(&key);
            }
        }
    }
}

/// A memo entry whose extent an animation may never produce again.
#[derive(Clone, Copy)]
pub(super) enum Entry {
    Children(Key),
    Natural(Key),
    Sizes(Key),
    Placed(PlaceKey),
}

impl Entry {
    fn address(self) -> usize {
        match self {
            Self::Children(key) | Self::Natural(key) | Self::Sizes(key) => key.0,
            Self::Placed(key) => key.0,
        }
    }
}

/// The animated controls of one tree, empty for every other tree.
#[derive(Default)]
pub(super) struct Geometry {
    /// By control address. Paint leaves a control with any entry, even an empty one, where
    /// layout puts it.
    writes: Memo<usize, Lengths>,
    /// Animated controls and their ancestors.
    hot: Addresses,
    /// What the next tick must drop.
    log: Vec<Entry>,
    /// Lengths were sampled, so any new measurement may hold a passing extent.
    sampled: bool,
}

impl Geometry {
    /// Animates the control at the end of `trail`, whose authored lengths hold until a write.
    pub(super) fn drive(&mut self, trail: impl Iterator<Item = usize>) {
        let mut control = ROOT;
        for address in trail {
            self.hot.insert(address);
            control = address;
        }
        self.writes.insert(control, Lengths::default());
    }

    pub(super) fn write(&mut self, control: usize, lengths: Lengths) {
        self.writes.insert(control, lengths);
    }

    /// Leaves `control` to paint.
    pub(super) fn undrive(&mut self, control: usize) {
        self.writes.remove(&control);
        if self.writes.is_empty() {
            self.hot.clear();
        }
    }

    /// Whether layout reads the lengths of any of `controls`.
    pub(super) fn drives_any(&self, controls: &Addresses) -> bool {
        self.writes.keys().any(|control| controls.contains(control))
    }

    /// Returns every control to its authored lengths; yields the animated ones and their
    /// ancestors, whose measurements and placements no longer hold.
    pub(super) fn release(&mut self) -> Addresses {
        std::mem::take(self).hot
    }

    /// Forgets log entries of `controls`, whose measurements are gone.
    pub(super) fn forget(&mut self, controls: &Addresses) {
        self.log
            .retain(|entry| !controls.contains(&entry.address()));
    }

    /// Takes what a tick must drop; everything measured from now on is logged.
    pub(super) fn tick(&mut self) -> Vec<Entry> {
        self.sampled = true;
        std::mem::take(&mut self.log)
    }

    /// A panel visibility change drops only its ancestors' dimensional measurements.
    pub(super) fn forget_panel(&mut self, affected: &Addresses) {
        self.log.retain(|entry| {
            matches!(entry, Entry::Natural(_)) || !affected.contains(&entry.address())
        });
    }

    /// Follows the root, whose old entries are gone, to its new address.
    pub(super) fn move_root(&mut self, from: usize, to: usize) {
        if !self.hot.remove(&from) {
            return;
        }
        self.hot.insert(to);
        if let Some(lengths) = self.writes.remove(&from) {
            self.writes.insert(to, lengths);
        }
        self.log.retain(|entry| entry.address() != from);
    }

    fn note(&mut self, entry: Entry) {
        if !self.hot.is_empty() && (self.sampled || self.hot.contains(&entry.address())) {
            self.log.push(entry);
        }
    }

    #[cfg(test)]
    pub(super) fn retained_entries(&self) -> usize {
        self.writes.len() + self.hot.len() + self.log.len()
    }
}

/// The record keys along `path`, from the root to the control it names.
pub(super) fn trail<'a>(
    root: &'a ResolvedControl,
    path: &'a [usize],
) -> impl Iterator<Item = usize> + 'a {
    let mut at = root;
    std::iter::once(ROOT).chain(path.iter().map(move |&index| {
        at = &at.children[index];
        std::ptr::from_ref(at).addr()
    }))
}

/// [`Geometry::move_root`] for the layout in progress.
pub(super) fn move_root(from: usize, to: usize) {
    measure::with_geometry_mut(|live| live.move_root(from, to));
}

/// Notes a measurement the layout in progress just stored.
pub(super) fn note(entry: Entry) {
    measure::with_geometry_mut(|live| live.note(entry));
}

/// `read` over the control's animated lengths, `None` when animation does not place it.
fn lengths<R>(control: &ResolvedControl, read: impl FnOnce(&Lengths) -> R) -> Option<R> {
    measure::with_geometry(|live| {
        if live.writes.is_empty() {
            return None;
        }
        live.writes
            .get(&std::ptr::from_ref(control).addr())
            .map(read)
    })
}

/// The sampled size on `axis`, in place of the authored rule.
pub(super) fn size(control: &ResolvedControl, axis: Axis) -> Option<Length> {
    lengths(control, |lengths| {
        let size = lengths.size.as_ref()?;
        Some(size[axis_index(axis)].clone())
    })
    .flatten()
}

/// The sampled offset, in place of the authored rule.
pub(super) fn offset(control: &ResolvedControl) -> Option<[Length; 2]> {
    lengths(control, |lengths| lengths.offset.clone()).flatten()
}

/// Whether layout places the control by its animation, so paint must not move it again.
pub(super) fn drives(control: &ResolvedControl) -> bool {
    lengths(control, |_| ()).is_some()
}
