//! First-run setup's conversation between its worker thread and the screen, apart from UIKit.

use std::sync::{
    atomic::AtomicBool,
    mpsc::{Receiver, Sender, TryRecvError, channel},
};

use first_run::{GateHost, Progress, Prompt};
use launcher::install_layout::InstallLayout;

/// What the worker asks the main thread to do.
pub(crate) enum Update {
    Progress(Progress),
    /// Shows a prompt, whose answering button sends its index when there is a sender.
    Prompt(Prompt, Option<Sender<usize>>),
    /// Setup succeeded; the game can start.
    Ready,
}

/// Prepares `layout` on the calling worker thread, showing everything through `updates`.
pub(crate) fn work(layout: &InstallLayout, cancel: &AtomicBool, updates: Sender<Update>) {
    let mut host = Host(updates);
    if first_run::prepare_with_host(layout, cancel, &mut host) {
        let _ = host.0.send(Update::Ready);
    }
}

/// The worker's side of the screen.
struct Host(Sender<Update>);

impl GateHost for Host {
    fn progress(&mut self, update: &Progress) {
        let _ = self.0.send(Update::Progress(update.clone()));
    }

    fn show(&mut self, prompt: &Prompt) {
        let _ = self.0.send(Update::Prompt(prompt.clone(), None));
    }

    fn choose(&mut self, prompt: &Prompt) -> Option<usize> {
        let (answer, chosen) = channel();
        self.0
            .send(Update::Prompt(prompt.clone(), Some(answer)))
            .ok()?;
        chosen.recv().ok()
    }
}

/// The window setup draws in. It keeps what it shows, answers included, when it changes scene.
pub(crate) trait Display {
    type Scene: PartialEq;

    /// The scene in front of the player, if any. In the background, as after opening a link, UIKit
    /// can disconnect the app's scene and connect another when the player returns.
    fn visible_scene(&self) -> Option<Self::Scene>;
    /// The scene the window is in, once it has one.
    fn window_scene(&self) -> Option<Self::Scene>;
    /// Moves the window into `scene`, creating it the first time; false when UIKit made none.
    fn attach(&mut self, scene: &Self::Scene) -> bool;
    fn progress(&mut self, update: &Progress);
    fn prompt(&mut self, prompt: &Prompt, answer: Option<Sender<usize>>);
}

/// What the main thread does after a refresh.
#[derive(Debug, Eq, PartialEq)]
pub(crate) enum Step {
    Wait,
    /// Setup is done and its last screen has been drawn.
    StartGame,
    /// The worker ended without finishing, so nothing is left to answer the screen.
    WorkerDied,
}

/// The main thread's side of setup.
pub(crate) struct Setup<D> {
    pub(crate) display: D,
    updates: Receiver<Update>,
    ready: bool,
}

impl<D: Display> Setup<D> {
    pub(crate) fn new(display: D, updates: Receiver<Update>) -> Self {
        Self {
            display,
            updates,
            ready: false,
        }
    }

    /// Keeps the window in front of the player and draws the newest reports. Out of sight nothing
    /// is drawn and the game doesn't start.
    pub(crate) fn refresh(&mut self) -> Step {
        let Some(scene) = self.display.visible_scene() else {
            return Step::Wait;
        };
        if self.display.window_scene().as_ref() != Some(&scene) && !self.display.attach(&scene) {
            return Step::Wait;
        }
        if self.ready {
            return Step::StartGame;
        }
        loop {
            match self.updates.try_recv() {
                Ok(Update::Progress(update)) => self.display.progress(&update),
                Ok(Update::Prompt(prompt, answer)) => self.display.prompt(&prompt, answer),
                Ok(Update::Ready) => self.ready = true,
                Err(TryRecvError::Disconnected) if !self.ready => return Step::WorkerDied,
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => return Step::Wait,
            }
        }
    }
}

#[cfg(test)]
mod tests;
