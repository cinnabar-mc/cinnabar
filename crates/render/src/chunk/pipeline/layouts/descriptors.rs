//! Canonical descriptors shared by specialization and descriptor contract tests.
use super::*;

/// Builds all terrain variants before specialization adds per-view shader definitions.
/// `tint_cache` binds the per-quad tint cache in the opaque layout and enables it in the cube and model
/// programs; see [`crate::chunk::gpu::tint_cache`].
pub(in crate::chunk) fn build(compact: bool, tint_cache: bool) -> [RenderPipelineDescriptor; 5] {
    let transparent_bind_group_layout = if compact {
        compact_chunk_bind_group_layout()
    } else {
        chunk_bind_group_layout()
    };
    let mut bind_group_layout = if compact {
        transparent_bind_group_layout.clone()
    } else {
        opaque_chunk_bind_group_layout()
    };
    if tint_cache {
        bind_group_layout
            .entries
            .push(crate::chunk::gpu::tint_cache::layout_entry());
    }
    let mut descriptor = RenderPipelineDescriptor {
        label: Some("packed chunk pipeline".into()),
        layout: vec![bind_group_layout.clone(), crate::lighting::layout()],
        vertex: VertexState {
            shader: CHUNK_SHADER_HANDLE,
            // Opaque terrain fetches its vertex index and first instance; see `chunk.wesl`.
            buffers: vec![draw_offsets_layout()],
            ..default()
        },
        fragment: Some(FragmentState {
            shader: CHUNK_SHADER_HANDLE,
            entry_point: Some("fragment".into()),
            targets: vec![Some(ColorTargetState {
                format: render_scene::SCENE_COLOR_FORMAT,
                blend: None,
                write_mask: ColorWrites::ALL,
            })],
            ..default()
        }),
        primitive: PrimitiveState {
            // Native cutout leaves disable culling; opaque/deep faces keep
            // their single-sided policy through the material fragment gate.
            cull_mode: None,
            ..default()
        },
        depth_stencil: Some(DepthStencilState {
            format: CORE_3D_DEPTH_FORMAT,
            depth_write_enabled: Some(true),
            depth_compare: Some(CompareFunction::GreaterEqual),
            stencil: default(),
            bias: default(),
        }),
        ..default()
    };
    if compact {
        descriptor.vertex.shader_defs.push("PACKED_TERRAIN".into());
        descriptor
            .fragment
            .as_mut()
            .unwrap()
            .shader_defs
            .push("PACKED_TERRAIN".into());
    }
    let mut model_descriptor = descriptor.clone();
    model_descriptor.label = Some("packed model pipeline".into());
    model_descriptor.vertex.shader = MODEL_SHADER_HANDLE;
    model_descriptor
        .fragment
        .as_mut()
        .expect("model fragment")
        .shader = MODEL_SHADER_HANDLE;
    model_descriptor
        .fragment
        .as_mut()
        .expect("model fragment")
        .entry_point = Some("fragment".into());
    model_descriptor.primitive.cull_mode = None;
    let mut solid_descriptor = solid(&descriptor, "packed solid chunk pipeline");
    let mut transparent_descriptor = descriptor.clone();
    transparent_descriptor.label = Some("packed transparent terrain pipeline".into());
    transparent_descriptor.vertex.shader = TRANSPARENT_SHADER_HANDLE;
    transparent_descriptor.vertex.entry_point = Some("vertex".into());
    // Sorted transparency is never GPU-culled and indexes its refs by instance.
    transparent_descriptor.vertex.buffers.clear();
    transparent_descriptor.layout[0] = transparent_bind_group_layout.clone();
    let transparent_fragment = transparent_descriptor
        .fragment
        .as_mut()
        .expect("transparent fragment");
    transparent_fragment.shader = TRANSPARENT_SHADER_HANDLE;
    transparent_fragment.entry_point = Some("fragment".into());
    terrain_blend::apply(&mut transparent_descriptor);
    transparent_descriptor.primitive.cull_mode = None;
    let mut depth_liquid_descriptor = descriptor.clone();
    depth_liquid_descriptor.label = Some("packed depth-writing liquid pipeline".into());
    depth_liquid_descriptor.vertex.shader = LIQUID_SHADER_HANDLE;
    depth_liquid_descriptor.vertex.entry_point = Some("vertex_depth".into());
    let depth_fragment = depth_liquid_descriptor
        .fragment
        .as_mut()
        .expect("depth-writing liquid fragment");
    depth_fragment.shader = LIQUID_SHADER_HANDLE;
    depth_fragment.entry_point = Some("fragment_depth".into());
    for defs in [
        &mut depth_liquid_descriptor.vertex.shader_defs,
        &mut depth_fragment.shader_defs,
    ] {
        defs.push("DEPTH_WRITING_LIQUID".into());
    }
    depth_liquid_descriptor.primitive.cull_mode = None;
    depth_liquid_descriptor.primitive.front_face = LIQUID_FRONT_FACE;
    if tint_cache {
        for opaque in [
            &mut descriptor,
            &mut solid_descriptor,
            &mut model_descriptor,
        ] {
            opaque
                .vertex
                .shader_defs
                .push(crate::chunk::gpu::tint_cache::SHADER_DEF.into());
        }
    }
    // Apply after cloning: model geometry includes the opaque stairs/slabs
    // that must win a shared plane against a two-sided cutout cube.
    terrain_cutout::apply(&mut descriptor);
    [
        descriptor,
        solid_descriptor,
        model_descriptor,
        transparent_descriptor,
        depth_liquid_descriptor,
    ]
}

pub(super) const ORDERED_FACES_DEF: &str = "MOD_BLOCKS";

/// Fetches each face's instance and base vertex from the shared transparent reference table.
pub(in crate::chunk) fn ordered_faces(descriptor: &mut RenderPipelineDescriptor) {
    descriptor.vertex.entry_point = Some("vertex_blocks".into());
    descriptor.vertex.shader_defs.push(ORDERED_FACES_DEF.into());
}

/// The cube and model index buffers use the same winding.
pub(super) fn solid(
    source: &RenderPipelineDescriptor,
    label: &'static str,
) -> RenderPipelineDescriptor {
    let mut descriptor = source.clone();
    descriptor.label = Some(label.into());
    descriptor.primitive.cull_mode = Some(bevy::render::render_resource::Face::Back);
    descriptor
        .fragment
        .as_mut()
        .expect("solid fragment")
        .entry_point = Some("fragment_solid".into());
    descriptor
}

#[cfg(test)]
mod tests;
