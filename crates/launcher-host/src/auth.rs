use std::{
    io::Read,
    path::Path,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use crossbeam_channel::{Receiver, Sender, TryRecvError, bounded};
use serde::Deserialize;
use url::Url;

use crate::{
    lifecycle::{children::Spawned, core_output::CoreRole},
    web_sign_in::{self, SignInWindow},
};

const MAX_LINE_BYTES: usize = 4096;
pub(crate) const EVENT_CAPACITY: usize = 8;
const AUTH_SUCCESS_EXIT_GRACE: Duration = Duration::from_millis(500);

use launcher::{menu::auth::AuthState, ownership::Check};

#[cfg(test)]
mod signup_tests;

/// One `-auth-events` line from the core, for sign-in and ownership helpers alike.
#[derive(Debug, Deserialize)]
#[serde(tag = "event", deny_unknown_fields)]
pub(crate) enum WireEvent {
    #[serde(rename = "checking_cache")]
    CheckingCache { v: u8 },
    #[serde(rename = "device_code")]
    DeviceCode {
        v: u8,
        verification_uri: String,
        user_code: String,
    },
    #[serde(rename = "web_sign_in")]
    WebSignIn {
        v: u8,
        authorize_url: String,
        redirect_uri: String,
    },
    #[serde(rename = "xbox_signup")]
    XboxSignup { v: u8, signup_url: String },
    #[serde(rename = "authenticated")]
    Authenticated { v: u8, method: AuthMethod },
    #[serde(rename = "error")]
    Error {
        v: u8,
        stage: ErrorStage,
        message: String,
    },
    #[serde(rename = "ownership")]
    Ownership {
        v: u8,
        result: Check,
        reason: String,
        #[serde(default)]
        account: String,
    },
}

impl WireEvent {
    pub(crate) const fn version(&self) -> u8 {
        match self {
            Self::CheckingCache { v }
            | Self::DeviceCode { v, .. }
            | Self::WebSignIn { v, .. }
            | Self::XboxSignup { v, .. }
            | Self::Authenticated { v, .. }
            | Self::Error { v, .. }
            | Self::Ownership { v, .. } => *v,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AuthMethod {
    Cached,
    DeviceCode,
    Web,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ErrorStage {
    Configuration,
    Cache,
    DeviceCode,
    WebSignIn,
    XboxSignup,
    Cancelled,
}

#[derive(Debug)]
pub(crate) enum ReaderMessage {
    Line(Vec<u8>),
    Invalid(&'static str),
    End,
}

#[derive(Default)]
struct LineDecoder {
    pending: Vec<u8>,
    discarding: bool,
}

impl LineDecoder {
    fn push(&mut self, bytes: &[u8], sender: &Sender<ReaderMessage>) -> bool {
        for &byte in bytes {
            if self.discarding {
                if byte == b'\n' {
                    self.discarding = false;
                }
                continue;
            }
            if byte == b'\n' {
                if self.pending.last() == Some(&b'\r') {
                    self.pending.pop();
                }
                let line = std::mem::take(&mut self.pending);
                if sender.try_send(ReaderMessage::Line(line)).is_err() {
                    return false;
                }
            } else if self.pending.len() == MAX_LINE_BYTES {
                self.pending.clear();
                self.discarding = true;
                if sender
                    .try_send(ReaderMessage::Invalid(
                        "authentication event exceeds 4096 bytes",
                    ))
                    .is_err()
                {
                    return false;
                }
            } else {
                self.pending.push(byte);
            }
        }
        true
    }

    fn finish(&mut self, sender: &Sender<ReaderMessage>) {
        if !self.discarding && !self.pending.is_empty() {
            let _ = sender.try_send(ReaderMessage::Invalid(
                "authentication event stream ended mid-line",
            ));
        }
        let _ = sender.try_send(ReaderMessage::End);
    }
}

#[derive(Debug)]
pub struct AuthSupervisor {
    child: Option<Spawned>,
    receiver: Receiver<ReaderMessage>,
    reader: Option<JoinHandle<()>>,
    state: AuthState,
    terminal: bool,
    checking_seen: bool,
    reaped: Arc<AtomicBool>,
    stream_ended: bool,
    child_exited: bool,
    cancel_requested: bool,
    success_exit_deadline: Option<Instant>,
    success_cleanup_forced: bool,
    window: Option<SignInWindow>,
}

impl AuthSupervisor {
    /// Starts the sign-in helper. `interactive` marks a sign-in the player asked for, which may
    /// open a window; a background check never does and falls back to a device code.
    pub fn spawn(executable: &Path, cache: &Path, interactive: bool) -> Result<Self> {
        let mut command = Command::new(executable);
        command.arg("-auth-events").arg("-auth-cache").arg(cache);
        let role = if interactive && web_sign_in::available() {
            command.arg("-web-sign-in");
            CoreRole::WebSignIn
        } else {
            CoreRole::SignIn
        };
        let child = crate::lifecycle::core_output::spawn(&mut command, role)
            .with_context(|| format!("start sign-in helper {}", executable.display()))?;
        Self::from_child(child)
    }

    pub(super) fn from_child(child: impl Into<Spawned>) -> Result<Self> {
        let child = child.into();
        let stdout = child
            .take_stdout()
            .context("sign-in helper stdout was not piped")?;
        let (sender, receiver) = bounded(EVENT_CAPACITY);
        let reader = thread::spawn(move || read_events(stdout, sender));
        Ok(Self {
            child: Some(child),
            receiver,
            reader: Some(reader),
            state: AuthState::Checking,
            terminal: false,
            checking_seen: false,
            reaped: Arc::new(AtomicBool::new(false)),
            stream_ended: false,
            child_exited: false,
            cancel_requested: false,
            success_exit_deadline: None,
            success_cleanup_forced: false,
            window: None,
        })
    }

    pub fn state(&self) -> &AuthState {
        &self.state
    }

    pub fn poll(&mut self) {
        for _ in 0..EVENT_CAPACITY {
            match self.receiver.try_recv() {
                Ok(ReaderMessage::Line(line)) if !self.cancel_requested => self.apply_line(&line),
                Ok(ReaderMessage::Invalid(message)) if !self.cancel_requested => self.fail(message),
                Ok(ReaderMessage::Line(_) | ReaderMessage::Invalid(_)) => {}
                Ok(ReaderMessage::End) => {
                    self.stream_ended = true;
                    if !self.terminal {
                        self.fail("Sign-in helper stopped before authentication completed.");
                    }
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.stream_ended = true;
                    break;
                }
            }
        }
        if matches!(self.state, AuthState::Failed(_)) {
            self.request_cancel();
        }
        let Some(child) = self.child.as_ref() else {
            return;
        };
        let inspection_failed = match child.try_wait() {
            Ok(Some(_)) => {
                self.child_exited = true;
                false
            }
            Ok(None) => false,
            Err(_) => {
                if !self.cancel_requested {
                    self.fail("Could not inspect the sign-in helper.");
                }
                true
            }
        };
        if inspection_failed {
            self.request_cancel();
            self.handoff_reap();
            return;
        }
        if self.stream_ended && !self.terminal {
            self.fail("Sign-in helper stopped before authentication completed.");
            self.request_cancel();
        }
        if matches!(self.state, AuthState::Authenticated)
            && self
                .success_exit_deadline
                .is_some_and(|deadline| Instant::now() >= deadline)
            && !self.success_cleanup_forced
            && !self.cleanup_handed_off()
        {
            self.success_cleanup_forced = true;
            self.request_cancel();
        }
        if self.child_exited && (self.stream_ended || self.success_cleanup_forced) {
            self.handoff_reap();
        }
    }

    fn apply_line(&mut self, line: &[u8]) {
        let was_authenticated = matches!(self.state, AuthState::Authenticated);
        let page = apply_event(
            &mut self.state,
            &mut self.terminal,
            &mut self.checking_seen,
            line,
        );
        // Any later event ends the window: the helper has its answer or gave up.
        self.window = None;
        if let Some(page) = page {
            match self.child.as_ref().and_then(Spawned::take_stdin) {
                Some(stdin) => self.window = Some(web_sign_in::open(page, stdin)),
                None => self.fail("Sign-in helper returned events out of order."),
            }
        }
        if !was_authenticated && matches!(self.state, AuthState::Authenticated) {
            self.success_exit_deadline = Some(
                Instant::now()
                    .checked_add(AUTH_SUCCESS_EXIT_GRACE)
                    .expect("the bounded authentication cleanup grace fits in Instant"),
            );
        }
    }

    fn fail(&mut self, message: &str) {
        fail_state(&mut self.state, &mut self.terminal, message);
    }

    pub fn request_cancel(&mut self) {
        self.cancel_requested = true;
        self.window = None;
        if !self.terminal {
            self.state = AuthState::SignedOut;
            self.terminal = true;
        }
        if let Some(child) = self.child.as_ref() {
            child.kill();
        }
    }

    /// Explicit cancellation dismisses an error after preserving it during helper cleanup.
    pub fn cancel_prompt(&mut self) {
        self.request_cancel();
        if matches!(self.state, AuthState::Failed(_)) {
            self.state = AuthState::SignedOut;
        }
    }

    pub fn cleanup_handed_off(&self) -> bool {
        self.child.is_none() && self.reader.is_none()
    }

    pub fn cleanup_complete(&self) -> bool {
        self.reaped.load(Ordering::Acquire)
    }

    fn handoff_reap(&mut self) {
        let Some(child) = self.child.take() else {
            return;
        };
        let reader = self.reader.take();
        let reaped = Arc::clone(&self.reaped);
        thread::spawn(move || {
            let _ = child.wait();
            if let Some(reader) = reader {
                let _ = reader.join();
            }
            reaped.store(true, Ordering::Release);
        });
    }
}

/// Applies one helper event; returns the page of a web sign-in for the caller to show.
fn apply_event(
    state: &mut AuthState,
    terminal: &mut bool,
    checking_seen: &mut bool,
    line: &[u8],
) -> Option<web_sign_in::Page> {
    if *terminal {
        fail_state(
            state,
            terminal,
            "Sign-in helper sent an event after completion.",
        );
        return None;
    }
    let Ok(event) = serde_json::from_slice::<WireEvent>(line) else {
        fail_state(state, terminal, "Sign-in helper returned malformed data.");
        return None;
    };
    if event.version() != 1 {
        fail_state(
            state,
            terminal,
            "Sign-in helper returned an unsupported event version.",
        );
        return None;
    }
    match event {
        WireEvent::CheckingCache { .. } if *state == AuthState::Checking && !*checking_seen => {
            *checking_seen = true;
        }
        WireEvent::WebSignIn {
            authorize_url,
            redirect_uri,
            ..
        } if *state == AuthState::Checking && *checking_seen => {
            let page = web_sign_in::Page::new(authorize_url, redirect_uri);
            if page.is_none() {
                fail_state(
                    state,
                    terminal,
                    "Sign-in helper returned an unsafe sign-in page.",
                );
            }
            return page;
        }
        WireEvent::DeviceCode {
            verification_uri,
            user_code,
            ..
        } if *state == AuthState::Checking && *checking_seen => {
            if !valid_https_uri(&verification_uri) || !valid_code(&user_code) {
                fail_state(
                    state,
                    terminal,
                    "Sign-in helper returned an unsafe sign-in prompt.",
                );
            } else {
                *state = AuthState::AwaitingCode {
                    uri: verification_uri,
                    code: user_code,
                };
            }
        }
        WireEvent::XboxSignup { signup_url, .. }
            if *checking_seen
                && matches!(state, AuthState::Checking | AuthState::AwaitingCode { .. }) =>
        {
            if valid_https_uri(&signup_url) {
                *state = AuthState::AwaitingXboxSignup { uri: signup_url };
            } else {
                fail_state(
                    state,
                    terminal,
                    "Sign-in helper returned an unsafe Xbox signup link.",
                );
            }
        }
        WireEvent::Authenticated { method, .. }
            if (*checking_seen
                && *state == AuthState::Checking
                && matches!(method, AuthMethod::Cached | AuthMethod::Web))
                || (matches!(state, AuthState::AwaitingCode { .. })
                    && matches!(method, AuthMethod::DeviceCode))
                || (*checking_seen && matches!(state, AuthState::AwaitingXboxSignup { .. })) =>
        {
            *state = AuthState::Authenticated;
            *terminal = true;
        }
        WireEvent::Error { stage, message, .. } => {
            let message = match stage {
                ErrorStage::Cancelled => "Sign-in was cancelled.".to_owned(),
                ErrorStage::Configuration
                | ErrorStage::Cache
                | ErrorStage::DeviceCode
                | ErrorStage::WebSignIn
                | ErrorStage::XboxSignup => safe_message(&message),
            };
            fail_state(state, terminal, &message);
        }
        _ => fail_state(
            state,
            terminal,
            "Sign-in helper returned events out of order.",
        ),
    }
    None
}

fn fail_state(state: &mut AuthState, terminal: &mut bool, message: &str) {
    *state = AuthState::Failed(safe_message(message));
    *terminal = true;
}

impl Drop for AuthSupervisor {
    fn drop(&mut self) {
        self.request_cancel();
        self.handoff_reap();
    }
}

pub(crate) fn read_events(mut reader: impl Read, sender: Sender<ReaderMessage>) {
    let mut decoder = LineDecoder::default();
    let mut chunk = [0u8; 512];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) if decoder.push(&chunk[..count], &sender) => {}
            Ok(_) | Err(_) => break,
        }
    }
    decoder.finish(&sender);
}

pub(crate) fn valid_https_uri(value: &str) -> bool {
    Url::parse(value).is_ok_and(|uri| {
        uri.scheme() == "https"
            && uri.host_str().is_some()
            && uri.username().is_empty()
            && uri.password().is_none()
    })
}

pub(crate) fn valid_code(value: &str) -> bool {
    !value.is_empty() && value.len() <= 64 && value.bytes().all(|byte| byte.is_ascii_graphic())
}

fn safe_message(value: &str) -> String {
    let printable: String = value
        .chars()
        .filter(|character| !character.is_control())
        .take(160)
        .collect();
    if printable.is_empty() {
        "Microsoft sign-in failed. Try again.".to_owned()
    } else {
        printable
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        process::Stdio,
        time::{Duration, Instant},
    };

    use super::test_support::{event_child, event_child_holding};
    use {super::*, launcher::menu::auth::AuthState};

    fn channel() -> (Sender<ReaderMessage>, Receiver<ReaderMessage>) {
        bounded(EVENT_CAPACITY)
    }

    #[test]
    fn fragmented_lines_are_reassembled() {
        let (sender, receiver) = channel();
        let mut decoder = LineDecoder::default();
        assert!(decoder.push(br#"{"v":1,"event":"check"#, &sender));
        assert!(decoder.push(b"ing_cache\"}\r\n", &sender));
        let ReaderMessage::Line(line) = receiver.try_recv().unwrap() else {
            panic!("expected line")
        };
        assert_eq!(line, br#"{"v":1,"event":"checking_cache"}"#);
    }

    #[test]
    fn oversized_line_is_reported_once_and_next_line_survives() {
        let (sender, receiver) = channel();
        let mut decoder = LineDecoder::default();
        let mut input = vec![b'x'; MAX_LINE_BYTES + 8];
        input.extend_from_slice(b"\n{}\n");
        assert!(decoder.push(&input, &sender));
        assert!(matches!(receiver.try_recv(), Ok(ReaderMessage::Invalid(_))));
        let ReaderMessage::Line(line) = receiver.try_recv().unwrap() else {
            panic!("expected recovery line")
        };
        assert_eq!(line, b"{}");
    }

    #[test]
    fn wire_schema_rejects_unknown_fields_and_bad_values() {
        assert!(
            serde_json::from_slice::<WireEvent>(
                br#"{"v":1,"event":"checking_cache","token":"sentinel"}"#
            )
            .is_err()
        );
        assert!(!valid_https_uri("http://example.test"));
        assert!(!valid_https_uri("https://user@example.test"));
        assert!(!valid_code("bad code"));
        assert!(valid_code("ABCD-1234"));
        assert!(
            serde_json::from_slice::<WireEvent>(
                br#"{"v":1,"event":"error","stage":"unexpected","message":"failed"}"#
            )
            .is_err()
        );
    }

    #[test]
    fn safe_errors_are_printable_and_bounded() {
        let message = safe_message(&format!("bad\n{}", "x".repeat(300)));
        assert!(!message.contains('\n'));
        assert_eq!(message.chars().count(), 160);
    }

    #[test]
    fn cached_and_first_time_sequences_are_distinct() {
        let mut state = AuthState::Checking;
        let mut terminal = false;
        let mut checking_seen = false;
        apply_event(
            &mut state,
            &mut terminal,
            &mut checking_seen,
            br#"{"v":1,"event":"checking_cache"}"#,
        );
        apply_event(
            &mut state,
            &mut terminal,
            &mut checking_seen,
            br#"{"v":1,"event":"authenticated","method":"cached"}"#,
        );
        assert_eq!(state, AuthState::Authenticated);
        assert!(terminal);

        let mut state = AuthState::Checking;
        let mut terminal = false;
        let mut checking_seen = false;
        apply_event(
            &mut state,
            &mut terminal,
            &mut checking_seen,
            br#"{"v":1,"event":"checking_cache"}"#,
        );
        apply_event(
            &mut state,
            &mut terminal,
            &mut checking_seen,
            br#"{"v":1,"event":"device_code","verification_uri":"https://example.test/device","user_code":"ABCD-1234"}"#,
        );
        assert!(matches!(state, AuthState::AwaitingCode { .. }));
        apply_event(
            &mut state,
            &mut terminal,
            &mut checking_seen,
            br#"{"v":1,"event":"authenticated","method":"device_code"}"#,
        );
        assert_eq!(state, AuthState::Authenticated);
        assert!(terminal);
    }

    #[test]
    fn web_sign_in_offers_its_page_then_authenticates_or_falls_back_to_a_code() {
        const PAGE: &[u8] = br#"{"v":1,"event":"web_sign_in","authorize_url":"https://login.live.com/oauth20_authorize.srf","redirect_uri":"ms-xal-1://auth"}"#;
        for (answer, expected) in [
            (
                br#"{"v":1,"event":"authenticated","method":"web"}"#.as_slice(),
                AuthState::Authenticated,
            ),
            (
                br#"{"v":1,"event":"device_code","verification_uri":"https://example.test/","user_code":"AB"}"#,
                AuthState::AwaitingCode {
                    uri: "https://example.test/".into(),
                    code: "AB".into(),
                },
            ),
            (
                br#"{"v":1,"event":"error","stage":"web_sign_in","message":"Try again."}"#,
                AuthState::Failed("Try again.".into()),
            ),
        ] {
            let mut state = AuthState::Checking;
            let (mut terminal, mut seen) = (false, false);
            let mut apply = |state: &mut _, line| apply_event(state, &mut terminal, &mut seen, line);
            assert!(apply(&mut state, br#"{"v":1,"event":"checking_cache"}"#).is_none());
            assert!(apply(&mut state, PAGE).is_some());
            assert_eq!(state, AuthState::Checking);
            assert!(apply(&mut state, answer).is_none());
            assert_eq!(state, expected);
        }
    }

    #[test]
    fn malformed_out_of_order_and_duplicate_events_fail_closed() {
        for lines in [
            vec![br#"not-json"#.as_slice()],
            vec![br#"{"v":1,"event":"authenticated","method":"device_code"}"#.as_slice()],
            vec![
                br#"{"v":1,"event":"checking_cache"}"#.as_slice(),
                br#"{"v":1,"event":"checking_cache"}"#.as_slice(),
            ],
        ] {
            let mut state = AuthState::Checking;
            let mut terminal = false;
            let mut checking_seen = false;
            for line in lines {
                apply_event(&mut state, &mut terminal, &mut checking_seen, line);
            }
            assert!(matches!(state, AuthState::Failed(_)));
            assert!(terminal);
        }
    }

    #[test]
    fn cancellation_reaps_a_running_helper() {
        let mut command = if cfg!(windows) {
            let mut command = Command::new("cmd");
            command.args(["/C", "ping -n 30 127.0.0.1 >NUL"]);
            command
        } else {
            // `exec` so killing the helper ends `sleep` too: dash would leave it holding stdout.
            let mut command = Command::new("sh");
            command.args(["-c", "exec sleep 30"]);
            command
        };
        let child = command.stdout(Stdio::piped()).spawn().unwrap();
        let mut supervisor = AuthSupervisor::from_child(child).unwrap();
        supervisor.request_cancel();
        test_time::eventually_within(
            Duration::from_secs(5),
            "cleanup of the cancelled helper",
            || {
                supervisor.poll();
                supervisor.cleanup_handed_off()
            },
        );
        assert_eq!(supervisor.state, AuthState::SignedOut);
        assert!(supervisor.reader.is_none());
    }

    #[test]
    fn cancellation_discards_buffered_events_and_remains_signed_out() {
        let (child, directory) = event_child_holding(&[r#"{"v":1,"event":"checking_cache"}"#]);
        let mut supervisor = AuthSupervisor::from_child(child).unwrap();
        test_time::eventually_within(Duration::from_secs(5), "a buffered event", || {
            !supervisor.receiver.is_empty()
        });

        supervisor.request_cancel();
        assert_eq!(supervisor.state, AuthState::SignedOut);
        test_time::eventually_within(
            Duration::from_secs(5),
            "cleanup of the cancelled helper",
            || {
                supervisor.poll();
                assert_eq!(supervisor.state, AuthState::SignedOut);
                supervisor.cleanup_handed_off()
            },
        );
        assert_eq!(supervisor.state, AuthState::SignedOut);

        test_time::eventually_within(
            Duration::from_secs(5),
            "the cancelled helper to be reaped",
            || supervisor.reaped.load(Ordering::Acquire),
        );
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn terminal_success_and_failure_reap_and_join_the_helper() {
        for (lines, expected) in [
            (
                &[
                    r#"{"v":1,"event":"checking_cache"}"#,
                    r#"{"v":1,"event":"authenticated","method":"cached"}"#,
                ][..],
                AuthState::Authenticated,
            ),
            (
                &[
                    r#"{"v":1,"event":"checking_cache"}"#,
                    r#"{"v":1,"event":"error","stage":"cache","message":"Account check failed."}"#,
                ][..],
                AuthState::Failed("Account check failed.".to_owned()),
            ),
        ] {
            let (child, directory) = event_child(lines);
            let mut supervisor = AuthSupervisor::from_child(child).unwrap();
            test_time::eventually_within(Duration::from_secs(5), "the helper to finish", || {
                supervisor.poll();
                supervisor.reader.is_none()
            });
            assert_eq!(supervisor.state, expected);
            assert!(supervisor.terminal);
            assert!(
                supervisor.cleanup_handed_off(),
                "cleanup was not handed off"
            );
            test_time::eventually_within(Duration::from_secs(5), "the helper to be reaped", || {
                supervisor.reaped.load(Ordering::Acquire)
            });
            fs::remove_dir_all(directory).unwrap();
        }
    }

    #[test]
    fn authenticated_helper_that_holds_stdout_is_terminated_and_reaped() {
        let (child, directory) = event_child_holding(&[
            r#"{"v":1,"event":"checking_cache"}"#,
            r#"{"v":1,"event":"authenticated","method":"cached"}"#,
        ]);
        let mut supervisor = AuthSupervisor::from_child(child).unwrap();
        let mut authenticated = false;
        test_time::eventually_within(
            Duration::from_secs(5),
            "cleanup after the grace window",
            || {
                let poll_started = Instant::now();
                supervisor.poll();
                assert!(poll_started.elapsed() < Duration::from_millis(100));
                if authenticated {
                    assert_eq!(supervisor.state, AuthState::Authenticated);
                } else {
                    authenticated = matches!(supervisor.state, AuthState::Authenticated);
                }
                supervisor.cleanup_handed_off()
            },
        );
        assert!(authenticated, "cached authentication was not observed");
        assert_eq!(supervisor.state, AuthState::Authenticated);

        test_time::eventually_within(
            Duration::from_secs(5),
            "the successful helper to be reaped",
            || supervisor.reaped.load(Ordering::Acquire),
        );
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn cancel_and_poll_do_not_wait_for_a_delayed_reader() {
        let mut command = if cfg!(windows) {
            let mut command = Command::new("cmd");
            command.args(["/C", "exit 0"]);
            command
        } else {
            let mut command = Command::new("sh");
            command.args(["-c", "exit 0"]);
            command
        };
        let child = command.stdout(Stdio::piped()).spawn().unwrap();
        let mut supervisor = AuthSupervisor::from_child(child).unwrap();
        if let Some(reader) = supervisor.reader.take() {
            reader.join().unwrap();
        }
        supervisor.reader = Some(thread::spawn(|| thread::sleep(Duration::from_millis(400))));

        let started = Instant::now();
        supervisor.request_cancel();
        supervisor.poll();
        assert!(started.elapsed() < Duration::from_millis(100));
        test_time::eventually_within(
            Duration::from_secs(2),
            "the delayed reader to be joined",
            || {
                supervisor.poll();
                supervisor.reaped.load(Ordering::Acquire)
            },
        );
    }
}

#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
