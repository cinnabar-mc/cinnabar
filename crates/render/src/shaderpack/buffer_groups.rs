//! Per-owner compute and raster bindings retained while their buffer windows are in use.

use bevy::platform::collections::HashMap;
use wgpu::{BindGroup, BindGroupDescriptor, BindGroupLayout, BindingResource, Buffer, Device};

#[derive(PartialEq, Eq, Hash)]
struct Window {
    binding: u32,
    buffer: Buffer,
    offset: u64,
    size: Option<std::num::NonZeroU64>,
}

#[derive(Default)]
pub(super) struct BufferGroups {
    groups: HashMap<(BindGroupLayout, Vec<Window>), (BindGroup, bool)>,
    windows: Vec<Window>,
}

impl BufferGroups {
    /// Binds fixed slots without allocating a descriptor array.
    pub(super) fn buffers<const N: usize>(
        &mut self,
        device: &Device,
        label: &str,
        layout: &BindGroupLayout,
        buffers: [(u32, wgpu::BufferBinding<'_>); N],
    ) -> BindGroup {
        self.get(
            device,
            &BindGroupDescriptor {
                label: Some(label),
                layout,
                entries: &buffers.map(|(binding, buffer)| wgpu::BindGroupEntry {
                    binding,
                    resource: BindingResource::Buffer(buffer),
                }),
            },
        )
    }

    /// Reuses a buffer-only group across dispatches, including reordered batches.
    pub(super) fn get(
        &mut self,
        device: &Device,
        descriptor: &BindGroupDescriptor<'_>,
    ) -> BindGroup {
        let mut windows = std::mem::take(&mut self.windows);
        windows.extend(descriptor.entries.iter().map(|entry| {
            let BindingResource::Buffer(buffer) = &entry.resource else {
                unreachable!("only buffer bindings are cached")
            };
            Window {
                binding: entry.binding,
                buffer: buffer.buffer.clone(),
                offset: buffer.offset,
                size: buffer.size,
            }
        }));
        let key = (descriptor.layout.clone(), windows);
        if let Some((group, used)) = self.groups.get_mut(&key) {
            *used = true;
            self.windows = key.1;
            self.windows.clear();
            return group.clone();
        }
        let group = device.create_bind_group(descriptor);
        self.groups.insert(key, (group.clone(), true));
        group
    }

    /// Releases buffers unused since the previous frame boundary.
    pub(super) fn finish(&mut self) {
        self.groups.retain(|_, (_, used)| std::mem::take(used));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu::{BindGroupEntry, BufferBinding};

    #[test]
    fn only_identical_layouts_buffers_and_ranges_reuse_a_group() {
        let (device, _) = Device::noop(&Default::default());
        let layout = |visibility| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: None,
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                }],
            })
        };
        let buffer = || {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: 512,
                usage: wgpu::BufferUsages::UNIFORM,
                mapped_at_creation: false,
            })
        };
        let mut cache = BufferGroups::default();
        let bind =
            |cache: &mut BufferGroups, layout: &BindGroupLayout, buffer: &Buffer, offset, size| {
                cache.get(
                    &device,
                    &BindGroupDescriptor {
                        label: None,
                        layout,
                        entries: &[BindGroupEntry {
                            binding: 0,
                            resource: BindingResource::Buffer(BufferBinding {
                                buffer,
                                offset,
                                size: std::num::NonZeroU64::new(size),
                            }),
                        }],
                    },
                )
            };
        let a = layout(wgpu::ShaderStages::COMPUTE);
        let b = buffer();
        let initial = bind(&mut cache, &a, &b, 0, 16);
        cache.finish();
        assert_ne!(initial, bind(&mut cache, &a, &b, 256, 16));
        assert_ne!(initial, bind(&mut cache, &a, &b, 0, 32));
        assert_ne!(initial, bind(&mut cache, &a, &buffer(), 0, 16));
        assert_ne!(
            initial,
            bind(&mut cache, &layout(wgpu::ShaderStages::VERTEX), &b, 0, 16)
        );
        assert_eq!(initial, bind(&mut cache, &a, &b.clone(), 0, 16));
        cache.finish();
        cache.finish();
        assert!(cache.groups.is_empty());
    }
}
