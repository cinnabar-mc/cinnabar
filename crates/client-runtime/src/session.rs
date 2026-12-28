//! Shared session generation, transfer addressing and off-frame retirement.

use client_state::PlayerRuntime;
use client_ui::ui_runtime::UiRuntime;

/// Moves UI and player authority to `generation` together; repeating it is a no-op.
pub fn begin_session(ui: &mut UiRuntime, player: &mut PlayerRuntime, generation: u64) {
    if ui.session_id() != generation {
        player.begin_session(generation);
        ui.begin_session(generation);
    }
}

/// Renders a validated transfer host and port as a dialable address.
///
/// IPv6 literals are bracketed the way the Go core's dialer expects.
pub fn format_transfer_address(host: &str, port: u16) -> String {
    if host.starts_with('[') && host.ends_with(']') {
        format!("{host}:{port}")
    } else if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// The address a server-directed transfer dials, or `None` for an unusable host.
///
/// Well-formedness only, like the protocol boundary: vanilla servers
/// legitimately transfer across unrelated hosts, so there is no allowlist.
pub fn transfer_handoff_address(host: &str, port: u16) -> Option<String> {
    let trimmed = host.trim();
    (!trimmed.is_empty()).then(|| format_transfer_address(trimmed, port))
}

/// Drops retired world and pack snapshots on a worker to avoid frame-thread destruction.
/// Falls back as [`release_off_frame_after`] does when the worker cannot start.
#[cfg(not(target_arch = "wasm32"))]
pub fn release_off_frame(retired: impl Send + 'static) {
    release_off_frame_after(retired, || {});
}

/// Drops `retired` on a worker, then runs `after` on that same worker.
/// If no thread can start, both move to the I/O task pool, or run here before that pool exists.
#[cfg(not(target_arch = "wasm32"))]
pub fn release_off_frame_after(
    retired: impl Send + 'static,
    after: impl FnOnce() + Send + 'static,
) {
    let worker = std::thread::Builder::new().name("session-release".to_owned());
    release_on(worker, retired, after);
}

/// [`release_off_frame_after`] on a thread started from `worker`.
#[cfg(not(target_arch = "wasm32"))]
fn release_on(
    worker: std::thread::Builder,
    retired: impl Send + 'static,
    after: impl FnOnce() + Send + 'static,
) {
    let release: Box<dyn FnOnce() + Send> = Box::new(move || {
        let _span = bevy::log::info_span!("session.release_allocations").entered();
        drop(retired);
        after();
    });
    // A failed spawn drops its closure, so the release is sent only to a thread that started.
    let (sender, receiver) = std::sync::mpsc::channel::<Box<dyn FnOnce() + Send>>();
    let spawned = worker.spawn(move || {
        if let Ok(release) = receiver.recv() {
            release();
        }
    });
    let Err(error) = spawned else {
        let _ = sender.send(release);
        return;
    };
    bevy::log::warn!("session release thread unavailable, using the I/O task pool: {error}");
    match bevy::tasks::IoTaskPool::try_get() {
        Some(pool) => pool.spawn(async move { release() }).detach(),
        None => release(),
    }
}

/// Retires snapshots through the browser's bounded event-loop driver.
#[cfg(target_arch = "wasm32")]
pub fn release_off_frame(retired: impl Send + 'static) {
    release_off_frame_after(retired, || {});
}

/// Retires snapshots, then runs `after`, through the browser's bounded event-loop driver.
#[cfg(target_arch = "wasm32")]
pub fn release_off_frame_after(
    retired: impl Send + 'static,
    after: impl FnOnce() + Send + 'static,
) {
    crate::browser_jobs::retire(move || {
        drop(retired);
        after();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn transfer_addresses_bracket_ipv6_and_leave_ordinary_hosts_untouched() {
        assert_eq!(
            format_transfer_address("game.example.net", 19133),
            "game.example.net:19133"
        );
        assert_eq!(format_transfer_address("::1", 19132), "[::1]:19132");
        assert_eq!(
            format_transfer_address("2001:db8::10", 25565),
            "[2001:db8::10]:25565"
        );
        assert_eq!(
            format_transfer_address("[2001:db8::10]", 25565),
            "[2001:db8::10]:25565",
            "an already-bracketed transfer literal must not be bracketed twice",
        );
    }

    #[test]
    fn handoff_targets_are_well_formed_without_any_host_allowlist() {
        assert_eq!(
            transfer_handoff_address(" game.example.net ", 19133).as_deref(),
            Some("game.example.net:19133"),
            "a trimmed well-formed host is a valid target"
        );
        assert_eq!(
            transfer_handoff_address("minigames.other-host.example", 19321).as_deref(),
            Some("minigames.other-host.example:19321"),
            "cross-host transfers are legitimate vanilla behavior"
        );
        assert!(transfer_handoff_address("", 19132).is_none());
        assert!(transfer_handoff_address("   ", 19132).is_none());
    }

    /// A retired world is freed on another thread, never by the frame that leaves the server.
    #[test]
    fn a_retired_session_is_released_off_the_calling_thread() {
        struct Probe(std::sync::mpsc::Sender<std::thread::ThreadId>);
        impl Drop for Probe {
            fn drop(&mut self) {
                let _ = self.0.send(std::thread::current().id());
            }
        }
        let (dropped, dropper) = std::sync::mpsc::channel();
        release_off_frame((Probe(dropped), vec![0_u8; 1024]));
        let thread = dropper
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the retired session is released");
        assert_ne!(thread, std::thread::current().id());
    }

    /// The follow-up runs on the release worker only after the retired snapshot is dropped.
    #[test]
    fn release_follow_up_runs_after_the_retired_session_drops() {
        struct Probe(std::sync::mpsc::Sender<()>);
        impl Drop for Probe {
            fn drop(&mut self) {
                let _ = self.0.send(());
            }
        }
        let (dropped, drop_rx) = std::sync::mpsc::channel();
        let (after_tx, after_rx) = std::sync::mpsc::channel();
        release_off_frame_after(Probe(dropped), move || {
            let _ = after_tx.send(drop_rx.try_recv().is_ok());
        });
        assert!(
            after_rx
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("the follow-up runs"),
            "the retired snapshot drops before the follow-up"
        );
    }

    /// A release thread that cannot start still drops the snapshot off the frame, then follows up.
    #[test]
    fn release_follow_up_survives_a_failed_thread_spawn() {
        struct Probe(std::sync::mpsc::Sender<std::thread::ThreadId>);
        impl Drop for Probe {
            fn drop(&mut self) {
                let _ = self.0.send(std::thread::current().id());
            }
        }
        bevy::tasks::IoTaskPool::get_or_init(bevy::tasks::TaskPool::new);
        let unmappable_stack = || std::thread::Builder::new().stack_size(1 << 60);
        assert!(unmappable_stack().spawn(|| {}).is_err());
        let (dropped, drop_rx) = std::sync::mpsc::channel();
        let (after_tx, after_rx) = std::sync::mpsc::channel();
        release_on(unmappable_stack(), Probe(dropped), move || {
            let _ = after_tx.send(drop_rx.try_recv());
        });
        let dropper = after_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the follow-up runs")
            .expect("the retired snapshot drops before the follow-up");
        assert_ne!(dropper, std::thread::current().id());
    }
}
