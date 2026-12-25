//! Draws a player skin's wholly opaque faces before its cutout ones, without an alpha test, and
//! leaves out faces nothing shows on. Every other instance draws its whole model as before.

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    sync::Arc,
};

use super::*;
use crate::actor::{gpu::ActorDrawSpan, material};
use bevy::render::render_resource::IndexFormat;
use render_model::{ActorRigRenderFrame, ActorSkinResidency, SkinFaces};

/// Indices the shared buffer holds: several hundred ordinary player models.
const INDEX_CAPACITY: usize = 1 << 18;
/// A larger model draws whole instead of crowding the buffer.
const MAX_SORTED_VERTICES: usize = 1 << 14;
/// Skins sorted per frame. The rest of a joining crowd draws whole until its turn.
const SORTED_PER_FRAME: usize = 8;

/// One model and skin's range of the index buffer: its opaque faces, then its cutout ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Faces {
    solid: u32,
    cutout: u32,
    end: u32,
}

/// A sorted model and skin. Holding both allocations keeps their addresses from being reused.
struct Sorted {
    model: Arc<[ActorRigVertex]>,
    _texels: Arc<[u8]>,
    /// `None` when the model draws whole.
    faces: Option<Faces>,
}

/// The indices one draw shows, or `None` for the whole model, and the instances it draws.
type FaceDraw = (Option<Range<u32>>, Range<u32>);

/// The indices of every resident skin's faces, and which of them each instance draws.
#[derive(Default)]
pub(super) struct SkinFaceDraws {
    buffer: Option<Buffer>,
    /// Indices written since the buffer was last emptied.
    used: usize,
    /// By geometry index and texel address; a changed skin or model gets a new entry.
    sorted: HashMap<(u32, usize), Sorted>,
    skins: Arc<ActorSkinResidency>,
    geometry_revision: u64,
    /// Parallel to the prepared instances; `None` draws the whole model.
    instances: Vec<Option<Faces>>,
    /// Every draw made, and whether it used the solid pipeline.
    #[cfg(test)]
    drawn: std::sync::Mutex<Vec<(bool, FaceDraw)>>,
}

/// Whether texel alpha alone decides which of an instance's faces show.
fn shows_plain_skin(
    instance: &ActorGpuInstance,
    rasters: &[render_api::render_state::RenderState],
) -> bool {
    let item_glint_extent = instance.glint[5];
    material::solid_faces(
        instance.material,
        &material::instance_raster(rasters, instance),
    )
    .is_some()
        && instance.tint == 0
        && instance.uv_anim == render_model::IDENTITY_UV_ANIM
        && instance.multitexture_layers == [u32::MAX; 2]
        && instance.mask_layers == [u32::MAX; 2]
        && item_glint_extent == 0.0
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

impl SkinFaceDraws {
    /// Finds the faces each instance draws, sorting models and skins not seen before.
    pub(super) fn prepare(
        &mut self,
        frame: &ActorRenderFrame,
        instances: &[ActorGpuInstance],
        device: &RenderDevice,
        queue: &RenderQueue,
    ) {
        self.retire(frame);
        self.instances.clear();
        let mut budget = SORTED_PER_FRAME;
        for (index, instance) in instances.iter().enumerate() {
            let skin = (frame.instance_pages.get(index) == Some(&0)
                && shows_plain_skin(instance, &frame.rig.rasters))
            .then(|| frame.skins.resident(instance.texture_layer))
            .flatten();
            let faces = skin.and_then(|skin| {
                let key = (instance.geometry_id, skin.texels.as_ptr() as usize);
                if let Some(sorted) = self.sorted.get(&key) {
                    return sorted.faces;
                }
                if budget == 0 {
                    return None;
                }
                let model = Arc::clone(model(&frame.rig, instance.geometry_id)?);
                budget -= 1;
                let faces = self.sort(&model, &skin.texels, device, queue);
                self.sorted.insert(
                    key,
                    Sorted {
                        model,
                        _texels: Arc::clone(&skin.texels),
                        faces,
                    },
                );
                faces
            });
            self.instances.push(faces);
        }
    }

    /// Forgets skins and models that left, and empties the buffer once they hold half of it.
    fn retire(&mut self, frame: &ActorRenderFrame) {
        let rig = &frame.rig;
        if self.geometry_revision == rig.geometry_revision && Arc::ptr_eq(&self.skins, &frame.skins)
        {
            return;
        }
        self.geometry_revision = rig.geometry_revision;
        self.skins = Arc::clone(&frame.skins);
        let resident: HashSet<usize> = frame
            .skins
            .classes
            .iter()
            .flat_map(|class| class.iter().flatten())
            .map(|skin| skin.texels.as_ptr() as usize)
            .collect();
        self.sorted.retain(|&(geometry, texels), sorted| {
            resident.contains(&texels)
                && model(rig, geometry).is_some_and(|page| Arc::ptr_eq(page, &sorted.model))
        });
        let live: usize = self
            .sorted
            .values()
            .filter_map(|sorted| sorted.faces)
            .map(|faces| (faces.end - faces.solid) as usize)
            .sum();
        if self.used - live > INDEX_CAPACITY / 2 {
            self.sorted.clear();
            self.used = 0;
        }
    }

    /// Sorts one model by its skin and uploads the visible faces. `None` draws the model whole:
    /// it does not fit, or splitting it would save nothing.
    fn sort(
        &mut self,
        model: &[ActorRigVertex],
        texels: &[u8],
        device: &RenderDevice,
        queue: &RenderQueue,
    ) -> Option<Faces> {
        if model.len() > MAX_SORTED_VERTICES || self.used + model.len() > INDEX_CAPACITY {
            return None;
        }
        let sorted = SkinFaces::sort(model, texels)?;
        if sorted.cutout.len() == model.len() {
            return None;
        }
        if self.buffer.is_none() {
            self.buffer = gpu_allocation::buffer(
                device,
                &BufferDescriptor {
                    label: Some("player skin face indices"),
                    size: (INDEX_CAPACITY * size_of::<u32>()) as u64,
                    usage: BufferUsages::INDEX | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                },
            );
        }
        let buffer = self.buffer.as_ref()?;
        let first = self.used;
        let cutout = first + sorted.solid.len();
        let indices = [sorted.solid, sorted.cutout].concat();
        let bytes = bytemuck::cast_slice::<u32, u8>(&indices);
        gpu_allocation::checked(
            device,
            "player skin face upload",
            bytes.len() as u64,
            || queue.profiled_write_buffer(buffer, (first * size_of::<u32>()) as u64, bytes),
        )?;
        self.used += indices.len();
        Some(Faces {
            solid: first as u32,
            cutout: cutout as u32,
            end: self.used as u32,
        })
    }

    /// The prepared faces of a span's instances.
    fn span(&self, span: &ActorDrawSpan) -> &[Option<Faces>] {
        self.instances
            .get(span.first as usize..(span.first + span.count) as usize)
            .unwrap_or_default()
    }

    /// Whether any instance of this span draws its faces separately.
    pub(super) fn splits(&self, span: &ActorDrawSpan) -> bool {
        self.span(span).iter().any(Option::is_some)
    }

    /// The draws of a span's opaque faces, or of everything else it shows. Runs of one model and
    /// skin share a draw.
    fn draws(&self, span: &ActorDrawSpan, solid: bool) -> impl Iterator<Item = FaceDraw> {
        let mut next = span.first;
        self.span(span)
            .chunk_by(PartialEq::eq)
            .filter_map(move |run| {
                let instances = next..next + run.len() as u32;
                next = instances.end;
                let Some(faces) = run[0] else {
                    return (!solid).then_some((None, instances));
                };
                let indices = if solid {
                    faces.solid..faces.cutout
                } else {
                    faces.cutout..faces.end
                };
                (!indices.is_empty()).then_some((Some(indices), instances))
            })
    }

    /// Draws a split span: every opaque face first, so the GPU can reject what they hide, then
    /// the faces that need the alpha test.
    pub(super) fn draw<'w>(
        &'w self,
        pass: &mut TrackedRenderPass<'w>,
        span: &ActorDrawSpan,
        solid: &'w RenderPipeline,
        cutout: &'w RenderPipeline,
    ) {
        let Some(buffer) = &self.buffer else {
            return;
        };
        pass.set_index_buffer(buffer.slice(..), IndexFormat::Uint32);
        for (pipeline, is_solid) in [(solid, true), (cutout, false)] {
            pass.set_render_pipeline(pipeline);
            for (indices, instances) in self.draws(span, is_solid) {
                #[cfg(test)]
                self.drawn
                    .lock()
                    .unwrap()
                    .push((is_solid, (indices.clone(), instances.clone())));
                match indices {
                    Some(indices) => pass.draw_indexed(indices, 0, instances),
                    None => pass.draw(0..span.vertex_count, instances),
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "skin_faces_tests.rs"]
mod tests;
