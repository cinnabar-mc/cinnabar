use std::{path::PathBuf, sync::Arc, thread, time::Duration};

use super::*;

const CONSENT: &str = "First-time setup";
const FAILED: &str = "Setup failed";

/// One window and the scenes UIKit puts in front of the player, each with its own number.
#[derive(Default)]
struct Phone {
    visible: Option<u32>,
    window: Option<u32>,
    title: String,
    prompts: usize,
    answer: Option<Sender<usize>>,
}

impl Phone {
    /// Presses the first button, which only a window in the visible scene can receive.
    fn press(&mut self) {
        assert!(self.visible.is_some() && self.window == self.visible);
        self.answer.take().expect("a question").send(0).unwrap();
    }
}

impl Display for Phone {
    type Scene = u32;

    fn visible_scene(&self) -> Option<u32> {
        self.visible
    }

    fn window_scene(&self) -> Option<u32> {
        self.window
    }

    fn attach(&mut self, scene: &u32) -> bool {
        self.window = Some(*scene);
        true
    }

    fn progress(&mut self, update: &Progress) {
        self.title.clone_from(&update.title);
        self.answer = None;
    }

    fn prompt(&mut self, prompt: &Prompt, answer: Option<Sender<usize>>) {
        self.title.clone_from(&prompt.title);
        self.prompts += 1;
        self.answer = answer;
    }
}

fn setup(scene: u32) -> (Sender<Update>, Setup<Phone>) {
    let (updates, received) = channel();
    let phone = Phone {
        visible: Some(scene),
        ..Phone::default()
    };
    (updates, Setup::new(phone, received))
}

/// Refreshes as the main thread's timer does until `done`.
fn refresh_until(setup: &mut Setup<Phone>, done: impl Fn(&Phone) -> bool) {
    assert!(
        test_time::wait_until(Duration::from_secs(10), || {
            assert_eq!(setup.refresh(), Step::Wait);
            done(&setup.display)
        }),
        "stuck at {:?}",
        setup.display.title
    );
}

/// Opens another app until UIKit drops the scene, then returns to `scene`.
fn leave_and_return(setup: &mut Setup<Phone>, scene: u32) {
    setup.display.visible = None;
    assert_eq!(setup.refresh(), Step::Wait);
    setup.display.visible = Some(scene);
    assert_eq!(setup.refresh(), Step::Wait);
}

fn progress(title: &str) -> Update {
    Update::Progress(Progress {
        title: title.into(),
        detail: String::new(),
        fraction: None,
        cancel: None,
    })
}

/// Reading the EULA in the browser can replace the scene, and the question must still be there to
/// answer. The app has no kit, so setup itself fails and asks again, now with Retry.
#[test]
fn a_replaced_scene_keeps_the_consent_and_retry_questions_answerable() {
    let dir = tempfile::tempdir().unwrap();
    let bundle = PathBuf::from("/nonexistent/Cinnabar.app");
    let layout = InstallLayout::ios(bundle.join("local"), dir.path(), bundle.join("Cinnabar"));
    let (updates, mut setup) = setup(1);
    let cancel = Arc::new(AtomicBool::new(false));
    let worker = thread::spawn(move || work(&layout, &cancel, updates));

    refresh_until(&mut setup, |phone| phone.answer.is_some());
    assert_eq!(setup.display.title, CONSENT);
    leave_and_return(&mut setup, 2);
    assert_eq!(
        (setup.display.title.as_str(), setup.display.prompts),
        (CONSENT, 1)
    );
    setup.display.press();

    refresh_until(&mut setup, |phone| phone.prompts == 2);
    assert_eq!(setup.display.title, FAILED);
    leave_and_return(&mut setup, 3);
    assert_eq!(setup.display.title, FAILED);
    setup.display.press();
    refresh_until(&mut setup, |phone| phone.prompts == 3);

    // The player never answers this one, so the worker must end when the screen does.
    drop(setup);
    worker.join().unwrap();
}

/// Reports made while the app is out of sight show up on return, and the game waits for that.
#[test]
fn a_replaced_scene_catches_up_with_compilation_before_the_game_starts() {
    let (updates, mut setup) = setup(1);
    updates.send(progress("Compiling")).unwrap();
    assert_eq!(setup.refresh(), Step::Wait);
    assert_eq!(setup.display.title, "Compiling");

    setup.display.visible = None;
    updates.send(progress("Starting")).unwrap();
    updates.send(Update::Ready).unwrap();
    drop(updates);
    for _ in 0..3 {
        assert_eq!(setup.refresh(), Step::Wait);
    }
    assert_eq!(setup.display.title, "Compiling");

    setup.display.visible = Some(2);
    assert_eq!(setup.refresh(), Step::Wait, "the last screen comes first");
    assert_eq!(setup.display.window, Some(2));
    assert_eq!(setup.display.title, "Starting");
    assert_eq!(setup.refresh(), Step::StartGame);
}

#[test]
fn a_dead_worker_ends_setup() {
    let (updates, mut setup) = setup(1);
    drop(updates);
    assert_eq!(setup.refresh(), Step::WorkerDied);
}
