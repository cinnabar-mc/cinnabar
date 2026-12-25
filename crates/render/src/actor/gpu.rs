use bevy::prelude::{Res, Resource};

use render_model::ActorArtworkPageId;

#[path = "gpu/geometry.rs"]
mod geometry;
pub use geometry::storage_binding_bytes;
pub(crate) use geometry::{SegmentedVertexBuffer, SpanBuffer};

/// Whether sRGB actor, item, particle and block-entity artwork also allows the `Rgba8Unorm`
/// view shader packs read Java's raw gamma bytes through. Set only while a camera draws a
/// loaded pack, since the extra format changes the allocation on some backends; artwork
/// owners recreate their textures when it changes.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ArtworkRawViews(pub(crate) bool);

impl ArtworkRawViews {
    /// The current setting; absent before any shader-pack renderer installs it.
    pub(crate) fn current(raw: Option<Res<Self>>) -> Self {
        raw.as_deref().copied().unwrap_or_default()
    }

    /// The view formats artwork textures are created with.
    pub(crate) fn view_formats(self) -> &'static [bevy::render::render_resource::TextureFormat] {
        if self.0 {
            &[bevy::render::render_resource::TextureFormat::Rgba8Unorm]
        } else {
            &[]
        }
    }
}

/// Whether `texture` allows the raw view packs read: creating one raises no validation error.
#[cfg(test)]
pub(crate) fn permits_raw_view(device: &wgpu::Device, texture: &wgpu::Texture) -> bool {
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let _view = texture.create_view(&wgpu::TextureViewDescriptor {
        format: Some(wgpu::TextureFormat::Rgba8Unorm),
        ..Default::default()
    });
    bevy::tasks::block_on(scope.pop()).is_none()
}

/// Follows the main world's pack cameras during extraction, before any artwork owner prepares.
pub(crate) fn extract_artwork_raw_views(
    cameras: bevy::render::Extract<
        bevy::prelude::Query<
            (),
            bevy::prelude::With<render_scene::shaderpack::ShaderPackRendering>,
        >,
    >,
    mut raw: bevy::prelude::ResMut<ArtworkRawViews>,
) {
    let wanted = ArtworkRawViews(!cameras.is_empty());
    if *raw != wanted {
        *raw = wanted;
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) struct ActorDrawSpan {
    pub material: u32,
    /// Raster state every instance in the span draws with.
    pub raster: render_api::render_state::RenderState,
    pub page: ActorArtworkPageId,
    pub first: u32,
    pub count: u32,
    /// Exact vertex count drawn for every instance in the span.
    pub vertex_count: u32,
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn artwork_raw_view_formats_require_camera_demand() {
        assert!(ArtworkRawViews::default().view_formats().is_empty());
        let formats = ArtworkRawViews(true).view_formats();
        assert_eq!(formats, [wgpu::TextureFormat::Rgba8Unorm]);
    }

    #[test]
    fn artwork_raw_views_follow_the_last_pack_camera() {
        use bevy::{ecs::system::RunSystemOnce, prelude::*, render::MainWorld};
        use render_scene::shaderpack::ShaderPackRendering;

        let mut main = MainWorld::default();
        let first = main.spawn_empty().id();
        let second = main.spawn_empty().id();
        let mut render = World::new();
        render.insert_resource(main);
        render.init_resource::<ArtworkRawViews>();
        for (camera, enabled, expected) in [
            (first, false, false),
            (first, true, true),
            (second, true, true),
            (first, false, true),
            (second, false, false),
        ] {
            let mut main = render.resource_mut::<MainWorld>();
            if enabled {
                main.entity_mut(camera).insert(ShaderPackRendering);
            } else {
                main.entity_mut(camera).remove::<ShaderPackRendering>();
            }
            render.run_system_once(extract_artwork_raw_views).unwrap();
            assert_eq!(render.resource::<ArtworkRawViews>().0, expected);
        }
    }

    /// A segment appended within an epoch writes into the same buffer; a new epoch replaces it.
    #[test]
    fn appended_segments_reuse_the_buffer_and_new_epochs_replace_it() {
        use bevy::render::renderer::{RenderDevice, RenderQueue};
        use render_model::ActorRigVertex;
        use render_model::ActorRigVertexSegments;
        let (device, queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
        let (device, queue) = (RenderDevice::from(device), RenderQueue::new(queue));
        let first = ActorRigVertexSegments::from_vertices(vec![ActorRigVertex::default(); 64]);
        let mut mirror = super::SegmentedVertexBuffer::default();
        mirror.sync(&device, &queue, "test", &first);
        let buffer = mirror.buffer().unwrap().id();
        // The headroom holds a small registration without reallocating.
        let grown = first.with_segment(Arc::from(vec![ActorRigVertex::default(); 8]));
        mirror.sync(&device, &queue, "test", &grown);
        assert_eq!(mirror.buffer().unwrap().id(), buffer);
        let relaid = ActorRigVertexSegments::from_vertices(vec![ActorRigVertex::default(); 64]);
        mirror.sync(&device, &queue, "test", &relaid);
        assert_ne!(mirror.buffer().unwrap().id(), buffer);
    }
}
