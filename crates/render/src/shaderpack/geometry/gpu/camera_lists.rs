//! Camera draw lists of the geometry resource: which resident sections each camera view
//! draws, rebuilt only when what they depend on moves.

use std::hash::{BuildHasher, Hash, Hasher};

use bevy::platform::hash::FixedHasher;
use bevy::render::renderer::{RenderDevice, RenderQueue};
use render_scene::ChunkRenderInstance;

use super::super::draw::{DrawInputs, eye_cells, eye_section_centre, section_key};
use super::super::residency::ResidentFaces;
use super::{GeometryViews, ShaderpackGeometry};
use crate::chunk::shaderpack_sources::PackedChunkSources;
use crate::chunk::transparent::face_metric::{FaceOrderClass, TransparentFaceMetric};

/// Reuses page runs between visibility or cell changes. Only near translucent sections
/// need the exact eye position for face sorting.
pub(super) fn build_draws(
    geometry: &mut ShaderpackGeometry,
    device: &RenderDevice,
    queue: &RenderQueue,
    sources: &PackedChunkSources,
    views: &GeometryViews,
    far: Option<f32>,
) {
    let epoch = geometry.residency.epoch;
    let mut max_faces = 0;
    geometry
        .views
        .retain(|entity, _| views.get(*entity).is_ok());
    let reach = far.map(|far| f64::from(far) + 8.0);
    let revisions = (
        geometry.residency.revision(),
        epoch,
        geometry.residency.generation,
        sources.hidden_revision(),
        reach.map(f64::to_bits),
    );
    for (entity, view, visible, _) in views.iter() {
        let eye = view.world_from_view.translation().as_dvec3();
        let visible = || {
            visible
                .get::<ChunkRenderInstance>()
                .into_iter()
                .flat_map(|class| class.iter_visible())
                .map(|(entity, _)| *entity)
        };
        let source = camera_source(revisions, eye, visible());
        let draws = geometry.views.entry(entity).or_default();
        let camera = eye.as_vec3();
        let metric = TransparentFaceMetric::new(camera);
        if draws.is_from(source) {
            for index in 0..draws.near_translucent.len() {
                let entity = draws.near_translucent[index];
                if let Some(section) = geometry.residency.sections.get(&entity) {
                    draws.refresh_section(section, camera, metric, queue);
                }
            }
            continue;
        }
        draws.near_translucent.clear();
        let centre = eye_section_centre(eye);
        let within = |faces: &ResidentFaces| {
            reach.is_none_or(|reach| {
                let [x, _, z] = faces.origin;
                let dx = f64::from(x) + 8.0 - centre.x;
                let dz = f64::from(z) + 8.0 - centre.z;
                dx * dx + dz * dz <= reach * reach
            })
        };
        let inputs = DrawInputs::new(
            visible()
                .filter(|entity| !sources.is_hidden(*entity))
                .filter_map(|entity| {
                    let faces = geometry.residency.sections.get(&entity)?;
                    if !within(faces) {
                        return None;
                    }
                    if faces.epoch == epoch
                        && faces.generation == geometry.residency.generation
                        && !faces.translucent.is_empty()
                        && matches!(metric.class(section_key(faces)), FaceOrderClass::Near(_))
                    {
                        draws.near_translucent.push(entity);
                    }
                    Some(faces)
                }),
            Some(eye),
            epoch,
            geometry.residency.generation,
            Some(eye),
        );
        let key = inputs.key();
        draws.set_source(source);
        if draws.refresh_indices(&inputs, key, queue).is_some() {
            continue;
        }
        let built = draws.rebuild(&inputs);
        max_faces = max_faces.max(built.max_faces());
        draws.replace(built, key, device, queue, geometry.multi_draw);
    }
    if max_faces > 0 {
        geometry.ensure_index_buffer(device, max_faces);
    }
}

/// Facing changes on exact section planes. Near membership changes on block boundaries.
fn camera_source(
    revisions: impl Hash,
    eye: bevy::math::DVec3,
    visible: impl Iterator<Item = bevy::prelude::Entity>,
) -> u64 {
    let mut hasher = FixedHasher.build_hasher();
    (revisions, eye_cells(eye), eye.floor().as_i64vec3()).hash(&mut hasher);
    for entity in visible {
        entity.hash(&mut hasher);
    }
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::super::super::draw::ViewDraws;
    use super::*;

    #[test]
    fn camera_blocks_reuse_commands_until_membership_or_facing_changes() {
        use bevy::math::DVec3;
        let eye = DVec3::new(1.0, 1.0, 1.0);
        let source = camera_source(0, eye, std::iter::empty());
        let mut draws = ViewDraws::default();
        draws.set_source(source);
        assert!(draws.is_from(camera_source(0, eye, std::iter::empty())));
        let at = |x| camera_source(0, DVec3::new(x, 1.0, 1.0), std::iter::empty());
        assert_eq!(source, at(1.875));
        assert_ne!(at(11.999), at(12.0));
        assert_ne!(at(-0.001), at(0.0));
        assert_ne!(at(16.0), at(16.001));
        assert_ne!(source, camera_source(1, eye, std::iter::empty()));
        assert_ne!(
            source,
            camera_source(0, eye, [bevy::prelude::Entity::PLACEHOLDER].into_iter())
        );
        assert!(!draws.is_from(camera_source(
            0,
            DVec3::new(15.0, 1.0, 1.0),
            std::iter::empty()
        )));
    }
}
