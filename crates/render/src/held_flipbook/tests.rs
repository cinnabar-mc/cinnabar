use super::*;
use assets::{Animation, TextureRef};
use render_model::equipment::blocks::FaceAnimation;

/// Five reordered frames with two faces sharing one timeline.
fn track(faces: u8, ticks: u32, flags: u32) -> FaceAnimation {
    let frames = [3, 2, 0, 1, 4].map(|layer| TextureRef::new(1, layer).unwrap());
    FaceAnimation {
        faces,
        animation: Animation {
            frame_start: 0,
            frame_count: frames.len() as u32,
            ticks_per_frame: ticks,
            atlas_index: 0,
            atlas_tile_variant: 0,
            replicate: 1,
            flags,
        },
        frames: frames.into(),
        tiles: frames
            .into_iter()
            .map(|frame| {
                let pixel = [20 * frame.layer() as u8, 80, 90, 255];
                (frame, pixel.repeat(SIDE * SIDE).into())
            })
            .collect(),
    }
}

#[test]
fn held_flipbook_tracks_terrain_boundaries_and_interpolates_faces_independently() {
    let source = SheetAnimation {
        tracks: vec![
            track(0b10_0001, 5, 0),
            track(0b00_0010, 3, assets::ANIMATION_FLAG_BLEND),
        ],
    };
    let draw = |tick, partial| {
        compose(
            &[42; BYTES],
            &source,
            samples(&source, ChunkAnimationClock::from_parts(tick, partial)),
        )
        .unwrap()
    };
    for (tick, expected) in [
        (0, 60),
        (4, 60),
        (5, 40),
        (10, 0),
        (15, 20),
        (20, 80),
        (24, 80),
        (25, 60),
    ] {
        let sheet = draw(tick, 0.99);
        assert_eq!(sheet[0], expected);
        assert_eq!(sheet[BYTES - 4], expected);
        assert_eq!(sheet[2 * SIDE * 4], 42);
    }
    assert_eq!(draw(1, 0.5)[SIDE * 4], 50);
    assert_eq!(draw(13, 0.5)[SIDE * 4], 70);
    assert_eq!(draw(15, 0.0)[SIDE * 4], 60);
}

#[test]
fn held_flipbook_updates_the_resident_layer_even_with_a_still_pose() {
    use bevy::render::renderer::RenderQueue;
    let Some(gpu) =
        crate::gpu_snapshot::Gpu::for_fixture("held_flipbook_updates_the_resident_layer")
    else {
        return;
    };
    let device = RenderDevice::from(gpu.device.clone());
    let queue = RenderQueue::new(gpu.queue.clone());
    let texture = sheet_texture(&device, 1);
    let source = Arc::new(SheetAnimation {
        tracks: vec![track(1, 5, 0)],
    });
    let mut playback = Playback::new(&source);
    let initial = PagePixels::from(vec![42; BYTES * 2]);
    for (tick, expected) in [(5, 40), (9, 40), (10, 0), (20, 80), (25, 60)] {
        playback.update(
            &texture,
            1,
            (&initial, BLOCK_ITEM_SHEET_SIZE),
            ChunkAnimationClock::from_parts(tick, 0.0),
            &device,
            &queue,
        );
        let bytes = crate::render_test_support::read_rgba8_layer(&device, &queue, &texture, 1);
        assert_eq!(bytes[0], expected);
        assert_eq!(bytes[SIDE * 4], 42);
    }
    assert!(!playback.matches(None));
    let replacement = Arc::new(SheetAnimation {
        tracks: vec![track(1, 10, 0)],
    });
    assert!(!playback.matches(Some(&replacement)));
    drop(source);
    playback.rebind(&replacement);
    playback.update(
        &texture,
        1,
        (&initial, BLOCK_ITEM_SHEET_SIZE),
        ChunkAnimationClock::from_parts(10, 0.0),
        &device,
        &queue,
    );
    let bytes = crate::render_test_support::read_rgba8_layer(&device, &queue, &texture, 1);
    assert_eq!(
        bytes[0], 40,
        "the new period takes effect on the resident layer"
    );
}

/// A two-layer page at the resolution admitted by the renderer.
fn sheet_texture(device: &RenderDevice, divisor: u32) -> bevy::render::render_resource::Texture {
    let [width, height] = BLOCK_ITEM_SHEET_SIZE.map(|n| u32::from(n) / divisor);
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("animated held sheet"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 2,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
        texture_binding_view_dimension: None,
        view_formats: &[],
    })
}

#[test]
fn failed_sheet_write_retries_the_same_sample() {
    let (device, queue) = wgpu::Device::noop(&Default::default());
    let device = RenderDevice::from(device);
    let texture = sheet_texture(&device, 1);
    let source = Arc::new(SheetAnimation {
        tracks: vec![track(1, 5, 0)],
    });
    let mut playback = Playback::new(&source);
    let initial = PagePixels::from(vec![42; BYTES * 2]);
    let clock = ChunkAnimationClock::from_parts(5, 0.0);
    let previous = playback.shown;
    let failure = crate::gpu_allocation::inject(|_, bytes| bytes == BYTES as u64);
    playback.update(
        &texture,
        1,
        (&initial, BLOCK_ITEM_SHEET_SIZE),
        clock,
        &device,
        &queue,
    );
    assert_eq!(playback.shown, previous);
    drop(failure);
    playback.update(
        &texture,
        1,
        (&initial, BLOCK_ITEM_SHEET_SIZE),
        clock,
        &device,
        &queue,
    );
    assert_eq!(playback.shown, samples(&source, clock));
}

#[test]
fn reduced_sheet_advances_at_the_resident_size() {
    let (device, queue) = wgpu::Device::noop(&Default::default());
    let device = RenderDevice::from(device);
    let texture = sheet_texture(&device, 2);
    let source = Arc::new(SheetAnimation {
        tracks: vec![track(1, 5, 0)],
    });
    let mut playback = Playback::new(&source);
    let initial = PagePixels::from(vec![42; BYTES * 2]);
    let clock = ChunkAnimationClock::from_parts(5, 0.0);
    let _check_size = crate::gpu_allocation::inject(|_, bytes| {
        assert_eq!(bytes, (BYTES / 4) as u64);
        false
    });
    playback.update(
        &texture,
        1,
        (&initial, BLOCK_ITEM_SHEET_SIZE),
        clock,
        &device,
        &queue,
    );
    assert_eq!(playback.shown, samples(&source, clock));
}

#[test]
fn admission_and_gpu_reduction_preserve_static_faces_and_animate_the_rest() {
    let source = SheetAnimation {
        tracks: vec![track(1, 5, 0)],
    };
    let initial = compose(
        &[42; BYTES],
        &source,
        samples(&source, ChunkAnimationClock::default()),
    )
    .unwrap();
    let [width, height] = BLOCK_ITEM_SHEET_SIZE;
    let (size, admitted) = fit_rgba_within(width, height, &initial, u32::from(width) / 2).unwrap();
    for tick in [5, 10, 25] {
        let selected = samples(&source, ChunkAnimationClock::from_parts(tick, 0.0));
        let frame = compose(&initial, &source, selected).unwrap();
        for limit in [u32::from(width) / 2, u32::from(width) / 4, 1] {
            let (extent, expected) = fit_rgba_within(width, height, &frame, limit).unwrap();
            let extent = extent.map(u32::from);
            for (pixels, dimensions) in [
                (initial.as_slice(), BLOCK_ITEM_SHEET_SIZE),
                (admitted.as_slice(), size),
            ] {
                let actual = reduced_frame(pixels, dimensions, &source, selected, extent).unwrap();
                assert_eq!(actual, expected);
            }
        }
    }
    let selected = samples(&source, ChunkAnimationClock::default());
    assert!(reduced_frame(&admitted, size, &source, selected, [2, 2]).is_none());
}
