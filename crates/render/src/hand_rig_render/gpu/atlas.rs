//! Upload and reuse of one first-person texture, including its animation state.
use super::*;

impl HandRigAtlas {
    /// Uploads `atlas` to a texture of its own.
    pub(super) fn upload(
        device: &RenderDevice,
        queue: &RenderQueue,
        atlas: &HandItemAtlas,
        format: TextureFormat,
        raw_views: ArtworkRawViews,
    ) -> Option<Self> {
        let size = atlas_size(atlas);
        let (texture, view) = crate::gpu_allocation::texture_with_data(
            device,
            queue,
            &TextureDescriptor {
                label: Some("first-person item atlas"),
                size: Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: size[2],
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format,
                usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                texture_binding_view_dimension: None,
                view_formats: if format.has_srgb_suffix() {
                    raw_views.view_formats()
                } else {
                    &[]
                },
            },
            TextureDataOrder::LayerMajor,
            &atlas.rgba8.joined(),
            &TextureViewDescriptor {
                label: Some("first-person item atlas layers"),
                dimension: Some(TextureViewDimension::D2Array),
                ..default()
            },
        )?;
        Some(Self {
            playback: atlas
                .animation
                .as_ref()
                .map(crate::held_flipbook::Playback::new),
            _texture: texture,
            view,
            pixels: atlas.rgba8.clone(),
            size,
            raw_views,
        })
    }

    /// Whether this texture shows `atlas` as a new upload would. Shared pixels match by storage;
    /// only different storage is compared, up to its first different byte.
    pub(super) fn holds(
        &self,
        atlas: &HandItemAtlas,
        format: TextureFormat,
        raw_views: ArtworkRawViews,
    ) -> bool {
        self.raw_views == raw_views
            && self._texture.format() == format
            && self.size == atlas_size(atlas)
            && self.playback.as_ref().map_or_else(
                || atlas.animation.is_none(),
                |old| old.matches(atlas.animation.as_ref()),
            )
            && (self.pixels.ptr_eq(&atlas.rgba8) || self.pixels.parts() == atlas.rgba8.parts())
    }
}

/// An atlas's width, height and layer count.
fn atlas_size(atlas: &HandItemAtlas) -> [u32; 3] {
    [
        u32::from(atlas.width),
        u32::from(atlas.height),
        atlas.layers,
    ]
}
