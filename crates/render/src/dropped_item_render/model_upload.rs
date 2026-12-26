//! Dropped-item admission, raster preparation and their recoverable GPU upload.

use super::{
    ItemGpu, ItemMeshRange,
    mesh_storage::{Slot, place},
};
use crate::{gpu_allocation, queue_writes::ProfiledQueue as _};
use bevy::render::{
    render_resource::{
        Buffer, BufferDescriptor, BufferUsages, Extent3d, Texture, TextureDescriptor,
        TextureDimension, TextureFormat, TextureUsages, TextureView, TextureViewDescriptor,
        TextureViewDimension,
    },
    renderer::{RenderDevice, RenderQueue},
};
use render_model::{
    DroppedItemModel, ItemMeshVertex, MIN_ITEM_ATLAS_SIDE,
    dropped_item::{
        DroppedItemBounds, ITEM_MESH_VERTEX_BYTES, ItemModelBudget, ItemModelCost,
        atlas_layer_limit,
    },
};
use render_scene::DroppedItemScene;
use std::sync::Arc;

/// Appends a valid square-or-smaller RGBA tile as a new atlas layer.
fn push_layer(atlas: &mut Vec<u8>, side: usize, width: usize, height: usize, rgba8: &[u8]) {
    let layer_bytes = side * side * 4;
    let layer = atlas.len() / layer_bytes;
    atlas.resize(atlas.len() + layer_bytes, 0);
    let row_bytes = width * 4;
    for row in 0..height {
        let target = layer * layer_bytes + row * side * 4;
        atlas[target..target + row_bytes]
            .copy_from_slice(&rgba8[row * row_bytes..(row + 1) * row_bytes]);
    }
}

/// Copies valid textures only after their model's geometry and layers have been admitted.
fn copy_model_layers(atlas: &mut Vec<u8>, model: &DroppedItemModel, side: u32) {
    let mut push = |width: u32, height: u32, pixels: &[u8]| {
        push_layer(
            atlas,
            side as usize,
            width as usize,
            height as usize,
            pixels,
        );
    };
    match model {
        DroppedItemModel::Vacant => {}
        DroppedItemModel::Sprite(sprite) | DroppedItemModel::NativeSprite(sprite) => {
            push(sprite.width, sprite.height, &sprite.rgba8);
        }
        DroppedItemModel::Cube(cube) => {
            for face in &cube.faces {
                push(cube.tile, cube.tile, face);
            }
        }
        DroppedItemModel::Block(block) => {
            for (sprite, _) in block.materials.iter() {
                push(sprite.width, sprite.height, &sprite.rgba8);
            }
        }
    }
}

/// Builds one model and its layers for geometry and raster regression fixtures.
#[cfg(test)]
pub(super) fn build_model(
    atlas: &mut Vec<u8>,
    model: &DroppedItemModel,
    side: u32,
) -> Option<Vec<ItemMeshVertex>> {
    let mesh = model.mesh(side, atlas.len() / (side * side * 4) as usize)?;
    copy_model_layers(atlas, model, side);
    Some(mesh)
}

/// Only slots with the same immutable model and a live range can reuse GPU contents.
struct Plan {
    side: u32,
    layers: u32,
    vertices: u32,
    ranges: Vec<ItemMeshRange>,
    retained: Vec<bool>,
}

impl Plan {
    /// Replays the shared admission policy in priority order without remeshing residents.
    fn new(
        models: &[DroppedItemModel],
        current: &[bool],
        mut budget: ItemModelBudget,
        previous: &[DroppedItemModel],
        uploaded: &[ItemMeshRange],
        layer_limit: usize,
    ) -> Self {
        let mut side = MIN_ITEM_ATLAS_SIDE;
        let mut retained = vec![false; models.len()];
        let mut ranges = vec![ItemMeshRange::default(); models.len()];
        let empty = budget;
        let required = |slot: &usize| current.get(*slot).copied().unwrap_or(false);
        for slot in (0..models.len())
            .filter(required)
            .chain((0..models.len()).filter(|slot| !required(slot)))
        {
            let model = &models[slot];
            let old = uploaded
                .get(slot)
                .filter(|range| !range.vertices.is_empty() && previous.get(slot) == Some(model));
            let cost = old.and_then(|range| range.cost).or_else(|| {
                model.atlas_side(budget.policy())?;
                ItemModelCost::from_model(model)
            });
            let Some(cost) = cost else { continue };
            let Some(extent) = budget.admit_dimensions(cost.side, cost.layers, cost.vertices)
            else {
                let mut alone = empty;
                ranges[slot].capacity_rejected = alone
                    .admit_dimensions(cost.side, cost.layers, cost.vertices)
                    .is_some();
                continue;
            };
            side = extent;
            if let Some(old) = old {
                retained[slot] = true;
                ranges[slot] = old.clone();
            } else {
                ranges[slot].cost = Some(cost);
                ranges[slot].cull_back = model.can_cull_back_faces();
            }
        }
        let slots = |texture: bool| {
            ranges
                .iter()
                .zip(&retained)
                .map(|(range, &keep)| Slot {
                    length: range
                        .cost
                        .map_or(0, |cost| if texture { cost.layers } else { cost.vertices })
                        as u32,
                    retained: keep.then(|| {
                        if texture {
                            range.layers.clone()
                        } else {
                            range.vertices.clone()
                        }
                    }),
                })
                .collect::<Vec<_>>()
        };
        let limit = atlas_layer_limit(side, budget.policy(), layer_limit);
        let layers = place(&slots(true), 1, limit as u32);
        let meshes = place(&slots(false), 0, budget.max_vertices() as u32);
        let mut plan = Self {
            side,
            layers: 1,
            vertices: 0,
            ranges,
            retained,
        };
        for ((range, layers), mesh) in plan.ranges.iter_mut().zip(layers).zip(meshes) {
            plan.layers = plan.layers.max(layers.end);
            plan.vertices = plan.vertices.max(mesh.end);
            range.layers = layers;
            range.vertices = mesh;
        }
        plan
    }

    /// New models use local layer numbers and their own UV extent, independent of arena growth.
    fn upload(
        &mut self,
        scene: &DroppedItemScene,
        device: &RenderDevice,
        queue: &RenderQueue,
        gpu: &mut ItemGpu,
    ) -> Option<()> {
        let mut move_layers = false;
        let mut move_meshes = false;
        for (slot, range) in self
            .ranges
            .iter()
            .enumerate()
            .filter(|(slot, _)| self.retained[*slot])
        {
            move_layers |= gpu.ranges[slot].layers != range.layers;
            move_meshes |= gpu.ranges[slot].vertices != range.vertices;
        }
        // Removing an HD model need not move the remaining layers or rescale their UVs.
        if let Some(atlas) = &gpu._atlas
            && self.retained.contains(&true)
            && atlas.depth_or_array_layers() >= self.layers
        {
            self.side = self.side.max(atlas.width());
        }
        let replace_texture = move_layers
            || gpu.atlas_view.is_none()
            || gpu._atlas.as_ref().is_none_or(|atlas| {
                atlas.width() != self.side || atlas.depth_or_array_layers() < self.layers
            });
        let replace_mesh = move_meshes
            || gpu
                .mesh_buffer
                .as_ref()
                .is_none_or(|buffer| buffer.size() < vertex_bytes(self.vertices));
        let texture = if replace_texture {
            let limit = atlas_layer_limit(
                self.side,
                assets::texture::policy::TexturePolicy::for_device(
                    device.limits().max_texture_dimension_2d,
                ),
                device.limits().max_texture_array_layers as usize,
            );
            let capacity = if gpu._atlas.is_some() {
                self.layers.next_power_of_two().min(limit as u32)
            } else {
                self.layers
            };
            Some(allocate_texture(device, self.side, capacity)?)
        } else {
            None
        };
        let mesh = if replace_mesh && self.vertices != 0 {
            let max_bytes = device
                .limits()
                .max_buffer_size
                .min(assets::texture::policy::MAX_SUBSCRIBER_BYTES as u64);
            let capacity = vertex_bytes(self.vertices.next_power_of_two()).min(max_bytes);
            Some(gpu_allocation::buffer(
                device,
                &BufferDescriptor {
                    label: Some("dropped item model meshes"),
                    size: capacity,
                    usage: BufferUsages::VERTEX | BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                },
            )?)
        } else {
            None
        };
        let copy_white = replace_texture
            && gpu
                ._atlas
                .as_ref()
                .is_some_and(|old| old.width() == self.side);
        if copy_white || ((texture.is_some() || mesh.is_some()) && self.retained.contains(&true)) {
            self.migrate(
                device,
                queue,
                gpu,
                texture.as_ref().map(|pair| &pair.0),
                mesh.as_ref(),
            )?;
        }
        let atlas = texture
            .as_ref()
            .map(|pair| &pair.0)
            .or(gpu._atlas.as_ref())?;
        let buffer = mesh.as_ref().or(gpu.mesh_buffer.as_ref());
        if replace_texture && !copy_white {
            let white = vec![255; (self.side * self.side * 4) as usize];
            write_layers(device, queue, atlas, 0, &white)?;
        }
        let mut pixels = Vec::new();
        for (slot, range) in self.ranges.iter_mut().enumerate() {
            let Some(cost) = range.cost else { continue };
            if self.retained[slot] {
                continue;
            }
            let model = &scene.models[slot];
            let vertices = model.mesh(cost.side, 0)?;
            if vertices.len() != range.vertices.len() {
                return None;
            }
            range.bounds = DroppedItemBounds::from_mesh(&vertices);
            range.extent = vertices.iter().fold(glam::Vec3::ZERO, |extent, vertex| {
                extent.max(glam::Vec3::from_array(vertex.position).abs())
            });
            let bytes = bytemuck::cast_slice::<ItemMeshVertex, u8>(&vertices);
            let buffer = buffer?;
            gpu_allocation::checked(
                device,
                "dropped item mesh upload",
                bytes.len() as u64,
                || queue.profiled_write_buffer(buffer, vertex_bytes(range.vertices.start), bytes),
            )?;
            pixels.clear();
            copy_model_layers(&mut pixels, model, self.side);
            write_layers(device, queue, atlas, range.layers.start, &pixels)?;
        }
        if let Some((texture, view)) = texture {
            gpu._atlas = Some(texture);
            gpu.atlas_view = Some(view);
            gpu.bind_group = None;
        }
        if replace_mesh || self.vertices == 0 {
            gpu.mesh_buffer = mesh;
        }
        Some(())
    }

    /// Copies retained allocations on the device before any reused holes receive new bytes.
    fn migrate(
        &self,
        device: &RenderDevice,
        queue: &RenderQueue,
        gpu: &ItemGpu,
        texture: Option<&Texture>,
        mesh: Option<&Buffer>,
    ) -> Option<()> {
        let commands = gpu_allocation::fallible(device, "dropped item arena copies", 0, || {
            let mut encoder = device
                .wgpu_device()
                .create_command_encoder(&Default::default());
            if let (Some(old), Some(new)) = (&gpu._atlas, texture)
                && old.width() == new.width()
            {
                encoder.copy_texture_to_texture(
                    layer(old, 0),
                    layer(new, 0),
                    Extent3d {
                        width: self.side,
                        height: self.side,
                        depth_or_array_layers: 1,
                    },
                );
            }
            for (slot, range) in self
                .ranges
                .iter()
                .enumerate()
                .filter(|(slot, _)| self.retained[*slot])
            {
                let old = &gpu.ranges[slot];
                if let Some(mesh) = mesh {
                    encoder.copy_buffer_to_buffer(
                        gpu.mesh_buffer.as_ref().unwrap(),
                        vertex_bytes(old.vertices.start),
                        mesh,
                        vertex_bytes(range.vertices.start),
                        vertex_bytes(range.vertices.len() as u32),
                    );
                }
                if let Some(texture) = texture {
                    let source = gpu._atlas.as_ref().unwrap();
                    let side = self.side.min(source.width());
                    encoder.copy_texture_to_texture(
                        layer(source, old.layers.start),
                        layer(texture, range.layers.start),
                        Extent3d {
                            width: side,
                            height: side,
                            depth_or_array_layers: range.layers.len() as u32,
                        },
                    );
                }
            }
            encoder.finish()
        })?;
        gpu_allocation::fallible(device, "dropped item arena submission", 0, || {
            queue.submit([commands]);
        })
    }
}

/// Updates the two arenas together. A failed write invalidates both until a clean retry.
pub(super) fn rebuild_models(
    scene: &DroppedItemScene,
    current: &[bool],
    device: &RenderDevice,
    queue: &RenderQueue,
    gpu: &mut ItemGpu,
) {
    let limits = device.limits();
    let policy =
        assets::texture::policy::TexturePolicy::for_device(limits.max_texture_dimension_2d);
    if policy
        .page_bytes(MIN_ITEM_ATLAS_SIDE, MIN_ITEM_ATLAS_SIDE)
        .is_none()
    {
        return;
    }
    let max_layers = limits.max_texture_array_layers as usize;
    let budget = scene
        .model_budget
        .unwrap_or_else(|| ItemModelBudget::new(policy, max_layers, limits.max_buffer_size));
    let mut plan = Plan::new(
        &scene.models,
        current,
        budget,
        &gpu.models,
        &gpu.ranges,
        max_layers,
    );
    debug_assert!(
        scene.model_budget.is_none()
            || scene.models.iter().zip(&plan.ranges).all(|(model, range)| {
                matches!(model, DroppedItemModel::Vacant) || !range.vertices.is_empty()
            }),
        "published models must pass shared admission"
    );
    gpu.models_revision = scene.models_revision;
    current.clone_into(&mut gpu.prioritized_models);
    if plan.upload(scene, device, queue, gpu).is_some() {
        gpu.models = Arc::clone(&scene.models);
        gpu.ranges = plan.ranges;
        gpu.upload.record(true, None);
    } else {
        let released = gpu._atlas.take().is_some();
        gpu.mesh_buffer = None;
        gpu.atlas_view = None;
        gpu.bind_group = None;
        gpu.ranges.clear();
        gpu.models = Arc::default();
        gpu.upload.record(false, released.then_some(queue));
    }
}

/// Byte offset of one vertex in the shared mesh arena.
fn vertex_bytes(vertices: u32) -> u64 {
    u64::from(vertices) * ITEM_MESH_VERTEX_BYTES as u64
}

/// Starts a copy at a physical layer, including the white dynamic layer at zero.
fn layer(texture: &Texture, z: u32) -> wgpu::TexelCopyTextureInfo<'_> {
    wgpu::TexelCopyTextureInfo {
        origin: wgpu::Origin3d { x: 0, y: 0, z },
        ..texture.as_image_copy()
    }
}

/// Uploads complete layers so eviction never leaves old pixels in a smaller sprite's padding.
fn write_layers(
    device: &RenderDevice,
    queue: &RenderQueue,
    texture: &Texture,
    start: u32,
    bytes: &[u8],
) -> Option<()> {
    let side = texture.width();
    let layers = bytes.len() as u32 / (side * side * 4);
    gpu_allocation::checked(
        device,
        if start == 0 {
            "dropped item white layer"
        } else {
            "dropped item texture layers upload"
        },
        bytes.len() as u64,
        || {
            queue.profiled_write_texture(
                layer(texture, start),
                bytes,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(side * 4),
                    rows_per_image: Some(side),
                },
                Extent3d {
                    width: side,
                    height: side,
                    depth_or_array_layers: layers,
                },
            );
        },
    )
}

/// Leaves unoccupied layers untouched until the first upload to each one.
fn allocate_texture(
    device: &RenderDevice,
    side: u32,
    layers: u32,
) -> Option<(Texture, TextureView)> {
    let texture = gpu_allocation::texture(
        device,
        &TextureDescriptor {
            label: Some("dropped item texture layers"),
            size: Extent3d {
                width: side,
                height: side,
                depth_or_array_layers: layers,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8UnormSrgb,
            usage: TextureUsages::TEXTURE_BINDING
                | TextureUsages::COPY_DST
                | TextureUsages::COPY_SRC,
            texture_binding_view_dimension: None,
            view_formats: &[],
        },
    )?;
    let view = gpu_allocation::checked(device, "dropped item texture layer array", 0, || {
        texture.create_view(&TextureViewDescriptor {
            label: Some("dropped item texture layer array"),
            dimension: Some(TextureViewDimension::D2Array),
            ..Default::default()
        })
    })?;
    Some((texture, view))
}

/// Materializes the initial placement for byte-level mesh and atlas fixtures.
#[cfg(test)]
pub(super) struct PreparedModels {
    pub(super) side: u32,
    pub(super) atlas: Vec<u8>,
    pub(super) vertices: Vec<ItemMeshVertex>,
    pub(super) ranges: Vec<ItemMeshRange>,
}

#[cfg(test)]
impl PreparedModels {
    /// Expands local mesh coordinates into the texture coordinates seen by the fragment stage.
    pub(super) fn new(
        models: &[DroppedItemModel],
        current: &[bool],
        budget: ItemModelBudget,
    ) -> Self {
        let plan = Plan::new(
            models,
            current,
            budget,
            &[],
            &[],
            render_model::MAX_ITEM_LAYERS,
        );
        let side = plan.side;
        let mut atlas = vec![255; (side * side * 4) as usize];
        let mut vertices = Vec::new();
        for (model, range) in models.iter().zip(&plan.ranges) {
            let Some(cost) = range.cost else { continue };
            let placement = range.placement(side);
            let divisor = (placement >> u16::BITS) as f32;
            let local = model.mesh(cost.side, 0).unwrap();
            vertices.extend(local.into_iter().map(|mut vertex| {
                vertex.layer += placement & u32::from(u16::MAX);
                vertex.uv = vertex.uv.map(|uv| uv / divisor);
                vertex.glint_scale = vertex.glint_scale.map(|scale| scale * divisor);
                vertex
            }));
            copy_model_layers(&mut atlas, model, side);
        }
        Self {
            side,
            atlas,
            vertices,
            ranges: plan.ranges,
        }
    }
}
