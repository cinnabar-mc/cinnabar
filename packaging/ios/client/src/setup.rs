//! First-run setup drawn with UIKit. It runs before the game exists, so it starts the application
//! itself; the game's event loop then joins that application from a timer callback.

use std::{
    cell::RefCell,
    io::Write,
    ptr::NonNull,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender, TryRecvError, channel},
    },
    thread,
};

use anyhow::{Context, Result};
use block2::RcBlock;
use first_run::{Button, GateHost, Progress, Prompt};
use launcher::install_layout::InstallLayout;
use objc2::{MainThreadMarker, MainThreadOnly, rc::Retained};
use objc2_foundation::{NSArray, NSDictionary, NSString, NSTimer, NSURL};
use objc2_ui_kit::{
    NSLayoutConstraint, UIAction, UIApplication, UIButton, UIButtonConfiguration, UIColor, UIFont,
    UILabel, UILayoutConstraintAxis, UIProgressView, UIStackView, UIStackViewDistribution,
    UITextView, UIUserInterfaceStyle, UIView, UIViewController, UIWindow, UIWindowScene,
};

/// How often the main thread draws what the worker reported.
const REFRESH_SECONDS: f64 = 0.05;
const MARGIN: f64 = 24.0;
const SPACING: f64 = 12.0;
/// Keeps lines readable on an iPad.
const MAX_WIDTH: f64 = 640.0;

/// What the worker asks the main thread to do.
enum Update {
    Progress(Progress),
    /// Shows a prompt, whose answering button sends its index when there is a sender.
    Prompt(Prompt, Option<Sender<usize>>),
    /// Setup succeeded; the game can start.
    Ready,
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

/// Starts the application, prepares `layout`'s carriers and then calls `start_game` on the main
/// thread, where it is free never to return.
pub(crate) fn run(layout: InstallLayout, start_game: impl FnOnce() + 'static) -> Result<()> {
    let mtm = MainThreadMarker::new().context("setup must start on the main thread")?;
    let cancel = Arc::new(AtomicBool::new(false));
    let (updates, received) = channel();
    let worker_cancel = Arc::clone(&cancel);
    thread::Builder::new()
        .name("first-run-setup".into())
        .spawn(move || {
            let mut host = Host(updates);
            if first_run::prepare_with_host(&layout, &worker_cancel, &mut host) {
                let _ = host.0.send(Update::Ready);
            }
        })
        .context("start the setup thread")?;
    let setup = RefCell::new(Setup {
        updates: received,
        cancel,
        screen: None,
        ready: false,
    });
    let start_game = RefCell::new(Some(start_game));
    // A timer fires from the run loop itself. A main-queue block would keep the queue from
    // draining for as long as the game runs inside it.
    every(REFRESH_SECONDS, move |timer| {
        if !setup.borrow_mut().refresh(mtm) {
            return;
        }
        timer.invalidate();
        UIApplication::sharedApplication(mtm).setIdleTimerDisabled(false);
        if let Some(screen) = setup.borrow_mut().screen.take() {
            hide_once_covered(screen.window);
        }
        if let Some(start) = start_game.borrow_mut().take() {
            start();
        }
    });
    UIApplication::main(None, None, mtm)
}

/// Calls `tick` on the main run loop every `seconds` until it invalidates the timer.
fn every(seconds: f64, tick: impl Fn(&NSTimer) + 'static) {
    let block = RcBlock::new(move |timer: NonNull<NSTimer>| {
        // SAFETY: the run loop passes the live timer that is firing.
        tick(unsafe { timer.as_ref() });
    });
    // SAFETY: the block is scheduled on the main run loop and only ever runs there.
    unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(seconds, true, &block) };
}

/// Keeps setup's last screen up until the game's own window takes over.
fn hide_once_covered(window: Retained<UIWindow>) {
    every(REFRESH_SECONDS, move |timer| {
        if !window.isKeyWindow() {
            window.setHidden(true);
            window.setWindowScene(None);
            timer.invalidate();
        }
    });
}

/// The main thread's side of setup.
struct Setup {
    updates: Receiver<Update>,
    cancel: Arc<AtomicBool>,
    /// Built once UIKit has connected the scene.
    screen: Option<Screen>,
    ready: bool,
}

impl Setup {
    /// Draws the newest report; true once the finished screen has been drawn.
    fn refresh(&mut self, mtm: MainThreadMarker) -> bool {
        if self.ready {
            return true;
        }
        if self.screen.is_none() {
            // Setup runs for minutes without a touch, and a locked phone suspends it.
            UIApplication::sharedApplication(mtm).setIdleTimerDisabled(true);
            self.screen = Screen::new(mtm);
        }
        let Some(screen) = &mut self.screen else {
            return false;
        };
        loop {
            match self.updates.try_recv() {
                Ok(Update::Progress(update)) => screen.progress(&update, &self.cancel, mtm),
                Ok(Update::Prompt(prompt, answer)) => screen.prompt(&prompt, answer, mtm),
                Ok(Update::Ready) => self.ready = true,
                Err(TryRecvError::Empty) => return false,
                // The worker's panic is already logged, and the next launch resumes setup.
                Err(TryRecvError::Disconnected) if !self.ready => stopped(),
                Err(TryRecvError::Disconnected) => return false,
            }
        }
    }
}

/// Ends the app after setup's thread died, since nothing is left to answer the screen.
fn stopped() -> ! {
    let _ = writeln!(
        diagnostics::console::stderr(),
        "{} setup stopped unexpectedly",
        launcher::PRODUCT_NAME
    );
    diagnostics::console::flush_before_exit();
    std::process::exit(1);
}

/// One column: heading, text, progress bar and a row of buttons.
struct Screen {
    window: Retained<UIWindow>,
    title: Retained<UILabel>,
    body: Retained<UITextView>,
    bar: Retained<UIProgressView>,
    buttons: Retained<UIStackView>,
    /// The progress screen's cancel button label, while that button is up.
    cancel_label: Option<String>,
}

impl Screen {
    /// Fills the app's scene, or returns `None` until UIKit has connected it.
    fn new(mtm: MainThreadMarker) -> Option<Self> {
        let scene = UIApplication::sharedApplication(mtm)
            .connectedScenes()
            .anyObject()?;
        let scene = scene.downcast_ref::<UIWindowScene>()?;
        let window = UIWindow::initWithWindowScene(UIWindow::alloc(mtm), scene);
        window.setOverrideUserInterfaceStyle(UIUserInterfaceStyle::Dark);
        let controller = UIViewController::new(mtm);
        let root = controller.view()?;
        root.setBackgroundColor(Some(&UIColor::colorWithWhite_alpha(0.1, 1.0)));

        let title = UILabel::new(mtm);
        let body = UITextView::new(mtm);
        // SAFETY: UIKit accepts any font and color, and both outlive the call.
        unsafe {
            title.setFont(Some(&UIFont::boldSystemFontOfSize(26.0)));
            title.setTextColor(Some(&UIColor::whiteColor()));
        }
        body.setFont(Some(&UIFont::systemFontOfSize(17.0)));
        body.setTextColor(Some(&UIColor::lightGrayColor()));
        body.setBackgroundColor(None);
        body.setEditable(false);
        body.setSelectable(false);
        let bar = UIProgressView::new(mtm);
        let buttons = UIStackView::new(mtm);
        buttons.setSpacing(SPACING);
        buttons.setDistribution(UIStackViewDistribution::FillEqually);

        let column = UIStackView::new(mtm);
        column.setAxis(UILayoutConstraintAxis::Vertical);
        column.setSpacing(SPACING);
        column.addArrangedSubview(&title);
        column.addArrangedSubview(&body);
        column.addArrangedSubview(&bar);
        column.addArrangedSubview(&buttons);
        column.setTranslatesAutoresizingMaskIntoConstraints(false);
        root.addSubview(&column);
        let safe = root.safeAreaLayoutGuide();
        let fill = column
            .widthAnchor()
            .constraintEqualToAnchor_constant(&safe.widthAnchor(), -2.0 * MARGIN);
        // Yields to the maximum width.
        fill.setPriority(999.0);
        NSLayoutConstraint::activateConstraints(
            &NSArray::from_retained_slice(&[
                column
                    .topAnchor()
                    .constraintEqualToAnchor_constant(&safe.topAnchor(), MARGIN),
                column
                    .bottomAnchor()
                    .constraintEqualToAnchor_constant(&safe.bottomAnchor(), -MARGIN),
                column
                    .centerXAnchor()
                    .constraintEqualToAnchor(&safe.centerXAnchor()),
                column
                    .widthAnchor()
                    .constraintLessThanOrEqualToConstant(MAX_WIDTH),
                fill,
            ]),
            mtm,
        );
        window.setRootViewController(Some(&controller));
        window.makeKeyAndVisible();
        Some(Self {
            window,
            title,
            body,
            bar,
            buttons,
            cancel_label: None,
        })
    }

    fn progress(&mut self, update: &Progress, cancel: &Arc<AtomicBool>, mtm: MainThreadMarker) {
        self.text(&update.title, &update.detail);
        self.bar.setHidden(update.fraction.is_none());
        if let Some(fraction) = update.fraction {
            self.bar.setProgress(fraction);
        }
        // Reports arrive many times a second; rebuilding the button would drop a press.
        if self.cancel_label == update.cancel {
            return;
        }
        self.clear_buttons();
        if let Some(label) = &update.cancel {
            let cancel = Arc::clone(cancel);
            self.add_button(label, false, mtm, move |button| {
                cancel.store(true, Ordering::Relaxed);
                // Carriers already compiling finish before setup stops.
                button.setEnabled(false);
            });
        }
        self.cancel_label.clone_from(&update.cancel);
    }

    fn prompt(&mut self, prompt: &Prompt, answer: Option<Sender<usize>>, mtm: MainThreadMarker) {
        self.text(&prompt.title, &prompt.body);
        self.bar.setHidden(true);
        self.clear_buttons();
        for (index, button) in prompt.buttons.iter().enumerate() {
            match button {
                // iOS apps do not close themselves.
                Button { quit: true, .. } => {}
                Button {
                    open: Some(url), ..
                } => {
                    let url = url.clone();
                    self.add_button(&button.label, false, mtm, move |_| open(&url, mtm));
                }
                _ => {
                    let answer = answer.clone();
                    self.add_button(&button.label, index == 0, mtm, move |button| {
                        button.setEnabled(false);
                        if let Some(answer) = &answer {
                            let _ = answer.send(index);
                        }
                    });
                }
            }
        }
    }

    /// `body` holds paragraphs split on newlines, some of them empty.
    fn text(&self, title: &str, body: &str) {
        self.title.setText(Some(&NSString::from_str(title)));
        let paragraphs: Vec<_> = body.lines().filter(|line| !line.is_empty()).collect();
        self.body
            .setText(Some(&NSString::from_str(&paragraphs.join("\n\n"))));
    }

    fn clear_buttons(&mut self) {
        self.cancel_label = None;
        for button in &self.buttons.arrangedSubviews() {
            button.removeFromSuperview();
        }
    }

    /// Appends a button that hands itself to `press`.
    fn add_button(
        &self,
        label: &str,
        primary: bool,
        mtm: MainThreadMarker,
        press: impl Fn(&UIButton) + 'static,
    ) {
        let style = if primary {
            UIButtonConfiguration::filledButtonConfiguration(mtm)
        } else {
            UIButtonConfiguration::grayButtonConfiguration(mtm)
        };
        style.setTitle(Some(&NSString::from_str(label)));
        let handler = RcBlock::new(move |action: NonNull<UIAction>| {
            // SAFETY: UIKit passes the live action, whose sender is the button it was added to.
            let sender = unsafe { action.as_ref() }.sender();
            if let Some(button) = sender
                .as_deref()
                .and_then(|sender| sender.downcast_ref::<UIButton>())
            {
                press(button);
            }
        });
        // SAFETY: the block pointer is valid here and UIKit copies the block.
        let action = unsafe { UIAction::actionWithHandler(RcBlock::as_ptr(&handler), mtm) };
        let button = UIButton::buttonWithConfiguration_primaryAction(&style, Some(&action));
        let view: &UIView = &button;
        self.buttons.addArrangedSubview(view);
    }
}

/// Opens `url` in the browser, leaving setup where it is.
fn open(url: &str, mtm: MainThreadMarker) {
    let Some(target) = NSURL::URLWithString(&NSString::from_str(url)) else {
        return;
    };
    // SAFETY: the options dictionary is empty, and no completion is needed.
    unsafe {
        UIApplication::sharedApplication(mtm).openURL_options_completionHandler(
            &target,
            &NSDictionary::new(),
            None,
        );
    }
}
