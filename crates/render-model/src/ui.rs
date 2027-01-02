use std::{
    fmt,
    mem::size_of,
    ops::Range,
    sync::{Arc, Mutex},
};

use bytemuck::{Pod, Zeroable};

mod patch;
pub use patch::UiVertexBuffers;

pub const MAX_UI_VERTICES: usize = 262_144;
pub const MAX_UI_INDICES: usize = 393_216;
pub const MAX_UI_BATCHES: usize = 8_192;
pub const MAX_UI_DRAW_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_UI_TEXTURE_SIDE: u32 = assets::texture::policy::MAX_TEXTURE_SIDE;
/// Layers in one bucket's texture array; further pages of its extent start another bucket.
pub const MAX_UI_TEXTURE_LAYERS: u32 = 256;
/// Logical pages in one catalog. Server image slots are added to the count every other page
/// shares, so reserving them never rejects a font or carrier.
pub const MAX_UI_TEXTURE_PAGES: u32 = 256 + crate::ui_textures::UI_SERVER_IMAGE_PAGES as u32;
/// Fixed artwork and blank native slots retain the ordinary UI budget.
pub const MAX_UI_FIXED_TEXTURE_BYTES: usize = 128 * 1024 * 1024;
/// Native slot growth has dedicated capacity without allocating unused reserves.
pub const MAX_UI_TEXTURE_BYTES: usize =
    MAX_UI_FIXED_TEXTURE_BYTES + crate::ui_textures::MAX_UI_NATIVE_TEXTURE_GROWTH_BYTES;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct UiRenderVertex {
    /// Physical screen XY multiplied by clip W; no perspective divide is done on the CPU.
    pub position: [f32; 2],
    pub clip_z: f32,
    pub clip_w: f32,
    pub uv: [f32; 2],
    pub color: [u8; 4],
    pub style_flags: u32,
    /// Negative disables model-material alpha testing.
    pub alpha_cutoff: f32,
    /// Linear lighting or coverage border area, without quantization.
    pub model_light: f32,
    /// Entity overlay RGB and mix amount, coverage paint colors, or particle source bounds
    /// (x, y, width, height) in texture-page texels.
    pub overlay_color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Pod, Zeroable)]
pub struct UiScissor {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl UiScissor {
    #[must_use]
    pub const fn new(x: u32, y: u32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

/// Wire value for the classic alpha-over blend.
pub const UI_BLEND_ALPHA: u32 = 0;
/// Wire value for the crosshair invert blend (src*(1-dst) + dst*(1-src)).
pub const UI_BLEND_INVERT: u32 = 1;
/// Wire value for backdrop geometry ([`render_api::UiBackdropPaint`]): screen-space batches
/// that replace the scene under them with its shared blurred copy and draw no UI pixels.
pub const UI_BLEND_BACKDROP: u32 = 2;
/// Wire value for a filter composite: screen-space geometry showing what the preceding batches
/// of its filter group drew, blurred by its vertices' [`render_api::UiBackdropPaint`].
pub const UI_BLEND_FILTER: u32 = 3;
/// Elliptical gradient: UV is the centered radius coordinate, tint is the inner
/// straight RGBA stop, and overlay_color is the outer straight RGBA stop.
pub const UI_STYLE_RADIAL_GRADIENT: u32 = 1;
/// Animated item glint; the only vertex style that changes pixels without a new revision.
pub const UI_STYLE_GLINT: u32 = 1 << 1;
/// Texture alpha weights dye color; every surviving sampled texel is opaque.
pub const UI_STYLE_COLOR_MASK: u32 = 1 << 7;
/// Premultiplied RGB contributes light while preserving destination coverage.
pub const UI_STYLE_ADDITIVE: u32 = 1 << 9;
/// Particle materials threshold cutout texels before applying the emitter's independent alpha.
pub const UI_STYLE_PARTICLE: u32 = 1 << 10;

/// Clamps interpolated particle UVs to source texel centres without shrinking sprite geometry.
/// Bounds are (x, y, width, height) in texels; nonpositive extents disable clamping.
#[must_use]
pub fn ui_particle_uv(uv: [f32; 2], bounds: [f32; 4]) -> [f32; 2] {
    if bounds[2] <= 0.0 || bounds[3] <= 0.0 {
        return uv;
    }
    std::array::from_fn(|i| {
        let low = bounds[i] + 0.5;
        let high = (bounds[i] + bounds[i + 2] - 0.5).max(low);
        uv[i].clamp(low, high)
    })
}

#[cfg(test)]
mod style_tests {
    use super::*;

    #[test]
    fn font_coverage_never_enables_model_or_compositing_styles() {
        for rendering in [
            assets::FontRendering::Coverage,
            assets::FontRendering::OutlineCoverage,
            assets::FontRendering::NativeCoverage,
            assets::FontRendering::NativeSdf,
        ] {
            assert_eq!(
                u32::from(rendering.style_flags())
                    & (UI_STYLE_COLOR_MASK
                        | render_api::UI_STYLE_RGB_COVERAGE
                        | render_api::UI_STYLE_SPRITE_COLOR_MASK
                        | UI_STYLE_ADDITIVE
                        | UI_STYLE_PARTICLE
                        | render_api::UI_STYLE_ALPHA_TEST
                        | render_api::UI_STYLE_TERRAIN_MIPS
                        | render_api::UI_STYLE_HALF_FLOAT_XY
                        | render_api::UI_STYLE_UNORM16_UV
                        | UI_STYLE_RADIAL_GRADIENT
                        | UI_STYLE_GLINT),
                0,
                "text coverage must retain ordinary alpha compositing"
            );
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UiRenderBatch {
    pub texture_page: u32,
    pub scissor: UiScissor,
    pub first_index: u32,
    pub index_count: u32,
    /// One of [`UI_BLEND_ALPHA`], [`UI_BLEND_INVERT`], [`UI_BLEND_BACKDROP`] or
    /// [`UI_BLEND_FILTER`]; any other value, or a backdrop or filter with depth or world
    /// projection, is rejected at publication.
    pub blend_mode: u32,
    /// Blend against the linear scene instead of its displayed RGB channels.
    pub linear_invert: bool,
    /// 0 for Always/no comparison, 1 for reverse-Z world-depth testing.
    pub depth_test: u32,
    pub depth_write: u32,
    /// 1 for world-projected UI, rendered before near-camera hands and ordinary HUD.
    pub world_projection: u32,
    /// An ordered screen-space model's depth lifetime, separate from world depth.
    pub isolated_depth_scope: Option<u32>,
    /// The filter group an alpha batch draws into instead of its layer; the next
    /// [`UI_BLEND_FILTER`] batch composites the group.
    pub filter_group: Option<u32>,
}

impl UiRenderBatch {
    #[must_use]
    pub const fn new(
        texture_page: u32,
        scissor: UiScissor,
        first_index: u32,
        index_count: u32,
        blend_mode: u32,
    ) -> Self {
        Self {
            texture_page,
            scissor,
            first_index,
            index_count,
            blend_mode,
            linear_invert: false,
            depth_test: 0,
            depth_write: 0,
            world_projection: 0,
            isolated_depth_scope: None,
            filter_group: None,
        }
    }

    /// Retains linear-light inversion for solid selections on mid-gray backgrounds.
    #[must_use]
    pub const fn with_linear_invert(mut self, linear: bool) -> Self {
        self.linear_invert = linear;
        self
    }

    /// Draws this batch into filter group `group`; world-projected batches cannot filter.
    #[must_use]
    pub const fn with_filter_group(mut self, group: Option<u32>) -> Self {
        self.filter_group = group;
        self
    }

    #[must_use]
    pub const fn with_depth_test(mut self, depth_test: bool) -> Self {
        self.depth_test = depth_test as u32;
        if depth_test {
            self.world_projection = 1;
        }
        self
    }

    #[must_use]
    pub const fn with_world_projection(mut self, projected: bool) -> Self {
        self.world_projection = projected as u32;
        self
    }

    #[must_use]
    pub const fn with_depth_write(mut self, depth_write: bool) -> Self {
        self.depth_write = depth_write as u32;
        if depth_write {
            self.world_projection = 1;
        }
        self
    }

    #[must_use]
    pub const fn with_isolated_depth_scope(mut self, scope: Option<u32>) -> Self {
        self.isolated_depth_scope = scope;
        if scope.is_some() {
            self.world_projection = 0;
        }
        self
    }
}

pub type UiRenderTextureArray = crate::ui_textures::UiTextureCatalog;

#[derive(Clone, Debug, PartialEq)]
pub struct UiRenderInput {
    pub revision: u64,
    pub viewport_size: [u32; 2],
    pub safe_area: [u32; 4],
    pub vertices: Arc<[UiRenderVertex]>,
    pub indices: Arc<[u32]>,
    pub batches: Arc<[UiRenderBatch]>,
    pub textures: Arc<UiRenderTextureArray>,
    /// Poses change independently of retained model vertices, indices, materials and textures.
    pub models: Arc<[crate::UiModelPose]>,
}

impl UiRenderInput {
    pub fn validate(&self) -> Result<(), UiRenderRejectReason> {
        validate_limit(self.vertices.len(), MAX_UI_VERTICES, |actual, limit| {
            UiRenderRejectReason::VertexLimitExceeded { actual, limit }
        })?;
        validate_limit(self.indices.len(), MAX_UI_INDICES, |actual, limit| {
            UiRenderRejectReason::IndexLimitExceeded { actual, limit }
        })?;
        validate_limit(self.batches.len(), MAX_UI_BATCHES, |actual, limit| {
            UiRenderRejectReason::BatchLimitExceeded { actual, limit }
        })?;
        if self.viewport_size.contains(&0) {
            return Err(UiRenderRejectReason::InvalidViewport);
        }
        let [left, top, right, bottom] = self.safe_area;
        if left.saturating_add(right) > self.viewport_size[0]
            || top.saturating_add(bottom) > self.viewport_size[1]
        {
            return Err(UiRenderRejectReason::InvalidSafeArea);
        }
        let model_vertices =
            admit_vertices(&self.vertices).ok_or(UiRenderRejectReason::NonFiniteVertex)?;
        if !self.indices.is_empty()
            && self.indices.iter().fold(0, |max, &index| max.max(index)) as usize
                >= self.vertices.len()
        {
            return Err(UiRenderRejectReason::VertexIndexOutOfBounds);
        }
        validate_draw_bytes(self)?;
        // Texture catalogs have private fields and checked constructors; no
        // raster hashing or immutable byte traversal occurs during publication.
        validate_batches(self)?;
        self.validate_palettes()?;
        self.validate_bone_addresses(model_vertices)
    }

    /// [`Self::validate`] for an input following `previous`, which must have been admitted: what
    /// both share was checked then, so only vertices and palettes that differ are checked again.
    pub fn validate_update(&self, previous: &Self) -> Result<(), UiRenderRejectReason> {
        self.validate_update_with(previous, None)
    }

    /// Like [`Self::validate_update`], reusing the producer's checks for an exact patch.
    pub fn validate_update_with(
        &self,
        previous: &Self,
        producer: Option<&UiVertexBuffers>,
    ) -> Result<(), UiRenderRejectReason> {
        let same_palettes = self.models.len() == previous.models.len()
            && self
                .models
                .iter()
                .zip(previous.models.iter())
                .all(|(next, old)| next.scope == old.scope && next.bones.len() == old.bones.len());
        if !same_palettes
            || !self.shares_topology(previous)
            || self.vertices.len() != previous.vertices.len()
        {
            return self.validate();
        }
        if !Arc::ptr_eq(&self.vertices, &previous.vertices)
            && !producer.is_some_and(|buffers| buffers.checked(&previous.vertices, &self.vertices))
        {
            match admit_changed_vertices(&previous.vertices, &self.vertices) {
                VertexUpdate::Admitted => {}
                VertexUpdate::NonFinite => return Err(UiRenderRejectReason::NonFiniteVertex),
                VertexUpdate::Readdressed => return self.validate(),
            }
        }
        let finite = self
            .models
            .iter()
            .zip(previous.models.iter())
            .all(|(next, old)| {
                Arc::ptr_eq(&next.bones, &old.bones) || next.bones.iter().all(|b| b.is_finite())
            });
        if finite {
            Ok(())
        } else {
            Err(UiRenderRejectReason::InvalidModelPose)
        }
    }

    /// Whether geometry, texture addresses and viewport share a previously admitted publication.
    pub fn shares_draw_buffers(&self, previous: &Self) -> bool {
        self.shares_topology(previous) && Arc::ptr_eq(&self.vertices, &previous.vertices)
    }

    /// Whether everything but vertices and palettes is shared with `previous`.
    fn shares_topology(&self, previous: &Self) -> bool {
        self.viewport_size == previous.viewport_size
            && self.safe_area == previous.safe_area
            && Arc::ptr_eq(&self.indices, &previous.indices)
            && Arc::ptr_eq(&self.batches, &previous.batches)
            && Arc::ptr_eq(&self.textures, &previous.textures)
    }

    /// Requires every drawn model vertex, all of which lie in `model_vertices`, to name a bone of
    /// its batch's palette.
    fn validate_bone_addresses(
        &self,
        model_vertices: Range<usize>,
    ) -> Result<(), UiRenderRejectReason> {
        if model_vertices.is_empty() {
            return Ok(());
        }
        for batch in self.batches.iter() {
            let bones = batch
                .isolated_depth_scope
                .and_then(|scope| self.models.iter().find(|model| model.scope == scope))
                .map_or(0, |pose| pose.bones.len());
            for &index in &self.indices
                [batch.first_index as usize..(batch.first_index + batch.index_count) as usize]
            {
                if !model_vertices.contains(&(index as usize)) {
                    continue;
                }
                let vertex = &self.vertices[index as usize];
                if is_model_vertex(vertex) && !addresses_bone(vertex.clip_w, bones) {
                    return Err(UiRenderRejectReason::InvalidModelPose);
                }
            }
        }
        Ok(())
    }

    /// Checks finite bone data without walking the immutable vertex stream again.
    fn validate_palettes(&self) -> Result<(), UiRenderRejectReason> {
        for (index, model) in self.models.iter().enumerate() {
            if model.bones.is_empty()
                || self.models[..index]
                    .iter()
                    .any(|earlier| earlier.scope == model.scope)
                || model.bones.iter().any(|bone| !bone.is_finite())
            {
                return Err(UiRenderRejectReason::InvalidModelPose);
            }
        }
        Ok(())
    }

    /// Same revision, viewport and safe area over the very same buffers.
    fn shares_buffers(&self, other: &Self) -> bool {
        self.revision == other.revision
            && self.viewport_size == other.viewport_size
            && self.safe_area == other.safe_area
            && Arc::ptr_eq(&self.vertices, &other.vertices)
            && Arc::ptr_eq(&self.indices, &other.indices)
            && Arc::ptr_eq(&self.batches, &other.batches)
            && Arc::ptr_eq(&self.textures, &other.textures)
            && Arc::ptr_eq(&self.models, &other.models)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UiRenderRejectReason {
    VertexLimitExceeded { actual: usize, limit: usize },
    IndexLimitExceeded { actual: usize, limit: usize },
    BatchLimitExceeded { actual: usize, limit: usize },
    DrawByteLimitExceeded { actual: usize, limit: usize },
    InvalidViewport,
    InvalidSafeArea,
    NonFiniteVertex,
    VertexIndexOutOfBounds,
    EmptyBatch { batch: usize },
    BatchIndexRangeInvalid { batch: usize },
    BatchOrderInvalid { batch: usize },
    InvalidScissor { batch: usize },
    TexturePageOutOfBounds { batch: usize },
    UnsupportedBlendMode { batch: usize },
    UnsupportedDepthTest { batch: usize },
    UnsupportedDepthWrite { batch: usize },
    UnsupportedWorldProjection { batch: usize },
    InvalidIsolatedDepthScope { batch: usize },
    InvalidModelPose,
    InvalidTextureExtent,
    TextureByteLengthInvalid { actual: usize, expected: usize },
    TextureByteLimitExceeded { actual: usize, limit: usize },
    TextureAllocationFailed { bytes: u64 },
    GeometryAllocationFailed { bytes: u64 },
    NoPublishedScene,
    StaleRevision { current: u64, rejected: u64 },
    RevisionConflict { revision: u64 },
    TextureIdentityConflict { identity: [u8; 32] },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UiRenderReject {
    pub revision: u64,
    pub reason: UiRenderRejectReason,
}

impl fmt::Display for UiRenderReject {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "UI render revision {} rejected: {:?}",
            self.revision, self.reason
        )
    }
}

impl std::error::Error for UiRenderReject {}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct UiRenderScene {
    pub revision: u64,
    pub input: Option<Arc<UiRenderInput>>,
    rejected_since_publish: bool,
    admitted_static_identity: Option<[u8; 32]>,
    publications: crate::ui_publication_pool::UiPublicationPool,
    patch: patch::PublishedPatch,
}

impl UiRenderScene {
    pub fn publish(
        &mut self,
        input: UiRenderInput,
        stats: &UiRenderStats,
    ) -> Result<(), UiRenderReject> {
        self.publish_with(input, stats, None)
    }

    /// Publishes a frame using the producer's vertex checks when they match the admitted base.
    pub fn publish_with(
        &mut self,
        input: UiRenderInput,
        stats: &UiRenderStats,
        producer: Option<&UiVertexBuffers>,
    ) -> Result<(), UiRenderReject> {
        // The UI republishes its last frame unchanged most of the time; the admitted copy
        // was already validated, so identical buffers need no per-vertex work.
        if self
            .input
            .as_deref()
            .is_some_and(|current| current.shares_buffers(&input))
        {
            return Ok(());
        }
        let revision = input.revision;
        let result = self
            .input
            .as_deref()
            .map_or_else(
                || input.validate(),
                |previous| input.validate_update_with(previous, producer),
            )
            .and_then(|()| {
                if revision < self.revision
                    || (self.rejected_since_publish && revision == self.revision)
                {
                    Err(UiRenderRejectReason::StaleRevision {
                        current: self.revision,
                        rejected: revision,
                    })
                } else if revision == self.revision
                    && self
                        .input
                        .as_deref()
                        .is_some_and(|current| current != &input)
                {
                    Err(UiRenderRejectReason::RevisionConflict { revision })
                } else if self
                    .admitted_static_identity
                    .is_some_and(|identity| identity != input.textures.static_identity())
                {
                    Err(UiRenderRejectReason::TextureIdentityConflict {
                        identity: input.textures.identity(),
                    })
                } else {
                    Ok(())
                }
            });
        if let Err(reason) = result {
            self.patch = Default::default();
            self.input = None;
            self.rejected_since_publish = true;
            stats.update(|snapshot| {
                snapshot.accepted_revision = None;
                snapshot.rejected_revision = Some(revision);
                snapshot.rejected_reason = Some(reason);
                snapshot.rejection_count = snapshot.rejection_count.saturating_add(1);
            });
            return Err(UiRenderReject { revision, reason });
        }
        if self
            .input
            .as_deref()
            .is_some_and(|current| current == &input)
        {
            return Ok(());
        }
        self.revision = revision;
        self.admitted_static_identity = Some(input.textures.static_identity());
        self.rejected_since_publish = false;
        self.patch = patch::PublishedPatch::new(self.input.as_ref(), &input, producer);
        let current = self.publications.publish(self.input.take(), input);
        self.patch.bind(&current);
        self.input = Some(current);
        stats.update(|snapshot| {
            snapshot.rejected_revision = None;
            snapshot.rejected_reason = None;
        });
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct UiRenderStatsSnapshot {
    pub accepted_revision: Option<u64>,
    /// Written by the latest publication; zero when it reuses resident geometry.
    pub uploaded_vertices: u32,
    pub uploaded_indices: u32,
    pub draw_calls: u32,
    /// In the accepted frame behind `draw_calls`, uploaded or resident. Includes vertices left
    /// unreferenced by fully clipped batches, which the frame drops.
    pub drawn_vertices: u32,
    pub retained_gpu_bytes: u64,
    pub vertex_arena_capacity: u32,
    pub index_arena_capacity: u32,
    pub per_node_gpu_allocations: u32,
    pub rejected_revision: Option<u64>,
    pub rejected_reason: Option<UiRenderRejectReason>,
    pub rejection_count: u64,
}

/// Shared handle: clones observe and update the same snapshot.
#[derive(Clone, Debug, Default)]
pub struct UiRenderStats {
    inner: Arc<Mutex<UiRenderStatsSnapshot>>,
}

impl UiRenderStats {
    #[must_use]
    pub fn snapshot(&self) -> UiRenderStatsSnapshot {
        *self
            .inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    pub fn update(&self, update: impl FnOnce(&mut UiRenderStatsSnapshot)) {
        update(
            &mut self
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner()),
        );
    }
}

/// Vertices compared at a time when looking for changed ones.
const COMPARED_VERTICES: usize = 64;

/// What checking the vertices that differ from an admitted buffer found.
enum VertexUpdate {
    Admitted,
    NonFinite,
    /// A model vertex may name another bone, which only the batches can check.
    Readdressed,
}

/// The span holding every model vertex, or none when a vertex is not drawable. Every vertex is
/// visited without an early exit, so the common all-valid scan stays branch-free.
fn admit_vertices(vertices: &[UiRenderVertex]) -> Option<Range<usize>> {
    let mut valid = true;
    let mut models = 0..0;
    for (index, vertex) in vertices.iter().enumerate() {
        valid &= is_drawable(vertex);
        if is_model_vertex(vertex) {
            if models.is_empty() {
                models.start = index;
            }
            models.end = index + 1;
        }
    }
    valid.then_some(models)
}

/// Checks the vertices of `next` that differ from `previous`, an admitted buffer as long.
fn admit_changed_vertices(previous: &[UiRenderVertex], next: &[UiRenderVertex]) -> VertexUpdate {
    let mut readdressed = false;
    let chunks = previous
        .chunks(COMPARED_VERTICES)
        .zip(next.chunks(COMPARED_VERTICES));
    for (old, new) in chunks {
        if bytemuck::cast_slice::<_, u8>(old) == bytemuck::cast_slice::<_, u8>(new) {
            continue;
        }
        for (old, new) in old.iter().zip(new) {
            // An unchanged vertex passes again, so the chunk needs no finer comparison.
            if !is_drawable(new) {
                return VertexUpdate::NonFinite;
            }
            readdressed |=
                is_model_vertex(new) && !(is_model_vertex(old) && old.clip_w == new.clip_w);
        }
    }
    if readdressed {
        VertexUpdate::Readdressed
    } else {
        VertexUpdate::Admitted
    }
}

/// Whether every float is finite and the material values are in range, without branching.
fn is_drawable(vertex: &UiRenderVertex) -> bool {
    let [x, y] = vertex.position;
    let [u, v] = vertex.uv;
    let [r, g, b, a] = vertex.overlay_color;
    let floats = [
        x,
        y,
        vertex.clip_z,
        vertex.clip_w,
        u,
        v,
        vertex.alpha_cutoff,
        vertex.model_light,
        r,
        g,
        b,
        a,
    ];
    all_finite(&floats) & (vertex.alpha_cutoff <= 1.0) & (vertex.model_light >= 0.0)
}

/// Whether every value is finite, folded so the compiler can check several at once.
pub(crate) fn all_finite(values: &[f32]) -> bool {
    values
        .iter()
        .fold(true, |finite, value| finite & value.is_finite())
}

fn is_model_vertex(vertex: &UiRenderVertex) -> bool {
    vertex.style_flags & render_api::UI_STYLE_MODEL_VERTEX != 0
}

/// Whether `clip_w` is a whole one-based index into `bones` bones. The integer round trip avoids
/// `fract`, a library call on x86-64 without SSE4.1.
fn addresses_bone(clip_w: f32, bones: usize) -> bool {
    clip_w >= 1.0 && clip_w <= bones as f32 && (clip_w as u32) as f32 == clip_w
}

fn validate_limit(
    actual: usize,
    limit: usize,
    reason: fn(usize, usize) -> UiRenderRejectReason,
) -> Result<(), UiRenderRejectReason> {
    if actual > limit {
        return Err(reason(actual, limit));
    }
    Ok(())
}

fn validate_draw_bytes(input: &UiRenderInput) -> Result<(), UiRenderRejectReason> {
    let bytes = input
        .vertices
        .len()
        .checked_mul(size_of::<UiRenderVertex>())
        .and_then(|vertices| {
            input
                .indices
                .len()
                .checked_mul(size_of::<u32>())
                .and_then(|indices| vertices.checked_add(indices))
        })
        .and_then(|used| {
            input
                .batches
                .len()
                .checked_mul(size_of::<UiRenderBatch>())
                .and_then(|batches| used.checked_add(batches))
        })
        .unwrap_or(usize::MAX);
    if bytes > MAX_UI_DRAW_BYTES {
        return Err(UiRenderRejectReason::DrawByteLimitExceeded {
            actual: bytes,
            limit: MAX_UI_DRAW_BYTES,
        });
    }
    Ok(())
}

fn validate_batches(input: &UiRenderInput) -> Result<(), UiRenderRejectReason> {
    let mut expected_first = 0usize;
    let mut previous_scope = None;
    let mut completed_scopes = std::collections::BTreeSet::new();
    for (batch_index, batch) in input.batches.iter().enumerate() {
        if batch.isolated_depth_scope != previous_scope {
            if let Some(scope) = previous_scope {
                completed_scopes.insert(scope);
            }
            if batch
                .isolated_depth_scope
                .is_some_and(|scope| completed_scopes.contains(&scope))
            {
                return Err(UiRenderRejectReason::InvalidIsolatedDepthScope { batch: batch_index });
            }
            previous_scope = batch.isolated_depth_scope;
        }
        if batch.index_count == 0 {
            return Err(UiRenderRejectReason::EmptyBatch { batch: batch_index });
        }
        if batch.first_index as usize != expected_first {
            return Err(UiRenderRejectReason::BatchOrderInvalid { batch: batch_index });
        }
        let Some(end) = expected_first.checked_add(batch.index_count as usize) else {
            return Err(UiRenderRejectReason::BatchIndexRangeInvalid { batch: batch_index });
        };
        if end > input.indices.len() {
            return Err(UiRenderRejectReason::BatchIndexRangeInvalid { batch: batch_index });
        }
        if batch.texture_page as usize >= input.textures.pages().len() {
            return Err(UiRenderRejectReason::TexturePageOutOfBounds { batch: batch_index });
        }
        let screen_only = matches!(batch.blend_mode, UI_BLEND_BACKDROP | UI_BLEND_FILTER)
            || batch.filter_group.is_some();
        if batch.blend_mode > UI_BLEND_FILTER
            || (batch.filter_group.is_some() && batch.blend_mode != UI_BLEND_ALPHA)
            || (screen_only && batch.world_projection != 0)
            || (matches!(batch.blend_mode, UI_BLEND_BACKDROP | UI_BLEND_FILTER)
                && (batch.depth_test != 0 || batch.depth_write != 0))
        {
            return Err(UiRenderRejectReason::UnsupportedBlendMode { batch: batch_index });
        }
        if batch.depth_test > 1 {
            return Err(UiRenderRejectReason::UnsupportedDepthTest { batch: batch_index });
        }
        if batch.depth_write > 1 {
            return Err(UiRenderRejectReason::UnsupportedDepthWrite { batch: batch_index });
        }
        if batch.world_projection > 1
            || (batch.isolated_depth_scope.is_some() && batch.world_projection != 0)
            || ((batch.depth_test == 1 || batch.depth_write == 1)
                && batch.world_projection == 0
                && batch.isolated_depth_scope.is_none())
        {
            return Err(UiRenderRejectReason::UnsupportedWorldProjection { batch: batch_index });
        }
        let scissor = batch.scissor;
        let within_viewport = scissor.width > 0
            && scissor.height > 0
            && scissor
                .x
                .checked_add(scissor.width)
                .is_some_and(|right| right <= input.viewport_size[0])
            && scissor
                .y
                .checked_add(scissor.height)
                .is_some_and(|bottom| bottom <= input.viewport_size[1]);
        if !within_viewport {
            return Err(UiRenderRejectReason::InvalidScissor { batch: batch_index });
        }
        expected_first = end;
    }
    if expected_first != input.indices.len() {
        return Err(UiRenderRejectReason::BatchIndexRangeInvalid {
            batch: input.batches.len(),
        });
    }
    Ok(())
}
