//! Commit local clipboard requests without waiting for desktop or Android clipboard I/O.

use bevy::prelude::*;
use client_shell::menu::MenuClipboard;

/// Drain every host once. If several callbacks finish together, load order breaks the tie.
pub(super) fn apply(
    runtime: Option<ResMut<super::ModRuntime>>,
    #[cfg(target_os = "ios")] _main_thread: bevy::ecs::system::NonSendMarker,
    #[cfg(not(target_os = "ios"))] mut worker: Local<Option<std::thread::JoinHandle<()>>>,
) {
    let Some(mut runtime) = runtime else { return };
    let mut first = None;
    for host in runtime.hosts.iter_mut() {
        first = first.or(host.take_clipboard_write());
    }
    let Some(text) = first.filter(|_| !runtime.suspended) else {
        return;
    };
    #[cfg(target_os = "ios")]
    let _ = MenuClipboard::default().write_plain_text("Text", text);
    #[cfg(not(target_os = "ios"))]
    dispatch(&mut worker, MenuClipboard::default(), text);
}

/// Drop writes while the platform is busy instead of accumulating work or reordering copies.
#[cfg(not(target_os = "ios"))]
fn dispatch(
    worker: &mut Option<std::thread::JoinHandle<()>>,
    mut clipboard: MenuClipboard,
    text: String,
) {
    if worker.as_ref().is_some_and(|job| !job.is_finished()) {
        return;
    }
    *worker = std::thread::Builder::new()
        .name("mod-clipboard".into())
        .spawn(move || {
            let _ = clipboard.write_plain_text("Text", text);
        })
        .ok();
}

#[cfg(all(test, not(target_os = "ios")))]
mod tests {
    use super::*;

    #[test]
    fn clipboard_refusal_is_silent_and_never_reads_or_blocks_the_caller() {
        let caller = std::thread::current().id();
        let (send, receive) = std::sync::mpsc::channel();
        let clipboard = MenuClipboard::with_access(
            |_| panic!("unexpected read"),
            move |text| {
                send.send((std::thread::current().id(), text)).unwrap();
                false
            },
        );
        let mut worker = None;
        dispatch(&mut worker, clipboard, "a\tb\r\nc".into());
        worker.unwrap().join().unwrap();
        let (writer, text) = receive.recv().unwrap();
        assert_ne!(writer, caller);
        assert_eq!(text, "a\tb\r\nc");
    }
}
