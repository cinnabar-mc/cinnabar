use super::{DrawSpace, UiDrawBatch, UiError, UiVertex};
use crate::{UiLimits, UiRect};

/// One source vertex's emitted index within the current material.
#[derive(Clone)]
struct VertexMapping {
    index: u32,
    #[cfg(test)]
    _copies: tests::MappingCopies,
}

impl VertexMapping {
    const EMPTY: Self = Self {
        index: u32::MAX,
        #[cfg(test)]
        _copies: tests::MappingCopies,
    };
}

/// Emits shared indexed vertices once per material while preserving topology and cutoff boundaries.
pub(super) fn emit_mesh(
    mesh: &crate::UiMesh,
    bounds: UiRect,
    space: DrawSpace<'_>,
    vertices: &mut Vec<UiVertex>,
    indices: &mut Vec<u32>,
    batches: &mut Vec<UiDrawBatch>,
) -> Result<(), UiError> {
    if super::is_empty(bounds) || mesh.indices().is_empty() {
        return Ok(());
    }
    // Reuse vertices inside each material while keeping different material cutoffs independent.
    let mut quad_remap = [const { VertexMapping::EMPTY }; 4];
    let mut large_remap;
    let remap = if mesh.vertices().len() <= quad_remap.len() {
        &mut quad_remap[..mesh.vertices().len()]
    } else {
        large_remap = vec![VertexMapping::EMPTY; mesh.vertices().len()];
        &mut large_remap[..]
    };
    let depth_scope = mesh
        .batches()
        .iter()
        .any(|material| material.depth_test || material.depth_write)
        .then_some(space.node.get());
    for material in mesh.batches() {
        // Previous materials' mappings precede this vertex range, so no map clearing is needed.
        let first_vertex = u32::try_from(vertices.len()).map_err(|_| UiError::DrawIndexOverflow)?;
        let start = u32::try_from(indices.len()).map_err(|_| UiError::DrawIndexOverflow)?;
        for &index in
            &mesh.indices()[material.index_range.start as usize..material.index_range.end as usize]
        {
            if (first_vertex..u32::MAX).contains(&remap[index as usize].index) {
                indices.push(remap[index as usize].index);
                continue;
            }
            let vertex = mesh.vertices()[index as usize];
            if vertices.len() == UiLimits::MAX_UI_VERTICES {
                return Err(UiError::VertexLimitExceeded {
                    actual: vertices.len() + 1,
                    limit: UiLimits::MAX_UI_VERTICES,
                });
            }
            let mapped = u32::try_from(vertices.len()).map_err(|_| UiError::DrawIndexOverflow)?;
            remap[index as usize].index = mapped;
            indices.push(mapped);
            let position = if mesh.is_skinned() {
                vertex.position
            } else {
                [
                    bounds.min().x() * vertex.clip_w + vertex.position[0] * bounds.width(),
                    bounds.min().y() * vertex.clip_w + vertex.position[1] * bounds.height(),
                ]
            };
            if !position.iter().all(|value| value.is_finite()) {
                return Err(UiError::DrawIndexOverflow);
            }
            vertices.push(UiVertex {
                position,
                clip_z: vertex.clip_z,
                clip_w: vertex.clip_w,
                uv: vertex.uv,
                color: vertex.color,
                style_flags: u32::from(vertex.style_flags)
                    | if mesh.uses_compact_block_vertices() {
                        render_api::UI_STYLE_HALF_FLOAT_XY | render_api::UI_STYLE_UNORM16_UV
                    } else {
                        0
                    }
                    | if vertex.terrain_mips {
                        render_api::UI_STYLE_TERRAIN_MIPS
                    } else {
                        0
                    }
                    | if mesh.is_skinned() {
                        render_api::UI_STYLE_MODEL_VERTEX
                    } else {
                        0
                    }
                    | if vertex.alpha_test {
                        render_api::UI_STYLE_ALPHA_TEST
                    } else {
                        0
                    },
                alpha_cutoff: material.alpha_cutoff.unwrap_or(-1.0),
                model_light: vertex.model_light,
                overlay_color: vertex.overlay_color,
            });
        }
        let batch = UiDrawBatch {
            texture_page: material.texture_page,
            clip: space.clip,
            blend: material.blend,
            depth_test: material.depth_test,
            depth_write: material.depth_write,
            world_projection: false,
            isolated_depth_scope: depth_scope,
            filter_group: space.filter_for(material.blend),
            index_range: start
                ..u32::try_from(indices.len()).map_err(|_| UiError::DrawIndexOverflow)?,
        };
        if let Some(last) = batches.last_mut()
            && continues(last, &batch)
        {
            last.index_range.end = batch.index_range.end;
            continue;
        }
        if batches.len() >= UiLimits::MAX_DRAW_BATCHES {
            return Err(UiError::DrawBatchLimitExceeded {
                actual: batches.len() + 1,
                limit: UiLimits::MAX_DRAW_BATCHES,
            });
        }
        batches.push(batch);
    }
    Ok(())
}

/// Whether one draw can cover both batches: `next` follows `last` with the same state. A model's
/// private depth keeps its batches separate. Cutoffs live in the vertices, so they may differ.
fn continues(last: &UiDrawBatch, next: &UiDrawBatch) -> bool {
    next.isolated_depth_scope.is_none()
        && last.index_range.end == next.index_range.start
        && *last
            == UiDrawBatch {
                index_range: last.index_range.clone(),
                ..next.clone()
            }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, sync::Arc};

    use crate::{
        SafeArea, UiBlendMode, UiDrawList, UiLimits, UiMesh, UiMeshBatch, UiMeshVertex, UiNode,
        UiNodeId, UiPoint, UiScale, UiTree, UiVisual,
    };

    thread_local! {
        static MAPPING_COPIES: Cell<usize> = const { Cell::new(0) };
    }

    /// Counts remap initialization and clearing independently of elapsed time.
    pub(super) struct MappingCopies;

    impl Clone for MappingCopies {
        fn clone(&self) -> Self {
            MAPPING_COPIES.update(|count| count + 1);
            Self
        }
    }

    const SOURCE: UiMeshVertex = UiMeshVertex {
        terrain_mips: false,
        alpha_test: false,
        position: [0.25, 0.5],
        clip_z: 0.0,
        clip_w: 1.0,
        uv: [0.0; 2],
        color: [255; 4],
        model_light: 1.0,
        overlay_color: [0.0; 4],
        style_flags: 0,
    };

    /// Draws `visuals` as siblings in order, with ids counted from one.
    fn drawn(visuals: Vec<UiVisual>) -> UiDrawList {
        let bounds = super::UiRect::new(
            UiPoint::new(0.0, 0.0).unwrap(),
            UiPoint::new(10.0, 10.0).unwrap(),
        )
        .unwrap();
        let nodes = visuals
            .into_iter()
            .zip(1..)
            .map(|(visual, id)| UiNode::new(UiNodeId::new(id), None, bounds).with_visual(visual))
            .collect();
        let mut tree = UiTree::new(nodes).unwrap();
        tree.layout(bounds, UiScale::default(), SafeArea::ZERO)
            .unwrap();
        tree.build_draw_list().unwrap()
    }

    /// One triangle per `(page, depth)` material.
    fn triangles(materials: &[(u16, bool)]) -> UiVisual {
        let indices: Vec<u32> = materials.iter().flat_map(|_| [0, 1, 2]).collect();
        let batches: Vec<_> = materials
            .iter()
            .zip(0..)
            .map(|(&(texture_page, depth), index)| UiMeshBatch {
                texture_page,
                index_range: index * 3..(index + 1) * 3,
                blend: UiBlendMode::Alpha,
                depth_test: depth,
                depth_write: depth,
                alpha_cutoff: None,
            })
            .collect();
        UiVisual::Mesh(Arc::new(
            UiMesh::new(vec![SOURCE; 3].into(), indices.into(), batches.into()).unwrap(),
        ))
    }

    /// Flat meshes join the batch before them; a new page or a model's own depth starts another.
    #[test]
    fn adjacent_meshes_with_equal_state_share_a_batch() {
        let draw = drawn(vec![
            triangles(&[(0, false), (0, false)]),
            UiVisual::Solid {
                texture_page: 0,
                color: [255; 4],
            },
            triangles(&[(0, false)]),
            triangles(&[(1, false)]),
            triangles(&[(1, true)]),
            triangles(&[(1, true)]),
        ]);
        assert_eq!(
            draw.batches
                .iter()
                .map(|batch| (
                    batch.texture_page,
                    batch.isolated_depth_scope,
                    batch.index_range.clone()
                ))
                .collect::<Vec<_>>(),
            [
                (0, None, 0..15),
                (1, None, 15..18),
                (1, Some(5), 18..21),
                (1, Some(6), 21..24),
            ]
        );
    }

    /// Only batches that reach the draw list count toward its limit.
    #[test]
    fn merged_meshes_do_not_spend_the_batch_limit() {
        let draw = drawn(vec![
            triangles(&[(0, false)]);
            UiLimits::MAX_DRAW_BATCHES + 1
        ]);
        assert_eq!(draw.batches.len(), 1);
        assert_eq!(draw.indices.len(), (UiLimits::MAX_DRAW_BATCHES + 1) * 3);
    }

    /// Sparse materials touch only their own source vertices while retaining shared topology.
    #[test]
    fn sparse_materials_do_not_clear_the_full_vertex_map() {
        let vertex_count = 100_000;
        let material_count = 128;
        let mesh = Arc::new(
            UiMesh::new(
                vec![SOURCE; vertex_count].into(),
                (0..material_count)
                    .flat_map(|i| [i, i + 1, i, i, i + 1, i])
                    .collect::<Vec<_>>()
                    .into(),
                (0..material_count)
                    .map(|i| UiMeshBatch {
                        texture_page: 0,
                        index_range: i * 6..(i + 1) * 6,
                        blend: UiBlendMode::Alpha,
                        depth_test: false,
                        depth_write: false,
                        alpha_cutoff: Some(i as f32 / material_count as f32),
                    })
                    .collect::<Vec<_>>()
                    .into(),
            )
            .unwrap(),
        );
        MAPPING_COPIES.set(0);
        let draw = drawn(vec![UiVisual::Mesh(mesh)]);
        assert!(
            MAPPING_COPIES.get() <= vertex_count,
            "remap clearing copied {} entries for {vertex_count} source vertices",
            MAPPING_COPIES.get()
        );
        assert_eq!(draw.vertices.len(), material_count as usize * 2);
        assert_eq!(draw.batches.len(), 1, "a cutoff alone needs no new batch");
        assert_eq!(draw.indices.len(), material_count as usize * 6);
        for (i, indices) in draw.indices.as_chunks::<6>().0.iter().enumerate() {
            let first = i as u32 * 2;
            assert_eq!(*indices, [first, first + 1, first, first, first + 1, first]);
            assert_eq!(
                draw.vertices[first as usize].alpha_cutoff,
                i as f32 / material_count as f32
            );
        }
    }
}
