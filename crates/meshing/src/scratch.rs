//! Worker-owned temporary storage, independent of mesh results and runtime assets.

use crate::{
    Face, PackedModelDrawRef, PackedModelRef, PackedQuadLighting, SIDE,
    chunk::opaque::CubeQuadStreams, contributors::PaletteScratch, liquid::LiquidScratch,
};

/// Reusable model geometry buffers, copied into result-owned `Arc` slices on completion.
#[derive(Default)]
pub(crate) struct ModelStreams {
    pub(crate) refs: Vec<PackedModelRef>,
    pub(crate) lighting: Vec<PackedQuadLighting>,
    pub(crate) opaque: Vec<PackedModelDrawRef>,
    pub(crate) transparent: Vec<PackedModelDrawRef>,
}

impl ModelStreams {
    /// Counts temporary model buffer capacities, excluding published `Arc` results.
    pub(crate) fn retained_bytes(&self) -> usize {
        self.refs.capacity() * size_of::<PackedModelRef>()
            + self.lighting.capacity() * size_of::<PackedQuadLighting>()
            + (self.opaque.capacity() + self.transparent.capacity())
                * size_of::<PackedModelDrawRef>()
    }

    /// Clears model buffers and drops exceptional capacities above four ordinary sections.
    pub(crate) fn reset(&mut self) {
        let ref_limit = SIDE * SIDE * RETAIN_MULTIPLIER;
        let quad_limit = Face::ALL.len() * SIDE * SIDE * RETAIN_MULTIPLIER;
        reset_buffer(&mut self.refs, ref_limit);
        reset_buffer(&mut self.lighting, quad_limit);
        reset_buffer(&mut self.opaque, quad_limit);
        reset_buffer(&mut self.transparent, quad_limit);
    }
}

/// Reusable section-meshing buffers. Results never borrow these allocations.
#[derive(Default)]
pub struct MeshScratch {
    pub(crate) palette: PaletteScratch,
    pub(crate) cubes: CubeQuadStreams,
    pub(crate) models: ModelStreams,
    pub(crate) liquids: LiquidScratch,
}

/// Keep at most four ordinary sections' worth of any variable-size temporary buffer.
pub(crate) const RETAIN_MULTIPLIER: usize = 4;

impl MeshScratch {
    /// Heap bytes held for later jobs, excluding allocator metadata and published results.
    #[must_use]
    pub fn retained_bytes(&self) -> usize {
        self.palette.retained_bytes()
            + self.cubes.retained_bytes()
            + self.models.retained_bytes()
            + self.liquids.retained_bytes()
    }

    /// Clears temporary data and drops oversized allocations after a completed job.
    pub(crate) fn reset(&mut self) {
        self.palette.reset();
        self.cubes.reset();
        self.models.reset();
        self.liquids.reset();
    }
}

/// Clears a buffer without reallocating, discarding exceptional capacity above `limit`.
pub(crate) fn reset_buffer<T>(buffer: &mut Vec<T>, limit: usize) {
    if buffer.capacity() > limit {
        *buffer = Vec::new();
    } else {
        buffer.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_scratch_retains_warm_buffers_and_discards_oversized_streams() {
        let quad_limit = Face::ALL.len() * SIDE * SIDE * RETAIN_MULTIPLIER;
        let mut models = ModelStreams::default();
        models
            .refs
            .resize(SIDE * SIDE, PackedModelRef::new(0, 0, 0, 1));
        models
            .lighting
            .resize(SIDE * SIDE, PackedQuadLighting::default());
        models
            .opaque
            .resize(SIDE * SIDE, PackedModelDrawRef::new(0, 0));
        models
            .transparent
            .resize(SIDE * SIDE, PackedModelDrawRef::new(0, 0));
        let retained = models.retained_bytes();
        assert!(retained > 0);
        models.reset();
        assert_eq!(models.retained_bytes(), retained);
        assert!(models.refs.is_empty());
        assert!(models.lighting.is_empty());
        assert!(models.opaque.is_empty());
        assert!(models.transparent.is_empty());

        models
            .refs
            .resize(quad_limit + 1, PackedModelRef::new(0, 0, 0, 1));
        models
            .lighting
            .resize(quad_limit + 1, PackedQuadLighting::default());
        models
            .opaque
            .resize(quad_limit + 1, PackedModelDrawRef::new(0, 0));
        models
            .transparent
            .resize(quad_limit + 1, PackedModelDrawRef::new(0, 0));
        models.reset();
        assert_eq!(models.retained_bytes(), 0);
    }
}
