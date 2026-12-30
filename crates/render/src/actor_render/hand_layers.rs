//! The local player's model layers in first person: what a pack's render controllers draw on
//! the player besides its skin, such as a gun. The hand pass draws them with the actor shader
//! and the hand's own depth and field of view.

use super::{
    bindings::{ArtworkBindings, MaterialClass},
    *,
};
use crate::actor::gpu::ActorDrawSpan;
use bevy::{
    math::Mat4,
    render::{
        camera::ExtractedCamera,
        render_resource::{
            BindGroupLayoutId, LoadOp, Operations, RenderPassDepthStencilAttachment, SamplerId,
            StoreOp, TextureView, TextureViewId,
        },
        renderer::RenderContext,
        view::ViewTarget,
    },
};
use render_model::ActorArtworkPageId;

/// The bindings of this frame's hand layers.
#[derive(Resource, Default)]
pub(crate) struct HandLayers {
    /// Ordinary and multitexture page classes, placed at the hand.
    materials: Option<([Buffer; 2], [MaterialClass; 2])>,
    /// One binding per artwork page the layers sample; empty draws nothing.
    pages: Vec<(ActorArtworkPageId, PageBinding, BindGroup)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PageBinding {
    layout: BindGroupLayoutId,
    page: TextureViewId,
    material: BufferId,
    placeholder: TextureViewId,
    glints: [TextureViewId; 2],
    samplers: [SamplerId; 2],
}

/// Takes the hand's layers, which the published frame lists last, out of the scene's spans.
pub(super) fn split_spans(
    spans: &mut Vec<ActorDrawSpan>,
    manifest: &[render_model::ActorDrawManifestEntry],
    hand: &mut Vec<ActorDrawSpan>,
) {
    hand.clear();
    let layers = manifest
        .iter()
        .rev()
        .take_while(|entry| entry.identity.runtime_id == render_model::hand::HAND_LAYER_RUNTIME_ID)
        .count();
    if layers == 0 {
        return;
    }
    let first = (manifest.len() - layers) as u32;
    spans.retain_mut(|span| {
        let end = span.first + span.count;
        if end <= first {
            return true;
        }
        let start = span.first.max(first);
        hand.push(ActorDrawSpan {
            first: start,
            count: end - start,
            ..*span
        });
        span.count = start - span.first;
        span.count != 0
    });
}

/// Binds the layers' artwork with their placement in the widest view, which the hand draws in.
#[allow(clippy::too_many_arguments)]
pub(super) fn prepare(
    uploads: crate::upload_staging::FrameUploads,
    cache: Res<PipelineCache>,
    pipeline: Res<ActorPipeline>,
    gpu: Res<ActorGpu>,
    scene: Option<Res<render_scene::HandRigScene>>,
    views: Query<&ExtractedView, bevy::prelude::With<ExtractedCamera>>,
    mut layers: ResMut<HandLayers>,
) {
    let Some(fov) = scene.and_then(|scene| scene.model_layers()) else {
        layers.pages.clear();
        return;
    };
    if gpu.hand_spans.is_empty() || gpu.instance_count == 0 || !gpu.artwork_current {
        layers.pages.clear();
        return;
    }
    let widest = views
        .iter()
        .filter(|view| view.viewport.z != 0 && view.viewport.w != 0)
        .max_by_key(|view| u64::from(view.viewport.z) * u64::from(view.viewport.w));
    let (Some(view), Some((_, glint)), Some((_, item_glint))) = (
        widest,
        gpu.artwork.glint.texture.as_ref(),
        gpu.artwork.item_glint.texture.as_ref(),
    ) else {
        layers.pages.clear();
        return;
    };
    let aspect = view.viewport.z as f32 / view.viewport.w as f32;
    let (world_from_hand, scale) = placement(
        view.world_from_view.to_matrix(),
        view.clip_from_view,
        fov,
        aspect,
    );
    let classes = [MaterialClass::NEUTRAL, MaterialClass::MULTITEXTURE]
        .map(|class| class.in_hand(world_from_hand, scale));
    let layers = &mut *layers;
    if layers.materials.is_none() {
        let [Some(neutral), Some(multitexture)] = classes.map(|class| {
            gpu_allocation::buffer_with_data(
                &uploads.device,
                &uploads.queue,
                "first-person model layer class",
                bytemuck::bytes_of(&class),
                BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            )
        }) else {
            return;
        };
        layers.materials = Some(([neutral, multitexture], classes));
    }
    let Some((materials, uploaded)) = &mut layers.materials else {
        return;
    };
    let layout = cache.get_bind_group_layout(&pipeline.artwork_layout).id();
    let mut used = 0;
    let mut active = [false; 2];
    for span in &gpu.hand_spans {
        if layers.pages[..used]
            .iter()
            .any(|(page, ..)| *page == span.page)
        {
            continue;
        }
        let Some(page) = usize::from(span.page)
            .checked_sub(1)
            .and_then(|page| gpu.artwork.page(page))
        else {
            continue;
        };
        let class = usize::from(page.multitexture);
        active[class] = true;
        let material = &materials[class];
        let key = PageBinding {
            layout,
            page: page.view.id(),
            material: material.id(),
            placeholder: gpu.skins.placeholder.id(),
            glints: [glint.id(), item_glint.id()],
            samplers: [gpu.sampler.id(), gpu.glint_sampler.id()],
        };
        bind_page(&mut layers.pages, used, span.page, key, || {
            ArtworkBindings::new(&uploads.device, &cache, &pipeline, &gpu)
                .expect("both glint sheets are bound")
                .page("first-person model layer bind group", &page.view, material)
        });
        used += 1;
    }
    layers.pages.truncate(used);
    let [plain, multi] = material_writes(uploaded, &classes, active);
    if !plain.is_empty() || !multi.is_empty() {
        uploads.write_batch(&[(&materials[0], 0, plain), (&materials[1], 0, multi)]);
    }
}

/// Keep the last uploaded placement of an unused class until a bound page needs it.
fn material_writes<'a>(
    uploaded: &mut [MaterialClass; 2],
    classes: &'a [MaterialClass; 2],
    active: [bool; 2],
) -> [&'a [u8]; 2] {
    std::array::from_fn(|i| {
        let bytes = bytemuck::bytes_of(&classes[i]);
        if active[i] && bytes != bytemuck::bytes_of(&uploaded[i]) {
            uploaded[i] = classes[i];
            bytes
        } else {
            &[]
        }
    })
}

/// Move a matching binding into this frame's prefix, even when the spans changed order.
fn bind_page<T>(
    pages: &mut Vec<(ActorArtworkPageId, PageBinding, T)>,
    used: usize,
    page: ActorArtworkPageId,
    key: PageBinding,
    create: impl FnOnce() -> T,
) {
    let index = pages[used..].iter().position(|(_, old, _)| *old == key);
    let index = if let Some(offset) = index {
        used + offset
    } else {
        pages.push((page, key, create()));
        pages.len() - 1
    };
    pages.swap(used, index);
    pages[used].0 = page;
}

/// Rows placing the hand's camera space in the world, and the scale taking the view's
/// projection to a hand's of `fov` radians.
fn placement(
    world_from_view: Mat4,
    clip_from_view: Mat4,
    fov: f32,
    aspect: f32,
) -> ([[f32; 4]; 3], [f32; 2]) {
    let [x, y, z, _] = world_from_view.transpose().to_cols_array_2d();
    let vertical = 1.0 / (fov * 0.5).tan();
    (
        [x, y, z],
        [
            vertical / aspect / clip_from_view.x_axis.x,
            vertical / clip_from_view.y_axis.y,
        ],
    )
}

/// The view a hand pass draws in.
pub(crate) struct HandLayerView<'a> {
    pub target: &'a ViewTarget,
    pub scene_target: &'a crate::scene_target::SceneTarget,
    pub msaa: Msaa,
    pub hdr: bool,
    pub offset: u32,
    pub depth: &'a TextureView,
}

impl HandLayers {
    /// Whether this frame has layers to draw.
    pub(crate) fn is_empty(&self) -> bool {
        self.pages.is_empty()
    }

    /// Draws solid layers, then blended ones, each in submission order. The hand's
    /// depth is kept when `keep_depth` and cleared otherwise.
    pub(crate) fn draw(
        &self,
        world: &World,
        context: &mut RenderContext,
        view: &HandLayerView<'_>,
        keep_depth: bool,
        mut capture: Option<&mut masks::hand::Frame>,
    ) {
        let (Some(gpu), Some(pipeline), Some(cache), Some(lightmap)) = (
            world.get_resource::<ActorGpu>(),
            world.get_resource::<ActorPipeline>(),
            world.get_resource::<PipelineCache>(),
            world.get_resource::<crate::lighting::LightmapGpu>(),
        ) else {
            return;
        };
        let Some((frame, _)) = gpu.bind_groups(0) else {
            return;
        };
        let mut keep_depth = keep_depth;
        let gamma = crate::chunk::transparent::gamma_pass::admitted(view.hdr, view.msaa);
        let mut draws = [false, true]
            .into_iter()
            .flat_map(|sorted| {
                gpu.hand_spans
                    .iter()
                    .filter(move |span| phase::sorted(span.material, &span.raster) == sorted)
                    .map(move |span| (sorted && gamma, span))
            })
            .filter_map(|(encoded, span)| {
                let (_, _, group) = self.pages.iter().find(|(page, ..)| *page == span.page)?;
                let id = pipeline.draw_variant(
                    view.msaa,
                    view.scene_target.format(),
                    span.material,
                    span.raster,
                )?;
                Some((encoded, span, group, id, cache.get_render_pipeline(id)?))
            })
            .peekable();
        // Only the gamma-space blend needs another attachment. A compiling span neither
        // opens an empty pass nor consumes the first ready draw's depth clear.
        while let Some(&(encoded, ..)) = draws.peek() {
            let mut pass = context.begin_tracked_render_pass(RenderPassDescriptor {
                label: Some("first-person model layers"),
                color_attachments: &[Some(
                    view.scene_target.color_attachment(view.target, encoded),
                )],
                depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                    view: view.depth,
                    depth_ops: Some(Operations {
                        load: if keep_depth {
                            LoadOp::Load
                        } else {
                            LoadOp::Clear(0.0)
                        },
                        store: StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            keep_depth = true;
            let mut bound = None;
            let mut page = None;
            while let Some((_, span, group, id, variant)) = draws.next_if(|draw| draw.0 == encoded)
            {
                if let Some(frame) = capture.as_deref_mut() {
                    frame.layer(world, gpu, id, span, group);
                }
                phase::bind_pipeline(&mut pass, &mut bound, (id, variant));
                if page.is_none() {
                    pass.set_bind_group(0, frame, &[view.offset]);
                    pass.set_bind_group(1, &lightmap.bind_group, &[]);
                }
                if page != Some(span.page) {
                    pass.set_bind_group(2, group, &[]);
                    page = Some(span.page);
                }
                gpu.draw_model(&mut pass, span);
            }
        }
    }
}

#[test]
fn hand_motion_uploads_only_bound_classes_and_restores_newly_visible_ones() {
    let mut uploaded = [MaterialClass::NEUTRAL, MaterialClass::MULTITEXTURE];
    let moved = uploaded.map(|class| class.in_hand([[1.; 4]; 3], [1., 2.]));
    let [plain, multi] = material_writes(&mut uploaded, &moved, [true, false]);
    assert_eq!(plain, bytemuck::bytes_of(&moved[0]));
    assert!(multi.is_empty());
    let [plain, multi] = material_writes(&mut uploaded, &moved, [true, true]);
    assert!(plain.is_empty());
    assert_eq!(multi, bytemuck::bytes_of(&moved[1]));
    assert!(
        material_writes(&mut uploaded, &moved, [true, true])
            .iter()
            .all(|bytes| bytes.is_empty())
    );
    let next = moved.map(|class| class.in_hand([[2.; 4]; 3], [2., 1.]));
    assert!(
        material_writes(&mut uploaded, &next, [true, true])
            .iter()
            .all(|bytes| !bytes.is_empty())
    );
}

#[test]
fn hand_bindings_follow_reordered_pages_and_refresh_changed_inputs() {
    let first = PageBinding {
        layout: BindGroupLayoutId::new(),
        page: TextureViewId::new(),
        material: BufferId::new(),
        placeholder: TextureViewId::new(),
        glints: [TextureViewId::new(), TextureViewId::new()],
        samplers: [SamplerId::new(), SamplerId::new()],
    };
    let second = PageBinding {
        page: TextureViewId::new(),
        ..first
    };
    let mut pages = vec![(1, first, 10), (2, second, 20)];
    bind_page(&mut pages, 0, 1, second, || panic!("page already bound"));
    bind_page(&mut pages, 1, 2, first, || panic!("page already bound"));
    assert_eq!((pages[0].0, pages[0].2, pages[1].2), (1, 20, 10));
    for key in [
        PageBinding {
            material: BufferId::new(),
            ..first
        },
        PageBinding {
            glints: [TextureViewId::new(), first.glints[1]],
            ..first
        },
    ] {
        bind_page(&mut pages, 0, 1, key, || 30);
        assert_eq!(pages[0].2, 30);
        assert!(pages[0].1 == key);
    }
}

#[cfg(test)]
#[path = "hand_layers_tests.rs"]
mod tests;
