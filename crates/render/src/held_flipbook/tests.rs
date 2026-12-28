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
    use bevy::render::renderer::{RenderDevice, RenderQueue};
    let Some(gpu) =
        crate::gpu_snapshot::Gpu::for_fixture("held_flipbook_updates_the_resident_layer")
    else {
        return;
    };
    let device = RenderDevice::from(gpu.device.clone());
    let queue = RenderQueue::new(gpu.queue.clone());
    let [width, height] = BLOCK_ITEM_SHEET_SIZE.map(u32::from);
    let texture = device.create_texture(&wgpu::TextureDescriptor {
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
    });
    let source = Arc::new(SheetAnimation {
        tracks: vec![track(1, 5, 0)],
    });
    let mut playback = Playback::new(&source);
    let initial = PagePixels::from(vec![42; BYTES * 2]);
    for (tick, expected) in [(5, 40), (9, 40), (10, 0), (20, 80), (25, 60)] {
        playback.update(
            &texture,
            1,
            &initial,
            ChunkAnimationClock::from_parts(tick, 0.0),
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
        &initial,
        ChunkAnimationClock::from_parts(10, 0.0),
        &queue,
    );
    let bytes = crate::render_test_support::read_rgba8_layer(&device, &queue, &texture, 1);
    assert_eq!(
        bytes[0], 40,
        "the new period takes effect on the resident layer"
    );
}
