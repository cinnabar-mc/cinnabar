//! The host's own passes around a pack (`blit.wgsl`): scene copies, depth copies, native
//! overlay depth, presenting, mip downsampling and the `centerDepthSmooth` sampler.

use super::plan::MAX_COLOR_BUFFERS;
use wgpu::TextureFormat;
use wgpu::util::DeviceExt;

// The shared depth pipelines also restore the native scene attachment.
const _: () = assert!(matches!(
    bevy::core_pipeline::core_3d::CORE_3D_DEPTH_FORMAT,
    TextureFormat::Depth32Float
));

/// Whether a mip source can use the host's linear filtering sampler on this device.
pub(super) fn downsample_filterable(device: &wgpu::Device, format: TextureFormat) -> bool {
    format.sample_type(None, Some(device.features()))
        == Some(wgpu::TextureSampleType::Float { filterable: true })
}

/// The colour state shared by every host blit.
fn host_target(format: TextureFormat) -> wgpu::ColorTargetState {
    wgpu::ColorTargetState {
        format,
        blend: None,
        write_mask: wgpu::ColorWrites::ALL,
    }
}

/// Only host blits have a known, unclipped fullscreen triangle and unconditional stores.
fn blit_load(
    target: &wgpu::ColorTargetState,
    full_viewport: bool,
    strict: bool,
) -> wgpu::LoadOp<wgpu::Color> {
    if !strict
        && full_viewport
        && target.blend.is_none()
        && target.write_mask == wgpu::ColorWrites::ALL
    {
        // SAFETY: blit.wgsl writes every sample without discard, depth testing or scissoring.
        wgpu::LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() })
    } else {
        wgpu::LoadOp::Load
    }
}

/// A full viewport permits `DontCare`. The caller must draw an unclipped, opaque
/// fullscreen host blit that writes every sample in the viewport.
pub(super) fn blit_attachment(
    view: &wgpu::TextureView,
    viewport: Option<[u32; 4]>,
) -> Option<wgpu::RenderPassColorAttachment<'_>> {
    let texture = view.texture();
    let full = viewport.is_none_or(|rect| rect == [0, 0, texture.width(), texture.height()]);
    Some(wgpu::RenderPassColorAttachment {
        view,
        depth_slice: None,
        resolve_target: None,
        ops: wgpu::Operations {
            load: blit_load(
                &host_target(texture.format()),
                full,
                crate::strict_webgpu::enabled(),
            ),
            store: wgpu::StoreOp::Store,
        },
    })
}

/// Host passes around the pack's programs.
pub(crate) struct HostPipelines {
    pub scene_colour: wgpu::RenderPipeline,
    /// Restores pack geometry depth for native overlays after the final pack pass.
    pub overlay_depth: wgpu::RenderPipeline,
    pub scene_depth: Option<wgpu::RenderPipeline>,
    /// Writes scene depth into comparison textures and the geometry depth attachment.
    pub scene_depth_attachment: Option<wgpu::RenderPipeline>,
    /// Copies geometry depth into float `depthtex`/`shadowtex`, per destination format.
    pub depth_copy: Vec<(TextureFormat, wgpu::RenderPipeline)>,
    /// `present` per view target format.
    pub present: Vec<(TextureFormat, wgpu::RenderPipeline)>,
    /// Copies pixels outside a camera viewport through the post-process target swap.
    pub preserve: Vec<(TextureFormat, wgpu::RenderPipeline)>,
    /// `downsample` per mipmapped buffer format.
    pub downsample: Vec<(TextureFormat, wgpu::RenderPipeline)>,
    /// Samples and smooths the centre depth when some program reads `centerDepthSmooth`.
    pub center_depth: Option<super::center_depth::DepthPipeline>,
    pub linear: wgpu::Sampler,
    /// The geometry adapter's zero-stride constant stream, for host-built sky vertices.
    pub constant_stream: wgpu::Buffer,
}

impl HostPipelines {
    /// Selects the copy pipeline built for the destination texture's format.
    pub(crate) fn depth_copy_for(&self, format: TextureFormat) -> &wgpu::RenderPipeline {
        &self
            .depth_copy
            .iter()
            .find(|(candidate, _)| *candidate == format)
            .expect("depth copy pipelines cover every allocated destination format")
            .1
    }
}

/// Builds the host passes for a pack's buffer and depth formats; `depth_targets` when the
/// pack has a geometry depth or comparison `depthtex*` for the scene depth to fill, and
/// `float_depths` the float `depthtex*` copies it allocates (`targets::float_depths`).
/// `shadow_depth_formats` comes from the allocated float shadow textures; `center_depth`
/// is the depth `centerDepthSmooth` samples, when some program reads it.
#[allow(
    clippy::too_many_arguments,
    reason = "one pack's attachment formats and optional host passes"
)]
pub(super) fn host_pipelines(
    device: &wgpu::Device,
    buffer_formats: &[Option<TextureFormat>; MAX_COLOR_BUFFERS as usize],
    depth_format: TextureFormat,
    depth_targets: bool,
    float_depths: [bool; 3],
    mipmap_formats: &[TextureFormat],
    shadow_depth_formats: &[TextureFormat],
    center_depth: Option<super::center_depth::DepthSource>,
) -> HostPipelines {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("shader pack host passes"),
        source: wgpu::ShaderSource::Wgsl(include_str!("blit.wgsl").into()),
    });
    let pipeline = |entry: &str, targets: &[Option<wgpu::ColorTargetState>], depth: bool| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(entry),
            layout: None,
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("fullscreen"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: depth.then(|| wgpu::DepthStencilState {
                format: TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                targets,
            }),
            multiview_mask: None,
            cache: None,
        })
    };
    let target = |format| Some(host_target(format));
    let colour0 = buffer_formats[0].unwrap_or(TextureFormat::Rgba8Unorm);
    let mut formats: Vec<TextureFormat> = mipmap_formats.to_vec();
    formats.dedup();
    let mut depth_copy = vec![(
        depth_format,
        pipeline("depth_copy", &[target(depth_format)], false),
    )];
    for &format in shadow_depth_formats {
        if !depth_copy.iter().any(|(existing, _)| *existing == format) {
            depth_copy.push((format, pipeline("depth_copy", &[target(format)], false)));
        }
    }
    let scene_formats = crate::scene_target::pipeline_formats(device.adapter_info().backend);
    HostPipelines {
        scene_colour: pipeline("scene_colour", &[target(colour0)], false),
        overlay_depth: pipeline("overlay_depth", &[], true),
        scene_depth: depth_copy_targets(depth_format, float_depths)
            .map(|targets| pipeline("scene_depth", &targets, false)),
        scene_depth_attachment: depth_targets
            .then(|| pipeline("scene_depth_attachment", &[], true)),
        depth_copy,
        present: scene_formats
            .clone()
            .map(|f| (f, pipeline("present", &[target(f)], false)))
            .collect(),
        preserve: scene_formats
            .map(|f| (f, pipeline("preserve", &[target(f)], false)))
            .collect(),
        downsample: formats
            .into_iter()
            .map(|f| {
                let entry = if downsample_filterable(device, f) {
                    "downsample"
                } else {
                    "downsample_unfilterable"
                };
                (f, pipeline(entry, &[target(f)], false))
            })
            .collect(),
        center_depth: center_depth.map(|source| super::center_depth::DepthPipeline {
            source,
            pipeline: device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(source.entry()),
                layout: None,
                module: &module,
                entry_point: Some(source.entry()),
                compilation_options: Default::default(),
                cache: None,
            }),
        }),
        linear: device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("shader pack host linear"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        }),
        constant_stream: {
            let words = super::geometry::CONSTANT_STREAM_WORDS;
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("shader pack sky constants"),
                contents: bytemuck::cast_slice(&words),
                usage: wgpu::BufferUsages::VERTEX,
            })
        },
    }
}

/// Colour targets needed to copy sampled scene depths, absent when no copies are requested.
fn depth_copy_targets(
    format: TextureFormat,
    allocated: [bool; 3],
) -> Option<[Option<wgpu::ColorTargetState>; 3]> {
    allocated
        .contains(&true)
        .then(|| allocated.map(|allocated| allocated.then(|| host_target(format))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unblended_full_colour_blits_discard_destination() {
        use wgpu::LoadOp;
        let mut target = host_target(TextureFormat::Rgba8Unorm);
        assert!(matches!(
            blit_load(&target, true, false),
            LoadOp::DontCare(_)
        ));
        assert_eq!(blit_load(&target, false, false), LoadOp::Load);
        assert_eq!(blit_load(&target, true, true), LoadOp::Load);
        target.blend = Some(wgpu::BlendState::ALPHA_BLENDING);
        assert_eq!(blit_load(&target, true, false), LoadOp::Load);
        target.blend = None;
        target.write_mask = wgpu::ColorWrites::RED;
        assert_eq!(blit_load(&target, true, false), LoadOp::Load);
    }

    #[test]
    fn host_shader_validates_with_viewport_preservation() {
        let module = naga::front::wgsl::parse_str(include_str!("blit.wgsl"))
            .expect("host passes must parse");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .expect("host passes must validate");
        assert!(module.entry_points.iter().any(|entry| {
            entry.name == "preserve" && entry.stage == naga::ShaderStage::Fragment
        }));
    }

    #[test]
    fn colour_only_packs_need_no_depth_copy_pipeline() {
        assert!(depth_copy_targets(TextureFormat::R32Float, [false; 3]).is_none());
        let targets = depth_copy_targets(TextureFormat::R32Float, [false, true, false]).unwrap();
        assert!(targets[0].is_none() && targets[2].is_none());
        assert_eq!(targets[1].as_ref().unwrap().format, TextureFormat::R32Float);
    }
    #[test]
    fn gpu_colour_only_host_creates_no_targetless_depth_pipeline() {
        let Some(gpu) = crate::gpu_snapshot::Gpu::new() else {
            return;
        };
        let host = host_pipelines(
            &gpu.device,
            &[None; MAX_COLOR_BUFFERS as usize],
            TextureFormat::R32Float,
            false,
            [false; 3],
            &[],
            &[],
            None,
        );
        assert!(host.scene_depth.is_none());
        assert!(host.center_depth.is_none());
    }
}
