use bevy::camera::{Camera, ComputedCameraValues, RenderTargetInfo};
use serde_json::Value;

use super::*;

const WINDOW: UVec2 = UVec2::new(1280, 720);
const PORTRAIT: UVec2 = UVec2::new(1080, 1920);

type Outcome = Receiver<Result<Value, String>>;

/// A window and gameplay camera with a recording pending at [`PORTRAIT`].
fn pending(encoder: Receiver<Encoder>, since: Instant) -> (World, Outcome) {
    let mut world = World::new();
    world.spawn((
        PrimaryWindow,
        Window {
            resolution: PORTRAIT.into(),
            ..default()
        },
    ));
    world.spawn((FlyCamera::default(), Camera::default()));
    let (reply, outcome) = Reply::channel();
    world.insert_resource(PendingRecording {
        settings: serde_json::from_value(serde_json::json!({ "path": "never-written.mp4" }))
            .unwrap(),
        reply,
        encoder,
        chosen: None,
        size: PORTRAIT,
        settled: 0,
        restore_size: Some(WINDOW),
        since,
    });
    (world, outcome)
}

fn render_at(world: &mut World, size: UVec2) {
    let mut cameras = world.query::<&mut Camera>();
    cameras.single_mut(world).unwrap().computed = ComputedCameraValues {
        target_info: Some(RenderTargetInfo {
            physical_size: size,
            scale_factor: 1.0,
        }),
        ..default()
    };
}

fn settled(world: &World) -> u32 {
    world.resource::<PendingRecording>().settled
}

/// Capturing sooner would fix the encoder to the old size or record a half-laid-out frame.
#[test]
fn a_resize_counts_only_consecutive_updates_at_the_new_size() {
    let (_probe, encoder) = crossbeam_channel::bounded(1);
    let (mut world, outcome) = pending(encoder, Instant::now());
    render_at(&mut world, WINDOW);
    advance(&mut world);
    assert_eq!(settled(&world), 0);
    render_at(&mut world, PORTRAIT);
    advance(&mut world);
    advance(&mut world);
    assert_eq!(settled(&world), 2);
    render_at(&mut world, WINDOW);
    advance(&mut world);
    assert_eq!(settled(&world), 0);
    render_at(&mut world, PORTRAIT);
    for _ in 0..SETTLED_UPDATES + 2 {
        advance(&mut world);
    }
    assert_eq!(settled(&world), SETTLED_UPDATES);
    assert!(outcome.is_empty(), "the encoder is not chosen yet");
}

#[test]
fn a_window_that_never_resizes_fails_the_request_and_gets_its_size_back() {
    let (probe, encoder) = crossbeam_channel::bounded(1);
    probe.send(Encoder::Software).unwrap();
    let long_ago = Instant::now().checked_sub(TIMEOUT).unwrap();
    let (mut world, outcome) = pending(encoder, long_ago);
    render_at(&mut world, WINDOW);
    advance(&mut world);
    let error = outcome.try_recv().unwrap().unwrap_err();
    assert!(error.contains("1080x1920"), "{error}");
    assert!(!world.contains_resource::<PendingRecording>());
    assert_eq!(window_size(&mut world), Some(WINDOW));
}
