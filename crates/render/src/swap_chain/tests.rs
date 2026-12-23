use super::*;
use std::sync::{Arc, Mutex};

#[path = "tests/surface.rs"]
pub(crate) mod surface;

/// What one frame did, in order.
#[derive(Resource, Clone, Default)]
struct Log(Arc<Mutex<Vec<&'static str>>>);

impl Log {
    fn push(&self, event: &'static str) {
        self.0.lock().unwrap().push(event);
    }
}

fn start(log: ResMut<Log>) {
    log.push("start");
}

fn end(log: ResMut<Log>) {
    log.push("end");
}

fn prepare(log: ResMut<Log>) {
    log.push("prepare");
}

fn late_work(log: ResMut<Log>) {
    log.push("late work");
}

fn render(log: ResMut<Log>) {
    log.push("render");
}

/// A second pair of timers would count an acquisition twice, and one around the wrong system
/// would leave the wait in render work.
#[test]
fn one_pair_of_timers_brackets_the_acquisition() {
    let late = ["prepare", "late work", "start", "acquire", "end", "render"];
    let early = ["start", "acquire", "end", "prepare", "late work", "render"];
    for (deferred, captured, expected) in [
        (true, false, late),
        (true, true, early),
        (false, false, early),
    ] {
        let log = Log::default();
        let waits = log.clone();
        let mut app = surface::render_app(move || waits.push("acquire"));
        app.insert_resource(log.clone());
        time_acquisition(&mut app, start, end);
        app.add_systems(
            Render,
            (
                prepare.in_set(RenderSystems::PrepareBindGroups),
                late_work
                    .after(RenderSystems::Prepare)
                    .before(AcquisitionTimers::LateStart),
                render.in_set(RenderSystems::Render),
            ),
        );
        if captured {
            surface::capture_window(app.world_mut());
        }
        if !deferred {
            app.world_mut()
                .remove_resource::<DeferSwapChainAcquisition>();
        }
        app.world_mut().run_schedule(Render);
        assert_eq!(
            *log.0.lock().unwrap(),
            expected,
            "deferred {deferred}, captured {captured}"
        );
    }
}

/// The renderer's submission owner also turns deferral on, on every platform.
#[test]
fn installing_frame_submission_defers_acquisition() {
    let mut app = SubApp::new();
    crate::device_poll::install(&mut app);
    assert!(app.world().contains_resource::<DeferSwapChainAcquisition>());
}
