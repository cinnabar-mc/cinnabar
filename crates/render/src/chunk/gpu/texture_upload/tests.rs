use super::*;

/// Both atlas views must share one uploaded allocation per physical page.
#[test]
fn atlas_views_share_each_uploaded_texture_page() {
    let (device, queue) = wgpu::Device::noop(&Default::default());
    let device = RenderDevice::from(device);
    let queue = RenderQueue::new(queue);
    let (prepared, stats) =
        build_chunk_texture_assets(&ChunkTextureAssets::default(), &device, &queue).unwrap();

    let textures = prepared
        ._textures
        .iter()
        .map(|texture| texture.id())
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(textures.len(), assets::MAX_TEXTURE_PAGES);
    let views = prepared
        .views
        .iter()
        .chain(&prepared.native_leaf_views)
        .map(|view| view.id())
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(
        views.len(),
        crate::material_shader::CHUNK_SAMPLED_TEXTURE_BINDINGS as usize
    );
    assert_ne!(*prepared.sampler, *prepared.native_leaf_sampler);

    let mut uploaded_bytes = 0;
    for ((texture, view), native_view) in prepared
        ._textures
        .iter()
        .zip(&prepared.views)
        .zip(&prepared.native_leaf_views)
    {
        assert_eq!(texture.format(), TextureFormat::Rgba8UnormSrgb);
        assert_eq!(view.texture(), &**texture);
        assert_eq!(native_view.texture(), &**texture);
        assert_ne!(view.id(), native_view.id());
        // Creating the alternate view exercises format compatibility validation.
        let _linear_view = texture.create_view(&TextureViewDescriptor {
            format: Some(TextureFormat::Rgba8Unorm),
            dimension: Some(TextureViewDimension::D2Array),
            ..Default::default()
        });
        for mip in 0..texture.mip_level_count() {
            let size = texture.size().mip_level_size(mip, texture.dimension());
            uploaded_bytes += u64::from(size.width)
                * u64::from(size.height)
                * u64::from(size.depth_or_array_layers)
                * u64::from(texture.format().block_copy_size(None).unwrap());
        }
    }
    assert_eq!(stats.queue_upload_bytes, uploaded_bytes);
}
