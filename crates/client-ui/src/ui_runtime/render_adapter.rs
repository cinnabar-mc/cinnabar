use std::{fmt, sync::Arc};

use render_model::{
    UiRenderBatch, UiRenderInput, UiRenderRejectReason, UiRenderTextureArray, UiRenderVertex,
    UiScissor,
};
use ui::{DpiScale, SafeArea, UiDrawList, UiLimits, UiRect};

// Style bits pass through verbatim, so the renderer's glint bit must be the UI crate's.
const _: () = assert!(ui::UI_STYLE_GLINT as u32 == render_model::UI_STYLE_GLINT);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiRenderViewport {
    pub physical_size: [u32; 2],
    pub dpi_scale: DpiScale,
    pub safe_area: SafeArea,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UiRenderAdapterError {
    VertexLimitExceeded,
    IndexLimitExceeded,
    BatchLimitExceeded,
    InvalidPhysicalViewport,
    CoordinateOverflow,
    InvalidIndexRange { batch: usize },
    RenderInputRejected(UiRenderRejectReason),
}

impl fmt::Display for UiRenderAdapterError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "UI render adapter rejected input: {self:?}")
    }
}

impl std::error::Error for UiRenderAdapterError {}

pub fn adapt_ui_draw_list(
    draw_list: &UiDrawList,
    textures: Arc<UiRenderTextureArray>,
    viewport: UiRenderViewport,
) -> Result<UiRenderInput, UiRenderAdapterError> {
    adapt_ui_draw_list_with_models(
        draw_list,
        textures,
        viewport,
        Default::default(),
        &mut Default::default(),
    )
}

/// Adapts a retained draw list with its independently sampled model palettes.
pub fn adapt_ui_draw_list_with_models(
    draw_list: &UiDrawList,
    textures: Arc<UiRenderTextureArray>,
    viewport: UiRenderViewport,
    models: Arc<[render_model::UiModelPose]>,
    buffers: &mut render_model::UiVertexBuffers,
) -> Result<UiRenderInput, UiRenderAdapterError> {
    adapt_segments(draw_list, textures, viewport, models, buffers, &[], &[])
}

/// Adapts a topology change at fixed DPI. Retained layers can shift when an earlier
/// widget grows, but their physical vertices still match the preceding publication.
pub(super) fn adapt_rebuilt(
    draw: &ui::RetainedDraw,
    previous: &UiRenderInput,
    textures: Arc<UiRenderTextureArray>,
    viewport: UiRenderViewport,
    models: Arc<[render_model::UiModelPose]>,
    buffers: &mut render_model::UiVertexBuffers,
) -> Result<UiRenderInput, UiRenderAdapterError> {
    adapt_segments(
        draw.draw_list(),
        textures,
        viewport,
        models,
        buffers,
        &previous.vertices,
        draw.kept_vertices(),
    )
}

/// Copy previously admitted spans and transform the gaps, then validate the new batch stream.
fn adapt_segments(
    draw_list: &UiDrawList,
    textures: Arc<UiRenderTextureArray>,
    viewport: UiRenderViewport,
    models: Arc<[render_model::UiModelPose]>,
    buffers: &mut render_model::UiVertexBuffers,
    previous: &[UiRenderVertex],
    kept: &[(std::ops::Range<usize>, usize)],
) -> Result<UiRenderInput, UiRenderAdapterError> {
    if draw_list.vertices.len() > UiLimits::MAX_UI_VERTICES {
        return Err(UiRenderAdapterError::VertexLimitExceeded);
    }
    if draw_list.indices.len() > UiLimits::MAX_UI_INDICES {
        return Err(UiRenderAdapterError::IndexLimitExceeded);
    }
    if draw_list.batches.len() > UiLimits::MAX_DRAW_BATCHES {
        return Err(UiRenderAdapterError::BatchLimitExceeded);
    }
    if viewport.physical_size.contains(&0) {
        return Err(UiRenderAdapterError::InvalidPhysicalViewport);
    }
    let scale = viewport.dpi_scale.get();
    let vertices = buffers.write(draw_list.vertices.len(), |output| {
        let mut cursor = 0;
        for (range, start) in kept {
            for (target, vertex) in output[cursor..range.start]
                .iter_mut()
                .zip(&draw_list.vertices[cursor..range.start])
            {
                *target = adapt_vertex(vertex, scale)?;
            }
            output[range.clone()].copy_from_slice(&previous[*start..*start + range.len()]);
            cursor = range.end;
        }
        for (target, vertex) in output[cursor..]
            .iter_mut()
            .zip(&draw_list.vertices[cursor..])
        {
            *target = adapt_vertex(vertex, scale)?;
        }
        Ok::<_, UiRenderAdapterError>(())
    })?;
    let mut indices = Vec::with_capacity(draw_list.indices.len());
    let mut batches = Vec::with_capacity(draw_list.batches.len());
    for (batch_index, batch) in draw_list.batches.iter().enumerate() {
        let start = usize::try_from(batch.index_range.start)
            .map_err(|_| UiRenderAdapterError::InvalidIndexRange { batch: batch_index })?;
        let end = usize::try_from(batch.index_range.end)
            .map_err(|_| UiRenderAdapterError::InvalidIndexRange { batch: batch_index })?;
        let source_indices = draw_list
            .indices
            .get(start..end)
            .ok_or(UiRenderAdapterError::InvalidIndexRange { batch: batch_index })?;
        let scissor = physical_scissor(batch.clip, scale, viewport.physical_size)?;
        if scissor.width == 0 || scissor.height == 0 {
            continue;
        }
        let first_index = u32::try_from(indices.len())
            .map_err(|_| UiRenderAdapterError::InvalidIndexRange { batch: batch_index })?;
        let index_count = u32::try_from(source_indices.len())
            .map_err(|_| UiRenderAdapterError::InvalidIndexRange { batch: batch_index })?;
        indices.extend_from_slice(source_indices);
        batches.push(
            UiRenderBatch::new(
                u32::from(batch.texture_page),
                scissor,
                first_index,
                index_count,
                match batch.blend {
                    ui::UiBlendMode::Alpha => render_model::UI_BLEND_ALPHA,
                    ui::UiBlendMode::Invert => render_model::UI_BLEND_INVERT,
                    ui::UiBlendMode::Backdrop => render_model::UI_BLEND_BACKDROP,
                    ui::UiBlendMode::Filter => render_model::UI_BLEND_FILTER,
                },
            )
            .with_depth_test(batch.depth_test)
            .with_depth_write(batch.depth_write)
            .with_world_projection(batch.world_projection)
            .with_isolated_depth_scope(batch.isolated_depth_scope)
            .with_filter_group(batch.filter_group),
        );
    }
    let input = UiRenderInput {
        models,
        revision: draw_list.revision,
        viewport_size: viewport.physical_size,
        safe_area: physical_safe_area(viewport.safe_area, scale)?,
        vertices,
        indices: indices.into(),
        batches: batches.into(),
        textures,
    };
    input
        .validate()
        .map_err(UiRenderAdapterError::RenderInputRejected)?;
    Ok(input)
}

/// One logical vertex in physical pixels for the renderer.
fn adapt_vertex(vertex: &ui::UiVertex, scale: f32) -> Result<UiRenderVertex, UiRenderAdapterError> {
    let position = if vertex.style_flags & render_api::UI_STYLE_MODEL_VERTEX == 0 {
        [vertex.position[0] * scale, vertex.position[1] * scale]
    } else {
        vertex.position
    };
    if !position.iter().all(|value| value.is_finite()) {
        return Err(UiRenderAdapterError::CoordinateOverflow);
    }
    Ok(UiRenderVertex {
        position,
        clip_z: vertex.clip_z,
        clip_w: vertex.clip_w,
        uv: vertex.uv,
        color: vertex.color,
        style_flags: vertex.style_flags,
        alpha_cutoff: vertex.alpha_cutoff,
        model_light: vertex.model_light,
        overlay_color: vertex.overlay_color,
    })
}

/// Patches only changed vertices from the admitted list previously adapted, sharing indices and
/// batches. A caller replacing `previous`'s models or textures must check the result against them.
/// Returns `None` when all rewritten vertices still match.
pub fn patch_ui_vertices(
    previous: &UiRenderInput,
    draw_list: &UiDrawList,
    ranges: &[std::ops::Range<usize>],
    dpi_scale: DpiScale,
    buffers: &mut render_model::UiVertexBuffers,
) -> Result<Option<UiRenderInput>, UiRenderAdapterError> {
    let scale = dpi_scale.get();
    let mut changed = false;
    for range in ranges {
        for index in range.clone() {
            let vertex = adapt_vertex(&draw_list.vertices[index], scale)?;
            if previous.vertices[index] != vertex {
                changed = true;
                break;
            }
        }
        if changed {
            break;
        }
    }
    if !changed {
        return Ok(None);
    }
    let vertices = buffers.patch(&previous.vertices, ranges, |index| {
        adapt_vertex(&draw_list.vertices[index], scale)
    })?;
    let input = UiRenderInput {
        vertices,
        ..previous.clone()
    };
    input
        .validate_update_with(previous, Some(buffers))
        .map_err(UiRenderAdapterError::RenderInputRejected)?;
    Ok(Some(input))
}

fn physical_scissor(
    clip: UiRect,
    scale: f32,
    viewport: [u32; 2],
) -> Result<UiScissor, UiRenderAdapterError> {
    let left = clip_edge(clip.min().x(), scale, viewport[0], f32::floor)?;
    let top = clip_edge(clip.min().y(), scale, viewport[1], f32::floor)?;
    let right = clip_edge(clip.max().x(), scale, viewport[0], f32::ceil)?;
    let bottom = clip_edge(clip.max().y(), scale, viewport[1], f32::ceil)?;
    Ok(UiScissor::new(
        left,
        top,
        right.saturating_sub(left),
        bottom.saturating_sub(top),
    ))
}

/// Intersects a finite logical clip edge with its physical viewport before conversion.
fn clip_edge(
    value: f32,
    scale: f32,
    limit: u32,
    round: fn(f32) -> f32,
) -> Result<u32, UiRenderAdapterError> {
    let scaled = value * scale;
    if !scaled.is_finite() {
        return Err(UiRenderAdapterError::CoordinateOverflow);
    }
    Ok(round(scaled).clamp(0.0, limit as f32) as u32)
}

fn physical_safe_area(safe_area: SafeArea, scale: f32) -> Result<[u32; 4], UiRenderAdapterError> {
    Ok([
        scaled_ceil(safe_area.left(), scale)?,
        scaled_ceil(safe_area.top(), scale)?,
        scaled_ceil(safe_area.right(), scale)?,
        scaled_ceil(safe_area.bottom(), scale)?,
    ])
}

fn scaled_ceil(value: f32, scale: f32) -> Result<u32, UiRenderAdapterError> {
    scaled_u32(value, scale, f32::ceil)
}

fn scaled_u32(value: f32, scale: f32, round: fn(f32) -> f32) -> Result<u32, UiRenderAdapterError> {
    let scaled = round(value * scale);
    if !scaled.is_finite() || scaled < 0.0 || scaled > u32::MAX as f32 {
        return Err(UiRenderAdapterError::CoordinateOverflow);
    }
    Ok(scaled as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ui::{UiDrawBatch, UiPoint, UiVertex};

    #[test]
    fn a_shifted_clipped_layer_and_a_patched_leaf_match_full_adaptation() {
        let logical = rect(0.0, 0.0, 64.0, 64.0);
        let viewport = UiRenderViewport {
            physical_size: [96, 96],
            dpi_scale: DpiScale::new(1.5).unwrap(),
            safe_area: SafeArea::ZERO,
        };
        let textures = Arc::new(
            UiRenderTextureArray::new(
                vec![render_model::UiTexturePage::owned([1, 1], vec![255; 4].into()).unwrap()],
                1,
            )
            .unwrap(),
        );
        let build = |nodes: &[ui::UiNode]| {
            ui::RetainedDraw::build(
                nodes,
                logical,
                ui::UiScale::default(),
                SafeArea::ZERO,
                ui::TextEffects::default(),
            )
            .unwrap()
        };
        let solid = |alpha| ui::UiVisual::Solid {
            texture_page: 0,
            color: [100, 40, 60, alpha],
        };
        let mut nodes: Vec<_> = (1..=4)
            .map(|id| {
                let x = id as f32 * 7.25;
                ui::UiNode::new(ui::UiNodeId::new(id), None, rect(x, 0.0, x + 10.0, 8.0))
                    .with_viewport_clip(rect(x, 0.0, x + 8.5, 7.0))
                    .with_visual(solid(255))
            })
            .collect();
        let mut draw = build(&nodes);
        let mut last = nodes.clone();
        let mut previous =
            adapt_ui_draw_list(draw.draw_list(), textures.clone(), viewport).unwrap();
        let mut buffers = render_model::UiVertexBuffers::default();
        for reshape in [false, true] {
            if reshape {
                nodes.remove(0);
            } else {
                nodes[1] = nodes[1].clone().with_visual(ui::UiVisual::None);
                nodes[2] = nodes[2]
                    .clone()
                    .with_visual(solid(64))
                    .with_bounds(rect(21.0, 1.0, 30.0, 9.0));
            }
            let update = draw
                .update(
                    &mut last,
                    &nodes,
                    logical,
                    ui::UiScale::default(),
                    SafeArea::ZERO,
                    ui::TextEffects::default(),
                )
                .unwrap();
            assert!(update.rebuilt);
            assert!(!draw.kept_vertices().is_empty());
            let actual = adapt_rebuilt(
                &draw,
                &previous,
                textures.clone(),
                viewport,
                Default::default(),
                &mut buffers,
            )
            .unwrap();
            let fresh =
                adapt_ui_draw_list(build(&nodes).draw_list(), textures.clone(), viewport).unwrap();
            assert_eq!(actual, fresh);
            previous = actual;
        }
    }

    #[test]
    fn patched_vertex_publications_reuse_released_storage_and_keep_readers_immutable() {
        let mut tree = ui::UiTree::new(vec![
            ui::UiNode::new(ui::UiNodeId::new(1), None, rect(0.0, 0.0, 8.0, 8.0)).with_visual(
                ui::UiVisual::Solid {
                    texture_page: 0,
                    color: [100, 40, 60, 255],
                },
            ),
        ])
        .unwrap();
        tree.layout(
            rect(0.0, 0.0, 64.0, 64.0),
            ui::UiScale::default(),
            SafeArea::ZERO,
        )
        .unwrap();
        let mut draw = tree.build_draw_list().unwrap();
        let dpi = DpiScale::new(1.0).unwrap();
        let mut input = adapt_ui_draw_list(
            &draw,
            Arc::new(
                UiRenderTextureArray::new(
                    vec![render_model::UiTexturePage::owned([1, 1], vec![255; 4].into()).unwrap()],
                    1,
                )
                .unwrap(),
            ),
            UiRenderViewport {
                physical_size: [64, 64],
                dpi_scale: dpi,
                safe_area: SafeArea::ZERO,
            },
        )
        .unwrap();
        let mut buffers = render_model::UiVertexBuffers::default();
        let changed = 0..1;
        let ranges = std::slice::from_ref(&changed);
        for _ in 0..10 {
            draw.vertices[0].color[0] ^= 1;
            input = patch_ui_vertices(&input, &draw, ranges, dpi, &mut buffers)
                .unwrap()
                .unwrap();
        }
        let held = input.clone();
        let previous_color = held.vertices[0].color;
        let weak = Arc::downgrade(&held.vertices);
        draw.vertices[0].color[0] ^= 1;
        let (next, allocations) = test_alloc::count(|| {
            patch_ui_vertices(&input, &draw, ranges, dpi, &mut buffers)
                .unwrap()
                .unwrap()
        });
        assert_eq!(
            allocations, 0,
            "vertex publication allocated {allocations} times"
        );
        assert_eq!(held.vertices[0].color, previous_color);
        assert_eq!(next.vertices[0].color, draw.vertices[0].color);
        assert!(Arc::ptr_eq(&weak.upgrade().unwrap(), &held.vertices));
        assert!(Arc::ptr_eq(&next.indices, &held.indices));
        assert!(Arc::ptr_eq(&next.batches, &held.batches));

        draw.vertices[0].alpha_cutoff = f32::NAN;
        assert!(matches!(
            patch_ui_vertices(&next, &draw, ranges, dpi, &mut buffers),
            Err(UiRenderAdapterError::RenderInputRejected(
                UiRenderRejectReason::NonFiniteVertex
            ))
        ));
        draw.vertices[0].alpha_cutoff = 0.0;
        draw.vertices[0].style_flags |= render_api::UI_STYLE_MODEL_VERTEX;
        assert!(matches!(
            patch_ui_vertices(&next, &draw, ranges, dpi, &mut buffers),
            Err(UiRenderAdapterError::RenderInputRejected(
                UiRenderRejectReason::InvalidModelPose
            ))
        ));
    }

    #[test]
    fn fully_clipped_batches_are_dropped_and_remaining_indices_are_repacked() {
        let draw_list = UiDrawList {
            revision: 7,
            vertices: (0..8)
                .map(|index| UiVertex {
                    position: [index as f32, index as f32],
                    clip_z: 0.0,
                    clip_w: 1.0,
                    uv: [0.0, 0.0],
                    color: [255; 4],
                    style_flags: 0,
                    alpha_cutoff: -1.0,
                    model_light: 1.0,
                    overlay_color: [0.0; 4],
                })
                .collect(),
            indices: vec![0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7],
            batches: vec![
                UiDrawBatch {
                    texture_page: 0,
                    clip: rect(200.0, 200.0, 220.0, 220.0),
                    blend: ui::UiBlendMode::Alpha,
                    depth_test: false,
                    depth_write: false,
                    world_projection: false,
                    isolated_depth_scope: None,
                    filter_group: None,
                    index_range: 0..6,
                },
                UiDrawBatch {
                    texture_page: 0,
                    clip: rect(0.0, 0.0, 100.0, 100.0),
                    blend: ui::UiBlendMode::Invert,
                    depth_test: false,
                    depth_write: false,
                    world_projection: false,
                    isolated_depth_scope: None,
                    filter_group: None,
                    index_range: 6..12,
                },
            ],
        };

        let input = adapt_ui_draw_list(
            &draw_list,
            Arc::new(
                UiRenderTextureArray::new(
                    vec![render_model::UiTexturePage::owned([1, 1], vec![255; 4].into()).unwrap()],
                    1,
                )
                .unwrap(),
            ),
            UiRenderViewport {
                physical_size: [100, 100],
                dpi_scale: DpiScale::new(1.0).unwrap(),
                safe_area: SafeArea::ZERO,
            },
        )
        .unwrap();

        assert_eq!(&*input.indices, &[4, 5, 6, 4, 6, 7]);
        assert_eq!(input.batches.len(), 1);
        assert_eq!(input.batches[0].first_index, 0);
        assert_eq!(input.batches[0].index_count, 6);
        assert!(input.vertices.iter().all(|vertex| vertex.style_flags == 0));
        // The surviving batch keeps its declared blend on the render side.
        assert_eq!(input.batches[0].blend_mode, render_model::UI_BLEND_INVERT);
    }

    #[test]
    fn world_projection_keeps_homogeneous_depth_through_dpi_conversion() {
        let mut tree = ui::UiTree::new(vec![
            ui::UiNode::new(ui::UiNodeId::new(1), None, rect(-4.0, -2.0, 4.0, 2.0))
                .with_visual(ui::UiVisual::Solid {
                    texture_page: 0,
                    color: [0, 0, 0, 64],
                })
                .with_world_projection(ui::UiWorldProjection {
                    clip_from_local: [
                        [0.1, 0.0, 0.0, 0.0],
                        [0.0, -0.1, 0.0, 0.0],
                        [0.0; 4],
                        [0.0, 0.0, 0.5, 2.0],
                    ],
                    viewport_size: [100.0, 80.0],
                    depth_test: true,
                    depth_write: true,
                    alpha_test: true,
                }),
        ])
        .unwrap();
        tree.layout(
            rect(0.0, 0.0, 100.0, 80.0),
            ui::UiScale::new(2.0).unwrap(),
            SafeArea::new(8.0, 6.0, 0.0, 0.0).unwrap(),
        )
        .unwrap();
        let draw = tree.build_draw_list().unwrap();
        let input = adapt_ui_draw_list(
            &draw,
            Arc::new(
                UiRenderTextureArray::new(
                    vec![render_model::UiTexturePage::owned([1, 1], vec![255; 4].into()).unwrap()],
                    1,
                )
                .unwrap(),
            ),
            UiRenderViewport {
                physical_size: [200, 160],
                dpi_scale: DpiScale::new(2.0).unwrap(),
                safe_area: SafeArea::new(8.0, 6.0, 0.0, 0.0).unwrap(),
            },
        )
        .unwrap();
        assert_eq!(input.vertices[0].position, [160.0, 144.0]);
        assert_eq!(input.vertices[0].clip_z, 0.5);
        assert_eq!(input.vertices[0].clip_w, 2.0);
        assert!(
            input
                .vertices
                .iter()
                .all(|vertex| { vertex.style_flags & render_api::UI_STYLE_ALPHA_TEST != 0 })
        );
        assert_eq!(
            render_api::UI_STYLE_ALPHA_TEST
                & u32::from(ui::UI_STYLE_GRAYSCALE | ui::UI_STYLE_BILINEAR | ui::UI_STYLE_GLINT),
            0
        );
        assert_eq!(input.batches[0].depth_test, 1);
        assert_eq!(input.batches[0].depth_write, 1);
        assert_eq!(input.batches[0].world_projection, 1);
        assert_eq!(input.batches[0].scissor, UiScissor::new(0, 0, 200, 160));
    }

    #[test]
    fn model_mesh_dpi_keeps_material_cutoff_and_private_depth_without_world_projection() {
        let mesh = ui::UiMesh::new(
            [[0.0, 0.0], [2.0, 0.0], [0.0, 2.0]]
                .map(|position| ui::UiMeshVertex {
                    terrain_mips: false,
                    alpha_test: false,
                    position,
                    clip_z: 0.75,
                    clip_w: 2.0,
                    uv: [8.5, 4.5],
                    color: [255; 4],
                    style_flags: 0,
                    model_light: 0.718_629,
                    overlay_color: [0.8, 0.248_176, 0.0, 0.7],
                })
                .into(),
            vec![0, 1, 2].into(),
            vec![ui::UiMeshBatch {
                texture_page: 0,
                index_range: 0..3,
                blend: ui::UiBlendMode::Alpha,
                depth_test: true,
                depth_write: true,
                alpha_cutoff: Some(0.1),
            }]
            .into(),
        )
        .unwrap();
        let mut tree = ui::UiTree::new(vec![
            ui::UiNode::new(ui::UiNodeId::new(9), None, rect(10.0, 20.0, 30.0, 40.0))
                .with_visual(ui::UiVisual::Mesh(Arc::new(mesh))),
        ])
        .unwrap();
        tree.layout(
            rect(0.0, 0.0, 100.0, 100.0),
            ui::UiScale::default(),
            SafeArea::ZERO,
        )
        .unwrap();
        let input = adapt_ui_draw_list(
            &tree.build_draw_list().unwrap(),
            Arc::new(
                UiRenderTextureArray::new(
                    vec![render_model::UiTexturePage::owned([1, 1], vec![255; 4].into()).unwrap()],
                    1,
                )
                .unwrap(),
            ),
            UiRenderViewport {
                physical_size: [200, 200],
                dpi_scale: DpiScale::new(2.0).unwrap(),
                safe_area: SafeArea::ZERO,
            },
        )
        .unwrap();
        assert_eq!(input.vertices[0].position, [40.0, 80.0]);
        assert_eq!(input.vertices[0].clip_z, 0.75);
        assert_eq!(input.vertices[0].clip_w, 2.0);
        assert_eq!(input.vertices[0].alpha_cutoff, 0.1);
        assert_eq!(input.vertices[0].overlay_color, [0.8, 0.248_176, 0.0, 0.7]);
        assert_eq!(input.vertices[0].uv, [8.5, 4.5]);
        assert_eq!(
            input.vertices[0].model_light.to_bits(),
            0.718_629_f32.to_bits()
        );
        assert_eq!(input.batches[0].isolated_depth_scope, Some(9));
        assert_eq!(input.batches[0].world_projection, 0);
        assert_eq!(input.batches[0].depth_write, 1);
    }

    fn rect(left: f32, top: f32, right: f32, bottom: f32) -> UiRect {
        UiRect::new(
            UiPoint::new(left, top).unwrap(),
            UiPoint::new(right, bottom).unwrap(),
        )
        .unwrap()
    }
    #[test]
    fn review_negative_clip_coordinates_intersect_the_physical_viewport() {
        let clip = rect(-10.0, -20.0, 20.0, 30.0);
        assert_eq!(
            physical_scissor(clip, 2.0, [100, 100]).unwrap(),
            UiScissor::new(0, 0, 40, 60)
        );
    }
}
