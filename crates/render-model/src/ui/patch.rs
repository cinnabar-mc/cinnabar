//! Each retired array remembers which spans it missed while readers held it.

use std::sync::Weak;

use super::{Arc, Range, UiRenderVertex, Zeroable, is_drawable, is_model_vertex};

type Vertices = Arc<[UiRenderVertex]>;

/// Publishes immutable UI vertex snapshots. Only buffers with no remaining readers are reused.
#[derive(Default)]
pub struct UiVertexBuffers {
    slots: Vec<Slot>,
    dirty: Vec<Range<usize>>,
    current: Option<usize>,
    /// Pins the checked base's identity until the next write, without keeping the frame alive.
    checked_base: Option<Weak<[UiRenderVertex]>>,
    #[cfg(test)]
    copied: usize,
}

struct Slot {
    vertices: Vertices,
    missed: Vec<Range<usize>>,
    complete: bool,
}

impl UiVertexBuffers {
    /// Only the last patch can certify drawable vertices with unchanged bone addresses.
    pub(super) fn checked(&self, before: &Vertices, after: &Vertices) -> bool {
        self.current
            .is_some_and(|index| Arc::ptr_eq(&self.slots[index].vertices, after))
            && self
                .checked_base
                .as_ref()
                .is_some_and(|base| std::ptr::eq(base.as_ptr(), Arc::as_ptr(before)))
    }

    /// Only an array with no readers, including weak readers, may be written.
    fn acquire(&mut self, len: usize) -> usize {
        self.checked_base = None;
        if let Some(index) = self.slots.iter_mut().position(|slot| {
            slot.vertices.len() == len && Arc::get_mut(&mut slot.vertices).is_some()
        }) {
            return index;
        }
        if self.slots.len() == crate::frame_buffers::CACHED_BUFFERS {
            self.slots.remove(0);
        }
        self.slots.push(Slot {
            vertices: vec![UiRenderVertex::zeroed(); len].into(),
            missed: Vec::new(),
            complete: false,
        });
        self.slots.len() - 1
    }

    /// Starts a new topology. A failed fill leaves all previously published arrays intact.
    pub fn write<E>(
        &mut self,
        len: usize,
        fill: impl FnOnce(&mut [UiRenderVertex]) -> Result<(), E>,
    ) -> Result<Vertices, E> {
        let index = self.acquire(len);
        self.current = None;
        for slot in &mut self.slots {
            slot.complete = false;
            slot.missed.clear();
        }
        let slot = &mut self.slots[index];
        fill(Arc::get_mut(&mut slot.vertices).expect("exclusive frame storage"))?;
        slot.complete = true;
        self.current = Some(index);
        Ok(Arc::clone(&slot.vertices))
    }

    /// Replaces only the given spans. A different base or a new reader slot needs one full seed.
    pub fn patch<E>(
        &mut self,
        previous: &Vertices,
        ranges: &[Range<usize>],
        mut vertex: impl FnMut(usize) -> Result<UiRenderVertex, E>,
    ) -> Result<Vertices, E> {
        let follows = self
            .current
            .is_some_and(|index| Arc::ptr_eq(&self.slots[index].vertices, previous));
        let index = self.acquire(previous.len());
        self.current = None;
        let slot = &mut self.slots[index];
        let output = Arc::get_mut(&mut slot.vertices).expect("exclusive frame storage");
        let catch_up = follows && std::mem::take(&mut slot.complete);
        #[cfg(test)]
        {
            self.copied = 0;
        }
        if catch_up {
            if slot.missed == ranges {
                slot.missed.clear();
            }
            for range in slot.missed.drain(..) {
                output[range.clone()].copy_from_slice(&previous[range.clone()]);
                #[cfg(test)]
                {
                    self.copied += range.len();
                }
            }
        } else {
            output.copy_from_slice(previous);
            #[cfg(test)]
            {
                self.copied = previous.len();
            }
        }
        let mut checked = true;
        for range in ranges {
            for at in range.clone() {
                let next = vertex(at)?;
                let old = &previous[at];
                checked &= is_drawable(&next)
                    && (!is_model_vertex(&next)
                        || (is_model_vertex(old) && old.clip_w == next.clip_w));
                output[at] = next;
            }
        }
        let vertices = Arc::clone(&slot.vertices);
        for (other, slot) in self.slots.iter_mut().enumerate() {
            if index == other || !follows {
                slot.complete = index == other;
                slot.missed.clear();
            } else if slot.complete {
                slot.miss(ranges);
            }
        }
        self.current = Some(index);
        self.checked_base = checked.then(|| Arc::downgrade(previous));
        self.dirty.clear();
        if checked {
            merge_ranges(&mut self.dirty, ranges);
        }
        Ok(vertices)
    }
}

impl Slot {
    /// Keep disjoint edits separate and bound history by the number of vertices.
    fn miss(&mut self, ranges: &[Range<usize>]) {
        merge_ranges(&mut self.missed, ranges);
    }
}

/// Retains a sorted union, even for overlapping or unordered producer edits.
fn merge_ranges(missed: &mut Vec<Range<usize>>, ranges: &[Range<usize>]) {
    missed.extend(ranges.iter().filter(|range| !range.is_empty()).cloned());
    missed.sort_unstable_by_key(|range| range.start);
    missed.dedup_by(|later, earlier| {
        if later.start > earlier.end {
            return false;
        }
        earlier.end = earlier.end.max(later.end);
        true
    });
}

// The base stays alive until extraction. Neither endpoint retains a chain of prior patches.
#[derive(Clone, Debug, Default)]
pub(super) struct PublishedPatch(Option<Endpoints>);

#[derive(Clone, Debug)]
struct Endpoints {
    base: Arc<super::UiRenderInput>,
    after: Weak<super::UiRenderInput>,
    ranges: Arc<[Range<usize>]>,
}

impl PartialEq for PublishedPatch {
    /// Scene identity depends only on the publication.
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl PublishedPatch {
    /// Geometry and all texture addresses must still belong to the checked base.
    pub(super) fn new(
        previous: Option<&Arc<super::UiRenderInput>>,
        next: &super::UiRenderInput,
        producer: Option<&UiVertexBuffers>,
    ) -> Self {
        let (Some(previous), Some(producer)) = (previous, producer) else {
            return Self::default();
        };
        if !next.shares_topology(previous) || !producer.checked(&previous.vertices, &next.vertices)
        {
            return Self::default();
        }
        Self(Some(Endpoints {
            base: previous.clone(),
            after: Weak::new(),
            ranges: producer.dirty.as_slice().into(),
        }))
    }

    /// Pins the admitted header's identity without keeping a replaced publication alive.
    pub(super) fn bind(&mut self, current: &Arc<super::UiRenderInput>) {
        if let Some(Endpoints { after, .. }) = &mut self.0 {
            *after = Arc::downgrade(current);
        }
    }
}

impl super::UiRenderScene {
    /// Returns validated vertex edits only for the same topology and exact admitted endpoints.
    pub fn dirty_vertices(&self, previous: &Arc<super::UiRenderInput>) -> Option<&[Range<usize>]> {
        let Endpoints {
            base,
            after,
            ranges,
        } = self.patch.0.as_ref()?;
        (Arc::ptr_eq(base, previous)
            && std::ptr::eq(after.as_ptr(), Arc::as_ptr(self.input.as_ref()?)))
        .then_some(ranges)
    }
}

impl crate::FontAtlasFrame {
    /// Updates resident sources in place. The caller must verify unchanged topology and glyph UVs.
    pub fn patch_vertices(
        &mut self,
        input: &super::UiRenderInput,
        ranges: &[Range<usize>],
    ) -> bool {
        if self.dropped_changed()
            || self.dropped_glyphs() != 0
            || self.previous_vertices.len() != input.vertices.len()
            || ranges
                .iter()
                .any(|range| range.end > input.vertices.len() || range.start > range.end)
        {
            return false;
        }
        for range in ranges {
            for i in range.clone() {
                self.previous_vertices[i].source = input.vertices[i];
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiny_patches_repair_only_missed_spans_even_with_a_retained_reader() {
        let mut buffers = UiVertexBuffers::default();
        let mut fresh = vec![UiRenderVertex::zeroed(); 20_000];
        let mut current = buffers
            .write(fresh.len(), |out| {
                out.copy_from_slice(&fresh);
                Ok::<_, ()>(())
            })
            .unwrap();
        let held = Arc::clone(&current);
        for (frame, start) in [0, 19_996, 800, 4_000, 10_000, 0].into_iter().enumerate() {
            let edit = start..start + 4;
            for vertex in &mut fresh[edit.clone()] {
                vertex.color[0] = frame as u8 + 1;
            }
            let mut written = 0;
            let next = buffers
                .patch(&current, std::slice::from_ref(&edit), |index| {
                    written += 1;
                    Ok::<_, ()>(fresh[index])
                })
                .unwrap();
            assert!(buffers.checked(&current, &next));
            assert!(!buffers.checked(&next, &current));
            assert!(!UiVertexBuffers::default().checked(&current, &next));
            if frame > 0 {
                assert!(!buffers.checked(&held, &next));
            }
            assert_eq!(&*next, fresh.as_slice());
            if frame >= 2 {
                let bytes = (buffers.copied + written) * size_of::<UiRenderVertex>();
                assert_eq!(bytes, 8 * size_of::<UiRenderVertex>());
            }
            current = next;
        }
        assert_eq!(held[0].color, [0; 4]);
        let failed = buffers.patch(&current, &[0..2, 4..6], |at| {
            if at == 1 {
                Err(())
            } else {
                Ok(UiRenderVertex::zeroed())
            }
        });
        assert!(failed.is_err());
        let mut next = buffers
            .patch(&current, &[5..6, 10..11], |at| Ok::<_, ()>(fresh[at]))
            .unwrap();
        assert_eq!(&*next, fresh.as_slice());
        Arc::make_mut(&mut next)[100].position[0] = f32::NAN;
        assert!(!buffers.checked(&current, &next));
    }
}
