//! Animated lengths layout reads instead of a control's authored `size` and `offset`,
//! and the measurements the next tick must drop to lay them out incrementally.
//!
//! A control's length only reaches measurements of that control and its ancestors: every
//! other memo is keyed by the extent it was measured under.

use std::cell::RefCell;

use super::measure::{Addresses, Key, Memo, PlaceKey};
use super::reuse::ROOT;
use super::{Axis, ResolvedControl, axis_index};
use crate::expr::Length;

thread_local! {
    static LIVE: RefCell<Geometry> = RefCell::new(Geometry::default());
}

/// One control's sampled lengths; an absent one leaves its authored rule in force.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Lengths {
    pub(crate) size: Option<[Length; 2]>,
    pub(crate) offset: Option<[Length; 2]>,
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

    /// Takes what a tick must drop; everything measured from now on is logged.
    pub(super) fn tick(&mut self) -> Vec<Entry> {
        self.sampled = true;
        std::mem::take(&mut self.log)
    }

    /// Forgets log entries whose measurements every scroll bar change already drops.
    pub(super) fn keep_natural(&mut self) {
        self.log.retain(|entry| matches!(entry, Entry::Natural(_)));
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

    pub(super) fn is_empty(&self) -> bool {
        self.hot.is_empty()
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

pub(super) fn swap(geometry: &mut Geometry) {
    LIVE.with(|live| std::mem::swap(&mut *live.borrow_mut(), geometry));
}

pub(super) fn reset() {
    LIVE.with(|live| *live.borrow_mut() = Geometry::default());
}

/// [`Geometry::move_root`] for the layout in progress.
pub(super) fn move_root(from: usize, to: usize) {
    LIVE.with(|live| live.borrow_mut().move_root(from, to));
}

/// [`Geometry::keep_natural`] for the layout in progress.
pub(super) fn keep_natural() {
    LIVE.with(|live| live.borrow_mut().keep_natural());
}

/// Notes a measurement the layout in progress just stored.
pub(super) fn note(entry: Entry) {
    LIVE.with(|live| live.borrow_mut().note(entry));
}

/// `read` over the control's animated lengths, `None` when animation does not place it.
fn lengths<R>(control: &ResolvedControl, read: impl FnOnce(&Lengths) -> R) -> Option<R> {
    LIVE.with(|live| {
        let live = live.borrow();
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
pub(crate) fn drives(control: &ResolvedControl) -> bool {
    lengths(control, |_| ()).is_some()
}
