//! Retains unchanged node output and merges fresh emissions in full-build draw order.

use std::ops::Range;

mod patch;

use super::{
    DrawCounts, TextEffects, UiDrawBatch, UiDrawList, UiError, UiNode, UiNodeId, UiTree, UiVertex,
    UiVisual,
    draw::{DrawSpace, emit_visual, is_empty},
    intersect, scale_rect,
};
use crate::{FormattingPalette, SafeArea, UiLimits, UiRect, UiScale};

/// What [`RetainedDraw::update`] changed in the list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DrawUpdate {
    /// Vertex ranges written again, in order. Unless `rebuilt`, everything outside them, and
    /// every index and batch, is as before.
    pub vertices: Vec<Range<usize>>,
    /// Indices or batches changed, so the whole list must be read again.
    pub rebuilt: bool,
    /// Nodes rewritten by direct vertex patches or fresh emission.
    pub emitted: usize,
}

/// One node in draw order: where it sits and what it emitted.
#[derive(Clone, Debug)]
struct Placed {
    /// Index of the node in the caller's node list.
    node: usize,
    parent: Option<usize>,
    /// One past the last draw position of this node's subtree.
    end: usize,
    bounds: UiRect,
    /// The clip handed down by the parent, before the node's own projection.
    inherited: UiRect,
    vertices: Range<usize>,
    indices: Range<usize>,
    /// This node's batches in [`RetainedDraw::runs`], before merging with its neighbours.
    runs: Range<usize>,
    counts: DrawCounts,
}

/// The inputs a list was built for, besides its nodes.
#[derive(Clone, Copy, PartialEq)]
struct Frame {
    viewport: UiRect,
    scale: UiScale,
    safe_area: SafeArea,
    palette: Option<FormattingPalette>,
}

/// A draw list with what each node contributed to it. It holds no nodes: each call passes the
/// node list the list was last drawn from.
pub struct RetainedDraw {
    frame: Frame,
    content: UiRect,
    /// Nodes in draw order.
    placed: Vec<Placed>,
    /// Each caller node's draw position.
    positions: Vec<usize>,
    /// Each node's own batches, index ranges relative to the node's first index.
    runs: Vec<UiDrawBatch>,
    counts: DrawCounts,
    list: UiDrawList,
    spare: Option<UiDrawList>,
    spare_runs: Vec<UiDrawBatch>,
    /// Contiguous unchanged layers in a topology rebuild, paired with their old first vertex.
    kept: Vec<(Range<usize>, usize)>,
    /// Repeated updates retain storage for dirty nodes and their replacement emissions.
    scratch: UpdateScratch,
    glyph_positions: Option<Vec<usize>>,
}

#[derive(Default)]
struct UpdateScratch {
    dirty: Vec<bool>,
    /// Each node retains its own buffers, independently of which other nodes changed.
    emissions: Vec<Scratch>,
    emitted: Vec<usize>,
}

/// One node's emission on its own, indices relative to its first vertex.
#[derive(Default)]
struct Scratch {
    vertices: Vec<UiVertex>,
    indices: Vec<u32>,
    batches: Vec<UiDrawBatch>,
}

impl RetainedDraw {
    /// Keeps each node's output from the same layout and drawing as a full `UiTree` build.
    pub fn build(
        nodes: &[UiNode],
        viewport: UiRect,
        scale: UiScale,
        safe_area: SafeArea,
        effects: TextEffects<'_>,
    ) -> Result<Self, UiError> {
        let mut tree = UiTree::new(nodes.to_vec())?;
        tree.layout(viewport, scale, safe_area)?;
        let frame = Frame {
            viewport,
            scale,
            safe_area,
            palette: effects.palette.copied(),
        };
        // A list the full build rejects reports that build's own error.
        Self::retain(&tree, nodes, frame, effects)
            .map_err(|error| tree.build_draw_list_with(effects).err().unwrap_or(error))
    }
    /// Retains each laid-out node and its independent draw runs.
    fn retain(
        tree: &UiTree,
        nodes: &[UiNode],
        frame: Frame,
        effects: TextEffects<'_>,
    ) -> Result<Self, UiError> {
        let layout = tree.frame.as_ref().ok_or(UiError::InvalidSafeViewport)?;
        let index_of: std::collections::BTreeMap<UiNodeId, usize> = nodes
            .iter()
            .enumerate()
            .map(|(index, node)| (node.id, index))
            .collect();
        let mut counts = DrawCounts::default();
        let mut placed: Vec<Placed> = Vec::with_capacity(nodes.len());
        let mut pending: Vec<(UiNodeId, UiRect, usize, Option<usize>)> = tree
            .roots
            .iter()
            .rev()
            .map(|id| (*id, layout.viewport, 0, None))
            .collect();
        // Draw positions whose subtrees are still being visited.
        let mut open: Vec<usize> = Vec::new();
        while let Some((id, inherited, clip_depth, parent)) = pending.pop() {
            while let Some(&last) = open.last() {
                if Some(last) == parent {
                    break;
                }
                placed[last].end = placed.len();
                open.pop();
            }
            let node = &tree.nodes[&id];
            let bounds = layout
                .bounds(id)
                .ok_or(UiError::MissingLayoutBounds { node: id })?;
            let clip = draw_clip(node, inherited)?;
            let space = DrawSpace::for_node(node, bounds, clip, layout.scale);
            let node_counts = DrawCounts::of(&node.visual, Some((bounds, space)))?;
            counts = counts.add(node_counts)?;
            let position = placed.len();
            placed.push(Placed {
                node: index_of[&id],
                parent,
                end: position + 1,
                bounds,
                inherited,
                vertices: 0..0,
                indices: 0..0,
                runs: 0..0,
                counts: node_counts,
            });
            open.push(position);
            let (child_clip, child_depth) = if node.clip_children {
                let actual = clip_depth
                    .checked_add(1)
                    .ok_or(UiError::DrawIndexOverflow)?;
                if actual > UiLimits::MAX_CLIP_DEPTH {
                    return Err(UiError::ClipDepthExceeded {
                        actual,
                        limit: UiLimits::MAX_CLIP_DEPTH,
                    });
                }
                (intersect(clip, bounds), actual)
            } else {
                (clip, clip_depth)
            };
            if let Some(children) = tree.children.get(&id) {
                pending.extend(
                    children
                        .iter()
                        .rev()
                        .map(|child| (*child, child_clip, child_depth, Some(position))),
                );
            }
        }
        while let Some(last) = open.pop() {
            placed[last].end = placed.len();
        }
        counts.budget()?;
        let mut positions = vec![0; nodes.len()];
        for (position, place) in placed.iter().enumerate() {
            positions[place.node] = position;
        }
        let mut retained = Self {
            frame,
            content: layout.viewport,
            placed,
            positions,
            runs: Vec::new(),
            counts,
            spare: None,
            spare_runs: Vec::new(),
            kept: Vec::new(),
            list: UiDrawList {
                revision: layout.revision,
                vertices: Vec::new(),
                indices: Vec::new(),
                batches: Vec::new(),
            },
            scratch: UpdateScratch::default(),
            glyph_positions: None,
        };
        let mut scratch = Scratch::default();
        for position in 0..retained.placed.len() {
            retained.emit(nodes, position, effects, &mut scratch)?;
            let place = &mut retained.placed[position];
            let vertex_start = retained.list.vertices.len();
            let index_start = retained.list.indices.len();
            let run_start = retained.runs.len();
            append(&mut retained.list, &mut retained.runs, scratch.emitted())?;
            place.vertices = vertex_start..retained.list.vertices.len();
            place.indices = index_start..retained.list.indices.len();
            place.runs = run_start..retained.runs.len();
        }
        check_limits(&retained.list)?;
        Ok(retained)
    }

    /// The current draw list.
    pub fn draw_list(&self) -> &UiDrawList {
        &self.list
    }

    /// After a rebuilt update, these ordered ranges can be copied from the previous
    /// publication at the given offsets when its physical scale is unchanged.
    pub fn kept_vertices(&self) -> &[(Range<usize>, usize)] {
        &self.kept
    }

    /// Returns a caller node's retained frame-space bounds after layout.
    pub fn node_bounds(&self, index: usize) -> Option<UiRect> {
        self.positions
            .get(index)
            .map(|position| self.placed[*position].bounds)
    }

    /// Re-emits changed nodes when the frame inputs match, updating `last`. Nodes may come, go or
    /// change shape while the list stays in draw order with ascending ids. Text with `§k` glyphs
    /// is emitted again on every call, since `effects` re-rolls it. On `None` the caller must
    /// discard this cache and build afresh.
    pub fn update(
        &mut self,
        last: &mut Vec<UiNode>,
        nodes: &[UiNode],
        viewport: UiRect,
        scale: UiScale,
        safe_area: SafeArea,
        effects: TextEffects<'_>,
    ) -> Option<DrawUpdate> {
        let frame = Frame {
            viewport,
            scale,
            safe_area,
            palette: effects.palette.copied(),
        };
        if frame != self.frame || last.len() != self.positions.len() {
            return None;
        }
        self.glyph_positions = None;
        if nodes.len() != last.len() {
            return self.reshape(last, nodes, effects);
        }
        let changed = nodes
            .iter()
            .zip(last.iter())
            .position(|(new, old)| obfuscated(new) || !same_emission(new, old));
        // An unchanged frame without `§k` text allocates nothing.
        let Some(first) = changed else {
            return Some(DrawUpdate::default());
        };
        // Draw positions to emit again: a moved node carries its subtree along.
        let mut scratch = std::mem::take(&mut self.scratch);
        let dirty = &mut scratch.dirty;
        dirty.resize(self.placed.len(), false);
        dirty.fill(false);
        scratch.emitted.clear();
        let mut moved = false;
        for (index, (new, old)) in nodes.iter().zip(last.iter()).enumerate().skip(first) {
            if index != first && !obfuscated(new) && same_emission(new, old) {
                continue;
            }
            if !same_shape(new, old) {
                self.scratch = scratch;
                return self.reshape(last, nodes, effects);
            }
            if matches!(new.visual, UiVisual::Mesh(_) | UiVisual::TintedMesh { .. })
                && new.world_projection.is_some()
            {
                return None;
            }
            let position = self.positions[index];
            let resized = new.bounds != old.bounds;
            moved |= resized;
            // Children inherit the origin and clip, not their parent's size.
            let end = if resized && (new.clip_children || new.bounds.min() != old.bounds.min()) {
                self.placed[position].end
            } else {
                position + 1
            };
            for (offset, marked) in dirty[position..end].iter_mut().enumerate() {
                if !*marked {
                    *marked = true;
                    scratch.emitted.push(position + offset);
                }
            }
        }
        // Input order may differ from draw order. Place parents before children,
        // then keep just the nodes that still need emission after direct patches.
        scratch.emitted.sort_unstable();
        if moved && self.relayout(nodes, &scratch.emitted).is_err() {
            return None;
        }
        let mut update = DrawUpdate::default();
        scratch.emitted.retain(|&position| {
            let place = &self.placed[position];
            let old = &mut last[place.node];
            let new = &nodes[place.node];
            // An ancestor's movement can change the inherited clip or glyph placement.
            let patched = !place.parent.is_some_and(|parent| dirty[parent])
                && place.end == position + 1
                && patch::apply(
                    old,
                    new,
                    place.bounds,
                    &mut self.list.vertices[place.vertices.clone()],
                    effects,
                    self.frame.scale.get(),
                );
            if patched {
                update.vertices.push(place.vertices.clone());
            }
            if old != new {
                old.clone_from(new);
            }
            !patched
        });
        update.emitted = update.vertices.len();
        self.emit_dirty(nodes, effects, scratch, update)
    }

    /// Re-rolls only obfuscated text in the exact node list this draw last retained. The caller
    /// must keep layout, palette and all other inputs fixed, and discard the draw on failure.
    pub fn reroll_text(
        &mut self,
        nodes: &[UiNode],
        effects: TextEffects<'_>,
    ) -> Option<DrawUpdate> {
        if nodes.len() != self.positions.len() || effects.palette.copied() != self.frame.palette {
            return None;
        }
        let mut scratch = std::mem::take(&mut self.scratch);
        scratch.emitted.clear();
        let glyphs = self.glyph_positions.get_or_insert_with(|| {
            self.placed
                .iter()
                .enumerate()
                .filter_map(|(position, place)| obfuscated(&nodes[place.node]).then_some(position))
                .collect()
        });
        let mut update = DrawUpdate::default();
        for &position in glyphs.iter() {
            let place = &self.placed[position];
            if patch::reroll(
                &nodes[place.node],
                &self.runs[place.runs.clone()],
                &mut self.list.vertices[place.vertices.clone()],
                effects,
            ) {
                update.vertices.push(place.vertices.clone());
            } else {
                scratch.emitted.push(position);
            }
        }
        update.emitted = update.vertices.len();
        self.emit_dirty(nodes, effects, scratch, update)
    }

    /// Replaces the dirty emissions after placement, admitting their aggregate before drawing.
    fn emit_dirty(
        &mut self,
        nodes: &[UiNode],
        effects: TextEffects<'_>,
        mut scratch: UpdateScratch,
        mut update: DrawUpdate,
    ) -> Option<DrawUpdate> {
        if scratch.emitted.is_empty() {
            self.scratch = scratch;
            return Some(update);
        }
        let mut counts = self.counts;
        for &position in &scratch.emitted {
            counts = subtract(counts, self.placed[position].counts);
        }
        for &position in &scratch.emitted {
            let place = &self.placed[position];
            let node = &nodes[place.node];
            let clip = draw_clip(node, place.inherited).ok()?;
            let space = DrawSpace::for_node(node, place.bounds, clip, self.frame.scale.get());
            let node_counts = DrawCounts::of(&node.visual, Some((place.bounds, space))).ok()?;
            counts = counts.add(node_counts).ok()?;
            self.placed[position].counts = node_counts;
        }
        // Admit the final aggregate before any replacement geometry is materialized.
        counts.budget().ok()?;
        scratch
            .emissions
            .resize_with(self.placed.len(), Scratch::default);
        for &position in &scratch.emitted {
            self.emit(nodes, position, effects, &mut scratch.emissions[position])
                .ok()?;
        }
        self.counts = counts;
        update.emitted += scratch.emitted.len();
        if scratch
            .emitted
            .iter()
            .all(|&position| self.same_footprint(position, &scratch.emissions[position]))
        {
            let mixed = !update.vertices.is_empty();
            for &position in &scratch.emitted {
                let range = self.placed[position].vertices.clone();
                if range.is_empty() {
                    continue;
                }
                self.list.vertices[range.clone()]
                    .copy_from_slice(&scratch.emissions[position].vertices);
                update.vertices.push(range);
            }
            if mixed {
                update.vertices.sort_unstable_by_key(|range| range.start);
            }
            self.scratch = scratch;
            return Some(update);
        }
        let result = self.splice(&scratch.emitted, &scratch.emissions, &update.vertices);
        self.scratch = scratch;
        result.ok()?;
        update.vertices.clear();
        update.rebuilt = true;
        Some(update)
    }

    /// Redraws a list whose nodes came, went or changed shape, keeping the output of every node
    /// that draws as before. `None` leaves this list and `last` as they were.
    fn reshape(
        &mut self,
        last: &mut Vec<UiNode>,
        nodes: &[UiNode],
        effects: TextEffects<'_>,
    ) -> Option<DrawUpdate> {
        let reshaped = self.place_reshaped(last, nodes)?;
        // Admit the aggregate before any geometry is materialized.
        let mut counts = DrawCounts::default();
        for node in &reshaped {
            counts = counts.add(node.place.counts).ok()?;
        }
        counts.budget().ok()?;
        self.kept.clear();
        let (mut list, mut runs) = self.replacement();
        let mut placed = Vec::with_capacity(nodes.len());
        let mut scratch = Scratch::default();
        let mut emitted = 0;
        for (Reshaped { mut place, keeps }, node) in reshaped.into_iter().zip(nodes) {
            let output = if let Some(kept) = keeps {
                let kept = &self.placed[kept];
                patch::keep(&mut self.kept, list.vertices.len(), &kept.vertices);
                Emitted {
                    vertices: &self.list.vertices[kept.vertices.clone()],
                    indices: &self.list.indices[kept.indices.clone()],
                    base: kept.vertices.start as u32,
                    batches: &self.runs[kept.runs.clone()],
                }
            } else {
                emit_placed(node, &place, self.frame.scale.get(), effects, &mut scratch).ok()?;
                emitted += 1;
                scratch.emitted()
            };
            let (vertices, indices, first_run) =
                (list.vertices.len(), list.indices.len(), runs.len());
            append(&mut list, &mut runs, output).ok()?;
            place.vertices = vertices..list.vertices.len();
            place.indices = indices..list.indices.len();
            place.runs = first_run..runs.len();
            placed.push(place);
        }
        check_limits(&list).ok()?;
        self.placed = placed;
        self.positions.clear();
        self.positions.extend(0..nodes.len());
        self.spare_runs = std::mem::replace(&mut self.runs, runs);
        self.counts = counts;
        self.spare = Some(std::mem::replace(&mut self.list, list));
        last.clear();
        last.extend_from_slice(nodes);
        Some(DrawUpdate {
            vertices: Vec::new(),
            rebuilt: true,
            emitted,
        })
    }

    /// Lays out `nodes` and pairs each with the node of `last` whose output it keeps; `None` when
    /// a full build would reject the list or draw it out of list order.
    fn place_reshaped(&self, last: &[UiNode], nodes: &[UiNode]) -> Option<Vec<Reshaped>> {
        if nodes.len() > UiLimits::MAX_NODES
            || nodes.iter().filter(|node| node.focusable).count() > UiLimits::MAX_FOCUSABLE
            || !self.positions.iter().copied().eq(0..self.placed.len())
        {
            return None;
        }
        let scale = self.frame.scale.get();
        // Track local shifts between edits as well as the final suffix displacement.
        let shift = last.len() as isize - nodes.len() as isize;
        let mut cursor = 0usize;
        let mut reshaped: Vec<Reshaped> = Vec::with_capacity(nodes.len());
        // Nodes whose subtrees are still open, innermost last, with the clip and depth of clips
        // their children draw under.
        let mut open: Vec<(usize, UiRect, usize)> = Vec::new();
        for (position, node) in nodes.iter().enumerate() {
            // Siblings draw in id order, so ascending ids under open parents draw in list order.
            if position > 0 && node.id <= nodes[position - 1].id {
                return None;
            }
            while let Some(&(innermost, ..)) = open.last()
                && Some(nodes[innermost].id) != node.parent
            {
                reshaped[innermost].place.end = position;
                open.pop();
            }
            let (parent, origin, inherited, clip_depth) = match open.last() {
                Some(&(parent, clip, depth)) => {
                    let origin = reshaped[parent].place.bounds.min();
                    (Some(parent), origin, clip, depth)
                }
                None if node.parent.is_none() => (None, self.content.min(), self.content, 0),
                None => return None,
            };
            let bounds = match node.world_projection {
                Some(projection) if !projection.is_valid() || is_mesh(node) => return None,
                Some(_) => node.bounds,
                None => scale_rect(node.bounds, origin, scale).ok()?,
            };
            let clip = draw_clip(node, inherited).ok()?;
            let keeps = [
                Some(cursor),
                Some(cursor + 1),
                Some(position),
                position.checked_add_signed(shift),
            ]
            .into_iter()
            .flatten()
            .find(|&kept| {
                last.get(kept).is_some_and(|old| draws_alike(node, old))
                    && self.placed[kept].bounds == bounds
                    && self.placed[kept].inherited == inherited
            });
            if let Some(kept) = keeps {
                cursor = kept + 1;
            }
            let counts = match keeps {
                Some(kept) => self.placed[kept].counts,
                None => {
                    let space = DrawSpace::for_node(node, bounds, clip, scale);
                    DrawCounts::of(&node.visual, Some((bounds, space))).ok()?
                }
            };
            reshaped.push(Reshaped {
                place: Placed {
                    node: position,
                    parent,
                    end: position + 1,
                    bounds,
                    inherited,
                    vertices: 0..0,
                    indices: 0..0,
                    runs: 0..0,
                    counts,
                },
                keeps,
            });
            if !node.clip_children {
                open.push((position, clip, clip_depth));
            } else if clip_depth < UiLimits::MAX_CLIP_DEPTH {
                open.push((position, intersect(clip, bounds), clip_depth + 1));
            } else {
                return None;
            }
        }
        for (innermost, ..) in open {
            reshaped[innermost].place.end = nodes.len();
        }
        Some(reshaped)
    }

    /// Places the dirty subtrees again from their parents' bounds and clips.
    fn relayout(&mut self, nodes: &[UiNode], positions: &[usize]) -> Result<(), UiError> {
        let scale = self.frame.scale.get();
        for &position in positions {
            let place = &self.placed[position];
            let node = &nodes[place.node];
            let (origin, inherited) = match place.parent {
                Some(parent) => {
                    let parent_place = &self.placed[parent];
                    let parent_node = &nodes[parent_place.node];
                    let clip = draw_clip(parent_node, parent_place.inherited)?;
                    let child_clip = if parent_node.clip_children {
                        intersect(clip, parent_place.bounds)
                    } else {
                        clip
                    };
                    (parent_place.bounds.min(), child_clip)
                }
                None => (self.content.min(), self.content),
            };
            let bounds = if node.world_projection.is_some() {
                node.bounds
            } else {
                scale_rect(node.bounds, origin, scale)?
            };
            let place = &mut self.placed[position];
            place.bounds = bounds;
            place.inherited = inherited;
        }
        Ok(())
    }

    /// Emits the node at draw `position` on its own into `scratch`.
    fn emit(
        &self,
        nodes: &[UiNode],
        position: usize,
        effects: TextEffects<'_>,
        scratch: &mut Scratch,
    ) -> Result<(), UiError> {
        let place = &self.placed[position];
        emit_placed(
            &nodes[place.node],
            place,
            self.frame.scale.get(),
            effects,
            scratch,
        )
    }

    /// Whether a fresh emission fills exactly the vertices, indices and batches the node had.
    fn same_footprint(&self, position: usize, scratch: &Scratch) -> bool {
        let place = &self.placed[position];
        let base = place.vertices.start as u32;
        scratch.vertices.len() == place.vertices.len()
            && scratch.indices.len() == place.indices.len()
            && scratch
                .indices
                .iter()
                .zip(&self.list.indices[place.indices.clone()])
                .all(|(local, global)| local + base == *global)
            && scratch.batches[..] == self.runs[place.runs.clone()]
    }

    /// Keep four glyphs of growth in the spare buffers without padding any draw.
    fn replacement(&mut self) -> (UiDrawList, Vec<UiDrawBatch>) {
        let mut list = self.spare.take().unwrap_or_else(|| UiDrawList {
            revision: self.list.revision,
            vertices: Vec::new(),
            indices: Vec::new(),
            batches: Vec::new(),
        });
        list.revision = self.list.revision;
        list.vertices.clear();
        list.indices.clear();
        list.batches.clear();
        list.vertices
            .reserve_exact((self.list.vertices.len() + 4 * 4).min(UiLimits::MAX_UI_VERTICES));
        list.indices
            .reserve_exact((self.list.indices.len() + 4 * 6).min(UiLimits::MAX_UI_INDICES));
        list.batches.reserve(self.list.batches.len());
        let mut runs = std::mem::take(&mut self.spare_runs);
        runs.clear();
        runs.reserve(self.runs.len());
        (list, runs)
    }

    /// Rebuilds the list from unchanged nodes' output and the fresh emissions, in draw order.
    fn splice(
        &mut self,
        emitted: &[usize],
        emissions: &[Scratch],
        patched: &[Range<usize>],
    ) -> Result<(), UiError> {
        self.kept.clear();
        let mut patches = patched.iter().peekable();
        let mut fresh = emitted.iter().peekable();
        let (list, runs) = self.replacement();
        let old_list = std::mem::replace(&mut self.list, list);
        let old_runs = std::mem::replace(&mut self.runs, runs);
        for position in 0..self.placed.len() {
            let vertex_start = self.list.vertices.len();
            let index_start = self.list.indices.len();
            let run_start = self.runs.len();
            let place = &self.placed[position];
            let next = fresh.next_if(|next| **next == position);
            if next.is_none()
                && !place.vertices.is_empty()
                && patches.next_if(|range| **range == place.vertices).is_none()
            {
                patch::keep(&mut self.kept, vertex_start, &place.vertices);
            }
            let emitted = match next {
                Some(&position) => emissions[position].emitted(),
                None => Emitted {
                    vertices: &old_list.vertices[place.vertices.clone()],
                    indices: &old_list.indices[place.indices.clone()],
                    base: place.vertices.start as u32,
                    batches: &old_runs[place.runs.clone()],
                },
            };
            append(&mut self.list, &mut self.runs, emitted)?;
            let place = &mut self.placed[position];
            place.vertices = vertex_start..self.list.vertices.len();
            place.indices = index_start..self.list.indices.len();
            place.runs = run_start..self.runs.len();
        }
        self.spare = Some(old_list);
        self.spare_runs = old_runs;
        check_limits(&self.list)
    }
}

impl Scratch {
    /// Borrows one node's output with local indices.
    fn emitted(&self) -> Emitted<'_> {
        Emitted {
            vertices: &self.vertices,
            indices: &self.indices,
            base: 0,
            batches: &self.batches,
        }
    }
}

/// A node of a list with another shape.
struct Reshaped {
    place: Placed,
    /// The last list's node whose output it repeats; none when it must be emitted.
    keeps: Option<usize>,
}

/// Emits `node`, laid out at `place`, on its own into `scratch`.
fn emit_placed(
    node: &UiNode,
    place: &Placed,
    scale: f32,
    effects: TextEffects<'_>,
    scratch: &mut Scratch,
) -> Result<(), UiError> {
    scratch.vertices.clear();
    scratch.indices.clear();
    scratch.batches.clear();
    let clip = draw_clip(node, place.inherited)?;
    if is_empty(clip) {
        return Ok(());
    }
    emit_visual(
        &node.visual,
        place.bounds,
        DrawSpace::for_node(node, place.bounds, clip, scale),
        effects,
        &mut scratch.vertices,
        &mut scratch.indices,
        &mut scratch.batches,
    )
}

/// Whether `new` emits what `old` did when laid out at the same bounds under the same clip. A
/// mesh's batches carry its node's id.
fn draws_alike(new: &UiNode, old: &UiNode) -> bool {
    (new.id == old.id || !is_mesh(new))
        && new.viewport_clip == old.viewport_clip
        && new.world_projection == old.world_projection
        && new.transform == old.transform
        && new.filter_group == old.filter_group
        && new.visual == old.visual
        && !obfuscated(new)
}

fn is_mesh(node: &UiNode) -> bool {
    matches!(node.visual, UiVisual::Mesh(_) | UiVisual::TintedMesh { .. })
}

/// Whether two nodes differ at most in bounds and visual.
fn same_shape(new: &UiNode, old: &UiNode) -> bool {
    new.id == old.id
        && new.parent == old.parent
        && new.focusable == old.focusable
        && new.navigation_order == old.navigation_order
        && new.clip_children == old.clip_children
        && new.viewport_clip == old.viewport_clip
        && new.world_projection == old.world_projection
}

/// A model's uniform tint changes its palette while leaving its emitted vertex stream intact.
fn same_emission(new: &UiNode, old: &UiNode) -> bool {
    if new == old {
        return true;
    }
    let (UiVisual::TintedMesh { mesh: new_mesh, .. }, UiVisual::TintedMesh { mesh: old_mesh, .. }) =
        (&new.visual, &old.visual)
    else {
        return false;
    };
    if !new_mesh.is_skinned() || !old_mesh.is_skinned() || new_mesh != old_mesh {
        return false;
    }
    let mut geometry = old.clone();
    geometry.visual = new.visual.clone();
    *new == geometry
}

/// Whether the node draws `§k` text, whose glyphs [`TextEffects`] re-rolls on every emission.
fn obfuscated(node: &UiNode) -> bool {
    match &node.visual {
        UiVisual::Text { layout, .. } | UiVisual::RotatedText { layout, .. } => layout.obfuscated(),
        _ => false,
    }
}

/// The clip a node draws under: its projection's viewport, else what its parent hands down.
fn draw_clip(node: &UiNode, inherited: UiRect) -> Result<UiRect, UiError> {
    match node.world_projection {
        Some(projection) => projection
            .viewport_clip()
            .map_err(|_| UiError::InvalidWorldProjection { node: node.id }),
        None => Ok(node.viewport_clip.unwrap_or(inherited)),
    }
}

/// One node's output: its vertices, its indices counted from `base`, and its own batches with
/// index ranges relative to its first index.
struct Emitted<'a> {
    vertices: &'a [UiVertex],
    indices: &'a [u32],
    base: u32,
    batches: &'a [UiDrawBatch],
}

/// Appends one node's output at the end of `list`, merging its first batch into the list's
/// last exactly as emitting in place would.
fn append(
    list: &mut UiDrawList,
    runs: &mut Vec<UiDrawBatch>,
    emitted: Emitted<'_>,
) -> Result<(), UiError> {
    let start = u32::try_from(list.vertices.len()).map_err(|_| UiError::DrawIndexOverflow)?;
    let index_base = u32::try_from(list.indices.len()).map_err(|_| UiError::DrawIndexOverflow)?;
    list.vertices.extend_from_slice(emitted.vertices);
    list.indices.extend(
        emitted
            .indices
            .iter()
            .map(|index| index - emitted.base + start),
    );
    for batch in emitted.batches {
        runs.push(batch.clone());
        let range = batch.index_range.start + index_base..batch.index_range.end + index_base;
        if let Some(last) = list.batches.last_mut()
            && batch.isolated_depth_scope.is_none()
            && last.isolated_depth_scope.is_none()
            && last.texture_page == batch.texture_page
            && last.clip == batch.clip
            && last.blend == batch.blend
            && last.depth_test == batch.depth_test
            && last.depth_write == batch.depth_write
            && last.world_projection == batch.world_projection
            && last.filter_group == batch.filter_group
            && last.index_range.end == range.start
        {
            last.index_range.end = range.end;
            continue;
        }
        list.batches.push(UiDrawBatch {
            index_range: range,
            ..batch.clone()
        });
    }
    Ok(())
}

/// Rejects a list a full build could not have produced, so the caller builds it afresh.
fn check_limits(list: &UiDrawList) -> Result<(), UiError> {
    if list.vertices.len() > UiLimits::MAX_UI_VERTICES {
        return Err(UiError::VertexLimitExceeded {
            actual: list.vertices.len(),
            limit: UiLimits::MAX_UI_VERTICES,
        });
    }
    if list.indices.len() > UiLimits::MAX_UI_INDICES {
        return Err(UiError::IndexLimitExceeded {
            actual: list.indices.len(),
            limit: UiLimits::MAX_UI_INDICES,
        });
    }
    if list.batches.len() > UiLimits::MAX_DRAW_BATCHES {
        return Err(UiError::DrawBatchLimitExceeded {
            actual: list.batches.len(),
            limit: UiLimits::MAX_DRAW_BATCHES,
        });
    }
    Ok(())
}

/// `total` without one node's share; shares were added, so this cannot underflow.
fn subtract(total: DrawCounts, share: DrawCounts) -> DrawCounts {
    DrawCounts {
        quads: total.quads - share.quads,
        mesh_vertices: total.mesh_vertices - share.mesh_vertices,
        mesh_indices: total.mesh_indices - share.mesh_indices,
        mesh_batches: total.mesh_batches - share.mesh_batches,
    }
}
