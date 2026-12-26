use std::cell::Cell;

use assets::{
    MODEL_QUAD_FLAG_FACE_MASK, ModelQuad, ModelTemplate, NetworkIdMode, RuntimeAssets, VisualKind,
};
use world::{MeshDependencyMask, MeshNeighbourhood, SubChunk};

use crate::{BlockClassifier, ContributorResolver, Face, PackedQuadLighting};

/// Light inputs for meshes baked without a light sampler.
pub const FULL_BRIGHT_BLOCK_LIGHT: u8 = 0;
pub const FULL_BRIGHT_SKY_LIGHT: u8 = 15;

const FIXED_HALF_BLOCK: i16 = 128;

/// One allocation-free block/sky sample owned by the render meshing boundary.
///
/// Block and sky light remain independent four-bit channels. Direct-sky
/// provenance is deliberately not a render channel: the world light solver
/// resolves it before exposing samples to meshing.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct MeshLightSample(u8);

impl MeshLightSample {
    pub const FULL_BRIGHT: Self = Self(FULL_BRIGHT_BLOCK_LIGHT | (FULL_BRIGHT_SKY_LIGHT << 4));

    #[must_use]
    pub const fn try_new(block: u8, sky: u8) -> Option<Self> {
        if block <= 15 && sky <= 15 {
            Some(Self(block | (sky << 4)))
        } else {
            None
        }
    }

    #[must_use]
    pub const fn block(self) -> u8 {
        self.0 & 15
    }

    #[must_use]
    pub const fn sky(self) -> u8 {
        self.0 >> 4
    }
}

/// Allocation-free source of solved block and sky light for mesh baking.
pub trait MeshLightSampler {
    fn sample(&self, coordinate: [i32; 3]) -> MeshLightSample;
}

impl<F> MeshLightSampler for F
where
    F: Fn([i32; 3]) -> MeshLightSample,
{
    fn sample(&self, coordinate: [i32; 3]) -> MeshLightSample {
        self(coordinate)
    }
}

/// Compatibility source used until a caller supplies its solved light view.
#[derive(Debug, Clone, Copy, Default)]
pub struct FullBrightLightSampler;

impl MeshLightSampler for FullBrightLightSampler {
    fn sample(&self, _coordinate: [i32; 3]) -> MeshLightSample {
        MeshLightSample::FULL_BRIGHT
    }
}

/// Bakes a face as in [`bake_quad_lighting_with_sampler`], with full-bright light.
/// Plain positions keep authored shading. Use [`QuadGeometry::Stored`] for a stored face
/// or [`bake_template_lighting_for_contributor`] for a [`crate::CellOverlay`].
#[must_use]
pub fn bake_quad_lighting(
    classifier: &BlockClassifier,
    assets: &RuntimeAssets,
    network_id_mode: NetworkIdMode,
    neighbourhood: &MeshNeighbourhood<'_>,
    block: [i32; 3],
    face: Face,
    geometry: impl Into<QuadGeometry>,
) -> PackedQuadLighting {
    bake_quad_lighting_with_sampler(
        classifier,
        assets,
        network_id_mode,
        neighbourhood,
        &FullBrightLightSampler,
        block,
        face,
        geometry,
    )
}

/// Bakes one face sidecar from solved block/sky light and geometric AO.
/// Plain positions keep authored corner AO even when a stored cube has identical corners.
/// Pass [`QuadGeometry::Stored`] to skip AO on an emitting cube face with no coincident
/// stored model face. Both paths use the primary surface's emission coefficient.
/// Use [`bake_template_lighting_for_contributor`] for a specific model or overlay and
/// [`bake_cube_face_lighting_with_sampler`] for a cube sharing a face with a model.
#[must_use]
#[allow(
    clippy::too_many_arguments,
    reason = "the sampler augments the established face-bake boundary without bundling unrelated assets"
)]
pub fn bake_quad_lighting_with_sampler<S: MeshLightSampler + ?Sized>(
    classifier: &BlockClassifier,
    assets: &RuntimeAssets,
    network_id_mode: NetworkIdMode,
    neighbourhood: &MeshNeighbourhood<'_>,
    light_sampler: &S,
    block: [i32; 3],
    face: Face,
    geometry: impl Into<QuadGeometry>,
) -> PackedQuadLighting {
    let inputs = DirectInputs {
        classifier,
        assets,
        network_id_mode,
        neighbourhood,
        sampler: light_sampler,
    };
    let cell = inputs.contributors(block);
    let emits = cell
        .primary_network_value()
        .is_some_and(|id| inputs.emits(id));
    let geometry = geometry.into();
    let positions = match geometry {
        QuadGeometry::Stored(points) | QuadGeometry::Authored(points) => points,
    };
    let origin = neighbourhood.block_origin();
    let path = if emits
        && matches!(geometry, QuadGeometry::Stored(_))
        && cell.unique_cube_face(
            assets,
            std::array::from_fn(|axis| origin[axis].wrapping_add(block[axis])),
            face,
            positions,
        ) {
        QuadLightingPath::Cube
    } else {
        QuadLightingPath::Direct
    };
    bake_quad_with(&inputs, block, face, positions, path, emits)
}

/// Bakes a face of the cell's primary terrain cube in the mesher's vertex order.
/// Emitting cubes suppress corner AO while retaining solved light samples.
#[must_use]
pub fn bake_cube_face_lighting_with_sampler<S: MeshLightSampler + ?Sized>(
    classifier: &BlockClassifier,
    assets: &RuntimeAssets,
    network_id_mode: NetworkIdMode,
    neighbourhood: &MeshNeighbourhood<'_>,
    light_sampler: &S,
    block: [i32; 3],
    face: Face,
) -> PackedQuadLighting {
    let inputs = DirectInputs {
        classifier,
        assets,
        network_id_mode,
        neighbourhood,
        sampler: light_sampler,
    };
    bake_quad(
        &inputs,
        block,
        face,
        cube_face_positions(face),
        inputs.surface_emits(block),
    )
}

/// One halo cell's inputs to a bake corner, read together.
#[derive(Clone, Copy)]
pub(crate) struct CellInputs {
    occludes: bool,
    shade_darkened: bool,
    light: MeshLightSample,
}

/// Occlusion and light lookups shared by the direct and cached bake paths.
pub(crate) trait LightingInputs {
    /// Whether terrain faces interpolate neighbouring light and geometric shade.
    fn smooth_lighting(&self) -> bool {
        true
    }
    /// Native cached solid-render bit, independent of geometric face coverage.
    fn occludes(&self, coordinate: [i32; 3]) -> bool;
    /// Native shade brightness is 0.2 for leaves and solid render blocks; only
    /// the latter also block diagonal light sampling. Light emission does not
    /// count, so torches and lanterns leave neighbouring faces unshaded.
    fn shade_darkened(&self, coordinate: [i32; 3]) -> bool {
        self.occludes(coordinate)
    }
    fn sample(&self, coordinate: [i32; 3]) -> MeshLightSample;
    /// [`Self::occludes`], [`Self::shade_darkened`] and [`Self::sample`] of one cell; caches
    /// answer all three from one lookup.
    fn cell(&self, coordinate: [i32; 3]) -> CellInputs {
        CellInputs {
            occludes: self.occludes(coordinate),
            shade_darkened: self.shade_darkened(coordinate),
            light: self.sample(coordinate),
        }
    }
}

struct DirectInputs<'a, 'n, S: MeshLightSampler + ?Sized> {
    classifier: &'a BlockClassifier,
    assets: &'a RuntimeAssets,
    network_id_mode: NetworkIdMode,
    neighbourhood: &'a MeshNeighbourhood<'n>,
    sampler: &'a S,
}

impl<S: MeshLightSampler + ?Sized> LightingInputs for DirectInputs<'_, '_, S> {
    fn occludes(&self, coordinate: [i32; 3]) -> bool {
        sample_solid_render(
            self.classifier,
            self.assets,
            self.network_id_mode,
            self.neighbourhood,
            coordinate,
        )
    }

    fn shade_darkened(&self, coordinate: [i32; 3]) -> bool {
        self.occludes(coordinate) || self.leaf_shaded(coordinate)
    }

    fn sample(&self, coordinate: [i32; 3]) -> MeshLightSample {
        self.sampler.sample(coordinate)
    }
}

impl<S: MeshLightSampler + ?Sized> DirectInputs<'_, '_, S> {
    /// Resolves the same cell contributors as the terrain mesher.
    fn contributors(&self, block: [i32; 3]) -> crate::ResolvedContributors {
        let Some((chunk, local)) = self.neighbourhood.block_source(block) else {
            return crate::ResolvedContributors::default();
        };
        ContributorResolver::resolve_direct(
            *self.classifier,
            self.assets,
            self.network_id_mode,
            chunk,
            local,
        )
    }

    /// Reads the emission of one contributor in the caller's network ID mode.
    fn emits(&self, network_value: u32) -> bool {
        self.assets
            .resolve(self.network_id_mode, network_value)
            .light_properties()
            .emission()
            > 0
    }

    /// Reads emission for a standalone bake from the cell's primary surface.
    fn surface_emits(&self, block: [i32; 3]) -> bool {
        self.contributors(block)
            .primary_network_value()
            .is_some_and(|id| self.emits(id))
    }

    /// Whether the storage-zero block is a leaf, which darkens shade whatever its solidity.
    fn leaf_shaded(&self, coordinate: [i32; 3]) -> bool {
        let Some((chunk, local)) = self.neighbourhood.block_source(coordinate) else {
            return false;
        };
        chunk
            .runtime_id(0, local[0], local[1], local[2])
            .filter(|&id| !self.classifier.is_air(id))
            .is_some_and(|id| {
                let visual = self.assets.resolve(self.network_id_mode, id);
                // Vanilla shade brightness also counts leaves, whatever their solidity.
                visual.flags().contains(assets::BlockFlags::LEAF_MODEL)
            })
    }
}

const HALO_SIDE: usize = 18;
const HALO_VOLUME: usize = HALO_SIDE * HALO_SIDE * HALO_SIDE;

const CELL_OCCLUDES: u16 = 1 << 8;
const CELL_SHADE_DARKENED: u16 = 1 << 9;
const CELL_LIGHT_KNOWN: u16 = 1 << 10;
const CELL_OCCLUSION_KNOWN: u16 = 1 << 11;
const CELL_SHADE_KNOWN: u16 = 1 << 12;
const CELL_KNOWN: u16 = CELL_LIGHT_KNOWN | CELL_OCCLUSION_KNOWN | CELL_SHADE_KNOWN;

/// Per-mesh memo of light samples and native solid-render bits over the one-block
/// halo, filled lazily so sparse sub-chunks resolve only what their faces touch.
/// Misses read the mesh's per-palette-value bits rather than resolving each cell. One word per
/// cell holds the packed light sample, both occlusion bits and which of the three are known.
pub(crate) struct MeshLightingCache<'a, 'n, S: MeshLightSampler + ?Sized> {
    smooth_lighting: bool,
    direct: DirectInputs<'a, 'n, S>,
    bits: &'a crate::palette_bits::NeighbourhoodBlockBits<'a, 'n>,
    cells: [Cell<u16>; HALO_VOLUME],
}

impl<'a, 'n, S: MeshLightSampler + ?Sized> MeshLightingCache<'a, 'n, S> {
    pub(crate) fn new(
        classifier: &'a BlockClassifier,
        assets: &'a RuntimeAssets,
        network_id_mode: NetworkIdMode,
        neighbourhood: &'a MeshNeighbourhood<'n>,
        sampler: &'a S,
        bits: &'a crate::palette_bits::NeighbourhoodBlockBits<'a, 'n>,
        smooth_lighting: bool,
    ) -> Self {
        Self {
            smooth_lighting,
            direct: DirectInputs {
                classifier,
                assets,
                network_id_mode,
                neighbourhood,
                sampler,
            },
            bits,
            cells: [const { Cell::new(0) }; HALO_VOLUME],
        }
    }
}

impl<S: MeshLightSampler + ?Sized> MeshLightingCache<'_, '_, S> {
    fn occludes_at(&self, index: usize, coordinate: [i32; 3]) -> bool {
        let cell = &self.cells[index];
        if cell.get() & CELL_OCCLUSION_KNOWN == 0 {
            let occludes = u16::from(self.bits.solid_render(coordinate)) * CELL_OCCLUDES;
            cell.set(cell.get() | occludes | CELL_OCCLUSION_KNOWN);
        }
        cell.get() & CELL_OCCLUDES != 0
    }

    fn shade_darkened_at(&self, index: usize, coordinate: [i32; 3]) -> bool {
        let cell = &self.cells[index];
        if cell.get() & CELL_SHADE_KNOWN == 0 {
            let darkened = self.occludes_at(index, coordinate)
                || self.bits.layer(0, coordinate) & crate::palette_bits::SHADE_LEAF != 0;
            cell.set(cell.get() | (u16::from(darkened) * CELL_SHADE_DARKENED) | CELL_SHADE_KNOWN);
        }
        cell.get() & CELL_SHADE_DARKENED != 0
    }

    fn sample_at(&self, index: usize, coordinate: [i32; 3]) -> MeshLightSample {
        let cell = &self.cells[index];
        if cell.get() & CELL_LIGHT_KNOWN == 0 {
            let light = u16::from(self.direct.sample(coordinate).0);
            cell.set(cell.get() | light | CELL_LIGHT_KNOWN);
        }
        MeshLightSample(cell.get() as u8)
    }
}

impl<S: MeshLightSampler + ?Sized> LightingInputs for MeshLightingCache<'_, '_, S> {
    /// Uses the quality captured when this mesh cache was created.
    fn smooth_lighting(&self) -> bool {
        self.smooth_lighting
    }
    fn occludes(&self, coordinate: [i32; 3]) -> bool {
        halo_index(coordinate).map_or_else(
            || self.direct.occludes(coordinate),
            |index| self.occludes_at(index, coordinate),
        )
    }

    fn shade_darkened(&self, coordinate: [i32; 3]) -> bool {
        halo_index(coordinate).map_or_else(
            || self.direct.shade_darkened(coordinate),
            |index| self.shade_darkened_at(index, coordinate),
        )
    }

    fn sample(&self, coordinate: [i32; 3]) -> MeshLightSample {
        halo_index(coordinate).map_or_else(
            || self.direct.sample(coordinate),
            |index| self.sample_at(index, coordinate),
        )
    }

    fn cell(&self, coordinate: [i32; 3]) -> CellInputs {
        let Some(index) = halo_index(coordinate) else {
            return self.direct.cell(coordinate);
        };
        if self.cells[index].get() & CELL_KNOWN != CELL_KNOWN {
            self.occludes_at(index, coordinate);
            self.shade_darkened_at(index, coordinate);
            self.sample_at(index, coordinate);
        }
        let cell = self.cells[index].get();
        CellInputs {
            occludes: cell & CELL_OCCLUDES != 0,
            shade_darkened: cell & CELL_SHADE_DARKENED != 0,
            light: MeshLightSample(cell as u8),
        }
    }
}

fn halo_index(coordinate: [i32; 3]) -> Option<usize> {
    let [x, y, z] = coordinate.map(|value| {
        usize::try_from(value.wrapping_add(1))
            .ok()
            .filter(|&v| v < HALO_SIDE)
    });
    Some((x? * HALO_SIDE + y?) * HALO_SIDE + z?)
}

pub(crate) fn bake_quad<I: LightingInputs + ?Sized>(
    inputs: &I,
    block: [i32; 3],
    face: Face,
    positions: [[i16; 3]; 4],
    emitting_block: bool,
) -> PackedQuadLighting {
    bake_quad_with(
        inputs,
        block,
        face,
        positions,
        QuadLightingPath::Cube,
        emitting_block,
    )
}

/// Current liquid tessellation never applies terrain AO;
/// sides and the bottom repeat one outward-cell sample across the whole face.
pub(crate) fn bake_liquid_quad<I: LightingInputs + ?Sized>(
    inputs: &I,
    block: [i32; 3],
    face: Face,
    positions: [[i16; 3]; 4],
) -> PackedQuadLighting {
    if face != Face::PositiveY {
        return lighting_at(inputs.sample(add_normal(block, face_basis(face).0)));
    }
    // Incomplete top-light parity: native averages four admitted samples in the
    // y+1 plane, rounding each channel. Admission uses a per-block property > 0.5,
    // which is not carried by LightingInputs and is not the solid-render bit
    // (ordinary ice is non-solid but retains 0.0 here). Preserve the existing
    // top light/admission until that independent native property is available.
    let top = bake_quad_in_plane(
        inputs,
        block,
        face,
        positions,
        QuadLightingPath::LiquidTop,
        false,
    );
    PackedQuadLighting::new(top.samples().map(|sample| sample & 0x00ff))
}

enum QuadLightingPath {
    Cube,
    Direct,
    Template,
    LiquidTop,
}

/// Bakes lighting for the selected face path in either smooth or flat mode.
fn bake_quad_with<I: LightingInputs + ?Sized>(
    inputs: &I,
    block: [i32; 3],
    face: Face,
    positions: [[i16; 3]; 4],
    path: QuadLightingPath,
    emitting_block: bool,
) -> PackedQuadLighting {
    if !inputs.smooth_lighting() {
        return bake_flat_quad(inputs, block, face, positions, emitting_block);
    }
    bake_quad_in_plane(inputs, block, face, positions, path, emitting_block)
}

/// Repeats one face light sample without corner interpolation or ambient occlusion.
fn bake_flat_quad<I: LightingInputs + ?Sized>(
    inputs: &I,
    block: [i32; 3],
    face: Face,
    positions: [[i16; 3]; 4],
    emitting_block: bool,
) -> PackedQuadLighting {
    let (normal, _, _) = face_basis(face);
    let axis = normal
        .iter()
        .position(|&value| value != 0)
        .expect("face axis");
    let boundary = positions.iter().all(|position| {
        if normal[axis] < 0 {
            position[axis] <= 0
        } else {
            position[axis] == 256
        }
    });
    let sample = inputs.sample(if boundary {
        add_normal(block, normal)
    } else {
        block
    });
    let packed = pack_sample(sample.block(), sample.sky(), 0) | (u16::from(emitting_block) << 11);
    PackedQuadLighting::new([packed; 4])
}

fn bake_quad_in_plane<I: LightingInputs + ?Sized>(
    inputs: &I,
    block: [i32; 3],
    face: Face,
    positions: [[i16; 3]; 4],
    path: QuadLightingPath,
    emitting_block: bool,
) -> PackedQuadLighting {
    let (normal, tangent_a, tangent_b) = face_basis(face);
    let outward = add_normal(block, normal);
    let axis = normal.iter().position(|&n| n != 0).expect("face axis");
    let boundary = !matches!(path, QuadLightingPath::Template)
        || positions.iter().all(|p| {
            let position = f32::from(p[axis]) / 256.0;
            if normal[axis] < 0 {
                position <= 0.0005
            } else {
                position >= 0.9995
            }
        });
    // Vanilla moves only the center light sample when the OWN block's
    // cached solid bit is set. Tangential AO/light samples follow boundary alone.
    let light_origin =
        if boundary && (matches!(path, QuadLightingPath::LiquidTop) || inputs.occludes(block)) {
            outward
        } else {
            block
        };
    let plane_normal = if boundary { normal } else { [0; 3] };
    // Native AO/flat tessellation reads the rendered block’s emission
    // from the rendered contributor, not the union of colocated storage layers.
    // Solved light samples still include every contributor's physical emission.
    let emitter = u16::from(emitting_block) << 11;
    let shade_face = u8::from(inputs.shade_darkened(outward));
    let suppress_shade = emitting_block && matches!(path, QuadLightingPath::Cube);
    let origin_light = inputs.sample(light_origin);
    // Two corners share each side cell.
    let (mut sides_a, mut sides_b) = ([None; 2], [None; 2]);
    let samples = positions.map(|position| {
        let sign_a = corner_sign(position[tangent_a]);
        let sign_b = corner_sign(position[tangent_b]);
        let corner = offset(
            block,
            plane_normal,
            tangent_a,
            sign_a,
            Some((tangent_b, sign_b)),
        );
        let a = *sides_a[usize::from(sign_a > 0)].get_or_insert_with(|| {
            inputs.cell(offset(block, plane_normal, tangent_a, sign_a, None))
        });
        let b = *sides_b[usize::from(sign_b > 0)].get_or_insert_with(|| {
            inputs.cell(offset(block, plane_normal, tangent_b, sign_b, None))
        });
        // Vanilla ambient occlusion averages four independent 0.2/1 shade samples. Its diagonal fallback
        // uses the solid-render bits, not those shade samples: two leaves may
        // darken the vertex while still admitting the diagonal's light.
        let diagonal = if a.occludes && b.occludes {
            a
        } else {
            inputs.cell(corner)
        };
        let ao = u8::from(a.shade_darkened)
            + u8::from(b.shade_darkened)
            + u8::from(diagonal.shade_darkened);
        let light = maximum_light([origin_light, a.light, b.light, diagonal.light]);
        let shade = if suppress_shade { 0 } else { ao + shade_face };
        pack_sample(light.block(), light.sky(), shade) | emitter
    });
    PackedQuadLighting::new(samples)
}

/// Bakes exactly one sidecar for every quad in a template's immutable order; `rotation` is the
/// model turn the shader applies (see [`crate::MODEL_TURN_X_SHIFT`]). As with
/// [`bake_template_lighting_with_sampler`], ambiguous cube emission returns `None`.
#[must_use]
pub fn bake_template_lighting(
    classifier: &BlockClassifier,
    assets: &RuntimeAssets,
    network_id_mode: NetworkIdMode,
    neighbourhood: &MeshNeighbourhood<'_>,
    block: [i32; 3],
    template_id: u32,
    rotation: u32,
) -> Option<Vec<PackedQuadLighting>> {
    bake_template_lighting_with_sampler(
        classifier,
        assets,
        network_id_mode,
        neighbourhood,
        &FullBrightLightSampler,
        block,
        template_id,
        rotation,
    )
}

/// Bakes one sampler-driven sidecar for every immutable template quad.
/// Generated cubes without a matching stored contributor keep AO and use the primary
/// surface's emission, as other templates do. If matching cube contributors disagree on
/// emission, returns `None`. Use [`bake_template_lighting_for_contributor`] for a specific
/// contributor or an overlay supplied separately from storage.
#[must_use]
#[allow(
    clippy::too_many_arguments,
    reason = "the sampler augments the established template-bake boundary without bundling unrelated assets"
)]
pub fn bake_template_lighting_with_sampler<S: MeshLightSampler + ?Sized>(
    classifier: &BlockClassifier,
    assets: &RuntimeAssets,
    network_id_mode: NetworkIdMode,
    neighbourhood: &MeshNeighbourhood<'_>,
    light_sampler: &S,
    block: [i32; 3],
    template_id: u32,
    rotation: u32,
) -> Option<Vec<PackedQuadLighting>> {
    let inputs = DirectInputs {
        classifier,
        assets,
        network_id_mode,
        neighbourhood,
        sampler: light_sampler,
    };
    let (_, quads) = template_geometry(assets, template_id)?;
    let source = if quads
        .iter()
        .any(|quad| quad.flags & assets::MODEL_QUAD_FLAG_CUBE_LIGHTING != 0)
    {
        let mut emissions = inputs
            .template_contributors(block, template_id)
            .map(|id| inputs.emits(id));
        match emissions.next() {
            Some(emitting) => {
                if emissions.any(|other| other != emitting) {
                    return None;
                }
                TemplateLighting::Stored(emitting)
            }
            None => TemplateLighting::Authored(inputs.surface_emits(block)),
        }
    } else {
        TemplateLighting::Authored(inputs.surface_emits(block))
    };
    inputs.bake_part(block, template_id, rotation, u32::MAX, source)
}

mod contributor;
pub use contributor::{QuadGeometry, TemplateContributor, bake_template_lighting_for_contributor};

/// Resolves a template and its complete quad span.
fn template_geometry(
    assets: &RuntimeAssets,
    template_id: u32,
) -> Option<(&ModelTemplate, &[ModelQuad])> {
    let template = assets.model_templates().get(template_id as usize)?;
    let start = template.quad_start as usize;
    let end = start.checked_add(template.quad_count as usize)?;
    Some((template, assets.model_quads().get(start..end)?))
}

/// Model lighting provenance and the contributor's emission flag.
pub(crate) enum TemplateLighting {
    Stored(bool),
    Authored(bool),
}

/// Appends one record per template quad. A quad outside `visible` is never drawn, so its record
/// only keeps the later quads at their index.
#[expect(
    clippy::too_many_arguments,
    reason = "internal helper extends template parameters with the caller's reusable output vector"
)]
pub(crate) fn bake_template<I: LightingInputs + ?Sized>(
    inputs: &I,
    assets: &RuntimeAssets,
    block: [i32; 3],
    template_id: u32,
    rotation: u32,
    visible: u32,
    source: TemplateLighting,
    output: &mut Vec<PackedQuadLighting>,
) -> bool {
    let Some((template, quads)) = template_geometry(assets, template_id) else {
        return false;
    };
    // Lily pads, bubble columns and torches read light at their own cell.
    // Neither neighbor AO nor terrain's underside face coefficient is applied.
    if template.flags
        & (assets::MODEL_TEMPLATE_FLAG_LILY_PAD
            | assets::MODEL_TEMPLATE_FLAG_BUBBLE_COLUMN
            | assets::MODEL_TEMPLATE_FLAG_TORCH)
        != 0
    {
        output.extend(std::iter::repeat_n(
            lighting_at(inputs.sample(block)),
            quads.len(),
        ));
        return true;
    }
    let base = output.len();
    output.reserve(quads.len());
    let emitting_block = match source {
        TemplateLighting::Stored(emitting) | TemplateLighting::Authored(emitting) => emitting,
    };
    let emitting_stored = matches!(source, TemplateLighting::Stored(true));
    let mut surroundings = None;
    for (index, quad) in quads.iter().enumerate() {
        if !detail::quad_is_drawn(visible, index) {
            output.push(PackedQuadLighting::default());
            continue;
        }
        let turn = |position| crate::overlays::turn_model_position(position, rotation);
        let positions = quad.positions.map(turn);
        let flags = assets.material(quad.material).flags;
        let component = flags & assets::MATERIAL_FLAG_NORMAL_DIMMING != 0;
        let emitting_cube =
            emitting_stored && quad.flags & assets::MODEL_QUAD_FLAG_CUBE_LIGHTING != 0;
        output.push(if component && inputs.smooth_lighting() {
            let lighting = component::bake_quad(inputs, block, positions, flags, &mut surroundings);
            if emitting_cube {
                let light_mask = (1 << crate::LIGHT_SAMPLE_DARKNESS_SHIFT) - 1;
                PackedQuadLighting::new(lighting.samples().map(|sample| sample & light_mask))
            } else {
                lighting
            }
        } else if let Some(face) = model_quad_face(*quad, rotation) {
            // A component sample holds darkness where others flag an emitter.
            let emitting = emitting_block && !component;
            let path = if emitting_cube {
                QuadLightingPath::Cube
            } else {
                QuadLightingPath::Template
            };
            bake_quad_with(inputs, block, face, positions, path, emitting)
        } else {
            lighting_at(inputs.sample(block))
        });
    }
    detail::inherit_detail_lighting(quads, rotation, visible, &mut output[base..]);
    true
}

/// Nether portals take vanilla's flat lighting path: boundary-adjacent light, own light
/// on inset faces, no AO, and the registered emission as a per-face minimum.
pub(crate) fn bake_portal_template<I: LightingInputs + ?Sized>(
    inputs: &I,
    assets: &RuntimeAssets,
    block: [i32; 3],
    template_id: u32,
    emission: u8,
    output: &mut Vec<PackedQuadLighting>,
) -> bool {
    let Some(template) = assets.model_templates().get(template_id as usize) else {
        return false;
    };
    let start = template.quad_start as usize;
    let Some(end) = start.checked_add(template.quad_count as usize) else {
        return false;
    };
    let Some(quads) = assets.model_quads().get(start..end) else {
        return false;
    };
    output.reserve(quads.len());
    for quad in quads {
        let sample_position = model_quad_face(*quad, 0).map_or(block, |face| {
            let (normal, _, _) = face_basis(face);
            let axis = normal.iter().position(|&n| n != 0).expect("face axis");
            let boundary = quad.positions.iter().all(|position| {
                if normal[axis] < 0 {
                    position[axis] <= 0
                } else {
                    position[axis] >= 256
                }
            });
            if boundary {
                add_normal(block, normal)
            } else {
                block
            }
        });
        let sample = inputs.sample(sample_position);
        let packed = pack_sample(sample.block().max(emission), sample.sky(), 0)
            | (u16::from(emission > 0) << 11);
        output.push(PackedQuadLighting::new([packed; 4]));
    }
    true
}

/// Computes diagonal sampling requirements directly from storage palettes.
/// No 4,096-block temporary array is created.
#[must_use]
pub fn mesh_dependency_mask(
    classifier: &BlockClassifier,
    assets: &RuntimeAssets,
    network_id_mode: NetworkIdMode,
    sub_chunk: &SubChunk,
) -> MeshDependencyMask {
    let mut mask = MeshDependencyMask::default();
    for storage in sub_chunk.storages() {
        for &network_value in storage.palette().values() {
            if classifier.is_air(network_value) {
                continue;
            }
            match assets.resolve(network_id_mode, network_value).kind() {
                VisualKind::Cube | VisualKind::Cross | VisualKind::Model => mask.diagonal_ao = true,
                VisualKind::Liquid => mask.liquid = true,
                VisualKind::Diagnostic | VisualKind::Invisible => {}
            }
            if assets.resolve(network_id_mode, network_value).variant()
                & assets::BLOCK_VISUAL_VARIANT_SEASONAL_LEAF
                != 0
            {
                mask.seasonal_foliage = true;
            }
            if mask.diagonal_ao && mask.liquid && mask.seasonal_foliage {
                return mask;
            }
        }
    }
    mask
}

pub(crate) const fn full_bright_lighting() -> PackedQuadLighting {
    PackedQuadLighting::new([pack_sample(FULL_BRIGHT_BLOCK_LIGHT, FULL_BRIGHT_SKY_LIGHT, 0); 4])
}

const fn lighting_at(sample: MeshLightSample) -> PackedQuadLighting {
    PackedQuadLighting::new([pack_sample(sample.block(), sample.sky(), 0); 4])
}

/// Vanilla selects the brightest sample independently for each channel.
fn maximum_light<const N: usize>(samples: [MeshLightSample; N]) -> MeshLightSample {
    let block = samples.iter().map(|s| s.block()).max().unwrap_or(0);
    let sky = samples.iter().map(|s| s.sky()).max().unwrap_or(0);
    MeshLightSample::try_new(block, sky).expect("maximum nibbles remain bounded")
}

const fn pack_sample(block: u8, sky: u8, ao: u8) -> u16 {
    debug_assert!(block <= 15 && sky <= 15 && ao <= 4);
    (block as u16) | ((sky as u16) << 4) | ((ao as u16) << 8)
}

fn sample_solid_render(
    classifier: &BlockClassifier,
    assets: &RuntimeAssets,
    network_id_mode: NetworkIdMode,
    neighbourhood: &MeshNeighbourhood<'_>,
    coordinate: [i32; 3],
) -> bool {
    let Some((sub_chunk, local)) = neighbourhood.block_source(coordinate) else {
        return false;
    };
    (0..sub_chunk.storages().len()).any(|layer| {
        sub_chunk
            .runtime_id(layer, local[0], local[1], local[2])
            .is_some_and(|network_value| {
                if classifier.is_air(network_value) {
                    return false;
                }
                let visual = assets.resolve(network_id_mode, network_value);
                // TopSnow's constructor clears solid-render for
                // every height. Its height-7 face coverage still culls geometry.
                visual.variant() != assets::BLOCK_VISUAL_VARIANT_TOP_SNOW
                    && visual
                        .flags()
                        .contains(assets::BlockFlags::OCCLUDES_FULL_FACE)
            })
    })
}

const fn face_basis(face: Face) -> ([i32; 3], usize, usize) {
    match face {
        Face::NegativeX => ([-1, 0, 0], 1, 2),
        Face::PositiveX => ([1, 0, 0], 1, 2),
        Face::NegativeY => ([0, -1, 0], 0, 2),
        Face::PositiveY => ([0, 1, 0], 0, 2),
        Face::NegativeZ => ([0, 0, -1], 0, 1),
        Face::PositiveZ => ([0, 0, 1], 0, 1),
    }
}

const fn corner_sign(value: i16) -> i32 {
    if value < FIXED_HALF_BLOCK { -1 } else { 1 }
}

fn offset(
    mut block: [i32; 3],
    normal: [i32; 3],
    tangent_axis: usize,
    tangent_sign: i32,
    second_tangent: Option<(usize, i32)>,
) -> [i32; 3] {
    for axis in 0..3 {
        block[axis] += normal[axis];
    }
    block[tangent_axis] += tangent_sign;
    if let Some((axis, sign)) = second_tangent {
        block[axis] += sign;
    }
    block
}

const fn add_normal(mut block: [i32; 3], normal: [i32; 3]) -> [i32; 3] {
    block[0] += normal[0];
    block[1] += normal[1];
    block[2] += normal[2];
    block
}

pub(crate) const fn cube_face_positions(face: Face) -> [[i16; 3]; 4] {
    match face {
        Face::NegativeX => [[0, 0, 0], [0, 0, 256], [0, 256, 256], [0, 256, 0]],
        Face::PositiveX => [[256, 0, 0], [256, 256, 0], [256, 256, 256], [256, 0, 256]],
        Face::NegativeY => [[0, 0, 0], [256, 0, 0], [256, 0, 256], [0, 0, 256]],
        Face::PositiveY => [[0, 256, 0], [0, 256, 256], [256, 256, 256], [256, 256, 0]],
        Face::NegativeZ => [[0, 0, 0], [0, 256, 0], [256, 256, 0], [256, 0, 0]],
        Face::PositiveZ => [[0, 0, 256], [256, 0, 256], [256, 256, 256], [0, 256, 256]],
    }
}

/// The face `quad` lies on after the model turn `rotation`, if it lies on one.
const fn model_quad_face(quad: ModelQuad, rotation: u32) -> Option<Face> {
    let face = match quad.flags & MODEL_QUAD_FLAG_FACE_MASK {
        1 => Some(Face::NegativeY),
        2 => Some(Face::PositiveY),
        3 => Some(Face::NegativeX),
        4 => Some(Face::PositiveX),
        5 => Some(Face::NegativeZ),
        6 => Some(Face::PositiveZ),
        _ => None,
    };
    rotate_face(face, rotation)
}

/// `face` after the model turn `rotation`: its quarter turns about x, each taking +y to +z, then
/// its quarter turns about y, as [`crate::overlays::turn_model_position`] turns positions.
const fn rotate_face(mut face: Option<Face>, rotation: u32) -> Option<Face> {
    let mut x_turns =
        (rotation & crate::overlays::MODEL_TURN_X_MASK) >> crate::overlays::MODEL_TURN_X_SHIFT;
    while x_turns > 0 {
        face = match face {
            Some(Face::PositiveY) => Some(Face::PositiveZ),
            Some(Face::PositiveZ) => Some(Face::NegativeY),
            Some(Face::NegativeY) => Some(Face::NegativeZ),
            Some(Face::NegativeZ) => Some(Face::PositiveY),
            other => other,
        };
        x_turns -= 1;
    }
    match (face, rotation & crate::overlays::MODEL_TURN_Y_MASK) {
        (Some(Face::NegativeX), 1) => Some(Face::NegativeZ),
        (Some(Face::PositiveX), 1) => Some(Face::PositiveZ),
        (Some(Face::NegativeZ), 1) => Some(Face::PositiveX),
        (Some(Face::PositiveZ), 1) => Some(Face::NegativeX),
        (Some(Face::NegativeX), 2) => Some(Face::PositiveX),
        (Some(Face::PositiveX), 2) => Some(Face::NegativeX),
        (Some(Face::NegativeZ), 2) => Some(Face::PositiveZ),
        (Some(Face::PositiveZ), 2) => Some(Face::NegativeZ),
        (Some(Face::NegativeX), 3) => Some(Face::PositiveZ),
        (Some(Face::PositiveX), 3) => Some(Face::NegativeZ),
        (Some(Face::NegativeZ), 3) => Some(Face::NegativeX),
        (Some(Face::PositiveZ), 3) => Some(Face::PositiveX),
        (other, _) => other,
    }
}

#[path = "lighting/component.rs"]
mod component;
#[path = "lighting/detail.rs"]
mod detail;

#[cfg(test)]
#[path = "lighting/flat_tests.rs"]
mod flat_tests;
#[cfg(test)]
#[path = "lighting/hidden_quad_tests.rs"]
mod hidden_quad_tests;
#[cfg(test)]
#[path = "lighting/native_planes.rs"]
mod native_planes;

#[cfg(test)]
#[path = "lighting/native_liquid.rs"]
mod native_liquid;

#[cfg(test)]
mod tests;
