//! Render stalls must neither restart the pacing model nor hold a CPU-bound client's input.

use super::*;
use bevy::{
    ecs::system::RunSystemOnce,
    render::renderer::{FrameTailOnRenderThread, RenderFrameTail},
};

/// One frame's render-thread time: until the render world returns, then in the frame tail.
#[derive(Clone, Copy)]
struct Rendered {
    world: Duration,
    tail: Duration,
}

/// Lets the render thread leave one frame before it starts the next.
const HANDOVER: Duration = Duration::from_micros(1);

/// Runs `frames` through the real handoff and render-end marker on an uncapped Immediate window
/// whose GPU keeps up. Returns how long each handoff then held the next input sample, and the
/// pacer.
fn run_stalls(main: Duration, frames: &[Rendered]) -> (Vec<Duration>, InputPacer) {
    let clock = FakeClock::new();
    let pacer = InputPacer::new(clock.clone(), true);
    let mut main_world = World::new();
    main_world.init_resource::<FramePacing>();
    let tail = RenderFrameTail::default();
    let mut render_world = World::new();
    render_world.insert_resource(pacer.clone());
    render_world.insert_resource(tail.clone());
    render_world.insert_resource(FrameTailOnRenderThread);
    let render_world = Arc::new(Mutex::new(render_world));
    let (mut returned, mut idle) = (clock.base, clock.base);
    let mut waits = Vec::new();
    for frame in frames {
        pacer.update_started();
        clock.advance(main);
        let mut handed = clock.now();
        pacer.handoff(&mut main_world, &mut World::new(), &mut |_, _| {
            clock.advance_to(returned);
            handed = clock.now();
            let start = handed.max(idle) + HANDOVER;
            returned = start + frame.world;
            idle = returned + frame.tail;
            let started = pacer.clone();
            clock.schedule(start, move || {
                started.render_started(None);
                let previous = started.rendering_frame() - 1;
                started.gpu_frame_completed(previous, start, ms(0.5));
            });
            let world = render_world.clone();
            clock.schedule(returned, move || {
                let mut world = world.lock().unwrap();
                world.run_system_once(mark_render_end).unwrap();
            });
            let (tail, submitted) = (tail.clone(), pacer.clone());
            clock.schedule(idle, move || {
                submitted.gpu_submitted();
                tail.run();
            });
        });
        waits.push(clock.now() - handed);
    }
    (waits, pacer)
}

/// Two slow frames in a row are an ordinary compositor or driver hiccup, so the frames after them
/// keep sampling input late.
#[test]
fn a_two_frame_render_spike_keeps_pacing() {
    let frames: Vec<_> = (0..64)
        .map(|frame| Rendered {
            world: ms(if (40..42).contains(&frame) { 30.0 } else { 7.7 }),
            tail: ms(0.1),
        })
        .collect();
    let (waits, pacer) = run_stalls(ms(1.66), &frames);
    let settled = &waits[MIN_SAMPLES + 1..];
    assert!(settled[0] > MARGIN, "{settled:?}");
    assert!(
        settled.iter().all(|wait| *wait == settled[0]),
        "{settled:?}"
    );
    assert_eq!(pacer.state().model.render.len, HISTORY);
}

/// `Present` and the device poll run in the tail, beside the next extraction. With the GPU
/// measured, their stalls say nothing about when the next frame is needed. These come in bursts of
/// four, and the render thread still averages less than the main thread.
#[test]
fn tail_stalls_never_hold_a_cpu_bound_clients_input() {
    let frames: Vec<_> = (0..96)
        .map(|frame| Rendered {
            world: ms(1.0),
            tail: ms(if frame % 8 < 4 { 0.5 } else { 3.4 }),
        })
        .collect();
    let (waits, _) = run_stalls(ms(3.0), &frames);
    assert_eq!(waits, [Duration::ZERO; 96]);
}

/// Without a GPU model the tail's waits are the only backpressure pacing sees.
#[test]
fn only_a_live_gpu_model_leaves_out_the_tail() {
    let pacer = InputPacer::new(FakeClock::new(), true);
    assert!(!pacer.models_gpu(), "nothing measured");
    pacer.gpu_submitted();
    pacer.gpu_frame_completed(0, pacer.clock.now(), ms(1.0));
    assert!(pacer.models_gpu());
    pacer.prepare_wait(
        &mut pacer.state(),
        FramePacing {
            display_sync: true,
            ..Default::default()
        },
    );
    assert!(!pacer.models_gpu(), "the display paces frames");
}

/// A lasting slowdown still replaces the history, soon enough to matter.
#[test]
fn a_sustained_slowdown_replaces_the_history() {
    let mut history = History::default();
    for _ in 0..HISTORY {
        history.record(ms(2.0));
    }
    for _ in 0..MIN_SAMPLES {
        history.record(ms(9.0));
    }
    assert_eq!(history.quantile(MEDIAN), Some(ms(9.0)));
}

/// A pacer whose settled medians are 1 ms of main and render work and 4 ms of GPU work, with the
/// last frame still queued. The next handoff predicts that queue empties after 5 ms.
fn queued_gpu(clock: &Arc<FakeClock>) -> (InputPacer, u64) {
    let pacer = InputPacer::new(clock.clone(), true);
    let queued = HISTORY as u64 + 1;
    let mut state = pacer.state();
    for frame in 1..queued {
        state.model.main.record(ms(1.0));
        state.model.render.record(ms(1.0));
        state.model.render_work.record(ms(1.0));
        let id = state.gpu.submit(frame, clock.base);
        state.gpu.complete(id, clock.base, ms(4.0));
    }
    state.handed = queued;
    state.rendering = queued;
    state.gpu.submit(queued, clock.base);
    drop(state);
    (pacer, queued)
}

/// The GPU can run ahead of its prediction, and holding input past that only starves it.
#[test]
fn a_gpu_completion_releases_input_before_the_predicted_drain() {
    // The queued frame ends 2.5 ms early, or the handed frame itself completes.
    for (submits_handed, completes_at, released) in
        [(false, ms(2.0), ms(2.5)), (true, ms(3.0), ms(3.0))]
    {
        let clock = FakeClock::new();
        let (pacer, queued) = queued_gpu(&clock);
        let mut main = World::new();
        main.init_resource::<FramePacing>();
        pacer.handoff(&mut main, &mut World::new(), &mut |_, _| {
            pacer.render_started(None);
            let feedback = pacer.clone();
            let base = clock.base;
            clock.schedule(base + completes_at, move || {
                let frame = queued + u64::from(submits_handed);
                if submits_handed {
                    feedback.gpu_submitted();
                }
                feedback.gpu_frame_completed(frame, base + ms(1.5), ms(4.0));
            });
        });
        assert_eq!(
            clock.now() - clock.base,
            released,
            "handed frame completed: {submits_handed}"
        );
    }
}
