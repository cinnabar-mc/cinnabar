//! Frame-numbered GPU feedback keeps input ahead of a two-frame queue without slowing any frame.

use super::*;

const FRAMES: usize = 96;
/// Every history has settled by then.
const WARM: usize = 48;

/// Fixed work per frame, and one frame whose acquisition the display holds for longer.
#[derive(Clone, Copy)]
struct Load {
    main: Duration,
    render: Duration,
    gpu: Duration,
    stall: Option<(usize, Duration)>,
}

struct Frame {
    sampled: Instant,
    gpu_done: Instant,
}

/// Runs `load` through the real handoff. Acquisition waits until the GPU holds one frame, as a
/// swap chain with a frame latency of two does.
fn render_frames(load: Load, feedback: bool) -> Vec<Frame> {
    let clock = FakeClock::new();
    let pacer = InputPacer::new(clock.clone(), true);
    let mut world = World::new();
    world.init_resource::<FramePacing>();
    let mut frames: Vec<Frame> = Vec::new();
    let mut rendered = clock.base;
    let mut reported = 0;
    for index in 0..FRAMES {
        let sampled = clock.now();
        pacer.update_started();
        clock.advance(load.main);
        let mut gpu_done = sampled;
        pacer.handoff(&mut world, &mut World::new(), &mut |_, _| {
            clock.advance_to(rendered);
            let start = clock.now();
            pacer.render_started(None);
            assert_eq!(pacer.rendering_frame(), index as u64 + 1);
            let settled = frames
                .iter()
                .take_while(|frame| frame.gpu_done <= start)
                .count();
            if feedback && settled > reported {
                reported = settled;
                pacer.gpu_frame_completed(settled as u64, frames[settled - 1].gpu_done, load.gpu);
            }
            pacer.surface_started();
            let mut acquired = index
                .checked_sub(2)
                .map_or(start, |frame| frames[frame].gpu_done.max(start));
            if let Some((_, held)) = load.stall.filter(|(frame, _)| *frame == index) {
                acquired += held;
            }
            rendered = acquired + load.render;
            gpu_done = frames
                .last()
                .map_or(rendered, |frame| frame.gpu_done.max(rendered))
                + load.gpu;
            let (surface, submit) = (pacer.clone(), pacer.clone());
            clock.schedule(acquired, move || surface.surface_finished());
            clock.schedule(rendered, move || {
                submit.render_work_finished();
                submit.gpu_submitted();
                submit.render_finished();
            });
        });
        frames.push(Frame { sampled, gpu_done });
    }
    frames
}

#[test]
fn gpu_bound_frames_sample_input_after_the_queue_drains() {
    let load = Load {
        main: ms(1.0),
        render: ms(1.0),
        gpu: ms(8.0),
        stall: None,
    };
    let fresh = load.main + load.render + MARGIN + load.gpu;
    for feedback in [true, false] {
        let frames = render_frames(load, feedback);
        for pair in frames[WARM..].windows(2) {
            assert_eq!(
                pair[1].gpu_done - pair[0].gpu_done,
                load.gpu,
                "the GPU never idles"
            );
            let age = pair[1].gpu_done - pair[1].sampled;
            if feedback {
                assert!(age <= fresh, "input aged {age:?}");
            } else {
                assert!(age > fresh + load.gpu, "input aged {age:?}");
            }
        }
    }
}

/// A CPU-bound client gains nothing from waiting, even right after the display held a frame or
/// with a GPU that barely keeps up.
#[test]
fn cpu_bound_frames_never_wait_for_the_gpu_model() {
    let stalled = 64;
    let stall = Some((stalled, ms(14.57)));
    for load in [
        Load {
            main: ms(2.84),
            render: ms(0.87),
            gpu: ms(0.73),
            stall,
        },
        Load {
            main: ms(3.0),
            render: ms(0.5),
            gpu: ms(2.9),
            stall,
        },
    ] {
        let frames = render_frames(load, true);
        let mut slower = Vec::new();
        for (index, pair) in frames.windows(2).enumerate() {
            if pair[1].sampled - pair[0].sampled != load.main {
                slower.push(index);
            }
        }
        assert_eq!(
            slower,
            [stalled + 1],
            "only the update blocked by the held frame is longer, GPU {:?}",
            load.gpu
        );
    }
}

/// A capped client has time to spare, so its waits still follow the GPU queue.
#[test]
fn only_an_uncapped_client_ignores_a_gpu_that_keeps_up() {
    let clock = FakeClock::new();
    let pacer = InputPacer::new(clock.clone(), true);
    let mut state = pacer.state();
    for frame in 1..=HISTORY as u64 {
        state.model.main.record(ms(3.0));
        state.model.render_work.record(ms(0.5));
        let id = state.gpu.submit(frame, clock.base);
        state.gpu.complete(id, clock.base, ms(2.9));
    }
    let queued = HISTORY as u64 + 1;
    state.gpu.submit(queued, clock.base);
    assert_eq!(state.gpu_ready(queued + 1, clock.base), None);
    state.cadence = Some(Cadence::new(FrameRate::from_hz(240).unwrap(), 0));
    assert!(state.gpu_ready(queued + 1, clock.base).is_some());
    state.cadence = None;
    state.gpu.submit(queued + 1, clock.base);
    assert!(
        state.gpu_ready(queued + 2, clock.base).is_some(),
        "a queue two frames deep is backpressure, not a spare GPU"
    );
}
