//! Shares quad corners across actor draws and splits plain skins by opacity.

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    sync::{Arc, Weak},
};

use super::*;
use crate::actor::{gpu::ActorDrawSpan, material};
use bevy::render::render_resource::IndexFormat;
use render_model::{ActorRigRenderFrame, ActorSkinResidency, ActorTexturePage, SkinFaces};

/// Indices the shared buffer holds: several hundred ordinary player models.
const INDEX_CAPACITY: usize = 1 << 18;
/// A larger model draws whole instead of crowding the buffer.
const MAX_SORTED_VERTICES: usize = 1 << 14;
const _: () = assert!(MAX_SORTED_VERTICES <= u16::MAX as usize);
const INDEX_ALIGNMENT: usize = wgpu::COPY_BUFFER_ALIGNMENT as usize / size_of::<u16>();
const _: () = assert!(INDEX_CAPACITY.is_multiple_of(INDEX_ALIGNMENT));
/// Models sorted per frame. The rest of a joining crowd draws whole until its turn.
const SORTED_PER_FRAME: usize = 8;

/// One model and texture's opaque faces followed by its cutouts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Faces {
    solid: u32,
    cutout: u32,
    end: u32,
}

/// Skin allocations can change slots. Equipment layers share immutable page storage.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Source {
    /// Every triangle in its original order, independent of the texture.
    Model,
    Skin(usize),
    Equipment(usize, u32),
}

impl Source {
    /// Only resident skins and native equipment can skip faces by texture alpha.
    fn resolve(frame: &ActorRenderFrame, index: usize, layer: u32) -> Option<Self> {
        let Some(page) = usize::from(*frame.instance_pages.get(index)?).checked_sub(1) else {
            let skin = frame.skins.resident(layer)?;
            return Some(Self::Skin(skin.texels.as_ptr() as usize));
        };
        let rig = frame.rig.manifest.get(index)?.rig;
        let native = render_model::equipment_rig_id(0)..render_model::pack_equipment_rig_id(0);
        let texture = frame.artwork.pages.get(page)?;
        (native.contains(&rig) && !texture.multitexture && layer < texture.layers)
            .then_some(Self::Equipment(page, layer))
    }

    /// Reads just the selected layer, bounding the alpha table by the existing skin budget.
    fn sort(
        self,
        frame: &ActorRenderFrame,
        layer: u32,
        model: &[ActorRigVertex],
    ) -> Option<SkinFaces> {
        let mut faces = match self {
            Self::Model => {
                return Some(SkinFaces {
                    solid: Vec::new(),
                    cutout: (0..model.len() as u32).collect(),
                });
            }
            Self::Skin(_) => SkinFaces::sort(model, &frame.skins.resident(layer)?.texels),
            Self::Equipment(page, layer) => {
                let page = &frame.artwork.pages[page];
                let bytes = (usize::from(page.width) * usize::from(page.height)).checked_mul(4)?;
                if bytes > render_model::STANDARD_SKIN_BYTES {
                    return None;
                }
                let start = (layer as usize).checked_mul(bytes)?;
                let texels = page.rgba8.get(start..start.checked_add(bytes)?)?;
                SkinFaces::sort_rgba8(model, &texels, [page.width, page.height])
            }
        }?;
        if faces.cutout.len() == model.len() {
            return None;
        }
        // Mixed equipment needs one draw in model order to batch equal-depth instances.
        if matches!(self, Self::Equipment(..))
            && !faces.solid.is_empty()
            && !faces.cutout.is_empty()
        {
            if faces.solid.len() + faces.cutout.len() == model.len() {
                return None;
            }
            faces.cutout.append(&mut faces.solid);
            faces.cutout.sort_unstable();
        }
        Some(faces)
    }
}

/// Holding the model keeps its address from being reused.
struct Sorted {
    model: Arc<[ActorRigVertex]>,
    /// `None` when the model draws whole.
    faces: Option<Faces>,
}

/// The indices one draw shows, or `None` for the whole model, and the instances it draws.
pub(super) type FaceDraw = (Option<Range<u32>>, Range<u32>);

/// The resident face indices and which of them each instance draws.
#[derive(Default)]
pub(super) struct SkinFaceDraws {
    pub(super) buffer: Option<Buffer>,
    /// Indices written since the buffer was last emptied.
    used: usize,
    sorted: HashMap<(u32, Source), Sorted>,
    /// Identical packed faces share an offset until the last texture retires.
    shared: HashMap<(u32, Vec<u16>), u32>,
    skins: Arc<ActorSkinResidency>,
    pages: Option<Weak<[ActorTexturePage]>>,
    geometry_revision: u64,
    /// Adjacent instances sharing both passes, in publication order.
    runs: Vec<(Range<u32>, Option<Faces>)>,
    pending: bool,
    /// Every draw made, and whether it used the solid pipeline.
    #[cfg(test)]
    drawn: std::sync::Mutex<Vec<(bool, FaceDraw)>>,
}

/// Whether texel alpha alone decides which of an instance's faces show.
fn shows_plain_texture(
    instance: &ActorGpuInstance,
    rasters: &[render_api::render_state::RenderState],
) -> bool {
    plain_inputs(instance)
        && material::solid_faces(
            instance.material,
            &material::instance_raster(rasters, instance),
        )
        .is_some()
}

/// Texture-dependent inputs to face selection, independent of the retained pipeline.
fn plain_inputs(instance: &ActorGpuInstance) -> bool {
    instance.tint == 0
        && instance.uv_anim == render_model::IDENTITY_UV_ANIM
        && instance.multitexture_layers == [u32::MAX; 2]
        && instance.mask_layers == [u32::MAX; 2]
        && instance.glint[5] == 0.0
}

/// The catalog page holding exactly this geometry, which is replaced whenever the model changes.
fn model(rig: &ActorRigRenderFrame, geometry: u32) -> Option<&Arc<[ActorRigVertex]>> {
    let span = rig.geometry_spans.get(geometry as usize)?;
    let pages = &rig.geometry_vertices;
    pages
        .segments
        .iter()
        .zip(pages.offsets.iter())
        .find(|(page, offset)| {
            **offset == span.first_vertex as usize && page.len() == span.vertex_count as usize
        })
        .map(|(page, _)| page)
}

/// The vertex shader derives both chart bounds from the original triangle containing the index.
fn chart_bounds(model: &[ActorRigVertex], triangle: [u16; 3]) -> [[f32; 2]; 4] {
    let coords = triangle.map(|index| {
        let v = &model[usize::from(index)];
        [v.uv[0], v.uv[1], v.back_uv[0], v.back_uv[1]]
    });
    std::array::from_fn(|axis| {
        let [a, b, c] = coords.map(|uv| uv[axis]);
        [a.min(b).min(c), a.max(b).max(c)]
    })
}

/// Adjacent triangles of a quad can share corners only when their flat chart bounds agree.
fn pack_indices(model: &[ActorRigVertex], sorted: &SkinFaces) -> Vec<u16> {
    let count = sorted.solid.len() + sorted.cutout.len();
    let padded = count.next_multiple_of(INDEX_ALIGNMENT);
    let mut indices = Vec::with_capacity(padded);
    for list in [&sorted.solid, &sorted.cutout] {
        let start = indices.len();
        indices.extend(list.iter().map(|&index| index as u16));
        let triangles = indices[start..].as_chunks_mut::<3>().0;
        for [first, second] in triangles.as_chunks_mut::<2>().0 {
            if chart_bounds(model, *first) != chart_bounds(model, *second) {
                continue;
            }
            let bytes = |index: u16| bytemuck::bytes_of(&model[usize::from(index)]);
            for index in second {
                if let Some(&shared) = first.iter().find(|&&other| bytes(other) == bytes(*index)) {
                    *index = shared;
                }
            }
        }
    }
    indices.resize(padded, 0);
    indices
}

impl SkinFaceDraws {
    /// Called for a matching span plan and manifest. Placements, light and clock changes
    /// leave texture selection alone. Deferred sorts still need their next frame's budget.
    pub(super) fn reusable(
        &self,
        frame: &ActorRenderFrame,
        old: &[ActorGpuInstance],
        new: &[ActorGpuInstance],
        writes: &[Range<usize>],
    ) -> bool {
        !self.pending
            && self.geometry_revision == frame.rig.geometry_revision
            && Arc::ptr_eq(&self.skins, &frame.skins)
            && self.pages.as_ref().is_some_and(|pages| {
                std::ptr::addr_eq(pages.as_ptr(), Arc::as_ptr(&frame.artwork.pages))
            })
            && writes.iter().all(|run| {
                run.clone().all(|i| {
                    old[i].texture_layer == new[i].texture_layer
                        && plain_inputs(&old[i]) == plain_inputs(&new[i])
                })
            })
    }

    /// Only new model and texture pairs need sorting.
    pub(super) fn prepare(
        &mut self,
        frame: &ActorRenderFrame,
        instances: &[ActorGpuInstance],
        device: &RenderDevice,
        queue: &RenderQueue,
    ) {
        self.retire(frame);
        self.runs.clear();
        self.pending = false;
        let mut budget = SORTED_PER_FRAME;
        for (index, instance) in instances.iter().enumerate() {
            let source = shows_plain_texture(instance, &frame.rig.rasters)
                .then(|| Source::resolve(frame, index, instance.texture_layer))
                .flatten()
                .unwrap_or(Source::Model);
            let key = (instance.geometry_id, source);
            let faces = if let Some(sorted) = self.sorted.get(&key) {
                sorted.faces
            } else if budget > 0
                && let Some(model) = model(&frame.rig, instance.geometry_id)
            {
                let model = Arc::clone(model);
                budget -= 1;
                let can_sort = model.len() <= MAX_SORTED_VERTICES;
                let faces = can_sort
                    .then(|| source.sort(frame, instance.texture_layer, &model))
                    .flatten()
                    .and_then(|sorted| self.upload(key, &model, &sorted, device, queue));
                self.sorted.insert(key, Sorted { model, faces });
                faces
            } else {
                self.pending |= budget == 0;
                None
            };
            let faces = faces.filter(|_| source != Source::Model);
            let index = index as u32;
            if let Some((range, last)) = self.runs.last_mut()
                && *last == faces
            {
                range.end = index + 1;
            } else {
                self.runs.push((index..index + 1, faces));
            }
        }
    }

    /// Forgets replaced textures and models, and empties the buffer once they hold half of it.
    fn retire(&mut self, frame: &ActorRenderFrame) {
        let rig = &frame.rig;
        let pages = &frame.artwork.pages;
        let previous = self.pages.as_ref().and_then(Weak::upgrade);
        if self.geometry_revision == rig.geometry_revision
            && Arc::ptr_eq(&self.skins, &frame.skins)
            && previous.as_ref().is_some_and(|old| Arc::ptr_eq(old, pages))
        {
            return;
        }
        let geometry_changed = self.geometry_revision != rig.geometry_revision;
        let resident = (!Arc::ptr_eq(&self.skins, &frame.skins)).then(|| {
            frame
                .skins
                .classes
                .iter()
                .flat_map(|class| class.iter().flatten())
                .map(|skin| skin.texels.as_ptr() as usize)
                .collect::<HashSet<_>>()
        });
        self.sorted.retain(|&(geometry, source), sorted| {
            let current = match source {
                Source::Model => true,
                Source::Skin(texels) => resident
                    .as_ref()
                    .is_none_or(|skins| skins.contains(&texels)),
                Source::Equipment(index, _) => previous
                    .as_ref()
                    .and_then(|old| old.get(index))
                    .zip(pages.get(index))
                    .is_some_and(|(old, page)| {
                        old.dimensions() == page.dimensions()
                            && old.layers == page.layers
                            && old.rgba8.ptr_eq(&page.rgba8)
                    }),
            };
            current
                && (!geometry_changed
                    || model(rig, geometry).is_some_and(|page| Arc::ptr_eq(page, &sorted.model)))
        });
        self.geometry_revision = rig.geometry_revision;
        self.skins = Arc::clone(&frame.skins);
        self.pages = Some(Arc::downgrade(pages));
        let mut live = 0;
        let mut live_ranges = HashSet::new();
        for sorted in self.sorted.values() {
            if let Some(faces) = sorted.faces
                && faces.solid != faces.end
                && live_ranges.insert(faces.solid)
            {
                live += ((faces.end - faces.solid) as usize).next_multiple_of(INDEX_ALIGNMENT);
            }
        }
        if self.used - live > INDEX_CAPACITY / 2 {
            self.sorted.clear();
            self.shared.clear();
            self.used = 0;
        } else {
            self.shared.retain(|_, first| live_ranges.contains(first));
        }
    }

    /// Layers can share index bytes even when they use different pipelines.
    fn upload(
        &mut self,
        (geometry, source): (u32, Source),
        model: &[ActorRigVertex],
        sorted: &SkinFaces,
        device: &RenderDevice,
        queue: &RenderQueue,
    ) -> Option<Faces> {
        let indices = pack_indices(model, sorted);
        if source == Source::Model
            && indices[..model.len()]
                .iter()
                .copied()
                .eq(0..model.len() as u16)
        {
            return None;
        }
        let first = if source != Source::Model && !indices.is_empty() {
            let key = (geometry, indices);
            if let Some(&first) = self.shared.get(&key) {
                first
            } else {
                let first = self.write_indices(&key.1, device, queue)?;
                self.shared.insert(key, first);
                first
            }
        } else {
            self.write_indices(&indices, device, queue)?
        };
        let cutout = first + sorted.solid.len() as u32;
        Some(Faces {
            solid: first,
            cutout,
            end: cutout + sorted.cutout.len() as u32,
        })
    }

    /// Only new ranges need space. Allocation or staging failure leaves the model whole.
    fn write_indices(
        &mut self,
        indices: &[u16],
        device: &RenderDevice,
        queue: &RenderQueue,
    ) -> Option<u32> {
        if self.used + indices.len() > INDEX_CAPACITY {
            return None;
        }
        if self.buffer.is_none() {
            self.buffer = gpu_allocation::buffer(
                device,
                &BufferDescriptor {
                    label: Some("actor face indices"),
                    size: (INDEX_CAPACITY * size_of::<u16>()) as u64,
                    usage: BufferUsages::INDEX | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                },
            );
        }
        let buffer = self.buffer.as_ref()?;
        let first = self.used;
        let bytes = bytemuck::cast_slice::<u16, u8>(indices);
        gpu_allocation::checked(device, "actor face upload", bytes.len() as u64, || {
            queue.profiled_write_buffer(buffer, (first * size_of::<u16>()) as u64, bytes)
        })?;
        self.used += indices.len();
        Some(first as u32)
    }

    /// Equal vertex counts can batch different models. Keep such spans in one ordinary draw.
    fn whole_indices(&self, instances: &[ActorGpuInstance]) -> Option<Range<u32>> {
        let geometry = instances.first()?.geometry_id;
        let faces = self.sorted.get(&(geometry, Source::Model))?.faces?;
        instances
            .iter()
            .all(|instance| instance.geometry_id == geometry)
            .then_some(faces.cutout..faces.end)
    }

    /// Clips retained face runs to the pass's visible interval, including split mask spans.
    fn span(&self, span: &ActorDrawSpan) -> impl Iterator<Item = (Range<u32>, Option<Faces>)> {
        let start = span.first;
        let end = start + span.count;
        let first = self.runs.partition_point(|(range, _)| range.end <= start);
        self.runs[first..]
            .iter()
            .take_while(move |(range, _)| range.start < end)
            .map(move |(range, faces)| (range.start.max(start)..range.end.min(end), *faces))
    }

    /// Only reuse the artwork match while the same page stays bound in this pass.
    /// A page can finish uploading between publications of the same frame.
    pub(super) fn splits(
        &self,
        span: &ActorDrawSpan,
        artwork: &GpuArtwork,
        page_matches: &mut Option<bool>,
    ) -> bool {
        if !self.span(span).any(|(_, faces)| faces.is_some()) {
            return false;
        }
        let Some(index) = usize::from(span.page).checked_sub(1) else {
            return true;
        };
        *page_matches.get_or_insert_with(|| {
            let pages = self.pages.as_ref().and_then(Weak::upgrade);
            pages
                .as_ref()
                .and_then(|pages| pages.get(index))
                .zip(artwork.page(index))
                .is_some_and(|(page, gpu)| gpu.matches_original(page))
        })
    }

    /// The portion of one retained run that belongs to this pass.
    fn face_draw(instances: Range<u32>, faces: Option<Faces>, solid: bool) -> Option<FaceDraw> {
        let Some(faces) = faces else {
            return (!solid).then_some((None, instances));
        };
        let indices = if solid {
            faces.solid..faces.cutout
        } else {
            faces.cutout..faces.end
        };
        (!indices.is_empty()).then_some((Some(indices), instances))
    }

    /// Adjacent instances with the same face ranges share a draw.
    fn draws(&self, span: &ActorDrawSpan, solid: bool) -> impl Iterator<Item = FaceDraw> {
        self.span(span)
            .filter_map(move |(instances, faces)| Self::face_draw(instances, faces, solid))
    }

    /// Skins draw solids first. Equipment keeps each run in instance order.
    pub(super) fn draw<'w>(
        &'w self,
        pass: &mut TrackedRenderPass<'w>,
        span: &ActorDrawSpan,
        solid: phase::Resolved<'w>,
        cutout: phase::Resolved<'w>,
        bound: &mut Option<CachedRenderPipelineId>,
    ) {
        let Some(buffer) = &self.buffer else {
            return;
        };
        pass.set_index_buffer(buffer.slice(..), IndexFormat::Uint16);
        self.for_each_face(span, |is_solid, (indices, instances)| {
            phase::bind_pipeline(pass, bound, if is_solid { solid } else { cutout });
            #[cfg(test)]
            self.drawn
                .lock()
                .unwrap()
                .push((is_solid, (indices.clone(), instances.clone())));
            match indices {
                Some(indices) => pass.draw_indexed(indices, 0, instances),
                None => pass.draw(0..span.vertex_count, instances),
            }
        });
    }

    /// Preserve skin and equipment ordering for both tracked and retained draws.
    pub(super) fn for_each_face(&self, span: &ActorDrawSpan, mut emit: impl FnMut(bool, FaceDraw)) {
        if span.page == 0 {
            for solid in [true, false] {
                for draw in self.draws(span, solid) {
                    emit(solid, draw);
                }
            }
        } else {
            for (range, faces) in self.span(span) {
                for solid in [true, false] {
                    if let Some(draw) = Self::face_draw(range.clone(), faces, solid) {
                        emit(solid, draw);
                    }
                }
            }
        }
    }
}

impl ActorGpu {
    /// A whole model may reuse indices only when they cover the full span.
    pub(super) fn model_indices(&self, span: &ActorDrawSpan) -> Option<Range<u32>> {
        let instances = self
            .instances
            .get(span.first as usize..(span.first + span.count) as usize)?;
        let indices = self.skin_faces.whole_indices(instances)?;
        (indices.len() == span.vertex_count as usize).then_some(indices)
    }

    /// Scene, mask, motion and hand passes pull the same corners in the same triangle order.
    pub(super) fn draw_model<'w>(&'w self, pass: &mut TrackedRenderPass<'w>, span: &ActorDrawSpan) {
        let range = span.first..span.first + span.count;
        if let Some(buffer) = &self.skin_faces.buffer
            && let Some(indices) = self.model_indices(span)
        {
            pass.set_index_buffer(buffer.slice(..), IndexFormat::Uint16);
            pass.draw_indexed(indices, 0, range);
        } else {
            pass.draw(0..span.vertex_count, range);
        }
    }
}

#[cfg(test)]
#[path = "skin_faces_tests.rs"]
mod tests;
