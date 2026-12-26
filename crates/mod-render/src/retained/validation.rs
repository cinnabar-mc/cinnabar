use super::*;
use mod_api::*;

/// Admits immutable topology and caches every fact needed by later instance validation.
pub(super) fn geometry(spec: GeometrySpec) -> Result<Geometry, DrawError> {
    let (vertices, indices, closed, polyline) = match spec {
        GeometrySpec::Blocks(grid) => return grid.admit(),
        GeometrySpec::Triangles { vertices, indices } => (vertices, indices, false, false),
        GeometrySpec::Polyline { vertices, closed } => (vertices, Vec::new(), closed, true),
    };
    if vertices.len() > MAX_DRAW_VERTICES || indices.len() > MAX_DRAW_INDICES {
        return Err(error(ErrorCode::BudgetExceeded, "geometry elements"));
    }
    if vertices.len() < if polyline { 2 } else { 3 }
        || (!polyline && (indices.is_empty() || !indices.len().is_multiple_of(3)))
        || indices
            .iter()
            .any(|&index| index as usize >= vertices.len())
    {
        return Err(error(ErrorCode::Invalid, "geometry topology or vertex"));
    }
    let expanded_vertices =
        drawing::expanded_vertices(vertices.len(), indices.len(), polyline, closed);
    if expanded_vertices > MAX_DRAW_EXPANDED_VERTICES {
        return Err(error(ErrorCode::BudgetExceeded, "expanded vertices"));
    }
    let mut bounds = [vertices[0].position; 2];
    let mut radius_squared = 0_f64;
    let mut distances = Vec::with_capacity(if polyline { vertices.len() } else { 0 });
    let mut previous = vertices[0].position;
    let mut distance = 0.;
    let mut segments = 0;
    for vertex in &vertices {
        #[cfg(test)]
        super::tests::work::VERTEX_VISITS.with(|visits| visits.set(visits.get() + 1));
        if !vertex
            .position
            .iter()
            .chain(&vertex.uv)
            .chain(&vertex.data)
            .all(|v| v.is_finite())
            || vertex
                .position
                .iter()
                .any(|v| v.abs() > MAX_PRIMITIVE_EXTENT_BLOCKS)
            || !color(vertex.color)
        {
            return Err(error(ErrorCode::Invalid, "geometry topology or vertex"));
        }
        for (axis, &position) in vertex.position.iter().enumerate() {
            bounds[0][axis] = bounds[0][axis].min(position);
            bounds[1][axis] = bounds[1][axis].max(position);
        }
        radius_squared =
            radius_squared.max(vertex.position.iter().map(|v| f64::from(*v).powi(2)).sum());
        if polyline {
            segments += usize::from(vertex.position != previous);
            distance += vertex
                .position
                .iter()
                .zip(previous)
                .map(|(a, b)| (a - b).powi(2))
                .sum::<f32>()
                .sqrt();
            distances.push(distance);
            previous = vertex.position;
        }
    }
    let mesh_vertices = if polyline {
        segments += usize::from(closed && previous != vertices[0].position);
        if segments == 0 {
            0
        } else {
            segments * 6 + (segments + usize::from(!closed)) * drawing::ROUND_SEGMENTS * 3
        }
    } else {
        indices.len()
    };
    let bytes = vertices.len() * std::mem::size_of::<Vertex>()
        + indices.len() * std::mem::size_of::<u32>()
        + distances.len() * std::mem::size_of::<f32>();
    Ok(Geometry {
        blocks: None,
        bounds,
        radius: radius_squared.sqrt() as f32,
        bytes,
        expanded_vertices,
        mesh_vertices,
        vertices: vertices.into(),
        indices: indices.into(),
        distances: distances.into(),
        closed,
        polyline,
    })
}

/// Immutable storage charged for live geometry and renderer-held generations.
#[derive(Clone, Copy, Default)]
pub(super) struct Storage {
    cells: usize,
    expanded: usize,
    geometries: usize,
    vertices: usize,
    indices: usize,
    bytes: usize,
}

impl Storage {
    /// Adds or releases one allocation without walking its payload.
    pub fn adjust(&mut self, geometry: &Geometry, add: bool) {
        let adjust = |total: usize, amount| if add { total + amount } else { total - amount };
        self.geometries = adjust(self.geometries, 1);
        self.cells = adjust(
            self.cells,
            geometry.blocks().map_or(0, |g| g.grid.cells.len()),
        );
        self.expanded = adjust(self.expanded, geometry.expanded_vertices);
        self.vertices = adjust(self.vertices, geometry.vertices.len());
        self.indices = adjust(self.indices, geometry.indices.len());
        self.bytes = adjust(self.bytes, geometry.bytes);
    }

    /// Keeps local and transferred drawings on the same limits and error ordering.
    pub fn check(
        &self,
        retired: &Self,
        instances: usize,
        blocks: usize,
        triangles: usize,
    ) -> Result<(), DrawError> {
        for (amount, limit, label) in [
            (
                self.cells + retired.cells,
                drawing::MAX_BLOCK_CELLS,
                "block cells",
            ),
            (
                blocks,
                drawing::MAX_BLOCK_DRAW_TRIANGLES,
                "block draw triangles",
            ),
            (
                triangles.saturating_mul(3),
                MAX_DRAW_VERTEX_WORK,
                "vertex work",
            ),
            (
                self.expanded + retired.expanded,
                MAX_DRAW_EXPANDED_VERTICES,
                "expanded vertices",
            ),
            (
                self.geometries + retired.geometries,
                MAX_DRAW_GEOMETRIES,
                "geometries",
            ),
            (instances, MAX_DRAW_INSTANCES, "instances"),
            (
                self.vertices + retired.vertices,
                MAX_DRAW_VERTICES,
                "vertices",
            ),
            (self.indices + retired.indices, MAX_DRAW_INDICES, "indices"),
            (
                self.bytes + retired.bytes,
                MAX_DRAW_GEOMETRY_BYTES,
                "geometry bytes",
            ),
        ] {
            if amount > limit {
                return Err(error(ErrorCode::BudgetExceeded, label));
            }
        }
        Ok(())
    }
}

/// Accounts retiring snapshots until their renderer references have been released.
pub(super) fn budget(resources: &Resources, retired: &[Arc<Geometry>]) -> Result<(), DrawError> {
    let mut storage = Storage::default();
    for geometry in resources
        .geometry
        .values()
        .chain(retired.iter().filter(|g| {
            Arc::strong_count(g) > 1
                && !resources.geometry.values().any(|live| Arc::ptr_eq(g, live))
        }))
    {
        storage.adjust(geometry, true);
    }
    let blocks = resources.instances.values().fold(0usize, |sum, instance| {
        let triangles = resources
            .geometry
            .get(&instance.geometry)
            .filter(|geometry| geometry.blocks().is_some())
            .map_or(0, |geometry| geometry.triangles());
        sum.saturating_add(triangles)
    });
    storage.check(
        &Storage::default(),
        resources.instances.len(),
        blocks,
        resources.static_triangle_work(),
    )
}

/// Validates finite TRS, bounded transformed extent, references and elevated draw authority.
pub(super) fn instance(
    instance: &Instance,
    resources: &Resources,
    permissions: DrawingPermissions,
) -> Result<(), DrawError> {
    if (instance.material.is_some() && !permissions.render_material)
        || !permissions.world_draw
        || (instance.depth == Depth::Always && !permissions.render_through_walls)
        || (matches!(instance.anchor, Anchor::Entity(_))
            && !(permissions.entity_observe && permissions.entity_highlight))
    {
        return Err(error(ErrorCode::Denied, "drawing authority"));
    }
    if let Anchor::Entity(anchor) = instance.anchor
        && !resources.entities.contains_key(&anchor.entity)
    {
        return Err(error(ErrorCode::StaleHandle, "entity"));
    }
    if let Some(material) = instance.material
        && !resources.materials.contains_key(&material)
    {
        return Err(error(ErrorCode::StaleHandle, "material"));
    }
    if !instance.params.iter().all(|value| value.is_finite()) {
        return Err(error(ErrorCode::Invalid, "material parameters"));
    }
    let geometry = resources
        .geometry
        .get(&instance.geometry)
        .ok_or(error(ErrorCode::StaleHandle, "geometry"))?;
    if instance
        .clip
        .is_some_and(|id| !resources.clips.contains_key(&id))
    {
        return Err(error(ErrorCode::StaleHandle, "clip"));
    }
    if geometry.blocks.is_some() {
        if !permissions.render_material {
            return Err(error(ErrorCode::Denied, "block geometry"));
        }
        if instance.material.is_some() || instance.tint != [1.; 4] {
            return Err(error(
                ErrorCode::Invalid,
                "block material and tint are host-owned",
            ));
        }
    }
    let transform = instance.transform;
    let rotation_length = transform.rotation.iter().map(|v| v * v).sum::<f32>();
    if !transform
        .translation
        .iter()
        .chain(&transform.rotation)
        .chain(&transform.scale)
        .all(|v| v.is_finite())
        || (rotation_length - 1.).abs() > 0.001
        || !color(instance.tint)
        || !instance.width.is_finite()
        || instance.width <= 0.
        || instance.width > MAX_PRIMITIVE_EXTENT_BLOCKS
        || !extent(geometry, transform, instance.anchor)
    {
        return Err(error(
            ErrorCode::Invalid,
            "instance transform, width or tint",
        ));
    }
    let valid = match instance.anchor {
        Anchor::World { origin, .. } => origin
            .iter()
            .all(|v| v.is_finite() && v.abs() <= f64::from(MAX_PRIMITIVE_COORDINATE)),
        Anchor::Block { position, .. } => position
            .iter()
            .all(|v| f64::from(*v).abs() <= f64::from(MAX_PRIMITIVE_COORDINATE)),
        Anchor::Camera | Anchor::Entity(_) => true,
    };
    if !valid {
        return Err(error(ErrorCode::Invalid, "anchor"));
    }
    Ok(())
}

/// Checks cached box and sphere bounds in constant work, including nonuniform signed scales.
/// The sphere is exact for uniform scales; either bound may admit a nonuniform scale.
fn extent(geometry: &Geometry, transform: Transform, anchor: Anchor) -> bool {
    let limit = if geometry.blocks.is_some() {
        drawing::MAX_BLOCK_EXTENT as f32 * 2.
    } else if matches!(anchor, Anchor::Camera) {
        MAX_PRIMITIVE_COORDINATE
    } else {
        MAX_PRIMITIVE_EXTENT_BLOCKS
    };
    let translation = transform
        .translation
        .iter()
        .map(|v| v * v)
        .sum::<f32>()
        .sqrt();
    let bound = (0..3)
        .map(|axis| {
            (geometry.bounds[0][axis]
                .abs()
                .max(geometry.bounds[1][axis].abs())
                * transform.scale[axis])
                .powi(2)
        })
        .sum::<f32>()
        .sqrt()
        + translation;
    bound <= limit
        || geometry.radius * transform.scale.iter().map(|s| s.abs()).fold(0., f32::max)
            + translation
            <= limit
}

/// Requires finite linear RGBA with bounded coverage.
fn color(color: [f32; 4]) -> bool {
    color
        .iter()
        .all(|v| v.is_finite() && (0. ..=MAX_DRAW_COLOR_COMPONENT).contains(v))
}
