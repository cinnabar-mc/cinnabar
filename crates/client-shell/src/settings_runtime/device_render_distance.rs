//! Reads the selected graphics device once before publishing menu settings and the device's
//! memory and hardware tier for renderer budgets.

use bevy::{
    prelude::{Commands, Res, ResMut, warn},
    render::renderer::{RenderAdapter, RenderDevice},
};
use launcher::menu::settings_options::video_presets::DetectedHardware;
use render_api::{DevicePlatform, GpuKind, HardwareFacts, HardwareTier, apple_gpu_identity};
use render_scene::device_memory::GraphicsMemory;

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "macos")]
use objc2_metal::MTLDevice;

/// Applies device defaults to untouched preferences and publishes the selected adapter's limits.
pub fn initialize_render_distance(
    adapter: Option<Res<RenderAdapter>>,
    device: Option<Res<RenderDevice>>,
    mut menu: ResMut<crate::menu::MenuRuntime>,
    mut commands: Commands,
) {
    #[cfg(target_os = "macos")]
    let (graphics_bytes, recommended_working_set_bytes) =
        metal_memory(device.as_deref()).unwrap_or_default();
    #[cfg(not(target_os = "macos"))]
    let (graphics_bytes, recommended_working_set_bytes) = (
        adapter
            .as_deref()
            .and_then(|adapter| dedicated_graphics_bytes(adapter, device.as_deref())),
        None,
    );
    if graphics_bytes.is_none() {
        warn!("graphics memory unavailable; render distance uses the shared-memory recommendation");
    }
    let memory = ui::RenderDistanceDevice {
        physical_memory_bytes: launcher_host::memory::physical_bytes(),
        dedicated_graphics_memory_bytes: graphics_bytes.unwrap_or(0),
        use_full_graphics_memory: false,
    };
    commands.insert_resource(GraphicsMemory {
        physical_bytes: memory.physical_memory_bytes,
        dedicated_bytes: memory.dedicated_graphics_memory_bytes,
        recommended_working_set_bytes,
    });
    let info = adapter.map(|adapter| adapter.get_info());
    let gpu = info.as_ref().map_or(GpuKind::Virtual, gpu_kind);
    let tier = hardware_tier(gpu, DevicePlatform::CURRENT, memory);
    commands.insert_resource(render_scene::device_memory::DeviceTier(tier));
    menu.sync_detected_hardware(DetectedHardware {
        tier,
        adapter: info.and_then(|info| adapter_label(&info.name)),
    });
    menu.sync_render_distance_device(memory);
}

/// The adapter name shown in Video settings, or `None` when the backend reports a blank one.
fn adapter_label(name: &str) -> Option<String> {
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

/// The tier of a device with this GPU and the memory its render distance is recommended from.
fn hardware_tier(
    gpu: GpuKind,
    platform: DevicePlatform,
    memory: ui::RenderDistanceDevice,
) -> HardwareTier {
    HardwareTier::classify(HardwareFacts {
        gpu,
        platform,
        physical_memory_bytes: memory.physical_memory_bytes,
        dedicated_graphics_memory_bytes: memory.dedicated_graphics_memory_bytes,
    })
}

/// Classifies the selected adapter. Metal has no virtual device type and Mesa's Venus driver passes
/// the host's type and vendor through, so only the name tells their virtual GPUs apart.
fn gpu_kind(info: &wgpu::AdapterInfo) -> GpuKind {
    match info.device_type {
        wgpu::DeviceType::Cpu | wgpu::DeviceType::VirtualGpu => GpuKind::Virtual,
        _ if info.name.starts_with("Apple Paravirtual") => GpuKind::Virtual,
        _ if info.name.starts_with("Virtio-GPU Venus") => GpuKind::Virtual,
        _ if apple_gpu_identity(info.vendor, &info.driver, &info.name) => GpuKind::Apple,
        wgpu::DeviceType::DiscreteGpu => GpuKind::Discrete,
        wgpu::DeviceType::IntegratedGpu | wgpu::DeviceType::Other => GpuKind::Shared,
    }
}

/// Reads dedicated memory from the selected backend, never from a different enumerated GPU.
#[cfg(target_os = "windows")]
fn dedicated_graphics_bytes(
    adapter: &RenderAdapter,
    _device: Option<&RenderDevice>,
) -> Option<u64> {
    if adapter.get_info().backend == wgpu::Backend::Vulkan {
        return vulkan_graphics_bytes(adapter);
    }
    // SAFETY: the borrowed adapter stays alive and only a read-only DXGI description is queried.
    unsafe {
        let native = adapter.as_hal::<wgpu::hal::api::Dx12>()?;
        native.raw_adapter().GetDesc1().ok().map(|desc| {
            discrete_memory_bytes(
                adapter.get_info().device_type,
                desc.DedicatedVideoMemory as u64,
            )
        })
    }
}

/// Returns `reported` for a discrete adapter and 0 otherwise: memory reserved for an integrated GPU
/// is still system RAM.
#[cfg(any(target_os = "windows", target_os = "linux"))]
fn discrete_memory_bytes(device_type: wgpu::DeviceType, reported: u64) -> u64 {
    if device_type == wgpu::DeviceType::DiscreteGpu {
        reported
    } else {
        0
    }
}

/// Uses the selected Vulkan adapter's dedicated memory on Linux.
#[cfg(target_os = "linux")]
fn dedicated_graphics_bytes(
    adapter: &RenderAdapter,
    _device: Option<&RenderDevice>,
) -> Option<u64> {
    vulkan_graphics_bytes(adapter)
}

/// Reads the selected Vulkan device's heaps on either supported desktop platform.
#[cfg(any(target_os = "windows", target_os = "linux"))]
fn vulkan_graphics_bytes(adapter: &RenderAdapter) -> Option<u64> {
    // SAFETY: the borrowed adapter retains its instance and physical device for this read-only query.
    unsafe {
        let native = adapter.as_hal::<wgpu::hal::api::Vulkan>()?;
        let memory = native
            .shared_instance()
            .raw_instance()
            .get_physical_device_memory_properties(native.raw_physical_device());
        Some(dedicated_vulkan_heap_bytes(
            adapter.get_info().device_type,
            &memory.memory_heaps[..memory.memory_heap_count as usize],
        ))
    }
}

/// Counts device-local heaps as dedicated memory only for a discrete adapter.
#[cfg(any(target_os = "windows", target_os = "linux"))]
fn dedicated_vulkan_heap_bytes(
    device_type: wgpu::DeviceType,
    heaps: &[ash::vk::MemoryHeap],
) -> u64 {
    let device_local = heaps
        .iter()
        .filter(|heap| heap.flags.contains(ash::vk::MemoryHeapFlags::DEVICE_LOCAL))
        .map(|heap| heap.size)
        .sum();
    discrete_memory_bytes(device_type, device_local)
}

/// Keeps Metal's working-set recommendation even if the VRAM registry query fails.
#[cfg(target_os = "macos")]
fn metal_memory(device: Option<&RenderDevice>) -> Option<(Option<u64>, Option<u64>)> {
    // SAFETY: the HAL guard retains the selected device for these read-only queries.
    let native = unsafe { device?.wgpu_device().as_hal::<wgpu::hal::api::Metal>()? };
    let raw = native.raw_device();
    let dedicated = if raw.hasUnifiedMemory() {
        Some(0)
    } else {
        macos::dedicated_bytes(raw.registryID())
    };
    let working_set = raw.recommendedMaxWorkingSetSize();
    Some((dedicated, (working_set > 0).then_some(working_set)))
}

/// Unsupported platforms use the shared-memory fallback until a backend probe is available.
#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
fn dedicated_graphics_bytes(
    _adapter: &RenderAdapter,
    _device: Option<&RenderDevice>,
) -> Option<u64> {
    None
}

#[cfg(test)]
mod tier_tests {
    use super::*;
    use DevicePlatform::{Android, Computer, Ios};
    use HardwareTier::{High, Low, Mid};
    use bevy::{ecs::system::RunSystemOnce, prelude::World};
    use wgpu::DeviceType::{Cpu, DiscreteGpu, IntegratedGpu};

    /// Real devices land in the tier their hardware earns while the recommended render distance
    /// stays what the memory formula gives. Memory is in GiB.
    #[test]
    fn real_devices_get_their_hardware_tier_and_keep_their_render_distance() {
        for (name, kind, platform, ram, vram, tier, recommended) in [
            (
                "Intel(R) UHD Graphics 620",
                IntegratedGpu,
                Computer,
                8,
                0,
                Low,
                10,
            ),
            (
                "Intel(R) Iris(R) Xe Graphics",
                IntegratedGpu,
                Computer,
                16,
                0,
                Low,
                10,
            ),
            (
                "AMD Radeon(TM) Vega 8 Graphics",
                IntegratedGpu,
                Computer,
                16,
                0,
                Low,
                10,
            ),
            (
                "Snapdragon X Elite Adreno GPU",
                IntegratedGpu,
                Computer,
                32,
                0,
                Low,
                10,
            ),
            ("Adreno (TM) 750", IntegratedGpu, Android, 12, 0, Low, 10),
            ("NVIDIA GeForce MX150", DiscreteGpu, Computer, 8, 2, Low, 25),
            (
                "NVIDIA GeForce GTX 1650",
                DiscreteGpu,
                Computer,
                8,
                4,
                Mid,
                28,
            ),
            (
                "NVIDIA GeForce GTX 1650",
                DiscreteGpu,
                Computer,
                16,
                4,
                Mid,
                35,
            ),
            (
                "NVIDIA GeForce GTX 1060",
                DiscreteGpu,
                Computer,
                16,
                6,
                Mid,
                41,
            ),
            (
                "NVIDIA GeForce RTX 4060",
                DiscreteGpu,
                Computer,
                16,
                8,
                High,
                41,
            ),
            (
                "NVIDIA GeForce RTX 4060",
                DiscreteGpu,
                Computer,
                32,
                8,
                High,
                48,
            ),
            (
                "NVIDIA GeForce RTX 4060",
                DiscreteGpu,
                Computer,
                4,
                8,
                Low,
                18,
            ),
            ("Apple M1", IntegratedGpu, Computer, 8, 0, Mid, 10),
            ("Apple M3 Pro", IntegratedGpu, Computer, 18, 0, Mid, 10),
            ("Apple M4 Max", IntegratedGpu, Computer, 24, 0, High, 10),
            ("Apple M4 Max", IntegratedGpu, Computer, 64, 0, High, 10),
            ("Apple A17 Pro GPU", IntegratedGpu, Ios, 8, 0, Mid, 10),
            (
                "Apple Paravirtual device",
                IntegratedGpu,
                Computer,
                32,
                0,
                Low,
                10,
            ),
            (
                "Microsoft Basic Render Driver",
                Cpu,
                Computer,
                32,
                0,
                Low,
                10,
            ),
            (
                "Virtio-GPU Venus (NVIDIA GeForce RTX 4070)",
                DiscreteGpu,
                Computer,
                32,
                12,
                Low,
                50,
            ),
            (
                "Virtio-GPU Venus (Apple M3 Max)",
                IntegratedGpu,
                Computer,
                32,
                0,
                Low,
                10,
            ),
        ] {
            let info = wgpu::AdapterInfo {
                name: name.into(),
                // Venus reports the host's vendor; the other Apple rows are recognized by name.
                vendor: if name.contains("(Apple") { 0x106B } else { 0 },
                ..wgpu::AdapterInfo::new(kind, wgpu::Backend::Vulkan)
            };
            let memory = ui::RenderDistanceDevice {
                physical_memory_bytes: ram << 30,
                dedicated_graphics_memory_bytes: vram << 30,
                use_full_graphics_memory: false,
            };
            let device = format!("{name}, {ram} GiB");
            assert_eq!(
                hardware_tier(gpu_kind(&info), platform, memory),
                tier,
                "{device}"
            );
            // Android builds cap every recommendation, whatever the row describes.
            if !cfg!(target_os = "android") {
                assert_eq!(memory.defaults().recommended, recommended, "{device}");
            }
        }
    }

    /// Startup publishes a tier even when the renderer found no adapter.
    #[test]
    fn a_missing_adapter_publishes_the_low_tier() {
        let mut world = World::new();
        world.insert_resource(crate::menu::MenuRuntime::new(true, 2, "Player".into()));
        world.run_system_once(initialize_render_distance).unwrap();
        assert_eq!(
            world.get_resource::<render_scene::device_memory::DeviceTier>(),
            Some(&render_scene::device_memory::DeviceTier(Low))
        );
        assert_eq!(
            *world.resource::<GraphicsMemory>(),
            GraphicsMemory {
                physical_bytes: launcher_host::memory::physical_bytes(),
                ..Default::default()
            }
        );
        let menu = world.resource::<crate::menu::MenuRuntime>().view();
        assert_eq!(
            *menu.settings_options.detected_hardware(),
            DetectedHardware {
                tier: Low,
                adapter: None
            }
        );
    }

    /// The caption must not end in an empty name.
    #[test]
    fn blank_adapter_names_are_not_shown() {
        assert_eq!(adapter_label(" "), None);
        assert_eq!(
            adapter_label("Apple M4 Max ").as_deref(),
            Some("Apple M4 Max")
        );
    }
}

#[cfg(all(test, any(target_os = "windows", target_os = "linux")))]
mod tests {
    use super::*;

    fn recommended(dedicated_graphics_memory_bytes: u64) -> u8 {
        ui::RenderDistanceDevice {
            physical_memory_bytes: 16 << 30,
            dedicated_graphics_memory_bytes,
            use_full_graphics_memory: false,
        }
        .defaults()
        .recommended
    }

    /// Memory reserved for an integrated GPU must not raise the default above the shared-memory one.
    #[test]
    fn reserved_memory_counts_only_for_discrete_adapters() {
        let shared = recommended(0);
        for device_type in [
            wgpu::DeviceType::IntegratedGpu,
            wgpu::DeviceType::VirtualGpu,
            wgpu::DeviceType::Cpu,
            wgpu::DeviceType::Other,
        ] {
            let dedicated = discrete_memory_bytes(device_type, 2 << 30);
            assert_eq!(recommended(dedicated), shared, "{device_type:?}");
        }
        let discrete = discrete_memory_bytes(wgpu::DeviceType::DiscreteGpu, 4 << 30);
        assert_eq!(discrete, 4 << 30);
        assert_eq!(recommended(discrete), 35);
    }

    #[test]
    fn vulkan_dedicated_heaps_choose_the_discrete_recommendation() {
        let heaps = [
            ash::vk::MemoryHeap::default()
                .size(2 << 30)
                .flags(ash::vk::MemoryHeapFlags::DEVICE_LOCAL),
            ash::vk::MemoryHeap::default()
                .size(2 << 30)
                .flags(ash::vk::MemoryHeapFlags::DEVICE_LOCAL),
            ash::vk::MemoryHeap::default().size(16 << 30),
        ];
        let dedicated = dedicated_vulkan_heap_bytes(wgpu::DeviceType::DiscreteGpu, &heaps);
        assert_eq!(dedicated, 4 << 30);
        assert_eq!(recommended(dedicated), 35);
        assert_eq!(
            dedicated_vulkan_heap_bytes(wgpu::DeviceType::IntegratedGpu, &heaps),
            0
        );
    }
}
